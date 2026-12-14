//! Lowering of the syntax tree to the AsciiDoc Abstract Semantic Graph (ASG), the JSON
//! structure the TCK checks (`asciidoc-lang/asg/schema.json`).
//!
//! Locations are `[start, end]`, both inclusive, with 1-based lines and 1-based columns
//! counted in characters.

use serde_json::{Map, Value, json};

use crate::ast::{self, AstNode, Block, Inline};
use crate::attributes::{DROP, DROP_LINE};
use crate::inline::Subs;
use crate::subs::{self, Edge};
use crate::syntax::{SyntaxElement, SyntaxKind::*, SyntaxNode, SyntaxToken};

/// Maps byte offsets of the source to lines and columns.
/// In an expanded text, the lines of an included file are numbered in that file, and their
/// locations name it: `file` lists the included files, outermost first.
pub struct LineIndex<'s> {
    src: &'s str,
    starts: Vec<usize>,
    /// For each line: its number in its file, and the files it is in.
    lines: Vec<(usize, Vec<String>)>,
}

impl<'s> LineIndex<'s> {
    pub fn new(src: &'s str) -> Self {
        Self::with_source_map(src, &crate::include::SourceMap::default())
    }

    pub fn with_source_map(src: &'s str, map: &crate::include::SourceMap) -> Self {
        let mut starts = vec![0];
        starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
        let mut lines = Vec::with_capacity(starts.len());
        let mut within: Vec<(usize, usize)> = Vec::new();
        let mut next = 0;
        let mut lineno = 0;
        for &pos in &starts {
            while let Some(&(i, saved)) = within.last() {
                if map.inclusions[i].range.end > pos {
                    break;
                }
                lineno = saved;
                within.pop();
            }
            while let Some(inc) = map.inclusions.get(next)
                && inc.range.start <= pos
            {
                if inc.range.start == pos && inc.range.end > pos {
                    within.push((next, lineno));
                    lineno = inc.lineno - 1;
                }
                next += 1;
            }
            lineno += 1;
            let files = within
                .iter()
                .filter_map(|&(i, _)| map.inclusions[i].path.clone())
                .collect();
            lines.push((lineno, files));
        }
        Self { src, starts, lines }
    }

    /// The (line, column) of the character at `offset`, both 1-based.
    pub fn line_col(&self, offset: usize) -> (usize, usize) {
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let col = self.src[self.starts[line]..offset].chars().count() + 1;
        (self.lines[line].0, col)
    }

    fn boundary(&self, offset: usize) -> Value {
        let (line, col) = self.line_col(offset);
        let index = self.starts.partition_point(|&s| s <= offset) - 1;
        let files = &self.lines[index].1;
        if files.is_empty() {
            json!({ "line": line, "col": col })
        } else {
            json!({ "line": line, "col": col, "file": files })
        }
    }

    /// The location from the character at `start` to the character that ends before `end`.
    pub fn location(&self, start: usize, end: usize) -> Value {
        let last = self.src[..end.max(start + 1).min(self.src.len())]
            .char_indices()
            .next_back()
            .map_or(start, |(i, _)| i.max(start));
        json!([self.boundary(start), self.boundary(last)])
    }
}

/// The document attributes header attribute entries set, as `Parser.store_attribute` records
/// them: names sanitized, `numbered` and `hardbreaks` under their current names, `showtitle`
/// also (un)setting `notitle`, a relative `leveloffset` resolved. Attributes derived from the
/// header lines (`doctitle`, `author`, `revnumber`, ...) are left out, as the TCK expects.
fn header_attributes(
    entries: &[ast::AttributeEntry],
    entry_values: &std::collections::HashMap<usize, Option<String>>,
) -> Value {
    let mut attributes = Map::new();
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
                Value::Null
            } else {
                json!("")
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
            attributes.insert(name, value.map_or(Value::Null, Value::String));
        }
    }
    Value::Object(attributes)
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
fn pass_title(blocks: &mut [Value], title: &Value) {
    let Some(first) = blocks.first_mut() else {
        return;
    };
    if first["name"] == "section" {
        if let Some(Value::Array(inner)) = first.get_mut("blocks") {
            pass_title(inner, title);
        }
    } else if first.get("title").is_none() {
        first["title"] = title.clone();
    }
}

