//! WhatsApp plan W4: a running serve applies what `config.toml` and `.env` now want of the
//! WhatsApp webhook, without a restart. Telegram plan T4: and of the Telegram webhook, from the
//! same read; each platform keeps its own last state and its own log lines (3e).
//!
//! The folder is watched, not the two files: a save by rename replaces the file (hazard 4c.5).
//! The folder also holds the store's `-wal` file, which changes all the time, so the watcher's
//! callback looks at the file names and only sends a non-blocking wake for these two; an error
//! or a rescan notice means "read both". The files are read 300 ms after the last such wake,
//! off the async threads. Every decision is the loaders' and `channel-http`'s
//! (`factory::platforms_on_reload`, `PlatformEndpoint::open_with` and `close`, and the
//! [`Webhooks`] task that tells Telegram): this module is wiring. A file that does not load is
//! not applied, and said once (hazard 4c.4).
//!
//! One-process plan B5 (3c): the watch also applies what the files want of the bots. It watches
//! `bots/` and the shared library folders recursively, and on any change loads the bots,
//! normalises them as serve's start does and hands them to the runtimes' [`Reconciler`]: a bot
//! whose files changed is rebuilt, and only that bot. A shared section that changed is said once,
//! by name, as needing a restart. The evolution pass's files (each bot's learned rules and
//! ledger, the temporary files their writer renames into place) and the store's are ignored, so
//! a pass never rebuilds its own bot (hazard 2). The folders are watched again at every read, so
//! one that appears or is replaced is watched from the next change on.
//!
//! One-process plan C2b (3d): a save through the settings page is applied by this same task, not
//! by a second path. The page asks for a pass ([`Passes`]) once its save is written; the task runs
//! one at once (a change already settling is read with it) and answers with what came of it
//! ([`PassReport`]). The watcher then sees the save's own write: the pass it wakes finds the same
//! bots and leaves them alone, so a save is applied once.
//!
//! shortcut: two platforms are two fields and two `apply`s, not a trait; a third platform is when
//! to make "a part the watch applies" one trait.

use super::runtimes::{BotOutcome, Reconciler};
use super::webhooks::{self, Webhooks};
use crate::admin::secrets::{self, SECRETS_FILE};
use crate::bots::BotConfig;
use crate::config::AppConfig;
use crate::env::SharedKeys;
use crate::factory::{self, Reload, Reloads, TelegramClosed, TelegramWanted, Wanted, WhyClosed};
use notify::Watcher as _;
use nschannel_http::whatsapp::Number;
use nschannel_http::PlatformEndpoint;
use nssettings::bots::{BOT_DIR, MODULE_DIR, PERSONA_DIR};
use nssettings::diff::{needs_restart, normalise, BotId, SharedPart};
use nssettings::flowlib::FLOW_DIR;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// The file the bots and the WhatsApp numbers are read from, in the watched folder.
const CONFIG_FILE: &str = "config.toml";

/// How long the files are left alone before they are read: an editor's save is often several
/// events (hazard 4c.5).
const SETTLE: Duration = Duration::from_millis(300);

/// The folders a bot is built from besides `config.toml`, in the watched folder: each bot's own
/// (`bots/<id>/`) and the shared library. Each is watched recursively while it exists.
const BOT_FOLDERS: [&str; 4] = [BOT_DIR, PERSONA_DIR, MODULE_DIR, FLOW_DIR];

/// How long a pass waits for the bots' changes before it says a bot still under way is
/// restarting; the change goes on in that bot's own task.
pub(super) const PATIENCE: Duration = Duration::from_secs(5);

/// The start of the name the evolution pass's atomic writer gives its temporary file, next to the
/// file it replaces (`tempfile`'s default prefix, `nsevolution::files::write_atomic`).
const TEMPORARY: &str = ".tmp";

/// Where the watch's lines go: stderr under serve, a list in tests.
pub(super) type Say = Arc<dyn Fn(&str) + Send + Sync>;

/// What a reload reads: the folder holding `config.toml` and `.env`, the names `.env` gave the
/// process at start (a name exported before start keeps its value, W2), and the bots this
/// process runs (a number under any other bot is left out, Q4).
pub(super) struct Files {
    pub(super) dir: PathBuf,
    pub(super) from_env_file: BTreeSet<String>,
    pub(super) running: Vec<String>,
}

impl Files {
    /// `config.toml` as it is now; gone or unreadable is most often a save half done, so it is
    /// kept. Blocking.
    fn config_text(&self) -> Reload<String> {
        match std::fs::read_to_string(self.dir.join(CONFIG_FILE)) {
            Ok(text) => Reload::Apply(text),
            Err(e) => Reload::Keep {
                why: format!("{CONFIG_FILE}: {e}"),
            },
        }
    }

    /// What the files want of the two webhooks now, for a process that runs `running`.
    /// Blocking: it reads `.env`.
    fn platforms(&self, text: &Reload<String>, running: &[String]) -> Reloads {
        let text = match text {
            Reload::Apply(text) => text,
            Reload::Keep { why } => {
                return Reloads {
                    whatsapp: Reload::Keep { why: why.clone() },
                    telegram: Reload::Keep { why: why.clone() },
                }
            }
        };
        let lookup = |name: &str| secrets::current(&self.dir, &self.from_env_file, name);
        factory::platforms_on_reload(text, &self.dir, running, &lookup)
    }

