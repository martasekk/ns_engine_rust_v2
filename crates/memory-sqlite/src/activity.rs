//! Page plan P2 (3i): two activity tables the page lists sessions and
//! customers from, kept by `append` in the same transaction as the events.
//!
//! `session_activity` has one row per session that logged anything: its
//! parts ([`SessionId::parts`]; an odd-shaped id is stored with an empty bot,
//! channel and subject), when it began and last moved, how many turns it
//! holds and the last thing said. `contact_activity` has one row per
//! customer `(channel, subject)` ([`SessionId::contact`]) over every bot and
//! conversation.
//!
//! **Kept up to date through a mark.** `activity_mark` holds the highest
//! `events` rowid the two tables account for. `open` and every `append` first
//! catch up whatever lies past it, rebuilding each session found there from
//! its whole log: a store made before these tables (the one-time fill), and
//! events an older build appended to the same file after a newer one opened
//! it. The catch-up runs in the caller's transaction and rebuilds rows by
//! replacing them, so running it twice changes nothing.

use std::collections::BTreeSet;

use async_trait::async_trait;
use nscore::{
    BotOverview, ContactActivity, ContactFilter, ConversationState, Event, EventId, EventKind,
    GaveUp, OpenMessages, SessionActivity, SessionFilter, SessionId, SessionIndex, StoreError,
    Timestamp, SESSION_PLATFORM,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use crate::inbox::State;
use crate::{io_err, unhex32, SqliteStore};

/// The most characters of `last_text` kept.
const LAST_TEXT_CHARS: usize = 200;

/// The messaging platforms an inbox row is kept under besides
/// [`SESSION_PLATFORM`] (`channel-http`'s `whatsapp::CHANNEL` and
/// `telegram::CHANNEL`). A platform's row is session
/// `{bot}/{platform}/{customer}`'s, a session's row its `customer`'s.
const PLATFORMS: [&str; 2] = ["whatsapp", "telegram"];

/// The tables, their indexes and the mark. `session_activity_channel` and
/// `contact_activity_channel` serve a channel filter in key order; the
/// contact index ends in `session_id` so a customer's sessions come in key
/// order without a sort.
const CREATE: &str = "CREATE TABLE IF NOT EXISTS session_activity (
         session_id   TEXT    PRIMARY KEY,
         bot          TEXT    NOT NULL,
         channel      TEXT    NOT NULL,
         subject      TEXT    NOT NULL,
         conversation TEXT,
         first_at     INTEGER NOT NULL,
         last_at      INTEGER NOT NULL,
         turns        INTEGER NOT NULL,
         last_text    TEXT    NOT NULL
     );
     CREATE INDEX IF NOT EXISTS session_activity_recent
         ON session_activity (last_at, session_id);
     CREATE INDEX IF NOT EXISTS session_activity_bot
         ON session_activity (bot, last_at, session_id);
     CREATE INDEX IF NOT EXISTS session_activity_channel
         ON session_activity (channel, last_at, session_id);
     CREATE INDEX IF NOT EXISTS session_activity_contact
         ON session_activity (channel, subject, last_at, session_id);
     CREATE TABLE IF NOT EXISTS contact_activity (
         channel  TEXT    NOT NULL,
         subject  TEXT    NOT NULL,
         first_at INTEGER NOT NULL,
         last_at  INTEGER NOT NULL,
         bots     TEXT    NOT NULL,
         sessions INTEGER NOT NULL,
         PRIMARY KEY (channel, subject)
     );
     CREATE INDEX IF NOT EXISTS contact_activity_recent
         ON contact_activity (last_at, channel, subject);
     CREATE INDEX IF NOT EXISTS contact_activity_channel
         ON contact_activity (channel, last_at, subject);
     CREATE TABLE IF NOT EXISTS activity_mark (
         id           INTEGER PRIMARY KEY CHECK (id = 1),
         events_rowid INTEGER NOT NULL
     );";

/// The highest `events` rowid the tables account for; no row before the
/// first fill.
const MARK: &str = "SELECT events_rowid FROM activity_mark WHERE id = 1";
const SET_MARK: &str = "INSERT OR REPLACE INTO activity_mark (id, events_rowid) VALUES (1, ?1)";
/// The end of the event table.
const END: &str = "SELECT COALESCE(MAX(rowid), 0) FROM events";
/// The sessions with an event past the mark.
const PAST_MARK: &str = "SELECT DISTINCT session_id FROM events WHERE rowid > ?1";

/// One session's span and turns, over its whole log.
const SPAN: &str =
    "SELECT MIN(at), MAX(at), COUNT(DISTINCT turn) FROM events WHERE session_id = ?1";
/// One session's last line a person said or read, newest first. Matched on
/// the text serde writes first (as `lexical_rows` does), so a row that is not
/// JSON is passed over rather than failing the fill at `open`.
const LAST_LINE: &str = "SELECT kind_json FROM events
     WHERE session_id = ?1
       AND (kind_json LIKE '{\"type\":\"UserSaid\"%' OR kind_json LIKE '{\"type\":\"Said\"%'
            OR kind_json LIKE '{\"type\":\"Replied\"%')
     ORDER BY id DESC LIMIT 1";
/// The turn of one event, through the key.
const TURN_OF: &str = "SELECT turn FROM events WHERE session_id = ?1 AND id = ?2";

const REPLACE_SESSION: &str = "INSERT OR REPLACE INTO session_activity
         (session_id, bot, channel, subject, conversation, first_at, last_at, turns, last_text)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";
/// A new session's row, or what a batch adds to it: `?10` says whether the
/// batch said anything, so `last_text` is kept when it did not.
const ADD_TO_SESSION: &str = "INSERT INTO session_activity
         (session_id, bot, channel, subject, conversation, first_at, last_at, turns, last_text)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
     ON CONFLICT (session_id) DO UPDATE SET
         first_at  = MIN(first_at, excluded.first_at),
         last_at   = MAX(last_at, excluded.last_at),
         turns     = turns + excluded.turns,
         last_text = CASE WHEN ?10 THEN excluded.last_text ELSE last_text END";
/// Whether a session has a row yet: 1 or 0, through the key. `append` no
/// longer runs it (S5); only the plan test still names it.
#[cfg(test)]
const SESSION_KNOWN: &str = "SELECT COUNT(*) FROM session_activity WHERE session_id = ?1";

/// A customer's sessions, through the contact index.
const CONTACT_SESSIONS: &str = "SELECT bot, first_at, last_at FROM session_activity
     WHERE channel = ?1 AND subject = ?2";
/// A customer's stored row. `append` no longer reads it (S5); only the plan
/// test still names it.
#[cfg(test)]
const CONTACT_ROW: &str = "SELECT first_at, last_at, bots, sessions FROM contact_activity
     WHERE channel = ?1 AND subject = ?2";
const REPLACE_CONTACT: &str = "INSERT OR REPLACE INTO contact_activity
         (channel, subject, first_at, last_at, bots, sessions)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6)";

/// The columns `read_session` takes, with the registry's title and state
/// for a web conversation. `s` names the index each list goes through.
const SESSION_COLUMNS: &str =
    "s.session_id, s.first_at, s.last_at, s.turns, s.last_text, c.title, c.state";
const REGISTRY_JOIN: &str = "LEFT JOIN conversations c
         ON c.owner = s.bot || '/web/' || s.subject AND c.conversation = s.conversation";

/// One list's paging: `?1` the oldest `last_at` wanted, `?2, ?3` the key of
/// the last row shown, `?4` the limit.
const SESSION_PAGE: &str = "s.last_at >= ?1 AND (s.last_at, s.session_id) < (?2, ?3)
     ORDER BY s.last_at DESC, s.session_id DESC LIMIT ?4";

