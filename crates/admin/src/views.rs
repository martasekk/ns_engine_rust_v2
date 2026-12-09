//! The page's read-only views of conversations and customers (page plan 3j, 3k).
//!
//! Five `GET` routes, each behind the token like every `/api/` call, each read from the store the
//! process hands over ([`crate::ControlHooks::store`]); with none, a `503` with its sentence. A
//! list pages by key: its answer's `next` is the `before_*` of the following page, `null` on the
//! last. `limit` is 50 when left out and at most 100. A parameter that does not read is a `400`
//! naming it. Customer text goes to the browser as JSON strings only; nothing here writes.
//!
//! A transcript holds what the customer and the bot said and that a reply failed: never a tool's
//! arguments, a model call or a check (the index reads only those events).

use nschannel_http::http::{Request, Response};
use nscore::{
    ContactActivity, ContactFilter, Event, EventId, EventKind, OpenMessages, SessionActivity,
    SessionFilter, SessionId, StoreError, Timestamp,
};
use serde_json::{json, Value};

use crate::config::AppConfig;
use crate::{Admin, StoreViews};

/// The rows a list gives when `limit` is left out.
const DEFAULT_LIMIT: usize = 50;
/// The most rows a list gives, whatever `limit` asks.
const MAX_LIMIT: usize = 100;
/// "Active" when `active` is left out of the overview: a message in the last 30 minutes (Q2).
const DEFAULT_ACTIVE_MINUTES: u64 = 30;

/// Which view a request asks for.
#[derive(Clone, Copy)]
enum View {
    Overview,
    Conversations,
    Conversation,
    Customers,
    Customer,
}

/// Why a view was not answered.
enum Refusal {
    /// A parameter that does not read: `400`.
    Bad(String),
    /// Nothing under the id asked for: `404`.
    Missing(String),
    /// The store or the read failed: `500`.
    Failed(String),
}

impl From<StoreError> for Refusal {
    fn from(e: StoreError) -> Self {
        Refusal::Failed(format!("the store did not answer: {e}"))
    }
}

impl Refusal {
    fn response(self) -> Response {
        let (status, error) = match self {
            Refusal::Bad(why) => (400, why),
            Refusal::Missing(why) => (404, why),
            Refusal::Failed(why) => (500, why),
        };
        Response::json(status, &json!({ "error": error }))
    }
}

/// Answers a view's `GET`, or `None` for any other request. The caller has checked the token.
pub(crate) async fn route(admin: &Admin, request: &Request) -> Option<Response> {
    if request.method != "GET" {
        return None;
    }
    let view = match request.path() {
        "/api/overview" => View::Overview,
        "/api/conversations" => View::Conversations,
        "/api/conversation" => View::Conversation,
        "/api/customers" => View::Customers,
        "/api/customer" => View::Customer,
        _ => return None,
    };
    let store = match admin.hooks.store() {
        Ok(store) => store,
        Err(why) => return Some(Response::json(503, &json!({ "error": why }))),
    };
    let answer = match view {
        View::Overview => overview(admin, &store, request).await,
        View::Conversations => conversations(admin, &store, request).await,
        View::Conversation => conversation(&store, request).await,
        View::Customers => customers(&store, request).await,
        View::Customer => customer(&store, request).await,
    };
    Some(match answer {
        Ok(body) => Response::json(200, &body),
        Err(refusal) => refusal.response(),
    })
}

/// `GET /api/overview?active=`: per bot config.toml lists (`local` with none), its sessions
/// active in the last `active` minutes (30 when left out) and its messages waiting.
async fn overview(admin: &Admin, store: &StoreViews, request: &Request) -> Result<Value, Refusal> {
    let minutes = minutes(request)?.unwrap_or(DEFAULT_ACTIVE_MINUTES);
    let bots = bot_ids(admin).await?;
    let lines = store.index.overview(&bots, since(minutes)).await?;
    Ok(json!({
        "active_minutes": minutes,
        "bots": lines.iter().map(|line| json!({
            "bot": line.bot,
            "active": line.active,
            "waiting": line.waiting,
        })).collect::<Vec<_>>(),
    }))
}

