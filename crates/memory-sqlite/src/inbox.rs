//! WhatsApp plan D4: the inbox, where a platform's messages wait from the
//! moment they arrive until their reply is sent.
//!
//! The webhook stores a delivery here before it answers (`receive`), one pump
//! per bot takes the waiting rows (`waiting`, `claim`), and a row is done once
//! its reply reaches the platform (`replied`, `settle`).
//!
//! A session's messages (a chat window, `POST /v1/messages`, TCP; one-process
//! plan D2) are kept the same way, as one conversation per session: under
//! the platform word `session`, with the session id as the customer and the
//! way in in `via`.
//!
//! **Handled or not is read from the conversation log**, never marked by the
//! engine. When a row is stored it records how far the event table had got
//! (`log_mark`, the highest rowid). Its turn is the first turn of the
//! conversation after that point, and after the turns of the conversation's
//! earlier rows, whose message is the row's text. Earlier rows are taken in
//! order, so two messages with the same text find two turns, and a turn that
//! failed leaves its row without one instead of moving the others along.

use async_trait::async_trait;
use nscore::{
    chat::Answer, Claim, EventKind, GaveUp, Inbox, InboxFrom, InboxMessage, InboxRow, InboxRowId,
    Outcome, Received, Sent, SessionCaps, SessionId, StoreError, Timestamp, Via, SESSION_PLATFORM,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use crate::{io_err, SqliteStore};

/// A message with no turn is run at most this many times in all.
const TRIES: u32 = 3;
/// A message with no turn is run only while it is younger than this, counted
/// from when the inbox took it. Not from the platform's own timestamp: a
/// delivery without one reads as 0, and would be too old at once.
const MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;

/// Where a row is. Stored as the word `as_str` gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    /// Stored, not yet handed to its bot.
    Waiting,
    /// Handed to its bot (`Claim::Run`), or its saved reply is being sent
    /// again (`Claim::Resend`).
    Queued,
    /// Its reply reached the platform.
    Done,
    /// Not run, and not run again. Kept for ever, with its reason.
    GaveUp,
}

impl State {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            State::Waiting => "waiting",
            State::Queued => "queued",
            State::Done => "done",
            State::GaveUp => "gave_up",
        }
    }

    fn parse(word: &str) -> Result<State, StoreError> {
        [State::Waiting, State::Queued, State::Done, State::GaveUp]
            .into_iter()
            .find(|s| s.as_str() == word)
            .ok_or_else(|| StoreError::Io(format!("inbox: unknown state {word:?}")))
    }
}

const CREATE: &str = "CREATE TABLE IF NOT EXISTS inbox (
         id         INTEGER PRIMARY KEY,
         platform   TEXT    NOT NULL,
         bot        TEXT    NOT NULL,
         message_id TEXT    NOT NULL,
         customer   TEXT    NOT NULL,
         business   TEXT    NOT NULL,
         text       TEXT    NOT NULL,
         at         INTEGER NOT NULL,
         received   INTEGER NOT NULL,
         log_mark   INTEGER NOT NULL,
         state      TEXT    NOT NULL,
         why        TEXT,
         tries      INTEGER NOT NULL DEFAULT 0,
         turn_event INTEGER,
         phone      TEXT,
         via        TEXT,
         answer     TEXT,
         UNIQUE (platform, message_id)
     );
     CREATE INDEX IF NOT EXISTS inbox_waiting ON inbox (platform, bot, state, id);
     CREATE INDEX IF NOT EXISTS inbox_conversation ON inbox (platform, bot, customer, id);";

/// Whether the inbox has the column named `?1`.
const HAS_COLUMN: &str = "SELECT COUNT(*) FROM pragma_table_info('inbox') WHERE name = ?1";
/// The columns added after the table's first version, each added when an
/// inbox from before lacks it: `phone` (WhatsApp plan W0c), and `via` and
/// `answer` (one-process plan D2). No row is rewritten: a row with no `via`
/// is a platform row, as every row before D2 is.
const ADDED: [(&str, &str); 3] = [
    ("phone", "ALTER TABLE inbox ADD COLUMN phone TEXT"),
    ("via", "ALTER TABLE inbox ADD COLUMN via TEXT"),
    ("answer", "ALTER TABLE inbox ADD COLUMN answer TEXT"),
];

/// How far the event table had got. `MAX(rowid)` reads the end of the table.
const LOG_MARK: &str = "SELECT COALESCE(MAX(rowid), 0) FROM events";

/// Only the unique key is a conflict to skip: anything else (a NOT NULL, a
/// trigger) fails the statement and with it the delivery's transaction.
const INSERT: &str = "INSERT INTO inbox
         (platform, bot, message_id, customer, business, text, at, received, log_mark, state, phone,
          via, answer)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
     ON CONFLICT (platform, message_id) DO NOTHING";

const WAITING: &str =
    "SELECT id, platform, bot, message_id, customer, business, text, at, received,
            phone, via, answer
     FROM inbox
     WHERE platform = ?1 AND bot = ?2 AND state = ?3 AND id > ?4
     ORDER BY id LIMIT ?5";

const ROW: &str = "SELECT id, platform, bot, message_id, customer, business, text, at, received,
            log_mark, state, why, tries, turn_event, phone, via, answer
     FROM inbox WHERE id = ?1";

/// The conversation's rows before one, newest first. Read until a row whose
/// turn is known.
const EARLIER: &str =
    "SELECT id, platform, bot, message_id, customer, business, text, at, received,
            log_mark, state, why, tries, turn_event, phone, via, answer
     FROM inbox
     WHERE platform = ?1 AND bot = ?2 AND customer = ?3 AND id < ?4
     ORDER BY id DESC";

/// The conversation's rows from one on, oldest first.
const FROM: &str = "SELECT id, platform, bot, message_id, customer, business, text, at, received,
            log_mark, state, why, tries, turn_event, phone, via, answer
     FROM inbox
     WHERE platform = ?1 AND bot = ?2 AND customer = ?3 AND id >= ?4
     ORDER BY id";

/// The oldest row of a conversation that ran and has no turn on record yet:
/// where `replied` starts looking.
const OLDEST_RUNNING: &str = "SELECT id FROM inbox
     WHERE platform = ?1 AND bot = ?2 AND customer = ?3 AND state = ?4 AND turn_event IS NULL
     ORDER BY id LIMIT 1";

/// The events a turn is recognised by, after a point in one session, through
/// the primary key.
const TURNS: &str = "SELECT rowid, id, turn, kind_json FROM events
     WHERE session_id = ?1 AND id > ?2 AND rowid > ?3
       AND json_extract(kind_json, '$.type') IN ('UserSaid', 'Answered', 'Replied')
     ORDER BY id";

/// Where one event sits in the whole table: its rowid, comparable with a
/// row's `log_mark`.
const EVENT_ROWID: &str = "SELECT rowid FROM events WHERE session_id = ?1 AND id = ?2";

const MARK: &str =
    "UPDATE inbox SET state = ?2, why = ?3, tries = ?4, turn_event = ?5 WHERE id = ?1";

const TRIM: &str = "DELETE FROM inbox WHERE state = ?1 AND received < ?2";

/// Session rows given up with their turn on record (`ReplyNotDelivered`,
/// `AlreadyActed`): the log holds what the person wrote (S11, Q22).
///
/// shortcut: one cut for these and for done rows, the caller's `done_before`,
/// because both are kept 7 days (`KEEP_DONE_MS` in channel-http, Q22); give
/// `trim` a second cut when the two ever differ.
const TRIM_SESSIONS: &str = "DELETE FROM inbox
     WHERE platform = ?1 AND state = ?2 AND turn_event IS NOT NULL AND received < ?3";

/// One stored message's state, for `outcome`, through the unique key.
const OUTCOME: &str = "SELECT state, why, turn_event, customer FROM inbox
     WHERE platform = ?1 AND message_id = ?2";

/// One stored message's row when its reply nobody saw, for `unseen_row`,
/// through the unique key.
const UNSEEN: &str = "SELECT id, customer, turn_event FROM inbox
     WHERE platform = ?1 AND message_id = ?2 AND state = ?3 AND why = ?4
       AND turn_event IS NOT NULL";

/// A conversation's rows whose reply nobody saw, oldest first.
const UNDELIVERED: &str = "SELECT id, turn_event FROM inbox
     WHERE platform = ?1 AND bot = ?2 AND customer = ?3 AND state = ?4 AND why = ?5
       AND turn_event IS NOT NULL
     ORDER BY id";

/// How many rows of a conversation are waiting or handed over.
const UNFINISHED: &str = "SELECT COUNT(*) FROM inbox
     WHERE platform = ?1 AND bot = ?2 AND customer = ?3 AND state IN (?4, ?5)";

/// How many rows of one web customer's sessions with a bot are waiting or
/// handed over: the owner `?3` itself and every `{owner}/…` (conversations
/// plan 3f, S6). One range of the conversation index, `/` (0x2F) to `0`
/// (0x30) past the owner, so `{owner}.x`, `{owner}-x` and `{owner}x` fall
/// outside it; the exact filter then keeps the owner and `{owner}/…` only.
/// No `LIKE`, so a `_` in the owner is never a wildcard.
const UNFINISHED_UNDER: &str = "SELECT COUNT(*) FROM inbox
     WHERE platform = ?1 AND bot = ?2 AND customer >= ?3 AND customer < ?3 || '0'
       AND (customer = ?3 OR substr(customer, length(?3) + 1, 1) = '/')
       AND state IN (?4, ?5)";

/// Whether a message is stored, through the unique key.
const STORED: &str = "SELECT EXISTS (SELECT 1 FROM inbox WHERE platform = ?1 AND message_id = ?2)";

/// The reply of the turn whose `UserSaid` is event `?2` of session `?1`.
const REPLY: &str = "SELECT kind_json FROM events
     WHERE session_id = ?1 AND id > ?2
       AND turn = (SELECT turn FROM events WHERE session_id = ?1 AND id = ?2)
       AND json_extract(kind_json, '$.type') = 'Replied'
     ORDER BY id LIMIT 1";

/// Why a row was given up.
const WHY: &str = "SELECT why FROM inbox WHERE id = ?1";

const REQUEUE: &str = "UPDATE inbox SET state = ?1 WHERE state = ?2";

const REQUEUE_FOR: &str = "UPDATE inbox SET state = ?1 WHERE state = ?2 AND bot = ?3";

const ANY: &str = "SELECT EXISTS (SELECT 1 FROM inbox)";

/// A message's columns: `(platform, customer, phone, business, via)`. A
/// session's message is kept under [`SESSION_PLATFORM`] with the session id
/// as its customer, so a session's rows are one conversation whichever way
/// they came in (M5).
fn columns_of(m: &InboxMessage) -> (&str, &str, Option<&str>, &str, Option<&'static str>) {
    match &m.from {
        InboxFrom::Platform {
            platform,
            customer,
            phone,
            business,
        } => (platform, customer, phone.as_deref(), business, None),
        InboxFrom::Session { via, session } => {
            (SESSION_PLATFORM, &session.0, None, "", Some(via_word(*via)))
        }
    }
}

/// The conversation a message is in: `(platform, customer)`.
fn conversation_of(m: &InboxMessage) -> (&str, &str) {
    let (platform, customer, ..) = columns_of(m);
    (platform, customer)
}

