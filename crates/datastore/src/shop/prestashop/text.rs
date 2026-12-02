//! The shop's HTML as plain text, written by hand (Q14 of the plan): the
//! workspace has neither an HTML parser nor a regex crate, and the shop's
//! markup is simple.
//!
//! The rules, as DS-1's script applied them to the export: `<style>` and
//! `<script>` go with their content; every other tag becomes a space; numeric
//! entities and the named ones below are decoded, and an unknown named one
//! becomes a space; a `&` that starts no entity stays; control characters go;
//! white space is collapsed. Nothing decoded is read as markup again.
//!
//! A description's parameters are the rows `<tr><th>label</th><td>value</td></tr>`
//! of its tables. A table the scanner cannot follow (never closed, or holding
//! another table) gives no parameters and keeps its text in the description:
//! markup costs a product its parameters, never the product or its text.

use crate::contract::{FEATURES_MAX, FEATURE_VALUE_MAX, LABEL_MAX, WARRANTY_MAX_MONTHS};
use std::collections::BTreeMap;

/// The longest entity looked for, `&` and `;` included.
const ENTITY_MAX: usize = 12;

/// One piece of markup as the scanner reads it. Tag names keep their case;
/// they are compared without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    /// Text between tags, entities not yet decoded.
    Text(&'a str),
    /// A tag, a comment or a dropped `<style>` or `<script>`: all of them part
    /// words like a space does. `name` is empty for a comment.
    Tag { name: &'a str, closing: bool },
}

fn find_from(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from > bytes.len() {
        return None;
    }
    bytes[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| from + p)
}

fn find_from_ci(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from > bytes.len() {
        return None;
    }
    bytes[from..]
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
        .map(|p| from + p)
}

/// Where the tag that opens at `start` ends, just past its `>`. A `>` inside a
/// quoted attribute value does not end it; when the quotes never close, the
/// first `>` does. `None` when there is no `>` at all.
fn tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate().skip(start + 1) {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i + 1),
            None => {}
        }
    }
    find_from(bytes, start + 1, b">").map(|i| i + 1)
}

/// Splits markup into text and tags. Every index used to slice is the
/// position of an ASCII byte or the end, so every slice is on a character
/// boundary.
fn tokens(html: &str) -> Vec<Token<'_>> {
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    let mut text_start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let opens_markup = bytes
            .get(i + 1)
            .is_some_and(|&c| c.is_ascii_alphabetic() || matches!(c, b'/' | b'!' | b'?'));
        if !opens_markup {
            // "a < b": a literal sign, part of the text.
            i += 1;
            continue;
        }
        if text_start < i {
            out.push(Token::Text(&html[text_start..i]));
        }
        if bytes[i..].starts_with(b"<!--") {
            out.push(Token::Tag {
                name: "",
                closing: false,
            });
            i = find_from(bytes, i + 4, b"-->").map_or(bytes.len(), |e| e + 3);
            text_start = i;
            continue;
        }
        let closing = bytes[i + 1] == b'/';
        let name_start = if closing { i + 2 } else { i + 1 };
        let name_len = bytes[name_start..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric())
            .count();
        let name = &html[name_start..name_start + name_len];
        // A tag that never ends is markup to the end: nothing after it is text.
        let mut end = tag_end(bytes, i).unwrap_or(bytes.len());
        let raw = name.eq_ignore_ascii_case("style") || name.eq_ignore_ascii_case("script");
        if raw && !closing {
            let mut close = b"</".to_vec();
            close.extend_from_slice(name.as_bytes());
            end = match find_from_ci(bytes, end, &close) {
                Some(c) => tag_end(bytes, c).unwrap_or(bytes.len()),
                None => bytes.len(),
            };
        }
        out.push(Token::Tag { name, closing });
        i = end;
        text_start = end;
    }
    if text_start < bytes.len() {
        out.push(Token::Text(&html[text_start..]));
    }
    out
}

