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
//!
//! A pump waits while its endpoint has no adapter, and `open_with` wakes it
//! (WhatsApp plan W1). A closed endpoint that has one keeps pumping: the
//! messages it took before it closed are still answered.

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
/// How long an answered message is kept after it arrived: Meta retries a
/// delivery for up to seven days, and a retry must still find its row.
const KEEP_DONE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// How often answered messages past that are deleted.
const TRIM_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

impl PlatformEndpoint {
    /// Starts one pump per bot, each handing that bot's waiting rows to its
    /// queue in `hub`. Call it once the bots' queues are open and their
    /// engines run: a pump started earlier would fill a queue nobody drains.
    /// A bot that already has a pump is skipped. The first call also starts
    /// the daily trim of answered messages.
    pub fn start(self: &Arc<Self>, hub: Arc<Hub>, bots: Vec<String>) {
        if !self
            .trimming
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            tokio::spawn(trim(self.clone(), hub.clone()));
        }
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

/// Deletes answered messages older than [`KEEP_DONE_MS`], now and once a
/// day, until the shutdown. Messages given up are kept by the inbox.
async fn trim(endpoint: Arc<PlatformEndpoint>, hub: Arc<Hub>) {
    loop {
        let cut = Timestamp(nscore::now_ms().saturating_sub(KEEP_DONE_MS));
        match endpoint.inbox.trim(cut).await {
            Ok(0) => {}
            Ok(n) => eprintln!(
                "http: {}: deleted {n} answered messages older than 7 days",
                endpoint.name()
            ),
            Err(e) => eprintln!(
                "http: {}: could not delete old answered messages ({e}); trying again tomorrow",
                endpoint.name()
            ),
        }
        let mut shutdown = Box::pin(hub.notified());
        shutdown.as_mut().enable();
        if hub.is_closed() {
            return;
        }
        tokio::select! {
            _ = &mut shutdown => return,
            _ = tokio::time::sleep(TRIM_EVERY) => {}
        }
    }
}

async fn pump(endpoint: Arc<PlatformEndpoint>, hub: Arc<Hub>, bot: String, wake: Arc<Notify>) {
    let platform = endpoint.name().to_string();
    // The last row this pump is done with. Rows are read after it, so a row
    // whose state could not be written is not handed over twice.
    let mut last: Option<InboxRowId> = None;
    loop {
        // Read once per batch: a replacement takes over from the next batch.
        let Some(adapter) = endpoint.adapter() else {
            if !rest(&hub, &wake, None).await {
                return;
            }
            continue;
        };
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
            let conversation = adapter.conversation(&bot, &message.customer);
            // The way back before the turn can answer, also for a message
            // stored before a restart.
            let reply_to = ReplyTo {
                user: message.customer.clone(),
                phone: message.phone.clone(),
                from: message.business.clone(),
            };
            endpoint.ensure_reply_path(&hub, &bot, &conversation.session, &reply_to);
            let claim = endpoint
                .inbox
                .claim(row.id, &conversation.session, Timestamp(nscore::now_ms()))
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
                Ok(Claim::Resend { text }) => {
                    // Its turn ran and replied before serve stopped, and the
                    // reply was never confirmed sent: the reply goes again,
                    // the turn does not. Awaited, so it goes out before a
                    // later message of the conversation is handed over.
                    //
                    // shortcut: the saved reply is its text; choices it drew
                    // as numbered lines are not drawn again (elements are off
                    // by default). Upgrade with a reply outbox that keeps the
                    // reply whole.
                    let sent = endpoint.send(&conversation.session, &reply_to, &text).await;
                    if let Err(e) = endpoint.inbox.settle(row.id, sent).await {
                        eprintln!(
                            "http: {platform}: could not record the saved reply of message {} \
                             ({e}); it is sent again after a restart",
                            message.message_id
                        );
                    }
                }
                Ok(Claim::GaveUp(why)) => eprintln!(
                    "http: {platform}: gave up message {} on session {} ({})",
                    message.message_id,
                    conversation.session.masked(),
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
