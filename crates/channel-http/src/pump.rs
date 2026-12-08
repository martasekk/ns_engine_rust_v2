//! One pump per bot: from the inbox to the bot's queue (WhatsApp plan D5).
//!
//! The webhook only stores. Each running bot has one task that reads its
//! waiting rows in the order they were stored, attaches the way back for
//! each conversation, asks the inbox what to do with the row, and hands it to
//! the bot's queue, waiting while that queue is full. The same code runs
//! after a restart and in normal running, so there is no separate replay:
//! rows stored before `start` are simply the first ones it reads.
//!
//! A full queue holds up that bot's pump and nothing else: every bot has its
//! own, and a delivery never waits on one.

use std::sync::Arc;
use std::time::Duration;

use nschannel_hub::Hub;
use nscore::{Claim, InboxRowId, Incoming, Timestamp};
use tokio::sync::Notify;

use crate::hooks::PlatformEndpoint;
use crate::platform::ReplyTo;

/// How many rows a pump reads at a time. Small: a row read is a row the pump
/// holds while the queue it waits on may be full.
const BATCH: usize = 32;
/// How long a pump waits before it reads again after the inbox failed it.
const AFTER_A_FAILURE: Duration = Duration::from_secs(1);

impl PlatformEndpoint {
    /// Starts one pump per bot, each handing that bot's waiting rows to its
    /// queue in `hub`. Call it once the bots' queues are open and their
    /// engines run: a pump started earlier would fill a queue nobody drains.
    /// A bot that already has a pump is skipped.
    pub fn start(self: &Arc<Self>, hub: Arc<Hub>, bots: Vec<String>) {
        let mut pumps = self.pumps();
        for bot in bots {
            if pumps.contains_key(&bot) {
                continue;
            }
            let wake = Arc::new(Notify::new());
            pumps.insert(bot.clone(), wake.clone());
            tokio::spawn(pump(self.clone(), hub.clone(), bot, wake));
        }
    }

    /// Tells these bots' pumps that rows wait. A bot with no pump yet is
    /// skipped: `start` reads everything that waits.
    pub(crate) fn wake<'a>(&self, bots: impl IntoIterator<Item = &'a str>) {
        let pumps = self.pumps();
        for bot in bots {
            if let Some(wake) = pumps.get(bot) {
                // A permit is kept if the pump is busy, so a wake that comes
                // while it reads is not lost.
                wake.notify_one();
            }
        }
    }

    fn pumps(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, Arc<Notify>>> {
        self.pumps.lock().unwrap_or_else(|p| p.into_inner())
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

async fn pump(endpoint: Arc<PlatformEndpoint>, hub: Arc<Hub>, bot: String, wake: Arc<Notify>) {
    let platform = endpoint.name().to_string();
    // The last row this pump is done with. Rows are read after it, so a row
    // whose state could not be written is not handed over twice.
    let mut last: Option<InboxRowId> = None;
    loop {
        let rows = match endpoint.inbox.waiting(&platform, &bot, last, BATCH).await {
            Ok(rows) => rows,
            Err(e) => {
                eprintln!("http: {platform}: could not read {bot}'s waiting messages ({e})");
                if !rest(&hub, &wake, Some(AFTER_A_FAILURE)).await {
                    return;
                }
                continue;
            }
        };
        if rows.is_empty() {
            if !rest(&hub, &wake, None).await {
                return;
            }
            continue;
        }
        for row in rows {
            // Looked up per row and never held while the pump rests: the
            // shutdown ends a bot's channel by dropping every sender.
            let Some(tx) = hub.sender_for(&bot) else {
                // Its queue is opened before `start`, so this is the shutdown,
                // or a bot serve does not run.
                if !hub.is_closed() {
                    eprintln!(
                        "http: {platform}: {bot} has no queue, so its messages wait in the \
                         inbox until serve runs it"
                    );
                }
                return;
            };
            let message = &row.message;
            let conversation = endpoint.platform.conversation(&bot, &message.customer);
            // The way back before the turn can answer, also for a message
            // stored before a restart.
            let reply_to = ReplyTo {
                to: message.customer.clone(),
                from: message.business.clone(),
            };
            endpoint.ensure_reply_path(&hub, &conversation.session, &reply_to);
            let claim = endpoint
                .inbox
                .claim(
                    row.id,
                    &conversation.session,
                    conversation.formerly.as_ref(),
                    Timestamp(nscore::now_ms()),
                )
                .await;
            match claim {
                Ok(Claim::Run) => {
                    let incoming =
                        Incoming::text(conversation.session.clone(), message.text.clone());
                    // No deadline: a full queue holds up this bot's pump and
                    // nothing else, and the message is safe meanwhile.
                    if !hub.hand_over(&tx, incoming).await {
                        // Shutting down, or the bot's engine has gone. The
                        // row stays handed over; serve puts it back at its
                        // next start.
                        return;
                    }
                }
                // shortcut: a saved reply is only logged; D6 sends it again.
                Ok(Claim::Resend { .. }) => eprintln!(
                    "http: {platform}: message {} on session {} was answered before; its reply \
                     is not sent again yet",
                    message.message_id, conversation.session.0
                ),
                Ok(Claim::GaveUp(why)) => eprintln!(
                    "http: {platform}: gave up message {} on session {} ({})",
                    message.message_id,
                    conversation.session.0,
                    why.as_str()
                ),
                Err(e) => {
                    eprintln!(
                        "http: {platform}: could not take message {} for {bot} ({e}); \
                         trying again",
                        message.message_id
                    );
                    if !rest(&hub, &wake, Some(AFTER_A_FAILURE)).await {
                        return;
                    }
                    break;
                }
            }
            last = Some(row.id);
        }
    }
}
