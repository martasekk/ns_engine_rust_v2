//! `/hooks/<platform>`: a platform delivering what its users said, and the
//! way a reply gets back to them.
//!
//! A delivery is four things, in this order, and the order is the design:
//!
//! 1. **Verify, over the raw bytes.** Before anything is parsed, because a
//!    body that has been through a JSON round trip will not hash and because
//!    parsing untrusted bytes we have not authenticated is work done for an
//!    attacker.
//! 2. **Sort.** A delivery may carry a batch, and a batch may be out of
//!    order. Per-session ordering downstream is the mailbox's, but it can
//!    only preserve the order it is given (plan T6.3).
//! 3. **Store, and de-duplicate in the same act.** The messages go into the
//!    inbox in one transaction, keyed by the platform's message id, so a
//!    retry is stored once and its turn runs once (plan H4). A store that
//!    fails is a `503`, and the platform's retry is taken.
//! 4. **Answer.** `200` once the messages are stored, in milliseconds, while
//!    the turn takes seconds. A full queue no longer matters here: the
//!    message is safe, and the platform has nothing to retry.
//!
//! The way on is [`crate::pump`]'s: one task per bot hands the stored
//! messages to the bot's queue, and attaches the way back first. A platform
//! session has no connection holding it, so the sink is a task that calls
//! the platform's API. This is the one real difference from a chat window,
//! and it is why the hub deals in sinks rather than in connections (plan
//! T6.5).
//!
//! An endpoint is made closed and opened when its adapter is ready, so the
//! adapter can come, change or go while serve runs (WhatsApp plan W1).
//! Closed, it answers its platform 404. It keeps the adapter it had, so the
//! replies it owes still go out; its pumps only wait while it has none.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use nschannel_hub::{Hub, SinkHandle};
use nscore::{Inbox, InboxFrom, InboxMessage, Sent, SessionId, Timestamp};
use tokio::sync::Notify;

use crate::http::{Request, Response};
use crate::platform::{Platform, ReplyTo, ReplyTransport};
use crate::server::Serve;

/// How long a platform session's way back is kept after its last message. A
/// reply is normally seconds behind; this is the bound on remembering a
/// conversation nobody has continued.
const REPLY_PATH_IDLE: Duration = Duration::from_secs(60 * 60);
/// How many times a reply is retried before it is logged and given up on.
const SEND_ATTEMPTS: usize = 3;
/// How often deliveries refused while closed are counted in the log.
const REFUSALS_EVERY: Duration = Duration::from_secs(60);

/// One platform, as a shard serves it: the adapter, the way out, and the
/// inbox its messages wait in.
pub struct PlatformEndpoint {
    /// The platform's name: its path under `/hooks/` and its rows' platform.
    name: String,
    /// Open or closed, and the adapter. Read for a moment and never held
    /// across an await: each use clones the adapter out.
    door: RwLock<Door>,
    /// Deliveries refused while closed, for the log.
    refusals: Mutex<Refusals>,
    transport: Arc<dyn ReplyTransport>,
    pub(crate) inbox: Arc<dyn Inbox>,
    /// One entry per conversation with a reply path open.
    open: Mutex<HashMap<SessionId, ReplyPath>>,
    /// The wakeup of each bot's pump, made by `start`, and the pump's
    /// identity: `stop` takes it out, and so does the pump when it ends, if
    /// the entry is still its own.
    pub(crate) pumps: Mutex<HashMap<String, Arc<Notify>>>,
    /// Set once `start` has started the daily trim, so it runs once.
    pub(crate) trimming: AtomicBool,
}

/// Whether the endpoint takes deliveries, and the adapter it has.
enum Door {
    /// Deliveries and the verification are a 404. The adapter, once there
    /// has been one, is kept for the replies already owed.
    Closed {
        adapter: Option<Arc<dyn Platform>>,
    },
    Open {
        adapter: Arc<dyn Platform>,
    },
}

impl Door {
    fn adapter(&self) -> Option<&Arc<dyn Platform>> {
        match self {
            Door::Closed { adapter } => adapter.as_ref(),
            Door::Open { adapter } => Some(adapter),
        }
    }
}

/// Deliveries refused while closed, logged without their payload: the first
/// at once, then a count at most once every [`REFUSALS_EVERY`]. An account
/// that is still subscribed while its secret has gone missing otherwise goes
/// quiet with only serve's start line as a sign.
#[derive(Default)]
struct Refusals {
    /// Refused since the last line.
    unlogged: u64,
    /// When the last line was written; none since the endpoint last opened.
    last_line: Option<Instant>,
}

