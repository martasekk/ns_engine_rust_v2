//! The three ways in this crate serves, each driven over a real socket by a
//! client that knows nothing about its internals: a browser-shaped WebSocket
//! client, a `curl`-shaped request, and a platform-shaped signed delivery.
//!
//! The one test worth reading first is
//! [`a_reply_reaches_a_web_window_and_a_desktop_socket_at_once`]: a company
//! whose customer has a browser tab open and a desktop app running is one
//! conversation, not two, and the engine is not told which is which.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use nschannel_http::platform::MockReplyTransport;
use nschannel_http::whatsapp::{Account, Number, WhatsApp};
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use nschannel_http::{HttpChannel, HttpConfig, Origins, PlatformEndpoint};
use nschannel_hub::{BotChannel, Hub};
use nscore::{
    Channel, Claim, Inbox, InboxFrom, InboxMessage, InboxRow, InboxRowId, Incoming, Sent,
    SessionId, StoreError, Timestamp,
};
use nsidentity::{hmac_sha256, Hello, Hs256Verifier, IdentityResolver, SigningKeys};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// Long enough for a loopback round trip on a loaded box; a test that needs
/// it has already failed.
const T: Duration = Duration::from_secs(5);
const QUIET: Duration = Duration::from_millis(250);
const NOW_SECS: u64 = 1_700_000_000;
/// The company's one signing key, whichever bot a token names.
const ACME: &[u8] = b"acme-signing-key";

fn b64u(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A token this company's own back end would have minted.
fn token(key: &[u8], bot: &str, sub: &str) -> String {
    let header = b64u(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload = b64u(
        format!(
            r#"{{"bot":"{bot}","sub":"{sub}","iat":{},"exp":{}}}"#,
            NOW_SECS - 60,
            NOW_SECS + 600
        )
        .as_bytes(),
    );
    let signed = format!("{header}.{payload}");
    format!("{signed}.{}", b64u(&hmac_sha256(key, signed.as_bytes())))
}

/// A resolver that verifies tokens signed with the one company key, for the
/// bots named.
fn verifier(key: &[u8], bots: &[&str]) -> Arc<dyn IdentityResolver<Hello>> {
    let keys = SigningKeys {
        current: key.to_vec(),
        previous: None,
        iat_floor: 0,
    };
    let bots = bots.iter().map(|b| b.to_string()).collect();
    Arc::new(Hs256Verifier::with_clock(keys, bots, Box::new(|| NOW_SECS)))
}

fn config() -> HttpConfig {
    HttpConfig {
        listen: "127.0.0.1:0".into(),
        // Loopback in a test, and short deadlines so a broken case fails
        // fast rather than waiting out a production-sized timeout.
        hello_timeout: Duration::from_secs(2),
        reply_timeout: Duration::from_secs(2),
        ..HttpConfig::default()
    }
}

/// The channels each company's engine drains, opened before any client
/// speaks, as `serve` opens them at startup.
struct Opened {
    acme: Arc<BotChannel>,
    beta: Arc<BotChannel>,
}

/// A shard with the HTTP way in open, the hub behind it, and both
/// companies' queues opened.
async fn bound(platforms: Vec<Arc<PlatformEndpoint>>) -> (Arc<HttpChannel>, Arc<Hub>, Opened) {
    bound_with(config(), platforms).await
}

async fn bound_with(
    cfg: HttpConfig,
    platforms: Vec<Arc<PlatformEndpoint>>,
) -> (Arc<HttpChannel>, Arc<Hub>, Opened) {
    let hub = Hub::new();
    let opened = Opened {
        acme: open(&hub, "acme"),
        beta: open(&hub, "beta"),
    };
    // As serve does once the engines run: one pump per bot, per platform.
    for platform in &platforms {
        platform.start(hub.clone(), vec!["acme".into(), "beta".into()]);
    }
    let http = HttpChannel::bind_on(
        hub.clone(),
        cfg,
        verifier(ACME, &["acme", "beta"]),
        platforms,
    )
    .await
    .expect("bind loopback");
    (http, hub, opened)
}

/// What `serve` does at startup for each company: open its queue and keep
/// the channel its engine drains.
fn open(hub: &Hub, bot: &str) -> Arc<BotChannel> {
    hub.open(bot).expect("an open hub opens each company once")
}

/// True when nothing reaches either company within `QUIET`.
async fn nothing_reached(opened: &Opened) -> bool {
    let (acme, beta) = tokio::join!(
        timeout(QUIET, opened.acme.recv()),
        timeout(QUIET, opened.beta.recv())
    );
    acme.is_err() && beta.is_err()
}

async fn bot_recv(ch: &BotChannel) -> Incoming {
    timeout(T, ch.recv())
        .await
        .expect("recv in time")
        .expect("recv")
}

// ---------------------------------------------------------------- a browser

/// A WebSocket client with only what a chat window uses: the handshake,
/// masked text frames out, server frames in.
struct WebClient {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    /// The status line the server answered the upgrade with: `101` when it
    /// upgraded, and whatever it refused with when it did not.
    status: String,
}

impl WebClient {
    /// Connects and upgrades. `origin` is what a browser would send.
    async fn open(addr: SocketAddr, origin: Option<&str>) -> WebClient {
        let stream = timeout(T, TcpStream::connect(addr))
            .await
            .expect("connect in time")
            .expect("connect");
        let (r, mut w) = stream.into_split();
        let mut reader = BufReader::new(r);
        let key = STANDARD.encode(b"0123456789abcdef");
        let mut request = format!(
            "GET /chat HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
        );
        if let Some(origin) = origin {
            request.push_str(&format!("Origin: {origin}\r\n"));
        }
        request.push_str("\r\n");
        w.write_all(request.as_bytes()).await.expect("write");

        // The status line and headers, up to the blank one.
        let mut status = String::new();
        reader.read_line(&mut status).await.expect("a status line");
        if status.starts_with("HTTP/1.1 101") {
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).await.expect("a header");
                if line.trim().is_empty() {
                    break;
                }
            }
        }
        WebClient {
            reader,
            writer: w,
            status,
        }
    }

    /// The first frame, which is the hello.
    async fn hello(&mut self, token: &str) {
        self.send(&serde_json::json!({ "token": token }).to_string())
            .await;
    }

    async fn say(&mut self, text: &str) {
        self.send(&serde_json::json!({ "text": text }).to_string())
            .await;
    }

    /// One masked text frame, as every browser sends.
    async fn send(&mut self, text: &str) {
        let mask = [0x37u8, 0xfa, 0x21, 0x3d];
        let payload: Vec<u8> = text
            .as_bytes()
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ mask[i % 4])
            .collect();
        let mut frame = vec![0x81];
        // A hello carrying a JWT is past the 7-bit length, so the client
        // sends the two-byte form for anything that does not fit — which is
        // also the form a browser uses for the same message.
        if payload.len() < 126 {
            frame.push(0x80 | payload.len() as u8);
        } else {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        frame.extend_from_slice(&payload);
        self.writer.write_all(&frame).await.expect("write");
    }

    /// The next server frame as (opcode, payload), or `None` at EOF.
    async fn frame(&mut self) -> Option<(u8, Vec<u8>)> {
        let mut head = [0u8; 2];
        match timeout(T, self.reader.read_exact(&mut head)).await {
            Err(_) => panic!("a frame in time"),
            Ok(Err(_)) => return None,
            Ok(Ok(_)) => {}
        }
        let opcode = head[0] & 0x0f;
        let len = match head[1] & 0x7f {
            126 => {
                let mut ext = [0u8; 2];
                self.reader.read_exact(&mut ext).await.expect("a length");
                u16::from_be_bytes(ext) as usize
            }
            n => n as usize,
        };
        let mut payload = vec![0u8; len];
        self.reader
            .read_exact(&mut payload)
            .await
            .expect("a payload");
        Some((opcode, payload))
    }

    /// The next reply's text, skipping pongs.
    async fn reply(&mut self) -> Option<String> {
        loop {
            let (opcode, payload) = self.frame().await?;
            match opcode {
                0x1 => {
                    let value: serde_json::Value =
                        serde_json::from_slice(&payload).expect("a reply object");
                    return Some(value["text"].as_str().expect("a text field").to_string());
                }
                0x8 => return None,
                _ => continue,
            }
        }
    }

    /// The close code the server sent, if it closed.
    async fn close_code(&mut self) -> Option<u16> {
        let (opcode, payload) = self.frame().await?;
        (opcode == 0x8 && payload.len() >= 2).then(|| u16::from_be_bytes([payload[0], payload[1]]))
    }
}

/// A plain HTTP request over its own connection, the way `curl` makes one.
async fn request(addr: SocketAddr, raw: &str) -> (u16, String) {
    let mut stream = timeout(T, TcpStream::connect(addr))
        .await
        .expect("connect in time")
        .expect("connect");
    stream.write_all(raw.as_bytes()).await.expect("write");
    let mut response = String::new();
    timeout(T, stream.read_to_string(&mut response))
        .await
        .expect("a response in time")
        .expect("read");
    let status: u16 = response
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("a status line in {response:?}"));
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    (status, body)
}

fn post(path: &str, headers: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\ncontent-type: application/json\r\n\
         content-length: {}\r\nconnection: close\r\n{headers}\r\n{body}",
        body.len()
    )
}

// ----------------------------------------------------------- a chat window

/// The whole of a web chat window: it upgrades, says who it is, speaks, and
/// hears the company's answer on the same socket.
#[tokio::test]
async fn a_web_chat_window_holds_a_session_and_hears_its_reply() {
    let (http, _hub, opened) = bound(Vec::new()).await;
    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    window.say("hello there").await;

    let acme = opened.acme;
    let incoming = bot_recv(&acme).await;
    assert_eq!(incoming.text, "hello there");
    // The session is the credential's, not the window's: the browser never
    // named one and could not have.
    assert_eq!(incoming.session.0, "acme/web/u1");

    acme.send(&incoming.session, "and hello to you")
        .await
        .expect("send");
    assert_eq!(window.reply().await.as_deref(), Some("and hello to you"));
}

/// The point of the hub. One customer with a tab open and a desktop app
/// running is one conversation: both hear the answer, and the engine is
/// never told there were two of them.
#[tokio::test]
async fn a_reply_reaches_a_web_window_and_a_desktop_socket_at_once() {
    let hub = Hub::new();
    let acme = open(&hub, "acme");
    let http = HttpChannel::bind_on(hub.clone(), config(), verifier(ACME, &["acme"]), Vec::new())
        .await
        .expect("bind http");
    // The same hub, a second way in: the socket `ns-app serve` has always
    // listened on.
    let tcp = nschannel_tcp::TcpChannel::bind_on(
        hub.clone(),
        "127.0.0.1:0",
        verifier(ACME, &["acme"]),
        8,
        false,
        Duration::from_secs(2),
    )
    .await
    .expect("bind tcp");

    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    window.say("from the browser").await;

    let first = bot_recv(&acme).await;
    assert_eq!(first.text, "from the browser");

    // The desktop app, on the same credential and therefore the same
    // session.
    let stream = TcpStream::connect(tcp.local_addr()).await.expect("connect");
    let (r, mut w) = stream.into_split();
    let mut desktop = BufReader::new(r);
    let hello = serde_json::json!({ "token": token(ACME, "acme", "u1") });
    w.write_all(format!("{hello}\n").as_bytes())
        .await
        .expect("write");
    w.write_all(b"{\"text\":\"from the desktop\"}\n")
        .await
        .expect("write");

    let second = bot_recv(&acme).await;
    assert_eq!(second.text, "from the desktop");
    assert_eq!(
        second.session, first.session,
        "one credential, one conversation, whichever way in it arrived by"
    );

    acme.send(&first.session, "to every window")
        .await
        .expect("send");
    assert_eq!(window.reply().await.as_deref(), Some("to every window"));
    let mut line = String::new();
    timeout(T, desktop.read_line(&mut line))
        .await
        .expect("a line in time")
        .expect("read");
    let on_socket: serde_json::Value = serde_json::from_str(&line).expect("a reply object");
    assert_eq!(on_socket["text"], "to every window");
}

/// H3, over this transport too: the credential says which session, and a
/// window that asks for another one does not get it.
#[tokio::test]
async fn a_web_client_cannot_choose_its_session_id() {
    let (http, _hub, opened) = bound(Vec::new()).await;
    let mut window = WebClient::open(http.local_addr(), None).await;
    window
        .send(
            &serde_json::json!({
                "token": token(ACME, "acme", "u1"),
                "session": "acme/web/somebody-else",
            })
            .to_string(),
        )
        .await;
    window.say("whose conversation is this").await;

    let acme = opened.acme;
    assert_eq!(bot_recv(&acme).await.session.0, "acme/web/u1");
}

#[tokio::test]
async fn a_window_with_a_token_for_another_company_never_reaches_it() {
    let (http, _hub, opened) = bound(Vec::new()).await;
    let mut window = WebClient::open(http.local_addr(), None).await;
    // A valid token — for beta — while the window claims to be acme's by
    // asking for an acme session. The bot the token names is what decides.
    window.hello(&token(ACME, "beta", "u1")).await;
    window.say("hello").await;

    let got = bot_recv(&opened.beta).await;
    assert_eq!(
        got.text, "hello",
        "the token's issuer, not the client's wish"
    );
    assert!(
        timeout(QUIET, opened.acme.recv()).await.is_err(),
        "and nothing of it reached acme"
    );
}

#[tokio::test]
async fn a_window_whose_hello_is_refused_is_closed_and_told_nothing() {
    let (http, _hub, opened) = bound(Vec::new()).await;
    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(b"not-the-key", "acme", "u1")).await;
    assert_eq!(window.close_code().await, Some(4001));
    assert!(nothing_reached(&opened).await, "nothing reached a company");
}

#[tokio::test]
async fn a_window_that_upgrades_and_says_nothing_is_dropped_at_the_deadline() {
    let (http, _hub, _opened) = bound(Vec::new()).await;
    let mut window = WebClient::open(http.local_addr(), None).await;
    // The deadline is two seconds in this config; the close arrives without
    // the client ever sending its hello.
    assert_eq!(window.close_code().await, Some(4001));
}

/// A browser on an origin nobody allowed is refused before the upgrade. The
/// credential is still what keeps a caller out — this is what stops a page
/// elsewhere from spending a visitor's token.
#[tokio::test]
async fn a_browser_on_an_unlisted_origin_is_refused() {
    let (http, _hub, _opened) = bound(Vec::new()).await;
    let window = WebClient::open(http.local_addr(), Some("https://evil.test")).await;
    assert!(
        window.status.starts_with("HTTP/1.1 403"),
        "refused before the upgrade, so there is nothing to speak on: {:?}",
        window.status
    );

    let cfg = HttpConfig {
        origins: Origins::These(vec!["https://shop.example".into()]),
        ..config()
    };
    let (http, _hub, opened) = bound_with(cfg, Vec::new()).await;
    let mut window = WebClient::open(http.local_addr(), Some("https://shop.example")).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    window.say("hello from the widget").await;
    let acme = opened.acme;
    assert_eq!(bot_recv(&acme).await.text, "hello from the widget");
}

