//! One bot's side of the hub: the channel its engine drains.

use std::sync::Arc;

use async_trait::async_trait;
use nscore::{Channel, ChannelError, Incoming, Sent, SessionId, SESSION_PLATFORM};
use tokio::sync::{mpsc, Mutex};

use crate::hub::Hub;
use crate::outbound::{deliver, Outgoing};

/// The engine's side of one bot: its own inbound queue, and the one sink
/// map every reply goes back through — sessions are unique across bots
/// by construction (`nsidentity` shapes them `<bot>/<channel>/<subject>`),
/// so one map cannot cross a reply from one bot into another.
pub struct BotChannel {
    hub: Arc<Hub>,
    /// The bot this channel is, for marking a reply's inbox row.
    bot: String,
    /// One `recv` at a time, as the dispatcher guarantees; the lock is what
    /// lets the trait's `&self` hold.
    inbound: Mutex<mpsc::Receiver<Incoming>>,
}

impl BotChannel {
    /// The only way to one of these, so a bot's receiver is reachable
    /// from nowhere but here: [`Hub::open`] hands over the receiving end of
    /// the queue it just made and keeps none of it.
    pub(crate) fn new(hub: Arc<Hub>, bot: String, inbound: mpsc::Receiver<Incoming>) -> Self {
        Self {
            hub,
            bot,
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
            session.masked()
        )));
    }
    Ok(())
}

#[async_trait]
impl Channel for BotChannel {
    /// This bot's messages and no other's, whichever way in they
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

    /// The reply whole, with the bot's words for drawing it as text: each
    /// window's ingress draws the elements it can (chat-elements plan).
    ///
    /// With an inbox, the reply also marks the session row it answers
    /// (one-process plan 3f, S10): `Delivered` when a window took it,
    /// `Abandoned` when none did, so the inbox lists it as undelivered for the
    /// next window that attaches. Only here, never in [`send`](Self::send):
    /// a "Said" line answers no row. A platform session has no row under
    /// [`SESSION_PLATFORM`], so for it the mark finds nothing.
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
        // Counted from before the delivery until the mark, so a window
        // attaching in between reads its missed replies after the mark
        // (`crate::missed`).
        let _replying = self.hub.inbox.as_ref().map(|_| self.hub.replying(session));
        let windows = deliver(&self.hub, session, Arc::new(out));
        if let Some(inbox) = &self.hub.inbox {
            let sent = match windows {
                0 => Sent::Abandoned,
                _ => Sent::Delivered,
            };
            if let Err(e) = inbox
                .replied(
                    SESSION_PLATFORM,
                    &self.bot,
                    &session.0,
                    session,
                    &reply.text,
                    sent,
                )
                .await
            {
                // The reply is in the log either way; the row stays handed
                // over, and a restart resends the reply once (hazard 10).
                eprintln!(
                    "hub: could not mark the reply on session {} in the inbox ({e})",
                    session.masked()
                );
            }
        }
        reached(session, windows)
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
