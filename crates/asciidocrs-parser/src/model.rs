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

use crate::ast::{self, AstNode, Block as AstBlock, Inline as AstInline};
use crate::attributes::{DROP, DROP_LINE};
use crate::inline::Subs;
use crate::subs::{self, CalloutPiece, Edge};
use crate::syntax::{SyntaxElement, SyntaxKind::*, SyntaxNode, SyntaxToken};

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
    let lx = Lowering {
        book: false,
        manpage: false,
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
        refs: Default::default(),
        includes: None,
    };
    let root = ast::InlineRoot::cast(parse.syntax()).expect("an INLINE_ROOT node");
    lx.inlines(&root.inlines())
}

/// Inline markup split at a character of its text (not inside its other nodes), each part
/// without the blanks around it.
fn split_inlines(inlines: Vec<Inline>, delimiter: char) -> Vec<Vec<Inline>> {
    let mut parts: Vec<Vec<Inline>> = vec![Vec::new()];
    for inline in inlines {
        match inline {
            Inline::Text {
                value,
                raw,
                location,
            } if value.contains(delimiter) => {
                for (k, piece) in value.split(delimiter).enumerate() {
                    if k > 0 {
                        parts.push(Vec::new());
                    }
                    if !piece.is_empty() {
                        parts.last_mut().unwrap().push(Inline::Text {
                            value: piece.to_owned(),
                            raw,
                            location,
                        });
                    }
                }
            }
            other => parts.last_mut().unwrap().push(other),
        }
    }
    for part in &mut parts {
        if let Some(Inline::Text { value, .. }) = part.first_mut() {
            *value = value.trim_start().to_owned();
        }
        if let Some(Inline::Text { value, .. }) = part.last_mut() {
            *value = value.trim_end().to_owned();
        }
        part.retain(|i| !matches!(i, Inline::Text { value, .. } if value.is_empty()));
    }
    parts
}

/// Text parsed as inline markup with the normal substitutions and these document attributes:
/// for the converters, which substitute some attribute values (an author's email).
pub fn text(src: &str, attributes: crate::Attributes) -> Vec<Inline> {
    let context = crate::inline::Context {
        experimental: attributes.get("experimental").is_some(),
        compat: attributes.get("compat-mode").is_some(),
        ..Default::default()
    };
    let parse = crate::parser::parse_inline_with(src, context, attributes);
    inlines(&parse)
}

/// The document attributes header attribute entries set, as `Parser.store_attribute` records
/// them: names sanitized, `numbered` and `hardbreaks` under their current names, `showtitle`
/// also (un)setting `notitle`, a relative `leveloffset` resolved. Attributes derived from the
/// header lines (`doctitle`, `author`, `revnumber`, ...) are left out, as the TCK expects.
fn header_attributes(
    entries: &[ast::AttributeEntry],
    entry_values: &HashMap<usize, Option<String>>,
) -> BTreeMap<String, Option<String>> {
    let mut attributes = BTreeMap::new();
    let mut leveloffset = 0i64;
    for entry in entries {
        let name: String = entry
            .name()
            .chars()
            .filter(|&c| crate::lines::is_word_char(c) || c == '-')
            .collect::<String>()
            .to_lowercase();
        let mut value = (!entry.is_unset()).then(|| entry.value());
        // The value as Asciidoctor stores it, which the parser worked out: special characters
        // escaped and attribute references substituted, or the content of `pass:[...]`.
        if let Some(v) = &mut value
            && let Some(Some(resolved)) =
                entry_values.get(&usize::from(entry.syntax().text_range().start()))
        {
            *v = resolved.clone();
        }
        let name = match name.as_str() {
            "numbered" => "sectnums".to_owned(),
            "hardbreaks" => "hardbreaks-option".to_owned(),
            _ => name,
        };
        if name == "showtitle" {
            let notitle = if value.is_some() {
                None
            } else {
                Some(String::new())
            };
            attributes.insert("notitle".into(), notitle);
        }
        if name == "leveloffset"
            && let Some(v) = &mut value
        {
            let to_i = |s: &str| crate::preprocessor::leading_int(s);
            if let Some(rest) = v.strip_prefix('+') {
                leveloffset += to_i(rest);
            } else if let Some(rest) = v.strip_prefix('-') {
                leveloffset -= to_i(rest);
            } else {
                leveloffset = to_i(v);
            }
            *v = leveloffset.to_string();
        }
        if !is_header_derived(&name) {
            attributes.insert(name, value);
        }
    }
    attributes
}

