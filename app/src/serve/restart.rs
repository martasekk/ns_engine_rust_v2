//! WhatsApp plan D7: serve's parts stopped and built again on the same store file.
//!
//! Each life runs on a runtime of its own, and a crash is that runtime shut down: every task it
//! ran - the webhook, the pumps, the engines, a reply on its way out - stops where it is, and the
//! next life opens the store file afresh. The parts are serve's own (`open_channel`,
//! `seed_from_seen_file`, `start_pumps`, the dispatcher with serve's failure policy, the hub with
//! the store's inbox, one-process plan D5); the engine answers without a model, and the Graph API
//! is a double that records what it was sent.

use super::*;
use nschannel_http::platform::{MockReplyTransport, Platform, ReplyTransport};
use nschannel_http::whatsapp::{Account, Number, WhatsApp};
use nschannel_http::{HttpChannel, HttpConfig, PlatformEndpoint};
use nscore::{
    Emission, EmitError, Emitter, EmitterContext, EventKind, HarnessBuilder, Inbox, LegalActionSet,
    MemoryStore, Outcome, Proposal, SessionId, SESSION_PLATFORM,
};
use nsmemory_sqlite::SqliteStore;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const APP_SECRET: &str = "acme-app-secret";
const CUSTOMER: &str = "15551234567";
/// The customer's business-scoped id, which Meta sends beside the number and
/// the session is named by (WhatsApp plan, N14).
const CUSTOMER_ID: &str = "US.13491208655302741918";
/// How long a test waits for something that should happen.
const T: Duration = Duration::from_secs(10);
/// How long a test waits for something that must not happen.
const QUIET: Duration = Duration::from_millis(500);
/// The shared token `POST /v1/messages` is sent with.
const TOKEN: &str = "acme-token";
/// How long a request waits for its reply: short, so a request to a life with no engine ends
/// with its 504 (stored, and answered later) in good time.
const REPLY_TIMEOUT: Duration = Duration::from_millis(300);

/// Answers every message with `re: <its text>`, so a reply names the message it answers.
struct Answering;

fn respond() -> Proposal {
    Proposal {
        rationale: "the bot answers".into(),
        action: "respond_directly".into(),
        args: serde_json::json!({}),
    }
}

#[async_trait::async_trait]
impl Emitter for Answering {
    async fn propose(
        &self,
        _ctx: EmitterContext,
        _legal: &LegalActionSet,
    ) -> Result<Proposal, EmitError> {
        Ok(respond())
    }

    async fn propose_or_answer(
        &self,
        ctx: EmitterContext,
        _legal: &LegalActionSet,
    ) -> Result<Emission, EmitError> {
        Ok(Emission {
            proposal: respond(),
            answer: Some(format!("re: {}", ctx.user_text)),
            say: None,
        })
    }
}

/// A Graph API that never answers: the process stops while a reply is on its way out.
struct Hanging;

#[async_trait::async_trait]
impl ReplyTransport for Hanging {
    async fn post_json(
        &self,
        _url: &str,
        _headers: &[(String, String)],
        _body: &serde_json::Value,
    ) -> Result<(u16, serde_json::Value), String> {
        std::future::pending().await
    }
}

/// The account, with one number: 111 reaches acme.
fn adapter() -> WhatsApp {
    WhatsApp::new(
        Account {
            access_token: "acme-graph-token".into(),
            app_secret: APP_SECRET.into(),
        },
        vec![Number {
            phone_number_id: "111".into(),
            bot: "acme".into(),
        }],
        "verify-me".into(),
    )
}

/// The session the customer's messages run under on acme.
fn session() -> SessionId {
    adapter().conversation("acme", CUSTOMER_ID).session
}

/// How a life's `[http]` decides who a caller is.
enum Login {
    /// The shared token [`TOKEN`], on a client-named session, with no registry.
    Shared,
    /// Acme's JWTs, as serve builds it for them (conversations plan K6b): the verifier wrapped by
    /// [`auth::with_conversations`] over the store, bound by [`auth::bind_http`].
    Jwt,
}

