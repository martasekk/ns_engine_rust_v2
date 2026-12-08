//! The values the config only ever names.
//!
//! Every credential in this workspace is named rather than held: `[llm]`
//! names `api_key_env`, `[auth]` names `signing_key_envs`, `[whatsapp]`
//! names three more. That rule is what keeps a key out of a file somebody
//! commits, and a settings page is exactly the thing that would break it by
//! offering a box to type the key into the config.
//!
//! So the page writes values *here* instead: a `.env` beside the config,
//! read into the environment at startup, gitignored, and never part of what
//! the config says. The config keeps naming variables; this is where the
//! variables get their values. What the page can do is set one, replace one,
//! and remove one.
//!
//! **A value never goes back to the browser.** The page is told a name, what
//! the config uses it for, and whether it is set — never the secret itself.
//! A settings page that renders keys puts them in the scrollback, the
//! screenshot and the browser cache of anyone who opens it.
//!
//! **The process environment wins.** A variable already exported is left
//! alone: an operator who ran `export NS_SIGNING_KEY_ACME=…` has said what
//! they meant, and a file quietly overriding that would make the two
//! disagree with no way to see which was in force.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The file, beside `config.toml`. Named like the convention it is, so that
/// the first thing anybody does with it — add it to `.gitignore` — is the
/// thing they already know to do.
pub(crate) const SECRETS_FILE: &str = ".env";

/// The path of a reference the admin makes itself, for a variable its own test chat reads (U-D4).
/// Listed on the Keys tab, but no owner of the key: it makes nothing shared, and it does not stop a
/// bot from removing a key it names.
pub(crate) const TEST_CHAT_PATH: &str = "the test chat (a fixed name, not a setting)";

/// One place in the configuration that names a variable.
///
/// The page needs the place and not just the name: a key is picked for a
/// bot on one tab and its consequences land on another, and a row that
/// said only "used somewhere" would leave an operator opening files to find
/// out where.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Reference {
    pub(crate) name: String,
    /// What it is for, in words: "the current signing key", "sales's
    /// provider key".
    pub(crate) used_for: String,
    /// The dotted path that names it, e.g. `llm.api_key_env`.
    pub(crate) path: String,
}

/// One variable, as the page is allowed to see it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct SecretStatus {
    pub(crate) name: String,
    /// What the config uses it for, in words.
    pub(crate) used_for: Vec<String>,
    /// Every place that names it, so a row can be read without opening a
    /// file.
    pub(crate) referenced_by: Vec<Reference>,
    pub(crate) set: bool,
    /// Where the value came from. Never *what* it is.
    pub(crate) source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Source {
    /// Exported into the process before it started. The page cannot change
    /// it, and says so rather than writing a file that would be ignored.
    Environment,
    /// This file. The page owns it.
    File,
    None,
}

/// Reads the file into name → value. Not public, and deliberately never
/// returned to a caller that renders: [`status`] is the shape the page sees.
fn read(path: &Path) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return values;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        // Quotes are stripped, because a value pasted from a shell line
        // often arrives wearing them and a key with a quote in it fails at
        // the provider with a message about authentication.
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        values.insert(name.trim().to_string(), value.to_string());
    }
    values
}

/// Loads the file into the process environment, leaving anything already
/// exported alone. Called once at startup, before any config is read.
///
/// Silent when the file is not there, which is the normal case for a
/// deployment that exports its own variables.
///
/// Returns the names it set: the ones [`current`] reads from the file again.
pub(crate) fn load_into_environment(dir: &Path) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for (name, value) in read(&dir.join(SECRETS_FILE)) {
        if std::env::var_os(&name).is_none() {
            std::env::set_var(&name, value);
            set.insert(name);
        }
    }
    set
}

