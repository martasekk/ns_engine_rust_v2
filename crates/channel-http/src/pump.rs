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
use nscore::{Claim, InboxFrom, InboxRowId, Incoming, Timestamp};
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

    /// Stops this bot's pump, for a bot being removed: its entry leaves the
    /// map at once, so a later [`start`](Self::start) for the bot spawns a
    /// new pump that reads from the first waiting row. The old pump finishes
    /// the row it holds, handing it over to the queue it already had, and
    /// takes no other; an idle one is woken and ends at once. Call it before
    /// the bot's hub queue is closed. False when the bot had no pump.
    pub fn stop(&self, bot: &str) -> bool {
        let Some(wake) = self.pumps().remove(bot) else {
            return false;
        };
        // A permit is kept if the pump is busy, so it ends at its next rest.
        wake.notify_one();
        true
    }

    /// True while `wake` is still this bot's entry: the pump that owns it
    /// has not been stopped.
    fn is_current(&self, bot: &str, wake: &Arc<Notify>) -> bool {
        self.pumps()
            .get(bot)
            .is_some_and(|entry| Arc::ptr_eq(entry, wake))
    }

    /// The sender for the next row, if this pump may still take one: not
    /// once the pump was stopped, or when the bot has no queue. Under the
    /// pumps lock, so a stop is either before (and the pump takes nothing
    /// more) or after (and the pump still has the queue it is finishing
    /// with): a stopped pump never feeds a queue opened for a re-added bot.
    fn sender(&self, hub: &Hub, bot: &str, wake: &Arc<Notify>) -> Next {
        let pumps = self.pumps();
        if !pumps.get(bot).is_some_and(|entry| Arc::ptr_eq(entry, wake)) {
            return Next::Stopped;
        }
        match hub.sender_for(bot) {
            Some(tx) => Next::Send(tx),
            None => Next::NoQueue,
        }
    }

    /// Takes a pump that ended out of the map, but only if the entry is still
    /// its own: a pump started for the same bot after a stop is never removed
    /// by the one it replaced.
    fn forget(&self, bot: &str, wake: &Arc<Notify>) {
        let mut pumps = self.pumps();
        if pumps.get(bot).is_some_and(|entry| Arc::ptr_eq(entry, wake)) {
            pumps.remove(bot);
        }
    }

    fn pumps(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, Arc<Notify>>> {
        self.pumps.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// What a pump may do with its next row.
enum Next {
    Send(tokio::sync::mpsc::Sender<Incoming>),
    /// It was stopped: it takes no more rows.
    Stopped,
    /// The bot has no queue: the shutdown, or a bot serve does not run.
    NoQueue,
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

/// One bot's pump, until it is stopped, the hub shuts down, or it can hand
/// over no more; then out of the map, if the entry is still its own, so a
/// later `start` runs a new one.
async fn pump(endpoint: Arc<PlatformEndpoint>, hub: Arc<Hub>, bot: String, wake: Arc<Notify>) {
    run(&endpoint, &hub, &bot, &wake).await;
    endpoint.forget(&bot, &wake);
}

async fn run(endpoint: &Arc<PlatformEndpoint>, hub: &Arc<Hub>, bot: &str, wake: &Arc<Notify>) {
    let platform = endpoint.name().to_string();
    // The last row this pump is done with. Rows are read after it, so a row
    // whose state could not be written is not handed over twice.
    let mut last: Option<InboxRowId> = None;
    loop {
        if !endpoint.is_current(bot, wake) {
            // Stopped: it holds no row here.
            return;
        }
        // Read once per batch: a replacement takes over from the next batch.
        let Some(adapter) = endpoint.adapter() else {
            if !rest(hub, wake, None).await {
                return;
            }
            continue;
        };
        let rows = match endpoint.inbox.waiting(&platform, bot, last, BATCH).await {
            Ok(rows) => rows,
            Err(e) => {
                eprintln!("http: {platform}: could not read {bot}'s waiting messages ({e})");
                if !rest(hub, wake, Some(AFTER_A_FAILURE)).await {
                    return;
                }
                continue;
            }
        };
        if rows.is_empty() {
            if !rest(hub, wake, None).await {
                return;
            }
            continue;
        }
        for row in rows {
            // Looked up per row and never held while the pump rests: the
            // shutdown ends a bot's channel by dropping every sender.
            let tx = match endpoint.sender(hub, bot, wake) {
                Next::Send(tx) => tx,
                // The rows not taken stay waiting for the next pump.
                Next::Stopped => return,
                Next::NoQueue => {
                    // Its queue is opened before `start`, so this is the
                    // shutdown, or a bot serve does not run.
                    if !hub.is_closed() {
                        eprintln!(
                            "http: {platform}: {bot} has no queue, so its messages wait in \
                             the inbox until serve runs it"
                        );
                    }
                    return;
                }
            };
            let message = &row.message;
            let InboxFrom::Platform {
                customer,
                phone,
                business,
                ..
            } = &message.from
            else {
                // A platform's waiting rows hold platform messages only; a
                // session message is not this pump's to take.
                last = Some(row.id);
                continue;
            };
            let conversation = adapter.conversation(bot, customer);
            // The way back before the turn can answer, also for a message
            // stored before a restart.
            let reply_to = ReplyTo {
                user: customer.clone(),
                phone: phone.clone(),
                from: business.clone(),
            };
            endpoint.ensure_reply_path(hub, bot, &conversation.session, &reply_to);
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
                    if !rest(hub, wake, Some(AFTER_A_FAILURE)).await {
                        return;
                    }
                    break;
                }
            }
            last = Some(row.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use async_trait::async_trait;
    use nscore::{
        Channel, ChannelError, Inbox, InboxMessage, InboxRow, Sent, SessionId, StoreError,
    };
    use tokio::sync::Semaphore;

    use super::*;
    use crate::platform::MockReplyTransport;
    use crate::whatsapp::{Account, Number, WhatsApp};

    const T: Duration = Duration::from_secs(5);

    /// Rows in memory, each taken by its claim. While `gated`, a claim marks
    /// its row taken and then waits for a permit from `gate`.
    struct Rows {
        rows: Mutex<Vec<(InboxRow, bool)>>,
        claims: Mutex<Vec<InboxRowId>>,
        gated: AtomicBool,
        gate: Semaphore,
    }

    impl Rows {
        fn with(texts: &[&str]) -> Arc<Rows> {
            let rows = Rows {
                rows: Mutex::new(Vec::new()),
                claims: Mutex::new(Vec::new()),
                gated: AtomicBool::new(false),
                gate: Semaphore::new(0),
            };
            for (n, text) in texts.iter().enumerate() {
                let row = InboxRow {
                    id: InboxRowId(n as i64 + 1),
                    message: InboxMessage {
                        bot: "acme".into(),
                        message_id: format!("wamid.{n}"),
                        from: InboxFrom::Platform {
                            platform: "whatsapp".into(),
                            customer: "15551234567".into(),
                            phone: Some("15551234567".into()),
                            business: "111".into(),
                        },
                        text: (*text).into(),
                        answer: None,
                        at: 1_700_000_000,
                    },
                    received: Timestamp(nscore::now_ms()),
                };
                rows.rows.lock().unwrap().push((row, false));
            }
            Arc::new(rows)
        }

        fn claims(&self) -> Vec<InboxRowId> {
            self.claims.lock().unwrap().clone()
        }

        /// What `requeue_inbox_for` does: every taken row waits again.
        fn requeue(&self) {
            for (_, taken) in self.rows.lock().unwrap().iter_mut() {
                *taken = false;
            }
        }
    }

    #[async_trait]
    impl Inbox for Rows {
        async fn receive(&self, _: &[InboxMessage], _: Timestamp) -> Result<usize, StoreError> {
            Ok(0)
        }

        async fn waiting(
            &self,
            platform: &str,
            bot: &str,
            after: Option<InboxRowId>,
            limit: usize,
        ) -> Result<Vec<InboxRow>, StoreError> {
            Ok(self
                .rows
                .lock()
                .unwrap()
                .iter()
                .filter(|(r, taken)| {
                    !taken
                        && matches!(&r.message.from, InboxFrom::Platform { platform: p, .. } if p == platform)
                        && r.message.bot == bot
                        && after.is_none_or(|a| r.id > a)
                })
                .take(limit)
                .map(|(r, _)| r.clone())
                .collect())
        }

        async fn claim(
            &self,
            row: InboxRowId,
            _: &SessionId,
            _: Timestamp,
        ) -> Result<Claim, StoreError> {
            {
                let mut rows = self.rows.lock().unwrap();
                let (_, taken) = rows
                    .iter_mut()
                    .find(|(r, _)| r.id == row)
                    .ok_or(StoreError::NotFound)?;
                *taken = true;
                self.claims.lock().unwrap().push(row);
            }
            if self.gated.load(Ordering::SeqCst) {
                self.gate.acquire().await.unwrap().forget();
            }
            Ok(Claim::Run)
        }

        async fn replied(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &SessionId,
            _: &str,
            _: Sent,
        ) -> Result<(), StoreError> {
            Ok(())
        }

        async fn settle(&self, _: InboxRowId, _: Sent) -> Result<(), StoreError> {
            Ok(())
        }

        async fn trim(&self, _: Timestamp) -> Result<usize, StoreError> {
            Ok(0)
        }

        /// Waiting until claimed, then running: this double ends no row.
        async fn outcome(
            &self,
            platform: &str,
            message_id: &str,
        ) -> Result<Option<nscore::Outcome>, StoreError> {
            Ok(self
                .rows
                .lock()
                .unwrap()
                .iter()
                .find(|(r, _)| {
                    matches!(&r.message.from, InboxFrom::Platform { platform: p, .. } if p == platform)
                        && r.message.message_id == message_id
                })
                .map(|(_, taken)| match taken {
                    true => nscore::Outcome::Running,
                    false => nscore::Outcome::Waiting,
                }))
        }

        /// This double gives no row up, so no reply is unseen.
        async fn unseen_row(&self, _: &str, _: &str) -> Result<Option<InboxRowId>, StoreError> {
            Ok(None)
        }

        /// This double gives no row up, so no reply is undelivered.
        async fn undelivered(
            &self,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<Vec<(InboxRowId, String)>, StoreError> {
            Ok(Vec::new())
        }

        /// Every row not yet taken is unfinished; this double ends no row.
        async fn unfinished(&self, _: &str, _: &str, _: &str) -> Result<usize, StoreError> {
            Ok(self.rows.lock().unwrap().len())
        }

        /// Stores nothing, as `receive` here.
        async fn receive_capped(
            &self,
            _: &InboxMessage,
            _: Timestamp,
            _: nscore::SessionCaps,
        ) -> Result<nscore::Received, StoreError> {
            Ok(nscore::Received::Duplicate)
        }
    }

    /// An open WhatsApp endpoint whose number 111 reaches acme.
    fn endpoint(rows: Arc<Rows>) -> Arc<PlatformEndpoint> {
        let endpoint = PlatformEndpoint::new("whatsapp", MockReplyTransport::new(vec![]), rows);
        endpoint.open_with(Arc::new(WhatsApp::new(
            Account {
                access_token: "token".into(),
                app_secret: "secret".into(),
            },
            vec![Number {
                phone_number_id: "111".into(),
                bot: "acme".into(),
            }],
            "verify".into(),
        )));
        endpoint
    }

    /// The bot's pump entry as the map holds it now.
    fn entry(endpoint: &PlatformEndpoint) -> Option<Arc<Notify>> {
        endpoint.pumps().get("acme").cloned()
    }

    /// Waits, up to the deadline, until `done` holds.
    async fn until(what: &str, done: impl Fn() -> bool) {
        tokio::time::timeout(T, async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    /// The pump task holding `wake` has ended: only the test's clone is left.
    async fn ended(wake: &Arc<Notify>) {
        until("the old pump to end", || Arc::strong_count(wake) == 1).await;
    }

    async fn text(channel: &nschannel_hub::BotChannel) -> String {
        tokio::time::timeout(T, channel.recv())
            .await
            .expect("in time")
            .expect("a message")
            .text
    }

    /// M3. An idle pump that is stopped ends and leaves the map, and a later
    /// `start` runs a new pump that reads from the first waiting row: a row
    /// the old one handed over and that was put back is handed over again.
    #[tokio::test]
    async fn a_stopped_idle_pump_leaves_the_map_and_a_new_one_reads_from_the_first_row() {
        let hub = Hub::new();
        let _ingress = hub.ingress();
        let acme = hub.open("acme").expect("a queue");
        let rows = Rows::with(&["hello"]);
        let endpoint = endpoint(rows.clone());
        endpoint.start(hub.clone(), vec!["acme".into()]);
        assert_eq!(text(&acme).await, "hello");
        let old = entry(&endpoint).expect("a pump");

        assert!(endpoint.stop("acme"));
        assert!(entry(&endpoint).is_none(), "out of the map at once");
        ended(&old).await;

        rows.requeue();
        endpoint.start(hub.clone(), vec!["acme".into()]);
        let new = entry(&endpoint).expect("a new pump");
        assert!(!Arc::ptr_eq(&old, &new));
        assert_eq!(text(&acme).await, "hello", "read again from the first row");
        assert_eq!(rows.claims(), [InboxRowId(1), InboxRowId(1)]);
    }

    /// M3. A pump that ends on its own (here its hand-over fails, the bot's
    /// engine having gone) after a successor was started for its bot leaves
    /// the successor's entry in the map.
    #[tokio::test]
    async fn a_pump_that_ends_on_its_own_leaves_its_successor_in_the_map() {
        let hub = Hub::new();
        let _ingress = hub.ingress();
        // The queue is there and nobody drains it: the hand-over fails.
        drop(hub.open("acme").expect("a queue"));
        let rows = Rows::with(&["hello"]);
        rows.gated.store(true, Ordering::SeqCst);
        let endpoint = endpoint(rows.clone());
        endpoint.start(hub.clone(), vec!["acme".into()]);
        let old = entry(&endpoint).expect("a pump");
        // The old pump holds the row, waiting on its claim.
        until("the claim", || rows.claims().len() == 1).await;

        assert!(endpoint.stop("acme"));
        endpoint.start(hub.clone(), vec!["acme".into()]);
        let new = entry(&endpoint).expect("a successor");

        rows.gate.add_permits(1);
        ended(&old).await;
        let kept = entry(&endpoint).expect("the successor is still in the map");
        assert!(Arc::ptr_eq(&kept, &new));
    }

    /// M3, S3. A pump stopped while it waits to hand a row to a full queue
    /// hands that row over once, to the queue it had, and takes no other; the
    /// queue, closed after the stop, then drains and reports `Closed`.
    #[tokio::test]
    async fn a_stop_while_the_pump_holds_a_row_neither_loses_nor_repeats_it() {
        let hub = Hub::new();
        let _ingress = hub.ingress();
        let acme = hub.open("acme").expect("a queue");
        let tx = hub.sender_for("acme").expect("the queue");
        let session = SessionId("acme/tcp/filler".into());
        for n in 0..nschannel_hub::INBOUND_DEPTH {
            assert!(
                hub.hand_over(&tx, Incoming::text(session.clone(), format!("f{n}")))
                    .await
            );
        }
        drop(tx);
        let rows = Rows::with(&["held", "not taken"]);
        let endpoint = endpoint(rows.clone());
        endpoint.start(hub.clone(), vec!["acme".into()]);
        let old = entry(&endpoint).expect("a pump");
        until("the claim", || rows.claims().len() == 1).await;

        // The order a removal uses: stop the pump, then close the queue.
        assert!(endpoint.stop("acme"));
        assert!(hub.close_queue("acme"));
        for n in 0..nschannel_hub::INBOUND_DEPTH {
            assert_eq!(text(&acme).await, format!("f{n}"));
        }
        assert_eq!(text(&acme).await, "held");
        let end = tokio::time::timeout(T, acme.recv()).await.expect("in time");
        assert!(matches!(end, Err(ChannelError::Closed)), "{end:?}");
        ended(&old).await;
        assert_eq!(rows.claims(), [InboxRowId(1)], "the second row still waits");
        assert!(entry(&endpoint).is_none());
    }
}