    /// The bots the files want now, normalised and stamped with their own keys' values in `.env`
    /// as serve's start set is (page plan 3d). Blocking: it reads the bots' files and `.env`.
    fn bots(
        &self,
        text: &Reload<String>,
        provider: Option<String>,
        model: Option<String>,
    ) -> Reload<Vec<BotConfig>> {
        let text = match text {
            Reload::Apply(text) => text,
            Reload::Keep { why } => return Reload::Keep { why: why.clone() },
        };
        match crate::bots::load_bots(text, &self.dir) {
            Ok(mut set) => {
                normalise(&mut set, provider, model);
                let lookup = |name: &str| secrets::current(&self.dir, &self.from_env_file, name);
                crate::env::stamp_own_keys(&mut set, &lookup);
                Reload::Apply(set)
            }
            Err(e) => Reload::Keep { why: e.to_string() },
        }
    }
}

/// What the webhook was last set to, to log a change only when there is one. Deliberately not
/// `Debug`: `Open` holds the keys, kept to tell a rotated key from an unchanged one and never
/// printed.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum State {
    Open {
        numbers: Vec<Number>,
        left_out: Vec<Number>,
        graph_version: String,
        /// The access token, the app secret and the verification token.
        keys: [String; 3],
    },
    Closed(WhyClosed),
}

impl State {
    /// The state `wanted` sets the webhook to.
    pub(super) fn of(wanted: &Wanted) -> State {
        match wanted {
            Wanted::Open(open) => State::Open {
                numbers: open.numbers.clone(),
                left_out: open.left_out.clone(),
                graph_version: open.graph_version.clone(),
                keys: [
                    open.account.access_token.clone(),
                    open.account.app_secret.clone(),
                    open.verify_token.clone(),
                ],
            },
            Wanted::Closed { why } => State::Closed(why.clone()),
        }
    }
}

/// What the last reload did: the state it set, and the reason a file was last kept, so the same
/// refusal is said once.
struct Last<S = State> {
    state: S,
    kept: Option<String>,
}

/// The Telegram webhook as last set, to log a change only when there is one (Telegram plan T4).
/// Deliberately not `Debug`: `Open` holds the tokens, kept to tell a rotated token from an
/// unchanged one and never printed.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum TelegramState {
    Open {
        /// `(bot, token)`, each answered.
        bots: Vec<(String, String)>,
        /// `(bot, variable)` for a bot whose token is unset.
        unset: Vec<(String, String)>,
        left_out: Vec<String>,
        url: String,
        api_base: String,
    },
    Closed(TelegramClosed),
}

impl TelegramState {
    /// The state `wanted` sets the webhook to.
    pub(super) fn of(wanted: &TelegramWanted) -> TelegramState {
        match wanted {
            TelegramWanted::Open(open) => TelegramState::Open {
                bots: open
                    .bots
                    .iter()
                    .map(|b| (b.bot.clone(), b.token.clone()))
                    .collect(),
                unset: open.unset.clone(),
                left_out: open.left_out.clone(),
                url: open.webhook_url.clone(),
                api_base: open.api_base.clone(),
            },
            TelegramWanted::Closed { why } => TelegramState::Closed(why.clone()),
        }
    }

    /// What serve says at start about the state it opened with: nothing when no bot is on
    /// Telegram.
    pub(super) fn at_start(&self) -> Vec<String> {
        let none = TelegramState::Closed(TelegramClosed::NoBot);
        if *self == none {
            return Vec::new();
        }
        telegram_changes(&none, self)
    }
}

/// What the watch applies to Telegram: the endpoint, what serve set it to at start, and the
/// task that tells Telegram where to deliver.
pub(super) struct TelegramWatch {
    pub(super) endpoint: Arc<PlatformEndpoint>,
    pub(super) at_start: TelegramState,
    pub(super) webhooks: Webhooks,
}

/// Applies `reload` to the Telegram endpoint and hands the webhook task what Telegram should be
/// told, and returns the log lines for what changed since `last`. The endpoint opens before the
/// task is handed the change, so Telegram's first delivery after `setWebhook` finds it open.
fn apply_telegram(
    watch: &TelegramWatch,
    reload: Reload<TelegramWanted>,
    last: &mut Last<TelegramState>,
) -> Vec<String> {
    let wanted = match reload {
        Reload::Keep { why } => {
            if last.kept.as_deref() == Some(why.as_str()) {
                return Vec::new();
            }
            let line = format!(
                "telegram: the files do not load as they are now, so the webhook stays as it \
                 was: {why}"
            );
            last.kept = Some(why);
            return vec![line];
        }
        Reload::Apply(wanted) => wanted,
    };
    last.kept = None;
    let now = TelegramState::of(&wanted);
    match &wanted {
        TelegramWanted::Open(open) => watch.endpoint.open_with(Arc::new(open.adapter())),
        TelegramWanted::Closed { .. } => watch.endpoint.close(),
    }
    watch.webhooks.want(webhooks::Wanted::of(&wanted));
    if now == last.state {
        return Vec::new();
    }
    let lines = telegram_changes(&last.state, &now);
    last.state = now;
    lines
}

