//! Telegram plan T4: the webhook task against a Bot API double. Retries wait milliseconds here,
//! and every test waits for what should happen with a deadline.

use super::*;
use nschannel_http::platform::MockReplyTransport;
use tokio::time::Instant;

const URL: &str = "https://bot.example.com/hooks/telegram";
const BASE: &str = "https://telegram.test";
const T: Duration = Duration::from_secs(10);
const QUICK: [Duration; 3] = [
    Duration::from_millis(20),
    Duration::from_millis(20),
    Duration::from_millis(20),
];

fn wanted(bots: &[(&str, &str)], url: &str) -> Wanted {
    Wanted {
        bots: bots
            .iter()
            .map(|(bot, token)| TelegramBot {
                bot: (*bot).to_string(),
                token: (*token).to_string(),
            })
            .collect(),
        url: url.to_string(),
        api_base: BASE.to_string(),
    }
}

/// Each call as `(method, token, url sent)`: `deleteWebhook` sends no URL.
fn calls(transport: &MockReplyTransport) -> Vec<(String, String, String)> {
    transport
        .sent()
        .into_iter()
        .map(|(url, body)| {
            let path = url.strip_prefix(&format!("{BASE}/bot")).unwrap_or(&url);
            let (token, method) = path.rsplit_once('/').unwrap_or((path, ""));
            let sent = body.get("url").and_then(|u| u.as_str()).unwrap_or_default();
            (method.to_string(), token.to_string(), sent.to_string())
        })
        .collect()
}

fn call(method: &str, token: &str, url: &str) -> (String, String, String) {
    (method.to_string(), token.to_string(), url.to_string())
}

/// Waits until the double has seen `n` calls, then a little longer, so a call too many shows.
async fn after_calls(transport: &MockReplyTransport, n: usize) -> Vec<(String, String, String)> {
    let deadline = Instant::now() + T;
    while transport.sent().len() < n {
        assert!(Instant::now() < deadline, "only {:?}", calls(transport));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    calls(transport)
}

/// At start every open bot is told, since a token may have changed while serve was stopped; the
/// same files again call nothing.
#[tokio::test]
async fn the_start_tells_telegram_about_every_bot_once() {
    let transport = MockReplyTransport::new(vec![]);
    let hooks = Webhooks::start(
        transport.clone(),
        QUICK.to_vec(),
        wanted(&[("sales", "1:a"), ("returns", "2:b")], URL),
    );
    let seen = after_calls(&transport, 2).await;
    assert_eq!(
        seen,
        [
            call("setWebhook", "2:b", URL),
            call("setWebhook", "1:a", URL)
        ]
    );
    let body = &transport.sent()[0].1;
    assert_eq!(
        body["secret_token"],
        nschannel_http::telegram::webhook_secret("2:b")
    );
    hooks.want(wanted(&[("sales", "1:a"), ("returns", "2:b")], URL));
    assert_eq!(after_calls(&transport, 2).await.len(), 2, "nothing changed");
}

/// A rotated token: the old one's webhook is deleted, then the new one set. A removed token and
/// a closed webhook delete with the token Telegram knew. A moved URL is one `setWebhook`.
#[tokio::test]
async fn a_changed_token_deletes_with_the_old_one_and_sets_with_the_new() {
    let transport = MockReplyTransport::new(vec![]);
    let hooks = Webhooks::start(
        transport.clone(),
        QUICK.to_vec(),
        wanted(&[("sales", "1:old")], URL),
    );
    after_calls(&transport, 1).await;
    hooks.want(wanted(&[("sales", "1:new")], URL));
    let seen = after_calls(&transport, 3).await;
    assert_eq!(
        seen[1..],
        [
            call("deleteWebhook", "1:old", ""),
            call("setWebhook", "1:new", URL)
        ]
    );
    let moved = "https://other.example.com/hooks/telegram";
    hooks.want(wanted(&[("sales", "1:new")], moved));
    assert_eq!(
        after_calls(&transport, 4).await[3..],
        [call("setWebhook", "1:new", moved)]
    );
    hooks.want(Wanted::default());
    assert_eq!(
        after_calls(&transport, 5).await[4..],
        [call("deleteWebhook", "1:new", "")]
    );
}

/// Two rotations in quick succession while the first call fails: the last `setWebhook` carries
/// the newest token, and the retry for the older one never lands after it.
#[tokio::test]
async fn the_newest_token_wins_over_a_retry_still_waiting() {
    let transport = MockReplyTransport::new(vec![Err("connection refused".to_string())]);
    let slow = vec![Duration::from_secs(5); 3];
    let hooks = Webhooks::start(
        transport.clone(),
        slow,
        wanted(&[("sales", "1:first")], URL),
    );
    after_calls(&transport, 1).await;
    hooks.want(wanted(&[("sales", "1:second")], URL));
    hooks.want(wanted(&[("sales", "1:third")], URL));
    let seen = after_calls(&transport, 2).await;
    assert_eq!(seen[1..], [call("setWebhook", "1:third", URL)]);
}

/// A call that may pass is tried again; one Telegram refuses for good is not, until the next
/// hand-over. Out of retries, the next hand-over tries again.
#[tokio::test]
async fn a_failed_call_is_retried_and_a_refused_one_waits_for_a_save() {
    let refused = Ok((
        401,
        serde_json::json!({"ok": false, "description": "Unauthorized"}),
    ));
    let busy = Ok((
        429,
        serde_json::json!({"ok": false, "description": "Too Many Requests"}),
    ));
    let transport = MockReplyTransport::new(vec![busy, refused]);
    let hooks = Webhooks::start(
        transport.clone(),
        QUICK.to_vec(),
        wanted(&[("returns", "2:b"), ("sales", "1:a")], URL),
    );
    // returns: 429 then set on the retry; sales: 401, not tried again in this pass.
    let seen = after_calls(&transport, 3).await;
    assert_eq!(
        seen,
        [
            call("setWebhook", "2:b", URL),
            call("setWebhook", "1:a", URL),
            call("setWebhook", "2:b", URL)
        ]
    );
    hooks.want(wanted(&[("returns", "2:b"), ("sales", "1:a")], URL));
    assert_eq!(
        after_calls(&transport, 4).await[3..],
        [call("setWebhook", "1:a", URL)],
        "a save tries the refused bot again, and only it"
    );

    let down: Vec<_> = (0..4)
        .map(|_| Err("connection refused".to_string()))
        .collect();
    let transport = MockReplyTransport::new(down);
    let hooks = Webhooks::start(
        transport.clone(),
        QUICK.to_vec(),
        wanted(&[("sales", "1:a")], URL),
    );
    assert_eq!(
        after_calls(&transport, 4).await.len(),
        4,
        "one try, three retries"
    );
    hooks.want(wanted(&[("sales", "1:a")], URL));
    assert_eq!(
        after_calls(&transport, 5).await[4..],
        [call("setWebhook", "1:a", URL)]
    );
}
