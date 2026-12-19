//! A formatter for AsciiDoc: it rewrites a document in a consistent style and keeps what it
//! means.
//!
//! It works on the lossless syntax tree of `asciidoc-parser`, which keeps comments,
//! preprocessor directives and the lines they exclude, and changes only what Asciidoctor
//! (Ruby) reads the same either way:
//!
//! * nothing in front matter (`---` or `+++` lines at the top), which stays as it is;
//! * the whitespace at the end of lines (Asciidoctor's reader strips it from every line);
//! * blank lines: none at the start and the end of the document, at most one in a row between
//!   blocks and list items, and one between two blocks that touch (in the document, a
//!   section or a compound delimited block), a callout list under its block aside;
//! * headings: the `=` form (`== Title`) for setext (underlined) and Markdown (`##`) titles,
//!   one space after the marker, no closing marker (a setext document title stays: it turns
//!   on `compat-mode`);
//! * prose (paragraphs and the text of list items): wrapped at the line width, one sentence
//!   per line, on one line, or kept as written ([`ProseWrap`]). A line is never broken where
//!   the new line would start or end like other syntax (a list marker, a delimiter, a block
//!   attribute line, a hard line break...).
//!
//! Every result is checked: the document it gives must have the same semantic model as the
//! source (bar the source locations and the whitespace in prose), and the same verbatim
//! content. When wrapping the prose breaks that, the prose is kept as written; when that is
//! not enough either, [`format`] gives an error and the source must be left as it is.

pub mod config;
mod verify;
mod wrap;

use asciidoc_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidoc_parser::{Attributes, SyntaxKind, SyntaxNode, lines, parse_document};

pub use verify::equivalent;

/// How the formatter lays out prose (the text of paragraphs and list items).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProseWrap {
    /// Fill the lines up to the line width.
    #[default]
    Wrap,
    /// Keep the lines as written.
    Keep,
    /// One sentence per line.
    Sentence,
    /// Each paragraph on one line.
    Never,
}

/// The formatting options.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// The width prose is wrapped at, in characters.
    pub line_width: usize,
    pub prose_wrap: ProseWrap,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            line_width: 80,
            prose_wrap: ProseWrap::Wrap,
        }
    }
}

/// A formatted document.
#[derive(Debug, Clone, PartialEq)]
pub struct Formatted {
    pub text: String,
    /// Whether the prose was kept as written because wrapping it would have changed the
    /// document.
    pub prose_kept: bool,
}

/// Why a document could not be formatted.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The formatted document would not mean the same as the source: a bug of the formatter.
    /// `detail` shows where they part.
    NotEquivalent { detail: String },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotEquivalent { detail } => write!(
                f,
                "formatting would change the document (left as it is): {detail}"
            ),
        }
    }
}

impl std::error::Error for Error {}

/// Formats `src`, checking that the result means the same. Front matter (lines between
/// `---` or `+++` lines at the top, which `skip-front-matter` skips) stays as it is.
pub fn format(src: &str, options: &Options) -> Result<Formatted, Error> {
    let (body, _) = asciidoc_parser::include::skip_front_matter(src);
    if body.len() < src.len() {
        let front = &src[..src.len() - body.len()];
        let formatted = format_body(body, options)?;
        return Ok(Formatted {
            text: format!("{front}{}", formatted.text),
            ..formatted
        });
    }
    format_body(src, options)
}

fn format_body(src: &str, options: &Options) -> Result<Formatted, Error> {
    let text = format_unchecked(src, options);
    if text == src {
        return Ok(Formatted {
            text,
            prose_kept: false,
        });
    }
    match verify::equivalent(src, &text) {
        Ok(()) => Ok(Formatted {
            text,
            prose_kept: false,
        }),
        Err(detail) if options.prose_wrap != ProseWrap::Keep => {
            let keep = Options {
                prose_wrap: ProseWrap::Keep,
                ..options.clone()
            };
            let text = format_unchecked(src, &keep);
            match verify::equivalent(src, &text) {
                Ok(()) => Ok(Formatted {
                    text,
                    prose_kept: true,
                }),
                Err(_) => Err(Error::NotEquivalent { detail }),
            }
        }
        Err(detail) => Err(Error::NotEquivalent { detail }),
    }
}

