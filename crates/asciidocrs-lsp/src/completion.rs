//! Completion: attribute entries after `:`, attribute references after `{`, ids and documents
//! after `<<` and `xref:`, files after `include::`, `image::` and `image:` (paths, and
//! Antora's resource ids), citation keys after `cite:` and `citenp:`; the macros and the blocks
//! themselves (`constructs.rs`).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::antora;
use crate::constructs;
use crate::links::Catalog;
use crate::text::LineIndex;
use crate::workspace::{Context, Workspace, entry_names};

/// The attributes an entry can set, with what they are for (from asciidoctor-vscode, MIT).
const ATTRIBUTES: &str = include_str!("../data/attributes.json");

/// The intrinsic attributes, and those Asciidoctor sets.
const BUILT_IN: &[&str] = &[
    "nbsp",
    "empty",
    "sp",
    "zwsp",
    "deg",
    "plus",
    "amp",
    "lt",
    "gt",
    "startsb",
    "endsb",
    "vbar",
    "caret",
    "asterisk",
    "tilde",
    "backslash",
    "backtick",
    "two-colons",
    "two-semicolons",
    "cpp",
    "pp",
    "quot",
    "apos",
    "lsquo",
    "rsquo",
    "ldquo",
    "rdquo",
    "wj",
];

const ATTRIBUTE: u32 = 6;
const FILE: u32 = 17;
const REFERENCE: u32 = 18;
const FOLDER: u32 = 19;
const CONSTANT: u32 = 21;

/// The items replacing what is written from `start` to the cursor.
struct Items {
    range: Value,
    /// Whether the brackets of the macro are after the cursor already.
    brackets: bool,
    out: Vec<Value>,
    seen: BTreeSet<String>,
}

impl Items {
    fn new(index: &LineIndex, start: usize, offset: usize, brackets: bool) -> Self {
        Items {
            range: index.range(start, offset),
            brackets,
            out: Vec::new(),
            seen: BTreeSet::new(),
        }
    }

    /// An item, once: `text` is written as `new_text`.
    fn push(&mut self, text: &str, kind: u32, detail: Option<&str>, new_text: &str) {
        if self.seen.insert(text.to_owned()) {
            self.out.push(json!({
                "label": text,
                "kind": kind,
                "detail": detail,
                "filterText": text,
                "textEdit": { "range": self.range, "newText": new_text },
            }));
        }
    }

    fn add(&mut self, text: &str, kind: u32, detail: Option<&str>) {
        self.push(text, kind, detail, text);
    }

    /// A macro's target, with its brackets unless they are written.
    fn target(&mut self, text: &str, kind: u32, detail: Option<&str>) {
        let brackets = if self.brackets { "" } else { "[]" };
        self.push(text, kind, detail, &format!("{text}{brackets}"));
    }
}

/// The path of a file from a directory, with `/`.
pub fn relative(dir: &Path, file: &Path) -> String {
    let common = dir
        .components()
        .zip(file.components())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = PathBuf::new();
    for _ in dir.components().skip(common) {
        out.push("..");
    }
    out.extend(file.components().skip(common));
    out.to_string_lossy().replace('\\', "/")
}

