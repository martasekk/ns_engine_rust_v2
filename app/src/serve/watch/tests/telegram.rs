//! Telegram plan T4: the watch applies Telegram too, over a temp folder as W4's tests do, with
//! serve's own parts and a Bot API double. The endpoint starts closed and the webhook task has
//! told Telegram nothing, as serve starts when the files were not ready.

use super::*;
use crate::serve::webhooks::{self, Webhooks};
use nschannel_http::telegram::{webhook_secret, CHANNEL as TELEGRAM};

const API: &str = "https://telegram.test";
const PUBLIC: &str = "https://bot.example.com";
const CHAT: i64 = 4242;

/// A `config.toml` with `[http] public_url`, the Bot API double's address, and each bot naming
/// its token variable. `bots` is `(id, variable)`.
fn tg_config(bots: &[(&str, &str)]) -> String {
    let mut text = format!(
        "[llm]\nprovider = \"ollama\"\n\
         [http]\nlisten = \"127.0.0.1:0\"\npublic_url = \"{PUBLIC}\"\n\
         [telegram]\napi_base = \"{API}\"\n"
    );
    for (id, env) in bots {
        text.push_str(&format!(
            "[[bots]]\nid = {id:?}\ntelegram_token_env = {env:?}\n"
        ));
    }
    text
}

/// Serve's Telegram parts over one folder, with the watch running. WhatsApp's endpoint is there
/// and stays closed: no bot lists a number.
struct TgServed {
    dir: tempfile::TempDir,
    http: Arc<HttpChannel>,
    channels: Vec<(String, Arc<dyn Channel>)>,
    /// The Bot API double: the replies and the webhook calls both go to it.
    api: Arc<MockReplyTransport>,
    sent: std::sync::atomic::AtomicI64,
}

impl TgServed {
    async fn start(config_text: &str, env_text: &str, bots: &[&str]) -> TgServed {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join(CONFIG_FILE), config_text).expect("config.toml");
        std::fs::write(dir.path().join(SECRETS_FILE), env_text).expect(".env");
        let store = Arc::new(SqliteStore::open(&dir.path().join("ns.sqlite")).expect("the store"));
        let hub = nschannel_hub::Hub::new();
        let running: Vec<String> = bots.iter().map(|b| (*b).to_string()).collect();
        let channels = running
            .iter()
            .map(|bot| {
                let channel = super::super::super::open_channel(&hub, bot).expect("an open hub");
                (bot.clone(), channel)
            })
            .collect();
        let api = MockReplyTransport::new(vec![]);
        let whatsapp = PlatformEndpoint::new(CHANNEL, api.clone(), store.clone());
        let telegram = PlatformEndpoint::new(TELEGRAM, api.clone(), store.clone());
        let endpoints = vec![whatsapp.clone(), telegram.clone()];
        let http = HttpChannel::bind_on(
            hub.clone(),
            HttpConfig {
                listen: "127.0.0.1:0".into(),
                ..HttpConfig::default()
            },
            Arc::new(nsidentity::SharedTokenResolver::new("a-token", bots[0])),
            endpoints.clone(),
        )
        .await
        .expect("bind loopback");
        super::super::super::start_pumps(&store, &endpoints, &hub, &running)
            .await
            .expect("the pumps start");
        let quick = vec![Duration::from_millis(20); 3];
        start(
            Files {
                dir: dir.path().to_path_buf(),
                from_env_file: BTreeSet::new(),
                running,
            },
            whatsapp,
            State::Closed(WhyClosed::NoNumber),
            Some(TelegramWatch {
                endpoint: telegram,
                at_start: TelegramState::Closed(TelegramClosed::NoBot),
                webhooks: Webhooks::start(api.clone(), quick, webhooks::Wanted::default()),
            }),
        )
        .expect("the watch starts");
        TgServed {
            dir,
            http,
            channels,
            api,
            sent: std::sync::atomic::AtomicI64::new(0),
        }
    }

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

    /// A new private message from the customer, sent with the secret of `token`, and the status.
    async fn deliver(&self, token: &str, text: &str) -> u16 {
        let n = self.sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = serde_json::json!({
            "update_id": n,
            "message": {
                "message_id": n,
                "date": 1_700_000_000,
                "chat": { "id": CHAT, "type": "private" },
                "text": text,
            },
        })
        .to_string();
        let raw = format!(
            "POST /hooks/telegram HTTP/1.1\r\nHost: localhost\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\n\
             x-telegram-bot-api-secret-token: {}\r\n\r\n{body}",
            body.len(),
            webhook_secret(token)
        );
        request(self.http.local_addr(), &raw).await.0
    }

    /// Delivers until the webhook takes a message sent with `token`'s secret.
    async fn deliver_once_open(&self, token: &str, text: &str) {
        let end = Instant::now() + T;
        while self.deliver(token, text).await != 200 {
            assert!(
                Instant::now() < end,
                "the webhook did not take {token}'s secret"
            );
            tokio::time::sleep(PAUSE).await;
        }
    }

    /// Every call the Bot API double was sent, as `(method, token)`.
    fn calls(&self) -> Vec<(String, String)> {
        self.api
            .sent()
            .into_iter()
            .map(|(url, _)| {
                let path = url.strip_prefix(&format!("{API}/bot")).unwrap_or(&url);
                let (token, method) = path.rsplit_once('/').unwrap_or((path, ""));
                (method.to_string(), token.to_string())
            })
            .collect()
    }

    /// Waits until the double has been sent `call`.
    async fn called(&self, method: &str, token: &str) {
        let end = Instant::now() + T;
        let call = (method.to_string(), token.to_string());
        while !self.calls().contains(&call) {
            assert!(Instant::now() < end, "no {call:?} in {:?}", self.calls());
            tokio::time::sleep(PAUSE).await;
        }
    }

    /// The webhook URL sent with the first `setWebhook`.
    fn webhook_url(&self) -> String {
        self.api
            .sent()
            .into_iter()
            .find(|(url, _)| url.ends_with("/setWebhook"))
            .and_then(|(_, body)| body["url"].as_str().map(str::to_string))
            .unwrap_or_default()
    }
}

