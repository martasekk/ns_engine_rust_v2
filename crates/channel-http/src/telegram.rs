//! Telegram, through the Bot API: the second platform (Telegram plan).
//!
//! It differs from WhatsApp in the two places a platform can differ:
//!
//! - **Who a delivery is for.** A webhook delivery is one `Update`, and nothing
//!   in it names the Telegram bot it was sent to. What tells our bots apart is
//!   the secret Telegram echoes in `X-Telegram-Bot-Api-Secret-Token`: each bot
//!   has its own, derived from its token ([`webhook_secret`]), and registered
//!   with Telegram by [`set_webhook`]. A match is both the proof that the
//!   delivery came from Telegram and the bot it is for, as the business number
//!   inside a signed payload is on WhatsApp. Nothing is parsed before it.
//! - **One token per bot.** Each of our bots is its own Telegram bot, so a reply
//!   is sent with the token of the bot the message was for, read at the moment
//!   of sending: a rotated token reaches every conversation already open.
//!
//! Only a text message in a private chat runs a turn. A group would have every
//! member's message answered in front of the group, and an edit or a photo has
//! no turn of its own here; each is skipped with a log line, and the delivery
//! still answered `200`, so Telegram does not send it again.
//!
//! A customer is the chat's id, which in a private chat is the user's: the
//! session is `<bot>/telegram/<chat id>`. Telegram's `update_id` is not the
//! dedupe key: after a week without updates it starts again at random. The key
//! is the bot, the chat and the message's id inside that chat.

use std::time::Duration;

use async_trait::async_trait;
use nscore::SessionId;
use nsidentity::hmac_sha256;

use crate::platform::{Arrival, Conversation, Platform, Rejected, ReplyTo, ReplyTransport};
use crate::whatsapp::{ct_eq, hex};

/// The channel segment in a session id: `<bot>/telegram/<chat id>`, and the
/// last segment of the webhook's route, `/hooks/telegram`.
pub const CHANNEL: &str = "telegram";
/// Where the Bot API is, unless a test or a local Bot API server says otherwise.
pub const DEFAULT_API_BASE: &str = "https://api.telegram.org";
/// The longest text one `sendMessage` takes, in characters.
const MAX_TEXT: usize = 4096;
/// The header Telegram echoes a webhook's secret in.
const SECRET_HEADER: &str = "x-telegram-bot-api-secret-token";
/// What a webhook secret is derived with, beside the token.
const SECRET_LABEL: &[u8] = b"ns telegram webhook";
/// Tries per part of a reply, after the first part went out (see `reply`).
const PART_ATTEMPTS: u32 = 3;
/// The longest a 429's `retry_after` is waited, so one reply cannot hold its
/// conversation for minutes.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

/// One of our bots, and the Telegram bot it is: its token, never logged.
#[derive(Clone, PartialEq, Eq)]
pub struct TelegramBot {
    pub bot: String,
    pub token: String,
}

impl std::fmt::Debug for TelegramBot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramBot")
            .field("bot", &self.bot)
            .field("token", &"<hidden>")
            .finish()
    }
}

/// The secret Telegram is asked to send with every delivery for the bot whose
/// token this is: 64 hex characters, which `setWebhook` takes. Derived rather
/// than stored, so there is no second key to set; whoever has the token
/// controls the Telegram bot anyway.
pub fn webhook_secret(token: &str) -> String {
    hex(&hmac_sha256(token.as_bytes(), SECRET_LABEL))
}

/// Why Telegram did not take a `setWebhook` or `deleteWebhook`.
#[derive(Debug, thiserror::Error)]
pub enum WebhookError {
    /// Telegram was not reached. The text never holds the token.
    #[error("telegram was not reached: {0}")]
    Unreached(String),
    /// Telegram answered, and said no.
    #[error("telegram answered {status}: {description}")]
    Refused { status: u16, description: String },
}

