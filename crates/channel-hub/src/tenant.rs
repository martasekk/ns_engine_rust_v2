//! One company's side of the hub: the channel its engine drains.

use std::sync::Arc;

use async_trait::async_trait;
use nscore::{Channel, ChannelError, Incoming, SessionId};
use tokio::sync::{mpsc, Mutex};

use crate::hub::Hub;
use crate::outbound::{deliver, Outgoing};

/// The engine's side of one company: its own inbound queue, and the one sink
/// map every reply goes back through — sessions are unique across companies
/// by construction (`nsidentity` shapes them `<tenant>/<channel>/<subject>`),
/// so one map cannot cross a reply from one company into another.
pub struct TenantChannel {
    hub: Arc<Hub>,
    /// One `recv` at a time, as the dispatcher guarantees; the lock is what
    /// lets the trait's `&self` hold.
    inbound: Mutex<mpsc::Receiver<Incoming>>,
}

impl TenantChannel {
    /// The only way to one of these, so a company's receiver is reachable
    /// from nowhere but here: [`Hub::open`] hands over the receiving end of
    /// the queue it just made and keeps none of it.
    pub(crate) fn new(hub: Arc<Hub>, inbound: mpsc::Receiver<Incoming>) -> Self {
        Self {
            hub,
            inbound: Mutex::new(inbound),
        }
    }
}

#[async_trait]
impl Channel for TenantChannel {
    /// This company's messages and no other's, whichever way in they
    /// arrived by. `Closed` once the hub has shut down *and* this queue has
    /// drained: the shutdown clears the queues, which drops the senders,
    /// which is what ends this — so a message already queued is still
    /// delivered.
    async fn recv(&self) -> Result<Incoming, ChannelError> {
        self.inbound
            .lock()
            .await
            .recv()
            .await
            .ok_or(ChannelError::Closed)
    }

    async fn send(&self, session: &SessionId, text: &str) -> Result<(), ChannelError> {
        deliver(&self.hub, session, Arc::new(Outgoing::text(text)));
        Ok(())
    }

    /// The reply whole, with the company's words for drawing it as text: each
    /// window's ingress draws the elements it can (chat-elements plan).
    async fn send_reply(
        &self,
        session: &SessionId,
        reply: &nscore::chat::Reply,
        labels: &nscore::chat::Labels,
    ) -> Result<(), ChannelError> {
        let out = Outgoing {
            reply: reply.clone(),
            labels: labels.clone(),
        };
        deliver(&self.hub, session, Arc::new(out));
        Ok(())
    }
}