/// The value of `name` now, for a value read again while the process runs
/// (WhatsApp plan W2). `from_file` is what [`load_into_environment`]
/// returned.
///
/// A name the file gave the process, or one set nowhere, is read from the
/// file as it is now: a changed value is the new one, a removed one is
/// unset. A name exported before the process started keeps its exported
/// value, as at start. Nothing is written into the environment.
pub(crate) fn current(dir: &Path, from_file: &BTreeSet<String>, name: &str) -> Option<String> {
    if is_fixed(from_file, name) {
        return std::env::var(name).ok();
    }
    read(&dir.join(SECRETS_FILE)).remove(name)
}

/// True when `name` was exported before the process started, so a change
/// to it in the file is never read by this process.
pub(crate) fn is_fixed(from_file: &BTreeSet<String>, name: &str) -> bool {
    !from_file.contains(name) && std::env::var_os(name).is_some()
}

/// Sets one variable in the file, and in this process, so a page that just
/// added a provider key does not need a restart to report it as set.
pub(crate) fn set(dir: &Path, name: &str, value: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("a variable needs a name".into());
    }
    // The charset an environment variable may have. Refused rather than
    // written, because a name with an `=` or a newline in it would come back
    // as a different variable, or as two.
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || name.as_bytes()[0].is_ascii_digit()
    {
        return Err(format!(
            "{name:?} is not usable as an environment variable: letters, digits and \
             underscores, and not starting with a digit"
        ));
    }
    if value.contains('\n') {
        return Err("a value cannot contain a newline".into());
    }
    let path = dir.join(SECRETS_FILE);
    let mut values = read(&path);
    values.insert(name.to_string(), value.to_string());
    write(&path, &values)?;
    std::env::set_var(name, value);
    Ok(())
}

/// Removes one variable from the file. It stays in *this* process, which
/// already read it — the page says so rather than pretending otherwise.
pub(crate) fn remove(dir: &Path, name: &str) -> Result<(), String> {
    let path = dir.join(SECRETS_FILE);
    let mut values = read(&path);
    values.remove(name);
    write(&path, &values)
}

