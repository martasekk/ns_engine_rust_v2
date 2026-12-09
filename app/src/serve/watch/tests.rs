//! WhatsApp plan W4: the watcher, over a temp folder holding `config.toml`, `.env` and the
//! store file, with serve's own parts (the endpoint, the pumps, the hub) and a Graph double.
//! Every test names its own variables, so no two read each other's keys, and none sets a process
//! variable or changes the working directory. Each waits for a change with a deadline: the watch
//! applies it after a few hundred milliseconds, on a machine that may be busy.

use super::*;
use nschannel_http::platform::MockReplyTransport;
use nschannel_http::whatsapp::CHANNEL;
use nschannel_http::{HttpChannel, HttpConfig};
use nscore::{Channel, Incoming};
use nsmemory_sqlite::SqliteStore;
use std::net::SocketAddr;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::Instant;

const CUSTOMER: &str = "15551234567";
/// The customer's business-scoped id, which the session is named by (WhatsApp plan, N14).
const CUSTOMER_ID: &str = "US.13491208655302741918";
/// How long a test waits for something that should happen.
const T: Duration = Duration::from_secs(10);
/// Between two tries of something that should happen soon.
const PAUSE: Duration = Duration::from_millis(50);

/// A `config.toml` whose WhatsApp keys are named `<vars>_TOKEN`, `<vars>_SECRET` and
/// `<vars>_VERIFY`, with each bot's numbers. `bots` is `(id, numbers)`.
fn config(vars: &str, bots: &[(&str, &[&str])]) -> String {
    let mut text = format!(
        "[llm]\nprovider = \"ollama\"\n\
         [http]\nlisten = \"127.0.0.1:0\"\nwhatsapp_verify_token_env = \"{vars}_VERIFY\"\n\
         [whatsapp]\naccess_token_env = \"{vars}_TOKEN\"\napp_secret_env = \"{vars}_SECRET\"\n"
    );
    for (id, numbers) in bots {
        text.push_str(&format!(
            "[[bots]]\nid = {id:?}\nwhatsapp_numbers = {numbers:?}\n"
        ));
    }
    text
}

/// A `.env` with the keys given; `None` leaves that one out.
fn env(vars: &str, token: Option<&str>, secret: Option<&str>, verify: Option<&str>) -> String {
    [("TOKEN", token), ("SECRET", secret), ("VERIFY", verify)]
        .into_iter()
        .filter_map(|(key, value)| value.map(|v| format!("{vars}_{key}=\"{v}\"\n")))
        .collect()
}

/// Serve's WhatsApp parts over one folder, with the watch running.
struct Served {
    dir: tempfile::TempDir,
    http: Arc<HttpChannel>,
    channels: Vec<(String, Arc<dyn Channel>)>,
    transport: Arc<MockReplyTransport>,
    /// Each delivery gets its own message id.
    sent: std::sync::atomic::AtomicUsize,
}

