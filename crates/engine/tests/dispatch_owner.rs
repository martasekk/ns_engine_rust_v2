//! One running turn per customer per bot (plan
//! `docs/plans/2026-12-09-conversations.md`, 3f, Q15, step K9): a verified web
//! customer's conversations are separate sessions, but their turns take one
//! owner permit, so one customer holds at most one of the bot's worker slots.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use nscore::*;
use nsengine::dispatch::{Dispatcher, TurnFailure};
use nsengine::store::{InMemoryStore, NoopConsolidator};
use nsengine::turn::{Engine, EngineConfig};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch, Semaphore};

/// Every wait in these tests is bounded by this, never a sleep.
const DEADLINE: Duration = Duration::from_secs(5);

/// The bot's worker slots in every test: the serve default, so a missing
/// owner limit would let one customer's conversations all run at once.
const SLOTS: usize = 4;

/// An mpsc receiver behind a `tokio::sync::Mutex`, as the hub's
/// `BotChannel`. Counts the messages it has handed out.
struct QueueChannel {
    rx: tokio::sync::Mutex<mpsc::Receiver<Incoming>>,
    taken: watch::Sender<usize>,
}

impl QueueChannel {
    fn new() -> (Arc<Self>, mpsc::Sender<Incoming>) {
        let (tx, rx) = mpsc::channel(64);
        let channel = Arc::new(Self {
            rx: tokio::sync::Mutex::new(rx),
            taken: watch::channel(0).0,
        });
        (channel, tx)
    }

    /// Waits until at least `n` messages have been taken.
    async fn wait_taken(&self, n: usize) {
        let mut rx = self.taken.subscribe();
        tokio::time::timeout(DEADLINE, rx.wait_for(|t| *t >= n))
            .await
            .expect("the dispatcher took the messages in time")
            .expect("the counter lives as long as the channel");
    }
}

#[async_trait::async_trait]
impl Channel for QueueChannel {
    async fn recv(&self) -> Result<Incoming, ChannelError> {
        let got = self.rx.lock().await.recv().await;
        match got {
            Some(m) => {
                self.taken.send_modify(|t| *t += 1);
                Ok(m)
            }
            None => Err(ChannelError::Closed),
        }
    }
    async fn send(&self, _s: &SessionId, _t: &str) -> Result<(), ChannelError> {
        Ok(())
    }
}

/// What the parked turns look like from outside: the text of every turn
/// that reached the emitter, in order, and of those still parked there.
#[derive(Default, Clone)]
struct Seen {
    arrived: Vec<String>,
    parked: Vec<String>,
}

/// Parks every turn at the emitter until a release permit is added, one
/// permit per turn let go. Each message's text is its session id, so the
/// emitter knows whose turn it holds. A turn whose text is `PANIC` panics
/// once released.
struct ParkingEmitter {
    release: Arc<Semaphore>,
    seen: watch::Sender<Seen>,
}

const PANIC: &str = "acme/web/u1 panics";

#[async_trait::async_trait]
impl Emitter for ParkingEmitter {
    async fn propose(
        &self,
        ctx: EmitterContext,
        _legal: &LegalActionSet,
    ) -> Result<Proposal, EmitError> {
        let text = ctx.user_text.clone();
        self.seen.send_modify(|s| {
            s.arrived.push(text.clone());
            s.parked.push(text.clone());
        });
        self.release
            .acquire()
            .await
            .expect("the release is never closed")
            .forget();
        self.seen.send_modify(|s| s.parked.retain(|t| *t != text));
        if text == PANIC {
            panic!("the turn of {text} fails");
        }
        Ok(Proposal {
            rationale: "".into(),
            action: "respond_directly".into(),
            args: serde_json::json!({}),
        })
    }
}

/// The emitter's two handles: let turns go, and watch them.
struct Park {
    release: Arc<Semaphore>,
    seen: watch::Sender<Seen>,
}

impl Park {
    fn new() -> Self {
        Self {
            release: Arc::new(Semaphore::new(0)),
            seen: watch::channel(Seen::default()).0,
        }
    }

    fn emitter(&self) -> Box<dyn Emitter> {
        Box::new(ParkingEmitter {
            release: self.release.clone(),
            seen: self.seen.clone(),
        })
    }

