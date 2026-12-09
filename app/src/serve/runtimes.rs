//! One-process plan B4 (3b; review M1, M2, S3, S4; Q17): the bots `serve` runs, each a
//! [`BotRuntime`] owned by a task of its own, and the one reconcile task that owns those tasks.
//!
//! `serve` starts its bots as a reconcile from the empty set to the loaded one: every bot goes
//! through the same "added" path a later reconcile takes. After that, a wanted set sent through
//! a [`Reconciler`] adds, changes and removes bots while serve runs (B4b):
//!
//! - **Added**: its queue, its engine, its inbox rows put back to waiting and its pumps (one per
//!   platform, and its session pump, D5), its dispatcher, the resolver.
//! - The session pump, like the platform pumps, outlives an engine swap: a message taken in
//!   meanwhile waits in the inbox or the queue for the new engine.
//! - **Changed**: the new engine is built while the old one serves; a build that fails leaves
//!   the old one serving. Then the old dispatcher is stopped, and only once it has returned does
//!   the new one start, on the same hub channel (hazard 1).
//! - **Removed**: out of the resolver, its pumps (the session pump too) stopped, its queue
//!   closed, and its dispatcher left to drain to `Closed` (S3): everything already in its queue
//!   is answered.
//!
//! Each bot's changes run in that bot's own task, one after another, so one bot's drain holds
//! up no other bot (S4). The reconcile task ([`Runtimes::run`]) is the one long-lived task in
//! `run_all`'s set (M1). It ends `Ok` only once the hub has shut down and every bot has
//! drained; a dispatcher that fails, also during a drain, ends it with that bot's error, so
//! serve stops with the status it always had; a planned stop ends nothing.

use super::auth::ServeAuth;
use crate::bots::BotConfig;
use crate::factory::{self, StartupError};
use nsadmin::BotState;
use nschannel_http::PlatformEndpoint;
use nschannel_hub::Hub;
use nscore::Channel;
use nsengine::dispatch::{Dispatcher, ShardSlots, TurnFailure};
use nsengine::turn::EngineError;
use nsmemory_sqlite::SqliteStore;
use nssettings::diff::{bot_diff, BotId, SharedPart};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{Id, JoinError, JoinSet};

/// What the operator asked of a bot that does not build at start (Q4, Q17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartFlag {
    /// `--keep-up`: the other bots serve.
    KeepUp,
    /// `--strict`: serve stops, as before.
    Strict,
}

/// What serve does when a bot does not build at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnRefusal {
    /// The bot is reported by name and the other bots serve.
    KeepUp,
    /// Serve stops with the bot's error, so a supervisor sees it.
    Exit,
}

/// Q4's rule (Q17): a flag decides; without one, a start from a terminal keeps the other bots
/// up and an unattended one exits, as serve always has.
pub(crate) fn on_refusal(stdin_is_terminal: bool, flag: Option<StartFlag>) -> OnRefusal {
    match flag {
        Some(StartFlag::KeepUp) => OnRefusal::KeepUp,
        Some(StartFlag::Strict) => OnRefusal::Exit,
        None if stdin_is_terminal => OnRefusal::KeepUp,
        None => OnRefusal::Exit,
    }
}

/// Serve's start flags that do not make sense together.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum StartFlagError {
    /// Both `--keep-up` and `--strict` were given.
    #[error("`ns-app serve` takes --keep-up or --strict, not both")]
    Both,
}

/// Takes `--keep-up` and `--strict` out of serve's arguments, and returns the rest as they were.
pub(crate) fn take_start_flag(
    args: Vec<String>,
) -> Result<(Option<StartFlag>, Vec<String>), StartFlagError> {
    let mut flag = None;
    let mut rest = Vec::with_capacity(args.len());
    for arg in args {
        let this = match arg.as_str() {
            "--keep-up" => StartFlag::KeepUp,
            "--strict" => StartFlag::Strict,
            _ => {
                rest.push(arg);
                continue;
            }
        };
        if flag.is_some_and(|given| given != this) {
            return Err(StartFlagError::Both);
        }
        flag = Some(this);
    }
    Ok((flag, rest))
}

/// Why a bot was not added, or not changed.
#[derive(Debug, thiserror::Error)]
pub(super) enum AddError {
    /// Its engine did not build: this bot is refused (a changed bot keeps its old engine), the
    /// others are not touched.
    #[error("{0}")]
    Build(StartupError),
    /// The resolver could not be made with it in: under shared auth a second web bot, or a web
    /// bot with the serve token unset. This bot is refused.
    #[error("{0}")]
    Resolver(StartupError),
    /// What every bot shares failed (the hub closed, the store): at start serve stops whatever
    /// the flags; at a later reconcile the bot is refused.
    #[error("{0}")]
    Shared(StartupError),
}

