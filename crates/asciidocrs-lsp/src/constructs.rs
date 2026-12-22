//! Completion of the constructs of the language: the macros, from their names (`kbd:` gives
//! `kbd:[]`), and the blocks, from their delimiters (`----`, `|===`) or an open bracket at
//! the start of a line (`[source]`...). As snippets, with places to fill.

use asciidocrs_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidocrs_parser::{Attributes, parse_document};
use serde_json::{Value, json};

use crate::text::LineIndex;

const FUNCTION: u32 = 3;
const SNIPPET: u32 = 15;

/// A macro: its name with its colons, what goes after, what it is, whether it needs
/// `experimental`.
struct Macro(&'static str, &'static str, &'static str, bool);

const INLINE: &[Macro] = &[
    Macro("kbd:", "[${1:Ctrl+C}]", "keys of the keyboard", true),
    Macro("btn:", "[${1:OK}]", "a button", true),
    Macro("menu:", "${1:File}[${2:Save}]", "a menu entry", true),
    Macro("link:", "${1:url}[${2:text}]", "a link", false),
    Macro(
        "mailto:",
        "${1:address}[${2:text}]",
        "a link to an email address",
        false,
    ),
    Macro(
        "xref:",
        "${1:target}[${2:text}]",
        "a cross reference",
        false,
    ),
    Macro("image:", "${1:path}[${2:alt}]", "an inline image", false),
    Macro("icon:", "${1:name}[]", "an icon", false),
    Macro("footnote:", "[${1:text}]", "a footnote", false),
    Macro("anchor:", "${1:id}[]", "an anchor", false),
    Macro("pass:", "[${1:content}]", "content passed through", false),
    Macro("stem:", "[${1:formula}]", "a formula", false),
    Macro("latexmath:", "[${1:formula}]", "a LaTeX formula", false),
    Macro(
        "asciimath:",
        "[${1:formula}]",
        "an AsciiMath formula",
        false,
    ),
    Macro("indexterm:", "[${1:term}]", "an index entry", false),
    Macro(
        "indexterm2:",
        "[${1:term}]",
        "a term shown and indexed",
        false,
    ),
];

const BLOCK: &[Macro] = &[
    Macro("image::", "${1:path}[${2:alt}]", "an image", false),
    Macro("include::", "${1:path}[]", "the content of a file", false),
    Macro("video::", "${1:path}[]", "a video", false),
    Macro("audio::", "${1:path}[]", "a sound", false),
    Macro("toc::", "[]", "the table of contents", false),
    Macro(
        "ifdef::",
        "${1:attribute}[]\n$0\nendif::[]",
        "lines for when an attribute is set",
        false,
    ),
    Macro(
        "ifndef::",
        "${1:attribute}[]\n$0\nendif::[]",
        "lines for when an attribute isn't set",
        false,
    ),
    Macro(
        "ifeval::",
        "[${1:\"{backend\\}\" == \"html5\"}]\n$0\nendif::[]",
        "lines for when a condition is true",
        false,
    ),
];

/// The blocks by their first line, typed in part: what to write, and what it is.
const BLOCKS: &[(&str, &str, &str)] = &[
    ("----", "----\n$0\n----", "a listing"),
    ("....", "....\n$0\n....", "a literal block"),
    ("====", "====\n$0\n====", "an example"),
    ("****", "****\n$0\n****", "a sidebar"),
    ("____", "____\n$0\n____", "a quote"),
    ("++++", "++++\n$0\n++++", "a passthrough"),
    ("////", "////\n$0\n////", "a comment"),
    ("```", "```${1:language}\n$0\n```", "a fenced code block"),
    (
        "|===",
        "|===\n| ${1:Column} | ${2:Column}\n\n| ${3:cell} | ${4:cell}\n|===$0",
        "a table",
    ),
    (
        ",===",
        ",===\n${1:cell},${2:cell}\n,===$0",
        "a table of comma-separated values",
    ),
    (
        "[source]",
        "[source,${1:language}]\n----\n$0\n----",
        "code in a language",
    ),
    (
        "[cols]",
        "[cols=\"${1:1,1}\"]\n|===\n| ${2:Column} | ${3:Column}\n\n| ${4:cell} | ${5:cell}\n|===$0",
        "a table with its columns",
    ),
    ("[NOTE]", "[NOTE]\n====\n$0\n====", "a note"),
    ("[TIP]", "[TIP]\n====\n$0\n====", "a tip"),
    (
        "[IMPORTANT]",
        "[IMPORTANT]\n====\n$0\n====",
        "an important note",
    ),
    ("[WARNING]", "[WARNING]\n====\n$0\n====", "a warning"),
    ("[CAUTION]", "[CAUTION]\n====\n$0\n====", "a caution"),
    (
        "[quote]",
        "[quote,${1:who},${2:where}]\n____\n$0\n____",
        "a quote with its source",
    ),
    (
        "[verse]",
        "[verse,${1:who},${2:where}]\n____\n$0\n____",
        "a verse",
    ),
    ("[stem]", "[stem]\n++++\n$0\n++++", "a formula"),
    (
        "[mermaid]",
        "[mermaid]\n....\n$0\n....",
        "a Mermaid diagram",
    ),
    (
        "[plantuml]",
        "[plantuml]\n....\n$0\n....",
        "a PlantUML diagram",
    ),
    (
        "[%collapsible]",
        ".${1:Title}\n[%collapsible]\n====\n$0\n====",
        "a block that opens and closes",
    ),
    (
        "[discrete]",
        "[discrete]\n== ${1:Title}",
        "a heading outside the sections",
    ),
    ("[appendix]", "[appendix]\n== ${1:Title}", "an appendix"),
];

fn item(label: &str, filter: &str, kind: u32, detail: &str, range: &Value, text: &str) -> Value {
    json!({
        "label": label,
        "kind": kind,
        "detail": detail,
        "filterText": filter,
        "insertTextFormat": 2,
        "textEdit": { "range": range, "newText": text },
    })
}

/// The macros whose names start with the word before the cursor, or are it. `experimental`
/// tells whether the document sets that attribute.
pub fn macros(
    text: &str,
    offset: usize,
    index: &LineIndex,
    experimental: &dyn Fn() -> bool,
) -> Vec<Value> {
    let (line_start, before, after) = line_at(text, offset);
    let name = before.trim_end_matches(':');
    let start = name
        .rfind(|c: char| !c.is_ascii_alphanumeric())
        .map_or(0, |k| {
            k + name[k..].chars().next().map_or(1, char::len_utf8)
        });
    let word = &before[start..];
    if name.len() == start || after.starts_with(['[', ':']) {
        return Vec::new();
    }
    let block: &[Macro] = if start == 0 { BLOCK } else { &[] };
    let found: Vec<&Macro> = INLINE
        .iter()
        .chain(block)
        .filter(|m| m.0.starts_with(word))
        .collect();
    if found.is_empty() || !matches!(inside(text, line_start), Inside::Blocks(_)) {
        return Vec::new();
    }
    let range = index.range(line_start + start, offset);
    let on = found.iter().any(|m| m.3) && experimental();
    found
        .iter()
        .map(|Macro(name, rest, detail, needs)| {
            let detail = if *needs && !on {
                format!("{detail} (needs `:experimental:` in the header)")
            } else {
                (*detail).to_owned()
            };
            let label = format!("{name}{}", if rest.starts_with('[') { "[]" } else { "" });
            item(
                &label,
                name,
                FUNCTION,
                &detail,
                &range,
                &format!("{name}{rest}"),
            )
        })
        .collect()
}

/// The blocks whose first line starts with what is written on the line; `None` when what is
/// written can't start one.
pub fn blocks(text: &str, offset: usize, index: &LineIndex) -> Option<Vec<Value>> {
    let (line_start, before, after) = line_at(text, offset);
    // two characters of a delimiter at least (a list marker, the start of a title are one),
    // or an open bracket, maybe closed by the editor
    let written = if before.starts_with('[') {
        !before.starts_with("[[") && !before.contains([']', ',', '='])
    } else {
        before.len() >= 2
    };
    if !written || !matches!(after.trim_end(), "" | "]") {
        return None;
    }
    let found: Vec<_> = BLOCKS
        .iter()
        .filter(|(first, _, _)| first.starts_with(before))
        .collect();
    if found.is_empty() {
        return None;
    }
    let Inside::Blocks(open) = inside(text, line_start) else {
        return Some(Vec::new());
    };
    let range = index.range(line_start, offset + after.trim_end().len());
    Some(
        found
            .iter()
            // what closes a block isn't the start of another
            .filter(|(first, _, _)| !open.iter().any(|d| d.starts_with(before) && d == first))
            .map(|(first, body, detail)| item(first, first, SNIPPET, detail, &range, body))
            .collect(),
    )
}

/// The start of the line of `offset`, what is before the offset on it, and what is after.
fn line_at(text: &str, offset: usize) -> (usize, &str, &str) {
    let start = text[..offset].rfind('\n').map_or(0, |k| k + 1);
    let after = text[offset..].lines().next().unwrap_or("");
    (start, &text[start..offset], after)
}

enum Inside {
    /// Where blocks can go, with the delimiters of the blocks around.
    Blocks(Vec<String>),
    /// In the content of a listing, a literal block, a comment...
    Verbatim,
}

/// What the line at `line_start` is in: the blocks that what is above it leaves open.
fn inside(text: &str, line_start: usize) -> Inside {
    let root = parse_document(&text[..line_start], Attributes::with_defaults()).syntax();
    let mut open = Vec::new();
    for node in root.descendants().filter(|n| n.kind() == DELIMITED_BLOCK) {
        let mut delimiters = node
            .children_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .filter(|t| t.kind() == DELIMITER);
        let (Some(first), None) = (delimiters.next(), delimiters.next()) else {
            continue;
        };
        let delimiter = first.text().trim_end().to_owned();
        if delimiter != "--" && delimiter.starts_with(['-', '.', '+', '/', '`']) {
            return Inside::Verbatim;
        }
        open.push(delimiter);
    }
    Inside::Blocks(open)
}