/// The stored word for a way in. Never renamed: rows are kept.
fn via_word(via: Via) -> &'static str {
    match via {
        Via::Web => "web",
        Via::Http => "http",
        Via::Tcp => "tcp",
    }
}

fn parse_via(word: &str) -> Option<Via> {
    [Via::Web, Via::Http, Via::Tcp]
        .into_iter()
        .find(|v| via_word(*v) == word)
}

/// A column that holds something no version wrote.
fn bad_column(at: usize, why: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        at,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::other(why)),
    )
}

/// A message as read back from the columns `id, platform, bot, message_id,
/// customer, business, text, at` that every reader selects first, with
/// `phone, via, answer` from column `phone` on. A row with a `via` is a
/// session's; one without is a platform's, as every row before D2 is.
fn read_message(r: &rusqlite::Row<'_>, phone: usize) -> rusqlite::Result<InboxMessage> {
    let via: Option<String> = r.get(phone + 1)?;
    let from = match via {
        None => InboxFrom::Platform {
            platform: r.get(1)?,
            customer: r.get(4)?,
            phone: r.get(phone)?,
            business: r.get(5)?,
        },
        Some(word) => InboxFrom::Session {
            via: parse_via(&word)
                .ok_or_else(|| bad_column(phone + 1, format!("inbox: unknown via {word:?}")))?,
            session: SessionId(r.get(4)?),
        },
    };
    let answer: Option<String> = r.get(phone + 2)?;
    let answer = answer
        .map(|json| serde_json::from_str::<Answer>(&json))
        .transpose()
        .map_err(|e| bad_column(phone + 2, format!("inbox: an unreadable answer: {e}")))?;
    Ok(InboxMessage {
        bot: r.get(2)?,
        message_id: r.get(3)?,
        from,
        text: r.get(6)?,
        answer,
        at: r.get(7)?,
    })
}

/// One row as stored.
#[derive(Debug, Clone)]
struct Stored {
    id: i64,
    message: InboxMessage,
    received: u64,
    log_mark: i64,
    state: State,
    tries: u32,
    /// The `UserSaid` event of the row's turn, once known.
    turn_event: Option<i64>,
}

impl Stored {
    fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<(Stored, String)> {
        let state: String = r.get(10)?;
        Ok((
            Stored {
                id: r.get(0)?,
                message: read_message(r, 14)?,
                received: r.get(8)?,
                log_mark: r.get(9)?,
                state: State::Waiting,
                tries: r.get(12)?,
                turn_event: r.get(13)?,
            },
            state,
        ))
    }

    /// The row with its state read back, or an error naming a word no
    /// version wrote.
    fn from_parts((mut row, state): (Stored, String)) -> Result<Stored, StoreError> {
        row.state = State::parse(&state)?;
        Ok(row)
    }

    fn mark(
        &self,
        conn: &Connection,
        state: State,
        why: Option<GaveUp>,
        tries: u32,
        turn_event: Option<i64>,
    ) -> Result<(), StoreError> {
        conn.execute(
            MARK,
            rusqlite::params![
                self.id,
                state.as_str(),
                why.map(GaveUp::as_str),
                tries,
                turn_event
            ],
        )
        .map_err(io_err)?;
        Ok(())
    }
}

fn row(conn: &Connection, id: i64) -> Result<Stored, StoreError> {
    let parts = conn
        .query_row(ROW, [id], Stored::read)
        .optional()
        .map_err(io_err)?
        .ok_or(StoreError::NotFound)?;
    Stored::from_parts(parts)
}

/// One of the events a turn is recognised by.
struct Seen {
    rowid: i64,
    id: i64,
    turn: u32,
    kind: EventKind,
}

/// A row's turn: its `UserSaid`, and the reply it ended with, if any.
#[derive(Debug, Clone, PartialEq)]
struct Turn {
    user_said: i64,
    reply: Option<String>,
}

/// What a turn's log says the customer sent.
#[derive(Debug, Clone, PartialEq)]
struct Said {
    /// The `UserSaid` text: for an accepted answer, the label the engine
    /// composed, not what was sent.
    text: String,
    /// The accepted answer of the turn (`Answered`), and the raw text when
    /// the customer typed an option's number instead of pressing it.
    answered: Option<(Answer, Option<String>)>,
}

impl Said {
    /// Whether this turn may be `m`'s. A row with an answer (a press or a
    /// form) is matched on the turn's `Answered.answer`, since the engine
    /// logged its own label as `UserSaid` (M6); a typed option number on the
    /// raw text kept in `Answered.typed`; anything else on `UserSaid`. A
    /// press or form turn is never a typed message's, even when its label is
    /// that message's text. An answer the engine did not accept is logged as
    /// sent, with no `Answered`, so its row is matched on its text.
    fn is_of(&self, m: &InboxMessage) -> bool {
        match (&self.answered, &m.answer) {
            (Some((answer, _)), Some(mine)) => answer == mine,
            (Some((_, Some(typed))), None) => typed == &m.text,
            (Some((_, None)), None) => false,
            (None, _) => self.text == m.text,
        }
    }
}

/// The turn whose `UserSaid` is `events[at]`: what the customer sent, and
/// its reply.
fn turn_at(events: &[Seen], at: usize) -> Option<(Said, Turn)> {
    let said = &events[at];
    let EventKind::UserSaid { text } = &said.kind else {
        return None;
    };
    let rest = || events[at + 1..].iter().filter(|e| e.turn == said.turn);
    let answered = rest().find_map(|e| match &e.kind {
        EventKind::Answered { answer, typed } => Some((answer.clone(), typed.clone())),
        _ => None,
    });
    let reply = rest().find_map(|e| match &e.kind {
        EventKind::Replied { text } => Some(text.clone()),
        _ => None,
    });
    Some((
        Said {
            text: text.clone(),
            answered,
        },
        Turn {
            user_said: said.id,
            reply,
        },
    ))
}

/// The first turn after `floor` (an event id) and `mark` (a rowid) that is
/// `m`'s.
fn find(events: &[Seen], floor: i64, mark: i64, m: &InboxMessage) -> Option<Turn> {
    (0..events.len())
        .filter(|&i| events[i].id > floor && events[i].rowid > mark)
        .filter_map(|i| turn_at(events, i))
        .find(|(said, _)| said.is_of(m))
        .map(|(_, turn)| turn)
}

/// Whether one turn could be either message's: the same answer when both
/// are answers, else the same text (an answer not accepted is logged as its
/// text).
fn may_share_a_turn(a: &InboxMessage, b: &InboxMessage) -> bool {
    match (&a.answer, &b.answer) {
        (Some(x), Some(y)) => x == y,
        _ => a.text == b.text,
    }
}

/// The turn on record for a row whose `turn_event` is known.
fn known(events: &[Seen], user_said: i64) -> Turn {
    events
        .iter()
        .position(|e| e.id == user_said)
        .and_then(|i| turn_at(events, i))
        .map(|(_, turn)| turn)
        .unwrap_or(Turn {
            user_said,
            reply: None,
        })
}

/// A conversation's rows, each with its turn, from the last row before
/// `first` whose turn is on record.
struct Walk {
    /// The last row before `first` whose turn is on record, if any.
    base: Option<Stored>,
    /// The events after that row's turn.
    events: Vec<Seen>,
    /// Each row from there on, with its turn and the floor its search
    /// started from.
    rows: Vec<(Stored, Option<Turn>, i64)>,
}

impl Walk {
    /// `first` and the rows before it back to a known turn; with `later`,
    /// every row of the conversation after `first` too.
    fn read(
        conn: &Connection,
        first: &Stored,
        session: &SessionId,
        later: bool,
    ) -> Result<Walk, StoreError> {
        let m = &first.message;
        let (platform, customer) = conversation_of(m);
        let mut base = 0i64;
        let mut base_row = None;
        let mut chain = Vec::new();
        {
            let mut stmt = conn.prepare_cached(EARLIER).map_err(io_err)?;
            let mut rows = stmt
                .query(rusqlite::params![platform, m.bot, customer, first.id])
                .map_err(io_err)?;
            while let Some(r) = rows.next().map_err(io_err)? {
                let earlier = Stored::from_parts(Stored::read(r).map_err(io_err)?)?;
                if let Some(t) = earlier.turn_event {
                    base = t;
                    base_row = Some(earlier);
                    break;
                }
                // Given up with no turn: nothing of it is in the log.
                if earlier.state != State::GaveUp {
                    chain.push(earlier);
                }
            }
        }
        chain.reverse();
        if later {
            let mut stmt = conn.prepare_cached(FROM).map_err(io_err)?;
            let rows = stmt
                .query_map(
                    rusqlite::params![platform, m.bot, customer, first.id],
                    Stored::read,
                )
                .map_err(io_err)?;
            for r in rows {
                chain.push(Stored::from_parts(r.map_err(io_err)?)?);
            }
        } else {
            chain.push(first.clone());
        }

        let mark = chain.iter().map(|r| r.log_mark).min().unwrap_or(0);
        let mut events = Vec::new();
        {
            let mut stmt = conn.prepare_cached(TURNS).map_err(io_err)?;
            let rows = stmt
                .query_map(rusqlite::params![session.0, base, mark], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, u32>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(io_err)?;
            for r in rows {
                let (rowid, id, turn, kind_json) = r.map_err(io_err)?;
                events.push(Seen {
                    rowid,
                    id,
                    turn,
                    kind: serde_json::from_str(&kind_json).map_err(io_err)?,
                });
            }
        }

        let mut floor = base;
        let mut walked = Vec::with_capacity(chain.len());
        for r in chain {
            let at = floor;
            let turn = match r.turn_event {
                Some(t) => Some(known(&events, t)),
                None if r.state == State::GaveUp => None,
                None => find(&events, floor, r.log_mark, &r.message),
            };
            if let Some(t) = &turn {
                floor = t.user_said;
            }
            walked.push((r, turn, at));
        }
        Ok(Walk {
            base: base_row,
            events,
            rows: walked,
        })
    }

    /// Whether the turn on record for the row before `this` may be
    /// `this`'s own: `this` was handed over before (in a life that has
    /// ended), it has the same text, and that turn was written after `this`
    /// was stored. The log cannot tell the two apart. Either the row before
    /// failed and `this` was answered, the reply marking the row before;
    /// or the row before was answered and serve stopped before `this` ran.
    /// Running `this` is safe only in the second case, so it is not run.
    fn may_hold_turn_of(
        &self,
        conn: &Connection,
        session: &SessionId,
        this: &Stored,
    ) -> Result<bool, StoreError> {
        let Some(base) = &self.base else {
            return Ok(false);
        };
        let Some(user_said) = base.turn_event else {
            return Ok(false);
        };
        if this.tries == 0 || !may_share_a_turn(&base.message, &this.message) {
            return Ok(false);
        }
        let rowid: Option<i64> = conn
            .query_row(EVENT_ROWID, rusqlite::params![session.0, user_said], |r| {
                r.get(0)
            })
            .optional()
            .map_err(io_err)?;
        Ok(rowid.is_some_and(|r| r > this.log_mark))
    }

    /// Whether a turn with a reply follows `floor` and `mark`: a later
    /// message of the conversation was answered.
    fn answered_after(&self, floor: i64, mark: i64) -> bool {
        (0..self.events.len())
            .filter(|&i| self.events[i].id > floor && self.events[i].rowid > mark)
            .filter_map(|i| turn_at(&self.events, i))
            .any(|(_, turn)| turn.reply.is_some())
    }
}

impl SqliteStore {
    /// Creates the inbox table and its indexes. Called from `open`.
    pub(crate) fn ensure_inbox(conn: &Connection) -> Result<(), StoreError> {
        conn.execute_batch(CREATE).map_err(io_err)?;
        for (column, add) in ADDED {
            let has: i64 = conn
                .query_row(HAS_COLUMN, [column], |r| r.get(0))
                .map_err(io_err)?;
            if has == 0 {
                conn.execute(add, []).map_err(io_err)?;
            }
        }
        Ok(())
    }

