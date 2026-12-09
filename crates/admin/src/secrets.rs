//! The values the config only ever names, as the settings page sets, removes and reports them.
//!
//! The `.env` file's format and the shapes the page is shown are in `nssettings::secrets`
//! (one-process plan, A3). What loads the file into the environment and reads it again while
//! serve runs stays in `ns-app` (`app/src/admin/secrets.rs`): this crate does not read the
//! process environment, so the two reports that ask whether a variable is exported take the
//! binary's answer as `is_set` (C1).
//!
//! **The process environment wins.** A variable already exported is left
//! alone: an operator who ran `export NS_SIGNING_KEY_ACME=…` has said what
//! they meant, and a file quietly overriding that would make the two
//! disagree with no way to see which was in force.

use std::collections::BTreeMap;
use std::path::Path;

pub(crate) use nssettings::secrets::{
    read, try_read, write, Reference, SecretStatus, Source, SECRETS_FILE,
};

/// Sets one variable in the file, and in this process, so a page that just
/// added a provider key does not need a restart to report it as set
/// ([`crate::SecretsMode::FileAndProcess`], the standalone page).
// shortcut: String errors as in `app/src/admin` before the move (the page sends them on as text);
// typed with the rest of the page's errors.
pub fn set(dir: &Path, name: &str, value: &str) -> Result<(), String> {
    set_in_file(dir, name, value)?;
    std::env::set_var(name.trim(), value);
    Ok(())
}

/// Sets one variable in the file only ([`crate::SecretsMode::FileOnly`], the page under serve,
/// review S1): the process reads it from the file as it is now, so a later edit of the file by
/// hand is what it reads, and the variable never counts as exported.
// shortcut: String errors, as `set`.
pub fn set_in_file(dir: &Path, name: &str, value: &str) -> Result<(), String> {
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
    let mut values = read_to_write(&path)?;
    values.insert(name.to_string(), value.to_string());
    write(&path, &values)
}

/// Removes one variable from the file. It stays in *this* process, which
/// already read it — the page says so rather than pretending otherwise.
// shortcut: String errors, as `set`.
pub fn remove(dir: &Path, name: &str) -> Result<(), String> {
    let path = dir.join(SECRETS_FILE);
    let mut values = read_to_write(&path)?;
    values.remove(name);
    write(&path, &values)
}

/// The file's values for a change that writes them back: a file that is there and cannot be
/// read is refused, naming it, and left as it is (review M1).
fn read_to_write(path: &Path) -> Result<BTreeMap<String, String>, String> {
    try_read(path).map_err(|e| {
        format!(
            "{} cannot be read ({e}), so it was left as it is: save it as UTF-8, or fix its \
             permissions",
            path.display()
        )
    })
}

/// What the page is told about every variable the config names.
///
/// `wanted` is the list the schema builds by reading the config: a variable
/// nothing names is not shown, because a settings page listing the whole
/// environment is a way to learn what else is on the machine. `is_set` says
/// whether a name is in the process environment.
pub fn status(
    dir: &Path,
    wanted: &[Reference],
    is_set: &dyn Fn(&str) -> bool,
) -> Vec<SecretStatus> {
    let in_file = read(&dir.join(SECRETS_FILE));
    gather(&in_file, wanted, is_set).into_values().collect()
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
pub fn vault(dir: &Path, wanted: &[Reference], is_set: &dyn Fn(&str) -> bool) -> Vec<SecretStatus> {
    let in_file = read(&dir.join(SECRETS_FILE));
    let mut by_name = gather(&in_file, wanted, is_set);
    for name in in_file.keys() {
        by_name
            .entry(name.clone())
            .or_insert_with(|| blank(&in_file, name, is_set));
    }
    by_name.into_values().collect()
}

fn gather(
    in_file: &BTreeMap<String, String>,
    wanted: &[Reference],
    is_set: &dyn Fn(&str) -> bool,
) -> BTreeMap<String, SecretStatus> {
    let mut by_name: BTreeMap<String, SecretStatus> = BTreeMap::new();
    for reference in wanted {
        let entry = by_name
            .entry(reference.name.clone())
            .or_insert_with(|| blank(in_file, &reference.name, is_set));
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
fn blank(
    in_file: &BTreeMap<String, String>,
    name: &str,
    is_set: &dyn Fn(&str) -> bool,
) -> SecretStatus {
    let exported = is_set(name);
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

    /// A `.env` holding a key that is not UTF-8 (Windows PowerShell 5.1's `Set-Content`).
    const NOT_UTF8: &[u8] = b"OTHER_KEY=\"caf\xe9\"\n";

    fn unreadable_env() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(SECRETS_FILE);
        std::fs::write(&path, NOT_UTF8).expect("file");
        (dir, path)
    }

    /// Review M1: a set over a `.env` that cannot be read is refused, naming the file, and the
    /// file is left byte for byte as it was.
    #[test]
    fn set_in_file_over_an_unreadable_env_file_is_refused_and_leaves_it_unchanged() {
        let (dir, path) = unreadable_env();
        let refused = set_in_file(dir.path(), "NEW_KEY", "value");
        assert!(
            matches!(&refused, Err(e) if e.contains(&path.display().to_string())),
            "{refused:?}"
        );
        assert_eq!(std::fs::read(&path).expect("still there"), NOT_UTF8);
    }

    /// Review M1: a remove from a `.env` that cannot be read is refused, naming the file, and
    /// the file is left byte for byte as it was.
    #[test]
    fn remove_from_an_unreadable_env_file_is_refused_and_leaves_it_unchanged() {
        let (dir, path) = unreadable_env();
        let refused = remove(dir.path(), "OTHER_KEY");
        assert!(
            matches!(&refused, Err(e) if e.contains(&path.display().to_string())),
            "{refused:?}"
        );
        assert_eq!(std::fs::read(&path).expect("still there"), NOT_UTF8);
    }
}