/// Formats `src` without checking the result.
pub fn format_unchecked(src: &str, options: &Options) -> String {
    let parse = parse_document(src, Attributes::with_defaults());
    let mut printer = Printer {
        out: String::with_capacity(src.len()),
        options,
        // `hardbreaks` keeps the line breaks of paragraphs (an option of a block, or the
        // `hardbreaks-option` attribute of the document)
        wrap: options.prose_wrap != ProseWrap::Keep && !src.contains("hardbreaks"),
    };
    printer.node(&parse.syntax());
    finish(&printer.out, src)
}

/// The end of formatting: no whitespace at the end of lines, nor blank lines at the end of
/// the document, which ends with a line terminator; the line terminators of the source
/// (`\r\n` if its first line has one).
fn finish(out: &str, src: &str) -> String {
    let mut text = String::with_capacity(out.len());
    for line in out.split('\n') {
        text.push_str(line.trim_end_matches(lines::is_rstrip_char));
        text.push('\n');
    }
    let trimmed = text.trim_end_matches('\n').len();
    text.truncate(trimmed);
    if !text.is_empty() {
        text.push('\n');
    }
    let crlf = src.find('\n').is_some_and(|k| src[..k].ends_with('\r'));
    if crlf {
        text.replace('\n', "\r\n")
    } else {
        text
    }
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

/// Whether a node is a block in a list of blocks.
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

/// Whether a delimited block holds blocks (example, sidebar, quote, open, admonition), not
/// verbatim lines or table cells.
fn is_compound(node: &SyntaxNode) -> bool {
    let delimiter = node
        .children_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .find(|t| t.kind() == DELIMITER);
    let Some(delimiter) = delimiter else {
        return false;
    };
    let text = delimiter.text().trim_end_matches(lines::is_rstrip_char);
    let compound = text == "--" || text.starts_with(['=', '*', '_']);
    compound
        && !node
            .children()
            .any(|c| matches!(c.kind(), VERBATIM_CONTENT | TABLE_CELL))
}

struct Printer<'o> {
    out: String,
    options: &'o Options,
    /// Whether prose may be rewrapped.
    wrap: bool,
}

