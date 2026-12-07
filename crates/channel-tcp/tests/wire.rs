//! The wire of `nschannel_tcp`, driven by raw `TcpStream` clients
//! (multi-conversation plan Phase 3, S3.3).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use nschannel_tcp::{BindError, BotChannel, TcpChannel, HELLO_MAX, INBOUND_DEPTH};
use nscore::{Channel, ChannelError, Incoming, SessionId};
use nsidentity::{hmac_sha256, Hello, Hs256Verifier, IdentityResolver, SigningKeys};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// Long enough for a loopback round trip on a loaded box; a test that
/// needs it has already failed.
const T: Duration = Duration::from_secs(5);
/// How long "nothing arrives" is observed for.
const QUIET: Duration = Duration::from_millis(250);

/// A line-oriented client over one socket.
struct Client {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Client {
    async fn connect(addr: SocketAddr) -> Self {
        let stream = timeout(T, TcpStream::connect(addr))
            .await
            .expect("connect in time")
            .expect("connect");
        let (r, w) = stream.into_split();
        Self {
            reader: BufReader::new(r),
            writer: w,
        }
    }

    async fn line(&mut self, s: &str) {
        self.writer
            .write_all(format!("{s}\n").as_bytes())
            .await
            .expect("write");
    }

    async fn hello(&mut self, token: &str, session: &str) {
        let hello = serde_json::json!({"token": token, "session": session});
        self.line(&hello.to_string()).await;
    }

    async fn say(&mut self, text: &str) {
        self.line(&serde_json::json!({"text": text}).to_string())
            .await;
    }

    /// The next line, or `None` once the server has closed the connection.
    /// A reset counts as closed: on Windows a close with bytes still unread
    /// is a reset, and the tests that expect a close have often just sent
    /// something the server never read.
    async fn read(&mut self) -> Option<String> {
        let mut line = String::new();
        match timeout(T, self.reader.read_line(&mut line))
            .await
            .expect("a line or EOF in time")
        {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_string()),
        }
    }

    /// True when neither a line nor a close arrives within `QUIET`.
    async fn quiet(&mut self) -> bool {
        let mut line = String::new();
        timeout(QUIET, self.reader.read_line(&mut line))
            .await
            .is_err()
    }
}

/// The company every shared-token connection speaks for: one process, one
/// token, one tenant.
const LOCAL: &str = "local";

async fn bound(max_connections: usize) -> Arc<TcpChannel> {
    TcpChannel::bind_shared("127.0.0.1:0", "t0k".into(), max_connections, false)
        .await
        .expect("bind loopback")
}

/// Unix seconds the JWT tests pretend it is.
const NOW_SECS: u64 = 1_700_000_000;