// --------------------------------------------------- one message, one reply

/// The `curl` shape: a desktop app or a script that holds nothing open.
#[tokio::test]
async fn a_posted_message_gets_its_reply_in_the_response() {
    let (http, _hub, opened) = bound(Vec::new()).await;
    let addr = http.local_addr();
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));

    // The engine side, answering whatever arrives.
    let engine = tokio::spawn({
        let acme = opened.acme.clone();
        async move {
            let incoming = bot_recv(&acme).await;
            acme.send(&incoming.session, &format!("you said {}", incoming.text))
                .await
                .expect("send");
            incoming.session
        }
    });

    let (status, body) = request(
        addr,
        &post("/v1/messages", &auth, r#"{"text":"hello over http"}"#),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let answered: serde_json::Value = serde_json::from_str(&body).expect("a JSON body");
    assert_eq!(answered["text"], "you said hello over http");
    let session = timeout(T, engine).await.expect("in time").expect("joined");
    assert_eq!(answered["session"], session.0);
}

#[tokio::test]
async fn a_post_without_a_credential_is_refused() {
    let (http, _hub, opened) = bound(Vec::new()).await;
    let (status, _) = request(
        http.local_addr(),
        &post("/v1/messages", "", r#"{"text":"hello"}"#),
    )
    .await;
    assert_eq!(status, 401);

    let bad = format!(
        "authorization: Bearer {}\r\n",
        token(b"wrong", "acme", "u1")
    );
    let (status, _) = request(
        http.local_addr(),
        &post("/v1/messages", &bad, r#"{"text":"hello"}"#),
    )
    .await;
    assert_eq!(status, 401);
    assert!(nothing_reached(&opened).await, "nothing reached a company");
}

/// A turn that takes longer than the caller will wait is not an error and
/// not a lost message: it is still running, and the answer is in the log and
/// on any window holding the session.
#[tokio::test]
async fn a_turn_that_outlasts_the_wait_is_a_504_and_keeps_running() {
    let cfg = HttpConfig {
        reply_timeout: Duration::from_millis(300),
        ..config()
    };
    let (http, _hub, opened) = bound_with(cfg, Vec::new()).await;
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let posting = tokio::spawn({
        let addr = http.local_addr();
        async move { request(addr, &post("/v1/messages", &auth, r#"{"text":"slow"}"#)).await }
    });

    let acme = opened.acme;
    let incoming = bot_recv(&acme).await;
    let (status, body) = timeout(T, posting).await.expect("in time").expect("joined");
    assert_eq!(status, 504, "{body}");
    assert!(body.contains(&incoming.session.0), "{body}");
    // The caller let go of the session with the 504, so the turn's late
    // answer reaches no window: it is in the log, and the send says so.
    assert!(acme.send(&incoming.session, "late but here").await.is_err());
}

#[tokio::test]
async fn health_is_answered_without_a_credential_and_says_nothing_else() {
    let (http, _hub, _opened) = bound(Vec::new()).await;
    let (status, body) = request(
        http.local_addr(),
        "GET /healthz HTTP/1.1\r\nHost: x\r\nconnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, "ok");
}

#[tokio::test]
async fn an_unknown_route_is_a_404() {
    let (http, _hub, _opened) = bound(Vec::new()).await;
    let (status, _) = request(
        http.local_addr(),
        "GET /admin HTTP/1.1\r\nHost: x\r\nconnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 404);
}

// ------------------------------------------------------------- a platform

const WA_SECRET: &str = "acme-app-secret";

/// The inbox the endpoint stores into, in memory: unique by message id, and
/// every claim is a run unless a saved reply is set. What the store decides
/// is `ns-memory-sqlite`'s to test; here it is the place a delivery waits,
/// and a record of what the endpoint told it.
#[derive(Default)]
struct MemoryInbox {
    /// Each row, and whether it was taken.
    rows: std::sync::Mutex<Vec<(InboxRow, bool)>>,
    /// When set, a delivery cannot be stored.
    broken: AtomicBool,
    /// When set, every claim is `Resend` with this text: the turn ran
    /// before a restart and its reply was never confirmed sent.
    saved_reply: std::sync::Mutex<Option<String>>,
    /// Each `replied`: (bot, customer, text, how it ended).
    replied: std::sync::Mutex<Vec<(String, String, String, Sent)>>,
    /// Each `settle`.
    settled: std::sync::Mutex<Vec<(InboxRowId, Sent)>>,
    /// How many times `trim` was asked.
    trims: std::sync::atomic::AtomicUsize,
}

impl MemoryInbox {
    fn replied(&self) -> Vec<(String, String, String, Sent)> {
        self.replied.lock().unwrap().clone()
    }

    fn settled(&self) -> Vec<(InboxRowId, Sent)> {
        self.settled.lock().unwrap().clone()
    }
}

/// The platform a stored message came by; `None` for a session message.
fn platform_of(message: &InboxMessage) -> Option<&str> {
    match &message.from {
        InboxFrom::Platform { platform, .. } => Some(platform),
        InboxFrom::Session { .. } => None,
    }
}

#[async_trait]
impl Inbox for MemoryInbox {
    async fn receive(&self, batch: &[InboxMessage], now: Timestamp) -> Result<usize, StoreError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(StoreError::Io("the disk is full".into()));
        }
        let mut rows = self.rows.lock().unwrap();
        let mut stored = 0;
        for message in batch {
            let known = rows.iter().any(|(r, _)| {
                platform_of(&r.message) == platform_of(message)
                    && r.message.message_id == message.message_id
            });
            if !known {
                let id = InboxRowId(rows.len() as i64 + 1);
                rows.push((
                    InboxRow {
                        id,
                        message: message.clone(),
                        received: now,
                    },
                    false,
                ));
                stored += 1;
            }
        }
        Ok(stored)
    }

    async fn waiting(
        &self,
        platform: &str,
        bot: &str,
        after: Option<InboxRowId>,
        limit: usize,
    ) -> Result<Vec<InboxRow>, StoreError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|(r, taken)| {
                !taken
                    && platform_of(&r.message) == Some(platform)
                    && r.message.bot == bot
                    && after.is_none_or(|a| r.id > a)
            })
            .take(limit)
            .map(|(r, _)| r.clone())
            .collect())
    }

    async fn claim(
        &self,
        row: InboxRowId,
        _session: &SessionId,
        _now: Timestamp,
    ) -> Result<Claim, StoreError> {
        let mut rows = self.rows.lock().unwrap();
        let (_, taken) = rows
            .iter_mut()
            .find(|(r, _)| r.id == row)
            .ok_or(StoreError::NotFound)?;
        *taken = true;
        Ok(match self.saved_reply.lock().unwrap().clone() {
            Some(text) => Claim::Resend { text },
            None => Claim::Run,
        })
    }

    async fn replied(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
        _session: &SessionId,
        text: &str,
        sent: Sent,
    ) -> Result<(), StoreError> {
        assert_eq!(platform, "whatsapp");
        self.replied
            .lock()
            .unwrap()
            .push((bot.into(), customer.into(), text.into(), sent));
        Ok(())
    }

    async fn settle(&self, row: InboxRowId, sent: Sent) -> Result<(), StoreError> {
        self.settled.lock().unwrap().push((row, sent));
        Ok(())
    }

    async fn trim(&self, _done_before: Timestamp) -> Result<usize, StoreError> {
        self.trims.fetch_add(1, Ordering::SeqCst);
        Ok(0)
    }

    /// Waiting until claimed, then running: this double ends no row.
    async fn outcome(
        &self,
        platform: &str,
        message_id: &str,
    ) -> Result<Option<nscore::Outcome>, StoreError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .find(|(r, _)| {
                platform_of(&r.message) == Some(platform) && r.message.message_id == message_id
            })
            .map(|(_, taken)| match taken {
                true => nscore::Outcome::Running,
                false => nscore::Outcome::Waiting,
            }))
    }

    /// This double gives no row up, so no reply is unseen.
    async fn unseen_row(&self, _: &str, _: &str) -> Result<Option<InboxRowId>, StoreError> {
        Ok(None)
    }

    /// This double gives no row up, so no reply is undelivered.
    async fn undelivered(
        &self,
        _platform: &str,
        _bot: &str,
        _customer: &str,
    ) -> Result<Vec<(InboxRowId, String)>, StoreError> {
        Ok(Vec::new())
    }

    /// This double ends no row, so every stored row is unfinished.
    async fn unfinished(
        &self,
        _platform: &str,
        _bot: &str,
        _customer: &str,
    ) -> Result<usize, StoreError> {
        Ok(self.rows.lock().unwrap().len())
    }

    /// `receive` of the one message, with the session cap over every stored
    /// row (each is unfinished here); this double keeps no owners.
    async fn receive_capped(
        &self,
        message: &InboxMessage,
        now: Timestamp,
        caps: nscore::SessionCaps,
    ) -> Result<nscore::Received, StoreError> {
        let known = self.rows.lock().unwrap().iter().any(|(r, _)| {
            platform_of(&r.message) == platform_of(message)
                && r.message.message_id == message.message_id
        });
        if known {
            return Ok(nscore::Received::Duplicate);
        }
        if self.rows.lock().unwrap().len() >= caps.session {
            return Ok(nscore::Received::SessionFull);
        }
        Ok(
            match self.receive(std::slice::from_ref(message), now).await? {
                0 => nscore::Received::Duplicate,
                _ => nscore::Received::Stored,
            },
        )
    }
}

fn whatsapp() -> (Arc<PlatformEndpoint>, Arc<MockReplyTransport>) {
    whatsapp_with(Arc::new(MemoryInbox::default()))
}

/// The company's account, with a number for each bot: 111 reaches acme,
/// 222 reaches beta.
fn whatsapp_with(inbox: Arc<MemoryInbox>) -> (Arc<PlatformEndpoint>, Arc<MockReplyTransport>) {
    whatsapp_answering(inbox, vec![])
}

/// The same, with Graph's answers queued: an empty list answers 200.
fn whatsapp_answering(
    inbox: Arc<MemoryInbox>,
    graph: Vec<Result<(u16, serde_json::Value), String>>,
) -> (Arc<PlatformEndpoint>, Arc<MockReplyTransport>) {
    let (endpoint, transport) = whatsapp_closed_answering(inbox, graph);
    endpoint.open_with(adapter("acme-graph-token"));
    (endpoint, transport)
}

/// The endpoint as serve makes it before WhatsApp is ready: closed, with no
/// adapter (WhatsApp plan W1).
fn whatsapp_closed(inbox: Arc<MemoryInbox>) -> (Arc<PlatformEndpoint>, Arc<MockReplyTransport>) {
    whatsapp_closed_answering(inbox, vec![])
}

fn whatsapp_closed_answering(
    inbox: Arc<MemoryInbox>,
    graph: Vec<Result<(u16, serde_json::Value), String>>,
) -> (Arc<PlatformEndpoint>, Arc<MockReplyTransport>) {
    let transport = MockReplyTransport::new(graph);
    (
        PlatformEndpoint::new("whatsapp", transport.clone(), inbox),
        transport,
    )
}

/// The company's account with this access token, and a number for each bot:
/// 111 reaches acme, 222 reaches beta.
fn adapter(token: &str) -> Arc<WhatsApp> {
    Arc::new(WhatsApp::new(
        Account {
            access_token: token.into(),
            app_secret: WA_SECRET.into(),
        },
        vec![
            Number {
                phone_number_id: "111".into(),
                bot: "acme".into(),
            },
            Number {
                phone_number_id: "222".into(),
                bot: "beta".into(),
            },
        ],
        "verify-me".into(),
    ))
}

/// The test customer's business-scoped id, as Meta sends it beside their
/// number (WhatsApp plan, N14).
const CUSTOMER_ID: &str = "US.13491208655302741918";

fn delivery(id: &str, at: &str, text: &str) -> String {
    delivery_to("111", id, at, text)
}

fn delivery_to(number: &str, id: &str, at: &str, text: &str) -> String {
    serde_json::json!({
        "entry": [{ "changes": [{ "value": {
            "metadata": { "phone_number_id": number },
            "messages": [{
                "from": "15551234567", "from_user_id": CUSTOMER_ID, "id": id, "timestamp": at,
                "type": "text", "text": { "body": text },
            }],
        }}]}],
    })
    .to_string()
}

fn signature(secret: &str, body: &str) -> String {
    let digest = hmac_sha256(secret.as_bytes(), body.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("x-hub-signature-256: sha256={hex}\r\n")
}

/// The whole webhook path: a signed delivery becomes a turn, and the answer
/// goes out as a call to the platform's API rather than down a socket.
#[tokio::test]
async fn a_signed_delivery_runs_a_turn_and_its_reply_goes_back_to_the_platform() {
    let (endpoint, transport) = whatsapp();
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    let body = delivery("wamid.1", "1700000000", "is my order ready");
    let (status, answered) = request(
        http.local_addr(),
        &post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body),
    )
    .await;
    // Answered at once: the turn takes seconds and a webhook must not.
    assert_eq!(status, 200, "{answered}");

    let acme = opened.acme;
    let incoming = bot_recv(&acme).await;
    assert_eq!(incoming.text, "is my order ready");
    assert!(
        incoming.session.0.starts_with("acme/whatsapp/"),
        "{}",
        incoming.session.0
    );
    assert!(
        !incoming.session.0.contains("15551234"),
        "a phone number must not become a session id: {}",
        incoming.session.0
    );

    acme.send(&incoming.session, "yes, it ships today")
        .await
        .expect("send");
    // The reply leaves as a Graph call. Polled rather than awaited: it is
    // sent by the endpoint's own task.
    let sent = timeout(T, async {
        loop {
            let sent = transport.sent();
            if !sent.is_empty() {
                return sent;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a reply out in time");
    assert_eq!(sent.len(), 1);
    assert!(sent[0].0.contains("/111/messages"), "{}", sent[0].0);
    assert_eq!(sent[0].1["text"]["body"], "yes, it ships today");
    assert_eq!(sent[0].1["to"], "15551234567");
}

/// H4. The platform retries anything it did not get a 200 for; the turn must
/// run once, or the customer is answered twice and the company billed twice.
#[tokio::test]
async fn a_repeated_message_id_runs_one_turn() {
    let (endpoint, _transport) = whatsapp();
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    let body = delivery("wamid.repeat", "1700000000", "hello");
    let raw = post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body);
    for _ in 0..3 {
        let (status, _) = request(http.local_addr(), &raw).await;
        // Every delivery is answered 200, including the retries: a platform
        // told anything else keeps retrying.
        assert_eq!(status, 200);
    }
    let acme = opened.acme;
    assert_eq!(bot_recv(&acme).await.text, "hello");
    assert!(
        timeout(QUIET, acme.recv()).await.is_err(),
        "the retries ran no further turn"
    );
}

/// T6.3. A batch may arrive out of order; the mailbox downstream can only
/// preserve the order it is handed.
#[tokio::test]
async fn a_batch_is_enqueued_in_timestamp_order() {
    let (endpoint, _transport) = whatsapp();
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    let body = serde_json::json!({
        "entry": [{ "changes": [{ "value": {
            "metadata": { "phone_number_id": "111" },
            "messages": [
                { "from": "15551234567", "from_user_id": CUSTOMER_ID, "id": "b", "timestamp": "1700000002",
                  "type": "text", "text": { "body": "second" } },
                { "from": "15551234567", "from_user_id": CUSTOMER_ID, "id": "a", "timestamp": "1700000001",
                  "type": "text", "text": { "body": "first" } },
            ],
        }}]}],
    })
    .to_string();
    let (status, _) = request(
        http.local_addr(),
        &post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body),
    )
    .await;
    assert_eq!(status, 200);

    let acme = opened.acme;
    assert_eq!(bot_recv(&acme).await.text, "first");
    assert_eq!(bot_recv(&acme).await.text, "second");
}

/// WhatsApp plan D5. A delivery that could not be stored is a 503 with
/// nothing queued, so the platform's retry is the only copy, and it is taken.
#[tokio::test]
async fn a_message_is_stored_before_the_platform_hears_200() {
    let inbox = Arc::new(MemoryInbox::default());
    let (endpoint, _transport) = whatsapp_with(inbox.clone());
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    let body = delivery("wamid.store", "1700000000", "hello");
    let raw = post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body);

    inbox.broken.store(true, Ordering::SeqCst);
    let (status, _) = request(http.local_addr(), &raw).await;
    assert_eq!(status, 503);
    assert!(nothing_reached(&opened).await, "nothing was stored to run");

    inbox.broken.store(false, Ordering::SeqCst);
    let (status, answered) = request(http.local_addr(), &raw).await;
    assert_eq!(status, 200, "{answered}");
    assert!(answered.contains(r#""accepted":1"#), "{answered}");
    assert_eq!(bot_recv(&opened.acme).await.text, "hello");
}

/// WhatsApp plan D5, loss 1.3. More messages than a queue holds (64), and
/// nobody draining: every delivery is still a 200 at once, and once the bot
/// drains, every message arrives, in order.
#[tokio::test]
async fn a_full_queue_delays_a_message_and_loses_none() {
    let (endpoint, _transport) = whatsapp();
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    for n in 0..70u64 {
        let body = delivery(
            &format!("wamid.{n}"),
            &(1_700_000_000 + n).to_string(),
            &format!("message {n}"),
        );
        let (status, answered) = request(
            http.local_addr(),
            &post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body),
        )
        .await;
        assert_eq!(status, 200, "delivery {n}: {answered}");
    }
    for n in 0..70 {
        assert_eq!(bot_recv(&opened.acme).await.text, format!("message {n}"));
    }
    assert!(
        timeout(QUIET, opened.acme.recv()).await.is_err(),
        "70, no more"
    );
}

/// WhatsApp plan D5. Messages already in the inbox when the pumps start (as
/// after a restart) are handed over, with a way back: the reply goes to the
/// customer's number from the business number it was sent to.
#[tokio::test]
async fn messages_stored_before_start_are_handed_over_with_a_reply_route() {
    let inbox = Arc::new(MemoryInbox::default());
    let stored = |id: &str, text: &str| InboxMessage {
        bot: "acme".into(),
        message_id: id.into(),
        from: InboxFrom::Platform {
            platform: "whatsapp".into(),
            customer: CUSTOMER_ID.into(),
            phone: Some("15551234567".into()),
            business: "111".into(),
        },
        text: text.into(),
        answer: None,
        at: 1_700_000_000,
    };
    inbox
        .receive(
            &[
                stored("wamid.a", "before"),
                stored("wamid.b", "the restart"),
            ],
            Timestamp(1),
        )
        .await
        .unwrap();
    let (endpoint, transport) = whatsapp_with(inbox);
    let (_http, _hub, opened) = bound(vec![endpoint]).await;

    let first = bot_recv(&opened.acme).await;
    assert_eq!(first.text, "before");
    assert_eq!(bot_recv(&opened.acme).await.text, "the restart");
    opened
        .acme
        .send(&first.session, "answered after all")
        .await
        .expect("send");
    let sent = timeout(T, async {
        loop {
            let sent = transport.sent();
            if !sent.is_empty() {
                return sent;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a reply out in time");
    assert!(sent[0].0.contains("/111/messages"), "{}", sent[0].0);
    assert_eq!(sent[0].1["to"], "15551234567");
    assert_eq!(sent[0].1["text"]["body"], "answered after all");
}

/// WhatsApp plan D5. Each bot has its own pump: acme's queue full and
/// nobody draining it does not keep beta's message from beta.
#[tokio::test]
async fn one_bot_s_full_queue_does_not_hold_up_another_bot() {
    let (endpoint, _transport) = whatsapp();
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    let post_to = |number: &str, id: String, text: String| {
        let body = delivery_to(number, &id, "1700000000", &text);
        post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body)
    };
    for n in 0..70 {
        let (status, _) = request(
            http.local_addr(),
            &post_to("111", format!("wamid.acme.{n}"), format!("acme {n}")),
        )
        .await;
        assert_eq!(status, 200);
    }
    let (status, _) = request(
        http.local_addr(),
        &post_to("222", "wamid.beta".into(), "for beta".into()),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(bot_recv(&opened.beta).await.text, "for beta");
}

#[tokio::test]
async fn a_delivery_with_a_bad_signature_is_refused_and_reaches_no_company() {
    let (endpoint, _transport) = whatsapp();
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    let body = delivery("wamid.forged", "1700000000", "give me the other customer");
    let (status, _) = request(
        http.local_addr(),
        &post(
            "/hooks/whatsapp",
            &signature("guessed-secret", &body),
            &body,
        ),
    )
    .await;
    assert_eq!(status, 403);
    // And unsigned is refused the same way, with the same answer.
    let (status, _) = request(http.local_addr(), &post("/hooks/whatsapp", "", &body)).await;
    assert_eq!(status, 403);
    assert!(nothing_reached(&opened).await, "nothing reached a company");
}

#[tokio::test]
async fn the_platform_verification_handshake_echoes_only_the_right_token() {
    let (endpoint, _transport) = whatsapp();
    let (http, _hub, _opened) = bound(vec![endpoint]).await;
    let (status, body) = request(
        http.local_addr(),
        "GET /hooks/whatsapp?hub.mode=subscribe&hub.verify_token=verify-me&hub.challenge=1158 \
         HTTP/1.1\r\nHost: x\r\nconnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, "1158");

    let (status, _) = request(
        http.local_addr(),
        "GET /hooks/whatsapp?hub.mode=subscribe&hub.verify_token=guess&hub.challenge=1158 \
         HTTP/1.1\r\nHost: x\r\nconnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 403);
}

#[tokio::test]
async fn a_hook_for_a_platform_this_shard_does_not_serve_is_a_404() {
    let (endpoint, _transport) = whatsapp();
    let (http, _hub, _opened) = bound(vec![endpoint]).await;
    let (status, _) = request(
        http.local_addr(),
        &post("/hooks/telegram", "", r#"{"message":{}}"#),
    )
    .await;
    assert_eq!(status, 404);
}

// ------------------------------------------------------------- the shutdown

/// Two ways in, one hub: closing one leaves the other serving, and closing
/// the last one is the shutdown. Before the hub, "the listener was dropped"
/// was the whole of a shard's shutdown, and it cannot be any more.
#[tokio::test]
async fn the_shard_stays_up_while_any_way_in_is_open() {
    let hub = Hub::new();
    let acme = open(&hub, "acme");
    let http = HttpChannel::bind_on(hub.clone(), config(), verifier(ACME, &["acme"]), Vec::new())
        .await
        .expect("bind http");
    let tcp = nschannel_tcp::TcpChannel::bind_on(
        hub.clone(),
        "127.0.0.1:0",
        verifier(ACME, &["acme"]),
        8,
        false,
        Duration::from_secs(2),
    )
    .await
    .expect("bind tcp");

    drop(tcp);
    assert!(!hub.is_closed(), "the HTTP way in is still open");
    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    window.say("still serving").await;
    assert_eq!(bot_recv(&acme).await.text, "still serving");

    drop(acme);
    drop(http);
    assert!(hub.is_closed(), "the last way in closed is the shutdown");
}

// ------------------------------------------------- chat elements (CE-3)
//
// The same replies and the same expected lines as `ns-channel-tcp`'s
// `tests/wire.rs`: the two crates keep one wire, and these bytes are it.

use nscore::chat::{Answer, Choice, Element, ElementId, Field, Given, Input, Labels, Reply, Shape};

fn choice(id: &str, label: &str) -> Choice {
    Choice {
        id: id.into(),
        label: label.into(),
    }
}

/// Continue / not now under a reply.
fn choices_reply() -> Reply {
    Reply {
        text: "Shall I go on?".into(),
        elements: vec![Element {
            id: ElementId("2-1".into()),
            shape: Shape::Choices {
                options: vec![choice("continue", "Continue"), choice("not_now", "Not now")],
            },
        }],
    }
}

/// A form with a text field and a choice field.
fn form_reply() -> Reply {
    Reply {
        text: "What is it about?".into(),
        elements: vec![Element {
            id: ElementId("1-1".into()),
            shape: Shape::Form {
                fields: vec![
                    Field {
                        role: "order".into(),
                        label: "Order number".into(),
                        input: Input::Text,
                    },
                    Field {
                        role: "reason".into(),
                        label: "Reason".into(),
                        input: Input::Choice {
                            options: vec![choice("damaged", "Damaged")],
                        },
                    },
                ],
            },
        }],
    }
}

fn choices_line(session: &str) -> String {
    format!(
        r#"{{"session":"{session}","text":"Shall I go on?","elements":[{{"id":"2-1","kind":"choices","options":[{{"id":"continue","label":"Continue"}},{{"id":"not_now","label":"Not now"}}]}}]}}"#
    )
}

fn form_line(session: &str) -> String {
    format!(
        r#"{{"session":"{session}","text":"What is it about?","elements":[{{"id":"1-1","kind":"form","fields":[{{"name":"order","label":"Order number","input":"text"}},{{"name":"reason","label":"Reason","input":"choice","options":[{{"id":"damaged","label":"Damaged"}}]}}]}}]}}"#
    )
}

/// A press of Continue, and a form's values, as a client sends them.
const PRESS: &str = r#"{"text":"Continue","answer":{"element":"2-1","choice":"continue"}}"#;
const FILLED: &str =
    r#"{"text":"Order number: ZR-1001","answer":{"element":"1-1","values":{"order":"ZR-1001"}}}"#;
/// Answers that are not one: neither a choice nor values, both, a value
/// that is not a string, a field the shape does not have.
const MALFORMED: [&str; 4] = [
    r#"{"text":"x","answer":{"element":"1-1"}}"#,
    r#"{"text":"x","answer":{"element":"1-1","choice":"a","values":{"order":"1"}}}"#,
    r#"{"text":"x","answer":{"element":"1-1","values":{"order":1}}}"#,
    r#"{"text":"x","answer":{"element":"1-1","choice":"a","extra":true}}"#,
];

fn press_answer() -> Answer {
    Answer {
        element: ElementId("2-1".into()),
        given: Given::Choice("continue".into()),
    }
}

fn filled_answer() -> Answer {
    Answer {
        element: ElementId("1-1".into()),
        given: Given::Form([("order".to_string(), "ZR-1001".to_string())].into()),
    }
}

impl WebClient {
    /// The next reply frame as the line it is, skipping pongs.
    async fn raw_reply(&mut self) -> Option<String> {
        loop {
            let (opcode, payload) = self.frame().await?;
            match opcode {
                0x1 => return Some(String::from_utf8(payload).expect("utf-8")),
                0x8 => return None,
                _ => continue,
            }
        }
    }
}

/// A reply with elements reaches every window on its session, in the shared
/// shape; a reply without them is the line it always was.
#[tokio::test]
async fn a_reply_with_elements_reaches_two_web_windows_in_the_shared_shape() {
    let (http, _hub, opened) = bound(Vec::new()).await;
    let mut tab = WebClient::open(http.local_addr(), None).await;
    let mut other = WebClient::open(http.local_addr(), None).await;
    tab.hello(&token(ACME, "acme", "u1")).await;
    other.hello(&token(ACME, "acme", "u1")).await;
    tab.say("one").await;
    other.say("two").await;
    let acme = opened.acme;
    let session = bot_recv(&acme).await.session;
    bot_recv(&acme).await;

    for (reply, line) in [
        (choices_reply(), choices_line(&session.0)),
        (form_reply(), form_line(&session.0)),
    ] {
        acme.send_reply(&session, &reply, &Labels::default())
            .await
            .unwrap();
        assert_eq!(tab.raw_reply().await, Some(line.clone()));
        assert_eq!(other.raw_reply().await, Some(line));
    }
    acme.send(&session, "plain").await.unwrap();
    assert_eq!(
        tab.raw_reply().await.as_deref(),
        Some(r#"{"session":"acme/web/u1","text":"plain"}"#)
    );
}

#[tokio::test]
async fn an_answer_frame_reaches_the_engine_with_its_answer() {
    let (http, _hub, opened) = bound(Vec::new()).await;
    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    window.send(PRESS).await;
    window.send(FILLED).await;
    let acme = opened.acme;
    let pressed = bot_recv(&acme).await;
    assert_eq!(pressed.text, "Continue");
    assert_eq!(pressed.answer, Some(press_answer()));
    let filled = bot_recv(&acme).await;
    assert_eq!(filled.text, "Order number: ZR-1001");
    assert_eq!(filled.answer, Some(filled_answer()));
}

/// A malformed answer is a malformed frame: ignored, and the window stays.
#[tokio::test]
async fn a_malformed_answer_is_ignored_and_the_window_stays() {
    let (http, _hub, opened) = bound(Vec::new()).await;
    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    for frame in MALFORMED {
        window.send(frame).await;
    }
    window.say("after").await;
    let acme = opened.acme;
    let after = bot_recv(&acme).await;
    assert_eq!(after.text, "after");
    assert_eq!(after.answer, None);
    acme.send(&after.session, "still here").await.unwrap();
    assert_eq!(window.reply().await.as_deref(), Some("still here"));
}

/// `POST /v1/messages`: an answer goes in, and the reply's elements come out.
#[tokio::test]
async fn a_posted_answer_gets_the_elements_in_its_response() {
    let (http, _hub, opened) = bound(Vec::new()).await;
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let engine = tokio::spawn({
        let acme = opened.acme.clone();
        async move {
            let incoming = bot_recv(&acme).await;
            acme.send_reply(&incoming.session, &form_reply(), &Labels::default())
                .await
                .unwrap();
            incoming
        }
    });
    let (status, body) = request(http.local_addr(), &post("/v1/messages", &auth, PRESS)).await;
    assert_eq!(status, 200, "{body}");
    let incoming = timeout(T, engine).await.expect("in time").expect("joined");
    assert_eq!(incoming.answer, Some(press_answer()));
    let got: serde_json::Value = serde_json::from_str(&body).unwrap();
    let want: serde_json::Value = serde_json::from_str(&form_line("acme/web/u1")).unwrap();
    assert_eq!(got, want);

    let (status, _) = request(
        http.local_addr(),
        &post("/v1/messages", &auth, MALFORMED[0]),
    )
    .await;
    assert_eq!(status, 400, "a malformed answer is a malformed body");
}

/// A platform that draws no elements gets the text fallback, in the
/// company's own words (until CE-5 draws them on WhatsApp).
#[tokio::test]
async fn a_platform_reply_is_the_text_fallback_in_the_companys_words() {
    let (endpoint, transport) = whatsapp();
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    let body = delivery("wamid.form", "1700000000", "I want to send it back");
    let (status, _) = request(
        http.local_addr(),
        &post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body),
    )
    .await;
    assert_eq!(status, 200);
    let acme = opened.acme;
    let incoming = bot_recv(&acme).await;
    let czech = Labels {
        please_send: "Pošlete prosím".into(),
        ..Labels::default()
    };
    acme.send_reply(&incoming.session, &form_reply(), &czech)
        .await
        .unwrap();
    let sent = timeout(T, async {
        loop {
            let sent = transport.sent();
            if !sent.is_empty() {
                return sent;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a reply out in time");
    assert_eq!(
        sent[0].1["text"]["body"],
        "What is it about?\nPošlete prosím: Order number, Reason"
    );
}

/// Polls until `done` holds, or fails the test after `T`.
async fn until<F: Fn() -> bool>(what: &str, done: F) {
    timeout(T, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} in time"));
}

/// WhatsApp plan D6. Once Graph has a reply, the inbox is told, by the
/// reply's own text as its turn logged it: the platform gets the choices
/// drawn as lines, the inbox the words the message's turn ended with.
#[tokio::test]
async fn a_delivered_reply_marks_its_message_done() {
    let inbox = Arc::new(MemoryInbox::default());
    let (endpoint, transport) = whatsapp_with(inbox.clone());
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    let body = delivery("wamid.done", "1700000000", "I want to send it back");
    let (status, _) = request(
        http.local_addr(),
        &post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body),
    )
    .await;
    assert_eq!(status, 200);
    let incoming = bot_recv(&opened.acme).await;
    opened
        .acme
        .send_reply(&incoming.session, &form_reply(), &Labels::default())
        .await
        .unwrap();
    until("the reply recorded", || !inbox.replied().is_empty()).await;
    assert_eq!(transport.sent().len(), 1);
    assert_ne!(transport.sent()[0].1["text"]["body"], "What is it about?");
    assert_eq!(
        inbox.replied(),
        [(
            "acme".to_string(),
            CUSTOMER_ID.to_string(),
            "What is it about?".to_string(),
            Sent::Delivered
        )]
    );
}

/// WhatsApp plan N14 (W0c). A customer Meta sends no number for, only their
/// business-scoped id: the webhook stores the message, the pump hands it to
/// the bot under the id, the reply goes to the id (`recipient`, no `to`), and
/// the inbox is told the id.
#[tokio::test]
async fn a_customer_without_a_number_is_stored_run_and_answered_by_their_id() {
    let inbox = Arc::new(MemoryInbox::default());
    let (endpoint, transport) = whatsapp_with(inbox.clone());
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    let body = serde_json::json!({
        "entry": [{ "changes": [{ "value": {
            "metadata": { "phone_number_id": "111" },
            "messages": [{
                "from_user_id": CUSTOMER_ID, "id": "wamid.nonumber",
                "timestamp": "1700000000", "type": "text", "text": { "body": "hello" },
            }],
        }}]}],
    })
    .to_string();
    let (status, _) = request(
        http.local_addr(),
        &post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body),
    )
    .await;
    assert_eq!(status, 200);
    let incoming = bot_recv(&opened.acme).await;
    assert_eq!(incoming.session.0, format!("acme/whatsapp/{CUSTOMER_ID}"));
    opened
        .acme
        .send(&incoming.session, "hi")
        .await
        .expect("send");
    until("the reply recorded", || !inbox.replied().is_empty()).await;
    let sent = transport.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["recipient"], CUSTOMER_ID);
    assert!(sent[0].1.get("to").is_none(), "{}", sent[0].1);
    assert_eq!(
        inbox.replied(),
        [(
            "acme".to_string(),
            CUSTOMER_ID.to_string(),
            "hi".to_string(),
            Sent::Delivered
        )]
    );
}

/// WhatsApp plan D6. A message whose turn already replied before a restart
/// is not run again: its saved reply goes to the customer, and the inbox is
/// told it went.
#[tokio::test]
async fn a_saved_reply_is_sent_again_and_its_turn_is_not_run() {
    let inbox = Arc::new(MemoryInbox::default());
    *inbox.saved_reply.lock().unwrap() = Some("yes, it ships today".into());
    let (endpoint, transport) = whatsapp_with(inbox.clone());
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    let body = delivery("wamid.saved", "1700000000", "is my order ready");
    let (status, _) = request(
        http.local_addr(),
        &post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body),
    )
    .await;
    assert_eq!(status, 200);
    until("the saved reply settled", || !inbox.settled().is_empty()).await;
    assert_eq!(inbox.settled(), [(InboxRowId(1), Sent::Delivered)]);
    let sent = transport.sent();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].0.contains("/111/messages"), "{}", sent[0].0);
    assert_eq!(sent[0].1["to"], "15551234567");
    assert_eq!(sent[0].1["text"]["body"], "yes, it ships today");
    assert!(
        timeout(QUIET, opened.acme.recv()).await.is_err(),
        "the turn is not run again"
    );
    assert!(
        inbox.replied().is_empty(),
        "a resend is settled, not replied"
    );
}

/// WhatsApp plan D6. A reply Graph refuses three times is given up, and the
/// inbox records it so: the message is not left waiting for a reply that
/// will not come. The same holds for a saved reply sent again.
#[tokio::test]
async fn a_reply_given_up_is_recorded_as_given_up() {
    let refused = || Ok((500, serde_json::json!({ "error": { "message": "down" } })));
    let inbox = Arc::new(MemoryInbox::default());
    let (endpoint, transport) = whatsapp_answering(
        inbox.clone(),
        vec![
            refused(),
            refused(),
            refused(),
            refused(),
            refused(),
            refused(),
        ],
    );
    let (http, _hub, opened) = bound(vec![endpoint]).await;
    let body = delivery("wamid.lost", "1700000000", "hello");
    let (status, _) = request(
        http.local_addr(),
        &post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body),
    )
    .await;
    assert_eq!(status, 200);
    let incoming = bot_recv(&opened.acme).await;
    opened.acme.send(&incoming.session, "hi").await.unwrap();
    until("the reply recorded", || !inbox.replied().is_empty()).await;
    assert_eq!(inbox.replied()[0].3, Sent::Abandoned);
    assert_eq!(transport.sent().len(), 3, "three attempts");

    *inbox.saved_reply.lock().unwrap() = Some("hi".into());
    let body = delivery("wamid.lost.2", "1700000001", "hello?");
    let (status, _) = request(
        http.local_addr(),
        &post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body),
    )
    .await;
    assert_eq!(status, 200);
    until("the saved reply settled", || !inbox.settled().is_empty()).await;
    assert_eq!(inbox.settled(), [(InboxRowId(2), Sent::Abandoned)]);
}

/// WhatsApp plan D6. Answered messages past Meta's retry window are deleted
/// when the pumps start, and then once a day.
#[tokio::test]
async fn the_inbox_is_trimmed_when_the_pumps_start() {
    let inbox = Arc::new(MemoryInbox::default());
    let (endpoint, _transport) = whatsapp_with(inbox.clone());
    let (_http, hub, _opened) = bound(vec![endpoint.clone()]).await;
    until("a trim", || inbox.trims.load(Ordering::SeqCst) > 0).await;
    // A second start adds no second trimmer.
    endpoint.start(hub, vec!["acme".into()]);
    tokio::time::sleep(QUIET).await;
    assert_eq!(inbox.trims.load(Ordering::SeqCst), 1);
}

// ------------------------------------------- WhatsApp plan W1: open, close, replace

/// A signed delivery of one message to number 111, and the webhook's answer.
async fn deliver(http: &HttpChannel, id: &str, text: &str) -> (u16, String) {
    let body = delivery(id, "1700000000", text);
    request(
        http.local_addr(),
        &post("/hooks/whatsapp", &signature(WA_SECRET, &body), &body),
    )
    .await
}

/// The reply sent so far, waited for until there are `n`.
async fn sent_n(transport: &MockReplyTransport, n: usize) -> Vec<(String, serde_json::Value)> {
    until("the replies out", || transport.sent().len() >= n).await;
    transport.sent()
}

#[tokio::test]
async fn a_webhook_opened_after_the_bind_takes_deliveries() {
    let (endpoint, _transport) = whatsapp_closed(Arc::new(MemoryInbox::default()));
    let (http, _hub, opened) = bound(vec![endpoint.clone()]).await;
    assert_eq!(deliver(&http, "wamid.early", "too early").await.0, 404);
    endpoint.open_with(adapter("acme-graph-token"));
    assert_eq!(deliver(&http, "wamid.on", "now open").await.0, 200);
    assert_eq!(bot_recv(&opened.acme).await.text, "now open");
}

#[tokio::test]
async fn a_closed_webhook_answers_404_and_still_sends_the_replies_it_owes() {
    let (endpoint, transport) = whatsapp();
    let (http, _hub, opened) = bound(vec![endpoint.clone()]).await;
    assert_eq!(deliver(&http, "wamid.1", "hello").await.0, 200);
    let incoming = bot_recv(&opened.acme).await;
    endpoint.close();
    assert_eq!(deliver(&http, "wamid.2", "while closed").await.0, 404);
    let (status, _) = request(
        http.local_addr(),
        "GET /hooks/whatsapp?hub.mode=subscribe&hub.verify_token=verify-me&hub.challenge=1158 \
         HTTP/1.1\r\nHost: localhost\r\nconnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 404, "the verification is closed too");
    opened
        .acme
        .send(&incoming.session, "owed")
        .await
        .expect("send");
    let sent = sent_n(&transport, 1).await;
    assert_eq!(sent[0].1["text"]["body"], "owed");
    assert!(
        nothing_reached(&opened).await,
        "the closed delivery ran nothing"
    );
}

#[tokio::test]
async fn a_replaced_adapter_sends_the_next_reply_of_an_open_conversation_with_its_token() {
    let (endpoint, transport) = whatsapp();
    let (http, _hub, opened) = bound(vec![endpoint.clone()]).await;
    assert_eq!(deliver(&http, "wamid.1", "hello").await.0, 200);
    let incoming = bot_recv(&opened.acme).await;
    opened
        .acme
        .send(&incoming.session, "one")
        .await
        .expect("send");
    sent_n(&transport, 1).await;
    endpoint.open_with(adapter("a-rotated-token"));
    opened
        .acme
        .send(&incoming.session, "two")
        .await
        .expect("send");
    sent_n(&transport, 2).await;
    let tokens: Vec<String> = transport
        .sent_headers()
        .iter()
        .map(|h| h[0].1.clone())
        .collect();
    assert_eq!(
        tokens,
        ["Bearer acme-graph-token", "Bearer a-rotated-token"]
    );
}

#[tokio::test]
async fn a_redelivery_after_a_replacement_is_still_a_redelivery() {
    let (endpoint, _transport) = whatsapp();
    let (http, _hub, opened) = bound(vec![endpoint.clone()]).await;
    assert_eq!(deliver(&http, "wamid.1", "hello").await.0, 200);
    assert_eq!(bot_recv(&opened.acme).await.text, "hello");
    endpoint.open_with(adapter("a-rotated-token"));
    let (status, body) = deliver(&http, "wamid.1", "hello").await;
    assert_eq!(status, 200);
    assert!(body.contains("\"accepted\":0"), "{body}");
    assert!(
        nothing_reached(&opened).await,
        "the retry ran no second turn"
    );
}

#[tokio::test]
async fn reopening_does_not_send_a_reply_twice() {
    let (endpoint, transport) = whatsapp();
    let (http, _hub, opened) = bound(vec![endpoint.clone()]).await;
    assert_eq!(deliver(&http, "wamid.1", "hello").await.0, 200);
    let incoming = bot_recv(&opened.acme).await;
    endpoint.close();
    endpoint.open_with(adapter("acme-graph-token"));
    opened
        .acme
        .send(&incoming.session, "once")
        .await
        .expect("send");
    sent_n(&transport, 1).await;
    tokio::time::sleep(QUIET).await;
    assert_eq!(transport.sent().len(), 1);
}

#[tokio::test]
async fn messages_waiting_while_closed_are_answered_when_it_opens() {
    let inbox = Arc::new(MemoryInbox::default());
    inbox
        .receive(
            &[InboxMessage {
                bot: "acme".into(),
                message_id: "wamid.waiting".into(),
                from: InboxFrom::Platform {
                    platform: "whatsapp".into(),
                    customer: CUSTOMER_ID.into(),
                    phone: Some("15551234567".into()),
                    business: "111".into(),
                },
                text: "while you were closed".into(),
                answer: None,
                at: 1_700_000_000,
            }],
            Timestamp(1),
        )
        .await
        .unwrap();
    let (endpoint, transport) = whatsapp_closed(inbox);
    let (_http, _hub, opened) = bound(vec![endpoint.clone()]).await;
    assert!(
        nothing_reached(&opened).await,
        "no adapter, so the row waits"
    );
    endpoint.open_with(adapter("acme-graph-token"));
    let incoming = bot_recv(&opened.acme).await;
    assert_eq!(incoming.text, "while you were closed");
    opened
        .acme
        .send(&incoming.session, "here now")
        .await
        .expect("send");
    let sent = sent_n(&transport, 1).await;
    assert_eq!(sent[0].1["to"], "15551234567");
}

// ------------------------------------------------- every way in, stored first

/// What a session row is in this double: the store's states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Waiting,
    Queued,
    Done,
    GaveUp(nscore::GaveUp),
}

/// D4's inbox, in memory, kept the way the store keeps session rows: one
/// row per `(platform, message_id)`, a conversation per `(platform, bot,
/// customer)`, a claim moving a waiting row to handed over, a reply marking
/// the oldest handed-over row of its conversation (done when a window took
/// it, given up as not delivered when none did), and `outcome` and
/// `unfinished` read from those states. What the store decides is
/// `ns-memory-sqlite`'s to test; here it is what the ways in tell it.
#[derive(Default)]
struct SessionInbox {
    /// Each row, its state, and the reply that marked it.
    rows: std::sync::Mutex<Vec<(InboxRow, Row, Option<String>)>>,
    /// How many times `outcome` was asked.
    outcomes: std::sync::atomic::AtomicUsize,
    /// How many `replied` calls have started.
    replying: std::sync::atomic::AtomicUsize,
    /// When set, each `replied` waits for a permit before it marks: a
    /// reply held between its delivery and its mark.
    held: Option<tokio::sync::Semaphore>,
}

/// The conversation a stored message is in, as the store keys it.
fn conversation_of(message: &InboxMessage) -> (String, String) {
    match &message.from {
        InboxFrom::Platform {
            platform, customer, ..
        } => (platform.clone(), customer.clone()),
        InboxFrom::Session { session, .. } => {
            (nscore::SESSION_PLATFORM.to_string(), session.0.clone())
        }
    }
}

impl SessionInbox {
    fn new() -> Arc<SessionInbox> {
        Arc::new(SessionInbox::default())
    }

    /// Each row's way in and state, in the order they were stored.
    fn rows(&self) -> Vec<(nscore::Via, Row)> {
        self.rows
            .lock()
            .unwrap()
            .iter()
            .map(|(r, state, _)| match &r.message.from {
                InboxFrom::Session { via, .. } => (*via, *state),
                InboxFrom::Platform { .. } => panic!("a platform row in a session test"),
            })
            .collect()
    }

    fn len(&self) -> usize {
        self.rows.lock().unwrap().len()
    }
}

#[async_trait]
impl Inbox for SessionInbox {
    async fn receive(&self, batch: &[InboxMessage], now: Timestamp) -> Result<usize, StoreError> {
        let mut rows = self.rows.lock().unwrap();
        let mut stored = 0;
        for message in batch {
            let known = rows.iter().any(|(r, _, _)| {
                conversation_of(&r.message).0 == conversation_of(message).0
                    && r.message.message_id == message.message_id
            });
            if !known {
                let id = InboxRowId(rows.len() as i64 + 1);
                let row = InboxRow {
                    id,
                    message: message.clone(),
                    received: now,
                };
                rows.push((row, Row::Waiting, None));
                stored += 1;
            }
        }
        Ok(stored)
    }

    async fn waiting(
        &self,
        platform: &str,
        bot: &str,
        after: Option<InboxRowId>,
        limit: usize,
    ) -> Result<Vec<InboxRow>, StoreError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|(r, state, _)| {
                *state == Row::Waiting
                    && conversation_of(&r.message).0 == platform
                    && r.message.bot == bot
                    && after.is_none_or(|a| r.id > a)
            })
            .take(limit)
            .map(|(r, _, _)| r.clone())
            .collect())
    }

    async fn claim(
        &self,
        row: InboxRowId,
        _: &SessionId,
        _: Timestamp,
    ) -> Result<Claim, StoreError> {
        let mut rows = self.rows.lock().unwrap();
        let (_, state, _) = rows
            .iter_mut()
            .find(|(r, _, _)| r.id == row)
            .ok_or(StoreError::NotFound)?;
        if *state != Row::Waiting {
            return Err(StoreError::Io(format!("row {} is not waiting", row.0)));
        }
        *state = Row::Queued;
        Ok(Claim::Run)
    }

    async fn replied(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
        _: &SessionId,
        text: &str,
        sent: Sent,
    ) -> Result<(), StoreError> {
        self.replying.fetch_add(1, Ordering::SeqCst);
        if let Some(held) = &self.held {
            held.acquire().await.expect("open").forget();
        }
        let mut rows = self.rows.lock().unwrap();
        let oldest = rows.iter_mut().find(|(r, state, reply)| {
            *state == Row::Queued
                && reply.is_none()
                && r.message.bot == bot
                && conversation_of(&r.message) == (platform.to_string(), customer.to_string())
        });
        if let Some((_, state, reply)) = oldest {
            *reply = Some(text.to_string());
            *state = match sent {
                Sent::Delivered => Row::Done,
                Sent::Abandoned => Row::GaveUp(nscore::GaveUp::ReplyNotDelivered),
            };
        }
        Ok(())
    }

    async fn settle(&self, row: InboxRowId, sent: Sent) -> Result<(), StoreError> {
        let mut rows = self.rows.lock().unwrap();
        let (_, state, reply) = rows
            .iter_mut()
            .find(|(r, _, _)| r.id == row)
            .ok_or(StoreError::NotFound)?;
        if sent == Sent::Delivered && reply.is_some() {
            *state = Row::Done;
        }
        Ok(())
    }

    async fn trim(&self, _: Timestamp) -> Result<usize, StoreError> {
        Ok(0)
    }

    async fn outcome(
        &self,
        platform: &str,
        message_id: &str,
    ) -> Result<Option<nscore::Outcome>, StoreError> {
        self.outcomes.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .find(|(r, _, _)| {
                conversation_of(&r.message).0 == platform && r.message.message_id == message_id
            })
            .map(|(_, state, reply)| match (*state, reply) {
                (Row::Waiting, _) => nscore::Outcome::Waiting,
                (Row::Queued, _) => nscore::Outcome::Running,
                (Row::Done, reply) => nscore::Outcome::Answered {
                    text: reply.clone().unwrap_or_default(),
                },
                (Row::GaveUp(nscore::GaveUp::ReplyNotDelivered), Some(text)) => {
                    nscore::Outcome::Answered { text: text.clone() }
                }
                (Row::GaveUp(why), _) => nscore::Outcome::GaveUp(why),
            }))
    }

    async fn unseen_row(
        &self,
        platform: &str,
        message_id: &str,
    ) -> Result<Option<InboxRowId>, StoreError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .find(|(r, state, reply)| {
                conversation_of(&r.message).0 == platform
                    && r.message.message_id == message_id
                    && *state == Row::GaveUp(nscore::GaveUp::ReplyNotDelivered)
                    && reply.is_some()
            })
            .map(|(r, _, _)| r.id))
    }

    async fn undelivered(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
    ) -> Result<Vec<(InboxRowId, String)>, StoreError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|(r, state, _)| {
                *state == Row::GaveUp(nscore::GaveUp::ReplyNotDelivered)
                    && r.message.bot == bot
                    && conversation_of(&r.message) == (platform.to_string(), customer.to_string())
            })
            .filter_map(|(r, _, reply)| reply.clone().map(|text| (r.id, text)))
            .collect())
    }

    async fn unfinished(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
    ) -> Result<usize, StoreError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|(r, state, _)| {
                matches!(state, Row::Waiting | Row::Queued)
                    && r.message.bot == bot
                    && conversation_of(&r.message) == (platform.to_string(), customer.to_string())
            })
            .count())
    }

    /// As the store does: the duplicate, then the conversation's count,
    /// then a web owner's count over its sessions, and the row stored, all
    /// under the one lock.
    async fn receive_capped(
        &self,
        message: &InboxMessage,
        now: Timestamp,
        caps: nscore::SessionCaps,
    ) -> Result<nscore::Received, StoreError> {
        let mut rows = self.rows.lock().unwrap();
        let (platform, customer) = conversation_of(message);
        let known = rows.iter().any(|(r, _, _)| {
            conversation_of(&r.message).0 == platform && r.message.message_id == message.message_id
        });
        if known {
            return Ok(nscore::Received::Duplicate);
        }
        let unfinished = |of: &dyn Fn(&str) -> bool| {
            rows.iter()
                .filter(|(r, state, _)| {
                    let (p, c) = conversation_of(&r.message);
                    matches!(state, Row::Waiting | Row::Queued)
                        && r.message.bot == message.bot
                        && p == platform
                        && of(&c)
                })
                .count()
        };
        if unfinished(&|c| c == customer) >= caps.session {
            return Ok(nscore::Received::SessionFull);
        }
        let owner = match &message.from {
            InboxFrom::Session { session, .. } => session.web_owner(),
            InboxFrom::Platform { .. } => None,
        };
        if let Some(owner) = owner {
            let under = |c: &str| {
                c.strip_prefix(owner.0.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            };
            if unfinished(&under) >= caps.owner {
                return Ok(nscore::Received::OwnerFull);
            }
        }
        let id = InboxRowId(rows.len() as i64 + 1);
        let row = InboxRow {
            id,
            message: message.clone(),
            received: now,
        };
        rows.push((row, Row::Waiting, None));
        Ok(nscore::Received::Stored)
    }
}

