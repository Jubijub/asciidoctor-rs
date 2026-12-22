//! The HTML 5 converter: Asciidoctor's `lib/asciidoctor/converter/html5.rb`, method for method
//! (`convert_paragraph` is [`Html5::paragraph`], ...), over the semantic model.
//!
//! Before converting, a first pass goes over the document in order, as Asciidoctor's parser
//! does: it gives sections (and discrete headings) their generated ids, numbers the sections,
//! gives titled examples, figures, tables and listings their caption (`Example 1. `), and
//! records the reference text of each id for cross references.
//!
//! The text is output with the characters a reader sees (`©`, `’`) where Asciidoctor writes
//! character references (`&#169;`, `&#8217;`); the HTML is otherwise the same.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use asciidocrs_parser::Parse;
use asciidocrs_parser::ast::SpanVariant;
use asciidocrs_parser::model::{self, Block, Content, Inline, ListItem, RefVariant};

use xrefstyle::Numbering;

/// Converts a parsed document; `standalone` for a whole HTML document.
pub fn convert(parse: &Parse, standalone: bool) -> String {
    convert_with(parse, standalone, false, |_| {})
}

/// [`convert`] for a preview: each block's first element gets the 0-based line of the
/// document's own source it starts at (`data-line`), for the preview to scroll with an
/// editor (the blocks of included files get none).
pub fn convert_for_preview(parse: &Parse, standalone: bool) -> String {
    convert_with(parse, standalone, true, |_| {})
}

/// [`convert`], or [`convert_for_preview`] with `preview`, once `rewrite` has changed the
/// model of the document (an editor renders diagrams and resolves Antora's resource ids so).
pub fn convert_with(
    parse: &Parse,
    standalone: bool,
    preview: bool,
    rewrite: impl FnOnce(&mut model::Document),
) -> String {
    let mut doc = model::document(parse);
    rewrite(&mut doc);
    let mut html = Html5::new(parse);
    if preview {
        let original = parse.source_map.original(&parse.source);
        let mut starts = vec![0];
        starts.extend(original.match_indices('\n').map(|(i, _)| i + 1));
        html.source_lines = Some(starts);
    }
    html.prepare(&mut doc);
    if standalone && (preview || html.doc_attr("doctype") != Some("inline")) {
        html.document(&doc)
    } else {
        html.embedded(&doc)
    }
}

/// The offset in a document's own source of an offset of its expanded text (its includes
/// inserted); `None` in an included file.
fn to_source(map: &asciidocrs_parser::include::SourceMap, offset: usize) -> Option<usize> {
    let mut shift = 0;
    let mut covered = 0;
    for inclusion in &map.inclusions {
        let range = &inclusion.range;
        if range.start < covered || range.is_empty() {
            continue;
        }
        if range.contains(&offset) {
            return None;
        }
        if range.end <= offset {
            shift += range.len();
            covered = range.end;
        } else {
            break;
        }
    }
    Some(offset - shift)
}

/// The model of a parsed document after the first pass of the converter, as Asciidoctor's
/// parser leaves it: sections and discrete headings with their ids (generated from their
/// titles), sections with their kind and number (`sectname`, `sectnum` in their attributes),
/// titled blocks with their caption (`Example 1. `). For other converters (PDF).
pub fn prepare(parse: &Parse) -> model::Document {
    let mut doc = model::document(parse);
    Html5::new(parse).prepare(&mut doc);
    doc
}

impl<'p> Html5<'p> {
    fn new(parse: &'p Parse) -> Html5<'p> {
        let xml = parse.attributes.is_xml();
        Html5 {
            parse,
            included: Rc::new(parse.source_map.clone()),
            refs: Rc::default(),
            converted_titles: Rc::default(),
            footnotes: RefCell::new(Vec::new()),
            footnote_ids: RefCell::new(HashMap::new()),
            footnote_number: Rc::new(Cell::new(0)),
            resolving_xref: Cell::new(false),
            body_start: Cell::new(0),
            hardbreaks: Cell::new(false),
            title_ids: Rc::default(),
            highlighter: RefCell::new(None),
            highlighted: Cell::new(false),
            verbatim: Cell::new(false),
            doc_blocks: Vec::new(),
            doc_header: None,
            manname_id: None,
            in_part: Cell::new(false),
            converted_footnotes: RefCell::new(HashMap::new()),
            embeds: RefCell::new(None),
            source_lines: None,
            embed_css: Cell::new(false),
            xml,
            slash: if xml { "/" } else { "" },
            docbook: false,
            epub: None,
            unescaped: Cell::new(false),
            root_id: Rc::default(),
            callouts: Rc::default(),
        }
    }

    /// The converter of a nested document (an AsciiDoc table cell), with its own attributes
    /// and footnotes, sharing the references and the footnote numbers of this one.
    fn nested<'q>(&self, parse: &'q Parse, blocks: &[Block]) -> Html5<'q> {
        let mut inner = Html5::new(parse);
        inner.included = self.included.clone();
        inner.refs = self.refs.clone();
        inner.title_ids = self.title_ids.clone();
        inner.converted_titles = self.converted_titles.clone();
        inner.footnote_number = self.footnote_number.clone();
        inner.xml = self.xml;
        inner.slash = self.slash;
        inner.docbook = self.docbook;
        inner.epub = self.epub.clone();
        inner.root_id = self.root_id.clone();
        inner.callouts = self.callouts.clone();
        inner.doc_blocks = blocks.to_vec();
        inner.body_start.set(
            blocks
                .first()
                .and_then(|b| b.location)
                .map_or(parse.source.len(), |l| l.0),
        );
        inner
    }

    /// A boolean attribute (`append_boolean_attribute`): ` name`, or ` name="name"` in XML.
    fn boolean(&self, name: &str) -> String {
        if self.xml {
            format!(" {name}=\"{name}\"")
        } else {
            format!(" {name}")
        }
    }
}

/// The block a title belongs to: the parse of its document (a nested one has its own
/// offsets), by address, and its location there.
type TitleKey = (*const Parse, model::Loc);

/// What a cross reference to an id shows when it has no text of its own.
#[derive(Debug, Clone)]
enum RefText {
    /// The reference text of the target (an anchor's, a block's `reftext`), as written.
    Written(String),
    /// The title of a section or block, where the block is (for its converted title), and its
    /// number (for `xrefstyle`).
    Title(Vec<Inline>, Option<TitleKey>, Option<Numbering>),
}

/// Stands for the converted title of a reference in the label around it.
const TITLE_MARK: &str = "\u{E00F}";

struct Html5<'p> {
    pub(crate) parse: &'p Parse,
    /// What the document includes, shared with nested documents.
    included: Rc<asciidocrs_parser::include::SourceMap>,
    /// The reference text of each id (`Document#catalog[:refs]`), when it has one: filled by
    /// the first pass as Asciidoctor registers them while it parses (so a title converted then
    /// sees only the ones before it), shared with nested documents.
    refs: Rc<RefCell<HashMap<String, Option<RefText>>>>,
    /// The titles converted, by their block: Asciidoctor converts a title once
    /// (`@converted_title`), so one converted while parsing (for an id, or as the text of a
    /// cross reference) keeps what it was then.
    converted_titles: Rc<RefCell<HashMap<TitleKey, String>>>,
    /// The footnotes, in order: their index, id and text (HTML).
    footnotes: RefCell<Vec<(usize, Option<String>, String)>>,
    /// The index of each footnote with an id.
    footnote_ids: RefCell<HashMap<String, usize>>,
    /// The number of the last footnote (`footnote-number`), which nested documents share
    /// (`Document#counter` goes to the parent document).
    footnote_number: Rc<Cell<usize>>,
    /// Whether a cross reference is being resolved (`@resolving_xref`).
    resolving_xref: Cell<bool>,
    /// Where the body starts: the document attributes in effect there are those of the
    /// header, which the converter reads for the document as a whole.
    body_start: Cell<usize>,
    /// Whether the text being converted has hard line breaks at the end of its lines
    /// (`hardbreaks-option`, `post_replacements`).
    hardbreaks: Cell<bool>,
    /// The id of the first section or block with each title, as text, for natural cross
    /// references to generated ids (`Document#resolve_id`).
    title_ids: Rc<RefCell<HashMap<String, String>>>,
    /// The highlighter, loaded with the first source block that needs it (`None` inside:
    /// it couldn't load), and the themes.
    highlighter: RefCell<Option<Option<(crate::highlight::Highlighter, crate::highlight::Themes)>>>,
    /// Whether a block was highlighted with giallo, which needs its stylesheet.
    highlighted: Cell<bool>,
    /// Whether verbatim text is being converted (no `replacements`, so character references
    /// written in it are escaped).
    verbatim: Cell<bool>,
    /// The blocks of the document, for `toc::[]`.
    doc_blocks: Vec<Block>,
    /// The document's header, for references to the document.
    doc_header: Option<model::Header>,
    /// The id generated for the Name section of a man page.
    manname_id: Option<String>,
    /// Whether the blocks being converted are those of a part (a level-0 section of a book).
    in_part: Cell<bool>,
    /// The HTML of each footnote converted, by its location.
    converted_footnotes: RefCell<HashMap<model::Loc, String>>,
    /// Whether the output is XHTML (`htmlsyntax` `xml`, the `xhtml5` backend): void elements
    /// closed with `/>` (`@void_element_slash`), boolean attributes with a value.
    xml: bool,
    /// `/` in XML, else nothing.
    slash: &'static str,
    /// The resolver of embeds, made with the first one.
    embeds: RefCell<Option<crate::embed::Resolver>>,
    /// Whether the stylesheet of the embed cards is out.
    embed_css: Cell<bool>,
    /// For a preview: the starts of the lines of the document's own source, to mark blocks
    /// with theirs (`convert_for_preview`).
    source_lines: Option<Vec<usize>>,
    /// Whether the output is DocBook 5 (`docbook5.rs`), not HTML.
    docbook: bool,
    /// What the chapters of an EPUB publication share (`epub3.rs`), when the output is one.
    epub: Option<Rc<epub3::State>>,
    /// For DocBook: whether the text goes in a `CDATA` section (math), as it is.
    unescaped: Cell<bool>,
    /// For DocBook: the id of the document, given to it by the first reference to it if it
    /// has none.
    root_id: Rc<RefCell<Option<String>>>,
    /// For DocBook: the callouts since the last callout list.
    callouts: Rc<RefCell<docbook5::Callouts>>,
}

/// The state of the first pass.
struct Prepare {
    ids: HashSet<String>,
    /// The next ordinal of a numbered section in each enclosing container
    /// (`@next_section_ordinal`), innermost last.
    ordinals: Vec<usize>,
    /// The enclosing sections, innermost last.
    parents: Vec<ParentSection>,
    /// The counters (`Document#counter`: `appendix-number`, `chapter-number`,
    /// `example-number`...): their value, and the value of their attribute then.
    counters: HashMap<String, (String, Option<String>)>,
}

const LF: &str = "\n";

/// What the numbering of a section needs of the section it is in.
struct ParentSection {
    /// Its number as `Section#sectnum` gives it, even when it has none (`.` then, after its
    /// parent's if it has one).
    sectnum: String,
    /// Whether it is special (`[preface]`...), or in one (`Section#initialize`).
    special: bool,
    numbered: bool,
}