/// `GET /api/conversations?bot=&channel=&customer=&active=&before_at=&before_session=&limit=`:
/// sessions newest first, each with the inbox's counts and, when the process can tell, its
/// open windows.
async fn conversations(
    admin: &Admin,
    store: &StoreViews,
    request: &Request,
) -> Result<Value, Refusal> {
    let filter = SessionFilter {
        bot: param(request, "bot"),
        channel: param(request, "channel"),
        contact: param(request, "customer")
            .map(|c| customer_key(&c))
            .transpose()?,
        since: minutes(request)?.map(since),
    };
    let before = match (
        number(request, "before_at")?,
        param(request, "before_session"),
    ) {
        (None, None) => None,
        (Some(at), Some(session)) => Some((Timestamp(at), SessionId(session))),
        _ => {
            return Err(Refusal::Bad(
                "before_at and before_session go together: the last row's last_at and session"
                    .into(),
            ))
        }
    };
    let limit = limit(request)?;
    let mut rows = store.index.recent(&filter, before, limit + 1).await?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let sessions: Vec<SessionId> = rows.iter().map(|row| row.session.clone()).collect();
    let open = store.index.open_messages(&sessions).await?;
    let windows = admin
        .hooks
        .windows(&sessions)
        .filter(|w| w.len() == sessions.len());
    let next = rows
        .last()
        .filter(|_| more)
        .map(|last| json!({ "before_at": last.last_at.0, "before_session": last.session.0 }));
    Ok(json!({
        "conversations": rows.iter().enumerate().map(|(i, row)| session_row(
            row,
            open.iter().find(|o| o.session == row.session),
            windows.as_ref().and_then(|w| w.get(i).copied()),
        )).collect::<Vec<_>>(),
        "next": next,
    }))
}

/// `GET /api/conversation?session=&before=&limit=`: one session's line and its messages, oldest
/// first, the newest `limit` before the event `before`.
async fn conversation(store: &StoreViews, request: &Request) -> Result<Value, Refusal> {
    let session = SessionId(
        param(request, "session").ok_or_else(|| Refusal::Bad("session is missing".into()))?,
    );
    let before = number(request, "before")?.map(EventId);
    let limit = limit(request)?;
    let Some(activity) = store.index.activity(&session).await? else {
        return Err(Refusal::Missing(format!(
            "no conversation {}: the store holds nothing under it",
            session.0
        )));
    };
    let mut events = store.index.transcript(&session, before, limit + 1).await?;
    // Oldest first: the one past the page is the first.
    let more = events.len() > limit;
    if more {
        events.remove(0);
    }
    let next = events
        .first()
        .filter(|_| more)
        .map(|first| json!({ "before": first.id.0 }));
    Ok(json!({
        "conversation": session_row(&activity, None, None),
        "messages": events.iter().filter_map(message).collect::<Vec<_>>(),
        "next": next,
    }))
}

/// `GET /api/customers?channel=&q=&active=&before_at=&before_channel=&before_subject=&limit=`:
/// customers newest first; `q` is the start of their subject.
async fn customers(store: &StoreViews, request: &Request) -> Result<Value, Refusal> {
    let filter = ContactFilter {
        channel: param(request, "channel"),
        subject_prefix: param(request, "q"),
        since: minutes(request)?.map(since),
    };
    let before = match (
        number(request, "before_at")?,
        param(request, "before_channel"),
        param(request, "before_subject"),
    ) {
        (None, None, None) => None,
        (Some(at), Some(channel), Some(subject)) => Some((Timestamp(at), channel, subject)),
        _ => {
            return Err(Refusal::Bad(
                "before_at, before_channel and before_subject go together: the last row's \
                 last_at, channel and subject"
                    .into(),
            ))
        }
    };
    let limit = limit(request)?;
    let mut rows = store.index.contacts(&filter, before, limit + 1).await?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = rows.last().filter(|_| more).map(|last| {
        json!({
            "before_at": last.last_at.0,
            "before_channel": last.channel,
            "before_subject": last.subject,
        })
    });
    Ok(json!({
        "customers": rows.iter().map(contact_row).collect::<Vec<_>>(),
        "next": next,
    }))
}

/// `GET /api/customer?customer=<channel>/<subject>`: their line and their facts. Their
/// conversations are `/api/conversations?customer=`.
async fn customer(store: &StoreViews, request: &Request) -> Result<Value, Refusal> {
    let text =
        param(request, "customer").ok_or_else(|| Refusal::Bad("customer is missing".into()))?;
    let (channel, subject) = customer_key(&text)?;
    let contact = one_contact(store, &channel, &subject).await?;
    // Their facts are under the scope `<channel>/<subject>`, shared by every bot (`fact_scope`).
    let facts = store.memory.facts(&text, "").await?;
    if contact.is_none() && facts.is_empty() {
        return Err(Refusal::Missing(format!(
            "no customer {text}: the store holds no conversation and no fact of theirs"
        )));
    }
    Ok(json!({
        "customer": contact.as_ref().map(contact_row),
        "channel": channel,
        "subject": subject,
        "facts": facts.iter().map(|fact| json!({
            "key": fact.key,
            "value": fact.value,
            "confidence": fact.confidence,
            "valid_from": fact.valid_from.0,
        })).collect::<Vec<_>>(),
    }))
}

