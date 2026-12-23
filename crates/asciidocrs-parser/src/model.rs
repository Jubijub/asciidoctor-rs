//! The semantic model of a document: what Asciidoctor's AST holds once it has parsed it.
//!
//! The syntax tree is lowered to blocks with their attributes resolved, and to inline nodes
//! with the substitutions applied (replacements, attribute references, passthroughs), cross
//! references resolved and callouts numbered. The converters (HTML, PDF) read this model;
//! [`crate::asg`] serializes it to the ASG the TCK checks, dropping what the ASG has no node
//! for (superscript, footnotes, anchors, images in text...) the way the reference adapters do.
//!
//! Locations are byte ranges `(start, end)` of the source the tree was parsed from.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use crate::ast::{self, AstNode, Block as AstBlock};
use crate::subs;
use crate::syntax::{SyntaxElement, SyntaxKind::*, SyntaxNode, SyntaxToken};

mod lower_blocks;
mod lower_inlines;

/// A range of the source: from the byte offset of the first character to the end of the last.
pub type Loc = (usize, usize);

/// A document.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    /// The attributes the attribute entries of the header set (`None`: unset), when the
    /// document has a header or such entries; those derived from the header lines (`author`,
    /// `revnumber`, ...) are left out.
    pub attributes: Option<BTreeMap<String, Option<String>>>,
    pub header: Option<Header>,
    pub blocks: Vec<Block>,
    pub location: Option<Loc>,
    /// For a man page, its Name section (`Parser.parse_manpage_header`).
    pub manpage_name: Option<ManpageName>,
    /// For the document of an AsciiDoc table cell, its parse: its attributes are its own.
    pub nested: Option<NestedParse>,
}

/// The parse of a nested document (see [`Document::nested`]).
#[derive(Clone)]
pub struct NestedParse(pub std::sync::Arc<crate::Parse>);

impl std::fmt::Debug for NestedParse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NestedParse")
    }
}

impl PartialEq for NestedParse {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The Name section of a man page, which Asciidoctor takes out of the body: `name, name2 -
/// purpose` (`mannames`, `manpurpose`), with the title and id of the section.
#[derive(Debug, Clone, PartialEq)]
pub struct ManpageName {
    pub names: Vec<String>,
    pub purpose: String,
    pub title: Vec<Inline>,
    pub id: Option<String>,
}

/// The header of a document.
#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub title: Vec<Inline>,
    /// The id and roles the attribute lines and anchor above the title give.
    pub id: Option<String>,
    pub roles: Vec<String>,
    /// The reference text the attribute lines or anchor above the title give
    /// (`Document#reftext`).
    pub reftext: Option<String>,
    pub authors: Vec<crate::Author>,
    /// `None` for a header that is only the title the `doctitle` attribute gives.
    pub location: Option<Loc>,
}

/// A block. The fields follow the ASG: `name` is its kind (`section`, `paragraph`, `listing`,
/// `list`, `image`...), `form` how it is written (`delimited`, `paragraph`, `macro`...).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Block {
    pub name: String,
    pub form: Option<&'static str>,
    pub delimiter: Option<String>,
    /// The kind of admonition (`note`), of list (`ordered`) or of break (`page`).
    pub variant: Option<String>,
    /// The level of a section or discrete heading.
    pub level: Option<usize>,
    pub id: Option<String>,
    pub title: Option<Vec<Inline>>,
    /// The target of a block macro.
    pub target: Option<String>,
    /// The marker of a list (that of its first item).
    pub marker: Option<String>,
    /// The style of the block (the first positional attribute), if any; `source` for fenced
    /// code.
    pub style: Option<String>,
    /// The reference text of the block (`reftext`, or that of its block anchor), as written.
    pub reftext: Option<String>,
    /// The caption its `caption` attribute gives it, if any (the ASG doesn't keep it for a
    /// titled table or image, which take it as their caption).
    pub caption: Option<String>,
    /// Whether it was given an empty id (`[id=]`, `[#]`), which keeps a section from getting
    /// a generated one.
    pub empty_id: bool,
    pub metadata: Metadata,
    pub content: Content,
    /// Whether the block has simple content: a paragraph written with a style (`NOTE: text`,
    /// `[quote]`, `"text" -- who`) has its text as the paragraph in it, which Asciidoctor
    /// gives the block itself.
    pub simple: bool,
    pub location: Option<Loc>,
}

