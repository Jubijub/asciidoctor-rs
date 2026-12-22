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
use crate::inline::{self, Inline};
use crate::lines::{
    self, DelimiterKind, DelimiterLine, DlistLine, ListItemLine, ListKind, SectionTitleLine,
};
use crate::preprocessor::{self, Diagnostic, Line, Severity};
use crate::sink::Sink;
use crate::syntax::{SyntaxKind::*, SyntaxNode};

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
        timeline: crate::attributes::AttributeTimeline::default(),
        compat_mode: false,
        nested,
    };
    p.timeline = crate::attributes::AttributeTimeline::new(p.attributes.clone());
    p.compat_mode = p.attributes.get("compat-mode").is_some();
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
    let section_levels = p.section_levels;
    let reference_values = p.reference_values;
    let reference_markup = p.reference_markup;
    let without_quotes = p.without_quotes;
    let entry_values = p.entry_values;
    Parse {
        green,
        diagnostics,
        doctype,
        section_levels,
        reference_values,
        reference_markup,
        without_quotes,
        entry_values,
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

/// What `read_lines_for_list_item` gives for a list item (see [`Parser::item_lines`]).
struct ItemLines {
    /// The first and past the last line of its content.
    start: usize,
    end: usize,
    /// Past the lines it read: a trailing list continuation and blank lines are read, but no
    /// content.
    consumed: usize,
    /// The list continuations read as blank lines (placeholders) or dropped.
    blanked: Vec<usize>,
    /// Whether its first line (past comment lines) has text, which is then the item's text.
    adjacent: bool,
    /// Whether it has lines of content (not only blank or comment lines).
    has_content: bool,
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
    // ------------------------------------------------------------------ helpers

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

    // ------------------------------------------------------------------- header

    /// The document header: `Parser.parse_document_header` and `parse_header_metadata`.
    fn header(&mut self) {
        // Blank lines and comments may come first; they stay outside the header.
        loop {
            self.skip_blank_lines();
            match self.peek() {
                Some(l) if lines::is_comment_line(l.text) => {
                    self.comment_line(l);
                }
                Some(l)
                    if lines::delimiter(l.text)
                        .is_some_and(|d| d.kind == DelimiterKind::Comment) =>
                {
                    let d = lines::delimiter(l.text).unwrap();
                    self.delimited(None, l, d, &Meta::default());
                }
                _ => break,
            }
        }
        let Some(start) = self.peek() else { return };
        // Block metadata may come before the document title (`parse_document_header`), unless
        // it gives the title a block title or a style: then it's a level-0 section.
        let (k, meta) = self.scan_metadata();
        let title_line = self
            .line_at(k)
            .filter(|_| !meta.title && meta.style.is_none());
        // `is_next_line_doctitle?`: a section title whose level, offset by `leveloffset`, is 0.
        let offset = self.leveloffset_at(k);
        let atx = title_line.and_then(|l| {
            lines::section_title(l.text).filter(|t| Self::offset_level(t.level, offset) == 0)
        });
        let setext = title_line.is_some()
            && self
                .setext_at(k)
                .is_some_and(|level| Self::offset_level(level, offset) == 0);
        if atx.is_some() || setext {
            let first = title_line.unwrap();
            self.sink.start(HEADER, start.offset);
            self.metadata(k);
            self.sink.start(DOCUMENT_TITLE, first.offset);
            let title = match &atx {
                Some(title) => &first.text[title.title.clone()],
                None => first.text,
            };
            // `doctitle`, unless set already (`parse_document_header`)
            if self.attributes.get("doctitle").is_none() {
                let value = self.attributes.substitute(title);
                self.attributes.set_from_document("doctitle", Some(&value));
            }
            // `[separator=::]` above the title is `title-separator`
            if let Some(separator) = meta.named("separator").map(str::to_owned)
                && self
                    .attributes
                    .set_from_document("title-separator", Some(&separator))
            {
                self.timeline
                    .record(first.offset, "title-separator", Some(&separator));
            }
            match &atx {
                Some(title) => {
                    self.heading_tokens(first, title);
                    self.i += 1;
                }
                None => {
                    self.setext_tokens();
                    // a setext document title implies compat mode (`parse_document_header`)
                    if self.attributes.set_from_document("compat-mode", Some("")) {
                        self.timeline.record(first.offset, "compat-mode", Some(""));
                    }
                }
            }
            self.sink.finish();
            self.sink.eol();
            self.header_entries();
            let mut implicit = Vec::new();
            let mut author_line = Vec::new();
            if self.peek().is_some_and(|l| !l.text.is_empty()) {
                let l = self.peek().unwrap();
                self.sink.start(AUTHOR_LINE, l.offset);
                self.tok(TEXT, l, 0..l.text.len());
                self.sink.finish();
                self.sink.eol();
                self.i += 1;
                let line = header::process_authors(l.text, false, true);
                self.set_header_attributes(&line, l.offset);
                author_line = line;
                // what the author line gave, as the header substitutions leave it
                // (`implicit_author`...): an attribute entry that differs overrides it
                implicit = ["author", "authorinitials", "authors"]
                    .iter()
                    .filter_map(|k| {
                        self.attributes
                            .get(k)
                            .map(|v| ((*k).to_owned(), v.to_owned()))
                    })
                    .collect();
                self.header_entries();
                if self.peek().is_some_and(|l| !l.text.is_empty()) {
                    let l = self.peek().unwrap();
                    self.sink.start(REVISION_LINE, l.offset);
                    self.tok(TEXT, l, 0..l.text.len());
                    self.sink.finish();
                    self.sink.eol();
                    self.i += 1;
                    self.set_header_attributes(&header::revision(l.text), l.offset);
                    self.header_entries();
                }
            }
            self.author_attributes(&implicit, Some(&author_line));
            self.sink.finish();
        } else if lines::attribute_entry(start.text).is_some() {
            // A header without a title: the attribute entries at the top of the document.
            // Asciidoctor skips blank lines between them (`parse_block_metadata_lines`).
            self.sink.start(HEADER, start.offset);
            loop {
                let k = self.next_nonblank(self.i);
                match self.line_at(k) {
                    Some(l) if lines::attribute_entry(l.text).is_some() => {
                        self.i = k;
                        self.attribute_entry(l);
                    }
                    Some(l) if lines::is_comment_line(l.text) => {
                        self.i = k;
                        self.comment_line(l);
                    }
                    _ => break,
                }
            }
            self.author_attributes(&[], None);
            self.sink.finish();
        } else {
            self.author_attributes(&[], None);
        }
    }

    /// Sets the attributes derived from a header line, those not set already, with their
    /// attribute references substituted (`apply_header_subs`).
    /// They are recorded in the timeline at `offset`, the line they come from.
    fn set_header_attributes(&mut self, derived: &[(String, String)], offset: usize) {
        for (name, value) in derived {
            if name == "authorcount" {
                if value != "0" && self.attributes.set_from_document(name, Some(value)) {
                    self.timeline.record(offset, name, Some(value));
                }
                continue;
            }
            if self.attributes.get(name).is_none() {
                let value = self.attributes.substitute(value);
                if self.attributes.set_from_document(name, Some(&value)) {
                    self.timeline.record(offset, name, Some(&value));
                }
            }
        }
    }

    /// The author attributes from an `author` or `authors` attribute entry that differs from
    /// the author line (`implicit`), or from `author_1`, `author_2`... entries that differ from
    /// what the author line says (`author_line`; `None` without a document title, where
    /// these entries do nothing), as `parse_header_metadata` gives them.
    fn author_attributes(
        &mut self,
        implicit: &[(String, String)],
        author_line: Option<&[(String, String)]>,
    ) {
        let get = |name: &str| {
            implicit
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        let author = self.attributes.get("author").map(str::to_owned);
        let authors = self.attributes.get("authors").map(str::to_owned);
        let mut derived = match (author, authors) {
            (Some(author), _) if Some(author.as_str()) != get("author") => {
                let mut derived = header::process_authors(&author, true, false);
                if self.attributes.get("authorinitials") != get("authorinitials") {
                    derived.retain(|(k, _)| k != "authorinitials");
                }
                derived
            }
            (_, Some(authors)) if Some(authors.as_str()) != get("authors") => {
                header::process_authors(&authors, true, true)
            }
            _ => match author_line.and_then(|line| header::indexed_authors(&self.attributes, line))
            {
                Some(derived) => derived,
                None => {
                    if self.attributes.get("authorcount").is_none() {
                        self.attributes.set_from_document("authorcount", Some("0"));
                    }
                    return;
                }
            },
        };
        if derived.iter().any(|(k, v)| k == "authorcount" && v == "0") {
            return;
        }
        if self.attributes.get("email").is_none()
            && let Some(email) = derived
                .iter()
                .find(|(k, _)| k == "email_1")
                .map(|(_, v)| v.clone())
                .or_else(|| self.attributes.get("email_1").map(str::to_owned))
        {
            derived.push(("email".to_owned(), email));
        }
        // recorded where the header ends, after its lines and entries
        let offset = self
            .line_at(self.i.saturating_sub(1))
            .map_or(0, |l| l.offset);
        for (name, value) in derived {
            if self.attributes.set_from_document(&name, Some(&value)) {
                self.timeline.record(offset, &name, Some(&value));
            }
        }
    }

    /// Attribute entries and comments, up to the first other line (`process_attribute_entries`).
    fn header_entries(&mut self) {
        while let Some(l) = self.peek() {
            if lines::attribute_entry(l.text).is_some() {
                self.attribute_entry(l);
            } else if lines::is_comment_line(l.text) {
                self.comment_line(l);
            } else if let Some(d) =
                lines::delimiter(l.text).filter(|d| d.kind == DelimiterKind::Comment)
            {
                self.delimited(None, l, d, &Meta::default());
            } else {
                break;
            }
        }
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

    /// The value an attribute entry sets (`Document#apply_attribute_value_subs`): the content
    /// of `pass:subs[content]` with those substitutions, or otherwise the value with its
    /// attribute references substituted (`apply_header_subs`).
    ///
    /// NOTE: of the substitutions a `pass:` names, only the special characters, the
    /// attribute references and, of the replacements, the restoring of the character
    /// references the special characters escaped are applied (the others give HTML in
    /// Asciidoctor).
    fn attribute_value_subs(&self, value: &str) -> String {
        let Some((spec, content)) = pass_value(value) else {
            return self.attributes.substitute(value);
        };
        if spec.is_empty() {
            return content.to_owned();
        }
        let subs = inline::Subs::resolve_inline(spec);
        let mut content = content.to_owned();
        if subs.specialchars {
            content = escape_specialchars(&content);
        }
        if subs.attributes {
            content = self.attributes.substitute(&content);
        }
        if subs.specialchars && subs.replacements {
            content = restore_entities(&content);
        }
        content
    }

    /// The value of an attribute entry: as the text gets it, and as Asciidoctor stores it
    /// (`apply_header_subs` escapes the special characters before it substitutes the
    /// references; a reference to an attribute an entry set gives what that entry stored).
    /// `{counter:...}` and `{set:...}` take effect once.
    fn entry_value(&mut self, v: &str) -> EntryValue {
        if v.starts_with("pass:") {
            let value = self.attribute_value_subs(v);
            let markup =
                pass_value(v).map(|(spec, _)| (0..value.len(), inline::Subs::resolve_inline(spec)));
            return EntryValue {
                plain: value.clone(),
                stored: value,
                markup: markup.into_iter().collect(),
            };
        }
        self.substitute_references(v)
    }

    /// Substitutes the attribute references in `v` (`sub_attributes`), `{counter:...}` and
    /// `{set:...}` taking effect: the result, and the result with the special characters
    /// escaped first (see [`Self::entry_value`]).
    fn substitute_references(&mut self, v: &str) -> EntryValue {
        let chars: Vec<(usize, char)> = v.char_indices().collect();
        let ch = |k: usize| chars.get(k).map(|&(_, c)| c);
        let at = |k: usize| chars.get(k).map_or(v.len(), |&(i, _)| i);
        let (mut plain, mut stored) = (String::new(), String::new());
        let mut markup = inline::Markup::new();
        let mut lit = 0;
        let mut k = 0;
        while k < chars.len() {
            let end = (ch(k) == Some('{'))
                .then(|| inline::reference_end(&ch, k + 1))
                .flatten();
            let Some(end) = end else {
                k += 1;
                continue;
            };
            let text = &v[at(lit)..at(k)];
            plain.push_str(text);
            stored.push_str(&escape_specialchars(text));
            let body = &v[at(k + 1)..at(end - 1)];
            let key = body.to_lowercase();
            let from_entry = self
                .stored_values
                .get(&key)
                .filter(|_| self.attributes.get(&key).is_some())
                .cloned();
            match self.attributes.resolve_reference(body) {
                Some(r) => {
                    let r = r.replace(crate::attributes::DROP, "");
                    if self.attributes.get(&key) == Some(&r)
                        && let Some(parts) = self.attributes.markup(&key)
                    {
                        let at = plain.len();
                        markup.extend(
                            parts
                                .iter()
                                .map(|(r, subs)| (at + r.start..at + r.end, *subs)),
                        );
                    }
                    stored.push_str(from_entry.as_deref().unwrap_or(&r));
                    plain.push_str(&r);
                }
                None => {
                    let raw = &v[at(k)..at(end)];
                    plain.push_str(raw);
                    stored.push_str(&escape_specialchars(raw));
                }
            }
            k = end;
            lit = end;
        }
        let text = &v[at(lit)..];
        plain.push_str(text);
        stored.push_str(&escape_specialchars(text));
        // a reference that drops its line leaves nothing of a value on one line
        // (`sub_attributes`)
        if plain.contains(crate::attributes::DROP_LINE) {
            return EntryValue::default();
        }
        EntryValue {
            plain,
            stored,
            markup,
        }
    }

    /// An attribute entry, with any value continuation lines.
    fn attribute_entry(&mut self, l: Line<'s>) {
        let e = lines::attribute_entry(l.text).expect("attribute entry");
        let joined = self.entry_value_text(self.i).0;
        let value = match (&e.bang, &e.value) {
            (Some(_), _) => None,
            (None, _) => Some(joined.as_str()),
        };
        let name = &l.text[e.name.clone()];
        let (value, stored, markup) = match value.map(|v| self.entry_value(v)) {
            Some(v) => (Some(v.plain), Some(v.stored), v.markup),
            None => (None, None, Vec::new()),
        };
        // `Parser.store_attribute`: a `leveloffset` of `+n` or `-n` is relative.
        let value = match value {
            Some(v) if name == "leveloffset" && v.starts_with(['+', '-']) => {
                Some((self.leveloffset() + preprocessor::leading_int(&v)).to_string())
            }
            v => v,
        };
        let set = self.attributes.set_from_document(name, value.as_deref());
        let stored = match (&value, stored) {
            // a relative `leveloffset`, resolved
            (Some(v), Some(_)) if name == "leveloffset" => Some(v.clone()),
            (_, stored) => stored,
        };
        if set {
            self.timeline.record(l.offset, name, value.as_deref());
            if !markup.is_empty() {
                self.attributes.set_markup(name, markup.clone());
                self.timeline.record_markup(l.offset, markup);
            }
            match &stored {
                Some(v) => self.stored_values.insert(name.to_lowercase(), v.clone()),
                None => self.stored_values.remove(&name.to_lowercase()),
            };
        }
        self.entry_values.insert(l.offset, stored);
        self.sink.start(ATTRIBUTE_ENTRY, l.offset);
        self.tok(COLON, l, 0..1);
        if let Some(b) = e.bang.clone().filter(|b| b.start < e.name.start) {
            self.tok(BANG, l, b);
        }
        self.tok(ATTRIBUTE_NAME, l, e.name.clone());
        if let Some(b) = e.bang.clone().filter(|b| b.start > e.name.start) {
            self.tok(BANG, l, b);
        }
        let colon =
            e.name.end + usize::from(e.bang.as_ref().is_some_and(|b| b.start > e.name.start));
        self.tok(COLON, l, colon..colon + 1);
        self.i += 1;
        if let Some(value) = e.value {
            self.tok(WHITESPACE, l, colon + 1..value.start);
            let mut line = l;
            let mut range = value;
            let mut con = None;
            loop {
                let text = &line.text[range.clone()];
                match lines::value_continuation(text, con) {
                    Some(cont) => {
                        con = text.chars().last();
                        let cont = range.start + cont.start..range.start + cont.end;
                        self.tok(ATTRIBUTE_VALUE, line, range.start..cont.start);
                        self.tok(LINE_CONTINUATION, line, cont);
                        match self.peek() {
                            Some(next) if !next.text.is_empty() => {
                                self.sink.eol();
                                let indent = next.text.len() - next.text.trim_start().len();
                                self.tok(WHITESPACE, next, 0..indent);
                                line = next;
                                range = indent..next.text.len();
                                self.i += 1;
                            }
                            _ => break,
                        }
                    }
                    None => {
                        self.tok(ATTRIBUTE_VALUE, line, range);
                        break;
                    }
                }
            }
        }
        self.sink.finish();
        self.sink.eol();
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

    // ------------------------------------------------------------------- blocks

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

    /// The lines of a verbatim block or paragraph: kept as they are (`TEXT` tokens), or, when
    /// `subs` does more than the verbatim substitutions, inline markup from the first line
    /// that isn't blank to the last (Asciidoctor drops the blank lines around verbatim
    /// content).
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

    /// Whether `text` ends a paragraph (`StartOfBlockProc`, plus `StartOfListProc` in lists).
    /// Whether a line after the first ends a paragraph (`read_paragraph_lines`: a blank line,
    /// a list continuation, wherever the paragraph is, and a block's start).
    fn ends_paragraph(text: &str, ctx: Ctx) -> bool {
        text.is_empty()
            || lines::is_list_continuation(text)
            || lines::delimiter(text).is_some()
            || lines::is_block_attribute_line(text)
            || (ctx.in_list && Self::item_trait(text).is_some())
    }

    /// Reads the lines of a paragraph starting at the current line: up to a blank line or a
    /// line that starts a block. Comment lines in between are dropped from the text.
    /// Returns (content lines, comment lines).
    fn paragraph_lines(&mut self, ctx: Ctx) -> (Vec<Line<'s>>, Vec<Line<'s>>) {
        let mut content = vec![self.peek().unwrap()];
        let mut comments = Vec::new();
        self.i += 1;
        while let Some(l) = self.peek() {
            if Self::ends_paragraph(l.text, ctx) {
                break;
            }
            if lines::is_comment_line(l.text) {
                comments.push((self.i, l));
            } else {
                content.push(l);
            }
            self.i += 1;
        }
        // Comment lines after the last line of text are left to stand on their own.
        let last = content.last().unwrap().offset;
        if let Some(&(index, _)) = comments.iter().find(|(_, c)| c.offset > last) {
            self.i = index;
        }
        let comments = comments
            .into_iter()
            .map(|(_, c)| c)
            .filter(|c| c.offset < last)
            .collect();
        (content, comments)
    }

    /// Marks comment lines read as part of a paragraph as trivia (with their line terminator).
    fn comment_trivia(&mut self, comments: &[Line<'s>], before: usize) {
        for c in comments.iter().filter(|c| c.offset < before) {
            let end = self.sink.take_line_end(c.end());
            self.sink.add_trivia(c.offset, end, COMMENT);
        }
    }

    fn paragraph(
        &mut self,
        checkpoint: Option<Checkpoint>,
        first: Line<'s>,
        ctx: Ctx,
        meta: &Meta,
    ) {
        if meta.style_is(&VERBATIM_STYLES) {
            return self.verbatim_paragraph(checkpoint, first, meta);
        }
        let (content, comments) = self.paragraph_lines(ctx);
        // The quote shorthands apply to a paragraph with no style (or one it ignores).
        let plain = meta.style.as_deref().is_none_or(|s| {
            s == "normal"
                || !(lines::PARAGRAPH_STYLES.contains(&s) || lines::ADMONITION_STYLES.contains(&s))
        });
        if plain && first.text.starts_with("> ") {
            return self.markdown_quote(checkpoint, first, content, &comments);
        }
        if plain && let Some(n) = Self::air_quote_lines(&content) {
            return self.quoted_paragraph(checkpoint, &content[..n], content[n], &comments);
        }
        self.start_block(checkpoint, PARAGRAPH, first);
        let last_end = content.last().unwrap().end();
        self.comment_trivia(&comments, last_end);
        let verbatim = meta.style_is(&["pass", "comment"]);
        let mut segments: Vec<(usize, &str)> = content.iter().map(|l| (l.offset, l.text)).collect();
        if meta.style_is(&["normal"]) && lines::is_literal_line(first.text) {
            // `[normal]` over an indented paragraph: the common indentation is not part of
            // the text (`adjust_indentation!`).
            let indent = |t: &str| t.len() - t.trim_start_matches([' ', '\t']).len();
            let common = content.iter().map(|l| indent(l.text)).min().unwrap_or(0);
            for (segment, l) in segments.iter_mut().zip(&content) {
                self.sink
                    .add_trivia(l.offset, l.offset + common, WHITESPACE);
                *segment = (l.offset + common, &l.text[common..]);
            }
        }
        if !verbatim && let Some((label, text_start)) = lines::admonition_label(first.text) {
            self.tok(ADMONITION_LABEL, first, label.clone());
            self.tok(WHITESPACE, first, label.end..text_start);
            segments[0] = (first.offset + text_start, &first.text[text_start..]);
        }
        if verbatim {
            let subs = if meta.style_is(&["comment"]) {
                inline::Subs::NONE
            } else {
                Self::block_subs(meta, inline::Subs::NONE)
            };
            self.verbatim_content(&content, subs, meta, Layout::Kept);
        } else {
            let hardbreaks = meta.options.iter().any(|o| o == "hardbreaks");
            self.inline_in(
                &segments,
                inline::Context {
                    hardbreaks,
                    subs: Self::block_subs(meta, inline::Subs::NORMAL),
                    ..Default::default()
                },
            );
        }
        self.sink.eol();
        self.sink.finish();
    }

    /// A paragraph with a verbatim style (`[source]`, `[listing]`, `[literal]`, `[verse]`):
    /// its lines run to a blank line or a list continuation, comment lines included
    /// (`Parser.build_block` with the verbatim content model).
    fn verbatim_paragraph(&mut self, checkpoint: Option<Checkpoint>, first: Line<'s>, meta: &Meta) {
        self.start_block(checkpoint, PARAGRAPH, first);
        let mut content = vec![first];
        self.i += 1;
        while let Some(l) = self.peek() {
            if l.text.is_empty() || lines::is_list_continuation(l.text) {
                break;
            }
            content.push(l);
            self.i += 1;
        }
        if meta.style_is(&["verse"]) {
            // verse keeps its lines, but its text has the normal substitutions
            let segments: Vec<(usize, &str)> = content.iter().map(|l| (l.offset, l.text)).collect();
            let hardbreaks = meta.options.iter().any(|o| o == "hardbreaks");
            self.inline_in(
                &segments,
                inline::Context {
                    hardbreaks,
                    subs: Self::block_subs(meta, inline::Subs::NORMAL),
                    ..Default::default()
                },
            );
        } else {
            let subs = Self::block_subs(meta, inline::Subs::VERBATIM);
            let layout = match meta.style.as_deref() {
                Some(style @ ("listing" | "source")) => {
                    self.source_attributes(first.offset, style, meta, None)
                }
                _ => Layout::Verbatim,
            };
            self.verbatim_content(&content, subs, meta, layout);
        }
        self.sink.eol();
        self.sink.finish();
    }

    /// A Markdown blockquote (`> text`): its lines without the `> ` are parsed as blocks, the
    /// last one possibly being an attribution (`-- Author, Source`). As `Parser.next_block`.
    fn markdown_quote(
        &mut self,
        checkpoint: Option<Checkpoint>,
        first: Line<'s>,
        content: Vec<Line<'s>>,
        comments: &[Line<'s>],
    ) {
        self.start_block(checkpoint, MARKDOWN_QUOTE, first);
        let last_end = content.last().unwrap().end();
        self.comment_trivia(comments, last_end);
        let mut inner = Vec::with_capacity(content.len());
        for l in content {
            let marker = if l.text == ">" {
                1
            } else if l.text.starts_with("> ") {
                2
            } else {
                0
            };
            if marker > 0 {
                self.sink
                    .add_trivia(l.offset, l.offset + marker, QUOTE_MARKER);
            }
            inner.push(Line {
                text: &l.text[marker..],
                offset: l.offset + marker,
                lineno: l.lineno,
            });
        }
        let credit = if inner.last().unwrap().text.starts_with("-- ") {
            let credit = inner.pop();
            while inner.last().is_some_and(|l| l.text.is_empty()) {
                inner.pop();
            }
            credit
        } else {
            None
        };
        // The content is parsed on its own, as Asciidoctor does with a new reader.
        let lines = std::mem::replace(&mut self.lines, inner);
        let blanked = std::mem::take(&mut self.blanked);
        let (i, limit) = (self.i, self.limit);
        self.i = 0;
        self.limit = self.lines.len();
        self.blocks(Ctx {
            sections: None,
            in_list: false,
        });
        self.lines = lines;
        self.blanked = blanked;
        (self.i, self.limit) = (i, limit);
        if let Some(c) = credit {
            self.attribution(c);
        }
        self.sink.finish();
    }

    /// If the lines of a paragraph are an air quote (`"text"` then `-- Author, Source`), the
    /// number of lines before the attribution.
    fn air_quote_lines(content: &[Line<'s>]) -> Option<usize> {
        let n = content.len().checked_sub(1).filter(|&n| n > 0)?;
        let last = content[n - 1].text;
        let ok = content[0].text.starts_with('"')
            && content[n].text.starts_with("-- ")
            && last.ends_with('"')
            && (n > 1 || last.len() >= 2);
        ok.then_some(n)
    }

    /// An air-quoted paragraph: the text between the quotes, then the attribution line.
    fn quoted_paragraph(
        &mut self,
        checkpoint: Option<Checkpoint>,
        content: &[Line<'s>],
        credit: Line<'s>,
        comments: &[Line<'s>],
    ) {
        let first = content[0];
        let last = content[content.len() - 1];
        self.start_block(checkpoint, QUOTED_PARAGRAPH, first);
        self.comment_trivia(comments, credit.offset);
        self.sink
            .add_trivia(first.offset, first.offset + 1, QUOTE_MARKER);
        self.sink
            .add_trivia(last.end() - 1, last.end(), QUOTE_MARKER);
        let n = content.len();
        let segments: Vec<(usize, &str)> = content
            .iter()
            .enumerate()
            .map(|(k, l)| {
                let start = usize::from(k == 0);
                let end = l.text.len() - usize::from(k == n - 1);
                (l.offset + start, &l.text[start..end])
            })
            .collect();
        self.inline(&segments);
        self.sink.eol();
        self.attribution(credit);
        self.sink.finish();
    }

    /// The attribution line of a quote shorthand (`-- Author, Source`).
    fn attribution(&mut self, l: Line<'s>) {
        self.sink.start(ATTRIBUTION, l.offset);
        self.tok(ATTRIBUTION_MARKER, l, 0..3);
        self.inline(&[(l.offset + 3, &l.text[3..])]);
        self.sink.finish();
        self.sink.eol();
    }

    /// An indented (literal) paragraph. `after_blank_in_list` is for one a list item takes after
    /// blank lines: it runs to the next blank line or list continuation, even over list item
    /// lines (`Parser.read_lines_for_list_item`).
    fn literal_paragraph(
        &mut self,
        checkpoint: Option<Checkpoint>,
        first: Line<'s>,
        ctx: Ctx,
        after_blank_in_list: bool,
    ) {
        self.start_block(checkpoint, LITERAL_PARAGRAPH, first);
        // Unlike a normal paragraph, comment lines are kept: the content is verbatim.
        let mut content = vec![first];
        self.i += 1;
        while let Some(l) = self.peek() {
            let ends = if after_blank_in_list {
                l.text.is_empty() || lines::is_list_continuation(l.text)
            } else {
                Self::ends_paragraph(l.text, ctx)
            };
            if ends {
                break;
            }
            content.push(l);
            self.i += 1;
        }
        self.sink.start(VERBATIM_CONTENT, first.offset);
        for l in &content {
            self.tok(TEXT, *l, 0..l.text.len());
        }
        self.sink.finish();
        self.sink.eol();
        self.sink.finish();
    }

    // -------------------------------------------------------------------- lists

    /// The sibling trait of `text` if it is a list item line of any kind
    /// (`AnyListRx` with `Parser.resolve_list_marker`).
    fn item_trait(text: &str) -> Option<String> {
        if let Some(item) = lines::list_item(text) {
            return Some(lines::marker_trait(&text[item.marker]));
        }
        lines::dlist_item(text).map(|d| format!("dlist:{}", &text[d.marker]))
    }

    /// Whether `text` is a sibling of the items of a list whose trait is `sibling`
    /// (`is_sibling_list_item?`).
    fn is_sibling(text: &str, sibling: &str) -> bool {
        Self::item_trait(text).is_some_and(|t| t == sibling)
    }

    /// `NESTABLE_LIST_CONTEXTS` (or only `:dlist` within a nested list): whether `text` starts
    /// a list an item can hold, and whether it is a description list term with no text.
    fn nestable(text: &str, only_dlist: bool) -> Option<bool> {
        if !only_dlist
            && lines::list_item(text)
                .is_some_and(|i| matches!(i.kind, ListKind::Unordered | ListKind::Ordered))
        {
            return Some(false);
        }
        lines::dlist_item(text).map(|d| d.text.is_none())
    }

    /// The lines of a literal paragraph a list item takes (`read_lines_until
    /// break_on_blank_lines, break_on_list_continuation`, for a description list not over a
    /// sibling): where they end.
    fn literal_lines_end(&self, mut k: usize, dlist: bool, sibling: &str) -> usize {
        let first = k;
        while let Some(l) = self.line_at(k) {
            if l.text.is_empty()
                || (k > first && lines::is_list_continuation(l.text))
                || (dlist && Self::is_sibling(l.text, sibling))
            {
                break;
            }
            k += 1;
        }
        k
    }

    /// `Parser.read_lines_for_list_item`: the lines of the list item whose content starts at
    /// line `from`. `sibling` is the trait of the list's items; `has_text`, whether the item
    /// has text (always, but for a description list term without any).
    fn item_lines(&self, from: usize, dlist: bool, sibling: &str, mut has_text: bool) -> ItemLines {
        #[derive(Clone, Copy, PartialEq)]
        enum Continuation {
            Inactive,
            Active,
            Frozen,
        }
        // What the buffer holds: a line, a list continuation (`ListContinuationString`), or a
        // list continuation replaced by an empty line (`ListContinuationPlaceholder`), which is
        // also a list continuation.
        #[derive(Clone, Copy, PartialEq)]
        enum Kind {
            Line,
            Marker,
            Placeholder,
        }
        let mut buffer: Vec<(usize, Kind)> = Vec::new();
        let mut blanked = Vec::new();
        let mut continuation = Continuation::Inactive;
        let mut within_nested_list = false;
        let mut detached = None;
        let mut k = from;
        let empty = |this: &Self, entry: &(usize, Kind)| match entry.1 {
            Kind::Placeholder => true,
            Kind::Marker => false,
            Kind::Line => this.line_at(entry.0).is_some_and(|l| l.text.is_empty()),
        };
        while let Some(l) = self.line_at(k) {
            let text = l.text;
            if Self::is_sibling(text, sibling) {
                break;
            }
            // a list continuation an outer item's reader made a placeholder is one still
            // (Ruby's placeholder is a `ListContinuationMarker`)
            let placeholder = self.blanked.contains(&k);
            let marker = placeholder || lines::is_list_continuation(text);
            let kind = if placeholder {
                Kind::Placeholder
            } else if marker {
                Kind::Marker
            } else {
                Kind::Line
            };
            if let Some(last) = buffer.last_mut()
                && last.1 != Kind::Line
            {
                if continuation == Continuation::Inactive {
                    continuation = Continuation::Active;
                    has_text = true;
                    if !within_nested_list {
                        last.1 = Kind::Placeholder;
                    }
                }
                // adjacent list continuations (a syntax error): the second stays, the others go
                if marker {
                    if continuation != Continuation::Frozen {
                        continuation = Continuation::Frozen;
                        buffer.push((k, kind));
                    } else {
                        blanked.push(k);
                    }
                    k += 1;
                    continue;
                }
            }
            let prev_empty = buffer.last().is_some_and(|e| empty(self, e));
            if let Some(d) = lines::delimiter(text) {
                // a delimited block breaks the item unless a list continuation attaches it
                if continuation != Continuation::Active {
                    break;
                }
                let closing = match d.kind {
                    lines::DelimiterKind::Fenced => "```",
                    _ => text,
                };
                buffer.push((k, Kind::Line));
                k += 1;
                while let Some(l) = self.line_at(k) {
                    buffer.push((k, Kind::Line));
                    k += 1;
                    if l.text == closing {
                        break;
                    }
                }
                continuation = Continuation::Inactive;
                continue;
            } else if dlist
                && continuation != Continuation::Active
                && lines::is_block_attribute_line(text)
            {
                // block attribute lines break a description list unless a list follows
                let mut j = k + 1;
                let interrupt = loop {
                    match self.line_at(j) {
                        Some(n) if lines::delimiter(n.text).is_some() => break true,
                        Some(n) if n.text.is_empty() || lines::is_block_attribute_line(n.text) => {
                            j += 1;
                        }
                        Some(n)
                            if Self::item_trait(n.text).is_some()
                                && !Self::is_sibling(n.text, sibling) =>
                        {
                            break false;
                        }
                        Some(_) => break true,
                        None => break false,
                    }
                };
                if interrupt {
                    break;
                }
                buffer.extend((k..j).map(|j| (j, Kind::Line)));
                k = j;
                continue;
            } else if continuation == Continuation::Active && !text.is_empty() {
                if lines::is_literal_line(text) {
                    let end = self.literal_lines_end(k, dlist, sibling);
                    buffer.extend((k..end).map(|j| (j, Kind::Line)));
                    k = end;
                    continuation = Continuation::Inactive;
                    continue;
                }
                buffer.push((k, kind));
                // block metadata plays out until the block comes
                if !(lines::block_title(text).is_some()
                    || lines::is_block_attribute_line(text)
                    || lines::attribute_entry(text).is_some())
                {
                    if let Some(no_text) = Self::nestable(text, within_nested_list) {
                        within_nested_list = true;
                        if no_text {
                            has_text = false;
                        }
                    }
                    continuation = Continuation::Inactive;
                }
            } else if prev_empty {
                // after a blank line: on to the next line of content
                if text.is_empty() {
                    let next = self.next_nonblank(k);
                    let Some(n) = self.line_at(next) else {
                        k = next;
                        break;
                    };
                    k = next;
                    if Self::is_sibling(n.text, sibling) {
                        break;
                    }
                }
                let text = self.line_at(k).map_or("", |l| l.text);
                if lines::is_list_continuation(text) {
                    detached = Some(buffer.len());
                    buffer.push((k, Kind::Marker));
                } else if has_text {
                    if Self::is_sibling(text, sibling) {
                        break;
                    }
                    if let Some(no_text) = Self::nestable(text, false) {
                        buffer.push((k, Kind::Line));
                        within_nested_list = true;
                        if no_text {
                            has_text = false;
                        }
                    } else if lines::is_literal_line(text) {
                        // a literal paragraph offset by blank lines
                        let end = self.literal_lines_end(k, dlist, sibling);
                        buffer.extend((k..end).map(|j| (j, Kind::Line)));
                        k = end;
                        continue;
                    } else {
                        break;
                    }
                } else {
                    // a description list term without text takes what follows as its text
                    if !within_nested_list {
                        buffer.pop();
                    }
                    buffer.push((k, Kind::Line));
                    has_text = true;
                }
            } else if marker {
                has_text = true;
                buffer.push((k, kind));
            } else {
                if !text.is_empty() {
                    has_text = true;
                    if let Some(no_text) = Self::nestable(text, within_nested_list) {
                        within_nested_list = true;
                        if no_text {
                            has_text = false;
                        }
                    }
                }
                buffer.push((k, Kind::Line));
            }
            k += 1;
        }
        if let Some(d) = detached {
            buffer[d].1 = Kind::Placeholder;
        }
        // a trailing list continuation goes, and the blank lines before it
        while let Some(last) = buffer.last().copied() {
            if last.1 != Kind::Line {
                buffer.pop();
                blanked.push(last.0);
                break;
            } else if empty(self, &last) {
                buffer.pop();
            } else {
                break;
            }
        }
        blanked.extend(
            buffer
                .iter()
                .filter(|e| e.1 == Kind::Placeholder)
                .map(|e| e.0),
        );
        // the lines skipped over: blank lines, and list continuations that go
        let kept: HashSet<usize> = buffer.iter().map(|e| e.0).collect();
        for j in from..k {
            if !kept.contains(&j)
                && self
                    .line_at(j)
                    .is_some_and(|l| lines::is_list_continuation(l.text))
            {
                blanked.push(j);
            }
        }
        blanked.sort_unstable();
        blanked.dedup();
        // `parse_list_item`: the content is adjacent if its first line (past comment lines)
        // has text
        let adjacent = buffer
            .iter()
            .find(|e| {
                e.1 != Kind::Line
                    || !self
                        .line_at(e.0)
                        .is_some_and(|l| lines::is_comment_line(l.text))
            })
            .is_some_and(|e| !empty(self, e));
        let has_content = buffer.iter().any(|e| {
            e.1 == Kind::Line
                && self
                    .line_at(e.0)
                    .is_some_and(|l| !l.text.is_empty() && !lines::is_comment_line(l.text))
        });
        ItemLines {
            has_content,
            start: buffer.first().map_or(from, |e| e.0),
            end: buffer.last().map_or(from, |e| e.0 + 1),
            consumed: k,
            blanked,
            adjacent,
        }
    }

    /// Makes the list continuations an item's reader drops or reads as blank lines blank, their
    /// text trivia.
    fn blank_continuations(&mut self, blanked: &[usize]) {
        for &j in blanked {
            let l = self.lines[j];
            if self.blanked.insert(j) {
                self.sink.add_trivia(l.offset, l.end(), LIST_CONTINUATION);
            }
        }
    }

    /// The body of a list item, its lines read by [`Self::item_lines`]: its text (from
    /// `text_start` on the item line, folding the adjacent lines in) and its blocks
    /// (`Parser.parse_list_item`). Without `text_start` (a description list term without
    /// text), adjacent lines are its text.
    fn item_body(
        &mut self,
        item_line: usize,
        text_start: Option<usize>,
        fold: bool,
        lines: &ItemLines,
    ) {
        self.blank_continuations(&lines.blanked);
        let ctx = Ctx {
            sections: None,
            in_list: true,
        };
        let limit = lines.end.min(self.limit).max(item_line + 1);
        let outer = std::mem::replace(&mut self.limit, limit);
        let first = self.lines[item_line];
        match text_start {
            Some(start) => {
                self.i = item_line;
                self.principal(first, start, fold, false);
            }
            None => {
                self.sink.eol();
                self.i = item_line + 1;
                if lines.adjacent {
                    self.text_only_principal();
                }
            }
        }
        if self.i < lines.start {
            self.i = lines.start.min(self.limit);
        }
        self.blocks(ctx);
        self.limit = outer;
        self.i = self.i.max(lines.consumed);
    }

    /// The first block of a description list term without text, read for text only
    /// (`next_block text_only: true`): past comment and block attribute lines (dropped), the
    /// paragraph that follows, whatever its lines look like, is its text.
    fn text_only_principal(&mut self) {
        let mut k = self.i;
        while self.line_at(k).is_some_and(|l| {
            l.text.is_empty()
                || lines::is_block_attribute_line(l.text)
                || lines::is_comment_line(l.text)
        }) {
            k += 1;
        }
        let Some(next) = self.line_at(k) else { return };
        // a delimited block, a list, or a styled block is no text; breaks and block macros
        // aren't looked for (`next_block` with `text_only`)
        let indented = lines::is_literal_line(next.text);
        let styled = (self.i..k).any(|j| {
            let t = self.lines[j].text;
            lines::is_block_attribute_line(t) && !t.starts_with("[[") && {
                let style = t[1..t.len() - 1].split(',').next().unwrap_or("").trim();
                !style.is_empty() && style != "normal" && !style.starts_with(['#', '.', '%'])
            }
        });
        if styled
            || lines::delimiter(next.text).is_some()
            || lines::dlist_item(next.text).is_some()
            || lines::list_item(next.text)
                .is_some_and(|i| !(indented && i.kind == ListKind::Callout))
        {
            return;
        }
        for j in self.i..k {
            let l = self.lines[j];
            if l.text.is_empty() {
                continue;
            }
            let end = self.sink.take_line_end(l.end());
            let kind = if lines::is_comment_line(l.text) {
                COMMENT
            } else {
                DROPPED_METADATA
            };
            self.sink.add_trivia(l.offset, end, kind);
        }
        self.i = k;
        let indent = next.text.len() - next.text.trim_start_matches([' ', '\t']).len();
        self.tok(WHITESPACE, next, 0..indent);
        self.principal(next, indent, false, true);
    }

    fn list(&mut self, checkpoint: Option<Checkpoint>, first: Line<'s>, item: ListItemLine) {
        let trait_ = lines::marker_trait(&first.text[item.marker.clone()]);
        self.start_block(checkpoint, LIST, first);
        let mut line = first;
        let mut item = item;
        loop {
            let at = self.i;
            self.sink.start(LIST_ITEM, line.offset);
            self.tok(WHITESPACE, line, 0..item.marker.start);
            self.tok(LIST_MARKER, line, item.marker.clone());
            self.tok(WHITESPACE, line, item.marker.end..item.text);
            // `Parser.parse_list_item`: an unordered list item whose text starts with a
            // checkbox is a checklist item
            let rest = &line.text[item.text..];
            let checkbox = matches!(line.text.as_bytes()[item.marker.start], b'*' | b'-')
                && !self.bibliography_items
                && ["[ ] ", "[x] ", "[*] "].iter().any(|c| rest.starts_with(c));
            let text_start = if checkbox {
                self.tok(CHECKBOX, line, item.text..item.text + 3);
                self.tok(WHITESPACE, line, item.text + 3..item.text + 4);
                item.text + 4
            } else {
                item.text
            };
            let lines = self.item_lines(at + 1, false, &trait_, true);
            self.item_body(at, Some(text_start), true, &lines);
            self.sink.finish();
            // `Parser.parse_list`: the next item, past blank lines
            let k = self.next_nonblank(self.i);
            match self
                .line_at(k)
                .and_then(|l| lines::list_item(l.text).map(|it| (l, it)))
            {
                Some((l, it)) if lines::marker_trait(&l.text[it.marker.clone()]) == trait_ => {
                    self.advance_to(k);
                    line = l;
                    item = it;
                }
                _ => break,
            }
        }
        self.sink.finish();
    }

    /// A description list (`Parser.parse_description_list`). A term with no description is
    /// grouped with the next one into the same item.
    fn dlist(&mut self, checkpoint: Option<Checkpoint>, first: Line<'s>, d: DlistLine) {
        let trait_ = format!("dlist:{}", &first.text[d.marker.clone()]);
        self.start_block(checkpoint, LIST, first);
        let (mut line, mut d) = (first, d);
        let mut item_open = false;
        loop {
            let at = self.i;
            if !item_open {
                self.sink.start(LIST_ITEM, line.offset);
                item_open = true;
            }
            self.sink.start(DLIST_TERM, line.offset);
            self.tok(WHITESPACE, line, 0..d.term.start);
            self.inline(&[(line.offset + d.term.start, &line.text[d.term.clone()])]);
            self.tok(LIST_MARKER, line, d.marker.clone());
            self.sink.finish();
            let lines = self.item_lines(at + 1, true, &trait_, d.text.is_some());
            if let Some(text) = d.text {
                self.tok(WHITESPACE, line, d.marker.end..text);
            }
            self.item_body(at, d.text, false, &lines);
            // a term with neither text nor blocks is grouped with the next one
            let described = d.text.is_some() || lines.has_content;
            if described {
                self.sink.finish();
                item_open = false;
            }
            match self
                .line_at(self.i)
                .and_then(|l| lines::dlist_item(l.text).map(|d| (l, d)))
            {
                Some((l, next)) if format!("dlist:{}", &l.text[next.marker.clone()]) == trait_ => {
                    line = l;
                    d = next;
                }
                _ => break,
            }
        }
        if item_open {
            self.sink.finish();
        }
        self.sink.finish();
    }

    /// The principal text of a list item: a paragraph starting at `text_start` on the current
    /// line, which list item lines and list continuations also end. With `fold` (the items of
    /// lists other than description lists), text after block attribute lines right below the
    /// item line is part of it. `own_line`: the text starts on a line of its own, below the
    /// term of a description list item, rather than on the item line.
    fn principal(&mut self, first: Line<'s>, text_start: usize, fold: bool, own_line: bool) {
        let ctx = Ctx {
            sections: None,
            in_list: true,
        };
        let (mut content, mut comments) = self.paragraph_lines(ctx);
        if fold && content.len() == 1 {
            // `Parser.parse_list_item`: the item's next lines are parsed as text only, so
            // block attribute lines and anchors (and comments) are read as metadata; if a
            // paragraph follows, it is folded into the principal text, and the metadata is lost.
            let mut k = self.i;
            while self.line_at(k).is_some_and(|l| {
                lines::is_block_attribute_line(l.text) || lines::is_comment_line(l.text)
            }) {
                k += 1;
            }
            let folds = k > self.i
                && self.line_at(k).is_some_and(|l| {
                    !Self::ends_paragraph(l.text, ctx) && lines::delimiter(l.text).is_none()
                });
            if folds {
                for j in self.i..k {
                    let l = self.lines[j];
                    let end = self.sink.take_line_end(l.end());
                    let kind = if lines::is_comment_line(l.text) {
                        COMMENT
                    } else {
                        DROPPED_METADATA
                    };
                    self.sink.add_trivia(l.offset, end, kind);
                }
                self.i = k;
                let (more, more_comments) = self.paragraph_lines(ctx);
                content.extend(more);
                comments.extend(more_comments);
            }
        }
        self.comment_trivia(&comments, content.last().unwrap().end());
        let mut segments: Vec<(usize, &str)> = content.iter().map(|l| (l.offset, l.text)).collect();
        segments[0] = (first.offset + text_start, &first.text[text_start..]);
        // `Parser.parse_list_item`: the lines after the item line are read as a block of their
        // own (`next_block`), folded into the text; if its first line is indented, their
        // common indentation goes (`adjust_indentation!`)
        let own = usize::from(!own_line);
        if content
            .get(own)
            .is_some_and(|l| l.text.starts_with([' ', '\t']))
        {
            let indent = |t: &str| t.len() - t.trim_start().len();
            let common = content[own..]
                .iter()
                .map(|l| indent(l.text))
                .min()
                .unwrap_or(0);
            for (segment, l) in segments.iter_mut().zip(&content).skip(1) {
                self.sink
                    .add_trivia(l.offset, l.offset + common, WHITESPACE);
                *segment = (l.offset + common, &l.text[common..]);
            }
        }
        self.inline_in(
            &segments,
            inline::Context {
                bibliography: self.bibliography_items,
                ..Default::default()
            },
        );
        self.sink.eol();
    }
}

/// Emits inline content made of line segments `(source offset, text)`, joined by line
/// terminators, as an `INLINES` node. `resolve` gives the value of an attribute reference
/// from what is between its braces; the values go in `values`, by source offset.
/// The substitutions and content of an attribute value `pass:subs[content]`
/// (`AttributeEntryPassMacroRx`).
fn pass_value(value: &str) -> Option<(&str, &str)> {
    let rest = value.strip_prefix("pass:")?;
    let open = rest.find('[')?;
    let spec = &rest[..open];
    let valid = spec.is_empty()
        || (spec.starts_with(|c: char| c.is_ascii_lowercase())
            && spec
                .split(',')
                .all(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase() || c == '-')));
    (valid && rest.ends_with(']')).then(|| (spec, &rest[open + 1..rest.len() - 1]))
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

fn emit_inline_content(
    sink: &mut Sink<'_>,
    segments: &[(usize, &str)],
    attributes: &mut Attributes,
    stored: &HashMap<String, String>,
    values: &mut HashMap<usize, String>,
    markup: &mut HashMap<usize, inline::ValueMarkup>,
    context: inline::Context,
) {
    let map = TextMap::new(segments);
    if map.text.is_empty() {
        return;
    }
    let parsed = inline::parse(
        &map.text,
        &mut |body| attributes.resolve_reference(body),
        context,
    );
    for (offset, value) in parsed.values {
        let mut value = value;
        let name = map.text[offset..]
            .strip_prefix('{')
            .and_then(|r| r.split_once('}'))
            .map(|(name, _)| name.to_lowercase());
        let parts = name.as_deref().and_then(|n| attributes.markup(n));
        let after = parsed.values_subs.get(&offset).copied();
        if after.is_some()
            && parts.is_none()
            && let Some(as_stored) = name.as_deref().and_then(|n| stored.get(n))
        {
            // the special characters of the value were escaped when it was set
            value = as_stored.clone();
        }
        if parts.is_some() || after.is_some() {
            let parts = parts.cloned().unwrap_or_default();
            markup.insert(map.to_source(offset), inline::ValueMarkup { parts, after });
        }
        values.insert(map.to_source(offset), value);
    }
    sink.start(INLINES, map.to_source(0));
    emit_inlines(
        sink,
        &map,
        &parsed.escapes,
        &parsed.inlines,
        0,
        map.text.len(),
    );
    sink.finish();
}

fn emit_inlines(
    sink: &mut Sink<'_>,
    map: &TextMap,
    escapes: &[usize],
    items: &[Inline],
    start: usize,
    end: usize,
) {
    let mut cur = start;
    for item in items {
        let r = item.range();
        emit_gap(sink, map, escapes, cur, r.start);
        match item {
            Inline::Text(r) => sink.token(TEXT, map.to_source(r.start), map.to_source(r.end)),
            Inline::Break(r) => {
                sink.token(HARD_BREAK, map.to_source(r.start), map.to_source(r.end));
            }
            Inline::Reference(r) => {
                sink.token(
                    ATTRIBUTE_REFERENCE,
                    map.to_source(r.start),
                    map.to_source(r.end),
                );
            }
            Inline::Macro(m) => {
                sink.start(m.kind, map.to_source(r.start));
                let mut at = r.start;
                for part in &m.parts {
                    // between parts, only escaping backslashes (`[\{name}]`)
                    let range = part.range();
                    emit_gap(sink, map, escapes, at, range.start);
                    at = range.end;
                    match part {
                        inline::Part::Token(kind, t) => {
                            sink.token(*kind, map.to_source(t.start), map.to_source(t.end));
                        }
                        inline::Part::Reference(t) => sink.token(
                            ATTRIBUTE_REFERENCE,
                            map.to_source(t.start),
                            map.to_source(t.end),
                        ),
                        inline::Part::Text(t, children) => {
                            let kind = if m.kind == PASS {
                                PASS_CONTENT
                            } else {
                                LINK_TEXT
                            };
                            sink.start(kind, map.to_source(t.start));
                            emit_inlines(sink, map, escapes, children, t.start, t.end);
                            sink.finish();
                        }
                    }
                }
                sink.finish();
            }
            Inline::Span(s) => {
                sink.start(s.kind, map.to_source(r.start));
                if let Some(a) = &s.attrlist {
                    sink.start(INLINE_ATTRLIST, map.to_source(a.start));
                    sink.token(
                        L_BRACKET,
                        map.to_source(a.start),
                        map.to_source(a.start + 1),
                    );
                    sink.token(
                        ATTRLIST,
                        map.to_source(a.start + 1),
                        map.to_source(a.end - 1),
                    );
                    sink.token(R_BRACKET, map.to_source(a.end - 1), map.to_source(a.end));
                    sink.finish();
                }
                sink.token(
                    s.mark,
                    map.to_source(s.open.start),
                    map.to_source(s.open.end),
                );
                emit_inlines(sink, map, escapes, &s.children, s.open.end, s.close.start);
                sink.token(
                    s.mark,
                    map.to_source(s.close.start),
                    map.to_source(s.close.end),
                );
                sink.finish();
            }
        }
        cur = r.end;
    }
    emit_gap(sink, map, escapes, cur, end);
}

/// Emits what lies between inline elements: only escaping backslashes.
fn emit_gap(sink: &mut Sink<'_>, map: &TextMap, escapes: &[usize], start: usize, end: usize) {
    let mut cur = start;
    while cur < end {
        let next = escapes.iter().copied().find(|&e| e >= cur && e < end);
        match next {
            Some(e) => {
                sink.token(TEXT, map.to_source(cur), map.to_source(e));
                sink.token(BACKSLASH, map.to_source(e), map.to_source(e + 1));
                cur = e + 1;
            }
            None => {
                sink.token(TEXT, map.to_source(cur), map.to_source(end));
                cur = end;
            }
        }
    }
}

/// The text of a run of lines joined by `\n`, and the mapping of its offsets to the source.
struct TextMap {
    text: String,
    /// (offset in `text`, offset in the source) of each segment.
    segments: Vec<(usize, usize)>,
}

impl TextMap {
    fn new(segments: &[(usize, &str)]) -> Self {
        let mut text = String::new();
        let mut map = Vec::with_capacity(segments.len());
        for (n, (src_offset, segment)) in segments.iter().enumerate() {
            if n > 0 {
                text.push('\n');
            }
            map.push((text.len(), *src_offset));
            text.push_str(segment);
        }
        Self {
            text,
            segments: map,
        }
    }

    /// The source offset of a text offset. The `\n` joining two segments maps to the end of
    /// the first; the source in between (line terminator, trivia) is not part of the text.
    fn to_source(&self, offset: usize) -> usize {
        let index = self.segments.partition_point(|&(start, _)| start <= offset) - 1;
        let (start, src) = self.segments[index];
        src + (offset - start)
    }
}

/// The last of the replacements (`REPLACEMENTS`, "restore entities"):
/// `\\?(&)amp;((?:[a-zA-Z][a-zA-Z]+\d{0,2}|#\d\d\d{0,4}|#x[\da-fA-F][\da-fA-F][\da-fA-F]{0,3});)`
/// gives `&` and the reference back, and an escaped one stays escaped (backslash dropped).
fn restore_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("&amp;") {
        let after = &rest[at + 5..];
        let b = after.as_bytes();
        let run = |from: usize, pred: fn(&u8) -> bool| {
            b.get(from..)
                .map_or(0, |r| r.iter().take_while(|c| pred(c)).count())
        };
        let len = if b.first() == Some(&b'#') {
            if b.get(1) == Some(&b'x') {
                let n = run(2, u8::is_ascii_hexdigit);
                (2..=5).contains(&n).then_some(2 + n)
            } else {
                let n = run(1, u8::is_ascii_digit);
                (2..=6).contains(&n).then_some(1 + n)
            }
        } else {
            let letters = run(0, u8::is_ascii_alphabetic);
            let digits = run(letters, u8::is_ascii_digit).min(2);
            (letters >= 2).then_some(letters + digits)
        }
        .filter(|&n| b.get(n) == Some(&b';'));
        let escaped = rest[..at].ends_with('\\');
        match len {
            Some(n) => {
                out.push_str(&rest[..at - usize::from(escaped)]);
                if escaped {
                    out.push_str("&amp;");
                } else {
                    out.push('&');
                }
                out.push_str(&after[..=n]);
                rest = &after[n + 1..];
            }
            None => {
                out.push_str(&rest[..at + 5]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `sub_specialchars`: `&`, `<` and `>` as character references.
pub(crate) fn escape_specialchars(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
