//! One-process plan D5: serve's hub stores every window, request and socket message in the
//! inbox, and each bot's session pump is started and stopped with its platform pumps. Through
//! the runtimes, on a hub with the store's inbox, with the scripted engines of B4b.

use super::*;
use nscore::{Outcome, Via, SESSION_PLATFORM};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

impl Fixture {
    /// `text` taken in on `session`, as a window's message is (`Hub::take_in`): stored, and
    /// handed over by the bot's session pump. Its inbox id.
    async fn take_in(&self, session: &SessionId, text: &str) -> String {
        let bot = session
            .0
            .split('/')
            .next()
            .expect("a bot in the session id");
        let taken = self
            .hub
            .take_in(
                bot,
                Via::Web,
                Incoming::text(session.clone(), text.into()),
                None,
            )
            .await
            .unwrap_or_else(|e| panic!("{text} is refused: {e}"));
        match taken {
            nschannel_hub::TakenIn::Stored { message_id } => message_id,
            other => panic!("{text} is not stored: {other:?}"),
        }
    }

    /// A window's message for `session` written straight to the inbox, as `take_in` stores it,
    /// with no pump woken.
    async fn store_session_row(&self, session: &SessionId, id: &str, text: &str) {
        let bot = session
            .0
            .split('/')
            .next()
            .expect("a bot in the session id");
        let message = InboxMessage {
            bot: bot.into(),
            message_id: format!("{}:h:{id}", session.0),
            from: InboxFrom::Session {
                via: Via::Web,
                session: session.clone(),
            },
            text: text.into(),
            answer: None,
            at: nscore::now_ms() / 1000,
        };
        let stored = self
            .sqlite
            .receive(&[message], Timestamp(nscore::now_ms()))
            .await
            .expect("stored");
        assert_eq!(stored, 1);
    }

    /// How many of `bot`'s session messages wait in the inbox.
    async fn session_waiting(&self, bot: &str) -> usize {
        self.sqlite
            .waiting(SESSION_PLATFORM, bot, None, 100)
            .await
            .expect("the inbox reads")
            .len()
    }

    /// What became of the session message stored as `message_id`.
    async fn outcome(&self, message_id: &str) -> Option<Outcome> {
        self.sqlite
            .outcome(SESSION_PLATFORM, message_id)
            .await
            .expect("the inbox reads")
    }
}

/// A message taken in while a bot's engine is swapped waits in the inbox or the queue (the
/// session pump outlives the swap), and is answered by the new engine, once, after the old
/// engine's turn in flight.
#[tokio::test]
async fn a_message_taken_in_during_an_engine_swap_is_answered_by_the_new_engine_once() {
    let mut f = Fixture::with_inbox();
    let (reconciler, _serving) = f.serve(&f.bots(&[("acme", "calm")])).await;
    let (session, _sink, mut replies) = f.window("acme", "u1");
    f.take_in(&session, "park").await;
    assert_eq!(f.parked().await, "calm: park");

    let swap = {
        let reconciler = reconciler.clone();
        let wanted = f.bots(&[("acme", "brisk")]);
        tokio::spawn(async move { reconciler.reconcile(wanted, T).await })
    };
    // The test runs on one thread, and acme's task sends its old dispatcher the stop in the same
    // poll that ends the new engine's build: from here the old engine takes nothing more.
    until("the new engine", || f.builds() == 2).await;
    let during = f.take_in(&session, "during").await;
    f.release();
    let report = tokio::time::timeout(T, swap)
        .await
        .expect("the swap ends")
        .expect("the task")
        .expect("reconciled");
    assert!(matches!(outcome(&report, "acme"), BotOutcome::Applied));

    assert_eq!(reply(&mut replies).await, "calm: park");
    assert_eq!(reply(&mut replies).await, "brisk: during");
    assert!(
        tokio::time::timeout(QUIET, replies.recv()).await.is_err(),
        "answered once"
    );
    until_answered(&f, &during).await;
    assert_eq!(
        f.outcome(&during).await,
        Some(Outcome::Answered {
            text: "brisk: during".into()
        })
    );
}