/// The log lines for a Telegram change from `before` to `after`. Never a token.
fn telegram_changes(before: &TelegramState, after: &TelegramState) -> Vec<String> {
    let mut lines = Vec::new();
    let answered = |bots: &[(String, String)]| {
        bots.iter()
            .map(|(bot, _)| bot.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match (before, after) {
        (_, TelegramState::Closed(why)) => {
            lines.push(format!("telegram: the webhook is closed: {why}"));
        }
        (TelegramState::Closed(_), TelegramState::Open { bots, url, .. }) => lines.push(format!(
            "telegram: the webhook is open for {}, delivered to {url}",
            answered(bots)
        )),
        (
            TelegramState::Open {
                bots: was_bots,
                url: was_url,
                api_base: was_base,
                ..
            },
            TelegramState::Open {
                bots,
                url,
                api_base,
                ..
            },
        ) => {
            let mut parts = Vec::new();
            if answered(bots) != answered(was_bots) {
                parts.push(format!("answering {}", answered(bots)));
            }
            let rotated: Vec<&str> = bots
                .iter()
                .filter(|(bot, token)| {
                    was_bots
                        .iter()
                        .any(|(was_bot, was_token)| was_bot == bot && was_token != token)
                })
                .map(|(bot, _)| bot.as_str())
                .collect();
            if !rotated.is_empty() {
                parts.push(format!("a new token for {}", rotated.join(", ")));
            }
            if url != was_url {
                parts.push(format!("delivered to {url}"));
            }
            if api_base != was_base {
                parts.push(format!("Bot API {api_base}"));
            }
            if !parts.is_empty() {
                lines.push(format!(
                    "telegram: the webhook takes the change: {}",
                    parts.join("; ")
                ));
            }
        }
    }
    let (was_unset, was_left_out): (&[(String, String)], &[String]) = match before {
        TelegramState::Open {
            unset, left_out, ..
        } => (unset, left_out),
        TelegramState::Closed(_) => (&[], &[]),
    };
    if let TelegramState::Open {
        unset, left_out, ..
    } = after
    {
        if !unset.is_empty() && unset.as_slice() != was_unset {
            let named: Vec<String> = unset
                .iter()
                .map(|(bot, env)| format!("{bot} ({env})"))
                .collect();
            lines.push(format!(
                "telegram: not answered until its token is set: {}",
                named.join(", ")
            ));
        }
        if !left_out.is_empty() && left_out.as_slice() != was_left_out {
            lines.push(format!(
                "telegram: left out, because this process does not run them: {}; a restart \
                 that runs them answers them",
                left_out.join(", ")
            ));
        }
    }
    lines
}

/// Applies `reload` to `endpoint`, and returns the log lines for what changed since `last`.
///
/// `Open` opens with a new adapter every time and `Closed` closes every time, so the endpoint
/// always ends as the files say, whatever `last` believed.
fn apply(endpoint: &PlatformEndpoint, reload: Reload, last: &mut Last) -> Vec<String> {
    let wanted = match reload {
        Reload::Keep { why } => {
            if last.kept.as_deref() == Some(why.as_str()) {
                return Vec::new();
            }
            let line = format!(
                "whatsapp: the files do not load as they are now, so the webhook stays as it \
                 was: {why}"
            );
            last.kept = Some(why);
            return vec![line];
        }
        Reload::Apply(wanted) => wanted,
    };
    last.kept = None;
    let now = State::of(&wanted);
    match wanted {
        Wanted::Open(open) => endpoint.open_with(Arc::new(open.adapter())),
        Wanted::Closed { .. } => endpoint.close(),
    }
    if now == last.state {
        return Vec::new();
    }
    let lines = changes(&last.state, &now);
    last.state = now;
    lines
}

/// The log lines for a change from `before` to `after`. Never a key's value.
fn changes(before: &State, after: &State) -> Vec<String> {
    let mut lines = Vec::new();
    match (before, after) {
        (_, State::Closed(why)) => lines.push(format!("whatsapp: the webhook is closed: {why}")),
        (State::Closed(_), State::Open { numbers, .. }) => lines.push(format!(
            "whatsapp: the webhook is open: {}",
            routes(numbers)
        )),
        (
            State::Open {
                numbers: was_numbers,
                graph_version: was_version,
                keys: was_keys,
                ..
            },
            State::Open {
                numbers,
                graph_version,
                keys,
                ..
            },
        ) => {
            let mut parts = Vec::new();
            if numbers != was_numbers {
                parts.push(format!("numbers now {}", routes(numbers)));
            }
            if keys != was_keys {
                parts.push("new keys".to_string());
            }
            if graph_version != was_version {
                parts.push(format!("Graph API {graph_version}"));
            }
            if !parts.is_empty() {
                lines.push(format!(
                    "whatsapp: the webhook takes the change: {}",
                    parts.join("; ")
                ));
            }
        }
    }
    let was_left_out: &[Number] = match before {
        State::Open { left_out, .. } => left_out,
        State::Closed(_) => &[],
    };
    if let State::Open { left_out, .. } = after {
        if !left_out.is_empty() && left_out.as_slice() != was_left_out {
            lines.push(format!(
                "whatsapp: left out, because this process does not run their bot: {}; a \
                 restart that runs it answers them",
                routes(left_out)
            ));
        }
    }
    lines
}

/// `111 → sales, 222 → returns`.
fn routes(numbers: &[Number]) -> String {
    if numbers.is_empty() {
        return "none".to_string();
    }
    numbers
        .iter()
        .map(|n| format!("{} → {}", n.phone_number_id, n.bot))
        .collect::<Vec<_>>()
        .join(", ")
}

/// True when `event` may have changed `config.toml` or `.env`: a change naming either (a rename
/// names both its paths), an error, or a rescan notice. Opening or reading a file is no change,
/// and a reload reads both.
fn touches(event: &notify::Result<notify::Event>) -> bool {
    let Ok(event) = event else {
        return true;
    };
    if event.need_rescan() {
        return true;
    }
    if event.kind.is_access() {
        return false;
    }
    event.paths.iter().any(|path| {
        path.file_name()
            .is_some_and(|name| name == CONFIG_FILE || name == SECRETS_FILE)
    })
}

/// While the settings page serves alone (review S11): a watch of `config.toml` and `.env` in one
/// folder, not of its subfolders, so a fix made in either by hand is a new try at serve's start,
/// as a save through the page is. The changes [`touches`] counts, settled as the file watch's
/// are ([`SETTLE`]). Dropping it ends the watch.
pub(super) struct HandEdits {
    /// Held for as long as the watch should run.
    _watcher: notify::RecommendedWatcher,
    woken: mpsc::Receiver<()>,
}

impl HandEdits {
    /// Starts watching `dir`. An `Err` is a watch that cannot start.
    pub(super) fn watch(dir: &Path) -> notify::Result<Self> {
        // One wake is enough: a wake already waiting is a try after this change too.
        let (wake, woken) = mpsc::channel::<()>(1);
        let mut watcher = notify::RecommendedWatcher::new(
            move |event: notify::Result<notify::Event>| {
                if touches(&event) {
                    // Full means a try is already due; closed means the watch is being dropped.
                    let _ = wake.try_send(());
                }
            },
            // Changes only: the start's own reads of the files must not wake it again.
            notify::Config::default().with_event_kinds(notify::EventKindMask::CORE),
        )?;
        watcher.watch(dir, notify::RecursiveMode::NonRecursive)?;
        Ok(Self {
            _watcher: watcher,
            woken,
        })
    }

    /// Waits for a change to either file, then until the files have been quiet for [`SETTLE`].
    /// Never returns otherwise: this holds the watcher, and with it the sender.
    pub(super) async fn changed(&mut self) {
        if self.woken.recv().await.is_none() {
            return std::future::pending().await;
        }
        while let Ok(Some(())) = tokio::time::timeout(SETTLE, self.woken.recv()).await {}
    }
}

/// What the watch applies to the bots (one-process plan B5): the runtimes' reconciler, and what
/// serve started with, so a pass compares the same things serve's start did.
pub(super) struct BotsWatch {
    /// Where each pass sends the wanted set.
    pub(super) reconciler: Reconciler,
    /// Serve's start set, normalised: its shared sections are what a restart would change, and
    /// its evolution and store files are ignored from the first change on.
    pub(super) started: Vec<BotConfig>,
    /// `NS_PROVIDER` and `NS_MODEL` as serve read them at start, for [`normalise`].
    pub(super) provider: Option<String>,
    pub(super) model: Option<String>,
    /// The bots refused at start, each with the error serve said, so a pass that refuses one
    /// again for the same reason does not say it twice.
    pub(super) refused_at_start: Vec<(BotId, String)>,
    /// How many times the watch has read the files and applied them: each pass adds one once
    /// it has said its lines.
    pub(super) passes: Arc<AtomicUsize>,
    /// The shared keys' values at serve's start: one that `.env` now gives differently is said
    /// as its section needing a restart (3d, C2b).
    pub(super) shared_keys: Arc<SharedKeys>,
}

/// Asks the watch for a pass now, from the settings page's `after_save` (C2b). Cheap to clone.
#[derive(Clone)]
pub(super) struct Passes {
    requests: mpsc::Sender<oneshot::Sender<PassReport>>,
}

/// How many asks may wait for the watch at once before an asker waits too.
const WAITING_PASSES: usize = 8;

impl Passes {
    /// Runs one pass over the files as they are now, after any pass already under way, and
    /// returns what it did. `None` once the watch has ended.
    pub(super) async fn pass(&self) -> Option<PassReport> {
        let (answer, report) = oneshot::channel();
        self.requests.send(answer).await.ok()?;
        report.await.ok()
    }
}

/// What one pass did, for the page's save to say (C2b).
#[derive(Clone)]
pub(super) struct PassReport {
    /// What came of the bots.
    pub(super) bots: BotsPass,
    /// The shared sections that differ from serve's start, in `config.toml` or in a shared key.
    pub(super) needs_restart: Vec<SharedPart>,
}

/// What one pass did to the bots.
#[derive(Clone)]
pub(super) enum BotsPass {
    /// The reconciler's report: per bot, what came of the files as they are now.
    Applied(Vec<(BotId, BotOutcome)>),
    /// The files did not load, or could not be read, so every bot runs as it was: why.
    Kept(String),
    /// Serve is stopping: nothing was applied. What it says.
    Stopping(String),
    /// This watch does not apply the bots.
    NotWatched,
}

/// The parts the watch applies to besides the bots: WhatsApp's endpoint with what serve set it
/// to at start, so the first reload logs only a real change, and Telegram's.
pub(super) struct Platforms {
    pub(super) endpoint: Arc<PlatformEndpoint>,
    pub(super) at_start: State,
    pub(super) telegram: Option<TelegramWatch>,
}

/// What the watcher's callback looks at besides `config.toml` and `.env`, shared with it: it runs
/// on notify's thread. A std lock, held only to read or replace it, never across `.await`.
#[derive(Default)]
struct Filter {
    /// The folders a change in which counts (`bots/` and the library, joined onto the watched
    /// folder); none when the watch does not apply the bots.
    folders: Vec<PathBuf>,
    /// The files whose changes do not count (hazard 2): each bot's learned rules and ledger, and
    /// the store. So do their temporary files next to them.
    ignored: Vec<PathBuf>,
}

impl Filter {
    /// Whether `event` may have changed a file a bot is built from.
    fn wakes(&self, event: &notify::Event) -> bool {
        if event.kind.is_access() {
            return false;
        }
        // Windows also reports a folder as modified when a file in it changes, and that change
        // is reported for the file itself: a folder's own modification is no change. A folder
        // made, removed or renamed is one.
        let modified = matches!(
            event.kind,
            notify::EventKind::Modify(kind) if !matches!(kind, notify::event::ModifyKind::Name(_))
        );
        event.paths.iter().any(|path| self.counts(path, modified))
    }

    fn counts(&self, path: &Path, modified: bool) -> bool {
        self.folders.iter().any(|folder| path.starts_with(folder))
            && !self.ignores(path)
            && !(modified && path.is_dir())
    }

    /// Whether `path` is an ignored file, the store's `-wal`, `-shm` or `-journal` beside it, or
    /// a temporary file in its folder.
    fn ignores(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        self.ignored.iter().any(|file| {
            if path == file {
                return true;
            }
            let (Some(folder), Some(own)) = (file.parent(), file.file_name()) else {
                return false;
            };
            path.parent() == Some(folder)
                && (name.starts_with(TEMPORARY)
                    || own
                        .to_str()
                        .is_some_and(|own| name.starts_with(&format!("{own}-"))))
        })
    }
}

/// The files `set` names that its own running writes (hazard 2), joined onto `dir`: each bot's
/// learned rules and ledger, and the store.
fn written_by_serve(dir: &Path, set: &[BotConfig]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = set
        .iter()
        .flat_map(|bot| {
            let evolution = &bot.app.evolution;
            [&evolution.learned_path, &evolution.ledger_path]
        })
        .chain(set.first().map(|bot| &bot.app.store.path))
        .map(|path| dir.join(path.trim()))
        .collect();
    files.dedup();
    files
}

fn lock(filter: &Mutex<Filter>) -> MutexGuard<'_, Filter> {
    filter.lock().unwrap_or_else(|p| p.into_inner())
}

/// Watches the folders a bot is built from again: each of [`BOT_FOLDERS`] that exists, after
/// letting go of it, so one that was removed and made again is watched as it is now. A change
/// made meanwhile is not missed: the files are read after this. Blocking. The folders that could
/// not be watched, each with why.
fn arm(watcher: &Mutex<notify::RecommendedWatcher>, dir: &Path) -> Vec<String> {
    let mut watcher = watcher.lock().unwrap_or_else(|p| p.into_inner());
    let mut failed = Vec::new();
    for name in BOT_FOLDERS {
        let folder = dir.join(name);
        // Not watched yet, or gone: either way nothing to let go of.
        let _ = watcher.unwatch(&folder);
        if folder.is_dir() {
            if let Err(e) = watcher.watch(&folder, notify::RecursiveMode::Recursive) {
                failed.push(format!("{name}/ ({e})"));
            }
        }
    }
    failed
}

/// Starts watching `files.dir` and applying to WhatsApp and Telegram alone, as W4's and T4's
/// tests start it.
#[cfg(test)]
pub(super) fn start(
    files: Files,
    endpoint: Arc<PlatformEndpoint>,
    at_start: State,
    telegram: Option<TelegramWatch>,
) -> notify::Result<()> {
    let platforms = Platforms {
        endpoint,
        at_start,
        telegram,
    };
    watch(
        files,
        Some(platforms),
        None,
        Arc::new(|line| eprintln!("{line}")),
    )
    .map(|_passes| ())
}

/// Starts watching `files.dir`, and with `bots` the folders a bot is built from, and a task that
/// applies every change to the bots and to the platforms, saying each line through `say`.
///
/// The files are read once at once too: a change made between serve's own read and the watch's
/// start is not missed. An `Err` is a watch that cannot start; serve says so and runs on. The
/// `Ok` is where the settings page asks for a pass after a save (C2b).
pub(super) fn watch(
    files: Files,
    platforms: Option<Platforms>,
    bots: Option<BotsWatch>,
    say: Say,
) -> notify::Result<Passes> {
    let filter = Arc::new(Mutex::new(Filter::default()));
    if let Some(bots) = &bots {
        let mut filter = lock(&filter);
        filter.folders = BOT_FOLDERS
            .iter()
            .map(|name| files.dir.join(name))
            .collect();
        filter.ignored = written_by_serve(&files.dir, &bots.started);
    }
    // One wake is enough: a wake already waiting reads the files after this change too.
    let (wake, woken) = tokio::sync::mpsc::channel::<()>(1);
    let seen = filter.clone();
    let mut watcher = notify::RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            let wakes =
                touches(&event) || event.as_ref().is_ok_and(|event| lock(&seen).wakes(event));
            if wakes {
                // Full means a read is already due; closed means serve is stopping.
                let _ = wake.try_send(());
            }
        },
        // Changes only: the reload's own reads of the files must not wake it again.
        notify::Config::default().with_event_kinds(notify::EventKindMask::CORE),
    )?;
    watcher.watch(&files.dir, notify::RecursiveMode::NonRecursive)?;
    let task = Task {
        watcher: Arc::new(Mutex::new(watcher)),
        files: Arc::new(files),
        filter,
        say,
    };
    let (requests, asks) = mpsc::channel(WAITING_PASSES);
    tokio::spawn(task.run(Triggers { woken, asks }, platforms, bots));
    Ok(Passes { requests })
}