/// Whether an attribute is one Asciidoctor derives from the header lines (`HEADER_DERIVED_ATTRS`
/// in the TCK adapters): `doctitle`, `author`, `email_2`, `revnumber`, ...
fn is_header_derived(name: &str) -> bool {
    if matches!(
        name,
        "doctitle" | "authors" | "authorcount" | "revnumber" | "revdate" | "revremark"
    ) {
        return true;
    }
    let base = match name.rsplit_once('_') {
        Some((base, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => base,
        _ => name,
    };
    matches!(
        base,
        "author" | "authorinitials" | "firstname" | "middlename" | "lastname" | "email"
    )
}

/// The names and purpose of a man page's Name section (`ManpageNamePurposeRx`, names split
/// at commas), if its text reads `name - purpose` (see [`is_name_purpose`]).
fn name_purpose(text: &str) -> Option<(Vec<String>, String)> {
    if !is_name_purpose(text) {
        return None;
    }
    let joined = text
        .lines()
        .filter(|l| !crate::lines::is_comment_line(l))
        .map(|l| l.trim_start())
        .collect::<Vec<_>>()
        .join(" ");
    // the first ` - `, the blanks around it being any number of spaces or tabs
    let bytes = joined.as_bytes();
    let blank = |b: u8| b == b' ' || b == b'\t';
    let dash = (1..bytes.len()).find(|&i| {
        bytes[i] == b'-' && blank(bytes[i - 1]) && bytes.get(i + 1).is_some_and(|&b| blank(b))
    })?;
    let names = joined[..dash].trim_end_matches([' ', '\t']);
    let purpose = joined[dash + 1..].trim_start_matches([' ', '\t']);
    let names = names
        .split(',')
        .map(|n| n.trim_start().to_owned())
        .collect();
    Some((names, purpose.to_owned()))
}

/// Whether the text of a man page's Name section reads `name - purpose`:
/// `ManpageNamePurposeRx = /^(.*?)[ \t]+-[ \t]+(.+)$/` on its lines (comment lines skipped)
/// stripped at the start and joined by spaces.
fn is_name_purpose(text: &str) -> bool {
    let joined = text
        .lines()
        .filter(|l| !crate::lines::is_comment_line(l))
        .map(|l| l.trim_start())
        .collect::<Vec<_>>()
        .join(" ");
    let bytes = joined.as_bytes();
    let blank = |b: u8| b == b' ' || b == b'\t';
    (1..bytes.len()).any(|i| {
        bytes[i] == b'-'
            && blank(bytes[i - 1])
            && bytes.get(i + 1).is_some_and(|&b| blank(b))
            && bytes[i + 1..].iter().any(|&b| !blank(b))
    })
}

/// Gives `title` to the first block of `blocks` (through nested sections), unless it has one.
fn pass_title(blocks: &mut [Block], title: &[Inline]) {
    let Some(first) = blocks.first_mut() else {
        return;
    };
    if first.name == "section" {
        if let Content::Blocks(inner) = &mut first.content {
            pass_title(inner, title);
        }
    } else if first.title.is_none() {
        first.title = Some(title.to_vec());
    }
}

/// The metadata of a table: the attributes Asciidoctor gives it (`Table#initialize`,
/// `Parser.parse_table`), then those of its attribute lines, which win.
fn table_metadata(
    table: &crate::table::Table,
    delimiter: &str,
    mut metadata: Metadata,
) -> Metadata {
    let block = std::mem::take(&mut metadata.attributes);
    let mut attributes = BTreeMap::new();
    // `width`, as a percentage from 1 to 100 (0 only when written `0` or `0%`)
    let pcwidth = match block.get("width") {
        Some(width) => {
            let n = crate::table::ruby_to_i(width);
            if (1..=100).contains(&n) || (n == 0 && (width == "0" || width == "0%")) {
                n
            } else {
                100
            }
        }
        None => 100,
    };
    attributes.insert("tablepcwidth".into(), pcwidth.to_string());
    if metadata.has_option("rotate") {
        attributes.insert("orientation".into(), "landscape".into());
    }
    attributes.insert("colcount".into(), table.colcount.to_string());
    attributes.insert("rowcount".into(), table.rows.len().to_string());
    attributes.extend(block);
    // the format the delimiter implies (`Parser.next_block`)
    if !delimiter.starts_with(['|', '!']) && !attributes.contains_key("format") {
        let format = if delimiter.starts_with(',') {
            "csv"
        } else {
            "dsv"
        };
        attributes.insert("format".into(), format.into());
    }
    metadata.attributes = attributes;
    metadata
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

/// Stands in a run of text for an inline node that comes out of it (an anchor, a hard line
/// break): the replacements see the text around it as one.
const NODE_MARK: char = '\u{E001}';

/// Stands for the content of a passthrough in the target of a macro while the replacements
/// run over it.
const PASSED: char = '\u{96}';

impl Lowering<'_> {
    fn document(&self, doc: &ast::Document) -> Document {
        let mut start = None;
        let mut end = None;
        let blocks: Vec<AstBlock> = doc.blocks().collect();
        let header = doc.header();
        // The attribute entries Asciidoctor reads with the header: the header's, and without
        // a document title, those in the metadata lines of the first block (it reads all the
        // metadata lines at the top of the document at once).
        let mut entries: Vec<ast::AttributeEntry> =
            header.iter().flat_map(|h| h.attribute_entries()).collect();
        if header.as_ref().is_none_or(|h| h.title().is_none())
            && let Some(first) = blocks.first()
        {
            entries.extend(first.metadata().attribute_entries);
        }
        let attributes = (header.is_some() || !entries.is_empty())
            .then(|| header_attributes(&entries, &self.entry_values));
        let doctitle = self.doctitle(header.as_ref(), &entries);
        let mut out_header = None;
        if header.as_ref().is_none_or(|h| h.title().is_none())
            && let Some(title) = &doctitle
        {
            // the header is only the title the `doctitle` attribute gives
            out_header = Some(Header {
                title: title.clone(),
                id: None,
                roles: Vec::new(),
                reftext: None,
                authors: Vec::new(),
                location: None,
            });
        }
        if let Some(header) = header {
            if let Some(title) = header.title() {
                let title = match doctitle {
                    Some(doctitle) => doctitle,
                    None => match self.late_title(&header, &title) {
                        Some(title) => title,
                        None => title
                            .inlines()
                            .map(|i| self.title_inlines(&i, true))
                            .unwrap_or_default(),
                    },
                };
                let location = content_range(header.syntax());
                if let Some((s, e)) = location {
                    start = Some(s);
                    end = Some(e);
                }
                // the attribute lines and anchors above the title
                let (mut id, mut roles, mut reftext) = (None, Vec::new(), None);
                for child in header.syntax().children() {
                    match child.kind() {
                        BLOCK_ATTRIBUTE_LINE => {
                            if let Some(list) = token_of(&child, ATTRLIST) {
                                let list =
                                    crate::attrlist::AttrList::parse(&self.token_text(&list));
                                if let Some(r) = list.get("reftext") {
                                    reftext = Some(r.to_owned());
                                }
                                let sh = list.shorthand();
                                id = sh.id.or(id);
                                roles.extend(sh.roles);
                            }
                        }
                        BLOCK_ANCHOR => {
                            if let Some(list) = token_of(&child, ATTRLIST) {
                                let text = list.text();
                                let (anchor, text) = text.split_once(',').unwrap_or((text, ""));
                                id = Some(anchor.to_owned());
                                if !text.trim().is_empty() {
                                    reftext = Some(text.trim().to_owned());
                                }
                            }
                        }
                        DOCUMENT_TITLE => break,
                        _ => {}
                    }
                }
                out_header = Some(Header {
                    title,
                    id: id.filter(|i| !i.is_empty()),
                    roles,
                    reftext,
                    authors: self.authors.clone(),
                    location,
                });
            } else if let Some((s, e)) = content_range(header.syntax()) {
                start = Some(s);
                end = Some(e);
            }
        }
        let set = |name: &str| {
            entries
                .iter()
                .rev()
                .find(|e| e.name() == name)
                .is_some_and(|e| !e.is_unset())
        };
        let mut manpage_name = None;
        let (lowered, range) = if self.manpage && !(set("manname") && set("manpurpose")) {
            let (blocks, range, name) = self.manpage_blocks(&blocks);
            manpage_name = name;
            (blocks, range)
        } else {
            self.blocks(&blocks)
        };
        if let Some((s, e)) = range {
            start = start.or(Some(s));
            end = Some(e);
        }
        Document {
            attributes,
            header: out_header,
            blocks: lowered,
            location: start.zip(end),
            manpage_name,
            nested: None,
        }
    }

    /// Lowers blocks; also returns the source range they cover.
    fn blocks(&self, blocks: &[AstBlock]) -> (Vec<Block>, Option<Loc>) {
        let mut out = Vec::new();
        let mut range: Option<Loc> = None;
        for block in blocks {
            if let Some((value, r)) = self.block(block) {
                out.push(value);
                range = Some(match range {
                    Some((s, _)) => (s, r.1),
                    None => r,
                });
            }
        }
        (out, range)
    }

    /// The blocks of a man page (`Parser.parse_manpage_header`): a first section at level 1
    /// whose first paragraph reads `name - purpose` is the Name section, which goes to the
    /// header (`manname`, `manpurpose`); the blocks after that paragraph stay in the body.
    fn manpage_blocks(
        &self,
        blocks: &[AstBlock],
    ) -> (Vec<Block>, Option<Loc>, Option<ManpageName>) {
        if let Some(AstBlock::Section(name)) = blocks.first()
            && name.level() == 1
        {
            let children: Vec<AstBlock> = name.blocks().collect();
            let text = match children.first() {
                Some(AstBlock::Paragraph(p)) if p.metadata_is_empty() => {
                    Some(p.syntax().text().to_string())
                }
                _ => None,
            };
            if let Some(text) = text
                && let Some((names, purpose)) = name_purpose(&text)
            {
                let meta = blocks[0].metadata();
                let manpage_name = ManpageName {
                    names,
                    purpose,
                    title: name
                        .title()
                        .and_then(|t| t.inlines())
                        .map(|i| self.title_inlines(&i, meta.shorthand.id.is_none()))
                        .unwrap_or_default(),
                    id: meta.shorthand.id.filter(|id| !id.is_empty()),
                };
                let rest: Vec<AstBlock> = children[1..]
                    .iter()
                    .cloned()
                    .chain(blocks[1..].iter().cloned())
                    .collect();
                let (blocks, range) = self.blocks(&rest);
                return (blocks, range, Some(manpage_name));
            }
        }
        let (blocks, range) = self.blocks(blocks);
        (blocks, range, None)
    }

    /// The blocks of a part (a level-0 section of a book), as `Parser.next_section` arranges
    /// them: unless the first block is an open block or styled `partintro`, the blocks before
    /// the first chapter go in a `partintro` open block, which has no source of its own.
    fn part_blocks(&self, children: &[AstBlock]) -> Vec<Block> {
        let lowered: Vec<(&AstBlock, Block, Loc)> = children
            .iter()
            .filter_map(|b| self.block(b).map(|(v, r)| (b, v, r)))
            .collect();
        let intro_len = lowered
            .iter()
            .take_while(|(b, ..)| !matches!(b, AstBlock::Section(_)))
            .count();
        let is_intro = |b: &AstBlock| {
            let style = b.metadata_with(&|t| self.token_text(t)).shorthand.style;
            style.as_deref() == Some("partintro")
                || matches!(b, AstBlock::Delimited(d) if d.delimiter_kind().is_some_and(|k| {
                    k.block_context(style.as_deref()) == "open"
                        && matches!(style.as_deref(), None | Some("open"))
                }))
        };
        if intro_len == 0 || is_intro(lowered[0].0) {
            // an open block there is the introduction (`new_block.style = 'partintro'`)
            return lowered
                .into_iter()
                .enumerate()
                .map(|(k, (_, mut v, _))| {
                    if k == 0
                        && intro_len > 0
                        && v.name == "open"
                        && matches!(v.style.as_deref(), None | Some("open"))
                    {
                        v.style = Some("partintro".into());
                    }
                    v
                })
                .collect();
        }
        let mut lowered = lowered.into_iter();
        let intro: Vec<_> = lowered.by_ref().take(intro_len).collect();
        let (start, end) = (intro[0].2.0, intro[intro.len() - 1].2.1);
        let wrapper = Block {
            name: "open".into(),
            form: Some("paragraph"),
            style: Some("partintro".into()),
            content: Content::Blocks(intro.into_iter().map(|(_, v, _)| v).collect()),
            location: Some((start, end)),
            ..Default::default()
        };
        std::iter::once(wrapper)
            .chain(lowered.map(|(_, v, _)| v))
            .collect()
    }

    /// The source range of a block without its metadata lines.
    fn own_range(&self, block: &AstBlock) -> Option<Loc> {
        let first = block.first_own_element()?;
        let start = match &first {
            SyntaxElement::Node(n) => content_range(n)?.0,
            SyntaxElement::Token(t) => start_of(t),
        };
        let (_, end) = content_range(block.syntax())?;
        Some((start, end))
    }

    fn block(&self, block: &AstBlock) -> Option<(Block, Loc)> {
        let meta = block.metadata_with(&|t| self.token_text(t));
        let style = meta.shorthand.style.clone();
        let range = self.own_range(block)?;
        let mut out = Block {
            style: style.clone(),
            ..Default::default()
        };
        let paragraph_of = |inlines: Vec<Inline>| Block {
            name: "paragraph".into(),
            content: Content::Inlines(inlines),
            location: Some(range),
            ..Default::default()
        };
        match block {
            AstBlock::Section(s) => {
                out.name = "section".into();
                let title = s
                    .title()
                    .and_then(|t| t.inlines())
                    .map(|i| self.title_inlines(&i, meta.shorthand.id.is_none()))
                    .unwrap_or_default();
                out.title = Some(title);
                // The parser applied `leveloffset`, which the tree doesn't record.
                let written = s
                    .title()
                    .and_then(|t| {
                        let offset = usize::from(t.syntax().text_range().start());
                        self.section_levels.get(&offset).copied()
                    })
                    .unwrap_or_else(|| s.level());
                let level = crate::lines::effective_section_level(written, style.as_deref());
                out.level = Some(level);
                let children: Vec<AstBlock> = s.blocks().collect();
                let mut blocks = if self.book && level == 0 {
                    self.part_blocks(&children)
                } else {
                    self.blocks(&children).0
                };
                // A block title doesn't apply to a section: Asciidoctor keeps it for the first
                // block in the section (`Parser.next_section`).
                if let Some(title) = &meta.title {
                    pass_title(&mut blocks, &self.inlines(&title.inlines()));
                }
                out.content = Content::Blocks(blocks);
            }
            AstBlock::DiscreteHeading(h) => {
                out.name = "heading".into();
                let title = h
                    .inlines()
                    .map(|i| self.title_inlines(&i, meta.shorthand.id.is_none()))
                    .unwrap_or_default();
                out.title = Some(title);
                // the level the parser gave it, `leveloffset` applied, by its first line
                let first_line = h
                    .syntax()
                    .children_with_tokens()
                    .find(|e| matches!(e.kind(), HEADING_MARKER | INLINES))
                    .map(|e| usize::from(e.text_range().start()));
                let level = first_line.and_then(|o| self.section_levels.get(&o).copied());
                out.level = Some(level.unwrap_or_else(|| h.level()));
            }
            AstBlock::Paragraph(p) => {
                if style.as_deref() == Some("comment") {
                    // a comment paragraph is dropped, as a comment block is
                    return None;
                }
                let inlines = match (p.verbatim(), p.inlines()) {
                    // `[source]`, `[listing]` and `[literal]` have the verbatim substitutions,
                    // `[pass]` none
                    (Some(v), _) => {
                        let context = match style.as_deref() {
                            Some("pass") => "pass",
                            _ => "listing",
                        };
                        let subs = text_subs(&meta, Subs::for_context(context));
                        self.verbatim(&v, false, subs)
                    }
                    (None, Some(i)) => {
                        self.subbed_inlines(&i.inlines(), text_subs(&meta, Subs::NORMAL))
                    }
                    (None, None) => Vec::new(),
                };
                let admonition = p.admonition_label().or_else(|| {
                    style
                        .clone()
                        .filter(|s| crate::lines::ADMONITION_STYLES.contains(&s.as_str()))
                });
                if let Some(variant) = admonition {
                    out.name = "admonition".into();
                    out.form = Some("paragraph");
                    out.variant = Some(variant.to_lowercase());
                    out.content = Content::Blocks(vec![paragraph_of(inlines)]);
                    out.simple = true;
                } else if let Some(name @ ("quote" | "sidebar" | "example" | "open")) =
                    style.as_deref().map(|s| {
                        if matches!(s, "abstract" | "partintro") {
                            "open"
                        } else {
                            s
                        }
                    })
                {
                    // A paragraph styled as a parent block: its text is a paragraph in it
                    // (SDR-003; Asciidoctor gives such a block simple content).
                    out.name = name.into();
                    out.form = Some("paragraph");
                    out.content = Content::Blocks(vec![paragraph_of(inlines)]);
                    // a partintro paragraph keeps its paragraph in Asciidoctor
                    out.simple = style.as_deref() != Some("partintro");
                } else {
                    let name = match style.as_deref() {
                        Some("source" | "listing") => "listing",
                        // stem, latexmath and asciimath aren't paragraph styles
                        Some(s @ ("literal" | "pass" | "verse")) => s,
                        _ => "paragraph",
                    };
                    out.name = name.into();
                    if name != "paragraph" {
                        out.form = Some("paragraph");
                    }
                    out.content = Content::Inlines(inlines);
                }
            }
            AstBlock::MarkdownQuote(q) => {
                out.name = "quote".into();
                out.form = Some("paragraph");
                let children: Vec<AstBlock> = q.blocks().collect();
                out.content = Content::Blocks(self.blocks(&children).0);
            }
            AstBlock::QuotedParagraph(q) => {
                out.name = "quote".into();
                out.form = Some("paragraph");
                let mut para = Block {
                    name: "paragraph".into(),
                    content: Content::Inlines(Vec::new()),
                    ..Default::default()
                };
                if let Some(inlines) = q.inlines() {
                    para.content = Content::Inlines(self.inlines(&inlines.inlines()));
                    para.location = content_range(inlines.syntax());
                }
                out.content = Content::Blocks(vec![para]);
                out.simple = true;
            }
            AstBlock::LiteralParagraph(p) => {
                out.name = "literal".into();
                out.form = Some("indented");
                let inlines = p
                    .content()
                    .map(|v| self.verbatim(&v, true, text_subs(&meta, Subs::VERBATIM)))
                    .unwrap_or_default();
                out.content = Content::Inlines(inlines);
            }
            AstBlock::Delimited(d) => {
                let kind = d.delimiter_kind()?;
                let context = kind.block_context(style.as_deref());
                if context == "comment" {
                    return None;
                }
                let delimiter = d
                    .delimiter()
                    .map(|t| t.text().to_owned())
                    .unwrap_or_default();
                let admonition = style.clone().filter(|_| context == "admonition");
                let name = match context {
                    "source" | "fenced_code" => "listing",
                    "latexmath" | "asciimath" => "stem",
                    "abstract" | "partintro" => "open",
                    context => context,
                };
                out.name = name.into();
                out.form = Some("delimited");
                if context == "fenced_code" {
                    out.style = Some("source".into());
                }
                out.delimiter = Some(delimiter);
                if let Some(variant) = admonition {
                    out.variant = Some(variant.to_lowercase());
                }
                match d.verbatim() {
                    _ if name == "table" => {}
                    Some(v) => {
                        let subs = text_subs(&meta, Subs::for_context(context));
                        out.content = Content::Inlines(self.verbatim(&v, false, subs));
                    }
                    None if kind.is_verbatim()
                        || matches!(name, "listing" | "literal" | "pass" | "stem" | "verse") =>
                    {
                        out.content = Content::Inlines(Vec::new());
                    }
                    None => {
                        let children: Vec<AstBlock> = d.blocks().collect();
                        out.content = Content::Blocks(self.blocks(&children).0);
                    }
                }
            }
            AstBlock::List(l) => {
                let variant = l.variant()?;
                let items: Vec<ListItem> = l
                    .items()
                    .enumerate()
                    .map(|(k, item)| self.list_item(&item, variant, k + 1))
                    .collect();
                if variant == ast::ListVariant::Callout {
                    self.callouts.borrow_mut().next_list();
                }
                out.marker = items.first().map(|i| i.marker.clone());
                if variant == ast::ListVariant::Description {
                    out.name = "dlist".into();
                } else {
                    out.name = "list".into();
                    let variant = match variant {
                        ast::ListVariant::Unordered => "unordered",
                        ast::ListVariant::Ordered => "ordered",
                        _ => "callout",
                    };
                    out.variant = Some(variant.into());
                }
                out.content = Content::Items(items);
            }
            AstBlock::ThematicBreak(_) | AstBlock::PageBreak(_) => {
                out.name = "break".into();
                let variant = if matches!(block, AstBlock::PageBreak(_)) {
                    "page"
                } else {
                    "thematic"
                };
                out.variant = Some(variant.into());
            }
            AstBlock::BlockMacro(m) => {
                out.name = m.name();
                out.form = Some("macro");
                out.target = m.target_with(&|t| self.token_text(t));
                // a target a reference dropped the line of: no block (`Parser.next_block`)
                if out
                    .target
                    .as_deref()
                    .is_some_and(|t| t.contains(crate::attributes::DROP_LINE))
                {
                    return None;
                }
            }
        }
        // an empty id is none; a section or heading without one takes that of an inline
        // anchor ending its title
        let title_anchor = match block {
            AstBlock::Section(s) => s.title().and_then(|t| t.inlines()),
            AstBlock::DiscreteHeading(h) => h.inlines(),
            _ => None,
        }
        .and_then(|i| title_anchor(&i))
        .unzip();
        out.empty_id = meta.shorthand.id.as_deref() == Some("");
        out.id = meta
            .shorthand
            .id
            .clone()
            .filter(|id| !id.is_empty())
            .or(title_anchor.0);
        if !matches!(block, AstBlock::Section(_) | AstBlock::DiscreteHeading(_)) {
            if let Some(title) = &meta.title {
                out.title = Some(self.inlines(&title.inlines()));
            } else if let Some(title) = meta.attributes.get("title") {
                // a `title` attribute is the block's title too (`attributes['title']`)
                out.title = Some(self.text_inlines(title));
            }
        }
        let (positional_names, macro_attrs): (&[&str], _) = match block {
            AstBlock::BlockMacro(m) => {
                let names: &[&str] = match m.name().as_str() {
                    "image" => &["alt", "width", "height"],
                    "video" => &["poster", "width", "height"],
                    _ => &[],
                };
                let text = |t: &SyntaxToken| self.token_text(t);
                (
                    names,
                    Some((m.attributes_with(&text), m.target_with(&text))),
                )
            }
            // a quote or verse, whether its style is written or comes from its delimiter
            // (`Parser.next_block` rekeys them by context)
            _ if matches!(style.as_deref(), Some("quote" | "verse"))
                || matches!(out.name.as_str(), "quote" | "verse") =>
            {
                (&["attribution", "citetitle"], None)
            }
            _ => (&[], None),
        };
        let mut metadata = self.metadata(&meta, positional_names, macro_attrs);
        out.caption = meta.attributes.get("caption").map(str::to_owned);
        out.reftext = meta
            .attributes
            .get("reftext")
            .map(str::to_owned)
            .or_else(|| {
                block
                    .syntax()
                    .children()
                    .filter(|n| n.kind() == BLOCK_ANCHOR)
                    .filter_map(|n| token_of(&n, ATTRLIST))
                    // with its attribute references substituted
                    .filter_map(|t| {
                        let text = self.token_text(&t);
                        text.split_once(',').map(|(_, r)| r.trim().to_owned())
                    })
                    .last()
            })
            .or(title_anchor.1.flatten());
        let first_line = match block {
            AstBlock::Delimited(d) => d.delimiter().map(|t| t.text_range().start()),
            AstBlock::Paragraph(p) => p.verbatim().map(|v| v.syntax().text_range().start()),
            _ => None,
        };
        if let Some(source) =
            first_line.and_then(|offset| self.source_attributes?.get(&usize::from(offset)))
        {
            if let Some(indent) = &source.indent {
                metadata.attributes.insert("indent".into(), indent.clone());
            }
            if source.linenums {
                metadata.options.push("linenums".into());
            }
        }
        if let AstBlock::BlockMacro(m) = block
            && m.name() == "image"
            && let Some(name) = token_of(m.syntax(), MACRO_NAME)
            && let Some(dir) = self
                .imagesdir
                .and_then(|d| d.get(&usize::from(name.text_range().start())))
        {
            // the `imagesdir` where it is, unless it has its own (`next_block`)
            metadata
                .attributes
                .entry("imagesdir".into())
                .or_insert_with(|| dir.clone());
        }
        if let AstBlock::BlockMacro(m) = block
            && m.name() == "image"
            && !metadata.attributes.contains_key("alt")
        {
            // the style of the attribute line, or the file name (`next_block`)
            match &meta.shorthand.style {
                Some(style) => {
                    metadata.attributes.insert("alt".into(), style.clone());
                }
                None => {
                    let target = m.target_with(&|t| self.token_text(t));
                    let alt = default_alt(&target.unwrap_or_default());
                    metadata.attributes.insert("alt".into(), alt.clone());
                    metadata.attributes.insert("default-alt".into(), alt);
                }
            }
        }
        if let AstBlock::Delimited(d) = block
            && let Some(delimiter) = d.delimiter()
            && let Some(table) = self
                .tables
                .and_then(|t| t.get(&usize::from(delimiter.text_range().start())))
        {
            metadata = table_metadata(table, delimiter.text(), metadata);
            out.content = Content::Table(self.table(
                table,
                &metadata,
                usize::from(delimiter.text_range().start()),
            ));
        }
        // `caption`, as `Parser.next_block` leaves it: an admonition takes it as its label;
        // a titled table or image takes it as its caption, after the block got its
        // attributes (the others get theirs first, so keep it); a collapsible example
        // has none
        let titled = meta.title.is_some();
        let is_image = matches!(block, AstBlock::BlockMacro(m) if m.name() == "image");
        if out.name == "admonition" || (titled && (out.name == "table" || is_image)) {
            metadata.attributes.remove("caption");
        }
        if out.name == "example" && metadata.has_option("collapsible") {
            metadata.attributes.insert("caption".into(), String::new());
        }
        if let AstBlock::List(l) = block
            && l.variant() == Some(ast::ListVariant::Ordered)
        {
            // `start`: the integer an attribute line sets unless it is 1 (`parse_list`), else
            // from the marker of the first item (`resolve_ordered_list_start`)
            let start = metadata
                .attributes
                .remove("start")
                .map(|start| crate::table::ruby_to_i(&start).to_string())
                .filter(|start| start != "1")
                .or_else(|| {
                    let marker = l.items().next().and_then(|i| i.marker())?;
                    let start = ordered_list_start(marker.text());
                    (start != 1).then(|| start.to_string())
                });
            if let Some(start) = start {
                metadata.attributes.insert("start".into(), start);
            }
        }
        if let AstBlock::List(l) = block
            && l.items().any(|item| item.checkbox().is_some())
            && !metadata.has_option("checklist")
        {
            // `checklist-option`, set by the items before the block attributes are merged in
            metadata.options.insert(0, "checklist".into());
        }
        let attribution = match block {
            AstBlock::MarkdownQuote(q) => q.attribution(),
            AstBlock::QuotedParagraph(q) => q.attribution(),
            _ => None,
        };
        if let Some(attribution) = attribution {
            let (who, title) = attribution.parts();
            // the line gets the normal substitutions, then is split (`block.apply_subs`)
            if let Some(inlines) = attribution.inlines() {
                let (who, title) = split_attribution(self.inlines(&inlines.inlines()));
                metadata.substituted.insert("attribution".into(), who);
                if let Some(title) = title {
                    metadata.substituted.insert("citetitle".into(), title);
                }
            }
            metadata.attributes.insert("attribution".into(), who);
            if let Some(title) = title {
                metadata.attributes.insert("citetitle".into(), title);
            }
        }
        out.metadata = metadata;
        out.location = Some(range);
        Some((out, range))
    }

    /// The columns and cells of a table (`Table#create_columns`, `Table::Cell#initialize`,
    /// `partition_header_footer`).
    fn table(&self, table: &crate::table::Table, metadata: &Metadata, offset: usize) -> Table {
        // the cells are substituted in order, a counter in one stepping it for the next
        // (Asciidoctor converts them in order); what they do to the attributes stays in the
        // table
        let mut attributes = self
            .attributes
            .map_or_else(crate::Attributes::with_defaults, |a| a.at(offset));
        // without `cols`, the columns are those of the first row, alike
        let implicit;
        let specs = if table.columns.is_empty() {
            implicit = vec![
                crate::table::ColumnSpec {
                    width: 1,
                    ..Default::default()
                };
                table.colcount
            ];
            &implicit
        } else {
            &table.columns
        };
        let mut columns: Vec<Column> = specs
            .iter()
            .map(|c| Column {
                halign: c.halign.unwrap_or("left"),
                valign: c.valign.unwrap_or("top"),
                style: c.style,
                pcwidth: String::new(),
                autowidth: c.width < 0,
            })
            .collect();
        assign_column_widths(&mut columns, specs, table.explicit_columns);
        let header_option = metadata.has_option("header") || table.header;
        let footer_option = metadata.has_option("footer") || table.footer;
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        for (r, row) in table.rows.iter().enumerate() {
            let in_header = r == 0 && header_option;
            let mut cells = Vec::new();
            let mut col = 0;
            for &index in row {
                let source = &table.cells[index];
                let column = columns.get(col % columns.len().max(1));
                col += source.spec.colspan.unwrap_or(1);
                let style = if in_header {
                    None
                } else {
                    source.spec.style.or(column.and_then(|c| c.style))
                };
                let content = self.cell_content(
                    &source.text,
                    style,
                    in_header,
                    &mut attributes,
                    source.start,
                );
                cells.push(Cell {
                    style,
                    halign: source
                        .spec
                        .halign
                        .unwrap_or(column.map_or("left", |c| c.halign)),
                    valign: source
                        .spec
                        .valign
                        .unwrap_or(column.map_or("top", |c| c.valign)),
                    colspan: source.spec.colspan,
                    rowspan: source.spec.rowspan,
                    content,
                    bgcolor: attributes.get("cellbgcolor").map(str::to_owned),
                });
            }
            rows.push(cells);
        }
        let mut out = Table {
            columns,
            ..Default::default()
        };
        let mut body = rows.into_iter();
        if header_option && let Some(head) = body.next() {
            out.head.push(head);
        }
        out.body = body.collect();
        if footer_option && let Some(foot) = out.body.pop() {
            out.foot.push(foot);
        }
        out
    }

    /// The content of a cell of `style`, from its text at `offset`.
    fn cell_content(
        &self,
        text: &str,
        style: Option<char>,
        in_header: bool,
        attributes: &mut crate::Attributes,
        offset: usize,
    ) -> CellContent {
        let mut inlines = |text: &str, subs: Subs| -> Vec<Inline> {
            if text.is_empty() {
                return Vec::new();
            }
            let context = crate::inline::Context {
                subs,
                experimental: attributes.get("experimental").is_some(),
                compat: attributes.get("compat-mode").is_some(),
                ..Default::default()
            };
            let parse = crate::parser::parse_inline_on(text, context, attributes);
            self.parsed_inlines(&parse, (offset, offset + text.len()))
        };
        match style {
            Some('a') => {
                // a leading line break is dropped, with the lines after it; otherwise the
                // leading blanks
                let text = text.trim_end();
                let text = if text.starts_with('\n') {
                    text.trim_start_matches('\n')
                } else {
                    text.trim_start()
                };
                let parse = crate::parser::parse_nested_document(
                    text,
                    attributes.nested(),
                    self.includes.as_ref(),
                );
                let mut doc = document(&parse);
                doc.nested = Some(NestedParse(std::sync::Arc::new(parse)));
                CellContent::Document(Box::new(doc))
            }
            Some('l') => {
                let text = text.trim_end().trim_start_matches('\n');
                CellContent::Literal(vec![Inline::Text {
                    value: text.to_owned(),
                    raw: false,
                    location: Some((offset, offset + text.len())),
                }])
            }
            _ if in_header || style == Some('v') => {
                CellContent::Text(inlines(text.trim(), Subs::NORMAL))
            }
            _ => {
                let text = text.trim();
                let paragraphs = split_blank_lines(text)
                    .into_iter()
                    .map(|p| inlines(p, Subs::NORMAL))
                    .filter(|p| !p.is_empty() || !text.is_empty())
                    .collect();
                CellContent::Paragraphs(paragraphs)
            }
        }
    }

    /// The metadata of a block, as Asciidoctor reports it: positional attributes as `$n`
    /// (`$1` being the style alone, without the shorthand), positional attributes named by the
    /// kind of block (`positional_names`, from `$2` on for a styled block, or from the
    /// attribute list of a block macro), and named attributes other than the internal ones.
    fn metadata(
        &self,
        meta: &ast::BlockMetadata,
        positional_names: &[&str],
        macro_attrs: Option<(crate::attrlist::AttrList, Option<String>)>,
    ) -> Metadata {
        const INTERNAL: [&str; 9] = [
            "style", "id", "role", "title", "reftext", "options", "opts", "subs", "name",
        ];
        let mut attributes = BTreeMap::new();
        let named_from = |attributes: &mut BTreeMap<String, String>,
                          list: &crate::attrlist::AttrList,
                          first: usize,
                          positional_names: &[&str]| {
            for (n, value) in list.positional.iter().enumerate() {
                let Some(value) = value else { continue };
                if n == 0 && first == 1 {
                    // the style slot: the style alone, if any
                    if let Some(style) = &meta.shorthand.style {
                        attributes.insert("$1".into(), style.clone());
                    }
                    continue;
                }
                attributes.insert(format!("${}", n + 1), value.clone());
                if let Some(name) = n.checked_sub(first).and_then(|i| positional_names.get(i)) {
                    attributes.insert((*name).to_owned(), value.clone());
                }
            }
            for (name, value) in &list.named {
                if !INTERNAL.contains(&name.as_str()) {
                    attributes.insert(name.clone(), value.clone());
                }
            }
        };
        match &macro_attrs {
            Some((list, target)) => {
                // the attributes of the attribute lines, then those of the macro
                named_from(&mut attributes, &meta.attributes, 1, &[]);
                named_from(&mut attributes, list, 0, positional_names);
                if let Some(target) = target {
                    attributes.insert("target".into(), target.clone());
                }
            }
            None => named_from(&mut attributes, &meta.attributes, 1, positional_names),
        }
        let sh = &meta.shorthand;
        let (mut roles, mut options) = (sh.roles.clone(), sh.options.clone());
        if let Some((list, _)) = &macro_attrs {
            // the attributes of a block macro go in with those of its attribute lines: a
            // `role` replaces the roles, options add up
            if let Some(role) = list.get("role") {
                roles = role.split_whitespace().map(str::to_owned).collect();
            }
            for option in list.named_options() {
                if !options.contains(&option) {
                    options.push(option);
                }
            }
        }
        // the single-quoted values, substituted, under each name they have
        let mut substituted = BTreeMap::new();
        let mut quoted = |list: &crate::attrlist::AttrList, first: usize, names: &[&str]| {
            for key in &list.single_quoted {
                let Some(value) = attributes.get(key) else {
                    continue;
                };
                let text = self.text_inlines(value);
                if let Some(n) = key.strip_prefix('$').and_then(|n| n.parse::<usize>().ok())
                    && let Some(name) = (n - 1).checked_sub(first).and_then(|i| names.get(i))
                {
                    substituted.insert((*name).to_owned(), text.clone());
                }
                substituted.insert(key.clone(), text);
            }
        };
        match &macro_attrs {
            Some((list, _)) => {
                quoted(&meta.attributes, 1, &[]);
                quoted(list, 0, positional_names);
            }
            None => quoted(&meta.attributes, 1, positional_names),
        }
        Metadata {
            attributes,
            options,
            roles,
            substituted,
        }
    }

    /// A value parsed as inline markup with the normal substitutions, with the attributes of
    /// the document (at its end: the values are short and rarely refer to attributes).
    fn text_inlines(&self, value: &str) -> Vec<Inline> {
        let attributes = self
            .attributes
            .map_or_else(crate::Attributes::with_defaults, |a| a.at(usize::MAX));
        let context = crate::inline::Context {
            experimental: attributes.get("experimental").is_some(),
            compat: attributes.get("compat-mode").is_some(),
            ..Default::default()
        };
        let parse = crate::parser::parse_inline_with(value, context, attributes);
        let Some(root) = ast::InlineRoot::cast(parse.syntax()) else {
            return Vec::new();
        };
        let lx = Lowering {
            book: self.book,
            manpage: self.manpage,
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
            refs: self.refs.clone(),
            includes: None,
        };
        let mut values = lx.inlines(&root.inlines());
        relocate(&mut values, (0, 0));
        strip_locations(&mut values);
        values
    }

    /// Lowers the `ordinal`-th item of a list.
    fn list_item(
        &self,
        item: &ast::ListItem,
        variant: ast::ListVariant,
        ordinal: usize,
    ) -> ListItem {
        let mut out = ListItem::default();
        let marker = item
            .marker()
            .map(|m| m.text().to_owned())
            .unwrap_or_default();
        if variant == ast::ListVariant::Description {
            out.description = true;
            out.marker = marker;
            out.terms = item
                .terms()
                .map(|t| {
                    t.inlines()
                        .map(|i| self.inlines(&i.inlines()))
                        .unwrap_or_default()
                })
                .collect();
            out.principal = item.principal().map(|p| self.inlines(&p.inlines()));
        } else {
            // Asciidoctor reports the sibling trait of the marker (`1.` for any arabic number,
            // `<1>` for any callout), not the marker as written.
            out.marker = crate::lines::marker_trait(&marker).to_owned();
            out.principal = Some(
                item.principal()
                    .map(|p| self.inlines(&p.inlines()))
                    .unwrap_or_default(),
            );
        }
        let children: Vec<AstBlock> = item.blocks().collect();
        out.blocks = self.blocks(&children).0;
        // the attributes Asciidoctor gives an item: the ids of its callouts, its checkbox
        if variant == ast::ListVariant::Callout {
            let ids = self.callouts.borrow().ids(ordinal);
            if !ids.is_empty() {
                out.metadata.attributes.insert("coids".into(), ids);
            }
        }
        if let Some(checkbox) = item.checkbox() {
            out.metadata
                .attributes
                .insert("checkbox".into(), String::new());
            if checkbox.text() != "[ ]" {
                out.metadata
                    .attributes
                    .insert("checked".into(), String::new());
            }
        }
        out.location = content_range(item.syntax());
        out
    }

    /// The text of verbatim content: its lines without leading and trailing blank lines
    /// (and, for an indented literal paragraph, without their common indentation), with
    /// the callouts substituted if `callouts` (listing and literal blocks).
    fn verbatim(&self, content: &ast::VerbatimContent, outdent: bool, subs: Subs) -> Vec<Inline> {
        let callouts = subs.callouts;
        let layout = self
            .verbatim_layouts
            .and_then(|l| l.get(&usize::from(content.syntax().text_range().start())));
        let line_comment = layout.and_then(|l| l.line_comment.as_deref());
        if let Some(inlines) = content.inlines() {
            let mut values = self.subbed_inlines(&inlines.inlines(), subs);
            if callouts {
                // NOTE: the callouts are looked for in each piece of text, not in the lines
                let mut found = Vec::new();
                values = split_callouts(values, line_comment, &mut found);
                let mut registry = self.callouts.borrow_mut();
                for number in found {
                    registry.register(&number);
                }
            }
            return values;
        }
        let mut lines = content.lines();
        while lines.first().is_some_and(|l| l.0.trim().is_empty()) {
            lines.remove(0);
        }
        while lines.last().is_some_and(|l| l.0.trim().is_empty()) {
            lines.pop();
        }
        let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
            return Vec::new();
        };
        let (Some(first_token), Some(last_token)) = (first.1.clone(), last.1.clone()) else {
            return Vec::new();
        };
        let mut lines: Vec<String> = lines.iter().map(|l| l.0.clone()).collect();
        if let Some(layout) = layout.filter(|l| l.tabsize > 0) {
            for line in &mut lines {
                *line = expand_tabs(line, layout.tabsize);
            }
        }
        let indent = if outdent {
            Some(0)
        } else {
            layout.and_then(|l| l.indent)
        };
        // the indentation removed from the lines, for the location
        let mut removed = 0;
        if let Some(indent) = indent {
            // `Parser.adjust_indentation!`: the block indent is the smallest indentation,
            // unless a line has none
            let block_indent = lines
                .iter()
                .filter(|l| !l.trim().is_empty())
                .map(|l| l.len() - l.trim_start().len())
                .min()
                .unwrap_or(0);
            let prefix = " ".repeat(indent);
            for line in lines.iter_mut().filter(|l| !l.trim().is_empty()) {
                *line = format!("{prefix}{}", &line[block_indent..]);
            }
            if indent == 0 && layout.is_none_or(|l| l.tabsize == 0) {
                removed = block_indent;
            }
        }
        let value = lines.join("\n");
        let location = Some((start_of(&first_token) + removed, end_of(&last_token)));
        let text = vec![Inline::Text {
            value,
            raw: !subs.specialchars,
            location,
        }];
        if !callouts {
            return text;
        }
        let mut found = Vec::new();
        let values = split_callouts(text, line_comment, &mut found);
        let mut registry = self.callouts.borrow_mut();
        for number in found {
            registry.register(&number);
        }
        values
    }

    /// Lowers the inlines of a block's text, which got `subs`: the replacements only if they
    /// are in; without the special characters, the text is raw.
    fn subbed_inlines(&self, inlines: &[AstInline], subs: Subs) -> Vec<Inline> {
        let mut values = self.inlines_with(inlines, false, subs.replacements);
        if !subs.specialchars {
            mark_raw(&mut values);
        }
        values
    }

    /// Lowers the inlines of a text (a paragraph, a title, ...).
    fn inlines(&self, inlines: &[AstInline]) -> Vec<Inline> {
        self.inlines_in(inlines, false)
    }

    /// Lowers inlines; `nested` when they are the content of a span, which Asciidoctor
    /// renders between HTML tags.
    fn inlines_in(&self, inlines: &[AstInline], nested: bool) -> Vec<Inline> {
        self.inlines_with(inlines, nested, true)
    }

    /// [`Self::inlines_in`], with the replacements applied to the text if `replace` (they
    /// are not in a passthrough without them).
    fn inlines_with(&self, inlines: &[AstInline], nested: bool, replace: bool) -> Vec<Inline> {
        let mut out: Vec<Inline> = Vec::new();
        let edge = |at_edge: bool| {
            if at_edge && !nested {
                Edge::Text
            } else {
                Edge::Tag
            }
        };
        // Text and attribute references make one string, as in Asciidoctor, where the
        // replacements run after the references are substituted.
        let mut run: Option<TextRun> = None;
        for (i, inline) in inlines.iter().enumerate() {
            // An anchor or a hard line break is a node of its own, which stands in the text
            // as a mark; a concealed index term shows nothing.
            let node = match inline {
                AstInline::Macro(m) if m.is_anchor() => {
                    let (id, reftext) = m.anchor_with(&|t| self.resolved_text(t));
                    Some(Inline::Anchor {
                        id,
                        reftext,
                        bibliography: m.is_bibliography_anchor(),
                        location: content_range(m.syntax()),
                    })
                }
                AstInline::Break(token) => Some(Inline::Break {
                    location: Some(token_loc(token)),
                }),
                AstInline::Macro(m) if m.is_concealed_indexterm() => Some(concealed_indexterm(m)),
                _ => None,
            };
            if let Some(node) = node {
                let r = run.get_or_insert_with(|| TextRun {
                    value: String::new(),
                    first: None,
                    last: None,
                    before: None,
                    replace,
                    nodes: Vec::new(),
                });
                r.value.push(NODE_MARK);
                r.nodes.push(node);
                continue;
            }
            let piece = match inline {
                AstInline::Text { value, first, last } => {
                    Some((value.clone(), first.clone(), last.clone()))
                }
                AstInline::Reference(token) => {
                    let mut value = self
                        .reference_values
                        .get(&start_of(token))
                        .cloned()
                        .unwrap_or_else(|| token.text().to_owned());
                    // `{lt}`, `{gt}` and `{amp}` give characters HTML has as they are
                    let raw = match (token.text().to_lowercase().as_str(), value.as_str()) {
                        ("{lt}", "<") => Some(subs::RAW_LT),
                        ("{gt}", ">") => Some(subs::RAW_GT),
                        ("{amp}", "&") => Some(subs::RAW_AMP),
                        _ => None,
                    };
                    let unusual = self
                        .reference_markup
                        .get(&start_of(token))
                        .is_some_and(|m| m.after.is_some());
                    if let Some(raw) = raw
                        && !unusual
                    {
                        value = raw.to_string();
                    }
                    let nodes = self
                        .value_markup(token, &value, replace)
                        .or_else(|| replace.then(|| self.value_macros(token, &value))?);
                    if let Some(values) = nodes {
                        if let Some(r) = run.take() {
                            self.push_run(&mut out, r, Edge::Tag);
                        }
                        for value in values {
                            push_text(&mut out, value);
                        }
                        continue;
                    }
                    Some((value, token.clone(), token.clone()))
                }
                AstInline::Macro(m) if m.is_concealed_indexterm() => continue,
                AstInline::Span(_) | AstInline::Macro(_) | AstInline::Break(_) => None,
            };
            if let Some((value, first, last)) = piece {
                if value.is_empty() {
                    continue;
                }
                let r = run.get_or_insert_with(|| TextRun {
                    value: String::new(),
                    first: None,
                    last: None,
                    before: None,
                    replace,
                    nodes: Vec::new(),
                });
                r.value.push_str(&value);
                r.first.get_or_insert(first);
                r.last = Some(last);
                // at the start of the text when nothing came before it but references that
                // gave nothing (`{empty}--`): Asciidoctor substitutes them first
                r.before.get_or_insert(edge(i == 0 || out.is_empty()));
                continue;
            }
            if let Some(r) = run.take() {
                self.push_run(&mut out, r, Edge::Tag);
            }
            match inline {
                AstInline::Text { .. } | AstInline::Reference(_) | AstInline::Break(_) => {
                    unreachable!()
                }
                AstInline::Macro(m) if m.is_pass() => out.push(self.passthrough(m)),
                AstInline::Macro(m) if matches!(m.kind(), LINK | XREF) => {
                    out.push(self.inline_macro(m, replace));
                }
                AstInline::Macro(m) => {
                    if let Some(node) = self.text_macro(m, replace) {
                        out.push(node);
                    }
                }
                AstInline::Span(span) => {
                    let marks: Vec<SyntaxToken> = span
                        .syntax()
                        .children_with_tokens()
                        .filter_map(SyntaxElement::into_token)
                        .filter(|t| t.kind().is_span_mark())
                        .collect();
                    let marks = marks
                        .first()
                        .zip(marks.last())
                        .map(|(f, l)| (token_loc(f), token_loc(l)));
                    let attrlist = span.attrlist().map(|a| {
                        let text = a.syntax().text().to_string();
                        let text = text.strip_prefix('[').unwrap_or(&text);
                        text.strip_suffix(']').unwrap_or(text).to_owned()
                    });
                    out.push(Inline::Span {
                        variant: span.variant(),
                        constrained: span.is_constrained(),
                        attrlist,
                        inlines: self.inlines_with(&span.inlines(), true, replace),
                        marks,
                        location: content_range(span.syntax()),
                    });
                }
            }
        }
        if let Some(r) = run.take() {
            self.push_run(&mut out, r, edge(true));
        }
        if nested { out } else { drop_lines(out) }
    }

    /// The text of a token, with its attribute references substituted if the parser recorded
    /// that (`Parse::reference_values`).
    fn token_text(&self, token: &SyntaxToken) -> String {
        self.reference_values
            .get(&start_of(token))
            .cloned()
            .unwrap_or_else(|| token.text().to_owned())
    }

    /// The text of a token of inline markup with attribute references in it (an attribute
    /// list, the text of an anchor), these replaced by the values the parser gave them.
    fn resolved_text(&self, token: &SyntaxToken) -> String {
        let text = token.text();
        if !text.contains('{') {
            return text.to_owned();
        }
        let mut out = String::new();
        let mut rest = 0;
        for (at, _) in text.match_indices('{') {
            if at >= rest
                && let Some(value) = self.reference_values.get(&(start_of(token) + at))
                && let Some(len) = text[at..].find('}')
            {
                out.push_str(&text[rest..at]);
                out.push_str(value);
                rest = at + len + 1;
            }
        }
        out.push_str(&text[rest..]);
        // those the parser has no value for: an inline text parsed on its own
        match self.attributes {
            Some(timeline) if out.contains('{') => timeline.at(start_of(token)).substitute(&out),
            _ => out,
        }
    }

    /// The target of a macro, attribute references resolved, as the macro sees it.
    fn macro_target(&self, m: &ast::InlineMacro) -> String {
        // the content of a passthrough comes back after the replacements
        let mut passed: Vec<String> = Vec::new();
        let is_pass = m.kind() != PASS
            && m.syntax()
                .children_with_tokens()
                .any(|e| e.kind() == PASS_MARK);
        let raw: String = m
            .target()
            .iter()
            .map(|t| match t.kind() {
                _ if is_pass && ast::InlineMacro::is_passed_through(t) => {
                    passed.push(match t.kind() {
                        NEWLINE => "\n".to_owned(),
                        _ => t.text().to_owned(),
                    });
                    PASSED.to_string()
                }
                ATTRIBUTE_REFERENCE => self
                    .reference_values
                    .get(&start_of(t))
                    .cloned()
                    .unwrap_or_else(|| t.text().to_owned()),
                NEWLINE => "\n".to_owned(),
                _ => t.text().to_owned(),
            })
            .collect::<String>()
            .replace(DROP, "");
        // the replacements run before the macros, over the target too
        let target = subs::unmark(&subs::replacements(&raw, Edge::Tag, Edge::Tag));
        if passed.is_empty() {
            return target;
        }
        let mut passed = passed.into_iter();
        target
            .split_inclusive(PASSED)
            .map(|piece| match piece.strip_suffix(PASSED) {
                Some(piece) => piece.to_owned() + &passed.next().unwrap_or_default(),
                None => piece.to_owned(),
            })
            .collect()
    }

    /// What is between the brackets of a macro, its attribute references replaced by their
    /// values (Asciidoctor substitutes attributes before macros, so a `link={uri}` of an image
    /// is the URI).
    fn bracket_content(&self, m: &ast::InlineMacro) -> Option<String> {
        use rowan::NodeOrToken;
        let elements: Vec<_> = m.syntax().children_with_tokens().collect();
        let open = elements.iter().position(|e| e.kind() == L_BRACKET)?;
        let close = elements.iter().rposition(|e| e.kind() == R_BRACKET)?;
        let mut out = String::new();
        let mut push = |t: &SyntaxToken| {
            if t.kind() == ATTRIBUTE_REFERENCE {
                match self.reference_values.get(&start_of(t)) {
                    Some(v) => out.push_str(v),
                    None => out.push_str(t.text()),
                }
            } else if t.kind() == ATTRLIST {
                // the attribute list is one token: its references substituted here
                out.push_str(&self.resolved_text(t));
            } else {
                out.push_str(t.text());
            }
        };
        for e in &elements[open + 1..close] {
            match e {
                NodeOrToken::Token(t) => push(t),
                NodeOrToken::Node(n) => {
                    for t in n.descendants_with_tokens().filter_map(|e| e.into_token()) {
                        push(&t);
                    }
                }
            }
        }
        Some(out.replace(DROP, ""))
    }

    /// Lowers a link or cross reference to a `ref`, with the target Asciidoctor gives it.
    fn inline_macro(&self, m: &ast::InlineMacro, replace: bool) -> Inline {
        let tokens = m.target();
        let raw = self.macro_target(m);
        let name = m.name();
        let mut name = name.as_ref().map(|t| t.text().to_owned());
        // a macro name from an attribute value is at the start of the target
        let mut raw = raw;
        if name.is_none() {
            let names: &[&str] = if m.is_xref() {
                &["xref:"]
            } else {
                &["link:", "mailto:"]
            };
            if let Some(n) = names.iter().find(|n| raw.starts_with(**n)) {
                raw = raw[n.len()..].to_owned();
                name = Some((*n).to_owned());
            }
        }
        let name = name.as_deref();
        let text = m
            .text()
            .map(|t| self.inlines_with(&t.inlines(), true, replace))
            .map(|text| {
                // text taken from an attribute list is read on one line
                // (`extract_attributes_from_text`)
                let content = m.bracket_content().unwrap_or_default();
                let list_char = if name == Some("mailto:") { ',' } else { '=' };
                let compat = self.attributes.is_some_and(|a| {
                    a.get("compat-mode", usize::from(m.syntax().text_range().start()))
                        .is_some()
                });
                let whole = m
                    .text()
                    .is_some_and(|t| t.syntax().text() == content.as_str());
                if !compat && content.contains(list_char) && !whole {
                    one_line(text)
                } else {
                    text
                }
            });
        let mut attributes = BTreeMap::new();
        let mut xref = None;
        let (variant, target, inlines) = if m.is_xref() {
            xref = Some(xref_target(&raw, name.is_some()));
            // `xref:` takes attributes from its text when it has an `=`
            // (`extract_attributes_from_text`)
            let compat = self.attributes.is_some_and(|a| {
                a.get("compat-mode", usize::from(m.syntax().text_range().start()))
                    .is_some()
            });
            if name.is_some()
                && !compat
                && let Some(content) = m.bracket_content().filter(|c| c.contains('='))
            {
                let list = crate::attrlist::AttrList::parse(&content);
                for (k, v) in &list.named {
                    attributes.insert(k.clone(), v.clone());
                }
            }
            let mut target = xref_refid(&raw, name.is_some());
            // a fragment that isn't an id but looks like reference text (a space or an
            // uppercase letter) is resolved to the id that has it (`Document#resolve_id`),
            // unless in compat mode
            let offset = usize::from(m.syntax().text_range().start());
            let compat = self
                .attributes
                .is_some_and(|a| a.get("compat-mode", offset).is_some());
            if !raw.contains('#')
                && !compat
                && !self.refs.ids.contains(&target)
                && (target.contains(' ') || target.to_lowercase() != target)
                && let Some(id) = self.refs.by_reftext.get(&target)
            {
                target = id.clone();
                if let Some(x) = &mut xref {
                    x.fragment = Some(id.clone());
                }
            }
            (RefVariant::Xref, target, text.unwrap_or_default())
        } else {
            let mailto = name == Some("mailto:");
            // an email address is a target with no macro name and no URL scheme
            let email = name.is_none() && !raw.contains("://");
            let mut target = if mailto || email {
                format!("mailto:{raw}")
            } else {
                raw.clone()
            };
            if mailto && let Some(content) = m.bracket_content().filter(|c| c.contains(',')) {
                let list = crate::attrlist::AttrList::parse(&content);
                let at = |k: usize| list.positional.get(k).cloned().flatten();
                if let Some(subject) = at(1) {
                    target.push_str("?subject=");
                    target.push_str(&encode_uri_component(&subject));
                    if let Some(body) = at(2) {
                        target.push_str("&body=");
                        target.push_str(&encode_uri_component(&body));
                    }
                }
            }
            let content = m.bracket_content().unwrap_or_default();
            let compat = self.attributes.is_some_and(|a| {
                a.get("compat-mode", usize::from(m.syntax().text_range().start()))
                    .is_some()
            });
            let mut first = content.clone();
            if !compat && !mailto && content.contains('=') {
                let list = crate::attrlist::AttrList::parse(&content);
                first = list
                    .positional
                    .first()
                    .cloned()
                    .flatten()
                    .unwrap_or_default();
                for (k, v) in &list.named {
                    attributes.insert(k.clone(), v.clone());
                }
            }
            if first.ends_with('^') {
                attributes
                    .entry("window".to_owned())
                    .or_insert_with(|| "_blank".to_owned());
            }
            if text.is_none() && !mailto && !email {
                let role = match attributes.get("role") {
                    Some(role) => format!("bare {role}"),
                    None => "bare".to_owned(),
                };
                attributes.insert("role".to_owned(), role);
            }
            let inlines = text.unwrap_or_else(|| {
                // a bare link: its text is the target (the address of an email), without its
                // URL scheme under `hide-uri-scheme`
                let hidden = (!mailto && !email)
                    .then(|| {
                        let offset = usize::from(m.syntax().text_range().start());
                        self.attributes?.get("hide-uri-scheme", offset)?;
                        Some(without_uri_scheme(&target))
                    })
                    .flatten()
                    .filter(|t| !t.is_empty());
                let value: &str = match hidden {
                    Some(hidden) => hidden,
                    None if mailto || email => &raw,
                    None => &target,
                };
                vec![Inline::Text {
                    value: value.to_owned(),
                    raw: false,
                    location: tokens
                        .first()
                        .zip(tokens.last())
                        .map(|(f, l)| (start_of(f), end_of(l))),
                }]
            });
            (RefVariant::Link, target, inlines)
        };
        Inline::Ref {
            variant,
            target,
            inlines,
            attributes,
            xref,
            location: content_range(m.syntax()),
        }
    }

    /// The value of an attribute reference lowered on its own, if it holds macros. Asciidoctor
    /// substitutes references before it looks for macros, so a value can be a link or a
    /// footnote (`:fn-x: footnote:[text]`). The tree has the reference only; its value gets
    /// the substitutions that come after the references, and the nodes found in it the
    /// location of the reference.
    ///
    /// NOTE: a macro that is partly in a value and partly in the text around it isn't found.
    fn value_macros(&self, token: &SyntaxToken, value: &str) -> Option<Vec<Inline>> {
        // ` +` at the end of a line of a value continued on the next line
        let breaks = value.contains(" +\n");
        if !breaks && !value.contains(['[', ':', '@', '<', '(']) {
            return None;
        }
        let context = crate::inline::Context {
            value: true,
            subs: crate::inline::Subs {
                quotes: false,
                attributes: false,
                ..crate::inline::Subs::NORMAL
            },
            ..Default::default()
        };
        let parse = crate::parser::parse_inline_in(value, context);
        let has_macro = parse
            .syntax()
            .descendants()
            .any(|n| ast::InlineMacro::can_cast(n.kind()));
        if !has_macro && !breaks {
            return None;
        }
        Some(self.parsed_inlines(&parse, token_loc(token)))
    }

    /// The inlines of the value of an attribute set by `pass:subs[content]`, or that has the
    /// value of such an attribute in it: Asciidoctor stores it with these substitutions
    /// applied, and a reference inserts the result, which then gets those after the references
    /// (macros, replacements). `None` when that makes no difference to its text.
    fn value_markup(&self, token: &SyntaxToken, value: &str, replace: bool) -> Option<Vec<Inline>> {
        use crate::inline::{Context, Subs};
        let markup = self.reference_markup.get(&start_of(token))?;
        let parts = &markup.parts;
        if let Some(after) = markup.after {
            return Some(self.unusual_value(token, value, parts, after));
        }
        if parts.last().is_none_or(|(r, _)| r.end > value.len()) {
            return None;
        }
        let is_set = |name: &str| {
            self.attributes
                .is_some_and(|a| a.get(name, start_of(token)).is_some())
        };
        let mut context = Context {
            value: true,
            experimental: is_set("experimental"),
            compat: is_set("compat-mode"),
            subs: Subs {
                quotes: false,
                ..Subs::NORMAL
            },
            ..Default::default()
        };
        let [(range, subs)] = parts.as_slice() else {
            return Some(self.composed_markup(token, value, parts, context, replace));
        };
        if *range != (0..value.len()) {
            return Some(self.composed_markup(token, value, parts, context, replace));
        }
        // the passthroughs are taken out only with the macros (`apply_subs`)
        context.value = !subs.macros;
        context.subs = Subs {
            attributes: false,
            replacements: subs.replacements || replace,
            macros: true,
            ..*subs
        };
        let parse = crate::parser::parse_inline_in(value, context);
        let mut inlines = self.parsed_inlines(&parse, token_loc(token));
        let text_only = inlines.iter().all(|i| matches!(i, Inline::Text { .. }));
        if text_only && (subs.specialchars || !value.contains(['<', '>', '&'])) {
            return None;
        }
        if !subs.specialchars {
            mark_raw(&mut inlines);
        }
        Some(inlines)
    }

    /// The inlines of a value with `parts` set by `pass:subs[content]` in it: the value is
    /// parsed with a reference in place of each of them, so that a macro can go around one.
    fn composed_markup(
        &self,
        token: &SyntaxToken,
        value: &str,
        parts: &crate::inline::Markup,
        context: crate::inline::Context,
        replace: bool,
    ) -> Vec<Inline> {
        let mut attributes = crate::attributes::Attributes::default();
        let mut text = String::new();
        let mut at = 0;
        for (k, (r, subs)) in parts.iter().enumerate() {
            let name = format!("markup-{k}");
            let part = &value[r.clone()];
            attributes.set_from_document(&name, Some(part));
            attributes.set_markup(&name, vec![(0..part.len(), *subs)]);
            text.push_str(&value[at..r.start]);
            text.push_str(&format!("{{{name}}}"));
            at = r.end;
        }
        text.push_str(&value[at..]);
        let parse = crate::parser::parse_inline_with(&text, context, attributes);
        self.parsed_with(&parse, token_loc(token), replace)
    }

    /// The inlines of a value which gets the substitutions `after`, not the usual ones: the
    /// text it is in has its attributes substituted before its quotes or its special
    /// characters (`subs="attributes,quotes"`), or without the replacements or the macros
    /// after them.
    fn unusual_value(
        &self,
        token: &SyntaxToken,
        value: &str,
        parts: &crate::inline::Markup,
        after: crate::inline::Subs,
    ) -> Vec<Inline> {
        let is_set = |name: &str| {
            self.attributes
                .is_some_and(|a| a.get(name, start_of(token)).is_some())
        };
        let context = crate::inline::Context {
            value: true,
            experimental: is_set("experimental"),
            compat: is_set("compat-mode"),
            subs: after,
            ..Default::default()
        };
        // NOTE: a value set by `pass:q[]` keeps its markup, where Asciidoctor shows its HTML
        // tags if the special characters come after
        let parts: crate::inline::Markup = parts
            .iter()
            .filter(|(r, _)| r.end <= value.len())
            .map(|(r, subs)| (r.clone(), subs.and(after)))
            .collect();
        let mut inlines = if parts.is_empty() {
            // character references in raw text stay what they are
            let value = if after.specialchars {
                value.to_owned()
            } else {
                value.replace('&', &subs::RAW_AMP.to_string())
            };
            let parse = crate::parser::parse_inline_in(&value, context);
            self.parsed_with(&parse, token_loc(token), after.replacements)
        } else {
            let context = crate::inline::Context {
                subs: after.after_attributes(),
                ..context
            };
            self.composed_markup(token, value, &parts, context, after.replacements)
        };
        if !after.specialchars {
            mark_raw(&mut inlines);
        } else if !after.replacements {
            // the character references in the value show as such
            for_each_text(&mut inlines, &mut |value, raw| {
                if !*raw && value.contains('&') {
                    *value = value.replace('&', &subs::AMP.to_string());
                }
            });
        }
        inlines
    }

    /// The inlines of a section title or document title; with `anchored` (the block has no
    /// id of its own), without the inline anchor ending it, which gives the id, and the space
    /// before it (`Parser.parse_section_title`).
    fn title_inlines(&self, inlines: &ast::Inlines, anchored: bool) -> Vec<Inline> {
        let mut values = self.inlines(&inlines.inlines());
        if anchored && title_anchor(inlines).is_some() {
            // the anchor is gone; the text before it ends with the space
            if matches!(values.last(), Some(Inline::Anchor { .. })) {
                values.pop();
            }
            if let Some(Inline::Text { value, .. }) = values.last_mut() {
                let text = value.strip_suffix(' ').unwrap_or(value).to_owned();
                if text.is_empty() {
                    values.pop();
                } else {
                    *value = text;
                }
            }
        }
        values
    }

    /// The title the `doctitle` attribute gives the document (`Parser.parse_document_header`),
    /// from the attribute entries of its header or, without a document title, of the
    /// metadata lines at its top; `None` when it keeps the title it has, or has none.
    /// An entry above the document title replaces it; one below only when its value
    /// differs from the title (with special characters escaped).
    fn doctitle(
        &self,
        header: Option<&ast::Header>,
        entries: &[ast::AttributeEntry],
    ) -> Option<Vec<Inline>> {
        let entry = entries.iter().rev().find(|e| {
            e.name()
                .chars()
                .filter(|&c| crate::lines::is_word_char(c) || c == '-')
                .collect::<String>()
                .eq_ignore_ascii_case("doctitle")
        })?;
        if entry.is_unset() {
            return None;
        }
        let offset = usize::from(entry.syntax().text_range().start());
        let value = match self.entry_values.get(&offset) {
            Some(Some(stored)) => stored.clone(),
            _ => entry.value(),
        };
        if value.is_empty() {
            return None;
        }
        if let Some(title) = header.and_then(|h| h.title())
            && usize::from(title.syntax().text_range().start()) < offset
            && let Some(inlines) = title.inlines()
            && crate::parser::escape_specialchars(&inlines.syntax().text().to_string()) == value
        {
            return None;
        }
        let context = crate::inline::Context {
            subs: crate::inline::Subs::NORMAL,
            ..Default::default()
        };
        let parse = crate::parser::parse_inline_in(&value, context);
        let range = content_range(entry.syntax())?;
        Some(self.parsed_inlines(&parse, range))
    }

    /// The document title when a reference in it is to an attribute the lines below it set
    /// (`= {project-name} Changelog`, then `:project-name: ...`; the author line too):
    /// Asciidoctor substitutes the title once it has read the header (`Section#title`), while
    /// the parser met the title first. `None` when nothing changes.
    fn late_title(&self, header: &ast::Header, title: &ast::DocumentTitle) -> Option<Vec<Inline>> {
        let inlines = title.inlines()?;
        let text = inlines.syntax().text().to_string();
        if !text.contains('{') || title_anchor(&inlines).is_some() {
            return None;
        }
        let timeline = self.attributes?;
        let before = timeline.at(title.syntax().text_range().start().into());
        let after = timeline.at(header.syntax().text_range().end().into());
        if before.substitute(&text) == after.substitute(&text) {
            return None;
        }
        let context = crate::inline::Context {
            experimental: after.get("experimental").is_some(),
            compat: after.get("compat-mode").is_some(),
            ..Default::default()
        };
        let parse = crate::parser::parse_inline_with(&text, context, after);
        Some(self.parsed_inlines(&parse, content_range(inlines.syntax())?))
    }

    /// The inlines of `parse` (text parsed as inline markup on its own), at the `location`
    /// of the text they come from.
    fn parsed_inlines(&self, parse: &crate::Parse, location: Loc) -> Vec<Inline> {
        self.parsed_with(parse, location, true)
    }

    /// [`Self::parsed_inlines`], with the replacements applied to the text if `replace`.
    fn parsed_with(&self, parse: &crate::Parse, location: Loc, replace: bool) -> Vec<Inline> {
        let Some(root) = ast::InlineRoot::cast(parse.syntax()) else {
            return Vec::new();
        };
        let lx = Lowering {
            book: self.book,
            manpage: self.manpage,
            section_levels: Default::default(),
            reference_values: parse.reference_values.clone(),
            reference_markup: parse.reference_markup.clone(),
            entry_values: Default::default(),
            footnotes: RefCell::new(self.footnotes.take()),
            callouts: Default::default(),
            authors: Vec::new(),
            tables: None,
            verbatim_layouts: None,
            source_attributes: None,
            attributes: None,
            imagesdir: None,
            refs: self.refs.clone(),
            includes: None,
        };
        let mut values = lx.inlines_with(&root.inlines(), false, replace);
        self.footnotes.replace(lx.footnotes.take());
        relocate(&mut values, location);
        values
    }

    /// Lowers the macros other than links, cross references, anchors and passthroughs: an
    /// image, a visible index term, a footnote, a keyboard shortcut, a button, a menu.
    fn text_macro(&self, m: &ast::InlineMacro, replace: bool) -> Option<Inline> {
        let inlines = || {
            m.text()
                .map_or_else(Vec::new, |t| self.inlines_with(&t.inlines(), true, replace))
        };
        let location = content_range(m.syntax());
        let plain = |value: String| -> Vec<Inline> {
            if value.is_empty() {
                return Vec::new();
            }
            vec![Inline::Text {
                value,
                raw: false,
                location,
            }]
        };
        Some(match m.kind() {
            // `normalize_text`: the text is on one line
            INDEXTERM => {
                let (see, see_also) = related_terms(m);
                Inline::IndexTerm {
                    inlines: one_line(inlines()),
                    see,
                    see_also,
                }
            }
            BUTTON => Inline::Button {
                inlines: one_line(inlines()),
            },
            FOOTNOTE => {
                let id = self.macro_target(m);
                let footnote =
                    |id: Option<String>, reference, unresolved, inlines| Inline::Footnote {
                        id,
                        reference,
                        unresolved,
                        inlines,
                        location,
                    };
                if id.is_empty() {
                    return Some(footnote(None, false, false, one_line(inlines())));
                }
                if let Some(text) = self.footnotes.borrow().get(&id) {
                    return Some(footnote(Some(id), true, false, text.clone()));
                }
                if m.text().is_none() {
                    // a reference to a footnote that does not exist shows its id
                    let text = plain(id.clone());
                    return Some(footnote(Some(id), true, true, text));
                }
                let text = one_line(inlines());
                self.footnotes.borrow_mut().insert(id.clone(), text.clone());
                footnote(Some(id), false, false, text)
            }
            INLINE_IMAGE => {
                // the attribute list is read on one line (`parse_attributes` with
                // `unescape_input`)
                let target = self.macro_target(m);
                let content = self
                    .bracket_content(m)
                    .unwrap_or_default()
                    .replace('\n', " ");
                // in the text of another macro its bracket is escaped (`btn:[icon:x[\] Go]`)
                let content = content.strip_suffix('\\').unwrap_or(&content);
                let list = crate::attrlist::AttrList::parse(content);
                let icon = m.name().is_some_and(|n| n.text() == "icon:");
                let positional: &[&str] = if icon {
                    &["size"]
                } else {
                    &["alt", "width", "height"]
                };
                let mut attributes = BTreeMap::new();
                for (k, name) in positional.iter().enumerate() {
                    if let Some(Some(v)) = list.positional.get(k) {
                        attributes.insert((*name).to_owned(), v.clone());
                    }
                }
                for (name, value) in &list.named {
                    attributes.insert(name.clone(), value.clone());
                }
                let alt = if m.text().is_some() {
                    one_line(inlines())
                } else {
                    match list.get("alt") {
                        Some(alt) => plain(alt.to_owned()),
                        None => {
                            let alt = default_alt(&target);
                            attributes.insert("default-alt".into(), alt.clone());
                            plain(alt)
                        }
                    }
                };
                Inline::Image {
                    icon,
                    target,
                    attributes,
                    alt,
                    location,
                }
            }
            KBD => Inline::Kbd {
                keys: kbd_keys(&plain_text(&inlines())),
                location,
            },
            MENU => {
                let menu = self.macro_target(m);
                let text = m.text().map(|_| inlines());
                let items = text.as_ref().map(|t| plain_text(t));
                let mut path: Vec<String> = Vec::new();
                let mut parts: Vec<Vec<Inline>> = Vec::new();
                if !menu.is_empty() {
                    // `menu:name[path]`: the path is split on `>`, or else on `,`
                    parts.push(vec![Inline::Text {
                        value: menu.clone(),
                        raw: false,
                        location: None,
                    }]);
                    path.push(menu);
                    if let (Some(items), Some(text)) = (items, text) {
                        match ['>', ','].into_iter().find(|d| items.contains(*d)) {
                            Some(d) => {
                                path.extend(items.split(d).map(|i| i.trim().to_owned()));
                                parts.extend(split_inlines(text, d));
                            }
                            None => {
                                path.push(items.trim_end().to_owned());
                                parts.extend(split_inlines(text, '\0'));
                            }
                        }
                    }
                } else if let (Some(items), Some(text)) = (items, text) {
                    // `"Menu > Item"`
                    path.extend(items.split('>').map(|i| i.trim().to_owned()));
                    parts.extend(split_inlines(text, '>'));
                }
                Inline::Menu {
                    path,
                    items: parts,
                    location,
                }
            }
            _ => return None,
        })
    }

    /// Lowers a passthrough: its content, with the substitutions it gets.
    fn passthrough(&self, m: &ast::InlineMacro) -> Inline {
        let subs = m.pass_subs();
        let mut values = m.text().map_or_else(Vec::new, |t| {
            self.inlines_with(&t.inlines(), false, subs.replacements)
        });
        if !subs.specialchars {
            // the text is as written, character references included
            mark_raw(&mut values);
        } else if !subs.replacements {
            // no replacement restores the character references the special characters
            // substitution escaped: they show as written
            for_each_text(&mut values, &mut |value, raw| {
                if !*raw && value.contains('&') {
                    *value = value.replace('&', &subs::AMP.to_string());
                }
            });
        }
        let name = m.name().map(|n| n.text().to_owned());
        if name.as_deref() == Some("latexmath:") {
            // `$...$` around latexmath is dropped, for AsciiDoc.py
            if let [Inline::Text { value, .. }] = values.as_mut_slice()
                && value.len() >= 2
                && value.starts_with('$')
                && value.ends_with('$')
            {
                *value = value[1..value.len() - 1].to_owned();
            }
        }
        let monospace = m.is_monospace_pass();
        let location = content_range(m.syntax());
        // the attributes of `[role]+text+` go on a span around it, or on the monospace one of
        // `[role x-]+text+`
        let attrlist = m.pass_attrlist();
        let pass = Inline::Pass {
            name,
            monospace: monospace && attrlist.is_none(),
            inlines: values,
            location,
        };
        let Some(attrlist) = attrlist else {
            return pass;
        };
        Inline::Span {
            variant: if monospace {
                ast::SpanVariant::Code
            } else {
                ast::SpanVariant::Mark
            },
            constrained: true,
            attrlist: Some(attrlist),
            inlines: vec![pass],
            marks: None,
            location,
        }
    }

    /// Lowers a run of text: drops the lines that held only references that give nothing
    /// (`{set:...}`), then applies the replacements, then puts back the nodes marked in it.
    fn push_run(&self, out: &mut Vec<Inline>, run: TextRun, after: Edge) {
        let mut value = run.value;
        let before = run.before.unwrap_or(Edge::Tag);
        if value.contains(DROP) {
            // `sub_attributes`: a line left with nothing but dropped references goes away. The
            // first and last lines of the run are whole lines only at the edges of the text.
            let lines: Vec<&str> = value.split('\n').collect();
            let last = lines.len() - 1;
            let kept: Vec<&str> = lines
                .iter()
                .enumerate()
                .filter(|&(k, line)| {
                    let whole =
                        (k > 0 || before == Edge::Text) && (k < last || after == Edge::Text);
                    !(whole && !line.is_empty() && line.chars().all(|c| c == DROP))
                })
                .map(|(_, line)| *line)
                .collect();
            value = kept.join("\n").replace(DROP, "");
        }
        if value.is_empty() {
            return;
        }
        let value = if run.replace {
            subs::replacements(&value, before, after)
        } else {
            value
        };
        let location = run
            .first
            .zip(run.last)
            .map(|(f, l)| (start_of(&f), end_of(&l)));
        let mut nodes = run.nodes.into_iter();
        for (k, piece) in value.split(NODE_MARK).enumerate() {
            if k > 0
                && let Some(node) = nodes.next()
            {
                out.push(node);
            }
            if !piece.is_empty() {
                push_text(
                    out,
                    Inline::Text {
                        value: piece.to_owned(),
                        raw: false,
                        location,
                    },
                );
            }
        }
    }
}

/// Consecutive text and attribute references, lowered as one text, with the nodes that come
/// out of it (anchors, hard line breaks) marked in it.
struct TextRun {
    value: String,
    first: Option<SyntaxToken>,
    last: Option<SyntaxToken>,
    before: Option<Edge>,
    /// Whether the replacements apply.
    replace: bool,
    nodes: Vec<Inline>,
}

/// The paragraphs of a text, split at blank lines (`BlankLineRx = /\n{2,}/`).
fn split_blank_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("\n\n") {
        out.push(&rest[..i]);
        rest = rest[i..].trim_start_matches('\n');
    }
    out.push(rest);
    out
}

