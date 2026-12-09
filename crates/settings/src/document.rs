//! Changing one value in a TOML file without rewriting the file.
//!
//! The config is not a serialization of a struct — it is a document someone
//! wrote, with the reasons for each choice in the comments beside it, and
//! `config.example.toml` is mostly comment by volume. Round-tripping it
//! through `toml::to_string` would give back something semantically equal
//! and throw all of that away, which is why this uses `toml_edit`: it
//! parses to a document that remembers its own formatting, and setting one
//! key touches one key.
//!
//! **Nothing is written that would not load.** Every save parses the edited
//! document, folds it through `AppConfig` exactly as startup does, and
//! writes only if that succeeded — so the failure mode of this UI is a
//! refusal on screen rather than a process that will not start next time.
//! Then it writes through a temporary file and renames, because a crash
//! halfway through writing a config is the one way a settings page can cost
//! somebody their engine.

use std::path::Path;

use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, Value};

/// A value as it arrives from the page: JSON, because that is what a form
/// sends, and the schema says which of these each field may be.
#[derive(Debug, Clone, PartialEq)]
pub enum Setting {
    Text(String),
    Number(i64),
    Flag(bool),
    List(Vec<String>),
    /// The field was cleared. The key is removed rather than set empty, so
    /// the config falls back to its default instead of carrying `""` — and
    /// an empty `listen` is not the same thing as no `listen` at all.
    Unset,
}

#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("{path}: {detail}")]
    Malformed { path: String, detail: String },
    #[error("{0} is not a key this page may set")]
    UnknownField(String),
    #[error("the result would not load: {0}")]
    WouldNotLoad(String),
    #[error("{path}: {detail}")]
    Io { path: String, detail: String },
    /// S5l: no `[[bots]]` entry has this id.
    #[error("config.toml has no [[bots]] entry with id {0:?}")]
    UnknownBot(String),
    /// S5l: `bots = [{ .. }]` written inline. Editing it would mean rewriting the whole line, and
    /// with it whatever the person who wrote it arranged; they are asked to write tables instead.
    #[error(
        "config.toml writes its bots inline (bots = [...]); write each as a [[bots]] table to \
         edit them here"
    )]
    InlineBots,
}

/// Reads a TOML file into an editable document. A file that is not there is
/// an empty document: a config.toml that has never been written is
/// configured entirely by its defaults, and saving one field is how the
/// file comes to exist.
pub fn read(path: &Path) -> Result<DocumentMut, EditError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(EditError::Io {
                path: path.display().to_string(),
                detail: e.to_string(),
            })
        }
    };
    text.parse::<DocumentMut>()
        .map_err(|e| EditError::Malformed {
            path: path.display().to_string(),
            detail: e.to_string(),
        })
}

/// Sets (or removes) one dotted path, creating the tables on the way down.
///
/// `llm.emitter.model` means `[llm.emitter] model`. Tables this creates are
/// marked implicit, so writing `llm.emitter.model` into a file with no
/// `[llm]` section produces `[llm.emitter]` alone rather than an empty
/// `[llm]` header above it.
pub fn set(doc: &mut DocumentMut, path: &str, value: Setting) -> Result<(), EditError> {
    let mut segments: Vec<&str> = path.split('.').collect();
    let key = segments
        .pop()
        .ok_or_else(|| EditError::UnknownField(path.into()))?;
    if value == Setting::Unset {
        unset(doc.as_table_mut(), &segments, key);
        return Ok(());
    }
    let mut table = doc.as_table_mut();
    for segment in segments {
        let entry = table
            .entry(segment)
            .or_insert_with(|| Item::Table(implicit_table()));
        table = entry.as_table_mut().ok_or_else(|| EditError::Malformed {
            path: path.to_string(),
            detail: format!("{segment} is already a value, not a section"),
        })?;
    }
    match value {
        // Handled above, without creating the tables on the way down.
        Setting::Unset => {}
        other => {
            let mut replacement = into_value(other);
            // The decoration is the whitespace and comments around a value,
            // and it belongs to the value rather than to the key — so
            // assigning a fresh one would drop the `# why` written after it
            // on the same line. Carried across, the line keeps its note and
            // only the value changes.
            if let Some(existing) = table.get_mut(key).and_then(Item::as_value_mut) {
                *replacement.decor_mut() = existing.decor().clone();
            }
            table[key] = Item::Value(replacement);
        }
    }
    Ok(())
}

