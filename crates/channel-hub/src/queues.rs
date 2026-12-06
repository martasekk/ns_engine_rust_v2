//! One inbound queue per company.
//!
//! Nothing outside this module reaches the queue map: a company's queue is
//! made by [`Hub::open`], which hands its receiving end to the one
//! [`TenantChannel`] that drains it, and messages go in through
//! [`Hub::sender_for`].

use std::sync::atomic::Ordering;
use std::sync::Arc;

use nscore::Incoming;
use tokio::sync::mpsc;

use crate::hub::Hub;
use crate::tenant::TenantChannel;

/// Messages waiting for one company's engine, across every way in to that
/// company. Full means those reading tasks stop reading until it drains —
/// backpressure, never a drop, and never a company's flood held against
/// another's queue.
pub const INBOUND_DEPTH: usize = 64;

/// One company's queue, as the hub keeps it: the sending end. The receiving
/// end belongs to the company's [`TenantChannel`] from the moment the queue
/// is opened, so once that channel is dropped every send fails and
/// [`Hub::hand_over`] reports the caller finished with.
pub(crate) struct Queue {
    pub(crate) tx: mpsc::Sender<Incoming>,
}

impl Hub {
    /// Makes this company's queue and returns the channel its engine drains
    /// it through. Call it once per company, before any way in serves.
    ///
    /// `None` when the hub is shut down, or when this company's queue was
    /// already opened: a company has one engine, and two drains of one queue
    /// would split its conversation in half.
    pub fn open(&self, tenant: &str) -> Option<Arc<TenantChannel>> {
        let mut queues = self.queues();
        // Under the lock, as the shutdown clears the map under it too: a
        // queue made after that clear would be one nothing will ever fill.
        if self.closed.load(Ordering::SeqCst) || queues.contains_key(tenant) {
            return None;
        }
        let (tx, rx) = mpsc::channel(INBOUND_DEPTH);
        queues.insert(tenant.to_string(), Queue { tx });
        drop(queues);
        Some(Arc::new(TenantChannel::new(self.me(), rx)))
    }

    /// The sender for this company's queue. Look it up per message and
    /// never hold it: a caller blocked on a full queue is then blocked on
    /// that company's queue as it stands now, so a flood delays that
    /// company's own callers and nothing else. It is a map lookup and a
    /// clone under an uncontended lock, against a turn that takes seconds.
    ///
    /// `None` once the hub is shut down, or when no queue was
    /// [opened](Self::open) for this company: either way nothing would read
    /// what went in.
    pub fn sender_for(&self, tenant: &str) -> Option<mpsc::Sender<Incoming>> {
        let queues = self.queues();
        if self.closed.load(Ordering::SeqCst) {
            return None;
        }
        queues.get(tenant).map(|queue| queue.tx.clone())
    }
}

#[cfg(test)]
mod tests {
    use nscore::{Channel, SessionId};

    use crate::hub::Hub;

    /// A company's queue exists because it was opened, once, and nowhere
    /// else: a second open, or a sender for a company never opened, is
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
}
