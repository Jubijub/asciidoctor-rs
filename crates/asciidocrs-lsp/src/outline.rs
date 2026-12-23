//! The outline of a document, the symbols of the workspace, the folding ranges.

use std::collections::HashMap;

use asciidocrs_parser::syntax::SyntaxKind::*;
use asciidocrs_parser::{Attributes, SyntaxNode, parse_document};
use serde_json::{Value, json};

use crate::text::{LineIndex, path_to_uri};
use crate::workspace::Workspace;

/// The text of a title node (its inlines), as written.
pub fn title_text(title: &SyntaxNode) -> String {
    title
        .children()
        .find(|c| c.kind() == INLINES)
        .map_or_else(|| title.text().to_string(), |t| t.text().to_string())
        .trim()
        .to_owned()
}

pub fn range(node: &SyntaxNode) -> (usize, usize) {
    let range = node.text_range();
    (range.start().into(), range.end().into())
}

/// The symbols of the workspace (`workspace/symbol`): the titles of its documents and of
/// their sections that contain `query`.
pub fn workspace_symbols(
    workspace: &Workspace,
    open: &HashMap<String, String>,
    query: &str,
    utf8: bool,
) -> Value {
    let query = query.to_lowercase();
    let mut out = Vec::new();
    for (path, defines) in workspace.documents(open) {
        let mut index = None;
        for (name, (start, end)) in &defines.titles {
            if !name.to_lowercase().contains(&query) {
                continue;
            }
            let index = index.get_or_insert_with(|| LineIndex::new(&defines.text, utf8));
            out.push(json!({
                "name": name,
                "kind": 15,
                "location": { "uri": path_to_uri(&path), "range": index.range(*start, *end) },
                "containerName": path.file_name().map(|n| n.to_string_lossy().into_owned()),
            }));
        }
    }
    Value::Array(out)
}

/// The outline: the document title, then the sections and their subsections.
pub fn symbols(text: &str, index: &LineIndex) -> Value {
    fn sections(node: &SyntaxNode, index: &LineIndex) -> Vec<Value> {
        node.children()
            .filter(|c| c.kind() == SECTION)
            .filter_map(|section| {
                let title = section.children().find(|c| c.kind() == SECTION_TITLE)?;
                let (s, _) = range(&section);
                let (ts, te) = range(&title);
                // a section's range ends with its last line, not after it
                let e = s + section.text().to_string().trim_end().len().max(1);
                Some(json!({
                    "name": title_text(&title),
                    "kind": 15,
                    "range": index.range(s, e.max(te)),
                    "selectionRange": index.range(ts, te),
                    "children": sections(&section, index),
                }))
            })
            .collect()
    }
    let root = parse_document(text, Attributes::with_defaults()).syntax();
    let mut out = Vec::new();
    if let Some(title) = root.descendants().find(|n| n.kind() == DOCUMENT_TITLE) {
        let (s, e) = range(&title);
        out.push(json!({
            "name": title_text(&title),
            "kind": 1,
            "range": index.range(s, e),
            "selectionRange": index.range(s, e),
        }));
    }
    out.extend(sections(&root, index));
    Value::Array(out)
}

/// The folding ranges: sections (from their title to their end), delimited blocks, runs of
/// comment lines.
pub fn folding(text: &str, index: &LineIndex) -> Value {
    let root = parse_document(text, Attributes::with_defaults()).syntax();
    let line = |offset: usize| index.position(offset)["line"].as_u64().unwrap_or(0);
    let mut ranges = Vec::new();
    for node in root.descendants() {
        if !matches!(node.kind(), SECTION | DELIMITED_BLOCK) {
            continue;
        }
        let (start, end) = range(&node);
        let body = text[start..end].trim_end();
        let (first, last) = (line(start), line(start + body.len()));
        if last > first {
            let kind = if node.kind() == DELIMITED_BLOCK
                && node.text().to_string().trim_start().starts_with("////")
            {
                "comment"
            } else {
                "region"
            };
            ranges.push(json!({ "startLine": first, "endLine": last, "kind": kind }));
        }
    }
    // runs of line comments
    let mut run: Option<(usize, usize)> = None;
    // an empty line after the last one ends a run at the end of the document
    for (k, l) in text.lines().chain([""]).enumerate() {
        let comment = l.starts_with("//") && !l.starts_with("////");
        match (&mut run, comment) {
            (Some((_, end)), true) => *end = k,
            (None, true) => run = Some((k, k)),
            (Some((s, e)), false) => {
                if e > s {
                    ranges.push(json!({ "startLine": s, "endLine": e, "kind": "comment" }));
                }
                run = None;
            }
            (None, false) => {}
        }
    }
    Value::Array(ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_runs_fold_to_the_end_of_the_document() {
        let text = "text\n\n// one\n// two\n// three";
        let ranges = folding(text, &LineIndex::new(text, true));
        assert_eq!(
            ranges,
            json!([{ "startLine": 2, "endLine": 4, "kind": "comment" }])
        );
    }
}
