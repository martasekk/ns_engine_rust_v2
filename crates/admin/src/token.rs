//! The page's token (one-process plan C3, 3e; Q3, Q16; review S9).
//!
//! The page outlives one run, so its token does too: it is kept in `.env` as
//! [`ADMIN_TOKEN_VAR`], minted the first time a page or `ns-app admin-link` needs it, and read
//! again at every start after. One token serves `ns-app serve`'s page and the standalone
//! `ns-app admin`, so a bookmark survives a restart and works for either. Removing the variable
//! and restarting rotates it. A value exported into the process before it started wins over the
//! file, as for every other variable; the binary says what that value is, since this crate does
//! not read the environment.
//!
//! A minted token is 32 bytes of the operating system's random source (`getrandom`), hex. A
//! failure to read that source is an error: it never falls back to anything weaker, because a
//! kept credential is only as good as the source it came from.

use std::path::Path;

#[cfg(test)]
use crate::secrets::read;
use crate::secrets::{try_read, write, SECRETS_FILE};

/// The variable in `.env` that holds the settings page's token.
pub const ADMIN_TOKEN_VAR: &str = "NS_ADMIN_TOKEN";

/// How many random bytes a minted token carries.
const TOKEN_BYTES: usize = 32;

/// Why the page's token could not be had.
#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    /// The operating system's random source could not be read, so no token was minted.
    #[error(
        "the settings page's token cannot be minted: the operating system's random source \
         failed ({0})"
    )]
    Random(String),
    /// `.env` is there and could not be read (review M1): no token was minted and the file was
    /// not written, since writing it back would lose what it holds.
    #[error(
        "the settings page's token cannot be read: {0}; the file was left as it is (save it as \
         UTF-8, or fix its permissions)"
    )]
    Read(String),
    /// A token was minted and could not be kept in `.env`.
    #[error("the settings page's token cannot be kept in {SECRETS_FILE}: {0}")]
    Write(String),
}

/// The page's token for the folder `root`: `exported` when the binary has one (a non-blank
/// [`ADMIN_TOKEN_VAR`] exported before the process started), else the one `root/.env` keeps,
/// else a new one, minted and written to `.env` (and `.env` kept out of git first).
///
/// Reads and may write a file: call it off the async workers. A caller that also saves through
/// the page holds the page's save lock around it.
pub fn admin_token(root: &Path, exported: Option<&str>) -> Result<String, TokenError> {
    token_from(root, exported, |bytes| {
        getrandom::fill(bytes).map_err(|e| e.to_string())
    })
}

/// The page's link: its address, with the token in the fragment, which a browser never sends
/// with a request, so it reaches no request log. The page reads it there and presents it as a
/// bearer header on each call.
pub fn admin_link(addr: impl std::fmt::Display, token: &str) -> String {
    format!("http://{addr}/#token={token}")
}

/// [`admin_token`] with the random source handed in, so a test can make it fail.
fn token_from(
    root: &Path,
    exported: Option<&str>,
    fill: impl FnOnce(&mut [u8]) -> Result<(), String>,
) -> Result<String, TokenError> {
    if let Some(token) = usable(exported) {
        return Ok(token);
    }
    let path = root.join(SECRETS_FILE);
    let mut values =
        try_read(&path).map_err(|e| TokenError::Read(format!("{}: {e}", path.display())))?;
    if let Some(token) = usable(values.get(ADMIN_TOKEN_VAR).map(String::as_str)) {
        return Ok(token);
    }
    let mut bytes = [0u8; TOKEN_BYTES];
    fill(&mut bytes).map_err(TokenError::Random)?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    crate::keep_secrets_out_of_git(root);
    values.insert(ADMIN_TOKEN_VAR.to_string(), token.clone());
    write(&path, &values).map_err(TokenError::Write)?;
    Ok(token)
}

/// A token as given, trimmed; a blank one counts as none.
fn usable(token: Option<&str>) -> Option<String> {
    token
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3e: the token is kept, so a second start over the same folder has the first one's.
    #[test]
    fn a_minted_token_is_kept_and_read_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = admin_token(dir.path(), None).expect("minted");
        assert_eq!(first.len(), 2 * TOKEN_BYTES, "{first}");
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()), "{first}");
        let kept = read(&dir.path().join(SECRETS_FILE));
        assert_eq!(kept.get(ADMIN_TOKEN_VAR), Some(&first));
        assert_eq!(admin_token(dir.path(), None).expect("read again"), first);
    }

    /// 3e: an exported token wins over the file's, and the file is left as it was.
    #[test]
    fn an_exported_token_wins_over_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let kept = admin_token(dir.path(), None).expect("minted");
        let given = admin_token(dir.path(), Some("the-exported-one")).expect("exported");
        assert_eq!(given, "the-exported-one");
        assert_eq!(admin_token(dir.path(), None).expect("the file's"), kept);
    }

    /// An exported token is used without writing a file at all.
    #[test]
    fn an_exported_token_writes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        admin_token(dir.path(), Some("the-exported-one")).expect("exported");
        assert!(!dir.path().join(SECRETS_FILE).exists());
    }

    /// S9, Q16: a random source that fails is an error, and nothing is written.
    #[test]
    fn a_random_source_that_fails_is_an_error_and_writes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let failed = token_from(dir.path(), None, |_| Err("no entropy".to_string()));
        assert!(
            matches!(&failed, Err(TokenError::Random(e)) if e == "no entropy"),
            "{failed:?}"
        );
        assert!(!dir.path().join(SECRETS_FILE).exists());
    }

    /// The other values in `.env` stay as they were when the token is added.
    #[test]
    fn minting_keeps_the_other_values_in_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join(SECRETS_FILE), "OTHER_KEY=\"kept\"\n").expect("file");
        admin_token(dir.path(), None).expect("minted");
        let values = read(&dir.path().join(SECRETS_FILE));
        assert_eq!(values.get("OTHER_KEY").map(String::as_str), Some("kept"));
        assert!(values.contains_key(ADMIN_TOKEN_VAR));
    }

    /// Review M1: a `.env` that is there and cannot be read (here not UTF-8, as Windows
    /// PowerShell 5.1's `Set-Content` writes it) refuses the mint, naming the file, and is left
    /// byte for byte as it was.
    #[test]
    fn an_unreadable_env_file_refuses_the_mint_and_is_left_unchanged() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(SECRETS_FILE);
        let bytes: &[u8] = b"OTHER_KEY=\"caf\xe9\"\n";
        std::fs::write(&path, bytes).expect("file");
        let refused = admin_token(dir.path(), None);
        assert!(
            matches!(&refused, Err(TokenError::Read(e)) if e.contains(&path.display().to_string())),
            "{refused:?}"
        );
        assert_eq!(std::fs::read(&path).expect("still there"), bytes);
    }

    /// Review M1: with no `.env` at all the token is minted and the file written, as before.
    #[test]
    fn a_missing_env_file_is_written_with_the_minted_token() {
        let dir = tempfile::tempdir().expect("tempdir");
        let token = admin_token(dir.path(), None).expect("minted");
        let values = read(&dir.path().join(SECRETS_FILE));
        assert_eq!(values.get(ADMIN_TOKEN_VAR), Some(&token));
    }
}
