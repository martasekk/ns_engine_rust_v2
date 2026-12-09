//! WhatsApp, through Meta's Cloud API: the first platform, and the shape of
//! any other.
//!
//! What makes it worth implementing rather than describing is that it breaks
//! the assumptions a socket bakes in, and breaking them here is what keeps
//! the seams honest:
//!
//! - **The sender's id is not a credential.** `from_user_id` and `from` are
//!   strings in a JSON body; anyone can type one. What is verified is the HMAC-SHA256
//!   over the raw body in `X-Hub-Signature-256`, made with the company's one
//!   app secret, and the bot is taken from the *business* phone number id
//!   inside that verified payload.
//! - **One account, several numbers.** The company has one Meta app: one
//!   secret, one access token. Each business number it lists is routed to one
//!   bot (sales, returns), and a number nobody lists is refused.
//! - **A customer is their business-scoped user id** (WhatsApp plan, N14).
//!   Meta sends it with every message (`from_user_id`, `CZ.1349…`), and it
//!   is the same on every number of the company's account, so one customer is
//!   one subject on every bot and the bots share what they learn about them.
//!   Their phone number (`from`) is missing for a user with a username who
//!   has not talked to the business in 30 days, so it cannot be the key. It is
//!   kept beside the id when sent, and a reply goes to it when known. A
//!   delivery from before Meta sent the id falls back to the number.
//! - **There is no connection to reply on.** A reply is a `POST` to
//!   Graph with the company's own access token.
//!
//! **The send window.** Meta only allows free-form business messages inside
//! a window after the customer's last message (24 hours at the time of
//! writing); outside it, a pre-approved template is required. Every reply
//! this adapter sends is an answer to a message that just arrived, so it is
//! inside the window by construction. Anything *proactive* — a follow-up, a
//! nudge, a scheduled message — is not, and must not be bolted onto this
//! path without the template API. Confirm the current rule against Meta's
//! documentation before building it.

use async_trait::async_trait;
use nscore::SessionId;
use nsidentity::hmac_sha256;

use crate::platform::{Arrival, Conversation, Platform, Rejected, ReplyTo, ReplyTransport};

/// The Graph API version replies are sent to. Named so that moving to the
/// next one is a config change and not a code change.
pub const DEFAULT_GRAPH_VERSION: &str = "v27.0";
/// The channel segment in a session id: `<bot>/whatsapp/<subject>`.
pub const CHANNEL: &str = "whatsapp";

/// The company's one business account: what every number it lists shares.
#[derive(Debug, Clone)]
pub struct Account {
    /// The token replies are sent with. Never logged.
    pub access_token: String,
    /// The app secret Meta signs every delivery with.
    pub app_secret: String,
}

/// One business number of the account, and the bot it reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Number {
    /// Meta's id for the business number. The only thing in a delivery that
    /// says which bot it is for, and it is inside the signed payload.
    pub phone_number_id: String,
    pub bot: String,
}

/// The numbers the adapter routes, and the ones it does not because their bot is not running.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Routes {
    pub kept: Vec<Number>,
    pub left_out: Vec<Number>,
}

/// Which numbers a running process can route (WhatsApp plan, Q4).
///
/// A number whose bot this process does not run is left out: a bot is built only at start, so
/// a delivery for it has no engine to reach until a restart, and the adapter refuses it as a
/// number nobody lists. Both lists keep the order the numbers were given in.
pub fn routes(numbers: Vec<Number>, running: &[String]) -> Routes {
    let (kept, left_out) = numbers.into_iter().partition(|n| running.contains(&n.bot));
    Routes { kept, left_out }
}

#[derive(Debug, Clone)]
pub struct WhatsApp {
    account: Account,
    numbers: Vec<Number>,
    /// Echoed back during Meta's one-off `GET` handshake.
    verify_token: String,
    graph_version: String,
}

impl WhatsApp {
    pub fn new(account: Account, numbers: Vec<Number>, verify_token: String) -> WhatsApp {
        WhatsApp {
            account,
            numbers,
            verify_token,
            graph_version: DEFAULT_GRAPH_VERSION.to_string(),
        }
    }

