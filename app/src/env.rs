//! The one place `app` reads the process environment (one-process plan, A5b).
//!
//! Every reader in `app` goes through [`read`]: the trimmed overrides
//! ([`env_override`]), the raw values `ns-settings` is handed
//! ([`env_value`]), and the presence checks the secrets code makes
//! ([`is_set`]). Callers that want something different keep the difference
//! at their own site; the read itself stays here. Writes (`set_var`,
//! `remove_var`) and `std::env::args` are not reads of a value and are not
//! routed through here.

use crate::bots::BotConfig;
use crate::config::{AuthMode, Role};
use nssettings::diff::SharedPart;
use std::ffi::OsString;

/// The raw value of `name` in the process environment, `None` when unset.
///
/// This is the only call to `std::env::var_os` in `app` outside tests.
///
/// Under serve the shared keys (`[llm]`, `[serve] auth`) keep their start
/// values, since nothing writes the environment after the start (the page
/// saves `.env` only, review S1), while a bot's own secrets are read again
/// at each rebuild (plan 3d, "What a rebuild reads from the environment").
/// [`SharedKeys`] holds what they were, to say when one changed in `.env`.
// shortcut: the one sanctioned read in `app` (clippy.toml disallows `std::env::var`/`var_os` elsewhere);
// the allow stays as long as ns-app takes its settings from the environment at all.
#[allow(clippy::disallowed_methods)]
fn read(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// An env var's raw value, `None` when unset (or not unicode). The lookup
/// `ns-settings` methods take: they do their own trimming and "blank is unset".
pub(crate) fn env_value(name: &str) -> Option<String> {
    read(name).and_then(|v| v.into_string().ok())
}

/// A non-empty env var, trimmed.
pub(crate) fn env_override(name: &str) -> Option<String> {
    env_value(name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// True when `name` is in the process environment at all, whatever its value
/// (blank, or not unicode, still counts).
pub(crate) fn is_set(name: &str) -> bool {
    read(name).is_some()
}

/// The shared keys as serve started with them (one-process plan 3d, C2b): the
/// `[llm]` key variables of every bot's roles, and the `[serve]` token or the
/// `[auth]` signing keys. Serve keeps these values until a restart; a value
/// that now differs in `.env` is reported as its section needing one.
#[derive(Default)]
pub(crate) struct SharedKeys {
    /// `(section, variable, value at start)`, one row per variable.
    start: Vec<(SharedPart, String, Option<String>)>,
}

impl SharedKeys {
    /// The shared keys `set` names, with their values in the environment now.
    pub(crate) fn at_start(set: &[BotConfig]) -> Self {
        let mut names: Vec<(SharedPart, String)> = Vec::new();
        for bot in set {
            for role in [Role::Emitter, Role::Summarizer] {
                // A role that does not resolve builds no engine: it names no key that runs.
                if let Ok(target) = bot.app.llm.role(role) {
                    names.push((SharedPart::Llm, target.api_key_env));
                }
            }
        }
        // `[serve]` and `[auth]` are config.toml's, the same in every bot.
        if let Some(bot) = set.first() {
            match bot.app.serve.auth {
                AuthMode::Shared => {
                    names.push((SharedPart::Serve, bot.app.serve.token_env.clone()))
                }
                AuthMode::Jwt => names.extend(
                    (bot.app.auth.signing_key_envs.iter())
                        .map(|env| (SharedPart::Auth, env.clone())),
                ),
            }
        }
        let mut start: Vec<(SharedPart, String, Option<String>)> = Vec::new();
        for (part, name) in names {
            let name = name.trim().to_string();
            if name.is_empty() || start.iter().any(|(_, known, _)| *known == name) {
                continue;
            }
            let value = env_value(&name);
            start.push((part, name, value));
        }
        Self { start }
    }

    /// The sections whose keys `now` reads differently from the start, each once.
    pub(crate) fn changed(&self, now: &dyn Fn(&str) -> Option<String>) -> Vec<SharedPart> {
        let mut parts: Vec<SharedPart> = Vec::new();
        for (part, name, value) in &self.start {
            if now(name) != *value && !parts.contains(part) {
                parts.push(*part);
            }
        }
        parts
    }
}