/// `Table#assign_column_widths`: the width of each column in percent, truncated to 4
/// decimals, the last column taking the balance.
fn assign_column_widths(
    columns: &mut [Column],
    specs: &[crate::table::ColumnSpec],
    explicit: bool,
) {
    if columns.is_empty() {
        return;
    }
    let truncate = |x: f64| (x * 10_000.0).floor() / 10_000.0;
    let round = |x: f64| (x * 10_000.0).round() / 10_000.0;
    let width_base: i64 = specs.iter().map(|s| s.width.max(0)).sum();
    let autowidth: Vec<usize> = (0..specs.len()).filter(|&k| specs[k].width < 0).collect();
    let mut widths: Vec<f64> = Vec::with_capacity(columns.len());
    if explicit && (width_base > 0 || !autowidth.is_empty()) {
        let mut base = width_base as f64;
        let mut auto_width = 0.0;
        // NOTE: over 100, Asciidoctor warns and gives the automatic columns no width
        if !autowidth.is_empty() && width_base <= 100 {
            auto_width = truncate((100.0 - width_base as f64) / autowidth.len() as f64);
            base = 100.0;
        }
        for spec in specs {
            let width = if spec.width < 0 {
                auto_width
            } else {
                spec.width as f64
            };
            widths.push(truncate(width * 100.0 / base));
        }
    } else {
        let each = truncate(100.0 / columns.len() as f64);
        widths = vec![each; columns.len()];
    }
    let total: f64 = widths.iter().sum();
    if total != 100.0 {
        let last = widths.len() - 1;
        widths[last] = round(100.0 - total + widths[last]);
    }
    for (column, width) in columns.iter_mut().zip(widths) {
        column.pcwidth = if width.fract() == 0.0 {
            format!("{}", width as i64)
        } else {
            format!("{width}")
        };
    }
}

