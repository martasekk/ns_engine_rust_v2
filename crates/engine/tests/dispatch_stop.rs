//! `Dispatcher::run_until`: a dispatcher told to stop takes nothing more from
//! its channel, finishes what it took, and leaves the rest for a successor on
//! the same channel (plan `docs/plans/2026-12-09-one-process.md`, 3b, B1).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use nscore::*;
use nsengine::dispatch::Dispatcher;
use nsengine::store::{InMemoryStore, NoopConsolidator};
use nsengine::turn::{Engine, EngineConfig};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch, Semaphore};

/// Every wait in these tests is bounded by this, never a sleep.
const DEADLINE: Duration = Duration::from_secs(5);

/// The hub's `BotChannel` in miniature: an mpsc receiver behind a
/// `tokio::sync::Mutex`, so `recv` is cancel-safe the same way. Counts the
/// messages it has handed out.
struct QueueChannel {
    rx: tokio::sync::Mutex<mpsc::Receiver<Incoming>>,
    taken: watch::Sender<usize>,
}

impl QueueChannel {
    fn new() -> (Arc<Self>, mpsc::Sender<Incoming>) {
        let (tx, rx) = mpsc::channel(64);
        let (taken, _) = watch::channel(0);
        let channel = Arc::new(Self {
            rx: tokio::sync::Mutex::new(rx),
            taken,
        });
        (channel, tx)
    }

    fn taken(&self) -> usize {
        *self.taken.borrow()
    }

    /// Waits until at least `n` messages have been taken.
    async fn wait_taken(&self, n: usize) {
        let mut rx = self.taken.subscribe();
        tokio::time::timeout(DEADLINE, rx.wait_for(|t| *t >= n))
            .await
            .expect("the dispatcher took the messages in time")
            .expect("the counter lives as long as the channel");
    }

    /// What is still in the channel, read straight off the queue.
    async fn left(&self) -> Vec<String> {
        let mut rx = self.rx.lock().await;
        let mut out = Vec::new();
        while let Ok(m) = rx.try_recv() {
            out.push(m.text);
        }
        out
    }
}

