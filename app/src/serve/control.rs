//! One-process plan C2a (3d; review S7; Q4, Q17): the settings page inside `ns-app serve`.
//!
//! Serve binds the page's socket first, before the config is loaded and before anything else can
//! fail, on `[admin] listen` (`127.0.0.1:7777` when the file does not say or is not TOML). Then:
//!
//! - **A failure a save can fix** (the config parse, the bot set, the `[engine]`, `[serve]`,
//!   platform and `[datastore]` checks; 3d's table): started from a terminal or with `--keep-up`,
//!   the page serves alone and no bot starts; unattended or with `--strict`, serve exits with the
//!   message and status it always had. The same rule, from the same flags, as a bot that does not
//!   build ([`super::on_refusal`]).
//! - **Every check passed**: the page serves beside the bots. A page that could not be bound (its
//!   port taken by a standalone `ns-app admin`) is one line, and the bots serve without it.
//!
//! One-process plan C2b (3d; review S1): what a save does under serve ([`ServeHooks`]).
//!
//! - **Serving**: a save is applied as a hand edit is, by the file watch's own pass ([`Passes`]),
//!   waited for up to the watch's patience, and its answer says per bot what came of it.
//! - **The page alone**: a save is a new try at serve's start ([`ControlPlane::refuse`] returns
//!   to [`super::run`]), with `.env` read again first; one that fixes the files starts the bots
//!   without a restart, one that does not says why, and the page serves on. A change to
//!   `config.toml` or `.env` made by hand is a new try too (review S11).
//! - **Secrets**: the page writes `.env` only ([`SecretsMode::FileOnly`]); serve reads a bot's own
//!   keys from the file as it is now, and only a variable exported before the start counts as
//!   exported on the page.
//!
//! Page plan 3j: the page's conversations and customers are read from serve's one store, and its
//! open windows counted in serve's hub, once the bots run ([`ControlPlane::show_store`]); before
//! that, and while the page serves alone, each view is a `503` saying why.

use super::runtimes::{BotOutcome, OnRefusal, Reconciler, Started};
use super::watch::{BotsPass, HandEdits, PassReport, Passes, PATIENCE};
use crate::admin::secrets;
use crate::bots::BotConfig;
use nsadmin::{Applied, BotApplied, ControlHooks, LiveState, Saved, SecretsMode, StoreViews};
use nschannel_hub::Hub;
use nscore::SessionId;
use nsmemory_sqlite::SqliteStore;
use nssettings::diff::BotId;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// Where a save that may fix a failed start waits for the next try's answer.
type Fix = oneshot::Sender<Applied>;

/// How many fixing saves may wait at once before a save waits to be heard.
const WAITING_FIXES: usize = 8;

/// The settings page as serve's start holds it: bound and not yet served, serving, or why it
/// could not be bound, with what the operator asked to happen to a start that fails (Q4), and
/// what the page's saves are handed to.
pub(crate) struct ControlPlane {
    page: Page,
    /// `[admin] listen` as it was read, for the line that says why the page is not there.
    listen: String,
    /// Whether a failure a save can fix keeps the page up or stops serve.
    on_refusal: OnRefusal,
    /// What the page's saves call (C2b).
    hooks: Arc<ServeHooks>,
    /// Saves made while the page served alone, each a new try at the start.
    fixes: mpsc::Receiver<Fix>,
    /// The saves the start under way answers.
    waiting: Vec<Fix>,
    /// While the page serves alone, the watch of `config.toml` and `.env` that makes a fix made
    /// by hand a new try at the start too (review S11); `None` before, or when it cannot start.
    /// Dropped with the plane once the bots run, when serve's own file watch takes over.
    hand_edits: Option<HandEdits>,
    /// The names `.env` gave the process (`secrets::load_into_environment`), kept up to date when
    /// a fixing save reads it again. Shared with the page, for which a variable counts as
    /// exported. A std lock, held only to read or replace it, never across `.await`.
    from_env_file: Arc<Mutex<BTreeSet<String>>>,
}