impl Served {
    /// The folder holds `config_text` and `env_text`; the endpoint starts closed, as serve makes
    /// it when the files were not ready, and the watch's first read applies them.
    async fn start(config_text: &str, env_text: &str, bots: &[&str]) -> Served {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join(CONFIG_FILE), config_text).expect("config.toml");
        std::fs::write(dir.path().join(SECRETS_FILE), env_text).expect(".env");
        // The store's file in the watched folder too, as in a deployment: its writes are not a
        // change to the two files.
        let store = Arc::new(SqliteStore::open(&dir.path().join("ns.sqlite")).expect("the store"));
        let hub = nschannel_hub::Hub::new();
        let running: Vec<String> = bots.iter().map(|b| (*b).to_string()).collect();
        let channels = running
            .iter()
            .map(|bot| {
                let channel = super::super::open_channel(&hub, bot).expect("an open hub");
                (bot.clone(), channel)
            })
            .collect();
        let transport = MockReplyTransport::new(vec![]);
        let endpoint = PlatformEndpoint::new(CHANNEL, transport.clone(), store.clone());
        let http = HttpChannel::bind_on(
            hub.clone(),
            HttpConfig {
                listen: "127.0.0.1:0".into(),
                ..HttpConfig::default()
            },
            Arc::new(nsidentity::SharedTokenResolver::new("a-token", bots[0])),
            vec![endpoint.clone()],
        )
        .await
        .expect("bind loopback");
        super::super::start_pumps(&store, std::slice::from_ref(&endpoint), &hub, &running)
            .await
            .expect("the pumps start");
        start(
            Files {
                dir: dir.path().to_path_buf(),
                from_env_file: BTreeSet::new(),
                running,
            },
            endpoint,
            State::Closed(WhyClosed::NoNumber),
            None,
        )
        .expect("the watch starts");
        Served {
            dir,
            http,
            channels,
            transport,
            sent: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Writes one of the two files, as a save by rename does.
    fn save(&self, name: &str, text: &str) {
        let saving = self.dir.path().join(format!("{name}.saving"));
        std::fs::write(&saving, text).expect("write");
        std::fs::rename(&saving, self.dir.path().join(name)).expect("rename");
    }

    fn channel(&self, bot: &str) -> Arc<dyn Channel> {
        self.channels
            .iter()
            .find(|(id, _)| id == bot)
            .map(|(_, channel)| channel.clone())
            .unwrap_or_else(|| panic!("no bot {bot}"))
    }

    /// A delivery of a new message from the customer to `number`, signed with `secret`, and the
    /// webhook's status.
    async fn deliver(&self, number: &str, secret: &str, text: &str) -> u16 {
        let n = self.sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = serde_json::json!({
            "entry": [{ "changes": [{ "value": {
                "metadata": { "phone_number_id": number },
                "messages": [{
                    "from": CUSTOMER, "from_user_id": CUSTOMER_ID, "id": format!("wamid.{n}"),
                    "timestamp": "1700000000", "type": "text", "text": { "body": text },
                }],
            }}]}],
        })
        .to_string();
        let digest = nsidentity::hmac_sha256(secret.as_bytes(), body.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let raw = format!(
            "POST /hooks/whatsapp HTTP/1.1\r\nHost: localhost\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\nx-hub-signature-256: sha256={hex}\r\n\r\n{body}",
            body.len()
        );
        request(self.http.local_addr(), &raw).await.0
    }

    /// Delivers until the webhook takes it: the first read of the files may not have opened it
    /// yet. A refused delivery is not stored.
    async fn deliver_once_open(&self, number: &str, secret: &str, text: &str) {
        let end = Instant::now() + T;
        while self.deliver(number, secret, text).await != 200 {
            assert!(Instant::now() < end, "the webhook did not open");
            tokio::time::sleep(PAUSE).await;
        }
    }

    /// Meta's verification handshake with `token`: the status, and the body.
    async fn verify(&self, token: &str) -> (u16, String) {
        let raw = format!(
            "GET /hooks/whatsapp?hub.mode=subscribe&hub.verify_token={token}&hub.challenge=4242 \
             HTTP/1.1\r\nHost: localhost\r\nconnection: close\r\n\r\n"
        );
        request(self.http.local_addr(), &raw).await
    }

    /// The `authorization` header of every reply the Graph double was sent.
    fn bearers(&self) -> Vec<String> {
        self.transport
            .sent_headers()
            .iter()
            .map(|headers| {
                headers
                    .iter()
                    .find(|(name, _)| name == "authorization")
                    .map(|(_, value)| value.clone())
                    .unwrap_or_default()
            })
            .collect()
    }

    /// Waits until the Graph double has been sent `n` replies.
    async fn replies(&self, n: usize) {
        let end = Instant::now() + T;
        while self.transport.sent().len() < n {
            assert!(Instant::now() < end, "timed out waiting for reply {n}");
            tokio::time::sleep(PAUSE).await;
        }
    }
}

/// The next message a bot's queue gives its engine.
async fn next(channel: &Arc<dyn Channel>) -> Incoming {
    tokio::time::timeout(T, channel.recv())
        .await
        .expect("a message in time")
        .expect("the queue is open")
}

async fn request(addr: SocketAddr, raw: &str) -> (u16, String) {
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
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    (status, body)
}

/// A verification token written to `.env` while serve runs opens the handshake.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_verification_token_written_to_env_opens_the_handshake() {
    let served = Served::start(
        &config("W4V", &[("acme", &["111"])]),
        &env("W4V", Some("a-graph-token"), Some("a-secret"), None),
        &["acme"],
    )
    .await;
    assert_eq!(
        served.verify("verify-me").await.0,
        404,
        "closed while the token is unset"
    );

    served.save(
        SECRETS_FILE,
        &env(
            "W4V",
            Some("a-graph-token"),
            Some("a-secret"),
            Some("verify-me"),
        ),
    );
    let end = Instant::now() + T;
    loop {
        let (status, body) = served.verify("verify-me").await;
        if status == 200 {
            assert_eq!(body, "4242", "the challenge is answered");
            break;
        }
        assert!(Instant::now() < end, "the handshake did not open");
        tokio::time::sleep(PAUSE).await;
    }
}

/// An app secret removed from `.env` while serve runs closes the webhook: deliveries get 404.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removed_app_secret_gives_404() {
    let served = Served::start(
        &config("W4S", &[("acme", &["111"])]),
        &env(
            "W4S",
            Some("a-graph-token"),
            Some("a-secret"),
            Some("verify-me"),
        ),
        &["acme"],
    )
    .await;
    served.deliver_once_open("111", "a-secret", "hello").await;