/// What a block holds.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Content {
    #[default]
    Empty,
    /// Text (that of a paragraph, or the verbatim text of a listing block).
    Inlines(Vec<Inline>),
    Blocks(Vec<Block>),
    /// The items of a list.
    Items(Vec<ListItem>),
    /// The rows of a table.
    Table(Table),
}

/// The columns and rows of a table, as Asciidoctor splits them (`Table::Rows`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub columns: Vec<Column>,
    pub head: Vec<Vec<Cell>>,
    pub body: Vec<Vec<Cell>>,
    pub foot: Vec<Vec<Cell>>,
}

/// A column of a table.
#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub halign: &'static str,
    pub valign: &'static str,
    /// The style of its cells: `a` (AsciiDoc), `e`, `h`, `l`, `m`, `s`, `v`, or `d`/none.
    pub style: Option<char>,
    /// Its width, in percent of the table, as Asciidoctor writes it (`colpcwidth`: `25`,
    /// `33.3333`).
    pub pcwidth: String,
    /// Whether its width is automatic (`~`).
    pub autowidth: bool,
}

/// A cell of a table.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// The style of the cell (none in the header row).
    pub style: Option<char>,
    pub halign: &'static str,
    pub valign: &'static str,
    pub colspan: Option<usize>,
    pub rowspan: Option<usize>,
    pub content: CellContent,
    /// The document attribute `cellbgcolor` as the cell leaves it (a `{set:cellbgcolor:...}`
    /// in it or a cell before it), which Asciidoctor reads as it converts the cell.
    pub bgcolor: Option<String>,
}

/// What a cell holds.
#[derive(Debug, Clone, PartialEq)]
pub enum CellContent {
    /// The text of a header cell, or of a verse cell.
    Text(Vec<Inline>),
    /// The paragraphs of a cell, split at blank lines.
    Paragraphs(Vec<Vec<Inline>>),
    /// The text of a literal cell.
    Literal(Vec<Inline>),
    /// The document of an AsciiDoc cell, parsed on its own. NOTE: its locations are in the
    /// text of the cell, not in the source.
    Document(Box<Document>),
}

/// The attributes, options and roles of a block, as Asciidoctor reports them: positional
/// attributes as `$n`, named ones without the internal ones (`id`, `role`, ...).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Metadata {
    pub attributes: BTreeMap<String, String>,
    pub options: Vec<String>,
    pub roles: Vec<String>,
    /// The attributes written in single quotes, with the normal substitutions applied
    /// (`AttributeList#parse_attribute`): an attribution with a link. Not in the ASG.
    pub substituted: BTreeMap<String, Vec<Inline>>,
}

impl Metadata {
    pub fn is_empty(&self) -> bool {
        self.attributes.is_empty() && self.options.is_empty() && self.roles.is_empty()
    }

    /// An attribute, with the normal substitutions if it was single-quoted.
    pub fn inline(&self, name: &str) -> Option<&[Inline]> {
        self.substituted.get(name).map(Vec::as_slice)
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes.get(name).map(String::as_str)
    }

    pub fn has_option(&self, name: &str) -> bool {
        self.options.iter().any(|o| o == name)
    }
}

/// An item of a list (`listItem`) or description list (`dlistItem`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ListItem {
    /// Whether it is an item of a description list.
    pub description: bool,
    /// The marker: as written for a description list, its sibling trait otherwise (`1.` for
    /// any arabic number, `<1>` for any callout).
    pub marker: String,
    /// The terms of a description list item.
    pub terms: Vec<Vec<Inline>>,
    /// The text (always there in a list item, maybe empty).
    pub principal: Option<Vec<Inline>>,
    pub blocks: Vec<Block>,
    /// `coids` (callout list), `checkbox` and `checked`.
    pub metadata: Metadata,
    pub location: Option<Loc>,
}

/// What a cross reference refers to, as Asciidoctor splits it (`sub_macros`): a document
/// (`path`, without its AsciiDoc extension), an id in it (`fragment`), or both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XrefTarget {
    pub path: Option<String>,
    /// Whether the path is that of an AsciiDoc document, which the converter gives the
    /// extension of its output (`.html`).
    pub src2src: bool,
    pub fragment: Option<String>,
}

/// The kind of a reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefVariant {
    Link,
    Xref,
}