impl Html5<'_> {
    /// A document attribute, as in effect at `offset`.
    fn attr_at(&self, name: &str, offset: usize) -> Option<&str> {
        self.parse.attributes.get(name, offset)
    }

    /// The document attributes as the header leaves them.
    fn header_attributes(&self) -> asciidocrs_parser::Attributes {
        self.parse.attributes.at(self.body_start.get())
    }

    /// A document attribute, as the header leaves it (Asciidoctor plays the attribute
    /// entries of the body back as it converts, and reads the document's at the end of the
    /// header).
    fn doc_attr(&self, name: &str) -> Option<&str> {
        self.parse.attributes.get(name, self.body_start.get())
    }

    // ---------------------------------------------------------------------------------
    // The first pass
    // ---------------------------------------------------------------------------------

    fn prepare(&mut self, doc: &mut model::Document) {
        self.body_start.set(
            doc.blocks
                .first()
                .and_then(|b| b.location)
                .map_or(self.parse.source.len(), |l| l.0),
        );
        let mut state = Prepare {
            ids: HashSet::new(),
            ordinals: vec![1],
            parents: Vec::new(),
            counters: HashMap::new(),
        };
        // the Name section of a man page was parsed first, and has its id
        if let Some(name) = &doc.manpage_name {
            let id = match &name.id {
                Some(id) => Some(id.clone()),
                None => self
                    .attr_at("sectids", self.body_start.get())
                    .is_some()
                    .then(|| {
                        self.generate_id(
                            &self.inlines(&name.title),
                            self.body_start.get(),
                            &state.ids,
                        )
                    }),
            };
            if let Some(id) = id {
                state.ids.insert(id.clone());
                self.manname_id = Some(id);
            }
        }
        for block in &mut doc.blocks {
            self.prepare_block(block, &mut state);
        }
        // the document's id refers to it, by its reference text or title
        if let Some(header) = &doc.header
            && let Some(id) = &header.id
        {
            let text = match &header.reftext {
                Some(reftext) if !reftext.is_empty() => RefText::Written(reftext.clone()),
                _ => RefText::Title(header.title.clone(), None, None),
            };
            self.refs
                .borrow_mut()
                .entry(id.clone())
                .or_insert(Some(text));
        }
        self.doc_header = doc.header.clone();
        self.doc_blocks = doc.blocks.clone();
        // the footnotes of titles converted for their ids are numbered, then the counter
        // starts again as Asciidoctor restores the attributes before converting (so footnotes
        // in headings are numbered out of sequence)
        self.footnote_number.set(0);
    }

    fn prepare_blocks(&self, blocks: &mut [Block], state: &mut Prepare) {
        state.ordinals.push(1);
        for block in blocks {
            self.prepare_block(block, state);
        }
        state.ordinals.pop();
    }

    fn prepare_block(&self, block: &mut Block, state: &mut Prepare) {
        let offset = block.location.map_or(0, |l| l.0);
        let is_heading = matches!(block.name.as_str(), "section" | "heading");
        if block.name == "section"
            && block.style.as_deref() == Some("bibliography")
            && let Content::Blocks(children) = &mut block.content
        {
            for child in children {
                if child.name == "list" && child.variant.as_deref() == Some("unordered") {
                    child.style.get_or_insert_with(|| "bibliography".to_owned());
                }
            }
        }
        if is_heading
            && block.id.is_none()
            && !block.empty_id
            && self.attr_at("sectids", offset).is_some()
        {
            let title = self.title_html(
                block.title.as_deref().unwrap_or_default(),
                self.title_key(block),
            );
            block.id = Some(self.generate_id(&title, offset, &state.ids));
        }
        let is_section = block.name == "section";
        if is_section {
            self.number_section(block, offset, state);
        }
        if let Some(id) = &block.id {
            // a block is referred to by its reference text, or else its title
            let text = match (&block.reftext, &block.title) {
                (Some(reftext), _) if !reftext.is_empty() => Some(reftext.clone()),
                (_, Some(title)) => Some(model::plain_text(title)),
                _ => None,
            };
            if let Some(text) = text {
                self.title_ids
                    .borrow_mut()
                    .entry(text)
                    .or_insert_with(|| id.clone());
            }
            state.ids.insert(id.clone());
        }
        // the caption of a titled block (`Block#assign_caption`)
        let caption_kind = match block.name.as_str() {
            "example" if !block.metadata.has_option("collapsible") => Some("example"),
            "image" => Some("figure"),
            "table" => Some("table"),
            "listing" => Some("listing"),
            _ => None,
        };
        if block.title.is_some()
            && let Some(kind) = caption_kind
        {
            // `assign_caption`: the block's caption, the document's `caption`, or the
            // label and the next number
            let caption = match block.caption.take() {
                Some(caption) => Some(caption),
                None => match self.attr_at("caption", offset) {
                    Some(caption) => Some(caption.to_owned()),
                    None => self
                        .attr_at(&format!("{kind}-caption"), offset)
                        .map(str::to_owned)
                        .map(|label| {
                            let n = self.counter(state, &format!("{kind}-number"), None, offset);
                            format!("{label} {n}. ")
                        }),
                },
            };
            block.caption = caption;
        } else if !matches!(block.name.as_str(), "admonition" | "section") {
            // `caption` is only a label for an admonition, and a section's is its own
            block.caption = None;
        }
        if let Some(id) = &block.id {
            let reftext = match (&block.reftext, &block.title) {
                (Some(r), _) if !r.is_empty() => Some(RefText::Written(r.clone())),
                (_, Some(title)) => Some(RefText::Title(
                    title.clone(),
                    self.title_key(block),
                    Numbering::of(block),
                )),
                _ => None,
            };
            self.refs.borrow_mut().entry(id.clone()).or_insert(reftext);
        }
        // the inline anchors of its text
        let mut anchors = Vec::new();
        if let Some(title) = &block.title {
            collect_anchors(title, &mut anchors);
        }
        match &mut block.content {
            Content::Inlines(inlines) => collect_anchors(inlines, &mut anchors),
            Content::Blocks(blocks) if is_section => {
                let level = block.level.unwrap_or(1);
                let parent = state.parents.last().filter(|_| level > 1);
                let numbered = block.metadata.attr("sectnum").is_some();
                let sectnum = match block.metadata.attr("sectnum") {
                    Some(sectnum) => sectnum.to_owned(),
                    None => format!("{}.", parent.map_or("", |p| p.sectnum.as_str())),
                };
                let special = block.metadata.attributes.contains_key("special")
                    || state.parents.last().is_some_and(|p| p.special);
                state.parents.push(ParentSection {
                    sectnum,
                    special,
                    numbered,
                });
                self.prepare_blocks(blocks, state);
                state.parents.pop();
            }
            Content::Blocks(blocks) => self.prepare_blocks(blocks, state),
            Content::Items(items) => {
                for item in items {
                    for term in &item.terms {
                        leading_anchor(term, &mut anchors);
                        collect_anchors(term, &mut anchors);
                    }
                    if let Some(principal) = &item.principal {
                        collect_anchors(principal, &mut anchors);
                    }
                    self.prepare_blocks(&mut item.blocks, state);
                }
            }
            Content::Table(table) => {
                for row in table
                    .head
                    .iter_mut()
                    .chain(&mut table.body)
                    .chain(&mut table.foot)
                {
                    for cell in row {
                        match &mut cell.content {
                            model::CellContent::Document(doc) => match doc.nested.clone() {
                                // with its own attributes, and its own section numbers
                                Some(nested) => {
                                    let inner = self.nested(&nested.0, &doc.blocks);
                                    let ordinals = std::mem::replace(&mut state.ordinals, vec![1]);
                                    let parents = std::mem::take(&mut state.parents);
                                    inner.prepare_blocks(&mut doc.blocks, state);
                                    state.ordinals = ordinals;
                                    state.parents = parents;
                                }
                                None => self.prepare_blocks(&mut doc.blocks, state),
                            },
                            model::CellContent::Paragraphs(ps) => {
                                for p in ps.iter() {
                                    collect_anchors(p, &mut anchors);
                                }
                            }
                            model::CellContent::Text(t) | model::CellContent::Literal(t) => {
                                collect_anchors(t, &mut anchors)
                            }
                        }
                    }
                }
            }
            Content::Empty => {}
        }
        for (id, reftext) in anchors {
            state.ids.insert(id.clone());
            self.refs
                .borrow_mut()
                .entry(id)
                .or_insert(reftext.map(RefText::Written));
        }
    }

    /// The kind of a section and its number (`Parser.initialize_section`, `assign_numeral`,
    /// `Section#sectnum`): `sectname` and, if numbered, `sectnum` (`1.2.`, `I.` for a part) in
    /// its attributes; an appendix gets its caption (`Appendix A: `).
    fn number_section(&self, block: &mut Block, offset: usize, state: &mut Prepare) {
        let book = self.doc_attr("doctype") == Some("book");
        let manpage = self.doc_attr("doctype") == Some("manpage");
        let level = block.level.unwrap_or(1);
        let title = block
            .title
            .as_deref()
            .map(model::plain_text)
            .unwrap_or_default();
        let is_level_style =
            |s: &str| s.len() == 5 && s.starts_with("sect") && s.as_bytes()[4].is_ascii_digit();
        let (sectname, special) = match block.style.as_deref() {
            Some("abstract") if book => ("chapter".to_owned(), false),
            Some(s) if is_level_style(s) => ("section".to_owned(), false),
            Some(s) => (s.to_owned(), true),
            None if book => (
                match level {
                    0 => "part",
                    1 => "chapter",
                    _ => "section",
                }
                .to_owned(),
                false,
            ),
            None if manpage && title.eq_ignore_ascii_case("synopsis") => {
                ("synopsis".to_owned(), true)
            }
            None => ("section".to_owned(), false),
        };
        let sectnums = self.attr_at("sectnums", offset);
        // `true`, or for a chapter of a book with `sectnums=all`, numbered as a chapter
        let numbered: Option<bool> = if special {
            if sectname == "appendix" {
                Some(false)
            } else if sectnums == Some("all") {
                Some(book && level == 1)
            } else {
                None
            }
        } else if sectnums.is_some() && level > 0 {
            // in a special section, a section is numbered if its parent is
            match state.parents.last() {
                Some(parent) if parent.special && !parent.numbered => None,
                _ => Some(false),
            }
        } else if book && level == 0 && self.attr_at("partnums", offset).is_some() {
            Some(false)
        } else {
            None
        };
        block
            .metadata
            .attributes
            .insert("sectname".into(), sectname.clone());
        if special {
            block
                .metadata
                .attributes
                .insert("special".into(), String::new());
        }
        let Some(as_chapter) = numbered else {
            return;
        };
        let numeral = if sectname == "appendix" {
            let letter = self.counter(state, "appendix-number", Some("A"), offset);
            block.caption = Some(match self.attr_at("appendix-caption", offset) {
                Some(caption) => format!("{caption} {letter}: "),
                None => format!("{letter}. "),
            });
            letter.to_string()
        } else if sectname == "chapter" || as_chapter {
            self.counter(state, "chapter-number", Some("1"), offset)
        } else {
            let ordinal = state.ordinals.last().copied().unwrap_or(1);
            if let Some(next) = state.ordinals.last_mut() {
                *next += 1;
            }
            if sectname == "part" {
                int_to_roman(ordinal)
            } else {
                ordinal.to_string()
            }
        };
        let parent = match state.parents.last() {
            Some(parent) if level > 1 => parent.sectnum.as_str(),
            _ => "",
        };
        block
            .metadata
            .attributes
            .insert("sectnum".into(), format!("{parent}{numeral}."));
    }

    /// `Document#counter`: the next value of a counter, from the value of its attribute (as
    /// the counter left it, or as an entry set it since), else from `seed` (1 without one).
    fn counter(
        &self,
        state: &mut Prepare,
        name: &str,
        seed: Option<&str>,
        offset: usize,
    ) -> String {
        let attr = self.attr_at(name, offset).map(str::to_owned);
        let current = match state.counters.get(name) {
            Some((value, seen)) if *seen == attr => Some(value.clone()),
            _ => attr.clone().filter(|v| !v.is_empty()),
        };
        let next = match current {
            Some(value) => asciidocrs_parser::attributes::next_value(&value),
            None => seed.unwrap_or("1").to_owned(),
        };
        state.counters.insert(name.to_owned(), (next.clone(), attr));
        next
    }

    /// `Section.generate_id`: the id of a section from its title (as HTML).
    fn generate_id(&self, title: &str, offset: usize, ids: &HashSet<String>) -> String {
        let prefix = self.attr_at("idprefix", offset).unwrap_or("_");
        let (sep, sep_chars): (Option<char>, String) = match self.attr_at("idseparator", offset) {
            Some("") => (None, String::new()),
            Some(sep) => {
                let c = sep.chars().next().unwrap_or('_');
                let chars = if c == '-' || c == '.' {
                    " .-".to_owned()
                } else {
                    format!(" {c}.-")
                };
                (Some(c), chars)
            }
            None => (Some('_'), " _.-".to_owned()),
        };
        let mut id = format!("{prefix}{}", strip_invalid_id_chars(&title.to_lowercase()));
        match sep {
            None => id.retain(|c| c != ' '),
            Some(sep) => {
                // `tr_s`: the separator characters become the separator, runs squeezed
                let mut out = String::with_capacity(id.len());
                let mut last_translated = false;
                for c in id.chars() {
                    if sep_chars.contains(c) {
                        if !(last_translated && out.ends_with(sep)) {
                            out.push(sep);
                        }
                        last_translated = true;
                    } else {
                        out.push(c);
                        last_translated = false;
                    }
                }
                id = out;
                if id.ends_with(sep) {
                    id.pop();
                }
                if prefix.is_empty() && id.starts_with(sep) {
                    id.remove(0);
                }
            }
        }
        if ids.contains(&id) {
            let sep = sep.map(String::from).unwrap_or_default();
            let mut n = 2;
            while ids.contains(&format!("{id}{sep}{n}")) {
                n += 1;
            }
            format!("{id}{sep}{n}")
        } else {
            id
        }
    }

    // ---------------------------------------------------------------------------------
    // The document
    // ---------------------------------------------------------------------------------

    /// `convert_embedded`.
    fn embedded(&self, doc: &model::Document) -> String {
        if self.doc_attr("doctype") == Some("inline") {
            return self.inline_doctype(doc);
        }
        let mut result: Vec<String> = Vec::new();
        let notitle = self.doc_attr("notitle").is_some() && self.doc_attr("showtitle").is_none();
        let manpage = self.doc_attr("doctype") == Some("manpage");
        if let Some(header) = &doc.header
            && !header.title.is_empty()
            && !notitle
        {
            let id = header
                .id
                .as_ref()
                .map_or(String::new(), |id| format!(" id=\"{id}\""));
            let class = class_attr(&(!header.roles.is_empty()).then(|| header.roles.join(" ")));
            let suffix = if manpage { " Manual Page" } else { "" };
            result.push(format!(
                "<h1{id}{class}>{}{suffix}</h1>",
                self.inlines(&header.title)
            ));
        }
        if manpage && let Some(name) = self.manname_section(doc) {
            result.push(name);
        }
        let has_sections = doc.blocks.iter().any(|b| b.name == "section");
        if has_sections
            && let Some((placement, _, _)) = self.toc_settings()
            && !matches!(placement.as_str(), "macro" | "preamble")
        {
            result.push(format!(
                "<div id=\"toc\" class=\"toc\">\n<div id=\"toctitle\">{}</div>\n{}\n</div>",
                self.doc_attr("toc-title").unwrap_or_default(),
                self.outline(&doc.blocks, None).unwrap_or_default()
            ));
        }
        result.push(self.content(doc));
        if let Some(footnotes) = self.footnotes_section() {
            result.push(footnotes);
        }
        result.join(LF)
    }

    /// `Document#convert` with the `inline` doctype: the content of the first block, if it
    /// is a paragraph, a verbatim or a raw block; nothing otherwise.
    fn inline_doctype(&self, doc: &model::Document) -> String {
        let Some(block) = doc.blocks.first() else {
            return String::new();
        };
        match (&block.content, block.name.as_str()) {
            (Content::Inlines(inlines), "listing" | "literal") => {
                let before = self.verbatim.replace(true);
                let text = self.inlines(inlines);
                self.verbatim.set(before);
                text
            }
            (Content::Inlines(inlines), _) => self.inlines(inlines),
            _ => String::new(),
        }
    }

    /// `convert_document`: a whole HTML document.
    fn document(&self, doc: &model::Document) -> String {
        crate::html5::document::document(self, doc)
    }

    /// The content of the document: its blocks, those before the first section in a
    /// preamble (`Parser.next_section`): there is one when the document has a title, or in a
    /// book whose first block isn't an abstract; it stays when there are sections, or in a
    /// book.
    fn content(&self, doc: &model::Document) -> String {
        let has_title = doc.header.as_ref().is_some_and(|h| !h.title.is_empty());
        let book = self.doc_attr("doctype") == Some("book");
        let first_style = doc.blocks.first().and_then(|b| b.style.as_deref());
        let preamble = has_title || (book && first_style != Some("abstract"));
        let first_section = doc
            .blocks
            .iter()
            .position(|b| b.name == "section")
            .or((book && preamble).then_some(doc.blocks.len()));
        match first_section {
            Some(n) if n > 0 && preamble => {
                let preamble = self.blocks(&doc.blocks[..n]);
                let toc_settings = self.toc_settings();
                let toc = if let Some((placement, _, class)) = &toc_settings
                    && placement == "preamble"
                {
                    format!(
                        "\n<div id=\"toc\" class=\"{}\">\n<div id=\"toctitle\">{}</div>\n{}\n</div>",
                        class.as_deref().unwrap_or("toc"),
                        self.doc_attr("toc-title").unwrap_or_default(),
                        self.outline(&doc.blocks, None).unwrap_or_default()
                    )
                } else {
                    String::new()
                };
                let preamble = format!(
                    "<div id=\"preamble\">\n<div class=\"sectionbody\">\n{preamble}\n</div>{toc}\n</div>"
                );
                let rest = self.blocks(&doc.blocks[n..]);
                if rest.is_empty() {
                    preamble
                } else {
                    format!("{preamble}\n{rest}")
                }
            }
            // in a book, an abstract right in the document is left out (`convert_open`)
            _ if book => {
                let blocks: Vec<Block> = doc
                    .blocks
                    .iter()
                    .filter(|b| !(b.name == "open" && b.style.as_deref() == Some("abstract")))
                    .cloned()
                    .collect();
                self.blocks(&blocks)
            }
            _ => self.blocks(&doc.blocks),
        }
    }

    /// Where the table of contents goes, its class and position, as `save_attributes`
    /// works them out from `toc`, `toc-placement` and `toc-position`; `None` without `toc`.
    fn toc_settings(&self) -> Option<(String, Option<String>, Option<String>)> {
        let toc = match self.doc_attr("toc2") {
            Some(_) => "left",
            None => self.doc_attr("toc")?,
        };
        let placement = self.doc_attr("toc-placement").unwrap_or("macro");
        let position_val = if placement != "auto" {
            Some(placement)
        } else {
            self.doc_attr("toc-position")
        };
        let class = self.doc_attr("toc-class").map(str::to_owned);
        if toc.is_empty() && position_val.is_none_or(str::is_empty) {
            return Some((
                placement.to_owned(),
                self.doc_attr("toc-position").map(str::to_owned),
                class,
            ));
        }
        let position = match position_val {
            Some(p) if !p.is_empty() => p,
            _ if toc.is_empty() => "left",
            _ => toc,
        };
        let (placement, position, default_class) = match position {
            "left" | "<" | "&lt;" => ("auto", Some("left"), Some("toc2")),
            "right" | ">" | "&gt;" => ("auto", Some("right"), Some("toc2")),
            "top" | "^" => ("auto", Some("top"), Some("toc2")),
            "bottom" | "v" => ("auto", Some("bottom"), Some("toc2")),
            "preamble" | "macro" => (position, Some("content"), None),
            _ => ("auto", None, None),
        };
        Some((
            placement.to_owned(),
            position.map(str::to_owned),
            class.or(default_class.map(str::to_owned)),
        ))
    }

    /// `generate_manname_section`: the Name section of a man page, from its names and purpose.
    fn manname_section(&self, doc: &model::Document) -> Option<String> {
        let name = doc.manpage_name.as_ref()?;
        let mut title = match self.doc_attr("manname-title") {
            Some(title) => title.to_owned(),
            None if name.title.is_empty() => "Name".to_owned(),
            None => self.inlines(&name.title),
        };
        // upper case when the next section's title is
        if let Some(next) = doc.blocks.iter().find(|b| b.name == "section")
            && let Some(next_title) = &next.title
        {
            let next_title = self.inlines(next_title);
            if next_title == next_title.to_uppercase() {
                title = title.to_uppercase();
            }
        }
        let id = name
            .id
            .clone()
            .or_else(|| self.manname_id.clone())
            .map_or(String::new(), |id| format!(" id=\"{id}\""));
        Some(format!(
            "<h2{id}>{title}</h2>\n<div class=\"sectionbody\">\n<p>{} - {}</p>\n</div>",
            name.names.join(", "),
            name.purpose
        ))
    }

    /// The footnotes at the end of the document.
    fn footnotes_section(&self) -> Option<String> {
        let footnotes = self.footnotes.borrow();
        if footnotes.is_empty() || self.doc_attr("nofootnotes").is_some() {
            return None;
        }
        let mut result = vec![format!("<div id=\"footnotes\">\n<hr{}>", self.slash)];
        for (index, _, text) in footnotes.iter() {
            result.push(format!(
                "<div class=\"footnote\" id=\"_footnotedef_{index}\">\n<a href=\"#_footnoteref_{index}\">{index}</a>. {text}\n</div>"
            ));
        }
        result.push("</div>".to_owned());
        Some(result.join(LF))
    }

    /// `convert_outline`: the table of contents of sections.
    fn outline(&self, blocks: &[Block], toclevels: Option<usize>) -> Option<String> {
        let sections: Vec<&Block> = blocks.iter().filter(|b| b.name == "section").collect();
        let first = sections.first()?;
        // a multipart book's outline starts at the parts
        // `Document#multipart?`: in a book, the first section that isn't special is a part
        let parts = self.doc_attr("doctype") == Some("book")
            && sections
                .iter()
                .find(|s| s.level == Some(0) || s.metadata.attr("special").is_none())
                .is_some_and(|s| s.level == Some(0));
        let sectlevel = if parts { 0 } else { first.level.unwrap_or(1) };
        // below 1 only for the parts of a book
        let toclevels = toclevels.unwrap_or_else(|| {
            self.doc_attr("toclevels").map_or(2, |t| {
                let n = ruby_to_i(t);
                if n < 1 && !parts {
                    1
                } else {
                    n.max(0) as usize
                }
            })
        });
        let sectnumlevels = self
            .doc_attr("sectnumlevels")
            .map_or(3, |n| ruby_to_i(n) as usize);
        let mut result = vec![format!("<ul class=\"sectlevel{sectlevel}\">")];
        for section in sections {
            let level = section.level.unwrap_or(1);
            // a section's own `toclevels` applies to it and its children
            let stoclevels = section
                .metadata
                .attr("toclevels")
                .map_or(toclevels, |t| ruby_to_i(t).max(0) as usize);
            if level > stoclevels {
                continue;
            }
            let mut title = self.section_title(section, sectnumlevels);
            if title.contains("<a") {
                title = drop_anchors(&title);
            }
            let id = section.id.as_deref().unwrap_or_default();
            let otag = if level == sectlevel {
                "<li>".to_owned()
            } else {
                format!("<li class=\"sectlevel{level}\">")
            };
            let children = match &section.content {
                Content::Blocks(b) if level < stoclevels => self.outline(b, Some(stoclevels)),
                _ => None,
            };
            match children {
                Some(child) => {
                    result.push(format!("{otag}<a href=\"#{id}\">{title}</a>"));
                    result.push(child);
                    result.push("</li>".to_owned());
                }
                None => result.push(format!("{otag}<a href=\"#{id}\">{title}</a></li>")),
            }
        }
        if result.len() == 1 {
            return None;
        }
        result.push("</ul>".to_owned());
        Some(result.join(LF))
    }

    /// The title of a section, with its number.
    fn section_title(&self, section: &Block, sectnumlevels: usize) -> String {
        let title = self.title_html(
            section.title.as_deref().unwrap_or_default(),
            self.title_key(section),
        );
        if let Some(caption) = &section.caption {
            return format!("{caption}{title}");
        }
        let level = section.level.unwrap_or(1);
        let offset = section.location.map_or(0, |l| l.0);
        let book = self.doc_attr("doctype") == Some("book");
        let signifier = |name: &str| {
            self.attr_at(name, offset)
                .map_or(String::new(), |s| format!("{s} "))
        };
        match section.metadata.attr("sectnum") {
            Some(number) if level <= sectnumlevels => match section.metadata.attr("sectname") {
                Some("chapter") if level < 2 && book => {
                    format!("{}{number} {title}", signifier("chapter-signifier"))
                }
                Some("part") if level < 2 && book => format!(
                    "{}{}: {title}",
                    signifier("part-signifier"),
                    number.trim_end_matches('.')
                ),
                _ => format!("{number} {title}"),
            },
            _ => title,
        }
    }

    // ---------------------------------------------------------------------------------
    // Blocks
    // ---------------------------------------------------------------------------------

    fn blocks(&self, blocks: &[Block]) -> String {
        // `content`: the blocks joined, an empty one making an empty line, as in Asciidoctor
        blocks
            .iter()
            .map(|b| self.block(b))
            .collect::<Vec<_>>()
            .join(LF)
    }

    /// Converts normal text with hard line breaks if the block or the document asks for them.
    fn with_hardbreaks(&self, block: &Block, f: impl FnOnce() -> String) -> String {
        // `:hardbreaks:` is `hardbreaks-option` (`Parser.store_attribute`)
        let on = block.metadata.has_option("hardbreaks")
            || self.attr(block, "hardbreaks-option").is_some()
            || self.attr(block, "hardbreaks").is_some();
        let before = self.hardbreaks.replace(on);
        let out = f();
        self.hardbreaks.set(before);
        out
    }

    /// The content of a block: its blocks, or for simple content its text.
    fn block_content(&self, block: &Block) -> String {
        if matches!(block.name.as_str(), "listing" | "literal" | "pass" | "stem") {
            let before = self
                .verbatim
                .replace(matches!(block.name.as_str(), "listing" | "literal"));
            let out = self.block_content_of(block);
            self.verbatim.set(before);
            return strip_blank_end_lines(out);
        }
        self.with_hardbreaks(block, || self.block_content_of(block))
    }

    fn block_content_of(&self, block: &Block) -> String {
        match &block.content {
            Content::Blocks(blocks) if block.simple => match blocks.as_slice() {
                [para] => match &para.content {
                    Content::Inlines(inlines) => {
                        self.with_hardbreaks(para, || self.inlines(inlines))
                    }
                    _ => String::new(),
                },
                _ => self.blocks(blocks),
            },
            Content::Blocks(blocks) => self.blocks(blocks),
            Content::Inlines(inlines) => self.inlines(inlines),
            Content::Items(_) | Content::Table(_) | Content::Empty => String::new(),
        }
    }

    fn block(&self, block: &Block) -> String {
        if self.docbook {
            return self.db_block(block);
        }
        if self.epub.is_some() {
            return self.ep_block(block);
        }
        let html = self.block_html(block);
        let Some(starts) = &self.source_lines else {
            return html;
        };
        let Some(offset) = block
            .location
            .and_then(|(start, _)| to_source(&self.parse.source_map, start))
        else {
            return html;
        };
        let line = starts.partition_point(|&s| s <= offset).saturating_sub(1);
        // after the name of the first element
        let Some(open) = html
            .find('<')
            .filter(|&k| html[k + 1..].starts_with(|c: char| c.is_ascii_alphabetic()))
        else {
            return html;
        };
        let name_end = html[open + 1..]
            .find(|c: char| !c.is_ascii_alphanumeric())
            .map_or(html.len(), |k| open + 1 + k);
        format!(
            "{} data-line=\"{line}\"{}",
            &html[..name_end],
            &html[name_end..]
        )
    }

    fn block_html(&self, block: &Block) -> String {
        match block.name.as_str() {
            "section" => self.section(block),
            "heading" => self.floating_title(block),
            "paragraph" => self.paragraph(block),
            "admonition" => self.admonition(block),
            "listing" => self.listing(block),
            "literal" => self.literal(block),
            "example" => self.example(block),
            "sidebar" => self.sidebar(block),
            "open" => self.open(block),
            "quote" => self.quote(block),
            "verse" => self.verse(block),
            "pass" => self.block_content(block),
            "stem" => self.stem(block),
            "list" => match block.variant.as_deref() {
                Some("ordered") => self.olist(block),
                Some("callout") => self.colist(block),
                _ => self.ulist(block),
            },
            "dlist" => self.dlist(block),
            "break" if block.variant.as_deref() == Some("page") => {
                "<div class=\"page-break\"></div>".to_owned()
            }
            "break" => format!("<hr{}{}>", class_attr(&self.role(block)), self.slash),
            "image" => self.image(block),
            "toc" => self.toc_macro(block),
            "table" => self.table(block),
            "video" => self.video(block),
            "audio" => self.audio(block),
            _ => String::new(),
        }
    }

    fn id_attr(block: &Block) -> String {
        block
            .id
            .as_ref()
            .map_or(String::new(), |id| format!(" id=\"{id}\""))
    }

    /// The roles of a block, space separated (`node.role`).
    fn role(&self, block: &Block) -> Option<String> {
        let roles = &block.metadata.roles;
        (!roles.is_empty()).then(|| roles.join(" "))
    }

    fn title(&self, block: &Block) -> Option<String> {
        block
            .title
            .as_ref()
            .map(|t| self.title_html(t, self.title_key(block)))
    }

    fn title_key(&self, block: &Block) -> Option<TitleKey> {
        block.location.map(|l| (self.parse as *const Parse, l))
    }

    /// A block's title as HTML (`AbstractBlock#title`), converted once (`@converted_title`).
    fn title_html(&self, title: &[Inline], key: Option<TitleKey>) -> String {
        let Some(key) = key else {
            return self.inlines(title);
        };
        if let Some(html) = self.converted_titles.borrow().get(&key) {
            return html.clone();
        }
        let html = self.inlines(title);
        self.converted_titles.borrow_mut().insert(key, html.clone());
        html
    }

    /// The title with its caption (`captioned_title`).
    fn captioned_title(&self, block: &Block) -> Option<String> {
        self.title(block)
            .map(|t| format!("{}{t}", block.caption.as_deref().unwrap_or_default()))
    }

    fn title_div(&self, title: Option<String>) -> String {
        title.map_or(String::new(), |t| {
            format!("<div class=\"title\">{t}</div>\n")
        })
    }

    /// `node.attr name`, with the attributes of the block, then the document's.
    fn attr<'a>(&'a self, block: &'a Block, name: &str) -> Option<&'a str> {
        block
            .metadata
            .attr(name)
            .or_else(|| self.attr_at(name, block.location.map_or(0, |l| l.0)))
    }

    fn section(&self, block: &Block) -> String {
        let level = block.level.unwrap_or(1);
        let offset = block.location.map_or(0, |l| l.0);
        let sectnumlevels = self
            .attr_at("sectnumlevels", offset)
            .map_or(3, |n| ruby_to_i(n) as usize);
        let mut title = self.section_title(block, sectnumlevels);
        let id_attr = Self::id_attr(block);
        if let Some(id) = &block.id {
            if self.attr_at("sectlinks", offset).is_some() {
                // `LeadingAnchorsRx`: the anchors at the start of the title stay before the link
                let mut lead = 0;
                while let Some(rest) = title[lead..].strip_prefix("<a id=\"")
                    && let Some(end) = rest.find("\"></a>")
                    && !rest[..end].contains(['"', '<', '>'])
                {
                    lead += 7 + end + 6;
                }
                title = format!(
                    "{}<a class=\"link\" href=\"#{id}\">{}</a>",
                    &title[..lead],
                    &title[lead..]
                );
            }
            match self.attr_at("sectanchors", offset) {
                Some("after") => title = format!("{title}<a class=\"anchor\" href=\"#{id}\"></a>"),
                Some(_) => title = format!("<a class=\"anchor\" href=\"#{id}\"></a>{title}"),
                None => {}
            }
        }
        let role = self.role(block).map_or(String::new(), |r| format!(" {r}"));
        let before = self.in_part.replace(level == 0);
        let content = self.block_content(block);
        self.in_part.set(before);
        if level == 0 {
            format!("<h1{id_attr} class=\"sect0{role}\">{title}</h1>\n{content}")
        } else {
            let h = level + 1;
            let body = if level == 1 {
                format!("<div class=\"sectionbody\">\n{content}\n</div>")
            } else {
                content
            };
            format!(
                "<div class=\"sect{level}{role}\">\n<h{h}{id_attr}>{title}</h{h}>\n{body}\n</div>"
            )
        }
    }

    fn floating_title(&self, block: &Block) -> String {
        let h = block.level.unwrap_or(1) + 1;
        let classes: Vec<String> = [block.style.clone(), self.role(block)]
            .into_iter()
            .flatten()
            .collect();
        format!(
            "<h{h}{} class=\"{}\">{}</h{h}>",
            Self::id_attr(block),
            classes.join(" "),
            self.title(block).unwrap_or_default()
        )
    }

    fn paragraph(&self, block: &Block) -> String {
        if let Some(html) = self.embed(block) {
            return html;
        }
        let attributes = match (self.role(block), &block.id) {
            (Some(role), _) => format!("{} class=\"paragraph {role}\"", Self::id_attr(block)),
            (None, Some(id)) => format!(" id=\"{id}\" class=\"paragraph\""),
            (None, None) => " class=\"paragraph\"".to_owned(),
        };
        let content = self.block_content(block);
        match self.title(block) {
            Some(title) => format!(
                "<div{attributes}>\n<div class=\"title\">{title}</div>\n<p>{content}</p>\n</div>"
            ),
            None => format!("<div{attributes}>\n<p>{content}</p>\n</div>"),
        }
    }

    /// An embed (`embed::url[]`, or with `embed-links` a paragraph that is only a URL), as
    /// [`crate::embed`] resolves it.
    fn embed(&self, block: &Block) -> Option<String> {
        use crate::embed::Embed;
        let (start, end) = block.location?;
        let source = self.parse.source.get(start..end)?;
        let (url, attrs) =
            crate::embed::of_paragraph(source, self.doc_attr("embed-links").is_some())?;
        let (want, link_only, list) = crate::embed::options(&attrs);
        let (embed, warning) = if link_only {
            (Embed::Link, None)
        } else {
            self.embeds
                .borrow_mut()
                .get_or_insert_with(|| {
                    crate::embed::resolver(|name| self.doc_attr(name).map(str::to_owned))
                })
                .resolve(&url, want)
        };
        if let Some(warning) = warning {
            eprintln!("asciidocrs: WARNING: {warning}");
        }
        let href = escape(&url);
        let classes = |kind: &str| {
            let mut classes = format!("embedblock {kind}");
            if let Some(role) = self.role(block) {
                classes.push(' ');
                classes.push_str(&role);
            }
            classes
        };
        let title = self.title(block).map_or(String::new(), |t| {
            format!("<div class=\"title\">{t}</div>\n")
        });
        let open = |kind: &str| {
            format!(
                "<div{} class=\"{}\">\n{title}<div class=\"content\">\n",
                Self::id_attr(block),
                classes(kind)
            )
        };
        Some(match embed {
            Embed::Video {
                provider,
                id,
                start,
            } => {
                let mut video = block.clone();
                video.name = "video".to_owned();
                video.target = Some(id);
                let attributes = &mut video.metadata.attributes;
                attributes.insert("poster".to_owned(), provider.to_owned());
                if let Some(start) = start {
                    attributes.entry("start".to_owned()).or_insert(start);
                }
                for key in ["width", "height", "start", "end"] {
                    if let Some(value) = list.get(key) {
                        attributes.insert(key.to_owned(), value.to_owned());
                    }
                }
                self.video(&video)
            }
            Embed::Html { provider, html, .. } => {
                let kind = format!(
                    "embed-{}",
                    provider.replace(|c: char| !c.is_ascii_alphanumeric(), "-")
                );
                format!("{}{}\n</div>\n</div>", open(&kind), html.trim())
            }
            Embed::Photo {
                url: src,
                title: alt,
                width,
                height,
            } => {
                let size = |name: &str, v: Option<String>| {
                    v.map_or(String::new(), |v| format!(" {name}=\"{}\"", escape(&v)))
                };
                format!(
                    "{}<a class=\"image\" href=\"{href}\"><img src=\"{}\" alt=\"{}\"{}{}{}></a>\n</div>\n</div>",
                    open("embed-photo"),
                    escape(&src),
                    escape(alt.as_deref().unwrap_or("")),
                    size("width", width),
                    size("height", height),
                    self.slash
                )
            }
            Embed::Card(mut card) => {
                if let Some(t) = list.get("title") {
                    card.title = Some(t.to_owned());
                }
                if let Some(d) = list.get("description") {
                    card.description = Some(d.to_owned());
                }
                let mut html = String::new();
                if !self.embed_css.replace(true) && self.doc_attr("embed-nocss").is_none() {
                    html.push_str(&format!("<style>{}</style>\n", crate::embed::CARD_CSS));
                }
                html.push_str(&open("embed-card"));
                html.push_str(&format!("<a class=\"embed-card-link\" href=\"{href}\">"));
                if let Some(image) = &card.image {
                    html.push_str(&format!(
                        "<img class=\"embed-card-image\" src=\"{}\" alt=\"\" loading=\"lazy\"{}>",
                        escape(image),
                        self.slash
                    ));
                }
                html.push_str("<span class=\"embed-card-text\">");
                for (class, text) in [
                    ("embed-card-site", &card.site),
                    ("embed-card-title", &card.title),
                    ("embed-card-description", &card.description),
                ] {
                    if let Some(text) = text {
                        html.push_str(&format!("<span class=\"{class}\">{}</span>", escape(text)));
                    }
                }
                html.push_str("</span></a>\n</div>\n</div>");
                html
            }
            Embed::Link => format!(
                "<div{} class=\"paragraph\">\n{title}<p><a href=\"{href}\" class=\"bare\">{href}</a></p>\n</div>",
                Self::id_attr(block)
            ),
        })
    }

    fn admonition(&self, block: &Block) -> String {
        let name = block.variant.as_deref().unwrap_or("note");
        let label = block
            .caption
            .clone()
            .or_else(|| {
                self.attr(block, &format!("{name}-caption"))
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let icons = self.attr(block, "icons");
        let label = match icons {
            Some("font") if block.metadata.attr("icon").is_none() => {
                format!("<i class=\"fa icon-{name}\" title=\"{label}\"></i>")
            }
            Some(_) => {
                let src = self.icon_uri(block, name);
                format!(
                    "<img src=\"{src}\" title=\"{label}\" alt=\"{label}\"{}>",
                    self.slash
                )
            }
            None => format!("<div class=\"title\">{label}</div>"),
        };
        let role = self.role(block).map_or(String::new(), |r| format!(" {r}"));
        format!(
            "<div{} class=\"admonitionblock {name}{role}\">\n<table>\n<tr>\n<td class=\"icon\">\n{label}\n</td>\n<td class=\"content\">\n{}{}\n</td>\n</tr>\n</table>\n</div>",
            Self::id_attr(block),
            self.title_div(self.title(block)),
            self.block_content(block)
        )
    }

    /// `icon_uri`: the image of an icon, in `iconsdir`.
    fn icon_uri(&self, block: &Block, name: &str) -> String {
        let dir = self
            .attr(block, "iconsdir")
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let images = self.attr(block, "imagesdir").unwrap_or_default();
                if images.is_empty() {
                    "./images/icons".to_owned()
                } else {
                    format!("{images}/icons")
                }
            });
        let ext = self.attr(block, "icontype").unwrap_or("png");
        // an icon of its own takes the icon type if it has no extension
        let icon = match block.metadata.attr("icon") {
            Some(icon) if has_extname(icon) => icon.to_owned(),
            Some(icon) => format!("{icon}.{ext}"),
            None => format!("{name}.{ext}"),
        };
        self.asset_uri(&icon, &dir, None)
    }

    /// Whether a listing is a source block: `[source]`, fenced code, or a `----` block with
    /// no style when `source-language` is set (`Parser.next_block`).
    fn is_source(&self, block: &Block) -> bool {
        match block.style.as_deref() {
            Some("source") => true,
            None => {
                block.metadata.attr("$2").is_some()
                    || (block
                        .delimiter
                        .as_deref()
                        .is_some_and(|d| d.starts_with('-'))
                        && self.default_source_language(block).is_some())
            }
            _ => false,
        }
    }

    fn listing(&self, block: &Block) -> String {
        let nowrap = block.metadata.has_option("nowrap") || self.attr(block, "prewrap").is_none();
        let source = self.is_source(block);
        let lang = if source {
            self.source_language(block)
        } else {
            None
        };
        if source
            && let Some(name) = self.doc_attr("source-highlighter")
            && let Some(pre) = self.syntax_highlighted(block, name, lang, nowrap)
        {
            let role = self.role(block).map_or(String::new(), |r| format!(" {r}"));
            return format!(
                "<div{} class=\"listingblock{role}\">\n{}<div class=\"content\">\n{pre}\n</div>\n</div>",
                Self::id_attr(block),
                self.title_div(self.captioned_title(block)),
            );
        }
        let content = self.block_content(block);
        let pre = if source {
            let lang_attr = lang.map_or(String::new(), |l| {
                format!(" class=\"language-{l}\" data-lang=\"{l}\"")
            });
            format!(
                "<pre class=\"highlight{}\"><code{lang_attr}>{content}</code></pre>",
                if nowrap { " nowrap" } else { "" }
            )
        } else {
            format!(
                "<pre{}>{content}</pre>",
                if nowrap { " class=\"nowrap\"" } else { "" }
            )
        };
        let role = self.role(block).map_or(String::new(), |r| format!(" {r}"));
        format!(
            "<div{} class=\"listingblock{role}\">\n{}<div class=\"content\">\n{pre}\n</div>\n</div>",
            Self::id_attr(block),
            self.title_div(self.captioned_title(block)),
        )
    }

    /// `source-language`, which in compat mode `language` gives (`save_attributes`).
    fn default_source_language<'a>(&'a self, block: &'a Block) -> Option<&'a str> {
        self.attr(block, "source-language").or_else(|| {
            self.doc_attr("compat-mode")
                .and_then(|_| self.doc_attr("language"))
        })
    }

    /// The `<pre>` of a source block with a syntax highlighter (`SyntaxHighlighter#format`), or
    /// `None` for a highlighter Asciidoctor doesn't know, which leaves the default markup.
    /// `rouge`, `coderay` and `pygments` give the markup of their adapter without highlighting,
    /// as Asciidoctor does without their gem; `shiki` (or `giallo`) highlights with giallo.
    fn syntax_highlighted(
        &self,
        block: &Block,
        name: &str,
        lang: Option<&str>,
        nowrap: bool,
    ) -> Option<String> {
        let nowrap_class = if nowrap { " nowrap" } else { "" };
        let data_lang = lang.map_or(String::new(), |l| format!(" data-lang=\"{l}\""));
        let base = |pre_class: &str, content: String| {
            format!(
                "<pre class=\"{pre_class} highlight{nowrap_class}\"><code{data_lang}>{content}</code></pre>"
            )
        };
        Some(match name {
            "highlightjs" | "highlight.js" => {
                let mut class = format!("highlightjs highlight{nowrap_class}");
                if block.metadata.has_option("nohighlight") {
                    class = class.replacen(" highlight", "", 1);
                }
                format!(
                    "<pre class=\"{class}\"><code class=\"language-{} hljs\"{data_lang}>{}</code></pre>",
                    lang.unwrap_or("none"),
                    self.block_content(block)
                )
            }
            "prettify" => {
                let mut class = format!("prettyprint highlight{nowrap_class}");
                if block.metadata.has_option("linenums") {
                    match block.metadata.attr("start") {
                        Some(start) => class.push_str(&format!(" linenums:{start}")),
                        None => class.push_str(" linenums"),
                    }
                }
                format!(
                    "<pre class=\"{class}\"><code{data_lang}>{}</code></pre>",
                    self.block_content(block)
                )
            }
            "html-pipeline" => format!(
                "<pre{}><code>{}</code></pre>",
                lang.map_or(String::new(), |l| format!(" lang=\"{l}\"")),
                self.block_content(block)
            ),
            "rouge" => base("rouge", self.block_content(block)),
            "coderay" => base("CodeRay", self.block_content(block)),
            "pygments" => base("pygments", self.block_content(block)),
            "shiki" | "giallo" => match self.giallo(block, lang) {
                Some((style, content)) => format!(
                    "<pre class=\"shiki highlight{nowrap_class}\" style=\"{style}\"><code{data_lang}>{content}</code></pre>"
                ),
                None => base("shiki", self.block_content(block)),
            },
            _ => return None,
        })
    }

    /// A source block highlighted with giallo (`highlight_source`): its callouts taken out,
    /// the code highlighted, then each line with its number, its highlight and its callouts.
    /// Returns the style of the `<pre>` and the content; `None` for text that isn't plain
    /// (other substitutions than the verbatim ones made nodes in it).
    fn giallo(&self, block: &Block, lang: Option<&str>) -> Option<(String, String)> {
        let Content::Inlines(inlines) = &block.content else {
            return None;
        };
        // the lines, and the callouts at the end of each
        let mut lines: Vec<(String, Vec<&Inline>)> = vec![(String::new(), Vec::new())];
        for inline in inlines {
            match inline {
                Inline::Text {
                    value, raw: false, ..
                } => {
                    for (k, part) in value.split('\n').enumerate() {
                        if k > 0 {
                            lines.push((String::new(), Vec::new()));
                        }
                        lines.last_mut()?.0.push_str(part);
                    }
                }
                Inline::Callout { .. } => lines.last_mut()?.1.push(inline),
                _ => return None,
            }
        }
        if self.highlighter.borrow().is_none() {
            *self.highlighter.borrow_mut() = Some(self.load_highlighter());
        }
        let cell = self.highlighter.borrow();
        let (highlighter, themes) = cell.as_ref()?.as_ref()?;
        let code: Vec<&str> = lines.iter().map(|(l, _)| l.as_str()).collect();
        let highlighted = highlighter.highlight(&code.join("\n"), lang, themes)?;
        self.highlighted.set(true);
        let linenums = block.metadata.has_option("linenums");
        let start = block.metadata.attr("start").map_or(1, ruby_to_i).max(1);
        let to_highlight = block.metadata.attr("highlight").map(|spec| {
            crate::highlight::lines_to_highlight(
                spec,
                lines.len(),
                if linenums { start } else { 1 },
            )
        });
        let width = (start + lines.len() as i64 - 1).to_string().len();
        let mut out = Vec::with_capacity(lines.len());
        for (k, ((_, callouts), tokens)) in lines.iter().zip(&highlighted.lines).enumerate() {
            let number = k as i64 + 1;
            let mut line = String::new();
            let is_highlighted = to_highlight.as_ref().is_some_and(|l| l.contains(&number));
            match (&highlighted.highlight_style, is_highlighted) {
                (Some(style), true) => line.push_str(&format!(
                    "<span class=\"line highlighted\" style=\"{style}\">"
                )),
                (None, true) => line.push_str("<span class=\"line highlighted\">"),
                _ => line.push_str("<span class=\"line\">"),
            }
            if linenums {
                line.push_str(&format!(
                    "<span class=\"linenos\">{:>width$}</span>",
                    start + k as i64
                ));
            }
            line.push_str(tokens);
            for (n, callout) in callouts.iter().enumerate() {
                if n > 0 {
                    line.push(' ');
                }
                self.inline(&mut line, callout);
            }
            line.push_str("</span>");
            out.push(line);
        }
        Some((highlighted.pre_style, out.join(LF)))
    }

    /// Loads giallo with the themes of the document: `shiki-theme` (default `github-light`)
    /// and `shiki-theme-dark`, each a theme name or a VS Code theme file (`.json`, from the
    /// document's directory). A theme it doesn't have is replaced by the default.
    fn load_highlighter(
        &self,
    ) -> Option<(crate::highlight::Highlighter, crate::highlight::Themes)> {
        let mut highlighter = crate::highlight::Highlighter::new()?;
        let docdir = self.doc_attr("docdir").unwrap_or(".").to_owned();
        let mut theme = |value: &str| -> Option<String> {
            if value.ends_with(".json") {
                let path = std::path::Path::new(&docdir).join(value);
                highlighter.add_theme_file(&path).ok()
            } else {
                let name = value.to_lowercase();
                highlighter.has_theme(&name).then_some(name)
            }
        };
        let light = self
            .doc_attr("shiki-theme")
            .and_then(&mut theme)
            .unwrap_or_else(|| crate::highlight::DEFAULT_THEME.to_owned());
        let dark = self.doc_attr("shiki-theme-dark").and_then(&mut theme);
        Some((highlighter, crate::highlight::Themes { light, dark }))
    }

    /// What the syntax highlighter adds to the `<head>` of a document (`docinfo :head`).
    fn highlighter_head(&self, cdn: &str) -> Option<String> {
        match self.doc_attr("source-highlighter")? {
            "highlightjs" | "highlight.js" => {
                let base = self
                    .doc_attr("highlightjsdir")
                    .map_or_else(|| format!("{cdn}/highlight.js/9.18.3"), str::to_owned);
                Some(format!(
                    "<link rel=\"stylesheet\" href=\"{base}/styles/{}.min.css\"{}>",
                    self.doc_attr("highlightjs-theme").unwrap_or("github"),
                    self.slash
                ))
            }
            "prettify" => {
                let base = self
                    .doc_attr("prettifydir")
                    .map_or_else(|| format!("{cdn}/prettify/r298"), str::to_owned);
                let theme = self.doc_attr("prettify-theme").unwrap_or("prettify");
                let href = if theme.starts_with("http://") || theme.starts_with("https://") {
                    theme.to_owned()
                } else {
                    format!("{base}/{theme}.min.css")
                };
                Some(format!(
                    "<link rel=\"stylesheet\" href=\"{href}\"{}>",
                    self.slash
                ))
            }
            "shiki" | "giallo" if self.highlighted.get() => Some(format!(
                "<style>\n{}\n</style>",
                self.highlighter_stylesheet()
            )),
            _ => None,
        }
    }

    /// The rules the code highlighted with giallo needs.
    fn highlighter_stylesheet(&self) -> String {
        let dark = self
            .highlighter
            .borrow()
            .as_ref()
            .and_then(|h| h.as_ref())
            .is_some_and(|(_, t)| t.dark.is_some());
        let mut css = crate::highlight::STYLESHEET.to_owned();
        if dark {
            css.push('\n');
            css.push_str(crate::highlight::STYLESHEET_DARK);
        }
        css
    }

    /// What the syntax highlighter adds at the end of the `<body>` (`docinfo :footer`).
    fn highlighter_footer(&self, cdn: &str) -> Option<String> {
        match self.doc_attr("source-highlighter")? {
            "highlightjs" | "highlight.js" => {
                let base = self
                    .doc_attr("highlightjsdir")
                    .map_or_else(|| format!("{cdn}/highlight.js/9.18.3"), str::to_owned);
                let languages: String = self
                    .doc_attr("highlightjs-languages")
                    .map(|l| {
                        l.split(',')
                            .map(|lang| {
                                format!(
                                    "<script src=\"{base}/languages/{}.min.js\"></script>\n",
                                    lang.trim_start()
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(format!(
                    "<script src=\"{base}/highlight.min.js\"></script>\n{languages}<script>\nif (!hljs.initHighlighting.called) {{\n  hljs.initHighlighting.called = true\n  ;[].slice.call(document.querySelectorAll('pre.highlight > code[data-lang]')).forEach(function (el) {{ hljs.highlightBlock(el) }})\n}}\n</script>"
                ))
            }
            "prettify" => {
                let base = self
                    .doc_attr("prettifydir")
                    .map_or_else(|| format!("{cdn}/prettify/r298"), str::to_owned);
                Some(format!(
                    "<script src=\"{base}/run_prettify.min.js\"></script>"
                ))
            }
            _ => None,
        }
    }

    /// The language of a source block: `[source,lang]`, the `language` attribute, the info
    /// string of a fenced code block, or the `source-language` attribute.
    fn source_language<'a>(&'a self, block: &'a Block) -> Option<&'a str> {
        if let Some(fence) = block
            .delimiter
            .as_deref()
            .and_then(|d| d.strip_prefix("```"))
        {
            let lang = fence.split(',').next().unwrap_or_default().trim();
            if !lang.is_empty() {
                return Some(lang);
            }
        }
        block
            .metadata
            .attr("language")
            .or_else(|| block.metadata.attr("$2"))
            .or_else(|| self.default_source_language(block))
    }

    fn literal(&self, block: &Block) -> String {
        let nowrap = self.attr(block, "prewrap").is_none() || block.metadata.has_option("nowrap");
        let role = self.role(block).map_or(String::new(), |r| format!(" {r}"));
        format!(
            "<div{} class=\"literalblock{role}\">\n{}<div class=\"content\">\n<pre{}>{}</pre>\n</div>\n</div>",
            Self::id_attr(block),
            self.title_div(self.title(block)),
            if nowrap { " class=\"nowrap\"" } else { "" },
            self.block_content(block)
        )
    }

    /// The language of a block of math: `latexmath` or `asciimath`.
    fn stem_style(&self, block: &Block) -> String {
        // `[stem]`: the type is the second positional value, or the document's `stem`
        let stem = match block.style.as_deref() {
            Some("stem") => block
                .metadata
                .attr("$2")
                .or_else(|| self.attr(block, "stem")),
            _ => self.attr(block, "stem"),
        };
        match block.style.as_deref() {
            Some(s @ ("latexmath" | "asciimath")) => s.to_owned(),
            _ => stem
                .filter(|s| !s.is_empty())
                .map_or("asciimath".to_owned(), |s| match s {
                    "latexmath" | "latex" | "tex" => "latexmath".to_owned(),
                    _ => "asciimath".to_owned(),
                }),
        }
    }

    fn stem(&self, block: &Block) -> String {
        let style = self.stem_style(block);
        let (open, close) = if style == "latexmath" {
            ("\\[", "\\]")
        } else {
            ("\\$", "\\$")
        };
        let mut equation = self.block_content(block);
        if style == "asciimath" && equation.contains('\n') {
            equation = asciimath_breaks(
                &equation,
                open,
                close,
                if self.xml { "<br/>" } else { "<br>" },
            );
        }
        // an empty equation is wrapped too (`node.content` is a string)
        if !(equation.starts_with(open) && equation.ends_with(close)) {
            equation = format!("{open}{equation}{close}");
        }
        let role = self.role(block).map_or(String::new(), |r| format!(" {r}"));
        format!(
            "<div{} class=\"stemblock{role}\">\n{}<div class=\"content\">\n{equation}\n</div>\n</div>",
            Self::id_attr(block),
            self.title_div(self.title(block)),
        )
    }

    fn example(&self, block: &Block) -> String {
        let id = Self::id_attr(block);
        let content = self.block_content(block);
        if block.metadata.has_option("collapsible") {
            let class = class_attr(&self.role(block));
            let summary = match self.title(block) {
                Some(t) => format!("<summary class=\"title\">{t}</summary>"),
                None => "<summary class=\"title\">Details</summary>".to_owned(),
            };
            let open = if block.metadata.has_option("open") {
                " open"
            } else {
                ""
            };
            format!(
                "<details{id}{class}{open}>\n{summary}\n<div class=\"content\">\n{content}\n</div>\n</details>"
            )
        } else {
            let role = self.role(block).map_or(String::new(), |r| format!(" {r}"));
            format!(
                "<div{id} class=\"exampleblock{role}\">\n{}<div class=\"content\">\n{content}\n</div>\n</div>",
                self.title_div(self.captioned_title(block))
            )
        }
    }

    fn sidebar(&self, block: &Block) -> String {
        let role = self.role(block).map_or(String::new(), |r| format!(" {r}"));
        format!(
            "<div{} class=\"sidebarblock{role}\">\n<div class=\"content\">\n{}{}\n</div>\n</div>",
            Self::id_attr(block),
            self.title_div(self.title(block)),
            self.block_content(block)
        )
    }

    fn open(&self, block: &Block) -> String {
        let style = block.style.as_deref();
        let id = Self::id_attr(block);
        let role = self.role(block).map_or(String::new(), |r| format!(" {r}"));
        let title = self.title_div(self.title(block));
        let content = self.block_content(block);
        if style == Some("partintro")
            && (!self.in_part.get() || self.doc_attr("doctype") != Some("book"))
        {
            // only the first block of a part of a book can be its introduction
            return String::new();
        }
        if style == Some("abstract") {
            return format!(
                "<div{id} class=\"quoteblock abstract{role}\">\n{title}<blockquote>\n{content}\n</blockquote>\n</div>"
            );
        }
        let style = match style {
            Some(s) if s != "open" => format!(" {s}"),
            _ => String::new(),
        };
        format!(
            "<div{id} class=\"openblock{style}{role}\">\n{title}<div class=\"content\">\n{content}\n</div>\n</div>"
        )
    }

    /// The attribution of a quote or verse (`&#8212; who<br>\n<cite>title</cite>`).
    fn attribution(&self, block: &Block) -> String {
        // as stored: substituted if single-quoted, else as written
        let value = |name: &str| -> Option<String> {
            match block.metadata.inline(name) {
                Some(inlines) => Some(self.inlines(inlines)),
                None => block.metadata.attr(name).map(str::to_owned),
            }
        };
        let attribution = value("attribution");
        let citetitle = value("citetitle");
        let (attribution, citetitle) = (attribution.as_deref(), citetitle.as_deref());
        if attribution.is_none() && citetitle.is_none() {
            return String::new();
        }
        let cite = citetitle.map_or(String::new(), |c| format!("<cite>{c}</cite>"));
        let text = attribution.map_or(String::new(), |a| {
            format!(
                "\u{2014} {a}{}",
                if citetitle.is_some() {
                    if self.xml { "<br/>\n" } else { "<br>\n" }
                } else {
                    ""
                }
            )
        });
        format!("\n<div class=\"attribution\">\n{text}{cite}\n</div>")
    }

    fn quote(&self, block: &Block) -> String {
        let title = self.title(block).map_or(String::new(), |t| {
            format!("\n<div class=\"title\">{t}</div>")
        });
        let classes: Vec<String> = [Some("quoteblock".to_owned()), self.role(block)]
            .into_iter()
            .flatten()
            .collect();
        format!(
            "<div{} class=\"{}\">{title}\n<blockquote>\n{}\n</blockquote>{}\n</div>",
            Self::id_attr(block),
            classes.join(" "),
            self.block_content(block),
            self.attribution(block)
        )
    }

    fn verse(&self, block: &Block) -> String {
        let title = self.title(block).map_or(String::new(), |t| {
            format!("\n<div class=\"title\">{t}</div>")
        });
        let classes: Vec<String> = [Some("verseblock".to_owned()), self.role(block)]
            .into_iter()
            .flatten()
            .collect();
        format!(
            "<div{} class=\"{}\">{title}\n<pre class=\"content\">{}</pre>{}\n</div>",
            Self::id_attr(block),
            classes.join(" "),
            self.block_content(block),
            self.attribution(block)
        )
    }

    /// `AbstractBlock#alt`: an alt text of its own gets the replacements.
    fn image_alt(&self, block: &Block) -> String {
        let alt = block.metadata.attr("alt").unwrap_or_default();
        if Some(alt) == block.metadata.attr("default-alt") {
            escape(alt)
        } else {
            escape(&asciidocrs_parser::subs::replacements(
                alt,
                asciidocrs_parser::subs::Edge::Text,
                asciidocrs_parser::subs::Edge::Text,
            ))
        }
    }

    fn image(&self, block: &Block) -> String {
        let slash = self.slash;
        let target = block.target.as_deref().unwrap_or_default();
        let src = self.image_uri(block, target);
        let mut attrs = String::new();
        if let Some(w) = block.metadata.attr("width") {
            attrs.push_str(&format!(" width=\"{w}\""));
        }
        if let Some(h) = block.metadata.attr("height") {
            attrs.push_str(&format!(" height=\"{h}\""));
        }
        let alt = self.image_alt(block);
        let mut img = format!(
            "<img src=\"{src}\" alt=\"{}\"{attrs}{slash}>",
            encode_attribute_value(&alt)
        );
        if image_format(block.metadata.attr("format"), &src).as_deref() == Some("svg") {
            let (width, height) = (block.metadata.attr("width"), block.metadata.attr("height"));
            if block.metadata.has_option("inline") {
                img = self
                    .read_svg(&src, width, height)
                    .unwrap_or_else(|| format!("<span class=\"alt\">{alt}</span>"));
            } else if block.metadata.has_option("interactive") {
                let fallback = match block.metadata.attr("fallback") {
                    Some(f) => format!(
                        "<img src=\"{}\" alt=\"{}\"{attrs}{slash}>",
                        self.image_uri(block, f),
                        encode_attribute_value(&alt)
                    ),
                    None => format!("<span class=\"alt\">{alt}</span>"),
                };
                img = format!(
                    "<object type=\"image/svg+xml\" data=\"{src}\"{attrs}>{fallback}</object>"
                );
            }
        }
        if let Some(link) = block.metadata.attr("link") {
            let href = if link == "self" { src.as_str() } else { link };
            img = format!(
                "<a class=\"image\" href=\"{href}\"{}>{img}</a>",
                link_constraint_attrs(&block.metadata.attributes, &block.metadata.options)
            );
        }
        let mut classes = vec!["imageblock".to_owned()];
        if let Some(float) = block.metadata.attr("float") {
            classes.push(float.to_owned());
        }
        if let Some(align) = block.metadata.attr("align") {
            classes.push(format!("text-{align}"));
        }
        if let Some(role) = self.role(block) {
            classes.push(role);
        }
        let title = self.captioned_title(block).map_or(String::new(), |t| {
            format!("\n<div class=\"title\">{t}</div>")
        });
        format!(
            "<div{} class=\"{}\">\n<div class=\"content\">\n{img}\n</div>{title}\n</div>",
            Self::id_attr(block),
            classes.join(" ")
        )
    }

    /// `read_svg_contents`: the SVG of an image to put in the HTML, from a data URI or from a
    /// file under the document's directory (in the `safe` mode, no other), without what
    /// comes before `<svg`, with `width` and `height` in place of the dimensions of its start
    /// tag. `None` if it can't be read or is empty.
    fn read_svg(&self, src: &str, width: Option<&str>, height: Option<&str>) -> Option<String> {
        let svg = if let Some(data) = src.strip_prefix("data:") {
            let (_, encoded) = data.split_once(";base64,")?;
            String::from_utf8(base64_decode(encoded)?)
                .ok()?
                .trim_end()
                .to_owned()
        } else {
            if src.contains("://") {
                return None;
            }
            let docdir = std::path::Path::new(self.doc_attr("docdir").unwrap_or("."));
            let path = docdir.join(src).canonicalize().ok()?;
            if !path.starts_with(docdir.canonicalize().ok()?) {
                return None;
            }
            // `normalize`: lines without their trailing blanks
            let text = std::fs::read_to_string(path).ok()?;
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            text.lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n")
                .trim_end_matches('\n')
                .to_owned()
        };
        if svg.is_empty() {
            return None;
        }
        let mut svg = match svg.find("<svg") {
            Some(i) if !svg.starts_with("<svg") => svg[i..].to_owned(),
            _ => svg,
        };
        if width.is_some() || height.is_some() {
            // `SvgStartTagRx`, without its `width`, `height` and `style` (`DimensionAttributeRx`)
            if svg.starts_with("<svg")
                && let Some(end) = svg.find('>')
                && svg[4..end].chars().next().is_none_or(char::is_whitespace)
            {
                let mut tag = without_dimensions(&svg[..end]);
                for (name, value) in [("width", width), ("height", height)] {
                    if let Some(value) = value {
                        tag.push_str(&format!(" {name}=\"{value}\""));
                    }
                }
                svg = format!("{tag}>{}", &svg[end + 1..]);
            }
        }
        Some(svg)
    }

    /// `image_uri`: the target, in `imagesdir` unless it is a URL or an absolute path; with
    /// `data-uri`, the image itself ([`Self::asset_uri`]).
    fn image_uri(&self, block: &Block, target: &str) -> String {
        let dir = block
            .metadata
            .attr("imagesdir")
            .or_else(|| self.attr(block, "imagesdir"))
            .unwrap_or_default();
        self.asset_uri(target, dir, block.metadata.attr("format"))
    }

    /// `media_uri`: the target of a video or audio, in `imagesdir` (never a data URI).
    fn media_uri(&self, block: &Block, target: &str) -> String {
        let dir = block
            .metadata
            .attr("imagesdir")
            .or_else(|| self.attr(block, "imagesdir"))
            .unwrap_or_default();
        web_path(target, dir)
    }

    /// `AbstractNode#image_uri` for a target in `dir`: below the `secure` mode and with
    /// `data-uri`, the image read from its file as a data URI (`generate_data_uri`), or from
    /// its URL with `allow-uri-read`; else its web path.
    fn asset_uri(&self, target: &str, dir: &str, format: Option<&str>) -> String {
        let level = self.doc_attr("safe-mode-level").map_or(1, ruby_to_i);
        if level >= 20 || self.doc_attr("data-uri").is_none() {
            return web_path(target, dir);
        }
        if is_uriish(target) || is_uriish(dir) {
            let url = web_path(target, dir);
            if self.doc_attr("allow-uri-read").is_none() || !url.starts_with("http") {
                return url;
            }
            // `generate_data_uri_from_uri`
            return match crate::fetch::fetch(&url) {
                Ok(fetched) => {
                    let media_type = match image_format(format, &url).as_deref() {
                        Some("svg") => "image/svg+xml".to_owned(),
                        Some(format) => format!("image/{format}"),
                        None => fetched
                            .media_type
                            .unwrap_or_else(|| "application/octet-stream".to_owned()),
                    };
                    format!("data:{media_type};base64,{}", base64_encode(&fetched.bytes))
                }
                Err(e) => {
                    eprintln!("WARNING: could not retrieve image data from URI: {url} ({e})");
                    url
                }
            };
        }
        let mimetype = match image_format(format, target).as_deref() {
            Some("svg") => "image/svg+xml".to_owned(),
            Some(format) => format!("image/{format}"),
            None => "application/octet-stream".to_owned(),
        };
        let base = self.doc_attr("docdir").unwrap_or(".");
        // `SafeMode::SAFE` (1) and above keep the path in the base directory
        let path = system_path(target, dir, base, level >= 1);
        match std::fs::read(&path) {
            Ok(bytes) => format!("data:{mimetype};base64,{}", base64_encode(&bytes)),
            Err(_) => format!("data:{mimetype};base64,"),
        }
    }

    fn audio(&self, block: &Block) -> String {
        let m = &block.metadata;
        let classes: Vec<String> = [Some("audioblock".to_owned()), self.role(block)]
            .into_iter()
            .flatten()
            .collect();
        let (start, end) = (m.attr("start"), m.attr("end"));
        let anchor = if start.is_some() || end.is_some() {
            format!(
                "#t={}{}",
                start.unwrap_or_default(),
                end.map_or(String::new(), |e| format!(",{e}"))
            )
        } else {
            String::new()
        };
        let src = self.media_uri(block, block.target.as_deref().unwrap_or_default());
        let flag = |o: &str, name: &str| {
            if m.has_option(o) {
                self.boolean(name)
            } else {
                String::new()
            }
        };
        format!(
            "<div{} class=\"{}\">\n{}<div class=\"content\">\n<audio src=\"{src}{anchor}\"{}{}{}>\nYour browser does not support the audio tag.\n</audio>\n</div>\n</div>",
            Self::id_attr(block),
            classes.join(" "),
            self.title_div(self.title(block)),
            flag("autoplay", "autoplay"),
            if m.has_option("nocontrols") {
                String::new()
            } else {
                self.boolean("controls")
            },
            flag("loop", "loop"),
        )
    }

    fn video(&self, block: &Block) -> String {
        let m = &block.metadata;
        let mut classes = vec!["videoblock".to_owned()];
        if let Some(float) = m.attr("float") {
            classes.push(float.to_owned());
        }
        if let Some(align) = m.attr("align") {
            classes.push(format!("text-{align}"));
        }
        if let Some(role) = self.role(block) {
            classes.push(role);
        }
        let head = format!(
            "<div{} class=\"{}\">{}\n<div class=\"content\">",
            Self::id_attr(block),
            classes.join(" "),
            self.title(block).map_or(String::new(), |t| format!(
                "\n<div class=\"title\">{t}</div>"
            ))
        );
        let width = m
            .attr("width")
            .map_or(String::new(), |w| format!(" width=\"{w}\""));
        let height = m
            .attr("height")
            .map_or(String::new(), |h| format!(" height=\"{h}\""));
        let target = block.target.as_deref().unwrap_or_default();
        let scheme = match self.attr(block, "asset-uri-scheme").unwrap_or("https") {
            "" => String::new(),
            s => format!("{s}:"),
        };
        let opt = |o: &str| m.has_option(o);
        let fullscreen = if opt("nofullscreen") {
            String::new()
        } else {
            self.boolean("allowfullscreen")
        };
        let body = match m.attr("poster") {
            Some("vimeo") => {
                let mut delimiter = Some('?');
                let mut param = |p: String| {
                    format!(
                        "{}{p}",
                        delimiter.take().map_or("&amp;".to_owned(), String::from)
                    )
                };
                let (target, hash) = match target.split_once('/') {
                    Some((t, h)) => (t, Some(h)),
                    None => (target, m.attr("hash")),
                };
                let mut src = format!("{scheme}//player.vimeo.com/video/{target}");
                if let Some(hash) = hash {
                    src.push_str(&param(format!("h={hash}")));
                }
                for (o, p) in [
                    ("autoplay", "autoplay=1"),
                    ("loop", "loop=1"),
                    ("muted", "muted=1"),
                ] {
                    if opt(o) {
                        src.push_str(&param(p.to_owned()));
                    }
                }
                if let Some(start) = m.attr("start") {
                    src.push_str(&format!("#at={start}"));
                }
                format!(
                    "<iframe{width}{height} src=\"{src}\" frameborder=\"0\"{fullscreen}></iframe>"
                )
            }
            Some("wistia") => {
                // the delimiters go to the parameters in the order Ruby works them out
                // (start, end behaviour, autoplay, muted), which isn't their order in the URL
                let mut delimiter = Some('?');
                let mut param = |on: bool, p: String| -> String {
                    if !on {
                        return String::new();
                    }
                    format!(
                        "{}{p}",
                        delimiter.take().map_or("&amp;".to_owned(), String::from)
                    )
                };
                let start = param(
                    m.attr("start").is_some(),
                    format!("time={}", m.attr("start").unwrap_or_default()),
                );
                let end_behavior = if opt("loop") {
                    param(true, "endVideoBehavior=loop".to_owned())
                } else {
                    param(opt("reset"), "endVideoBehavior=reset".to_owned())
                };
                let autoplay = param(opt("autoplay"), "autoPlay=true".to_owned());
                let muted = param(opt("muted"), "muted=true".to_owned());
                format!(
                    "<iframe{width}{height} src=\"{scheme}//fast.wistia.com/embed/iframe/{target}{start}{autoplay}{end_behavior}{muted}\" frameborder=\"0\"{fullscreen} class=\"wistia_embed\" name=\"wistia_embed\"></iframe>"
                )
            }
            Some("youtube") => {
                let mut params = format!("?rel={}", if opt("related") { 1 } else { 0 });
                if let Some(start) = m.attr("start") {
                    params.push_str(&format!("&amp;start={start}"));
                }
                if let Some(end) = m.attr("end") {
                    params.push_str(&format!("&amp;end={end}"));
                }
                for (o, p) in [
                    ("autoplay", "&amp;autoplay=1"),
                    ("loop", "&amp;loop=1"),
                    ("muted", "&amp;mute=1"),
                    ("nocontrols", "&amp;controls=0"),
                ] {
                    if opt(o) {
                        params.push_str(p);
                    }
                }
                let (mut target, list) = match target.split_once('/') {
                    Some((t, l)) => (t.to_owned(), Some(l.to_owned())),
                    None => (target.to_owned(), m.attr("list").map(str::to_owned)),
                };
                if let Some(list) = list {
                    params.push_str(&format!("&amp;list={list}"));
                } else {
                    let playlist = match target.split_once(',') {
                        Some((t, p)) => {
                            let p = p.to_owned();
                            target = t.to_owned();
                            Some(p)
                        }
                        None => m.attr("playlist").map(str::to_owned),
                    };
                    if let Some(playlist) = playlist {
                        params.push_str(&format!("&amp;playlist={target},{playlist}"));
                    } else if opt("loop") {
                        params.push_str(&format!("&amp;playlist={target}"));
                    }
                }
                if opt("nofullscreen") {
                    params.push_str("&amp;fs=0");
                }
                if opt("modest") {
                    params.push_str("&amp;modestbranding=1");
                }
                if let Some(theme) = m.attr("theme") {
                    params.push_str(&format!("&amp;theme={theme}"));
                }
                if let Some(lang) = m.attr("lang") {
                    params.push_str(&format!("&amp;hl={lang}"));
                }
                format!(
                    "<iframe{width}{height} src=\"{scheme}//www.youtube.com/embed/{target}{params}\" referrerpolicy=\"strict-origin-when-cross-origin\" frameborder=\"0\"{fullscreen}></iframe>"
                )
            }
            poster => {
                let poster = poster.filter(|p| !p.is_empty()).map_or(String::new(), |p| {
                    format!(" poster=\"{}\"", self.media_uri(block, p))
                });
                let preload = m
                    .attr("preload")
                    .filter(|p| !p.is_empty())
                    .map_or(String::new(), |p| format!(" preload=\"{p}\""));
                let (start, end) = (m.attr("start"), m.attr("end"));
                let anchor = if start.is_some() || end.is_some() {
                    format!(
                        "#t={}{}",
                        start.unwrap_or_default(),
                        end.map_or(String::new(), |e| format!(",{e}"))
                    )
                } else {
                    String::new()
                };
                let flag = |o: &str, name: &str| {
                    if opt(o) {
                        self.boolean(name)
                    } else {
                        String::new()
                    }
                };
                format!(
                    "<video src=\"{}{anchor}\"{width}{height}{poster}{}{}{}{}{}{preload}>\nYour browser does not support the video tag.\n</video>",
                    self.media_uri(block, target),
                    flag("autoplay", "autoplay"),
                    flag("muted", "muted"),
                    if opt("nocontrols") {
                        String::new()
                    } else {
                        self.boolean("controls")
                    },
                    flag("loop", "loop"),
                    flag("nopip", "disablepictureinpicture"),
                )
            }
        };
        format!("{head}\n{body}\n</div>\n</div>")
    }

    /// `convert_toc`: the table of contents where `toc::[]` is, with `toc-placement`
    /// (or `toc`) set to `macro`.
    fn toc_macro(&self, block: &Block) -> String {
        let placement = self.toc_settings().map(|(p, _, _)| p);
        let sectioned = self.doc_blocks.iter().any(|b| b.name == "section");
        if placement.as_deref() != Some("macro") || !sectioned {
            return "<!-- toc disabled -->".to_owned();
        }
        let (id_attr, title_id_attr) = match &block.id {
            Some(id) => (format!(" id=\"{id}\""), format!(" id=\"{id}title\"")),
            None => (" id=\"toc\"".to_owned(), " id=\"toctitle\"".to_owned()),
        };
        let title = self
            .title(block)
            .unwrap_or_else(|| self.doc_attr("toc-title").unwrap_or_default().to_owned());
        let levels = block
            .metadata
            .attr("levels")
            .map(|l| ruby_to_i(l).max(0) as usize);
        let role = self.role(block).unwrap_or_else(|| {
            self.toc_settings()
                .and_then(|(_, _, c)| c)
                .unwrap_or_else(|| "toc".to_owned())
        });
        format!(
            "<div{id_attr} class=\"{role}\">\n<div{title_id_attr} class=\"title\">{title}</div>\n{}\n</div>",
            self.outline(&self.doc_blocks, levels).unwrap_or_default()
        )
    }

    fn table(&self, block: &Block) -> String {
        let Content::Table(table) = &block.content else {
            return String::new();
        };
        let attr = |name: &str, default: &'static str, doc_name: &str| -> String {
            block
                .metadata
                .attr(name)
                .or_else(|| self.attr(block, doc_name))
                .unwrap_or(default)
                .to_owned()
        };
        let mut result = Vec::new();
        let mut frame = attr("frame", "all", "table-frame");
        if frame == "topbot" {
            frame = "ends".to_owned();
        }
        let mut classes = vec![
            "tableblock".to_owned(),
            format!("frame-{frame}"),
            format!("grid-{}", attr("grid", "all", "table-grid")),
        ];
        if let Some(stripes) = block
            .metadata
            .attr("stripes")
            .or_else(|| self.attr(block, "table-stripes"))
        {
            classes.push(format!("stripes-{stripes}"));
        }
        let autowidth = block.metadata.has_option("autowidth");
        let mut width_attribute = String::new();
        if autowidth && block.metadata.attr("width").is_none() {
            classes.push("fit-content".to_owned());
        } else {
            match block.metadata.attr("tablepcwidth") {
                Some("100") | None => classes.push("stretch".to_owned()),
                Some(w) => width_attribute = format!(" width=\"{w}%\""),
            }
        }
        if let Some(float) = block.metadata.attr("float") {
            classes.push(float.to_owned());
        }
        if let Some(role) = self.role(block) {
            classes.push(role);
        }
        result.push(format!(
            "<table{} class=\"{}\"{width_attribute}>",
            Self::id_attr(block),
            classes.join(" ")
        ));
        if let Some(title) = self.captioned_title(block) {
            result.push(format!("<caption class=\"title\">{title}</caption>"));
        }
        let rowcount = table.head.len() + table.body.len() + table.foot.len();
        if rowcount > 0 {
            result.push("<colgroup>".to_owned());
            for column in &table.columns {
                if autowidth || column.autowidth {
                    result.push(format!("<col{}>", self.slash));
                } else {
                    result.push(format!("<col width=\"{}%\"{}>", column.pcwidth, self.slash));
                }
            }
            result.push("</colgroup>".to_owned());
            for (tsec, rows) in [
                ("head", &table.head),
                ("body", &table.body),
                ("foot", &table.foot),
            ] {
                if rows.is_empty() {
                    continue;
                }
                result.push(format!("<t{tsec}>"));
                for row in rows {
                    result.push("<tr>".to_owned());
                    for cell in row {
                        let content = self.cell_content(cell, tsec == "head");
                        let tag = if tsec == "head" || cell.style == Some('h') {
                            "th"
                        } else {
                            "td"
                        };
                        let colspan = cell
                            .colspan
                            .map_or(String::new(), |n| format!(" colspan=\"{n}\""));
                        let rowspan = cell
                            .rowspan
                            .map_or(String::new(), |n| format!(" rowspan=\"{n}\""));
                        let cellbgcolor = cell.bgcolor.as_ref().map_or(String::new(), |c| {
                            format!(" style=\"background-color: {c};\"")
                        });
                        result.push(format!(
                            "<{tag} class=\"tableblock halign-{} valign-{}\"{colspan}{rowspan}{cellbgcolor}>{content}</{tag}>",
                            cell.halign, cell.valign
                        ));
                    }
                    result.push("</tr>".to_owned());
                }
                result.push(format!("</t{tsec}>"));
            }
        }
        result.push("</table>".to_owned());
        result.join(LF)
    }

    /// The content of a cell (`cell.text` in the head, `cell.content` elsewhere).
    fn cell_content(&self, cell: &model::Cell, head: bool) -> String {
        use model::CellContent;
        let quote = |text: String| -> String {
            match cell.style {
                Some('e') => format!("<em>{text}</em>"),
                Some('m') => format!("<code>{text}</code>"),
                Some('s') => format!("<strong>{text}</strong>"),
                _ => text,
            }
        };
        match &cell.content {
            CellContent::Text(text) => {
                let text = self.inlines(text);
                if head {
                    text
                } else if text.is_empty() {
                    String::new()
                } else {
                    format!("<p class=\"tableblock\">{}</p>", quote(text))
                }
            }
            // `@inner_document.convert`: the cell's document, embedded, with its attributes
            CellContent::Document(doc) => {
                let html = match &doc.nested {
                    Some(nested) => self.nested(&nested.0, &doc.blocks).embedded(doc),
                    None => self.blocks(&doc.blocks),
                };
                format!("<div class=\"content\">{html}</div>")
            }
            CellContent::Literal(text) => {
                let before = self.verbatim.replace(true);
                let text = self.inlines(text);
                self.verbatim.set(before);
                format!("<div class=\"literal\"><pre>{text}</pre></div>")
            }
            CellContent::Paragraphs(paragraphs) => {
                if head {
                    return paragraphs
                        .iter()
                        .map(|p| self.inlines(p))
                        .collect::<Vec<_>>()
                        .join("\n\n");
                }
                if paragraphs.is_empty() {
                    return String::new();
                }
                let rendered: Vec<String> = paragraphs.iter().map(|p| self.inlines(p)).collect();
                if rendered.len() == 1 && rendered[0].is_empty() {
                    return String::new();
                }
                let paragraphs: Vec<String> = rendered.into_iter().map(quote).collect();
                format!(
                    "<p class=\"tableblock\">{}</p>",
                    paragraphs.join("</p>\n<p class=\"tableblock\">")
                )
            }
        }
    }

    fn list_title(&self, block: &Block) -> Option<String> {
        self.title(block)
            .map(|t| format!("<div class=\"title\">{t}</div>"))
    }

    fn items(block: &Block) -> &[ListItem] {
        match &block.content {
            Content::Items(items) => items,
            _ => &[],
        }
    }

    /// The text of an item.
    fn item_text(&self, item: &ListItem) -> String {
        let Some(principal) = &item.principal else {
            return String::new();
        };
        let offset = item.location.map_or(0, |l| l.0);
        let on = self.attr_at("hardbreaks-option", offset).is_some()
            || self.attr_at("hardbreaks", offset).is_some();
        let before = self.hardbreaks.replace(on);
        let out = self.inlines(principal);
        self.hardbreaks.set(before);
        out
    }

    fn ulist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        let checklist = block.metadata.has_option("checklist");
        let mut div_classes: Vec<String> = [Some("ulist".to_owned()), block.style.clone()]
            .into_iter()
            .flatten()
            .collect();
        if checklist {
            div_classes.insert(1, "checklist".to_owned());
        }
        if let Some(role) = self.role(block) {
            div_classes.push(role);
        }
        let (checked, unchecked, ul_class) = if checklist {
            let (c, u) = if block.metadata.has_option("interactive") {
                (
                    if self.xml {
                        "<input type=\"checkbox\" data-item-complete=\"1\" checked=\"checked\"/> "
                    } else {
                        "<input type=\"checkbox\" data-item-complete=\"1\" checked> "
                    },
                    if self.xml {
                        "<input type=\"checkbox\" data-item-complete=\"0\"/> "
                    } else {
                        "<input type=\"checkbox\" data-item-complete=\"0\"> "
                    },
                )
            } else if self.attr(block, "icons") == Some("font") {
                (
                    "<i class=\"fa fa-check-square-o\"></i> ",
                    "<i class=\"fa fa-square-o\"></i> ",
                )
            } else {
                ("\u{2713} ", "\u{274f} ")
            };
            (c, u, " class=\"checklist\"".to_owned())
        } else {
            ("", "", class_attr(&block.style))
        };
        result.push(format!(
            "<div{} class=\"{}\">",
            Self::id_attr(block),
            div_classes.join(" ")
        ));
        result.extend(self.list_title(block));
        result.push(format!("<ul{ul_class}>"));
        for item in Self::items(block) {
            result.push("<li>".to_owned());
            let marker = if checklist && item.metadata.attr("checkbox").is_some() {
                if item.metadata.attr("checked").is_some() {
                    checked
                } else {
                    unchecked
                }
            } else {
                ""
            };
            result.push(format!("<p>{marker}{}</p>", self.item_text(item)));
            if !item.blocks.is_empty() {
                result.push(self.blocks(&item.blocks));
            }
            result.push("</li>".to_owned());
        }
        result.push("</ul>".to_owned());
        result.push("</div>".to_owned());
        result.join(LF)
    }

    /// The style of an ordered list: its own, or the one its marker implies.
    fn olist_style(block: &Block) -> String {
        if let Some(style) = &block.style {
            return style.clone();
        }
        let marker = block.marker.as_deref().unwrap_or("1.");
        const DEPTH: [&str; 5] = [
            "arabic",
            "loweralpha",
            "lowerroman",
            "upperalpha",
            "upperroman",
        ];
        if marker.chars().all(|c| c == '.') {
            return DEPTH[(marker.len().max(1) - 1) % 5].to_owned();
        }
        let body = marker.trim_end_matches(['.', ')']);
        let first = body.chars().next().unwrap_or('1');
        if marker.ends_with(')') {
            if first.is_ascii_uppercase() {
                "upperroman".to_owned()
            } else {
                "lowerroman".to_owned()
            }
        } else if first.is_ascii_digit() {
            "arabic".to_owned()
        } else if first.is_ascii_uppercase() {
            "upperalpha".to_owned()
        } else {
            "loweralpha".to_owned()
        }
    }

    fn olist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        let style = Self::olist_style(block);
        let classes: Vec<String> = [
            Some("olist".to_owned()),
            Some(style.clone()),
            self.role(block),
        ]
        .into_iter()
        .flatten()
        .collect();
        result.push(format!(
            "<div{} class=\"{}\">",
            Self::id_attr(block),
            classes.join(" ")
        ));
        result.extend(self.list_title(block));
        let keyword = match style.as_str() {
            "loweralpha" => Some("a"),
            "lowerroman" => Some("i"),
            "upperalpha" => Some("A"),
            "upperroman" => Some("I"),
            _ => None,
        };
        let type_attr = keyword.map_or(String::new(), |k| format!(" type=\"{k}\""));
        let start = block
            .metadata
            .attr("start")
            .map_or(String::new(), |s| format!(" start=\"{s}\""));
        let reversed = if block.metadata.has_option("reversed") {
            &self.boolean("reversed")
        } else {
            ""
        };
        result.push(format!(
            "<ol class=\"{style}\"{type_attr}{start}{reversed}>"
        ));
        for item in Self::items(block) {
            result.push("<li>".to_owned());
            result.push(format!("<p>{}</p>", self.item_text(item)));
            if !item.blocks.is_empty() {
                result.push(self.blocks(&item.blocks));
            }
            result.push("</li>".to_owned());
        }
        result.push("</ol>".to_owned());
        result.push("</div>".to_owned());
        result.join(LF)
    }

    fn colist(&self, block: &Block) -> String {
        let slash = self.slash;
        let mut result = Vec::new();
        let classes: Vec<String> = [
            Some("colist".to_owned()),
            Some(block.style.clone().unwrap_or_else(|| "arabic".to_owned())),
            self.role(block),
        ]
        .into_iter()
        .flatten()
        .collect();
        result.push(format!(
            "<div{} class=\"{}\">",
            Self::id_attr(block),
            classes.join(" ")
        ));
        result.extend(self.list_title(block));
        let icons = self.attr(block, "icons");
        let items = Self::items(block);
        let blocks_of = |item: &ListItem| {
            if item.blocks.is_empty() {
                String::new()
            } else {
                format!("\n{}", self.blocks(&item.blocks))
            }
        };
        if let Some(icons) = icons {
            result.push("<table>".to_owned());
            for (k, item) in items.iter().enumerate() {
                let num = k + 1;
                let label = if icons == "font" {
                    format!("<i class=\"conum\" data-value=\"{num}\"></i><b>{num}</b>")
                } else {
                    format!(
                        "<img src=\"{}\" alt=\"{num}\"{slash}>",
                        self.icon_uri(block, &format!("callouts/{num}"))
                    )
                };
                result.push(format!(
                    "<tr>\n<td>{label}</td>\n<td>{}{}</td>\n</tr>",
                    self.item_text(item),
                    blocks_of(item)
                ));
            }
            result.push("</table>".to_owned());
        } else {
            result.push("<ol>".to_owned());
            for item in items {
                result.push(format!(
                    "<li>\n<p>{}</p>{}\n</li>",
                    self.item_text(item),
                    blocks_of(item)
                ));
            }
            result.push("</ol>".to_owned());
        }
        result.push("</div>".to_owned());
        result.join(LF)
    }

    fn dlist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        let style = block.style.as_deref();
        let classes: Vec<String> = match style {
            Some("qanda") => vec![
                Some("qlist".to_owned()),
                Some("qanda".to_owned()),
                self.role(block),
            ],
            Some("horizontal") => vec![Some("hdlist".to_owned()), self.role(block)],
            _ => vec![
                Some("dlist".to_owned()),
                style.map(str::to_owned),
                self.role(block),
            ],
        }
        .into_iter()
        .flatten()
        .collect();
        result.push(format!(
            "<div{} class=\"{}\">",
            Self::id_attr(block),
            classes.join(" ")
        ));
        result.extend(self.list_title(block));
        let items = Self::items(block);
        // `dd.text?`: it has text, even if the substitutions leave nothing of it
        let has_text = |item: &ListItem| item.principal.is_some();
        let dd = |result: &mut Vec<String>, item: &ListItem| {
            if has_text(item) {
                result.push(format!("<p>{}</p>", self.item_text(item)));
            }
            if !item.blocks.is_empty() {
                result.push(self.blocks(&item.blocks));
            }
        };
        match style {
            Some("qanda") => {
                result.push("<ol>".to_owned());
                for item in items {
                    result.push("<li>".to_owned());
                    for term in &item.terms {
                        result.push(format!("<p><em>{}</em></p>", self.inlines(term)));
                    }
                    dd(&mut result, item);
                    result.push("</li>".to_owned());
                }
                result.push("</ol>".to_owned());
            }
            Some("horizontal") => {
                result.push("<table>".to_owned());
                let labelwidth = self.attr(block, "labelwidth");
                let itemwidth = self.attr(block, "itemwidth");
                if labelwidth.is_some() || itemwidth.is_some() {
                    result.push("<colgroup>".to_owned());
                    for width in [labelwidth, itemwidth] {
                        let attr = width.map_or(String::new(), |w| {
                            format!(" width=\"{}%\"", w.strip_suffix('%').unwrap_or(w))
                        });
                        result.push(format!("<col{attr}{}>", self.slash));
                    }
                    result.push("</colgroup>".to_owned());
                }
                let strong = if block.metadata.has_option("strong") {
                    " strong"
                } else {
                    ""
                };
                for item in items {
                    result.push("<tr>".to_owned());
                    result.push(format!("<td class=\"hdlist1{strong}\">"));
                    for (k, term) in item.terms.iter().enumerate() {
                        if k > 0 {
                            result.push(format!("<br{}>", self.slash));
                        }
                        result.push(self.inlines(term));
                    }
                    result.push("</td>".to_owned());
                    result.push("<td class=\"hdlist2\">".to_owned());
                    dd(&mut result, item);
                    result.push("</td>".to_owned());
                    result.push("</tr>".to_owned());
                }
                result.push("</table>".to_owned());
            }
            _ => {
                result.push("<dl>".to_owned());
                let dt_class = if style.is_some() {
                    ""
                } else {
                    " class=\"hdlist1\""
                };
                for item in items {
                    for term in &item.terms {
                        result.push(format!("<dt{dt_class}>{}</dt>", self.inlines(term)));
                    }
                    if !has_text(item) && item.blocks.is_empty() {
                        continue;
                    }
                    result.push("<dd>".to_owned());
                    dd(&mut result, item);
                    result.push("</dd>".to_owned());
                }
                result.push("</dl>".to_owned());
            }
        }
        result.push("</div>".to_owned());
        result.join(LF)
    }

    // ---------------------------------------------------------------------------------
    // Inlines
    // ---------------------------------------------------------------------------------

    fn inlines(&self, inlines: &[Inline]) -> String {
        let mut out = String::new();
        for inline in inlines {
            self.inline(&mut out, inline);
        }
        out
    }

    fn inline(&self, out: &mut String, inline: &Inline) {
        let slash = self.slash;
        if self.docbook && !matches!(inline, Inline::Text { .. }) {
            out.push_str(&self.db_inline(inline));
            return;
        }
        if self.epub.is_some() && !matches!(inline, Inline::Text { .. }) {
            out.push_str(&self.ep_inline(inline));
            return;
        }
        match inline {
            // a concealed index term shows nothing
            Inline::IndexTerms { .. } => {}
            Inline::Text { value, raw, .. } => {
                if *raw {
                    out.push_str(&asciidocrs_parser::subs::unmark(value));
                } else if self.unescaped.get() {
                    out.push_str(value);
                } else if self.hardbreaks.get() && value.contains('\n') {
                    for (k, line) in value.split('\n').enumerate() {
                        if k > 0 {
                            let br = self.line_break();
                            if !out.ends_with(br) {
                                out.push_str(br);
                            }
                            out.push('\n');
                        }
                        escape_text_into(out, line);
                    }
                } else if self.verbatim.get() {
                    escape_into(out, value);
                } else {
                    escape_text_into(out, value);
                }
            }
            Inline::Span {
                variant,
                attrlist,
                inlines,
                ..
            } => {
                let text = self.inlines(inlines);
                let (open, close, tag) = match variant {
                    SpanVariant::Strong => ("<strong>", "</strong>", true),
                    SpanVariant::Emphasis => ("<em>", "</em>", true),
                    SpanVariant::Code => ("<code>", "</code>", true),
                    SpanVariant::Mark if attrlist.is_some() => ("", "", false),
                    SpanVariant::Mark => ("<mark>", "</mark>", true),
                    SpanVariant::Superscript => ("<sup>", "</sup>", true),
                    SpanVariant::Subscript => ("<sub>", "</sub>", true),
                    SpanVariant::DoubleQuoted => ("\u{201c}", "\u{201d}", false),
                    SpanVariant::SingleQuoted => ("\u{2018}", "\u{2019}", false),
                };
                let (id, role) = attrlist
                    .as_deref()
                    .map(quoted_text_attributes)
                    .unwrap_or_default();
                let class = class_attr(&role);
                match (id, tag) {
                    (Some(id), true) => out.push_str(&format!(
                        "{} id=\"{id}\"{class}>{text}{close}",
                        &open[..open.len() - 1]
                    )),
                    (Some(id), false) => out.push_str(&format!(
                        "<span id=\"{id}\"{class}>{open}{text}{close}</span>"
                    )),
                    (None, true) if role.is_some() => {
                        out.push_str(&format!("{}{class}>{text}{close}", &open[..open.len() - 1]))
                    }
                    (None, false) if role.is_some() => {
                        out.push_str(&format!("<span{class}>{open}{text}{close}</span>"))
                    }
                    _ => out.push_str(&format!("{open}{text}{close}")),
                }
            }
            Inline::Ref {
                variant: RefVariant::Link,
                target,
                inlines,
                attributes,
                ..
            } => {
                let get = |k: &str| attributes.get(k);
                let mut attrs = String::new();
                if let Some(id) = get("id") {
                    attrs.push_str(&format!(" id=\"{id}\""));
                }
                if let Some(role) = get("role") {
                    attrs.push_str(&format!(" class=\"{role}\""));
                }
                if let Some(title) = get("title") {
                    attrs.push_str(&format!(" title=\"{title}\""));
                }
                let options: Vec<String> = get("opts")
                    .or(get("options"))
                    .map(|o| o.split(',').map(|s| s.trim().to_owned()).collect())
                    .unwrap_or_default();
                attrs.push_str(&link_constraint_attrs(attributes, &options));
                out.push_str(&format!(
                    "<a href=\"{}\"{attrs}>{}</a>",
                    escape_attr(target),
                    self.inlines(inlines)
                ));
            }
            Inline::Ref {
                variant: RefVariant::Xref,
                target,
                inlines,
                xref,
                attributes,
                location,
            } => {
                let style = self.xrefstyle(attributes, *location);
                out.push_str(&self.xref(target, xref.as_ref(), inlines, attributes, style));
            }
            Inline::Pass {
                name,
                monospace,
                inlines,
                location,
            } => {
                let text = self.inlines(inlines);
                let offset = location.map_or(0, |l| l.0);
                let (open, close) = match name.as_deref() {
                    Some("latexmath:") => ("\\(", "\\)"),
                    Some("asciimath:") => ("\\$", "\\$"),
                    Some("stem:") => match self.attr_at("stem", offset) {
                        Some("latexmath" | "latex" | "tex") => ("\\(", "\\)"),
                        _ => ("\\$", "\\$"),
                    },
                    _ if *monospace => ("<code>", "</code>"),
                    _ => ("", ""),
                };
                out.push_str(&format!("{open}{text}{close}"));
            }
            Inline::Footnote {
                id,
                reference,
                unresolved,
                inlines,
                location,
            } => {
                // a footnote converted again (a title in the outline and in its section)
                // keeps its number, as Asciidoctor converts a title once
                if let Some(loc) = location
                    && let Some(html) = self.converted_footnotes.borrow().get(loc)
                {
                    out.push_str(html);
                    return;
                }
                let html = self.footnote(id.as_deref(), *reference, *unresolved, inlines);
                if let Some(loc) = location {
                    self.converted_footnotes
                        .borrow_mut()
                        .insert(*loc, html.clone());
                }
                out.push_str(&html);
            }
            Inline::Image {
                icon,
                target,
                attributes,
                alt,
                ..
            } => out.push_str(&self.inline_image(*icon, target, attributes, alt)),
            Inline::IndexTerm { inlines, .. } => out.push_str(&self.inlines(inlines)),
            Inline::Kbd { keys, .. } => {
                let keys: Vec<String> = keys.iter().map(|k| escape(k)).collect();
                if keys.len() == 1 {
                    out.push_str(&format!("<kbd>{}</kbd>", keys[0]));
                } else {
                    out.push_str(&format!(
                        "<span class=\"keyseq\"><kbd>{}</kbd></span>",
                        keys.join("</kbd>+<kbd>")
                    ));
                }
            }
            Inline::Button { inlines } => out.push_str(&format!(
                "<b class=\"button\">{}</b>",
                self.inlines(inlines)
            )),
            Inline::Menu { items, .. } => out.push_str(&self.menu(items)),
            Inline::Anchor {
                id,
                reftext,
                bibliography,
                ..
            } => {
                out.push_str(&format!("<a id=\"{id}\"></a>"));
                if *bibliography {
                    out.push('[');
                    escape_into(out, reftext.as_ref().unwrap_or(id));
                    out.push(']');
                }
            }
            Inline::Break { .. } => out.push_str(self.line_break()),
            Inline::Callout { number, guard, .. } => {
                let icons = self.doc_attr("icons");
                match icons {
                    Some("font") => out.push_str(&format!(
                        "<i class=\"conum\" data-value=\"{number}\"></i><b>({number})</b>"
                    )),
                    Some(_) => {
                        let dir = self.doc_attr("iconsdir").unwrap_or("./images/icons");
                        let ext = self.doc_attr("icontype").unwrap_or("png");
                        out.push_str(&format!(
                            "<img src=\"{dir}/callouts/{number}.{ext}\" alt=\"{number}\"{slash}>"
                        ))
                    }
                    None if guard == "<!--" => {
                        out.push_str(&format!("&lt;!--<b class=\"conum\">({number})</b>--&gt;"))
                    }
                    None => {
                        escape_into(out, guard);
                        out.push_str(&format!("<b class=\"conum\">({number})</b>"));
                    }
                }
            }
        }
    }

    /// A hard line break.
    fn line_break(&self) -> &'static str {
        match (self.docbook, self.xml) {
            (true, _) => "<?asciidoc-br?>",
            (_, true) => "<br/>",
            _ => "<br>",
        }
    }

    /// Whether a document, by its path without extension, is this one, or included in it.
    fn is_this_document(&self, path: &str) -> bool {
        self.doc_attr("docname") == Some(path) || self.included.includes(path)
    }

    /// The address of a reference to another document at `path`, and that of its file.
    fn xref_file(&self, xref: &model::XrefTarget, path: &str) -> (String, String) {
        let suffix = if xref.src2src {
            self.doc_attr("relfilesuffix")
                .or(self.doc_attr("outfilesuffix"))
                .unwrap_or(".html")
        } else {
            ""
        };
        let file = format!(
            "{}{path}{suffix}",
            self.doc_attr("relfileprefix").unwrap_or_default()
        );
        let href = match &xref.fragment {
            Some(f) => format!("{file}#{f}"),
            None => file.clone(),
        };
        (href, file)
    }

    /// The id a fragment names: itself, or that of the section or block with this title
    /// (`Document#resolve_id`).
    fn resolve_fragment(&self, fragment: String) -> String {
        if !self.refs.borrow().contains_key(&fragment)
            && (fragment.contains(' ') || fragment.to_lowercase() != fragment)
            && let Some(id) = self.title_ids.borrow().get(&fragment).cloned()
        {
            id
        } else {
            fragment
        }
    }

    /// `icon_uri` of an inline icon.
    fn inline_icon_uri(&self, target: &str) -> String {
        let dir = self.doc_attr("iconsdir").map_or_else(
            || match self.doc_attr("imagesdir").unwrap_or_default() {
                "" => "./images/icons".to_owned(),
                d => format!("{d}/icons"),
            },
            str::to_owned,
        );
        let ext = self.doc_attr("icontype").unwrap_or("png");
        self.asset_uri(&format!("{target}.{ext}"), &dir, None)
    }

    /// A cross reference: its text, or that of its target (`xreftext`), or `[id]`.
    fn xref(
        &self,
        target: &str,
        xref: Option<&model::XrefTarget>,
        inlines: &[Inline],
        attributes: &std::collections::BTreeMap<String, String>,
        style: Option<&str>,
    ) -> String {
        let class = attributes
            .get("role")
            .map_or(String::new(), |r| format!(" class=\"{r}\""));
        let mut fragment = target.to_owned();
        if let Some(x) = xref
            && let Some(path) = &x.path
        {
            let this_doc = x.src2src && self.is_this_document(path);
            if this_doc {
                fragment = x.fragment.clone().unwrap_or_default();
                if fragment.is_empty() {
                    // the document itself: its reference text or title (`Document#xreftext`)
                    let text = if inlines.is_empty() {
                        self.document_xreftext()
                            .unwrap_or_else(|| "[^top]".to_owned())
                    } else {
                        self.inlines(inlines)
                    };
                    return format!("<a href=\"#\"{class}>{text}</a>");
                }
            } else {
                let (href, file) = self.xref_file(x, path);
                let text = if inlines.is_empty() {
                    file
                } else {
                    self.inlines(inlines)
                };
                let options: Vec<String> = attributes
                    .get("opts")
                    .or(attributes.get("options"))
                    .map(|o| o.split(',').map(|s| s.trim().to_owned()).collect())
                    .unwrap_or_default();
                let constraints = link_constraint_attrs(attributes, &options);
                return format!("<a href=\"{href}\"{class}{constraints}>{text}</a>");
            }
        }
        let fragment = self.resolve_fragment(fragment);
        let fragment = fragment.as_str();
        if fragment.is_empty() {
            // the top of the document: its reference text or title (`Document#xreftext`)
            let text = if inlines.is_empty() {
                self.document_xreftext()
                    .unwrap_or_else(|| "[^top]".to_owned())
            } else {
                self.inlines(inlines)
            };
            return format!("<a href=\"#\"{class}>{text}</a>");
        }
        let text = if !inlines.is_empty() {
            self.inlines(inlines)
        } else {
            let reftext = self.refs.borrow().get(fragment).cloned();
            match reftext {
                Some(Some(reftext)) if !self.resolving_xref.get() => {
                    self.resolving_xref.set(true);
                    let text = self.reference_text(reftext, style);
                    self.resolving_xref.set(false);
                    if text.contains("<a") {
                        drop_anchors(&text)
                    } else {
                        text
                    }
                }
                _ => format!("[{fragment}]"),
            }
        };
        format!("<a href=\"#{fragment}\"{class}>{text}</a>")
    }

    /// `xrefstyle`: the attribute of a cross reference, else the document's.
    fn xrefstyle<'a>(
        &'a self,
        attributes: &'a std::collections::BTreeMap<String, String>,
        location: Option<model::Loc>,
    ) -> Option<&'a str> {
        attributes
            .get("xrefstyle")
            .map(String::as_str)
            .or_else(|| self.attr_at("xrefstyle", location?.0))
    }

    /// `xreftext`: what a reference with no text of its own shows.
    fn reference_text(&self, reftext: RefText, style: Option<&str>) -> String {
        match reftext {
            RefText::Written(text) => escape(&text),
            RefText::Title(title, key, numbering) => {
                let title = self.title_html(&title, key);
                let (Some(style), Some(numbering)) = (style, numbering) else {
                    return title;
                };
                let mark = Inline::Text {
                    value: TITLE_MARK.to_owned(),
                    raw: true,
                    location: None,
                };
                let label = numbering.text(style, vec![mark], |name| {
                    self.doc_attr(name).map(str::to_owned)
                });
                self.inlines(&label).replace(TITLE_MARK, &title)
            }
        }
    }

    /// `Document#xreftext`: its reference text, else its title.
    fn document_xreftext(&self) -> Option<String> {
        let header = self.doc_header.as_ref()?;
        match &header.reftext {
            Some(reftext) if !reftext.is_empty() => Some(escape(reftext)),
            _ => (!header.title.is_empty()).then(|| self.inlines(&header.title)),
        }
    }

    fn footnote(
        &self,
        id: Option<&str>,
        reference: bool,
        unresolved: bool,
        inlines: &[Inline],
    ) -> String {
        if unresolved {
            return format!(
                "<sup class=\"footnoteref red\" title=\"Unresolved footnote reference.\">[{}]</sup>",
                escape(id.unwrap_or_default())
            );
        }
        if reference
            && let Some(index) = id.and_then(|id| self.footnote_ids.borrow().get(id).copied())
        {
            return format!(
                "<sup class=\"footnoteref\">[<a class=\"footnote\" href=\"#_footnotedef_{index}\" title=\"View footnote.\">{index}</a>]</sup>"
            );
        }
        let text = self.inlines(inlines);
        let index = self.footnote_number.get() + 1;
        self.footnote_number.set(index);
        self.footnotes
            .borrow_mut()
            .push((index, id.map(str::to_owned), text));
        if let Some(id) = id {
            self.footnote_ids.borrow_mut().insert(id.to_owned(), index);
        }
        let id_attr = id.map_or(String::new(), |id| format!(" id=\"_footnote_{id}\""));
        format!(
            "<sup class=\"footnote\"{id_attr}>[<a id=\"_footnoteref_{index}\" class=\"footnote\" href=\"#_footnotedef_{index}\" title=\"View footnote.\">{index}</a>]</sup>"
        )
    }

    fn inline_image(
        &self,
        icon: bool,
        target: &str,
        attributes: &std::collections::BTreeMap<String, String>,
        alt: &[Inline],
    ) -> String {
        let slash = self.slash;
        let alt = self.inlines(alt);
        let get = |k: &str| attributes.get(k).map(String::as_str);
        let mut attrs = String::new();
        for k in ["width", "height", "title"] {
            if let Some(v) = get(k) {
                attrs.push_str(&format!(" {k}=\"{v}\""));
            }
        }
        let mut src = String::new();
        let mut img = if icon {
            match self.doc_attr("icons") {
                Some("font") => {
                    let mut class = format!("fa fa-{target}");
                    if let Some(size) = get("size") {
                        class.push_str(&format!(" fa-{size}"));
                    }
                    if let Some(flip) = get("flip") {
                        class.push_str(&format!(" fa-flip-{flip}"));
                    } else if let Some(rotate) = get("rotate") {
                        class.push_str(&format!(" fa-rotate-{rotate}"));
                    }
                    let title = get("title").map_or(String::new(), |t| format!(" title=\"{t}\""));
                    format!("<i class=\"{class}\"{title}></i>")
                }
                Some(_) => {
                    src = self.inline_icon_uri(target);
                    format!(
                        "<img src=\"{src}\" alt=\"{}\"{attrs}{slash}>",
                        encode_attribute_value(&alt)
                    )
                }
                None => format!("[{alt}&#93;"),
            }
        } else {
            let dir = get("imagesdir")
                .or_else(|| self.doc_attr("imagesdir"))
                .unwrap_or_default();
            src = self.asset_uri(target, dir, get("format"));
            let options: Vec<&str> = get("opts")
                .or(get("options"))
                .map(|o| o.split(',').map(str::trim).collect())
                .unwrap_or_default();
            let img = format!(
                "<img src=\"{src}\" alt=\"{}\"{attrs}{slash}>",
                encode_attribute_value(&alt)
            );
            if image_format(get("format"), &src).as_deref() != Some("svg") {
                img
            } else if options.contains(&"inline") {
                self.read_svg(&src, get("width"), get("height"))
                    .unwrap_or_else(|| format!("<span class=\"alt\">{alt}</span>"))
            } else if options.contains(&"interactive") {
                let fallback = match get("fallback") {
                    Some(f) => format!(
                        "<img src=\"{}\" alt=\"{}\"{attrs}{slash}>",
                        self.asset_uri(f, dir, get("format")),
                        encode_attribute_value(&alt)
                    ),
                    None => format!("<span class=\"alt\">{alt}</span>"),
                };
                format!("<object type=\"image/svg+xml\" data=\"{src}\"{attrs}>{fallback}</object>")
            } else {
                img
            }
        };
        if let Some(link) = get("link") {
            let href = if link == "self" { src.as_str() } else { link };
            let options: Vec<String> = get("opts")
                .or(get("options"))
                .map(|o| o.split(',').map(|s| s.trim().to_owned()).collect())
                .unwrap_or_default();
            img = format!(
                "<a class=\"image\" href=\"{href}\"{}>{img}</a>",
                link_constraint_attrs(attributes, &options)
            );
        }
        let id_attr = get("id").map_or(String::new(), |id| format!(" id=\"{id}\""));
        let mut class = if icon { "icon" } else { "image" }.to_owned();
        if let Some(float) = get("float") {
            class.push_str(&format!(" {float}"));
        }
        if let Some(role) = get("role") {
            class.push_str(&format!(" {role}"));
        }
        format!("<span{id_attr} class=\"{class}\">{img}</span>")
    }

    fn menu(&self, items: &[Vec<Inline>]) -> String {
        let caret = if self.doc_attr("icons") == Some("font") {
            "&#160;<i class=\"fa fa-angle-right caret\"></i> "
        } else {
            "&#160;<b class=\"caret\">\u{203a}</b> "
        };
        // each item converted (it may hold a macro, an icon)
        let path: Vec<String> = items.iter().map(|i| self.inlines(i)).collect();
        match path.as_slice() {
            [] => String::new(),
            [menu] => format!("<b class=\"menuref\">{menu}</b>"),
            [menu, item] => format!(
                "<span class=\"menuseq\"><b class=\"menu\">{menu}</b>{caret}<b class=\"menuitem\">{item}</b></span>"
            ),
            [menu, submenus @ .., item] => format!(
                "<span class=\"menuseq\"><b class=\"menu\">{menu}</b>{caret}<b class=\"submenu\">{}</b>{caret}<b class=\"menuitem\">{item}</b></span>",
                submenus.join(&format!("</b>{caret}<b class=\"submenu\">"))
            ),
        }
    }
}

