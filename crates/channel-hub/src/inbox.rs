//! Every way in through the inbox (one-process plan 3f, Part D).
//!
//! A chat window, `POST /v1/messages` and a TCP socket each resolve a session
//! at their hello, and the same verified token gives the same session to all
//! three. On a hub built [with an inbox](Hub::with_inbox), [`Hub::take_in`]
//! stores such a message under [`SESSION_PLATFORM`], with the session id as
//! the conversation, *before* anything runs; one session pump per bot then
//! reads that bot's waiting session rows in the order they were stored,
//! claims each, and hands it to the bot's queue. Taking a message in and
//! running it are then apart, as they already are for the platforms, so a
//! crash or a restart loses none of them.
//!
//! The pump keeps the platform pump's discipline (`ns-channel-http`'s
//! `pump.rs`): it reads after the last row it is done with, claims a row
//! before it hands it over, hands it over without a deadline (a full queue
//! holds up this bot's pump and nothing else), and leaves a row it could not
//! claim for the next read. Where it differs: the session is in the row, so
//! there is no adapter to wait for and no way back to attach; the row's
//! answer (a press or a form) goes to the engine with it; and a saved reply
//! is sent again to the windows holding the session, through the hub.
//!
//! A hub with no inbox (the terminal, tests) hands a message straight to the
//! bot's queue, as before.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use nscore::{
    Claim, Inbox, InboxFrom, InboxMessage, Incoming, Outcome, Received, Sent, SessionCaps,
    StoreError, Timestamp, Via, SESSION_PLATFORM,
};
use tokio::sync::{mpsc, Notify};

use crate::hub::Hub;
use crate::outbound::{deliver, Outgoing};

/// At most this many unfinished messages (waiting, or handed over and not
/// answered) per session (S11, Q22). The next one is refused and nothing is
/// stored: with the inbox between, this is what stops one client filling the
/// disk. The engine's `MAILBOX_DEPTH` (`engine/src/dispatch.rs`) must stay at
/// least this, or one session at the cap stalls every session of its bot:
/// raise both together.
pub(crate) const UNFINISHED_CAP: usize = 32;
/// At most this many unfinished messages over every session of one web
/// customer with a bot: the default conversation and each of its others
/// (conversations plan 3f, Q4). Only a session with a web owner
/// ([`nscore::SessionId::web_owner`]) is counted this way.
pub(crate) const OWNER_UNFINISHED_CAP: usize = 64;
/// How many rows a pump reads at a time. Small: a row read is a row the pump
/// holds while the queue it waits on may be full.
const BATCH: usize = 32;
/// How long a pump waits before it reads again after the inbox failed it.
const AFTER_A_FAILURE: Duration = Duration::from_secs(1);
/// How long an answered message is kept after it arrived: the same as the
/// platform pump's, so the two trims in one process agree (Q22).
const KEEP_DONE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// How often answered messages past that are deleted.
const TRIM_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// What [`Hub::take_in`] did with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakenIn {
    /// Stored under this id; the bot's session pump hands it over.
    Stored {
        /// `{session id}:h:{minted}` or `{session id}:c:{client id}`, or,
        /// when the session id or the client id holds a `:` or a `%`, the
        /// same with both escaped and the kind `eh` or `ec` (see
        /// `session_message_id`).
        message_id: String,
    },
    /// The client's id was already stored: a retry, stored once. Nothing new
    /// was stored or woken.
    Retry {
        /// The id the first try was stored under.
        message_id: String,
        /// What became of it, for answering the retry (Q19): still waiting or
        /// running, answered with its saved text, or given up.
        outcome: Outcome,
    },
    /// The hub has no inbox, and the message went straight to the bot's
    /// queue.
    HandedOver,
}

/// Why [`Hub::take_in`] refused a message. Nothing was stored.
#[derive(Debug)]
pub enum TakeInError {
    /// The bot has no queue: never opened, closed for a removal, or the hub
    /// has shut down. Nothing would run the message.
    NoQueue,
    /// The session already has [`UNFINISHED_CAP`] unfinished messages: the
    /// bot is busy with this client.
    Busy,
    /// The session's web customer already has [`OWNER_UNFINISHED_CAP`]
    /// unfinished messages over all their conversations with the bot.
    CustomerBusy,
    /// The session was [released](Hub::release_session): its conversation
    /// was closed. A way in tells it as it tells an unknown conversation.
    Released,
    /// The inbox failed to read or store.
    Store(StoreError),
}

