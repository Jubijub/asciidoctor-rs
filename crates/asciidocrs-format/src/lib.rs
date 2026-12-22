//! A formatter for AsciiDoc: it rewrites a document in a consistent style and keeps what it
//! means.
//!
//! It works on the lossless syntax tree of `asciidocrs-parser`, which keeps comments,
//! preprocessor directives and the lines they exclude, and changes only what Asciidoctor
//! (Ruby) reads the same either way:
//!
//! * nothing in front matter (`---` or `+++` lines at the top), which stays as it is, nor
//!   between `// asciidocrs-format off` and `// asciidocrs-format on` lines;
//! * AD001: the whitespace at the end of lines (Asciidoctor's reader strips it from every
//!   line);
//! * AD002, AD003, AD005, AD006: blank lines: at most one in a row between blocks and list
//!   items, one between two blocks that touch (in the document, a section or a compound
//!   delimited block; a callout list under its block aside), none at the start and the end
//!   of the document, which ends with a line terminator;
//! * AD004: headings: the `=` form (`== Title`) for setext (underlined) and Markdown (`##`)
//!   titles, one space after the marker, no closing marker (a setext document title stays:
//!   it turns on `compat-mode`);
//! * AD009, AD010, AD011: delimiters as short as they can be, canonical list markers, the
//!   cells of tables aligned (see [`blocks`]);
//! * prose (paragraphs and the text of list items): wrapped at the line width, one sentence
//!   per line, on one line, or kept as written ([`ProseWrap`]). A line is never broken where
//!   the new line would start or end like other syntax (a list marker, a delimiter, a block
//!   attribute line, a hard line break...).
//!
//! A document whose delimiters are out of step (see [`fences`]) is an error, and left as it is.
//!
//! Every result is checked: the document it gives must have the same semantic model as the
//! source (bar the source locations and the whitespace in prose), and the same verbatim
//! content. When wrapping the prose breaks that, the prose is kept as written; when that is
//! not enough either, [`format`] gives an error and the source must be left as it is.

mod blocks;
pub mod config;
pub mod fences;
pub mod rules;
mod verify;
mod wrap;

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use asciidocrs_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidocrs_parser::{Attributes, SyntaxKind, SyntaxNode, SyntaxToken, lines, parse_document};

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
    /// The codes of the rules ([`rules::RULES`]) whose changes are not made.
    pub disabled: BTreeSet<&'static str>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            line_width: 80,
            prose_wrap: ProseWrap::Wrap,
            disabled: BTreeSet::new(),
        }
    }
}

impl Options {
    fn on(&self, code: &str) -> bool {
        !self.disabled.contains(code)
    }
}

/// A change the formatter makes for a rule, in the source (as the linter reports it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub code: &'static str,
    /// Its range in the source, in bytes.
    pub start: usize,
    pub end: usize,
    pub message: String,
}

/// The changes of the rules AD009, AD010 and AD011 that formatting `src` makes (front
/// matter aside), unchecked.
pub fn changes(src: &str, options: &Options) -> Vec<Change> {
    let (body, _) = asciidocrs_parser::include::skip_front_matter(src);
    let front = src.len() - body.len();
    let mut printer = Printer::new(body, options);
    printer.node(&printer.root.clone());
    printer
        .changes
        .into_iter()
        .map(|c| Change {
            start: c.start + front,
            end: c.end + front,
            ..c
        })
        .collect()
}

/// A formatted document.
#[derive(Debug, Clone, PartialEq)]
pub struct Formatted {
    pub text: String,
    /// Whether the prose was kept as written because wrapping it would have changed the
    /// document.
    pub prose_kept: bool,
    /// Whether the delimiters, list markers and tables (AD009, AD010, AD011) were also kept
    /// as written, for the same reason.
    pub blocks_kept: bool,
}

