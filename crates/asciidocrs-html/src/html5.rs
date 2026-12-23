//! The HTML 5 converter: Asciidoctor's `lib/asciidoctor/converter/html5.rb`, method for method
//! (`convert_paragraph` is [`Html5::paragraph`], ...), over the semantic model.
//!
//! Before converting, a first pass (`prepare.rs`) goes over the document in order, as
//! Asciidoctor's parser does: it gives sections (and discrete headings) their generated ids,
//! numbers the sections, gives titled examples, figures, tables and listings their caption
//! (`Example 1. `), and records the reference text of each id for cross references.
//!
//! This file has the converter, the document and the simple blocks; the submodules have the
//! whole document (`document.rs`), listings (`listing.rs`), lists (`list.rs`), tables
//! (`table.rs`), images, sounds and videos (`media.rs`), embeds (`embed.rs`) and the inline
//! nodes (`inline.rs`), and the DocBook and EPUB variants (`docbook5.rs`, `epub3.rs`).
//!
//! The text is output with the characters a reader sees (`©`, `’`) where Asciidoctor writes
//! character references (`&#169;`, `&#8217;`); the HTML is otherwise the same.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use asciidocrs_parser::Parse;
use asciidocrs_parser::model::{self, Block, Content, Inline};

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
        inner.start_body(blocks);
        inner
    }

    /// Sets where the body starts: at its first block, else at the end of the source.
    fn start_body(&self, blocks: &[Block]) {
        self.body_start.set(
            blocks
                .first()
                .and_then(|b| b.location)
                .map_or(self.parse.source.len(), |l| l.0),
        );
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

const LF: &str = "\n";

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
            result.push(self.toc_div(doc, "toc"));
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
            (Content::Inlines(inlines), "listing" | "literal") => self.verbatim_inlines(inlines),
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
                    format!("\n{}", self.toc_div(doc, class.as_deref().unwrap_or("toc")))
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

    /// The table of contents of the document, with its title.
    fn toc_div(&self, doc: &model::Document, class: &str) -> String {
        format!(
            "<div id=\"toc\" class=\"{class}\">\n<div id=\"toctitle\">{}</div>\n{}\n</div>",
            self.doc_attr("toc-title").unwrap_or_default(),
            self.outline(&doc.blocks, None).unwrap_or_default()
        )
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

    /// Verbatim text: converted without `replacements`.
    fn verbatim_inlines(&self, inlines: &[Inline]) -> String {
        let before = self.verbatim.replace(true);
        let text = self.inlines(inlines);
        self.verbatim.set(before);
        text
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

    fn admonition(&self, block: &Block) -> String {
        let name = block.variant.as_deref().unwrap_or("note");
        let label = self.admonition_label(block, name);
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

    /// The label of an admonition: its caption, else the `<name>-caption` attribute.
    fn admonition_label(&self, block: &Block, name: &str) -> String {
        block
            .caption
            .clone()
            .or_else(|| {
                self.attr(block, &format!("{name}-caption"))
                    .map(str::to_owned)
            })
            .unwrap_or_default()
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
}

pub mod docbook5;
mod document;
mod embed;
pub mod epub3;
mod inline;
mod list;
mod listing;
mod media;
mod prepare;
mod table;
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

/// The part of a sound or a video to play: `#t=start,end`, from its `start` and `end`.
fn time_anchor(block: &Block) -> String {
    let (start, end) = (block.metadata.attr("start"), block.metadata.attr("end"));
    if start.is_none() && end.is_none() {
        return String::new();
    }
    format!(
        "#t={}{}",
        start.unwrap_or_default(),
        end.map_or(String::new(), |e| format!(",{e}"))
    )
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

/// [`link_constraint_attrs`] for an inline node, whose options are in `opts` or `options`.
fn inline_link_constraint_attrs(attributes: &std::collections::BTreeMap<String, String>) -> String {
    let options: Vec<String> = attributes
        .get("opts")
        .or(attributes.get("options"))
        .map(|o| o.split(',').map(|s| s.trim().to_owned()).collect())
        .unwrap_or_default();
    link_constraint_attrs(attributes, &options)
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