/// An inline node.
#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    /// Text, as a reader sees it (`©` rather than `&#169;`). `raw` text is as written, no
    /// `specialchars` substitution escaped it: HTML outputs it as is, and the character
    /// references in it show as the characters.
    Text {
        value: String,
        raw: bool,
        location: Option<Loc>,
    },
    /// Strong, emphasis, code, mark, superscript, subscript or curved quotes.
    Span {
        variant: ast::SpanVariant,
        constrained: bool,
        /// For `[attrs]#text#`, the attribute list (without its brackets): a custom span
        /// rather than a mark.
        attrlist: Option<String>,
        inlines: Vec<Inline>,
        /// The locations of the opening and closing marks.
        marks: Option<(Loc, Loc)>,
        location: Option<Loc>,
    },
    /// A link or cross reference. The attributes of a link are those of its attribute
    /// list (`window`, `role`, `id`, `title`, `opts`...), with `window` `_blank` for a text
    /// ending in `^`, and the role `bare` for a URL without text.
    Ref {
        variant: RefVariant,
        target: String,
        inlines: Vec<Inline>,
        attributes: BTreeMap<String, String>,
        /// For a cross reference, what its target refers to.
        xref: Option<XrefTarget>,
        location: Option<Loc>,
    },
    /// A passthrough (`+text+`, `pass:[text]`, `stem:[...]`...): its content, with the
    /// substitutions it gets. `name` is that of its macro (`pass:`, `latexmath:`...);
    /// `monospace` for the old `[x-]+text+`, shown as code.
    Pass {
        name: Option<String>,
        monospace: bool,
        inlines: Vec<Inline>,
        location: Option<Loc>,
    },
    /// A footnote (`footnote:[text]`, `footnote:id[text]`, `footnote:id[]`): its text, that
    /// of the footnote with this id for a reference to it. `unresolved` for a reference to a
    /// footnote that doesn't exist, whose text is its id.
    Footnote {
        id: Option<String>,
        reference: bool,
        unresolved: bool,
        inlines: Vec<Inline>,
        location: Option<Loc>,
    },
    /// An inline image, or an icon (`icon:heart[2x]`); `alt` is its alt text.
    Image {
        icon: bool,
        target: String,
        attributes: BTreeMap<String, String>,
        alt: Vec<Inline>,
        location: Option<Loc>,
    },
    /// A visible index term (`((term))`), shown as its text, with the term it refers to
    /// (`see`, `>>`) or those it also refers to (`see-also`, `&>`).
    IndexTerm {
        inlines: Vec<Inline>,
        see: Option<String>,
        see_also: Vec<String>,
    },
    /// A concealed index term (`(((primary,secondary)))`, `indexterm:[...]`), which shows
    /// nothing: its terms (up to three), and the term it refers to (`see`, `>>`) or those it
    /// also refers to (`see-also`, `&>`).
    IndexTerms {
        terms: Vec<String>,
        see: Option<String>,
        see_also: Vec<String>,
    },
    /// A keyboard shortcut (`kbd:[Ctrl+T]`).
    Kbd {
        keys: Vec<String>,
        location: Option<Loc>,
    },
    /// A button (`btn:[OK]`).
    Button { inlines: Vec<Inline> },
    /// A menu path (`menu:File[Save]`).
    Menu {
        path: Vec<String>,
        /// The items of the path, as inline markup (an item may hold a macro, an icon).
        items: Vec<Vec<Inline>>,
        location: Option<Loc>,
    },
    /// An inline anchor (`[[id]]`, `anchor:id[]`), or a bibliography anchor (`[[[id]]]`).
    Anchor {
        id: String,
        reftext: Option<String>,
        bibliography: bool,
        location: Option<Loc>,
    },
    /// A hard line break (the line break follows it, in the text).
    Break { location: Option<Loc> },
    /// A callout in verbatim text, with the line comment in front of it (`// `), or `<!--`
    /// for an XML callout.
    Callout {
        number: String,
        guard: String,
        location: Option<Loc>,
    },
}

/// Lowers a parsed document to its model.
pub fn document(parse: &crate::Parse) -> Document {
    let doc = ast::Document::cast(parse.syntax()).expect("a DOCUMENT node");
    let lx = Lowering {
        book: parse.doctype == "book",
        manpage: parse.doctype == "manpage",
        section_levels: parse.section_levels.clone(),
        reference_values: parse.reference_values.clone(),
        reference_markup: parse.reference_markup.clone(),
        entry_values: parse.entry_values.clone(),
        footnotes: Default::default(),
        callouts: Default::default(),
        authors: parse.authors.clone(),
        tables: Some(&parse.tables),
        verbatim_layouts: Some(&parse.verbatim_layouts),
        source_attributes: Some(&parse.source_attributes),
        attributes: Some(&parse.attributes),
        imagesdir: Some(&parse.imagesdir),
        refs: Refs::of(&parse.syntax()),
        includes: parse.includes.clone(),
    };
    lx.document(&doc)
}