/// The key acme's JWTs are signed with.
const SIGNING_KEY: &[u8] = b"acme-signing-key";
/// The verified customer the JWTs are for: acme's default session is `acme/web/u1`.
const SUB: &str = "u1";

/// What a life is built with.
enum Engines {
    /// No engine runs: the webhook stores, and nothing takes a message out.
    None,
    /// Acme's engine runs and the pumps start, as serve does once its engines run.
    Running,
}

/// One run of serve's parts over the store file at `db`.
struct Life {
    runtime: tokio::runtime::Runtime,
    store: Arc<SqliteStore>,
    http: Arc<HttpChannel>,
    hub: Arc<nschannel_hub::Hub>,
}

impl Life {
    fn start(
        db: &Path,
        transport: Arc<dyn ReplyTransport>,
        engines: Engines,
        seen: Option<&Path>,
    ) -> Life {
        Self::start_as(db, transport, engines, seen, Login::Shared)
    }

    /// [`start`](Self::start), with `[http]` deciding who a caller is by `login`.
    fn start_as(
        db: &Path,
        transport: Arc<dyn ReplyTransport>,
        engines: Engines,
        seen: Option<&Path>,
        login: Login,
    ) -> Life {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        let (store, http, hub) = runtime.block_on(async {
            let store = Arc::new(SqliteStore::open(db).expect("the store file"));
            if let Some(seen) = seen {
                let path = seen.to_str().expect("a UTF-8 temp path");
                seed_from_seen_file(&store, path)
                    .await
                    .expect("the inbox is seeded");
            }
            // As serve builds it (one-process plan D5): a window, request or socket message is
            // stored before it runs.
            let hub = nschannel_hub::Hub::with_inbox(store.clone());
            let endpoint =
                PlatformEndpoint::new(nschannel_http::whatsapp::CHANNEL, transport, store.clone());
            endpoint.open_with(Arc::new(adapter()));
            let channel = open_channel(&hub, "acme").expect("an open hub opens acme");
            let cfg = HttpConfig {
                listen: "127.0.0.1:0".into(),
                reply_timeout: REPLY_TIMEOUT,
                ..HttpConfig::default()
            };
            let http = match login {
                Login::Shared => HttpChannel::bind_on(
                    hub.clone(),
                    cfg,
                    Arc::new(nsidentity::SharedTokenResolver::new(TOKEN, "acme")),
                    vec![endpoint.clone()],
                )
                .await
                .expect("bind loopback"),
                Login::Jwt => {
                    let verifier = nsidentity::Hs256Verifier::new(
                        nsidentity::SigningKeys {
                            current: SIGNING_KEY.to_vec(),
                            previous: None,
                            iat_floor: 0,
                        },
                        ["acme".to_string()].into(),
                    );
                    let conversations: Arc<dyn nscore::Conversations> = store.clone();
                    let resolver =
                        auth::with_conversations(Arc::new(verifier), conversations.clone());
                    match auth::bind_http(
                        hub.clone(),
                        cfg,
                        resolver,
                        vec![endpoint.clone()],
                        conversations,
                    )
                    .await
                    {
                        Ok(http) => http,
                        Err(e) => panic!("bind loopback: {e}"),
                    }
                }
            };
            if let Engines::Running = engines {
                let engine = engine(store.clone(), channel.clone());
                tokio::spawn(
                    Dispatcher::with_failure_policy(engine, channel, 1, TurnFailure::Isolate).run(),
                );
                start_pumps(&store, &[endpoint], &hub, &["acme".to_string()])
                    .await
                    .expect("requeued");
            }
            (store, http, hub)
        });
        Life {
            runtime,
            store,
            http,
            hub,
        }
    }