/// The one customer `(channel, subject)`, found among those whose subject starts with theirs.
// shortcut: pages through the prefix list until it meets them, which reads every customer whose
// subject has theirs as a prefix and wrote later; add a one-contact read to `SessionIndex` if
// customers with long common prefixes make it slow.
async fn one_contact(
    store: &StoreViews,
    channel: &str,
    subject: &str,
) -> Result<Option<ContactActivity>, Refusal> {
    let filter = ContactFilter {
        channel: Some(channel.to_string()),
        subject_prefix: Some(subject.to_string()),
        since: None,
    };
    let mut before = None;
    loop {
        let page = store
            .index
            .contacts(&filter, before.take(), MAX_LIMIT)
            .await?;
        if let Some(found) = page.iter().find(|c| c.subject == subject) {
            return Ok(Some(found.clone()));
        }
        match page.last() {
            Some(last) if page.len() == MAX_LIMIT => {
                before = Some((last.last_at, last.channel.clone(), last.subject.clone()));
            }
            _ => return Ok(None),
        }
    }
}

/// One session as the lists and the transcript carry it. An odd-shaped id has empty parts.
fn session_row(
    row: &SessionActivity,
    open: Option<&OpenMessages>,
    windows: Option<usize>,
) -> Value {
    let parts = row.session.parts();
    let part = |f: fn(&nscore::SessionParts) -> &str| parts.as_ref().map_or("", f).to_string();
    json!({
        "session": row.session.0,
        "bot": part(|p| p.bot.as_str()),
        "channel": part(|p| p.channel.as_str()),
        "subject": part(|p| p.subject.as_str()),
        "conversation": parts.as_ref().and_then(|p| p.conversation.as_ref()).map(|c| c.as_str()),
        "customer": row.session.contact().map(|(channel, subject)| format!("{channel}/{subject}")),
        "first_at": row.first_at.0,
        "last_at": row.last_at.0,
        "turns": row.turns,
        "last_text": row.last_text,
        "title": row.title,
        "state": row.state.map(|s| s.as_str()),
        "waiting": open.map_or(0, |o| o.waiting),
        "answering": open.map_or(0, |o| o.answering),
        "not_answered": open.map_or(0, |o| o.not_answered),
        "windows": windows,
    })
}

/// One customer as the list carries them.
fn contact_row(contact: &ContactActivity) -> Value {
    json!({
        "customer": format!("{}/{}", contact.channel, contact.subject),
        "channel": contact.channel,
        "subject": contact.subject,
        "first_at": contact.first_at.0,
        "last_at": contact.last_at.0,
        "bots": contact.bots,
        "sessions": contact.sessions,
    })
}

/// One message of a transcript: who said it (`customer`, `bot`, or a `note` that a reply
/// failed) and its text. Any other event is left out, whatever the index gives.
fn message(event: &Event) -> Option<Value> {
    let (who, text) = match &event.kind {
        EventKind::UserSaid { text } => ("customer", text),
        EventKind::Said { text } | EventKind::Replied { text } => ("bot", text),
        EventKind::ReplyFailed { detail } => ("note", detail),
        _ => return None,
    };
    Some(json!({
        "id": event.id.0,
        "at": event.at.0,
        "turn": event.turn,
        "who": who,
        "text": text,
    }))
}

/// The ids of the bots config.toml lists, in order; [`crate::DEFAULT_BOT`] when it lists none.
async fn bot_ids(admin: &Admin) -> Result<Vec<String>, Refusal> {
    // A folder with no config.toml runs the one default bot, as `ns-app` reads it.
    let path = admin.root.join("config.toml");
    let text = tokio::task::spawn_blocking(move || std::fs::read_to_string(path))
        .await
        .map_err(|e| Refusal::Failed(format!("config.toml was not read: {e}")))?
        .unwrap_or_default();
    let config = AppConfig::parse(&text).map_err(|e| Refusal::Bad(format!("config.toml: {e}")))?;
    if config.bots.is_empty() {
        return Ok(vec![crate::DEFAULT_BOT.to_string()]);
    }
    Ok(config.bots.into_iter().map(|bot| bot.id).collect())
}