/// Splits the text of verbatim inlines at their callouts; `found` gets their numbers.
fn split_callouts(
    values: Vec<Inline>,
    line_comment: Option<&str>,
    found: &mut Vec<String>,
) -> Vec<Inline> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        match value {
            Inline::Text {
                value,
                raw,
                location,
            } => {
                // the callouts are registered as `catalog_callouts` finds them, whatever the
                // `line-comment`
                found.extend(subs::callouts_found(&value, None).1);
                for piece in subs::callout_pieces(&value, line_comment) {
                    out.push(match piece {
                        CalloutPiece::Text(value) => Inline::Text {
                            value,
                            raw,
                            location,
                        },
                        CalloutPiece::Callout { number, guard } => Inline::Callout {
                            number,
                            guard,
                            location,
                        },
                    });
                }
            }
            Inline::Span {
                variant,
                constrained,
                attrlist,
                inlines,
                marks,
                location,
            } => out.push(Inline::Span {
                variant,
                constrained,
                attrlist,
                inlines: split_callouts(inlines, line_comment, found),
                marks,
                location,
            }),
            other => out.push(other),
        }
    }
    out
}

/// The inlines of an attribution line, split at the first `, ` of its text: who, and the cited
/// title.
fn split_attribution(mut inlines: Vec<Inline>) -> (Vec<Inline>, Option<Vec<Inline>>) {
    let found = inlines.iter().enumerate().find_map(|(k, i)| match i {
        Inline::Text { value, .. } => value.find(", ").map(|at| (k, at)),
        _ => None,
    });
    let Some((k, at)) = found else {
        return (inlines, None);
    };
    let mut rest = inlines.split_off(k + 1);
    if let Some(Inline::Text {
        value,
        raw,
        location,
    }) = inlines.last_mut()
    {
        let after = value.split_off(at)[2..].to_owned();
        let title = Inline::Text {
            value: after.clone(),
            raw: *raw,
            location: *location,
        };
        if value.is_empty() {
            inlines.pop();
        }
        if !after.is_empty() {
            rest.insert(0, title);
        }
    }
    (inlines, Some(rest))
}