/// Tells Telegram to deliver `bot`'s updates to `url`, with its secret, text
/// messages only. Updates waiting at Telegram are kept, so nothing sent while
/// the webhook moved is lost.
pub async fn set_webhook(
    transport: &dyn ReplyTransport,
    api_base: &str,
    bot: &TelegramBot,
    url: &str,
) -> Result<(), WebhookError> {
    let body = serde_json::json!({
        "url": url,
        "secret_token": webhook_secret(&bot.token),
        "allowed_updates": ["message"],
        "drop_pending_updates": false,
    });
    call(transport, api_base, &bot.token, "setWebhook", &body).await
}

/// Tells Telegram to stop delivering `bot`'s updates, keeping those that wait,
/// for a bot whose token was taken away.
pub async fn delete_webhook(
    transport: &dyn ReplyTransport,
    api_base: &str,
    bot: &TelegramBot,
) -> Result<(), WebhookError> {
    let body = serde_json::json!({ "drop_pending_updates": false });
    call(transport, api_base, &bot.token, "deleteWebhook", &body).await
}

/// One Bot API call whose answer is `{ "ok": true }` or an error.
async fn call(
    transport: &dyn ReplyTransport,
    api_base: &str,
    token: &str,
    method: &str,
    body: &serde_json::Value,
) -> Result<(), WebhookError> {
    let url = method_url(api_base, token, method);
    let (status, answered) = transport
        .post_json(&url, &[], body)
        .await
        .map_err(|e| WebhookError::Unreached(hide(&e, token)))?;
    if (200..300).contains(&status) && answered["ok"].as_bool() != Some(false) {
        return Ok(());
    }
    Err(WebhookError::Refused {
        status,
        description: hide(&description(&answered), token),
    })
}

/// `<api base>/bot<token>/<method>`: the Bot API puts the token in the path.
fn method_url(api_base: &str, token: &str, method: &str) -> String {
    format!("{}/bot{token}/{method}", api_base.trim_end_matches('/'))
}

/// An error text with the token taken out: a transport's error can quote the
/// URL, and the URL holds the token.
fn hide(text: &str, token: &str) -> String {
    if token.is_empty() {
        return text.to_string();
    }
    text.replace(token, "<token>")
}

/// Telegram's own reason, or the whole answer when it gave none.
fn description(answered: &serde_json::Value) -> String {
    answered["description"]
        .as_str()
        .map_or_else(|| answered.to_string(), str::to_string)
}

/// The adapter: every bot this process answers on Telegram.
#[derive(Debug, Clone)]
pub struct Telegram {
    /// Each bot, with its secret computed once.
    bots: Vec<(TelegramBot, String)>,
    api_base: String,
}

impl Telegram {
    pub fn new(bots: Vec<TelegramBot>) -> Telegram {
        Telegram {
            bots: bots
                .into_iter()
                .map(|b| {
                    let secret = webhook_secret(&b.token);
                    (b, secret)
                })
                .collect(),
            api_base: DEFAULT_API_BASE.to_string(),
        }
    }

    pub fn with_api_base(mut self, api_base: impl Into<String>) -> Telegram {
        self.api_base = api_base.into();
        self
    }

    /// The bot whose secret `presented` is, compared in constant time against
    /// every bot, so the time taken does not say which bot came close.
    fn bot_with_secret(&self, presented: &str) -> Option<&TelegramBot> {
        let mut found = None;
        for (bot, secret) in &self.bots {
            if ct_eq(presented.as_bytes(), secret.as_bytes()) && found.is_none() {
                found = Some(bot);
            }
        }
        found
    }

    fn token_of(&self, bot: &str) -> Option<&str> {
        self.bots
            .iter()
            .find(|(b, _)| b.bot == bot)
            .map(|(b, _)| b.token.as_str())
    }