impl std::fmt::Display for TakeInError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TakeInError::NoQueue => write!(f, "the bot has no queue"),
            TakeInError::Busy => write!(
                f,
                "the session has {UNFINISHED_CAP} unanswered messages already"
            ),
            TakeInError::CustomerBusy => write!(
                f,
                "the customer has {OWNER_UNFINISHED_CAP} unanswered messages over their \
                 conversations already"
            ),
            TakeInError::Released => write!(f, "the session's conversation was closed"),
            TakeInError::Store(e) => write!(f, "the inbox failed: {e}"),
        }
    }
}

impl std::error::Error for TakeInError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TakeInError::Store(e) => Some(e),
            _ => None,
        }
    }
}

impl From<StoreError> for TakeInError {
    fn from(e: StoreError) -> Self {
        TakeInError::Store(e)
    }
}

/// Whose id a session message is stored under.
#[derive(Debug, Clone, Copy)]
enum IdKind {
    /// The client named the message.
    Client,
    /// The hub minted the id: `{receive time}-{n}`.
    Minted,
}

/// The inbox id of a session message: an injective encoding of
/// `(session id, kind, id)`, whatever bytes the session id or the id hold.
///
/// When neither part holds a `:` or a `%`, the id is `{session}:c:{id}` or
/// `{session}:h:{id}`, as readable as before. Otherwise both parts are
/// escaped (`%` as `%25` first, then `:` as `%3A`) and the kind is `ec` or
/// `eh`. Injective because neither part ever holds a `:` in the output, so
/// the id has exactly two, and splitting at them gives the parts and the
/// kind back; the kind says which form was used, and in the escaped form
/// every `%` starts one of the two escapes, so undoing them is unique.
///
/// A row stored today under the old, unescaped form
/// (`{session}:{c|h}:{id}` with nothing escaped) is never read as another
/// triple's: if its parts held no `:` or `%`, it is exactly the new id of
/// the same triple; if they held a `:`, it has more than two; if they held
/// only a `%`, its kind is `c` or `h`, which the new form uses only for
/// parts with no `%`.
fn session_message_id(session: &str, kind: IdKind, id: &str) -> String {
    let plain = |s: &str| !s.contains([':', '%']);
    if plain(session) && plain(id) {
        let kind = match kind {
            IdKind::Client => "c",
            IdKind::Minted => "h",
        };
        return format!("{session}:{kind}:{id}");
    }
    let escape = |s: &str| s.replace('%', "%25").replace(':', "%3A");
    let kind = match kind {
        IdKind::Client => "ec",
        IdKind::Minted => "eh",
    };
    format!("{}:{kind}:{}", escape(session), escape(id))
}

/// What a pump may do with its next row.
enum Next {
    Send(mpsc::Sender<Incoming>),
    /// It was stopped: it takes no more rows.
    Stopped,
    /// The bot has no queue: the shutdown, or a bot being removed.
    NoQueue,
}