    pub fn with_graph_version(mut self, version: impl Into<String>) -> WhatsApp {
        self.graph_version = version.into();
        self
    }

    fn number(&self, phone_number_id: &str) -> Option<&Number> {
        self.numbers
            .iter()
            .find(|n| n.phone_number_id == phone_number_id)
    }
}

#[async_trait]
impl Platform for WhatsApp {
    fn name(&self) -> &str {
        CHANNEL
    }

    fn accept(&self, headers: &[(String, String)], raw: &[u8]) -> Result<Vec<Arrival>, Rejected> {
        let signature = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("x-hub-signature-256"))
            .map(|(_, v)| v.trim())
            .ok_or(Rejected::Unsigned)?;
        let presented = signature
            .strip_prefix("sha256=")
            .ok_or(Rejected::BadSignature)?;
        // An empty key is one anybody can sign with.
        if self.account.app_secret.is_empty() {
            return Err(Rejected::NoSecret);
        }
        // Checked before the body is parsed: nothing unsigned is read.
        let expected = hex(&hmac_sha256(self.account.app_secret.as_bytes(), raw));
        if !ct_eq_hex(presented, &expected) {
            return Err(Rejected::BadSignature);
        }

        let payload: Payload =
            serde_json::from_slice(raw).map_err(|e| Rejected::Malformed(e.to_string()))?;
        let mut arrivals = Vec::new();
        for entry in payload.entry {
            for change in entry.changes {
                let value = change.value;
                let Some(metadata) = value.metadata else {
                    // A delivery receipt or a status change: no metadata we
                    // route on, and nothing a customer said.
                    continue;
                };
                let Some(number) = self.number(&metadata.phone_number_id) else {
                    return Err(Rejected::UnknownAccount {
                        account: metadata.phone_number_id,
                    });
                };
                for message in value.messages {
                    // Text only for now. A photo or a location is a message
                    // this engine has no turn for, and guessing at a
                    // transcription of it would be worse than ignoring it.
                    let Some(text) = message.text.map(|t| t.body) else {
                        continue;
                    };
                    let phone = message.from.filter(|n| is_number(n));
                    let id = message.from_user_id.filter(|id| is_business_scoped(id));
                    let user = match (id, &phone) {
                        (Some(user), _) => user,
                        // A delivery from before Meta sent the id: the number
                        // is the customer. Logged, because the same person
                        // under their id later is a second conversation.
                        (None, Some(phone)) => {
                            eprintln!(
                                "http: whatsapp: message {} has no business-scoped id; its number is the customer ({})",
                                message.id,
                                self.conversation(&number.bot, phone).session.masked()
                            );
                            phone.clone()
                        }
                        // One message nobody can be named for is skipped, and
                        // the rest of the delivery taken: refusing it all
                        // would make Meta send it all again.
                        (None, None) => {
                            eprintln!(
                                "http: whatsapp: skipped message {}: no business-scoped id and no number",
                                message.id
                            );
                            continue;
                        }
                    };
                    let at = message.timestamp.parse::<u64>().unwrap_or(0);
                    arrivals.push(Arrival {
                        bot: number.bot.clone(),
                        session: self.conversation(&number.bot, &user).session,
                        text,
                        message_id: message.id,
                        at,
                        reply_to: ReplyTo {
                            user,
                            phone,
                            from: number.phone_number_id.clone(),
                        },
                    });
                }
            }
        }
        Ok(arrivals)
    }

    fn conversation(&self, bot: &str, customer: &str) -> Conversation {
        Conversation {
            session: SessionId(format!("{bot}/{CHANNEL}/{customer}")),
        }
    }

    fn verification(&self, query: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        // All three, and the token compared in constant time: this endpoint
        // is public and the token is a secret.
        (query("hub.mode").as_deref() == Some("subscribe")
            && query("hub.verify_token")
                .is_some_and(|t| ct_eq(t.as_bytes(), self.verify_token.as_bytes())))
        .then(|| query("hub.challenge"))
        .flatten()
    }

    async fn reply(
        &self,
        transport: &dyn ReplyTransport,
        to: &ReplyTo,
        text: &str,
    ) -> Result<(), String> {
        // To the number when it is known, else to the business-scoped id
        // (`recipient`, which Meta takes since July 2026). Never both: Meta
        // reads `to` and ignores `recipient` when both are set.
        let (field, address) = match &to.phone {
            Some(phone) => ("to", phone.as_str()),
            None => ("recipient", to.user.as_str()),
        };
        let mut body = serde_json::json!({
            "messaging_product": "whatsapp",
            "recipient_type": "individual",
            "type": "text",
            "text": { "preview_url": false, "body": text },
        });
        body[field] = serde_json::Value::from(address);
        // The URL and the token are this adapter's own, read now: the
        // address carries neither (`ReplyTo`).
        let url = format!(
            "https://graph.facebook.com/{}/{}/messages",
            self.graph_version, to.from
        );
        let headers = [(
            "authorization".to_string(),
            format!("Bearer {}", self.account.access_token),
        )];
        let (status, answered) = transport.post_json(&url, &headers, &body).await?;
        if (200..300).contains(&status) {
            return Ok(());
        }
        // The status is what a retry is decided on; Meta's own error message
        // is what makes the log line useful. Neither reaches the customer.
        Err(format!("graph answered {status}: {answered}"))
    }
}