/// The metadata of a table: the attributes Asciidoctor gives it (`Table#initialize`,
/// `Parser.parse_table`), then those of its attribute lines, which win.
fn table_metadata(table: &crate::table::Table, delimiter: &str, mut metadata: Value) -> Value {
    let block = metadata["attributes"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let has_option = |o: &str| {
        metadata["options"]
            .as_array()
            .is_some_and(|options| options.iter().any(|x| x == o))
    };
    let mut attributes = Map::new();
    // `width`, as a percentage from 1 to 100 (0 only when written `0` or `0%`)
    let pcwidth = match block.get("width").and_then(Value::as_str) {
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
    attributes.insert("tablepcwidth".into(), json!(pcwidth.to_string()));
    if has_option("rotate") {
        attributes.insert("orientation".into(), json!("landscape"));
    }
    attributes.insert("colcount".into(), json!(table.colcount.to_string()));
    attributes.insert("rowcount".into(), json!(table.rows.len().to_string()));
    attributes.extend(block);
    // the format the delimiter implies (`Parser.next_block`)
    if !delimiter.starts_with(['|', '!']) && !attributes.contains_key("format") {
        let format = if delimiter.starts_with(',') {
            "csv"
        } else {
            "dsv"
        };
        attributes.insert("format".into(), json!(format));
    }
    metadata["attributes"] = Value::Object(attributes);
    metadata
}

/// Lowers a parsed document to its ASG.
pub fn document(parse: &crate::Parse) -> Value {
    let doc = ast::Document::cast(parse.syntax()).expect("a DOCUMENT node");
    let lx = Lowering {
        index: LineIndex::with_source_map(&parse.source, &parse.source_map),
        book: parse.doctype == "book",
        manpage: parse.doctype == "manpage",
        section_levels: parse.section_levels.clone(),
        reference_values: parse.reference_values.clone(),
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
    };
    lx.document(&doc)
}

/// Lowers inline markup parsed on its own to its ASG (an array of inlines).
pub fn inlines(parse: &crate::Parse) -> Value {
    let lx = Lowering {
        index: LineIndex::new(&parse.source),
        book: false,
        manpage: false,
        section_levels: Default::default(),
        reference_values: parse.reference_values.clone(),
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
    };
    let root = ast::InlineRoot::cast(parse.syntax()).expect("an INLINE_ROOT node");
    Value::Array(lx.inlines(&root.inlines()))
}

/// The ids of a document (`Document#catalog[:refs]`), and the id each reference text
/// stands for (`Document#resolve_id`): the first with that text, in document order. The
/// reference text of a block is its `reftext`, or else its title; that of an inline anchor,
/// its text. Titles are compared as written, so one with markup isn't found.
#[derive(Debug, Default)]
struct Refs {
    ids: std::collections::HashSet<String>,
    by_reftext: std::collections::HashMap<String, String>,
}

impl Refs {
    fn of(root: &SyntaxNode) -> std::rc::Rc<Self> {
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
            let Some(block) = Block::cast(node) else {
                continue;
            };
            let meta = block.metadata();
            let title_inlines = match &block {
                Block::Section(s) => s.title().and_then(|t| t.inlines()),
                Block::DiscreteHeading(h) => h.inlines(),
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
        std::rc::Rc::new(refs)
    }
}

struct Lowering<'s> {
    index: LineIndex<'s>,
    /// Whether the doctype is `book` (level-0 sections are parts).
    book: bool,
    /// Whether the doctype is `manpage` (the Name section goes to the header).
    manpage: bool,
    /// The level of each section by the offset of its title line (`Parse::section_levels`).
    section_levels: std::collections::HashMap<usize, usize>,
    /// `Parse::reference_values`.
    reference_values: std::collections::HashMap<usize, String>,
    /// `Parse::entry_values`.
    entry_values: std::collections::HashMap<usize, Option<String>>,
    /// The text of each footnote with an id, for the footnotes that refer to it.
    footnotes: std::cell::RefCell<std::collections::HashMap<String, Vec<Value>>>,
    /// The callouts found in verbatim blocks, for the callout lists.
    callouts: std::cell::RefCell<Callouts>,
    /// `Parse::authors`.
    authors: Vec<crate::Author>,
    /// `Parse::tables`.
    tables: Option<&'s std::collections::HashMap<usize, crate::table::Table>>,
    /// `Parse::attributes`.
    attributes: Option<&'s crate::attributes::AttributeTimeline>,
    /// The ids of the document and their reference texts, for cross references.
    refs: std::rc::Rc<Refs>,
    /// `Parse::source_attributes`.
    source_attributes:
        Option<&'s std::collections::HashMap<usize, crate::parser::SourceAttributes>>,
    /// `Parse::verbatim_layouts`.
    verbatim_layouts: Option<&'s std::collections::HashMap<usize, crate::parser::VerbatimLayout>>,
    /// `Parse::imagesdir`.
    imagesdir: Option<&'s std::collections::HashMap<usize, String>>,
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
fn content_range(node: &SyntaxNode) -> Option<(usize, usize)> {
    let mut tokens = node
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|t| !t.kind().is_trivia() && t.kind() != NEWLINE && !t.text().is_empty());
    let first = tokens.next()?;
    let last = tokens.last().unwrap_or_else(|| first.clone());
    Some((
        first.text_range().start().into(),
        last.text_range().end().into(),
    ))
}

fn start_of(token: &SyntaxToken) -> usize {
    token.text_range().start().into()
}

fn end_of(token: &SyntaxToken) -> usize {
    token.text_range().end().into()
}

impl Lowering<'_> {
    fn location(&self, start: usize, end: usize) -> Value {
        self.index.location(start, end)
    }

    fn node_location(&self, node: &SyntaxNode) -> Option<Value> {
        content_range(node).map(|(s, e)| self.location(s, e))
    }

    fn document(&self, doc: &ast::Document) -> Value {
        let mut out = Map::new();
        out.insert("name".into(), json!("document"));
        out.insert("type".into(), json!("block"));
        let mut start = None;
        let mut end = None;
        let blocks: Vec<Block> = doc.blocks().collect();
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
        if header.is_some() || !entries.is_empty() {
            out.insert(
                "attributes".into(),
                header_attributes(&entries, &self.entry_values),
            );
        }
        let doctitle = self.doctitle(header.as_ref(), &entries);
        if header.as_ref().is_none_or(|h| h.title().is_none())
            && let Some(title) = &doctitle
        {
            // the header is only the title the `doctitle` attribute gives
            out.insert("header".into(), json!({ "title": title }));
        }
        if let Some(header) = header {
            if let Some(title) = header.title() {
                let mut h = Map::new();
                let title = match doctitle {
                    Some(doctitle) => doctitle,
                    None => title
                        .inlines()
                        .map(|i| self.title_inlines(&i, true))
                        .unwrap_or_default(),
                };
                h.insert("title".into(), Value::Array(title));
                // the authors the header attributes give (`Document#authors`)
                let authors: Vec<Value> = self
                    .authors
                    .iter()
                    .map(|a| {
                        let mut author = Map::new();
                        for (key, value) in [
                            ("fullname", &a.name),
                            ("initials", &a.initials),
                            ("firstname", &a.firstname),
                            ("middlename", &a.middlename),
                            ("lastname", &a.lastname),
                            ("address", &a.email),
                        ] {
                            if let Some(value) = value {
                                author.insert(key.into(), json!(value));
                            }
                        }
                        Value::Object(author)
                    })
                    .collect();
                if !authors.is_empty() {
                    h.insert("authors".into(), Value::Array(authors));
                }
                if let Some((s, e)) = content_range(header.syntax()) {
                    h.insert("location".into(), self.location(s, e));
                    start = Some(s);
                    end = Some(e);
                }
                out.insert("header".into(), Value::Object(h));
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
        let (lowered, range) = if self.manpage && !(set("manname") && set("manpurpose")) {
            self.manpage_blocks(&blocks)
        } else {
            self.blocks(&blocks)
        };
        if let Some((s, e)) = range {
            start = start.or(Some(s));
            end = Some(e);
        }
        out.insert("blocks".into(), Value::Array(lowered));
        if let (Some(s), Some(e)) = (start, end) {
            out.insert("location".into(), self.location(s, e));
        }
        Value::Object(out)
    }

    /// Lowers blocks; also returns the source range they cover.
    fn blocks(&self, blocks: &[Block]) -> (Vec<Value>, Option<(usize, usize)>) {
        let mut out = Vec::new();
        let mut range: Option<(usize, usize)> = None;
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
    fn manpage_blocks(&self, blocks: &[Block]) -> (Vec<Value>, Option<(usize, usize)>) {
        if let Some(Block::Section(name)) = blocks.first()
            && name.level() == 1
        {
            let children: Vec<Block> = name.blocks().collect();
            if let Some(Block::Paragraph(p)) = children.first()
                && p.metadata_is_empty()
                && is_name_purpose(&p.syntax().text().to_string())
            {
                let rest: Vec<Block> = children[1..]
                    .iter()
                    .cloned()
                    .chain(blocks[1..].iter().cloned())
                    .collect();
                return self.blocks(&rest);
            }
        }
        self.blocks(blocks)
    }

    /// The blocks of a part (a level-0 section of a book), as `Parser.next_section` arranges
    /// them: unless the first block is an open block or styled `partintro`, the blocks before
    /// the first chapter go in a `partintro` open block, which has no source of its own.
    fn part_blocks(&self, children: &[Block]) -> Vec<Value> {
        let lowered: Vec<(&Block, Value, (usize, usize))> = children
            .iter()
            .filter_map(|b| self.block(b).map(|(v, r)| (b, v, r)))
            .collect();
        let intro_len = lowered
            .iter()
            .take_while(|(b, ..)| !matches!(b, Block::Section(_)))
            .count();
        let is_intro = |b: &Block| {
            let style = b.metadata_with(&|t| self.token_text(t)).shorthand.style;
            style.as_deref() == Some("partintro")
                || matches!(b, Block::Delimited(d) if d.delimiter_kind().is_some_and(|k| {
                    k.block_context(style.as_deref()) == "open"
                        && matches!(style.as_deref(), None | Some("open"))
                }))
        };
        if intro_len == 0 || is_intro(lowered[0].0) {
            return lowered.into_iter().map(|(_, v, _)| v).collect();
        }
        let mut lowered = lowered.into_iter();
        let intro: Vec<_> = lowered.by_ref().take(intro_len).collect();
        let (start, end) = (intro[0].2.0, intro[intro.len() - 1].2.1);
        let wrapper = json!({
            "name": "open", "type": "block", "form": "paragraph",
            "blocks": intro.into_iter().map(|(_, v, _)| v).collect::<Vec<_>>(),
            "location": self.location(start, end),
        });
        std::iter::once(wrapper)
            .chain(lowered.map(|(_, v, _)| v))
            .collect()
    }

    /// The source range of a block without its metadata lines.
    fn own_range(&self, block: &Block) -> Option<(usize, usize)> {
        let first = block.first_own_element()?;
        let start = match &first {
            SyntaxElement::Node(n) => content_range(n)?.0,
            SyntaxElement::Token(t) => start_of(t),
        };
        let (_, end) = content_range(block.syntax())?;
        Some((start, end))
    }

    fn block(&self, block: &Block) -> Option<(Value, (usize, usize))> {
        let meta = block.metadata_with(&|t| self.token_text(t));
        let style = meta.shorthand.style.clone();
        let range = self.own_range(block)?;
        let mut out = Map::new();
        let set = |out: &mut Map<String, Value>, k: &str, v: Value| {
            out.insert(k.to_owned(), v);
        };
        match block {
            Block::Section(s) => {
                set(&mut out, "name", json!("section"));
                set(&mut out, "type", json!("block"));
                let title = s
                    .title()
                    .and_then(|t| t.inlines())
                    .map(|i| self.title_inlines(&i, meta.shorthand.id.is_none()))
                    .unwrap_or_default();
                set(&mut out, "title", Value::Array(title));
                // The parser applied `leveloffset`, which the tree doesn't record.
                let written = s
                    .title()
                    .and_then(|t| {
                        let offset = usize::from(t.syntax().text_range().start());
                        self.section_levels.get(&offset).copied()
                    })
                    .unwrap_or_else(|| s.level());
                let level = crate::lines::effective_section_level(written, style.as_deref());
                set(&mut out, "level", json!(level));
                let children: Vec<Block> = s.blocks().collect();
                let mut blocks = if self.book && level == 0 {
                    self.part_blocks(&children)
                } else {
                    self.blocks(&children).0
                };
                // A block title doesn't apply to a section: Asciidoctor keeps it for the first
                // block in the section (`Parser.next_section`).
                if let Some(title) = &meta.title {
                    pass_title(&mut blocks, &Value::Array(self.inlines(&title.inlines())));
                }
                set(&mut out, "blocks", Value::Array(blocks));
            }
            Block::DiscreteHeading(h) => {
                set(&mut out, "name", json!("heading"));
                set(&mut out, "type", json!("block"));
                let title = h
                    .inlines()
                    .map(|i| self.title_inlines(&i, meta.shorthand.id.is_none()))
                    .unwrap_or_default();
                set(&mut out, "title", Value::Array(title));
                set(&mut out, "level", json!(h.level()));
            }
            Block::Paragraph(p) => {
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
                set(&mut out, "type", json!("block"));
                if let Some(variant) = admonition {
                    set(&mut out, "name", json!("admonition"));
                    set(&mut out, "form", json!("paragraph"));
                    set(&mut out, "variant", json!(variant.to_lowercase()));
                    let para = json!({
                        "name": "paragraph", "type": "block", "inlines": inlines,
                        "location": self.location(range.0, range.1),
                    });
                    set(&mut out, "blocks", json!([para]));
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
                    set(&mut out, "name", json!(name));
                    set(&mut out, "form", json!("paragraph"));
                    let para = json!({
                        "name": "paragraph", "type": "block", "inlines": inlines,
                        "location": self.location(range.0, range.1),
                    });
                    set(&mut out, "blocks", json!([para]));
                } else {
                    let name = match style.as_deref() {
                        Some("source" | "listing") => "listing",
                        // stem, latexmath and asciimath aren't paragraph styles
                        Some(s @ ("literal" | "pass" | "verse")) => s,
                        _ => "paragraph",
                    };
                    set(&mut out, "name", json!(name));
                    if name != "paragraph" {
                        set(&mut out, "form", json!("paragraph"));
                    }
                    set(&mut out, "inlines", Value::Array(inlines));
                }
            }
            Block::MarkdownQuote(q) => {
                set(&mut out, "name", json!("quote"));
                set(&mut out, "type", json!("block"));
                set(&mut out, "form", json!("paragraph"));
                let children: Vec<Block> = q.blocks().collect();
                set(&mut out, "blocks", Value::Array(self.blocks(&children).0));
            }
            Block::QuotedParagraph(q) => {
                set(&mut out, "name", json!("quote"));
                set(&mut out, "type", json!("block"));
                set(&mut out, "form", json!("paragraph"));
                let mut para = json!({ "name": "paragraph", "type": "block", "inlines": [] });
                if let Some(inlines) = q.inlines() {
                    para["inlines"] = Value::Array(self.inlines(&inlines.inlines()));
                    if let Some((s, e)) = content_range(inlines.syntax()) {
                        para["location"] = self.location(s, e);
                    }
                }
                set(&mut out, "blocks", json!([para]));
            }
            Block::LiteralParagraph(p) => {
                set(&mut out, "name", json!("literal"));
                set(&mut out, "type", json!("block"));
                set(&mut out, "form", json!("indented"));
                let inlines = p
                    .content()
                    .map(|v| self.verbatim(&v, true, text_subs(&meta, Subs::VERBATIM)))
                    .unwrap_or_default();
                set(&mut out, "inlines", Value::Array(inlines));
            }
            Block::Delimited(d) => {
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
                set(&mut out, "name", json!(name));
                set(&mut out, "type", json!("block"));
                set(&mut out, "form", json!("delimited"));
                set(&mut out, "delimiter", json!(delimiter));
                if let Some(variant) = admonition {
                    set(&mut out, "variant", json!(variant.to_lowercase()));
                }
                match d.verbatim() {
                    _ if name == "table" => {}
                    Some(v) => {
                        let subs = text_subs(&meta, Subs::for_context(context));
                        set(
                            &mut out,
                            "inlines",
                            Value::Array(self.verbatim(&v, false, subs)),
                        )
                    }
                    None if kind.is_verbatim()
                        || matches!(name, "listing" | "literal" | "pass" | "stem" | "verse") =>
                    {
                        set(&mut out, "inlines", json!([]))
                    }
                    None => {
                        let children: Vec<Block> = d.blocks().collect();
                        set(&mut out, "blocks", Value::Array(self.blocks(&children).0));
                    }
                }
            }
            Block::List(l) => {
                let variant = l.variant()?;
                let items: Vec<Value> = l
                    .items()
                    .enumerate()
                    .map(|(k, item)| self.list_item(&item, variant, k + 1))
                    .collect();
                if variant == ast::ListVariant::Callout {
                    self.callouts.borrow_mut().next_list();
                }
                let marker = items
                    .first()
                    .and_then(|i| i.get("marker"))
                    .cloned()
                    .unwrap_or(Value::Null);
                if variant == ast::ListVariant::Description {
                    set(&mut out, "name", json!("dlist"));
                    set(&mut out, "type", json!("block"));
                } else {
                    set(&mut out, "name", json!("list"));
                    set(&mut out, "type", json!("block"));
                    let variant = match variant {
                        ast::ListVariant::Unordered => "unordered",
                        ast::ListVariant::Ordered => "ordered",
                        _ => "callout",
                    };
                    set(&mut out, "variant", json!(variant));
                }
                set(&mut out, "marker", marker);
                set(&mut out, "items", Value::Array(items));
            }
            Block::ThematicBreak(_) | Block::PageBreak(_) => {
                set(&mut out, "name", json!("break"));
                set(&mut out, "type", json!("block"));
                let variant = if matches!(block, Block::PageBreak(_)) {
                    "page"
                } else {
                    "thematic"
                };
                set(&mut out, "variant", json!(variant));
            }
            Block::BlockMacro(m) => {
                set(&mut out, "name", json!(m.name()));
                set(&mut out, "type", json!("block"));
                set(&mut out, "form", json!("macro"));
                if let Some(target) = m.target_with(&|t| self.token_text(t)) {
                    set(&mut out, "target", json!(target));
                }
            }
        }
        // an empty id is none; a section or heading without one takes that of an inline
        // anchor ending its title
        let title_anchor = match block {
            Block::Section(s) => s.title().and_then(|t| t.inlines()),
            Block::DiscreteHeading(h) => h.inlines(),
            _ => None,
        }
        .and_then(|i| title_anchor(&i));
        if let Some(id) = meta
            .shorthand
            .id
            .clone()
            .filter(|id| !id.is_empty())
            .or_else(|| title_anchor.map(|(id, _)| id))
        {
            out.insert("id".into(), json!(id));
        }
        if let Some(title) = &meta.title
            && !matches!(block, Block::Section(_) | Block::DiscreteHeading(_))
        {
            out.insert("title".into(), Value::Array(self.inlines(&title.inlines())));
        }
        let (positional_names, macro_attrs): (&[&str], _) = match block {
            Block::BlockMacro(m) => {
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
            _ if matches!(style.as_deref(), Some("quote" | "verse")) => {
                (&["attribution", "citetitle"], None)
            }
            _ => (&[], None),
        };
        let mut metadata = self.metadata(&meta, positional_names, macro_attrs);
        let first_line = match block {
            Block::Delimited(d) => d.delimiter().map(|t| t.text_range().start()),
            Block::Paragraph(p) => p.verbatim().map(|v| v.syntax().text_range().start()),
            _ => None,
        };
        if let Some(source) =
            first_line.and_then(|offset| self.source_attributes?.get(&usize::from(offset)))
        {
            let metadata = metadata
                .get_or_insert_with(|| json!({ "attributes": {}, "options": [], "roles": [] }));
            if let Some(indent) = &source.indent
                && let Some(attributes) = metadata["attributes"].as_object_mut()
            {
                attributes.insert("indent".into(), json!(indent));
            }
            if source.linenums
                && let Some(options) = metadata["options"].as_array_mut()
            {
                options.push(json!("linenums"));
            }
        }
        if let Block::BlockMacro(m) = block
            && m.name() == "image"
            && let Some(name) = token_of(m.syntax(), MACRO_NAME)
            && let Some(dir) = self
                .imagesdir
                .and_then(|d| d.get(&usize::from(name.text_range().start())))
        {
            // the `imagesdir` where it is, unless it has its own (`next_block`)
            let metadata = metadata
                .get_or_insert_with(|| json!({ "attributes": {}, "options": [], "roles": [] }));
            if let Some(attributes) = metadata["attributes"].as_object_mut() {
                attributes.entry("imagesdir").or_insert_with(|| json!(dir));
            }
        }
        if let Block::BlockMacro(m) = block
            && m.name() == "image"
            && let Some(attributes) = metadata
                .as_mut()
                .and_then(|m| m["attributes"].as_object_mut())
            && !attributes.contains_key("alt")
        {
            // the style of the attribute line, or the file name (`next_block`)
            match &meta.shorthand.style {
                Some(style) => {
                    attributes.insert("alt".into(), json!(style));
                }
                None => {
                    let target = m.target_with(&|t| self.token_text(t));
                    let alt = default_alt(&target.unwrap_or_default());
                    attributes.insert("alt".into(), json!(alt));
                    attributes.insert("default-alt".into(), json!(alt));
                }
            }
        }
        if let Block::Delimited(d) = block
            && let Some(delimiter) = d.delimiter()
            && let Some(table) = self
                .tables
                .and_then(|t| t.get(&usize::from(delimiter.text_range().start())))
        {
            metadata = Some(table_metadata(
                table,
                delimiter.text(),
                metadata.unwrap_or_else(|| json!({ "attributes": {}, "options": [], "roles": [] })),
            ));
        }
        let collapsible = metadata.as_ref().is_some_and(|m| {
            m["options"]
                .as_array()
                .is_some_and(|o| o.iter().any(|x| x == "collapsible"))
        });
        if let Some(attributes) = metadata
            .as_mut()
            .and_then(|m| m["attributes"].as_object_mut())
        {
            // `caption`, as `Parser.next_block` leaves it: an admonition takes it as its label;
            // a titled table or image takes it as its caption, after the block got its
            // attributes (the others get theirs first, so keep it); a collapsible example
            // has none
            let name = out.get("name").and_then(Value::as_str).unwrap_or_default();
            let titled = meta.title.is_some();
            let is_image = matches!(block, Block::BlockMacro(m) if m.name() == "image");
            if name == "admonition" || (titled && (name == "table" || is_image)) {
                attributes.remove("caption");
            }
            if name == "example" && collapsible {
                attributes.insert("caption".into(), json!(""));
            }
        }
        if metadata.as_ref().is_some_and(|m| {
            ["attributes", "options", "roles"].iter().all(|k| {
                m[*k].as_object().is_some_and(Map::is_empty)
                    || m[*k].as_array().is_some_and(Vec::is_empty)
            })
        }) {
            metadata = None;
        }
        if let Block::List(l) = block
            && l.variant() == Some(ast::ListVariant::Ordered)
            && let Some(marker) = l.items().next().and_then(|i| i.marker())
            && let start = ordered_list_start(marker.text())
            && start != 1
        {
            // `start`, from the marker of the first item (`resolve_ordered_list_start`),
            // unless an attribute line sets it
            let metadata = metadata
                .get_or_insert_with(|| json!({ "attributes": {}, "options": [], "roles": [] }));
            if let Some(attributes) = metadata["attributes"].as_object_mut()
                && !attributes.contains_key("start")
            {
                attributes.insert("start".into(), json!(start.to_string()));
            }
        }
        if let Block::List(l) = block
            && l.items().any(|item| item.checkbox().is_some())
        {
            // `checklist-option`, set by the items before the block attributes are merged in
            let metadata = metadata
                .get_or_insert_with(|| json!({ "attributes": {}, "options": [], "roles": [] }));
            if let Some(options) = metadata["options"].as_array_mut()
                && !options.contains(&json!("checklist"))
            {
                options.insert(0, json!("checklist"));
            }
        }
        let attribution = match block {
            Block::MarkdownQuote(q) => q.attribution(),
            Block::QuotedParagraph(q) => q.attribution(),
            _ => None,
        };
        if let Some(attribution) = attribution {
            let metadata = metadata
                .get_or_insert_with(|| json!({ "attributes": {}, "options": [], "roles": [] }));
            let (who, title) = attribution.parts();
            metadata["attributes"]["attribution"] = json!(who);
            if let Some(title) = title {
                metadata["attributes"]["citetitle"] = json!(title);
            }
        }
        if let Some(metadata) = metadata {
            out.insert("metadata".into(), metadata);
        }
        out.insert("location".into(), self.location(range.0, range.1));
        Some((Value::Object(out), range))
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
    ) -> Option<Value> {
        const INTERNAL: [&str; 9] = [
            "style", "id", "role", "title", "reftext", "options", "opts", "subs", "name",
        ];
        let mut attributes = Map::new();
        let named_from = |attributes: &mut Map<String, Value>,
                          list: &crate::attrlist::AttrList,
                          first: usize,
                          positional_names: &[&str]| {
            for (n, value) in list.positional.iter().enumerate() {
                let Some(value) = value else { continue };
                if n == 0 && first == 1 {
                    // the style slot: the style alone, if any
                    if let Some(style) = &meta.shorthand.style {
                        attributes.insert("$1".into(), json!(style));
                    }
                    continue;
                }
                attributes.insert(format!("${}", n + 1), json!(value));
                if let Some(name) = n.checked_sub(first).and_then(|i| positional_names.get(i)) {
                    attributes.insert((*name).to_owned(), json!(value));
                }
            }
            for (name, value) in &list.named {
                if !INTERNAL.contains(&name.as_str()) {
                    attributes.insert(name.clone(), json!(value));
                }
            }
        };
        match &macro_attrs {
            Some((list, target)) => {
                // the attributes of the attribute lines, then those of the macro
                named_from(&mut attributes, &meta.attributes, 1, &[]);
                named_from(&mut attributes, list, 0, positional_names);
                if let Some(target) = target {
                    attributes.insert("target".into(), json!(target));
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
        if attributes.is_empty() && roles.is_empty() && options.is_empty() {
            return None;
        }
        Some(json!({ "attributes": attributes, "options": options, "roles": roles }))
    }

    /// Lowers the `ordinal`-th item of a list.
    fn list_item(&self, item: &ast::ListItem, variant: ast::ListVariant, ordinal: usize) -> Value {
        let mut out = Map::new();
        let marker = item
            .marker()
            .map(|m| m.text().to_owned())
            .unwrap_or_default();
        if variant == ast::ListVariant::Description {
            out.insert("name".into(), json!("dlistItem"));
            out.insert("type".into(), json!("block"));
            out.insert("marker".into(), json!(marker));
            let terms: Vec<Value> = item
                .terms()
                .map(|t| {
                    Value::Array(
                        t.inlines()
                            .map(|i| self.inlines(&i.inlines()))
                            .unwrap_or_default(),
                    )
                })
                .collect();
            out.insert("terms".into(), Value::Array(terms));
            if let Some(principal) = item.principal() {
                out.insert(
                    "principal".into(),
                    Value::Array(self.inlines(&principal.inlines())),
                );
            }
        } else {
            out.insert("name".into(), json!("listItem"));
            out.insert("type".into(), json!("block"));
            // Asciidoctor reports the sibling trait of the marker (`1.` for any arabic number,
            // `<1>` for any callout), not the marker as written.
            out.insert("marker".into(), json!(crate::lines::marker_trait(&marker)));
            let principal = item
                .principal()
                .map(|p| self.inlines(&p.inlines()))
                .unwrap_or_default();
            out.insert("principal".into(), Value::Array(principal));
        }
        let children: Vec<Block> = item.blocks().collect();
        let (blocks, _) = self.blocks(&children);
        if !blocks.is_empty() {
            out.insert("blocks".into(), Value::Array(blocks));
        }
        // the attributes Asciidoctor gives an item: the ids of its callouts, its checkbox
        let mut attributes = Map::new();
        if variant == ast::ListVariant::Callout {
            let ids = self.callouts.borrow().ids(ordinal);
            if !ids.is_empty() {
                attributes.insert("coids".into(), json!(ids));
            }
        }
        if let Some(checkbox) = item.checkbox() {
            attributes.insert("checkbox".into(), json!(""));
            if checkbox.text() != "[ ]" {
                attributes.insert("checked".into(), json!(""));
            }
        }
        if !attributes.is_empty() {
            out.insert(
                "metadata".into(),
                json!({ "attributes": attributes, "options": [], "roles": [] }),
            );
        }
        if let Some((start, end)) = content_range(item.syntax()) {
            out.insert("location".into(), self.location(start, end));
        }
        Value::Object(out)
    }

    /// The text of verbatim content: its lines without leading and trailing blank lines
    /// (and, for an indented literal paragraph, without their common indentation), with
    /// the callouts substituted if `callouts` (listing and literal blocks).
    fn verbatim(&self, content: &ast::VerbatimContent, outdent: bool, subs: Subs) -> Vec<Value> {
        let callouts = subs.callouts;
        let layout = self
            .verbatim_layouts
            .and_then(|l| l.get(&usize::from(content.syntax().text_range().start())));
        let line_comment = layout.and_then(|l| l.line_comment.as_deref());
        if let Some(inlines) = content.inlines() {
            let mut values = self.subbed_inlines(&inlines.inlines(), subs);
            if callouts {
                // NOTE: the callouts are looked for in each piece of text, not in the lines
                fn walk(v: &mut Value, found: &mut Vec<String>, line_comment: Option<&str>) {
                    match v {
                        Value::Object(o) if o.get("name") == Some(&json!("text")) => {
                            if let Some(Value::String(s)) = o.get_mut("value") {
                                // the callouts are registered as `catalog_callouts` finds
                                // them, whatever the `line-comment`
                                found.extend(subs::callouts_found(s, None).1);
                                *s = subs::callouts_found(s, line_comment).0;
                            }
                        }
                        Value::Object(o) => {
                            o.values_mut().for_each(|v| walk(v, found, line_comment))
                        }
                        Value::Array(a) => a.iter_mut().for_each(|v| walk(v, found, line_comment)),
                        _ => {}
                    }
                }
                let mut found = Vec::new();
                values
                    .iter_mut()
                    .for_each(|v| walk(v, &mut found, line_comment));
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
        let value = if callouts {
            let found = subs::callouts_found(&value, None).1;
            let value = subs::callouts_found(&value, line_comment).0;
            let mut registry = self.callouts.borrow_mut();
            for number in found {
                registry.register(&number);
            }
            value
        } else {
            value
        };
        vec![json!({
            "name": "text", "type": "string", "value": value,
            "location": self.location(start_of(&first_token) + removed, end_of(&last_token)),
        })]
    }

    /// Lowers the inlines of a block's text, which got `subs`: the replacements only if they
    /// are in, and without the special characters, character references as HTML shows them.
    fn subbed_inlines(&self, inlines: &[Inline], subs: Subs) -> Vec<Value> {
        let mut values = self.inlines_with(inlines, false, subs.replacements);
        if !subs.specialchars {
            values.iter_mut().for_each(decode_references);
        }
        values
    }

    /// Lowers the inlines of a text (a paragraph, a title, ...).
    fn inlines(&self, inlines: &[Inline]) -> Vec<Value> {
        self.inlines_in(inlines, false)
    }

    /// Lowers inlines; `nested` when they are the content of a span, which Asciidoctor
    /// renders between HTML tags.
    fn inlines_in(&self, inlines: &[Inline], nested: bool) -> Vec<Value> {
        self.inlines_with(inlines, nested, true)
    }

    /// [`Self::inlines_in`], with the replacements applied to the text if `replace` (they
    /// are not in a passthrough without them).
    fn inlines_with(&self, inlines: &[Inline], nested: bool, replace: bool) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();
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
            let piece = match inline {
                Inline::Text { value, first, last } => {
                    Some((value.clone(), first.clone(), last.clone()))
                }
                Inline::Reference(token) => {
                    let value = self
                        .reference_values
                        .get(&start_of(token))
                        .cloned()
                        .unwrap_or_else(|| token.text().to_owned());
                    if replace && let Some(values) = self.value_macros(token, &value) {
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
                // An anchor or a concealed index term has no ASG node: it is the text HTML
                // shows, nothing, or for a bibliography anchor its reference text (or id) in
                // brackets.
                Inline::Macro(m) if m.is_anchor() || m.is_concealed_indexterm() => {
                    let value = if m.is_bibliography_anchor() {
                        let (id, reftext) = m.anchor();
                        format!("[{}]", reftext.unwrap_or(id))
                    } else {
                        String::new()
                    };
                    let node = m.syntax();
                    match (node.first_token(), node.last_token()) {
                        (Some(first), Some(last)) => Some((value, first, last)),
                        _ => None,
                    }
                }
                // A hard line break shows as a line break, which follows it in the text: the
                // ASG text has the line break alone, as the reference adapters give it.
                Inline::Break(token) => Some((String::new(), token.clone(), token.clone())),
                Inline::Span(_) | Inline::Macro(_) => None,
            };
            if let Some((value, first, last)) = piece {
                if value.is_empty() {
                    // an anchor: the text around it is one text
                    continue;
                }
                match &mut run {
                    Some(r) => {
                        r.value.push_str(&value);
                        r.last = last;
                    }
                    None => {
                        run = Some(TextRun {
                            value,
                            first,
                            last,
                            before: edge(i == 0),
                            replace,
                        })
                    }
                }
                continue;
            }
            if let Some(r) = run.take() {
                self.push_run(&mut out, r, Edge::Tag);
            }
            match inline {
                Inline::Text { .. } | Inline::Reference(_) | Inline::Break(_) => unreachable!(),
                Inline::Macro(m) if m.is_pass() => {
                    for value in self.passthrough(m) {
                        push_text(&mut out, value);
                    }
                }
                Inline::Macro(m) if matches!(m.kind(), LINK | XREF) => {
                    out.push(self.inline_macro(m, replace));
                }
                Inline::Macro(m) => {
                    for value in self.text_macro(m, replace) {
                        push_text(&mut out, value);
                    }
                }
                // Superscript, subscript and curved quotes have no ASG node: their text is
                // kept, with the quotation marks of curved quotes.
                Inline::Span(span)
                    if matches!(
                        span.variant(),
                        ast::SpanVariant::Superscript
                            | ast::SpanVariant::Subscript
                            | ast::SpanVariant::DoubleQuoted
                            | ast::SpanVariant::SingleQuoted
                    ) =>
                {
                    let (open, close) = match span.variant() {
                        ast::SpanVariant::DoubleQuoted => ("\u{201c}", "\u{201d}"),
                        ast::SpanVariant::SingleQuoted => ("\u{2018}", "\u{2019}"),
                        _ => ("", ""),
                    };
                    let marks: Vec<SyntaxToken> = span
                        .syntax()
                        .children_with_tokens()
                        .filter_map(SyntaxElement::into_token)
                        .filter(|t| t.kind().is_span_mark())
                        .collect();
                    let quote = |value: &str, mark: Option<&SyntaxToken>| {
                        mark.filter(|_| !value.is_empty()).map(|m| {
                            json!({
                                "name": "text", "type": "string", "value": value,
                                "location": self.location(start_of(m), end_of(m)),
                            })
                        })
                    };
                    if let Some(v) = quote(open, marks.first()) {
                        push_text(&mut out, v);
                    }
                    for value in self.inlines_with(&span.inlines(), true, replace) {
                        push_text(&mut out, value);
                    }
                    if let Some(v) = quote(close, marks.last()) {
                        push_text(&mut out, v);
                    }
                }
                // `[attrs]#text#` is not a mark but a custom span, which the ASG has no node
                // for; Asciidoctor's ASG keeps its text only.
                Inline::Span(span)
                    if span.variant() == ast::SpanVariant::Mark && span.attrlist().is_some() =>
                {
                    for value in self.inlines_with(&span.inlines(), true, replace) {
                        push_text(&mut out, value);
                    }
                }
                Inline::Span(span) => {
                    let mut node = Map::new();
                    node.insert("name".into(), json!("span"));
                    node.insert("type".into(), json!("inline"));
                    node.insert("variant".into(), json!(span.variant().as_str()));
                    node.insert(
                        "form".into(),
                        json!(if span.is_constrained() {
                            "constrained"
                        } else {
                            "unconstrained"
                        }),
                    );
                    node.insert(
                        "inlines".into(),
                        Value::Array(self.inlines_with(&span.inlines(), true, replace)),
                    );
                    if let Some(loc) = self.node_location(span.syntax()) {
                        node.insert("location".into(), loc);
                    }
                    out.push(Value::Object(node));
                }
            }
        }
        if let Some(r) = run.take() {
            self.push_run(&mut out, r, edge(true));
        }
        if nested { out } else { drop_lines(out) }
    }

    /// Lowers a link or cross reference to a `ref`, with the target Asciidoctor gives it.
    /// The text of a token, with its attribute references substituted if the parser recorded
    /// that (`Parse::reference_values`).
    fn token_text(&self, token: &SyntaxToken) -> String {
        self.reference_values
            .get(&start_of(token))
            .cloned()
            .unwrap_or_else(|| token.text().to_owned())
    }

    /// The target of a macro, attribute references resolved, as the macro sees it.
    fn macro_target(&self, m: &ast::InlineMacro) -> String {
        let raw: String = m
            .target()
            .iter()
            .map(|t| match t.kind() {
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
        subs::replacements(&raw, Edge::Tag, Edge::Tag)
    }

    fn inline_macro(&self, m: &ast::InlineMacro, replace: bool) -> Value {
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
        let (variant, target, inlines) = if m.is_xref() {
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
            }
            ("xref", target, text.unwrap_or_default())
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
                match (tokens.first(), tokens.last()) {
                    (Some(first), Some(last)) => vec![json!({
                        "name": "text", "type": "string", "value": value,
                        "location": self.location(start_of(first), end_of(last)),
                    })],
                    _ => vec![json!({"name": "text", "type": "string", "value": value})],
                }
            });
            ("link", target, inlines)
        };
        let mut node = Map::new();
        node.insert("name".into(), json!("ref"));
        node.insert("type".into(), json!("inline"));
        node.insert("variant".into(), json!(variant));
        node.insert("target".into(), json!(target));
        node.insert("inlines".into(), Value::Array(inlines));
        if let Some(loc) = self.node_location(m.syntax()) {
            node.insert("location".into(), loc);
        }
        Value::Object(node)
    }

    /// The value of an attribute reference lowered on its own, if it holds macros. Asciidoctor
    /// substitutes references before it looks for macros, so a value can be a link or a
    /// footnote (`:fn-x: footnote:[text]`). The tree has the reference only; its value gets
    /// the substitutions that come after the references, and the nodes found in it the
    /// location of the reference.
    ///
    /// NOTE: a macro that is partly in a value and partly in the text around it isn't found.
    fn value_macros(&self, token: &SyntaxToken, value: &str) -> Option<Vec<Value>> {
        if !value.contains(['[', ':', '@', '<', '(']) {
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
        if !has_macro {
            return None;
        }
        let location = self.location(start_of(token), end_of(token));
        Some(self.parsed_inlines(&parse, &location))
    }

    /// The inlines of a section title or document title; with `anchored` (the block has no
    /// id of its own), without the inline anchor ending it, which gives the id, and the space
    /// before it (`Parser.parse_section_title`).
    fn title_inlines(&self, inlines: &ast::Inlines, anchored: bool) -> Vec<Value> {
        let mut values = self.inlines(&inlines.inlines());
        if anchored && title_anchor(inlines).is_some() {
            // the anchor has no node; the text before it ends with the space
            if let Some(last) = values.last_mut()
                && last["name"] == "text"
                && let Some(text) = last["value"].as_str()
            {
                let text = text.strip_suffix(' ').unwrap_or(text).to_owned();
                if text.is_empty() {
                    values.pop();
                } else {
                    last["value"] = json!(text);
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
    ) -> Option<Vec<Value>> {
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
        let (s, e) = content_range(entry.syntax())?;
        Some(self.parsed_inlines(&parse, &self.location(s, e)))
    }

    /// The inlines of `parse` (text parsed as inline markup on its own), with the `location`
    /// of the text they come from.
    fn parsed_inlines(&self, parse: &crate::Parse, location: &Value) -> Vec<Value> {
        let Some(root) = ast::InlineRoot::cast(parse.syntax()) else {
            return Vec::new();
        };
        let lx = Lowering {
            index: LineIndex::new(&parse.source),
            book: self.book,
            manpage: self.manpage,
            section_levels: Default::default(),
            reference_values: parse.reference_values.clone(),
            entry_values: Default::default(),
            footnotes: std::cell::RefCell::new(self.footnotes.take()),
            callouts: Default::default(),
            authors: Vec::new(),
            tables: None,
            verbatim_layouts: None,
            source_attributes: None,
            attributes: None,
            imagesdir: None,
            refs: self.refs.clone(),
        };
        let mut values = lx.inlines(&root.inlines());
        self.footnotes.replace(lx.footnotes.take());
        fn relocate(v: &mut Value, location: &Value) {
            match v {
                Value::Object(o) => {
                    if o.contains_key("location") {
                        o.insert("location".into(), location.clone());
                    }
                    o.values_mut().for_each(|x| relocate(x, location));
                }
                Value::Array(a) => a.iter_mut().for_each(|x| relocate(x, location)),
                _ => {}
            }
        }
        values.iter_mut().for_each(|v| relocate(v, location));
        values
    }

    /// Lowers the macros the ASG has no node for to the text HTML shows: the alt text of an
    /// image, the term of a visible index term, the text of a footnote, the keys of a
    /// keyboard shortcut, the label of a button, the path of a menu.
    fn text_macro(&self, m: &ast::InlineMacro, replace: bool) -> Vec<Value> {
        let inlines = || {
            m.text()
                .map_or_else(Vec::new, |t| self.inlines_with(&t.inlines(), true, replace))
        };
        let plain = |value: String| -> Vec<Value> {
            if value.is_empty() {
                return Vec::new();
            }
            let mut node = Map::new();
            node.insert("name".into(), json!("text"));
            node.insert("type".into(), json!("string"));
            node.insert("value".into(), json!(value));
            if let Some(loc) = self.node_location(m.syntax()) {
                node.insert("location".into(), loc);
            }
            vec![Value::Object(node)]
        };
        match m.kind() {
            // `normalize_text`: the text is on one line
            INDEXTERM | BUTTON => one_line(inlines()),
            FOOTNOTE => {
                let id = self.macro_target(m);
                if id.is_empty() {
                    return one_line(inlines());
                }
                if let Some(text) = self.footnotes.borrow().get(&id) {
                    return text.clone();
                }
                if m.text().is_none() {
                    // a reference to a footnote that does not exist shows its id
                    return plain(id);
                }
                let text = one_line(inlines());
                self.footnotes.borrow_mut().insert(id, text.clone());
                text
            }
            INLINE_IMAGE => {
                // the attribute list is read on one line (`parse_attributes` with
                // `unescape_input`)
                if m.text().is_some() {
                    return one_line(inlines());
                }
                let list = crate::attrlist::AttrList::parse(
                    &m.bracket_content().unwrap_or_default().replace('\n', " "),
                );
                match list.get("alt") {
                    Some(alt) => plain(alt.to_owned()),
                    None => plain(default_alt(&self.macro_target(m))),
                }
            }
            KBD => plain(kbd_keys(&plain_text(&inlines())).join("+")),
            MENU => {
                let menu = self.macro_target(m);
                let items = m.text().map(|_| plain_text(&inlines()));
                let mut path: Vec<String> = Vec::new();
                if !menu.is_empty() {
                    // `menu:name[path]`: the path is split on `>`, or else on `,`
                    path.push(menu);
                    if let Some(items) = items {
                        match ['>', ','].into_iter().find(|d| items.contains(*d)) {
                            Some(d) => path.extend(items.split(d).map(|i| i.trim().to_owned())),
                            None => path.push(items.trim_end().to_owned()),
                        }
                    }
                } else if let Some(items) = items {
                    // `"Menu > Item"`
                    path.extend(items.split('>').map(|i| i.trim().to_owned()));
                }
                plain(path.join(" > "))
            }
            _ => Vec::new(),
        }
    }

    /// Lowers a passthrough: its content, with the substitutions it gets, as text (or for the
    /// old `[x-]+text+`, as a code span).
    fn passthrough(&self, m: &ast::InlineMacro) -> Vec<Value> {
        let subs = m.pass_subs();
        let mut values = m.text().map_or_else(Vec::new, |t| {
            self.inlines_with(&t.inlines(), false, subs.replacements)
        });
        if !subs.specialchars {
            // the text is as written, character references included; HTML shows them
            values.iter_mut().for_each(decode_references);
        }
        if m.name().is_some_and(|n| n.text() == "latexmath:") {
            // `$...$` around latexmath is dropped, for AsciiDoc.py
            if let [Value::Object(only)] = values.as_mut_slice()
                && let Some(Value::String(s)) = only.get_mut("value")
                && s.len() >= 2
                && s.starts_with('$')
                && s.ends_with('$')
            {
                *s = s[1..s.len() - 1].to_owned();
            }
        }
        if !m.is_monospace_pass() {
            return values;
        }
        let mut node = Map::new();
        node.insert("name".into(), json!("span"));
        node.insert("type".into(), json!("inline"));
        node.insert("variant".into(), json!("code"));
        node.insert("form".into(), json!("constrained"));
        node.insert("inlines".into(), Value::Array(values));
        if let Some(loc) = self.node_location(m.syntax()) {
            node.insert("location".into(), loc);
        }
        vec![Value::Object(node)]
    }

    /// Lowers a run of text: drops the lines that held only references that give nothing
    /// (`{set:...}`), then applies the replacements.
    fn push_run(&self, out: &mut Vec<Value>, run: TextRun, after: Edge) {
        let mut value = run.value;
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
                        (k > 0 || run.before == Edge::Text) && (k < last || after == Edge::Text);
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
            subs::replacements(&value, run.before, after)
        } else {
            value
        };
        push_text(
            out,
            json!({
                "name": "text", "type": "string", "value": value,
                "location": self.location(start_of(&run.first), end_of(&run.last)),
            }),
        );
    }
}

/// Consecutive text and attribute references, lowered as one text.
struct TextRun {
    value: String,
    first: SyntaxToken,
    last: SyntaxToken,
    before: Edge,
    /// Whether the replacements apply.
    replace: bool,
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

/// Appends an inline, merging it into the previous one when both are text.
fn push_text(out: &mut Vec<Value>, value: Value) {
    if value["name"] == "text"
        && let Some(prev) = out.last_mut().filter(|p| p["name"] == "text")
    {
        let merged = format!(
            "{}{}",
            prev["value"].as_str().unwrap_or(""),
            value["value"].as_str().unwrap_or("")
        );
        prev["value"] = json!(merged);
        if let (Some(start), Some(end)) = (
            prev["location"].get(0).cloned(),
            value["location"].get(1).cloned(),
        ) {
            prev["location"] = json!([start, end]);
        }
        return;
    }
    out.push(value);
}

/// The text in `values`, markup left out.
fn plain_text(values: &[Value]) -> String {
    let mut out = String::new();
    for v in values {
        match v.get("value").and_then(Value::as_str) {
            Some(text) => out.push_str(text),
            None => {
                if let Some(Value::Array(inner)) = v.get("inlines") {
                    out.push_str(&plain_text(inner));
                }
            }
        }
    }
    out
}

/// `values` with their newlines turned into spaces (`normalize_text`).
fn one_line(mut values: Vec<Value>) -> Vec<Value> {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(o) if o.get("name") == Some(&json!("text")) => {
                if let Some(Value::String(s)) = o.get_mut("value") {
                    *s = s.replace('\n', " ");
                }
            }
            Value::Object(o) => o.values_mut().for_each(walk),
            Value::Array(a) => a.iter_mut().for_each(walk),
            _ => {}
        }
    }
    values.iter_mut().for_each(walk);
    values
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

/// Decodes the character references in the text values of `v`: text without the special
/// characters substitution keeps them as written, and HTML shows them.
fn decode_references(v: &mut Value) {
    match v {
        Value::Object(o) if o.get("name") == Some(&json!("text")) => {
            if let Some(Value::String(s)) = o.get_mut("value") {
                *s = subs::decode_references(s);
            }
        }
        Value::Object(o) => o.values_mut().for_each(decode_references),
        Value::Array(a) => a.iter_mut().for_each(decode_references),
        _ => {}
    }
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

/// Whether a lowered inline holds [`DROP_LINE`].
fn holds_drop_line(value: &Value) -> bool {
    match value {
        Value::String(s) => s.contains(DROP_LINE),
        Value::Object(o) => o.values().any(holds_drop_line),
        Value::Array(a) => a.iter().any(holds_drop_line),
        _ => false,
    }
}

/// `values` without the lines that hold [`DROP_LINE`] (a reference that drops its line,
/// `sub_attributes`), with their line breaks.
fn drop_lines(values: Vec<Value>) -> Vec<Value> {
    if !values.iter().any(holds_drop_line) {
        return values;
    }
    let mut lines: Vec<Vec<Value>> = vec![Vec::new()];
    for value in values {
        if value["name"] != "text" {
            lines.last_mut().unwrap().push(value);
            continue;
        }
        let text = value["value"].as_str().unwrap_or_default().to_owned();
        for (k, part) in text.split('\n').enumerate() {
            if k > 0 {
                lines.push(Vec::new());
            }
            if !part.is_empty() {
                let mut piece = value.clone();
                piece["value"] = json!(part);
                lines.last_mut().unwrap().push(piece);
            }
        }
    }
    let mut out: Vec<Value> = Vec::new();
    let mut first = true;
    for line in lines.into_iter().filter(|l| !l.iter().any(holds_drop_line)) {
        if !first {
            match out.last_mut() {
                Some(last) if last["name"] == "text" => {
                    let joined = format!("{}\n", last["value"].as_str().unwrap_or_default());
                    last["value"] = json!(joined);
                }
                _ => out.push(json!({"name": "text", "type": "string", "value": "\n"})),
            }
        }
        first = false;
        for value in line {
            match (out.last_mut(), value["name"] == "text") {
                (Some(last), true) if last["name"] == "text" => {
                    let joined = format!(
                        "{}{}",
                        last["value"].as_str().unwrap_or_default(),
                        value["value"].as_str().unwrap_or_default()
                    );
                    last["value"] = json!(joined);
                }
                _ => out.push(value),
            }
        }
    }
    out
}
