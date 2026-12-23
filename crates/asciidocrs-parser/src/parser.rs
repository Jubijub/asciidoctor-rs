//! The block parser: turns the preprocessed lines into the concrete syntax tree.
//!
//! The structure follows `Asciidoctor::Parser` (`lib/asciidoctor/parser.rb`): which lines
//! start, continue and end each kind of block. The tree keeps every byte of the source; the
//! [`Sink`] slots the preprocessor's trivia (line terminators, trailing whitespace,
//! directives) back in between the tokens the parser emits.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use rowan::{Checkpoint, GreenNode};

use crate::attributes::Attributes;
use crate::attrlist::AttrList;
use crate::header;
use crate::include::{self, Includes, SourceMap};
use crate::inline;
use crate::lines::{self, DelimiterKind, DelimiterLine, SectionTitleLine};
use crate::preprocessor::{self, Diagnostic, Line, Severity};
use crate::sink::Sink;
use crate::syntax::{SyntaxKind::*, SyntaxNode};

mod doc_header;
mod emit;
mod entries;
mod lists;
mod paragraphs;

use emit::emit_inline_content;
pub(crate) use emit::escape_specialchars;

/// Which lines of a block [`VerbatimLayout`] applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// A source block, which also takes the `source-indent` document attribute.
    Source,
    /// Another block with the verbatim content model (a listing or literal block).
    Verbatim,
    /// A raw block (pass, comment) or an indented literal paragraph: the lines stay as
    /// they are.
    Kept,
}

/// The attributes Asciidoctor gives a source block from the document attributes or its
/// delimiter line (`Parser.next_block`), which its attribute lines don't have.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceAttributes {
    /// The `indent` attribute, from `source-indent`.
    pub indent: Option<String>,
    /// Whether it gets the `linenums` option: from a `linenums` attribute (named, or the
    /// third positional one), `source-linenums-option`, or `,linenums` after the language of
    /// fenced code.
    pub linenums: bool,
}

/// The `indent` and `tabsize` of a verbatim block, which Asciidoctor applies to its lines
/// (`Parser.adjust_indentation!`), and its `line-comment`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VerbatimLayout {
    /// The number of spaces to indent the lines by, once their common indentation is
    /// removed; `None` keeps the indentation.
    pub indent: Option<usize>,
    /// The width of a tab, which tabs are expanded to; 0 keeps them.
    pub tabsize: usize,
    /// The block's `line-comment` attribute: the line comment a callout may follow, in place
    /// of `//`, `#`, `--` and `;;` (`CalloutExtractRxMap`).
    pub line_comment: Option<String>,
}

/// The result of parsing: a lossless syntax tree and what went wrong on the way.
#[derive(Debug, Clone)]
pub struct Parse {
    green: GreenNode,
    pub diagnostics: Vec<Diagnostic>,
    /// The doctype (`article`, `book`, ...), as the API and the header set it.
    pub doctype: String,
    /// The level of each section, by the offset of its title line, as Asciidoctor computes it
    /// before a style changes it: the level as written, offset by `leveloffset`. The tree
    /// keeps only the level as written.
    pub section_levels: HashMap<usize, usize>,
    /// What each attribute reference in inline text gives, by the offset of its token, with
    /// the attributes in effect where it is (may be [`crate::attributes::DROP`]). A reference
    /// that isn't there stays as written. Also, by the offset of their token, the attribute
    /// lists of block attribute lines and block macros and the targets of block macros that
    /// hold references, with these substituted (Asciidoctor substitutes them before it parses
    /// the list).
    pub reference_values: HashMap<usize, String>,
    /// The substitutions of the values set by `pass:subs[content]`, by the offset of the
    /// references to them: in [`Self::reference_values`] their content is as written.
    pub reference_markup: HashMap<usize, inline::ValueMarkup>,
    /// The offsets of the inline text whose `subs` leave out the quotes.
    pub without_quotes: std::collections::HashSet<usize>,
    /// The value each attribute entry sets, by the offset of the entry, as Asciidoctor stores
    /// it: special characters escaped and attribute references substituted, or the content of
    /// `pass:[...]` (`None`: it unsets).
    pub entry_values: HashMap<usize, Option<String>>,
    /// The authors, from the attributes the header leaves (the author line, or the `author`
    /// and `authors` attribute entries).
    pub authors: Vec<crate::header::Author>,
    /// The tables, by the offset of their opening delimiter: their cells and rows as
    /// Asciidoctor splits them.
    pub tables: HashMap<usize, crate::table::Table>,
    /// The attributes a source block gets beside those of its attribute lines, by the offset
    /// of its first line (its opening delimiter, or the first line of a paragraph).
    pub source_attributes: HashMap<usize, SourceAttributes>,
    /// How to lay out the lines of a verbatim block (its `indent` and `tabsize`), by the
    /// offset of its content, for the blocks that have them (`Parser.build_block`).
    pub verbatim_layouts: HashMap<usize, VerbatimLayout>,
    /// The `imagesdir` in effect at each block image, by the offset of its macro name
    /// (Asciidoctor gives the block that attribute, unless it has its own).
    pub imagesdir: HashMap<usize, String>,
    /// The document attributes in effect at each point of the document.
    pub attributes: crate::attributes::AttributeTimeline,
    /// The text of the tree: the source, with the included text spliced in.
    pub source: String,
    /// Where the pieces of `source` inserted by include directives come from.
    pub source_map: SourceMap,
    /// How the includes were resolved, when from the file system: the documents of AsciiDoc
    /// table cells resolve theirs the same way.
    pub includes: Option<FsIncludes>,
}