    /// A signed delivery of one message from the customer to number 111, and the webhook's status.
    fn deliver(&self, id: &str, text: &str) -> u16 {
        let body = serde_json::json!({
            "entry": [{ "changes": [{ "value": {
                "metadata": { "phone_number_id": "111" },
                "messages": [{
                    "from": CUSTOMER, "from_user_id": CUSTOMER_ID, "id": id, "timestamp": "1700000000",
                    "type": "text", "text": { "body": text },
                }],
            }}]}],
        })
        .to_string();
        let digest = nsidentity::hmac_sha256(APP_SECRET.as_bytes(), body.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let raw = format!(
            "POST /hooks/whatsapp HTTP/1.1\r\nHost: localhost\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\nx-hub-signature-256: sha256={hex}\r\n\r\n{body}",
            body.len()
        );
        self.runtime.block_on(post(self.http.local_addr(), &raw))
    }

    /// `POST /v1/messages` with `text` on the shared session `client`, named `message_id`: the
    /// status and the body.
    fn ask(&self, client: &str, message_id: &str, text: &str) -> (u16, serde_json::Value) {
        let body = serde_json::json!({ "text": text, "session": client, "message_id": message_id })
            .to_string();
        let raw = format!(
            "POST /v1/messages HTTP/1.1\r\nHost: localhost\r\ncontent-type: application/json\r\n\
             authorization: Bearer {TOKEN}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let (status, body) = self
            .runtime
            .block_on(post_reading(self.http.local_addr(), &raw));
        let json =
            serde_json::from_str(&body).unwrap_or_else(|e| panic!("a JSON body ({e}): {body:?}"));
        (status, json)
    }

    /// A request to `path` as the verified customer [`SUB`], with a fresh JWT: the status and the
    /// body as JSON (`null` when empty).
    fn as_customer(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (u16, serde_json::Value) {
        let token = nsidentity::mint_hs256(SIGNING_KEY, "acme", SUB, nsidentity::now_secs(), 600)
            .expect("a token");
        let body = body.map_or(String::new(), |b| b.to_string());
        let raw = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\ncontent-type: application/json\r\n\
             authorization: Bearer {token}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let (status, body) = self
            .runtime
            .block_on(post_reading(self.http.local_addr(), &raw));
        if body.is_empty() {
            return (status, serde_json::Value::Null);
        }
        let json =
            serde_json::from_str(&body).unwrap_or_else(|e| panic!("a JSON body ({e}): {body:?}"));
        (status, json)
    }

    /// `POST /v1/conversations` with `title`: the status and the body.
    fn start_conversation(&self, title: &str) -> (u16, serde_json::Value) {
        self.as_customer(
            "POST",
            nschannel_http::CONVERSATIONS_PATH,
            Some(serde_json::json!({ "title": title })),
        )
    }

    /// `POST /v1/messages` as the verified customer, in `conversation`, named `message_id`.
    fn ask_in(&self, conversation: &str, message_id: &str, text: &str) -> (u16, serde_json::Value) {
        self.as_customer(
            "POST",
            nschannel_http::MESSAGES_PATH,
            Some(serde_json::json!({
                "text": text,
                "conversation": conversation,
                "message_id": message_id,
            })),
        )
    }

    /// The conversation's log as the store holds it.
    fn log(&self) -> Vec<EventKind> {
        self.log_of(&session())
    }

    /// What became of the session message stored as `message_id`.
    fn outcome(&self, message_id: &str) -> Option<Outcome> {
        self.runtime
            .block_on(self.store.outcome(SESSION_PLATFORM, message_id))
            .expect("the inbox reads")
    }

    /// `session`'s log as the store holds it.
    fn log_of(&self, session: &SessionId) -> Vec<EventKind> {
        self.runtime
            .block_on(self.store.load(session))
            .expect("the log loads")
            .into_iter()
            .map(|e| e.kind)
            .collect()
    }

    /// Waits until `done` holds, or fails the test after `T`.
    fn until(&self, what: &str, done: impl Fn() -> bool) {
        let start = std::time::Instant::now();
        while !done() {
            assert!(start.elapsed() < T, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The process stops: every task this life ran is dropped where it stands.
    fn crash(self) {
        let Life {
            runtime,
            store,
            http,
            hub,
        } = self;
        drop((store, http, hub));
        runtime.shutdown_timeout(Duration::from_secs(5));
    }
}

/// Acme's engine as serve runs it, but answering without a model.
fn engine(
    store: Arc<SqliteStore>,
    channel: Arc<dyn nscore::Channel>,
) -> Arc<nsengine::turn::Engine> {
    let mut b = HarnessBuilder::new();
    b.set_emitter(Box::new(Answering));
    b.set_memory(store);
    b.set_shared_channel(channel);
    b.set_consolidator(Box::new(nsengine::store::NoopConsolidator));
    b.add_tool(Arc::new(nsengine::script::EchoTool::new()));
    Arc::new(nsengine::turn::Engine::new(
        b.build().expect("the parts build"),
        nsengine::turn::EngineConfig {
            // A reply quoting the message is what this double does, not an echo to refuse.
            max_echo_ratio: 1.1,
            ..nsengine::turn::EngineConfig::default()
        },
    ))
}

async fn post(addr: SocketAddr, raw: &str) -> u16 {
    post_reading(addr, raw).await.0
}

/// Sends `raw` and reads the whole response: its status and its body.
async fn post_reading(addr: SocketAddr, raw: &str) -> (u16, String) {
    let mut stream = tokio::time::timeout(T, tokio::net::TcpStream::connect(addr))
        .await
        .expect("connect in time")
        .expect("connect");
    stream.write_all(raw.as_bytes()).await.expect("write");
    let mut response = String::new();
    tokio::time::timeout(T, stream.read_to_string(&mut response))
        .await
        .expect("a response in time")
        .expect("read");
    let status = response
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("a status line in {response:?}"));
    let body = response
        .split_once("\r\n\r\n")
        .map_or(String::new(), |(_, body)| body.to_string());
    (status, body)
}

fn user_said(log: &[EventKind]) -> Vec<String> {
    log.iter()
        .filter_map(|k| match k {
            EventKind::UserSaid { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// The texts the Graph API was sent, checked to be addressed to the customer from number 111.
fn sent_texts(transport: &MockReplyTransport) -> Vec<String> {
    transport
        .sent()
        .iter()
        .map(|(url, body)| {
            assert!(url.contains("/111/messages"), "sent from 111: {url}");
            assert_eq!(body["to"], CUSTOMER, "to the customer: {body}");
            body["text"]["body"]
                .as_str()
                .unwrap_or_else(|| panic!("a text reply: {body}"))
                .to_string()
        })
        .collect()
}

/// The webhook answers 200 before any engine runs; a crash then loses nothing. After the
/// restart every message is answered, in order, to the customer, from the number it was sent
/// to. Counting turns would not be enough: the customer must get the replies.
#[test]
fn messages_accepted_before_a_crash_are_answered_after_the_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("ns.sqlite");

    let first = Life::start(&db, MockReplyTransport::new(vec![]), Engines::None, None);
    for (id, text) in [("wamid.1", "one"), ("wamid.2", "two"), ("wamid.3", "three")] {
        assert_eq!(first.deliver(id, text), 200, "{id} is accepted");
    }
    first.crash();

    let transport = MockReplyTransport::new(vec![]);
    let second = Life::start(&db, transport.clone(), Engines::Running, None);
    second.until("three replies", || transport.sent().len() >= 3);
    std::thread::sleep(QUIET);
    assert_eq!(
        sent_texts(&transport),
        vec!["re: one", "re: two", "re: three"],
        "each message answered once, in the order it was sent"
    );
    assert_eq!(user_said(&second.log()), vec!["one", "two", "three"]);
    second.crash();
}

/// The process stops after a turn ran but before its reply reached the platform. After the
/// restart the saved reply is sent, once, and the turn is not run a second time.
#[test]
fn a_message_answered_before_the_crash_is_not_run_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("ns.sqlite");

    let first = Life::start(&db, Arc::new(Hanging), Engines::Running, None);
    assert_eq!(first.deliver("wamid.1", "is my order ready"), 200);
    first.until("the turn's reply in the log", || {
        first
            .log()
            .iter()
            .any(|k| matches!(k, EventKind::Replied { .. }))
    });
    first.crash();

    let transport = MockReplyTransport::new(vec![]);
    let second = Life::start(&db, transport.clone(), Engines::Running, None);
    second.until("the saved reply", || !transport.sent().is_empty());
    std::thread::sleep(QUIET);
    assert_eq!(
        sent_texts(&transport),
        vec!["re: is my order ready"],
        "the saved reply, sent once"
    );
    assert_eq!(
        user_said(&second.log()),
        vec!["is my order ready"],
        "the turn ran once, before the crash"
    );
    second.crash();
}

/// A message the old seen file remembers was answered by the build before the inbox: seeded at
/// startup, its redelivery is not run again, while a new message is.
#[test]
fn seen_ids_from_the_file_are_not_run_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("ns.sqlite");
    let seen = dir.path().join("ns-webhooks-seen.tsv");
    assert!(nschannel_http::SeenIds::open(&seen).first_time("acme", "wamid.old"));

    let transport = MockReplyTransport::new(vec![]);
    let life = Life::start(&db, transport.clone(), Engines::Running, Some(&seen));
    assert_eq!(life.deliver("wamid.old", "answered last week"), 200);
    assert_eq!(life.deliver("wamid.new", "and this one"), 200);
    life.until("the new message's reply", || !transport.sent().is_empty());
    std::thread::sleep(QUIET);
    assert_eq!(sent_texts(&transport), vec!["re: and this one"]);
    assert_eq!(user_said(&life.log()), vec!["and this one"]);
    life.crash();
}

/// One-process plan D5, the session case beside the WhatsApp one: a chat request taken in while
/// no engine runs is stored before it runs, so its 504 means "stored, answered later". The
/// process stops; after the restart the bot's session pump hands the message to the engine,
/// which answers it once, and a retry of the request with its id gets that reply.
#[test]
fn a_chat_message_taken_in_before_a_crash_is_answered_after_the_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("ns.sqlite");
    let chat = SessionId("acme/shared/c1".into());
    let stored_as = format!("{}:c:m1", chat.0);

    let first = Life::start(&db, MockReplyTransport::new(vec![]), Engines::None, None);
    let (status, body) = first.ask("c1", "m1", "hello");
    assert_eq!(status, 504, "taken in, not answered: {body}");
    assert_eq!(body["session"], chat.0, "{body}");
    assert_eq!(first.outcome(&stored_as), Some(Outcome::Waiting));
    first.crash();

    let second = Life::start(&db, MockReplyTransport::new(vec![]), Engines::Running, None);
    second.until("the chat message's turn to end", || {
        matches!(second.outcome(&stored_as), Some(Outcome::Answered { .. }))
    });
    let (status, body) = second.ask("c1", "m1", "hello");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["text"], "re: hello", "{body}");
    std::thread::sleep(QUIET);
    assert_eq!(
        user_said(&second.log_of(&chat)),
        vec!["hello"],
        "the turn ran once, after the restart"
    );
    second.crash();
}

/// Conversations plan K6b: the registry is in the store file, so a restart keeps it. A
/// conversation started before the crash is listed after it with its title, one closed before it
/// stays closed (refused at the request, the hub's released set being gone with the process),
/// and the next one started is not a reused id.
#[test]
fn the_conversation_registry_survives_a_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("ns.sqlite");

    let first = Life::start_as(
        &db,
        MockReplyTransport::new(vec![]),
        Engines::None,
        None,
        Login::Jwt,
    );
    let (status, kept) = first.start_conversation("my order");
    assert_eq!(status, 201, "{kept}");
    assert_eq!(kept["conversation"], "c1", "{kept}");
    let (status, closed) = first.start_conversation("a return");
    assert_eq!(status, 201, "{closed}");
    assert_eq!(closed["conversation"], "c2", "{closed}");
    let (status, body) = first.as_customer(
        "POST",
        &format!("{}/c2/close", nschannel_http::CONVERSATIONS_PATH),
        None,
    );
    assert_eq!(status, 204, "{body}");
    first.crash();

    let second = Life::start_as(
        &db,
        MockReplyTransport::new(vec![]),
        Engines::None,
        None,
        Login::Jwt,
    );
    let (status, body) = second.as_customer("GET", nschannel_http::CONVERSATIONS_PATH, None);
    assert_eq!(status, 200, "{body}");
    let listed: Vec<(serde_json::Value, serde_json::Value, serde_json::Value)> = body
        ["conversations"]
        .as_array()
        .unwrap_or_else(|| panic!("a list: {body}"))
        .iter()
        .map(|c| {
            (
                c["conversation"].clone(),
                c["title"].clone(),
                c["state"].clone(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        vec![
            (
                serde_json::Value::Null,
                serde_json::Value::Null,
                "open".into()
            ),
            ("c1".into(), "my order".into(), "open".into()),
        ],
        "the default, then the open one kept; the closed one is not listed"
    );
    let (status, body) = second.ask_in("c2", "m1", "still there?");
    assert_eq!(status, 404, "closed before the restart: {body}");
    let (status, next) = second.start_conversation("another");
    assert_eq!(status, 201, "{next}");
    assert_eq!(next["conversation"], "c3", "never a reused id: {next}");
    second.crash();
}

/// Conversations plan K6b: a request in conversation c1, taken in while no engine runs, is
/// stored before it runs (its 504). The process stops; after the restart the session pump hands
/// it to the engine, which answers it once in c1's own log and not in the customer's default
/// conversation, and a retry of the request with its id gets that reply, named for c1.
#[test]
fn a_conversation_message_stored_before_a_crash_is_answered_after_it_in_its_own_conversation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("ns.sqlite");
    let default = SessionId("acme/web/u1".into());
    let c1 = SessionId("acme/web/u1/c1".into());
    let stored_as = format!("{}:c:m1", c1.0);

    let first = Life::start_as(
        &db,
        MockReplyTransport::new(vec![]),
        Engines::None,
        None,
        Login::Jwt,
    );
    let (status, body) = first.start_conversation("my order");
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["conversation"], "c1", "{body}");
    let (status, body) = first.ask_in("c1", "m1", "where is it");
    assert_eq!(status, 504, "taken in, not answered: {body}");
    assert_eq!(body["session"], c1.0, "{body}");
    assert_eq!(first.outcome(&stored_as), Some(Outcome::Waiting));
    first.crash();

    let second = Life::start_as(
        &db,
        MockReplyTransport::new(vec![]),
        Engines::Running,
        None,
        Login::Jwt,
    );
    second.until("the conversation message's turn to end", || {
        matches!(second.outcome(&stored_as), Some(Outcome::Answered { .. }))
    });
    let (status, body) = second.ask_in("c1", "m1", "where is it");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["text"], "re: where is it", "{body}");
    assert_eq!(body["session"], c1.0, "{body}");
    std::thread::sleep(QUIET);
    assert_eq!(
        user_said(&second.log_of(&c1)),
        vec!["where is it"],
        "the turn ran once, after the restart, in c1"
    );
    assert!(
        user_said(&second.log_of(&default)).is_empty(),
        "nothing in the default conversation"
    );
    second.crash();
}