impl AddError {
    /// Whether serve may run on without this bot (Q17), rather than stop.
    pub(super) fn refuses_one_bot(&self) -> bool {
        matches!(self, Self::Build(_) | Self::Resolver(_))
    }

    /// The startup error, to stop serve with as it always stopped.
    pub(super) fn into_startup(self) -> StartupError {
        match self {
            Self::Build(e) | Self::Resolver(e) | Self::Shared(e) => e,
        }
    }
}

/// Where a variable's value is read: the process environment under serve, a table in tests.
pub(super) type Keys = crate::env::Keys;

/// What [`Build`] returns: a bot's engine on its channel, or why it did not build.
pub(super) type Building =
    Pin<Box<dyn Future<Output = Result<factory::BuiltBot, StartupError>> + Send>>;

/// How a bot's engine is built on its hub channel: [`factory::build_engine`] under serve; tests
/// put a scripted engine in its place (B4b's seam), so a turn really runs without a model.
pub(super) type Build = Arc<dyn Fn(BotConfig, Arc<dyn Channel>) -> Building + Send + Sync>;

/// What building and serving a bot needs, the same for every bot.
pub(super) struct Shared {
    pub(super) hub: Arc<Hub>,
    /// The one store: every engine's memory, and the platforms' inbox.
    pub(super) sqlite: Arc<SqliteStore>,
    /// The ceiling on turns running at once across every bot.
    pub(super) shard: ShardSlots,
    /// Where `[serve] listen` landed, for the engine's banner.
    pub(super) addr: SocketAddr,
    /// The platform endpoints, each running one pump per bot.
    pub(super) platforms: Vec<Arc<PlatformEndpoint>>,
    /// The resolver both listeners hold.
    pub(super) auth: Arc<ServeAuth>,
    /// Where the resolver reads its keys, and a build every key that is not a bot's own.
    pub(super) keys: Keys,
    /// Where a build reads a bot's own key variables (page plan 3d): `.env` as it is now
    /// (`secrets::current`) under serve.
    pub(super) own_keys: Keys,
    /// `--max-requests`, for every engine.
    pub(super) max_requests: Option<u32>,
}

/// One running bot. Owned by its bot's task, which alone changes it.
pub(super) struct BotRuntime {
    /// Its config as loaded and normalised: what its engine was built from.
    config: BotConfig,
    /// Its hub queue's channel, which a successor dispatcher takes over.
    channel: Arc<dyn Channel>,
    /// Its dispatcher's task: one at most, none once it has ended. Dropping the set aborts it.
    dispatcher: JoinSet<Result<(), EngineError>>,
    /// Tells its dispatcher to stop taking messages ([`Dispatcher::run_until`]). Dropping it is
    /// not a stop. `None` once sent.
    stop: Option<oneshot::Sender<()>>,
    /// The endpoints its pumps run on.
    pumps: Vec<Arc<PlatformEndpoint>>,
}

/// What the start did.
#[derive(Debug, Default)]
pub(super) struct Started {
    /// Inbox rows the last run took and did not finish, put back to waiting.
    pub(super) requeued: usize,
    /// The bots refused, in the order they were loaded, each with its error.
    pub(super) refused: Vec<(BotId, AddError)>,
}

/// What a reconcile did to one bot (3b "Applied").
#[derive(Debug, Clone)]
pub(super) enum BotOutcome {
    /// It runs as wanted already: nothing was done.
    Unchanged,
    /// Added, changed or removed as wanted.
    Applied,
    /// Still under way when the caller stopped waiting: being built, or its old turns are still
    /// finishing. It goes on, and a later reconcile reports what came of it.
    Restarting,
    /// Not applied: it is not added, or a changed bot keeps its old engine.
    Refused(Arc<AddError>),
    /// Serve stopped before it was applied.
    Stopped,
}

/// Why a reconcile could not be sent.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum ReconcileError {
    /// The reconcile task has ended: serve is stopping.
    #[error("serve is stopping, so no bot can be added, changed or removed")]
    Stopped,
}

/// Sends a wanted set to the reconcile task from any task, and waits for what each bot made
/// of it: B5's watch and C2b's `after_save` hold one. Cheap to clone.
#[derive(Clone)]
pub(super) struct Reconciler {
    requests: mpsc::Sender<Request>,
    /// What each bot is doing now, for the settings page (C2b).
    board: Arc<Mutex<Board>>,
}

/// What each bot is doing now, and the shared sections the watch last found changed: what the
/// settings page's live view reads (one-process plan C2b). Each bot's task writes its own entry.
/// A std lock, held only to read or replace an entry, never across `.await`.
#[derive(Default)]
struct Board {
    bots: BTreeMap<BotId, BotState>,
    needs_restart: Vec<SharedPart>,
}

