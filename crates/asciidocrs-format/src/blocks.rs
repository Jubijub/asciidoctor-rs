//! The rewrites of block syntax: delimiter lengths (AD009), list markers (AD010) and the
//! alignment of table cells (AD011). Each is worked out on the whole tree first, then
//! printed in place of the tokens it replaces.

use std::collections::{HashMap, HashSet};

use asciidocrs_parser::attrlist::AttrList;
use asciidocrs_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidocrs_parser::{SyntaxNode, SyntaxToken, lines};

/// The widest a table may get by aligning its cells; wider, its lines stay as written.
pub(crate) const TABLE_MAX_WIDTH: usize = 120;

fn start(token: &SyntaxToken) -> usize {
    token.text_range().start().into()
}

fn delimiter_tokens(block: &SyntaxNode) -> Vec<SyntaxToken> {
    block
        .children_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|t| t.kind() == DELIMITER)
        .collect()
}

/// The kind of a delimiter line that has a length to choose: the character repeated (`-`,
/// `.`, `=`, `*`, `_`, `+`, `/`), or the first character of a table's (`|`, `,`, `:`, `!`,
/// then `=`); `None` for the open block's `--`, Markdown fences and anything else.
fn delimiter_kind(text: &str) -> Option<(char, usize)> {
    let mut chars = text.chars();
    let first = chars.next()?;
    let len = text.chars().count();
    if "|,:!".contains(first) {
        return (len >= 4 && chars.all(|c| c == '=')).then_some((first, len));
    }
    ("-.=*_+/".contains(first) && len >= 4 && chars.all(|c| c == first)).then_some((first, len))
}

fn delimiter_text(kind: char, len: usize) -> String {
    if "|,:!".contains(kind) {
        format!("{kind}{}", "=".repeat(len - 1))
    } else {
        kind.to_string().repeat(len)
    }
}

/// AD009: the shortest delimiter of each block (by the offset of its two delimiter tokens),
/// where it differs from the one written. Four characters, more when a line of the block's
/// content (a nested block's delimiter, as shortened, included) would read as it: Asciidoctor
/// ends a block at the first line equal to its opening delimiter, whatever is nested.
pub(crate) fn delimiters(root: &SyntaxNode) -> HashMap<usize, String> {
    let mut new: HashMap<usize, String> = HashMap::new();
    // innermost first, so that a block knows the delimiters of those it holds
    let mut blocks: Vec<SyntaxNode> = root
        .descendants()
        .filter(|n| n.kind() == DELIMITED_BLOCK)
        .collect();
    blocks.sort_by_key(|b| std::cmp::Reverse(b.ancestors().count()));
    for block in blocks {
        let delims = delimiter_tokens(&block);
        let [open, close] = delims.as_slice() else {
            continue;
        };
        let text = open.text().trim_end_matches(lines::is_rstrip_char);
        if close.text().trim_end_matches(lines::is_rstrip_char) != text {
            continue;
        }
        let Some((kind, len)) = delimiter_kind(text) else {
            continue;
        };
        // the lines between the delimiters, nested delimiters as they will be printed
        let mut content = String::new();
        let mut inside = false;
        for token in block
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
        {
            if token == *open {
                inside = true;
                continue;
            }
            if token == *close {
                break;
            }
            if inside {
                match new.get(&start(&token)) {
                    Some(text) => content.push_str(text),
                    None => content.push_str(token.text()),
                }
            }
        }
        let taken: HashSet<usize> = content
            .lines()
            .filter_map(|line| delimiter_kind(line.trim_end_matches(lines::is_rstrip_char)))
            .filter(|&(k, _)| k == kind)
            .map(|(_, l)| l)
            .collect();
        let shortest = (4..).find(|l| !taken.contains(l)).unwrap_or(len);
        if shortest != len {
            let text = delimiter_text(kind, shortest);
            new.insert(start(open), text.clone());
            new.insert(start(close), text);
        }
    }
    new
}

/// Whether a list marker is that of an unordered list.
fn unordered(marker: &str) -> bool {
    marker == "-" || marker == "•" || (!marker.is_empty() && marker.chars().all(|c| c == '*'))
}

/// The number of an arabic ordered marker (`3.`).
fn arabic(marker: &str) -> Option<usize> {
    marker.strip_suffix('.')?.parse().ok()
}

/// The markers of the items of a list (their tokens).
fn item_markers(list: &SyntaxNode) -> Vec<SyntaxToken> {
    list.children()
        .filter(|c| c.kind() == LIST_ITEM)
        .filter_map(|item| {
            item.children_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .find(|t| t.kind() == LIST_MARKER)
        })
        .collect()
}