/// The page's socket.
enum Page {
    /// Bound, and not served yet.
    Bound(nsadmin::Bound),
    /// Served on a task of its own: why it stopped, while nothing watches it yet.
    Serving(Option<JoinHandle<std::io::Error>>),
    /// The bind's error.
    Unavailable(std::io::Error),
}

impl ControlPlane {
    /// Binds the page on the `[admin] listen` that `config_text` gives, before that text is loaded
    /// as a config. A failure to bind is kept, not reported: what it means depends on whether the
    /// bots start. `from_env_file` is what `secrets::load_into_environment` returned.
    pub(crate) async fn bind(
        config_text: &str,
        on_refusal: OnRefusal,
        from_env_file: BTreeSet<String>,
    ) -> Self {
        let listen = nssettings::config::AdminSection::listen_of(config_text);
        // The page's token (C3) is read, or minted into `.env`, only once the port is held.
        let page = match crate::admin::bind(&listen, Path::new("."), &from_env_file).await {
            Ok(bound) => Page::Bound(bound),
            Err(e) => Page::Unavailable(e),
        };
        let (hooks, fixes) = ServeHooks::new();
        Self {
            page,
            listen,
            on_refusal,
            hooks,
            fixes,
            waiting: Vec::new(),
            hand_edits: None,
            from_env_file: Arc::new(Mutex::new(from_env_file)),
        }
    }

    /// The names `.env` gave the process, as the next start reads them.
    pub(super) fn env_file_names(&self) -> BTreeSet<String> {
        names(&self.from_env_file).clone()
    }

    /// A start that failed in a way a save can fix (3d, "page kept up"). Unattended, or kept up
    /// with no page: the error and exit 1, as serve has always stopped. Kept up with a page: the
    /// error, a line saying no bot is started, and the page alone, until a save through it may
    /// have fixed the files, or a change to `config.toml` or `.env` is made by hand (review S11):
    /// then `.env` is read again and this returns, for the next try at the start (C2b). A save
    /// that waited for this start is told why it failed.
    pub(super) async fn refuse(mut self, error: impl std::fmt::Display) -> Self {
        let error = error.to_string();
        eprintln!("{error}");
        for fix in self.waiting.drain(..) {
            let _ = fix.send(Applied::Kept {
                error: error.clone(),
            });
        }
        if self.on_refusal == OnRefusal::Exit {
            std::process::exit(1)
        }
        match std::mem::replace(&mut self.page, Page::Serving(None)) {
            Page::Unavailable(e) => {
                eprintln!(
                    "ns-app serve: the settings page is not available either ([admin] listen = \
                     {:?}: {e}), so there is nothing to serve",
                    self.listen
                );
                std::process::exit(1)
            }
            Page::Bound(bound) => {
                // Armed before the line below, so an edit made once it is printed is seen.
                self.hand_edits = watch_hand_edits();
                eprintln!(
                    "ns-app serve: no bot is started. The settings page below serves alone \
                     (started from a terminal, or --keep-up; --strict stops serve instead): a \
                     save there, or an edit of config.toml or .env, that fixes the error above \
                     starts the bots"
                );
                self.page = Page::Serving(Some(self.spawn_page(bound)));
            }
            Page::Serving(handle) => {
                eprintln!(
                    "ns-app serve: still no bot is started; the settings page serves on, and a \
                     save there, or an edit of config.toml or .env, that fixes the error above \
                     starts the bots"
                );
                self.page = Page::Serving(handle);
            }
        }
        self.hooks.set(Mode::PageOnly { error });
        let fix = match &mut self.page {
            Page::Serving(Some(handle)) => tokio::select! {
                fix = self.fixes.recv() => fix,
                () = hand_edit(self.hand_edits.as_mut()) => None,
                stopped = handle => {
                    match stopped {
                        Ok(e) => eprintln!("ns-app serve: the settings page stopped: {e}"),
                        Err(e) => eprintln!("ns-app serve: the settings page stopped: {e}"),
                    }
                    std::process::exit(1)
                }
            },
            _ => self.fixes.recv().await,
        };
        // `None` is a hand edit, with no save waiting for its answer; the channel cannot close:
        // the hooks hold the sender.
        self.waiting.extend(fix);
        while let Ok(fix) = self.fixes.try_recv() {
            self.waiting.push(fix);
        }
        // No bot runs yet, so the start takes `.env` as it is now: what the save just wrote too.
        secrets::reload_into_environment(Path::new("."), &mut names(&self.from_env_file));
        self.hooks.set(Mode::Starting);
        self
    }

