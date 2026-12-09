//! What the page asks of the process it runs in (one-process plan C2b, 3d; Q6; review S1).
//!
//! The page writes files; what a write does to the bots is the process's business. Under
//! `ns-app serve` a save is applied as a hand edit is, through the same reconcile as the file
//! watch, and the save's answer says what came of it ([`Applied`]). Under `ns-app admin` nothing
//! runs the bots, so a save only says it was saved ([`Standalone`]). The page also shows what runs
//! now ([`LiveState`]), and how a secret it saves is handed over ([`SecretsMode`]). Its read-only
//! views of conversations and customers read the process's store ([`StoreViews`], page plan 3j).

use std::sync::Arc;

use nscore::{MemoryStore, SessionId, SessionIndex};
use nssettings::diff::{BotId, SharedPart};

/// The store the page's conversations and customers are read from (page plan 3j): the session
/// index beside the log, and the facts. Read-only: the page never writes through either.
#[derive(Clone)]
pub struct StoreViews {
    /// Sessions, transcripts, customers and the inbox's counts.
    pub index: Arc<dyn SessionIndex>,
    /// A customer's facts, read by their scope.
    pub memory: Arc<dyn MemoryStore>,
}

/// What the views answer when the process has no store to show.
const NO_STORE: &str = "no conversations to show: nothing in this process holds the bots' store";

/// What a save through the page wrote. Every save is applied the same way (the files are read as
/// they are now); the kind is for the process to say what it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    /// `config.toml`'s own tables, or one `[[bots]]` entry's keys.
    Settings,
    /// A `[[bots]]` entry added or removed.
    Bot,
    /// A persona or a module in the shared library.
    Library,
    /// A flow saved, or one of its versions deleted.
    Flow,
    /// A value in `.env` set or removed.
    Secret,
}

/// Where a secret saved through the page goes (review S1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretsMode {
    /// `.env` only. Under `ns-app serve`: the process reads a bot's own keys from the file as it
    /// is now, so a value later edited in `.env` by hand reads as the edit.
    FileOnly,
    /// `.env`, and this process's environment too. The standalone page: it is the only reader in
    /// its process, so a key it just saved reports as set without a restart.
    FileAndProcess,
}

/// What one bot made of a save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotApplied {
    /// Added, changed or removed as the files now want.
    Applied,
    /// It already ran as the files want: nothing was done.
    Unchanged,
    /// Still under way when the save stopped waiting (its old turns finishing, or its engine
    /// building); the live state says when it is done.
    Restarting,
    /// Not applied: a bot not added, or a changed bot that runs as it was.
    Refused {
        /// Why, as serve says it.
        error: String,
    },
}

/// What a save did, as its HTTP answer carries it (`"applied"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// Nothing in this process runs the bots (`ns-app admin`): saved, and serve applies it when it
    /// runs.
    Saved,
    /// Nothing was applied: the files as they are now do not load (every bot runs as it was, or,
    /// with the page serving alone, still none is started), or serve is stopping.
    Kept {
        /// Why, as serve says it.
        error: String,
    },
    /// Serve is starting its bots, and was not done within the wait; the live state says when.
    Starting,
    /// What serve made of the files as they are now.
    Serve {
        /// Each bot the files want, and each running bot they remove.
        bots: Vec<(BotId, BotApplied)>,
        /// The shared sections that differ from what serve started with: applied only by a
        /// restart.
        needs_restart: Vec<SharedPart>,
    },
}

/// What one bot is doing now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotState {
    /// It serves as the files last wanted.
    Running,
    /// Being added, changed or removed: its old turns finishing, or its new engine building.
    Restarting,
    /// Its last change was refused.
    Refused {
        /// Why, as serve says it.
        error: String,
        /// Whether it still serves as it was (a refused change), or not at all (never added).
        serving: bool,
    },
}

/// What runs behind the page now, for its live view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveState {
    /// No bots in this process (`ns-app admin`).
    Standalone,
    /// Serve's start failed in a way a save can fix: the page serves alone, and a save that fixes
    /// it starts the bots.
    PageOnly {
        /// Why the start failed.
        error: String,
    },
    /// Serve is starting its bots.
    Starting,
    /// Serve runs: each bot it knows of, and the shared sections waiting for a restart.
    Serving {
        bots: Vec<(BotId, BotState)>,
        needs_restart: Vec<SharedPart>,
    },
}