pub mod docbook5;
mod document;
pub mod epub3;
pub mod xrefstyle;
pub(crate) use document::DEFAULT_STYLESHEET;

/// An anchor that starts a term without reference text of its own has the rest of the term as
/// its reference text (`LeadingInlineAnchorRx`; not one that starts the text of a list item);
/// it comes first, so that [`collect_anchors`] doesn't give it none.
fn leading_anchor(inlines: &[Inline], out: &mut Vec<(String, Option<String>)>) {
    if let Some((
        Inline::Anchor {
            id,
            reftext: None,
            bibliography: false,
            ..
        },
        rest,
    )) = inlines.split_first()
    {
        let text = model::plain_text(rest);
        out.push((id.clone(), Some(text.trim_start().to_owned())));
    }
}

/// Collects the inline anchors of a text, with their reference texts.
fn collect_anchors(inlines: &[Inline], out: &mut Vec<(String, Option<String>)>) {
    for inline in inlines {
        match inline {
            // a bibliography entry is referred to as `[reftext]` or `[id]`
            Inline::Anchor {
                id,
                reftext,
                bibliography: true,
                ..
            } => out.push((
                id.clone(),
                Some(format!("[{}]", reftext.as_ref().unwrap_or(id))),
            )),
            Inline::Anchor { id, reftext, .. } => out.push((id.clone(), reftext.clone())),
            Inline::Span { inlines, .. }
            | Inline::Ref { inlines, .. }
            | Inline::Pass { inlines, .. }
            | Inline::Footnote { inlines, .. }
            | Inline::IndexTerm { inlines, .. }
            | Inline::Button { inlines } => collect_anchors(inlines, out),
            _ => {}
        }
    }
}