    /// Every failure a save could fix has been passed: the page serves beside the bots, on a task
    /// of its own for the life of the process (already, when it served alone until now). A page
    /// that could not be bound is one line, and the bots serve without it (3d).
    pub(super) fn serve_beside(&mut self) {
        match std::mem::replace(&mut self.page, Page::Serving(None)) {
            Page::Bound(bound) => self.page = Page::Serving(Some(self.spawn_page(bound))),
            Page::Serving(handle) => self.page = Page::Serving(handle),
            Page::Unavailable(e) => {
                eprintln!(
                    "ns-app serve: the settings page is not available ([admin] listen = {:?}: \
                     {e}); the bots serve without it",
                    self.listen
                );
                self.page = Page::Unavailable(e);
            }
        }
    }

    /// The page's views read `sqlite`, the store every bot runs on, and count open windows in
    /// `hub` (page plan 3j). Called once the bots run.
    pub(super) fn show_store(&self, sqlite: Arc<SqliteStore>, hub: Arc<Hub>) {
        self.hooks.show(sqlite, hub);
    }

    /// The bots run: from here a save is applied by the watch's pass (`passes`; `None` when the
    /// watch could not start), and the page's live view reads `reconciler`. The saves that
    /// fixed the start are told `started`.
    pub(super) fn serving(
        mut self,
        reconciler: Reconciler,
        passes: Option<Passes>,
        started: Applied,
    ) {
        self.hooks.serve(reconciler, passes);
        for fix in self.waiting.drain(..) {
            let _ = fix.send(started.clone());
        }
        if let Page::Serving(Some(handle)) = std::mem::replace(&mut self.page, Page::Serving(None))
        {
            tokio::spawn(async move {
                match handle.await {
                    Ok(e) => {
                        eprintln!("ns-app serve: the settings page stopped: {e}; the bots serve on")
                    }
                    Err(e) => {
                        eprintln!("ns-app serve: the settings page stopped: {e}; the bots serve on")
                    }
                }
            });
        }
    }

    /// Serves `bound` over the working directory, where `main` read `config.toml` and `.env`
    /// from, as `ns-app admin` does, with this serve's hooks. Why it stopped; it does not stop
    /// otherwise.
    fn spawn_page(&self, bound: nsadmin::Bound) -> JoinHandle<std::io::Error> {
        let root = PathBuf::from(".");
        crate::admin::keep_secrets_out_of_git(&root);
        let hooks: Arc<dyn ControlHooks> = self.hooks.clone();
        let is_set = exported(self.from_env_file.clone());
        tokio::spawn(async move {
            match crate::admin::serve(bound, root, is_set, hooks).await {
                Ok(()) => std::io::Error::other("the settings listener ended"),
                Err(e) => e,
            }
        })
    }
}

/// Starts the watch of the working directory's `config.toml` and `.env`, where `main` read them
/// from, for while the page serves alone (review S11). One that cannot start is one line, and
/// then a fix made by hand needs a restart.
fn watch_hand_edits() -> Option<HandEdits> {
    let dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match HandEdits::watch(&dir) {
        Ok(edits) => Some(edits),
        Err(e) => {
            eprintln!(
                "ns-app serve: cannot watch {} ({e}), so a fix made in config.toml or .env by \
                 hand needs a restart; a save on the page still starts the bots",
                dir.display()
            );
            None
        }
    }
}