/// config.toml's `[[bots]]` tables, or `None` when there are none yet. An inline `bots = [..]`
/// is refused rather than rewritten (S5l). An empty one, `bots = []`, is no bots, as the loader
/// reads it (S5 review 2): the first bot added replaces it.
fn bots_mut(doc: &mut DocumentMut) -> Result<Option<&mut ArrayOfTables>, EditError> {
    match doc.get_mut("bots") {
        None => Ok(None),
        Some(item) if item.as_array().is_some_and(toml_edit::Array::is_empty) => Ok(None),
        Some(item) => item
            .as_array_of_tables_mut()
            .map(Some)
            .ok_or(EditError::InlineBots),
    }
}

/// The `[[bots]]` entry with this id, exactly as written.
fn bot_mut<'a>(doc: &'a mut DocumentMut, id: &str) -> Result<&'a mut Table, EditError> {
    bots_mut(doc)?
        .and_then(|bots| {
            bots.iter_mut()
                .find(|t| t.get("id").and_then(Item::as_str) == Some(id))
        })
        .ok_or_else(|| EditError::UnknownBot(id.to_string()))
}

/// Sets (or removes) one key of one `[[bots]]` entry (S5l). Only that key of that entry
/// changes: the other bots, the other keys and every comment stay as written.
pub fn set_bot(
    doc: &mut DocumentMut,
    id: &str,
    key: &str,
    value: Setting,
) -> Result<(), EditError> {
    let table = bot_mut(doc, id)?;
    match value {
        Setting::Unset => {
            table.remove(key);
        }
        other => {
            let mut replacement = into_value(other);
            if let Some(existing) = table.get_mut(key).and_then(Item::as_value_mut) {
                *replacement.decor_mut() = existing.decor().clone();
            }
            table[key] = Item::Value(replacement);
        }
    }
    Ok(())
}

/// Sets (or removes) one dotted path inside one `[[bots]]` entry (page plan 3f): a bot's own value
/// of a Shared setting, written as a dotted key of the entry (`memory.window_turns = 10`). A path
/// of one segment is [`set_bot`]. Tables the entry already writes for the path (`[bots.llm]`,
/// `llm = { .. }`, dotted keys) are written into; the ones this creates are dotted keys. A removal
/// takes the tables it empties with it, so a reset leaves the entry as it was before. Only that
/// key of that entry changes; the other bots, the other keys and every comment stay as written.
pub fn set_bot_path(
    doc: &mut DocumentMut,
    id: &str,
    path: &str,
    value: Setting,
) -> Result<(), EditError> {
    let mut segments: Vec<&str> = path.split('.').collect();
    let key = segments
        .pop()
        .ok_or_else(|| EditError::UnknownField(path.into()))?;
    if segments.is_empty() {
        return set_bot(doc, id, key, value);
    }
    let entry = bot_mut(doc, id)?;
    if value == Setting::Unset {
        unset(entry, &segments, key);
        return Ok(());
    }
    let mut table: &mut dyn toml_edit::TableLike = entry;
    for segment in segments {
        if table.get(segment).is_none() {
            let mut dotted = Table::new();
            dotted.set_dotted(true);
            table.insert(segment, Item::Table(dotted));
        }
        table = table
            .get_mut(segment)
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| EditError::Malformed {
                path: path.to_string(),
                detail: format!("{segment} is already a value, not a section"),
            })?;
    }
    let mut replacement = into_value(value);
    if let Some(existing) = table.get_mut(key).and_then(Item::as_value_mut) {
        *replacement.decor_mut() = existing.decor().clone();
    }
    table.insert(key, Item::Value(replacement));
    Ok(())
}