/// What starts a pass: a change the watcher saw, or a save asking for one.
struct Triggers {
    woken: mpsc::Receiver<()>,
    asks: mpsc::Receiver<oneshot::Sender<PassReport>>,
}

impl Triggers {
    /// Waits for the next pass to be due. A change is read once the files have been quiet for
    /// [`SETTLE`]; an ask is read at once, with any change still settling. The asks this pass
    /// answers; `None` once the watcher is gone (serve is stopping).
    async fn next(&mut self) -> Option<Vec<oneshot::Sender<PassReport>>> {
        let mut asked = Vec::new();
        // A closed `asks` (no page) disables its branch; `woken` stays open while the task holds
        // the watcher.
        tokio::select! {
            woke = self.woken.recv() => woke?,
            Some(ask) = self.asks.recv() => {
                asked.push(ask);
                self.more_asks(&mut asked);
                return Some(asked);
            }
        }
        loop {
            tokio::select! {
                quiet = tokio::time::timeout(SETTLE, self.woken.recv()) => match quiet {
                    Ok(Some(())) => {}
                    Ok(None) => return None,
                    Err(_quiet) => break,
                },
                Some(ask) = self.asks.recv() => {
                    asked.push(ask);
                    break;
                }
            }
        }
        self.more_asks(&mut asked);
        Some(asked)
    }