    /// Lets `n` parked (or future) turns go.
    fn let_go(&self, n: usize) {
        self.release.add_permits(n);
    }

    /// Waits until at least `n` turns have reached the emitter, and says
    /// what it saw then.
    async fn wait_arrived(&self, n: usize) -> Seen {
        let mut rx = self.seen.subscribe();
        let seen = tokio::time::timeout(DEADLINE, rx.wait_for(|s| s.arrived.len() >= n))
            .await
            .expect("the turns reached the emitter in time")
            .expect("the record lives as long as the park");
        seen.clone()
    }

    fn seen(&self) -> Seen {
        self.seen.borrow().clone()
    }
}

/// One dispatcher with `SLOTS` worker slots on `channel`.
fn dispatcher(
    park: &Park,
    store: Arc<InMemoryStore>,
    channel: Arc<QueueChannel>,
    policy: TurnFailure,
) -> Dispatcher {
    let channel: Arc<dyn Channel> = channel;
    let mut b = HarnessBuilder::new();
    b.set_emitter(park.emitter());
    b.set_memory(store);
    b.set_shared_channel(channel.clone());
    b.set_consolidator(Box::new(NoopConsolidator));
    let engine = Engine::with_clock(
        b.build().unwrap(),
        EngineConfig {
            worker_slots: SLOTS,
            max_echo_ratio: 1.1,
            ..EngineConfig::default()
        },
        Box::new(|| Timestamp(42)),
    );
    Dispatcher::with_failure_policy(Arc::new(engine), channel, SLOTS, policy)
}

/// A message to `session` whose text is the session id.
fn msg(session: &str) -> Incoming {
    Incoming::text(SessionId(session.into()), session.into())
}

/// A session's `UserSaid` lines in log order.
async fn user_said(store: &InMemoryStore, session: &str) -> Vec<String> {
    store
        .load(&SessionId(session.into()))
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.kind {
            EventKind::UserSaid { text } => Some(text),
            _ => None,
        })
        .collect()
}

