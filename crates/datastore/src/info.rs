//! A company's info documents, read from a folder of Markdown files.
//!
//! One file is one document. Its name without `.md` is the document's id, and
//! it opens with a header block:
//!
//! ```text
//! ---
//! kind: faq
//! title: Jak dlouho trvá doručení?
//! url: https://www.shop.example/doruceni
//! ---
//! Obvykle do dvou pracovních dnů.
//! ```
//!
//! `kind` (`faq`, `policy`, `page` or `person`) and `title` are required,
//! `url` is optional, and any other key is refused, so that a misspelt one is
//! not silently dropped. The text after the block is the document's text.
//! This is where the FAQ, the condition grades, the policies and the staff
//! list go.

use crate::contract::{InfoDoc, InfoFields, InfoId, InfoKind, UnixSeconds, CONTRACT_VERSION};
use crate::error::DatastoreError;
use std::path::Path;

const FENCE: &str = "---";

fn invalid(reason: impl Into<String>) -> DatastoreError {
    DatastoreError::Invalid {
        field: "info",
        reason: reason.into(),
    }
}

fn kind(s: &str) -> Result<InfoKind, DatastoreError> {
    match s {
        "faq" => Ok(InfoKind::Faq),
        "policy" => Ok(InfoKind::Policy),
        "page" => Ok(InfoKind::Page),
        "person" => Ok(InfoKind::Person),
        other => Err(invalid(format!(
            "kind {other:?} is not faq, policy, page or person"
        ))),
    }
}

/// One file's text as a document with the id `id`, written at `now`.
pub fn parse_info(id: &str, text: &str, now: UnixSeconds) -> Result<InfoDoc, DatastoreError> {
    let id = InfoId::parse(id)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some(FENCE) {
        return Err(invalid("the file does not open with a --- header block"));
    }
    let (mut kind_value, mut title, mut url) = (None, None, None);
    let mut closed = false;
    for line in lines.by_ref() {
        let line = line.trim();
        if line == FENCE {
            closed = true;
            break;
        }
        if line.is_empty() {
            continue;
        }
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| invalid(format!("the header line {line:?} is not key: value")))?;
        let value = value.trim().to_string();
        let slot = match key.trim() {
            "kind" => &mut kind_value,
            "title" => &mut title,
            "url" => &mut url,
            other => {
                return Err(invalid(format!(
                    "the header key {other:?} is not kind, title or url"
                )))
            }
        };
        if slot.replace(value).is_some() {
            return Err(invalid(format!("the header names {} twice", key.trim())));
        }
    }
    if !closed {
        return Err(invalid("the header block is never closed with ---"));
    }
    let body = lines.collect::<Vec<_>>().join("\n").trim().to_string();
    let fields = InfoFields {
        v: CONTRACT_VERSION,
        id,
        kind: kind(&kind_value.ok_or_else(|| invalid("the header has no kind"))?)?,
        title: title.ok_or_else(|| invalid("the header has no title"))?,
        text: body,
        url: url.filter(|u| !u.is_empty()),
        updated_at: now,
    };
    InfoDoc::try_from(fields)
}

/// Every `*.md` file directly in `dir`, in name order. A file that does not
/// read as a document fails the whole read, naming the file: half a set of
/// policies is not something to publish.
pub fn read_info_dir(dir: &Path, now: UnixSeconds) -> Result<Vec<InfoDoc>, DatastoreError> {
    let fail = |path: &Path, reason: String| DatastoreError::File {
        path: path.display().to_string(),
        reason,
    };
    let entries = std::fs::read_dir(dir).map_err(|e| fail(dir, e.to_string()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| fail(dir, e.to_string()))?.path();
        if path.is_file() && path.extension().is_some_and(|e| e == "md") {
            files.push(path);
        }
    }
    files.sort();
    let mut docs = Vec::with_capacity(files.len());
    for path in files {
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| fail(&path, "the file name is not UTF-8".into()))?
            .to_string();
        let text = std::fs::read_to_string(&path).map_err(|e| fail(&path, e.to_string()))?;
        docs.push(parse_info(&id, &text, now).map_err(|e| fail(&path, e.to_string()))?);
    }
    Ok(docs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> UnixSeconds {
        UnixSeconds::new(1_795_000_000)
    }

    #[test]
    fn a_file_with_its_header_block() {
        let text = "---\r\nkind: faq\r\ntitle: Jak dlouho trvá doručení?\r\nurl: https://www.shop.example/doruceni\r\n---\r\n\r\nObvykle do dvou dnů.\r\nJinak voláme.\r\n";
        let doc = parse_info("doruceni", text, now()).unwrap();
        assert_eq!(doc.id().as_str(), "doruceni");
        assert_eq!(doc.kind(), InfoKind::Faq);
        assert_eq!(doc.title(), "Jak dlouho trvá doručení?");
        assert_eq!(doc.url(), Some("https://www.shop.example/doruceni"));
        assert_eq!(doc.text(), "Obvykle do dvou dnů.\nJinak voláme.");
        assert_eq!(doc.updated_at(), now());
    }

    #[test]
    fn the_url_is_optional() {
        let doc = parse_info(
            "staff",
            "---\nkind: person\ntitle: Jana\n---\nProdej.",
            now(),
        )
        .unwrap();
        assert_eq!(doc.url(), None);
        assert_eq!(doc.kind(), InfoKind::Person);
    }

    #[test]
    fn a_bad_header_is_refused() {
        for text in [
            "kind: faq\ntitle: T\n---\ntext",
            "---\nkind: faq\ntitle: T\ntext",
            "---\nkind: blog\ntitle: T\n---\ntext",
            "---\ntitle: T\n---\ntext",
            "---\nkind: faq\n---\ntext",
            "---\nkind: faq\ntitle: T\nauthor: X\n---\ntext",
            "---\nkind: faq\ntitle: T\ntitle: U\n---\ntext",
            "---\nkind: faq\ntitle: T\n---\n   ",
        ] {
            assert!(parse_info("a", text, now()).is_err(), "{text:?}");
        }
        assert!(parse_info("a.b", "---\nkind: faq\ntitle: T\n---\nx", now()).is_err());
    }

    #[test]
    fn a_folder_is_read_in_name_order_and_a_bad_file_is_named() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("b.md"),
            "---\nkind: policy\ntitle: B\n---\nb",
        )
        .unwrap();
        std::fs::write(dir.path().join("a.md"), "---\nkind: faq\ntitle: A\n---\na").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "not a document").unwrap();
        let docs = read_info_dir(dir.path(), now()).unwrap();
        let ids: Vec<&str> = docs.iter().map(|d| d.id().as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        std::fs::write(dir.path().join("c.md"), "no header").unwrap();
        let err = read_info_dir(dir.path(), now()).unwrap_err().to_string();
        assert!(err.contains("c.md"), "{err}");
    }
}