/// Why a document could not be formatted.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The formatted document would not mean the same as the source: a bug of the formatter.
    /// `detail` shows where they part.
    NotEquivalent { detail: String },
    /// A delimiter is missing or extra: the blocks after it are not those that were meant, so
    /// laying them out would add to the mess. `message` tells where (the rule AD106).
    OutOfStep { line: usize, message: String },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotEquivalent { detail } => write!(
                f,
                "formatting would change the document (left as it is): {detail}"
            ),
            Error::OutOfStep { line, message } => {
                write!(f, "line {line}: {message} (left as it is)")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Formats `src`, checking that the result means the same. Front matter (lines between
/// `---` or `+++` lines at the top, which `skip-front-matter` skips) stays as it is.
pub fn format(src: &str, options: &Options) -> Result<Formatted, Error> {
    if options.on("AD106")
        && let Some(place) = fences::out_of_step(src).into_iter().next()
    {
        return Err(Error::OutOfStep {
            line: src[..place.start].matches('\n').count() + 1,
            message: place.message,
        });
    }
    let (body, _) = asciidocrs_parser::include::skip_front_matter(src);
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
    // the options, then the prose kept as written, then the block rewrites left out too
    let keep = Options {
        prose_wrap: ProseWrap::Keep,
        ..options.clone()
    };
    let mut bare = keep.clone();
    bare.disabled.extend(["AD009", "AD010", "AD011"]);
    let mut first_error = None;
    for (k, attempt) in [options, &keep, &bare].into_iter().enumerate() {
        if k == 1 && options.prose_wrap == ProseWrap::Keep {
            continue;
        }
        let text = format_unchecked(src, attempt);
        let checked = if text == src {
            Ok(())
        } else {
            verify::equivalent(src, &text)
        };
        match checked {
            Ok(()) => {
                return Ok(Formatted {
                    text,
                    prose_kept: k > 0 && options.prose_wrap != ProseWrap::Keep,
                    blocks_kept: k == 2,
                });
            }
            Err(detail) => {
                first_error.get_or_insert(detail);
            }
        }
    }
    Err(Error::NotEquivalent {
        detail: first_error.unwrap_or_default(),
    })
}

/// Formats `src` without checking the result.
pub fn format_unchecked(src: &str, options: &Options) -> String {
    let mut printer = Printer::new(src, options);
    printer.node(&printer.root.clone());
    if let Some(start) = printer.raw_start.take() {
        // a region turned off and never on again runs to the end
        printer.raw.push(start..printer.out.len());
    }
    finish(&printer.out, &printer.raw, src, options)
}

/// The end of formatting: no whitespace at the end of lines (AD001), no blank lines at the
/// end of the document (AD005), which ends with a line terminator (AD006), the lines turned
/// off (`raw`) aside; the line terminators of the source (`\r\n` if its first line has one).
fn finish(out: &str, raw: &[Range<usize>], src: &str, options: &Options) -> String {
    let mut text = String::with_capacity(out.len());
    let mut at = 0;
    let lines: Vec<&str> = out.split('\n').collect();
    for (k, line) in lines.iter().enumerate() {
        let kept = raw.iter().any(|r| r.contains(&at));
        if options.on("AD001") && !kept {
            text.push_str(line.trim_end_matches(lines::is_rstrip_char));
        } else {
            text.push_str(line);
        }
        if k + 1 < lines.len() {
            text.push('\n');
        }
        at += line.len() + 1;
    }
    let ends_raw = raw
        .iter()
        .any(|r| r.end >= out.len() && r.start < out.len());
    if options.on("AD005") && !ends_raw {
        let had_newline = text.ends_with('\n');
        let trimmed = text
            .trim_end_matches(|c: char| c == '\n' || (options.on("AD001") && c == ' '))
            .len();
        text.truncate(trimmed);
        if had_newline && !text.is_empty() {
            text.push('\n');
        }
    }
    if options.on("AD006") && !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    let crlf = src.find('\n').is_some_and(|k| src[..k].ends_with('\r'));
    if crlf {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text
    }
}

/// Whether a comment turns formatting off or on: `// asciidocrs-format off`, `on`.
fn toggle(comment: &str) -> Option<bool> {
    let body = comment.trim().strip_prefix("//")?.trim();
    match body {
        "asciidocrs-format off" => Some(false),
        "asciidocrs-format on" => Some(true),
        _ => None,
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
    root: SyntaxNode,
    out: String,
    options: &'o Options,
    /// Whether prose may be rewrapped.
    wrap: bool,
    /// The new text of delimiter (AD009) and list marker (AD010) tokens, by their offset.
    replace: HashMap<usize, (&'static str, String)>,
    /// Whether formatting is turned off (`// asciidocrs-format off`), and where in `out` it
    /// was; the ranges of `out` printed as written.
    off: bool,
    raw_start: Option<usize>,
    raw: Vec<Range<usize>>,
    changes: Vec<Change>,
}

impl<'o> Printer<'o> {
    fn new(src: &str, options: &'o Options) -> Printer<'o> {
        let root = parse_document(src, Attributes::with_defaults()).syntax();
        let mut replace = HashMap::new();
        if options.on("AD009") {
            for (offset, text) in blocks::delimiters(&root) {
                replace.insert(offset, ("AD009", text));
            }
        }
        if options.on("AD010") {
            for (offset, text) in blocks::list_markers(&root) {
                replace.insert(offset, ("AD010", text));
            }
        }
        Printer {
            root,
            out: String::with_capacity(src.len()),
            options,
            // `hardbreaks` keeps the line breaks of paragraphs (an option of a block, or the
            // `hardbreaks-option` attribute of the document)
            wrap: options.prose_wrap != ProseWrap::Keep && !src.contains("hardbreaks"),
            replace,
            off: false,
            raw_start: None,
            raw: Vec::new(),
            changes: Vec::new(),
        }
    }
}

impl Printer<'_> {
    fn element(&mut self, element: SyntaxElement) {
        match element {
            SyntaxElement::Token(token) => self.token(&token),
            SyntaxElement::Node(node) => self.node(&node),
        }
    }

    /// A token: as written, or as replaced (a delimiter, a list marker); a comment may turn
    /// formatting off or on.
    fn token(&mut self, token: &SyntaxToken) {
        let offset: usize = token.text_range().start().into();
        match self.replace.get(&offset) {
            Some((code, text)) if !self.off => {
                let written = token.text().trim_end_matches(lines::is_rstrip_char);
                self.changes.push(Change {
                    code,
                    start: offset,
                    end: offset + written.len(),
                    message: match *code {
                        "AD009" => format!("Delimiter `{written}` can be `{text}`"),
                        _ => format!("List marker `{written}` is written `{text}`"),
                    },
                });
                let text = text.clone();
                self.out.push_str(&text);
                // the whitespace after a delimiter goes with it
                if token.kind() == LIST_MARKER {
                    self.out.push_str(&token.text()[written.len()..]);
                }
            }
            _ => self.out.push_str(token.text()),
        }
        if token.kind() == COMMENT {
            match toggle(token.text()) {
                Some(false) if !self.off => {
                    self.off = true;
                    self.raw_start = Some(self.out.len());
                }
                Some(true) if self.off => {
                    self.off = false;
                    if let Some(start) = self.raw_start.take() {
                        // the line of the comment stays as written too
                        self.raw.push(start..self.out.len());
                    }
                }
                _ => {}
            }
        }
    }

    fn children(&mut self, node: &SyntaxNode) {
        for element in node.children_with_tokens() {
            self.element(element);
        }
    }

    fn node(&mut self, node: &SyntaxNode) {
        if self.off {
            // as written, unless formatting is turned on again in it
            if node.text().to_string().contains("asciidocrs-format on") {
                return self.children(node);
            }
            self.out.push_str(&node.text().to_string());
            return;
        }
        match node.kind() {
            DOCUMENT | SECTION => self.blocks(node, true),
            DELIMITED_BLOCK
                if self.options.on("AD011") && node.children().any(|c| c.kind() == TABLE_CELL) =>
            {
                self.table(node)
            }
            DELIMITED_BLOCK if is_compound(node) => self.blocks(node, true),
            LIST | LIST_ITEM => self.blocks(node, false),
            DOCUMENT_TITLE | SECTION_TITLE | DISCRETE_HEADING if self.options.on("AD004") => {
                self.heading(node)
            }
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
            if self.off {
                self.element(element);
                continue;
            }
            match &element {
                SyntaxElement::Token(token) => match token.kind() {
                    // blank lines at the start (AD005), or after a blank line (AD002)
                    NEWLINE
                        if self.at_blank_line()
                            && self.options.on(if self.out.trim().is_empty() {
                                "AD005"
                            } else {
                                "AD002"
                            }) => {}
                    // a line of whitespace only (the whitespace in front of something on
                    // the same line stays)
                    WHITESPACE
                        if self.options.on("AD001")
                            && elements.peek().is_none_or(|next| {
                                next.as_token().is_some_and(|t| t.kind() == NEWLINE)
                            }) => {}
                    NEWLINE | WHITESPACE => self.out.push_str(token.text()),
                    _ => {
                        self.token(token);
                        after_block = false;
                    }
                },
                SyntaxElement::Node(child) => {
                    let kind = child.kind();
                    if separate
                        && self.options.on("AD003")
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

    /// A table: its cells aligned (AD011) when it can be, else as written.
    fn table(&mut self, node: &SyntaxNode) {
        let Some(aligned) = blocks::align_table(node) else {
            return self.children(node);
        };
        let cells: Vec<SyntaxNode> = node.children().filter(|c| c.kind() == TABLE_CELL).collect();
        let (Some(first), Some(last)) = (cells.first(), cells.last()) else {
            return self.children(node);
        };
        let written = node
            .text()
            .slice(
                first.text_range().start() - node.text_range().start()
                    ..last.text_range().end() - node.text_range().start(),
            )
            .to_string();
        let start: usize = first.text_range().start().into();
        if written != aligned {
            self.changes.push(Change {
                code: "AD011",
                start,
                end: start + written.find('\n').unwrap_or(written.len()),
                message: "Table cells not aligned in columns".to_owned(),
            });
        }
        let mut printed_cells = false;
        for element in node.children_with_tokens() {
            match &element {
                SyntaxElement::Node(n) if n.kind() == TABLE_CELL => {
                    if !printed_cells {
                        self.out.push_str(&aligned);
                        printed_cells = true;
                    }
                }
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
