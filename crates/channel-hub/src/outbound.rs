//! Which sinks hold each session, and the one way a reply reaches them.
//!
//! Nothing outside this module reaches the sink map: [`deliver`] is the only
//! way to a sink, so "a reply goes to every window on its session, and a
//! peer that has stopped reading loses its own" is one function rather than
//! a rule to remember.
//!
//! A *sink* is deliberately less than a connection. It is a bounded queue of
//! replies and nothing else, so a browser's WebSocket, a desktop app's TCP
//! socket and the task that posts a reply back to WhatsApp are the same thing
//! here. The ingress that attached it decides what a reply becomes on its own
//! wire: its text and the elements it can draw, or the text fallback in the
//! company's own words for one that draws none (chat-elements plan).

use std::sync::Arc;

use nscore::chat::{Labels, Reply};
use nscore::SessionId;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

use crate::hub::Hub;

/// Replies waiting to be written to one window. Full means that peer has
/// stopped reading; further replies are logged and dropped, as for a peer
/// that has gone.
pub const OUTBOUND_DEPTH: usize = 64;

/// One reply on its way to the windows of its session: the reply, and the
/// company's own words for drawing it as text (`Reply::fallback_text`), which
/// an ingress that draws no elements needs and the reply does not carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub reply: Reply,
    pub labels: Labels,
}

impl Outgoing {
    /// A reply of text alone, in the default words.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            reply: Reply::text(text.into()),
            labels: Labels::default(),
        }
    }
}

pub(crate) struct Sink {
    pub(crate) id: u64,
    pub(crate) tx: mpsc::Sender<Arc<Outgoing>>,
}

/// One window's claim on a session, released when it is dropped.
///
/// Holding this is what makes a session reachable. Dropping it removes that
/// one sink and leaves every other window on the same session alone, which
/// is the whole of "a second tab is not an impostor" (runtime plan
/// Phase 5, hazard H7) — and it is a guard rather than a method pair so that
/// a connection task ending on any path, including a panic, still lets go.
pub struct SinkHandle {
    pub(crate) hub: Arc<Hub>,
    pub(crate) session: SessionId,
    pub(crate) id: u64,
}

impl SinkHandle {
    /// How many windows hold this session, this one included. An ingress
    /// logs it; nothing depends on it.
    pub fn holders(&self) -> usize {
        self.hub.sinks().get(&self.session).map_or(0, Vec::len)
    }

    pub fn session(&self) -> &SessionId {
        &self.session
    }
}

impl Drop for SinkHandle {
    fn drop(&mut self) {
        // The missed replies this window was given and did not report wait
        // for the next one.
        self.hub.release_claims(self.id);
        let mut map = self.hub.sinks();
        if let Some(holders) = map.get_mut(&self.session) {
            holders.retain(|s| s.id != self.id);
            // A session with no holder has no entry at all: the map is the
            // set of reachable sessions, not a record of every session that
            // ever spoke.
            if holders.is_empty() {
                map.remove(&self.session);
            }
        }
    }
}

impl Hub {
    /// Attaches one window to a session and hands back the receiver its
    /// replies will arrive on.
    ///
    /// Joining, not taking over: the sinks already there keep their
    /// receivers, and so their windows. The caller drains the receiver and
    /// holds the [`SinkHandle`] for exactly as long as it can write.
    ///
    /// A session [released](Self::release_session) gets no sink: the
    /// receiver handed back has already ended, so the window closes at once,
    /// and the handle holds nothing.
    pub fn attach(&self, session: &SessionId) -> (SinkHandle, mpsc::Receiver<Arc<Outgoing>>) {
        let (tx, rx) = mpsc::channel(OUTBOUND_DEPTH);
        let id = self.next_sink_id();
        let mut sinks = self.sinks();
        // Under the sinks lock, as `release_session` records the session
        // under it: an attach is wholly before a release or wholly after.
        if self.is_released(session) {
            // The only sender goes, so the receiver reports the end.
            drop(tx);
        } else {
            sinks
                .entry(session.clone())
                .or_default()
                .push(Sink { id, tx });
        }
        drop(sinks);
        (
            SinkHandle {
                hub: self.me(),
                session: session.clone(),
                id,
            },
            rx,
        )
    }