fn board(board: &Mutex<Board>) -> MutexGuard<'_, Board> {
    board.lock().unwrap_or_else(|p| p.into_inner())
}

/// How many reconciles may wait for the reconcile task at once before a sender waits too.
const WAITING_RECONCILES: usize = 8;

impl Reconciler {
    /// Applies `wanted` (normalised, as serve's start set is) and returns, per bot, what came of
    /// it: every wanted bot, in `wanted`'s order, then every running bot it removes. Returns
    /// once each is applied or refused, or once `patience` has passed: a bot still under way is
    /// then [`BotOutcome::Restarting`] and goes on in its own task.
    pub(super) async fn reconcile(
        &self,
        wanted: Vec<BotConfig>,
        patience: Duration,
    ) -> Result<Vec<(BotId, BotOutcome)>, ReconcileError> {
        let deadline = tokio::time::Instant::now() + patience;
        let (answer, tickets) = oneshot::channel();
        self.requests
            .send(Request { wanted, answer })
            .await
            .map_err(|_| ReconcileError::Stopped)?;
        // The reconcile task answers at once: it hands the work to the bots' tasks.
        let tickets = tickets.await.map_err(|_| ReconcileError::Stopped)?;
        let mut report = Vec::with_capacity(tickets.len());
        for (bot, ticket) in tickets {
            let outcome = match tokio::time::timeout_at(deadline, ticket).await {
                Ok(Ok(outcome)) => outcome,
                Ok(Err(_)) => BotOutcome::Stopped,
                Err(_) => BotOutcome::Restarting,
            };
            report.push((bot, outcome));
        }
        Ok(report)
    }

    /// What each bot is doing now, by id, and the shared sections waiting for a restart.
    pub(super) fn live(&self) -> (Vec<(BotId, BotState)>, Vec<SharedPart>) {
        let board = board(&self.board);
        let bots = board
            .bots
            .iter()
            .map(|(bot, state)| (bot.clone(), state.clone()))
            .collect();
        (bots, board.needs_restart.clone())
    }

    /// The shared sections that differ from what serve started with, as the watch last found
    /// them: what the live view says waits for a restart.
    pub(super) fn waiting_for_restart(&self, parts: Vec<SharedPart>) {
        board(&self.board).needs_restart = parts;
    }
}

/// One reconcile, as the reconcile task receives it.
struct Request {
    wanted: Vec<BotConfig>,
    /// Each bot's ticket, for the caller to wait on.
    answer: oneshot::Sender<Tickets>,
}

/// Per bot, where its outcome will arrive.
type Tickets = Vec<(BotId, oneshot::Receiver<BotOutcome>)>;

/// What one bot's task is asked: run this config, or (`None`) run nothing.
struct Order {
    want: Option<BotConfig>,
    answer: oneshot::Sender<BotOutcome>,
}

/// What the reconcile task ends with, as `run_all` reads it: a bot and its dispatcher's end.
type Ended = (String, Result<(), EngineError>);

/// What every bot's task shares.
struct Inner {
    shared: Shared,
    build: Build,
    /// The bots the resolver takes, as configured: those running, and at start those of the
    /// start set not added yet (their queues are open). A std lock: never held across `.await`,
    /// and a swap of the resolver is made under it, so two bots' swaps cannot cross.
    served: Mutex<BTreeMap<BotId, BotConfig>>,
    /// What each bot is doing now, shared with every [`Reconciler`].
    board: Arc<Mutex<Board>>,
}

/// The bots serve runs, by id, and what building one needs.
pub(super) struct Runtimes {
    inner: Arc<Inner>,
    /// Each bot's task, by bot: every bot added or asked for since the start keeps one, so all
    /// changes to one bot, a re-add after a removal too, run one after another.
    bots: HashMap<BotId, mpsc::UnboundedSender<Order>>,
    /// Every bot's task, owned here (M1); each owns its dispatcher.
    tasks: JoinSet<Result<(), EngineError>>,
    /// Which bot each task runs.
    names: HashMap<Id, BotId>,
    requests: mpsc::Receiver<Request>,
    /// Kept so the request channel stays open while the reconcile task runs.
    requests_tx: mpsc::Sender<Request>,
}

impl Runtimes {
    /// No bot runs yet. Engines are built by [`factory::build_engine`].
    pub(super) fn new(shared: Shared) -> Self {
        let build = factory_build(&shared);
        Self::with_build(shared, build)
    }

    /// No bot runs yet; engines are built by `build`.
    pub(super) fn with_build(shared: Shared, build: Build) -> Self {
        let (requests_tx, requests) = mpsc::channel(WAITING_RECONCILES);
        Self {
            inner: Arc::new(Inner {
                shared,
                build,
                served: Mutex::new(BTreeMap::new()),
                board: Arc::default(),
            }),
            bots: HashMap::new(),
            tasks: JoinSet::new(),
            names: HashMap::new(),
            requests,
            requests_tx,
        }
    }