    served.save(
        SECRETS_FILE,
        &env("W4S", Some("a-graph-token"), None, Some("verify-me")),
    );
    let end = Instant::now() + T;
    while served.deliver("111", "a-secret", "still there?").await != 404 {
        assert!(Instant::now() < end, "the webhook did not close");
        tokio::time::sleep(PAUSE).await;
    }
}

/// A number moved to the other bot in `config.toml` while serve runs: its next message reaches
/// that bot's queue.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_moved_number_reaches_the_other_bot_s_queue() {
    let keys = env(
        "W4M",
        Some("a-graph-token"),
        Some("a-secret"),
        Some("verify-me"),
    );
    let served = Served::start(
        &config("W4M", &[("sales", &["111", "222"]), ("returns", &[])]),
        &keys,
        &["sales", "returns"],
    )
    .await;
    let (sales, returns) = (served.channel("sales"), served.channel("returns"));
    served.deliver_once_open("222", "a-secret", "before").await;
    let first = next(&sales).await;
    assert!(
        first.session.0.starts_with("sales/whatsapp/"),
        "{}",
        first.session.0
    );

    served.save(
        CONFIG_FILE,
        &config("W4M", &[("sales", &["111"]), ("returns", &["222"])]),
    );
    // Until the move is applied a message to 222 still reaches sales; once it is, returns.
    let end = Instant::now() + T;
    loop {
        assert!(Instant::now() < end, "222 never reached returns");
        assert_eq!(served.deliver("222", "a-secret", "after").await, 200);
        tokio::select! {
            at_sales = next(&sales) => {
                assert!(at_sales.session.0.starts_with("sales/"), "{}", at_sales.session.0);
            }
            at_returns = next(&returns) => {
                assert!(
                    at_returns.session.0.starts_with("returns/whatsapp/"),
                    "{}",
                    at_returns.session.0
                );
                assert_eq!(at_returns.text, "after");
                break;
            }
        }
        tokio::time::sleep(PAUSE).await;
    }
}

/// An access token rotated in `.env` while serve runs is on the next reply of a conversation
/// that was already open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rotated_access_token_is_on_the_next_reply_of_an_open_conversation() {
    let served = Served::start(
        &config("W4R", &[("acme", &["111"])]),
        &env(
            "W4R",
            Some("token-one"),
            Some("a-secret"),
            Some("verify-me"),
        ),
        &["acme"],
    )
    .await;
    let acme = served.channel("acme");
    served.deliver_once_open("111", "a-secret", "hello").await;
    let first = next(&acme).await;
    acme.send(&first.session, "hi").await.expect("the reply");
    served.replies(1).await;
    assert_eq!(served.bearers(), ["Bearer token-one"]);

    served.save(
        SECRETS_FILE,
        &env(
            "W4R",
            Some("token-two"),
            Some("a-secret"),
            Some("verify-me"),
        ),
    );
    // Each turn of the same conversation answers; until the rotation is applied with the old
    // token, then with the new one.
    let end = Instant::now() + T;
    for sent in 2.. {
        assert!(Instant::now() < end, "the new token was never used");
        assert_eq!(served.deliver("111", "a-secret", "and now?").await, 200);
        let message = next(&acme).await;
        assert_eq!(message.session, first.session, "the same conversation");
        acme.send(&message.session, "yes").await.expect("the reply");
        served.replies(sent).await;
        match served.bearers().last().map(String::as_str) {
            Some("Bearer token-two") => break,
            Some("Bearer token-one") => tokio::time::sleep(PAUSE).await,
            other => panic!("a reply with {other:?}"),
        }
    }
}