    /// Every ask already waiting: one pass answers them all.
    fn more_asks(&mut self, asked: &mut Vec<oneshot::Sender<PassReport>>) {
        while let Ok(ask) = self.asks.try_recv() {
            asked.push(ask);
        }
    }
}

/// What the watch task holds.
struct Task {
    /// Dropping the watcher ends the watch, so the task holds it for as long as it runs. A std
    /// lock: taken only on a blocking thread, to watch the folders again.
    watcher: Arc<Mutex<notify::RecommendedWatcher>>,
    files: Arc<Files>,
    filter: Arc<Mutex<Filter>>,
    say: Say,
}

/// What one read of the files found.
struct Read {
    /// The bots' folders that could not be watched, each with why.
    failed: Vec<String>,
    text: Reload<String>,
    /// The bots the files want, when the watch applies the bots.
    wanted: Option<Reload<Vec<BotConfig>>>,
    /// The shared sections whose keys `.env` now gives differently from serve's start.
    keys_changed: Vec<SharedPart>,
}

/// What a pass knows besides the files' bots.
struct Pass {
    keys_changed: Vec<SharedPart>,
    /// Whether a save asked for this pass.
    asked: bool,
}

/// The platforms as last applied.
struct PlatformsLast {
    endpoint: Arc<PlatformEndpoint>,
    last: Last,
    telegram: Option<(TelegramWatch, Last<TelegramState>)>,
}

