//! WhatsApp plan W4: a running serve applies what `config.toml` and `.env` now want of the
//! WhatsApp webhook, without a restart.
//!
//! The folder is watched, not the two files: a save by rename replaces the file (hazard 4c.5).
//! The folder also holds the store's `-wal` file, which changes all the time, so the watcher's
//! callback looks at the file names and only sends a non-blocking wake for these two; an error
//! or a rescan notice means "read both". The files are read 300 ms after the last such wake,
//! off the async threads. Every decision is the loaders' and `channel-http`'s
//! (`factory::whatsapp_on_reload`, `PlatformEndpoint::open_with` and `close`): this module is
//! wiring. A file that does not load is not applied, and said once (hazard 4c.4).

use crate::admin::secrets::{self, SECRETS_FILE};
use crate::factory::{self, Reload, Wanted, WhyClosed};
use notify::Watcher as _;
use nschannel_http::whatsapp::Number;
use nschannel_http::PlatformEndpoint;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// The file the bots and the WhatsApp numbers are read from, in the watched folder.
const CONFIG_FILE: &str = "config.toml";

/// How long the files are left alone before they are read: an editor's save is often several
/// events (hazard 4c.5).
const SETTLE: Duration = Duration::from_millis(300);

/// What a reload reads: the folder holding `config.toml` and `.env`, the names `.env` gave the
/// process at start (a name exported before start keeps its value, W2), and the bots this
/// process runs (a number under any other bot is left out, Q4).
pub(super) struct Files {
    pub(super) dir: PathBuf,
    pub(super) from_env_file: BTreeSet<String>,
    pub(super) running: Vec<String>,
}

impl Files {
    /// What the files want of the webhook now. Blocking: it reads the files.
    fn read(&self) -> Reload {
        let text = match std::fs::read_to_string(self.dir.join(CONFIG_FILE)) {
            Ok(text) => text,
            // Gone or unreadable is most often a save half done: keep what serve has.
            Err(e) => {
                return Reload::Keep {
                    why: format!("{CONFIG_FILE}: {e}"),
                }
            }
        };
        let lookup = |name: &str| secrets::current(&self.dir, &self.from_env_file, name);
        factory::whatsapp_on_reload(&text, &self.dir, &self.running, &lookup)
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
struct Last {
    state: State,
    kept: Option<String>,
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
    lines.push(format!(
        "whatsapp: anything else changed in {CONFIG_FILE} waits for a restart"
    ));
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

/// Starts watching `files.dir`, and a task that applies every change to `endpoint`. `at_start`
/// is what serve set the webhook to, so the first reload logs only a real change.
///
/// The files are read once at once too: a change made between serve's own read and the watch's
/// start is not missed. An `Err` is a watch that cannot start; serve says so and runs on.
pub(super) fn start(
    files: Files,
    endpoint: Arc<PlatformEndpoint>,
    at_start: State,
) -> notify::Result<()> {
    // One wake is enough: a wake already waiting reads the files after this change too.
    let (wake, woken) = tokio::sync::mpsc::channel::<()>(1);
    let mut watcher = notify::RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            if touches(&event) {
                // Full means a read is already due; closed means serve is stopping.
                let _ = wake.try_send(());
            }
        },
        // Changes only: the reload's own reads of the two files must not wake it again.
        notify::Config::default().with_event_kinds(notify::EventKindMask::CORE),
    )?;
    watcher.watch(&files.dir, notify::RecursiveMode::NonRecursive)?;
    tokio::spawn(run(watcher, woken, Arc::new(files), endpoint, at_start));
    Ok(())
}

/// The watch task: read, apply, log, then wait for the next change to settle.
async fn run(
    watcher: notify::RecommendedWatcher,
    mut woken: tokio::sync::mpsc::Receiver<()>,
    files: Arc<Files>,
    endpoint: Arc<PlatformEndpoint>,
    at_start: State,
) {
    // Dropping the watcher ends the watch, so the task holds it for as long as it runs.
    let _watching = watcher;
    let mut last = Last {
        state: at_start,
        kept: None,
    };
    loop {
        let reading = files.clone();
        match tokio::task::spawn_blocking(move || reading.read()).await {
            Ok(reload) => {
                for line in apply(&endpoint, reload, &mut last) {
                    eprintln!("{line}");
                }
            }
            Err(e) => eprintln!("whatsapp: reading {CONFIG_FILE} and .env again failed: {e}"),
        }
        if woken.recv().await.is_none() {
            return;
        }
        // Read once the files have been quiet for `SETTLE`.
        loop {
            match tokio::time::timeout(SETTLE, woken.recv()).await {
                Ok(Some(())) => {}
                Ok(None) => return,
                Err(_quiet) => break,
            }
        }
    }
}

#[cfg(test)]
mod tests;