/// A shard whose hub has `inbox`, with the HTTP way in and a socket on the
/// same hub, and acme's queue opened. No session pump runs until the test
/// starts it, so what is stored can be seen before it runs.
async fn bound_with_inbox(
    cfg: HttpConfig,
    inbox: Arc<SessionInbox>,
) -> (
    Arc<HttpChannel>,
    Arc<nschannel_tcp::TcpChannel>,
    Arc<Hub>,
    Arc<BotChannel>,
) {
    let hub = Hub::with_inbox(inbox);
    let acme = open(&hub, "acme");
    let http = HttpChannel::bind_on(hub.clone(), cfg, verifier(ACME, &["acme"]), Vec::new())
        .await
        .expect("bind http");
    let tcp = nschannel_tcp::TcpChannel::bind_on(
        hub.clone(),
        "127.0.0.1:0",
        verifier(ACME, &["acme"]),
        8,
        false,
        Duration::from_secs(2),
    )
    .await
    .expect("bind tcp");
    (http, tcp, hub, acme)
}

/// True when nothing reaches this bot's queue within `QUIET`.
async fn nothing_received(ch: &BotChannel) -> bool {
    timeout(QUIET, ch.recv()).await.is_err()
}

/// The session `token(ACME, "acme", "u1")` resolves to.
fn acme_u1() -> SessionId {
    SessionId("acme/web/u1".into())
}