/// The settings of includes resolved from the file system (see [`Parse::includes`]).
#[derive(Debug, Clone)]
pub struct FsIncludes {
    pub loader: crate::include::FsLoader,
    pub dir: String,
    pub path: String,
}

impl Parse {
    /// The root of the syntax tree (`DOCUMENT` or `INLINE_ROOT`).
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }

    pub fn green(&self) -> &GreenNode {
        &self.green
    }
}

/// Parses a whole document, leaving include directives as text lines: the text of the tree is
/// `src`.
pub fn parse_document(src: &str, attributes: Attributes) -> Parse {
    parse_expanded(
        src.to_owned(),
        SourceMap::default(),
        Vec::new(),
        attributes,
        false,
    )
}

/// Parses the document of an AsciiDoc table cell (a nested document, `Document#nested?`),
/// its includes resolved as those of its parent were.
pub(crate) fn parse_nested_document(
    src: &str,
    attributes: Attributes,
    includes: Option<&FsIncludes>,
) -> Parse {
    let Some(fs) = includes else {
        let map = SourceMap {
            nested: true,
            ..Default::default()
        };
        return parse_expanded(src.to_owned(), map, Vec::new(), attributes, true);
    };
    let settings = Includes {
        loader: &fs.loader,
        dir: fs.dir.clone(),
        path: fs.path.clone(),
    };
    let (text, map, diagnostics) = include::expand_with(src, &attributes, &settings, true);
    let mut parse = parse_expanded(text, map, diagnostics, attributes, true);
    parse.includes = Some(fs.clone());
    parse
}

/// Parses a whole document, processing its include directives. The text of the tree is the
/// source with the included lines spliced in after each directive line (see
/// [`crate::include`]).
pub fn parse_document_with_includes(
    src: &str,
    attributes: Attributes,
    includes: &Includes,
) -> Parse {
    let (text, map, diagnostics) = include::expand(src, &attributes, includes);
    let mut parse = parse_expanded(text, map, diagnostics, attributes, false);
    parse.includes = includes.loader.fs().map(|loader| FsIncludes {
        loader: loader.clone(),
        dir: includes.dir.clone(),
        path: includes.path.clone(),
    });
    parse
}

fn parse_expanded(
    text: String,
    map: SourceMap,
    mut diagnostics: Vec<Diagnostic>,
    attributes: Attributes,
    nested: bool,
) -> Parse {
    let src = text.as_str();
    let pre = preprocessor::run(src, attributes.clone(), &map, false).0;
    let trivia = pre.trivia.iter().map(|t| (t.range.clone(), t.kind));
    let mut p = Parser {
        lines: pre.lines.clone(),
        i: 0,
        sink: Sink::new(src, trivia),
        diagnostics: pre.diagnostics.clone(),
        blanked: HashSet::new(),
        in_bibliography_section: false,
        bibliography_items: false,
        limit: pre.lines.len(),
        timeline: crate::attributes::AttributeTimeline::new(attributes.clone()),
        compat_mode: attributes.get("compat-mode").is_some(),
        attributes,
        section_levels: HashMap::new(),
        reference_values: HashMap::new(),
        reference_markup: HashMap::new(),
        without_quotes: Default::default(),
        entry_values: HashMap::new(),
        stored_values: HashMap::new(),
        tables: HashMap::new(),
        verbatim_layouts: HashMap::new(),
        source_attributes: HashMap::new(),
        imagesdir: HashMap::new(),
        nested,
    };
    p.sink.start(DOCUMENT, 0);
    p.header();
    p.attributes.end_header();
    p.timeline.end_header();
    p.compat_mode = p.attributes.get("compat-mode").is_some();
    let authors = header::authors(&p.attributes);
    let doctype = p.attributes.get("doctype").unwrap_or("article").to_owned();
    p.blocks(Ctx {
        sections: Some(None),
        in_list: false,
    });
    p.sink.flush_all();
    p.sink.finish();
    let green = p.sink.finish_tree();
    diagnostics.extend(p.diagnostics);
    Parse {
        green,
        diagnostics,
        doctype,
        section_levels: p.section_levels,
        reference_values: p.reference_values,
        reference_markup: p.reference_markup,
        without_quotes: p.without_quotes,
        entry_values: p.entry_values,
        authors,
        tables: p.tables,
        verbatim_layouts: p.verbatim_layouts,
        source_attributes: p.source_attributes,
        imagesdir: p.imagesdir,
        attributes: p.timeline,
        source: text,
        source_map: map,
        includes: None,
    }
}

/// Parses `src` as inline markup only (no blocks, no preprocessing), as the TCK's
/// `inline` tests do.
pub fn parse_inline(src: &str) -> Parse {
    parse_inline_in(src, inline::Context::default())
}

/// Parses `src` as inline markup only, in `context`.
pub(crate) fn parse_inline_in(src: &str, context: inline::Context) -> Parse {
    parse_inline_with(src, context, Attributes::with_defaults())
}

/// Parses text as inline markup on its own, in `context`, with these document attributes
/// (for the attribute references in it).
pub(crate) fn parse_inline_with(
    src: &str,
    context: inline::Context,
    mut attributes: Attributes,
) -> Parse {
    parse_inline_on(src, context, &mut attributes)
}