/// The named entities decoded: what the export holds (`amp`, `lt`, `gt`),
/// what DS-1's script knew, and the Czech letters an editor may write as
/// entities. Anything else named becomes a space.
fn named_entity(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "ndash" => "–",
        "mdash" => "—",
        "hellip" => "…",
        "bdquo" => "„",
        "ldquo" => "“",
        "rdquo" => "”",
        "sbquo" => "‚",
        "lsquo" => "‘",
        "rsquo" => "’",
        "laquo" => "«",
        "raquo" => "»",
        "deg" => "°",
        "times" => "×",
        "micro" => "µ",
        "reg" => "®",
        "trade" => "™",
        "copy" => "©",
        "euro" => "€",
        "plusmn" => "±",
        "middot" => "·",
        "bull" => "•",
        "sup2" => "²",
        "sup3" => "³",
        "frac12" => "½",
        "shy" => "",
        "aacute" => "á",
        "Aacute" => "Á",
        "eacute" => "é",
        "Eacute" => "É",
        "iacute" => "í",
        "Iacute" => "Í",
        "oacute" => "ó",
        "Oacute" => "Ó",
        "uacute" => "ú",
        "Uacute" => "Ú",
        "yacute" => "ý",
        "Yacute" => "Ý",
        "uring" => "ů",
        "Uring" => "Ů",
        "ccaron" => "č",
        "Ccaron" => "Č",
        "dcaron" => "ď",
        "Dcaron" => "Ď",
        "ecaron" => "ě",
        "Ecaron" => "Ě",
        "ncaron" => "ň",
        "Ncaron" => "Ň",
        "rcaron" => "ř",
        "Rcaron" => "Ř",
        "scaron" => "š",
        "Scaron" => "Š",
        "tcaron" => "ť",
        "Tcaron" => "Ť",
        "zcaron" => "ž",
        "Zcaron" => "Ž",
        _ => return None,
    })
}

/// `&#233;` or `&#xE9;`: the character, or a space for a number that names
/// none or names a control character.
fn numeric_entity(body: &str) -> char {
    let code = match body.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => body.parse::<u32>().ok(),
    };
    code.and_then(char::from_u32)
        .filter(|c| !c.is_control())
        .unwrap_or(' ')
}

/// Appends `text` with its entities decoded.
fn decode_into(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let body_len = after
            .bytes()
            .take(ENTITY_MAX - 2)
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'#')
            .count();
        let body = &after[..body_len];
        let is_entity = !body.is_empty() && after[body_len..].starts_with(';');
        if !is_entity {
            // "Play & Go", "R&D": a sign, not an entity.
            out.push('&');
            rest = after;
            continue;
        }
        if let Some(number) = body.strip_prefix('#') {
            out.push(numeric_entity(number));
        } else {
            out.push_str(named_entity(body).unwrap_or(" "));
        }
        rest = &after[body_len + 1..];
    }
    out.push_str(rest);
}