/// Marks the text of `values` (and of the nodes in them) raw.
fn mark_raw(values: &mut [Inline]) {
    for_each_text(values, &mut |_, raw| *raw = true);
}

/// `values` with their newlines turned into spaces (`normalize_text`).
fn one_line(mut values: Vec<Inline>) -> Vec<Inline> {
    for_each_text(&mut values, &mut |value, _| {
        if value.contains('\n') {
            *value = value.replace('\n', " ");
        }
    });
    values
}

/// Calls `f` on the text of `values` and of the nodes in them.
fn for_each_text(values: &mut [Inline], f: &mut dyn FnMut(&mut String, &mut bool)) {
    for v in values {
        match v {
            Inline::IndexTerms { .. } => {}
            Inline::Text { value, raw, .. } => f(value, raw),
            Inline::Span { inlines, .. }
            | Inline::Ref { inlines, .. }
            | Inline::Pass { inlines, .. }
            | Inline::Footnote { inlines, .. }
            | Inline::IndexTerm { inlines, .. }
            | Inline::Button { inlines }
            | Inline::Image { alt: inlines, .. } => for_each_text(inlines, f),
            Inline::Kbd { .. }
            | Inline::Menu { .. }
            | Inline::Anchor { .. }
            | Inline::Break { .. }
            | Inline::Callout { .. } => {}
        }
    }
}