    /// How many sinks hold each of `sessions` now, in that order: 0 for one
    /// nobody holds (page plan 3j). A sink is a chat window or socket, or a
    /// platform's reply path (WhatsApp and Telegram keep one for an hour
    /// after their customer last wrote); which of those a count means is
    /// the reader's to tell by the session's channel. One lock, once.
    pub fn holders(&self, sessions: &[SessionId]) -> Vec<usize> {
        let sinks = self.sinks();
        sessions
            .iter()
            .map(|session| sinks.get(session).map_or(0, Vec::len))
            .collect()
    }

    /// Ends every window holding `session` and keeps any other from
    /// attaching to it again, for a conversation its customer closed
    /// (conversations plan 3e, Q13). Each sink is dropped, so each window's
    /// receiver ends and its connection closes; from now on
    /// [`attach`](Self::attach) gives the session no sink and
    /// [`take_in`](Self::take_in) refuses it ([`TakeInError::Released`]).
    /// A reply for it still goes to its log, and to no window. Returns how
    /// many sinks were dropped.
    ///
    /// [`TakeInError::Released`]: crate::TakeInError::Released
    pub fn release_session(&self, session: &SessionId) -> usize {
        let mut sinks = self.sinks();
        self.released().insert(session.clone());
        let dropped = sinks.remove(session).unwrap_or_default();
        drop(sinks);
        // Dropped outside the lock: each is a sender, and what its window
        // does when its receiver ends is that window's.
        dropped.len()
    }
}