/// A token written to `.env` while serve runs opens Telegram for its bot, and serve tells
/// Telegram to deliver to `<public_url>/hooks/telegram` with that token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_telegram_token_written_to_env_opens_it_and_tells_telegram() {
    let served = TgServed::start(&tg_config(&[("acme", "T4O_TOKEN")]), "", &["acme"]).await;
    assert_eq!(
        served.deliver("1:one", "too early").await,
        404,
        "closed while the token is unset"
    );

    served.save(SECRETS_FILE, "T4O_TOKEN=\"1:one\"\n");
    served.deliver_once_open("1:one", "hello").await;
    let message = next(&served.channel("acme")).await;
    assert_eq!(message.session.0, format!("acme/{TELEGRAM}/{CHAT}"));
    assert_eq!(message.text, "hello");
    served.called("setWebhook", "1:one").await;
    assert_eq!(served.webhook_url(), format!("{PUBLIC}/hooks/telegram"));
}

/// A token rotated in `.env` while serve runs: Telegram is told with the new token, the old one's
/// webhook is deleted, and the next reply of the open conversation carries the new token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rotated_telegram_token_is_on_the_next_reply_and_told_to_telegram() {
    let served = TgServed::start(
        &tg_config(&[("acme", "T4R_TOKEN")]),
        "T4R_TOKEN=\"1:one\"\n",
        &["acme"],
    )
    .await;
    let acme = served.channel("acme");
    served.deliver_once_open("1:one", "hello").await;
    let first = next(&acme).await;
    acme.send(&first.session, "hi").await.expect("the reply");
    served.called("sendMessage", "1:one").await;

    served.save(SECRETS_FILE, "T4R_TOKEN=\"1:two\"\n");
    // Telegram sends the new secret once told; the webhook takes it once the rotation applies.
    served.deliver_once_open("1:two", "and now?").await;
    let message = next(&acme).await;
    assert_eq!(message.session, first.session, "the same conversation");
    acme.send(&message.session, "yes").await.expect("the reply");
    served.called("sendMessage", "1:two").await;
    served.called("deleteWebhook", "1:one").await;
    served.called("setWebhook", "1:two").await;
    assert_eq!(
        served.deliver("1:one", "old secret").await,
        403,
        "the old token's secret is refused"
    );
}

/// A token removed from `.env` while serve runs: deliveries get 404, and Telegram is told to stop
/// delivering with the token it knew.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removed_telegram_token_gives_404_and_deletes_the_webhook() {
    let served = TgServed::start(
        &tg_config(&[("acme", "T4D_TOKEN")]),
        "T4D_TOKEN=\"1:one\"\n",
        &["acme"],
    )
    .await;
    served.deliver_once_open("1:one", "hello").await;
    served.called("setWebhook", "1:one").await;

    served.save(SECRETS_FILE, "");
    let end = Instant::now() + T;
    while served.deliver("1:one", "still there?").await != 404 {
        assert!(Instant::now() < end, "the webhook did not close");
        tokio::time::sleep(PAUSE).await;
    }
    served.called("deleteWebhook", "1:one").await;
}