/// A concealed index term (`Substitutors#sub_macros`): `(((terms)))` with a `see` after ` >> `
/// or `see-also` terms after ` &> `, its terms separated by commas (`split_simple_csv`);
/// `indexterm:[terms]`, an attribute list when it has a `=` (its positional attributes the
/// terms, `see`, `see-also` separated by commas).
fn concealed_indexterm(m: &ast::InlineMacro) -> Inline {
    // the text may be on several lines
    let raw: String = m
        .syntax()
        .children_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|t| matches!(t.kind(), ATTRLIST | NEWLINE))
        .map(|t| t.text().to_owned())
        .collect();
    // `normalize_text`: on one line, without the blanks around it, `\]` unescaped
    let text = raw
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" ")
        .replace("\\]", "]");
    let text = text.trim();
    let csv = |s: &str| -> Vec<String> {
        let mut out = Vec::new();
        let mut accum = String::new();
        let mut quoted = false;
        for c in s.chars() {
            match c {
                ',' if !quoted => out.push(std::mem::take(&mut accum).trim().to_owned()),
                '"' if s.contains('"') => quoted = !quoted,
                _ => accum.push(c),
            }
        }
        if !s.is_empty() {
            out.push(accum.trim().to_owned());
        }
        out
    };
    let concealed_marks = m.name().is_none();
    let (mut see, mut see_also) = (None, Vec::new());
    let terms = if concealed_marks {
        let mut terms = text.to_owned();
        if let Some((t, s)) = text.split_once(" >> ") {
            terms = t.to_owned();
            see = Some(s.to_owned());
        } else if text.contains(" &> ") {
            let mut parts = text.split(" &> ");
            terms = parts.next().unwrap_or_default().to_owned();
            see_also = parts.map(str::to_owned).collect();
        }
        csv(&terms)
    } else if text.contains('=') {
        let list = crate::attrlist::AttrList::parse(text);
        let terms: Vec<String> = list
            .positional
            .iter()
            .take(3)
            .map_while(|t| t.clone())
            .collect();
        if terms.is_empty() {
            vec![text.to_owned()]
        } else {
            see = list.get("see").map(str::to_owned);
            if let Some(also) = list.get("see-also") {
                see_also = also.split(',').map(|s| s.trim_start().to_owned()).collect();
            }
            terms
        }
    } else {
        csv(text)
    };
    Inline::IndexTerms {
        terms,
        see,
        see_also,
    }
}