    /// One `sendMessage`. On a 429 the `retry_after` Telegram asks for is
    /// waited (at most [`MAX_RETRY_AFTER`]) before the error is returned, so
    /// whoever tries again does not hit the limit at once.
    async fn send_one(
        &self,
        transport: &dyn ReplyTransport,
        token: &str,
        chat: &serde_json::Value,
        text: &str,
    ) -> Result<(), String> {
        let url = method_url(&self.api_base, token, "sendMessage");
        let body = serde_json::json!({ "chat_id": chat, "text": text });
        let (status, answered) = transport
            .post_json(&url, &[], &body)
            .await
            .map_err(|e| format!("telegram was not reached: {}", hide(&e, token)))?;
        if (200..300).contains(&status) && answered["ok"].as_bool() != Some(false) {
            return Ok(());
        }
        if status == 429 {
            let wait = answered["parameters"]["retry_after"]
                .as_u64()
                .map_or(Duration::from_secs(1), Duration::from_secs)
                .min(MAX_RETRY_AFTER);
            tokio::time::sleep(wait).await;
        }
        Err(format!(
            "telegram answered {status}: {}",
            hide(&description(&answered), token)
        ))
    }
}

#[async_trait]
impl Platform for Telegram {
    fn name(&self) -> &str {
        CHANNEL
    }

    fn accept(&self, headers: &[(String, String)], raw: &[u8]) -> Result<Vec<Arrival>, Rejected> {
        let presented = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(SECRET_HEADER))
            .map(|(_, v)| v.trim())
            .ok_or(Rejected::Unsigned)?;
        if self.bots.is_empty() {
            return Err(Rejected::NoSecret);
        }
        // Checked before the body is parsed: nothing unproven is read.
        let bot = self
            .bot_with_secret(presented)
            .ok_or(Rejected::BadSignature)?;