/// Appends a `[[bots]]` entry holding only its id (S5l). The id is checked by the caller.
pub fn add_bot(doc: &mut DocumentMut, id: &str) -> Result<(), EditError> {
    let mut table = Table::new();
    table["id"] = Item::Value(Value::from(id));
    match bots_mut(doc)? {
        Some(bots) => bots.push(table),
        None => {
            let mut bots = ArrayOfTables::new();
            bots.push(table);
            doc.insert("bots", Item::ArrayOfTables(bots));
        }
    }
    Ok(())
}

/// Removes one `[[bots]]` entry (S5m), and the `bots` key with the last one. The others and every
/// comment stay as written. Returns the entry removed.
pub fn remove_bot(doc: &mut DocumentMut, id: &str) -> Result<Table, EditError> {
    let bots = bots_mut(doc)?.ok_or_else(|| EditError::UnknownBot(id.to_string()))?;
    let at = bots
        .iter()
        .position(|t| t.get("id").and_then(Item::as_str) == Some(id))
        .ok_or_else(|| EditError::UnknownBot(id.to_string()))?;
    let removed = bots
        .get(at)
        .cloned()
        .ok_or_else(|| EditError::UnknownBot(id.to_string()))?;
    bots.remove(at);
    if bots.is_empty() {
        doc.remove("bots");
    }
    Ok(removed)
}