#[async_trait::async_trait]
impl Channel for QueueChannel {
    async fn recv(&self) -> Result<Incoming, ChannelError> {
        let got = self.rx.lock().await.recv().await;
        match got {
            Some(m) => {
                // No await between the receive and the count, so a dropped
                // `recv` can never have taken a message it did not count.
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

/// Parks every turn until the gate opens; counts the turns that reached it.
struct GatedEmitter {
    gate: Arc<Semaphore>,
    arrived: watch::Sender<usize>,
}

#[async_trait::async_trait]
impl Emitter for GatedEmitter {
    async fn propose(
        &self,
        _ctx: EmitterContext,
        _legal: &LegalActionSet,
    ) -> Result<Proposal, EmitError> {
        self.arrived.send_modify(|n| *n += 1);
        drop(self.gate.acquire().await.expect("the gate is never closed"));
        Ok(Proposal {
            rationale: "".into(),
            action: "respond_directly".into(),
            args: serde_json::json!({}),
        })
    }
}

/// A gate shut until `open`, and the count of turns waiting at it.
struct Gate {
    gate: Arc<Semaphore>,
    arrived: watch::Sender<usize>,
}

impl Gate {
    fn shut() -> Self {
        Self {
            gate: Arc::new(Semaphore::new(0)),
            arrived: watch::channel(0).0,
        }
    }

    fn open() -> Self {
        let g = Self::shut();
        g.release();
        g
    }

    fn emitter(&self) -> Box<dyn Emitter> {
        Box::new(GatedEmitter {
            gate: self.gate.clone(),
            arrived: self.arrived.clone(),
        })
    }

    fn release(&self) {
        self.gate.add_permits(Semaphore::MAX_PERMITS / 2);
    }

    /// Waits until at least `n` turns are at the gate.
    async fn wait_arrived(&self, n: usize) {
        let mut rx = self.arrived.subscribe();
        tokio::time::timeout(DEADLINE, rx.wait_for(|a| *a >= n))
            .await
            .expect("the turns reached the emitter in time")
            .expect("the counter lives as long as the gate");
    }
}

/// One dispatcher on `channel`, its engine writing to `store`.
fn dispatcher(
    gate: &Gate,
    store: Arc<InMemoryStore>,
    channel: Arc<QueueChannel>,
    slots: usize,
) -> Dispatcher {
    let channel: Arc<dyn Channel> = channel;
    let mut b = HarnessBuilder::new();
    b.set_emitter(gate.emitter());
    b.set_memory(store);
    b.set_shared_channel(channel.clone());
    b.set_consolidator(Box::new(NoopConsolidator));
    let engine = Engine::with_clock(
        b.build().unwrap(),
        EngineConfig {
            worker_slots: slots,
            max_echo_ratio: 1.1,
            ..EngineConfig::default()
        },
        Box::new(|| Timestamp(42)),
    );
    Dispatcher::new(Arc::new(engine), channel, slots)
}

fn msg(session: &str, text: &str) -> Incoming {
    Incoming::text(SessionId(session.into()), text.into())
}

/// The stop future the way a caller builds it from a oneshot.
fn stop_signal() -> (oneshot::Sender<()>, impl std::future::Future<Output = ()>) {
    let (tx, rx) = oneshot::channel::<()>();
    (tx, async move {
        let _ = rx.await;
    })
}

/// A session's `UserSaid` lines in log order, each with its turn.
async fn user_said(store: &InMemoryStore, session: &str) -> Vec<(u32, String)> {
    store
        .load(&SessionId(session.into()))
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.kind {
            EventKind::UserSaid { text } => Some((e.turn, text)),
            _ => None,
        })
        .collect()
}

/// A stop arriving while the dispatcher waits on the channel, with a message
/// landing in the channel right behind it: the stop wins, and that message
/// is never taken.
#[tokio::test]
async fn no_message_is_taken_after_the_stop() {
    let store = Arc::new(InMemoryStore::new());
    let (channel, tx) = QueueChannel::new();
    let gate = Gate::shut();
    let (stop, stop_fut) = stop_signal();
    let run =
        tokio::spawn(dispatcher(&gate, store.clone(), channel.clone(), 1).run_until(stop_fut));

    tx.send(msg("a", "one")).await.unwrap();
    gate.wait_arrived(1).await;
    stop.send(()).unwrap();
    tx.send(msg("a", "two")).await.unwrap();
    gate.release();

    tokio::time::timeout(DEADLINE, run)
        .await
        .expect("the dispatcher returns once its turn is done")
        .expect("no panic")
        .expect("no error");
    assert_eq!(channel.taken(), 1, "nothing was taken after the stop");
    assert_eq!(channel.left().await, vec!["two".to_string()]);
    assert_eq!(user_said(&store, "a").await, vec![(1, "one".to_string())]);
}

/// The stop arrives with two turns parked in flight and a third message
/// waiting in a session's mailbox. `run_until` does not return before all
/// three have run, each session in order.
#[tokio::test]
async fn turns_in_flight_and_mailbox_messages_finish_before_run_until_returns() {
    let store = Arc::new(InMemoryStore::new());
    let (channel, tx) = QueueChannel::new();
    let gate = Gate::shut();
    let (stop, stop_fut) = stop_signal();
    let mut run =
        tokio::spawn(dispatcher(&gate, store.clone(), channel.clone(), 2).run_until(stop_fut));

    for (s, t) in [("a", "a one"), ("a", "a two"), ("b", "b one")] {
        tx.send(msg(s, t)).await.unwrap();
    }
    channel.wait_taken(3).await;
    gate.wait_arrived(2).await;
    stop.send(()).unwrap();
    // Both turns are parked at the gate, so the drain cannot be over.
    tokio::task::yield_now().await;
    assert!(!run.is_finished(), "returned with turns still in flight");

    gate.release();
    tokio::time::timeout(DEADLINE, &mut run)
        .await
        .expect("the dispatcher drains and returns")
        .expect("no panic")
        .expect("no error");
    assert_eq!(
        user_said(&store, "a").await,
        vec![(1, "a one".to_string()), (2, "a two".to_string())],
        "the in-flight turn and the mailbox message both ran, in order"
    );
    assert_eq!(user_said(&store, "b").await, vec![(1, "b one".to_string())]);
}

/// Hazard 1 in the engine's terms: an old dispatcher stops with one turn in
/// flight and one message in the mailbox, two more wait in the channel; a
/// new engine's dispatcher on the same channel starts after the old one
/// returned and runs those two. The session's log is turns 1-4, in order.
#[tokio::test]
async fn a_successor_on_the_same_channel_gets_the_rest_in_order() {
    let store = Arc::new(InMemoryStore::new());
    let (channel, tx) = QueueChannel::new();
    let old_gate = Gate::shut();
    let (stop, stop_fut) = stop_signal();
    let old =
        tokio::spawn(dispatcher(&old_gate, store.clone(), channel.clone(), 1).run_until(stop_fut));

    tx.send(msg("a", "one")).await.unwrap();
    tx.send(msg("a", "two")).await.unwrap();
    channel.wait_taken(2).await;
    old_gate.wait_arrived(1).await;
    stop.send(()).unwrap();
    tx.send(msg("a", "three")).await.unwrap();
    tx.send(msg("a", "four")).await.unwrap();
    old_gate.release();
    tokio::time::timeout(DEADLINE, old)
        .await
        .expect("the old dispatcher drains and returns")
        .expect("no panic")
        .expect("no error");
    assert_eq!(channel.taken(), 2, "the old dispatcher took only two");

    let new_gate = Gate::open();
    let new = tokio::spawn(dispatcher(&new_gate, store.clone(), channel.clone(), 1).run());
    drop(tx);
    tokio::time::timeout(DEADLINE, new)
        .await
        .expect("the successor ends when the channel closes")
        .expect("no panic")
        .expect("no error");
    assert_eq!(*new_gate.arrived.borrow(), 2, "the successor ran the rest");
    assert_eq!(
        user_said(&store, "a").await,
        ["one", "two", "three", "four"]
            .into_iter()
            .zip(1..)
            .map(|(t, n)| (n, t.to_string()))
            .collect::<Vec<_>>(),
        "four turns, in order, none lost and none run twice"
    );
}

/// A stop sent before `run_until` is first polled is not missed: it
/// returns at once and takes nothing, though a message is waiting.
#[tokio::test]
async fn a_stop_sent_before_the_first_poll_returns_with_nothing_taken() {
    let store = Arc::new(InMemoryStore::new());
    let (channel, tx) = QueueChannel::new();
    tx.send(msg("a", "one")).await.unwrap();
    let gate = Gate::open();
    let (stop, stop_fut) = stop_signal();
    stop.send(()).unwrap();

    tokio::time::timeout(
        DEADLINE,
        dispatcher(&gate, store.clone(), channel.clone(), 1).run_until(stop_fut),
    )
    .await
    .expect("returns promptly")
    .expect("no error");
    assert_eq!(channel.taken(), 0);
    assert_eq!(channel.left().await, vec!["one".to_string()]);
    assert!(user_said(&store, "a").await.is_empty());
}

/// `run` is still "until the channel closes": every message in it runs and
/// then it returns `Ok`.
#[tokio::test]
async fn run_still_ends_when_the_channel_closes() {
    let store = Arc::new(InMemoryStore::new());
    let (channel, tx) = QueueChannel::new();
    tx.send(msg("a", "one")).await.unwrap();
    tx.send(msg("b", "one")).await.unwrap();
    drop(tx);
    let gate = Gate::open();

    tokio::time::timeout(
        DEADLINE,
        dispatcher(&gate, store.clone(), channel.clone(), 1).run(),
    )
    .await
    .expect("run ends when the channel closes")
    .expect("no error");
    assert_eq!(channel.taken(), 2);
    for s in ["a", "b"] {
        assert_eq!(user_said(&store, s).await, vec![(1, "one".to_string())]);
    }
}

/// The inbox lets one session hold 32 unfinished messages
/// (`UNFINISHED_CAP` in `channel-hub/src/inbox.rs`, which this crate cannot
/// see): one in flight and 31 waiting. Those 31 fit in the session's mailbox,
/// so the dispatcher still reads the bot's queue and another session's turn
/// runs beside the parked one.
#[tokio::test]
async fn a_session_at_the_inbox_cap_does_not_stall_another() {
    const INBOX_SESSION_CAP: usize = 32;
    let store = Arc::new(InMemoryStore::new());
    let (channel, tx) = QueueChannel::new();
    let gate = Gate::shut();
    let (stop, stop_fut) = stop_signal();
    let run =
        tokio::spawn(dispatcher(&gate, store.clone(), channel.clone(), 2).run_until(stop_fut));

    for n in 1..=INBOX_SESSION_CAP {
        tx.send(msg("a", &format!("a {n}"))).await.unwrap();
    }
    tx.send(msg("b", "b one")).await.unwrap();
    // a's first turn and b's turn, both parked at the gate.
    gate.wait_arrived(2).await;
    assert_eq!(
        channel.taken(),
        INBOX_SESSION_CAP + 1,
        "every message taken"
    );

    stop.send(()).unwrap();
    gate.release();
    tokio::time::timeout(DEADLINE, run)
        .await
        .expect("the dispatcher drains and returns")
        .expect("no panic")
        .expect("no error");
    assert_eq!(user_said(&store, "a").await.len(), INBOX_SESSION_CAP);
    assert_eq!(user_said(&store, "b").await, vec![(1, "b one".to_string())]);
}