/// The terms a visible index term refers to: what follows it in `((term >> other))` or
/// `((term &> other &> another))`, `see` and `see-also` in `indexterm2:[term,see=other]`.
fn related_terms(m: &ast::InlineMacro) -> (Option<String>, Vec<String>) {
    let Some(text) = token_of(m.syntax(), ATTRLIST) else {
        return (None, Vec::new());
    };
    let text = text.text();
    if let Some(see) = text.strip_prefix(" >> ") {
        return (Some(see.to_owned()), Vec::new());
    }
    if let Some(also) = text.strip_prefix(" &> ") {
        return (None, also.split(" &> ").map(str::to_owned).collect());
    }
    let list = crate::attrlist::AttrList::parse(text);
    (
        list.get("see").map(str::to_owned),
        list.get("see-also").map_or_else(Vec::new, |also| {
            also.split(',').map(|s| s.trim_start().to_owned()).collect()
        }),
    )
}

/// Takes the locations out of `values` (text that isn't in the source).
fn strip_locations(values: &mut [Inline]) {
    for v in values {
        match v {
            Inline::IndexTerms { .. } => {}
            Inline::Text { location, .. }
            | Inline::Kbd { location, .. }
            | Inline::Menu { location, .. }
            | Inline::Anchor { location, .. }
            | Inline::Break { location }
            | Inline::Callout { location, .. } => *location = None,
            Inline::Span {
                inlines,
                location,
                marks,
                ..
            } => {
                *location = None;
                *marks = None;
                strip_locations(inlines);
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
                *location = None;
                strip_locations(inlines);
            }
            Inline::IndexTerm { inlines, .. } | Inline::Button { inlines } => {
                strip_locations(inlines)
            }
        }
    }
}