        let update: Update =
            serde_json::from_slice(raw).map_err(|e| Rejected::Malformed(e.to_string()))?;
        let Some(message) = update.message else {
            eprintln!(
                "http: telegram: {}: skipped update {}: not a new message",
                bot.bot, update.update_id
            );
            return Ok(Vec::new());
        };
        if message.chat.kind != "private" {
            eprintln!(
                "http: telegram: {}: skipped message {} in a {} chat: only private chats are \
                 answered",
                bot.bot, message.message_id, message.chat.kind
            );
            return Ok(Vec::new());
        }
        let Some(text) = message.text.filter(|t| !t.trim().is_empty()) else {
            eprintln!(
                "http: telegram: {}: skipped message {}: not text",
                bot.bot, message.message_id
            );
            return Ok(Vec::new());
        };
        let chat = message.chat.id.to_string();
        Ok(vec![Arrival {
            bot: bot.bot.clone(),
            session: self.conversation(&bot.bot, &chat).session,
            text,
            message_id: format!("{}:{chat}:{}", bot.bot, message.message_id),
            at: message.date,
            reply_to: ReplyTo {
                user: chat,
                phone: None,
                from: bot.bot.clone(),
            },
        }])
    }

    fn conversation(&self, bot: &str, customer: &str) -> Conversation {
        Conversation {
            session: SessionId(format!("{bot}/{CHANNEL}/{customer}")),
        }
    }

    /// A reply longer than one message is sent as several, split at a line
    /// break or a space. When the first part fails nothing went out, and the
    /// error lets the caller try the whole reply again. A later part is tried
    /// here, [`PART_ATTEMPTS`] times: sending the whole reply again would
    /// repeat what the customer already has, so a part that still fails is
    /// logged and the reply counted as sent (it is whole in the log).
    async fn reply(
        &self,
        transport: &dyn ReplyTransport,
        to: &ReplyTo,
        text: &str,
    ) -> Result<(), String> {
        let token = self
            .token_of(&to.from)
            .ok_or_else(|| format!("no Telegram token for bot {:?}", to.from))?;
        // The chat's id is a number; a stored one that is not is sent as text,
        // which Telegram also takes.
        let chat = to.user.parse::<i64>().map_or_else(
            |_| serde_json::Value::from(to.user.as_str()),
            serde_json::Value::from,
        );
        let parts = split(text, MAX_TEXT);
        let total = parts.len();
        for (index, part) in parts.into_iter().enumerate() {
            if index == 0 {
                self.send_one(transport, token, &chat, part).await?;
                continue;
            }
            let mut attempt = 1;
            loop {
                match self.send_one(transport, token, &chat, part).await {
                    Ok(()) => break,
                    Err(_) if attempt < PART_ATTEMPTS => {
                        tokio::time::sleep(Duration::from_millis(250 * u64::from(attempt))).await;
                        attempt += 1;
                    }
                    Err(e) => {
                        eprintln!(
                            "http: telegram: {}: part {} of {total} of a reply was not sent ({e}); \
                             the reply is whole in the log",
                            to.from,
                            index + 1,
                        );
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }
}

/// `text` in parts of at most `max` characters, each cut at the last line
/// break, else the last space, else at `max`. Nothing is dropped but the
/// break or space a cut is made at.
fn split(text: &str, max: usize) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while rest.chars().count() > max {
        // The byte offset of the character just past the limit.
        let limit = rest
            .char_indices()
            .nth(max)
            .map_or(rest.len(), |(at, _)| at);
        let head = &rest[..limit];
        let (cut, skip) = match head.rfind('\n').or_else(|| head.rfind(' ')) {
            Some(at) if at > 0 => (at, 1),
            _ => (limit, 0),
        };
        parts.push(&rest[..cut]);
        rest = &rest[cut + skip..];
    }
    parts.push(rest);
    parts
}

// The part of an `Update` this adapter reads. Everything else is ignored by
// omission, so a field Telegram adds never breaks a delivery.
#[derive(serde::Deserialize)]
struct Update {
    update_id: i64,
    #[serde(default)]
    message: Option<Message>,
}

#[derive(serde::Deserialize)]
struct Message {
    message_id: i64,
    #[serde(default)]
    date: u64,
    chat: Chat,
    #[serde(default)]
    text: Option<String>,
}

#[derive(serde::Deserialize)]
struct Chat {
    id: i64,
    #[serde(rename = "type")]
    kind: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MockReplyTransport;

    fn bots() -> Telegram {
        Telegram::new(vec![
            TelegramBot {
                bot: "sales".into(),
                token: "111:sales-token".into(),
            },
            TelegramBot {
                bot: "returns".into(),
                token: "222:returns-token".into(),
            },
        ])
        .with_api_base("https://telegram.test")
    }

    fn signed(token: &str) -> Vec<(String, String)> {
        vec![(
            "X-Telegram-Bot-Api-Secret-Token".to_string(),
            webhook_secret(token),
        )]
    }

    fn update(chat_type: &str, text: Option<&str>) -> Vec<u8> {
        let mut message = serde_json::json!({
            "message_id": 7,
            "date": 1_700_000_000u64,
            "from": { "id": 4242424242i64, "is_bot": false, "first_name": "Ann" },
            "chat": { "id": 4242424242i64, "type": chat_type },
        });
        if let Some(text) = text {
            message["text"] = serde_json::Value::from(text);
        }
        serde_json::json!({ "update_id": 900, "message": message })
            .to_string()
            .into_bytes()
    }

    /// The secret names the bot: a delivery with returns' secret reaches returns, never sales.
    #[test]
    fn a_delivery_reaches_the_bot_whose_secret_it_carries() {
        let arrivals = bots()
            .accept(
                &signed("222:returns-token"),
                &update("private", Some("hello")),
            )
            .expect("accepted");
        assert_eq!(arrivals.len(), 1);
        let a = &arrivals[0];
        assert_eq!(a.bot, "returns");
        assert_eq!(a.session.0, "returns/telegram/4242424242");
        assert_eq!(a.text, "hello");
        assert_eq!(a.message_id, "returns:4242424242:7");
        assert_eq!(a.at, 1_700_000_000);
        assert_eq!(
            a.reply_to,
            ReplyTo {
                user: "4242424242".into(),
                phone: None,
                from: "returns".into()
            }
        );
    }

    /// No header, or a secret no bot has, is refused before the body is read.
    #[test]
    fn a_delivery_without_a_known_secret_is_refused() {
        let telegram = bots();
        let body = update("private", Some("hello"));
        assert!(matches!(
            telegram.accept(&[], &body),
            Err(Rejected::Unsigned)
        ));
        assert!(matches!(
            telegram.accept(&signed("333:someone-else"), &body),
            Err(Rejected::BadSignature)
        ));
        // Not even parsed: a body that is not JSON gives the same answer.
        assert!(matches!(
            telegram.accept(&signed("333:someone-else"), b"not json"),
            Err(Rejected::BadSignature)
        ));
        // With no bot, nothing is accepted.
        assert!(matches!(
            Telegram::new(vec![]).accept(&signed("111:sales-token"), &body),
            Err(Rejected::NoSecret)
        ));
    }

    /// A group message, a message with no text and an update that is not a new message are
    /// skipped, and the delivery is still taken.
    #[test]
    fn what_is_not_a_private_text_message_is_skipped() {
        let telegram = bots();
        let sales = signed("111:sales-token");
        for body in [
            update("group", Some("hi all")),
            update("supergroup", Some("hi all")),
            update("private", None),
            update("private", Some("   ")),
            serde_json::json!({ "update_id": 901, "edited_message": {} })
                .to_string()
                .into_bytes(),
        ] {
            let arrivals = telegram.accept(&sales, &body).expect("taken");
            assert!(arrivals.is_empty());
        }
    }

    /// The same token gives the same secret, another token another one, in the characters
    /// Telegram allows.
    #[test]
    fn the_secret_is_the_token_s_own() {
        let one = webhook_secret("111:sales-token");
        assert_eq!(one, webhook_secret("111:sales-token"));
        assert_ne!(one, webhook_secret("111:rotated"));
        assert_eq!(one.len(), 64);
        assert!(one.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    /// A reply goes to the chat, with the token of the bot it answers for, read from the
    /// adapter: a replaced adapter with a rotated token sends with the new one.
    #[tokio::test]
    async fn a_reply_carries_its_bot_s_token_of_the_moment() {
        let transport = MockReplyTransport::new(vec![]);
        let to = ReplyTo {
            user: "4242424242".into(),
            phone: None,
            from: "sales".into(),
        };
        bots()
            .reply(transport.as_ref(), &to, "thanks")
            .await
            .expect("sent");
        let rotated = Telegram::new(vec![TelegramBot {
            bot: "sales".into(),
            token: "111:rotated".into(),
        }])
        .with_api_base("https://telegram.test");
        rotated
            .reply(transport.as_ref(), &to, "again")
            .await
            .expect("sent");
        let sent = transport.sent();
        assert_eq!(
            sent[0].0,
            "https://telegram.test/bot111:sales-token/sendMessage"
        );
        assert_eq!(sent[0].1["chat_id"], 4242424242i64);
        assert_eq!(sent[0].1["text"], "thanks");
        assert_eq!(
            sent[1].0,
            "https://telegram.test/bot111:rotated/sendMessage"
        );
    }

    /// A reply for a bot the adapter has no token for is an error, not a send.
    #[tokio::test]
    async fn a_reply_for_a_bot_without_a_token_is_an_error() {
        let transport = MockReplyTransport::new(vec![]);
        let to = ReplyTo {
            user: "1".into(),
            phone: None,
            from: "support".into(),
        };
        assert!(bots().reply(transport.as_ref(), &to, "x").await.is_err());
        assert!(transport.sent().is_empty());
    }

    /// A reply longer than one message goes out in parts, cut at a line break.
    #[tokio::test]
    async fn a_long_reply_is_split_at_a_line_break() {
        let transport = MockReplyTransport::new(vec![]);
        let first = "a".repeat(4000);
        let second = "b".repeat(200);
        let text = format!("{first}\n{second}");
        let to = ReplyTo {
            user: "4242424242".into(),
            phone: None,
            from: "sales".into(),
        };
        bots()
            .reply(transport.as_ref(), &to, &text)
            .await
            .expect("sent");
        let texts: Vec<String> = transport
            .sent()
            .iter()
            .map(|(_, body)| body["text"].as_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(texts, [first, second]);
    }

    #[test]
    fn split_cuts_at_a_space_or_at_the_limit_and_counts_characters() {
        assert_eq!(split("abc def", 5), ["abc", "def"]);
        assert_eq!(split("abcdefgh", 3), ["abc", "def", "gh"]);
        // Characters, not bytes: four two-byte letters fit a limit of four.
        assert_eq!(split("čšžř", 4), ["čšžř"]);
        assert_eq!(split("čšžřá", 4), ["čšžř", "á"]);
        assert_eq!(split("", 4), [""]);
    }

    /// A 429 waits Telegram's `retry_after` before the error is returned.
    #[tokio::test]
    async fn a_429_waits_retry_after() {
        let transport = MockReplyTransport::new(vec![Ok((
            429,
            serde_json::json!({ "ok": false, "error_code": 429,
                "description": "Too Many Requests: retry after 1",
                "parameters": { "retry_after": 1 } }),
        ))]);
        let to = ReplyTo {
            user: "1".into(),
            phone: None,
            from: "sales".into(),
        };
        let started = std::time::Instant::now();
        let e = bots()
            .reply(transport.as_ref(), &to, "x")
            .await
            .expect_err("a 429 is an error");
        assert!(started.elapsed() >= Duration::from_secs(1), "{e}");
        assert!(e.contains("429"), "{e}");
    }

    /// `setWebhook` names the URL, the bot's own secret and text messages only, and keeps what
    /// waits; an answer of `ok: false` is Telegram's reason, without the token.
    #[tokio::test]
    async fn set_webhook_registers_the_url_and_the_bot_s_secret() {
        let transport = MockReplyTransport::new(vec![
            Ok((200, serde_json::json!({ "ok": true, "result": true }))),
            Ok((
                401,
                serde_json::json!({ "ok": false, "error_code": 401,
                    "description": "Unauthorized" }),
            )),
        ]);
        let bot = TelegramBot {
            bot: "sales".into(),
            token: "111:sales-token".into(),
        };
        set_webhook(
            transport.as_ref(),
            "https://telegram.test/",
            &bot,
            "https://bot.example.com/hooks/telegram",
        )
        .await
        .expect("registered");
        let (url, body) = &transport.sent()[0];
        assert_eq!(url, "https://telegram.test/bot111:sales-token/setWebhook");
        assert_eq!(body["url"], "https://bot.example.com/hooks/telegram");
        assert_eq!(body["secret_token"], webhook_secret("111:sales-token"));
        assert_eq!(body["allowed_updates"], serde_json::json!(["message"]));
        assert_eq!(body["drop_pending_updates"], false);

        let refused = delete_webhook(transport.as_ref(), "https://telegram.test", &bot)
            .await
            .expect_err("refused");
        assert!(refused.to_string().contains("Unauthorized"), "{refused}");
        assert_eq!(
            transport.sent()[1].0,
            "https://telegram.test/bot111:sales-token/deleteWebhook"
        );
    }

    /// A transport error that quotes the URL never carries the token on.
    #[test]
    fn the_token_is_taken_out_of_an_error() {
        let e = hide(
            "error sending request for url (https://api.telegram.org/bot111:secret/sendMessage)",
            "111:secret",
        );
        assert!(!e.contains("111:secret"), "{e}");
        assert!(format!(
            "{:?}",
            TelegramBot {
                bot: "b".into(),
                token: "111:secret".into()
            }
        )
        .contains("<hidden>"));
    }
}