/// The bots as last applied: what was said, so each thing is said once.
struct BotsLast {
    watch: BotsWatch,
    /// Why the files last did not load.
    kept: Option<String>,
    /// The shared sections said to need a restart, while they still differ.
    restarts: BTreeSet<SharedPart>,
    /// The bots last said to be refused, each with why.
    refused: BTreeMap<BotId, String>,
    /// Whether serve stopping was said.
    stopping: bool,
    /// The shared sections said to need a restart for a key `.env` now gives differently.
    key_restarts: BTreeSet<SharedPart>,
    /// The set the last pass a save asked for sent to the reconciler, until the next pass: the
    /// pass the save's own write wakes finds it again and sends nothing (C2b).
    asked: Option<Vec<BotConfig>>,
}

impl Task {
    /// Read, apply, log, answer the saves that asked for this pass, then wait for the next change
    /// to settle or the next ask.
    async fn run(
        self,
        mut triggers: Triggers,
        platforms: Option<Platforms>,
        bots: Option<BotsWatch>,
    ) {
        let mut platforms = platforms.map(|p| PlatformsLast {
            endpoint: p.endpoint,
            last: Last {
                state: p.at_start,
                kept: None,
            },
            telegram: p.telegram.map(|watch| {
                let last = Last {
                    state: watch.at_start.clone(),
                    kept: None,
                };
                (watch, last)
            }),
        });
        let mut bots = bots.map(|watch| BotsLast {
            refused: watch.refused_at_start.iter().cloned().collect(),
            watch,
            kept: None,
            restarts: BTreeSet::new(),
            stopping: false,
            key_restarts: BTreeSet::new(),
            asked: None,
        });
        // The bots this process runs, as the platforms route to them.
        let mut running = self.files.running.clone();
        let mut unwatched: Vec<String> = Vec::new();
        // The first pass is serve's own: no save asked for it.
        let mut asked: Vec<oneshot::Sender<PassReport>> = Vec::new();
        loop {
            let mut report = PassReport {
                bots: BotsPass::NotWatched,
                needs_restart: Vec::new(),
            };
            let read = self.read(bots.as_ref()).await;
            if let Some(Read {
                failed,
                text,
                wanted,
                keys_changed,
            }) = read
            {
                if failed != unwatched {
                    if !failed.is_empty() {
                        (self.say)(&format!(
                            "ns-app serve: cannot watch {}: a change there waits for the next \
                             change to {CONFIG_FILE}",
                            failed.join(", ")
                        ));
                    }
                    unwatched = failed;
                }
                if let (Some(bots), Some(wanted)) = (bots.as_mut(), wanted) {
                    let pass = Pass {
                        keys_changed,
                        asked: !asked.is_empty(),
                    };
                    report.bots = self.apply_bots(bots, wanted, pass, &mut running).await;
                    report.needs_restart =
                        bots.restarts.union(&bots.key_restarts).copied().collect();
                    bots.watch
                        .reconciler
                        .waiting_for_restart(report.needs_restart.clone());
                }
                if let Some(platforms) = platforms.as_mut() {
                    self.apply_platforms(platforms, text, &running).await;
                }
            } else {
                report.bots = BotsPass::Kept(format!("{CONFIG_FILE} could not be read"));
            }
            if let Some(bots) = &bots {
                bots.watch.passes.fetch_add(1, Ordering::SeqCst);
            }
            for ask in asked.drain(..) {
                // A save that stopped waiting needs no answer.
                let _ = ask.send(report.clone());
            }
            match triggers.next().await {
                Some(next) => asked = next,
                None => return,
            }
        }
    }

