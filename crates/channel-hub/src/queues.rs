//! One inbound queue per bot.
//!
//! Nothing outside this module reaches the queue map: a bot's queue is
//! made by [`Hub::open`], which hands its receiving end to the one
//! [`BotChannel`] that drains it, and messages go in through
//! [`Hub::sender_for`].

use std::sync::atomic::Ordering;
use std::sync::Arc;

use nscore::Incoming;
use tokio::sync::mpsc;

use crate::bot::BotChannel;
use crate::hub::Hub;

/// Messages waiting for one bot's engine, across every way in to that
/// bot. Full means those reading tasks stop reading until it drains —
/// backpressure, never a drop, and never a bot's flood held against
/// another's queue.
pub const INBOUND_DEPTH: usize = 64;

/// One bot's queue, as the hub keeps it: the sending end. The receiving
/// end belongs to the bot's [`BotChannel`] from the moment the queue
/// is opened, so once that channel is dropped every send fails and
/// [`Hub::hand_over`] reports the caller finished with.
pub(crate) struct Queue {
    pub(crate) tx: mpsc::Sender<Incoming>,
}

impl Hub {
    /// Makes this bot's queue and returns the channel its engine drains
    /// it through. Call it once per bot, before any way in serves.
    ///
    /// `None` when the hub is shut down, or when this bot's queue was
    /// already opened: a bot has one engine, and two drains of one queue
    /// would split its conversation in half.
    pub fn open(&self, bot: &str) -> Option<Arc<BotChannel>> {
        let mut queues = self.queues();
        // Under the lock, as the shutdown clears the map under it too: a
        // queue made after that clear would be one nothing will ever fill.
        if self.closed.load(Ordering::SeqCst) || queues.contains_key(bot) {
            return None;
        }
        let (tx, rx) = mpsc::channel(INBOUND_DEPTH);
        queues.insert(bot.to_string(), Queue { tx });
        drop(queues);
        Some(Arc::new(BotChannel::new(self.me(), bot.to_string(), rx)))
    }

    /// The sender for this bot's queue. Look it up per message and
    /// never hold it: a caller blocked on a full queue is then blocked on
    /// that bot's queue as it stands now, so a flood delays that
    /// bot's own callers and nothing else. It is a map lookup and a
    /// clone under an uncontended lock, against a turn that takes seconds.
    ///
    /// `None` once the hub is shut down, or when no queue was
    /// [opened](Self::open) for this bot: either way nothing would read
    /// what went in.
    pub fn sender_for(&self, bot: &str) -> Option<mpsc::Sender<Incoming>> {
        let queues = self.queues();
        if self.closed.load(Ordering::SeqCst) {
            return None;
        }
        queues.get(bot).map(|queue| queue.tx.clone())
    }

    /// Closes this bot's queue for new messages: from now on
    /// [`sender_for`](Self::sender_for) is `None` for it, as for a bot never
    /// opened. What is already in the queue, and what a sender taken before
    /// the close is still handing over (one parked on a full queue too), is
    /// still delivered; once that is drained and every such sender is gone,
    /// the bot's [`BotChannel`] reports `Closed`, as after the shutdown. The
    /// bot can then be [opened](Self::open) again, as a fresh queue.
    ///
    /// For a bot being removed: stop what feeds it, close its queue, and let
    /// its dispatcher run until `recv` reports `Closed`. False when the bot
    /// had no queue (never opened, already closed, or the hub shut down).
    pub fn close_queue(&self, bot: &str) -> bool {
        // Dropping the hub's sender is the whole close: the channel ends
        // when its last sender does, and the clones handed out before this
        // still deliver.
        self.queues().remove(bot).is_some()
    }
}

#[cfg(test)]
mod tests {
    use nscore::{Channel, SessionId};

    use crate::hub::Hub;