    /// Puts every row that was handed to a bot back to waiting: the process
    /// that handed them over is gone. **Only serve calls this, once at start
    /// and before its pumps run.** Not done on `open`, because `ns-app dump`
    /// and the other commands open the same file while serve runs, and
    /// would take serve's rows out from under it. Returns how many.
    pub async fn requeue_inbox(&self) -> Result<usize, StoreError> {
        let conn = self.conn.lock().await;
        conn.execute(REQUEUE, [State::Waiting.as_str(), State::Queued.as_str()])
            .map_err(io_err)
    }

    /// What [`requeue_inbox`](Self::requeue_inbox) does, for one bot's rows
    /// only, on every platform: the rows handed to `bot` and not finished go
    /// back to waiting, and another bot's rows are left as they are, so a
    /// row in flight for a running bot is not handed out twice. For a bot
    /// (re)added while serve runs, before its pumps start. Returns how many.
    pub async fn requeue_inbox_for(&self, bot: &str) -> Result<usize, StoreError> {
        let conn = self.conn.lock().await;
        conn.execute(
            REQUEUE_FOR,
            rusqlite::params![State::Waiting.as_str(), State::Queued.as_str(), bot],
        )
        .map_err(io_err)
    }

    /// Stores `(bot, message_id)` pairs of `platform` as done rows, so the
    /// messages the seen file remembers are not run again. Only while the
    /// inbox is empty: once it holds anything it knows more than the file.
    /// Returns how many were stored.
    pub async fn seed_inbox(
        &self,
        platform: &str,
        ids: &[(String, String)],
        now: Timestamp,
    ) -> Result<usize, StoreError> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(io_err)?;
        let any: bool = tx.query_row(ANY, [], |r| r.get(0)).map_err(io_err)?;
        if any {
            return Ok(0);
        }
        let mut stored = 0;
        for (bot, message_id) in ids {
            stored += tx
                .execute(
                    INSERT,
                    rusqlite::params![
                        platform,
                        bot,
                        message_id,
                        "",
                        "",
                        "",
                        0u64,
                        now.0,
                        0i64,
                        State::Done.as_str(),
                        None::<String>,
                        None::<String>,
                        None::<String>
                    ],
                )
                .map_err(io_err)?;
        }
        tx.commit().map_err(io_err)?;
        Ok(stored)
    }
}