    /// Off the async threads: the bots' folders watched again (only when the bots are applied),
    /// `config.toml` read, the bots loaded from it, and the shared keys read from `.env`. `None`
    /// when the read itself failed, said here.
    async fn read(&self, bots: Option<&BotsLast>) -> Option<Read> {
        let files = self.files.clone();
        let watcher = self.watcher.clone();
        let overrides = bots.map(|b| (b.watch.provider.clone(), b.watch.model.clone()));
        let keys = bots.map(|b| b.watch.shared_keys.clone());
        let reading = tokio::task::spawn_blocking(move || {
            let failed = match overrides {
                Some(_) => arm(&watcher, &files.dir),
                None => Vec::new(),
            };
            let text = files.config_text();
            let wanted = overrides.map(|(provider, model)| files.bots(&text, provider, model));
            let now = |name: &str| secrets::current(&files.dir, &files.from_env_file, name);
            let keys_changed = keys.map(|keys| keys.changed(&now)).unwrap_or_default();
            Read {
                failed,
                text,
                wanted,
                keys_changed,
            }
        });
        match reading.await {
            Ok(read) => Some(read),
            Err(e) => {
                (self.say)(&format!(
                    "serve: reading {CONFIG_FILE} and .env again failed: {e}"
                ));
                None
            }
        }
    }

    /// Sends what the files want of the bots to the reconciler and says what came of it, and of
    /// the shared sections. A set that does not load changes nothing and is said once.
    ///
    /// A pass the watcher woke that finds exactly the set the last pass a save asked for sent
    /// sends nothing: it is that save's own write, already applied (C2b).
    async fn apply_bots(
        &self,
        bots: &mut BotsLast,
        wanted: Reload<Vec<BotConfig>>,
        pass: Pass,
        running: &mut Vec<String>,
    ) -> BotsPass {
        let asked_before = bots.asked.take();
        let wanted = match wanted {
            Reload::Keep { why } => {
                if bots.kept.as_deref() != Some(why.as_str()) {
                    (self.say)(&format!(
                        "ns-app serve: the bots' files do not load as they are now, so every \
                         bot runs as it was: {why}"
                    ));
                    bots.kept = Some(why.clone());
                }
                return BotsPass::Kept(why);
            }
            Reload::Apply(wanted) => wanted,
        };
        bots.kept = None;
        {
            let mut filter = lock(&self.filter);
            let mut ignored = written_by_serve(&self.files.dir, &bots.watch.started);
            ignored.extend(written_by_serve(&self.files.dir, &wanted));
            filter.ignored = ignored;
        }
        if let (Some(started), Some(now)) = (bots.watch.started.first(), wanted.first()) {
            for line in restart_lines(&mut bots.restarts, &started.app, &now.app) {
                (self.say)(&line);
            }
        }
        for line in key_restart_lines(&mut bots.key_restarts, pass.keys_changed) {
            (self.say)(&line);
        }
        if !pass.asked && asked_before.as_ref() == Some(&wanted) {
            return BotsPass::Applied(Vec::new());
        }
        if pass.asked {
            bots.asked = Some(wanted.clone());
        }
        let ids: Vec<String> = wanted.iter().map(|bot| bot.id.clone()).collect();
        match bots.watch.reconciler.reconcile(wanted, PATIENCE).await {
            Ok(report) => {
                for line in outcome_lines(&report, &ids, running, &mut bots.refused) {
                    (self.say)(&line);
                }
                *running = still_running(&report, &ids, running);
                BotsPass::Applied(report)
            }
            Err(e) => {
                if !bots.stopping {
                    (self.say)(&format!("ns-app serve: {e}"));
                    bots.stopping = true;
                }
                BotsPass::Stopping(e.to_string())
            }
        }
    }