/// A query parameter, `None` when absent or empty (the page sends `bot=` for "any").
fn param(request: &Request, key: &str) -> Option<String> {
    request.query(key).filter(|value| !value.is_empty())
}

/// A whole-number parameter.
fn number(request: &Request, key: &str) -> Result<Option<u64>, Refusal> {
    param(request, key)
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|_| Refusal::Bad(format!("{key}={value:?} is not a whole number")))
        })
        .transpose()
}

/// `limit`: [`DEFAULT_LIMIT`] when left out, at most [`MAX_LIMIT`], never 0.
fn limit(request: &Request) -> Result<usize, Refusal> {
    match number(request, "limit")? {
        None => Ok(DEFAULT_LIMIT),
        Some(0) => Err(Refusal::Bad(
            "limit=0 lists nothing: ask for 1 to 100".into(),
        )),
        Some(n) => Ok(usize::try_from(n).unwrap_or(MAX_LIMIT).min(MAX_LIMIT)),
    }
}

/// `active`: minutes, at least 1.
fn minutes(request: &Request) -> Result<Option<u64>, Refusal> {
    match number(request, "active")? {
        Some(0) => Err(Refusal::Bad(
            "active=0 matches nothing: give minutes, at least 1".into(),
        )),
        minutes => Ok(minutes),
    }
}

/// The time `minutes` ago.
fn since(minutes: u64) -> Timestamp {
    Timestamp(nscore::now_ms().saturating_sub(minutes.saturating_mul(60_000)))
}