/// [`parse_inline_with`], leaving in `attributes` what the text's references did to them
/// (`{counter:...}`, `{set:...}`), for text substituted after it.
pub(crate) fn parse_inline_on(
    src: &str,
    context: inline::Context,
    attributes: &mut Attributes,
) -> Parse {
    let mut sink = Sink::new(src, []);
    let mut reference_values = HashMap::new();
    let mut reference_markup = HashMap::new();
    sink.start(INLINE_ROOT, 0);
    if !src.is_empty() {
        emit_inline_content(
            &mut sink,
            &[(0, src)],
            attributes,
            &HashMap::new(),
            &mut reference_values,
            &mut reference_markup,
            context,
        );
    }
    sink.finish();
    Parse {
        green: sink.finish_tree(),
        diagnostics: Vec::new(),
        doctype: "article".to_owned(),
        section_levels: HashMap::new(),
        reference_values,
        reference_markup,
        without_quotes: Default::default(),
        entry_values: HashMap::new(),
        authors: Vec::new(),
        tables: HashMap::new(),
        verbatim_layouts: HashMap::new(),
        source_attributes: HashMap::new(),
        imagesdir: HashMap::new(),
        attributes: crate::attributes::AttributeTimeline::new(Attributes::with_defaults()),
        source: src.to_owned(),
        source_map: SourceMap::default(),
        includes: None,
    }
}

/// The value of an attribute entry (see `Parser::entry_value`).
#[derive(Default)]
struct EntryValue {
    /// As the text gets it.
    plain: String,
    /// As Asciidoctor stores it.
    stored: String,
    /// The parts of `plain` set by `pass:subs[content]`.
    markup: inline::Markup,
}

/// Where a run of blocks is: what ends it and what it may contain.
#[derive(Debug, Clone, Copy)]
struct Ctx {
    /// `Some(level)` where sections may start: `Some(None)` in the document body,
    /// `Some(Some(n))` in a section of level `n`. `None` inside other blocks, where a
    /// section title line is just text.
    sections: Option<Option<usize>>,
    /// Inside a list item: list item lines and list continuations end paragraphs.
    in_list: bool,
}

/// `VERBATIM_STYLES`: the paragraph styles whose content is verbatim.
const VERBATIM_STYLES: [&str; 4] = ["literal", "listing", "source", "verse"];

/// What the metadata lines in front of a block say.
#[derive(Debug, Default)]
struct Meta {
    /// Whether there is any block attribute line, anchor or title.
    any: bool,
    /// Whether there is a block title.
    title: bool,
    style: Option<String>,
    /// The options of the attribute lines (`%hardbreaks`, `options=header`).
    options: Vec<String>,
    /// The named attributes of the attribute lines, in order.
    named: Vec<(String, String)>,
    /// The positional attributes of the attribute lines; a later line overrides the ones it
    /// has.
    positional: Vec<Option<String>>,
}

impl Meta {
    /// The value of the named attribute `name` (the last one wins).
    fn named(&self, name: &str) -> Option<&str> {
        self.named
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// The positional attribute `n` (from 1), unless it is empty.
    fn positional(&self, n: usize) -> Option<&str> {
        self.positional.get(n - 1)?.as_deref()
    }

    fn style_is(&self, styles: &[&str]) -> bool {
        self.style.as_deref().is_some_and(|s| styles.contains(&s))
    }
}

struct Parser<'s> {
    lines: Vec<Line<'s>>,
    i: usize,
    sink: Sink<'s>,
    diagnostics: Vec<Diagnostic>,
    /// The list continuations the reader of a list item reads as blank lines (or drops),
    /// whose text is trivia (see [`Parser::item_lines`]).
    blanked: HashSet<usize>,
    /// The lines from here on are out of reach: the content of a delimited block ends at its
    /// closing delimiter, whatever is nested in it (Asciidoctor reads those lines first, then
    /// parses them on their own).
    limit: usize,
    /// The document attributes, as the attribute entries read so far leave them.
    attributes: Attributes,
    /// The level of each section title, by the offset of its line, with `leveloffset` applied.
    section_levels: HashMap<usize, usize>,
    /// See [`Parse::reference_values`].
    reference_values: HashMap<usize, String>,
    /// See [`Parse::reference_markup`].
    reference_markup: HashMap<usize, inline::ValueMarkup>,
    /// See [`Parse::without_quotes`].
    without_quotes: std::collections::HashSet<usize>,
    /// See [`Parse::entry_values`].
    entry_values: HashMap<usize, Option<String>>,
    /// The values attribute entries set, as Asciidoctor stores them (special characters
    /// escaped), by attribute name.
    stored_values: HashMap<String, String>,
    /// See [`Parse::tables`].
    tables: HashMap<usize, crate::table::Table>,
    /// See [`Parse::source_attributes`].
    source_attributes: HashMap<usize, SourceAttributes>,
    /// See [`Parse::verbatim_layouts`].
    verbatim_layouts: HashMap<usize, VerbatimLayout>,
    /// See [`Parse::imagesdir`].
    imagesdir: HashMap<usize, String>,
    /// See [`Parse::attributes`].
    timeline: crate::attributes::AttributeTimeline,
    /// `Document#compat_mode`: whether `compat-mode` is set by the API or the header (an
    /// attribute entry in the body doesn't change it).
    compat_mode: bool,
    /// Whether this is the document of an AsciiDoc table cell (`Document#nested?`).
    nested: bool,
    /// Whether the innermost section is a bibliography (`[bibliography]`), where an
    /// unordered list with no style is a bibliography list.
    in_bibliography_section: bool,
    /// Whether the items being read are those of a bibliography list, whose text may start
    /// with a bibliography anchor (`[[[id]]]`).
    bibliography_items: bool,
}