/// Lowers inline markup parsed on its own.
pub fn inlines(parse: &crate::Parse) -> Vec<Inline> {
    let lx = Lowering::of_inlines(parse, false, false, Default::default());
    let root = ast::InlineRoot::cast(parse.syntax()).expect("an INLINE_ROOT node");
    lx.inlines(&root.inlines())
}

/// Text parsed as inline markup with the normal substitutions and these document attributes:
/// for the converters, which substitute some attribute values (an author's email).
pub fn text(src: &str, attributes: crate::Attributes) -> Vec<Inline> {
    let context = inline_context(&attributes);
    let parse = crate::parser::parse_inline_with(src, context, attributes);
    inlines(&parse)
}

/// The context of text parsed as inline markup with the normal substitutions and these
/// document attributes.
fn inline_context(attributes: &crate::Attributes) -> crate::inline::Context {
    crate::inline::Context {
        experimental: attributes.get("experimental").is_some(),
        compat: attributes.get("compat-mode").is_some(),
        ..Default::default()
    }
}

/// The ids of a document (`Document#catalog[:refs]`), and the id each reference text
/// stands for (`Document#resolve_id`): the first with that text, in document order. The
/// reference text of a block is its `reftext`, or else its title; that of an inline anchor,
/// its text. Titles are compared as written, so one with markup isn't found.
#[derive(Debug, Default)]
struct Refs {
    ids: HashSet<String>,
    by_reftext: HashMap<String, String>,
}

impl Refs {
    fn of(root: &SyntaxNode) -> Rc<Self> {
        let mut refs = Self::default();
        let mut add = |id: String, reftext: Option<String>| {
            if let Some(reftext) = reftext.filter(|r| !r.is_empty()) {
                refs.by_reftext.entry(reftext).or_insert_with(|| id.clone());
            }
            refs.ids.insert(id);
        };
        for node in root.descendants() {
            if node.kind() == INLINE_ANCHOR {
                let list = token_of(&node, ATTRLIST).map(|t| t.text().to_owned());
                match token_of(&node, MACRO_TARGET) {
                    Some(target) => add(target.text().to_owned(), list),
                    None => {
                        let list = list.unwrap_or_default();
                        let (id, reftext) = match list.split_once(',') {
                            Some((id, reftext)) => (id, Some(reftext.trim().to_owned())),
                            None => (list.as_str(), None),
                        };
                        add(id.trim().to_owned(), reftext);
                    }
                }
                continue;
            }
            let Some(block) = AstBlock::cast(node) else {
                continue;
            };
            let meta = block.metadata();
            let title_inlines = match &block {
                AstBlock::Section(s) => s.title().and_then(|t| t.inlines()),
                AstBlock::DiscreteHeading(h) => h.inlines(),
                _ => None,
            };
            let own_id = meta
                .shorthand
                .id
                .clone()
                .or_else(|| meta.attributes.get("id").map(str::to_owned))
                .filter(|id| !id.is_empty());
            if own_id.is_none()
                && let Some(inlines) = &title_inlines
                && let Some((id, reftext)) = title_anchor(inlines)
            {
                let text = inlines.syntax().text().to_string();
                let title = text[..text.rfind(" [[").unwrap_or(text.len())].to_owned();
                add(id, reftext.or(Some(title)));
                continue;
            }
            let Some(id) = own_id else {
                continue;
            };
            let anchor_reftext = block
                .syntax()
                .children()
                .filter(|n| n.kind() == BLOCK_ANCHOR)
                .filter_map(|n| token_of(&n, ATTRLIST))
                .filter_map(|t| t.text().split_once(',').map(|(_, r)| r.trim().to_owned()))
                .last();
            let title = match &title_inlines {
                Some(inlines) => Some(inlines.syntax().text().to_string()),
                None => meta.title.as_ref().map(|t| t.syntax().text().to_string()),
            };
            let reftext = meta
                .attributes
                .get("reftext")
                .map(str::to_owned)
                .or(anchor_reftext)
                .or(title);
            add(id, reftext);
        }
        Rc::new(refs)
    }
}