/// Gives every node of `values` that has a location this one.
fn relocate(values: &mut [Inline], to: Loc) {
    for v in values {
        match v {
            Inline::IndexTerms { .. } => {}
            Inline::Text { location, .. }
            | Inline::Kbd { location, .. }
            | Inline::Menu { location, .. }
            | Inline::Anchor { location, .. }
            | Inline::Break { location }
            | Inline::Callout { location, .. } => {
                if location.is_some() {
                    *location = Some(to);
                }
            }
            Inline::Span {
                inlines,
                location,
                marks,
                ..
            } => {
                if location.is_some() {
                    *location = Some(to);
                }
                if marks.is_some() {
                    *marks = Some((to, to));
                }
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
                if location.is_some() {
                    *location = Some(to);
                }
                relocate(inlines, to);
            }
            Inline::IndexTerm { inlines, .. } | Inline::Button { inlines } => relocate(inlines, to),
        }
    }
}

/// Appends an inline, merging it into the previous one when both are text of the same kind.
fn push_text(out: &mut Vec<Inline>, value: Inline) {
    if let Inline::Text {
        value: text,
        raw,
        location,
    } = &value
        && let Some(Inline::Text {
            value: prev,
            raw: prev_raw,
            location: prev_location,
        }) = out.last_mut()
        && prev_raw == raw
    {
        prev.push_str(text);
        if let (Some((start, _)), Some((_, end))) = (*prev_location, *location) {
            *prev_location = Some((start, end));
        }
        return;
    }
    out.push(value);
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

/// The id or path a cross reference refers to, as Asciidoctor computes its `refid`
/// (`sub_macros`): `path#fragment` without the AsciiDoc extension of the path, `fragment`
/// alone for `#fragment`. `macro_form` for `xref:`, which leaves the extension of a path
/// without `#` that is not `.adoc`.
///
/// NOTE: a path to the document itself (or to a file it includes) is not recognized, and
/// a natural cross reference (`<<Section Title>>`) is not resolved to the id of its section.
fn xref_refid(refid: &str, macro_form: bool) -> String {
    const EXTENSIONS: [&str; 5] = [".adoc", ".asciidoc", ".asc", ".ad", ".txt"];
    let strip_adoc = |path: &str| path.strip_suffix(".adoc").map(str::to_owned);
    match refid.find('#') {
        Some(0) => refid[1..].to_owned(),
        Some(h) => {
            let (path, fragment) = (&refid[..h], &refid[h + 1..]);
            let path = if macro_form {
                strip_adoc(path).unwrap_or_else(|| path.to_owned())
            } else if EXTENSIONS.iter().any(|e| path.ends_with(e)) {
                path[..path.rfind('.').unwrap_or(path.len())].to_owned()
            } else {
                path.to_owned()
            };
            if fragment.is_empty() {
                path
            } else {
                format!("{path}#{fragment}")
            }
        }
        None if macro_form => strip_adoc(refid).unwrap_or_else(|| refid.to_owned()),
        None => refid.to_owned(),
    }
}

/// What a cross reference refers to (`sub_macros`): `path#fragment`, `path#`, `#fragment`,
/// `fragment`, or for `xref:` a path with an extension.
fn xref_target(refid: &str, macro_form: bool) -> XrefTarget {
    const EXTENSIONS: [&str; 5] = [".adoc", ".asciidoc", ".asc", ".ad", ".txt"];
    let has_extname = |path: &str| {
        path.rsplit('/')
            .next()
            .and_then(|name| name.rfind('.'))
            .is_some_and(|dot| dot > 0)
    };
    let (mut path, mut src2src, mut fragment) = (None, false, None);
    match refid.find('#') {
        Some(h) if h == 0 || refid.as_bytes()[h - 1] != b'&' => {
            if h > 0 {
                let p = &refid[..h];
                if h + 1 < refid.len() {
                    fragment = Some(refid[h + 1..].to_owned());
                }
                if macro_form {
                    if let Some(stem) = p.strip_suffix(".adoc") {
                        path = Some(stem.to_owned());
                        src2src = true;
                    } else {
                        path = Some(p.to_owned());
                        src2src = !has_extname(p);
                    }
                } else if EXTENSIONS.iter().any(|e| p.ends_with(e)) {
                    path = Some(p[..p.rfind('.').unwrap_or(p.len())].to_owned());
                    src2src = true;
                } else {
                    path = Some(p.to_owned());
                    src2src = true;
                }
            } else {
                fragment = Some(refid[1..].to_owned());
            }
        }
        _ if macro_form => {
            if let Some(stem) = refid.strip_suffix(".adoc") {
                path = Some(stem.to_owned());
                src2src = true;
            } else if has_extname(refid) {
                path = Some(refid.to_owned());
            } else {
                fragment = Some(refid.to_owned());
            }
        }
        _ => fragment = Some(refid.to_owned()),
    }
    XrefTarget {
        path,
        src2src,
        fragment,
    }
}

/// `CGI.escapeURIComponent`: everything but `A-Za-z0-9-._~` percent-encoded.
fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The number of the first item of an ordered list, from its marker
/// (`resolve_ordered_list_start`): `4.` is 4, `c.` 3, `iv)` 4; `.` markers start at 1.
fn ordered_list_start(marker: &str) -> i64 {
    let roman = |s: &str| {
        let values: Vec<i64> = s
            .chars()
            .map(|c| match c.to_ascii_uppercase() {
                'I' => 1,
                'V' => 5,
                'X' => 10,
                _ => 0,
            })
            .collect();
        values
            .iter()
            .enumerate()
            .map(|(k, &v)| {
                if values.get(k + 1).is_some_and(|&n| n > v) {
                    -v
                } else {
                    v
                }
            })
            .sum()
    };
    let Some(body) = marker.strip_suffix(['.', ')']) else {
        return 1;
    };
    if marker.starts_with('.') {
        return 1;
    }
    let dot = marker.ends_with('.');
    if dot && !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit()) {
        return body.parse().unwrap_or(1);
    }
    let mut chars = body.chars();
    if dot && let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_lowercase() {
            return c as i64 - 96;
        }
        if c.is_ascii_uppercase() {
            return c as i64 - 64;
        }
    }
    if !dot
        && !body.is_empty()
        && body
            .chars()
            .all(|c| matches!(c, 'i' | 'v' | 'x' | 'I' | 'V' | 'X'))
    {
        return roman(body);
    }
    1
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

/// The keys of `kbd:[keys]`: split on the first `,` or `+` after the first character, a
/// trailing delimiter being part of the last key (`Ctrl++`).
fn kbd_keys(keys: &str) -> Vec<String> {
    let keys = keys.trim();
    let delim = keys
        .char_indices()
        .skip(1)
        .find(|&(_, c)| c == ',' || c == '+')
        .map(|(_, c)| c);
    match delim {
        Some(d) if keys.chars().count() > 1 => {
            if let Some(rest) = keys.strip_suffix(d) {
                let mut parts: Vec<String> = rest.split(d).map(|k| k.trim().to_owned()).collect();
                if let Some(last) = parts.last_mut() {
                    last.push(d);
                }
                parts
            } else {
                keys.split(d).map(|k| k.trim().to_owned()).collect()
            }
        }
        _ => vec![keys.to_owned()],
    }
}

/// The first token of `kind` among the children of `node`.
fn token_of(node: &SyntaxNode, kind: crate::syntax::SyntaxKind) -> Option<SyntaxToken> {
    node.children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| t.kind() == kind)
}

/// The substitutions a block's text gets (`commit_subs`): `default`, changed by its `subs`
/// attribute.
fn text_subs(meta: &ast::BlockMetadata, default: Subs) -> Subs {
    meta.attributes
        .get("subs")
        .map_or(default, |spec| Subs::resolve_block(spec, default))
}

/// A line with its tabs expanded to spaces, `tabsize` wide (`Parser.adjust_indentation!`).
fn expand_tabs(line: &str, tabsize: usize) -> String {
    if !line.contains('\t') {
        return line.to_owned();
    }
    let mut result = String::new();
    // the column, in characters, of the next character of the result
    let mut column = 0;
    for c in line.chars() {
        if c == '\t' {
            let spaces = tabsize - column % tabsize;
            result.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        } else {
            result.push(c);
            column += 1;
        }
    }
    result
}

/// `target` without what `UriSniffRx` matches at its start: its URL scheme, with its colon
/// and up to two slashes.
fn without_uri_scheme(target: &str) -> &str {
    for scheme in ["https://", "http://", "file://", "data:"] {
        if let Some(rest) = target.strip_prefix(scheme) {
            return rest;
        }
    }
    let mut chars = target.char_indices();
    if !chars.next().is_some_and(|(_, c)| c.is_alphabetic()) {
        return target;
    }
    let Some(colon) = target.find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '+' | '-')))
    else {
        return target;
    };
    if colon < 2 || target.as_bytes()[colon] != b':' {
        return target;
    }
    let rest = &target[colon + 1..];
    let slashes = rest.len() - rest.trim_start_matches('/').len();
    &rest[slashes.min(2)..]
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

/// Whether an inline holds [`DROP_LINE`].
fn holds_drop_line(value: &Inline) -> bool {
    let any = |inlines: &[Inline]| inlines.iter().any(holds_drop_line);
    let has = |s: &str| s.contains(DROP_LINE);
    match value {
        Inline::Text { value, .. } => has(value),
        Inline::IndexTerms { .. } => false,
        Inline::Span {
            inlines, attrlist, ..
        } => any(inlines) || attrlist.as_deref().is_some_and(has),
        Inline::Ref {
            target, inlines, ..
        } => has(target) || any(inlines),
        Inline::Pass { inlines, .. }
        | Inline::Footnote { inlines, .. }
        | Inline::IndexTerm { inlines, .. }
        | Inline::Button { inlines } => any(inlines),
        Inline::Image {
            target,
            alt,
            attributes,
            ..
        } => has(target) || any(alt) || attributes.values().any(|v| has(v)),
        Inline::Kbd { keys: v, .. } | Inline::Menu { path: v, .. } => v.iter().any(|s| has(s)),
        Inline::Anchor { id, reftext, .. } => has(id) || reftext.as_deref().is_some_and(has),
        Inline::Break { .. } => false,
        Inline::Callout { number, guard, .. } => has(number) || has(guard),
    }
}

/// `values` without the lines that hold [`DROP_LINE`] (a reference that drops its line,
/// `sub_attributes`), with their line breaks.
fn drop_lines(values: Vec<Inline>) -> Vec<Inline> {
    if !values.iter().any(holds_drop_line) {
        return values;
    }
    let mut lines: Vec<Vec<Inline>> = vec![Vec::new()];
    for value in values {
        let Inline::Text {
            value: text,
            raw,
            location,
        } = &value
        else {
            lines.last_mut().unwrap().push(value);
            continue;
        };
        for (k, part) in text.split('\n').enumerate() {
            if k > 0 {
                lines.push(Vec::new());
            }
            if !part.is_empty() {
                lines.last_mut().unwrap().push(Inline::Text {
                    value: part.to_owned(),
                    raw: *raw,
                    location: *location,
                });
            }
        }
    }
    let mut out: Vec<Inline> = Vec::new();
    let mut first = true;
    for line in lines.into_iter().filter(|l| !l.iter().any(holds_drop_line)) {
        if !first {
            match out.last_mut() {
                Some(Inline::Text { value, .. }) => value.push('\n'),
                _ => out.push(Inline::Text {
                    value: "\n".into(),
                    raw: false,
                    location: None,
                }),
            }
        }
        first = false;
        for value in line {
            match (out.last_mut(), &value) {
                (Some(Inline::Text { value: last, .. }), Inline::Text { value: text, .. }) => {
                    last.push_str(text)
                }
                _ => out.push(value),
            }
        }
    }
    out
}