/// Control characters to spaces, every run of white space to one space,
/// nothing at either end.
fn collapse(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut space = false;
    for c in raw.chars() {
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    out
}

fn plain_tokens(tokens: &[Token<'_>]) -> String {
    let mut raw = String::new();
    for token in tokens {
        match token {
            Token::Text(text) => decode_into(&mut raw, text),
            Token::Tag { .. } => raw.push(' '),
        }
    }
    collapse(&raw)
}

/// The text of a piece of the shop's HTML, as one line.
pub(crate) fn plain(html: &str) -> String {
    plain_tokens(&tokens(html))
}

/// At most `max` characters, cut on a character boundary, with no white space
/// left at the cut.
pub(crate) fn cap(text: String, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => text[..cut].trim_end().to_string(),
        None => text,
    }
}

fn is_tag(token: &Token<'_>, wanted: &str) -> Option<bool> {
    match token {
        Token::Tag { name, closing } if name.eq_ignore_ascii_case(wanted) => Some(*closing),
        _ => None,
    }
}

/// Where the table that opens at `start` closes, or `None` when the scanner
/// cannot follow it: it never closes, or another table opens inside it.
fn table_end(tokens: &[Token<'_>], start: usize) -> Option<usize> {
    for (i, token) in tokens.iter().enumerate().skip(start + 1) {
        match is_tag(token, "table") {
            Some(true) => return Some(i),
            Some(false) => return None,
            None => {}
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cell {
    Head,
    Data,
}

/// The rows of one table's tokens, each as its cells in order. A cell ends at
/// its own end tag or where the next cell or row begins.
fn rows<'a>(tokens: &[Token<'a>]) -> Vec<Vec<(Cell, Vec<Token<'a>>)>> {
    let mut rows = Vec::new();
    let mut row: Option<Vec<(Cell, Vec<Token<'a>>)>> = None;
    let mut cell: Option<(Cell, Vec<Token<'a>>)> = None;
    for &token in tokens {
        let kind = match token {
            Token::Tag { name, .. } if name.eq_ignore_ascii_case("th") => Some(Cell::Head),
            Token::Tag { name, .. } if name.eq_ignore_ascii_case("td") => Some(Cell::Data),
            _ => None,
        };
        if let Some(closing) = is_tag(&token, "tr") {
            if let (Some(r), Some(c)) = (row.as_mut(), cell.take()) {
                r.push(c);
            }
            if let Some(r) = row.take() {
                rows.push(r);
            }
            if !closing {
                row = Some(Vec::new());
            }
            continue;
        }
        if let (Some(kind), Token::Tag { closing, .. }) = (kind, token) {
            if let (Some(r), Some(c)) = (row.as_mut(), cell.take()) {
                r.push(c);
            }
            if !closing && row.is_some() {
                cell = Some((kind, Vec::new()));
            }
            continue;
        }
        if let Some((_, inner)) = cell.as_mut() {
            inner.push(token);
        }
    }
    if let (Some(r), Some(c)) = (row.as_mut(), cell.take()) {
        r.push(c);
    }
    if let Some(r) = row.take() {
        rows.push(r);
    }
    rows
}

/// Adds the label and value rows of one table, first label first: a label
/// seen again keeps its first value. A row with an empty side, or with a
/// label longer than the contract allows, is passed over; a value is capped.
fn add_parameters(table: &[Token<'_>], features: &mut BTreeMap<String, String>) {
    for row in rows(table) {
        let [(Cell::Head, label), (Cell::Data, value)] = row.as_slice() else {
            continue;
        };
        let label = plain_tokens(label);
        let value = cap(plain_tokens(value), FEATURE_VALUE_MAX);
        if label.is_empty() || value.is_empty() || label.chars().count() > LABEL_MAX {
            continue;
        }
        if features.len() >= FEATURES_MAX {
            return;
        }
        features.entry(label).or_insert(value);
    }
}

/// A product description split into its text and its parameters.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Description {
    /// The text without the tables that gave parameters. Not capped.
    pub(crate) text: String,
    pub(crate) features: BTreeMap<String, String>,
}

pub(crate) fn description(html: &str) -> Description {
    let tokens = tokens(html);
    let mut kept: Vec<Token<'_>> = Vec::with_capacity(tokens.len());
    let mut features = BTreeMap::new();
    let mut i = 0;
    while i < tokens.len() {
        if is_tag(&tokens[i], "table") == Some(false) {
            if let Some(end) = table_end(&tokens, i) {
                add_parameters(&tokens[i + 1..end], &mut features);
                kept.push(Token::Tag {
                    name: "table",
                    closing: true,
                });
                i = end + 1;
                continue;
            }
        }
        kept.push(tokens[i]);
        i += 1;
    }
    Description {
        text: plain_tokens(&kept),
        features,
    }
}

/// The months of the first "Záruka N měsíců" in a plain text. Also read:
/// "záruky", "zárukou", a colon after the word, any case. A number above the
/// contract's limit is passed over.
pub(crate) fn warranty_months(text: &str) -> Option<u16> {
    let lower = text.to_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find("záruk") {
        let start = from + found + "záruk".len();
        from = start;
        let rest = &lower[start..];
        let Some(rest) = ["ou", "a", "y"].iter().find_map(|s| rest.strip_prefix(s)) else {
            continue;
        };
        let rest = rest.trim_start();
        let rest = rest.strip_prefix(':').unwrap_or(rest).trim_start();
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits > 3 {
            continue;
        }
        let after = &rest[digits..];
        if !after.starts_with(char::is_whitespace) || !after.trim_start().starts_with("měsíc") {
            continue;
        }
        match rest[..digits].parse::<u16>() {
            Ok(months) if months <= WARRANTY_MAX_MONTHS => return Some(months),
            _ => continue,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_become_spaces_and_white_space_collapses() {
        assert_eq!(
            plain("<p>Jedna<br/>dvě</p>\n\n<ul><li>tři</li></ul>"),
            "Jedna dvě tři"
        );
        assert_eq!(plain("  \t\n "), "");
        assert_eq!(plain(""), "");
    }

    #[test]
    fn nested_tags_and_quoted_attributes_are_followed() {
        assert_eq!(
            plain(r#"<div><p><strong>Může nést <em>oděrky</em>.</strong></p></div>"#),
            "Může nést oděrky ."
        );
        assert_eq!(
            plain(r#"<a title="a > b" href='x'>odkaz</a> konec"#),
            "odkaz konec"
        );
        // A quote that never closes: the first '>' ends the tag.
        assert_eq!(plain(r#"<a href="x>odkaz</a>"#), "odkaz");
    }

    #[test]
    fn style_script_and_comments_go_with_their_content() {
        assert_eq!(
            plain("a<style>p { color: red }</style>b<SCRIPT type=x>if (a < b) {}</Script>c<!-- skryté -->d"),
            "a b c d"
        );
        assert_eq!(plain("a<script>never closed"), "a");
        assert_eq!(plain("a<!-- never closed"), "a");
    }

    #[test]
    fn a_lone_less_than_sign_is_text_and_a_tag_without_end_is_dropped() {
        assert_eq!(plain("Ra < 80 a 3<5"), "Ra < 80 a 3<5");
        assert_eq!(plain("text <b"), "text");
    }

    #[test]
    fn entities_are_decoded_once_and_a_bare_ampersand_stays() {
        assert_eq!(plain("Play &amp; Go"), "Play & Go");
        assert_eq!(plain("Play & Go, R&D"), "Play & Go, R&D");
        assert_eq!(plain("Ra &gt;80 &lt;b&gt;"), "Ra >80 <b>");
        assert_eq!(plain("&lt;b&gt;tučně&lt;/b&gt;"), "<b>tučně</b>");
        assert_eq!(plain("&amp;lt;"), "&lt;");
        assert_eq!(
            plain("p&rcaron;&iacute;kon&nbsp;2&nbsp;000&nbsp;W"),
            "příkon 2 000 W"
        );
        assert_eq!(plain("&#269;&#x161;&#X17E;"), "čšž");
        assert_eq!(plain("a&unknown;b"), "a b");
        assert_eq!(plain("a&#0;b&#xD800;c&#9999999;d&#7;e"), "a b c d e");
        assert_eq!(plain("a&shy;b"), "ab");
        assert_eq!(plain("x &amp"), "x &amp");
        assert_eq!(plain("&;"), "&;");
    }

    #[test]
    fn control_characters_go() {
        assert_eq!(plain("a\u{0}b\u{7}c\u{1b}d\u{7f}e"), "a b c d e");
    }

    #[test]
    fn a_cap_falls_on_a_character_boundary() {
        assert_eq!(cap("příliš".to_string(), 2), "př");
        assert_eq!(cap("ab cd".to_string(), 3), "ab");
        assert_eq!(cap("řeč".to_string(), 3), "řeč");
        assert_eq!(cap("řeč".to_string(), 10), "řeč");
        assert_eq!(cap(String::new(), 0), "");
        assert_eq!(cap("ž".repeat(4_001), 4_000).chars().count(), 4_000);
    }

    #[test]
    fn a_table_gives_its_rows_and_leaves_the_text() {
        let d = description(
            "<p>Úvod.</p><table style=\"x\"><tbody>\
             <tr><th style=\"a\">Barva</th><td>Bílá</td></tr>\n\
             <tr><th>Příkon (W)</th><td>2&nbsp;000 <b>W</b></td></tr>\
             <tr><th>Barva</th><td>Černá</td></tr>\
             <tr><th>Prázdné</th><td> </td></tr>\
             <tr><th>Dvě</th><th>hlavičky</th></tr>\
             <tr><td>Bez</td><td>hlavičky</td></tr>\
             </tbody></table><p>Závěr.</p>",
        );
        assert_eq!(d.text, "Úvod. Závěr.");
        let expected: BTreeMap<String, String> = [("Barva", "Bílá"), ("Příkon (W)", "2 000 W")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(d.features, expected);
    }

    #[test]
    fn cells_without_end_tags_still_pair() {
        let d = description("<table><tr><th>A<td>1<tr><th>B<td>2</table>");
        assert_eq!(d.features.get("A").map(String::as_str), Some("1"));
        assert_eq!(d.features.get("B").map(String::as_str), Some("2"));
        assert_eq!(d.text, "");
    }

    #[test]
    fn a_table_that_is_never_closed_gives_no_parameters_and_keeps_its_text() {
        let d = description("<p>Úvod</p><table><tr><th>Barva</th><td>Bílá</td></tr>");
        assert!(d.features.is_empty());
        assert_eq!(d.text, "Úvod Barva Bílá");
    }

    #[test]
    fn a_table_inside_a_table_gives_no_parameters_and_keeps_its_text() {
        let d = description(
            "<table><tr><th>A</th><td><table><tr><td>x</td></tr></table></td></tr></table><table><tr><th>B</th><td>2</td></tr></table>",
        );
        // The outer table cannot be followed; its inner table can, and has no
        // label row. The last table is followed.
        assert_eq!(d.features.len(), 1);
        assert_eq!(d.features.get("B").map(String::as_str), Some("2"));
        assert_eq!(d.text, "A");
    }

    #[test]
    fn values_are_capped_and_overlong_labels_and_rows_past_the_limit_are_dropped() {
        let mut html = String::from("<table>");
        html.push_str(&format!("<tr><th>{}</th><td>x</td></tr>", "L".repeat(101)));
        html.push_str(&format!(
            "<tr><th>Dlouhá</th><td>{}</td></tr>",
            "ř".repeat(250)
        ));
        for n in 0..100 {
            html.push_str(&format!("<tr><th>P{n:03}</th><td>{n}</td></tr>"));
        }
        html.push_str("</table>");
        let d = description(&html);
        assert_eq!(d.features.len(), 80);
        assert_eq!(d.features["Dlouhá"].chars().count(), 200);
        assert!(!d.features.keys().any(|k| k.starts_with('L')));
        assert!(d.features.contains_key("P078"));
        assert!(!d.features.contains_key("P079"));
    }

    #[test]
    fn the_warranty_is_read_in_its_written_forms() {
        assert_eq!(warranty_months("Testováno! Záruka 12 měsíců."), Some(12));
        assert_eq!(warranty_months("ZÁRUKA 24 MĚSÍCŮ"), Some(24));
        assert_eq!(warranty_months("Záruka:  6 měsíců"), Some(6));
        assert_eq!(warranty_months("se zárukou 24 měsíců"), Some(24));
        assert_eq!(warranty_months("Záruka 3 měsíce"), Some(3));
        assert_eq!(warranty_months("délka záruky 3 měsíců"), Some(3));
        assert_eq!(
            warranty_months("Záruka pravosti: Oficiální. Záruka 24 měsíců."),
            Some(24)
        );
        assert_eq!(warranty_months("Záruka 24měsíců"), None);
        assert_eq!(
            warranty_months("Záruka 999 měsíců, Záruka 300 měsíců"),
            None
        );
        assert_eq!(
            warranty_months("Záruka 300 měsíců. Záruka 12 měsíců."),
            Some(12)
        );
        assert_eq!(warranty_months("Záruka 1000 měsíců"), None);
        assert_eq!(warranty_months("Bez zmínky."), None);
        assert_eq!(warranty_months("záruk"), None);
    }
}