/// The next hand edit `edits` sees; never, without a watch.
async fn hand_edit(edits: Option<&mut HandEdits>) {
    match edits {
        Some(edits) => edits.changed().await,
        None => std::future::pending().await,
    }
}

/// The page's presence check under serve (S1): a variable counts as exported only when it was
/// exported before serve started; one `.env` gave the process is the file's, read as it is now.
pub(super) fn exported(from_env_file: Arc<Mutex<BTreeSet<String>>>) -> crate::admin::IsSet {
    Arc::new(move |name| secrets::is_fixed(&names(&from_env_file), name))
}

fn names(from_env_file: &Mutex<BTreeSet<String>>) -> MutexGuard<'_, BTreeSet<String>> {
    from_env_file.lock().unwrap_or_else(|p| p.into_inner())
}

/// What the page's saves do under `ns-app serve` (C2b).
pub(super) struct ServeHooks {
    /// A std lock, held only to read or replace it, never across `.await`.
    mode: Mutex<Mode>,
    /// Where a save made while the page serves alone is a new try at the start.
    fixes: mpsc::Sender<Fix>,
    /// What the page's views read, once serve shows it ([`ServeHooks::show`]). A std lock, held
    /// only to read or replace it, never across `.await`.
    views: Mutex<Option<Views>>,
}

/// The store the page's views read, and the hub whose windows they count (page plan 3j).
#[derive(Clone)]
struct Views {
    store: StoreViews,
    hub: Arc<Hub>,
}

/// The views' answer while the page serves alone.
const PAGE_ONLY: &str = "no conversations to show: serve's start failed, so the page serves \
                         alone; a save that fixes the error starts the bots";

/// The views' answer before the bots run.
const NOT_YET: &str = "no conversations to show yet: serve is starting its bots";

/// Where serve is.
enum Mode {
    /// Between a start's first check and its bots running: a save is not applied now; the start
    /// reads the files as they are when it gets there.
    Starting,
    /// The start failed in a way a save can fix, and the page serves alone.
    PageOnly { error: String },
    /// The bots run.
    Serving {
        reconciler: Reconciler,
        passes: Option<Passes>,
    },
}

/// What the hooks do with one save.
enum Next {
    Fix,
    Pass(Passes),
    Unwatched,
}

impl ServeHooks {
    /// Hooks for a serve that is starting, and where the saves made while the page serves alone
    /// arrive.
    pub(super) fn new() -> (Arc<Self>, mpsc::Receiver<Fix>) {
        let (fixes, received) = mpsc::channel(WAITING_FIXES);
        let hooks = Arc::new(Self {
            mode: Mutex::new(Mode::Starting),
            fixes,
            views: Mutex::new(None),
        });
        (hooks, received)
    }

    /// The bots run: a save is applied by `passes`, and `reconciler` says what runs.
    pub(super) fn serve(&self, reconciler: Reconciler, passes: Option<Passes>) {
        self.set(Mode::Serving { reconciler, passes });
    }

    /// The page's views read `sqlite` and count windows in `hub` from now on, except while the
    /// page serves alone.
    pub(super) fn show(&self, sqlite: Arc<SqliteStore>, hub: Arc<Hub>) {
        let store = StoreViews {
            index: sqlite.clone(),
            memory: sqlite,
        };
        *self.views.lock().unwrap_or_else(|p| p.into_inner()) = Some(Views { store, hub });
    }

    /// What the views read now: none while the page serves alone, whatever was shown before,
    /// else what [`ServeHooks::show`] gave.
    fn views(&self) -> Result<Views, &'static str> {
        if matches!(&*self.mode(), Mode::PageOnly { .. }) {
            return Err(PAGE_ONLY);
        }
        self.views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or(NOT_YET)
    }

    fn set(&self, mode: Mode) {
        *self.mode() = mode;
    }

    fn mode(&self) -> MutexGuard<'_, Mode> {
        self.mode.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A save while the page serves alone: a new try at the start, whose answer is waited for up
    /// to the watch's patience.
    async fn fix(&self) -> Applied {
        let (fix, answer) = oneshot::channel();
        if self.fixes.send(fix).await.is_err() {
            return stopping();
        }
        match tokio::time::timeout(PATIENCE, answer).await {
            Ok(Ok(applied)) => applied,
            Ok(Err(_)) => stopping(),
            Err(_waited) => Applied::Starting,
        }
    }
}