/// The ids of config.toml's `[[bots]]`, in order; none for an inline array.
pub fn bot_ids(doc: &DocumentMut) -> Vec<String> {
    doc.get("bots")
        .and_then(Item::as_array_of_tables)
        .map(|bots| {
            bots.iter()
                .filter_map(|t| t.get("id").and_then(Item::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Removes `key` under the tables `parents` names, creating none. A table this leaves empty goes
/// too, up the path: an emptied `[datastore.live_stock]` header left behind would be a section with
/// none of its required keys, which the loader refuses. Comments written on a removed header go
/// with it. Only a table this call emptied: one that was already empty (a placeholder someone wrote,
/// with its comment) stays. True when `key` was there to remove.
fn unset(table: &mut dyn toml_edit::TableLike, parents: &[&str], key: &str) -> bool {
    match parents.split_first() {
        None => table.remove(key).is_some(),
        Some((head, rest)) => {
            let (removed, emptied) = match table.get_mut(head).and_then(Item::as_table_like_mut) {
                Some(child) => {
                    let removed = unset(child, rest, key);
                    (removed, removed && child.is_empty())
                }
                None => (false, false),
            };
            if emptied {
                table.remove(head);
            }
            removed
        }
    }
}

/// Reads one dotted path back, for the page's own rendering.
pub fn get(doc: &DocumentMut, path: &str) -> Option<Setting> {
    let mut item: &Item = doc.as_item();
    for segment in path.split('.') {
        item = item.as_table_like()?.get(segment)?;
    }
    setting_of(item.as_value()?)
}

/// One key of one `[[bots]]` entry, as written (S5n); nothing when the bot or the key is not
/// there.
pub fn bot_get(doc: &DocumentMut, id: &str, key: &str) -> Option<Setting> {
    let entry = doc
        .get("bots")?
        .as_array_of_tables()?
        .iter()
        .find(|t| t.get("id").and_then(Item::as_str) == Some(id))?;
    setting_of(entry.get(key)?.as_value()?)
}

/// One dotted path inside one `[[bots]]` entry, as written (page plan 3f): the bot's own value of
/// a Shared setting, however the entry writes it (dotted keys, `[bots.llm]`, an inline table);
/// nothing when the bot or the path is not there.
pub fn bot_get_path(doc: &DocumentMut, id: &str, path: &str) -> Option<Setting> {
    let entry = doc
        .get("bots")?
        .as_array_of_tables()?
        .iter()
        .find(|t| t.get("id").and_then(Item::as_str) == Some(id))?;
    let mut segments = path.split('.');
    let mut item = entry.get(segments.next()?)?;
    for segment in segments {
        item = item.as_table_like()?.get(segment)?;
    }
    setting_of(item.as_value()?)
}

fn setting_of(value: &Value) -> Option<Setting> {
    Some(match value {
        Value::String(s) => Setting::Text(s.value().clone()),
        Value::Integer(n) => Setting::Number(*n.value()),
        Value::Boolean(b) => Setting::Flag(*b.value()),
        Value::Array(a) => Setting::List(
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
        ),
        // A float or a datetime is not something this page offers, and
        // showing it as text would invite saving it back as a string.
        _ => return None,
    })
}

fn implicit_table() -> Table {
    let mut table = Table::new();
    table.set_implicit(true);
    table
}

fn into_value(setting: Setting) -> Value {
    match setting {
        Setting::Text(s) => Value::from(s),
        Setting::Number(n) => Value::from(n),
        Setting::Flag(b) => Value::from(b),
        Setting::List(items) => {
            let mut array = Array::new();
            for item in items {
                array.push(item);
            }
            Value::Array(array)
        }
        // Handled by the caller, which removes the key instead.
        Setting::Unset => Value::from(""),
    }
}

/// Writes a document that has already been checked, through a temporary
/// file in the same directory and a rename. The rename is what makes a
/// reader see either the old file or the new one and never half of either.
pub fn write(path: &Path, doc: &DocumentMut) -> Result<(), EditError> {
    let failed = |e: std::io::Error| EditError::Io {
        path: path.display().to_string(),
        detail: e.to_string(),
    };
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    let temporary = path.with_extension("toml.saving");
    std::fs::write(&temporary, doc.to_string()).map_err(failed)?;
    // S5g: the rename replaces the old file in one step, on Windows too (std's rename replaces an
    // existing file there). The old file is never removed first: a process killed between a remove
    // and the rename left no config.toml at all, and `ns-app` reads a missing one as empty.
    std::fs::rename(&temporary, path).map_err(failed)
}

/// The gate every save passes: does this document still load as a config?
///
/// The same parse startup does, so a save that would make `ns-app` refuse to
/// start is refused here instead, while the running process still has the
/// config it started with.
pub fn loads_as_config(doc: &DocumentMut) -> Result<(), EditError> {
    crate::config::AppConfig::parse(&doc.to_string())
        .map(|_| ())
        .map_err(|e| EditError::WouldNotLoad(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMENTED: &str = "\
# The provider this deployment drives. One word swaps the agent.
[llm]
provider = \"ollama\"   # a local server

# Where the socket listens.
[serve]
listen = \"127.0.0.1:7375\"
max_connections = 8
";

    /// The whole reason this module exists rather than a serde round trip.
    #[test]
    fn setting_one_key_keeps_every_comment_and_every_other_key() {
        let mut doc = COMMENTED.parse::<DocumentMut>().expect("parses");
        set(&mut doc, "llm.provider", Setting::Text("openrouter".into())).expect("sets");
        let out = doc.to_string();

        assert!(out.contains("provider = \"openrouter\""));
        assert!(
            out.contains("# The provider this deployment drives. One word swaps the agent."),
            "the comment above it survived:\n{out}"
        );
        assert!(
            out.contains("# a local server"),
            "the comment beside it survived:\n{out}"
        );
        assert!(out.contains("# Where the socket listens."), "{out}");
        assert!(out.contains("max_connections = 8"), "{out}");
    }

    #[test]
    fn a_nested_path_creates_only_the_section_it_needs() {
        let mut doc = "".parse::<DocumentMut>().expect("parses");
        set(
            &mut doc,
            "llm.emitter.model",
            Setting::Text("qwen2.5:3b".into()),
        )
        .expect("sets");
        let out = doc.to_string();
        assert!(out.contains("[llm.emitter]"), "{out}");
        // An empty `[llm]` header above it would be noise in a file people
        // read.
        assert!(!out.contains("[llm]\n"), "{out}");
    }

    /// Clearing a field removes the key, so the config falls back to its
    /// default. Setting it to `""` would mean something different — and for
    /// `listen`, an empty string is "do not open the endpoint" rather than
    /// "use the default".
    #[test]
    fn clearing_a_field_removes_the_key_rather_than_emptying_it() {
        let mut doc = COMMENTED.parse::<DocumentMut>().expect("parses");
        set(&mut doc, "serve.max_connections", Setting::Unset).expect("unsets");
        let out = doc.to_string();
        assert!(!out.contains("max_connections"), "{out}");
        assert!(out.contains("listen = \"127.0.0.1:7375\""), "{out}");
    }

    #[test]
    fn every_kind_survives_being_written_and_read_back() {
        let mut doc = "".parse::<DocumentMut>().expect("parses");
        let cases = [
            ("http.listen", Setting::Text("127.0.0.1:8787".into())),
            ("http.max_connections", Setting::Number(256)),
            ("http.allow_remote", Setting::Flag(false)),
            (
                "http.origins",
                Setting::List(vec!["https://a.test".into(), "https://b.test".into()]),
            ),
        ];
        for (path, value) in &cases {
            set(&mut doc, path, value.clone()).expect("sets");
        }
        let reparsed = doc.to_string().parse::<DocumentMut>().expect("reparses");
        for (path, value) in &cases {
            assert_eq!(get(&reparsed, path).as_ref(), Some(value), "{path}");
        }
        assert_eq!(get(&reparsed, "http.nothing_here"), None);
    }

    /// The gate. A save that would stop the process from starting is
    /// refused while the running one still has a config that works.
    #[test]
    fn a_document_that_would_not_load_is_refused_before_it_is_written() {
        let mut doc = COMMENTED.parse::<DocumentMut>().expect("parses");
        set(
            &mut doc,
            "serve.max_connections",
            Setting::Text("lots".into()),
        )
        .expect("sets");
        let err = loads_as_config(&doc).expect_err("refused");
        assert!(matches!(err, EditError::WouldNotLoad(_)), "{err:?}");

        // And the same document with a number in it passes.
        set(&mut doc, "serve.max_connections", Setting::Number(4)).expect("sets");
        loads_as_config(&doc).expect("loads");
    }

    #[test]
    fn writing_replaces_the_file_and_leaves_no_temporary_behind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, COMMENTED).expect("the file");

        let mut doc = read(&path).expect("reads");
        set(&mut doc, "llm.provider", Setting::Text("groq".into())).expect("sets");
        write(&path, &doc).expect("writes");

        let out = std::fs::read_to_string(&path).expect("reads back");
        assert!(out.contains("provider = \"groq\""), "{out}");
        assert!(out.contains("# a local server"), "{out}");
        assert!(
            !path.with_extension("toml.saving").exists(),
            "the temporary was renamed, not left"
        );
    }

    /// A config.toml that has never been written is configured by its
    /// defaults; saving one field is how the file comes to exist.
    #[test]
    fn a_file_that_does_not_exist_is_an_empty_document_and_saving_creates_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("deploy").join("config.toml");
        let mut doc = read(&path).expect("an absent file is empty, not an error");
        assert_eq!(doc.to_string(), "");
        set(
            &mut doc,
            "store.path",
            Setting::Text("ns-acme.sqlite".into()),
        )
        .expect("sets");
        write(&path, &doc).expect("writes, creating the directory");
        assert!(std::fs::read_to_string(&path)
            .expect("reads back")
            .contains("ns-acme.sqlite"));
    }
    const WITH_DATASTORE: &str = "# The catalogue.
[datastore]
url = \"http://127.0.0.1:7700\"   # the index service
";

    /// UI-4: a path two tables deep is set inside the section, read back, and the comments stay.
    #[test]
    fn a_nested_datastore_path_round_trips_and_keeps_comments() {
        let mut doc = WITH_DATASTORE.parse::<DocumentMut>().expect("parses");
        set(
            &mut doc,
            "datastore.source.url",
            Setting::Text("https://shop.test".into()),
        )
        .expect("sets");
        set(
            &mut doc,
            "datastore.live_stock.kind",
            Setting::Text("prestashop".into()),
        )
        .expect("sets");
        let out = doc.to_string();
        assert!(out.contains("[datastore.source]"), "{out}");
        assert!(out.contains("# The catalogue."), "{out}");
        assert!(out.contains("# the index service"), "{out}");

        let reparsed = out.parse::<DocumentMut>().expect("reparses");
        assert_eq!(
            get(&reparsed, "datastore.source.url"),
            Some(Setting::Text("https://shop.test".into()))
        );
        assert_eq!(
            get(&reparsed, "datastore.url"),
            Some(Setting::Text("http://127.0.0.1:7700".into()))
        );
        let table: toml::Table = toml::from_str(&out).expect("plain toml reads it");
        assert!(table["datastore"]["source"]["url"].is_str(), "{out}");
    }

    /// Clearing the last key of a section removes the section, so a cleared optional table (say
    /// `[datastore.live_stock]`) does not stay behind as an empty header the loader refuses.
    #[test]
    fn clearing_the_last_key_of_a_section_removes_the_section() {
        let mut doc = "[datastore]\nurl = \"http://127.0.0.1:7700\"\n\
                       [datastore.live_stock]\nkind = \"prestashop\"\n"
            .parse::<DocumentMut>()
            .expect("parses");
        set(&mut doc, "datastore.live_stock.kind", Setting::Unset).expect("unsets");
        let out = doc.to_string();
        assert!(!out.contains("live_stock"), "{out}");
        assert!(out.contains("url = "), "{out}");

        set(&mut doc, "datastore.url", Setting::Unset).expect("unsets");
        assert!(!doc.to_string().contains("datastore"), "{doc}");
    }

    /// Clearing a key that is not there creates nothing.
    #[test]
    fn clearing_an_absent_key_adds_no_section() {
        let mut doc = COMMENTED.parse::<DocumentMut>().expect("parses");
        set(&mut doc, "datastore.source.url", Setting::Unset).expect("unsets");
        assert_eq!(doc.to_string(), COMMENTED);
    }

    /// A section that was empty before the clear is someone's placeholder: it stays, comment and all.
    #[test]
    fn clearing_an_absent_key_keeps_an_empty_section_already_there() {
        const PLACEHOLDER: &str = "# fill in later\n[library]\n\n[llm]\nprovider = \"ollama\"\n";
        let mut doc = PLACEHOLDER.parse::<DocumentMut>().expect("parses");
        set(&mut doc, "library.rest_flow", Setting::Unset).expect("unsets");
        assert_eq!(doc.to_string(), PLACEHOLDER);
    }

    /// S5g: a save replaces config.toml by a rename over the old file (on Windows too) and leaves
    /// no temporary behind, and one that fails before its temporary is written leaves the old
    /// file exactly as it was. (Not proven here: that the old file is never removed before the
    /// rename. No failure this test can cause falls between the two, so that rests on `write`
    /// and the comment at its rename. Nor that a reader opening the file during the rename
    /// always finds it; on Windows a rename that replaces is not atomic for readers.)
    /// S5 review 2: renamed from `a_write_never_leaves_the_file_missing`, which it cannot catch.
    #[test]
    fn a_write_replaces_the_file_and_an_early_failure_keeps_the_old_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        let doc = |n: usize| -> DocumentMut {
            format!("[llm]\nprovider = \"ollama\"\n# save {n}\n")
                .parse()
                .expect("parses")
        };
        write(&path, &doc(1)).expect("the first write");
        write(&path, &doc(2)).expect("a write over an existing file");
        let last = std::fs::read_to_string(&path).expect("reads");
        assert!(last.contains("# save 2"), "{last}");
        assert!(
            !dir.path().join("config.toml.saving").exists(),
            "no temporary left behind"
        );
        // A save that cannot write its temporary stops before the old file is touched.
        std::fs::create_dir(dir.path().join("config.toml.saving")).expect("in the way");
        assert!(write(&path, &doc(3)).is_err());
        let kept = std::fs::read_to_string(&path).expect("still there");
        assert!(kept.contains("# save 2"), "{kept}");
    }

    /// S5l: two bots, with comments config.toml's author wrote.
    const TWO_BOTS: &str = "\
# The house model.
[llm]
provider = \"ollama\"

# Sales, on the web.
[[bots]]
id = \"sales\"
persona_text = \"We sell.\"   # short on purpose

[[bots]]
id = \"returns\"
modules = [\"orders\"]
";

    fn doc(text: &str) -> DocumentMut {
        text.parse().expect("parses")
    }

    /// S5l: setting one key of one bot changes that line and nothing else in the file.
    #[test]
    fn a_bot_key_is_set_in_its_own_entry_and_nothing_else_moves() {
        let mut d = doc(TWO_BOTS);
        set_bot(
            &mut d,
            "returns",
            "model",
            Setting::Text("mistral:m".into()),
        )
        .expect("set");
        set_bot(
            &mut d,
            "sales",
            "persona_text",
            Setting::Text("We sell more.".into()),
        )
        .expect("set");
        let after = d.to_string();
        assert_eq!(
            after,
            TWO_BOTS
                .replace(
                    "modules = [\"orders\"]\n",
                    "modules = [\"orders\"]\nmodel = \"mistral:m\"\n"
                )
                .replace("\"We sell.\"", "\"We sell more.\""),
        );
        assert!(after.contains("# short on purpose"), "{after}");
    }

    /// Page plan O3: a bot's own value of a Shared setting is a dotted key in its entry, read back
    /// by path and by the loader as that bot's; removing it again gives back the file exactly as
    /// it was, every comment included, and the other bot never moves.
    #[test]
    fn a_bot_s_dotted_key_round_trips_and_keeps_comments() {
        let mut d = doc(TWO_BOTS);
        set_bot_path(
            &mut d,
            "sales",
            "llm.api_key_env",
            Setting::Text("NS_BOT_SALES_LLM_KEY".into()),
        )
        .expect("set");
        set_bot_path(&mut d, "sales", "memory.window_turns", Setting::Number(10)).expect("set");
        set_bot_path(
            &mut d,
            "sales",
            "chat.labels.confirm",
            Setting::Text("Ano".into()),
        )
        .expect("set");
        let text = d.to_string();
        assert!(
            text.contains("llm.api_key_env = \"NS_BOT_SALES_LLM_KEY\""),
            "{text}"
        );
        assert!(text.contains("memory.window_turns = 10"), "{text}");
        assert!(text.contains("chat.labels.confirm = \"Ano\""), "{text}");
        assert!(!text.contains("[bots."), "dotted keys, not headers: {text}");
        assert!(text.contains("# short on purpose"), "{text}");
        assert!(text.contains("# Sales, on the web."), "{text}");

        let reread = doc(&text);
        assert_eq!(
            bot_get_path(&reread, "sales", "llm.api_key_env"),
            Some(Setting::Text("NS_BOT_SALES_LLM_KEY".into()))
        );
        assert_eq!(
            bot_get_path(&reread, "sales", "memory.window_turns"),
            Some(Setting::Number(10))
        );
        assert_eq!(
            bot_get_path(&reread, "returns", "memory.window_turns"),
            None
        );
        let cfg = crate::config::AppConfig::parse(&text).expect("loads");
        let sales = &cfg.bots[0];
        assert_eq!(
            sales
                .memory
                .as_ref()
                .and_then(|m| m.get("window_turns"))
                .and_then(toml::Value::as_integer),
            Some(10)
        );
        assert_eq!(cfg.bots[1].memory, None);

        for path in [
            "llm.api_key_env",
            "memory.window_turns",
            "chat.labels.confirm",
        ] {
            set_bot_path(&mut d, "sales", path, Setting::Unset).expect("reset");
        }
        assert_eq!(d.to_string(), TWO_BOTS);
    }

    /// S5l: a cleared bot key is removed from its entry, not written empty.
    #[test]
    fn clearing_a_bot_key_removes_it() {
        let mut d = doc(TWO_BOTS);
        set_bot(&mut d, "returns", "modules", Setting::Unset).expect("cleared");
        let after = d.to_string();
        assert!(!after.contains("modules"), "{after}");
        assert!(after.contains("id = \"returns\""), "{after}");
    }

    /// S5l: an added bot is an entry holding its id, after the others, and the file still loads.
    #[test]
    fn adding_a_bot_appends_an_entry_that_parses() {
        let mut d = doc(TWO_BOTS);
        add_bot(&mut d, "support").expect("added");
        let cfg = crate::config::AppConfig::parse(&d.to_string()).expect("loads");
        let ids: Vec<&str> = cfg.bots.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["sales", "returns", "support"]);
        // Into a file with no bots, and one ending in another table.
        let mut d = doc("[llm]\nprovider = \"ollama\"\n[serve]\nlisten = \"127.0.0.1:1\"\n");
        add_bot(&mut d, "first").expect("added");
        let text = d.to_string();
        let cfg = crate::config::AppConfig::parse(&text).expect("loads");
        assert_eq!(cfg.bots.len(), 1, "{text}");
        assert_eq!(cfg.serve.listen, "127.0.0.1:1", "{text}");
    }

    /// S5l: `bots = [{..}]` written inline is refused with a message, not rewritten.
    #[test]
    fn an_inline_bots_array_is_refused_not_rewritten() {
        let text = "bots = [{ id = \"sales\" }]\n";
        let mut d = doc(text);
        let err =
            set_bot(&mut d, "sales", "model", Setting::Text("m".into())).expect_err("refused");
        assert!(err.to_string().contains("[[bots]]"), "{err}");
        assert!(add_bot(&mut d, "more").is_err());
        assert_eq!(d.to_string(), text);
    }

    /// S5 review 2: `bots = []` is no bots, so the first bot added replaces it rather than being
    /// refused as an inline array.
    #[test]
    fn an_empty_inline_bots_array_is_no_bots_and_the_first_add_replaces_it() {
        let mut d = doc("bots = []\n\n# The house model.\n[llm]\nprovider = \"ollama\"\n");
        let err = set_bot(&mut d, "sales", "model", Setting::Text("m".into())).expect_err("none");
        assert!(err.to_string().contains("sales"), "{err}");
        add_bot(&mut d, "sales").expect("added");
        let text = d.to_string();
        let cfg = crate::config::AppConfig::parse(&text).expect("loads");
        assert_eq!(cfg.bots.len(), 1, "{text}");
        assert_eq!(cfg.bots[0].id, "sales", "{text}");
        assert!(text.contains("# The house model."), "{text}");
        assert_eq!(bot_ids(&d), ["sales"]);
    }

    /// S5l: a key of a bot no entry lists is refused, naming the id.
    #[test]
    fn an_unknown_bot_is_refused() {
        let mut d = doc(TWO_BOTS);
        let err =
            set_bot(&mut d, "nobody", "model", Setting::Text("m".into())).expect_err("refused");
        assert!(err.to_string().contains("nobody"), "{err}");
        assert_eq!(d.to_string(), TWO_BOTS);
    }

    /// S5m: removing a bot takes its entry out and leaves the other bots and every comment; the
    /// last one takes the `bots` key with it.
    #[test]
    fn removing_a_bot_keeps_the_others_and_the_comments() {
        let mut d = doc(TWO_BOTS);
        let removed = remove_bot(&mut d, "returns").expect("removed");
        assert_eq!(removed.get("id").and_then(Item::as_str), Some("returns"));
        let after = d.to_string();
        assert!(after.contains("# The house model."), "{after}");
        assert!(after.contains("# short on purpose"), "{after}");
        assert!(after.contains("id = \"sales\""), "{after}");
        assert!(!after.contains("returns"), "{after}");
        remove_bot(&mut d, "sales").expect("the last");
        let cfg = crate::config::AppConfig::parse(&d.to_string()).expect("loads");
        assert!(cfg.bots.is_empty());
        assert!(
            remove_bot(&mut d, "sales").is_err(),
            "no bot is left to remove"
        );
    }
}