impl Hub {
    /// The one way in for a message whose session its hello resolved: a
    /// window, `POST /v1/messages` or a socket, by `via`.
    ///
    /// A session [released](Self::release_session) is refused first
    /// (`Released`), with an inbox or without: its conversation was closed.
    ///
    /// With an inbox: refuses a bot with no queue, then answers a retried
    /// `client_id` from what became of the first try, then stores the message
    /// unless its session is at [`UNFINISHED_CAP`] (`Busy`) or its web
    /// customer at [`OWNER_UNFINISHED_CAP`] (`CustomerBusy`), both counted in
    /// the store's one transaction with the insert
    /// ([`Inbox::receive_capped`]), storing nothing when refused; then wakes
    /// the bot's session pump. Its id is `{session id}:c:{client id}`
    /// when the client sent one, else `{session id}:h:{receive time}-{n}`,
    /// escaped when either part holds a `:` or a `%` (`session_message_id`),
    /// so one client's id can never drop another client's message nor
    /// collide with a minted one, whatever the session id or the client id
    /// hold (M7). An empty `client_id` is none.
    ///
    /// Without an inbox: hands the message to the bot's queue, waiting while
    /// it is full, as [`sender_for`](Self::sender_for) and
    /// [`hand_over`](Self::hand_over) do; `client_id` is not used.
    pub async fn take_in(
        &self,
        bot: &str,
        via: Via,
        incoming: Incoming,
        client_id: Option<&str>,
    ) -> Result<TakenIn, TakeInError> {
        // Checked once, here: a message stored before a release is the
        // conversation's, and is run and answered into its log.
        if self.is_released(&incoming.session) {
            return Err(TakeInError::Released);
        }
        let Some(inbox) = self.inbox.clone() else {
            let tx = self.sender_for(bot).ok_or(TakeInError::NoQueue)?;
            return match self.hand_over(&tx, incoming).await {
                true => Ok(TakenIn::HandedOver),
                false => Err(TakeInError::NoQueue),
            };
        };
        if self.sender_for(bot).is_none() {
            return Err(TakeInError::NoQueue);
        }
        let Incoming {
            session,
            text,
            answer,
        } = incoming;
        let now = nscore::now_ms();
        let client_id = client_id.filter(|c| !c.is_empty());
        let message_id = match client_id {
            Some(client) => session_message_id(&session.0, IdKind::Client, client),
            None => {
                let minted = format!("{now}-{}", self.next_minted.fetch_add(1, Ordering::SeqCst));
                session_message_id(&session.0, IdKind::Minted, &minted)
            }
        };
        // shortcut: the retry path trusts that a row found under this id is
        // this session's, which the injective id makes so; checking the
        // row's session too needs `Inbox::outcome` to take or return it (a
        // port change), so do that if ids ever come from elsewhere.
        if client_id.is_some() {
            if let Some(outcome) = inbox.outcome(SESSION_PLATFORM, &message_id).await? {
                return Ok(TakenIn::Retry {
                    message_id,
                    outcome,
                });
            }
        }
        let message = InboxMessage {
            bot: bot.to_string(),
            message_id: message_id.clone(),
            from: InboxFrom::Session { via, session },
            text,
            answer,
            at: now / 1000,
        };
        let caps = SessionCaps {
            session: UNFINISHED_CAP,
            owner: OWNER_UNFINISHED_CAP,
        };
        match inbox.receive_capped(&message, Timestamp(now), caps).await? {
            Received::Stored => {}
            Received::SessionFull => return Err(TakeInError::Busy),
            Received::OwnerFull => return Err(TakeInError::CustomerBusy),
            Received::Duplicate => {
                // The same client id stored by a try that raced this one.
                return match inbox.outcome(SESSION_PLATFORM, &message_id).await? {
                    Some(outcome) => Ok(TakenIn::Retry {
                        message_id,
                        outcome,
                    }),
                    None => Err(TakeInError::Store(StoreError::NotFound)),
                };
            }
        }
        self.wake_session_pump(bot);
        Ok(TakenIn::Stored { message_id })
    }

    /// Starts this bot's session pump, which hands the bot's waiting session
    /// rows to its queue in the order they were stored, from the first one.
    /// Call it once the bot's queue is open, its engine runs, and its rows
    /// handed over by an earlier life were put back. The first call also
    /// starts the daily trim of answered messages, so it runs when no
    /// platform endpoint does (S11).
    ///
    /// False when the hub has no inbox, or the bot already has a pump.
    pub fn start_session_pump(&self, bot: &str) -> bool {
        let Some(inbox) = self.inbox.clone() else {
            return false;
        };
        if !self.trimming.swap(true, Ordering::SeqCst) {
            tokio::spawn(trim(inbox.clone(), self.me()));
        }
        let mut pumps = self.session_pumps();
        if pumps.contains_key(bot) {
            return false;
        }
        let wake = Arc::new(Notify::new());
        pumps.insert(bot.to_string(), wake.clone());
        drop(pumps);
        tokio::spawn(pump(self.me(), inbox, bot.to_string(), wake));
        true
    }