fn b64u(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A token this tenant's own backend would have minted.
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

/// A listener whose clients must present a token naming bot `acme`.
async fn bound_jwt(key: &[u8]) -> Arc<TcpChannel> {
    TcpChannel::bind("127.0.0.1:0", verifier(key, &["acme"]), 8, false)
        .await
        .expect("bind loopback")
}

/// True when nothing reaches this company's engine within `QUIET`: its
/// queue was opened and is still empty.
async fn nothing_received(ch: &BotChannel) -> bool {
    timeout(QUIET, ch.recv()).await.is_err()
}

fn sid(s: &str) -> SessionId {
    SessionId(s.into())
}

/// The company's one signing key, whichever bot a token names.
const ACME: &[u8] = b"acme-signing-key";

/// A listener two bots' clients present tokens to.
async fn bound_two() -> Arc<TcpChannel> {
    TcpChannel::bind("127.0.0.1:0", verifier(ACME, &["acme", "beta"]), 8, false)
        .await
        .expect("bind loopback")
}

/// What `serve` does at startup for each company: open its queue, before
/// any client speaks, and keep the channel its engine drains.
fn open(ch: &TcpChannel, tenant: &str) -> Arc<BotChannel> {
    ch.hub()
        .open(tenant)
        .expect("an open hub opens each company once")
}

/// Waits until this company's queue holds a message nobody has taken yet,
/// without taking it.
async fn wait_queued(ch: &TcpChannel, tenant: &str) {
    let tx = ch.hub().sender_for(tenant).expect("an opened queue");
    timeout(T, async {
        while tx.capacity() == INBOUND_DEPTH {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a message queued in time");
}

async fn bot_recv(ch: &BotChannel) -> Incoming {
    timeout(T, ch.recv())
        .await
        .expect("recv in time")
        .expect("recv")
}

/// (B3) A company that floods and is drained by nobody blocks its own
/// connections and nothing else: the other company round trips while the
/// flooding connection is still stuck mid-write.
#[tokio::test]
async fn one_tenants_flood_does_not_delay_another() {
    // Enough to fill acme's queue and then the socket buffers behind it,
    // so the flooding client is certainly still writing at the end.
    const FLOOD: usize = INBOUND_DEPTH * 8;
    let ch = bound_two().await;
    let beta = open(&ch, "beta");
    // acme's engine is opened but reads nothing until the end.
    let acme = open(&ch, "acme");

    let mut flooding = Client::connect(ch.local_addr()).await;
    flooding.hello(&token(ACME, "acme", "u1"), "").await;
    let flood = tokio::spawn(async move {
        let bulk = "x".repeat(8 * 1024);
        for _ in 0..FLOOD {
            flooding.say(&bulk).await;
        }
        flooding
    });

    let mut beta_client = Client::connect(ch.local_addr()).await;
    beta_client.hello(&token(ACME, "beta", "u1"), "").await;
    beta_client.say("from beta").await;

    let incoming = bot_recv(&beta).await;
    assert_eq!(incoming.session, sid("beta/web/u1"));
    assert_eq!(incoming.text, "from beta");
    beta.send(&sid("beta/web/u1"), "for beta").await.unwrap();
    assert_eq!(
        beta_client.read().await.as_deref(),
        Some(r#"{"session":"beta/web/u1","text":"for beta"}"#),
        "beta round trips while acme is wedged"
    );

    assert!(
        !flood.is_finished(),
        "acme is still blocked on its own queue, so that is what beta overtook"
    );
    // And nothing of acme's was dropped to let beta past: its queue is
    // full of it, and drains when its engine finally reads.
    for _ in 0..INBOUND_DEPTH {
        assert_eq!(bot_recv(&acme).await.session, sid("acme/web/u1"));
    }
    flood.abort();
}

/// (B3, risk 1) A connection stuck on a company's full queue is not what
/// the shutdown waits for: dropping the listener closes it, even though
/// the engine holding that queue is draining nothing.
#[tokio::test]
async fn listener_shutdown_unblocks_a_connection_stalled_on_a_full_tenant_queue() {
    let ch = bound_jwt(ACME).await;
    let acme = open(&ch, "acme");
    let mut c = Client::connect(ch.local_addr()).await;
    c.hello(&token(ACME, "acme", "u1"), "").await;
    c.say("first").await;

    // The engine's side: it takes the queue, reads one message and then
    // stops, so everything after this piles up and stays there.
    assert_eq!(bot_recv(&acme).await.text, "first");

    // Enough to fill the queue and then the socket buffers behind it. The
    // client stopping mid-write is the proof that its connection is where
    // the test says it is: waiting to hand a message to a full queue, and
    // not waiting on the socket for the next one.
    let bulk = "x".repeat(8 * 1024);
    let wedged = timeout(QUIET, async {
        for _ in 0..INBOUND_DEPTH * 64 {
            c.say(&bulk).await;
        }
    })
    .await
    .is_err();
    assert!(wedged, "the connection is stalled on acme's full queue");

    drop(ch);
    assert_eq!(
        c.read().await,
        None,
        "the stalled connection was closed by the shutdown"
    );
    // And its queue closes once what it holds is gone, rather than staying
    // open on a connection that is never coming back.
    let closed = loop {
        match timeout(T, acme.recv()).await.expect("recv in time") {
            Ok(_) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(closed, ChannelError::Closed), "{closed}");
}

/// (B3) A company's messages reach its opened queue in the order they
/// were said.
#[tokio::test]
async fn a_companys_messages_reach_its_opened_queue_in_order() {
    let ch = bound_jwt(ACME).await;
    let acme = open(&ch, "acme");
    let mut c = Client::connect(ch.local_addr()).await;
    c.hello(&token(ACME, "acme", "u1"), "").await;
    for i in 0..3 {
        c.say(&format!("m{i}")).await;
    }

    for i in 0..3 {
        assert_eq!(bot_recv(&acme).await.text, format!("m{i}"));
    }
}

/// (B3) Dropping the listener is the shutdown, and it is not a loss: each
/// company's channel hands over what its queue already held and only then
/// reports closed, which is what the single inbound queue did.
#[tokio::test]
async fn dropping_the_listener_closes_every_tenant_channel_after_it_drains() {
    let ch = bound_two().await;
    let acme = open(&ch, "acme");
    let beta = open(&ch, "beta");
    let mut a = Client::connect(ch.local_addr()).await;
    a.hello(&token(ACME, "acme", "u1"), "").await;
    a.say("from acme").await;
    let mut b = Client::connect(ch.local_addr()).await;
    b.hello(&token(ACME, "beta", "u1"), "").await;
    b.say("from beta").await;

    wait_queued(&ch, "acme").await;
    wait_queued(&ch, "beta").await;
    drop(ch);

    for (name, tenant) in [("acme", &acme), ("beta", &beta)] {
        let incoming = bot_recv(tenant).await;
        assert_eq!(
            incoming.text,
            format!("from {name}"),
            "what was queued before the shutdown still arrives"
        );
        let err = timeout(T, tenant.recv())
            .await
            .expect("closed in time")
            .expect_err("closed once it has drained");
        assert!(matches!(err, ChannelError::Closed), "{err}");
    }
}

/// (a) Two clients on sessions `a` and `b`: both messages reach `recv` with
/// their session, and each reply lands on its own client only, as one
/// `{"session":…,"text":…}` line.
#[tokio::test]
async fn two_sessions_each_receive_only_their_own_replies() {
    let ch = bound(8).await;
    let local = open(&ch, LOCAL);
    let mut a = Client::connect(ch.local_addr()).await;
    let mut b = Client::connect(ch.local_addr()).await;
    a.hello("t0k", "a").await;
    b.hello("t0k", "b").await;
    a.say("from a").await;
    b.say("from b").await;

    let mut got = [bot_recv(&local).await, bot_recv(&local).await];
    got.sort_by(|x, y| x.session.0.cmp(&y.session.0));
    assert_eq!(got[0].session, sid("local/shared/a"));
    assert_eq!(got[0].text, "from a");
    assert_eq!(got[1].session, sid("local/shared/b"));
    assert_eq!(got[1].text, "from b");

    local.send(&sid("local/shared/b"), "rb").await.unwrap();
    local.send(&sid("local/shared/a"), "ra").await.unwrap();
    assert_eq!(
        a.read().await.as_deref(),
        Some(r#"{"session":"local/shared/a","text":"ra"}"#)
    );
    assert_eq!(
        b.read().await.as_deref(),
        Some(r#"{"session":"local/shared/b","text":"rb"}"#)
    );
    assert!(a.quiet().await, "b's reply never reached a");
    assert!(b.quiet().await, "a's reply never reached b");
}

/// (b) A wrong token, and a hello that is not a hello: the connection is
/// closed with nothing sent, and nothing it said reaches `recv`.
#[tokio::test]
async fn a_wrong_token_is_closed_before_any_message() {
    let ch = bound(8).await;
    let local = open(&ch, LOCAL);
    let mut c = Client::connect(ch.local_addr()).await;
    c.hello("nope", "a").await;
    c.say("must never arrive").await;
    assert_eq!(c.read().await, None, "closed, nothing sent");
    assert!(nothing_received(&local).await);

    let mut c = Client::connect(ch.local_addr()).await;
    c.line("this is not a hello").await;
    assert_eq!(c.read().await, None, "a malformed hello is closed too");
    assert!(nothing_received(&local).await);

    let mut c = Client::connect(ch.local_addr()).await;
    c.hello("t0k", "").await;
    assert_eq!(c.read().await, None, "an empty session id is refused");
    assert!(nothing_received(&local).await);
}

/// (c) With `max_connections = 2` the third connection is closed at once,
/// the first two keep working, and a slot comes back once a connection
/// leaves.
#[tokio::test]
async fn the_connection_past_the_cap_is_closed_and_the_others_keep_working() {
    let ch = bound(2).await;
    let local = open(&ch, LOCAL);
    let addr = ch.local_addr();
    let mut one = Client::connect(addr).await;
    let mut two = Client::connect(addr).await;
    one.hello("t0k", "one").await;
    two.hello("t0k", "two").await;
    one.say("1").await;
    two.say("2").await;
    // Both are live: their messages came through.
    bot_recv(&local).await;
    bot_recv(&local).await;

    let mut three = Client::connect(addr).await;
    assert_eq!(
        three.read().await,
        None,
        "the third connection is closed at once"
    );

    one.say("still here").await;
    assert_eq!(bot_recv(&local).await.text, "still here");
    local.send(&sid("local/shared/two"), "yes").await.unwrap();
    assert_eq!(
        two.read().await.as_deref(),
        Some(r#"{"session":"local/shared/two","text":"yes"}"#)
    );

    // `one` leaves; its slot is released when the server notices, so a
    // newcomer may need a moment.
    drop(one);
    let mut admitted = false;
    for _ in 0..20 {
        let mut four = Client::connect(addr).await;
        four.hello("t0k", "four").await;
        four.say("4").await;
        if let Ok(Ok(incoming)) = timeout(QUIET, local.recv()).await {
            assert_eq!(incoming.session, sid("local/shared/four"));
            admitted = true;
            break;
        }
    }
    assert!(admitted, "a slot came back after a connection left");
}

/// (d) A reply for a session whose connection has gone — or that no
/// connection ever claimed — is `Ok(())` and panics nothing: the log has it.
#[tokio::test]
async fn a_reply_to_a_departed_session_is_dropped_without_panic() {
    let ch = bound(8).await;
    let local = open(&ch, LOCAL);
    let mut c = Client::connect(ch.local_addr()).await;
    c.hello("t0k", "gone").await;
    c.say("hi").await;
    assert_eq!(bot_recv(&local).await.session, sid("local/shared/gone"));
    drop(c);
    // Let the connection task see the EOF and release the session.
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Reported as reaching nobody rather than passed off as sent.
    assert!(local
        .send(&sid("local/shared/gone"), "too late")
        .await
        .is_err());
    assert!(local
        .send(&sid("local/shared/never"), "nobody")
        .await
        .is_err());
}

/// (e) `bind` refuses an empty token and a non-loopback address unless
/// `allow_remote`; an io error (the port is taken) is reported as one.
#[tokio::test]
async fn bind_refuses_an_empty_token_and_a_non_loopback_address_unless_allowed() {
    let err = TcpChannel::bind_shared("127.0.0.1:0", String::new(), 2, false)
        .await
        .err()
        .expect("an empty token is refused");
    assert!(matches!(err, BindError::EmptyToken), "{err}");

    let err = TcpChannel::bind_shared("0.0.0.0:0", "t0k".into(), 2, false)
        .await
        .err()
        .expect("a non-loopback bind is refused by default");
    assert!(matches!(err, BindError::NotLoopback(_)), "{err}");

    // The shared token proves nothing, so it is refused off loopback even
    // when `allow_remote` says the address was meant.
    let err = TcpChannel::bind_shared("0.0.0.0:0", "t0k".into(), 2, true)
        .await
        .err()
        .expect("a resolver that proves nothing is loopback only");
    assert!(
        matches!(err, BindError::SharedAuthOffLoopback { .. }),
        "{err}"
    );

    // With a resolver that does prove something, `allow_remote` binds it.
    let ch = TcpChannel::bind("0.0.0.0:0", verifier(ACME, &[]), 2, true)
        .await
        .expect("allow_remote binds it");
    assert!(!ch.local_addr().ip().is_loopback());

    let held = bound(2).await;
    let err = TcpChannel::bind_shared(&held.local_addr().to_string(), "t0k".into(), 2, false)
        .await
        .err()
        .expect("a port already bound is an error at bind time");
    assert!(matches!(err, BindError::Io(_)), "{err}");
}

/// (f) Two windows of one conversation: a second connection claiming a
/// session joins it rather than displacing it, both stay live, and one
/// reply reaches both (multi-tenant plan Phase 5, T5.2).
#[tokio::test]
async fn two_connections_on_one_session_both_receive_the_reply() {
    let ch = bound(8).await;
    let local = open(&ch, LOCAL);
    let mut tab = Client::connect(ch.local_addr()).await;
    tab.hello("t0k", "s").await;
    tab.say("from the tab").await;
    // The message proves the hello was processed, so this connection holds
    // its session by the time the reply goes out.
    assert_eq!(bot_recv(&local).await.text, "from the tab");

    let mut phone = Client::connect(ch.local_addr()).await;
    phone.hello("t0k", "s").await;
    phone.say("from the phone").await;
    assert_eq!(bot_recv(&local).await.text, "from the phone");

    local.send(&sid("local/shared/s"), "reply").await.unwrap();
    assert_eq!(
        tab.read().await.as_deref(),
        Some(r#"{"session":"local/shared/s","text":"reply"}"#),
        "the first connection was not displaced"
    );
    assert_eq!(
        phone.read().await.as_deref(),
        Some(r#"{"session":"local/shared/s","text":"reply"}"#)
    );
}

/// (g) A departing connection takes only its own entry with it: the other
/// holder of the same session keeps sending and receiving.
#[tokio::test]
async fn closing_one_of_two_connections_leaves_the_other_serving() {
    let ch = bound(8).await;
    let local = open(&ch, LOCAL);
    let mut leaving = Client::connect(ch.local_addr()).await;
    let mut staying = Client::connect(ch.local_addr()).await;
    leaving.hello("t0k", "s").await;
    staying.hello("t0k", "s").await;
    leaving.say("1").await;
    staying.say("2").await;
    bot_recv(&local).await;
    bot_recv(&local).await;

    drop(leaving);
    // Let the connection task see the EOF and release its own entry.
    tokio::time::sleep(Duration::from_millis(100)).await;

    staying.say("still here").await;
    assert_eq!(bot_recv(&local).await.text, "still here");
    local.send(&sid("local/shared/s"), "reply").await.unwrap();
    assert_eq!(
        staying.read().await.as_deref(),
        Some(r#"{"session":"local/shared/s","text":"reply"}"#),
        "the survivor still holds the session"
    );
}

/// (h) A peer that stops reading loses its replies to the log; it must hold
/// up neither the caller of `send` nor the other connection on its session.
/// The flood is big enough to fill the socket buffers and then the stalled
/// connection's bounded outbound queue, so that peer is wedged for good;
/// the other window must still get the next reply.
#[tokio::test]
async fn a_stalled_connection_does_not_delay_the_other_holder_of_its_session() {
    const FLOOD: usize = 200;
    let ch = bound(8).await;
    let local = open(&ch, LOCAL);
    let mut stalled = Client::connect(ch.local_addr()).await;
    let mut reading = Client::connect(ch.local_addr()).await;
    stalled.hello("t0k", "s").await;
    reading.hello("t0k", "s").await;
    stalled.say("1").await;
    reading.say("2").await;
    bot_recv(&local).await;
    bot_recv(&local).await;
    // `stalled` never calls `read` from here on.

    // Wedge it. The timeout is what a blocking send would trip on; the
    // bounded queue means this returns in microseconds instead.
    let bulk = "x".repeat(8 * 1024);
    timeout(T, async {
        for _ in 0..FLOOD {
            // Once both windows are full a send reports that nobody took
            // it; what this test is about is that it returns at once.
            let _ = local.send(&sid("local/shared/s"), &bulk).await;
        }
    })
    .await
    .expect("send never waits on the stalled peer");

    // Let the reading window catch up on whatever of the flood it kept, so
    // its own queue has room again.
    while !reading.quiet().await {}

    // The wedged peer is still in the map, still full. The other window
    // gets this one anyway, and promptly.
    local.send(&sid("local/shared/s"), "after").await.unwrap();
    assert_eq!(
        reading.read().await.as_deref(),
        Some(r#"{"session":"local/shared/s","text":"after"}"#),
        "the stalled window did not cost the other one its reply"
    );
}

/// A line that is not `{"text":…}` is ignored and the connection stays; a
/// reply with a newline in it is still one line on the wire.
#[tokio::test]
async fn a_malformed_line_is_ignored_and_the_connection_stays() {
    let ch = bound(8).await;
    let local = open(&ch, LOCAL);
    let mut c = Client::connect(ch.local_addr()).await;
    c.hello("t0k", "m").await;
    c.line(r#"{"nope": 1}"#).await;
    c.line("").await;
    c.line("plain words").await;
    c.say("after").await;
    assert_eq!(bot_recv(&local).await.text, "after");
    assert!(
        nothing_received(&local).await,
        "only the well-formed line came through"
    );

    local
        .send(&sid("local/shared/m"), "two\nlines")
        .await
        .unwrap();
    assert_eq!(
        c.read().await.as_deref(),
        Some(r#"{"session":"local/shared/m","text":"two\nlines"}"#)
    );
}

/// (A4) The session a verified client speaks on is the one its token
/// derives, not the one it asked for: naming somebody else's session in the
/// hello reaches neither their messages nor their replies.
#[tokio::test]
async fn a_client_cannot_choose_its_session_id() {
    const KEY: &[u8] = b"acme-signing-key";
    let ch = bound_jwt(KEY).await;
    let acme = open(&ch, "acme");
    let mut c = Client::connect(ch.local_addr()).await;
    c.hello(&token(KEY, "acme", "u1"), "acme/web/victim").await;
    c.say("hello").await;

    let incoming = bot_recv(&acme).await;
    assert_eq!(
        incoming.session,
        sid("acme/web/u1"),
        "the token's subject, not the claimed session"
    );

    // And the session it claimed is not one it holds: a reply meant for the
    // victim does not reach the impostor.
    assert!(
        acme.send(&sid("acme/web/victim"), "private").await.is_err(),
        "nobody holds the claimed session"
    );
    assert!(c.quiet().await, "no reply for the claimed session arrived");
    acme.send(&sid("acme/web/u1"), "yours").await.unwrap();
    assert_eq!(
        c.read().await.as_deref(),
        Some(r#"{"session":"acme/web/u1","text":"yours"}"#)
    );
}

/// (A4) A hello with no session field at all is fine under a verified
/// resolver: the session is the token's to say, and the field is ignored
/// whether it is there or not.
#[tokio::test]
async fn a_jwt_hello_derives_its_session_and_ignores_the_clients_session_field() {
    const KEY: &[u8] = b"acme-signing-key";
    let ch = bound_jwt(KEY).await;
    let acme = open(&ch, "acme");

    let mut without = Client::connect(ch.local_addr()).await;
    without
        .line(&serde_json::json!({"token": token(KEY, "acme", "u1")}).to_string())
        .await;
    without.say("no session field").await;
    assert_eq!(bot_recv(&acme).await.session, sid("acme/web/u1"));

    // A second subject of the same tenant is a different session, derived
    // the same way.
    let mut other = Client::connect(ch.local_addr()).await;
    other.hello(&token(KEY, "acme", "u2"), "acme/web/u1").await;
    other.say("from u2").await;
    let incoming = bot_recv(&acme).await;
    assert_eq!(incoming.session, sid("acme/web/u2"));
    assert_eq!(incoming.text, "from u2");

    acme.send(&sid("acme/web/u1"), "for u1").await.unwrap();
    assert_eq!(
        without.read().await.as_deref(),
        Some(r#"{"session":"acme/web/u1","text":"for u1"}"#)
    );
    assert!(other.quiet().await, "u2 did not receive u1's reply");
}

/// (A4, S4b-1) A token reaches only the bot it names: one signed with a key
/// that is not the company's is closed, and two bots' subjects land on
/// session ids that cannot collide.
#[tokio::test]
async fn a_token_reaches_only_the_bot_it_names() {
    const NOT_OURS: &[u8] = b"other-signing-key";
    let ch = TcpChannel::bind("127.0.0.1:0", verifier(ACME, &["acme", "other"]), 8, false)
        .await
        .expect("bind loopback");
    let acme_tenant = open(&ch, "acme");
    let other_tenant = open(&ch, "other");

    // A key that is not the company's, naming bot `acme`.
    let mut forged = Client::connect(ch.local_addr()).await;
    forged
        .hello(&token(NOT_OURS, "acme", "u1"), "acme/web/u1")
        .await;
    forged.say("must never arrive").await;
    assert_eq!(forged.read().await, None, "closed, nothing sent");
    assert!(nothing_received(&acme_tenant).await);
    assert!(nothing_received(&other_tenant).await);

    // The same subject name under each bot is two distinct sessions.
    let mut a = Client::connect(ch.local_addr()).await;
    a.hello(&token(ACME, "acme", "u1"), "").await;
    a.say("from acme").await;
    assert_eq!(bot_recv(&acme_tenant).await.session, sid("acme/web/u1"));

    let mut b = Client::connect(ch.local_addr()).await;
    b.hello(&token(ACME, "other", "u1"), "").await;
    b.say("from other").await;
    assert_eq!(bot_recv(&other_tenant).await.session, sid("other/web/u1"));

    acme_tenant
        .send(&sid("acme/web/u1"), "for acme")
        .await
        .unwrap();
    assert_eq!(
        a.read().await.as_deref(),
        Some(r#"{"session":"acme/web/u1","text":"for acme"}"#)
    );
    assert!(b.quiet().await, "the other tenant saw nothing of it");
}

/// (A5) A connection that never says anything is dropped at the hello
/// deadline, and its slot comes back.
#[tokio::test]
async fn a_silent_connection_is_dropped_at_the_hello_deadline() {
    let ch = TcpChannel::bind_with(
        "127.0.0.1:0",
        Arc::new(nsidentity::SharedTokenResolver::new("t0k", "local")),
        1,
        false,
        Duration::from_millis(200),
    )
    .await
    .expect("bind loopback");
    let local = open(&ch, LOCAL);

    let mut silent = Client::connect(ch.local_addr()).await;
    assert_eq!(
        silent.read().await,
        None,
        "the silent connection was closed at the deadline"
    );

    // The one slot it held is free again: a client that does say hello gets
    // in. The server needs a moment to notice the close.
    let mut spoke = None;
    for _ in 0..20 {
        let mut c = Client::connect(ch.local_addr()).await;
        c.hello("t0k", "s").await;
        c.say("here").await;
        // Nothing reaches the queue until somebody gets in, so a message
        // arriving is what says one did.
        if let Ok(Ok(incoming)) = timeout(QUIET, local.recv()).await {
            assert_eq!(incoming.session, sid("local/shared/s"));
            spoke = Some(c);
            break;
        }
    }
    assert!(spoke.is_some(), "the silent peer released its slot");
}

/// (A5) A hello past `HELLO_MAX` is refused rather than buffered, while one
/// just inside it still works: the bound is where it says it is.
#[tokio::test]
async fn an_oversized_hello_is_refused_without_buffering_it() {
    let ch = bound(8).await;
    let local = open(&ch, LOCAL);

    let mut huge = Client::connect(ch.local_addr()).await;
    // Twice the bound, on one line, with no newline until the very end: a
    // server that buffered the line would still be reading.
    let session = "x".repeat(HELLO_MAX as usize * 2);
    huge.hello("t0k", &session).await;
    huge.say("must never arrive").await;
    assert_eq!(huge.read().await, None, "closed, nothing sent");
    assert!(nothing_received(&local).await);

    // A hello that fits is untouched by the bound. The envelope around the
    // session id is well under a hundred bytes.
    let mut fits = Client::connect(ch.local_addr()).await;
    let session = "y".repeat(HELLO_MAX as usize - 100);
    fits.hello("t0k", &session).await;
    fits.say("arrives").await;
    let incoming = bot_recv(&local).await;
    assert_eq!(incoming.session, sid(&format!("local/shared/{session}")));
    assert_eq!(incoming.text, "arrives");
}

/// (A5) A non-loopback listen address is refused before the socket is
/// taken, proven by binding that very port afterwards.
#[tokio::test]
async fn a_non_loopback_listen_is_refused_before_the_port_is_bound() {
    // A port nothing holds: bound and released to learn its number.
    let port = {
        let probe = tokio::net::TcpListener::bind("0.0.0.0:0")
            .await
            .expect("probe bind");
        probe.local_addr().expect("probe addr").port()
    };
    let listen = format!("0.0.0.0:{port}");

    let err = TcpChannel::bind_shared(&listen, "t0k".into(), 2, false)
        .await
        .err()
        .expect("a non-loopback bind is refused");
    assert!(matches!(err, BindError::NotLoopback(_)), "{err}");

    // The refusal did not take the port with it.
    tokio::net::TcpListener::bind(&listen)
        .await
        .expect("the port was never bound");

    // And with `:0` the refusal names port 0, which only the address that
    // was asked for can be: a refusal after binding would name the
    // ephemeral port the OS had already handed out.
    let err = TcpChannel::bind_shared("0.0.0.0:0", "t0k".into(), 2, false)
        .await
        .err()
        .expect("a non-loopback bind is refused");
    assert!(
        matches!(err, BindError::NotLoopback(addr) if addr.port() == 0),
        "{err}"
    );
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

/// A reply with elements reaches every connection on its session, in the
/// shared shape; a reply without them is the line it always was.
#[tokio::test]
async fn a_reply_with_elements_reaches_two_connections_in_the_shared_shape() {
    let ch = bound(8).await;
    let local = open(&ch, LOCAL);
    let mut tab = Client::connect(ch.local_addr()).await;
    let mut phone = Client::connect(ch.local_addr()).await;
    tab.hello("t0k", "s").await;
    phone.hello("t0k", "s").await;
    tab.say("one").await;
    phone.say("two").await;
    bot_recv(&local).await;
    bot_recv(&local).await;

    for (reply, line) in [
        (choices_reply(), choices_line("local/shared/s")),
        (form_reply(), form_line("local/shared/s")),
    ] {
        local
            .send_reply(&sid("local/shared/s"), &reply, &Labels::default())
            .await
            .unwrap();
        assert_eq!(tab.read().await, Some(line.clone()));
        assert_eq!(phone.read().await, Some(line));
    }
    local.send(&sid("local/shared/s"), "plain").await.unwrap();
    assert_eq!(
        tab.read().await.as_deref(),
        Some(r#"{"session":"local/shared/s","text":"plain"}"#)
    );
}

#[tokio::test]
async fn an_answer_line_reaches_the_engine_with_its_answer() {
    let ch = bound(8).await;
    let local = open(&ch, LOCAL);
    let mut c = Client::connect(ch.local_addr()).await;
    c.hello("t0k", "s").await;
    c.line(PRESS).await;
    c.line(FILLED).await;
    let pressed = bot_recv(&local).await;
    assert_eq!(pressed.text, "Continue");
    assert_eq!(pressed.answer, Some(press_answer()));
    let filled = bot_recv(&local).await;
    assert_eq!(filled.text, "Order number: ZR-1001");
    assert_eq!(filled.answer, Some(filled_answer()));
}

/// A malformed answer is a malformed line: ignored, and the connection stays.
#[tokio::test]
async fn a_malformed_answer_line_is_ignored_and_the_connection_stays() {
    let ch = bound(8).await;
    let local = open(&ch, LOCAL);
    let mut c = Client::connect(ch.local_addr()).await;
    c.hello("t0k", "s").await;
    for line in MALFORMED {
        c.line(line).await;
    }
    c.say("after").await;
    let after = bot_recv(&local).await;
    assert_eq!(after.text, "after");
    assert_eq!(after.answer, None);
    local
        .send(&sid("local/shared/s"), "still here")
        .await
        .unwrap();
    assert_eq!(
        c.read().await.as_deref(),
        Some(r#"{"session":"local/shared/s","text":"still here"}"#)
    );
}