/// The items to offer at `offset` of a document.
pub fn complete(
    text: &str,
    context: &Context,
    workspace: &Workspace,
    open: &HashMap<String, String>,
    offset: usize,
    index: &LineIndex,
) -> Value {
    let line_start = text[..offset].rfind('\n').map_or(0, |k| k + 1);
    let before = &text[line_start..offset];
    let after = text[offset..].lines().next().unwrap_or("");
    let word = |c: char| c.is_alphanumeric() || c == '-' || c == '_';

    // `:name` at the start of a line: an attribute entry
    if let Some(name) = before.strip_prefix(':')
        && name.chars().all(word)
    {
        return attribute_entries(index.range(line_start + 1, offset));
    }

    // `{name`: the attributes set in the document (and given to it), those Asciidoctor knows
    if let Some(k) = before.rfind('{')
        && before[k + 1..].chars().all(word)
    {
        let items = Items::new(index, line_start + k + 1, offset, true);
        return attribute_references(text, context, offset, items);
    }

    // `citenp:[key`: the keys of the bibliographies of the workspace
    if let Some(k) = ["citenp:", "cite:"]
        .iter()
        .filter_map(|m| before.rfind(m).map(|k| k + m.len()))
        .max()
        && !before[k..].contains([']', ' '])
    {
        let written = before[k..].strip_prefix('[');
        let start = line_start + k + usize::from(written.is_some());
        let start = start + written.and_then(|w| w.rfind(',')).map_or(0, |c| c + 1);
        let mut items = Items::new(index, start, offset, true);
        for key in citation_keys(workspace, context) {
            if written.is_some() {
                items.add(&key, REFERENCE, None);
            } else {
                items.add(&format!("[{key}]"), REFERENCE, None);
            }
        }
        return Value::Array(items.out);
    }

    // `<<id`: the ids of the document, with their titles
    if let Some(k) = before
        .rfind("<<")
        .filter(|&k| !before[k..].contains(">>") && !before[k..].contains(','))
    {
        let mut items = Items::new(index, line_start + k + 2, offset, true);
        for (id, title) in Catalog::ids(&context.parse_alone(text)) {
            items.add(&id, REFERENCE, title.as_deref());
        }
        return Value::Array(items.out);
    }

    // a block from its first line, a macro from its name
    if let Some(items) = constructs::blocks(text, offset, index) {
        return Value::Array(items);
    }
    let experimental = || {
        let document = context.read(text);
        let attributes = document.attributes(offset);
        attributes.reference("experimental").is_some()
    };
    let names = constructs::macros(text, offset, index, &experimental);

    // the target of a macro
    let macros = [
        ("xref:", "page"),
        ("include::", "page"),
        ("image::", "image"),
        ("image:", "image"),
    ];
    let Some((k, name, family)) = macros
        .iter()
        .filter_map(|(m, family)| before.rfind(m).map(|k| (k + m.len(), *m, *family)))
        .max_by_key(|(k, _, _)| *k)
        .filter(|(k, _, _)| !before[*k..].contains(['[', ' ']))
    else {
        return Value::Array(names);
    };
    let written = &before[k..];
    let brackets = after
        .split(char::is_whitespace)
        .next()
        .is_some_and(|w| w.contains('['));
    let mut items = Items::new(index, line_start + k, offset, brackets);
    let dir = context.dir();
    if name == "xref:" {
        for (id, title) in Catalog::ids(&context.parse_alone(text)) {
            items.target(&id, REFERENCE, title.as_deref());
        }
    }
    if let Some((from, catalog)) = &context.resource {
        let families: &[&str] = match name {
            "include::" => &["partial", "example", "page"],
            _ => std::slice::from_ref(&family),
        };
        for resource in catalog.resources(families) {
            if resource != from {
                for id in antora::ids(resource, from, family) {
                    items.target(&id, FILE, Some(resource.family));
                }
            }
        }
    } else if name == "xref:"
        && let Some(dir) = dir
    {
        // the other documents of the workspace, and their ids
        for (path, defines) in workspace.documents(open) {
            if Some(&path) == context.path.as_ref() {
                continue;
            }
            let file = relative(dir, &path);
            let title = defines.titles.first().map(|(t, _)| t.as_str());
            items.target(&file, FILE, title);
            for (id, title) in &defines.ids {
                items.target(&format!("{file}#{id}"), REFERENCE, title.as_deref());
            }
        }
    }
    // the files of the directory written so far
    if name != "xref:"
        && let Some(dir) = dir
    {
        let document = context.read(text);
        let attributes = document.attributes(offset);
        let mut base = context
            .base_dir
            .as_deref()
            .filter(|_| name == "include::")
            .unwrap_or(dir)
            .to_path_buf();
        if name != "include::"
            && let Some(images) = attributes.get("imagesdir")
        {
            base = base.join(images);
        }
        let (sub, _) = written.rsplit_once('/').unwrap_or(("", written));
        let folder = base.join(attributes.substitute(sub));
        directory_entries(&folder, written, context, &mut items);
    }
    // `image:` can go on as `image::`
    items.out.extend(names);
    Value::Array(items.out)
}

/// `:name`: the attributes an entry can set.
fn attribute_entries(range: Value) -> Value {
    let known: Value = serde_json::from_str(ATTRIBUTES).unwrap_or_default();
    known
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, item)| {
            json!({
                "label": item["label"],
                "kind": ATTRIBUTE,
                "documentation": item["description"],
                "filterText": name,
                "insertTextFormat": 2,
                "textEdit": { "range": range, "newText": item["insertText"] },
            })
        })
        .collect()
}