    /// Stops this bot's session pump, for a bot being removed or rebuilt: its
    /// entry leaves the map at once, so a later
    /// [`start_session_pump`](Self::start_session_pump) spawns a new pump
    /// that reads from the first waiting row. The old pump finishes the row
    /// it holds, handing it to the queue it already had, and takes no other;
    /// an idle one is woken and ends at once. Call it before the bot's queue
    /// is closed. False when the bot had no pump.
    pub fn stop_session_pump(&self, bot: &str) -> bool {
        let Some(wake) = self.session_pumps().remove(bot) else {
            return false;
        };
        // A permit is kept if the pump is busy, so it ends at its next rest.
        wake.notify_one();
        true
    }

    /// Tells this bot's session pump that a row waits. A bot with no pump is
    /// skipped: its pump reads everything that waits when it starts.
    fn wake_session_pump(&self, bot: &str) {
        if let Some(wake) = self.session_pumps().get(bot) {
            // A permit is kept if the pump is busy, so a wake that comes
            // while it reads is not lost.
            wake.notify_one();
        }
    }

    /// True while `wake` is still this bot's entry: the pump that owns it
    /// has not been stopped.
    fn is_current_session_pump(&self, bot: &str, wake: &Arc<Notify>) -> bool {
        self.session_pumps()
            .get(bot)
            .is_some_and(|entry| Arc::ptr_eq(entry, wake))
    }

    /// The sender for the pump's next row, if it may still take one. Under
    /// the pumps lock, so a stop is either before (and the pump takes nothing
    /// more) or after (and the pump still has the queue it is finishing
    /// with): a stopped pump never feeds a queue opened for a re-added bot.
    fn session_sender(&self, bot: &str, wake: &Arc<Notify>) -> Next {
        let pumps = self.session_pumps();
        if !pumps.get(bot).is_some_and(|entry| Arc::ptr_eq(entry, wake)) {
            return Next::Stopped;
        }
        match self.sender_for(bot) {
            Some(tx) => Next::Send(tx),
            None => Next::NoQueue,
        }
    }

    /// Takes a pump that ended out of the map, but only if the entry is still
    /// its own: a pump started for the same bot after a stop is never removed
    /// by the one it replaced.
    fn forget_session_pump(&self, bot: &str, wake: &Arc<Notify>) {
        let mut pumps = self.session_pumps();
        if pumps.get(bot).is_some_and(|entry| Arc::ptr_eq(entry, wake)) {
            pumps.remove(bot);
        }
    }