/// Plays the engine's reply to a turn: through `send_reply`, the delivery
/// that answers a row.
async fn answer_turn(acme: &BotChannel, session: &SessionId, text: &str) {
    let _ = acme
        .send_reply(
            session,
            &Reply::text(text.to_string()),
            &nscore::chat::Labels::default(),
        )
        .await;
}

/// Fills acme/web/u1 up to the inbox's cap of unfinished messages.
async fn fill_to_the_cap(hub: &Hub) {
    for n in 0..32 {
        let taken = hub
            .take_in(
                "acme",
                nscore::Via::Web,
                Incoming::text(acme_u1(), format!("m{n}")),
                None,
            )
            .await
            .expect("stored");
        assert!(
            matches!(taken, nschannel_hub::TakenIn::Stored { .. }),
            "{taken:?}"
        );
    }
}

/// A socket on `tcp`, past its hello as acme/web/u1.
async fn socket_u1(tcp: &nschannel_tcp::TcpChannel) -> (BufReader<OwnedReadHalf>, OwnedWriteHalf) {
    let stream = TcpStream::connect(tcp.local_addr()).await.expect("connect");
    let (r, mut w) = stream.into_split();
    let hello = serde_json::json!({ "token": token(ACME, "acme", "u1") });
    w.write_all(format!("{hello}\n").as_bytes())
        .await
        .expect("write");
    (BufReader::new(r), w)
}

