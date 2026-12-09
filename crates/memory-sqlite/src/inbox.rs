//! WhatsApp plan D4: the inbox, where a platform's messages wait from the
//! moment they arrive until their reply is sent.
//!
//! The webhook stores a delivery here before it answers (`receive`), one pump
//! per bot takes the waiting rows (`waiting`, `claim`), and a row is done once
//! its reply reaches the platform (`replied`, `settle`).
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
    Claim, EventKind, GaveUp, Inbox, InboxFrom, InboxMessage, InboxRow, InboxRowId, Sent,
    SessionId, StoreError, Timestamp,
};
use rusqlite::{Connection, OptionalExtension};

use crate::{io_err, SqliteStore};

/// A message with no turn is run at most this many times in all.
const TRIES: u32 = 3;
/// A message with no turn is run only while it is younger than this, counted
/// from when the inbox took it. Not from the platform's own timestamp: a
/// delivery without one reads as 0, and would be too old at once.
const MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;

/// Where a row is. Stored as the word `as_str` gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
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
    fn as_str(self) -> &'static str {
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
         UNIQUE (platform, message_id)
     );
     CREATE INDEX IF NOT EXISTS inbox_waiting ON inbox (platform, bot, state, id);
     CREATE INDEX IF NOT EXISTS inbox_conversation ON inbox (platform, bot, customer, id);";

/// An inbox from before WhatsApp plan W0c has no `phone` column.
const HAS_PHONE: &str = "SELECT COUNT(*) FROM pragma_table_info('inbox') WHERE name = 'phone'";
const ADD_PHONE: &str = "ALTER TABLE inbox ADD COLUMN phone TEXT";

/// How far the event table had got. `MAX(rowid)` reads the end of the table.
const LOG_MARK: &str = "SELECT COALESCE(MAX(rowid), 0) FROM events";

/// Only the unique key is a conflict to skip: anything else (a NOT NULL, a
/// trigger) fails the statement and with it the delivery's transaction.
const INSERT: &str = "INSERT INTO inbox
         (platform, bot, message_id, customer, business, text, at, received, log_mark, state, phone)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
     ON CONFLICT (platform, message_id) DO NOTHING";

const WAITING: &str =
    "SELECT id, platform, bot, message_id, customer, business, text, at, received,
            phone
     FROM inbox
     WHERE platform = ?1 AND bot = ?2 AND state = ?3 AND id > ?4
     ORDER BY id LIMIT ?5";

const ROW: &str = "SELECT id, platform, bot, message_id, customer, business, text, at, received,
            log_mark, state, why, tries, turn_event, phone
     FROM inbox WHERE id = ?1";

/// The conversation's rows before one, newest first. Read until a row whose
/// turn is known.
const EARLIER: &str =
    "SELECT id, platform, bot, message_id, customer, business, text, at, received,
            log_mark, state, why, tries, turn_event, phone
     FROM inbox
     WHERE platform = ?1 AND bot = ?2 AND customer = ?3 AND id < ?4
     ORDER BY id DESC";

/// The conversation's rows from one on, oldest first.
const FROM: &str = "SELECT id, platform, bot, message_id, customer, business, text, at, received,
            log_mark, state, why, tries, turn_event, phone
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

const REQUEUE: &str = "UPDATE inbox SET state = ?1 WHERE state = ?2";

const REQUEUE_FOR: &str = "UPDATE inbox SET state = ?1 WHERE state = ?2 AND bot = ?3";

const ANY: &str = "SELECT EXISTS (SELECT 1 FROM inbox)";

/// A platform message's columns: `(platform, customer, phone, business)`.
///
/// shortcut: a `Session` message is refused and nothing of its batch is
/// stored, because the table has no `via` or `answer` column yet; one-process
/// plan D2 adds them and stores it. Nothing builds a `Session` message before
/// D3.
fn platform_of(m: &InboxMessage) -> Result<(&str, &str, Option<&str>, &str), StoreError> {
    match &m.from {
        InboxFrom::Platform {
            platform,
            customer,
            phone,
            business,
        } => Ok((platform, customer, phone.as_deref(), business)),
        InboxFrom::Session { session, .. } => Err(StoreError::Io(format!(
            "inbox: message {:?} of session {:?} is not a platform message, and this store \
             keeps platform messages only",
            m.message_id, session.0
        ))),
    }
}