/// The lists a list is nested in, up to the block holding it (a delimited block or a
/// Markdown blockquote starts afresh).
fn enclosing_lists(list: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> {
    list.ancestors()
        .skip(1)
        .take_while(|n| !matches!(n.kind(), DELIMITED_BLOCK | MARKDOWN_QUOTE))
        .filter(|n| n.kind() == LIST)
}

/// Whether a list's attribute lines set `start` (the numbering of `.` markers then follows
/// it, as that of numbers).
fn has_start(list: &SyntaxNode) -> bool {
    list.children()
        .filter(|c| c.kind() == BLOCK_ATTRIBUTE_LINE)
        .filter_map(|line| {
            line.children_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .find(|t| t.kind() == ATTRLIST)
        })
        .any(|list| AttrList::parse(list.text()).get("start").is_some())
}

/// AD010: the canonical marker of each list item (by the offset of its marker), where it
/// differs from the one written. An unordered list takes `*` repeated as deep as it is
/// among the unordered lists it is nested in; an ordered list numbered 1, 2, 3... with no
/// `start`, not nested in another ordered list, takes `.` (its style stays arabic). The
/// markers of other ordered lists stay: the number of dots gives a list its style.
pub(crate) fn list_markers(root: &SyntaxNode) -> HashMap<usize, String> {
    let mut new: HashMap<usize, String> = HashMap::new();
    for list in root.descendants().filter(|n| n.kind() == LIST) {
        let markers = item_markers(&list);
        let Some(first) = markers.first() else {
            continue;
        };
        let marker = if unordered(first.text()) {
            if !markers.iter().all(|m| unordered(m.text())) {
                continue;
            }
            let depth = 1 + enclosing_lists(&list)
                .filter(|l| item_markers(l).first().is_some_and(|m| unordered(m.text())))
                .count();
            "*".repeat(depth)
        } else {
            let numbered = markers
                .iter()
                .enumerate()
                .all(|(k, m)| arabic(m.text()) == Some(k + 1));
            let nested_in_ordered = enclosing_lists(&list).any(|l| {
                item_markers(&l)
                    .first()
                    .is_some_and(|m| m.text().starts_with('.') || arabic(m.text()).is_some())
            });
            if !numbered || nested_in_ordered || has_start(&list) {
                continue;
            }
            ".".to_owned()
        };
        for m in &markers {
            if m.text() != marker {
                new.insert(start(m), marker.clone());
            }
        }
    }
    new
}

/// AD011: the lines of a table with its cells aligned in columns, or `None` to keep them as
/// written. Only a table in the default format and separator whose every line holds a whole
/// row of plain cells (no cell spec, no cell over several lines, no comment) is aligned, and
/// only when no column style keeps the spaces of its cells (`a`, `l`, `v`): Asciidoctor
/// strips the text of a cell, so the spaces added are insignificant. The text returned runs
/// from the first cell to the end of the last (the line terminators and blank lines between
/// rows as written).
pub(crate) fn align_table(block: &SyntaxNode) -> Option<String> {
    let delims = delimiter_tokens(block);
    if delims.len() != 2 || !delims[0].text().starts_with('|') {
        return None;
    }
    for line in block
        .children()
        .filter(|c| c.kind() == BLOCK_ATTRIBUTE_LINE)
    {
        let list = line
            .children_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .find(|t| t.kind() == ATTRLIST)?;
        let list = AttrList::parse(list.text());
        if list.get("separator").is_some() || list.get("format").is_some() {
            return None;
        }
        if list
            .get("cols")
            .is_some_and(|cols| cols.contains(['a', 'l', 'v']))
        {
            return None;
        }
    }
    // the rows: cells (their text) and the line terminators after each line
    let mut rows: Vec<(Vec<String>, String)> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut seen_open = false;
    for element in block.children_with_tokens() {
        match &element {
            SyntaxElement::Token(t) if t.kind() == DELIMITER => {
                if seen_open {
                    break;
                }
                seen_open = true;
            }
            SyntaxElement::Token(t) if t.kind() == NEWLINE && seen_open && row.is_empty() => {
                // a line terminator between the opening delimiter and the first cell
                if !rows.is_empty() {
                    return None;
                }
            }
            SyntaxElement::Node(cell) if cell.kind() == TABLE_CELL => {
                let mut text = String::new();
                for token in cell
                    .descendants_with_tokens()
                    .filter_map(SyntaxElement::into_token)
                {
                    match token.kind() {
                        CELL_SEPARATOR if token.text() == "|" => {}
                        TEXT | WHITESPACE | NEWLINE | ATTRIBUTE_REFERENCE => {
                            text.push_str(token.text())
                        }
                        _ => return None,
                    }
                }
                // a row starts at the start of a line
                if row.is_empty()
                    && !cell
                        .first_token()
                        .and_then(|t| t.prev_token())
                        .is_some_and(|t| t.text().ends_with('\n'))
                {
                    return None;
                }
                let content = text.trim_end_matches(lines::is_rstrip_char);
                let trailing = &text[content.len()..];
                if content.contains('\n') {
                    return None;
                }
                row.push(content.trim_start_matches([' ', '\t']).to_owned());
                if trailing.contains('\n') {
                    let breaks = "\n".repeat(trailing.matches('\n').count());
                    rows.push((std::mem::take(&mut row), breaks));
                }
            }
            SyntaxElement::Node(_) => return None,
            SyntaxElement::Token(t) if seen_open && !matches!(t.kind(), NEWLINE | WHITESPACE) => {
                return None;
            }
            _ => {}
        }
    }
    if !row.is_empty() || rows.is_empty() {
        return None;
    }
    let columns = rows[0].0.len();
    if rows.iter().any(|(cells, _)| cells.len() != columns) {
        return None;
    }
    let widths: Vec<usize> = (0..columns)
        .map(|c| {
            rows.iter()
                .map(|(cells, _)| cells[c].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out = String::new();
    for (cells, breaks) in &rows {
        let mut line = String::new();
        for (c, cell) in cells.iter().enumerate() {
            if c > 0 {
                line.push(' ');
            }
            line.push_str("| ");
            line.push_str(cell);
            line.extend(std::iter::repeat_n(' ', widths[c] - cell.chars().count()));
        }
        let line = line.trim_end();
        if line.chars().count() > TABLE_MAX_WIDTH {
            return None;
        }
        out.push_str(line);
        out.push_str(breaks);
    }
    Some(out)
}