/// A customer as the page names them, `<channel>/<subject>` (`web/u1`).
fn customer_key(text: &str) -> Result<(String, String), Refusal> {
    match text.split_once('/') {
        Some((channel, subject)) if !channel.is_empty() && !subject.is_empty() => {
            Ok((channel.to_string(), subject.to_string()))
        }
        _ => Err(Refusal::Bad(format!(
            "customer={text:?} is not <channel>/<subject>, as web/u1"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Applied, ControlHooks, LiveState, Saved, SecretsMode, Standalone};
    use nscore::{EventLog, Fact, MemoryStore, Provenance, TaggedValue, Trust};
    use nsmemory_sqlite::SqliteStore;
    use std::path::Path;
    use std::sync::Arc;

    /// Hooks with a store, as serve's will be; `sales/web/u1` is held by one window.
    struct StoreHooks {
        store: Arc<SqliteStore>,
    }

    #[async_trait::async_trait]
    impl ControlHooks for StoreHooks {
        async fn after_save(&self, _what: Saved) -> Applied {
            Applied::Saved
        }

        fn live(&self) -> LiveState {
            LiveState::Standalone
        }

        fn secrets(&self) -> SecretsMode {
            SecretsMode::FileOnly
        }

        fn store(&self) -> Result<StoreViews, String> {
            Ok(StoreViews {
                index: self.store.clone(),
                memory: self.store.clone(),
            })
        }

        fn windows(&self, sessions: &[SessionId]) -> Option<Vec<usize>> {
            Some(
                sessions
                    .iter()
                    .map(|s| usize::from(s.0 == "sales/web/u1"))
                    .collect(),
            )
        }
    }

    fn admin_with(root: &Path, hooks: Arc<dyn ControlHooks>) -> Arc<Admin> {
        Arc::new(Admin {
            root: root.to_path_buf(),
            token: "the-token".into(),
            saving: Default::default(),
            is_set: Arc::new(|_: &str| false),
            chats: Default::default(),
            hooks,
        })
    }

    /// A folder listing the bots `sales` and `returns`, its store, and the page over both.
    fn setup() -> (tempfile::TempDir, Arc<SqliteStore>, Arc<Admin>) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[[bots]]\nid = \"sales\"\n\n[[bots]]\nid = \"returns\"\n",
        )
        .expect("the config");
        let store = Arc::new(SqliteStore::open(&dir.path().join("ns.sqlite")).expect("a store"));
        let admin = admin_with(
            dir.path(),
            Arc::new(StoreHooks {
                store: store.clone(),
            }),
        );
        (dir, store, admin)
    }

    fn request(path: &str, token: Option<&str>) -> Request {
        Request {
            method: "GET".into(),
            target: path.into(),
            headers: token
                .map(|t| vec![("authorization".into(), format!("Bearer {t}"))])
                .unwrap_or_default(),
            body: Vec::new(),
            keep_alive: false,
        }
    }

    async fn get(admin: &Arc<Admin>, path: &str) -> (u16, Value) {
        let response = crate::route(admin, &request(path, Some("the-token"))).await;
        let body = serde_json::from_slice(&response.body).expect("a JSON answer");
        (response.status, body)
    }

    /// Appends `kinds` to `session`'s log as turn `turn`, the first at `at`, each 1 ms later.
    async fn log(store: &SqliteStore, session: &str, turn: u32, at: u64, kinds: Vec<EventKind>) {
        let session = SessionId(session.into());
        let events = store.load(&session).await.expect("loaded");
        let from = events.len();
        let mut log = EventLog::from_events(session.clone(), events);
        for (i, kind) in kinds.into_iter().enumerate() {
            log.append(turn, Timestamp(at + i as u64), kind);
        }
        store
            .append(&session, &log.events()[from..])
            .await
            .expect("appended");
    }

    /// One turn: the customer says `text` at `at`, the bot answers a ms later.
    async fn chat(store: &SqliteStore, session: &str, turn: u32, at: u64, text: &str) {
        let kinds = vec![
            EventKind::UserSaid { text: text.into() },
            EventKind::Replied {
                text: format!("re: {text}"),
            },
        ];
        log(store, session, turn, at, kinds).await;
    }

    fn minutes_ago(minutes: u64) -> u64 {
        nscore::now_ms() - minutes * 60_000
    }

    fn sessions(body: &Value) -> Vec<String> {
        body["conversations"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|row| row["session"].as_str().expect("an id").to_string())
            .collect()
    }

    const VIEWS: [&str; 5] = [
        "/api/overview",
        "/api/conversations",
        "/api/conversation?session=sales/web/u1",
        "/api/customers",
        "/api/customer?customer=web/u1",
    ];

    #[tokio::test]
    async fn every_view_needs_the_token() {
        let (_dir, store, admin) = setup();
        chat(&store, "sales/web/u1", 1, minutes_ago(1), "hello").await;
        for path in VIEWS {
            let none = crate::route(&admin, &request(path, None)).await;
            assert_eq!(none.status, 401, "{path}");
            let wrong = crate::route(&admin, &request(path, Some("guess"))).await;
            assert_eq!(wrong.status, 401, "{path}");
            assert!(
                !String::from_utf8_lossy(&wrong.body).contains("hello"),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn every_api_answer_is_marked_no_store() {
        let (_dir, store, admin) = setup();
        chat(&store, "sales/web/u1", 1, minutes_ago(1), "hello").await;
        let mut paths = VIEWS.to_vec();
        paths.extend([
            "/api/state",
            "/api/live",
            "/api/conversation?session=nobody",
        ]);
        for path in paths {
            for token in [Some("the-token"), None] {
                let response = crate::route(&admin, &request(path, token)).await;
                assert!(
                    response
                        .headers
                        .iter()
                        .any(|(k, v)| k == "cache-control" && v == "no-store"),
                    "{path} {token:?}: {}",
                    response.status
                );
            }
        }
    }

    #[tokio::test]
    async fn without_a_store_each_view_is_503_with_the_sentence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin_with(dir.path(), Arc::new(Standalone));
        for path in VIEWS {
            let (status, body) = get(&admin, path).await;
            assert_eq!(status, 503, "{path}");
            assert_eq!(
                body["error"],
                "no conversations to show: nothing in this process holds the bots' store",
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn a_parameter_that_does_not_read_is_400_naming_it() {
        let (_dir, _store, admin) = setup();
        for (path, named) in [
            ("/api/conversations?limit=0", "limit"),
            ("/api/conversations?limit=ten", "limit"),
            ("/api/conversations?active=soon", "active"),
            ("/api/conversations?active=0", "active"),
            ("/api/conversations?before_at=5", "before_session"),
            (
                "/api/conversations?before_session=sales/web/u1",
                "before_at",
            ),
            ("/api/conversations?customer=u1", "customer"),
            ("/api/conversation", "session"),
            (
                "/api/conversation?session=sales/web/u1&before=last",
                "before",
            ),
            (
                "/api/customers?before_at=5&before_channel=web",
                "before_subject",
            ),
            ("/api/customer", "customer"),
            ("/api/customer?customer=web/", "customer"),
            ("/api/overview?active=-1", "active"),
        ] {
            let (status, body) = get(&admin, path).await;
            assert_eq!(status, 400, "{path}: {body}");
            let error = body["error"].as_str().expect("a sentence");
            assert!(error.contains(named), "{path}: {error}");
        }
    }

    #[tokio::test]
    async fn the_overview_counts_each_listed_bot_s_active_sessions() {
        let (_dir, store, admin) = setup();
        chat(&store, "sales/web/u1", 1, minutes_ago(1), "now").await;
        chat(&store, "sales/web/u2", 1, minutes_ago(180), "earlier").await;
        chat(&store, "returns/telegram/77", 1, minutes_ago(2), "now").await;
        let (status, body) = get(&admin, "/api/overview").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            body,
            json!({
                "active_minutes": 30,
                "bots": [
                    { "bot": "sales", "active": 1, "waiting": 0 },
                    { "bot": "returns", "active": 1, "waiting": 0 },
                ],
            })
        );
        let (_, wide) = get(&admin, "/api/overview?active=300").await;
        assert_eq!(wide["bots"][0]["active"], 2, "{wide}");
    }

    #[tokio::test]
    async fn conversations_come_newest_first_with_their_parts_and_page_by_key() {
        let (_dir, store, admin) = setup();
        let at = minutes_ago(10);
        chat(&store, "sales/web/u1", 1, at, "first").await;
        chat(&store, "sales/web/u1/c2", 1, at + 10, "second").await;
        chat(&store, "returns/telegram/77", 1, at + 20, "third").await;
        let (status, page) = get(&admin, "/api/conversations?limit=2").await;
        assert_eq!(status, 200, "{page}");
        assert_eq!(sessions(&page), ["returns/telegram/77", "sales/web/u1/c2"]);
        let row = &page["conversations"][1];
        assert_eq!(row["bot"], "sales");
        assert_eq!(row["channel"], "web");
        assert_eq!(row["subject"], "u1");
        assert_eq!(row["conversation"], "c2");
        assert_eq!(row["customer"], "web/u1");
        assert_eq!(row["first_at"], at + 10);
        assert_eq!(row["last_at"], at + 11);
        assert_eq!(row["turns"], 1);
        assert_eq!(row["last_text"], "re: second");
        assert_eq!(row["waiting"], 0);
        let next = &page["next"];
        assert_eq!(next["before_at"], at + 11);
        assert_eq!(next["before_session"], "sales/web/u1/c2");
        let (_, rest) = get(
            &admin,
            &format!(
                "/api/conversations?limit=2&before_at={}&before_session=sales/web/u1/c2",
                at + 11
            ),
        )
        .await;
        assert_eq!(sessions(&rest), ["sales/web/u1"]);
        assert_eq!(rest["next"], Value::Null, "the last page");
    }

    #[tokio::test]
    async fn conversations_filter_by_bot_channel_customer_and_active() {
        let (_dir, store, admin) = setup();
        chat(&store, "sales/web/u1", 1, minutes_ago(1), "a").await;
        chat(&store, "sales/telegram/77", 1, minutes_ago(2), "b").await;
        chat(&store, "returns/web/u1", 1, minutes_ago(3), "c").await;
        chat(&store, "sales/web/u2", 1, minutes_ago(180), "d").await;
        for (query, want) in [
            (
                "bot=sales",
                vec!["sales/web/u1", "sales/telegram/77", "sales/web/u2"],
            ),
            (
                "channel=web",
                vec!["sales/web/u1", "returns/web/u1", "sales/web/u2"],
            ),
            ("customer=web/u1", vec!["sales/web/u1", "returns/web/u1"]),
            (
                "active=30",
                vec!["sales/web/u1", "sales/telegram/77", "returns/web/u1"],
            ),
            ("bot=sales&channel=web&active=30", vec!["sales/web/u1"]),
            (
                "bot=&channel=&active=",
                vec![
                    "sales/web/u1",
                    "sales/telegram/77",
                    "returns/web/u1",
                    "sales/web/u2",
                ],
            ),
        ] {
            let (status, body) = get(&admin, &format!("/api/conversations?{query}")).await;
            assert_eq!(status, 200, "{query}: {body}");
            assert_eq!(sessions(&body), want, "{query}");
        }
    }

    #[tokio::test]
    async fn a_session_id_with_slashes_is_read_raw_or_encoded() {
        let (_dir, store, admin) = setup();
        chat(&store, "shared/shared/web/u1/c1", 1, minutes_ago(1), "hi").await;
        for query in [
            "session=shared/shared/web/u1/c1",
            "session=shared%2Fshared%2Fweb%2Fu1%2Fc1",
        ] {
            let (status, body) = get(&admin, &format!("/api/conversation?{query}")).await;
            assert_eq!(status, 200, "{query}: {body}");
            assert_eq!(body["conversation"]["session"], "shared/shared/web/u1/c1");
            assert_eq!(body["conversation"]["subject"], "web/u1/c1");
            assert_eq!(body["messages"][0]["text"], "hi");
        }
    }

    #[tokio::test]
    async fn a_transcript_says_who_spoke_and_a_failed_reply_is_a_note() {
        let (_dir, store, admin) = setup();
        let at = minutes_ago(1);
        log(
            &store,
            "sales/web/u1",
            1,
            at,
            vec![
                EventKind::UserSaid {
                    text: "where is my order".into(),
                },
                EventKind::Said {
                    text: "let me look".into(),
                },
                EventKind::ReplyFailed {
                    detail: "the turn settled without a reply".into(),
                },
                EventKind::Replied {
                    text: "sorry".into(),
                },
            ],
        )
        .await;
        let (status, body) = get(&admin, "/api/conversation?session=sales/web/u1").await;
        assert_eq!(status, 200, "{body}");
        let said: Vec<(String, String)> = body["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .map(|m| {
                (
                    m["who"].as_str().unwrap_or("").into(),
                    m["text"].as_str().unwrap_or("").into(),
                )
            })
            .collect();
        let want = [
            ("customer", "where is my order"),
            ("bot", "let me look"),
            ("note", "the turn settled without a reply"),
            ("bot", "sorry"),
        ];
        assert_eq!(said, want.map(|(w, t)| (w.to_string(), t.to_string())),);
        assert_eq!(body["messages"][0]["at"], at);
        assert_eq!(body["messages"][0]["turn"], 1);
    }

    #[tokio::test]
    async fn no_tool_argument_reaches_a_transcript() {
        let (_dir, store, admin) = setup();
        let card = TaggedValue {
            value: json!("4111-1111-SECRET"),
            prov: Provenance::Constant,
            trust: Trust::User,
        };
        log(
            &store,
            "sales/web/u1",
            1,
            minutes_ago(1),
            vec![
                EventKind::UserSaid { text: "pay".into() },
                EventKind::ToolCalled {
                    action: "charge_card".into(),
                    args: vec![("card".into(), card)],
                },
                EventKind::Replied {
                    text: "paid".into(),
                },
            ],
        )
        .await;
        let response = crate::route(
            &admin,
            &request("/api/conversation?session=sales/web/u1", Some("the-token")),
        )
        .await;
        let text = String::from_utf8_lossy(&response.body);
        assert_eq!(response.status, 200, "{text}");
        assert!(!text.contains("4111-1111-SECRET"), "{text}");
        assert!(!text.contains("charge_card"), "{text}");
        assert!(text.contains("paid"), "{text}");
    }

    #[tokio::test]
    async fn a_transcript_pages_back_by_event_id() {
        let (_dir, store, admin) = setup();
        let at = minutes_ago(5);
        for (turn, text) in [(1, "one"), (2, "two"), (3, "three")] {
            chat(
                &store,
                "sales/web/u1",
                turn,
                at + u64::from(turn) * 10,
                text,
            )
            .await;
        }
        let texts = |body: &Value| -> Vec<String> {
            body["messages"]
                .as_array()
                .expect("messages")
                .iter()
                .map(|m| m["text"].as_str().unwrap_or("").to_string())
                .collect()
        };
        let (_, last) = get(&admin, "/api/conversation?session=sales/web/u1&limit=4").await;
        assert_eq!(texts(&last), ["two", "re: two", "three", "re: three"]);
        let before = last["next"]["before"].as_u64().expect("an older page");
        assert_eq!(Some(before), last["messages"][0]["id"].as_u64());
        let (_, first) = get(
            &admin,
            &format!("/api/conversation?session=sales/web/u1&limit=4&before={before}"),
        )
        .await;
        assert_eq!(texts(&first), ["one", "re: one"]);
        assert_eq!(first["next"], Value::Null, "the first page");
    }

    #[tokio::test]
    async fn a_conversation_the_store_does_not_hold_is_404() {
        let (_dir, _store, admin) = setup();
        let (status, body) = get(&admin, "/api/conversation?session=sales/web/nobody").await;
        assert_eq!(status, 404, "{body}");
        assert!(body["error"]
            .as_str()
            .expect("why")
            .contains("sales/web/nobody"));
    }

    #[tokio::test]
    async fn customers_list_with_their_bots_and_page_by_key() {
        let (_dir, store, admin) = setup();
        let at = minutes_ago(10);
        chat(&store, "sales/web/u1", 1, at, "a").await;
        chat(&store, "returns/web/u1", 1, at + 10, "b").await;
        chat(&store, "sales/telegram/77", 1, at + 20, "c").await;
        chat(&store, "sales/cli/cli", 1, at + 30, "not a customer").await;
        let (status, page) = get(&admin, "/api/customers?limit=1").await;
        assert_eq!(status, 200, "{page}");
        assert_eq!(
            page["customers"],
            json!([{
                "customer": "telegram/77",
                "channel": "telegram",
                "subject": "77",
                "first_at": at + 20,
                "last_at": at + 21,
                "bots": ["sales"],
                "sessions": 1,
            }])
        );
        let next = &page["next"];
        let (_, rest) = get(
            &admin,
            &format!(
                "/api/customers?limit=1&before_at={}&before_channel={}&before_subject={}",
                next["before_at"],
                next["before_channel"].as_str().expect("a channel"),
                next["before_subject"].as_str().expect("a subject"),
            ),
        )
        .await;
        assert_eq!(rest["customers"][0]["customer"], "web/u1");
        assert_eq!(rest["customers"][0]["bots"], json!(["returns", "sales"]));
        assert_eq!(rest["customers"][0]["sessions"], 2);
        assert_eq!(rest["next"], Value::Null);
        let (_, web) = get(&admin, "/api/customers?channel=web&q=u").await;
        assert_eq!(web["customers"].as_array().map(Vec::len), Some(1), "{web}");
    }

    #[tokio::test]
    async fn one_customer_comes_with_their_facts() {
        let (_dir, store, admin) = setup();
        chat(
            &store,
            "sales/web/u10",
            1,
            minutes_ago(1),
            "the later prefix-mate",
        )
        .await;
        chat(&store, "sales/web/u1", 1, minutes_ago(2), "hi").await;
        store
            .put_fact(Fact {
                key: "user.city".into(),
                value: json!("Plzeň"),
                scope: "web/u1".into(),
                ..Fact::default()
            })
            .await
            .expect("a fact");
        let (status, body) = get(&admin, "/api/customer?customer=web/u1").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["customer"]["customer"], "web/u1");
        assert_eq!(body["customer"]["bots"], json!(["sales"]));
        assert_eq!(body["facts"][0]["key"], "user.city");
        assert_eq!(body["facts"][0]["value"], "Plzeň");
        assert_eq!(body["facts"].as_array().map(Vec::len), Some(1));
        let (missing, _) = get(&admin, "/api/customer?customer=web/nobody").await;
        assert_eq!(missing, 404);
    }

    #[tokio::test]
    async fn a_limit_over_100_gives_100() {
        let (_dir, store, admin) = setup();
        let at = minutes_ago(60);
        for i in 0..101u64 {
            chat(&store, &format!("sales/web/u{i}"), 1, at + i * 10, "hi").await;
        }
        let (status, body) = get(&admin, "/api/conversations?limit=500").await;
        assert_eq!(status, 200);
        assert_eq!(sessions(&body).len(), 100);
        assert_ne!(body["next"], Value::Null, "one more page");
    }

    #[tokio::test]
    async fn each_row_carries_the_windows_the_process_counts() {
        let (_dir, store, admin) = setup();
        chat(&store, "sales/web/u1", 1, minutes_ago(1), "a").await;
        chat(&store, "sales/web/u2", 1, minutes_ago(2), "b").await;
        let (_, body) = get(&admin, "/api/conversations").await;
        assert_eq!(body["conversations"][0]["windows"], 1, "{body}");
        assert_eq!(body["conversations"][1]["windows"], 0, "{body}");

        // A process that cannot tell says so with null.
        let dir = tempfile::tempdir().expect("tempdir");
        let plain = admin_with(
            dir.path(),
            Arc::new(PlainStore {
                store: store.clone(),
            }),
        );
        let (_, unknown) = get(&plain, "/api/conversations").await;
        assert_eq!(
            unknown["conversations"][0]["windows"],
            Value::Null,
            "{unknown}"
        );
    }

    /// A store and the default `windows`.
    struct PlainStore {
        store: Arc<SqliteStore>,
    }

    #[async_trait::async_trait]
    impl ControlHooks for PlainStore {
        async fn after_save(&self, _what: Saved) -> Applied {
            Applied::Saved
        }

        fn live(&self) -> LiveState {
            LiveState::Standalone
        }

        fn secrets(&self) -> SecretsMode {
            SecretsMode::FileOnly
        }

        fn store(&self) -> Result<StoreViews, String> {
            Ok(StoreViews {
                index: self.store.clone(),
                memory: self.store.clone(),
            })
        }
    }
}