/// `parse_quoted_text_attributes`: the id and role of `[#id.role]` (or `[role]`).
pub fn quoted_text_attributes(list: &str) -> (Option<String>, Option<String>) {
    let list = list.split(',').next().unwrap_or_default().trim();
    if list.is_empty() {
        return (None, None);
    }
    if !list.starts_with(['.', '#']) {
        return (None, Some(list.to_owned()));
    }
    let roles = |s: &str| s.replace('.', " ").trim_start().to_owned();
    let (before, after) = list.split_once('#').unwrap_or((list, ""));
    if after.is_empty() {
        return (None, (before.len() > 1).then(|| roles(before)));
    }
    let (id, rest) = after.split_once('.').unwrap_or((after, ""));
    let id = (!id.is_empty()).then(|| id.to_owned());
    let role = if rest.is_empty() {
        (before.len() > 1).then(|| roles(before))
    } else if before.len() > 1 {
        Some(format!("{} {}", roles(before), rest.replace('.', " ")))
    } else {
        Some(rest.replace('.', " "))
    };
    (id, role)
}

/// ` class="..."`, or nothing.
fn class_attr(class: &Option<String>) -> String {
    class
        .as_ref()
        .map_or(String::new(), |c| format!(" class=\"{c}\""))
}

/// `append_link_constraint_attrs`: ` target="..." rel="..."`.
fn link_constraint_attrs(
    attributes: &std::collections::BTreeMap<String, String>,
    options: &[String],
) -> String {
    let nofollow = options.iter().any(|o| o == "nofollow");
    let mut out = String::new();
    if let Some(window) = attributes.get("window") {
        out.push_str(&format!(" target=\"{window}\""));
        if window == "_blank" || options.iter().any(|o| o == "noopener") {
            out.push_str(if nofollow {
                " rel=\"nofollow noopener\""
            } else {
                " rel=\"noopener\""
            });
        }
    } else if nofollow {
        out.push_str(" rel=\"nofollow\"");
    }
    out
}