#[async_trait]
impl Inbox for SqliteStore {
    async fn receive(&self, batch: &[InboxMessage], now: Timestamp) -> Result<usize, StoreError> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(io_err)?;
        let mark: i64 = tx.query_row(LOG_MARK, [], |r| r.get(0)).map_err(io_err)?;
        let mut stored = 0;
        for m in batch {
            let (platform, customer, phone, business, via) = columns_of(m);
            let answer = m
                .answer
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(io_err)?;
            stored += tx
                .execute(
                    INSERT,
                    rusqlite::params![
                        platform,
                        m.bot,
                        m.message_id,
                        customer,
                        business,
                        m.text,
                        m.at,
                        now.0,
                        mark,
                        State::Waiting.as_str(),
                        phone,
                        via,
                        answer
                    ],
                )
                .map_err(io_err)?;
        }
        tx.commit().map_err(io_err)?;
        Ok(stored)
    }

    async fn waiting(
        &self,
        platform: &str,
        bot: &str,
        after: Option<InboxRowId>,
        limit: usize,
    ) -> Result<Vec<InboxRow>, StoreError> {
        let conn = self.conn.lock().await;
        let mut stmt = conn.prepare_cached(WAITING).map_err(io_err)?;
        let rows = stmt
            .query_map(
                rusqlite::params![
                    platform,
                    bot,
                    State::Waiting.as_str(),
                    after.map_or(0, |a| a.0),
                    i64::try_from(limit).unwrap_or(i64::MAX)
                ],
                |r| {
                    Ok(InboxRow {
                        id: InboxRowId(r.get(0)?),
                        message: read_message(r, 9)?,
                        received: Timestamp(r.get(8)?),
                    })
                },
            )
            .map_err(io_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(io_err)
    }

    async fn claim(
        &self,
        row_id: InboxRowId,
        session: &SessionId,
        now: Timestamp,
    ) -> Result<Claim, StoreError> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(io_err)?;
        let this = row(&tx, row_id.0)?;
        if this.state != State::Waiting {
            return Err(StoreError::Io(format!(
                "inbox: row {} is {}, not waiting",
                this.id,
                this.state.as_str()
            )));
        }
        let walk = Walk::read(&tx, &this, session, false)?;
        let Some((_, turn, floor)) = walk.rows.last() else {
            return Err(StoreError::Io("inbox: a walk lost its own row".into()));
        };
        let claim = match turn {
            Some(Turn {
                user_said,
                reply: Some(text),
            }) => {
                this.mark(&tx, State::Queued, None, this.tries, Some(*user_said))?;
                Claim::Resend { text: text.clone() }
            }
            Some(Turn {
                user_said,
                reply: None,
            }) => {
                let why = GaveUp::AlreadyActed;
                this.mark(&tx, State::GaveUp, Some(why), this.tries, Some(*user_said))?;
                Claim::GaveUp(why)
            }
            None => {
                let why = if walk.answered_after(*floor, this.log_mark) {
                    Some(GaveUp::Overtaken)
                } else if walk.may_hold_turn_of(&tx, session, &this)? {
                    // Its turn may have run, tools included: the same
                    // reason as a turn on record with no reply.
                    Some(GaveUp::AlreadyActed)
                } else if now.0.saturating_sub(this.received) >= MAX_AGE_MS {
                    Some(GaveUp::TooOld)
                } else if this.tries >= TRIES {
                    Some(GaveUp::TooManyTries)
                } else {
                    None
                };
                match why {
                    Some(why) => {
                        this.mark(&tx, State::GaveUp, Some(why), this.tries, None)?;
                        Claim::GaveUp(why)
                    }
                    None => {
                        this.mark(&tx, State::Queued, None, this.tries + 1, None)?;
                        Claim::Run
                    }
                }
            }
        };
        tx.commit().map_err(io_err)?;
        Ok(claim)
    }

    async fn replied(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
        session: &SessionId,
        text: &str,
        sent: Sent,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(io_err)?;
        let oldest: Option<i64> = tx
            .query_row(
                OLDEST_RUNNING,
                rusqlite::params![platform, bot, customer, State::Queued.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(io_err)?;
        let Some(oldest) = oldest else {
            return Ok(());
        };
        let first = row(&tx, oldest)?;
        let walk = Walk::read(&tx, &first, session, true)?;
        // The oldest row that ran, has no turn on record, and whose turn in
        // the log ended with this reply. A row whose turn failed has no turn
        // and is passed over, so the mark lands on the message answered.
        let answered = walk.rows.iter().find(|(r, turn, _)| {
            r.state == State::Queued
                && r.turn_event.is_none()
                && turn.as_ref().and_then(|t| t.reply.as_deref()) == Some(text)
        });
        if let Some((r, Some(turn), _)) = answered {
            match sent {
                Sent::Delivered => r.mark(&tx, State::Done, None, r.tries, Some(turn.user_said))?,
                Sent::Abandoned => r.mark(
                    &tx,
                    State::GaveUp,
                    Some(GaveUp::ReplyNotDelivered),
                    r.tries,
                    Some(turn.user_said),
                )?,
            }
        }
        tx.commit().map_err(io_err)
    }

    async fn settle(&self, row_id: InboxRowId, sent: Sent) -> Result<(), StoreError> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(io_err)?;
        let this = row(&tx, row_id.0)?;
        if this.turn_event.is_some() && this.state == State::GaveUp {
            // A reply nobody saw (`undelivered`), sent now: done. Abandoned
            // again, it stays as it was.
            let why: Option<String> = tx.query_row(WHY, [this.id], |r| r.get(0)).map_err(io_err)?;
            if why.as_deref() == Some(GaveUp::ReplyNotDelivered.as_str()) {
                if sent == Sent::Delivered {
                    this.mark(&tx, State::Done, None, this.tries, this.turn_event)?;
                }
                return tx.commit().map_err(io_err);
            }
        }
        if this.state != State::Queued || this.turn_event.is_none() {
            return Err(StoreError::Io(format!(
                "inbox: row {} has no saved reply being sent",
                this.id
            )));
        }
        match sent {
            Sent::Delivered => this.mark(&tx, State::Done, None, this.tries, this.turn_event)?,
            Sent::Abandoned => this.mark(
                &tx,
                State::GaveUp,
                Some(GaveUp::ReplyNotDelivered),
                this.tries,
                this.turn_event,
            )?,
        }
        tx.commit().map_err(io_err)
    }

    async fn trim(&self, done_before: Timestamp) -> Result<usize, StoreError> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(io_err)?;
        let done = tx
            .execute(TRIM, rusqlite::params![State::Done.as_str(), done_before.0])
            .map_err(io_err)?;
        let sessions = tx
            .execute(
                TRIM_SESSIONS,
                rusqlite::params![SESSION_PLATFORM, State::GaveUp.as_str(), done_before.0],
            )
            .map_err(io_err)?;
        tx.commit().map_err(io_err)?;
        Ok(done + sessions)
    }

    async fn outcome(
        &self,
        platform: &str,
        message_id: &str,
    ) -> Result<Option<Outcome>, StoreError> {
        let conn = self.conn.lock().await;
        let found: Option<(String, Option<String>, Option<i64>, String)> = conn
            .query_row(OUTCOME, rusqlite::params![platform, message_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()
            .map_err(io_err)?;
        let Some((state, why, turn_event, customer)) = found else {
            return Ok(None);
        };
        // Only a session row names the log its reply is in.
        let session = (platform == SESSION_PLATFORM).then_some(SessionId(customer));
        let reply = match (&session, turn_event) {
            (Some(session), Some(user_said)) => reply_of(&conn, session, user_said)?,
            _ => None,
        };
        let outcome = match State::parse(&state)? {
            State::Waiting => Outcome::Waiting,
            State::Queued => Outcome::Running,
            State::Done => Outcome::Answered {
                text: reply.unwrap_or_default(),
            },
            State::GaveUp => {
                let why = why
                    .as_deref()
                    .and_then(GaveUp::parse)
                    .ok_or_else(|| StoreError::Io(format!("inbox: a reason {why:?} unknown")))?;
                match (why, reply) {
                    // Its turn replied and nobody saw it: a retry may.
                    (GaveUp::ReplyNotDelivered, Some(text)) => Outcome::Answered { text },
                    (why, _) => Outcome::GaveUp(why),
                }
            }
        };
        Ok(Some(outcome))
    }

    async fn unseen_row(
        &self,
        platform: &str,
        message_id: &str,
    ) -> Result<Option<InboxRowId>, StoreError> {
        // Only a session row names the log its reply is in.
        if platform != SESSION_PLATFORM {
            return Ok(None);
        }
        let conn = self.conn.lock().await;
        let found: Option<(i64, String, i64)> = conn
            .query_row(
                UNSEEN,
                rusqlite::params![
                    platform,
                    message_id,
                    State::GaveUp.as_str(),
                    GaveUp::ReplyNotDelivered.as_str()
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(io_err)?;
        let Some((id, customer, user_said)) = found else {
            return Ok(None);
        };
        // As `undelivered`: a reply the log no longer holds is not listed.
        Ok(reply_of(&conn, &SessionId(customer), user_said)?.map(|_| InboxRowId(id)))
    }

    async fn undelivered(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
    ) -> Result<Vec<(InboxRowId, String)>, StoreError> {
        if platform != SESSION_PLATFORM {
            return Ok(Vec::new());
        }
        let session = SessionId(customer.to_string());
        let conn = self.conn.lock().await;
        let rows: Vec<(i64, i64)> = {
            let mut stmt = conn.prepare_cached(UNDELIVERED).map_err(io_err)?;
            let rows = stmt
                .query_map(
                    rusqlite::params![
                        platform,
                        bot,
                        customer,
                        State::GaveUp.as_str(),
                        GaveUp::ReplyNotDelivered.as_str()
                    ],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(io_err)?;
            rows.collect::<Result<_, _>>().map_err(io_err)?
        };
        let mut replies = Vec::with_capacity(rows.len());
        for (id, user_said) in rows {
            // A reply the log no longer holds has nothing to send.
            if let Some(text) = reply_of(&conn, &session, user_said)? {
                replies.push((InboxRowId(id), text));
            }
        }
        Ok(replies)
    }

    async fn unfinished(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
    ) -> Result<usize, StoreError> {
        let conn = self.conn.lock().await;
        let n: i64 = conn
            .query_row(
                UNFINISHED,
                rusqlite::params![
                    platform,
                    bot,
                    customer,
                    State::Waiting.as_str(),
                    State::Queued.as_str()
                ],
                |r| r.get(0),
            )
            .map_err(io_err)?;
        usize::try_from(n).map_err(io_err)
    }

    async fn receive_capped(
        &self,
        message: &InboxMessage,
        now: Timestamp,
        caps: SessionCaps,
    ) -> Result<Received, StoreError> {
        let (platform, customer, phone, business, via) = columns_of(message);
        let owner = match &message.from {
            InboxFrom::Session { session, .. } => session.web_owner(),
            InboxFrom::Platform { .. } => None,
        };
        let answer = message
            .answer
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(io_err)?;
        let mut conn = self.conn.lock().await;
        // Immediate: the counts and the insert are one write, also against
        // another process holding the same file.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io_err)?;
        let stored: bool = tx
            .query_row(
                STORED,
                rusqlite::params![platform, message.message_id],
                |r| r.get(0),
            )
            .map_err(io_err)?;
        if stored {
            return Ok(Received::Duplicate);
        }
        let unfinished = [State::Waiting.as_str(), State::Queued.as_str()];
        let count = |sql: &str, of: &str| -> Result<usize, StoreError> {
            let n: i64 = tx
                .prepare_cached(sql)
                .map_err(io_err)?
                .query_row(
                    rusqlite::params![platform, message.bot, of, unfinished[0], unfinished[1]],
                    |r| r.get(0),
                )
                .map_err(io_err)?;
            usize::try_from(n).map_err(io_err)
        };
        if count(UNFINISHED, customer)? >= caps.session {
            return Ok(Received::SessionFull);
        }
        if let Some(owner) = owner {
            if count(UNFINISHED_UNDER, &owner.0)? >= caps.owner {
                return Ok(Received::OwnerFull);
            }
        }
        let mark: i64 = tx.query_row(LOG_MARK, [], |r| r.get(0)).map_err(io_err)?;
        tx.execute(
            INSERT,
            rusqlite::params![
                platform,
                message.bot,
                message.message_id,
                customer,
                business,
                message.text,
                message.at,
                now.0,
                mark,
                State::Waiting.as_str(),
                phone,
                via,
                answer
            ],
        )
        .map_err(io_err)?;
        tx.commit().map_err(io_err)?;
        Ok(Received::Stored)
    }
}

/// The reply of the turn whose `UserSaid` is event `user_said` of `session`,
/// if it ended with one.
fn reply_of(
    conn: &Connection,
    session: &SessionId,
    user_said: i64,
) -> Result<Option<String>, StoreError> {
    let json: Option<String> = conn
        .query_row(REPLY, rusqlite::params![session.0, user_said], |r| r.get(0))
        .optional()
        .map_err(io_err)?;
    let Some(json) = json else {
        return Ok(None);
    };
    match serde_json::from_str(&json).map_err(io_err)? {
        EventKind::Replied { text } => Ok(Some(text)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nscore::{EventLog, ToolOutcome, ToolOutput, Trust};

    const NOW: Timestamp = Timestamp(1_700_000_000_000);
    const DAY_MS: u64 = 24 * 60 * 60 * 1000;

    fn open(path: &std::path::Path) -> SqliteStore {
        SqliteStore::open(path).expect("a store")
    }

    fn msg(id: &str, text: &str) -> InboxMessage {
        InboxMessage {
            bot: "sales".into(),
            message_id: id.into(),
            from: InboxFrom::Platform {
                platform: "whatsapp".into(),
                customer: "420777123456".into(),
                phone: Some("420777123456".into()),
                business: "111".into(),
            },
            text: text.into(),
            answer: None,
            at: 1_700_000_000,
        }
    }

    /// A platform message's phone number, the field the message held before
    /// one-process plan D1.
    fn phone(m: &InboxMessage) -> Option<&String> {
        match &m.from {
            InboxFrom::Platform { phone, .. } => phone.as_ref(),
            InboxFrom::Session { .. } => panic!("a platform message, read back as a session's"),
        }
    }

    /// The customer's log, as the engine writes it: one turn at a time.
    struct Log {
        sid: SessionId,
        log: EventLog,
        turn: u32,
    }

    impl Log {
        fn new() -> Log {
            Log::of(SessionId("sales/whatsapp/420777123456".into()))
        }

        fn of(sid: SessionId) -> Log {
            Log {
                log: EventLog::new(sid.clone()),
                sid,
                turn: 0,
            }
        }

        async fn turn(&mut self, store: &SqliteStore, kinds: Vec<EventKind>) {
            self.turn += 1;
            for kind in kinds {
                self.log.append(self.turn, NOW, kind);
            }
            nscore::MemoryStore::append(store, &self.sid, self.log.events())
                .await
                .expect("appended");
        }

        async fn answered(&mut self, store: &SqliteStore, said: &str, reply: &str) {
            self.turn(
                store,
                vec![
                    EventKind::UserSaid { text: said.into() },
                    EventKind::Replied { text: reply.into() },
                ],
            )
            .await;
        }
    }

    async fn state(store: &SqliteStore, id: InboxRowId) -> (State, Option<GaveUp>) {
        let conn = store.conn.lock().await;
        let (state, why): (String, Option<String>) = conn
            .query_row("SELECT state, why FROM inbox WHERE id = ?1", [id.0], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .expect("a row");
        let why = why.map(|w| GaveUp::parse(&w).expect("a reason this version wrote"));
        (State::parse(&state).expect("a state"), why)
    }

    async fn ids(store: &SqliteStore) -> Vec<InboxRowId> {
        store
            .waiting("whatsapp", "sales", None, 100)
            .await
            .expect("read")
            .into_iter()
            .map(|r| r.id)
            .collect()
    }

    async fn replied(store: &SqliteStore, log: &Log, text: &str, sent: Sent) {
        store
            .replied("whatsapp", "sales", "420777123456", &log.sid, text, sent)
            .await
            .expect("recorded");
    }

    #[tokio::test]
    async fn a_message_is_stored_once() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        assert_eq!(store.receive(&[msg("m1", "hi")], NOW).await.unwrap(), 1);
        // Meta's retry, in a batch with a new message, and the same id twice in one batch.
        let again = [
            msg("m1", "hi, changed"),
            msg("m2", "there"),
            msg("m2", "there"),
        ];
        assert_eq!(store.receive(&again, NOW).await.unwrap(), 1);
        let rows = store.waiting("whatsapp", "sales", None, 10).await.unwrap();
        let texts: Vec<_> = rows.iter().map(|r| r.message.text.as_str()).collect();
        assert_eq!(texts, ["hi", "there"]);
        assert_eq!(rows[0].message, msg("m1", "hi"));
        assert_eq!(rows[0].received, NOW);
        // Read on from a row, and only this bot's.
        let after = store
            .waiting("whatsapp", "sales", Some(rows[0].id), 10)
            .await
            .unwrap();
        assert_eq!(after.len(), 1);
        assert!(store
            .waiting("whatsapp", "returns", None, 10)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn a_batch_is_stored_whole_or_not_at_all() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        store
            .conn
            .lock()
            .await
            .execute_batch(
                "CREATE TRIGGER boom BEFORE INSERT ON inbox WHEN NEW.text = 'boom'
                 BEGIN SELECT RAISE(ABORT, 'boom'); END;",
            )
            .unwrap();
        let batch = [msg("m1", "a"), msg("m2", "boom"), msg("m3", "c")];
        assert!(store.receive(&batch, NOW).await.is_err());
        assert!(ids(&store).await.is_empty());
    }

    #[tokio::test]
    async fn a_message_with_no_turn_is_run() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let log = Log::new();
        store.receive(&[msg("m1", "hi")], NOW).await.unwrap();
        let id = ids(&store).await[0];
        assert_eq!(store.claim(id, &log.sid, NOW).await.unwrap(), Claim::Run);
        assert_eq!(state(&store, id).await, (State::Queued, None));
        assert!(ids(&store).await.is_empty(), "handed over, so not waiting");
    }

    #[tokio::test]
    async fn a_message_whose_turn_replied_gets_its_saved_reply() {
        let dir = tempfile::tempdir().expect("a dir");
        let path = dir.path().join("t.sqlite");
        let mut log = Log::new();
        let id = {
            let store = open(&path);
            store.receive(&[msg("m1", "hi")], NOW).await.unwrap();
            let id = ids(&store).await[0];
            assert_eq!(store.claim(id, &log.sid, NOW).await.unwrap(), Claim::Run);
            // The turn ran and replied; serve stopped before Graph's answer was recorded.
            log.answered(&store, "hi", "hello").await;
            id
        };
        let store = open(&path);
        assert_eq!(store.requeue_inbox().await.unwrap(), 1);
        assert_eq!(
            store.claim(id, &log.sid, NOW).await.unwrap(),
            Claim::Resend {
                text: "hello".into()
            }
        );
        store.settle(id, Sent::Delivered).await.unwrap();
        assert_eq!(state(&store, id).await, (State::Done, None));
        assert!(store.claim(id, &log.sid, NOW).await.is_err(), "done");
    }

    #[tokio::test]
    async fn a_message_whose_turn_acted_without_a_reply_is_not_run_again() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::new();
        store
            .receive(&[msg("m1", "cancel my order")], NOW)
            .await
            .unwrap();
        let id = ids(&store).await[0];
        assert_eq!(store.claim(id, &log.sid, NOW).await.unwrap(), Claim::Run);
        log.turn(
            &store,
            vec![
                EventKind::UserSaid {
                    text: "cancel my order".into(),
                },
                EventKind::ToolCalled {
                    action: "cancel_order".into(),
                    args: vec![],
                },
                EventKind::ToolReturned {
                    call: nscore::EventId(2),
                    outcome: ToolOutcome::Ok {
                        output: ToolOutput {
                            summary: "cancelled".into(),
                            artifact: None,
                            trust: Trust::System,
                        },
                    },
                },
            ],
        )
        .await;
        store.requeue_inbox().await.unwrap();
        assert_eq!(
            store.claim(id, &log.sid, NOW).await.unwrap(),
            Claim::GaveUp(GaveUp::AlreadyActed)
        );
        assert_eq!(
            state(&store, id).await,
            (State::GaveUp, Some(GaveUp::AlreadyActed))
        );
        assert!(ids(&store).await.is_empty());
    }

    /// Row 1's turn failed and left nothing; row 2 was answered. The reply
    /// marks row 2, and row 1, with no turn while a later message was
    /// answered, is not run after a restart.
    #[tokio::test]
    async fn a_failed_turn_does_not_shift_the_marks() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::new();
        store
            .receive(&[msg("m1", "first"), msg("m2", "second")], NOW)
            .await
            .unwrap();
        let rows = ids(&store).await;
        for id in &rows {
            assert_eq!(store.claim(*id, &log.sid, NOW).await.unwrap(), Claim::Run);
        }
        log.answered(&store, "second", "to the second").await;
        replied(&store, &log, "to the second", Sent::Delivered).await;
        assert_eq!(state(&store, rows[0]).await, (State::Queued, None));
        assert_eq!(state(&store, rows[1]).await, (State::Done, None));

        store.requeue_inbox().await.unwrap();
        assert_eq!(
            store.claim(rows[0], &log.sid, NOW).await.unwrap(),
            Claim::GaveUp(GaveUp::Overtaken)
        );
    }

    /// Row 2 is stored before row 1's turn is written and claimed after it,
    /// with the same text: it still takes a turn of its own.
    #[tokio::test]
    async fn two_messages_with_the_same_text_take_two_turns() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::new();
        store.receive(&[msg("m1", "ok")], NOW).await.unwrap();
        let first = ids(&store).await[0];
        assert_eq!(store.claim(first, &log.sid, NOW).await.unwrap(), Claim::Run);
        store.receive(&[msg("m2", "ok")], NOW).await.unwrap();
        let second = ids(&store).await[0];
        log.answered(&store, "ok", "one").await;
        assert_eq!(
            store.claim(second, &log.sid, NOW).await.unwrap(),
            Claim::Run
        );
        log.answered(&store, "ok", "two").await;

        replied(&store, &log, "one", Sent::Delivered).await;
        assert_eq!(state(&store, first).await, (State::Done, None));
        assert_eq!(state(&store, second).await, (State::Queued, None));
        replied(&store, &log, "two", Sent::Delivered).await;
        assert_eq!(state(&store, second).await, (State::Done, None));
    }

    /// Row 1 "ok" and row 2 "ok" are both handed over, and one "ok" turn is
    /// written. The log cannot say whose it is: row 1 may have failed and
    /// row 2 been answered, or row 1 been answered and serve stopped before
    /// row 2 ran. The reply marks row 1. After a restart row 2 is not run,
    /// because in the first case that runs its turn, tools included, twice.
    /// The cost, chosen: in the second case row 2 is given up unanswered.
    /// It stays in the inbox.
    #[tokio::test]
    async fn a_message_whose_turn_may_be_on_an_earlier_row_with_its_text_is_not_run_again() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::new();
        store.receive(&[msg("m1", "ok")], NOW).await.unwrap();
        let first = ids(&store).await[0];
        assert_eq!(store.claim(first, &log.sid, NOW).await.unwrap(), Claim::Run);
        store.receive(&[msg("m2", "ok")], NOW).await.unwrap();
        let second = ids(&store).await[0];
        assert_eq!(
            store.claim(second, &log.sid, NOW).await.unwrap(),
            Claim::Run
        );
        log.answered(&store, "ok", "one").await;
        replied(&store, &log, "one", Sent::Delivered).await;
        assert_eq!(state(&store, first).await, (State::Done, None));

        store.requeue_inbox().await.unwrap();
        assert_eq!(
            store.claim(second, &log.sid, NOW).await.unwrap(),
            Claim::GaveUp(GaveUp::AlreadyActed)
        );
        assert_eq!(
            state(&store, second).await,
            (State::GaveUp, Some(GaveUp::AlreadyActed))
        );
    }

    /// The rule above is narrow: a message with the same text stored after
    /// the earlier turn was written cannot be that turn's, and is run after
    /// a restart.
    #[tokio::test]
    async fn the_same_text_sent_after_the_earlier_turn_is_run_after_a_restart() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::new();
        store.receive(&[msg("m1", "ok")], NOW).await.unwrap();
        let first = ids(&store).await[0];
        assert_eq!(store.claim(first, &log.sid, NOW).await.unwrap(), Claim::Run);
        log.answered(&store, "ok", "one").await;
        replied(&store, &log, "one", Sent::Delivered).await;
        store.receive(&[msg("m2", "ok")], NOW).await.unwrap();
        let second = ids(&store).await[0];
        assert_eq!(
            store.claim(second, &log.sid, NOW).await.unwrap(),
            Claim::Run
        );

        store.requeue_inbox().await.unwrap();
        assert_eq!(
            store.claim(second, &log.sid, NOW).await.unwrap(),
            Claim::Run
        );
    }

    /// Three runs, and the fourth claim gives the message up.
    #[tokio::test]
    async fn a_message_is_given_up_after_three_tries() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let log = Log::new();
        store.receive(&[msg("m1", "hi")], NOW).await.unwrap();
        let id = ids(&store).await[0];
        for _ in 0..3 {
            assert_eq!(store.claim(id, &log.sid, NOW).await.unwrap(), Claim::Run);
            store.requeue_inbox().await.unwrap();
        }
        assert_eq!(
            store.claim(id, &log.sid, NOW).await.unwrap(),
            Claim::GaveUp(GaveUp::TooManyTries)
        );
        assert_eq!(
            state(&store, id).await,
            (State::GaveUp, Some(GaveUp::TooManyTries))
        );
    }

    #[tokio::test]
    async fn a_message_older_than_a_day_is_not_run() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let log = Log::new();
        let mut young = msg("m1", "hi");
        if let InboxFrom::Platform { customer, .. } = &mut young.from {
            *customer = "420777000001".into();
        }
        store.receive(&[young, msg("m2", "hi")], NOW).await.unwrap();
        let rows = ids(&store).await;
        let almost = Timestamp(NOW.0 + DAY_MS - 1);
        let other = SessionId("sales/whatsapp/420777000001".into());
        assert_eq!(
            store.claim(rows[0], &other, almost).await.unwrap(),
            Claim::Run
        );
        assert_eq!(
            store
                .claim(rows[1], &log.sid, Timestamp(NOW.0 + DAY_MS))
                .await
                .unwrap(),
            Claim::GaveUp(GaveUp::TooOld)
        );
    }

    #[tokio::test]
    async fn done_rows_older_than_the_retry_window_are_trimmed_and_given_up_rows_are_kept() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::new();
        store
            .receive(&[msg("m1", "hi"), msg("m2", "late"), msg("m3", "new")], NOW)
            .await
            .unwrap();
        let rows = ids(&store).await;
        assert_eq!(
            store.claim(rows[0], &log.sid, NOW).await.unwrap(),
            Claim::Run
        );
        log.answered(&store, "hi", "hello").await;
        replied(&store, &log, "hello", Sent::Delivered).await;
        let later = Timestamp(NOW.0 + DAY_MS);
        assert_eq!(
            store.claim(rows[1], &log.sid, later).await.unwrap(),
            Claim::GaveUp(GaveUp::TooOld)
        );

        assert_eq!(store.trim(NOW).await.unwrap(), 0, "received at the cut");
        assert_eq!(store.trim(Timestamp(NOW.0 + 1)).await.unwrap(), 1);
        assert!(matches!(
            row(&*store.conn.lock().await, rows[0].0),
            Err(StoreError::NotFound)
        ));
        assert_eq!(
            state(&store, rows[1]).await,
            (State::GaveUp, Some(GaveUp::TooOld))
        );
        assert_eq!(state(&store, rows[2]).await, (State::Waiting, None));
    }

    /// `dump` and the other commands open the file while serve runs: that
    /// must not hand serve's rows out again. Only `requeue_inbox` does.
    #[tokio::test]
    async fn opening_the_store_again_leaves_handed_over_rows_alone() {
        let dir = tempfile::tempdir().expect("a dir");
        let path = dir.path().join("t.sqlite");
        let store = open(&path);
        let log = Log::new();
        store.receive(&[msg("m1", "hi")], NOW).await.unwrap();
        let id = ids(&store).await[0];
        store.claim(id, &log.sid, NOW).await.unwrap();
        let dump = open(&path);
        assert!(ids(&dump).await.is_empty());
        assert_eq!(state(&store, id).await, (State::Queued, None));
        assert_eq!(dump.requeue_inbox().await.unwrap(), 1);
        assert_eq!(ids(&store).await, [id]);
    }

    /// A row handed to `sales` and the same for `returns`, both in flight.
    async fn two_bots_in_flight(store: &SqliteStore) -> (InboxRowId, InboxRowId) {
        let returns = InboxMessage {
            bot: "returns".into(),
            ..msg("r1", "hi")
        };
        store
            .receive(&[msg("s1", "hi"), returns], NOW)
            .await
            .unwrap();
        let sales = ids(store).await[0];
        let other = store
            .waiting("whatsapp", "returns", None, 10)
            .await
            .unwrap()[0]
            .id;
        let sid = SessionId("returns/whatsapp/420777123456".into());
        store.claim(sales, &Log::new().sid, NOW).await.unwrap();
        store.claim(other, &sid, NOW).await.unwrap();
        (sales, other)
    }

    /// M2. A re-added bot's rows handed over before it was removed wait
    /// again, so its new pump reads them.
    #[tokio::test]
    async fn requeue_for_a_bot_puts_its_handed_over_row_back_to_waiting() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let (sales, _) = two_bots_in_flight(&store).await;
        assert_eq!(store.requeue_inbox_for("sales").await.unwrap(), 1);
        assert_eq!(state(&store, sales).await, (State::Waiting, None));
        assert_eq!(ids(&store).await, [sales]);
    }

    /// M2. Another bot's row in flight stays handed over: its pump has read
    /// past it and would never read it again.
    #[tokio::test]
    async fn requeue_for_a_bot_leaves_another_bot_s_handed_over_row_alone() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let (_, other) = two_bots_in_flight(&store).await;
        store.requeue_inbox_for("sales").await.unwrap();
        assert_eq!(state(&store, other).await, (State::Queued, None));
        assert!(store
            .waiting("whatsapp", "returns", None, 10)
            .await
            .unwrap()
            .is_empty());
    }

    /// A store file from before W0c has an inbox with no `phone` column.
    /// Opening it adds the column, and a row stored then reads back with no
    /// number.
    #[tokio::test]
    async fn an_inbox_from_before_gains_the_phone_column() {
        let dir = tempfile::tempdir().expect("a dir");
        let path = dir.path().join("t.sqlite");
        {
            let conn = rusqlite::Connection::open(&path).expect("a file");
            conn.execute_batch(
                "CREATE TABLE inbox (
                     id INTEGER PRIMARY KEY, platform TEXT NOT NULL, bot TEXT NOT NULL,
                     message_id TEXT NOT NULL, customer TEXT NOT NULL, business TEXT NOT NULL,
                     text TEXT NOT NULL, at INTEGER NOT NULL, received INTEGER NOT NULL,
                     log_mark INTEGER NOT NULL, state TEXT NOT NULL, why TEXT,
                     tries INTEGER NOT NULL DEFAULT 0, turn_event INTEGER,
                     UNIQUE (platform, message_id)
                 );
                 INSERT INTO inbox (platform, bot, message_id, customer, business, text, at,
                                    received, log_mark, state)
                 VALUES ('whatsapp', 'sales', 'm0', '420777123456', '111', 'old', 1, 1, 0,
                         'waiting');",
            )
            .expect("the old inbox");
        }
        let store = open(&path);
        let rows = store.waiting("whatsapp", "sales", None, 10).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(phone(&rows[0].message), None);
        store.receive(&[msg("m1", "new")], NOW).await.unwrap();
        let rows = store.waiting("whatsapp", "sales", None, 10).await.unwrap();
        assert_eq!(rows[1].message, msg("m1", "new"));
        drop(store);
        // Opening it again finds the column and adds nothing.
        let store = open(&path);
        assert_eq!(ids(&store).await.len(), 2);
    }

    #[tokio::test]
    async fn the_inbox_is_seeded_only_while_empty() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let seen = [
            ("sales".to_string(), "m1".to_string()),
            ("sales".to_string(), "m2".to_string()),
        ];
        assert_eq!(store.seed_inbox("whatsapp", &seen, NOW).await.unwrap(), 2);
        assert_eq!(store.seed_inbox("whatsapp", &seen, NOW).await.unwrap(), 0);
        // A seeded id is stored, so its retry is not new; nothing waits.
        assert_eq!(store.receive(&[msg("m1", "hi")], NOW).await.unwrap(), 0);
        assert!(ids(&store).await.is_empty());
    }

    /// With chat elements on, the engine logs an option's label as
    /// `UserSaid` and keeps what the customer typed in `Answered`.
    #[tokio::test]
    async fn a_message_typed_as_an_options_number_finds_its_turn() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::new();
        store.receive(&[msg("m1", "1")], NOW).await.unwrap();
        let id = ids(&store).await[0];
        store.claim(id, &log.sid, NOW).await.unwrap();
        log.turn(
            &store,
            vec![
                EventKind::UserSaid {
                    text: "Continue".into(),
                },
                EventKind::Answered {
                    answer: nscore::chat::Answer {
                        element: nscore::chat::ElementId("1-1".into()),
                        given: nscore::chat::Given::Choice("continue".into()),
                    },
                    typed: Some("1".into()),
                },
                EventKind::Replied {
                    text: "On we go".into(),
                },
            ],
        )
        .await;
        store.requeue_inbox().await.unwrap();
        assert_eq!(
            store.claim(id, &log.sid, NOW).await.unwrap(),
            Claim::Resend {
                text: "On we go".into()
            }
        );
    }

    #[tokio::test]
    async fn a_reply_abandoned_gives_its_message_up() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::new();
        store
            .receive(&[msg("m1", "a"), msg("m2", "b")], NOW)
            .await
            .unwrap();
        let rows = ids(&store).await;
        store.claim(rows[0], &log.sid, NOW).await.unwrap();
        log.answered(&store, "a", "to a").await;
        replied(&store, &log, "to a", Sent::Abandoned).await;
        assert_eq!(
            state(&store, rows[0]).await,
            (State::GaveUp, Some(GaveUp::ReplyNotDelivered))
        );

        store.claim(rows[1], &log.sid, NOW).await.unwrap();
        log.answered(&store, "b", "to b").await;
        store.requeue_inbox().await.unwrap();
        assert!(matches!(
            store.claim(rows[1], &log.sid, NOW).await.unwrap(),
            Claim::Resend { .. }
        ));
        store.settle(rows[1], Sent::Abandoned).await.unwrap();
        assert_eq!(
            state(&store, rows[1]).await,
            (State::GaveUp, Some(GaveUp::ReplyNotDelivered))
        );
    }

    /// No statement on a per-message path reads the whole of `inbox` or
    /// `events`.
    #[tokio::test]
    async fn the_per_message_queries_use_an_index() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let conn = store.conn.lock().await;
        for (name, sql) in [
            ("receive: the log mark", LOG_MARK),
            ("receive: the insert", INSERT),
            ("waiting", WAITING),
            ("claim: the row", ROW),
            ("claim: the earlier rows", EARLIER),
            ("replied: the later rows", FROM),
            ("replied: the oldest running", OLDEST_RUNNING),
            ("claim, replied: the turns", TURNS),
            ("claim, replied, settle: the mark", MARK),
        ] {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            // Unbound values: the plan does not depend on them.
            let nulls = vec![rusqlite::types::Null; stmt.parameter_count()];
            let plan: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            println!("{name}: {plan:?}");
            for line in &plan {
                assert!(
                    !line.starts_with("SCAN inbox") && !line.starts_with("SCAN events"),
                    "{name}: {plan:?}"
                );
            }
        }
    }

    // One-process plan D2: session rows, presses and forms, outcome,
    // undelivered, and the session-row trim.

    const SESSION: &str = "sales/web/u1";

    fn session() -> SessionId {
        SessionId(SESSION.into())
    }

    /// A message of `SESSION` that came by `via`.
    fn said(via: Via, id: &str, text: &str) -> InboxMessage {
        InboxMessage {
            from: InboxFrom::Session {
                via,
                session: session(),
            },
            ..msg(id, text)
        }
    }

    fn choice(option: &str) -> Answer {
        Answer {
            element: nscore::chat::ElementId("e1".into()),
            given: nscore::chat::Given::Choice(option.into()),
        }
    }

    fn filled() -> Answer {
        Answer {
            element: nscore::chat::ElementId("e2".into()),
            given: nscore::chat::Given::Form(
                [
                    ("order".to_string(), "ZR-1001".to_string()),
                    ("email".to_string(), "jana@example.cz".to_string()),
                ]
                .into(),
            ),
        }
    }

    /// A window's press or form: `text` as the window sent it, and its answer.
    fn answering(id: &str, text: &str, answer: Answer) -> InboxMessage {
        InboxMessage {
            answer: Some(answer),
            ..said(Via::Web, id, text)
        }
    }

    impl Log {
        /// A turn as the engine writes an accepted answer: its own `label`
        /// as `UserSaid`, the answer with nothing typed, and the reply.
        async fn accepted(
            &mut self,
            store: &SqliteStore,
            label: &str,
            answer: Answer,
            reply: &str,
        ) {
            self.turn(
                store,
                vec![
                    EventKind::UserSaid { text: label.into() },
                    EventKind::Answered {
                        answer,
                        typed: None,
                    },
                    EventKind::Replied { text: reply.into() },
                ],
            )
            .await;
        }
    }

    async fn session_ids(store: &SqliteStore) -> Vec<InboxRowId> {
        store
            .waiting(SESSION_PLATFORM, "sales", None, 100)
            .await
            .expect("read")
            .into_iter()
            .map(|r| r.id)
            .collect()
    }

    async fn session_replied(store: &SqliteStore, text: &str, sent: Sent) {
        store
            .replied(SESSION_PLATFORM, "sales", SESSION, &session(), text, sent)
            .await
            .expect("recorded");
    }

    /// An inbox as D1 left it: no `via`, no `answer`. It opens, its row
    /// reads back as the platform message it was, and a new one is stored.
    #[tokio::test]
    async fn an_inbox_from_before_d2_opens_and_reads_as_before() {
        let dir = tempfile::tempdir().expect("a dir");
        let path = dir.path().join("t.sqlite");
        {
            let conn = rusqlite::Connection::open(&path).expect("a file");
            conn.execute_batch(
                "CREATE TABLE inbox (
                     id INTEGER PRIMARY KEY, platform TEXT NOT NULL, bot TEXT NOT NULL,
                     message_id TEXT NOT NULL, customer TEXT NOT NULL, business TEXT NOT NULL,
                     text TEXT NOT NULL, at INTEGER NOT NULL, received INTEGER NOT NULL,
                     log_mark INTEGER NOT NULL, state TEXT NOT NULL, why TEXT,
                     tries INTEGER NOT NULL DEFAULT 0, turn_event INTEGER, phone TEXT,
                     UNIQUE (platform, message_id)
                 );
                 INSERT INTO inbox (platform, bot, message_id, customer, business, text, at,
                                    received, log_mark, state, phone)
                 VALUES ('whatsapp', 'sales', 'm0', '420777123456', '111', 'old', 1700000000,
                         1, 0, 'waiting', '420777123456');",
            )
            .expect("the D1 inbox");
        }
        let store = open(&path);
        let rows = store.waiting("whatsapp", "sales", None, 10).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].message, msg("m0", "old"));
        store.receive(&[msg("m1", "new")], NOW).await.unwrap();
        drop(store);
        let store = open(&path);
        let rows = store.waiting("whatsapp", "sales", None, 10).await.unwrap();
        assert_eq!(rows[1].message, msg("m1", "new"));
    }

    /// A session's press is stored under the session, with its way in and
    /// its answer, and reads back as it was.
    #[tokio::test]
    async fn a_session_row_with_an_answer_round_trips() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let sent = InboxMessage {
            from: InboxFrom::Session {
                via: Via::Http,
                session: session(),
            },
            ..answering("h1", "Yes", choice("yes"))
        };
        assert_eq!(
            store
                .receive(std::slice::from_ref(&sent), NOW)
                .await
                .unwrap(),
            1
        );
        let rows = store
            .waiting(SESSION_PLATFORM, "sales", None, 10)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].message, sent);
        let (customer, business): (String, String) = store
            .conn
            .lock()
            .await
            .query_row("SELECT customer, business FROM inbox", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((customer.as_str(), business.as_str()), (SESSION, ""));
    }

    /// M5. A session's rows are one conversation whatever way they came in:
    /// read in the order stored, so the `tcp` row is handed over before the
    /// `web` row, and each reply marks its own row.
    #[tokio::test]
    async fn a_tcp_row_is_not_overtaken_by_a_web_rows_turn_on_the_same_session() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        store
            .receive(
                &[
                    said(Via::Tcp, "t1", "first"),
                    said(Via::Web, "w1", "second"),
                ],
                NOW,
            )
            .await
            .unwrap();
        let rows = session_ids(&store).await;
        assert_eq!(rows.len(), 2);
        assert_eq!(
            store.claim(rows[0], &log.sid, NOW).await.unwrap(),
            Claim::Run
        );
        log.answered(&store, "first", "to the first").await;
        assert_eq!(
            store.claim(rows[1], &log.sid, NOW).await.unwrap(),
            Claim::Run
        );
        log.answered(&store, "second", "to the second").await;
        session_replied(&store, "to the first", Sent::Delivered).await;
        session_replied(&store, "to the second", Sent::Delivered).await;
        assert_eq!(state(&store, rows[0]).await, (State::Done, None));
        assert_eq!(state(&store, rows[1]).await, (State::Done, None));
    }

    /// M6. A press's turn logs the engine's label, not what was sent: the
    /// row is matched on the turn's answer, and its reply marks it done.
    #[tokio::test]
    async fn a_press_is_marked_done_by_its_reply() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        store
            .receive(&[answering("w1", "Yes", choice("yes"))], NOW)
            .await
            .unwrap();
        let id = session_ids(&store).await[0];
        assert_eq!(store.claim(id, &log.sid, NOW).await.unwrap(), Claim::Run);
        log.accepted(&store, "Continue with the order", choice("yes"), "On we go")
            .await;
        session_replied(&store, "On we go", Sent::Delivered).await;
        assert_eq!(state(&store, id).await, (State::Done, None));
    }

    /// M6. A press whose turn replied before a crash gets its saved reply,
    /// and is not run again.
    #[tokio::test]
    async fn a_press_is_resent_not_rerun_after_a_crash() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        store
            .receive(&[answering("w1", "Yes", choice("yes"))], NOW)
            .await
            .unwrap();
        let id = session_ids(&store).await[0];
        store.claim(id, &log.sid, NOW).await.unwrap();
        log.accepted(&store, "Continue with the order", choice("yes"), "On we go")
            .await;
        store.requeue_inbox().await.unwrap();
        assert_eq!(
            store.claim(id, &log.sid, NOW).await.unwrap(),
            Claim::Resend {
                text: "On we go".into()
            }
        );
    }

    /// M6. A form's turn logs the label the engine composed from its values:
    /// the row is matched on the answer, and its reply marks it done.
    #[tokio::test]
    async fn a_form_is_marked_done_by_its_reply() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        store
            .receive(&[answering("w1", "", filled())], NOW)
            .await
            .unwrap();
        let id = session_ids(&store).await[0];
        assert_eq!(store.claim(id, &log.sid, NOW).await.unwrap(), Claim::Run);
        log.accepted(
            &store,
            "Order number: ZR-1001, Email: jana@example.cz",
            filled(),
            "Found it",
        )
        .await;
        session_replied(&store, "Found it", Sent::Delivered).await;
        assert_eq!(state(&store, id).await, (State::Done, None));
    }

    /// M6. A form whose turn replied before a crash gets its saved reply,
    /// and is not run again.
    #[tokio::test]
    async fn a_form_is_resent_not_rerun_after_a_crash() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        store
            .receive(&[answering("w1", "", filled())], NOW)
            .await
            .unwrap();
        let id = session_ids(&store).await[0];
        store.claim(id, &log.sid, NOW).await.unwrap();
        log.accepted(
            &store,
            "Order number: ZR-1001, Email: jana@example.cz",
            filled(),
            "Found it",
        )
        .await;
        store.requeue_inbox().await.unwrap();
        assert_eq!(
            store.claim(id, &log.sid, NOW).await.unwrap(),
            Claim::Resend {
                text: "Found it".into()
            }
        );
    }

    /// M6. "Continue" typed, its turn failed; then the "Continue" button
    /// pressed and answered. The reply marks the press, not the typed row
    /// whose text equals the press's label.
    #[tokio::test]
    async fn a_press_whose_label_equals_an_earlier_typed_text_finds_its_own_turn() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        store
            .receive(
                &[
                    said(Via::Web, "w1", "Continue"),
                    answering("w2", "Continue", choice("continue")),
                ],
                NOW,
            )
            .await
            .unwrap();
        let rows = session_ids(&store).await;
        for id in &rows {
            assert_eq!(store.claim(*id, &log.sid, NOW).await.unwrap(), Claim::Run);
        }
        log.accepted(&store, "Continue", choice("continue"), "On we go")
            .await;
        session_replied(&store, "On we go", Sent::Delivered).await;
        assert_eq!(state(&store, rows[0]).await, (State::Queued, None));
        assert_eq!(state(&store, rows[1]).await, (State::Done, None));
    }

    /// M7. A request retried with its client id is stored once.
    #[tokio::test]
    async fn a_retried_session_message_id_is_stored_once() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let id = format!("{SESSION}:c:7");
        let first = said(Via::Http, &id, "hi");
        assert_eq!(
            store
                .receive(std::slice::from_ref(&first), NOW)
                .await
                .unwrap(),
            1
        );
        let retry = said(Via::Http, &id, "hi again");
        assert_eq!(store.receive(&[retry], NOW).await.unwrap(), 0);
        let rows = store
            .waiting(SESSION_PLATFORM, "sales", None, 10)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].message, first);
    }

    /// M7. Two sessions sending the same client id: the caller's id carries
    /// the session, so both are stored.
    #[tokio::test]
    async fn two_sessions_equal_client_ids_are_both_stored() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let of = |sid: &str| InboxMessage {
            from: InboxFrom::Session {
                via: Via::Http,
                session: SessionId(sid.into()),
            },
            ..msg(&format!("{sid}:c:1"), "hi")
        };
        let batch = [of("sales/web/u1"), of("sales/web/u2")];
        assert_eq!(store.receive(&batch, NOW).await.unwrap(), 2);
        let rows = store
            .waiting(SESSION_PLATFORM, "sales", None, 10)
            .await
            .unwrap();
        let stored: Vec<_> = rows.into_iter().map(|r| r.message).collect();
        assert_eq!(stored, batch);
    }

    /// Q19. A stored message not yet handed over is waiting; an id never
    /// stored has no outcome.
    #[tokio::test]
    async fn outcome_of_a_stored_message_is_waiting() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        store
            .receive(&[said(Via::Http, "h1", "hi")], NOW)
            .await
            .unwrap();
        assert_eq!(
            store.outcome(SESSION_PLATFORM, "h1").await.unwrap(),
            Some(Outcome::Waiting)
        );
        assert_eq!(store.outcome(SESSION_PLATFORM, "h2").await.unwrap(), None);
    }

    /// Q19. A message handed over and not answered yet is running.
    #[tokio::test]
    async fn outcome_of_a_handed_over_message_is_running() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        store
            .receive(&[said(Via::Http, "h1", "hi")], NOW)
            .await
            .unwrap();
        let id = session_ids(&store).await[0];
        store.claim(id, &session(), NOW).await.unwrap();
        assert_eq!(
            store.outcome(SESSION_PLATFORM, "h1").await.unwrap(),
            Some(Outcome::Running)
        );
    }

    /// Q19. A message answered has its saved reply's text.
    #[tokio::test]
    async fn outcome_of_an_answered_message_is_its_reply() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        store
            .receive(&[said(Via::Http, "h1", "hi")], NOW)
            .await
            .unwrap();
        let id = session_ids(&store).await[0];
        store.claim(id, &log.sid, NOW).await.unwrap();
        log.answered(&store, "hi", "hello").await;
        session_replied(&store, "hello", Sent::Delivered).await;
        assert_eq!(
            store.outcome(SESSION_PLATFORM, "h1").await.unwrap(),
            Some(Outcome::Answered {
                text: "hello".into()
            })
        );
    }

    /// Q19. A message given up with no reply has its reason.
    #[tokio::test]
    async fn outcome_of_a_message_given_up_is_its_reason() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        store
            .receive(&[said(Via::Http, "h1", "hi")], NOW)
            .await
            .unwrap();
        let id = session_ids(&store).await[0];
        store
            .claim(id, &session(), Timestamp(NOW.0 + DAY_MS))
            .await
            .unwrap();
        assert_eq!(
            store.outcome(SESSION_PLATFORM, "h1").await.unwrap(),
            Some(Outcome::GaveUp(GaveUp::TooOld))
        );
    }

    /// S8. A message whose reply nobody saw names its row, so the retry
    /// answered with it can settle it; once settled, it names none.
    #[tokio::test]
    async fn unseen_row_names_a_reply_nobody_saw_until_it_is_settled() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        store
            .receive(&[said(Via::Http, "h1", "hi")], NOW)
            .await
            .unwrap();
        let id = session_ids(&store).await[0];
        store.claim(id, &log.sid, NOW).await.unwrap();
        log.answered(&store, "hi", "hello").await;
        session_replied(&store, "hello", Sent::Abandoned).await;
        assert_eq!(
            store.unseen_row(SESSION_PLATFORM, "h1").await.unwrap(),
            Some(id)
        );
        store.settle(id, Sent::Delivered).await.unwrap();
        assert_eq!(
            store.unseen_row(SESSION_PLATFORM, "h1").await.unwrap(),
            None
        );
    }

    /// S8. A message whose reply was delivered, or that is unknown, names no
    /// row.
    #[tokio::test]
    async fn unseen_row_of_a_delivered_reply_is_none() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        store
            .receive(&[said(Via::Http, "h1", "hi")], NOW)
            .await
            .unwrap();
        let id = session_ids(&store).await[0];
        store.claim(id, &log.sid, NOW).await.unwrap();
        log.answered(&store, "hi", "hello").await;
        session_replied(&store, "hello", Sent::Delivered).await;
        assert_eq!(
            store.unseen_row(SESSION_PLATFORM, "h1").await.unwrap(),
            None
        );
        assert_eq!(
            store.unseen_row(SESSION_PLATFORM, "h2").await.unwrap(),
            None
        );
    }

    /// Q19. A message whose reply nobody saw (the first request gave up
    /// waiting) is answered: a retry gets the saved text.
    #[tokio::test]
    async fn outcome_of_a_reply_nobody_saw_is_its_text() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        store
            .receive(&[said(Via::Http, "h1", "hi")], NOW)
            .await
            .unwrap();
        let id = session_ids(&store).await[0];
        store.claim(id, &log.sid, NOW).await.unwrap();
        log.answered(&store, "hi", "hello").await;
        session_replied(&store, "hello", Sent::Abandoned).await;
        assert_eq!(
            store.outcome(SESSION_PLATFORM, "h1").await.unwrap(),
            Some(Outcome::Answered {
                text: "hello".into()
            })
        );
    }

    /// Q20. A reply nobody saw is listed for the session, and once it is
    /// marked sent it is not listed again.
    #[tokio::test]
    async fn undelivered_lists_a_reply_nobody_saw_until_it_is_marked() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        store
            .receive(&[said(Via::Web, "w1", "hi")], NOW)
            .await
            .unwrap();
        let id = session_ids(&store).await[0];
        store.claim(id, &log.sid, NOW).await.unwrap();
        log.answered(&store, "hi", "hello").await;
        session_replied(&store, "hello", Sent::Abandoned).await;
        assert_eq!(
            store
                .undelivered(SESSION_PLATFORM, "sales", SESSION)
                .await
                .unwrap(),
            [(id, "hello".to_string())]
        );
        store.settle(id, Sent::Delivered).await.unwrap();
        assert_eq!(state(&store, id).await, (State::Done, None));
        assert!(store
            .undelivered(SESSION_PLATFORM, "sales", SESSION)
            .await
            .unwrap()
            .is_empty());
    }

    /// S11, Q22. A session row given up with its turn on record goes at the
    /// trim; one given up with no turn stays, and so does a platform row
    /// given up with its turn.
    #[tokio::test]
    async fn the_trim_deletes_a_given_up_session_row_with_its_turn_and_keeps_one_without() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut log = Log::of(session());
        let mut platform_log = Log::new();
        store
            .receive(
                &[
                    said(Via::Web, "w1", "hi"),
                    said(Via::Web, "w2", "later"),
                    msg("m1", "hi"),
                ],
                NOW,
            )
            .await
            .unwrap();
        let rows = session_ids(&store).await;
        store.claim(rows[0], &log.sid, NOW).await.unwrap();
        log.answered(&store, "hi", "hello").await;
        session_replied(&store, "hello", Sent::Abandoned).await;
        assert_eq!(
            store
                .claim(rows[1], &log.sid, Timestamp(NOW.0 + DAY_MS))
                .await
                .unwrap(),
            Claim::GaveUp(GaveUp::TooOld)
        );
        let platform = ids(&store).await[0];
        store.claim(platform, &platform_log.sid, NOW).await.unwrap();
        platform_log.answered(&store, "hi", "hello").await;
        replied(&store, &platform_log, "hello", Sent::Abandoned).await;

        assert_eq!(store.trim(NOW).await.unwrap(), 0, "received at the cut");
        assert_eq!(store.trim(Timestamp(NOW.0 + 1)).await.unwrap(), 1);
        assert!(matches!(
            row(&*store.conn.lock().await, rows[0].0),
            Err(StoreError::NotFound)
        ));
        assert_eq!(
            state(&store, rows[1]).await,
            (State::GaveUp, Some(GaveUp::TooOld))
        );
        assert_eq!(
            state(&store, platform).await,
            (State::GaveUp, Some(GaveUp::ReplyNotDelivered))
        );
    }

    /// D3's cap reads how many of one session's rows are unfinished: waiting
    /// and handed over count, done and given up do not, and another
    /// session's rows are not its.
    #[tokio::test]
    async fn unfinished_counts_one_sessions_waiting_and_handed_over_rows() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let other = InboxMessage {
            from: InboxFrom::Session {
                via: Via::Web,
                session: SessionId("sales/web/u2".into()),
            },
            ..msg("o1", "elsewhere")
        };
        let batch = [
            said(Via::Web, "s1", "one"),
            said(Via::Tcp, "s2", "two"),
            said(Via::Http, "s3", "three"),
            other,
        ];
        assert_eq!(store.receive(&batch, NOW).await.expect("stored"), 4);
        let count = || store.unfinished(SESSION_PLATFORM, "sales", SESSION);
        assert_eq!(count().await.expect("counted"), 3);

        let rows: Vec<InboxRowId> = store
            .waiting(SESSION_PLATFORM, "sales", None, 10)
            .await
            .expect("read")
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(
            store
                .claim(rows[0], &session(), NOW)
                .await
                .expect("claimed"),
            Claim::Run
        );
        assert_eq!(
            count().await.expect("counted"),
            3,
            "handed over is unfinished"
        );

        let mut log = Log::of(session());
        log.answered(&store, "one", "first reply").await;
        store
            .replied(
                SESSION_PLATFORM,
                "sales",
                SESSION,
                &session(),
                "first reply",
                Sent::Delivered,
            )
            .await
            .expect("recorded");
        assert_eq!(count().await.expect("counted"), 2, "a done row is finished");
        assert_eq!(
            store
                .unfinished("whatsapp", "sales", SESSION)
                .await
                .expect("counted"),
            0
        );
    }

    /// The queries D2 adds for a single message read through an index.
    #[tokio::test]
    async fn the_queries_d2_adds_use_an_index() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let conn = store.conn.lock().await;
        for (name, sql) in [
            ("outcome", OUTCOME),
            ("undelivered", UNDELIVERED),
            ("the reply", REPLY),
            ("settle: the reason", WHY),
        ] {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let nulls = vec![rusqlite::types::Null; stmt.parameter_count()];
            let plan: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            for line in &plan {
                assert!(
                    !line.starts_with("SCAN inbox") && !line.starts_with("SCAN events"),
                    "{name}: {plan:?}"
                );
            }
        }
    }

    // Conversations plan K3a: both caps counted and the row stored in one
    // transaction (3f, S5, S6, Q18).

    /// A message of `session` to sales, with its own id.
    fn to(session: &str, id: &str) -> InboxMessage {
        InboxMessage {
            from: InboxFrom::Session {
                via: Via::Http,
                session: SessionId(session.into()),
            },
            ..msg(id, "hi")
        }
    }

    fn caps(session: usize, owner: usize) -> SessionCaps {
        SessionCaps { session, owner }
    }

    async fn all_ids(store: &SqliteStore) -> Vec<String> {
        store
            .waiting(SESSION_PLATFORM, "sales", None, 1000)
            .await
            .expect("read")
            .into_iter()
            .map(|r| r.message.message_id)
            .collect()
    }

    #[tokio::test]
    async fn receive_capped_refuses_a_full_session_and_stores_nothing() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        for n in 0..2 {
            let m = to(SESSION, &format!("s{n}"));
            assert_eq!(
                store.receive_capped(&m, NOW, caps(2, 100)).await.unwrap(),
                Received::Stored
            );
        }
        let third = to(SESSION, "s2");
        assert_eq!(
            store
                .receive_capped(&third, NOW, caps(2, 100))
                .await
                .unwrap(),
            Received::SessionFull
        );
        assert_eq!(all_ids(&store).await, ["s0", "s1"]);
    }

    #[tokio::test]
    async fn receive_capped_refuses_a_full_owner_and_stores_nothing() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        for (session, id) in [("sales/web/u1", "a"), ("sales/web/u1/c1", "b")] {
            assert_eq!(
                store
                    .receive_capped(&to(session, id), NOW, caps(10, 2))
                    .await
                    .unwrap(),
                Received::Stored
            );
        }
        let third = to("sales/web/u1/c2", "c");
        assert_eq!(
            store
                .receive_capped(&third, NOW, caps(10, 2))
                .await
                .unwrap(),
            Received::OwnerFull
        );
        assert_eq!(all_ids(&store).await, ["a", "b"]);
    }

    /// The owner's count is its default conversation and its others, and no
    /// session whose id only starts the same, nor another bot's customer.
    #[tokio::test]
    async fn the_owner_count_takes_the_default_and_its_conversations_and_no_lookalike() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let mut batch: Vec<InboxMessage> = [
            "sales/web/u1",
            "sales/web/u1/c1",
            "sales/web/u1/c2",
            "sales/web/u1x",
            "sales/web/u1.x",
            "sales/web/u1-x",
            "sales/web/u1_",
            "sales/web/u10",
            "sales/web/u",
        ]
        .iter()
        .enumerate()
        .map(|(n, session)| to(session, &format!("r{n}")))
        .collect();
        batch.push(InboxMessage {
            bot: "support".into(),
            ..to("support/web/u1", "other-bot")
        });
        assert_eq!(store.receive(&batch, NOW).await.unwrap(), batch.len());

        let next = to("sales/web/u1/c3", "next");
        assert_eq!(
            store.receive_capped(&next, NOW, caps(10, 3)).await.unwrap(),
            Received::OwnerFull,
            "the default, c1 and c2 are three"
        );
        assert_eq!(
            store.receive_capped(&next, NOW, caps(10, 4)).await.unwrap(),
            Received::Stored,
            "nothing else is counted"
        );
    }

    /// A message already stored is a duplicate, even with its session full.
    #[tokio::test]
    async fn receive_capped_of_a_stored_id_is_a_duplicate() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let first = to(SESSION, "same");
        assert_eq!(
            store.receive_capped(&first, NOW, caps(1, 1)).await.unwrap(),
            Received::Stored
        );
        let retry = InboxMessage {
            text: "hi again".into(),
            ..to(SESSION, "same")
        };
        assert_eq!(
            store.receive_capped(&retry, NOW, caps(1, 1)).await.unwrap(),
            Received::Duplicate
        );
        let rows = store
            .waiting(SESSION_PLATFORM, "sales", None, 10)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].message, first);
    }

    /// Two tasks storing at once into `sessions`, `each` messages apiece,
    /// started together; how many each stored.
    async fn race(
        store: &std::sync::Arc<SqliteStore>,
        sessions: [&str; 2],
        each: usize,
        caps: SessionCaps,
    ) -> Vec<usize> {
        let start = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let tasks: Vec<_> = sessions
            .into_iter()
            .enumerate()
            .map(|(t, session)| {
                let (store, start) = (store.clone(), start.clone());
                let session = session.to_string();
                tokio::spawn(async move {
                    start.wait().await;
                    let mut stored = 0;
                    for n in 0..each {
                        let m = to(&session, &format!("t{t}-{n}"));
                        if store.receive_capped(&m, NOW, caps).await.unwrap() == Received::Stored {
                            stored += 1;
                        }
                    }
                    stored
                })
            })
            .collect();
        let mut stored = Vec::new();
        for task in tasks {
            stored.push(task.await.expect("a task"));
        }
        stored
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_tasks_racing_past_the_session_cap_store_exactly_the_cap() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = std::sync::Arc::new(open(&dir.path().join("t.sqlite")));
        let stored = race(&store, [SESSION, SESSION], 32, caps(32, 1000)).await;
        assert_eq!(stored.iter().sum::<usize>(), 32, "{stored:?}");
        assert_eq!(all_ids(&store).await.len(), 32);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_tasks_racing_past_the_owner_cap_store_exactly_the_cap() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = std::sync::Arc::new(open(&dir.path().join("t.sqlite")));
        let sessions = ["sales/web/u1/c1", "sales/web/u1/c2"];
        let stored = race(&store, sessions, 32, caps(32, 48)).await;
        assert_eq!(stored.iter().sum::<usize>(), 48, "{stored:?}");
        assert_eq!(all_ids(&store).await.len(), 48);
    }

    /// S6: the owner's count reads one range of one customer's rows, not
    /// every session row of the bot; the duplicate check reads the key.
    #[tokio::test]
    async fn the_owner_count_searches_one_customer_range() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let conn = store.conn.lock().await;
        let plan_of = |sql: &str| -> Vec<String> {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let nulls = vec![rusqlite::types::Null; stmt.parameter_count()];
            stmt.query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        let owner = plan_of(UNFINISHED_UNDER);
        assert!(
            owner
                .iter()
                .any(|line| line.contains("customer>? AND customer<?")),
            "{owner:?}"
        );
        for (name, plan) in [("the owner count", owner), ("stored", plan_of(STORED))] {
            for line in &plan {
                assert!(!line.starts_with("SCAN inbox"), "{name}: {plan:?}");
            }
        }
    }
}