    /// Applies what the files want of the two webhooks, for the bots in `running`.
    async fn apply_platforms(
        &self,
        platforms: &mut PlatformsLast,
        text: Reload<String>,
        running: &[String],
    ) {
        let files = self.files.clone();
        let running = running.to_vec();
        match tokio::task::spawn_blocking(move || files.platforms(&text, &running)).await {
            Ok(reloads) => {
                let mut lines = apply(&platforms.endpoint, reloads.whatsapp, &mut platforms.last);
                if let Some((watch, last)) = platforms.telegram.as_mut() {
                    lines.extend(apply_telegram(watch, reloads.telegram, last));
                }
                for line in lines {
                    (self.say)(&line);
                }
            }
            Err(e) => (self.say)(&format!(
                "serve: reading {CONFIG_FILE} and .env again failed: {e}"
            )),
        }
    }
}

/// One line per shared section that differs from what serve `started` with and was not said yet;
/// one that no longer differs is forgotten, so a later change to it is said again.
fn restart_lines(
    said: &mut BTreeSet<SharedPart>,
    started: &AppConfig,
    wanted: &AppConfig,
) -> Vec<String> {
    let now: BTreeSet<SharedPart> = needs_restart(started, wanted).into_iter().collect();
    let lines = now
        .difference(said)
        .map(|part| {
            format!(
                "ns-app serve: {part} changed in {CONFIG_FILE} and needs a restart; until then \
                 serve keeps what it started with"
            )
        })
        .collect();
    *said = now;
    lines
}

/// One line per shared section with a key `.env` now gives differently from serve's start, and
/// not said yet; one whose keys read as at the start again is forgotten.
fn key_restart_lines(said: &mut BTreeSet<SharedPart>, changed: Vec<SharedPart>) -> Vec<String> {
    let now: BTreeSet<SharedPart> = changed.into_iter().collect();
    let lines = now
        .difference(said)
        .map(|part| {
            format!(
                "ns-app serve: a key {part} uses changed in {SECRETS_FILE} and needs a restart; \
                 until then serve keeps the value it started with"
            )
        })
        .collect();
    *said = now;
    lines
}

/// One line per bot in `report` that is not unchanged. `wanted` are the ids the files want,
/// `running` those that ran before. A refusal is said once while its reason stays the same.
fn outcome_lines(
    report: &[(BotId, BotOutcome)],
    wanted: &[String],
    running: &[String],
    refused: &mut BTreeMap<BotId, String>,
) -> Vec<String> {
    let mut lines = Vec::new();
    for (bot, outcome) in report {
        let wants = wanted.iter().any(|id| id == bot.as_str());
        let ran = running.iter().any(|id| id == bot.as_str());
        let line = match outcome {
            BotOutcome::Unchanged => {
                refused.remove(bot);
                None
            }
            BotOutcome::Applied => {
                refused.remove(bot);
                Some(match (wants, ran) {
                    (false, _) => format!(
                        "ns-app serve: bot {bot} is removed: what was in its queue is answered, \
                         and its later platform messages wait in the inbox"
                    ),
                    (true, true) => format!("ns-app serve: bot {bot} runs its change"),
                    (true, false) => format!("ns-app serve: bot {bot} is added and serves"),
                })
            }
            BotOutcome::Restarting => {
                refused.remove(bot);
                Some(match (wants, ran) {
                    (false, _) => format!(
                        "ns-app serve: bot {bot} is being removed: it answers what is in its \
                         queue first"
                    ),
                    (true, true) => format!(
                        "ns-app serve: bot {bot} is restarting: its turns in flight finish \
                         first, then it runs its change"
                    ),
                    (true, false) => format!("ns-app serve: bot {bot} is being added"),
                })
            }
            BotOutcome::Refused(why) => {
                let why = why.to_string();
                if refused.get(bot) == Some(&why) {
                    None
                } else {
                    let line = if ran {
                        format!(
                            "ns-app serve: bot {bot} runs as it was; its change is refused: {why}"
                        )
                    } else {
                        format!("ns-app serve: bot {bot} is refused and not served: {why}")
                    };
                    refused.insert(bot.clone(), why);
                    Some(line)
                }
            }
            BotOutcome::Stopped => Some(format!(
                "ns-app serve: serve is stopping, so bot {bot} is left as it was"
            )),
        };
        lines.extend(line);
    }
    lines
}

/// The bots that run after `report`: a bot applied, under way or unchanged runs if the files
/// want it; a refused or stopped one runs as it did. In `wanted`'s order, then the others.
fn still_running(
    report: &[(BotId, BotOutcome)],
    wanted: &[String],
    running: &[String],
) -> Vec<String> {
    let runs = |bot: &String| -> bool {
        let outcome = report
            .iter()
            .find(|(id, _)| id.as_str() == bot)
            .map(|(_, outcome)| outcome);
        match outcome {
            Some(BotOutcome::Applied | BotOutcome::Restarting | BotOutcome::Unchanged) => {
                wanted.contains(bot)
            }
            Some(BotOutcome::Refused(_) | BotOutcome::Stopped) | None => running.contains(bot),
        }
    };
    let others = running.iter().filter(|bot| !wanted.contains(bot));
    wanted
        .iter()
        .chain(others)
        .filter(|bot| runs(bot))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests;