/// `{name`: the attributes set in the document (and given to it), with their values at
/// `offset`, and those Asciidoctor knows.
fn attribute_references(text: &str, context: &Context, offset: usize, mut items: Items) -> Value {
    let document = context.read(text);
    let at = document.attributes(offset);
    for (names, whence) in [
        (entry_names(&document.0.syntax()), "set in this document"),
        (
            context.attributes.iter().map(|(n, _)| n.clone()).collect(),
            "given to this document",
        ),
    ] {
        let names: BTreeSet<String> = names
            .iter()
            .map(|n| n.trim_matches(['!', '@']).to_owned())
            .collect();
        for name in names {
            let value = at.reference(&name).filter(|v| !v.is_empty());
            items.add(&name, ATTRIBUTE, Some(value.unwrap_or(whence)));
        }
    }
    for name in BUILT_IN {
        items.add(name, CONSTANT, Some("built in"));
    }
    for name in [
        "docname",
        "docdir",
        "docfile",
        "docdate",
        "doctime",
        "docdatetime",
        "localdate",
        "localtime",
        "localdatetime",
        "doctitle",
        "author",
        "email",
        "revnumber",
        "revdate",
        "revremark",
    ] {
        let value = at.reference(name).filter(|v| !v.is_empty());
        items.add(name, CONSTANT, Some(value.unwrap_or("built in")));
    }
    Value::Array(items.out)
}

/// The files and the directories of `folder`, after what is `written` of a path up to its
/// last `/`.
fn directory_entries(folder: &Path, written: &str, context: &Context, items: &mut Items) {
    let prefix = &written[..written.rfind('/').map_or(0, |k| k + 1)];
    let mut entries: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || Some(&entry.path()) == context.path.as_ref() {
            continue;
        }
        // the label is the name, what is written before stays
        let is_dir = entry.path().is_dir();
        let label = if is_dir { format!("{name}/") } else { name };
        let written = format!("{prefix}{label}");
        if !items.seen.insert(written.clone()) {
            continue;
        }
        let brackets = if is_dir || items.brackets { "" } else { "[]" };
        items.out.push(json!({
            "label": label,
            "kind": if is_dir { FOLDER } else { FILE },
            "filterText": written,
            "textEdit": { "range": items.range, "newText": format!("{written}{brackets}") },
        }));
    }
}

/// The citation keys of the `.bib` files of the workspace (or of the document's directory).
fn citation_keys(workspace: &Workspace, context: &Context) -> BTreeSet<String> {
    let mut folders = workspace.folders.clone();
    if folders.is_empty() {
        folders.extend(context.dir().map(Path::to_path_buf));
    }
    let mut keys = BTreeSet::new();
    for folder in &folders {
        antora::walk(folder, &mut |file| {
            if file.extension().is_none_or(|e| e != "bib") {
                return;
            }
            let bytes = std::fs::read(file).unwrap_or_default();
            keys.extend(bib_keys(&String::from_utf8_lossy(&bytes)));
        });
    }
    keys
}

/// The keys of the entries of a bibliography (`@article{key,`).
fn bib_keys(text: &str) -> Vec<String> {
    text.split('@')
        .skip(1)
        .filter_map(|entry| {
            let (kind, rest) = entry.split_once(['{', '('])?;
            let kind = kind.trim().to_lowercase();
            if !kind.chars().all(|c| c.is_ascii_alphabetic())
                || matches!(kind.as_str(), "" | "comment" | "string" | "preamble")
            {
                return None;
            }
            let key = rest.split_once(',')?.0.trim();
            (!key.is_empty() && !key.contains(char::is_whitespace)).then(|| key.to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_keys() {
        let rel = |d: &str, f: &str| relative(Path::new(d), Path::new(f));
        assert_eq!(rel("/a/b", "/a/b/c.adoc"), "c.adoc");
        assert_eq!(rel("/a/b", "/a/d/c.adoc"), "../d/c.adoc");
        let bib = "@article{knuth84,\n author = {D. <d@x.org>}\n}\n@string{a = \"b\"}\n@Book(lamport, title=1)\n";
        assert_eq!(bib_keys(bib), ["knuth84", "lamport"]);
    }
}
