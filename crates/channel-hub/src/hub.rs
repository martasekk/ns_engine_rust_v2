//! The state every way in shares, and the one thing that ends them all.
//!
//! A field here belongs to the module that owns what it holds: the sink map
//! to [`crate::outbound`], the queues to [`crate::queues`]. This file is where they sit together, where a poisoned
//! lock is recovered from rather than propagated, and where the shutdown is
//! counted — because with two ingresses on one hub, "the listener was
//! dropped" is no longer a sentence about one socket.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use nscore::{Inbox, Incoming, SessionId};
use tokio::sync::futures::Notified;
use tokio::sync::{mpsc, Notify};

use crate::missed::Claims;
use crate::outbound::Sink;
use crate::queues::Queue;

/// One process's meeting point: every company's queue, every session's
/// windows, and the shutdown all of them observe.
pub struct Hub {
    /// This hub, as the things it hands out hold it. Set by `new`, and the
    /// only thing in here that is not state.
    me: std::sync::Weak<Hub>,
    /// Which sinks hold each session, and the way to write to each. A
    /// session with no holder has no entry at all.
    pub(crate) sinks: StdMutex<HashMap<SessionId, Vec<Sink>>>,
    /// The sessions [`Hub::release_session`] released: closed
    /// conversations, which no window attaches to and no message is taken
    /// in for again. Changed and read for `attach` only while the sinks lock
    /// is held (sinks, then this), so an attach is either before a release
    /// (and its sink is dropped by it) or after (and gets none).
    ///
    /// shortcut: the set lives as long as the process (a few bytes per
    /// close); after a restart the registry refuses at the hello. Upgrade if
    /// closes ever number in millions.
    pub(crate) released: StdMutex<HashSet<SessionId>>,
    /// One queue per company, made by [`Hub::open`] at startup and cleared
    /// by the shutdown.
    pub(crate) queues: StdMutex<HashMap<String, Queue>>,
    /// Numbers sinks, so a window that goes removes its own entry and
    /// leaves the others holding the same session alone.
    next_sink: AtomicU64,
    /// How many ways in are open. The last one closed is the shutdown: a
    /// shard with a socket and a webhook endpoint must not stop serving
    /// either because the other was dropped.
    ingresses: AtomicUsize,
    /// Shutdown, read before every await that could otherwise block for
    /// ever: an accept, a read, a send into a full queue. Set before the
    /// notify, and every waiter registers on the notify before it reads the
    /// flag, so neither order loses the wakeup.
    pub(crate) closed: AtomicBool,
    pub(crate) shutdown: Notify,
    /// Where session messages are stored before they run (one-process plan
    /// 3f). `None` for a hub that hands them straight to the queue (the
    /// terminal, tests).
    pub(crate) inbox: Option<Arc<dyn Inbox>>,
    /// One session pump per bot, each with the wake it waits on. A stopped
    /// pump leaves at once; one that ends on its own removes only its own
    /// entry (`crate::inbox`).
    pub(crate) session_pumps: StdMutex<HashMap<String, Arc<Notify>>>,
    /// Numbers the message ids the hub mints, with the receive time.
    pub(crate) next_minted: AtomicU64,
    /// Set once the first session pump has started the daily trim.
    pub(crate) trimming: AtomicBool,
    /// Replies per session between their delivery and their inbox mark
    /// (`crate::missed`).
    pub(crate) replying: StdMutex<HashMap<SessionId, usize>>,
    /// Woken each time one of those replies is marked.
    pub(crate) replied_wake: Notify,
    /// Missed replies listed to a window and not yet reported.
    pub(crate) claims: StdMutex<Claims>,
}

impl Hub {
    /// A hub with no inbox: a message is handed straight to its bot's
    /// queue, as before the one-process plan.
    pub fn new() -> Arc<Hub> {
        Self::build(None)
    }

    /// A hub that stores every session message in `inbox` before it runs
    /// ([`Hub::take_in`]) and hands it over through a session pump per bot
    /// ([`Hub::start_session_pump`]); a reply then marks its row.
    pub fn with_inbox(inbox: Arc<dyn Inbox>) -> Arc<Hub> {
        Self::build(Some(inbox))
    }

    fn build(inbox: Option<Arc<dyn Inbox>>) -> Arc<Hub> {
        // Cyclic because two of the things a hub hands out hold it: a bot
        // channel, which delivers replies through the sink map, and a sink
        // handle, which removes its own entry. Keeping the reference here
        // rather than asking every caller for `&Arc<Self>` keeps `open` and
        // `attach` callable on a plain `&Hub`.
        Arc::new_cyclic(|me| Hub {
            me: me.clone(),
            sinks: StdMutex::new(HashMap::new()),
            released: StdMutex::new(HashSet::new()),
            queues: StdMutex::new(HashMap::new()),
            next_sink: AtomicU64::new(0),
            ingresses: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
            shutdown: Notify::new(),
            inbox,
            session_pumps: StdMutex::new(HashMap::new()),
            next_minted: AtomicU64::new(0),
            trimming: AtomicBool::new(false),
            replying: StdMutex::new(HashMap::new()),
            replied_wake: Notify::new(),
            claims: StdMutex::new(Claims::default()),
        })
    }