/// One reply to every window holding its session, whichever company asked
/// for it and whichever way in each window came. Returns how many windows
/// took it: zero means nobody will see this reply, which the caller reports
/// rather than this function guessing what that costs.
pub(crate) fn deliver(hub: &Hub, session: &SessionId, out: Arc<Outgoing>) -> usize {
    // Cloned out from under the lock: the lock is a std one, and what
    // follows is per window.
    let holders: Vec<mpsc::Sender<Arc<Outgoing>>> = hub
        .sinks()
        .get(session)
        .map(|v| v.iter().map(|s| s.tx.clone()).collect())
        .unwrap_or_default();
    if holders.is_empty() {
        eprintln!(
            "hub: no window holds session {}; the reply is in the log only",
            session.masked()
        );
        return 0;
    }
    // One queue per window, and `try_send` on each: a peer that has stopped
    // reading loses this reply and delays neither `send` nor the other
    // windows on its session.
    let mut took = 0;
    for tx in holders {
        match tx.try_send(out.clone()) {
            Ok(()) => took += 1,
            Err(e) => {
                let why = match e {
                    TrySendError::Full(_) => "has stopped reading",
                    TrySendError::Closed(_) => "has gone",
                };
                eprintln!(
                    "hub: a window holding session {} {why}; the reply is in the log only \
                 for that window",
                    session.masked()
                );
            }
        }
    }
    took
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (B3) One panic while an ingress held the sink lock must not take
    /// every later reply with it. Before the recovery this `deliver`
    /// panicked on the poison, and with one hub behind every company it
    /// would do so for all of them rather than for one task.
    #[tokio::test]
    async fn a_poisoned_sink_lock_still_delivers() {
        let hub = Hub::new();
        let _open = hub.ingress();
        let session = SessionId("s".into());
        let (_held, mut rx) = hub.attach(&session);

        let poisoner = hub.clone();
        let panicked = std::thread::spawn(move || {
            let _held = poisoner.sinks.lock().expect("clean until this panic");
            panic!("a task panicked holding the sink lock");
        });
        assert!(panicked.join().is_err(), "the thread panicked holding it");
        assert!(hub.sinks.is_poisoned(), "the lock is poisoned");

        deliver(&hub, &session, Arc::new(Outgoing::text("after the panic")));
        assert_eq!(
            rx.try_recv().ok().map(|o| o.reply.text.clone()).as_deref(),
            Some("after the panic")
        );
    }

    /// Two windows on one session both hear the reply, and the one that
    /// leaves takes only its own entry with it.
    #[tokio::test]
    async fn a_window_that_leaves_takes_only_its_own_sink() {
        let hub = Hub::new();
        let _open = hub.ingress();
        let session = SessionId("acme/web/u1".into());
        let (first, mut a) = hub.attach(&session);
        let (second, mut b) = hub.attach(&session);
        assert_eq!(first.holders(), 2, "both windows hold it");

        deliver(&hub, &session, Arc::new(Outgoing::text("to both")));
        assert_eq!(
            a.try_recv().ok().map(|o| o.reply.text.clone()).as_deref(),
            Some("to both")
        );
        assert_eq!(
            b.try_recv().ok().map(|o| o.reply.text.clone()).as_deref(),
            Some("to both")
        );

        drop(first);
        assert_eq!(second.holders(), 1, "the other window still holds it");
        deliver(&hub, &session, Arc::new(Outgoing::text("to the one left")));
        assert_eq!(
            b.try_recv().ok().map(|o| o.reply.text.clone()).as_deref(),
            Some("to the one left")
        );

        drop(second);
        assert!(
            hub.sinks().get(&session).is_none(),
            "no holder, no entry at all"
        );
    }

    /// K5b (Q13): releasing a session ends every window on it, and only on
    /// it: another conversation of the same customer still hears its reply.
    #[tokio::test]
    async fn releasing_a_session_ends_its_windows_and_no_other() {
        let hub = Hub::new();
        let _open = hub.ingress();
        let c1 = SessionId("acme/web/u1/c1".into());
        let c2 = SessionId("acme/web/u1/c2".into());
        let (_a, mut a) = hub.attach(&c1);
        let (_b, mut b) = hub.attach(&c1);
        let (_other, mut other) = hub.attach(&c2);

        assert_eq!(hub.release_session(&c1), 2, "both windows on c1");
        assert!(
            matches!(a.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)),
            "the first window's sink ended"
        );
        assert!(
            matches!(b.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)),
            "the second window's sink ended"
        );
        assert_eq!(deliver(&hub, &c1, Arc::new(Outgoing::text("late"))), 0);
        assert_eq!(deliver(&hub, &c2, Arc::new(Outgoing::text("to c2"))), 1);
        assert_eq!(
            other
                .try_recv()
                .ok()
                .map(|o| o.reply.text.clone())
                .as_deref(),
            Some("to c2")
        );
    }

    /// K5b, hazard 5: a hello resolved before the close and attached after
    /// it gets no sink: its receiver has already ended, and a reply on the
    /// session reaches nobody.
    #[tokio::test]
    async fn a_window_attached_after_the_release_gets_no_sink() {
        let hub = Hub::new();
        let _open = hub.ingress();
        let c1 = SessionId("acme/web/u1/c1".into());
        assert_eq!(hub.release_session(&c1), 0, "nobody held it");

        let (late, mut rx) = hub.attach(&c1);
        assert_eq!(late.holders(), 0);
        assert!(
            matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)),
            "ended at once"
        );
        assert!(hub.sinks().get(&c1).is_none(), "no entry was made");
        assert_eq!(deliver(&hub, &c1, Arc::new(Outgoing::text("late"))), 0);
    }

    /// Page plan 3j: the page's count of open windows is each session's
    /// sinks now, in the order asked, 0 for one nobody holds; a window that
    /// leaves is no longer counted.
    #[tokio::test]
    async fn holders_counts_each_session_s_sinks_in_the_order_asked() {
        let hub = Hub::new();
        let _open = hub.ingress();
        let c1 = SessionId("acme/web/u1/c1".into());
        let c2 = SessionId("acme/web/u1/c2".into());
        let nobody = SessionId("acme/web/u2".into());
        let (first, _a) = hub.attach(&c1);
        let (_second, _b) = hub.attach(&c1);
        let (_other, _c) = hub.attach(&c2);

        assert_eq!(
            hub.holders(&[nobody.clone(), c1.clone(), c2.clone()]),
            [0, 2, 1]
        );
        drop(first);
        assert_eq!(hub.holders(&[c1, c2, nobody]), [1, 1, 0]);
        assert!(hub.holders(&[]).is_empty());
    }

    /// K5b, hazard 7: a window's handle dropped after its session was
    /// released finds nothing to remove, and leaves the windows of another
    /// session alone.
    #[tokio::test]
    async fn a_handle_dropped_after_the_release_finds_nothing() {
        let hub = Hub::new();
        let _open = hub.ingress();
        let c1 = SessionId("acme/web/u1/c1".into());
        let c2 = SessionId("acme/web/u1/c2".into());
        let (released, _rx) = hub.attach(&c1);
        let (kept, mut other) = hub.attach(&c2);
        assert_eq!(hub.release_session(&c1), 1);

        drop(released);
        assert!(hub.sinks().get(&c1).is_none(), "nothing came back");
        assert_eq!(kept.holders(), 1, "c2's window still holds it");
        assert_eq!(deliver(&hub, &c2, Arc::new(Outgoing::text("still"))), 1);
        assert_eq!(
            other
                .try_recv()
                .ok()
                .map(|o| o.reply.text.clone())
                .as_deref(),
            Some("still")
        );
    }
}