/// `encode_attribute_value`.
fn encode_attribute_value(value: &str) -> String {
    value.replace('"', "&quot;")
}

/// A path in the web directory `dir`, unless it is a URL or absolute (`normalize_web_path`).
fn web_path(target: &str, dir: &str) -> String {
    let is_uri = target.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    if is_uri {
        return target.to_owned();
    }
    // the directory, unless the target is from the root
    let joined = if dir.is_empty() || target.starts_with('/') {
        target.to_owned()
    } else if dir.ends_with('/') {
        format!("{dir}{target}")
    } else {
        format!("{dir}/{target}")
    };
    // a URL keeps its scheme and the slashes after it (`extract_uri_prefix`)
    let (prefix, path) = match uri_prefix_len(&joined) {
        Some(len) if !dir.is_empty() && !target.starts_with('/') => joined.split_at(len),
        _ => ("", joined.as_str()),
    };
    format!("{prefix}{}", normalize_web_path(path))
}

/// The length of what `UriSniffRx` matches at the start of `path` (`https://`), if anything.
fn uri_prefix_len(path: &str) -> Option<usize> {
    let mut chars = path.char_indices();
    if !chars.next()?.1.is_alphabetic() {
        return None;
    }
    let colon = path.find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '+' | '-')))?;
    if colon < 2 || path.as_bytes()[colon] != b':' {
        return None;
    }
    let slashes = path[colon + 1..]
        .bytes()
        .take_while(|&b| b == b'/')
        .count()
        .min(2);
    Some(colon + 1 + slashes)
}

