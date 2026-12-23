//! What the formatter and the linter ask of the syntax tree, the same way.

use asciidocrs_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidocrs_parser::{SyntaxKind, SyntaxNode, SyntaxToken, lines};

/// The tokens that are children of a node.
pub fn child_tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> {
    node.children_with_tokens()
        .filter_map(SyntaxElement::into_token)
}

/// The first token of a kind among the children of a node.
pub fn child_token(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxToken> {
    child_tokens(node).find(|t| t.kind() == kind)
}

/// The markers of the items of a list (their tokens).
pub fn item_markers(list: &SyntaxNode) -> Vec<SyntaxToken> {
    list.children()
        .filter(|c| c.kind() == LIST_ITEM)
        .filter_map(|item| child_token(&item, LIST_MARKER))
        .collect()
}

/// Whether a node is a callout list (`<1> ...`), which sits right under its verbatim block.
pub fn is_callout_list(node: &SyntaxNode) -> bool {
    node.kind() == LIST
        && node
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .find(|t| t.kind() == LIST_MARKER)
            .is_some_and(|m| m.text().starts_with('<'))
}

/// Whether a node is a block in a list of blocks.
pub fn is_block(kind: SyntaxKind) -> bool {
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

/// Whether a delimited block holds blocks (example, sidebar, quote, open, admonition), not
/// verbatim lines or table cells.
pub fn is_compound(node: &SyntaxNode) -> bool {
    let Some(delimiter) = child_token(node, DELIMITER) else {
        return false;
    };
    let text = delimiter.text().trim_end_matches(lines::is_rstrip_char);
    (text == "--" || text.starts_with(['=', '*', '_']))
        && !node
            .children()
            .any(|c| matches!(c.kind(), VERBATIM_CONTENT | TABLE_CELL))
}