/// Which index a session list goes through, by the filter's shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionsBy {
    /// Every session: `?5` unused.
    All,
    /// One bot, `?5`, and a channel `?6` or `NULL`.
    Bot,
    /// One channel, `?5`.
    Channel,
    /// One customer: channel `?5`, subject `?6`, and a bot `?7` or `NULL`.
    Contact,
}

impl SessionsBy {
    /// shortcut: a bot's list filtered by channel too walks the bot's
    /// index and skips the other channels' rows; an index on `(bot,
    /// channel, last_at)` when a bot's channels grow lopsided.
    fn sql(self) -> String {
        let (index, filter) = match self {
            SessionsBy::All => ("session_activity_recent", ""),
            SessionsBy::Bot => (
                "session_activity_bot",
                "s.bot = ?5 AND (?6 IS NULL OR s.channel = ?6) AND",
            ),
            SessionsBy::Channel => ("session_activity_channel", "s.channel = ?5 AND"),
            SessionsBy::Contact => (
                "session_activity_contact",
                "s.channel = ?5 AND s.subject = ?6 AND (?7 IS NULL OR s.bot = ?7) AND",
            ),
        };
        format!(
            "SELECT {SESSION_COLUMNS} FROM session_activity s INDEXED BY {index}
             {REGISTRY_JOIN} WHERE {filter} {SESSION_PAGE}"
        )
    }
}

/// One session's line, through the key.
fn one_session_sql() -> String {
    format!(
        "SELECT {SESSION_COLUMNS} FROM session_activity s {REGISTRY_JOIN}
         WHERE s.session_id = ?1"
    )
}

/// The columns `read_contact`, and a customer list's paging: `?1` the
/// oldest `last_at` wanted, `?2, ?3, ?4` the key of the last row shown
/// (`last_at`, `channel`, `subject`), `?5` the limit, `?6` a subject prefix
/// or `NULL`. The prefix is compared as text, never as a `LIKE` pattern.
const CONTACT_COLUMNS: &str = "c.channel, c.subject, c.first_at, c.last_at, c.bots, c.sessions";
const CONTACT_PREFIX: &str = "(?6 IS NULL OR substr(c.subject, 1, length(?6)) = ?6)";

/// Every customer, through `(last_at, channel, subject)`.
///
/// shortcut: a subject prefix is checked on each row of the newest-first
/// walk, so a prefix few customers match reads past many that do not (10 ms
/// over 100 000 customers, measured in P2); give it its own index if the
/// customer list grows well past that.
fn contacts_all_sql() -> String {
    format!(
        "SELECT {CONTACT_COLUMNS} FROM contact_activity c INDEXED BY contact_activity_recent
         WHERE {CONTACT_PREFIX} AND c.last_at >= ?1 AND (c.last_at, c.channel, c.subject) < (?2, ?3, ?4)
         ORDER BY c.last_at DESC, c.channel DESC, c.subject DESC LIMIT ?5"
    )
}

/// One channel's customers, `?3` the channel, through `(channel, last_at,
/// subject)`; `?2, ?4` the last row's `(last_at, subject)` within it.
fn contacts_of_channel_sql() -> String {
    format!(
        "SELECT {CONTACT_COLUMNS} FROM contact_activity c INDEXED BY contact_activity_channel
         WHERE c.channel = ?3 AND {CONTACT_PREFIX} AND c.last_at >= ?1
           AND (c.last_at, c.subject) < (?2, ?4)
         ORDER BY c.last_at DESC, c.subject DESC LIMIT ?5"
    )
}

/// A session's lines as a person reads them, newest first, before `?2`.
const TRANSCRIPT: &str = "SELECT id, parent, prev_hash, turn, at, kind_json FROM events
     WHERE session_id = ?1 AND id < ?2
       AND (kind_json LIKE '{\"type\":\"UserSaid\"%' OR kind_json LIKE '{\"type\":\"Said\"%'
            OR kind_json LIKE '{\"type\":\"Replied\"%' OR kind_json LIKE '{\"type\":\"ReplyFailed\"%')
     ORDER BY id DESC LIMIT ?3";

/// One conversation's unanswered inbox rows: waiting, handed over, and
/// given up with no reply on record (a session's reply nobody saw is on
/// record, and `Inbox::outcome` tells it as answered).
const OPEN_MESSAGES: &str = "SELECT COALESCE(SUM(state = ?4), 0), COALESCE(SUM(state = ?5), 0),
            COALESCE(SUM(state = ?6 AND NOT (platform = ?7 AND why = ?8
                                              AND turn_event IS NOT NULL)), 0)
     FROM inbox WHERE platform = ?1 AND bot = ?2 AND customer = ?3 AND state IN (?4, ?5, ?6)";

/// One bot's sessions active since `?2`.
const ACTIVE: &str = "SELECT COUNT(*) FROM session_activity INDEXED BY session_activity_bot
     WHERE bot = ?1 AND last_at >= ?2";
/// One bot's messages stored and not yet handed to it, on every platform.
const WAITING: &str = "SELECT COUNT(*) FROM inbox
     WHERE platform IN (?1, ?2, ?3) AND bot = ?4 AND state = ?5";

/// What a person said or read in `kind`, cut to [`LAST_TEXT_CHARS`].
fn line_of(kind: &EventKind) -> Option<String> {
    match kind {
        EventKind::UserSaid { text } | EventKind::Said { text } | EventKind::Replied { text } => {
            Some(text.chars().take(LAST_TEXT_CHARS).collect())
        }
        _ => None,
    }
}

/// A session's stored parts: `(bot, channel, subject, conversation)`,
/// empty for an odd-shaped id.
fn stored_parts(session: &SessionId) -> (String, String, String, Option<String>) {
    match session.parts() {
        Some(p) => (
            p.bot,
            p.channel,
            p.subject,
            p.conversation.map(|c| c.as_str().to_owned()),
        ),
        None => (String::new(), String::new(), String::new(), None),
    }
}

fn contact_of(session: &SessionId) -> Option<(String, String)> {
    session
        .contact()
        .map(|(channel, subject)| (channel.to_owned(), subject.to_owned()))
}