struct Lowering<'s> {
    /// Whether the doctype is `book` (level-0 sections are parts).
    book: bool,
    /// Whether the doctype is `manpage` (the Name section goes to the header).
    manpage: bool,
    /// The level of each section by the offset of its title line (`Parse::section_levels`).
    section_levels: HashMap<usize, usize>,
    /// `Parse::reference_values`.
    reference_values: HashMap<usize, String>,
    /// `Parse::reference_markup`.
    reference_markup: HashMap<usize, crate::inline::ValueMarkup>,
    /// `Parse::entry_values`.
    entry_values: HashMap<usize, Option<String>>,
    /// The text of each footnote with an id, for the footnotes that refer to it.
    footnotes: RefCell<HashMap<String, Vec<Inline>>>,
    /// The callouts found in verbatim blocks, for the callout lists.
    callouts: RefCell<Callouts>,
    /// `Parse::authors`.
    authors: Vec<crate::Author>,
    /// `Parse::tables`.
    tables: Option<&'s HashMap<usize, crate::table::Table>>,
    /// `Parse::attributes`.
    attributes: Option<&'s crate::attributes::AttributeTimeline>,
    /// The ids of the document and their reference texts, for cross references.
    refs: Rc<Refs>,
    /// `Parse::includes`, for the documents of AsciiDoc table cells.
    includes: Option<crate::parser::FsIncludes>,
    /// `Parse::source_attributes`.
    source_attributes: Option<&'s HashMap<usize, crate::parser::SourceAttributes>>,
    /// `Parse::verbatim_layouts`.
    verbatim_layouts: Option<&'s HashMap<usize, crate::parser::VerbatimLayout>>,
    /// `Parse::imagesdir`.
    imagesdir: Option<&'s HashMap<usize, String>>,
}

/// The callouts of the document, as Asciidoctor's `Callouts` registers them: by callout list,
/// each with its number and id (`CO<list>-<index>`).
#[derive(Default)]
struct Callouts {
    /// The callouts found since the previous callout list.
    current: Vec<(usize, String)>,
    /// The 1-based index of the current callout list.
    list: usize,
}

impl Lowering<'static> {
    /// The lowering of text parsed as inline markup on its own: it has nothing of a document
    /// but the ids cross references resolve to.
    fn of_inlines(parse: &crate::Parse, book: bool, manpage: bool, refs: Rc<Refs>) -> Self {
        Lowering {
            book,
            manpage,
            section_levels: Default::default(),
            reference_values: parse.reference_values.clone(),
            reference_markup: parse.reference_markup.clone(),
            entry_values: Default::default(),
            footnotes: Default::default(),
            callouts: Default::default(),
            authors: Vec::new(),
            tables: None,
            verbatim_layouts: None,
            source_attributes: None,
            attributes: None,
            imagesdir: None,
            refs,
            includes: None,
        }
    }
}

impl Callouts {
    fn register(&mut self, number: &str) {
        let list = self.list + 1;
        let id = format!("CO{list}-{}", self.current.len() + 1);
        self.current.push((number.parse().unwrap_or(0), id));
    }