/// The store's own files change all the time in the watched folder and do not wake a reload;
/// a change to either file, a rename onto one, an error or a rescan notice does.
#[test]
fn only_the_two_files_wake_a_reload() {
    use notify::event::{AccessKind, Flag, ModifyKind, RenameMode};
    let modify = |name: &str| {
        Ok(
            notify::Event::new(notify::EventKind::Modify(ModifyKind::Any))
                .add_path(Path::new("dir").join(name)),
        )
    };
    assert!(!touches(&modify("ns.sqlite-wal")));
    assert!(!touches(&modify("ns.sqlite")));
    assert!(touches(&modify(CONFIG_FILE)));
    assert!(touches(&modify(SECRETS_FILE)));
    let rename = notify::Event::new(notify::EventKind::Modify(ModifyKind::Name(
        RenameMode::Both,
    )))
    .add_path(PathBuf::from(".env.saving"))
    .add_path(PathBuf::from(".env"));
    assert!(touches(&Ok(rename)));
    let read = notify::Event::new(notify::EventKind::Access(AccessKind::Any))
        .add_path(PathBuf::from(CONFIG_FILE));
    assert!(!touches(&Ok(read)), "a reload's own read");
    assert!(touches(&Err(notify::Error::generic("lost"))));
    let rescan = notify::Event::new(notify::EventKind::Other).set_flag(Flag::Rescan);
    assert!(touches(&Ok(rescan)));
}

/// A file that does not load keeps the webhook as it was and is said once, not on every save;
/// a change applied says what changed. What else changed is applied to the bots, and a changed
/// shared section is named as needing a restart (one-process plan B5, Q14).
#[test]
fn a_file_that_does_not_load_is_said_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let endpoint = PlatformEndpoint::new(
        CHANNEL,
        MockReplyTransport::new(vec![]),
        Arc::new(SqliteStore::open(&dir.path().join("ns.sqlite")).expect("a store")),
    );
    let mut last = Last {
        state: State::Closed(WhyClosed::NoNumber),
        kept: None,
    };
    let keep = || Reload::Keep {
        why: "config.toml: a half-written line".to_string(),
    };
    assert_eq!(apply(&endpoint, keep(), &mut last).len(), 1);
    assert!(apply(&endpoint, keep(), &mut last).is_empty(), "said once");

    let closed = |env: &str| {
        Reload::Apply(Wanted::Closed {
            why: WhyClosed::VerifyUnset { env: env.into() },
        })
    };
    let lines = apply(&endpoint, closed("W4K_VERIFY"), &mut last);
    assert!(lines[0].contains("W4K_VERIFY"), "{lines:?}");
    let shared = |listen: &str| {
        crate::config::AppConfig::parse(&format!("[serve]\nlisten = {listen:?}\n"))
            .expect("a config")
    };
    let restart = restart_lines(
        &mut BTreeSet::new(),
        &shared("127.0.0.1:7001"),
        &shared("127.0.0.1:7002"),
    );
    assert!(
        restart
            .last()
            .is_some_and(|l| l.contains("[serve]") && l.contains("needs a restart")),
        "{restart:?}"
    );
    assert!(
        apply(&endpoint, closed("W4K_VERIFY"), &mut last).is_empty(),
        "no change, nothing said"
    );
}

/// Telegram plan T4: the same watch, applying Telegram.
mod telegram;

/// One-process plan B5: the same watch, applying the bots.
mod bots;