/// `PathResolver#web_path`: the segments of the path without the `.` and empty ones, a `..`
/// taking away the segment before it, the root (`/`, `./`) kept, spaces as `%20`.
fn normalize_web_path(path: &str) -> String {
    let root = if path.starts_with('/') {
        "/"
    } else if path.starts_with("./") {
        "./"
    } else {
        ""
    };
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => match segments.last() {
                None if !root.is_empty() && root != "./" => {}
                None => segments.push(".."),
                Some(&"..") => segments.push(".."),
                Some(_) => {
                    segments.pop();
                }
            },
            segment => segments.push(segment),
        }
    }
    format!("{root}{}", segments.join("/")).replace(' ', "%20")
}

/// HTML without its `<a ...>` and `</a>` tags (`DropAnchorRx`).
fn drop_anchors(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let is_a = tail.starts_with("</a>")
            || (tail.starts_with("<a")
                && tail[2..].starts_with(|c: char| !(c.is_alphanumeric() || c == '_')));
        match (is_a, tail.find('>')) {
            (true, Some(end)) => rest = &tail[end + 1..],
            _ => {
                out.push('<');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `InvalidSectionIdCharsRx` removed: tags, character references, and characters other
/// than word characters, spaces, `-` and `.`.
fn strip_invalid_id_chars(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let chars: Vec<char> = title.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '<'
            && let Some(end) = chars[i + 1..].iter().position(|&c| c == '>')
            && end > 0
        {
            i += end + 2;
            continue;
        }
        if c == '&'
            && let Some(len) = char_ref_len(&chars[i..])
        {
            i += len;
            continue;
        }
        if c == ' ' || c == '-' || c == '.' || c == '_' || c.is_alphanumeric() {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// The length of the character reference at the start of `chars` (`&amp;`, `&#169;`,
/// `&#xA9;`), if there is one.
fn char_ref_len(chars: &[char]) -> Option<usize> {
    let end = chars.iter().take(12).position(|&c| c == ';')?;
    let body: String = chars[1..end].iter().collect();
    let ok = if let Some(hex) = body.strip_prefix("#x") {
        (3..=5).contains(&hex.len()) && hex.chars().all(|c| c.is_ascii_hexdigit())
    } else if let Some(dec) = body.strip_prefix('#') {
        (2..=6).contains(&dec.len()) && dec.chars().all(|c| c.is_ascii_digit())
    } else {
        let letters = body.trim_end_matches(|c: char| c.is_ascii_digit());
        letters.len() >= 2
            && body.len() - letters.len() <= 2
            && letters.chars().all(|c| c.is_ascii_alphabetic())
    };
    ok.then_some(end + 1)
}

/// The line breaks of an asciimath equation (`StemBreakRx`: a line ending in `\`, or blank
/// lines) as separate equations, with a `<br>` for each blank line.
fn asciimath_breaks(equation: &str, open: &str, close: &str, br: &str) -> String {
    let chars: Vec<char> = equation.chars().collect();
    let mut out = String::with_capacity(equation.len());
    let mut i = 0;
    while i < chars.len() {
        // ` *\\\n(?:\\?\n)*` or `\n\n+`
        let mut j = i;
        while chars.get(j) == Some(&' ') {
            j += 1;
        }
        let mut end = None;
        if chars.get(j) == Some(&'\\') && chars.get(j + 1) == Some(&'\n') {
            let mut k = j + 2;
            loop {
                if chars.get(k) == Some(&'\n') {
                    k += 1;
                } else if chars.get(k) == Some(&'\\') && chars.get(k + 1) == Some(&'\n') {
                    k += 2;
                } else {
                    break;
                }
            }
            end = Some(k);
        } else if chars[i] == '\n' && chars.get(i + 1) == Some(&'\n') {
            let mut k = i + 2;
            while chars.get(k) == Some(&'\n') {
                k += 1;
            }
            end = Some(k);
        }
        match end {
            Some(k) => {
                let lfs = chars[i..k].iter().filter(|&&c| c == '\n').count();
                out.push_str(close);
                for _ in 1..lfs {
                    out.push('\n');
                    out.push_str(br);
                }
                out.push('\n');
                out.push_str(open);
                i = k;
            }
            None => {
                out.push(chars[i]);
                i += 1;
            }
        }
    }
    out
}

/// `image_format`: the `format` attribute, or what a data URI or the extension says.
fn image_format(format: Option<&str>, uri: &str) -> Option<String> {
    if let Some(format) = format.filter(|f| !f.is_empty()) {
        return Some(if format == "jpg" { "jpeg" } else { format }.to_owned());
    }
    if let Some(data) = uri.strip_prefix("data:image/")
        && let Some((format, _)) = data.split_once(';')
    {
        return Some(if format == "svg+xml" { "svg" } else { format }.to_owned());
    }
    let name = uri.rsplit('/').next().unwrap_or(uri);
    let ext = &name[name.rfind('.')? + 1..];
    if ext == "svg"
        || (ext.starts_with("svg") && matches!(ext.as_bytes().get(3), Some(b'?' | b'#')))
    {
        Some("svg".to_owned())
    } else {
        Some(ext.to_owned())
    }
}

/// An SVG start tag (without its `>`) without its `width`, `height` and `style` attributes.
fn without_dimensions(tag: &str) -> String {
    let mut out = String::with_capacity(tag.len());
    let mut rest = tag;
    while let Some(i) = rest.find(char::is_whitespace) {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        let name_start = after.len() - after.trim_start().len();
        let attr = &after[name_start..];
        let removed = ["width=", "height=", "style="].iter().find_map(|name| {
            let value = attr.strip_prefix(name)?;
            let quote = value.chars().next().filter(|&q| q == '"' || q == '\'')?;
            let close = value[1..].find(quote)?;
            Some(name_start + name.len() + close + 2)
        });
        match removed {
            Some(len) => rest = &after[len..],
            None => {
                out.push_str(&after[..name_start.max(1)]);
                rest = &after[name_start.max(1)..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Decodes base64 (the standard alphabet, padding optional); `None` if it isn't.
/// `Block#content` for verbatim and raw content: the blank lines at both ends, after the
/// substitutions, go (when there are two lines or more).
fn strip_blank_end_lines(text: String) -> String {
    if !text.contains('\n') {
        return text;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let start = lines.iter().position(|l| !l.trim_end().is_empty());
    let Some(start) = start else {
        return String::new();
    };
    let end = lines
        .iter()
        .rposition(|l| !l.trim_end().is_empty())
        .unwrap_or(start);
    if start == 0 && end == lines.len() - 1 {
        return text;
    }
    lines[start..=end].join("\n")
}

/// Base 64 (`Base64.strict_encode64`).
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (k, &b)| n | (u32::from(b) << (16 - 8 * k)));
        for k in 0..4 {
            if k <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * k)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `Helpers.uriish?`: a scheme followed by a colon (two characters at least, as `c:` is a
/// Windows drive).
fn is_uriish(path: &str) -> bool {
    path.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && scheme
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// `Helpers.extname`: the extension of the last segment of a path, without its dot.
fn extname(path: &str) -> Option<&str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let dot = name.rfind('.')?;
    (dot > 0 || name.len() > 1)
        .then(|| &name[dot + 1..])
        .filter(|e| !e.is_empty())
}

/// `Helpers.extname?`
fn has_extname(path: &str) -> bool {
    extname(path).is_some()
}

/// `PathResolver#system_path` for `target` in `start` (relative to `base`), resolved
/// lexically: with `jail` (the `safe` mode and above), it stays in `base`, a `..` above it
/// dropped as Asciidoctor recovers.
pub fn system_path(target: &str, start: &str, base: &str, jail: bool) -> std::path::PathBuf {
    use std::path::{Component, Path, PathBuf};
    let base = Path::new(base);
    let mut resolved: Vec<std::ffi::OsString> = Vec::new();
    let mut floor = 0;
    let push = |path: &Path, resolved: &mut Vec<std::ffi::OsString>, floor: usize| {
        for component in path.components() {
            match component {
                Component::ParentDir => {
                    if resolved.len() > floor {
                        resolved.pop();
                    }
                }
                Component::Normal(name) => resolved.push(name.to_owned()),
                _ => {}
            }
        }
    };
    let target_path = Path::new(target);
    if target_path.is_absolute() && !jail {
        push(target_path, &mut resolved, 0);
    } else {
        push(base, &mut resolved, 0);
        if jail {
            floor = resolved.len();
        }
        if !target_path.is_absolute() {
            let start_path = Path::new(start);
            if start_path.is_absolute() && !jail {
                resolved.clear();
                push(start_path, &mut resolved, 0);
            } else {
                push(start_path, &mut resolved, floor);
            }
        }
        push(target_path, &mut resolved, floor);
    }
    let mut out = PathBuf::from("/");
    out.extend(resolved);
    out
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let bytes: Vec<u8> = text
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b'=')
        .collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        for (k, &b) in chunk.iter().enumerate() {
            n |= value(b)? << (18 - 6 * k);
        }
        let len = chunk.len() * 6 / 8;
        out.extend_from_slice(&n.to_be_bytes()[1..1 + len]);
    }
    Some(out)
}

/// `Helpers.int_to_roman`: `4` is `IV`.
fn int_to_roman(mut n: usize) -> String {
    const NUMERALS: [(usize, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for (value, numeral) in NUMERALS {
        while n >= value {
            out.push_str(numeral);
            n -= value;
        }
    }
    out
}

/// Ruby's `String#to_i`: the leading integer of a string (after blanks and a sign), 0 if none.
pub fn ruby_to_i(s: &str) -> i64 {
    let s = s.trim_start();
    let (sign, digits) = match s.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, s.strip_prefix('+').unwrap_or(s)),
    };
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    sign * digits.parse::<i64>().unwrap_or(0)
}

fn escape_into(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' | asciidocrs_parser::subs::AMP => out.push_str("&amp;"),
            asciidocrs_parser::subs::RAW_LT => out.push('<'),
            asciidocrs_parser::subs::RAW_GT => out.push('>'),
            asciidocrs_parser::subs::RAW_AMP => out.push('&'),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

/// [`escape_into`], but character references are kept (`&sect;`, `&#10004;`): the
/// replacements restore those the special characters substitution escaped.
fn escape_text_into(out: &mut String, text: &str) {
    if !text.contains('&') {
        return escape_into(out, text);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&'
            && let Some(len) = char_ref_len(&chars[i..])
        {
            out.extend(&chars[i..i + len]);
            i += len;
            continue;
        }
        let mut buf = [0u8; 4];
        escape_into(out, chars[i].encode_utf8(&mut buf));
        i += 1;
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    escape_into(&mut out, text);
    out
}

fn escape_attr(text: &str) -> String {
    escape(text).replace('"', "&quot;")
}