/// A business-scoped user id as Meta documents it: a two-letter country
/// code, a dot, then up to 128 letters and digits (`US.13491208655302741918`);
/// a parent id has `ENT.` after the country (`US.ENT.1181…`). Anything else
/// is not used as a session segment.
fn is_business_scoped(id: &str) -> bool {
    let Some((country, rest)) = id.split_once('.') else {
        return false;
    };
    let rest = rest.strip_prefix("ENT.").unwrap_or(rest);
    country.len() == 2
        && country.bytes().all(|b| b.is_ascii_uppercase())
        && (1..=128).contains(&rest.len())
        && rest.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// A phone number as Meta sends it: digits with the country code, no plus,
/// at most 20.
fn is_number(n: &str) -> bool {
    (1..=20).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Constant time over two byte strings. Length is not a secret here — both
/// sides are fixed-width digests or a configured token — but the comparison
/// still must not stop at the first difference.
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The same, for two hex strings, case-insensitively: Meta sends lower case
/// and a proxy in between has been known to change it.
fn ct_eq_hex(a: &str, b: &str) -> bool {
    let a = a.to_ascii_lowercase();
    let b = b.to_ascii_lowercase();
    ct_eq(a.as_bytes(), b.as_bytes())
}

// The part of Meta's payload this adapter reads. Everything else in it is
// ignored by omission, which is what keeps a change on their side from
// breaking a delivery that carries a field we never wanted.
#[derive(serde::Deserialize)]
struct Payload {
    #[serde(default)]
    entry: Vec<Entry>,
}

#[derive(serde::Deserialize)]
struct Entry {
    #[serde(default)]
    changes: Vec<Change>,
}

#[derive(serde::Deserialize)]
struct Change {
    value: ChangeValue,
}

#[derive(serde::Deserialize)]
struct ChangeValue {
    metadata: Option<Metadata>,
    #[serde(default)]
    messages: Vec<WaMessage>,
}

#[derive(serde::Deserialize)]
struct Metadata {
    phone_number_id: String,
}

#[derive(serde::Deserialize)]
struct WaMessage {
    /// The customer's number. Missing for a user with a username the
    /// business may not see.
    #[serde(default)]
    from: Option<String>,
    /// The customer's business-scoped user id, in every message since April
    /// 2026.
    #[serde(default)]
    from_user_id: Option<String>,
    id: String,
    /// Unix seconds, as a string. Meta sends it quoted.
    #[serde(default)]
    timestamp: String,
    text: Option<WaText>,
}

#[derive(serde::Deserialize)]
struct WaText {
    body: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MockReplyTransport;

    /// The company's one account: every number below shares it.
    fn account() -> Account {
        Account {
            access_token: "acme-token".into(),
            app_secret: "acme-secret".into(),
        }
    }

    /// The business-scoped id Meta would send for a test number: letters
    /// for its digits, so the number never shows inside it.
    fn bsuid(number: &str) -> String {
        let letters: String = number
            .bytes()
            .map(|b| char::from(b'A' + (b - b'0') % 10))
            .collect();
        format!("US.{letters}")
    }

    fn number(bot: &str, number: &str) -> Number {
        Number {
            phone_number_id: number.into(),
            bot: bot.into(),
        }
    }

    fn delivery(number: &str, from: &str, id: &str, at: &str, text: &str) -> String {
        serde_json::json!({
            "object": "whatsapp_business_account",
            "entry": [{
                "id": "WABA",
                "changes": [{
                    "field": "messages",
                    "value": {
                        "messaging_product": "whatsapp",
                        "metadata": { "display_phone_number": "1555", "phone_number_id": number },
                        "messages": [{
                            "from": from,
                            "from_user_id": bsuid(from),
                            "id": id,
                            "timestamp": at,
                            "type": "text",
                            "text": { "body": text },
                        }],
                    },
                }],
            }],
        })
        .to_string()
    }

    fn signed(secret: &str, body: &str) -> Vec<(String, String)> {
        vec![(
            "X-Hub-Signature-256".into(),
            format!(
                "sha256={}",
                hex(&hmac_sha256(secret.as_bytes(), body.as_bytes()))
            ),
        )]
    }

    fn shard() -> WhatsApp {
        WhatsApp::new(
            account(),
            vec![number("acme", "111"), number("globex", "222")],
            "verify-me".into(),
        )
    }

    #[test]
    fn a_payload_with_a_bad_signature_is_refused_before_it_is_parsed() {
        let wa = shard();
        let body = delivery("111", "15551234", "wamid.1", "1700000000", "hello");
        // Right shape, wrong secret.
        let err = wa
            .accept(&signed("not-the-secret", &body), body.as_bytes())
            .expect_err("refused");
        assert!(matches!(err, Rejected::BadSignature), "{err:?}");

        // And an unsigned delivery is refused as unsigned rather than read.
        let err = wa.accept(&[], body.as_bytes()).expect_err("refused");
        assert!(matches!(err, Rejected::Unsigned), "{err:?}");
    }

    #[test]
    fn two_bots_on_one_endpoint_are_separated_by_phone_number_id() {
        let wa = shard();
        for (number, secret, bot) in [
            ("111", "acme-secret", "acme"),
            ("222", "acme-secret", "globex"),
        ] {
            let body = delivery(number, "15551234", "wamid.1", "1700000000", "hello");
            let arrivals = wa
                .accept(&signed(secret, &body), body.as_bytes())
                .expect("accepted");
            assert_eq!(arrivals.len(), 1);
            assert_eq!(arrivals[0].bot, bot);
            assert!(
                arrivals[0]
                    .session
                    .0
                    .starts_with(&format!("{bot}/whatsapp/")),
                "{}",
                arrivals[0].session.0
            );
        }
    }

    /// A number is a person's identity everywhere else; here it must reach
    /// neither the session id (which is the fact scope key) nor anything
    /// downstream of it.
    #[test]
    fn a_customer_id_never_appears_in_the_session_id() {
        let wa = shard();
        let number = "15551234567";
        let body = delivery("111", number, "wamid.1", "1700000000", "hello");
        let arrivals = wa
            .accept(&signed("acme-secret", &body), body.as_bytes())
            .expect("accepted");
        let session = &arrivals[0].session.0;
        assert!(!session.contains(number), "{session}");
        assert!(!session.contains("5551"), "{session}");
        // The reply path is the one place it exists (and the inbox row the
        // reply path is built from).
        assert_eq!(arrivals[0].reply_to.phone.as_deref(), Some(number));

        // The same person on another bot's number is the same subject.
        let other = delivery("222", number, "wamid.2", "1700000000", "hello");
        let theirs = wa
            .accept(&signed("acme-secret", &other), other.as_bytes())
            .expect("accepted");
        let a = session.rsplit('/').next().expect("a subject");
        let b = theirs[0].session.0.rsplit('/').next().expect("a subject");
        assert_eq!(a, b, "one customer is one subject on every bot's number");
    }

    /// S4e: one account for the company, so a customer writing to the sales number and to the
    /// returns number is one subject under two bots (and so one fact scope,
    /// `whatsapp/<subject>`); another customer is another subject.
    #[test]
    fn two_bots_numbers_give_one_customer_one_subject() {
        let wa = WhatsApp::new(
            account(),
            vec![number("sales", "111"), number("returns", "222")],
            "v".into(),
        );
        let session = |to: &str, from: &str| {
            let body = delivery(to, from, "wamid.1", "1700000000", "hello");
            let arrivals = wa
                .accept(&signed("acme-secret", &body), body.as_bytes())
                .expect("accepted");
            arrivals[0].session.0.clone()
        };
        let sales = session("111", "15551234567");
        let returns = session("222", "15551234567");
        let (sales_bot, sales_subject) = sales.split_once('/').expect("a bot segment");
        let (returns_bot, returns_subject) = returns.split_once('/').expect("a bot segment");
        assert_eq!((sales_bot, returns_bot), ("sales", "returns"));
        assert_eq!(sales_subject, returns_subject, "{sales} vs {returns}");
        assert_ne!(session("222", "15559999999"), returns, "another customer");
    }

    /// An empty app secret is a key anybody can sign with, so nothing is accepted under it.
    #[test]
    fn an_account_without_a_secret_refuses_every_delivery() {
        let wa = WhatsApp::new(
            Account {
                app_secret: String::new(),
                ..account()
            },
            vec![number("acme", "111")],
            "v".into(),
        );
        let body = delivery("111", "15551234", "wamid.1", "1700000000", "hello");
        let err = wa
            .accept(&signed("", &body), body.as_bytes())
            .expect_err("refused");
        assert!(matches!(err, Rejected::NoSecret), "{err:?}");
    }

    #[test]
    fn a_delivery_naming_an_account_nobody_configured_is_refused() {
        let wa = WhatsApp::new(account(), vec![number("acme", "111")], "v".into());
        let body = delivery("999", "15551234", "wamid.1", "1700000000", "hello");
        let err = wa
            .accept(&signed("acme-secret", &body), body.as_bytes())
            .expect_err("refused");
        assert!(matches!(err, Rejected::UnknownAccount { .. }), "{err:?}");
    }

    /// Status callbacks and non-text messages carry no turn. They are
    /// ignored rather than refused: refusing them would make Meta retry
    /// something that will never be accepted.
    #[test]
    fn a_status_callback_is_accepted_and_carries_no_message() {
        let wa = shard();
        let body = serde_json::json!({
            "entry": [{ "changes": [{ "value": {
                "metadata": { "phone_number_id": "111" },
                "statuses": [{ "id": "wamid.1", "status": "delivered" }],
            }}]}],
        })
        .to_string();
        let arrivals = wa
            .accept(&signed("acme-secret", &body), body.as_bytes())
            .expect("accepted");
        assert!(arrivals.is_empty());
    }

    #[test]
    fn the_verification_handshake_echoes_the_challenge_only_for_the_right_token() {
        let wa = shard();
        let query = |mode: &str, token: &str| {
            let (mode, token) = (mode.to_string(), token.to_string());
            move |key: &str| match key {
                "hub.mode" => Some(mode.clone()),
                "hub.verify_token" => Some(token.clone()),
                "hub.challenge" => Some("1158201444".to_string()),
                _ => None,
            }
        };
        assert_eq!(
            wa.verification(&query("subscribe", "verify-me")).as_deref(),
            Some("1158201444")
        );
        assert_eq!(wa.verification(&query("subscribe", "guess")), None);
        assert_eq!(wa.verification(&query("unsubscribe", "verify-me")), None);
    }

    #[tokio::test]
    async fn a_reply_is_a_graph_call_with_the_companys_own_token() {
        let wa = shard();
        let body = delivery("111", "15551234", "wamid.1", "1700000000", "hello");
        let arrivals = wa
            .accept(&signed("acme-secret", &body), body.as_bytes())
            .expect("accepted");
        let transport = MockReplyTransport::new(vec![Ok((200, serde_json::json!({})))]);
        wa.reply(transport.as_ref(), &arrivals[0].reply_to, "hi there")
            .await
            .expect("sent");
        let sent = transport.sent();
        assert_eq!(sent.len(), 1);
        let (url, sent_body) = &sent[0];
        assert!(url.contains("/111/messages"), "{url}");
        assert_eq!(sent_body["to"], "15551234");
        assert_eq!(sent_body["text"]["body"], "hi there");
        assert_eq!(sent_body["messaging_product"], "whatsapp");
        assert_eq!(
            transport.sent_headers(),
            vec![vec![(
                "authorization".to_string(),
                "Bearer acme-token".to_string()
            )]],
        );
    }

    /// The return address is what will sit in the inbox table (D5) and in a
    /// reply task for an hour, so it holds no secret: the token is read from
    /// the adapter at each send, so a new adapter with a rotated token (W1)
    /// reaches the conversations already open.
    #[test]
    fn a_return_address_carries_no_secret() {
        let wa = shard();
        let body = delivery("111", "15551234", "wamid.1", "1700000000", "hello");
        let arrivals = wa
            .accept(&signed("acme-secret", &body), body.as_bytes())
            .expect("accepted");
        let address = format!("{:?}", arrivals[0].reply_to);
        for secret in ["acme-token", "acme-secret", "acme-salt", "verify-me"] {
            assert!(!address.contains(secret), "{secret} in {address}");
        }
    }

    /// Whoever holds only a stored message (its bot and the customer's id)
    /// reaches the session `accept` gave it.
    #[test]
    fn a_conversation_is_the_session_accept_gives() {
        let wa = shard();
        let body = delivery("222", "15551234", "wamid.1", "1700000000", "hello");
        let arrivals = wa
            .accept(&signed("acme-secret", &body), body.as_bytes())
            .expect("accepted");
        assert_eq!(
            wa.conversation("globex", &bsuid("15551234")),
            Conversation {
                session: arrivals[0].session.clone(),
            }
        );
        assert_eq!(
            arrivals[0].reply_to,
            ReplyTo {
                user: bsuid("15551234"),
                phone: Some("15551234".into()),
                from: "222".into(),
            }
        );
    }

    /// An error from Graph is an error here, so the sender retries it rather
    /// than treating a 401 as a delivered message.
    #[tokio::test]
    async fn a_graph_error_is_reported_rather_than_swallowed() {
        let wa = shard();
        let to = ReplyTo {
            user: bsuid("15551234"),
            phone: Some("15551234".into()),
            from: "111".into(),
        };
        let transport = MockReplyTransport::new(vec![Ok((
            401,
            serde_json::json!({ "error": { "message": "token expired" } }),
        ))]);
        let err = wa
            .reply(transport.as_ref(), &to, "hi")
            .await
            .expect_err("an error");
        assert!(err.contains("401"), "{err}");
    }

    /// One message, as Meta sends it from the given sender fields.
    fn message_from(sender: serde_json::Value, id: &str) -> serde_json::Value {
        let mut m = serde_json::json!({
            "id": id, "timestamp": "1700000000", "type": "text", "text": { "body": "hello" },
        });
        for (k, v) in sender.as_object().expect("an object") {
            m[k] = v.clone();
        }
        m
    }

    fn delivery_of(messages: Vec<serde_json::Value>) -> String {
        serde_json::json!({
            "entry": [{ "changes": [{ "value": {
                "metadata": { "phone_number_id": "111" },
                "messages": messages,
            }}]}],
        })
        .to_string()
    }

    fn accepted(body: &str) -> Vec<Arrival> {
        shard()
            .accept(&signed("acme-secret", body), body.as_bytes())
            .expect("accepted")
    }

    /// WhatsApp plan N14: the session is the business-scoped id, and the
    /// number is kept for the reply.
    #[test]
    fn a_customer_is_their_business_scoped_id() {
        let body = delivery_of(vec![message_from(
            serde_json::json!({ "from": "420777123456", "from_user_id": "CZ.13491208655302741918" }),
            "wamid.1",
        )]);
        let arrivals = accepted(&body);
        assert_eq!(
            arrivals[0].session.0,
            "acme/whatsapp/CZ.13491208655302741918"
        );
        assert_eq!(arrivals[0].reply_to.user, "CZ.13491208655302741918");
        assert_eq!(arrivals[0].reply_to.phone.as_deref(), Some("420777123456"));
    }

    /// A user with a username Meta does not share the number of: stored under
    /// the id, and answered at the id (`recipient`, never `to`).
    #[tokio::test]
    async fn a_customer_without_a_number_is_answered_by_their_id() {
        let body = delivery_of(vec![message_from(
            serde_json::json!({ "from_user_id": "CZ.13491208655302741918" }),
            "wamid.1",
        )]);
        let arrivals = accepted(&body);
        assert_eq!(arrivals.len(), 1);
        assert_eq!(
            arrivals[0].session.0,
            "acme/whatsapp/CZ.13491208655302741918"
        );
        assert_eq!(arrivals[0].reply_to.phone, None);
        let transport = MockReplyTransport::new(vec![Ok((200, serde_json::json!({})))]);
        shard()
            .reply(transport.as_ref(), &arrivals[0].reply_to, "hi")
            .await
            .expect("sent");
        let (_, sent) = &transport.sent()[0];
        assert_eq!(sent["recipient"], "CZ.13491208655302741918");
        assert!(sent.get("to").is_none(), "{sent}");
    }

    /// One message with no usable sender is skipped; the others in the same
    /// delivery are taken, so Meta has nothing to send again.
    #[test]
    fn a_message_with_no_sender_id_is_skipped_and_the_rest_is_taken() {
        let body = delivery_of(vec![
            message_from(serde_json::json!({}), "wamid.none"),
            message_from(
                serde_json::json!({ "from": "+420 777", "from_user_id": "not an id" }),
                "wamid.bad",
            ),
            message_from(
                serde_json::json!({ "from_user_id": "CZ.13491208655302741918" }),
                "wamid.good",
            ),
        ]);
        let arrivals = accepted(&body);
        let ids: Vec<_> = arrivals.iter().map(|a| a.message_id.as_str()).collect();
        assert_eq!(ids, ["wamid.good"]);
    }

    /// A delivery from before Meta sent the id: the number is the customer.
    #[test]
    fn without_a_business_scoped_id_the_number_is_the_customer() {
        let body = delivery_of(vec![message_from(
            serde_json::json!({ "from": "420777123456" }),
            "wamid.1",
        )]);
        let arrivals = accepted(&body);
        assert_eq!(arrivals[0].session.0, "acme/whatsapp/420777123456");
        assert_eq!(arrivals[0].reply_to.user, "420777123456");
        assert_eq!(arrivals[0].reply_to.phone.as_deref(), Some("420777123456"));
    }

    /// Q4: a number under a bot this process does not run is left out, and the rest routed.
    #[test]
    fn a_number_whose_bot_is_not_running_is_left_out() {
        let number = |id: &str, bot: &str| Number {
            phone_number_id: id.into(),
            bot: bot.into(),
        };
        let running = ["sales".to_string(), "returns".to_string()];
        let routed = routes(
            vec![
                number("111", "sales"),
                number("222", "support"),
                number("333", "returns"),
            ],
            &running,
        );
        assert_eq!(
            routed,
            Routes {
                kept: vec![number("111", "sales"), number("333", "returns")],
                left_out: vec![number("222", "support")],
            }
        );
        assert_eq!(routes(Vec::new(), &running), Routes::default());
    }

    #[test]
    fn a_parent_business_scoped_id_is_a_customer_too() {
        assert!(is_business_scoped("US.ENT.11815799212886844830"));
        assert!(is_business_scoped("CZ.13491208655302741918"));
        for bad in [
            "cz.1349",
            "CZE.1349",
            "CZ.",
            "CZ.13/49",
            "13491208655302741918",
        ] {
            assert!(!is_business_scoped(bad), "{bad}");
        }
    }
}