impl Printer<'_> {
    fn element(&mut self, element: SyntaxElement) {
        match element {
            SyntaxElement::Token(token) => self.out.push_str(token.text()),
            SyntaxElement::Node(node) => self.node(&node),
        }
    }

    fn children(&mut self, node: &SyntaxNode) {
        for element in node.children_with_tokens() {
            self.element(element);
        }
    }

    fn node(&mut self, node: &SyntaxNode) {
        match node.kind() {
            DOCUMENT | SECTION => self.blocks(node, true),
            DELIMITED_BLOCK if is_compound(node) => self.blocks(node, true),
            LIST | LIST_ITEM => self.blocks(node, false),
            DOCUMENT_TITLE | SECTION_TITLE | DISCRETE_HEADING => self.heading(node),
            PARAGRAPH => self.paragraph(node),
            _ => self.children(node),
        }
    }

    /// Whether the output ends with a blank line (or is empty: the start of the document).
    fn at_blank_line(&self) -> bool {
        let blank = |c: char| c == ' ' || c == '\t' || c == '\r';
        let text = self.out.trim_end_matches(blank);
        if text.is_empty() {
            return true;
        }
        let Some(body) = text.strip_suffix('\n') else {
            return false;
        };
        let body = body.trim_end_matches(blank);
        body.is_empty() || body.ends_with('\n')
    }

    /// The children of a node holding blocks: at most one blank line in a row, and with
    /// `separate`, one between two blocks that touch.
    fn blocks(&mut self, node: &SyntaxNode, separate: bool) {
        let mut after_block = false;
        let mut elements = node.children_with_tokens().peekable();
        while let Some(element) = elements.next() {
            match &element {
                SyntaxElement::Token(token) => match token.kind() {
                    NEWLINE if self.at_blank_line() => {}
                    // a line of whitespace only (the whitespace in front of something on
                    // the same line stays)
                    WHITESPACE
                        if elements.peek().is_none_or(|next| {
                            next.as_token().is_some_and(|t| t.kind() == NEWLINE)
                        }) => {}
                    NEWLINE | WHITESPACE => self.out.push_str(token.text()),
                    _ => {
                        self.out.push_str(token.text());
                        after_block = false;
                    }
                },
                SyntaxElement::Node(child) => {
                    let kind = child.kind();
                    if separate
                        && is_block(kind)
                        && !is_callout_list(child)
                        && after_block
                        && self.out.ends_with('\n')
                        && !self.at_blank_line()
                    {
                        self.out.push('\n');
                    }
                    if kind == INLINES && node.kind() == LIST_ITEM && self.wrap {
                        self.prose(child);
                    } else {
                        self.node(child);
                    }
                    after_block =
                        is_block(kind) || matches!(kind, HEADER | SECTION_TITLE | DOCUMENT_TITLE);
                }
            }
        }
    }

    /// A title in the `=` form: the marker for its level, one space, the title.
    fn heading(&mut self, node: &SyntaxNode) {
        let tokens = || {
            node.children_with_tokens()
                .filter_map(SyntaxElement::into_token)
        };
        let underline = tokens().find(|t| t.kind() == HEADING_UNDERLINE);
        let level = match &underline {
            Some(underline) => lines::setext_level(underline.text()),
            None => tokens()
                .find(|t| t.kind() == HEADING_MARKER)
                .map(|m| m.text().len() - 1),
        };
        let title = node.children().find(|c| c.kind() == INLINES);
        let (Some(level), Some(title)) = (level, title) else {
            return self.children(node);
        };
        // a setext title that ends like a closing marker would lose it in the `=` form; a
        // setext document title turns on `compat-mode` (`Parser.parse_document_header`)
        let text = title.text().to_string();
        if underline.is_some()
            && (text.ends_with('=')
                || text.ends_with('#')
                || level > 5
                || node.kind() == DOCUMENT_TITLE)
        {
            return self.children(node);
        }
        let marker = "=".repeat(level + 1);
        let mut seen_title = false;
        for element in node.children_with_tokens() {
            if seen_title {
                // the closing marker, or the line break and the underline of a setext title
                continue;
            }
            match &element {
                SyntaxElement::Token(t) if t.kind() == HEADING_MARKER => {
                    self.out.push_str(&marker);
                    self.out.push(' ');
                }
                SyntaxElement::Token(t) if t.kind() == WHITESPACE => {}
                SyntaxElement::Node(n) if n.kind() == INLINES => {
                    if underline.is_some() {
                        self.out.push_str(&marker);
                        self.out.push(' ');
                    }
                    self.children(n);
                    seen_title = true;
                }
                _ => self.element(element),
            }
        }
    }

    fn paragraph(&mut self, node: &SyntaxNode) {
        let wrap = self.wrap && wrappable(node);
        for element in node.children_with_tokens() {
            match &element {
                SyntaxElement::Node(n) if n.kind() == INLINES && wrap => self.prose(n),
                _ => self.element(element),
            }
        }
    }

    /// Prose, laid out as the options say if that keeps it prose.
    fn prose(&mut self, inlines: &SyntaxNode) {
        let line_start = self.out.rfind('\n').map_or(0, |k| k + 1);
        let column = self.out[line_start..].chars().count();
        match wrap::lay_out(inlines, column, self.options) {
            Some(text) => self.out.push_str(&text),
            None => self.children(inlines),
        }
    }
}

/// Whether the text of a paragraph is prose: no style of its attribute lines keeps its line
/// breaks (`verse`, `literal`, `listing`, `source`, `pass`, `stem`...), nor the `hardbreaks`
/// option.
fn wrappable(paragraph: &SyntaxNode) -> bool {
    const PROSE: &[&str] = &[
        "",
        "normal",
        "abstract",
        "partintro",
        "NOTE",
        "TIP",
        "IMPORTANT",
        "WARNING",
        "CAUTION",
        "sidebar",
        "example",
        "quote",
    ];
    paragraph
        .children()
        .filter(|c| c.kind() == BLOCK_ATTRIBUTE_LINE)
        .all(|line| {
            let attrlist = line
                .children_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .find(|t| t.kind() == ATTRLIST)
                .map(|t| t.text().to_string())
                .unwrap_or_default();
            let first = attrlist.split(',').next().unwrap_or("").trim();
            // the style is what comes before the `#id`, `.role` and `%option` shorthands
            let style = first
                .split(['#', '.', '%'])
                .next()
                .unwrap_or("")
                .trim_matches(['"', '\'']);
            // a named attribute isn't a style
            let style = if style.contains('=') { "" } else { style };
            PROSE.contains(&style)
        })
}

#[cfg(test)]
mod tests;