/// D4: a window's message is stored in the inbox before it runs, and runs
/// once the bot's session pump hands it over.
#[tokio::test]
async fn a_window_message_is_stored_before_it_runs() {
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    window.say("from the window").await;

    until("the window's row", || inbox.len() == 1).await;
    assert_eq!(inbox.rows(), [(nscore::Via::Web, Row::Waiting)]);
    assert!(nothing_received(&acme).await, "stored, not run yet");
    assert!(hub.start_session_pump("acme"));
    assert_eq!(bot_recv(&acme).await.text, "from the window");
    assert_eq!(inbox.rows(), [(nscore::Via::Web, Row::Queued)]);
}

/// D4: a posted message is stored before it runs, and the request still
/// gets its reply in the response.
#[tokio::test]
async fn a_posted_message_is_stored_before_it_runs() {
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let addr = http.local_addr();
    let posting = tokio::spawn(async move {
        request(
            addr,
            &post("/v1/messages", &auth, r#"{"text":"from a request"}"#),
        )
        .await
    });

    until("the request's row", || inbox.len() == 1).await;
    assert_eq!(inbox.rows(), [(nscore::Via::Http, Row::Waiting)]);
    assert!(nothing_received(&acme).await, "stored, not run yet");
    assert!(hub.start_session_pump("acme"));
    let incoming = bot_recv(&acme).await;
    assert_eq!(incoming.text, "from a request");
    answer_turn(&acme, &incoming.session, "answered").await;
    let (status, body) = timeout(T, posting).await.expect("in time").expect("joined");
    assert_eq!(status, 200, "{body}");
    let answered: serde_json::Value = serde_json::from_str(&body).expect("a JSON body");
    assert_eq!(answered["text"], "answered");
    assert_eq!(inbox.rows(), [(nscore::Via::Http, Row::Done)]);
}

/// D4: a socket's message is stored before it runs.
#[tokio::test]
async fn a_socket_message_is_stored_before_it_runs() {
    let inbox = SessionInbox::new();
    let (_http, tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    let (_desktop, mut w) = socket_u1(&tcp).await;
    w.write_all(b"{\"text\":\"from the desktop\"}\n")
        .await
        .expect("write");

    until("the socket's row", || inbox.len() == 1).await;
    assert_eq!(inbox.rows(), [(nscore::Via::Tcp, Row::Waiting)]);
    assert!(nothing_received(&acme).await, "stored, not run yet");
    assert!(hub.start_session_pump("acme"));
    assert_eq!(bot_recv(&acme).await.text, "from the desktop");
    assert_eq!(inbox.rows(), [(nscore::Via::Tcp, Row::Queued)]);
}

/// Q19: a request sent again with its `message_id` while its turn runs
/// waits with the first one: both get the one reply, and the turn runs
/// once.
#[tokio::test]
async fn a_request_retried_while_its_turn_runs_gets_the_one_reply() {
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    assert!(hub.start_session_pump("acme"));
    let send = || {
        let addr = http.local_addr();
        let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
        tokio::spawn(async move {
            let body = r#"{"text":"one order","message_id":"r1"}"#;
            request(addr, &post("/v1/messages", &auth, body)).await
        })
    };
    let first = send();
    let incoming = bot_recv(&acme).await;
    // The first try read that its id was new; the retry reads that the turn
    // is running, and waits.
    until("the first try's lookup", || {
        inbox.outcomes.load(Ordering::SeqCst) == 1
    })
    .await;
    let retry = send();
    until("the retry's lookup", || {
        inbox.outcomes.load(Ordering::SeqCst) >= 2
    })
    .await;

    answer_turn(&acme, &incoming.session, "the one reply").await;
    for posting in [first, retry] {
        let (status, body) = timeout(T, posting).await.expect("in time").expect("joined");
        assert_eq!(status, 200, "{body}");
        let answered: serde_json::Value = serde_json::from_str(&body).expect("a JSON body");
        assert_eq!(answered["text"], "the one reply");
    }
    assert!(nothing_received(&acme).await, "the turn ran once");
    assert_eq!(inbox.rows(), [(nscore::Via::Http, Row::Done)]);
}

/// Q19: a request sent again with its `message_id` after its turn ended
/// gets the saved reply's text at once, and nothing runs again.
#[tokio::test]
async fn a_request_retried_after_its_turn_ended_gets_the_saved_text_at_once() {
    // A retry that waited would wait this long, past the client's deadline.
    let cfg = HttpConfig {
        reply_timeout: Duration::from_secs(60),
        ..config()
    };
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, acme) = bound_with_inbox(cfg, inbox.clone()).await;
    assert!(hub.start_session_pump("acme"));
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let body = r#"{"text":"one order","message_id":"r1"}"#;
    let engine = tokio::spawn({
        let acme = acme.clone();
        async move {
            let incoming = bot_recv(&acme).await;
            answer_turn(&acme, &incoming.session, "saved reply").await;
        }
    });
    let (status, first) = request(http.local_addr(), &post("/v1/messages", &auth, body)).await;
    assert_eq!(status, 200, "{first}");
    timeout(T, engine).await.expect("in time").expect("joined");
    assert_eq!(inbox.rows(), [(nscore::Via::Http, Row::Done)]);

    let (status, again) = request(http.local_addr(), &post("/v1/messages", &auth, body)).await;
    assert_eq!(status, 200, "{again}");
    let answered: serde_json::Value = serde_json::from_str(&again).expect("a JSON body");
    assert_eq!(answered["text"], "saved reply");
    assert_eq!(answered["session"], acme_u1().0);
    assert!(nothing_received(&acme).await, "nothing ran again");
    assert_eq!(inbox.len(), 1, "stored once");
}

/// Q19: a request sent again after its message was given up, with no reply
/// on record, is told so (409) and nothing runs.
#[tokio::test]
async fn a_request_retried_after_its_message_was_given_up_is_a_409() {
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    let taken = hub
        .take_in(
            "acme",
            nscore::Via::Http,
            Incoming::text(acme_u1(), "one order".into()),
            Some("r1"),
        )
        .await
        .expect("stored");
    assert!(
        matches!(taken, nschannel_hub::TakenIn::Stored { .. }),
        "{taken:?}"
    );
    inbox.rows.lock().unwrap()[0].1 = Row::GaveUp(nscore::GaveUp::TooOld);

    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let body = r#"{"text":"one order","message_id":"r1"}"#;
    let (status, refused) = request(http.local_addr(), &post("/v1/messages", &auth, body)).await;
    assert_eq!(status, 409, "{refused}");
    assert!(
        refused.contains(nscore::GaveUp::TooOld.as_str()),
        "{refused}"
    );
    assert!(hub.start_session_pump("acme"));
    assert!(nothing_received(&acme).await, "nothing ran");
    assert_eq!(inbox.len(), 1);
}

/// Q19: a retry waiting with its turn learns from the inbox that the turn
/// ended even when the reply went out before the retry held the session,
/// and gets the saved text well before its deadline.
#[tokio::test]
async fn a_waiting_retry_learns_from_the_inbox_that_its_turn_ended() {
    let cfg = HttpConfig {
        reply_timeout: Duration::from_secs(60),
        ..config()
    };
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, _acme) = bound_with_inbox(cfg, inbox.clone()).await;
    hub.take_in(
        "acme",
        nscore::Via::Http,
        Incoming::text(acme_u1(), "one order".into()),
        Some("r1"),
    )
    .await
    .expect("stored");
    // Handed over: its turn is running.
    inbox.rows.lock().unwrap()[0].1 = Row::Queued;
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let addr = http.local_addr();
    let retry = tokio::spawn(async move {
        let body = r#"{"text":"one order","message_id":"r1"}"#;
        request(addr, &post("/v1/messages", &auth, body)).await
    });
    until("the retry's lookup", || {
        inbox.outcomes.load(Ordering::SeqCst) >= 2
    })
    .await;

    // The turn's reply reached nobody this retry holds, and was saved.
    {
        let mut rows = inbox.rows.lock().unwrap();
        rows[0].1 = Row::Done;
        rows[0].2 = Some("saved meanwhile".into());
    }
    let (status, body) = timeout(T, retry).await.expect("in time").expect("joined");
    assert_eq!(status, 200, "{body}");
    let answered: serde_json::Value = serde_json::from_str(&body).expect("a JSON body");
    assert_eq!(answered["text"], "saved meanwhile");
}