/// Lets the dispatcher's tasks run as far as they can before an assertion
/// about what has *not* started. Not a proof of absence on its own; each
/// test also checks every arrival as it happens.
async fn settle() {
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

/// The default conversation and c2 and c3 of one customer, four slots free:
/// their turns reach the emitter one at a time, each alone when it arrives.
#[tokio::test]
async fn one_customers_conversations_run_one_turn_at_a_time() {
    let store = Arc::new(InMemoryStore::new());
    let (channel, tx) = QueueChannel::new();
    let park = Park::new();
    let run =
        tokio::spawn(dispatcher(&park, store.clone(), channel.clone(), TurnFailure::Fatal).run());
    let sessions = ["acme/web/u1", "acme/web/u1/c2", "acme/web/u1/c3"];
    for s in sessions {
        tx.send(msg(s)).await.unwrap();
    }
    channel.wait_taken(3).await;

    for n in 1..=3 {
        park.wait_arrived(n).await;
        settle().await;
        let seen = park.seen();
        assert_eq!(
            (seen.arrived.len(), seen.parked.len()),
            (n, 1),
            "turn {n}: one of the customer's turns at the emitter, got {:?}",
            seen.parked
        );
        park.let_go(1);
    }
    drop(tx);
    tokio::time::timeout(DEADLINE, run)
        .await
        .expect("the dispatcher ends when the channel closes")
        .expect("no panic")
        .expect("no error");
    for s in sessions {
        assert_eq!(user_said(&store, s).await, vec![s.to_string()], "{s} ran");
    }
}

/// One customer's turn is parked and their other conversation waits for
/// it; another customer's turn of the same bot runs beside it.
#[tokio::test]
async fn another_customers_turn_runs_beside_them() {
    let store = Arc::new(InMemoryStore::new());
    let (channel, tx) = QueueChannel::new();
    let park = Park::new();
    let run =
        tokio::spawn(dispatcher(&park, store.clone(), channel.clone(), TurnFailure::Fatal).run());
    tx.send(msg("acme/web/u1")).await.unwrap();
    park.wait_arrived(1).await;
    tx.send(msg("acme/web/u1/c2")).await.unwrap();
    tx.send(msg("acme/web/u2")).await.unwrap();

    let seen = park.wait_arrived(2).await;
    assert_eq!(
        seen.parked,
        vec!["acme/web/u1".to_string(), "acme/web/u2".to_string()],
        "u2 runs while u1 holds its turn and u1's c2 waits"
    );
    park.let_go(3);
    drop(tx);
    tokio::time::timeout(DEADLINE, run)
        .await
        .expect("the dispatcher ends when the channel closes")
        .expect("no panic")
        .expect("no error");
    assert_eq!(park.seen().arrived.len(), 3, "c2 ran after u1");
}

/// Shared-login sessions, one id a prefix of the other, and a WhatsApp
/// session have no web owner: all three turns are at the emitter at once.
#[tokio::test]
async fn shared_and_whatsapp_sessions_are_not_limited() {
    let store = Arc::new(InMemoryStore::new());
    let (channel, tx) = QueueChannel::new();
    let park = Park::new();
    let run =
        tokio::spawn(dispatcher(&park, store.clone(), channel.clone(), TurnFailure::Fatal).run());
    let sessions = [
        "acme/shared/u1",
        "acme/shared/u1/c2",
        "acme/whatsapp/420777123456",
    ];
    for s in sessions {
        tx.send(msg(s)).await.unwrap();
    }

    let seen = park.wait_arrived(3).await;
    assert_eq!(seen.parked.len(), 3, "all three in flight together");
    park.let_go(3);
    drop(tx);
    tokio::time::timeout(DEADLINE, run)
        .await
        .expect("the dispatcher ends when the channel closes")
        .expect("no panic")
        .expect("no error");
}

/// The stop arrives while one conversation's turn is parked and the
/// customer's other conversation waits for the owner permit: `run_until`
/// does not return before both have run.
#[tokio::test]
async fn a_turn_waiting_for_its_owner_permit_still_runs_before_run_until_returns() {
    let store = Arc::new(InMemoryStore::new());
    let (channel, tx) = QueueChannel::new();
    let park = Park::new();
    let (stop, stop_rx) = oneshot::channel::<()>();
    let mut run = tokio::spawn(
        dispatcher(&park, store.clone(), channel.clone(), TurnFailure::Fatal).run_until(
            async move {
                let _ = stop_rx.await;
            },
        ),
    );
    tx.send(msg("acme/web/u1")).await.unwrap();
    tx.send(msg("acme/web/u1/c2")).await.unwrap();
    channel.wait_taken(2).await;
    park.wait_arrived(1).await;
    stop.send(()).unwrap();
    settle().await;
    assert!(!run.is_finished(), "returned with turns still to run");

    park.let_go(2);
    tokio::time::timeout(DEADLINE, &mut run)
        .await
        .expect("the dispatcher drains and returns")
        .expect("no panic")
        .expect("no error");
    for s in ["acme/web/u1", "acme/web/u1/c2"] {
        assert_eq!(user_said(&store, s).await, vec![s.to_string()], "{s} ran");
    }
}

/// Under `Isolate` the customer's turn holding the owner permit panics;
/// the permit comes back, so their other conversation, waiting for it,
/// still runs.
#[tokio::test]
async fn a_failing_turn_gives_its_owner_permit_back() {
    let store = Arc::new(InMemoryStore::new());
    let (channel, tx) = QueueChannel::new();
    let park = Park::new();
    let run =
        tokio::spawn(dispatcher(&park, store.clone(), channel.clone(), TurnFailure::Isolate).run());
    tx.send(Incoming::text(
        SessionId("acme/web/u1".into()),
        PANIC.into(),
    ))
    .await
    .unwrap();
    tx.send(msg("acme/web/u1/c2")).await.unwrap();
    channel.wait_taken(2).await;
    park.wait_arrived(1).await;
    park.let_go(2);
    drop(tx);

    tokio::time::timeout(DEADLINE, run)
        .await
        .expect("the waiting conversation got the permit")
        .expect("no panic")
        .expect("a contained panic ends one session, not the run");
    assert_eq!(
        user_said(&store, "acme/web/u1/c2").await,
        vec!["acme/web/u1/c2".to_string()]
    );
}
