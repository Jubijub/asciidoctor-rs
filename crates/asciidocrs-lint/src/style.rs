//! The style rules (`AD0xx`), on the syntax tree of the file alone.

use asciidocrs_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidocrs_parser::{Attributes, SyntaxKind, SyntaxNode, lines, parse_document};
use rowan::TextSize;

use crate::{Finding, Settings};

pub(crate) fn check(src: &str, settings: &Settings, found: &mut Vec<Finding>) {
    trailing_whitespace(src, found);
    edges(src, found);
    let parse = parse_document(src, Attributes::with_defaults());
    let root = parse.syntax();
    for node in root.descendants() {
        match node.kind() {
            DOCUMENT | SECTION => blocks(src, &node, true, found),
            DELIMITED_BLOCK if is_compound(&node) => blocks(src, &node, true, found),
            LIST | LIST_ITEM => blocks(src, &node, false, found),
            SECTION_TITLE | DISCRETE_HEADING | DOCUMENT_TITLE => heading(&node, found),
            _ => {}
        }
    }
    // AD009, AD010, AD011: what the formatter changes for them
    for change in asciidocrs_format::changes(src, &asciidocrs_format::Options::default()) {
        found.push(Finding::new(
            change.code,
            change.start,
            change.end,
            change.message,
        ));
    }
    if settings.on("AD007") {
        long_lines(src, &root, settings.line_width, found);
    }
}

fn start(node: &SyntaxNode) -> usize {
    node.text_range().start().into()
}

/// The text of a line without its terminator, from the offset of its start.
fn line_at(src: &str, start: usize) -> &str {
    let end = src[start..].find('\n').map_or(src.len(), |k| start + k);
    src[start..end].trim_end_matches('\r')
}

fn is_blank(line: &str) -> bool {
    line.trim_end_matches(lines::is_rstrip_char).is_empty()
}

/// The start of the line before the line starting at `start`, if any.
fn previous_line_start(src: &str, start: usize) -> Option<usize> {
    let before = src[..start].strip_suffix('\n')?;
    Some(before.rfind('\n').map_or(0, |k| k + 1))
}

/// AD001: whitespace at the end of lines.
fn trailing_whitespace(src: &str, found: &mut Vec<Finding>) {
    let mut start = 0;
    for line in src.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').unwrap_or(body);
        let trimmed = body.trim_end_matches(lines::is_rstrip_char);
        if trimmed.len() < body.len() {
            found.push(Finding::new(
                "AD001",
                start + trimmed.len(),
                start + body.len(),
                "Trailing whitespace",
            ));
        }
        start += line.len();
    }
}

/// AD005 and AD006: blank lines at the start or the end, no final line terminator.
fn edges(src: &str, found: &mut Vec<Finding>) {
    if src.trim_end_matches(lines::is_rstrip_char).is_empty() {
        return;
    }
    let first = src.split_inclusive('\n').next().unwrap_or("");
    if is_blank(first) {
        let content = src.len() - src.trim_start_matches(lines::is_rstrip_char).len();
        let end = src[..content].rfind('\n').map_or(0, |k| k + 1);
        found.push(Finding::new(
            "AD005",
            0,
            end,
            "Blank lines at the start of the document",
        ));
    }
    let content_end = src.trim_end_matches(lines::is_rstrip_char).len();
    let after = &src[content_end..];
    if after.matches('\n').count() > 1 {
        let blank_start = content_end + after.find('\n').map_or(0, |k| k + 1);
        found.push(Finding::new(
            "AD005",
            blank_start,
            src.len(),
            "Blank lines at the end of the document",
        ));
    }
    if !src.ends_with('\n') {
        found.push(Finding::new(
            "AD006",
            src.len(),
            src.len(),
            "No line terminator at the end of the document",
        ));
    }
}

/// Whether a delimited block holds blocks (example, sidebar, quote, open), not verbatim
/// lines or table cells.
fn is_compound(node: &SyntaxNode) -> bool {
    let Some(delimiter) = node
        .children_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .find(|t| t.kind() == DELIMITER)
    else {
        return false;
    };
    let text = delimiter.text().trim_end_matches(lines::is_rstrip_char);
    (text == "--" || text.starts_with(['=', '*', '_']))
        && !node
            .children()
            .any(|c| matches!(c.kind(), VERBATIM_CONTENT | TABLE_CELL))
}

/// Whether a node is a callout list (`<1> ...`), which sits right under its verbatim block.
fn is_callout_list(node: &SyntaxNode) -> bool {
    node.kind() == LIST
        && node
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .find(|t| t.kind() == LIST_MARKER)
            .is_some_and(|m| m.text().starts_with('<'))
}

fn is_block(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        PARAGRAPH
            | LITERAL_PARAGRAPH
            | MARKDOWN_QUOTE
            | QUOTED_PARAGRAPH
            | DELIMITED_BLOCK
            | LIST
            | THEMATIC_BREAK
            | PAGE_BREAK
            | BLOCK_MACRO
            | SECTION
            | DISCRETE_HEADING
    )
}