    /// The session pump map, recovered from a poison as the other maps are:
    /// every update through it is a single insert or remove.
    pub(crate) fn session_pumps(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Notify>>> {
        self.session_pumps.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Waits for a wake, for `until` to pass, or for the shutdown. False on the
/// shutdown.
async fn rest(hub: &Hub, wake: &Notify, until: Option<Duration>) -> bool {
    let mut shutdown = Box::pin(hub.notified());
    shutdown.as_mut().enable();
    if hub.is_closed() {
        return false;
    }
    let timer = async {
        match until {
            Some(d) => tokio::time::sleep(d).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        _ = &mut shutdown => false,
        _ = wake.notified() => true,
        _ = timer => true,
    }
}

/// Deletes answered messages older than [`KEEP_DONE_MS`] (and the session
/// rows given up with their turn on record), now and once a day, until the
/// shutdown. A platform endpoint runs the same trim; two are harmless.
async fn trim(inbox: Arc<dyn Inbox>, hub: Arc<Hub>) {
    loop {
        let cut = Timestamp(nscore::now_ms().saturating_sub(KEEP_DONE_MS));
        match inbox.trim(cut).await {
            Ok(0) => {}
            Ok(n) => eprintln!("hub: deleted {n} answered messages older than 7 days"),
            Err(e) => eprintln!(
                "hub: could not delete old answered messages ({e}); trying again tomorrow"
            ),
        }
        let mut shutdown = Box::pin(hub.notified());
        shutdown.as_mut().enable();
        if hub.is_closed() {
            return;
        }
        tokio::select! {
            _ = &mut shutdown => return,
            _ = tokio::time::sleep(TRIM_EVERY) => {}
        }
    }
}

/// One bot's session pump, until it is stopped, the hub shuts down, or it can
/// hand over no more; then out of the map, if the entry is still its own.
async fn pump(hub: Arc<Hub>, inbox: Arc<dyn Inbox>, bot: String, wake: Arc<Notify>) {
    run(&hub, inbox.as_ref(), &bot, &wake).await;
    hub.forget_session_pump(&bot, &wake);
}

async fn run(hub: &Hub, inbox: &dyn Inbox, bot: &str, wake: &Arc<Notify>) {
    // The last row this pump is done with. Rows are read after it, so a row
    // whose state could not be written is not handed over twice.
    let mut last = None;
    loop {
        if !hub.is_current_session_pump(bot, wake) {
            // Stopped: it holds no row here.
            return;
        }
        let rows = match inbox.waiting(SESSION_PLATFORM, bot, last, BATCH).await {
            Ok(rows) => rows,
            Err(e) => {
                eprintln!("hub: could not read {bot}'s waiting session messages ({e})");
                if !rest(hub, wake, Some(AFTER_A_FAILURE)).await {
                    return;
                }
                continue;
            }
        };
        if rows.is_empty() {
            if !rest(hub, wake, None).await {
                return;
            }
            continue;
        }
        for row in rows {
            // Looked up per row and never held while the pump rests: the
            // shutdown and a close end a bot's channel by dropping senders.
            let tx = match hub.session_sender(bot, wake) {
                Next::Send(tx) => tx,
                // The rows not taken stay waiting for the next pump.
                Next::Stopped => return,
                Next::NoQueue => {
                    if !hub.is_closed() {
                        eprintln!(
                            "hub: {bot} has no queue, so its session messages wait in the \
                             inbox until it runs again"
                        );
                    }
                    return;
                }
            };
            let message = row.message;
            let InboxFrom::Session { session, .. } = message.from else {
                // The session word holds session messages only; a platform's
                // is not this pump's to take.
                last = Some(row.id);
                continue;
            };
            let claim = inbox
                .claim(row.id, &session, Timestamp(nscore::now_ms()))
                .await;
            match claim {
                Ok(Claim::Run) => {
                    let incoming = Incoming {
                        session,
                        text: message.text,
                        answer: message.answer,
                    };
                    // No deadline: a full queue holds up this bot's pump and
                    // nothing else, and the message is safe meanwhile.
                    if !hub.hand_over(&tx, incoming).await {
                        // Shutting down, or the bot's engine has gone. The
                        // row stays handed over; it is put back before the
                        // bot's next pump starts.
                        return;
                    }
                }
                Ok(Claim::Resend { text }) => {
                    // Its turn replied before serve stopped and the reply was
                    // never marked (hazard 10): the reply goes again to
                    // whoever holds the session, the turn does not. With no
                    // window it is settled abandoned, and the next window to
                    // attach is given it from `undelivered`.
                    //
                    // shortcut: the saved reply is its text; its elements are
                    // not drawn again (the log's `Replied` holds text only).
                    // Upgrade with a reply outbox that keeps the reply whole.
                    // Counted until the mark, as a live reply is
                    // (`crate::missed`).
                    let _replying = hub.replying(&session);
                    let sent = match deliver(hub, &session, Arc::new(Outgoing::text(text))) {
                        0 => Sent::Abandoned,
                        _ => Sent::Delivered,
                    };
                    if let Err(e) = inbox.settle(row.id, sent).await {
                        eprintln!(
                            "hub: could not record the saved reply of message {} ({e}); it is \
                             sent again after a restart",
                            message.message_id
                        );
                    }
                }
                Ok(Claim::GaveUp(why)) => eprintln!(
                    "hub: gave up message {} on session {} ({})",
                    message.message_id,
                    session.masked(),
                    why.as_str()
                ),
                Err(e) => {
                    eprintln!(
                        "hub: could not take message {} for {bot} ({e}); trying again",
                        message.message_id
                    );
                    if !rest(hub, wake, Some(AFTER_A_FAILURE)).await {
                        return;
                    }
                    break;
                }
            }
            last = Some(row.id);
        }
    }
}

#[cfg(test)]
mod tests;