/// What the page asks of the process it runs in (Q6): `ns-app serve` implements it; the standalone
/// page uses [`Standalone`].
#[async_trait::async_trait]
pub trait ControlHooks: Send + Sync {
    /// Called after a save has written its files and let go of the save lock: applies the files
    /// as they are now, and says what came of it. Under serve it waits a few seconds at most; a
    /// bot still under way then comes back as [`BotApplied::Restarting`].
    async fn after_save(&self, what: Saved) -> Applied;

    /// What runs now. Cheap: it reads what the process holds, never the files.
    fn live(&self) -> LiveState;

    /// Where a secret saved through the page goes.
    fn secrets(&self) -> SecretsMode;

    /// The store the page's conversations and customers are read from, or the sentence the page
    /// shows instead (its `503`). By default there is none.
    fn store(&self) -> Result<StoreViews, String> {
        Err(NO_STORE.to_string())
    }

    /// How many open windows hold each of `sessions` now, in that order; `None` when this
    /// process cannot tell (it holds no windows). By default it cannot.
    fn windows(&self, sessions: &[SessionId]) -> Option<Vec<usize>> {
        let _ = sessions;
        None
    }
}

/// The standalone page's hooks (`ns-app admin`): no bots behind it. A save is only saved, and a
/// secret goes into the process too ([`SecretsMode::FileAndProcess`]), as it always has.
#[derive(Debug, Clone, Copy, Default)]
pub struct Standalone;

#[async_trait::async_trait]
impl ControlHooks for Standalone {
    async fn after_save(&self, _what: Saved) -> Applied {
        Applied::Saved
    }

    fn live(&self) -> LiveState {
        LiveState::Standalone
    }

    fn secrets(&self) -> SecretsMode {
        SecretsMode::FileAndProcess
    }
}

impl Applied {
    /// As the save's answer carries it, under `"applied"`.
    pub(crate) fn json(&self) -> serde_json::Value {
        match self {
            Self::Saved => serde_json::json!({
                "kind": "saved",
                "note": "saved; ns-app serve applies it when it runs",
            }),
            Self::Kept { error } => serde_json::json!({ "kind": "kept", "error": error }),
            Self::Starting => serde_json::json!({ "kind": "starting" }),
            Self::Serve {
                bots,
                needs_restart,
            } => serde_json::json!({
                "kind": "serve",
                "bots": bots.iter().map(|(bot, outcome)| {
                    let mut row = serde_json::json!({ "bot": bot.as_str() });
                    let (name, error) = match outcome {
                        BotApplied::Applied => ("applied", None),
                        BotApplied::Unchanged => ("unchanged", None),
                        BotApplied::Restarting => ("restarting", None),
                        BotApplied::Refused { error } => ("refused", Some(error)),
                    };
                    row["outcome"] = serde_json::json!(name);
                    if let Some(error) = error {
                        row["error"] = serde_json::json!(error);
                    }
                    row
                }).collect::<Vec<_>>(),
                "needs_restart": parts(needs_restart),
            }),
        }
    }
}

impl LiveState {
    /// As `GET /api/live` answers it.
    pub(crate) fn json(&self) -> serde_json::Value {
        match self {
            Self::Standalone => serde_json::json!({ "kind": "standalone" }),
            Self::PageOnly { error } => serde_json::json!({ "kind": "page_only", "error": error }),
            Self::Starting => serde_json::json!({ "kind": "starting" }),
            Self::Serving {
                bots,
                needs_restart,
            } => serde_json::json!({
                "kind": "serving",
                "bots": bots.iter().map(|(bot, state)| match state {
                    BotState::Running => {
                        serde_json::json!({ "bot": bot.as_str(), "state": "running" })
                    }
                    BotState::Restarting => {
                        serde_json::json!({ "bot": bot.as_str(), "state": "restarting" })
                    }
                    BotState::Refused { error, serving } => serde_json::json!({
                        "bot": bot.as_str(),
                        "state": "refused",
                        "error": error,
                        "serving": serving,
                    }),
                }).collect::<Vec<_>>(),
                "needs_restart": parts(needs_restart),
            }),
        }
    }
}

/// The shared sections by the names serve's lines give them.
fn parts(parts: &[SharedPart]) -> Vec<String> {
    parts.iter().map(ToString::to_string).collect()
}