/// A count or limit as SQLite takes it.
fn int(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// A stored count, never negative.
fn count(n: i64) -> usize {
    usize::try_from(n).unwrap_or(0)
}

/// Catches the tables up with every event past the mark, and moves the mark
/// to the end of the table. Each session found past the mark is rebuilt from
/// its whole log, then each customer of those from their sessions' rows.
fn catch_up(conn: &Connection) -> Result<(), StoreError> {
    let mark: Option<i64> = conn
        .query_row(MARK, [], |r| r.get(0))
        .optional()
        .map_err(io_err)?;
    let end: i64 = conn.query_row(END, [], |r| r.get(0)).map_err(io_err)?;
    if mark.is_some_and(|m| m >= end) {
        return Ok(());
    }
    let sessions: Vec<String> = conn
        .prepare_cached(PAST_MARK)
        .map_err(io_err)?
        .query_map([mark.unwrap_or(0)], |r| r.get(0))
        .map_err(io_err)?
        .collect::<Result<_, _>>()
        .map_err(io_err)?;
    let mut contacts = BTreeSet::new();
    for id in sessions {
        let session = SessionId(id);
        rebuild_session(conn, &session)?;
        if let Some(contact) = contact_of(&session) {
            contacts.insert(contact);
        }
    }
    for (channel, subject) in &contacts {
        rebuild_contact(conn, channel, subject)?;
    }
    conn.execute(SET_MARK, [end]).map_err(io_err)?;
    Ok(())
}

/// One session's row from its whole log.
fn rebuild_session(conn: &Connection, session: &SessionId) -> Result<(), StoreError> {
    let (first, last, turns): (Option<u64>, Option<u64>, u32) = conn
        .prepare_cached(SPAN)
        .map_err(io_err)?
        .query_row([&session.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(io_err)?;
    let (Some(first), Some(last)) = (first, last) else {
        return Ok(());
    };
    let line: Option<String> = conn
        .prepare_cached(LAST_LINE)
        .map_err(io_err)?
        .query_row([&session.0], |r| r.get(0))
        .optional()
        .map_err(io_err)?;
    let text = match line {
        // A line that does not read back is no text, not a store that cannot open.
        Some(json) => serde_json::from_str(&json)
            .ok()
            .as_ref()
            .and_then(line_of)
            .unwrap_or_default(),
        None => String::new(),
    };
    let (bot, channel, subject, conversation) = stored_parts(session);
    conn.prepare_cached(REPLACE_SESSION)
        .map_err(io_err)?
        .execute(rusqlite::params![
            session.0,
            bot,
            channel,
            subject,
            conversation,
            first,
            last,
            turns,
            text
        ])
        .map_err(io_err)?;
    Ok(())
}

/// One customer's row from their sessions' rows.
fn rebuild_contact(conn: &Connection, channel: &str, subject: &str) -> Result<(), StoreError> {
    let rows: Vec<(String, u64, u64)> = conn
        .prepare_cached(CONTACT_SESSIONS)
        .map_err(io_err)?
        .query_map([channel, subject], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(io_err)?
        .collect::<Result<_, _>>()
        .map_err(io_err)?;
    let (Some(first), Some(last)) = (
        rows.iter().map(|r| r.1).min(),
        rows.iter().map(|r| r.2).max(),
    ) else {
        return Ok(());
    };
    let bots: BTreeSet<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let bots = serde_json::to_string(&bots).map_err(io_err)?;
    conn.prepare_cached(REPLACE_CONTACT)
        .map_err(io_err)?
        .execute(rusqlite::params![
            channel,
            subject,
            first,
            last,
            bots,
            int(rows.len())
        ])
        .map_err(io_err)?;
    Ok(())
}

/// Before `append` stores a batch: catches up events another process (an
/// older build) appended without keeping the tables. Two key reads when
/// there are none.
pub(crate) fn before_append(conn: &Connection) -> Result<(), StoreError> {
    catch_up(conn)
}

/// After `append` stored `new`, the events of `session` past `floor` (its
/// highest event id before): adds them to the session's row and its
/// customer's, and moves the mark to the end of the table.
pub(crate) fn after_append(
    conn: &Connection,
    session: &SessionId,
    new: &[&Event],
    floor: u64,
) -> Result<(), StoreError> {
    let (Some(first), Some(last)) = (
        new.iter().map(|e| e.at.0).min(),
        new.iter().map(|e| e.at.0).max(),
    ) else {
        return Ok(());
    };
    // A turn counts once: the batch's turns past the turn the log ended on.
    let last_turn: Option<u32> = conn
        .prepare_cached(TURN_OF)
        .map_err(io_err)?
        .query_row(rusqlite::params![session.0, floor], |r| r.get(0))
        .optional()
        .map_err(io_err)?;
    let turns = new
        .iter()
        .map(|e| e.turn)
        .filter(|t| last_turn.is_none_or(|l| *t > l))
        .collect::<BTreeSet<_>>()
        .len();
    let text = new.iter().rev().find_map(|e| line_of(&e.kind));
    let (bot, channel, subject, conversation) = stored_parts(session);
    conn.prepare_cached(ADD_TO_SESSION)
        .map_err(io_err)?
        .execute(rusqlite::params![
            session.0,
            bot,
            channel,
            subject,
            conversation,
            first,
            last,
            int(turns),
            text.clone().unwrap_or_default(),
            text.is_some()
        ])
        .map_err(io_err)?;
    // The customer's row is rebuilt from their sessions' rows, never read
    // back: a stored `bots` cell that does not parse cannot fail the turn
    // (S5). shortcut: reads every session row of the customer per append,
    // no difference measured at 1000 sessions (2.9 ms a turn either way,
    // release, `measure_an_append_...`); keep a per-bot count table if one
    // customer's sessions grow far past that.
    if let Some((channel, subject)) = contact_of(session) {
        rebuild_contact(conn, &channel, &subject)?;
    }
    let end: i64 = conn.query_row(END, [], |r| r.get(0)).map_err(io_err)?;
    conn.execute(SET_MARK, [end]).map_err(io_err)?;
    Ok(())
}

fn read_session(r: &rusqlite::Row<'_>) -> rusqlite::Result<(SessionActivity, Option<String>)> {
    Ok((
        SessionActivity {
            session: SessionId(r.get(0)?),
            first_at: Timestamp(r.get(1)?),
            last_at: Timestamp(r.get(2)?),
            turns: r.get(3)?,
            last_text: r.get(4)?,
            title: r.get(5)?,
            state: None,
        },
        r.get(6)?,
    ))
}

/// A session's line with the registry's state read back.
fn with_state(
    (mut line, state): (SessionActivity, Option<String>),
) -> Result<SessionActivity, StoreError> {
    line.state = state
        .map(|w| {
            ConversationState::parse(&w)
                .ok_or_else(|| StoreError::Io(format!("conversations: unknown state {w:?}")))
        })
        .transpose()?;
    Ok(line)
}

fn read_contact(r: &rusqlite::Row<'_>) -> rusqlite::Result<(ContactActivity, String)> {
    Ok((
        ContactActivity {
            channel: r.get(0)?,
            subject: r.get(1)?,
            first_at: Timestamp(r.get(2)?),
            last_at: Timestamp(r.get(3)?),
            bots: Vec::new(),
            sessions: count(r.get(5)?),
        },
        r.get(4)?,
    ))
}

impl SqliteStore {
    /// Creates the activity tables and catches them up with the log, the
    /// first time from all of it, in one transaction. Called from `open`.
    pub(crate) fn ensure_activity(conn: &mut Connection) -> Result<(), StoreError> {
        // Immediate: the fill reads the log and writes the tables as one
        // write, also against another process holding the same file.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io_err)?;
        tx.execute_batch(CREATE).map_err(io_err)?;
        catch_up(&tx)?;
        tx.commit().map_err(io_err)
    }
}

/// The largest key: before it comes every row a list holds.
const NEWEST: u64 = i64::MAX as u64;

#[async_trait]
impl SessionIndex for SqliteStore {
    async fn recent(
        &self,
        filter: &SessionFilter,
        before: Option<(Timestamp, SessionId)>,
        limit: usize,
    ) -> Result<Vec<SessionActivity>, StoreError> {
        let since = filter.since.map_or(0, |t| t.0);
        let (at, after) = before.map_or((NEWEST, String::new()), |(t, s)| (t.0, s.0));
        let mut params: Vec<rusqlite::types::Value> = vec![
            int_value(since),
            int_value(at),
            after.into(),
            int(limit).into(),
        ];
        let text = |v: &Option<String>| -> rusqlite::types::Value {
            v.clone().map_or(rusqlite::types::Value::Null, Into::into)
        };
        let by = match (&filter.contact, &filter.bot, &filter.channel) {
            (Some((channel, subject)), bot, wanted) => {
                if wanted.as_ref().is_some_and(|w| w != channel) {
                    return Ok(Vec::new());
                }
                params.extend([channel.clone().into(), subject.clone().into(), text(bot)]);
                SessionsBy::Contact
            }
            (None, Some(bot), channel) => {
                params.extend([bot.clone().into(), text(channel)]);
                SessionsBy::Bot
            }
            (None, None, Some(channel)) => {
                params.push(channel.clone().into());
                SessionsBy::Channel
            }
            (None, None, None) => SessionsBy::All,
        };
        let conn = self.conn.lock().await;
        let rows: Vec<_> = conn
            .prepare_cached(&by.sql())
            .map_err(io_err)?
            .query_map(rusqlite::params_from_iter(params), read_session)
            .map_err(io_err)?
            .collect::<Result<_, _>>()
            .map_err(io_err)?;
        rows.into_iter().map(with_state).collect()
    }

    async fn activity(&self, session: &SessionId) -> Result<Option<SessionActivity>, StoreError> {
        let conn = self.conn.lock().await;
        let row = conn
            .prepare_cached(&one_session_sql())
            .map_err(io_err)?
            .query_row([&session.0], read_session)
            .optional()
            .map_err(io_err)?;
        row.map(with_state).transpose()
    }

    async fn transcript(
        &self,
        session: &SessionId,
        before: Option<EventId>,
        limit: usize,
    ) -> Result<Vec<Event>, StoreError> {
        let before = before.map_or(NEWEST, |id| id.0.min(NEWEST));
        let conn = self.conn.lock().await;
        let rows: Vec<(u64, Option<u64>, String, u32, u64, String)> = conn
            .prepare_cached(TRANSCRIPT)
            .map_err(io_err)?
            .query_map(
                rusqlite::params![session.0, int_value(before), int(limit)],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .map_err(io_err)?
            .collect::<Result<_, _>>()
            .map_err(io_err)?;
        let mut out = Vec::with_capacity(rows.len());
        for (id, parent, prev_hash, turn, at, kind_json) in rows.into_iter().rev() {
            out.push(Event {
                id: EventId(id),
                parent: parent.map(EventId),
                prev_hash: unhex32(&prev_hash)?,
                turn,
                at: Timestamp(at),
                kind: serde_json::from_str(&kind_json).map_err(io_err)?,
            });
        }
        Ok(out)
    }

    async fn contacts(
        &self,
        filter: &ContactFilter,
        before: Option<(Timestamp, String, String)>,
        limit: usize,
    ) -> Result<Vec<ContactActivity>, StoreError> {
        let since = filter.since.map_or(0, |t| t.0);
        let prefix = filter
            .subject_prefix
            .clone()
            .map_or(rusqlite::types::Value::Null, Into::into);
        let (sql, at, channel, subject) = match &filter.channel {
            None => {
                let (at, channel, subject) = before
                    .map_or((NEWEST, String::new(), String::new()), |(t, c, s)| {
                        (t.0, c, s)
                    });
                (contacts_all_sql(), at, channel, subject)
            }
            Some(wanted) => {
                // The key within one channel is `(last_at, subject)`: a last
                // row of another channel bounds only `last_at`.
                let (at, subject) = match before {
                    None => (NEWEST, String::new()),
                    Some((at, channel, subject)) => match channel.as_str().cmp(wanted.as_str()) {
                        std::cmp::Ordering::Equal => (at.0, subject),
                        // The channel sorts after this one: rows at `at` come later.
                        std::cmp::Ordering::Greater => (at.0.saturating_add(1), String::new()),
                        std::cmp::Ordering::Less => (at.0, String::new()),
                    },
                };
                (contacts_of_channel_sql(), at, wanted.clone(), subject)
            }
        };
        let conn = self.conn.lock().await;
        let rows: Vec<(ContactActivity, String)> = conn
            .prepare_cached(&sql)
            .map_err(io_err)?
            .query_map(
                rusqlite::params![
                    int_value(since),
                    int_value(at),
                    channel,
                    subject,
                    int(limit),
                    prefix
                ],
                read_contact,
            )
            .map_err(io_err)?
            .collect::<Result<_, _>>()
            .map_err(io_err)?;
        rows.into_iter()
            .map(|(mut contact, bots)| {
                contact.bots = serde_json::from_str(&bots).map_err(io_err)?;
                Ok(contact)
            })
            .collect()
    }

    async fn open_messages(&self, sessions: &[SessionId]) -> Result<Vec<OpenMessages>, StoreError> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare_cached(OPEN_MESSAGES).map_err(io_err)?;
        let mut out = Vec::new();
        for session in sessions {
            // An odd-shaped id names no bot, so no inbox row is its.
            let Some(parts) = session.parts() else {
                continue;
            };
            let (platform, customer) = if PLATFORMS.contains(&parts.channel.as_str()) {
                (parts.channel.as_str(), parts.subject.as_str())
            } else {
                (SESSION_PLATFORM, session.0.as_str())
            };
            let (waiting, answering, not_answered): (i64, i64, i64) = stmt
                .query_row(
                    rusqlite::params![
                        platform,
                        parts.bot,
                        customer,
                        State::Waiting.as_str(),
                        State::Queued.as_str(),
                        State::GaveUp.as_str(),
                        SESSION_PLATFORM,
                        GaveUp::ReplyNotDelivered.as_str()
                    ],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .map_err(io_err)?;
            if waiting + answering + not_answered > 0 {
                out.push(OpenMessages {
                    session: session.clone(),
                    waiting: count(waiting),
                    answering: count(answering),
                    not_answered: count(not_answered),
                });
            }
        }
        Ok(out)
    }

    async fn overview(
        &self,
        bots: &[String],
        since: Timestamp,
    ) -> Result<Vec<BotOverview>, StoreError> {
        let conn = self.conn.lock().await;
        let mut active = conn.prepare_cached(ACTIVE).map_err(io_err)?;
        let mut waiting = conn.prepare_cached(WAITING).map_err(io_err)?;
        let mut out = Vec::with_capacity(bots.len());
        for bot in bots {
            let a: i64 = active
                .query_row(rusqlite::params![bot, int_value(since.0)], |r| r.get(0))
                .map_err(io_err)?;
            let w: i64 = waiting
                .query_row(
                    rusqlite::params![
                        SESSION_PLATFORM,
                        PLATFORMS[0],
                        PLATFORMS[1],
                        bot,
                        State::Waiting.as_str()
                    ],
                    |r| r.get(0),
                )
                .map_err(io_err)?;
            out.push(BotOverview {
                bot: bot.clone(),
                active: count(a),
                waiting: count(w),
            });
        }
        Ok(out)
    }
}

/// A time or id as SQLite's integer, the largest one past it.
fn int_value(n: u64) -> rusqlite::types::Value {
    rusqlite::types::Value::Integer(i64::try_from(n).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nscore::{
        ConversationCaps, Conversations, EventLog, Inbox, InboxFrom, InboxMessage, MemoryStore,
        Opened, Via,
    };

    const CAPS: ConversationCaps = ConversationCaps {
        open: 20,
        total: 100,
    };

    fn sid(id: &str) -> SessionId {
        SessionId(id.into())
    }

    fn user(text: &str) -> EventKind {
        EventKind::UserSaid { text: text.into() }
    }

    fn reply(text: &str) -> EventKind {
        EventKind::Replied { text: text.into() }
    }

    fn tmp() -> (tempfile::TempDir, SqliteStore) {
        let dir = tempfile::tempdir().expect("a dir");
        let store = SqliteStore::open(&dir.path().join("t.sqlite")).expect("a store");
        (dir, store)
    }

    /// Appends `kinds` to `session`'s log in turn `turn`, the first at `at`
    /// and each one ms later, as one batch of only the new events.
    async fn log(
        store: &SqliteStore,
        session: &SessionId,
        turn: u32,
        at: u64,
        kinds: Vec<EventKind>,
    ) {
        let events = store.load(session).await.expect("loaded");
        let from = events.len();
        let mut log = EventLog::from_events(session.clone(), events);
        for (i, kind) in kinds.into_iter().enumerate() {
            log.append(turn, Timestamp(at + i as u64), kind);
        }
        store
            .append(session, &log.events()[from..])
            .await
            .expect("appended");
    }

    /// One turn after the last: the customer says `text` at `at`, the bot
    /// answers a ms later.
    async fn chat(store: &SqliteStore, session: &SessionId, at: u64, text: &str) {
        let events = store.load(session).await.expect("loaded");
        let turn = events.iter().map(|e| e.turn).max().map_or(1, |t| t + 1);
        log(
            store,
            session,
            turn,
            at,
            vec![user(text), reply(&format!("re: {text}"))],
        )
        .await;
    }

    async fn recent_ids(
        store: &SqliteStore,
        filter: &SessionFilter,
        before: Option<(Timestamp, SessionId)>,
        limit: usize,
    ) -> Vec<String> {
        store
            .recent(filter, before, limit)
            .await
            .expect("listed")
            .into_iter()
            .map(|s| s.session.0)
            .collect()
    }

    async fn contact_keys(
        store: &SqliteStore,
        filter: &ContactFilter,
        before: Option<(Timestamp, String, String)>,
        limit: usize,
    ) -> Vec<String> {
        store
            .contacts(filter, before, limit)
            .await
            .expect("listed")
            .into_iter()
            .map(|c| format!("{}/{}", c.channel, c.subject))
            .collect()
    }

    /// Hazard 4: an activity write that fails fails the append, and the
    /// turn's events are not saved either.
    #[tokio::test]
    async fn a_failed_activity_write_saves_no_events() {
        let (_d, store) = tmp();
        store
            .conn
            .lock()
            .await
            .execute_batch(
                "CREATE TRIGGER refuse AFTER INSERT ON session_activity
                 BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .expect("a trigger");
        let s = sid("sales/web/u1");
        let mut events = EventLog::new(s.clone());
        events.append(1, Timestamp(1), user("hi"));
        assert!(store.append(&s, events.events()).await.is_err());
        assert_eq!(store.load(&s).await.expect("loaded"), vec![]);
        assert_eq!(store.activity(&s).await.expect("read"), None);
    }

    /// Hazard 4, the other way: a turn whose events fail to save leaves no
    /// activity, for the session or its customer.
    #[tokio::test]
    async fn a_failed_event_write_writes_no_activity() {
        let (_d, store) = tmp();
        let s = sid("sales/web/u1");
        let mut events = EventLog::new(s.clone());
        events.append(1, Timestamp(1), user("a"));
        events.append(1, Timestamp(2), reply("b"));
        let mut batch = events.events().to_vec();
        batch.push(batch[1].clone());
        assert!(store.append(&s, &batch).await.is_err());
        assert_eq!(store.activity(&s).await.expect("read"), None);
        assert_eq!(
            contact_keys(&store, &ContactFilter::default(), None, 10).await,
            Vec::<String>::new()
        );
    }

    /// S5: a customer's stored `bots` cell that does not read back does not
    /// fail their next turn's save, and that save puts the row right again.
    #[tokio::test]
    async fn an_unreadable_contact_bots_cell_does_not_fail_the_next_append() {
        let (_d, store) = tmp();
        chat(&store, &sid("sales/web/u1"), 100, "hi").await;
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE contact_activity SET bots = 'not json'
                 WHERE channel = 'web' AND subject = 'u1'",
                [],
            )
            .expect("corrupted");
        chat(&store, &sid("returns/web/u1"), 200, "hello").await;
        let contacts = store
            .contacts(&ContactFilter::default(), None, 10)
            .await
            .expect("listed");
        assert_eq!(
            contacts,
            [ContactActivity {
                channel: "web".into(),
                subject: "u1".into(),
                first_at: Timestamp(100),
                last_at: Timestamp(201),
                bots: vec!["returns".into(), "sales".into()],
                sessions: 2,
            }]
        );
    }

    /// S5: the customer's sessions, which `append` now reads for every
    /// turn, are found through the contact index.
    #[tokio::test]
    async fn append_reads_a_customer_s_sessions_through_the_contact_index() {
        let (_d, store) = tmp();
        let conn = store.conn.lock().await;
        let plan: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {CONTACT_SESSIONS}"))
            .expect("prepared")
            .query_map(["web", "u1"], |r| r.get::<_, String>(3))
            .expect("planned")
            .collect::<Result<_, _>>()
            .expect("read");
        assert_eq!(plan.len(), 1, "{plan:?}");
        assert!(
            plan[0].starts_with("SEARCH") && plan[0].contains("session_activity_contact"),
            "{plan:?}"
        );
    }

    /// S5's measurement, run by hand:
    /// `cargo test -p ns-memory-sqlite --release -- --ignored --nocapture measure`.
    /// One customer with 1000 sessions: a turn's append, which rebuilds
    /// the customer's row from all 1000.
    #[tokio::test]
    #[ignore = "a measurement, run by hand"]
    async fn measure_an_append_for_a_customer_with_1000_sessions() {
        let (_d, store) = tmp();
        for n in 0..1000u64 {
            chat(&store, &sid(&format!("bot{n}/web/u1")), n * 10, "hi").await;
        }
        let started = std::time::Instant::now();
        chat(&store, &sid("bot0/web/u1"), 20_000, "again").await;
        println!("append, 1000 sessions: {:?}", started.elapsed());
        let started = std::time::Instant::now();
        chat(&store, &sid("sales/web/u2"), 20_000, "hi").await;
        println!("append, 1 session: {:?}", started.elapsed());
    }

    /// Newest `last_at` first, a tie by session id descending, and each page
    /// starts after the key of the last row shown.
    #[tokio::test]
    async fn recent_pages_by_key_newest_first() {
        let (_d, store) = tmp();
        for (id, at) in [
            ("a/web/u1", 10),
            ("b/web/u1", 20),
            ("c/web/u1", 20),
            ("d/web/u1", 30),
            ("e/web/u1", 40),
        ] {
            chat(&store, &sid(id), at, "hi").await;
        }
        let all = SessionFilter::default();
        let mut pages = Vec::new();
        let mut before = None;
        loop {
            let page = store.recent(&all, before, 2).await.expect("listed");
            let Some(last) = page.last() else { break };
            before = Some((last.last_at, last.session.clone()));
            pages.push(page.iter().map(|s| s.session.0.clone()).collect::<Vec<_>>());
        }
        assert_eq!(
            pages,
            [
                vec!["e/web/u1", "d/web/u1"],
                vec!["c/web/u1", "b/web/u1"],
                vec!["a/web/u1"],
            ]
        );
    }

    /// Each filter alone and together: bot, channel, customer and "active
    /// since".
    #[tokio::test]
    async fn recent_filters_by_bot_channel_customer_and_since() {
        let (_d, store) = tmp();
        for (id, at) in [
            ("sales/web/u1", 100),
            ("sales/whatsapp/420", 200),
            ("returns/web/u1", 300),
            ("returns/telegram/9", 400),
        ] {
            chat(&store, &sid(id), at, "hi").await;
        }
        let web_u1 = Some(("web".to_string(), "u1".to_string()));
        let cases = [
            (
                SessionFilter {
                    bot: Some("sales".into()),
                    ..Default::default()
                },
                vec!["sales/whatsapp/420", "sales/web/u1"],
            ),
            (
                SessionFilter {
                    bot: Some("sales".into()),
                    channel: Some("web".into()),
                    ..Default::default()
                },
                vec!["sales/web/u1"],
            ),
            (
                SessionFilter {
                    channel: Some("web".into()),
                    ..Default::default()
                },
                vec!["returns/web/u1", "sales/web/u1"],
            ),
            (
                SessionFilter {
                    contact: web_u1.clone(),
                    ..Default::default()
                },
                vec!["returns/web/u1", "sales/web/u1"],
            ),
            (
                SessionFilter {
                    contact: web_u1.clone(),
                    bot: Some("returns".into()),
                    ..Default::default()
                },
                vec!["returns/web/u1"],
            ),
            (
                SessionFilter {
                    contact: web_u1,
                    channel: Some("whatsapp".into()),
                    ..Default::default()
                },
                vec![],
            ),
            (
                SessionFilter {
                    since: Some(Timestamp(250)),
                    ..Default::default()
                },
                vec!["returns/telegram/9", "returns/web/u1"],
            ),
            (
                SessionFilter {
                    bot: Some("sales".into()),
                    since: Some(Timestamp(150)),
                    ..Default::default()
                },
                vec!["sales/whatsapp/420"],
            ),
        ];
        for (filter, want) in cases {
            assert_eq!(
                recent_ids(&store, &filter, None, 10).await,
                want,
                "{filter:?}"
            );
        }
    }

    /// A transcript holds what the customer and the bot said and a failed
    /// reply, never a tool call; it pages back from the newest, each page
    /// oldest first.
    #[tokio::test]
    async fn the_transcript_pages_back_with_reader_events_only() {
        let (_d, store) = tmp();
        let s = sid("sales/web/u1");
        log(
            &store,
            &s,
            1,
            10,
            vec![
                user("order 1001?"),
                EventKind::ToolCalled {
                    action: "lookup".into(),
                    args: vec![],
                },
                EventKind::Said {
                    text: "checking".into(),
                },
                EventKind::ReplyFailed {
                    detail: "no draft".into(),
                },
                reply("it ships today"),
            ],
        )
        .await;
        chat(&store, &s, 20, "thanks").await;
        let text = |e: &Event| match &e.kind {
            EventKind::UserSaid { text }
            | EventKind::Said { text }
            | EventKind::Replied { text } => text.clone(),
            EventKind::ReplyFailed { detail } => format!("failed: {detail}"),
            other => panic!("not a reader event: {other:?}"),
        };
        let newest = store.transcript(&s, None, 3).await.expect("read");
        assert_eq!(
            newest.iter().map(text).collect::<Vec<_>>(),
            ["it ships today", "thanks", "re: thanks"]
        );
        let older = store
            .transcript(&s, Some(newest[0].id), 3)
            .await
            .expect("read");
        assert_eq!(
            older.iter().map(text).collect::<Vec<_>>(),
            ["order 1001?", "checking", "failed: no draft"]
        );
        let oldest = store
            .transcript(&s, Some(older[0].id), 3)
            .await
            .expect("read");
        assert_eq!(oldest, vec![]);
        assert_eq!(
            store
                .transcript(&sid("sales/web/u9"), None, 3)
                .await
                .expect("read"),
            vec![]
        );
    }

    /// A web conversation's session `{bot}/web/{sub}/{c}` is its customer's,
    /// and carries the registry's title and state; the default one has
    /// neither.
    #[tokio::test]
    async fn a_web_conversation_is_its_customer_s_with_title_and_state() {
        let (_d, store) = tmp();
        let owner = SessionId::web("sales", "u1");
        let Opened::New(record) = store
            .open(&owner, Some("Order 1001"), Timestamp(5), CAPS)
            .await
            .expect("opened")
        else {
            panic!("not opened");
        };
        let c1 = record.session.clone();
        chat(&store, &owner, 10, "hi").await;
        chat(&store, &c1, 20, "about my order").await;

        let line = store.activity(&c1).await.expect("read").expect("a line");
        assert_eq!(line.title.as_deref(), Some("Order 1001"));
        assert_eq!(line.state, Some(ConversationState::Open));
        assert_eq!(line.last_text, "re: about my order");
        let default = store.activity(&owner).await.expect("read").expect("a line");
        assert_eq!((default.title, default.state), (None, None));

        let conversation = record.conversation.expect("an id");
        assert!(store
            .close(&owner, &conversation, Timestamp(30))
            .await
            .expect("closed"));
        let customer = SessionFilter {
            contact: Some(("web".into(), "u1".into())),
            ..Default::default()
        };
        let listed = store.recent(&customer, None, 10).await.expect("listed");
        assert_eq!(
            listed
                .iter()
                .map(|s| (s.session.0.as_str(), s.state))
                .collect::<Vec<_>>(),
            [
                ("sales/web/u1/c1", Some(ConversationState::Closed)),
                ("sales/web/u1", None)
            ]
        );
        let contacts = store
            .contacts(&ContactFilter::default(), None, 10)
            .await
            .expect("listed");
        assert_eq!(contacts.len(), 1);
        assert_eq!(contacts[0].sessions, 2);
    }

    /// A customer is one `(channel, subject)` over every bot and
    /// conversation; a shared client, the terminal, the test chat and an odd
    /// id are sessions but no customer, and an odd id is kept with empty
    /// parts.
    #[tokio::test]
    async fn contacts_gather_a_customer_over_bots_and_conversations() {
        let (_d, store) = tmp();
        for (id, at) in [
            ("sales/web/u1", 100),
            ("sales/web/u1/c1", 300),
            ("returns/web/u1", 200),
            ("sales/whatsapp/420", 150),
            ("local/shared/a", 500),
            ("local/cli/cli", 510),
            ("sales/try/chat-1", 520),
            ("fx-seed-a", 530),
        ] {
            chat(&store, &sid(id), at, "hi").await;
        }
        chat(&store, &sid("sales/web/u1"), 400, "again").await;
        let contacts = store
            .contacts(&ContactFilter::default(), None, 10)
            .await
            .expect("listed");
        assert_eq!(
            contacts,
            [
                ContactActivity {
                    channel: "web".into(),
                    subject: "u1".into(),
                    first_at: Timestamp(100),
                    last_at: Timestamp(401),
                    bots: vec!["returns".into(), "sales".into()],
                    sessions: 3,
                },
                ContactActivity {
                    channel: "whatsapp".into(),
                    subject: "420".into(),
                    first_at: Timestamp(150),
                    last_at: Timestamp(151),
                    bots: vec!["sales".into()],
                    sessions: 1,
                },
            ]
        );
        let line = store
            .activity(&sid("sales/web/u1"))
            .await
            .expect("read")
            .expect("a line");
        assert_eq!(
            (
                line.first_at,
                line.last_at,
                line.turns,
                line.last_text.as_str()
            ),
            (Timestamp(100), Timestamp(401), 2, "re: again")
        );
        let odd = SessionFilter {
            bot: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(recent_ids(&store, &odd, None, 10).await, ["fx-seed-a"]);
    }

    /// Customers page by `(last_at, channel, subject)`, and filter by
    /// channel, subject prefix and "active since", a channel's list also
    /// after the last row of another channel.
    #[tokio::test]
    async fn contacts_page_and_filter_by_channel_prefix_and_since() {
        let (_d, store) = tmp();
        for (id, at) in [
            ("sales/web/u1", 100),
            ("sales/web/u2", 200),
            ("sales/whatsapp/420", 200),
            ("sales/telegram/9", 300),
            ("sales/web/u20", 400),
        ] {
            chat(&store, &sid(id), at, "hi").await;
        }
        let all = ContactFilter::default();
        let first = store.contacts(&all, None, 2).await.expect("listed");
        let key = |c: &ContactActivity| Some((c.last_at, c.channel.clone(), c.subject.clone()));
        assert_eq!(
            contact_keys(&store, &all, None, 2).await,
            ["web/u20", "telegram/9"]
        );
        let second = store
            .contacts(&all, key(&first[1]), 2)
            .await
            .expect("listed");
        assert_eq!(
            contact_keys(&store, &all, key(&first[1]), 2).await,
            ["whatsapp/420", "web/u2"]
        );
        assert_eq!(
            contact_keys(&store, &all, key(&second[1]), 2).await,
            ["web/u1"]
        );

        let web = ContactFilter {
            channel: Some("web".into()),
            ..Default::default()
        };
        let page = store.contacts(&web, None, 2).await.expect("listed");
        assert_eq!(
            contact_keys(&store, &web, None, 2).await,
            ["web/u20", "web/u2"]
        );
        assert_eq!(
            contact_keys(&store, &web, key(&page[1]), 2).await,
            ["web/u1"]
        );
        // After the last row of a list of every channel: whatsapp sorts after
        // web, so web's rows at the same time come after it.
        assert_eq!(
            contact_keys(&store, &web, key(&second[0]), 5).await,
            ["web/u2", "web/u1"]
        );

        let u2 = ContactFilter {
            channel: Some("web".into()),
            subject_prefix: Some("u2".into()),
            ..Default::default()
        };
        assert_eq!(
            contact_keys(&store, &u2, None, 5).await,
            ["web/u20", "web/u2"]
        );
        let digits = ContactFilter {
            subject_prefix: Some("42".into()),
            ..Default::default()
        };
        assert_eq!(
            contact_keys(&store, &digits, None, 5).await,
            ["whatsapp/420"]
        );
        let wildcard = ContactFilter {
            subject_prefix: Some("u_".into()),
            ..Default::default()
        };
        assert_eq!(
            contact_keys(&store, &wildcard, None, 5).await,
            Vec::<String>::new()
        );
        let active = ContactFilter {
            since: Some(Timestamp(250)),
            ..Default::default()
        };
        assert_eq!(
            contact_keys(&store, &active, None, 5).await,
            ["web/u20", "telegram/9"]
        );
    }

    /// Everything the page reads, plus the inbox and the registry as raw
    /// rows, to compare a store before and after a fill.
    async fn snapshot(
        store: &SqliteStore,
    ) -> (
        Vec<SessionActivity>,
        Vec<ContactActivity>,
        Vec<(i64, String)>,
        Vec<(String, String, String)>,
    ) {
        let sessions = store
            .recent(&SessionFilter::default(), None, 100)
            .await
            .expect("listed");
        let contacts = store
            .contacts(&ContactFilter::default(), None, 100)
            .await
            .expect("listed");
        let conn = store.conn.lock().await;
        let inbox = conn
            .prepare("SELECT id, state FROM inbox ORDER BY id")
            .expect("prepared")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("read")
            .collect::<Result<_, _>>()
            .expect("rows");
        let registry = conn
            .prepare(
                "SELECT owner, conversation, state FROM conversations ORDER BY owner, conversation",
            )
            .expect("prepared")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("read")
            .collect::<Result<_, _>>()
            .expect("rows");
        (sessions, contacts, inbox, registry)
    }

    /// A store with events, inbox rows and conversations, as written by the
    /// append path.
    async fn busy_store(path: &std::path::Path) {
        let store = SqliteStore::open(path).expect("a store");
        let owner = SessionId::web("sales", "u1");
        store
            .open(&owner, Some("Order 1001"), Timestamp(1), CAPS)
            .await
            .expect("opened");
        // One turn written in two batches, then a whole log sent again.
        let s = sid("sales/web/u1/c1");
        log(&store, &s, 1, 10, vec![user("hi")]).await;
        log(&store, &s, 1, 11, vec![reply("hello")]).await;
        chat(&store, &s, 20, "order 1001").await;
        let all = store.load(&s).await.expect("loaded");
        store.append(&s, &all).await.expect("appended again");
        for (id, at) in [
            ("sales/web/u1", 30),
            ("returns/web/u1", 40),
            ("sales/whatsapp/420", 50),
            ("local/shared/a", 60),
            ("fx-seed-a", 70),
        ] {
            chat(&store, &sid(id), at, "hi").await;
        }
        let row = InboxMessage {
            bot: "sales".into(),
            message_id: "w1".into(),
            from: InboxFrom::Platform {
                platform: "whatsapp".into(),
                customer: "420".into(),
                phone: None,
                business: "111".into(),
            },
            text: "hi".into(),
            answer: None,
            at: 1,
        };
        let session_row = InboxMessage {
            message_id: "s1".into(),
            from: InboxFrom::Session {
                via: Via::Web,
                session: owner.clone(),
            },
            ..row.clone()
        };
        assert_eq!(
            store
                .receive(&[row, session_row], Timestamp(80))
                .await
                .expect("stored"),
            2
        );
    }

    async fn drop_activity(store: &SqliteStore) {
        store
            .conn
            .lock()
            .await
            .execute_batch(
                "DROP TABLE session_activity; DROP TABLE contact_activity;
                 DROP TABLE activity_mark;",
            )
            .expect("dropped");
    }

    /// The one-time fill: a store from before the activity tables, holding
    /// events, inbox rows and conversations, opens with the same lines the
    /// append path keeps, its inbox and registry untouched; opening it again
    /// changes nothing.
    #[tokio::test]
    async fn the_fill_on_open_gives_what_append_keeps_and_runs_once() {
        let dir = tempfile::tempdir().expect("a dir");
        let path = dir.path().join("t.sqlite");
        busy_store(&path).await;
        let kept = snapshot(&SqliteStore::open(&path).expect("a store")).await;
        assert_eq!(kept.0.len(), 6);
        assert_eq!(kept.1.len(), 2);
        assert_eq!(kept.2.len(), 2);
        assert_eq!(kept.3.len(), 1);
        drop_activity(&SqliteStore::open(&path).expect("a store")).await;

        let filled = SqliteStore::open(&path).expect("filled");
        assert_eq!(snapshot(&filled).await, kept);
        drop(filled);
        let again = SqliteStore::open(&path).expect("opened again");
        assert_eq!(snapshot(&again).await, kept);
        let mark: i64 = again
            .conn
            .lock()
            .await
            .query_row(MARK, [], |r| r.get(0))
            .expect("a mark");
        let end: i64 = again
            .conn
            .lock()
            .await
            .query_row(END, [], |r| r.get(0))
            .expect("an end");
        assert_eq!(mark, end);
    }

    /// Events an older build appended to the same file, which keeps no
    /// activity, are caught up by the next append and by the next open.
    #[tokio::test]
    async fn events_an_older_build_appended_are_caught_up() {
        let dir = tempfile::tempdir().expect("a dir");
        let path = dir.path().join("t.sqlite");
        let store = SqliteStore::open(&path).expect("a store");
        chat(&store, &sid("sales/web/u1"), 10, "hi").await;
        // What an older build writes: the events, nothing else.
        let older = sid("returns/web/u1");
        let mut events = EventLog::new(older.clone());
        events.append(1, Timestamp(20), user("from before"));
        {
            let conn = store.conn.lock().await;
            for e in events.events() {
                conn.execute(
                    "INSERT INTO events (session_id, id, parent, prev_hash, turn, at, kind_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    rusqlite::params![
                        older.0,
                        e.id.0,
                        e.parent.map(|p| p.0),
                        crate::hex(&e.prev_hash),
                        e.turn,
                        e.at.0,
                        serde_json::to_string(&e.kind).expect("json")
                    ],
                )
                .expect("inserted");
            }
        }
        assert_eq!(store.activity(&older).await.expect("read"), None);
        chat(&store, &sid("sales/whatsapp/420"), 30, "hi").await;
        let line = store
            .activity(&older)
            .await
            .expect("read")
            .expect("caught up");
        assert_eq!(
            (line.last_at, line.last_text.as_str()),
            (Timestamp(20), "from before")
        );
        let web = store
            .contacts(
                &ContactFilter {
                    channel: Some("web".into()),
                    ..Default::default()
                },
                None,
                5,
            )
            .await
            .expect("listed");
        assert_eq!(web[0].bots, ["returns", "sales"]);
        let kept = snapshot(&store).await;
        drop(store);
        assert_eq!(
            snapshot(&SqliteStore::open(&path).expect("reopened")).await,
            kept
        );
    }

    /// The badges and the home's counts read the inbox: a platform row is
    /// its session `{bot}/{platform}/{customer}`'s, a session row its
    /// session's; another bot's row is not counted.
    #[tokio::test]
    async fn open_messages_and_overview_count_the_inbox() {
        let (_d, store) = tmp();
        chat(&store, &sid("sales/web/u1"), 100, "hi").await;
        chat(&store, &sid("sales/whatsapp/420"), 200, "hi").await;
        chat(&store, &sid("returns/web/u1"), 300, "hi").await;
        let platform = |bot: &str, platform: &str, id: &str| InboxMessage {
            bot: bot.into(),
            message_id: id.into(),
            from: InboxFrom::Platform {
                platform: platform.into(),
                customer: "420".into(),
                phone: None,
                business: "111".into(),
            },
            text: "hi".into(),
            answer: None,
            at: 1,
        };
        let session = |id: &str| InboxMessage {
            message_id: id.into(),
            from: InboxFrom::Session {
                via: Via::Web,
                session: sid("sales/web/u1"),
            },
            ..platform("sales", "x", id)
        };
        let batch = [
            session("s-wait"),
            session("s-run"),
            session("s-unseen"),
            platform("sales", "whatsapp", "w-wait"),
            platform("sales", "whatsapp", "w-old"),
            platform("sales", "whatsapp", "w-unseen"),
            platform("returns", "whatsapp", "r-wait"),
            platform("sales", "telegram", "t-wait"),
        ];
        assert_eq!(
            store.receive(&batch, Timestamp(1)).await.expect("stored"),
            8
        );
        {
            let conn = store.conn.lock().await;
            for (id, state, why, turn) in [
                ("s-run", "queued", None, None),
                ("s-unseen", "gave_up", Some("reply_not_delivered"), Some(1)),
                ("w-old", "gave_up", Some("too_old"), None),
                ("w-unseen", "gave_up", Some("reply_not_delivered"), Some(1)),
            ] {
                conn.execute(
                    "UPDATE inbox SET state = ?2, why = ?3, turn_event = ?4 WHERE message_id = ?1",
                    rusqlite::params![id, state, why, turn],
                )
                .expect("marked");
            }
        }
        let open = store
            .open_messages(&[
                sid("sales/web/u1"),
                sid("sales/whatsapp/420"),
                sid("sales/web/u2"),
                sid("fx-seed-a"),
            ])
            .await
            .expect("read");
        assert_eq!(
            open,
            [
                OpenMessages {
                    session: sid("sales/web/u1"),
                    waiting: 1,
                    answering: 1,
                    not_answered: 0,
                },
                OpenMessages {
                    session: sid("sales/whatsapp/420"),
                    waiting: 1,
                    answering: 0,
                    not_answered: 2,
                },
            ]
        );
        let home = store
            .overview(
                &["sales".into(), "returns".into(), "nobody".into()],
                Timestamp(150),
            )
            .await
            .expect("read");
        let counts: Vec<_> = home
            .iter()
            .map(|b| (b.bot.as_str(), b.active, b.waiting))
            .collect();
        assert_eq!(
            counts,
            [("sales", 1, 3), ("returns", 1, 1), ("nobody", 0, 0)]
        );
    }

    /// Every page read, every per-session read `append` adds, and the fill's
    /// read of a session's last line go through a key or an index range in
    /// key order: each plan line is a `SEARCH`, and none sorts in a
    /// temporary tree.
    #[tokio::test]
    async fn every_page_read_searches_an_index() {
        let (_d, store) = tmp();
        let conn = store.conn.lock().await;
        for (name, sql) in [
            ("recent: all", SessionsBy::All.sql()),
            ("recent: a bot", SessionsBy::Bot.sql()),
            ("recent: a channel", SessionsBy::Channel.sql()),
            ("recent: a customer", SessionsBy::Contact.sql()),
            ("activity", one_session_sql()),
            ("transcript", TRANSCRIPT.into()),
            ("contacts: all", contacts_all_sql()),
            ("contacts: a channel", contacts_of_channel_sql()),
            ("open messages", OPEN_MESSAGES.into()),
            ("overview: active", ACTIVE.into()),
            ("overview: waiting", WAITING.into()),
            ("append: the mark", MARK.into()),
            ("append: the last turn", TURN_OF.into()),
            ("append: the session known", SESSION_KNOWN.into()),
            ("append: the customer", CONTACT_ROW.into()),
            ("fill: the last line", LAST_LINE.into()),
        ] {
            let mut stmt = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .expect("prepared");
            let nulls = vec![rusqlite::types::Null; stmt.parameter_count()];
            let plan: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))
                .expect("planned")
                .collect::<Result<_, _>>()
                .expect("read");
            println!("{name}: {plan:?}");
            assert!(!plan.is_empty(), "{name}");
            for line in &plan {
                assert!(line.starts_with("SEARCH"), "{name}: {plan:?}");
            }
        }
    }

    /// Hazard 5's measurements, run by hand:
    /// `cargo test -p ns-memory-sqlite --release -- --ignored --nocapture measure`.
    /// 100 000 sessions of one turn each (200 000 events): the one-time fill
    /// at open, a turn's append, and a page read.
    #[tokio::test]
    #[ignore = "a measurement, run by hand"]
    async fn measure_the_fill_and_a_page_read_on_100_000_sessions() {
        let dir = tempfile::tempdir().expect("a dir");
        let path = dir.path().join("t.sqlite");
        {
            let store = SqliteStore::open(&path).expect("a store");
            let mut conn = store.conn.lock().await;
            let tx = conn.transaction().expect("a transaction");
            for n in 0..100_000u64 {
                let session = sid(&format!("bot{}/web/u{n}", n % 3));
                let mut events = EventLog::new(session.clone());
                events.append(1, Timestamp(n * 10), user("hello there"));
                events.append(1, Timestamp(n * 10 + 1), reply("hi, how can I help?"));
                for e in events.events() {
                    tx.execute(
                        "INSERT INTO events (session_id, id, parent, prev_hash, turn, at, kind_json)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        rusqlite::params![
                            session.0,
                            e.id.0,
                            e.parent.map(|p| p.0),
                            crate::hex(&e.prev_hash),
                            e.turn,
                            e.at.0,
                            serde_json::to_string(&e.kind).expect("json")
                        ],
                    )
                    .expect("inserted");
                }
            }
            tx.execute_batch(
                "DROP TABLE session_activity; DROP TABLE contact_activity;
                 DROP TABLE activity_mark;",
            )
            .expect("dropped");
            tx.commit().expect("committed");
        }
        let started = std::time::Instant::now();
        let store = SqliteStore::open(&path).expect("filled");
        println!("fill at open: {:?}", started.elapsed());
        let started = std::time::Instant::now();
        let reopened = SqliteStore::open(&path).expect("reopened");
        println!("open with nothing to fill: {:?}", started.elapsed());
        drop(reopened);

        let started = std::time::Instant::now();
        for n in 0..100u64 {
            chat(
                &store,
                &sid(&format!("bot1/web/u{n}")),
                2_000_000 + n,
                "again",
            )
            .await;
        }
        println!(
            "a turn (load + append), mean of 100: {:?}",
            started.elapsed() / 100
        );
        let started = std::time::Instant::now();
        let mut before = None;
        for _ in 0..10 {
            let page = store
                .recent(
                    &SessionFilter {
                        bot: Some("bot2".into()),
                        ..Default::default()
                    },
                    before,
                    100,
                )
                .await
                .expect("listed");
            before = page.last().map(|s| (s.last_at, s.session.clone()));
        }
        println!(
            "a page of 100 sessions of one bot, mean of 10: {:?}",
            started.elapsed() / 10
        );
        let started = std::time::Instant::now();
        let page = store
            .contacts(
                &ContactFilter {
                    subject_prefix: Some("u9999".into()),
                    ..Default::default()
                },
                None,
                100,
            )
            .await
            .expect("listed");
        println!(
            "customers by a prefix matching {}: {:?}",
            page.len(),
            started.elapsed()
        );
        let started = std::time::Instant::now();
        store
            .overview(&["bot0".into(), "bot1".into(), "bot2".into()], Timestamp(0))
            .await
            .expect("read");
        println!(
            "the home's counts over every session: {:?}",
            started.elapsed()
        );
    }
}