/// The replies nobody saw on acme/web/u1, as a window attaching would read
/// them.
async fn undelivered_on_u1(inbox: &SessionInbox) -> Vec<(InboxRowId, String)> {
    inbox
        .undelivered(nscore::SESSION_PLATFORM, "acme", &acme_u1().0)
        .await
        .expect("read")
}

/// S8: the first request gives up with a 504, its reply finds no window and
/// is saved as not delivered; the retry gets it (200) and settles it, so no
/// later window or socket on the session gets it again.
#[tokio::test]
async fn a_retry_answered_with_a_reply_nobody_saw_settles_it() {
    let cfg = HttpConfig {
        reply_timeout: Duration::from_millis(300),
        ..config()
    };
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, acme) = bound_with_inbox(cfg, inbox.clone()).await;
    assert!(hub.start_session_pump("acme"));
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let body = r#"{"text":"one order","message_id":"r1"}"#;
    let first = tokio::spawn({
        let addr = http.local_addr();
        let auth = auth.clone();
        async move { request(addr, &post("/v1/messages", &auth, body)).await }
    });
    let incoming = bot_recv(&acme).await;
    let (status, timed_out) = timeout(T, first).await.expect("in time").expect("joined");
    assert_eq!(status, 504, "{timed_out}");

    answer_turn(&acme, &incoming.session, "nobody saw this").await;
    until("the reply saved as not delivered", || {
        inbox.rows()
            == [(
                nscore::Via::Http,
                Row::GaveUp(nscore::GaveUp::ReplyNotDelivered),
            )]
    })
    .await;
    assert_eq!(undelivered_on_u1(&inbox).await.len(), 1);

    let (status, again) = request(http.local_addr(), &post("/v1/messages", &auth, body)).await;
    assert_eq!(status, 200, "{again}");
    let answered: serde_json::Value = serde_json::from_str(&again).expect("a JSON body");
    assert_eq!(answered["text"], "nobody saw this");
    assert_eq!(undelivered_on_u1(&inbox).await, []);
    assert_eq!(inbox.rows(), [(nscore::Via::Http, Row::Done)]);
}

/// S8: a retry of a message whose reply was delivered gets the saved text
/// and changes nothing in the inbox.
#[tokio::test]
async fn a_retry_answered_with_a_delivered_reply_changes_nothing() {
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, _acme) = bound_with_inbox(config(), inbox.clone()).await;
    hub.take_in(
        "acme",
        nscore::Via::Http,
        Incoming::text(acme_u1(), "one order".into()),
        Some("r1"),
    )
    .await
    .expect("stored");
    {
        let mut rows = inbox.rows.lock().unwrap();
        rows[0].1 = Row::Done;
        rows[0].2 = Some("seen already".into());
    }
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let body = r#"{"text":"one order","message_id":"r1"}"#;
    let (status, again) = request(http.local_addr(), &post("/v1/messages", &auth, body)).await;
    assert_eq!(status, 200, "{again}");
    let answered: serde_json::Value = serde_json::from_str(&again).expect("a JSON body");
    assert_eq!(answered["text"], "seen already");
    assert_eq!(inbox.rows(), [(nscore::Via::Http, Row::Done)]);
    assert_eq!(
        inbox.rows.lock().unwrap()[0].2.as_deref(),
        Some("seen already")
    );
    assert_eq!(undelivered_on_u1(&inbox).await, []);
}

/// S8: a retry waiting with its turn that learns on a recheck that the
/// reply went to nobody gets it (200) and settles it.
#[tokio::test]
async fn a_waiting_retry_that_learns_its_reply_went_to_nobody_settles_it() {
    let cfg = HttpConfig {
        reply_timeout: Duration::from_secs(60),
        ..config()
    };
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, _acme) = bound_with_inbox(cfg, inbox.clone()).await;
    hub.take_in(
        "acme",
        nscore::Via::Http,
        Incoming::text(acme_u1(), "one order".into()),
        Some("r1"),
    )
    .await
    .expect("stored");
    // Handed over: its turn is running.
    inbox.rows.lock().unwrap()[0].1 = Row::Queued;
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let addr = http.local_addr();
    let retry = tokio::spawn(async move {
        let body = r#"{"text":"one order","message_id":"r1"}"#;
        request(addr, &post("/v1/messages", &auth, body)).await
    });
    until("the retry's lookup", || {
        inbox.outcomes.load(Ordering::SeqCst) >= 2
    })
    .await;

    // The turn's reply reached no window and was saved as not delivered.
    {
        let mut rows = inbox.rows.lock().unwrap();
        rows[0].1 = Row::GaveUp(nscore::GaveUp::ReplyNotDelivered);
        rows[0].2 = Some("nobody saw this".into());
    }
    let (status, body) = timeout(T, retry).await.expect("in time").expect("joined");
    assert_eq!(status, 200, "{body}");
    let answered: serde_json::Value = serde_json::from_str(&body).expect("a JSON body");
    assert_eq!(answered["text"], "nobody saw this");
    assert_eq!(undelivered_on_u1(&inbox).await, []);
    assert_eq!(inbox.rows(), [(nscore::Via::Http, Row::Done)]);
}

/// S11: the 33rd unfinished message of a session over `POST` is `429`, and
/// nothing of it is stored.
#[tokio::test]
async fn the_33rd_unfinished_request_is_a_429_and_nothing_is_stored() {
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, _acme) = bound_with_inbox(config(), inbox.clone()).await;
    fill_to_the_cap(&hub).await;
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let (status, body) = request(
        http.local_addr(),
        &post("/v1/messages", &auth, r#"{"text":"one too many"}"#),
    )
    .await;
    assert_eq!(status, 429, "{body}");
    assert!(body.contains("busy"), "{body}");
    assert_eq!(inbox.len(), 32);
}

/// S11: the 33rd unfinished message from a window gets the busy frame on
/// that window, nothing of it is stored, and the window stays open.
#[tokio::test]
async fn the_33rd_unfinished_window_message_gets_the_busy_frame_and_nothing_is_stored() {
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    fill_to_the_cap(&hub).await;
    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    window.say("one too many").await;

    let (opcode, payload) = window.frame().await.expect("a frame");
    assert_eq!(opcode, 0x1);
    let refused: serde_json::Value = serde_json::from_slice(&payload).expect("a JSON frame");
    assert_eq!(refused["code"], 429);
    assert_eq!(refused["session"], acme_u1().0);
    assert!(refused["error"]
        .as_str()
        .expect("an error")
        .contains("busy"));
    assert!(refused.get("text").is_none(), "not drawn as a reply");
    assert_eq!(inbox.len(), 32);

    // Still open: a reply to the session reaches it.
    answer_turn(&acme, &acme_u1(), "still here").await;
    assert_eq!(window.reply().await.as_deref(), Some("still here"));
}