    /// Where a wanted set is sent once [`run`](Self::run) runs.
    pub(super) fn reconciler(&self) -> Reconciler {
        Reconciler {
            requests: self.requests_tx.clone(),
            board: self.inner.board.clone(),
        }
    }

    /// Serve's start: the reconcile from no bot to `set` (normalised), each added bot in the
    /// set's order. `opened` holds the queues serve opened before the bind, by bot.
    ///
    /// A bot that does not build is refused and leaves nothing behind. Under
    /// [`OnRefusal::KeepUp`] the others are added and the refused ones come back in
    /// [`Started`]; under [`OnRefusal::Exit`] the first refusal is the `Err`. A failure of what
    /// every bot shares is always the `Err`.
    pub(super) async fn start(
        &mut self,
        set: &[BotConfig],
        mut opened: HashMap<String, Arc<dyn Channel>>,
        on_refusal: OnRefusal,
    ) -> Result<Started, AddError> {
        let added = bot_diff(&self.inner.served_set(), set).added;
        // Their queues are open, so the resolver serve made at start already takes them.
        self.inner.served().extend(
            added
                .iter()
                .map(|bot| (BotId::new(bot.id.clone()), bot.clone())),
        );
        let mut started = Started::default();
        for bot in added {
            let id = BotId::new(bot.id.clone());
            let channel = opened.remove(&bot.id);
            match add(&self.inner, bot, channel).await {
                Ok((runtime, requeued)) => {
                    started.requeued += requeued;
                    self.inner.mark(&id, BotState::Running);
                    self.spawn_bot(id, Some(runtime));
                }
                Err(e) if e.refuses_one_bot() && on_refusal == OnRefusal::KeepUp => {
                    self.inner.mark(&id, refused(&e, false));
                    started.refused.push((id, e));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(started)
    }

    /// Spawns `bot`'s task, running `live` if it runs already, and keeps its sender.
    fn spawn_bot(&mut self, bot: BotId, live: Option<BotRuntime>) -> mpsc::UnboundedSender<Order> {
        // Unbounded so the reconcile task never waits on a bot that is draining; a bot's task
        // takes every order waiting each time it is free, so they cannot pile up.
        let (tx, rx) = mpsc::unbounded_channel();
        let task = bot_task(self.inner.clone(), bot.clone(), live, rx);
        self.spawn_task(bot.clone(), task);
        self.bots.insert(bot, tx.clone());
        tx
    }

    /// Spawns `run` as `bot`'s task, in the set the reconcile task owns.
    fn spawn_task<F>(&mut self, bot: BotId, run: F) -> Id
    where
        F: Future<Output = Result<(), EngineError>> + Send + 'static,
    {
        let task = self.tasks.spawn(run).id();
        self.names.insert(task, bot);
        task
    }

    /// Spawns `run` in the reconcile task's set as if it were `bot`'s dispatcher (B4a's tests).
    #[cfg(test)]
    fn spawn_dispatcher<F>(&mut self, bot: BotId, run: F) -> Id
    where
        F: Future<Output = Result<(), EngineError>> + Send + 'static,
    {
        self.spawn_task(bot, run)
    }

    /// The reconcile task (M1): takes reconciles, and waits on every bot's task and on the hub's
    /// shutdown.
    ///
    /// - A bot's task that ends with an error (its dispatcher failed, also during a drain), or
    ///   that fails, ends this with that bot's error, so `run_all` stops serve with the status
    ///   it always had.
    /// - A dispatcher that ends because it was asked to (a change or a removal) ends nothing.
    /// - With no bot at all this keeps serve up until the hub shuts down.
    /// - `Ok` once the hub has shut down and every bot has drained. From the shutdown on, no
    ///   reconcile is taken.
    ///
    /// Returning drops the set, which aborts the bots' tasks left, and with them their
    /// dispatchers.
    pub(super) async fn run(mut self) -> Ended {
        let hub = self.inner.shared.hub.clone();
        let shut_down = shut_down(&hub);
        tokio::pin!(shut_down);
        let mut closed = false;
        loop {
            tokio::select! {
                () = &mut shut_down, if !closed => {
                    closed = true;
                    self.stop_taking();
                }
                request = self.requests.recv(), if !closed => {
                    // `None` cannot come: `requests_tx` is held here.
                    if let Some(request) = request {
                        let tickets = self.reconcile(request.wanted);
                        // A caller that stopped waiting leaves the bots to it all the same.
                        let _ = request.answer.send(tickets);
                    }
                }
                Some(done) = self.tasks.join_next_with_id(), if !self.tasks.is_empty() => {
                    if let Some(stop) = self.ended(done) {
                        return stop;
                    }
                }
                else => return ("reconcile".to_string(), Ok(())),
            }
        }
    }

    /// After the hub's shutdown: no more reconciles, and every bot's task, once its dispatcher
    /// has drained, ends.
    fn stop_taking(&mut self) {
        self.requests.close();
        // Dropped unanswered: their callers learn that serve is stopping.
        while self.requests.try_recv().is_ok() {}
        self.bots.clear();
    }

    /// Hands `wanted` to the bots' tasks: each wanted bot is asked to run its config, and every
    /// other bot with a task to run nothing. Each bot's task decides against what it runs (a
    /// change may be under way), so an unchanged bot answers at once. The tickets are those of
    /// the wanted bots and of the running bots the diff removes; a bot neither wanted nor
    /// running (refused before, or still draining) is asked too, but not reported.
    fn reconcile(&mut self, wanted: Vec<BotConfig>) -> Tickets {
        let removed = bot_diff(&self.inner.served_set(), &wanted).removed;
        let mut tickets = Vec::with_capacity(wanted.len() + removed.len());
        let mut asked = BTreeSet::new();
        for bot in wanted {
            let id = BotId::new(bot.id.clone());
            asked.insert(id.clone());
            let ticket = self.order(id.clone(), Some(bot));
            tickets.push((id, ticket));
        }
        for id in removed {
            if asked.insert(id.clone()) {
                let ticket = self.order(id.clone(), None);
                tickets.push((id, ticket));
            }
        }
        let rest: Vec<BotId> = self
            .bots
            .keys()
            .filter(|id| !asked.contains(*id))
            .cloned()
            .collect();
        for id in rest {
            drop(self.order(id, None));
        }
        tickets
    }

    /// Sends `bot`'s task one order, spawning the task if the bot has none yet.
    fn order(&mut self, bot: BotId, want: Option<BotConfig>) -> oneshot::Receiver<BotOutcome> {
        let (answer, ticket) = oneshot::channel();
        let mut order = Order { want, answer };
        if let Some(tx) = self.bots.get(&bot) {
            match tx.send(order) {
                Ok(()) => return ticket,
                // Its task has ended: a new one takes the order.
                Err(mpsc::error::SendError(back)) => order = back,
            }
        }
        let tx = self.spawn_bot(bot, None);
        // Cannot fail: the task just spawned holds the receiver until it ends, and it takes
        // this order first. A failure drops the order, and the caller reads `Stopped`.
        let _ = tx.send(order);
        ticket
    }

    /// A bot's task's end: `Some` when it ends serve.
    fn ended(&mut self, done: Result<(Id, Result<(), EngineError>), JoinError>) -> Option<Ended> {
        let (task, outcome) = match done {
            Ok((task, outcome)) => (task, outcome),
            // `RunStop::Task` takes a `JoinError` only from `run_all`'s own set, so a failed
            // task comes back as that bot's channel error, with the same status.
            Err(e) => (e.id(), Err(task_ended(&e))),
        };
        let bot = self.names.remove(&task);
        match outcome {
            // Only after the shutdown: its sender is gone, unless a new task took its place.
            Ok(()) => {
                if let Some(bot) = &bot {
                    if self.bots.get(bot).is_some_and(|tx| tx.is_closed()) {
                        self.bots.remove(bot);
                    }
                }
                None
            }
            Err(error) => {
                let bot = bot.map_or_else(|| "a dispatcher".to_string(), |b| b.to_string());
                Some((bot, Err(error)))
            }
        }
    }
}

impl Inner {
    fn served(&self) -> MutexGuard<'_, BTreeMap<BotId, BotConfig>> {
        self.served.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Says what `bot` is doing now.
    fn mark(&self, bot: &BotId, state: BotState) {
        board(&self.board).bots.insert(bot.clone(), state);
    }

    /// `bot` runs nothing and is asked nothing: it leaves the live view.
    fn unmark(&self, bot: &BotId) {
        board(&self.board).bots.remove(bot);
    }

    /// The bots the resolver takes now, by id.
    fn served_set(&self) -> Vec<BotConfig> {
        self.served().values().cloned().collect()
    }

    /// Whether the resolver could take `bot` as configured, beside the other bots it takes: a
    /// refusal comes before anything is built. Changes nothing.
    fn check(&self, bot: &BotConfig) -> Result<(), StartupError> {
        let mut with = self.served().clone();
        with.insert(BotId::new(bot.id.clone()), bot.clone());
        let with: Vec<BotConfig> = with.into_values().collect();
        factory::serve_resolver_with(&with, &*self.shared.keys).map(|_| ())
    }

    /// Puts `bot` as configured in the resolver, in place of what it was. A swap that cannot be
    /// made changes nothing and is the `Err`.
    fn serve(&self, bot: &BotConfig) -> Result<(), StartupError> {
        let id = BotId::new(bot.id.clone());
        let mut served = self.served();
        let before = served.insert(id.clone(), bot.clone());
        let set: Vec<BotConfig> = served.values().cloned().collect();
        if let Err(e) = self.shared.auth.swap(&set, &*self.shared.keys) {
            match before {
                Some(before) => served.insert(id, before),
                None => served.remove(&id),
            };
            return Err(e);
        }
        Ok(())
    }

    /// Takes `bot` out of the resolver: with no bot left it refuses every token. A swap that
    /// cannot be made keeps the resolver in place, said in one line; the bot's messages are
    /// refused anyway once its queue is closed.
    fn unserve(&self, bot: &BotId) {
        let mut served = self.served();
        if served.remove(bot).is_none() {
            return;
        }
        if served.is_empty() {
            self.shared.auth.refuse_all();
            return;
        }
        let set: Vec<BotConfig> = served.values().cloned().collect();
        if let Err(e) = self.shared.auth.swap(&set, &*self.shared.keys) {
            eprintln!("ns-app serve: the resolver keeps the bots it had: {e}");
        }
    }
}

/// Serve's builder: [`factory::build_engine`] on the bot's channel and the one store, reading
/// the bot's own keys through `own_keys` and every other through `keys` (page plan 3d).
fn factory_build(shared: &Shared) -> Build {
    let addr = shared.addr;
    let store: Arc<dyn nscore::MemoryStore> = shared.sqlite.clone();
    let max_requests = shared.max_requests;
    let (own_keys, keys) = (shared.own_keys.clone(), shared.keys.clone());
    Arc::new(
        move |bot: BotConfig, channel: Arc<dyn Channel>| -> Building {
            let store = store.clone();
            let keys = crate::env::own_keys(&bot, own_keys.clone(), keys.clone());
            Box::pin(async move {
                let mode = factory::Mode::Serve {
                    channel,
                    addr,
                    store,
                    keys,
                };
                factory::build_engine(&bot, mode, max_requests).await
            })
        },
    )
}

/// Adds one bot, in 3b's order: its hub queue (`opened` at start, or a new one); its engine,
/// once the resolver is known to take it (a failure refuses it and changes nothing else); its
/// inbox rows put back to waiting (`requeue_inbox_for`, M2) and then its pumps; the resolver,
/// with it in; and its dispatcher, the last step, which cannot fail. The runtime and how many
/// inbox rows waited again.
async fn add(
    inner: &Inner,
    bot: BotConfig,
    opened: Option<Arc<dyn Channel>>,
) -> Result<(BotRuntime, usize), AddError> {
    let shared = &inner.shared;
    let id = BotId::new(bot.id.clone());
    let Some(channel) = opened.or_else(|| super::open_channel(&shared.hub, &bot.id)) else {
        return Err(AddError::Shared(StartupError::Serve(format!(
            "the hub closed before {} could start",
            bot.id
        ))));
    };
    // A refusal leaves nothing behind: no queue (what waits in it goes with it, as at a start
    // that failed), no resolver entry.
    let refuse = |e: AddError| {
        shared.hub.close_queue(&bot.id);
        inner.unserve(&id);
        e
    };
    if let Err(e) = inner.check(&bot) {
        return Err(refuse(AddError::Resolver(e)));
    }
    let built = match (inner.build)(bot.clone(), channel.clone()).await {
        Ok(built) => built,
        Err(e) => return Err(refuse(AddError::Build(e))),
    };
    let requeued = match super::start_pumps(
        &shared.sqlite,
        &shared.platforms,
        &shared.hub,
        std::slice::from_ref(&bot.id),
    )
    .await
    {
        Ok(requeued) => requeued,
        Err(e) => {
            return Err(refuse(AddError::Shared(StartupError::Serve(format!(
                "cannot requeue the inbox: {e}"
            )))))
        }
    };
    if let Err(e) = inner.serve(&bot) {
        // The check above passed, so only a key changed since, or another bot took the one
        // shared-token place meanwhile. The rows the pumps handed over wait again at the next add.
        for endpoint in &shared.platforms {
            endpoint.stop(&bot.id);
        }
        shared.hub.stop_session_pump(&bot.id);
        return Err(refuse(AddError::Resolver(e)));
    }
    let mut dispatcher = JoinSet::new();
    let stop = run_dispatcher(&shared.shard, built, &mut dispatcher);
    Ok((
        BotRuntime {
            config: bot,
            channel,
            dispatcher,
            stop: Some(stop),
            pumps: shared.platforms.clone(),
        },
        requeued,
    ))
}

/// Spawns `built`'s dispatcher into `set`, with serve's policy: one session's failure ends that
/// session, and what ends a dispatcher is decided in the bot's task. Its stop sender.
fn run_dispatcher(
    shard: &ShardSlots,
    built: factory::BuiltBot,
    set: &mut JoinSet<Result<(), EngineError>>,
) -> oneshot::Sender<()> {
    let (stop, stopped) = oneshot::channel::<()>();
    let run = Dispatcher::with_failure_policy(
        built.engine,
        built.channel,
        built.worker_slots,
        TurnFailure::Isolate,
    )
    .with_shard_slots(shard.clone())
    .run_until(async move {
        // Only a sent stop stops it: a dropped sender (a bot that leaves through its queue
        // closing) lets it drain to the end.
        if stopped.await.is_err() {
            std::future::pending::<()>().await;
        }
    });
    set.spawn(run);
    stop
}

/// One bot's task: applies its orders one after another, and watches its dispatcher.
///
/// Orders that arrive while it is busy wait; when it is free it takes all of them and applies
/// only the newest, and each of them is answered with what that did. A dispatcher that fails,
/// idle or during a change or a removal, ends this with its error. Once the reconcile task
/// drops the sender (the shutdown) this ends when its dispatcher has drained.
async fn bot_task(
    inner: Arc<Inner>,
    bot: BotId,
    mut live: Option<BotRuntime>,
    mut orders: mpsc::UnboundedReceiver<Order>,
) -> Result<(), EngineError> {
    loop {
        let next = {
            let dispatcher = live.as_mut().map(|runtime| &mut runtime.dispatcher);
            tokio::select! {
                order = orders.recv() => order,
                end = dispatcher_end(dispatcher) => {
                    // A clean end here is the hub's shutdown: the runtime stays, with no
                    // dispatcher, until the reconcile task lets this end.
                    end?;
                    continue;
                }
            }
        };
        let Some(first) = next else {
            if let Some(runtime) = live.as_mut() {
                drain(&mut runtime.dispatcher).await?;
            }
            return Ok(());
        };
        let mut answers = vec![first.answer];
        let mut want = first.want;
        while let Ok(newer) = orders.try_recv() {
            answers.push(newer.answer);
            want = newer.want;
        }
        let outcome = apply(&inner, &bot, &mut live, want).await?;
        let mut heard = false;
        for answer in answers {
            heard |= answer.send(outcome.clone()).is_ok();
        }
        if let (false, BotOutcome::Refused(why)) = (heard, &outcome) {
            // Nobody waits for it any more, so it is said here.
            eprintln!("ns-app serve: bot {bot} is refused: {why}");
        }
    }
}

/// Applies one wanted state to a bot: `Err` only when its dispatcher failed meanwhile.
async fn apply(
    inner: &Inner,
    bot: &BotId,
    live: &mut Option<BotRuntime>,
    want: Option<BotConfig>,
) -> Result<BotOutcome, EngineError> {
    match (live.take(), want) {
        (None, None) => {
            inner.unmark(bot);
            Ok(BotOutcome::Unchanged)
        }
        (None, Some(config)) => {
            inner.mark(bot, BotState::Restarting);
            match add(inner, config, None).await {
                Ok((runtime, requeued)) => {
                    if requeued > 0 {
                        eprintln!(
                            "ns-app serve: bot {bot}: {requeued} messages taken but not finished \
                             before wait again"
                        );
                    }
                    *live = Some(runtime);
                    inner.mark(bot, BotState::Running);
                    Ok(BotOutcome::Applied)
                }
                Err(e) => {
                    inner.mark(bot, refused(&e, false));
                    Ok(BotOutcome::Refused(Arc::new(e)))
                }
            }
        }
        (Some(runtime), Some(config)) if unchanged(&runtime.config, &config) => {
            *live = Some(runtime);
            // It runs as wanted: a refusal of a change since taken back is over.
            inner.mark(bot, BotState::Running);
            Ok(BotOutcome::Unchanged)
        }
        (Some(mut runtime), Some(config)) => {
            inner.mark(bot, BotState::Restarting);
            let outcome = change(inner, &mut runtime, config).await;
            *live = Some(runtime);
            match &outcome {
                Ok(BotOutcome::Refused(e)) => inner.mark(bot, refused(e, true)),
                Ok(_) => inner.mark(bot, BotState::Running),
                Err(_) => {}
            }
            outcome
        }
        (Some(runtime), None) => {
            inner.mark(bot, BotState::Restarting);
            remove(inner, bot, runtime).await?;
            inner.unmark(bot);
            Ok(BotOutcome::Applied)
        }
    }
}

/// A refused bot as the live view shows it: `serving` when it runs as it was.
fn refused(e: &AddError, serving: bool) -> BotState {
    BotState::Refused {
        error: e.to_string(),
        serving,
    }
}

/// Whether `wanted` changes nothing a rebuilt engine would pick up, as [`bot_diff`] decides:
/// what it leaves out on purpose (the learned rules' path, hazard 2) rebuilds nothing.
fn unchanged(running: &BotConfig, wanted: &BotConfig) -> bool {
    bot_diff(std::slice::from_ref(running), std::slice::from_ref(wanted))
        .changed
        .is_empty()
}

/// 3b "Changed": the new engine is built while the old one serves, and a build or a resolver
/// that fails leaves the old one serving. Then the old dispatcher is stopped, and the new one
/// starts on the same channel only once the old one has returned (hazard 1): the turns in flight
/// and the messages in its mailboxes finish in the old engine, and what waits in the queue is
/// the new one's, in order. The pumps keep running throughout.
async fn change(
    inner: &Inner,
    runtime: &mut BotRuntime,
    config: BotConfig,
) -> Result<BotOutcome, EngineError> {
    let refused = |e| Ok(BotOutcome::Refused(Arc::new(e)));
    if let Err(e) = inner.check(&config) {
        return refused(AddError::Resolver(e));
    }
    let building = (inner.build)(config.clone(), runtime.channel.clone());
    let built = match while_serving(&mut runtime.dispatcher, building).await? {
        Ok(built) => built,
        Err(e) => return refused(AddError::Build(e)),
    };
    // A web flag turned off refuses its tokens from here; one turned on takes them, and its
    // messages wait in the queue for the new engine.
    if let Err(e) = inner.serve(&config) {
        return refused(AddError::Resolver(e));
    }
    if let Some(stop) = runtime.stop.take() {
        // A dispatcher that has ended already dropped the receiver: nothing to stop.
        let _ = stop.send(());
    }
    drain(&mut runtime.dispatcher).await?;
    runtime.stop = Some(run_dispatcher(
        &inner.shared.shard,
        built,
        &mut runtime.dispatcher,
    ));
    runtime.config = config;
    Ok(BotOutcome::Applied)
}

/// 3b "Removed", in its order (S3): out of the resolver; its pumps stopped, the session pump with
/// the platform ones, so later messages wait in the inbox; its queue closed; and its dispatcher,
/// with no stop, drains to `Closed`: every message already in the queue, and one a sender is
/// still handing over, is answered by the old engine.
async fn remove(inner: &Inner, bot: &BotId, mut runtime: BotRuntime) -> Result<(), EngineError> {
    inner.unserve(bot);
    for endpoint in &runtime.pumps {
        endpoint.stop(bot.as_str());
    }
    inner.shared.hub.stop_session_pump(bot.as_str());
    inner.shared.hub.close_queue(bot.as_str());
    drain(&mut runtime.dispatcher).await
}

/// Awaits `work` while watching the dispatcher in `set`: one that fails meanwhile is the `Err`;
/// one that ends cleanly (the hub's shutdown) leaves `work` to finish.
async fn while_serving<F: Future>(
    set: &mut JoinSet<Result<(), EngineError>>,
    work: F,
) -> Result<F::Output, EngineError> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            out = &mut work => return Ok(out),
            Some(done) = set.join_next(), if !set.is_empty() => flatten(done)?,
        }
    }
}