    /// A bot's queue exists because it was opened, once, and nowhere
    /// else: a second open, or a sender for a bot never opened, is
    /// nothing, and after the shutdown nothing can be opened.
    #[tokio::test]
    async fn a_queue_is_opened_once_and_only_by_open() {
        let hub = Hub::new();
        let _ingress = hub.ingress();
        assert!(
            hub.sender_for("acme").is_none(),
            "no queue for a company nobody opened"
        );
        let acme = hub.open("acme").expect("an open hub opens a queue");
        assert!(hub.open("acme").is_none(), "one engine per queue");

        let tx = hub.sender_for("acme").expect("the opened queue");
        let session = SessionId("acme/tcp/alice".into());
        assert!(
            hub.hand_over(&tx, nscore::Incoming::text(session.clone(), "hi".into()))
                .await
        );
        let got = tokio::time::timeout(std::time::Duration::from_secs(5), acme.recv())
            .await
            .expect("in time")
            .expect("the message arrives");
        assert_eq!(got.session, session);
        assert_eq!(got.text, "hi");

        hub.shutdown();
        assert!(hub.open("globex").is_none(), "nothing opens after shutdown");
    }

    const T: std::time::Duration = std::time::Duration::from_secs(5);

    fn hi(n: usize) -> nscore::Incoming {
        nscore::Incoming::text(SessionId("acme/tcp/alice".into()), format!("m{n}"))
    }

    /// S3. A removed bot's queue is closed with a sender parked on it full:
    /// every message already in it, and the parked one, still reaches the
    /// bot's channel, in order, and only then does `recv` report `Closed`.
    #[tokio::test]
    async fn a_closed_queue_drains_what_it_had_and_its_parked_sender_then_reports_closed() {
        let hub = Hub::new();
        let _ingress = hub.ingress();
        let acme = hub.open("acme").expect("an open hub opens a queue");
        let tx = hub.sender_for("acme").expect("the opened queue");
        for n in 0..super::INBOUND_DEPTH {
            assert!(hub.hand_over(&tx, hi(n)).await, "room for {n}");
        }
        let parked = {
            let hub = hub.clone();
            tokio::spawn(async move { hub.hand_over(&tx, hi(super::INBOUND_DEPTH)).await })
        };
        // Let the sender reach the full queue and park there.
        tokio::task::yield_now().await;
        assert!(!parked.is_finished(), "the queue is full, so it waits");

        assert!(hub.close_queue("acme"));
        for n in 0..=super::INBOUND_DEPTH {
            let got = tokio::time::timeout(T, acme.recv())
                .await
                .expect("in time")
                .expect("still delivered after the close");
            assert_eq!(got.text, format!("m{n}"));
        }
        assert!(
            tokio::time::timeout(T, parked)
                .await
                .expect("in time")
                .expect("no panic"),
            "the parked sender got through"
        );
        let end = tokio::time::timeout(T, acme.recv()).await.expect("in time");
        assert!(
            matches!(end, Err(nscore::ChannelError::Closed)),
            "drained and no sender left: {end:?}"
        );
    }

    /// After the close a sender for the bot is refused, as for a bot never
    /// opened, and a second close finds nothing.
    #[tokio::test]
    async fn a_closed_queue_refuses_new_senders() {
        let hub = Hub::new();
        let _ingress = hub.ingress();
        let _acme = hub.open("acme").expect("an open hub opens a queue");
        assert!(hub.close_queue("acme"));
        assert!(hub.sender_for("acme").is_none());
        assert!(!hub.close_queue("acme"), "nothing left to close");
    }

    /// A re-added bot: its id opens again as a fresh queue, which takes
    /// messages while the old channel stays closed.
    #[tokio::test]
    async fn a_closed_bot_id_can_be_opened_again() {
        let hub = Hub::new();
        let _ingress = hub.ingress();
        let old = hub.open("acme").expect("an open hub opens a queue");
        assert!(hub.close_queue("acme"));
        let new = hub.open("acme").expect("the closed id opens again");

        let tx = hub.sender_for("acme").expect("the new queue");
        assert!(hub.hand_over(&tx, hi(1)).await);
        drop(tx);
        let got = tokio::time::timeout(T, new.recv())
            .await
            .expect("in time")
            .expect("the new queue delivers");
        assert_eq!(got.text, "m1");
        let end = tokio::time::timeout(T, old.recv()).await.expect("in time");
        assert!(matches!(end, Err(nscore::ChannelError::Closed)), "{end:?}");
    }
}