/// A platform message as read back from the columns `id, platform, bot,
/// message_id, customer, business, text, at` that every reader selects first,
/// with `phone` at column `phone`.
fn read_message(r: &rusqlite::Row<'_>, phone: usize) -> rusqlite::Result<InboxMessage> {
    Ok(InboxMessage {
        bot: r.get(2)?,
        message_id: r.get(3)?,
        from: InboxFrom::Platform {
            platform: r.get(1)?,
            customer: r.get(4)?,
            phone: r.get(phone)?,
            business: r.get(5)?,
        },
        text: r.get(6)?,
        answer: None,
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

/// The turn whose `UserSaid` is `events[at]`: what the customer sent (the
/// raw text of a typed option number, when the engine logged the option's
/// label as `UserSaid`), and its reply.
fn turn_at(events: &[Seen], at: usize) -> Option<(String, Turn)> {
    let said = &events[at];
    let EventKind::UserSaid { text } = &said.kind else {
        return None;
    };
    let rest = || events[at + 1..].iter().filter(|e| e.turn == said.turn);
    let typed = rest().find_map(|e| match &e.kind {
        EventKind::Answered {
            typed: Some(typed), ..
        } => Some(typed.clone()),
        _ => None,
    });
    let reply = rest().find_map(|e| match &e.kind {
        EventKind::Replied { text } => Some(text.clone()),
        _ => None,
    });
    Some((
        typed.unwrap_or_else(|| text.clone()),
        Turn {
            user_said: said.id,
            reply,
        },
    ))
}

/// The first turn after `floor` (an event id) and `mark` (a rowid) whose
/// message is `text`.
fn find(events: &[Seen], floor: i64, mark: i64, text: &str) -> Option<Turn> {
    (0..events.len())
        .filter(|&i| events[i].id > floor && events[i].rowid > mark)
        .filter_map(|i| turn_at(events, i))
        .find(|(said, _)| said == text)
        .map(|(_, turn)| turn)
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
        let (platform, customer, _, _) = platform_of(m)?;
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
                None => find(&events, floor, r.log_mark, &r.message.text),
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
        if this.tries == 0 || base.message.text != this.message.text {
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
        let has_phone: i64 = conn
            .query_row(HAS_PHONE, [], |r| r.get(0))
            .map_err(io_err)?;
        if has_phone == 0 {
            conn.execute(ADD_PHONE, []).map_err(io_err)?;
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
            // A refused message drops the transaction: nothing of the batch is stored.
            let (platform, customer, phone, business) = platform_of(m)?;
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
                        phone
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
        let conn = self.conn.lock().await;
        conn.execute(TRIM, rusqlite::params![State::Done.as_str(), done_before.0])
            .map_err(io_err)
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
            let sid = SessionId("sales/whatsapp/420777123456".into());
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

    /// One-process plan D1 (S12): until the table can hold a session
    /// message, one is refused with an error, and the platform message
    /// before it in the same batch is not stored either.
    #[tokio::test]
    async fn a_session_message_is_refused_and_nothing_of_its_batch_is_stored() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = open(&dir.path().join("t.sqlite"));
        let session = InboxMessage {
            from: InboxFrom::Session {
                via: nscore::Via::Web,
                session: SessionId("sales/web/u1".into()),
            },
            ..msg("w1", "hi")
        };
        let refused = store.receive(&[msg("m1", "hi"), session], NOW).await;
        assert!(matches!(refused, Err(StoreError::Io(_))), "{refused:?}");
        let rows: i64 = store
            .conn
            .lock()
            .await
            .query_row("SELECT COUNT(*) FROM inbox", [], |r| r.get(0))
            .expect("counted");
        assert_eq!(rows, 0);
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
}
