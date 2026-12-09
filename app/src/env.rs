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
use nssettings::diff::{key_names, KeyStamp, SharedPart};
use std::ffi::OsString;
use std::sync::Arc;

/// Where a variable's value is read: the process environment, `.env` as it is now, or a table
/// in tests.
pub(crate) type Keys = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The raw value of `name` in the process environment, `None` when unset.
///
/// This is the only call to `std::env::var_os` in `app` outside tests.
///
/// Under serve the shared keys (Shared's `[llm]` role keys, `[serve] auth`)
/// keep their start values, since nothing writes the environment after the
/// start (the page saves `.env` only, review S1), while a bot's own key
/// variables (`nssettings::diff::key_names`) are read from `.env` as it is
/// now at each build, through [`own_keys`], and stamped by [`stamp_own_keys`]
/// so a changed value rebuilds that bot (page plan 3d). [`SharedKeys`] holds
/// what the shared ones were, to say when one changed in `.env`.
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

/// The shared keys as serve started with them (one-process plan 3d, C2b; page
/// plan 3d): Shared's `[llm]` role keys, and the `[serve]` token or the
/// `[auth]` signing keys, as `nssettings::diff::key_names` splits them. A
/// bot's own key variables are not among them: they are read again at each
/// build and stamped ([`stamp_own_keys`]). Serve keeps these values until a
/// restart; a value that now differs in `.env` is reported as its section
/// needing one.
#[derive(Default)]
pub(crate) struct SharedKeys {
    /// `(section, variable, value at start)`, one row per variable.
    start: Vec<(SharedPart, String, Option<String>)>,
}

impl SharedKeys {
    /// The shared keys `set` names, with their values in the environment now.
    pub(crate) fn at_start(set: &[BotConfig]) -> Self {
        Self::at_start_with(set, &env_value)
    }

    /// The shared keys `set` names, with the values `value` reads for them.
    pub(crate) fn at_start_with(set: &[BotConfig], value: &dyn Fn(&str) -> Option<String>) -> Self {
        let (shared, _own) = key_names(set);
        let start = shared
            .into_iter()
            .map(|(part, name)| {
                let at_start = value(&name);
                (part, name, at_start)
            })
            .collect();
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

/// Stamps each bot of `set` with the values `value` reads for its own key variables
/// (`nssettings::diff::key_names`, page plan 3d): serve's start and the watch's
/// `Files::bots` both stamp the set they load, after `normalise`, so a value changed in `.env`
/// is that bot's `ChangedPart::Keys`. A bot with no key of its own keeps the default stamp.
pub(crate) fn stamp_own_keys(set: &mut [BotConfig], value: &dyn Fn(&str) -> Option<String>) {
    let (_shared, own) = key_names(set);
    for (bot, (_, names)) in set.iter_mut().zip(own) {
        bot.own_keys = KeyStamp::of(&names, value);
    }
}

/// The lookup a serve build of `bot` reads its keys through (page plan 3d): the bot's own key
/// variables through `own` (`.env` as it is now, `secrets::current`, so an exported one stays
/// as exported), every other name through `shared` (the environment, as at start).
pub(crate) fn own_keys(bot: &BotConfig, own: Keys, shared: Keys) -> Keys {
    let (_shared, mine) = key_names(std::slice::from_ref(bot));
    let names: Vec<String> = mine.into_iter().flat_map(|(_, names)| names).collect();
    Arc::new(move |name: &str| {
        if names.iter().any(|own_name| own_name == name) {
            own(name)
        } else {
            shared(name)
        }
    })
}

// Tests set a process variable of their own; clippy has no in-tests switch for disallowed_methods.
#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;
    use crate::admin::secrets::{current, SECRETS_FILE};
    use std::collections::BTreeSet;

    /// Shared on OpenRouter with its emitter's key `NS_TEST_O4_TABLE_SHARED`, and `sales` on its
    /// own provider with the key `own`.
    fn own_account(own: &str) -> String {
        format!(
            "[llm]\nprovider = \"openrouter\"\n\
             [llm.emitter]\nmodel = \"shop/default\"\napi_key_env = \"NS_TEST_O4_TABLE_SHARED\"\n\
             [[bots]]\nid = \"sales\"\nmodel = \"m-1\"\n\
             llm.provider = \"mistral\"\nllm.api_key_env = \"{own}\"\n"
        )
    }

    /// O4 (3d): a serve build reads the bot's own key variable through the `.env` lookup and a
    /// shared one through the environment's, each from its own table here.
    #[test]
    fn a_serve_build_reads_its_own_key_from_env_file_and_a_shared_one_from_the_environment() {
        let root = tempfile::tempdir().expect("tempdir");
        let set = crate::bots::load_bots(&own_account("NS_TEST_O4_TABLE_OWN"), root.path())
            .expect("the bot loads");
        let own: Keys = Arc::new(|name: &str| Some(format!("env file: {name}")));
        let shared: Keys = Arc::new(|name: &str| Some(format!("environment: {name}")));
        let keys = own_keys(&set[0], own, shared);
        assert_eq!(
            keys("NS_TEST_O4_TABLE_OWN").as_deref(),
            Some("env file: NS_TEST_O4_TABLE_OWN")
        );
        assert_eq!(
            keys("NS_TEST_O4_TABLE_SHARED").as_deref(),
            Some("environment: NS_TEST_O4_TABLE_SHARED")
        );
    }

    /// O4 (3d): a bot's own key exported before serve started stays as exported: a change to it
    /// in `.env` changes neither the bot's stamp (so no rebuild) nor what its build reads.
    #[test]
    fn an_exported_own_key_stays_fixed() {
        let name = "NS_TEST_O4_EXPORTED_OWN";
        let root = tempfile::tempdir().expect("tempdir");
        let file = root.path().join(SECRETS_FILE);
        std::fs::write(&file, format!("{name}=\"file one\"\n")).expect(".env");
        std::env::set_var(name, "exported");
        // Exported before the start, so `.env` gave the process nothing.
        let from_env_file = BTreeSet::new();
        let dir = root.path().to_path_buf();
        let lookup = move |key: &str| current(&dir, &from_env_file, key);
        let load = || {
            let mut set =
                crate::bots::load_bots(&own_account(name), root.path()).expect("the bot loads");
            stamp_own_keys(&mut set, &lookup);
            set
        };
        let before = load();
        assert_ne!(before[0].own_keys, KeyStamp::default(), "stamped");
        let keys = own_keys(&before[0], Arc::new(lookup.clone()), Arc::new(env_value));

        std::fs::write(&file, format!("{name}=\"file two\"\n")).expect(".env");
        assert_eq!(
            load()[0].own_keys,
            before[0].own_keys,
            "the stamp is the same"
        );
        assert_eq!(keys(name).as_deref(), Some("exported"));
        std::env::remove_var(name);
    }
}
