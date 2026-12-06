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

/// What a reply that reached no window is, to the engine. The reply is in
/// the session's log either way; the error is so the dispatcher hears that
/// nobody saw it — the window closed, or every window on the session has
/// stopped reading — rather than being told it went out.
fn reached(session: &SessionId, windows: usize) -> Result<(), ChannelError> {
    if windows == 0 {
        return Err(ChannelError::Io(format!(
            "no window took the reply for session {}",
            session.0
        )));
    }
    Ok(())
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
        reached(
            session,
            deliver(&self.hub, session, Arc::new(Outgoing::text(text))),
        )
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
        reached(session, deliver(&self.hub, session, Arc::new(out)))
    }
}

#[cfg(test)]
mod tests {
    use nscore::{Channel, SessionId};

    use crate::hub::Hub;
    use crate::outbound::OUTBOUND_DEPTH;

    /// A reply nobody saw is reported, not passed off as sent: no window on
    /// the session, or every window there full, is an error to the engine;
    /// one window that took it is enough.
    #[tokio::test]
    async fn a_reply_that_reaches_no_window_is_an_error() {
        let hub = Hub::new();
        let _ingress = hub.ingress();
        let acme = hub.open("acme").expect("an open hub opens a queue");
        let session = SessionId("acme/web/u1".into());

        assert!(
            acme.send(&session, "nobody holds it").await.is_err(),
            "no window on the session"
        );

        let (_held, mut rx) = hub.attach(&session);
        acme.send(&session, "one window")
            .await
            .expect("one window took it");
        assert_eq!(
            rx.try_recv().ok().map(|o| o.reply.text.clone()).as_deref(),
            Some("one window")
        );

        for _ in 0..OUTBOUND_DEPTH {
            acme.send(&session, "filling").await.expect("room left");
        }
        assert!(
            acme.send(&session, "no room").await.is_err(),
            "the only window has stopped reading"
        );
    }
}