/// A removed bot's session pump stops with its platform pumps: a session message stored after
/// the removal waits in the inbox, is not answered while the bot is gone, and is answered once
/// the bot is added again, by its new session pump reading from the first waiting row.
#[tokio::test]
async fn a_removed_bot_s_session_message_waits_in_the_inbox_and_is_answered_after_a_re_add() {
    let f = Fixture::with_inbox();
    let (reconciler, _serving) = f.serve(&f.bots(&[("acme", "calm")])).await;
    let (session, _sink, mut replies) = f.window("acme", "u1");
    f.take_in(&session, "first").await;
    assert_eq!(reply(&mut replies).await, "calm: first");

    let report = reconciler.reconcile(Vec::new(), T).await.expect("removed");
    assert!(matches!(outcome(&report, "acme"), BotOutcome::Applied));
    f.store_session_row(&session, "later", "later").await;

    assert!(
        tokio::time::timeout(QUIET, replies.recv()).await.is_err(),
        "nothing answers while acme is gone"
    );
    assert_eq!(
        f.session_waiting("acme").await,
        1,
        "the message waits in the inbox"
    );

    let report = reconciler
        .reconcile(f.bots(&[("acme", "calm")]), T)
        .await
        .expect("added again");
    assert!(matches!(outcome(&report, "acme"), BotOutcome::Applied));
    assert_eq!(reply(&mut replies).await, "calm: later");
    assert!(
        tokio::time::timeout(QUIET, replies.recv()).await.is_err(),
        "answered once"
    );
}

/// A bot refused after its pumps started (the resolver cannot take it: its signing key went
/// while its engine was built) leaves no session pump behind, as it leaves no platform pump.
#[tokio::test]
async fn a_bot_refused_after_its_pumps_started_leaves_no_session_pump() {
    let f = Fixture::with_inbox();
    let set = f.bots(&[("acme", "calm")]);
    let gone = Arc::new(AtomicBool::new(false));
    let read: Keys = {
        let gone = gone.clone();
        Arc::new(move |name: &str| match gone.load(Ordering::SeqCst) {
            true => None,
            false => keys(name),
        })
    };
    let mut runtimes = f.runtimes(&set, read, |build| {
        Arc::new(
            move |bot: BotConfig, channel: Arc<dyn Channel>| -> Building {
                gone.store(true, Ordering::SeqCst);
                build(bot, channel)
            },
        )
    });

    let started = runtimes
        .start(&set, f.opened(&set), OnRefusal::KeepUp)
        .await
        .expect("kept up");
    let refused: Vec<&str> = started.refused.iter().map(|(b, _)| b.as_str()).collect();
    assert_eq!(refused, ["acme"]);
    assert!(
        matches!(started.refused[0].1, AddError::Resolver(_)),
        "refused at the resolver, after its pumps: {}",
        started.refused[0].1
    );
    assert!(!f.hub.stop_session_pump("acme"), "no session pump is left");
    assert!(!f.whatsapp.stop("acme"), "no platform pump is left");
    assert!(f.hub.sender_for("acme").is_none(), "no queue is left");
}

/// Hazard 12, measured: a chat message taken in through the inbox (a store write, a wake and a
/// claim before its turn) against one handed straight to the queue, each to its reply, on the
/// same served bot and store. The cost is printed and must stay well under a turn's seconds.
#[tokio::test]
async fn hazard_12_a_message_through_the_inbox_costs_milliseconds_before_its_turn() {
    const ROUNDS: usize = 20;
    /// What the inbox may add to the median, at most: generous for a slow disk, and still a
    /// small part of a turn that takes seconds.
    const BOUND: Duration = Duration::from_millis(250);
    let f = Fixture::with_inbox();
    let (_reconciler, _serving) = f.serve(&f.bots(&[("acme", "calm")])).await;
    // Two sessions: a message handed straight over has no inbox row, so it is kept off the
    // conversation whose rows the inbox walks.
    let (direct, _d, mut direct_replies) = f.window("acme", "direct");
    let (stored, _s, mut stored_replies) = f.window("acme", "stored");

    let mut straight = Vec::with_capacity(ROUNDS);
    let mut through = Vec::with_capacity(ROUNDS);
    for n in 0..ROUNDS {
        let text = format!("m{n}");
        let start = Instant::now();
        f.say(&direct, &text).await;
        assert_eq!(reply(&mut direct_replies).await, format!("calm: {text}"));
        straight.push(start.elapsed());

        let start = Instant::now();
        f.take_in(&stored, &text).await;
        assert_eq!(reply(&mut stored_replies).await, format!("calm: {text}"));
        through.push(start.elapsed());
    }
    let (straight, through) = (median(straight), median(through));
    eprintln!(
        "hazard 12: median from taking a message to its reply, {ROUNDS} rounds: {straight:?} \
         handed straight over, {through:?} through the inbox, {:?} more",
        through.saturating_sub(straight)
    );
    assert!(
        through < straight + BOUND,
        "the inbox adds {:?} to a message's way to its turn",
        through.saturating_sub(straight)
    );
}

/// The middle value of `times`.
fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}

/// Waits until the session message `message_id` has its turn's outcome recorded.
async fn until_answered(f: &Fixture, message_id: &str) {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        if let Some(Outcome::Answered { .. }) = f.outcome(message_id).await {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {message_id} to be answered"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