fn write(path: &Path, values: &BTreeMap<String, String>) -> Result<(), String> {
    let mut text = String::from(
        "# Values for the variables config.toml names.\n\
         # Written by `ns-app admin`. Keep it out of version control.\n",
    );
    for (name, value) in values {
        // Quoted, so a value with a space in it survives, and because a
        // reader pasting a line into a shell gets what they expect.
        text.push_str(&format!("{name}=\"{value}\"\n"));
    }
    let temporary = path.with_extension("saving");
    std::fs::write(&temporary, &text).map_err(|e| format!("{}: {e}", temporary.display()))?;
    // S5g: replaced in one rename, never removed first, as `document::write` does.
    std::fs::rename(&temporary, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// What the page is told about every variable the config names.
///
/// `wanted` is the list the schema builds by reading the config: a variable
/// nothing names is not shown, because a settings page listing the whole
/// environment is a way to learn what else is on the machine.
pub(crate) fn status(dir: &Path, wanted: &[Reference]) -> Vec<SecretStatus> {
    let in_file = read(&dir.join(SECRETS_FILE));
    gather(&in_file, wanted).into_values().collect()
}

/// The vault: everything [`status`] shows, plus every variable the file
/// holds that nothing names yet.
///
/// An unreferenced entry is listed rather than hidden because minting a key
/// before the bot that will use it is the normal order of work, and a
/// key that vanished after being saved would read as a save that failed.
///
/// Only the *file* is enumerated, never the environment. A page that listed
/// every variable on the machine would be a way to learn what else runs on
/// it, which is the same reason [`status`] shows only what the config names.
pub(crate) fn vault(dir: &Path, wanted: &[Reference]) -> Vec<SecretStatus> {
    let in_file = read(&dir.join(SECRETS_FILE));
    let mut by_name = gather(&in_file, wanted);
    for name in in_file.keys() {
        by_name
            .entry(name.clone())
            .or_insert_with(|| blank(&in_file, name));
    }
    by_name.into_values().collect()
}

fn gather(
    in_file: &BTreeMap<String, String>,
    wanted: &[Reference],
) -> BTreeMap<String, SecretStatus> {
    let mut by_name: BTreeMap<String, SecretStatus> = BTreeMap::new();
    for reference in wanted {
        let entry = by_name
            .entry(reference.name.clone())
            .or_insert_with(|| blank(in_file, &reference.name));
        if !entry.used_for.contains(&reference.used_for) {
            entry.used_for.push(reference.used_for.clone());
        }
        if !entry.referenced_by.contains(reference) {
            entry.referenced_by.push(reference.clone());
        }
    }
    by_name
}

/// A variable nothing has claimed yet: known to exist, and nothing more.
fn blank(in_file: &BTreeMap<String, String>, name: &str) -> SecretStatus {
    let exported = std::env::var_os(name).is_some();
    let from_file = in_file.contains_key(name);
    SecretStatus {
        name: name.to_string(),
        used_for: Vec::new(),
        referenced_by: Vec::new(),
        set: exported || from_file,
        // Exported wins, and is reported as such, because that is the value
        // in force and the page cannot change it.
        source: match (exported, from_file) {
            (true, _) => Source::Environment,
            (false, true) => Source::File,
            (false, false) => Source::None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(pairs: &[(&str, &str)]) -> Vec<Reference> {
        pairs
            .iter()
            .map(|(name, used_for)| Reference {
                name: (*name).to_string(),
                used_for: (*used_for).to_string(),
                path: "llm.api_key_env".to_string(),
            })
            .collect()
    }

    #[test]
    fn a_value_set_here_comes_back_as_set_and_never_as_itself() {
        let dir = tempfile::tempdir().expect("tempdir");
        set(dir.path(), "NS_TEST_ADMIN_KEY_A", "sk-the-actual-secret").expect("sets");

        let shown = status(
            dir.path(),
            &wanted(&[("NS_TEST_ADMIN_KEY_A", "the emitter's key")]),
        );
        assert_eq!(shown.len(), 1);
        assert!(shown[0].set);
        assert_eq!(shown[0].used_for, vec!["the emitter's key"]);
        // The whole point: what the page receives can be rendered anywhere
        // without leaking anything.
        let json = serde_json::to_string(&shown).expect("serializes");
        assert!(
            !json.contains("sk-the-actual-secret"),
            "a secret reached the page: {json}"
        );
        std::env::remove_var("NS_TEST_ADMIN_KEY_A");
    }

    #[test]
    fn a_variable_nothing_names_is_not_listed() {
        let dir = tempfile::tempdir().expect("tempdir");
        set(dir.path(), "NS_TEST_ADMIN_UNRELATED", "value").expect("sets");
        // A page that listed the whole environment would be a way to read
        // what else is on the machine.
        let shown = status(
            dir.path(),
            &wanted(&[("NS_TEST_ADMIN_ABSENT", "something")]),
        );
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].name, "NS_TEST_ADMIN_ABSENT");
        assert!(!shown[0].set);
        assert_eq!(shown[0].source, Source::None);
        std::env::remove_var("NS_TEST_ADMIN_UNRELATED");
    }

    #[test]
    fn what_was_exported_wins_over_the_file_and_is_reported_as_exported() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join(SECRETS_FILE),
            "NS_TEST_ADMIN_KEY_B=\"from-the-file\"\n",
        )
        .expect("the file");
        std::env::set_var("NS_TEST_ADMIN_KEY_B", "from-the-environment");

        load_into_environment(dir.path());
        assert_eq!(
            std::env::var("NS_TEST_ADMIN_KEY_B").as_deref(),
            Ok("from-the-environment"),
            "an exported value is not quietly replaced by a file"
        );
        let shown = status(dir.path(), &wanted(&[("NS_TEST_ADMIN_KEY_B", "a key")]));
        assert_eq!(shown[0].source, Source::Environment);
        std::env::remove_var("NS_TEST_ADMIN_KEY_B");
    }

    #[test]
    fn the_file_fills_in_what_was_not_exported() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::env::remove_var("NS_TEST_ADMIN_KEY_C");
        std::fs::write(
            dir.path().join(SECRETS_FILE),
            "# a comment\n\nNS_TEST_ADMIN_KEY_C = \"from-the-file\"\n",
        )
        .expect("the file");
        load_into_environment(dir.path());
        assert_eq!(
            std::env::var("NS_TEST_ADMIN_KEY_C").as_deref(),
            Ok("from-the-file"),
            "comments, blank lines and spacing are skipped"
        );
        std::env::remove_var("NS_TEST_ADMIN_KEY_C");
    }

    #[test]
    fn a_name_that_is_not_a_variable_is_refused_rather_than_written() {
        let dir = tempfile::tempdir().expect("tempdir");
        for bad in [
            "",
            "has space",
            "HAS=EQUALS",
            "1LEADING_DIGIT",
            "has\nnewline",
        ] {
            assert!(set(dir.path(), bad, "v").is_err(), "{bad:?} was accepted");
        }
        assert!(
            set(dir.path(), "NS_TEST_ADMIN_KEY_D", "line\nbreak").is_err(),
            "a value with a newline would come back as two variables"
        );
        std::env::remove_var("NS_TEST_ADMIN_KEY_D");
    }

    #[test]
    fn removing_one_leaves_the_others_alone() {
        let dir = tempfile::tempdir().expect("tempdir");
        set(dir.path(), "NS_TEST_ADMIN_KEY_E", "one").expect("sets");
        set(dir.path(), "NS_TEST_ADMIN_KEY_F", "two").expect("sets");
        remove(dir.path(), "NS_TEST_ADMIN_KEY_E").expect("removes");

        let text = std::fs::read_to_string(dir.path().join(SECRETS_FILE)).expect("reads");
        assert!(!text.contains("NS_TEST_ADMIN_KEY_E"), "{text}");
        assert!(text.contains("NS_TEST_ADMIN_KEY_F"), "{text}");
        std::env::remove_var("NS_TEST_ADMIN_KEY_E");
        std::env::remove_var("NS_TEST_ADMIN_KEY_F");
    }

    /// A key minted before the bot that will use it exists is the
    /// normal order of work. The vault says so; `status` still does not,
    /// because the form only draws what the config names.
    #[test]
    fn a_key_nothing_references_yet_is_in_the_vault_and_says_it_is_unused() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join(SECRETS_FILE),
            "NS_TEST_ADMIN_SPARE=\"minted-early\"\n",
        )
        .expect("the file");
        std::env::remove_var("NS_TEST_ADMIN_SPARE");

        let entries = vault(dir.path(), &[]);
        let spare = entries
            .iter()
            .find(|e| e.name == "NS_TEST_ADMIN_SPARE")
            .expect("the unreferenced entry is listed");
        assert!(spare.set);
        assert_eq!(spare.source, Source::File);
        assert!(spare.referenced_by.is_empty(), "nothing names it yet");
        assert!(status(dir.path(), &[]).is_empty(), "the form draws nothing");

        let json = serde_json::to_string(&entries).expect("serializes");
        assert!(!json.contains("minted-early"), "a value reached the page");
    }

    /// WhatsApp plan W2. A name `.env` gave the process is read from the file again, so a
    /// changed value takes effect without a restart; so is a name set nowhere at start.
    #[test]
    fn a_value_from_the_env_file_is_read_again_after_it_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (name, later) = ("NS_TEST_W2_RELOADED", "NS_TEST_W2_ADDED_LATER");
        std::env::remove_var(name);
        std::env::remove_var(later);
        std::fs::write(dir.path().join(SECRETS_FILE), format!("{name}=\"one\"\n")).expect("file");
        let from_file = load_into_environment(dir.path());
        assert!(from_file.contains(name), "{from_file:?}");
        assert_eq!(
            current(dir.path(), &from_file, name).as_deref(),
            Some("one")
        );
        assert_eq!(current(dir.path(), &from_file, later), None);

        // Written by hand, not with `set`, which would also put the value in this process.
        std::fs::write(
            dir.path().join(SECRETS_FILE),
            format!("{name}=\"two\"\n{later}=\"new\"\n"),
        )
        .expect("file");
        assert_eq!(
            current(dir.path(), &from_file, name).as_deref(),
            Some("two")
        );
        assert_eq!(
            current(dir.path(), &from_file, later).as_deref(),
            Some("new"),
            "a name set nowhere at start is read from the file too"
        );
        assert!(!is_fixed(&from_file, name));
        std::env::remove_var(name);
    }

    /// WhatsApp plan W2. An exported value is fixed for the life of the process: the file
    /// does not override it at start, nor later.
    #[test]
    fn an_exported_value_beats_the_env_file_on_a_reload_too() {
        let dir = tempfile::tempdir().expect("tempdir");
        let name = "NS_TEST_W2_EXPORTED";
        std::env::set_var(name, "exported");
        std::fs::write(dir.path().join(SECRETS_FILE), format!("{name}=\"file\"\n")).expect("file");
        let from_file = load_into_environment(dir.path());
        assert!(!from_file.contains(name), "{from_file:?}");
        assert!(is_fixed(&from_file, name));
        std::fs::write(
            dir.path().join(SECRETS_FILE),
            format!("{name}=\"changed\"\n"),
        )
        .expect("file");
        assert_eq!(
            current(dir.path(), &from_file, name).as_deref(),
            Some("exported")
        );
        std::env::remove_var(name);
    }

    /// WhatsApp plan W2. A name taken out of `.env` reads as unset, although the process
    /// still holds the value it was given at start.
    #[test]
    fn a_removed_value_reads_as_unset() {
        let dir = tempfile::tempdir().expect("tempdir");
        let name = "NS_TEST_W2_REMOVED";
        std::env::remove_var(name);
        std::fs::write(dir.path().join(SECRETS_FILE), format!("{name}=\"here\"\n")).expect("file");
        let from_file = load_into_environment(dir.path());
        assert_eq!(
            current(dir.path(), &from_file, name).as_deref(),
            Some("here")
        );
        remove(dir.path(), name).expect("removes");
        assert_eq!(
            std::env::var(name).as_deref(),
            Ok("here"),
            "the process keeps it"
        );
        assert_eq!(current(dir.path(), &from_file, name), None);
        std::env::remove_var(name);
    }

    /// S5g: a key's save replaces `.env` by a rename over the old file, as `document::write`
    /// replaces config.toml, and one that fails before its temporary is written leaves the old
    /// file as it was. (Not proven here: that the old file is never removed before the rename;
    /// that rests on `write` and the comment at its rename.)
    /// S5 review 2: renamed from `a_key_write_never_leaves_the_env_file_missing`, which it cannot
    /// catch.
    #[test]
    fn a_key_write_replaces_env_and_an_early_failure_keeps_the_old_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        set(dir.path(), "S5G_WRITE_TEST_KEY", "first").expect("the first write");
        set(dir.path(), "S5G_WRITE_TEST_KEY", "second").expect("a write over an existing file");
        let path = dir.path().join(SECRETS_FILE);
        let last = std::fs::read_to_string(&path).expect("reads");
        assert!(last.contains("second"), "{last}");
        // A save that cannot write its temporary stops before the old file is touched.
        std::fs::create_dir(path.with_extension("saving")).expect("in the way");
        assert!(set(dir.path(), "S5G_WRITE_TEST_KEY", "third").is_err());
        let kept = std::fs::read_to_string(&path).expect("still there");
        assert!(kept.contains("second"), "{kept}");
    }
}