#[async_trait::async_trait]
impl ControlHooks for ServeHooks {
    async fn after_save(&self, _what: Saved) -> Applied {
        // Every save is applied the same way: the files are read as they are now.
        let next = match &*self.mode() {
            Mode::Starting => return Applied::Starting,
            Mode::PageOnly { .. } => Next::Fix,
            Mode::Serving {
                passes: Some(passes),
                ..
            } => Next::Pass(passes.clone()),
            Mode::Serving { passes: None, .. } => Next::Unwatched,
        };
        match next {
            Next::Fix => self.fix().await,
            Next::Pass(passes) => match passes.pass().await {
                Some(report) => applied(report),
                None => stopping(),
            },
            Next::Unwatched => Applied::Kept {
                error: "serve could not watch its folder at start, so a save is applied at the \
                        next restart"
                    .to_string(),
            },
        }
    }

    fn live(&self) -> LiveState {
        match &*self.mode() {
            Mode::Starting => LiveState::Starting,
            Mode::PageOnly { error } => LiveState::PageOnly {
                error: error.clone(),
            },
            Mode::Serving { reconciler, .. } => {
                let (bots, needs_restart) = reconciler.live();
                LiveState::Serving {
                    bots,
                    needs_restart,
                }
            }
        }
    }

    fn secrets(&self) -> SecretsMode {
        SecretsMode::FileOnly
    }

    fn store(&self) -> Result<StoreViews, String> {
        self.views()
            .map(|views| views.store)
            .map_err(str::to_string)
    }

    fn windows(&self, sessions: &[SessionId]) -> Option<Vec<usize>> {
        self.views().ok().map(|views| views.hub.holders(sessions))
    }
}

/// A save serve could not apply because it is stopping.
fn stopping() -> Applied {
    Applied::Kept {
        error: "serve is stopping, so nothing was applied".to_string(),
    }
}

/// What the watch's pass did, as the save's answer says it.
fn applied(report: PassReport) -> Applied {
    match report.bots {
        BotsPass::Applied(bots) => Applied::Serve {
            bots: bots
                .into_iter()
                .map(|(bot, outcome)| (bot, bot_applied(outcome)))
                .collect(),
            needs_restart: report.needs_restart,
        },
        BotsPass::Kept(error) | BotsPass::Stopping(error) => Applied::Kept { error },
        BotsPass::NotWatched => Applied::Kept {
            error: "this watch does not apply the bots".to_string(),
        },
    }
}

fn bot_applied(outcome: BotOutcome) -> BotApplied {
    match outcome {
        BotOutcome::Unchanged => BotApplied::Unchanged,
        BotOutcome::Applied => BotApplied::Applied,
        BotOutcome::Restarting => BotApplied::Restarting,
        BotOutcome::Refused(e) => BotApplied::Refused {
            error: e.to_string(),
        },
        BotOutcome::Stopped => BotApplied::Refused {
            error: "serve is stopping, so it was left as it was".to_string(),
        },
    }
}

/// What serve's start did with `set`, as a save that fixed the start is told: each bot added,
/// or refused with why. Nothing waits for a restart: everything is as it started.
pub(super) fn started_applied(set: &[BotConfig], started: &Started) -> Applied {
    let bots = set
        .iter()
        .map(|bot| {
            let id = BotId::new(bot.id.clone());
            let outcome = match started.refused.iter().find(|(refused, _)| *refused == id) {
                Some((_, e)) => BotApplied::Refused {
                    error: e.to_string(),
                },
                None => BotApplied::Applied,
            };
            (id, outcome)
        })
        .collect();
    Applied::Serve {
        bots,
        needs_restart: Vec::new(),
    }
}

#[cfg(test)]
mod tests;
