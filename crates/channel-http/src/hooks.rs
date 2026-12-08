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

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nschannel_hub::{Hub, SinkHandle};
use nscore::{Inbox, InboxMessage, Sent, SessionId, Timestamp};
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

/// One platform, as a shard serves it: the adapter, the way out, and the
/// inbox its messages wait in.
pub struct PlatformEndpoint {
    pub(crate) platform: Arc<dyn Platform>,
    transport: Arc<dyn ReplyTransport>,
    pub(crate) inbox: Arc<dyn Inbox>,
    /// One entry per conversation with a reply path open.
    open: Mutex<HashMap<SessionId, ReplyPath>>,
    /// The wakeup of each bot's pump, made by `start`.
    pub(crate) pumps: Mutex<HashMap<String, Arc<Notify>>>,
    /// Set once `start` has started the daily trim, so it runs once.
    pub(crate) trimming: AtomicBool,
}

/// A session's way back to a platform: the sink the hub delivers into, and
/// the task turning what arrives there into API calls.
struct ReplyPath {
    /// Held, because dropping it is what releases the sink.
    _sink: SinkHandle,
    last: Instant,
}

impl PlatformEndpoint {
    pub fn new(
        platform: Arc<dyn Platform>,
        transport: Arc<dyn ReplyTransport>,
        inbox: Arc<dyn Inbox>,
    ) -> Arc<PlatformEndpoint> {
        Arc::new(PlatformEndpoint {
            platform,
            transport,
            inbox,
            open: Mutex::new(HashMap::new()),
            pumps: Mutex::new(HashMap::new()),
            trimming: AtomicBool::new(false),
        })
    }

    pub fn name(&self) -> &str {
        self.platform.name()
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
            match self
                .platform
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
    match endpoint.platform.verification(&|key| request.query(key)) {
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
    // Over the bytes as they arrived, before anything is parsed.
    let mut arrivals = match endpoint.platform.accept(&request.headers, &request.body) {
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
            platform: endpoint.name().to_string(),
            bot: a.bot.clone(),
            message_id: a.message_id.clone(),
            customer: a.reply_to.user.clone(),
            phone: a.reply_to.phone.clone(),
            business: a.reply_to.from.clone(),
            text: a.text.clone(),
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