/// AD002 and AD003: in a node holding blocks, blank lines in a row, and (with `separate`)
/// blocks that touch.
fn blocks(src: &str, node: &SyntaxNode, separate: bool, found: &mut Vec<Finding>) {
    let mut after_block = false;
    for element in node.children_with_tokens() {
        match &element {
            SyntaxElement::Token(token) => {
                let offset: usize = token.text_range().start().into();
                if token.kind() == NEWLINE {
                    let line_start = src[..offset].rfind('\n').map_or(0, |k| k + 1);
                    let blank = is_blank(&src[line_start..offset]);
                    let previous_blank = previous_line_start(src, line_start)
                        .is_some_and(|p| is_blank(line_at(src, p)));
                    // blank lines at the edges of the document are AD005's
                    let edge = src[..line_start]
                        .trim_end_matches(lines::is_rstrip_char)
                        .is_empty()
                        || src[offset..]
                            .trim_end_matches(lines::is_rstrip_char)
                            .is_empty();
                    if blank && previous_blank && !edge {
                        found.push(Finding::new(
                            "AD002",
                            line_start,
                            offset + 1,
                            "More than one blank line in a row",
                        ));
                    }
                } else if !matches!(token.kind(), WHITESPACE) {
                    after_block = false;
                }
            }
            SyntaxElement::Node(child) => {
                let kind = child.kind();
                let offset = start(child);
                if separate
                    && is_block(kind)
                    && !is_callout_list(child)
                    && after_block
                    && previous_line_start(src, offset).is_some_and(|p| !is_blank(line_at(src, p)))
                {
                    found.push(Finding::new(
                        "AD003",
                        offset,
                        offset + line_at(src, offset).len(),
                        "No blank line between this block and the one before",
                    ));
                }
                after_block =
                    is_block(kind) || matches!(kind, HEADER | SECTION_TITLE | DOCUMENT_TITLE);
            }
        }
    }
}

/// AD004: a title not in the `== Title` form.
fn heading(node: &SyntaxNode, found: &mut Vec<Finding>) {
    let tokens: Vec<_> = node
        .children_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .collect();
    let markers: Vec<_> = tokens
        .iter()
        .filter(|t| t.kind() == HEADING_MARKER)
        .collect();
    let setext = tokens.iter().any(|t| t.kind() == HEADING_UNDERLINE);
    let message = if setext {
        // a setext document title turns on `compat-mode`: changing it changes the document
        (node.kind() != DOCUMENT_TITLE)
            .then_some("Setext (underlined) section title: write it as `== Title`")
    } else if markers.first().is_some_and(|m| m.text().starts_with('#')) {
        Some("Markdown-style heading: write it as `== Title`")
    } else if markers.len() > 1 {
        Some("Closing marker after the title")
    } else if markers.first().is_some_and(|m| {
        m.next_sibling_or_token()
            .and_then(SyntaxElement::into_token)
            .is_some_and(|w| w.kind() == WHITESPACE && w.text() != " ")
    }) {
        Some("More than one space after the heading marker")
    } else {
        None
    };
    if let Some(message) = message {
        let title = node
            .children()
            .find(|c| c.kind() == INLINES)
            .map_or(node.text_range(), |t| t.text_range());
        let start = markers
            .first()
            .map_or(title.start(), |m| m.text_range().start());
        found.push(Finding::new(
            "AD004",
            start.into(),
            title.end().into(),
            message,
        ));
    }
}

/// AD007: lines of prose (the text of paragraphs and list items) longer than `width`, which
/// could break (holding a space).
fn long_lines(src: &str, root: &SyntaxNode, width: usize, found: &mut Vec<Finding>) {
    let mut start = 0;
    for line in src.split_inclusive('\n') {
        let body = line.trim_end_matches(lines::is_rstrip_char);
        let at = start;
        start += line.len();
        if body.chars().count() <= width || !body.trim().contains(' ') {
            continue;
        }
        let Some(token) = root
            .token_at_offset(TextSize::from(at as u32))
            .right_biased()
        else {
            continue;
        };
        let prose = token.parent_ancestors().any(|n| {
            n.kind() == INLINES
                && n.parent()
                    .is_some_and(|p| matches!(p.kind(), PARAGRAPH | LIST_ITEM))
        }) || token.parent().is_some_and(|p| p.kind() == LIST_ITEM);
        if prose {
            let cut = body
                .char_indices()
                .nth(width)
                .map_or(body.len(), |(k, _)| k);
            found.push(Finding::new(
                "AD007",
                at + cut,
                at + body.len(),
                format!(
                    "Line of {} characters, longer than {width}",
                    body.chars().count()
                ),
            ));
        }
    }
}