    /// Registers one way in. Hold the handle for as long as that ingress
    /// serves: dropping the last one shuts the hub down, which is how a
    /// dropped listener has always been this process's shutdown.
    pub fn ingress(&self) -> Ingress {
        self.ingresses.fetch_add(1, Ordering::SeqCst);
        Ingress { hub: self.me() }
    }

    /// This hub as an owning handle. Never `None`: the only moments the
    /// weak reference cannot be upgraded are inside `new`, before anyone has
    /// the hub, and inside its drop, after the last holder let go.
    pub(crate) fn me(&self) -> Arc<Hub> {
        self.me
            .upgrade()
            .expect("the hub outlives what it hands out")
    }

    /// True once every ingress has gone, or once [`shutdown`](Self::shutdown)
    /// was called. Read *after* registering on [`notified`](Self::notified)
    /// and before any await that could otherwise park for ever.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// The shutdown wakeup. Register on it, enable it, *then* check
    /// [`is_closed`](Self::is_closed): in that order a shutdown on either
    /// side of the check is still seen.
    pub fn notified(&self) -> Notified<'_> {
        self.shutdown.notified()
    }

    /// Ends the hub: no queue can be opened or fed any more, every bot channel
    /// reports closed once it has drained what it already had, and every
    /// task parked on [`notified`](Self::notified) wakes.
    ///
    /// Called for you when the last [`Ingress`] is dropped. Calling it
    /// directly is for a shard that wants to stop while its sockets are
    /// still open.
    pub fn shutdown(&self) {
        let mut queues = self.queues();
        // Under the queues lock, because `open` and `sender_for` check the
        // flag under it too: a queue opened after this clear would be one
        // nothing will ever fill.
        self.closed.store(true, Ordering::SeqCst);
        queues.clear();
        drop(queues);
        self.shutdown.notify_waiters();
    }

    /// The sink map, whatever a panic elsewhere left behind. A panic while
    /// an ingress held this lock poisons it, and propagating that would turn
    /// one failed task into every later reply panicking — across every
    /// company, since one hub is behind all of them. The map is a table of
    /// senders and every update through it is a single insert or remove, so
    /// what a panic can leave is a value, never half of one.
    pub(crate) fn sinks(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, Vec<Sink>>> {
        self.sinks.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The released sessions, recovered from a poison as the other maps
    /// are: every update through it is one insert. Take it after the sinks
    /// lock when both are needed, never before.
    pub(crate) fn released(&self) -> std::sync::MutexGuard<'_, HashSet<SessionId>> {
        self.released.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// True once `session` was [released](Self::release_session).
    pub(crate) fn is_released(&self, session: &SessionId) -> bool {
        self.released().contains(session)
    }

    /// The queues, recovered from a poison for the same reason as
    /// [`sinks`](Self::sinks): one panicking task must not take every
    /// company's traffic with it.
    pub(crate) fn queues(&self) -> std::sync::MutexGuard<'_, HashMap<String, Queue>> {
        self.queues.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn next_sink_id(&self) -> u64 {
        self.next_sink.fetch_add(1, Ordering::SeqCst)
    }

    /// Hands one message to its company's queue, waiting while that queue is
    /// full — backpressure on that company's own callers, never a drop.
    /// False when the caller is finished with: the queue or the channel
    /// draining it has gone, or the hub is shutting down, which must not
    /// wait on a company nobody is draining.
    pub async fn hand_over(&self, tx: &mpsc::Sender<Incoming>, incoming: Incoming) -> bool {
        let mut shutdown = Box::pin(self.notified());
        shutdown.as_mut().enable();
        if self.is_closed() {
            return false;
        }
        tokio::select! {
            // Biased, so a message that has already been read off the wire
            // still lands when its queue has room: the shutdown ends what is
            // *waiting*, and what a bot channel already has it still
            // drains.
            biased;
            sent = tx.send(incoming) => sent.is_ok(),
            _ = &mut shutdown => false,
        }
    }
}

/// One way in, open. Dropping the last one is the shutdown.
///
/// It holds the hub rather than borrowing it so that an ingress can be
/// spawned onto a task of its own and still be the thing whose life the
/// shard's shutdown follows.
pub struct Ingress {
    hub: Arc<Hub>,
}

impl Ingress {
    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }
}

impl Drop for Ingress {
    fn drop(&mut self) {
        if self.hub.ingresses.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.hub.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shutdown is the *last* way in closing, not the first. Before the
    /// hub there was one listener and dropping it was the shutdown; a shard
    /// that serves a socket and a webhook endpoint must not lose the webhook
    /// because the socket was dropped.
    #[tokio::test]
    async fn the_last_ingress_out_shuts_the_hub_down() {
        let hub = Hub::new();
        let socket = hub.ingress();
        let webhook = hub.ingress();
        assert!(!hub.is_closed());
        drop(socket);
        assert!(!hub.is_closed(), "one way in left is still a way in");
        drop(webhook);
        assert!(hub.is_closed(), "none left is the shutdown");
    }

    /// One ingress behaves exactly as the single listener always did.
    #[tokio::test]
    async fn one_ingress_dropped_is_the_shutdown() {
        let hub = Hub::new();
        let only = hub.ingress();
        let _acme = hub.open("acme").expect("an open hub opens a queue");
        assert!(hub.sender_for("acme").is_some());
        drop(only);
        assert!(hub.is_closed());
        assert!(
            hub.sender_for("acme").is_none(),
            "no queue may be created after the clear"
        );
    }
}