/// The log line a refusal is due, if any.
#[derive(Debug, PartialEq, Eq)]
enum RefusalLine {
    /// The first since the endpoint last opened.
    First,
    /// This many since the last line.
    Count(u64),
}

impl Refusals {
    /// Counts one refusal, and says which line is due now, if one is.
    fn note(&mut self, now: Instant) -> Option<RefusalLine> {
        self.unlogged += 1;
        let line = match self.last_line {
            None => RefusalLine::First,
            Some(last) if now.saturating_duration_since(last) >= REFUSALS_EVERY => {
                RefusalLine::Count(self.unlogged)
            }
            Some(_) => return None,
        };
        self.last_line = Some(now);
        self.unlogged = 0;
        Some(line)
    }
}

/// A session's way back to a platform: the sink the hub delivers into, and
/// the task turning what arrives there into API calls.
struct ReplyPath {
    /// Held, because dropping it is what releases the sink.
    _sink: SinkHandle,
    last: Instant,
}

impl PlatformEndpoint {
    /// An endpoint for the platform called `name`, closed and with no
    /// adapter: it answers its platform 404 and its pumps wait until
    /// [`open_with`](Self::open_with).
    pub fn new(
        name: impl Into<String>,
        transport: Arc<dyn ReplyTransport>,
        inbox: Arc<dyn Inbox>,
    ) -> Arc<PlatformEndpoint> {
        Arc::new(PlatformEndpoint {
            name: name.into(),
            door: RwLock::new(Door::Closed { adapter: None }),
            refusals: Mutex::new(Refusals::default()),
            transport,
            inbox,
            open: Mutex::new(HashMap::new()),
            pumps: Mutex::new(HashMap::new()),
            trimming: AtomicBool::new(false),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Opens the endpoint with this adapter, or replaces the one it has, and
    /// wakes its pumps. A reply sent from now on uses the new adapter, also
    /// on a conversation already open. An adapter for another platform is
    /// refused, with a line in the log.
    pub fn open_with(&self, platform: Arc<dyn Platform>) {
        if platform.name() != self.name {
            eprintln!(
                "http: {}: refused an adapter for {}; the endpoint is unchanged",
                self.name,
                platform.name()
            );
            return;
        }
        *self.door_mut() = Door::Open { adapter: platform };
        *self.refusals() = Refusals::default();
        let pumps = self.pumps.lock().unwrap_or_else(|p| p.into_inner());
        for wake in pumps.values() {
            wake.notify_one();
        }
    }

    /// Closes the endpoint: deliveries and the verification answer 404. The
    /// adapter is kept, so turns already taken still get their replies.
    pub fn close(&self) {
        let mut door = self.door_mut();
        if let Door::Open { adapter } = &*door {
            *door = Door::Closed {
                adapter: Some(adapter.clone()),
            };
        }
    }

    /// The adapter, open or closed: for replies and for the pumps.
    pub(crate) fn adapter(&self) -> Option<Arc<dyn Platform>> {
        self.door().adapter().cloned()
    }

    /// The adapter while the endpoint is open: for what the platform sends.
    fn open_adapter(&self) -> Option<Arc<dyn Platform>> {
        match &*self.door() {
            Door::Open { adapter } => Some(adapter.clone()),
            Door::Closed { .. } => None,
        }
    }

    fn door(&self) -> std::sync::RwLockReadGuard<'_, Door> {
        self.door.read().unwrap_or_else(|p| p.into_inner())
    }

    fn door_mut(&self) -> std::sync::RwLockWriteGuard<'_, Door> {
        self.door.write().unwrap_or_else(|p| p.into_inner())
    }

    fn refusals(&self) -> std::sync::MutexGuard<'_, Refusals> {
        self.refusals.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Logs a delivery refused because the endpoint is closed, or counts it.
    fn refused_while_closed(&self, peer: SocketAddr) {
        let Some(line) = self.refusals().note(Instant::now()) else {
            return;
        };
        match line {
            RefusalLine::First => eprintln!(
                "http: {peer}: refused a {} delivery: the webhook is closed. Further refusals \
                 are counted here at most once a minute",
                self.name
            ),
            RefusalLine::Count(n) => eprintln!(
                "http: {} deliveries refused since the last line, the webhook being closed: {n}",
                self.name
            ),
        }
    }

    fn locked(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, ReplyPath>> {
        self.open.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Makes sure this conversation has a way back, and notes that it is
    /// live. Idempotent: a second message on the same conversation refreshes
    /// the path rather than opening a second one, which would send every
    /// reply twice.
    pub(crate) fn ensure_reply_path(
        self: &Arc<Self>,
        hub: &Arc<Hub>,
        bot: &str,
        session: &SessionId,
        reply_to: &ReplyTo,
    ) {
        let mut open = self.locked();
        // Conversations nobody has spoken on for an hour: their sinks go, so
        // a shard that has served a million customers holds paths for the
        // ones talking now.
        open.retain(|_, path| path.last.elapsed() < REPLY_PATH_IDLE);
        if let Some(path) = open.get_mut(session) {
            path.last = Instant::now();
            return;
        }
        let (sink, replies) = hub.attach(session);
        open.insert(
            session.clone(),
            ReplyPath {
                _sink: sink,
                last: Instant::now(),
            },
        );
        tokio::spawn(send_replies(
            self.clone(),
            bot.to_string(),
            session.clone(),
            reply_to.clone(),
            replies,
        ));
    }

    /// One reply out over the platform's API, tried [`SEND_ATTEMPTS`] times.
    /// `Abandoned` once the last attempt failed, logged; the engine's log
    /// still has the reply.
    pub(crate) async fn send(&self, session: &SessionId, reply_to: &ReplyTo, text: &str) -> Sent {
        let mut attempt = 1;
        loop {
            // Read at each attempt, so a replaced adapter sends the next one.
            let Some(platform) = self.adapter() else {
                // Not reached: a reply path is opened by a pump, which waits
                // while there is no adapter, and an adapter is never removed.
                eprintln!(
                    "http: {}: no adapter to send a reply to session {} with; it is in the log \
                     only",
                    self.name,
                    session.masked(),
                );
                return Sent::Abandoned;
            };
            match platform
                .reply(self.transport.as_ref(), reply_to, text)
                .await
            {
                Ok(()) => return Sent::Delivered,
                Err(e) if attempt < SEND_ATTEMPTS => {
                    eprintln!(
                        "http: {}: reply to session {} failed ({e}); attempt {} of {SEND_ATTEMPTS}",
                        self.name(),
                        session.masked(),
                        attempt,
                    );
                    // Linear and short. The platform's own rate limit is the
                    // thing worth respecting here, and a reply that is
                    // minutes late is worse than one that is lost.
                    tokio::time::sleep(Duration::from_millis(250 * attempt as u64)).await;
                    attempt += 1;
                }
                Err(e) => {
                    eprintln!(
                        "http: {}: giving up on a reply to session {} after {SEND_ATTEMPTS} \
                         attempts ({e}); it is in the log only",
                        self.name(),
                        session.masked(),
                    );
                    return Sent::Abandoned;
                }
            }
        }
    }
}

/// Everything a company's engine says on this conversation, sent back to the
/// platform, and each reply's end recorded in the inbox: the message it
/// answers is done once the platform has it, or given up with it. The task
/// ends when the sink is released, which is the idle sweep or the shard
/// shutting down.
async fn send_replies(
    endpoint: Arc<PlatformEndpoint>,
    bot: String,
    session: SessionId,
    reply_to: ReplyTo,
    mut replies: tokio::sync::mpsc::Receiver<Arc<nschannel_hub::Outgoing>>,
) {
    while let Some(out) = replies.recv().await {
        // Text only until the platform draws elements (chat-elements plan,
        // CE-5): the reply with its choices as numbered lines and a form as
        // the company's own "please send" line.
        let text = out.reply.fallback_text(&out.labels);
        let sent = endpoint.send(&session, &reply_to, &text).await;
        // The inbox finds the message by the reply's own text, as its turn
        // logged it (`Replied`), not by the lines drawn for the platform. A
        // line the turn said along the way (`Said`) answers no message and
        // marks nothing.
        if let Err(e) = endpoint
            .inbox
            .replied(
                endpoint.name(),
                &bot,
                &reply_to.user,
                &session,
                &out.reply.text,
                sent,
            )
            .await
        {
            eprintln!(
                "http: {}: could not record a reply on session {} ({e}); its message is sent \
                 again after a restart",
                endpoint.name(),
                session.masked(),
            );
        }
    }
}

/// `GET /hooks/<platform>`: the handshake a platform does once, before it
/// will deliver anything. It carries no credential of ours and is answered
/// from the adapter or not at all.
pub(crate) fn verification(serve: &Arc<Serve>, request: &Request, peer: SocketAddr) -> Response {
    let Some(endpoint) = endpoint_for(serve, request) else {
        return Response::refused(404);
    };
    let Some(platform) = endpoint.open_adapter() else {
        return Response::refused(404);
    };
    match platform.verification(&|key| request.query(key)) {
        Some(echo) => Response::text(200, echo),
        None => {
            eprintln!(
                "http: {peer}: refused a {} verification (no challenge, or the wrong token)",
                endpoint.name()
            );
            Response::refused(403)
        }
    }
}

/// `POST /hooks/<platform>`: one delivery, which may be a batch.
pub(crate) async fn delivery(serve: &Arc<Serve>, request: &Request, peer: SocketAddr) -> Response {
    let Some(endpoint) = endpoint_for(serve, request) else {
        return Response::refused(404);
    };
    let Some(platform) = endpoint.open_adapter() else {
        endpoint.refused_while_closed(peer);
        return Response::refused(404);
    };
    // Over the bytes as they arrived, before anything is parsed.
    let mut arrivals = match platform.accept(&request.headers, &request.body) {
        Ok(arrivals) => arrivals,
        Err(rejected) => {
            eprintln!(
                "http: {peer}: refused a {} delivery ({rejected})",
                endpoint.name()
            );
            // One flat refusal: which of signature, shape or account it was
            // belongs in the log and not in the answer.
            return Response::refused(403);
        }
    };
    // A batch may be out of order; per-session ordering downstream can only
    // preserve the order it is handed.
    arrivals.sort_by_key(|a| a.at);

    // What is kept is the customer's and the business's ids, never the
    // session (worked out when the row is taken) or a token.
    let batch: Vec<InboxMessage> = arrivals
        .iter()
        .map(|a| InboxMessage {
            bot: a.bot.clone(),
            message_id: a.message_id.clone(),
            from: InboxFrom::Platform {
                platform: endpoint.name().to_string(),
                customer: a.reply_to.user.clone(),
                phone: a.reply_to.phone.clone(),
                business: a.reply_to.from.clone(),
            },
            text: a.text.clone(),
            answer: None,
            at: a.at,
        })
        .collect();
    // A retry, or a message repeated inside one batch, is stored once: the
    // platform wants a 200 for it and nothing else.
    let stored = match endpoint
        .inbox
        .receive(&batch, Timestamp(nscore::now_ms()))
        .await
    {
        Ok(stored) => stored,
        Err(e) => {
            eprintln!(
                "http: {peer}: could not store a {} delivery ({e}); asking the platform to retry",
                endpoint.name()
            );
            // Nothing was stored, so the retry is the only copy: take it.
            return Response::refused(503);
        }
    };
    endpoint.wake(arrivals.iter().map(|a| a.bot.as_str()));
    // 200 now; the turn answers over the platform's API in its own time.
    Response::json(200, &serde_json::json!({ "accepted": stored }))
}

fn endpoint_for(serve: &Arc<Serve>, request: &Request) -> Option<Arc<PlatformEndpoint>> {
    let name = request
        .path()
        .strip_prefix(crate::server::HOOKS_PREFIX)?
        .trim_end_matches('/');
    serve.platforms.get(name).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WhatsApp plan W1. The first refusal is a line at once; after that a
    /// count, at most once a minute; opening again starts over.
    #[test]
    fn a_delivery_to_a_closed_webhook_is_logged_and_counted() {
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let mut refusals = Refusals::default();
        let first = Some(RefusalLine::First);
        assert_eq!(refusals.note(at(0)), first, "the first is logged at once");
        assert_eq!(refusals.note(at(10)), None);
        assert_eq!(refusals.note(at(59)), None);
        assert_eq!(
            refusals.note(at(60)),
            Some(RefusalLine::Count(3)),
            "a count a minute later"
        );
        assert_eq!(refusals.note(at(61)), None);
        assert_eq!(refusals.note(at(200)), Some(RefusalLine::Count(2)));
        assert_eq!(
            refusals.note(at(300)),
            Some(RefusalLine::Count(1)),
            "one later refusal is a count, not a first"
        );
        // What `open_with` does.
        refusals = Refusals::default();
        assert_eq!(refusals.note(at(301)), first);
    }
}