impl<'s> Parser<'s> {
    fn peek(&self) -> Option<Line<'s>> {
        self.line_at(self.i)
    }

    fn line_at(&self, k: usize) -> Option<Line<'s>> {
        if k >= self.limit {
            return None;
        }
        let l = self.lines.get(k).copied()?;
        if self.blanked.contains(&k) {
            // a list continuation the item's reader reads as a blank line
            return Some(Line { text: "", ..l });
        }
        Some(l)
    }

    /// Emits `range` of `line` as one token.
    fn tok(&mut self, kind: crate::syntax::SyntaxKind, line: Line<'s>, range: Range<usize>) {
        self.sink
            .token(kind, line.offset + range.start, line.offset + range.end);
    }

    fn skip_blank_lines(&mut self) {
        while self.peek().is_some_and(|l| l.text.is_empty()) {
            self.i += 1;
        }
    }

    fn next_nonblank(&self, mut k: usize) -> usize {
        while self.line_at(k).is_some_and(|l| l.text.is_empty()) {
            k += 1;
        }
        k
    }

    /// Advances to line `k`, emitting the comment lines on the way.
    fn advance_to(&mut self, k: usize) {
        while self.i < k {
            match self.peek() {
                Some(l) if lines::is_comment_line(l.text) => self.comment_line(l),
                _ => self.i += 1,
            }
        }
    }

    fn warn(&mut self, line: Line<'_>, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            line: line.lineno,
            path: None,
            message: message.into(),
        });
    }

    /// Emits inline content, resolving its attribute references with the attributes in
    /// effect here.
    fn inline(&mut self, segments: &[(usize, &str)]) {
        self.inline_in(segments, inline::Context::default());
    }

    /// [`Self::inline`], in a [`inline::Context`].
    fn inline_in(&mut self, segments: &[(usize, &str)], mut context: inline::Context) {
        context.experimental = self.attributes.get("experimental").is_some();
        context.compat = self.compat_mode;
        // `:hardbreaks:` is `hardbreaks-option` (`Parser.store_attribute`)
        context.hardbreaks |= self.attributes.get("hardbreaks-option").is_some()
            || self.attributes.get("hardbreaks").is_some();
        if !context.subs.quotes
            && let Some((offset, _)) = segments.first()
        {
            self.without_quotes.insert(*offset);
        }
        let attributes = &mut self.attributes;
        emit_inline_content(
            &mut self.sink,
            segments,
            attributes,
            &self.stored_values,
            &mut self.reference_values,
            &mut self.reference_markup,
            context,
        );
    }

    /// The current `leveloffset`, as `to_i` reads it.
    fn leveloffset(&self) -> i64 {
        self.attributes
            .get("leveloffset")
            .map_or(0, preprocessor::leading_int)
    }

    /// The `leveloffset` once the metadata lines from here to line `k` are read: Asciidoctor
    /// applies the attribute entries among them before it looks at the line after them.
    fn leveloffset_at(&self, k: usize) -> i64 {
        let mut offset = self
            .attributes
            .get("leveloffset")
            .map(preprocessor::leading_int);
        for l in &self.lines[self.i..k] {
            let Some(e) =
                lines::attribute_entry(l.text).filter(|e| &l.text[e.name.clone()] == "leveloffset")
            else {
                continue;
            };
            if self.attributes.is_locked("leveloffset") {
                break;
            }
            offset = match (&e.bang, &e.value) {
                (Some(_), _) => None,
                (None, Some(v)) => {
                    let v = &l.text[v.clone()];
                    let n = preprocessor::leading_int(v);
                    Some(if v.starts_with(['+', '-']) {
                        offset.unwrap_or(0) + n
                    } else {
                        n
                    })
                }
                (None, None) => Some(0),
            };
        }
        offset.unwrap_or(0)
    }

    /// The level of a section title as written, offset by `leveloffset` (never below 0).
    fn offset_level(written: usize, leveloffset: i64) -> usize {
        (written as i64 + leveloffset).max(0) as usize
    }

    fn comment_line(&mut self, l: Line<'s>) {
        self.tok(COMMENT, l, 0..l.text.len());
        self.sink.eol();
        self.i += 1;
    }

    /// The setext title level of the line at `k` and the next one, if they form one.
    fn setext_at(&self, k: usize) -> Option<usize> {
        let (l1, l2) = (self.line_at(k)?, self.line_at(k + 1)?);
        lines::setext_title(l1.text, l2.text)
    }

    /// The title and underline of a setext title at the current line.
    fn setext_tokens(&mut self) {
        let (title, underline) = (self.peek().unwrap(), self.line_at(self.i + 1).unwrap());
        self.inline(&[(title.offset, title.text)]);
        self.sink.eol();
        self.tok(HEADING_UNDERLINE, underline, 0..underline.text.len());
        self.i += 2;
    }

    /// The marker, title and optional closing marker of a heading line.
    fn heading_tokens(&mut self, l: Line<'s>, t: &SectionTitleLine) {
        self.tok(HEADING_MARKER, l, t.marker.clone());
        self.tok(WHITESPACE, l, t.marker.end..t.title.start);
        self.inline(&[(l.offset + t.title.start, &l.text[t.title.clone()])]);
        if let Some(closing) = &t.closing {
            let marker_start = closing.end - t.marker.len();
            self.tok(WHITESPACE, l, closing.start..marker_start);
            self.tok(HEADING_MARKER, l, marker_start..closing.end);
        }
    }

    /// Blocks up to the end of the context.
    fn blocks(&mut self, ctx: Ctx) {
        while self.block(ctx) {}
    }

    /// Looks past the metadata lines in front of the next block.
    /// Returns the index of the block's first line and what the metadata says.
    fn scan_metadata(&self) -> (usize, Meta) {
        let mut meta = Meta::default();
        // the attribute entries among the metadata lines, which take effect in order
        // (`parse_block_metadata_lines`): the attribute lines after them see them
        let mut entries: HashMap<String, Option<String>> = HashMap::new();
        let mut k = self.i;
        while let Some(l) = self.line_at(k) {
            let text = l.text;
            if text.is_empty() {
                // blank lines between the metadata and the block are skipped
            } else if lines::block_anchor(text).is_some() {
                meta.any = true;
            } else if let Some(r) = lines::block_attribute_list(text) {
                meta.any = true;
                let substituted = if entries.is_empty() {
                    self.attributes.substitute(&text[r])
                } else {
                    self.attributes
                        .substitute_by(&text[r], &|name| match entries.get(&name.to_lowercase()) {
                            Some(value) => value.clone(),
                            None => self.attributes.reference(name).map(str::to_owned),
                        })
                };
                let list = AttrList::parse(&substituted);
                let shorthand = list.shorthand();
                if shorthand.style.is_some() {
                    meta.style = shorthand.style;
                }
                for option in shorthand.options.into_iter().chain(list.named_options()) {
                    if !meta.options.contains(&option) {
                        meta.options.push(option);
                    }
                }
                meta.named.extend(list.named);
                for (n, value) in list.positional.into_iter().enumerate() {
                    if value.is_some() {
                        if meta.positional.len() <= n {
                            meta.positional.resize(n + 1, None);
                        }
                        meta.positional[n] = value;
                    }
                }
            } else if lines::block_title(text).is_some() {
                meta.any = true;
                meta.title = true;
            } else if lines::is_comment_line(text) {
                // comments and attribute entries may sit between metadata lines
            } else if let Some(e) = lines::attribute_entry(text) {
                let value = match (&e.bang, &e.value) {
                    (Some(_), _) => None,
                    (None, Some(v)) => Some(self.attributes.substitute(&text[v.clone()])),
                    (None, None) => Some(String::new()),
                };
                let name = text[e.name.clone()].to_lowercase();
                if !self.attributes.is_locked(&name) {
                    entries.insert(name, value);
                }
                k = self.attribute_entry_end(k);
                continue;
            } else if let Some(d) =
                lines::delimiter(text).filter(|d| d.kind == DelimiterKind::Comment)
            {
                let closing = &text[d.delimiter.clone()];
                k += 1;
                while self.line_at(k).is_some_and(|l| l.text != closing) {
                    k += 1;
                }
                if self.line_at(k).is_none() {
                    // unterminated: it runs to the end
                    break;
                }
            } else {
                break;
            }
            k += 1;
        }
        (k, meta)
    }

    /// The index of the line after the attribute entry at `k`, past its continuation lines
    /// (as [`Self::attribute_entry`] reads them).
    fn attribute_entry_end(&self, k: usize) -> usize {
        self.entry_value_text(k).1
    }

    /// The value of the attribute entry at line `k`, its continuation lines joined
    /// (`Parser.process_attribute_entry`: with a space, or a line break after a ` +`), and
    /// the index of the line after the entry.
    fn entry_value_text(&self, mut k: usize) -> (String, usize) {
        let l = self.line_at(k).expect("an attribute entry line");
        let first = lines::attribute_entry(l.text)
            .and_then(|e| e.value)
            .map_or("", |v| &l.text[v]);
        let Some(cont) = lines::value_continuation(first, None) else {
            return (first.to_owned(), k + 1);
        };
        let con = first.chars().last();
        let mut value = first[..cont.start].trim_end().to_owned();
        while let Some(next) = self.line_at(k + 1).filter(|n| !n.text.is_empty()) {
            k += 1;
            let mut piece = next.text.trim_start();
            let open = lines::value_continuation(piece, con);
            if let Some(c) = &open {
                piece = piece[..c.start].trim_end();
            }
            value.push(if value.ends_with(" +") { '\n' } else { ' ' });
            value.push_str(piece);
            if open.is_none() {
                break;
            }
        }
        (value, k + 1)
    }

    /// Emits the metadata lines up to `end`. Returns a checkpoint at the first block attribute
    /// line, anchor or title, where the block node must start so it includes them.
    fn metadata(&mut self, end: usize) -> Option<Checkpoint> {
        let mut checkpoint = None;
        while self.i < end {
            let l = self.peek().unwrap();
            let text = l.text;
            if text.is_empty() {
                self.i += 1;
                continue;
            }
            if lines::is_comment_line(text) {
                self.comment_line(l);
                continue;
            }
            if lines::attribute_entry(text).is_some() {
                self.attribute_entry(l);
                continue;
            }
            if let Some(d) = lines::delimiter(text).filter(|d| d.kind == DelimiterKind::Comment) {
                self.delimited(None, l, d, &Meta::default());
                continue;
            }
            if checkpoint.is_none() {
                checkpoint = Some(self.sink.checkpoint(l.offset));
            }
            if let Some(inner) = lines::block_anchor(text) {
                self.sink.start(BLOCK_ANCHOR, l.offset);
                self.record_substituted(l, inner.clone());
                self.tok(L_BRACKET, l, 0..2);
                self.tok(ATTRLIST, l, inner.clone());
                self.tok(R_BRACKET, l, inner.end..text.len());
            } else if let Some(inner) = lines::block_attribute_list(text) {
                self.sink.start(BLOCK_ATTRIBUTE_LINE, l.offset);
                self.record_substituted(l, inner.clone());
                self.tok(L_BRACKET, l, 0..1);
                self.tok(ATTRLIST, l, inner.clone());
                self.tok(R_BRACKET, l, inner.end..text.len());
            } else {
                let start = lines::block_title(text).expect("block title");
                self.sink.start(BLOCK_TITLE, l.offset);
                self.tok(DOT, l, 0..start);
                self.inline(&[(l.offset + start, &text[start..])]);
            }
            self.sink.finish();
            self.sink.eol();
            self.i += 1;
        }
        checkpoint
    }

    /// Records the text of `range` in line `l` with its attribute references substituted, if
    /// it has any (see `Parse::reference_values`).
    fn record_substituted(&mut self, l: Line<'s>, range: Range<usize>) {
        let text = &l.text[range.clone()];
        if text.contains('{') {
            let value = self.substitute_references(text).plain;
            if value != text {
                self.reference_values.insert(l.offset + range.start, value);
            }
        }
    }

    fn start_block(
        &mut self,
        checkpoint: Option<Checkpoint>,
        kind: crate::syntax::SyntaxKind,
        l: Line<'s>,
    ) {
        match checkpoint {
            Some(cp) => self.sink.start_at(cp, kind),
            None => self.sink.start(kind, l.offset),
        }
    }

    /// Parses the next block, with its metadata. Returns false at the end of the context.
    fn block(&mut self, ctx: Ctx) -> bool {
        let before = self.i;
        self.skip_blank_lines();
        // `next_block`: a paragraph in a list item breaks at a list item line only if no blank
        // line comes before it (`skipped == 0 && list_type`)
        let ctx = Ctx {
            in_list: ctx.in_list && self.i == before,
            ..ctx
        };
        if self.peek().is_none() {
            return false;
        }
        let (k, meta) = self.scan_metadata();
        let discrete = meta.style_is(&["discrete", "float"]);
        let block_line = self.line_at(k);
        // A section title, atx (`== Title`) or setext (underlined).
        let offset = self.leveloffset_at(k);
        let section = match (ctx.sections, block_line) {
            (Some(parent), Some(b)) if !discrete => match lines::section_title(b.text) {
                Some(t) => Some((parent, Self::offset_level(t.level, offset), Some(t))),
                None => self
                    .setext_at(k)
                    .map(|level| (parent, Self::offset_level(level, offset), None)),
            }
            .map(|(parent, level, atx)| {
                (
                    parent,
                    level,
                    crate::lines::effective_section_level(level, meta.style.as_deref()),
                    atx,
                )
            }),
            _ => None,
        };
        // A section title that ends the current section stays for the enclosing one. As in
        // `Parser.next_section`, this compares the level as written with the level of the
        // current section: a styled level-0 section (`[appendix]` in a book) is at level 1,
        // but it still ends a part.
        if let Some((Some(parent), written, _, _)) = &section
            && written <= parent
        {
            return false;
        }
        let checkpoint = self.metadata(k);
        let Some(b) = block_line else {
            // Metadata with no block after it: the end of the context.
            return false;
        };
        let text = b.text;

        if let Some((_, written, level, atx)) = section {
            self.section_levels.insert(b.offset, written);
            let bibliography = meta.style_is(&["bibliography"]);
            let outer = std::mem::replace(&mut self.in_bibliography_section, bibliography);
            self.section(checkpoint, b, level, atx);
            self.in_bibliography_section = outer;
        } else if let Some(d) = lines::delimiter(text) {
            self.delimited(checkpoint, b, d, &meta);
        } else if meta.style_is(&VERBATIM_STYLES) {
            // A verbatim style wins over everything else a paragraph could start
            // (`strict_verbatim_paragraphs`): `[source]` then `image::a.png[]` is a listing.
            self.paragraph(checkpoint, b, ctx, &meta);
        } else if let Some(t) = lines::section_title(text).filter(|_| discrete) {
            // `[discrete]`: a heading, atx or setext, its level offset as a section's
            self.section_levels
                .insert(b.offset, Self::offset_level(t.level, offset));
            self.start_block(checkpoint, DISCRETE_HEADING, b);
            self.heading_tokens(b, &t);
            self.sink.finish();
            self.sink.eol();
            self.i += 1;
        } else if let Some(level) = self.setext_at(k).filter(|_| discrete) {
            self.section_levels
                .insert(b.offset, Self::offset_level(level, offset));
            self.start_block(checkpoint, DISCRETE_HEADING, b);
            self.setext_tokens();
            self.sink.finish();
            self.sink.eol();
        } else if let Some(kind) = lines::break_line(text) {
            self.start_block(
                checkpoint,
                if kind == lines::BreakKind::Page {
                    PAGE_BREAK
                } else {
                    THEMATIC_BREAK
                },
                b,
            );
            self.tok(BREAK_MARKER, b, 0..text.len());
            self.sink.finish();
            self.sink.eol();
            self.i += 1;
        } else if let Some(m) = lines::block_macro(text) {
            self.start_block(checkpoint, BLOCK_MACRO, b);
            if &text[m.name.clone()] == "image::"
                && let Some(dir) = self.attributes.get("imagesdir")
            {
                self.imagesdir
                    .insert(b.offset + m.name.start, dir.to_owned());
            }
            self.tok(MACRO_NAME, b, m.name.clone());
            if let Some(target) = m.target {
                self.record_substituted(b, target.clone());
                // `Parser.next_block`: a target that a reference empties by dropping its line
                // (`attribute-missing: drop-line`) drops the block; the model sees DROP_LINE
                let raw = &text[target.clone()];
                if raw.contains('{')
                    && self.reference_values.get(&(b.offset + target.start)) == Some(&String::new())
                    && self
                        .substitute_references(&format!("{raw} "))
                        .plain
                        .is_empty()
                {
                    self.reference_values.insert(
                        b.offset + target.start,
                        crate::attributes::DROP_LINE.to_string(),
                    );
                }
                self.tok(MACRO_TARGET, b, target);
            }
            self.record_substituted(b, m.attrlist.clone());
            self.tok(L_BRACKET, b, m.attrlist.start - 1..m.attrlist.start);
            self.tok(ATTRLIST, b, m.attrlist.clone());
            self.tok(R_BRACKET, b, m.attrlist.end..text.len());
            self.sink.finish();
            self.sink.eol();
            self.i += 1;
        } else if let Some(item) = lines::list_item(text) {
            // `Parser.next_block`: an unordered list in a bibliography section is one
            let unordered = matches!(text[item.marker.clone()].as_bytes()[0], b'*' | b'-');
            // (a list right in the section, not one nested in a list item)
            let bibliography = meta.style_is(&["bibliography"])
                || (meta.style.is_none()
                    && unordered
                    && self.in_bibliography_section
                    && ctx.sections.is_some());
            let outer = std::mem::replace(&mut self.bibliography_items, bibliography);
            self.list(checkpoint, b, item);
            self.bibliography_items = outer;
        } else if let Some(d) = lines::dlist_item(text) {
            let outer = std::mem::replace(
                &mut self.bibliography_items,
                meta.style_is(&["bibliography"]),
            );
            self.dlist(checkpoint, b, d);
            self.bibliography_items = outer;
        } else if lines::is_literal_line(text)
            && !meta.style.as_deref().is_some_and(|s| {
                lines::PARAGRAPH_STYLES.contains(&s) || lines::ADMONITION_STYLES.contains(&s)
            })
        {
            // An indented paragraph is literal unless a paragraph style says otherwise.
            self.literal_paragraph(checkpoint, b, ctx, false);
        } else {
            self.paragraph(checkpoint, b, ctx, &meta);
        }
        true
    }

    fn section(
        &mut self,
        checkpoint: Option<Checkpoint>,
        l: Line<'s>,
        level: usize,
        atx: Option<SectionTitleLine>,
    ) {
        self.start_block(checkpoint, SECTION, l);
        self.sink.start(SECTION_TITLE, l.offset);
        match &atx {
            Some(t) => {
                self.heading_tokens(l, t);
                self.i += 1;
            }
            None => self.setext_tokens(),
        }
        self.sink.finish();
        self.sink.eol();
        self.blocks(Ctx {
            sections: Some(Some(level)),
            in_list: false,
        });
        self.sink.finish();
    }

    /// A delimited block: `Parser.build_block` with the content model of its kind.
    fn delimited(
        &mut self,
        checkpoint: Option<Checkpoint>,
        open: Line<'s>,
        d: DelimiterLine,
        meta: &Meta,
    ) {
        self.start_block(checkpoint, DELIMITED_BLOCK, open);
        self.tok(DELIMITER, open, 0..open.text.len());
        self.sink.eol();
        self.i += 1;
        // An extended delimiter must be closed by the same line; fenced code by ```.
        let closing: &'s str = if d.kind == DelimiterKind::Fenced {
            &open.text[..3]
        } else {
            open.text
        };
        let verbatim = lines::is_verbatim_context(d.kind.block_context(meta.style.as_deref()));
        if d.kind == DelimiterKind::Table {
            self.table(open, closing, meta);
        } else if verbatim {
            let mut content = Vec::new();
            while let Some(l) = self.peek().filter(|l| l.text != closing) {
                content.push(l);
                self.i += 1;
            }
            let context = d.kind.block_context(meta.style.as_deref());
            let subs = if context == "comment" {
                inline::Subs::NONE
            } else {
                Self::block_subs(meta, inline::Subs::for_context(context))
            };
            let layout = match context {
                "listing" | "source" | "fenced_code" => {
                    let fenced = (d.kind == DelimiterKind::Fenced).then_some(open.text);
                    self.source_attributes(open.offset, context, meta, fenced)
                }
                "literal" => Layout::Verbatim,
                _ => Layout::Kept,
            };
            self.verbatim_content(&content, subs, meta, layout);
        } else {
            let end = (self.i..self.limit)
                .find(|&k| self.lines[k].text == closing)
                .unwrap_or(self.limit);
            let outer = std::mem::replace(&mut self.limit, end);
            self.blocks(Ctx {
                sections: None,
                in_list: false,
            });
            self.limit = outer;
        }
        match self.peek() {
            Some(l) if l.text == closing => {
                self.tok(DELIMITER, l, 0..l.text.len());
                self.sink.eol();
                self.i += 1;
            }
            _ => self.warn(open, format!("unterminated block: {}", open.text)),
        }
        self.sink.finish();
    }

    /// The substitutions of a block's text (`commit_subs`): `default`, changed by its `subs`
    /// attribute.
    fn block_subs(meta: &Meta, default: inline::Subs) -> inline::Subs {
        meta.named("subs")
            .map_or(default, |spec| inline::Subs::resolve_block(spec, default))
    }

    /// A listing block (`context` `listing`, `source` or `fenced_code`, with `fenced` its
    /// delimiter line): whether it is a source block, and if so, the attributes it gets from
    /// the document (`Parser.next_block`), recorded at `offset`.
    fn source_attributes(
        &mut self,
        offset: usize,
        context: &str,
        meta: &Meta,
        fenced: Option<&str>,
    ) -> Layout {
        let source = match fenced {
            Some(_) => true,
            None => {
                context == "source"
                    || (meta.positional(1).is_none()
                        && (meta.positional(2).is_some()
                            || self.attributes.is_set("source-language")))
            }
        };
        if !source {
            return Layout::Verbatim;
        }
        let linenums = match fenced {
            Some(line) => {
                let len = line.len();
                line[3..]
                    .find(',')
                    .is_some_and(|c| if c > 0 { c < len - 4 } else { len > 4 })
            }
            None => meta.positional(3).is_some() || meta.named("linenums").is_some(),
        } || self.attributes.is_set("source-linenums-option");
        let attributes = SourceAttributes {
            indent: meta
                .named("indent")
                .is_none()
                .then(|| self.attributes.get("source-indent").map(str::to_owned))
                .flatten(),
            linenums: linenums && !meta.options.iter().any(|o| o == "linenums"),
        };
        if attributes != SourceAttributes::default() {
            self.source_attributes.insert(offset, attributes);
        }
        Layout::Source
    }

    /// The lines of a verbatim block or paragraph: kept as they are (`TEXT` tokens), or, when
    /// `subs` does more than the verbatim substitutions, inline markup from the first line
    /// that isn't blank to the last (Asciidoctor drops the blank lines around verbatim
    /// content).
    fn verbatim_content(
        &mut self,
        content: &[Line<'s>],
        subs: inline::Subs,
        meta: &Meta,
        layout: Layout,
    ) {
        let Some(first) = content.first() else { return };
        let indent = meta.named("indent").or_else(|| {
            (layout == Layout::Source)
                .then(|| self.attributes.get("source-indent"))
                .flatten()
        });
        let tabsize = meta
            .named("tabsize")
            .or_else(|| self.attributes.get("tabsize"))
            .map_or(0, crate::table::ruby_to_i);
        let mut recorded = VerbatimLayout {
            // the block's own only: `attr? 'line-comment'` has no document fallback
            line_comment: meta.named("line-comment").map(str::to_owned),
            ..Default::default()
        };
        if layout != Layout::Kept {
            // a negative indent keeps the indentation, as no indent does
            recorded.indent = indent
                .map(crate::table::ruby_to_i)
                .and_then(|n| usize::try_from(n).ok());
            recorded.tabsize = usize::try_from(tabsize).unwrap_or(0);
        }
        if recorded != VerbatimLayout::default() {
            self.verbatim_layouts.insert(first.offset, recorded);
        }
        self.sink.start(VERBATIM_CONTENT, first.offset);
        if subs.is_inline() {
            let start = content.iter().position(|l| !l.text.trim().is_empty());
            let end = content.iter().rposition(|l| !l.text.trim().is_empty());
            if let (Some(start), Some(end)) = (start, end) {
                let segments: Vec<(usize, &str)> = content[start..=end]
                    .iter()
                    .map(|l| (l.offset, l.text))
                    .collect();
                let hardbreaks = meta.options.iter().any(|o| o == "hardbreaks");
                self.inline_in(
                    &segments,
                    inline::Context {
                        hardbreaks,
                        subs,
                        ..Default::default()
                    },
                );
            }
        } else {
            for l in content {
                self.tok(TEXT, *l, 0..l.text.len());
                self.sink.eol();
            }
        }
        self.sink.finish();
    }

    /// The content of a table, up to its closing delimiter: its cells (`Parser.parse_table`,
    /// see [`crate::table`]). Comment lines are left out of the cells' text, but stay in the
    /// cell they are in.
    fn table(&mut self, open: Line<'s>, closing: &str, meta: &Meta) {
        let end = (self.i..self.limit)
            .find(|&k| self.lines[k].text == closing)
            .unwrap_or(self.limit);
        let all: Vec<Line<'s>> = self.lines[self.i..end].to_vec();
        let lines: Vec<crate::table::TableLine> = all
            .iter()
            .filter(|l| !lines::is_comment_line(l.text))
            .map(|l| crate::table::TableLine {
                offset: l.offset,
                text: l.text,
            })
            .collect();
        let has = |o: &str| meta.options.iter().any(|x| x == o);
        let options = crate::table::TableOptions {
            cols: meta.named("cols").map(str::to_owned),
            format: meta.named("format").map(str::to_owned),
            separator: meta.named("separator").map(str::to_owned),
            header: has("header"),
            noheader: has("noheader"),
            footer: has("footer"),
            nested: self.nested,
        };
        let table = crate::table::parse(&lines, open.text, &options);
        // the cells, their specs and separators, in source order
        let mut marks: Vec<(usize, usize, Option<crate::syntax::SyntaxKind>)> = Vec::new();
        for cell in &table.cells {
            marks.push((cell.start, cell.start, None));
            if let Some(r) = &cell.spec_range {
                marks.push((r.start, r.end, Some(CELL_SPEC)));
            }
            if let Some(r) = &cell.separator {
                marks.push((r.start, r.end, Some(CELL_SEPARATOR)));
            }
        }
        marks.sort_by_key(|&(start, end, kind)| (start, kind.is_some(), end));
        let mut marks = marks.into_iter().peekable();
        let mut open_cell = false;
        for l in all {
            if lines::is_comment_line(l.text) {
                self.comment_line(l);
                continue;
            }
            let line_end = l.offset + l.text.len();
            let mut cur = l.offset;
            while let Some(&(start, end, kind)) = marks.peek() {
                if start > line_end || (start == line_end && kind.is_none() && !l.text.is_empty()) {
                    break;
                }
                marks.next();
                if cur < start {
                    self.sink.token(TEXT, cur, start);
                    cur = start;
                }
                match kind {
                    None => {
                        self.sink.flush(start);
                        if open_cell {
                            self.sink.finish();
                        }
                        self.sink.start(TABLE_CELL, start);
                        open_cell = true;
                    }
                    Some(kind) => {
                        self.sink.token(kind, start, end);
                        cur = end;
                    }
                }
            }
            if cur < line_end {
                self.sink.token(TEXT, cur, line_end);
            }
            self.sink.eol();
            self.i += 1;
        }
        if open_cell {
            self.sink.finish();
        }
        self.tables.insert(open.offset, table);
    }
}