/// Waits until the dispatcher in `set` has returned: `Err` when it failed.
async fn drain(set: &mut JoinSet<Result<(), EngineError>>) -> Result<(), EngineError> {
    while let Some(done) = set.join_next().await {
        flatten(done)?;
    }
    Ok(())
}

/// The end of the dispatcher in `set`; never, while none runs.
async fn dispatcher_end(
    set: Option<&mut JoinSet<Result<(), EngineError>>>,
) -> Result<(), EngineError> {
    match set {
        Some(set) if !set.is_empty() => match set.join_next().await {
            Some(done) => flatten(done),
            None => std::future::pending().await,
        },
        _ => std::future::pending().await,
    }
}

/// A dispatcher task's end as the dispatcher's own result.
fn flatten(done: Result<Result<(), EngineError>, JoinError>) -> Result<(), EngineError> {
    done.unwrap_or_else(|e| Err(task_ended(&e)))
}

/// A task that panicked or was cancelled, as the channel error serve has always stopped with.
fn task_ended(e: &JoinError) -> EngineError {
    EngineError::Channel(format!("its dispatcher task ended: {e}"))
}

/// Completes once `hub` has shut down, whether before or after this is first polled.
async fn shut_down(hub: &Hub) {
    let notified = hub.notified();
    tokio::pin!(notified);
    // Registered before the flag is read, so a shutdown on either side of the read is seen.
    notified.as_mut().enable();
    if hub.is_closed() {
        return;
    }
    notified.await;
}

#[cfg(test)]
mod tests;
