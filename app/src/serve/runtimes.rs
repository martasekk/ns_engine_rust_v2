//! One-process plan B4a (3b; review M1, M2, S7; Q17): the bots `serve` runs, each a
//! [`BotRuntime`], and the one reconcile task that owns their dispatchers.
//!
//! `serve` starts its bots as a reconcile from the empty set to the loaded one: every bot goes
//! through [`Runtimes::add`], the path a later change (B4b) takes too. The reconcile task
//! ([`Runtimes::run`]) is the one long-lived task in `run_all`'s set. It ends `Ok` only once the
//! hub has shut down and every dispatcher has drained; a dispatcher that fails ends it with that
//! bot's error, so serve stops with the status it always had; a dispatcher that ends cleanly
//! ends nothing.
//!
//! shortcut: only "add" is here, and every bot's work runs on the caller; B4b adds "change" and
//! "remove" with one task per bot (S4), fed by the reconcile task over an `mpsc`.

use super::auth::ServeAuth;
use crate::bots::BotConfig;
use crate::factory::{self, StartupError};
use nschannel_http::PlatformEndpoint;
use nschannel_hub::Hub;
use nscore::Channel;
use nsengine::dispatch::{Dispatcher, ShardSlots, TurnFailure};
use nsengine::turn::{Engine, EngineError};
use nsmemory_sqlite::SqliteStore;
use nssettings::diff::{bot_diff, BotId};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::oneshot;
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

/// Why a bot was not added.
#[derive(Debug, thiserror::Error)]
pub(super) enum AddError {
    /// Its engine did not build: this bot is refused, the others are not touched.
    #[error("{0}")]
    Build(StartupError),
    /// The resolver could not be made with it in: under shared auth a second web bot, or a web
    /// bot with the serve token unset. This bot is refused.
    #[error("{0}")]
    Resolver(StartupError),
    /// What every bot shares failed (the hub closed, the store): serve stops whatever the flags.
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
pub(super) type Keys = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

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
    /// Where the resolver reads its keys.
    pub(super) keys: Keys,
    /// `--max-requests`, for every engine.
    pub(super) max_requests: Option<u32>,
}

/// One running bot.
pub(super) struct BotRuntime {
    /// Its config as loaded and normalised, which a later diff compares with.
    config: BotConfig,
    // shortcut: the fields below are what B4b's change and remove use; nothing reads them yet.
    /// Its engine.
    #[expect(dead_code, reason = "B4b's change reads it")]
    engine: Arc<Engine>,
    /// Its hub queue's channel, which a successor dispatcher takes over.
    #[expect(dead_code, reason = "B4b's change hands it to the new dispatcher")]
    channel: Arc<dyn Channel>,
    /// Its dispatcher's task in the reconcile task's set.
    #[expect(dead_code, reason = "B4b's change waits for it")]
    dispatcher: Id,
    /// Tells its dispatcher to stop taking messages ([`Dispatcher::run_until`]). Dropping it is
    /// not a stop.
    #[expect(dead_code, reason = "B4b's change sends it")]
    stop: oneshot::Sender<()>,
    /// The endpoints its pumps run on.
    #[expect(dead_code, reason = "B4b's remove stops them")]
    pumps: Vec<Arc<PlatformEndpoint>>,
}

/// A bot of the start set not added yet, with the queue serve opened for it before the bind.
struct Pending {
    config: BotConfig,
    channel: Option<Arc<dyn Channel>>,
}

/// What the start did.
#[derive(Debug, Default)]
pub(super) struct Started {
    /// Inbox rows the last run took and did not finish, put back to waiting.
    pub(super) requeued: usize,
    /// The bots refused, in the order they were loaded, each with its error.
    pub(super) refused: Vec<(BotId, AddError)>,
}

/// What the reconcile task ends with, as `run_all` reads it: a bot and its dispatcher's end.
type Ended = (String, Result<(), EngineError>);