/// S11: the 33rd unfinished message from a socket gets the busy line on
/// that socket, nothing of it is stored, and the socket stays open.
#[tokio::test]
async fn the_33rd_unfinished_socket_message_gets_the_busy_line_and_nothing_is_stored() {
    let inbox = SessionInbox::new();
    let (_http, tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    fill_to_the_cap(&hub).await;
    let (mut desktop, mut w) = socket_u1(&tcp).await;
    w.write_all(b"{\"text\":\"one too many\"}\n")
        .await
        .expect("write");

    let mut line = String::new();
    timeout(T, desktop.read_line(&mut line))
        .await
        .expect("a line in time")
        .expect("read");
    let refused: serde_json::Value = serde_json::from_str(&line).expect("a JSON line");
    assert_eq!(refused["code"], 429);
    assert_eq!(refused["session"], acme_u1().0);
    assert!(refused["error"]
        .as_str()
        .expect("an error")
        .contains("busy"));
    assert!(refused.get("text").is_none(), "not drawn as a reply");
    assert_eq!(inbox.len(), 32);

    answer_turn(&acme, &acme_u1(), "still here").await;
    line.clear();
    timeout(T, desktop.read_line(&mut line))
        .await
        .expect("a line in time")
        .expect("read");
    let reply: serde_json::Value = serde_json::from_str(&line).expect("a reply object");
    assert_eq!(reply["text"], "still here");
}

// ------------------------------------------------- missed replies on attach

/// Runs one turn per `(said, reply)` on acme/web/u1 with no window holding
/// the session: each reply marks its row as not delivered. Starts acme's
/// session pump.
async fn replies_nobody_saw(hub: &Hub, acme: &BotChannel, turns: &[(&str, &str)]) {
    assert!(hub.start_session_pump("acme"));
    for (said, reply) in turns {
        hub.take_in(
            "acme",
            nscore::Via::Web,
            Incoming::text(acme_u1(), said.to_string()),
            None,
        )
        .await
        .expect("stored");
        let incoming = bot_recv(acme).await;
        assert_eq!(incoming.text, *said);
        answer_turn(acme, &incoming.session, reply).await;
    }
}

/// Waits until `windows` ways in hold acme/web/u1, counted by attaching a
/// probe that reads no missed replies and lets go at once.
async fn attached(hub: &Hub, windows: usize) {
    until("the window to attach", || {
        hub.attach(&acme_u1()).0.holders() == windows + 1
    })
    .await;
}

/// True when the window is sent nothing within `QUIET`.
async fn window_quiet(window: &mut WebClient) -> bool {
    timeout(QUIET, window.frame()).await.is_err()
}

/// D6: a window that attaches after a reply nobody saw is sent it, once, as
/// a plain reply, and its row is done.
#[tokio::test]
async fn a_window_that_attaches_after_a_reply_nobody_saw_gets_it_once() {
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    replies_nobody_saw(&hub, &acme, &[("hi", "nobody saw this")]).await;
    assert_eq!(
        inbox.rows(),
        [(
            nscore::Via::Web,
            Row::GaveUp(nscore::GaveUp::ReplyNotDelivered)
        )]
    );

    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    let line = window.raw_reply().await.expect("the missed reply");
    let reply: serde_json::Value = serde_json::from_str(&line).expect("a reply object");
    assert_eq!(reply["text"], "nobody saw this");
    assert_eq!(reply["session"], acme_u1().0);
    assert!(window_quiet(&mut window).await, "sent once");
    assert_eq!(inbox.rows(), [(nscore::Via::Web, Row::Done)]);
}

/// D6: a second window, attaching after the first was given the missed
/// reply, is not given it again: the first thing it hears is a later live
/// reply.
#[tokio::test]
async fn a_second_window_gets_no_missed_reply_the_first_was_given() {
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    replies_nobody_saw(&hub, &acme, &[("hi", "nobody saw this")]).await;
    let mut first = WebClient::open(http.local_addr(), None).await;
    first.hello(&token(ACME, "acme", "u1")).await;
    assert_eq!(first.reply().await.as_deref(), Some("nobody saw this"));

    let mut second = WebClient::open(http.local_addr(), None).await;
    second.hello(&token(ACME, "acme", "u1")).await;
    attached(&hub, 2).await;
    answer_turn(&acme, &acme_u1(), "later").await;
    assert_eq!(second.reply().await.as_deref(), Some("later"));
    assert_eq!(first.reply().await.as_deref(), Some("later"));
}

/// Hazard 13: a reply that found no window and is being marked while a
/// window attaches reaches that window once: not lost because the window
/// read the inbox before the mark, and not twice.
#[tokio::test]
async fn a_reply_delivered_while_the_window_attaches_arrives_once() {
    let inbox = Arc::new(SessionInbox {
        held: Some(tokio::sync::Semaphore::new(0)),
        ..SessionInbox::default()
    });
    let (http, _tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    assert!(hub.start_session_pump("acme"));
    hub.take_in(
        "acme",
        nscore::Via::Web,
        Incoming::text(acme_u1(), "hi".into()),
        None,
    )
    .await
    .expect("stored");
    let session = bot_recv(&acme).await.session;
    let replying = tokio::spawn({
        let acme = acme.clone();
        async move { answer_turn(&acme, &session, "in flight").await }
    });
    until("the reply to be marked", || {
        inbox.replying.load(Ordering::SeqCst) == 1
    })
    .await;

    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    attached(&hub, 1).await;
    inbox.held.as_ref().expect("held").add_permits(1);
    timeout(T, replying)
        .await
        .expect("in time")
        .expect("joined");

    assert_eq!(window.reply().await.as_deref(), Some("in flight"));
    assert!(window_quiet(&mut window).await, "sent once");
    assert_eq!(inbox.rows(), [(nscore::Via::Web, Row::Done)]);
}

/// D6: a socket that attaches after a reply nobody saw is sent it as a plain
/// reply line, once, and its row is done.
#[tokio::test]
async fn a_socket_gets_its_missed_reply_the_same_way() {
    let inbox = SessionInbox::new();
    let (_http, tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    replies_nobody_saw(&hub, &acme, &[("hi", "nobody saw this")]).await;

    let (mut desktop, _w) = socket_u1(&tcp).await;
    let mut line = String::new();
    timeout(T, desktop.read_line(&mut line))
        .await
        .expect("a line in time")
        .expect("read");
    let reply: serde_json::Value = serde_json::from_str(&line).expect("a reply object");
    assert_eq!(reply["text"], "nobody saw this");
    assert_eq!(reply["session"], acme_u1().0);
    assert!(reply.get("elements").is_none(), "text only");
    line.clear();
    assert!(
        timeout(QUIET, desktop.read_line(&mut line)).await.is_err(),
        "sent once: {line}"
    );
    assert_eq!(inbox.rows(), [(nscore::Via::Web, Row::Done)]);
}

/// D6: two missed replies arrive in the order their turns ran, and both
/// before the reply of a turn that starts after the attach.
#[tokio::test]
async fn two_missed_replies_arrive_in_order_before_a_later_turns_reply() {
    let inbox = SessionInbox::new();
    let (http, _tcp, hub, acme) = bound_with_inbox(config(), inbox.clone()).await;
    replies_nobody_saw(&hub, &acme, &[("one", "first"), ("two", "second")]).await;

    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    attached(&hub, 1).await;
    hub.take_in(
        "acme",
        nscore::Via::Web,
        Incoming::text(acme_u1(), "three".into()),
        None,
    )
    .await
    .expect("stored");
    assert_eq!(bot_recv(&acme).await.text, "three");
    answer_turn(&acme, &acme_u1(), "third").await;

    for expected in ["first", "second", "third"] {
        assert_eq!(window.reply().await.as_deref(), Some(expected));
    }
    assert_eq!(
        inbox.rows(),
        [
            (nscore::Via::Web, Row::Done),
            (nscore::Via::Web, Row::Done),
            (nscore::Via::Web, Row::Done)
        ]
    );
}

/// D6: a hub without an inbox keeps no missed replies, so a window
/// attaching after a reply nobody saw is sent nothing on attach: the first
/// thing it hears is a later live reply.
#[tokio::test]
async fn a_hub_without_an_inbox_sends_nothing_on_attach() {
    let (http, hub, opened) = bound(Vec::new()).await;
    let acme = opened.acme;
    answer_turn(&acme, &acme_u1(), "nobody saw this").await;

    let mut window = WebClient::open(http.local_addr(), None).await;
    window.hello(&token(ACME, "acme", "u1")).await;
    attached(&hub, 1).await;
    answer_turn(&acme, &acme_u1(), "later").await;
    assert_eq!(window.reply().await.as_deref(), Some("later"));
}

/// A `message_id` that is empty, over 128 bytes or holds a control character
/// is a bad request (400), and nothing of the message is stored.
#[tokio::test]
async fn a_bad_message_id_is_a_400_and_nothing_is_stored() {
    let inbox = SessionInbox::new();
    let (http, _tcp, _hub, _acme) = bound_with_inbox(config(), inbox.clone()).await;
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let long = "a".repeat(129);
    for id in ["", long.as_str(), "r\\u00011"] {
        let body = format!(r#"{{"text":"one order","message_id":"{id}"}}"#);
        let (status, refused) =
            request(http.local_addr(), &post("/v1/messages", &auth, &body)).await;
        assert_eq!(status, 400, "{id:?}: {refused}");
    }
    assert_eq!(inbox.len(), 0);
}

// ------------------------------------------------------------ conversations

use nscore::{
    ConversationCaps, ConversationId, ConversationRecord, ConversationState, Conversations,
};
use nsidentity::ConversationResolver;

/// acme/web/u1's conversations as the resolver reads them: `c1` and `c2`
/// open, `c3` closed, nothing else. Only `state` is ever asked.
struct Registry;

#[async_trait]
impl Conversations for Registry {
    async fn open(
        &self,
        _: &SessionId,
        _: Option<&str>,
        _: Timestamp,
        _: ConversationCaps,
    ) -> Result<nscore::Opened, StoreError> {
        Err(StoreError::Io("a hello never opens".into()))
    }

    async fn list(&self, _: &SessionId) -> Result<Vec<ConversationRecord>, StoreError> {
        Err(StoreError::Io("a hello never lists".into()))
    }

    async fn state(
        &self,
        owner: &SessionId,
        conversation: &ConversationId,
    ) -> Result<Option<ConversationState>, StoreError> {
        Ok(match (owner.0.as_str(), conversation.as_str()) {
            ("acme/web/u1", "c1" | "c2") => Some(ConversationState::Open),
            ("acme/web/u1", "c3") => Some(ConversationState::Closed),
            _ => None,
        })
    }

    async fn close(
        &self,
        _: &SessionId,
        _: &ConversationId,
        _: Timestamp,
    ) -> Result<bool, StoreError> {
        Err(StoreError::Io("a hello never closes".into()))
    }
}

/// The HTTP way in on `hub`, its hellos and requests allowed to name one of
/// acme/web/u1's conversations, checked against [`Registry`], as serve
/// wraps its resolver.
async fn bound_conversations(hub: Arc<Hub>) -> Arc<HttpChannel> {
    let resolver = ConversationResolver::new(verifier(ACME, &["acme"]), Arc::new(Registry));
    HttpChannel::bind_on(hub, config(), Arc::new(resolver), Vec::new())
        .await
        .expect("bind http")
}

impl WebClient {
    /// A hello naming `conversation`.
    async fn hello_in(&mut self, token: &str, conversation: &str) {
        self.send(&serde_json::json!({ "token": token, "conversation": conversation }).to_string())
            .await;
    }
}

/// K5a: one token, two conversations: each window's messages run in its own
/// session, and each reply comes back on its own window.
#[tokio::test]
async fn two_conversations_of_one_token_are_two_sessions_with_their_own_replies() {
    let hub = Hub::new();
    let acme = open(&hub, "acme");
    let http = bound_conversations(hub).await;
    let mut one = WebClient::open(http.local_addr(), None).await;
    let mut two = WebClient::open(http.local_addr(), None).await;
    one.hello_in(&token(ACME, "acme", "u1"), "c1").await;
    two.hello_in(&token(ACME, "acme", "u1"), "c2").await;
    one.say("in c1").await;
    two.say("in c2").await;

    let mut got = [bot_recv(&acme).await, bot_recv(&acme).await];
    got.sort_by(|x, y| x.session.0.cmp(&y.session.0));
    assert_eq!(got[0].session.0, "acme/web/u1/c1");
    assert_eq!(got[0].text, "in c1");
    assert_eq!(got[1].session.0, "acme/web/u1/c2");
    assert_eq!(got[1].text, "in c2");

    acme.send(&got[1].session, "r2").await.expect("send");
    acme.send(&got[0].session, "r1").await.expect("send");
    assert_eq!(one.reply().await.as_deref(), Some("r1"));
    assert_eq!(two.reply().await.as_deref(), Some("r2"));
}

/// K5a: a reply in a conversation reaches no window of the customer's
/// default conversation, and the other way round.
#[tokio::test]
async fn a_reply_in_one_conversation_reaches_no_window_of_the_other() {
    let hub = Hub::new();
    let acme = open(&hub, "acme");
    let http = bound_conversations(hub).await;
    let mut default = WebClient::open(http.local_addr(), None).await;
    let mut c1 = WebClient::open(http.local_addr(), None).await;
    default.hello(&token(ACME, "acme", "u1")).await;
    c1.hello_in(&token(ACME, "acme", "u1"), "c1").await;
    // Each has attached once its message has reached the bot.
    default.say("in the default").await;
    c1.say("in c1").await;
    bot_recv(&acme).await;
    bot_recv(&acme).await;

    acme.send(&SessionId("acme/web/u1/c1".into()), "for c1")
        .await
        .expect("send");
    assert_eq!(c1.reply().await.as_deref(), Some("for c1"));
    assert!(
        window_quiet(&mut default).await,
        "c1's reply never reached the default"
    );

    acme.send(&acme_u1(), "for the default")
        .await
        .expect("send");
    assert_eq!(default.reply().await.as_deref(), Some("for the default"));
    assert!(
        window_quiet(&mut c1).await,
        "the default's reply never reached c1"
    );
}

/// K5a: a window whose genuine token names a conversation that is not open
/// (unknown or closed) is closed with 4004; a bad token naming an open one
/// gets the flat 4001.
#[tokio::test]
async fn a_window_naming_an_unknown_conversation_is_closed_4004_and_a_bad_token_4001() {
    let hub = Hub::new();
    let acme = open(&hub, "acme");
    let http = bound_conversations(hub).await;
    for named in ["c9", "c3"] {
        let mut window = WebClient::open(http.local_addr(), None).await;
        window.hello_in(&token(ACME, "acme", "u1"), named).await;
        assert_eq!(window.close_code().await, Some(4004), "{named}");
    }
    let mut window = WebClient::open(http.local_addr(), None).await;
    window
        .hello_in(&token(b"not-the-key", "acme", "u1"), "c1")
        .await;
    assert_eq!(window.close_code().await, Some(4001));
    assert!(nothing_received(&acme).await, "nothing reached the bot");
}

/// K5a: a request whose genuine token names a conversation that is not open
/// (unknown or closed) is a 404 saying so; a bad token naming an open one is
/// the flat 401.
#[tokio::test]
async fn a_post_naming_an_unknown_conversation_is_a_404_and_a_bad_token_a_401() {
    let hub = Hub::new();
    let acme = open(&hub, "acme");
    let http = bound_conversations(hub).await;
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    for named in ["c9", "c3"] {
        let body = format!(r#"{{"text":"hello","conversation":"{named}"}}"#);
        let (status, refused) =
            request(http.local_addr(), &post("/v1/messages", &auth, &body)).await;
        assert_eq!(status, 404, "{named}: {refused}");
        let refused: serde_json::Value = serde_json::from_str(&refused).expect("a JSON body");
        assert_eq!(refused["error"], "no such conversation", "{named}");
    }
    let bad = format!(
        "authorization: Bearer {}\r\n",
        token(b"not-the-key", "acme", "u1")
    );
    let (status, refused) = request(
        http.local_addr(),
        &post(
            "/v1/messages",
            &bad,
            r#"{"text":"hello","conversation":"c1"}"#,
        ),
    )
    .await;
    assert_eq!(status, 401, "{refused}");
    assert!(nothing_received(&acme).await, "nothing reached the bot");
}

/// K5a, D4: a `message_id` already answered in the default conversation is
/// a new message in `c1`, run and answered there; sent again in `c1`, it is
/// that conversation's retry and gets `c1`'s saved reply.
#[tokio::test]
async fn a_retried_message_id_is_per_conversation() {
    let inbox = SessionInbox::new();
    let hub = Hub::with_inbox(inbox.clone());
    let acme = open(&hub, "acme");
    let http = bound_conversations(hub.clone()).await;
    assert!(hub.start_session_pump("acme"));
    let auth = format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"));
    let default = r#"{"text":"one order","message_id":"r1"}"#;
    let in_c1 = r#"{"text":"one order","message_id":"r1","conversation":"c1"}"#;
    // Answers each turn with the session it ran in.
    let engine = tokio::spawn({
        let acme = acme.clone();
        async move {
            for _ in 0..2 {
                let incoming = bot_recv(&acme).await;
                let text = format!("answered in {}", incoming.session.0);
                answer_turn(&acme, &incoming.session, &text).await;
            }
        }
    });

    for (body, session) in [(default, "acme/web/u1"), (in_c1, "acme/web/u1/c1")] {
        let (status, answered) =
            request(http.local_addr(), &post("/v1/messages", &auth, body)).await;
        assert_eq!(status, 200, "{answered}");
        let answered: serde_json::Value = serde_json::from_str(&answered).expect("a JSON body");
        assert_eq!(answered["session"], session);
        assert_eq!(answered["text"], format!("answered in {session}"));
    }
    timeout(T, engine).await.expect("in time").expect("joined");
    assert_eq!(inbox.len(), 2, "one message per conversation");

    let (status, again) = request(http.local_addr(), &post("/v1/messages", &auth, in_c1)).await;
    assert_eq!(status, 200, "{again}");
    let again: serde_json::Value = serde_json::from_str(&again).expect("a JSON body");
    assert_eq!(again["text"], "answered in acme/web/u1/c1");
    assert!(nothing_received(&acme).await, "the retry ran nothing");
    assert_eq!(inbox.len(), 2);
}

// ------------------------------------------------- K5b: list, start, close

use nschannel_http::CONVERSATIONS_PATH;

/// One started conversation: `(owner, seq, title, created, state)`.
type Started = (SessionId, u64, Option<String>, Timestamp, ConversationState);

/// The registry kept in memory the way the store keeps it: per owner, ids
/// `c{seq}` never reused, closed rows kept, the open and total caps checked
/// inside `open`. While `stale` is set, `state` reports every row open, as a
/// hello resolved just before a close read it.
#[derive(Default)]
struct MemRegistry {
    /// `(owner, seq, title, created, state)`, in the order started.
    rows: std::sync::Mutex<Vec<Started>>,
    stale: AtomicBool,
}

impl MemRegistry {
    fn new() -> Arc<MemRegistry> {
        Arc::new(MemRegistry::default())
    }

    fn len(&self) -> usize {
        self.rows.lock().unwrap().len()
    }
}

#[async_trait]
impl Conversations for MemRegistry {
    async fn open(
        &self,
        owner: &SessionId,
        title: Option<&str>,
        now: Timestamp,
        caps: ConversationCaps,
    ) -> Result<nscore::Opened, StoreError> {
        let mut rows = self.rows.lock().unwrap();
        let mine: Vec<_> = rows.iter().filter(|r| r.0 == *owner).collect();
        if mine.len() >= caps.total {
            return Ok(nscore::Opened::TooMany { cap: caps.total });
        }
        let open = mine
            .iter()
            .filter(|r| r.4 == ConversationState::Open)
            .count();
        if open >= caps.open {
            return Ok(nscore::Opened::TooManyOpen { cap: caps.open });
        }
        let seq = mine.iter().map(|r| r.1).max().unwrap_or(0) + 1;
        let id = ConversationId::parse(&format!("c{seq}")).unwrap();
        rows.push((
            owner.clone(),
            seq,
            title.map(str::to_owned),
            now,
            ConversationState::Open,
        ));
        Ok(nscore::Opened::New(ConversationRecord {
            session: owner.in_conversation(&id).unwrap(),
            conversation: Some(id),
            title: title.map(str::to_owned),
            created: Some(now),
            last_activity: Some(now),
            state: ConversationState::Open,
        }))
    }

    async fn list(&self, owner: &SessionId) -> Result<Vec<ConversationRecord>, StoreError> {
        let rows = self.rows.lock().unwrap();
        let default = ConversationRecord {
            session: owner.clone(),
            conversation: None,
            title: None,
            created: None,
            last_activity: None,
            state: ConversationState::Open,
        };
        let open = rows
            .iter()
            .rev()
            .filter(|r| r.0 == *owner && r.4 == ConversationState::Open)
            .map(|r| {
                let id = ConversationId::parse(&format!("c{}", r.1)).unwrap();
                ConversationRecord {
                    session: owner.in_conversation(&id).unwrap(),
                    conversation: Some(id),
                    title: r.2.clone(),
                    created: Some(r.3),
                    last_activity: Some(r.3),
                    state: r.4,
                }
            });
        Ok(std::iter::once(default).chain(open).collect())
    }

    async fn state(
        &self,
        owner: &SessionId,
        conversation: &ConversationId,
    ) -> Result<Option<ConversationState>, StoreError> {
        let stale = self.stale.load(Ordering::SeqCst);
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.0 == *owner && format!("c{}", r.1) == conversation.as_str())
            .map(|r| if stale { ConversationState::Open } else { r.4 }))
    }

    async fn close(
        &self,
        owner: &SessionId,
        conversation: &ConversationId,
        _: Timestamp,
    ) -> Result<bool, StoreError> {
        let mut rows = self.rows.lock().unwrap();
        let row = rows.iter_mut().find(|r| {
            r.0 == *owner
                && format!("c{}", r.1) == conversation.as_str()
                && r.4 == ConversationState::Open
        });
        Ok(match row {
            Some(row) => {
                row.4 = ConversationState::Closed;
                true
            }
            None => false,
        })
    }
}

/// The HTTP way in on `hub` with `registry` behind the conversation routes,
/// and hellos checked against it, as serve binds it.
async fn bound_registry(
    hub: Arc<Hub>,
    inner: Arc<dyn IdentityResolver<Hello>>,
    registry: Arc<MemRegistry>,
) -> Arc<HttpChannel> {
    let resolver = ConversationResolver::new(inner, registry.clone());
    HttpChannel::bind_with(
        hub,
        config(),
        Arc::new(resolver),
        Vec::new(),
        Some(registry),
    )
    .await
    .expect("bind http")
}

/// acme/web/u1's bearer header.
fn u1_auth() -> String {
    format!("authorization: Bearer {}\r\n", token(ACME, "acme", "u1"))
}

fn get_request(path: &str, headers: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nconnection: close\r\n{headers}\r\n")
}

/// `GET /v1/conversations` as JSON.
async fn listed(addr: SocketAddr, auth: &str) -> Vec<serde_json::Value> {
    let (status, body) = request(addr, &get_request(CONVERSATIONS_PATH, auth)).await;
    assert_eq!(status, 200, "{body}");
    let body: serde_json::Value = serde_json::from_str(&body).expect("a JSON body");
    body["conversations"].as_array().expect("a list").clone()
}

/// `POST /v1/conversations` with `body`: the status and the JSON answer.
async fn started(addr: SocketAddr, auth: &str, body: &str) -> (u16, serde_json::Value) {
    let (status, answer) = request(addr, &post(CONVERSATIONS_PATH, auth, body)).await;
    (
        status,
        serde_json::from_str(&answer).expect("a JSON answer"),
    )
}

/// `POST /v1/conversations/{id}/close`: the status.
async fn closed(addr: SocketAddr, auth: &str, id: &str) -> u16 {
    let path = format!("{CONVERSATIONS_PATH}/{id}/close");
    request(addr, &post(&path, auth, "")).await.0
}

/// K5b: list, start, close, list: the default first and always there, the
/// started one listed with its title until it is closed.
#[tokio::test]
async fn conversations_are_listed_started_and_closed_over_http() {
    let hub = Hub::new();
    let _acme = open(&hub, "acme");
    let http = bound_registry(hub, verifier(ACME, &["acme"]), MemRegistry::new()).await;
    let addr = http.local_addr();

    let before = listed(addr, &u1_auth()).await;
    assert_eq!(before.len(), 1);
    assert_eq!(before[0]["conversation"], serde_json::Value::Null);
    assert_eq!(before[0]["session"], "acme/web/u1");
    assert_eq!(before[0]["state"], "open");

    let (status, c1) = started(addr, &u1_auth(), r#"{"title":"Order 1001"}"#).await;
    assert_eq!(status, 201, "{c1}");
    assert_eq!(c1["conversation"], "c1");
    assert_eq!(c1["session"], "acme/web/u1/c1");
    assert_eq!(c1["title"], "Order 1001");
    assert_eq!(c1["state"], "open");

    let during = listed(addr, &u1_auth()).await;
    assert_eq!(during.len(), 2);
    assert_eq!(during[0]["conversation"], serde_json::Value::Null);
    assert_eq!(during[1]["conversation"], "c1");

    assert_eq!(closed(addr, &u1_auth(), "c1").await, 204);
    let after = listed(addr, &u1_auth()).await;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0]["conversation"], serde_json::Value::Null);
}

/// K5b: a closed, an unknown and a malformed id, and the default
/// conversation (which has none), are each `404` to close.
#[tokio::test]
async fn closing_a_closed_unknown_or_default_conversation_is_404() {
    let hub = Hub::new();
    let _acme = open(&hub, "acme");
    let http = bound_registry(hub, verifier(ACME, &["acme"]), MemRegistry::new()).await;
    let addr = http.local_addr();
    assert_eq!(started(addr, &u1_auth(), "").await.0, 201);
    assert_eq!(closed(addr, &u1_auth(), "c1").await, 204);
    for id in ["c1", "c9", "C1", ""] {
        assert_eq!(closed(addr, &u1_auth(), id).await, 404, "{id:?}");
    }
}

/// K5b: no token, or a token that does not verify, is the flat `401`, and
/// nothing is started.
#[tokio::test]
async fn a_conversations_request_with_no_or_a_bad_token_is_401() {
    let hub = Hub::new();
    let _acme = open(&hub, "acme");
    let registry = MemRegistry::new();
    let http = bound_registry(hub, verifier(ACME, &["acme"]), registry.clone()).await;
    let addr = http.local_addr();
    let bad = format!(
        "authorization: Bearer {}\r\n",
        token(b"not-the-key", "acme", "u1")
    );
    for auth in ["", bad.as_str()] {
        assert_eq!(
            request(addr, &get_request(CONVERSATIONS_PATH, auth))
                .await
                .0,
            401
        );
        assert_eq!(started(addr, auth, "").await.0, 401);
        assert_eq!(closed(addr, auth, "c1").await, 401);
    }
    assert_eq!(registry.len(), 0);
}

/// K5b (Q12): the shared token is right but proves nobody, so it has no
/// conversations: `403`, and nothing is started.
#[tokio::test]
async fn a_conversations_request_under_the_shared_token_is_403() {
    let hub = Hub::new();
    let _acme = open(&hub, "acme");
    let registry = MemRegistry::new();
    let shared = Arc::new(nsidentity::SharedTokenResolver::new("dev-token", "acme"));
    let http = bound_registry(hub, shared, registry.clone()).await;
    let addr = http.local_addr();
    let auth = "authorization: Bearer dev-token\r\n";
    assert_eq!(
        request(addr, &get_request(CONVERSATIONS_PATH, auth))
            .await
            .0,
        403
    );
    assert_eq!(started(addr, auth, "").await.0, 403);
    assert_eq!(registry.len(), 0);
}

/// K5b: a way in bound with no registry serves no conversation routes.
#[tokio::test]
async fn the_conversations_routes_are_404_without_a_registry() {
    let (http, _hub, _opened) = bound(Vec::new()).await;
    let addr = http.local_addr();
    assert_eq!(
        request(addr, &get_request(CONVERSATIONS_PATH, &u1_auth()))
            .await
            .0,
        404
    );
    assert_eq!(started(addr, &u1_auth(), "").await.0, 404);
    assert_eq!(closed(addr, &u1_auth(), "c1").await, 404);
}

/// K5b: a bot with no queue (a removed bot whose token still verifies) gets
/// `503` and no new rows.
#[tokio::test]
async fn a_conversations_request_for_a_bot_with_no_queue_is_503() {
    let hub = Hub::new();
    let _acme = open(&hub, "acme");
    let registry = MemRegistry::new();
    let http = bound_registry(hub, verifier(ACME, &["acme", "beta"]), registry.clone()).await;
    let addr = http.local_addr();
    let beta = format!("authorization: Bearer {}\r\n", token(ACME, "beta", "u1"));
    assert_eq!(
        request(addr, &get_request(CONVERSATIONS_PATH, &beta))
            .await
            .0,
        503
    );
    assert_eq!(started(addr, &beta, "").await.0, 503);
    assert_eq!(registry.len(), 0);
}

/// K5b (Q4): the 21st open conversation is `409` with the cap, and is not
/// started.
#[tokio::test]
async fn starting_a_conversation_past_the_open_cap_is_409_with_the_cap() {
    let hub = Hub::new();
    let _acme = open(&hub, "acme");
    let registry = MemRegistry::new();
    let http = bound_registry(hub, verifier(ACME, &["acme"]), registry.clone()).await;
    let addr = http.local_addr();
    for n in 1..=20 {
        let (status, answer) = started(addr, &u1_auth(), "").await;
        assert_eq!(status, 201, "{n}: {answer}");
    }
    let (status, refused) = started(addr, &u1_auth(), "").await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["cap"], 20);
    assert_eq!(registry.len(), 20);
}

/// K5b (Q7): a title holding a newline is `400`, and nothing is started.
#[tokio::test]
async fn a_title_with_a_newline_is_400_and_nothing_is_started() {
    let hub = Hub::new();
    let _acme = open(&hub, "acme");
    let registry = MemRegistry::new();
    let http = bound_registry(hub, verifier(ACME, &["acme"]), registry.clone()).await;
    let (status, refused) =
        started(http.local_addr(), &u1_auth(), r#"{"title":"Order\n1001"}"#).await;
    assert_eq!(status, 400, "{refused}");
    assert_eq!(registry.len(), 0);
}

/// K5b (Q13): closing a conversation ends the window on it, and the
/// window's reconnect is closed with 4004.
#[tokio::test]
async fn a_window_on_a_closed_conversation_is_closed_and_its_reconnect_gets_4004() {
    let hub = Hub::new();
    let acme = open(&hub, "acme");
    let http = bound_registry(hub, verifier(ACME, &["acme"]), MemRegistry::new()).await;
    let addr = http.local_addr();
    assert_eq!(started(addr, &u1_auth(), "").await.0, 201);
    let mut window = WebClient::open(addr, None).await;
    window.hello_in(&token(ACME, "acme", "u1"), "c1").await;
    // Attached once its message has reached the bot.
    window.say("in c1").await;
    assert_eq!(bot_recv(&acme).await.session.0, "acme/web/u1/c1");

    assert_eq!(closed(addr, &u1_auth(), "c1").await, 204);
    assert_eq!(window.reply().await, None, "the window was closed");

    let mut again = WebClient::open(addr, None).await;
    again.hello_in(&token(ACME, "acme", "u1"), "c1").await;
    assert_eq!(again.close_code().await, Some(4004));
}

/// K5b, hazard 5: a request whose hello resolved before the close (the
/// registry still said open) and whose message is taken in after it is
/// `404`, and nothing is stored or run.
#[tokio::test]
async fn a_post_resolved_before_the_close_and_taken_in_after_is_404() {
    let inbox = SessionInbox::new();
    let hub = Hub::with_inbox(inbox.clone());
    let acme = open(&hub, "acme");
    let registry = MemRegistry::new();
    let http = bound_registry(hub.clone(), verifier(ACME, &["acme"]), registry.clone()).await;
    assert!(hub.start_session_pump("acme"));
    let addr = http.local_addr();
    assert_eq!(started(addr, &u1_auth(), "").await.0, 201);
    assert_eq!(closed(addr, &u1_auth(), "c1").await, 204);
    registry.stale.store(true, Ordering::SeqCst);

    let body = r#"{"text":"after the close","conversation":"c1"}"#;
    let (status, refused) = request(addr, &post("/v1/messages", &u1_auth(), body)).await;
    assert_eq!(status, 404, "{refused}");
    let refused: serde_json::Value = serde_json::from_str(&refused).expect("a JSON body");
    assert_eq!(refused["error"], "no such conversation");
    assert_eq!(inbox.len(), 0);
    assert!(nothing_received(&acme).await, "nothing ran");
}

/// K5b, hazard 5 (Q19): a request whose message was stored before its
/// conversation was closed is `409` with the stored message id, not `503`:
/// it is answered into the log and must not be sent again.
#[tokio::test]
async fn a_stored_post_whose_conversation_is_closed_is_409_with_its_message_id() {
    let inbox = SessionInbox::new();
    let hub = Hub::with_inbox(inbox.clone());
    let _acme = open(&hub, "acme");
    let http = bound_registry(hub, verifier(ACME, &["acme"]), MemRegistry::new()).await;
    let addr = http.local_addr();
    assert_eq!(started(addr, &u1_auth(), "").await.0, 201);

    let body = r#"{"text":"before the close","conversation":"c1","message_id":"m1"}"#;
    let waiting =
        tokio::spawn(async move { request(addr, &post("/v1/messages", &u1_auth(), body)).await });
    until("the message to be stored", || inbox.len() == 1).await;
    assert_eq!(closed(addr, &u1_auth(), "c1").await, 204);

    let (status, answer) = timeout(T, waiting).await.expect("in time").expect("joined");
    assert_eq!(status, 409, "{answer}");
    let answer: serde_json::Value = serde_json::from_str(&answer).expect("a JSON body");
    assert_eq!(answer["message_id"], "acme/web/u1/c1:c:m1");
    assert_eq!(
        answer["error"],
        "the conversation was closed; the message is stored and answered into its log"
    );
    assert_eq!(inbox.len(), 1, "the message stays stored");
}
