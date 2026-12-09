//! The values the config only ever names: the `.env` file's format, and
//! the shapes the page is shown.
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
//! Reading and writing the process environment stays in `ns-app`'s
//! `admin::secrets` (one-process plan, 3a, A3).

use std::collections::BTreeMap;
use std::path::Path;

/// The file, beside `config.toml`. Named like the convention it is, so that
/// the first thing anybody does with it — add it to `.gitignore` — is the
/// thing they already know to do.
pub const SECRETS_FILE: &str = ".env";

/// The path of a reference the admin makes itself, for a variable its own test chat reads (U-D4).
/// Listed on the Keys tab, but no owner of the key: it makes nothing shared, and it does not stop a
/// bot from removing a key it names.
pub const TEST_CHAT_PATH: &str = "the test chat (a fixed name, not a setting)";

/// One place in the configuration that names a variable.
///
/// The page needs the place and not just the name: a key is picked for a
/// bot on one tab and its consequences land on another, and a row that
/// said only "used somewhere" would leave an operator opening files to find
/// out where.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Reference {
    pub name: String,
    /// What it is for, in words: "the current signing key", "sales's
    /// provider key".
    pub used_for: String,
    /// The dotted path that names it, e.g. `llm.api_key_env`.
    pub path: String,
}

/// One variable, as the page is allowed to see it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SecretStatus {
    pub name: String,
    /// What the config uses it for, in words.
    pub used_for: Vec<String>,
    /// Every place that names it, so a row can be read without opening a
    /// file.
    pub referenced_by: Vec<Reference>,
    pub set: bool,
    /// Where the value came from. Never *what* it is.
    pub source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Exported into the process before it started. The page cannot change
    /// it, and says so rather than writing a file that would be ignored.
    Environment,
    /// This file. The page owns it.
    File,
    None,
}

/// Reads the file into name → value. Deliberately never returned to a
/// caller that renders: `status`, in `ns-app`, is the shape the page sees.
///
/// A file that cannot be read reads as empty: for a caller that only looks.
/// A caller that writes the file back reads it with [`try_read`].
pub fn read(path: &Path) -> BTreeMap<String, String> {
    try_read(path).unwrap_or_default()
}

/// [`read`], for a caller that writes the file back or must say it could not
/// read it (review M1): a file that is not there reads as empty; one that is
/// there and cannot be read (not UTF-8, no permission) is the error, so
/// nothing writes over a file it could not read.
pub fn try_read(path: &Path) -> std::io::Result<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(values),
        Err(e) => return Err(e),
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
    Ok(values)
}

pub fn write(path: &Path, values: &BTreeMap<String, String>) -> Result<(), String> {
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