/// The bots serve runs, by id, and what building one needs.
pub(super) struct Runtimes {
    shared: Shared,
    running: BTreeMap<BotId, BotRuntime>,
    /// The start set's bots not added yet: they count for the resolver, as their queues are open.
    pending: BTreeMap<BotId, Pending>,
    /// Every dispatcher, owned here (M1).
    dispatchers: JoinSet<Result<(), EngineError>>,
    /// Which bot each dispatcher task runs.
    tasks: HashMap<Id, BotId>,
}

impl Runtimes {
    /// No bot runs yet.
    pub(super) fn new(shared: Shared) -> Self {
        Self {
            shared,
            running: BTreeMap::new(),
            pending: BTreeMap::new(),
            dispatchers: JoinSet::new(),
            tasks: HashMap::new(),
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
        let running: Vec<BotConfig> = self.running.values().map(|r| r.config.clone()).collect();
        let added = bot_diff(&running, set).added;
        for bot in &added {
            let channel = opened.remove(&bot.id);
            self.pending.insert(
                BotId::new(bot.id.clone()),
                Pending {
                    config: bot.clone(),
                    channel,
                },
            );
        }
        let mut started = Started::default();
        for bot in added {
            let id = BotId::new(bot.id.clone());
            match self.add(bot).await {
                Ok(requeued) => started.requeued += requeued,
                Err(e) if e.refuses_one_bot() && on_refusal == OnRefusal::KeepUp => {
                    started.refused.push((id, e));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(started)
    }

    /// Adds one bot, in 3b's order: its hub queue (the one opened at start, or a new one); its
    /// engine (a failure refuses it and changes nothing else); its dispatcher; its inbox rows
    /// put back to waiting (`requeue_inbox_for`, M2) and then its pumps; and last the resolver,
    /// with it in. How many inbox rows waited again.
    pub(super) async fn add(&mut self, bot: BotConfig) -> Result<usize, AddError> {
        let id = BotId::new(bot.id.clone());
        let opened = self.pending.remove(&id).and_then(|p| p.channel);
        let channel = match opened.or_else(|| super::open_channel(&self.shared.hub, &bot.id)) {
            Some(channel) => channel,
            None => {
                return Err(AddError::Shared(StartupError::Serve(format!(
                    "the hub closed before {} could start",
                    bot.id
                ))))
            }
        };
        let built = match self.build(&bot, channel.clone()).await {
            Ok(built) => built,
            Err(e) => {
                self.shared.hub.close_queue(&bot.id);
                self.swap_resolver();
                return Err(e);
            }
        };
        // Serve's policy: one session's failure ends that session, and what ends a dispatcher
        // is decided in the reconcile task.
        let (stop, stopped) = oneshot::channel::<()>();
        let run = Dispatcher::with_failure_policy(
            built.engine.clone(),
            built.channel.clone(),
            built.worker_slots,
            TurnFailure::Isolate,
        )
        .with_shard_slots(self.shared.shard.clone())
        .run_until(async move {
            // Only a sent stop stops it: a dropped sender (a bot that leaves through its queue
            // closing) lets it drain to the end.
            if stopped.await.is_err() {
                std::future::pending::<()>().await;
            }
        });
        let dispatcher = self.spawn_dispatcher(id.clone(), run);
        let requeued = match super::start_pumps(
            &self.shared.sqlite,
            &self.shared.platforms,
            &self.shared.hub,
            std::slice::from_ref(&bot.id),
        )
        .await
        {
            Ok(requeued) => requeued,
            Err(e) => {
                // No pump started: closing the queue lets its dispatcher drain and end.
                self.shared.hub.close_queue(&bot.id);
                self.swap_resolver();
                return Err(AddError::Shared(StartupError::Serve(format!(
                    "cannot requeue the inbox: {e}"
                ))));
            }
        };
        self.running.insert(
            id.clone(),
            BotRuntime {
                config: bot,
                engine: built.engine,
                channel: built.channel,
                dispatcher,
                stop,
                pumps: self.shared.platforms.clone(),
            },
        );
        let served = self.served();
        if let Err(e) = self.shared.auth.swap(&served, &*self.shared.keys) {
            // The check in `build` passed, so only a key changed since; take the bot back out.
            self.running.remove(&id);
            for endpoint in &self.shared.platforms {
                endpoint.stop(id.as_str());
            }
            self.shared.hub.close_queue(id.as_str());
            self.swap_resolver();
            return Err(AddError::Resolver(e));
        }
        Ok(requeued)
    }

    /// The bot's engine on `channel`, once the resolver is known to take the bot: a refusal
    /// either way comes before anything runs.
    async fn build(
        &self,
        bot: &BotConfig,
        channel: Arc<dyn Channel>,
    ) -> Result<factory::BuiltBot, AddError> {
        let mut with = self.served();
        with.push(bot.clone());
        factory::serve_resolver_with(&with, &*self.shared.keys).map_err(AddError::Resolver)?;
        factory::build_engine(
            bot,
            factory::Mode::Serve {
                channel,
                addr: self.shared.addr,
                store: self.shared.sqlite.clone(),
            },
            self.shared.max_requests,
        )
        .await
        .map_err(AddError::Build)
    }

    /// The bots whose tokens the resolver takes: those running and those of the start set not
    /// added yet (their queues are open).
    fn served(&self) -> Vec<BotConfig> {
        self.running
            .values()
            .map(|r| r.config.clone())
            .chain(self.pending.values().map(|p| p.config.clone()))
            .collect()
    }

    /// Puts the resolver over [`served`](Self::served), after a bot was refused: with no bot
    /// left it refuses every token. A swap that cannot be made keeps the resolver in place,
    /// said in one line; the refused bot's messages are refused anyway, as it has no queue.
    fn swap_resolver(&self) {
        let served = self.served();
        if served.is_empty() {
            self.shared.auth.refuse_all();
        } else if let Err(e) = self.shared.auth.swap(&served, &*self.shared.keys) {
            eprintln!("ns-app serve: the resolver keeps the bots it had: {e}");
        }
    }

    /// Spawns `run` as `bot`'s dispatcher, in the set the reconcile task owns.
    fn spawn_dispatcher<F>(&mut self, bot: BotId, run: F) -> Id
    where
        F: Future<Output = Result<(), EngineError>> + Send + 'static,
    {
        let task = self.dispatchers.spawn(run).id();
        self.tasks.insert(task, bot);
        task
    }

    /// The reconcile task (M1): waits on every dispatcher and on the hub's shutdown.
    ///
    /// - A dispatcher that ends with an error, or whose task fails, ends this with that bot's
    ///   error, so `run_all` stops serve with the status it always had.
    /// - One that ends cleanly ends nothing: it was asked to, or its queue closed.
    /// - With no bot at all this keeps serve up until the hub shuts down.
    /// - `Ok` once the hub has shut down and every dispatcher has drained.
    ///
    /// Returning drops the set, which aborts the dispatchers left.
    pub(super) async fn run(mut self) -> Ended {
        let hub = self.shared.hub.clone();
        let shut_down = shut_down(&hub);
        tokio::pin!(shut_down);
        let mut closed = false;
        loop {
            tokio::select! {
                () = &mut shut_down, if !closed => closed = true,
                Some(done) = self.dispatchers.join_next_with_id(), if !self.dispatchers.is_empty() => {
                    if let Some(stop) = self.ended(done) {
                        return stop;
                    }
                }
                else => return ("reconcile".to_string(), Ok(())),
            }
        }
    }

    /// A dispatcher's end: `Some` when it ends serve.
    fn ended(&mut self, done: Result<(Id, Result<(), EngineError>), JoinError>) -> Option<Ended> {
        let (task, outcome) = match done {
            Ok((task, outcome)) => (task, outcome),
            // `RunStop::Task` takes a `JoinError` only from `run_all`'s own set, so a failed
            // dispatcher task comes back as that bot's channel error, with the same status.
            Err(e) => (
                e.id(),
                Err(EngineError::Channel(format!(
                    "its dispatcher task ended: {e}"
                ))),
            ),
        };
        let bot = self.tasks.remove(&task);
        // A clean end leaves the bot's runtime as it is: in B4a only the hub's shutdown ends
        // a running bot's dispatcher, and B4b's change starts its successor itself.
        let error = outcome.err()?;
        let bot = bot.map_or_else(|| "a dispatcher".to_string(), |b| b.to_string());
        Some((bot, Err(error)))
    }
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
