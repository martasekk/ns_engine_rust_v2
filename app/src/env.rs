//! The one place `app` reads the process environment (one-process plan, A5b).
//!
//! Every reader in `app` goes through [`read`]: the trimmed overrides
//! ([`env_override`]), the raw values `ns-settings` is handed
//! ([`env_value`]), and the presence checks the secrets code makes
//! ([`is_set`]). Callers that want something different keep the difference
//! at their own site; the read itself stays here. Writes (`set_var`,
//! `remove_var`) and `std::env::args` are not reads of a value and are not
//! routed through here.

use std::ffi::OsString;

/// The raw value of `name` in the process environment, `None` when unset.
///
/// This is the only call to `std::env::var_os` in `app` outside tests.
///
/// Under serve, this is also where the shared keys (`[llm]`, `[serve] auth`)
/// are to keep their start values while a bot's own secrets are read again at
/// each rebuild (plan 3d, "What a rebuild reads from the environment").
/// Nothing is held here yet: the runtime state that needs it arrives with
/// steps B4 and C2b, and the snapshot belongs here when it does.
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
