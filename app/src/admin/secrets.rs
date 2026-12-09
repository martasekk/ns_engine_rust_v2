//! The values the config only ever names, in the process environment.
//!
//! The `.env` file's format and the shapes the page is shown are in
//! `nssettings::secrets` (one-process plan, A3). This is what loads the file
//! into the environment and reads it again. Setting, removing and reporting
//! values is the page's, in `nsadmin::secrets` (C1); `ns-admin` does not read
//! the environment, so its reports take [`crate::env::is_set`].
//!
//! **The process environment wins.** A variable already exported is left
//! alone: an operator who ran `export NS_SIGNING_KEY_ACME=…` has said what
//! they meant, and a file quietly overriding that would make the two
//! disagree with no way to see which was in force.

use std::collections::BTreeSet;
use std::path::Path;

pub(crate) use nssettings::secrets::{read, try_read, SECRETS_FILE};
// The page's half, under the paths this file's tests call it by.
#[cfg(test)]
use nsadmin::secrets::{remove, set};
#[cfg(test)]
use nssettings::secrets::{Reference, SecretStatus, Source};

/// Loads the file into the process environment, leaving anything already
/// exported alone. Called once at startup, before any config is read.
///
/// Silent when the file is not there, which is the normal case for a
/// deployment that exports its own variables. A file that is there and cannot
/// be read is said on stderr and loads nothing (review M1); the start goes on,
/// and nothing writes over the file it could not read.
///
/// Returns the names it set: the ones [`current`] reads from the file again.
pub(crate) fn load_into_environment(dir: &Path) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let Some(values) = readable(dir) else {
        return set;
    };
    for (name, value) in values {
        if !crate::env::is_set(&name) {
            std::env::set_var(&name, value);
            set.insert(name);
        }
    }
    set
}

/// Loads the file into the process environment again, for a start that follows a save that
/// fixed the files while serve's page served alone (one-process plan C2b): no bot runs yet, so
/// the values the start takes are the file's as it is now. A name the file gave the process
/// takes its new value, or leaves the environment when it left the file; a name nobody set is
/// set; a name exported before the process started is left alone. `from_file` is what
/// [`load_into_environment`] returned, and is kept up to date. A file that cannot be read is
/// said on stderr and the environment is left as it was (review M1).
pub(crate) fn reload_into_environment(dir: &Path, from_file: &mut BTreeSet<String>) {
    let Some(values) = readable(dir) else {
        return;
    };
    from_file.retain(|name| {
        let kept = values.contains_key(name);
        if !kept {
            std::env::remove_var(name);
        }
        kept
    });
    for (name, value) in values {
        if from_file.contains(&name) || !crate::env::is_set(&name) {
            std::env::set_var(&name, value);
            from_file.insert(name);
        }
    }
}

/// The file's values, or `None` after saying on stderr that the file is there and could not be
/// read (review M1).
fn readable(dir: &Path) -> Option<std::collections::BTreeMap<String, String>> {
    let path = dir.join(SECRETS_FILE);
    match try_read(&path) {
        Ok(values) => Some(values),
        Err(e) => {
            eprintln!(
                "ns-app: {} cannot be read ({e}): no value was loaded from it, and it is left \
                 as it is; save it as UTF-8, or fix its permissions",
                path.display()
            );
            None
        }
    }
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
        return crate::env_value(name);
    }
    read(&dir.join(SECRETS_FILE)).remove(name)
}

/// True when `name` was exported before the process started, so a change
/// to it in the file is never read by this process.
pub(crate) fn is_fixed(from_file: &BTreeSet<String>, name: &str) -> bool {
    !from_file.contains(name) && crate::env::is_set(name)
}

/// What the page is told about every variable the config names, with this
/// process's environment as the presence check (`nsadmin::secrets::status`).
#[cfg(test)]
fn status(dir: &Path, wanted: &[Reference]) -> Vec<SecretStatus> {
    nsadmin::secrets::status(dir, wanted, &crate::env::is_set)
}

/// The vault, with this process's environment as the presence check
/// (`nsadmin::secrets::vault`).
#[cfg(test)]
fn vault(dir: &Path, wanted: &[Reference]) -> Vec<SecretStatus> {
    nsadmin::secrets::vault(dir, wanted, &crate::env::is_set)
}

// Tests read the environment directly; clippy has no in-tests switch for disallowed_methods.
#[cfg(test)]
#[allow(clippy::disallowed_methods)]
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

    /// Review M1 (fix review 4): a `.env` that cannot be read at a reload (here not UTF-8, as
    /// PowerShell 5.1's `Set-Content` writes it) leaves the environment and `from_file` as they
    /// were: it does not read as an empty file that every loaded name has left.
    #[test]
    fn a_reload_of_an_unreadable_env_file_keeps_what_was_loaded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let name = "NS_TEST_G2_RELOAD_UNREADABLE";
        std::env::remove_var(name);
        std::fs::write(dir.path().join(SECRETS_FILE), format!("{name}=\"kept\"\n")).expect("file");
        let mut from_file = load_into_environment(dir.path());
        assert!(from_file.contains(name), "{from_file:?}");
        let before = from_file.clone();
        // "café" in Windows-1252: 0xE9 alone is not UTF-8.
        std::fs::write(dir.path().join(SECRETS_FILE), b"NS_OTHER=\"caf\xE9\"\n").expect("file");
        reload_into_environment(dir.path(), &mut from_file);
        assert_eq!(std::env::var(name).as_deref(), Ok("kept"));
        assert_eq!(from_file, before);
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