    /// The ids of the callouts with this number, space separated (`callout_ids`).
    fn ids(&self, ordinal: usize) -> String {
        self.current
            .iter()
            .filter(|(n, _)| *n == ordinal)
            .map(|(_, id)| id.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Moves on past a callout list.
    fn next_list(&mut self) {
        self.list += 1;
        self.current.clear();
    }
}

/// The source range of a node without the trivia (and line terminators) at its end.
pub(crate) fn content_range(node: &SyntaxNode) -> Option<Loc> {
    let content =
        |t: &SyntaxToken| !t.kind().is_trivia() && t.kind() != NEWLINE && !t.text().is_empty();
    let range = node.text_range();
    let inside = |t: &SyntaxToken| range.contains_range(t.text_range());
    // from both ends (rowan finds no token at an end where a node is empty)
    let (first, last) = match (node.first_token(), node.last_token()) {
        (Some(first), Some(last)) => (
            std::iter::successors(Some(first), SyntaxToken::next_token)
                .take_while(inside)
                .find(content)?,
            std::iter::successors(Some(last), SyntaxToken::prev_token)
                .take_while(inside)
                .find(content)?,
        ),
        _ => {
            let mut tokens = node
                .descendants_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .filter(content);
            let first = tokens.next()?;
            let last = tokens.last().unwrap_or_else(|| first.clone());
            (first, last)
        }
    };
    Some((start_of(&first), end_of(&last)))
}

fn start_of(token: &SyntaxToken) -> usize {
    token.text_range().start().into()
}

fn end_of(token: &SyntaxToken) -> usize {
    token.text_range().end().into()
}

fn token_loc(token: &SyntaxToken) -> Loc {
    (start_of(token), end_of(token))
}

/// Gives every node of `values` that has a location this one; `None` takes the locations
/// out (text that isn't in the source).
fn relocate(values: &mut [Inline], to: Option<Loc>) {
    for v in values {
        match v {
            Inline::IndexTerms { .. } => {}
            Inline::Text { location, .. }
            | Inline::Kbd { location, .. }
            | Inline::Menu { location, .. }
            | Inline::Anchor { location, .. }
            | Inline::Break { location }
            | Inline::Callout { location, .. } => *location = location.and(to),
            Inline::Span {
                inlines,
                location,
                marks,
                ..
            } => {
                *location = location.and(to);
                *marks = marks.and(to.map(|to| (to, to)));
                relocate(inlines, to);
            }
            Inline::Ref {
                inlines, location, ..
            }
            | Inline::Pass {
                inlines, location, ..
            }
            | Inline::Footnote {
                inlines, location, ..
            }
            | Inline::Image {
                alt: inlines,
                location,
                ..
            } => {
                *location = location.and(to);
                relocate(inlines, to);
            }
            Inline::IndexTerm { inlines, .. } | Inline::Button { inlines } => relocate(inlines, to),
        }
    }
}

/// The text in `values`, markup left out (the text the ASG gives them).
pub fn plain_text(values: &[Inline]) -> String {
    subs::unmark(&plain_text_of(values))
}

fn plain_text_of(values: &[Inline]) -> String {
    let mut out = String::new();
    for v in values {
        match v {
            Inline::IndexTerms { .. } => {}
            Inline::Text { value, .. } => out.push_str(value),
            Inline::Span { inlines, .. }
            | Inline::Ref { inlines, .. }
            | Inline::Pass { inlines, .. }
            | Inline::Footnote { inlines, .. }
            | Inline::IndexTerm { inlines, .. }
            | Inline::Button { inlines }
            | Inline::Image { alt: inlines, .. } => out.push_str(&plain_text_of(inlines)),
            Inline::Kbd { keys, .. } => out.push_str(&keys.join("+")),
            Inline::Menu { path, .. } => out.push_str(&path.join(" > ")),
            Inline::Anchor {
                id,
                reftext,
                bibliography: true,
                ..
            } => out.push_str(&format!("[{}]", reftext.as_ref().unwrap_or(id))),
            Inline::Callout { number, .. } => out.push_str(&format!("<{number}>")),
            Inline::Anchor { .. } | Inline::Break { .. } => {}
        }
    }
    out
}

/// The alt text of an image that has none: the file name without its extension, `_` and
/// `-` as spaces (`Helpers.basename target, true`).
fn default_alt(target: &str) -> String {
    let name = target.rsplit('/').next().unwrap_or(target);
    let stem = match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => &name[..dot],
        _ => name,
    };
    stem.replace(['_', '-'], " ")
}

/// The first token of `kind` among the children of `node`.
fn token_of(node: &SyntaxNode, kind: crate::syntax::SyntaxKind) -> Option<SyntaxToken> {
    node.children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| t.kind() == kind)
}

/// The id and reference text of the inline anchor that ends a title after a space
/// (`InlineSectionAnchorRx`), which gives a section or the document its id.
fn title_anchor(inlines: &ast::Inlines) -> Option<(String, Option<String>)> {
    let last = inlines.syntax().children_with_tokens().last()?;
    let node = last.as_node()?;
    if node.kind() != INLINE_ANCHOR || token_of(node, MACRO_TARGET).is_some() {
        return None;
    }
    let before = node.prev_sibling_or_token()?;
    let before = before.as_token()?;
    if before.kind() != TEXT || !before.text().ends_with(' ') {
        return None;
    }
    let list = token_of(node, ATTRLIST)?;
    let (id, reftext) = match list.text().split_once(',') {
        Some((id, reftext)) => (id, Some(reftext.trim_start().to_owned())),
        None => (list.text(), None),
    };
    let mut chars = id.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || matches!(c, '_' | ':'))
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'));
    valid.then(|| (id.to_owned(), reftext.filter(|r| !r.is_empty())))
}
