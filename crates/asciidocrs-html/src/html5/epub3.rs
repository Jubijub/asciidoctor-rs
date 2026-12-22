//! The `epub3` backend: the XHTML documents of an EPUB 3 publication, as
//! asciidoctor-epub3's converter (`lib/asciidoctor-epub3/converter.rb`) writes them, one
//! function per `convert_*` method. The `asciidocrs-epub` crate packs them, with the images,
//! the stylesheets and the fonts.
//!
//! Like DocBook, it is the HTML converter with other elements: [`Html5`] sends the blocks and
//! the inline nodes here when it has an `epub` state.
//!
//! An article is one chapter; a book has one for its preamble and one for each of its
//! sections down to `epub-chapter-level` (1 by default), named after their ids. A cross
//! reference has to know which chapter its target is in.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use asciidocrs_parser::ast::SpanVariant;
use asciidocrs_parser::model::{self, Block, CellContent, Content, Inline, RefVariant};
use asciidocrs_parser::{Attributes, Parse};

use super::document::docinfo_with_suffix;
use super::{Html5, LF, collect_anchors, drop_anchors, escape, quoted_text_attributes};
use super::{encode_attribute_value, is_uriish, leading_anchor, ruby_to_i};

/// The names of the documents every publication has, which a chapter can't take.
const RESERVED: &[&str] = &["back-cover", "front-cover", "nav", "toc"];

/// The characters of the icons of Font Awesome by their names, the names of version 4
/// included (`icons.yml` and `shims.yml` of asciidoctor-epub3): `name<tab>code` lines.
const ICONS: &str = include_str!("../../data/font-awesome-icons.tsv");

/// The character references of HTML 4 by name, but those XML has: `name<tab>code` lines.
const ENTITIES: &str = include_str!("../../data/html-entities.tsv");

const MATHML: &str = "http://www.w3.org/1998/Math/MathML";

const DOCTYPE: &str = "<?xml version='1.0' encoding='utf-8'?>\n<!DOCTYPE html>";

/// What a publication is made of, but the files it refers to.
#[derive(Debug, Clone)]
pub struct Publication {
    /// The chapters, in reading order.
    pub chapters: Vec<Chapter>,
    /// The images, sounds and videos the chapters show, in order.
    pub media: Vec<Media>,
    /// The navigation document (`nav.xhtml`).
    pub nav: String,
    /// The table of contents to read (`toc.xhtml`), with the `toc` attribute.
    pub toc: Option<String>,
    /// The table of contents of EPUB 2 (`toc.ncx`), with `{identifier}` where the
    /// identifier of the publication goes.
    pub ncx: String,
    /// The stylesheet of the highlighted code (`shiki.css`), if there is some.
    pub highlighting: Option<String>,
    /// The title, as plain text.
    pub title: String,
    /// The title as XHTML text, without its elements.
    pub title_xhtml: String,
    pub authors: Vec<String>,
    /// The id of the document, given one if it had none.
    pub id: String,
    /// The attributes the header leaves.
    pub attributes: Attributes,
    /// What there was to say about the document.
    pub warnings: Vec<String>,
}

/// A document of the publication.
#[derive(Debug, Clone, Default)]
pub struct Chapter {
    /// The name of its file, without `.xhtml`.
    pub name: String,
    pub xhtml: String,
    /// Whether it shows an SVG image, has formulas in MathML, or something from the web.
    pub svg: bool,
    pub mathml: bool,
    pub remote: bool,
}

/// A file a chapter shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    /// What the document names: a path from its directory, or a URL.
    pub target: String,
    /// Its address in the chapter: a path in the publication, or the URL.
    pub href: String,
    /// `image`, `audio` or `video`.
    pub kind: &'static str,
}

/// An entry of the landmarks of the navigation document.
#[derive(Debug, Clone)]
pub struct Landmark {
    pub kind: String,
    pub href: String,
    pub title: String,
}

/// What the conversion of the chapters shares, table cells included.
#[derive(Default)]
pub(super) struct State {
    chapters: RefCell<Vec<Chapter>>,
    /// The places in `chapters` of those being converted, innermost last (a part holds its
    /// chapters).
    current: RefCell<Vec<usize>>,
    /// The chapter each id is in, by its name.
    homes: RefCell<HashMap<String, String>>,
    /// The chapters by their own ids.
    chapter_ids: RefCell<HashMap<String, String>>,
    root_id: RefCell<String>,
    /// The ids referred to in the chapter: only the first reference to one has an id.
    seen: RefCell<HashSet<String>>,
    media: RefCell<Vec<Media>>,
    /// The icons shown so far.
    icons: RefCell<Vec<String>>,
    /// The footnotes not yet shown at the end of a chapter: their numbers and text.
    notes: RefCell<Vec<(usize, String)>>,
    note_ids: RefCell<HashMap<String, usize>>,
    /// The chapter that shows each footnote, once it does.
    note_homes: RefCell<HashMap<usize, String>>,
    /// Whether a title is converted for its id only: nothing of it is shown.
    dry: Cell<bool>,
    warnings: RefCell<Vec<String>>,
}

impl State {
    fn warn(&self, message: String) {
        if !self.dry.get() {
            self.warnings.borrow_mut().push(message);
        }
    }

    fn in_chapter(&self, f: impl FnOnce(&mut Chapter)) {
        if let Some(&k) = self.current.borrow().last() {
            f(&mut self.chapters.borrow_mut()[k]);
        }
    }
}

/// What a chapter is made from.
enum Source<'a> {
    Article(&'a model::Document),
    /// The preamble of a book, with its title if it has one.
    Preamble(Option<String>, &'a [Block]),
    Section(&'a Block),
}

/// Converts a parsed document to the documents of a publication. It must be parsed with the
/// attributes of the backend ([`crate::Options::set_backend`]). `front` gives the
/// landmarks of the pages that come before the chapters (a cover), from the attributes the
/// header leaves and the title as XHTML text without elements.
pub fn convert(
    parse: &Parse,
    front: impl FnOnce(&Attributes, &str) -> Vec<Landmark>,
) -> Publication {
    let mut doc = model::document(parse);
    let mut converter = Html5::new(parse);
    let state = Rc::new(State::default());
    state.dry.set(true);
    converter.epub = Some(state.clone());
    converter.xml = true;
    converter.slash = "/";
    converter.prepare(&mut doc);
    // the titles were converted for their ids; they are converted again now that the chapters
    // are known
    converter.converted_titles.borrow_mut().clear();
    converter.converted_footnotes.borrow_mut().clear();
    state.dry.set(false);
    converter.ep_document(&mut doc, &state, front)
}

/// The content of an attribute: `String#encode xml: :attr`.
fn quoted(text: &str) -> String {
    format!(
        "\"{}\"",
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    )
}

/// The references to characters by names that XML doesn't have (`&nbsp;`), by their numbers.
fn numeric_references(xhtml: String) -> String {
    let mut out = String::new();
    let mut rest = xhtml.as_str();
    while let Some(k) = rest.find('&') {
        let (before, reference) = rest.split_at(k);
        out.push_str(before);
        let name = reference[1..]
            .split_once(';')
            .map(|(name, _)| name)
            .filter(|n| n.len() <= 8 && n.bytes().all(|b| b.is_ascii_alphanumeric()));
        let code = name.and_then(|name| {
            ENTITIES
                .lines()
                .filter_map(|l| l.split_once('\t'))
                .find(|(n, _)| *n == name)
        });
        match code {
            Some((name, code)) => {
                out.push_str(&format!("&#{code};"));
                rest = &reference[name.len() + 2..];
            }
            None => {
                out.push('&');
                rest = &reference[1..];
            }
        }
    }
    if out.is_empty() {
        return xhtml;
    }
    out.push_str(rest);
    out
}

/// Text without its elements, for an attribute (`xml_sanitize`).
fn attribute_text(text: &str) -> String {
    encode_attribute_value(&without_elements(text))
}

/// Text without its elements, its spaces squeezed if it had some.
fn without_elements(text: &str) -> String {
    if text.contains('<') {
        super::document::sanitize(text)
    } else {
        text.to_owned()
    }
}

/// XHTML text as plain text (`sanitize_xml content, :plain_text`).
fn plain(text: &str) -> String {
    let text = without_elements(text);
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(k) = rest.find('&') {
        out.push_str(&rest[..k]);
        rest = &rest[k..];
        let Some(end) = rest.find(';').filter(|&e| e <= 9) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let c = match name {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            _ => name.strip_prefix('#').and_then(|n| {
                let code = match n.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => n.parse().ok(),
                };
                code.and_then(char::from_u32)
            }),
        };
        match c {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether a run-in title ends with a punctuation mark already (`TRAILING_PUNCT_RX`).
fn ends_with_punctuation(text: &str) -> bool {
    text.chars().next_back().is_some_and(|c| {
        c.is_ascii_punctuation() || matches!(c, '\u{2010}'..='\u{2027}' | '\u{3001}' | '\u{3002}')
    })
}

/// ` value`, or nothing.
fn spaced(value: Option<&str>) -> String {
    match value {
        Some(value) if !value.is_empty() => format!(" {value}"),
        _ => String::new(),
    }
}

fn id_attribute(id: Option<&str>) -> String {
    id.map_or(String::new(), |id| format!(" id=\"{id}\""))
}

/// The circled number of a callout.
fn conum(number: usize) -> String {
    char::from_u32(0x2460 + number.max(1) as u32 - 1)
        .unwrap_or('\u{2460}')
        .to_string()
}

/// The code of an icon of Font Awesome, in hexadecimal.
fn icon_code(name: &str) -> Option<&'static str> {
    ICONS
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .find(|(n, _)| *n == name)
        .map(|(_, code)| code)
}

/// A formula in AsciiMath as MathML.
///
/// mathemascii takes the positions of characters for those of bytes, and writes the special
/// characters of XML as they are. So it gets a control character for each character that isn't
/// ASCII, or is special in quoted text.
fn mathml(equation: &str) -> String {
    const MARKS: std::ops::RangeInclusive<u8> = 0x0e..=0x1f;
    let as_text = || {
        format!(
            "<math xmlns=\"{MATHML}\"><mtext>{}</mtext></math>",
            escape(equation)
        )
    };
    let mut marked: Vec<char> = Vec::new();
    let mut quoted = false;
    let mut source = String::with_capacity(equation.len());
    for c in equation.chars() {
        quoted ^= c == '"';
        if c.is_ascii_control() && !c.is_ascii_whitespace() {
            continue;
        }
        if c.is_ascii() && !(quoted && matches!(c, '<' | '>' | '&')) {
            source.push(c);
            continue;
        }
        let k = marked.iter().position(|&m| m == c).unwrap_or_else(|| {
            marked.push(c);
            marked.len() - 1
        });
        match MARKS.clone().nth(k) {
            Some(mark) => source.push(char::from(mark)),
            None => return as_text(),
        }
    }
    // it panics on some malformed formulas, which are shown as written
    let Ok(math) =
        std::panic::catch_unwind(|| mathemascii::render_mathml(mathemascii::parse(&source)))
    else {
        return as_text();
    };
    let mut out = String::with_capacity(math.len());
    let mut in_tag = false;
    let mut chars = math.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        let written = match u8::try_from(c) {
            Ok(mark) if MARKS.contains(&mark) => marked[usize::from(mark - MARKS.start())],
            _ => c,
        };
        match c {
            '<' if !in_tag && next.is_some_and(|n| n.is_ascii_alphabetic() || n == '/') => {
                in_tag = true;
                out.push(c);
            }
            '>' if in_tag => {
                in_tag = false;
                out.push(c);
            }
            '&' if next == Some('#') => out.push(c),
            _ => match written {
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '&' => out.push_str("&amp;"),
                _ => out.push(written),
            },
        }
    }
    // a letter is an identifier
    for letter in marked.iter().filter(|c| c.is_alphabetic()) {
        out = out.replace(&format!("<mo>{letter}</mo>"), &format!("<mi>{letter}</mi>"));
    }
    match out.strip_prefix("<math") {
        // the namespace, which XHTML needs
        Some(rest) if !rest.starts_with(" xmlns") => format!("<math xmlns=\"{MATHML}\"{rest}"),
        _ => out,
    }
}

/// The sections of some blocks.
fn sections(blocks: &[Block]) -> impl Iterator<Item = &Block> {
    blocks.iter().filter(|b| b.name == "section")
}

fn children(block: &Block) -> &[Block] {
    match &block.content {
        Content::Blocks(blocks) => blocks,
        _ => &[],
    }
}

/// Marks the paragraph an article ends with (`mark_last_paragraph`).
fn mark_last_paragraph(blocks: &mut [Block]) {
    let Some(last) = blocks.last_mut() else {
        return;
    };
    match &mut last.content {
        Content::Blocks(inner) if last.name == "section" && !inner.is_empty() => {
            mark_last_paragraph(inner)
        }
        _ if last.name == "paragraph" => last.metadata.roles.push("last".to_owned()),
        _ => {}
    }
}

/// An entry of the tables of contents.
struct Entry<'a> {
    level: usize,
    /// The section, or `None` for the document (an article).
    section: Option<&'a Block>,
    children: Vec<Entry<'a>>,
}

impl<'a> Entry<'a> {
    fn section(block: &'a Block) -> Self {
        Entry {
            level: block.level.unwrap_or(1),
            section: Some(block),
            children: sections(children(block)).map(Entry::section).collect(),
        }
    }
}

impl Html5<'_> {
    // ---------------------------------------------------------------------------------
    // The publication
    // ---------------------------------------------------------------------------------

    fn ep(&self) -> &State {
        self.epub.as_deref().expect("the state of the backend")
    }

    fn ep_book(&self) -> bool {
        self.doc_attr("doctype") == Some("book")
    }

    fn ep_document(
        &self,
        doc: &mut model::Document,
        state: &State,
        front: impl FnOnce(&Attributes, &str) -> Vec<Landmark>,
    ) -> Publication {
        let book = self.ep_book();
        // `doctitle use_fallback: true`
        let title = self.ep_doctitle(doc);
        let known_title = title.clone();
        let title = title.unwrap_or_else(|| {
            self.doc_attr("untitled-label")
                .unwrap_or("Untitled")
                .to_owned()
        });
        // the ids of what has none and makes a chapter
        let mut ids: HashSet<String> = self.refs.borrow().keys().cloned().collect();
        let root_id = doc
            .header
            .as_ref()
            .and_then(|h| h.id.clone())
            .unwrap_or_else(|| {
                let from = match &known_title {
                    Some(title) => title.as_str(),
                    None => self
                        .doc_attr("docname")
                        .filter(|n| !n.is_empty())
                        .unwrap_or("document"),
                };
                self.generate_id(from, self.body_start.get(), &ids)
            });
        ids.insert(root_id.clone());
        *state.root_id.borrow_mut() = root_id.clone();
        let split = doc
            .blocks
            .iter()
            .position(|b| b.name == "section")
            .unwrap_or(doc.blocks.len());
        // the title `preface-title` gives the preamble of a book
        let preface = self
            .doc_attr("preface-title")
            .map(|t| self.inlines(&model::text(t, self.header_attributes())));
        let preamble_id = (book && split > 0).then(|| {
            let from = preface.as_deref().unwrap_or("preamble");
            self.generate_id(from, self.body_start.get(), &ids)
        });
        if !book {
            mark_last_paragraph(&mut doc.blocks);
        }
        self.ep_homes(doc, preamble_id.as_deref(), split);

        if book {
            if let Some(id) = &preamble_id {
                self.ep_chapter(id, Source::Preamble(preface, &doc.blocks[..split]), &title);
            }
            for block in &doc.blocks[split..] {
                // a chapter adds itself; the other blocks have nowhere to go
                self.block(block);
            }
        } else {
            self.ep_chapter(&root_id, Source::Article(doc), &title);
        }

        let chapters: Vec<Entry> = sections(&doc.blocks).map(Entry::section).collect();
        // a book with only a preamble is listed by its title: Ruby gives an empty table of
        // contents, which EPUB doesn't allow
        let only = preamble_id.as_ref().filter(|_| chapters.is_empty());
        if let Some(only) = only {
            *state.root_id.borrow_mut() = only.clone();
        }
        let entries: Vec<Entry> = if book && only.is_none() {
            chapters
        } else {
            vec![Entry {
                level: 0,
                section: None,
                children: sections(&doc.blocks).map(Entry::section).collect(),
            }]
        };
        let toc = self.doc_attr("toc").is_some() || self.doc_attr("toc2").is_some();
        let toc_title = escape(self.doc_attr("toc-title").unwrap_or_default());
        let mut landmarks = front(&self.header_attributes(), &without_elements(&title));
        if toc {
            landmarks.push(Landmark {
                kind: "toc".to_owned(),
                href: "toc.xhtml".to_owned(),
                title: toc_title.to_owned(),
            });
        }
        let href = |entry: &Entry| {
            let id = match entry.section {
                Some(section) => section.id.clone().unwrap_or_default(),
                None => state.root_id.borrow().clone(),
            };
            format!("{}.xhtml", self.ep_chapter_name(&id).unwrap_or(id))
        };
        if let Some(first) = entries.first() {
            landmarks.push(Landmark {
                kind: "bodymatter".to_owned(),
                href: href(first),
                title: "Start of Content".to_owned(),
            });
        }
        for entry in &entries {
            if let Some(section) = entry.section
                && let Some(
                    style @ ("appendix" | "bibliography" | "glossary" | "index" | "preface"),
                ) = section.style.as_deref()
            {
                landmarks.push(Landmark {
                    kind: style.to_owned(),
                    href: href(entry),
                    title: self.title(section).unwrap_or_default(),
                });
            }
        }
        let levels = |name: &str| self.doc_attr(name).map(|v| ruby_to_i(v).max(0) as usize);
        let toclevels = levels("toclevels").unwrap_or(1);
        let outlinelevels = levels("outlinelevels").unwrap_or(toclevels);
        let nav = self.ep_nav(&title, &entries, &landmarks, outlinelevels);
        let toc = toc.then(|| self.ep_nav(&title, &entries, &[], toclevels));
        let ncx = self.ep_ncx(&title, &entries, outlinelevels);

        let authors = doc
            .header
            .as_ref()
            .map(|h| h.authors.as_slice())
            .unwrap_or_default();
        let mut names: Vec<String> = authors.iter().filter_map(|a| a.name.clone()).collect();
        if let Some(author) = self.doc_attr("author").filter(|a| !a.is_empty()) {
            // set by an entry or through the API
            match names.first_mut() {
                Some(first) => *first = author.to_owned(),
                None => names.push(author.to_owned()),
            }
        }
        Publication {
            chapters: state.chapters.take(),
            media: state.media.take(),
            nav,
            toc,
            ncx,
            highlighting: self
                .highlighted
                .get()
                .then(|| self.highlighter_stylesheet()),
            title: plain(&title),
            title_xhtml: without_elements(&title),
            authors: names.iter().map(|n| plain(n)).collect(),
            id: root_id,
            attributes: self.header_attributes(),
            warnings: state.warnings.take(),
        }
    }

    /// `Document#doctitle`: the `title` attribute, the title of the document, or that of its
    /// first section.
    fn ep_doctitle(&self, doc: &model::Document) -> Option<String> {
        if let Some(title) = self.doc_attr("title") {
            return Some(escape(title));
        }
        match &doc.header {
            Some(header) if !header.title.is_empty() => Some(self.inlines(&header.title)),
            _ => sections(&doc.blocks).next().and_then(|s| self.title(s)),
        }
    }

    /// The name of the chapter a section or the document is, by its id.
    fn ep_chapter_name(&self, id: &str) -> Option<String> {
        self.ep().chapter_ids.borrow().get(id).cloned()
    }

    /// `chapter?`: whether a section is a chapter (it needs an id, to be named).
    fn ep_is_chapter(&self, block: &Block) -> bool {
        let level = self
            .doc_attr("epub-chapter-level")
            .map_or(1, |l| ruby_to_i(l).max(1) as usize);
        self.ep_book()
            && block.name == "section"
            && block.level.unwrap_or(1) <= level
            && block.id.is_some()
    }

    /// Finds which chapter every id is in.
    fn ep_homes(&self, doc: &model::Document, preamble: Option<&str>, split: usize) {
        let name = |id: &str| {
            if RESERVED.contains(&id) {
                format!("{id}_")
            } else {
                id.to_owned()
            }
        };
        let state = self.ep();
        let mut homes = Vec::new();
        let mut chapters = Vec::new();
        if self.ep_book() {
            if let Some(id) = preamble {
                chapters.push((id.to_owned(), name(id)));
                self.ep_homes_in(&doc.blocks[..split], &name(id), &mut homes, &mut chapters);
            }
            self.ep_homes_in(&doc.blocks[split..], "", &mut homes, &mut chapters);
        } else {
            let id = state.root_id.borrow().clone();
            chapters.push((id.clone(), name(&id)));
            self.ep_homes_in(&doc.blocks, &name(&id), &mut homes, &mut chapters);
        }
        let mut map = state.homes.borrow_mut();
        for (id, home) in homes {
            map.entry(id).or_insert(home);
        }
        state.chapter_ids.borrow_mut().extend(chapters);
    }

    fn ep_homes_in(
        &self,
        blocks: &[Block],
        home: &str,
        homes: &mut Vec<(String, String)>,
        chapters: &mut Vec<(String, String)>,
    ) {
        for block in blocks {
            let own;
            let home = match &block.id {
                Some(id) if self.ep_is_chapter(block) => {
                    own = if RESERVED.contains(&id.as_str()) {
                        format!("{id}_")
                    } else {
                        id.clone()
                    };
                    chapters.push((id.clone(), own.clone()));
                    own.as_str()
                }
                _ => home,
            };
            if let Some(id) = &block.id {
                homes.push((id.clone(), home.to_owned()));
            }
            let mut anchors = Vec::new();
            if let Some(title) = &block.title {
                collect_anchors(title, &mut anchors);
            }
            match &block.content {
                Content::Inlines(inlines) => collect_anchors(inlines, &mut anchors),
                Content::Blocks(blocks) => self.ep_homes_in(blocks, home, homes, chapters),
                Content::Items(items) => {
                    for item in items {
                        for term in &item.terms {
                            leading_anchor(term, &mut anchors);
                            collect_anchors(term, &mut anchors);
                        }
                        if let Some(principal) = &item.principal {
                            collect_anchors(principal, &mut anchors);
                        }
                        self.ep_homes_in(&item.blocks, home, homes, chapters);
                    }
                }
                Content::Table(table) => {
                    let rows = table.head.iter().chain(&table.body).chain(&table.foot);
                    for cell in rows.flatten() {
                        match &cell.content {
                            CellContent::Document(doc) => {
                                self.ep_homes_in(&doc.blocks, home, homes, chapters)
                            }
                            CellContent::Paragraphs(paragraphs) => {
                                for p in paragraphs {
                                    collect_anchors(p, &mut anchors);
                                }
                            }
                            CellContent::Text(t) | CellContent::Literal(t) => {
                                collect_anchors(t, &mut anchors)
                            }
                        }
                    }
                }
                Content::Empty => {}
            }
            homes.extend(anchors.into_iter().map(|(id, _)| (id, home.to_owned())));
        }
    }

    /// `add_chapter`.
    fn ep_chapter(&self, id: &str, source: Source, doctitle: &str) {
        let state = self.ep();
        let name = self.ep_chapter_name(id).unwrap_or_else(|| id.to_owned());
        let index = state.chapters.borrow().len();
        state.chapters.borrow_mut().push(Chapter {
            name: name.clone(),
            ..Chapter::default()
        });
        state.current.borrow_mut().push(index);
        // the title of the page, and what is above and below in the heading
        let mut page_title = doctitle.to_owned();
        let heading = match &source {
            Source::Section(section) => {
                page_title = self.ep_numbered_title(section);
                Some((String::new(), Some(page_title.clone())))
            }
            Source::Preamble(title, _) => title.as_ref().map(|title| {
                page_title.clone_from(title);
                (String::new(), Some(title.clone()))
            }),
            Source::Article(doc) => self.ep_doctitle(doc).map(|title| {
                let separator = self.doc_attr("title-separator").unwrap_or(":");
                match title
                    .rsplit_once(&format!("{separator} "))
                    .filter(|_| !separator.is_empty())
                {
                    Some((main, subtitle)) => (format!("{main} "), Some(subtitle.to_owned())),
                    None => (String::new(), Some(title)),
                }
            }),
        };
        let byline = match &source {
            Source::Article(doc) => {
                let author = self
                    .doc_attr("author")
                    .map(escape)
                    .or_else(|| {
                        let author = doc.header.as_ref()?.authors.first()?;
                        Some(escape(author.name.as_deref()?))
                    })
                    .unwrap_or_default();
                format!(
                    "<p class=\"byline\"><img src=\"{}avatars/{}.jpg\"/> <b class=\"author\">{author}</b></p>\n",
                    self.ep_imagesdir(),
                    self.doc_attr("username").unwrap_or("default"),
                )
            }
            _ => String::new(),
        };
        state.seen.borrow_mut().clear();
        let content = match &source {
            Source::Article(doc) => self.ep_article(doc),
            Source::Preamble(_, blocks) => self.blocks(blocks),
            Source::Section(section) => self.ep_section_content(section),
        };

        let icons = state.icons.borrow();
        let icon_css = if icons.is_empty() {
            String::new()
        } else {
            let rules: Vec<String> = icons
                .iter()
                .map(|name| {
                    let code = icon_code(name).map_or(String::new(), |c| format!("\\{c}"));
                    // (`heart@fi` in a selector: Ruby leaves the `@`, which isn't CSS)
                    let class = name.replace('@', "\\@");
                    format!(".i-{class}::before {{ content: \"{code}\"; }}")
                })
                .collect();
            format!("<style>\n{}\n</style>\n", rules.join(LF))
        };
        let header = heading.map_or(String::new(), |(title, subtitle)| {
            format!(
                "<header class=\"chapter-header\">\n{byline}<h1 class=\"chapter-title\">{title}{}</h1>\n</header>",
                subtitle.map_or(String::new(), |s| format!(
                    "<small class=\"subtitle\">{s}</small>"
                ))
            )
        });
        let lang = self.doc_attr("lang").unwrap_or("en");
        let mut lines = vec![format!(
            "{DOCTYPE}
<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xmlns:mml=\"http://www.w3.org/1998/Math/MathML\" xml:lang=\"{lang}\" lang=\"{lang}\">
<head>
<title>{}</title>
<link rel=\"stylesheet\" type=\"text/css\" href=\"styles/epub3.css\"/>
<link rel=\"stylesheet\" type=\"text/css\" href=\"styles/epub3-css3-only.css\" media=\"(min-device-width: 0px)\"/>
{icon_css}<script type=\"text/javascript\"><![CDATA[
document.addEventListener('DOMContentLoaded', function(event, reader) {{
  if (!(reader = navigator.epubReadingSystem)) {{
    if (navigator.userAgent.indexOf(' calibre/') >= 0) reader = {{ name: 'calibre-desktop' }};
    else if (window.parent == window || !(reader = window.parent.navigator.epubReadingSystem)) return;
  }}
  document.body.setAttribute('class', reader.name.toLowerCase().replace(/ /g, '-'));
}});
]]></script>",
            // no element in a `title`
            without_elements(&page_title)
        )];
        if self.highlighted.get() {
            lines.push("<link rel=\"stylesheet\" href=\"shiki.css\"/>".to_owned());
        }
        lines.extend(docinfo_with_suffix(self, "head", "-epub.html"));
        lines.push("</head>\n<body>\n".to_owned());
        lines.extend(docinfo_with_suffix(self, "header", "-epub.html"));
        lines.push(format!(
            "\n<section class=\"chapter\" title={} id=\"{name}\">\n{header}\n        {content}",
            quoted(&page_title)
        ));
        let notes = state.notes.take();
        if !notes.is_empty() {
            lines.push("<footer class=\"chapter-footer\">\n<div class=\"footnotes\">".to_owned());
            for (index, text) in notes {
                state
                    .note_homes
                    .borrow_mut()
                    .insert(index, name.to_string());
                lines.push(format!(
                    "<aside id=\"note-{index}\" epub:type=\"footnote\">\n<p>{text}</p>\n</aside>"
                ));
            }
            lines.push("</div>\n</footer>".to_owned());
        }
        lines.push("</section>".to_owned());
        lines.extend(docinfo_with_suffix(self, "footer", "-epub.html"));
        lines.push("</body>\n</html>".to_owned());
        state.chapters.borrow_mut()[index].xhtml = numeric_references(lines.join(LF));
        state.current.borrow_mut().pop();
    }

    /// The blocks of an article; those before its first section may be an abstract
    /// (`convert_preamble`).
    fn ep_article(&self, doc: &model::Document) -> String {
        let has_title = doc.header.as_ref().is_some_and(|h| !h.title.is_empty());
        let split = doc.blocks.iter().position(|b| b.name == "section");
        let Some(split) = split.filter(|&n| n > 0 && has_title) else {
            return self.blocks(&doc.blocks);
        };
        let (preamble, rest) = doc.blocks.split_at(split);
        let mut result = Vec::new();
        let first = &preamble[0];
        if first.style.as_deref() == Some("abstract") || preamble.len() == 1 {
            // the text or the blocks of the first; Ruby gives nothing for the others, nor for
            // the only one when it is an image or a list
            let content = match &first.content {
                Content::Inlines(_) if first.name == "paragraph" => self.ep_content(first),
                Content::Blocks(_) => self.ep_content(first),
                _ => self.block(first),
            };
            result.push(format!(
                "<div class=\"abstract\" epub:type=\"preamble\">\n{content}\n</div>"
            ));
            if preamble.len() > 1 {
                result.push(self.blocks(&preamble[1..]));
            }
        } else {
            result.push(self.blocks(preamble));
        }
        result.push(self.blocks(rest));
        result.join(LF)
    }

    /// `imagesdir` with a slash at its end, nothing for the directory of the document.
    fn ep_imagesdir(&self) -> String {
        let dir = self.doc_attr("imagesdir").unwrap_or(".");
        match dir.strip_suffix('/').unwrap_or(dir) {
            "." | "" => String::new(),
            dir => format!("{dir}/"),
        }
    }

    /// `get_numbered_title`.
    fn ep_numbered_title(&self, section: &Block) -> String {
        let levels = self
            .attr_at("sectnumlevels", section.location.map_or(0, |l| l.0))
            .map_or(3, |n| ruby_to_i(n) as usize);
        self.section_title(section, levels)
    }

    // ---------------------------------------------------------------------------------
    // The tables of contents
    // ---------------------------------------------------------------------------------

    /// The label of an entry and its address; `file` is the chapter of the entry above.
    fn ep_entry(&self, title: &str, entry: &Entry, file: &mut String) -> (String, String) {
        let Some(section) = entry.section else {
            let root = self.ep().root_id.borrow().clone();
            *file = format!("{}.xhtml", self.ep_chapter_name(&root).unwrap_or(root));
            return (without_elements(title), file.clone());
        };
        let label = self.ep_numbered_title(section);
        let id = section.id.clone().unwrap_or_default();
        match self
            .ep_chapter_name(&id)
            .filter(|_| self.ep_is_chapter(section))
        {
            Some(name) => {
                *file = format!("{name}.xhtml");
                (without_elements(&label), file.clone())
            }
            None => {
                let label = if label.contains("<a") {
                    // a link in a link
                    drop_anchors(&label)
                } else {
                    label
                };
                (label, format!("{file}#{id}"))
            }
        }
    }

    /// `nav_doc`.
    fn ep_nav(
        &self,
        title: &str,
        entries: &[Entry],
        landmarks: &[Landmark],
        levels: usize,
    ) -> String {
        let lang = self.doc_attr("lang").unwrap_or("en");
        let mut lines = vec![
            format!(
                "{DOCTYPE}
<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"{lang}\" lang=\"{lang}\">
<head>
<title>{}</title>
<link rel=\"stylesheet\" type=\"text/css\" href=\"styles/epub3.css\"/>
<link rel=\"stylesheet\" type=\"text/css\" href=\"styles/epub3-css3-only.css\" media=\"(min-device-width: 0px)\"/>
</head>
<body>
<section class=\"chapter\">
<header class=\"chapter-header\">
<h1 class=\"chapter-title\"><small class=\"subtitle\">{}</small></h1>
</header>
<nav epub:type=\"toc\" id=\"toc\">",
                without_elements(title),
                escape(self.doc_attr("toc-title").unwrap_or_default())
            ),
            self.ep_nav_level(title, entries, levels, &mut String::new()),
            "</nav>".to_owned(),
        ];
        if !landmarks.is_empty() {
            lines.push(
                "\n<nav epub:type=\"landmarks\" id=\"landmarks\" hidden=\"hidden\">\n<ol>"
                    .to_owned(),
            );
            for l in landmarks {
                lines.push(format!(
                    "<li><a epub:type=\"{}\" href=\"{}\">{}</a></li>",
                    l.kind, l.href, l.title
                ));
            }
            lines.push("\n</ol>\n</nav>".to_owned());
        }
        lines.push("\n</section>\n</body>\n</html>".to_owned());
        lines.join(LF)
    }

    fn ep_nav_level(
        &self,
        title: &str,
        entries: &[Entry],
        levels: usize,
        file: &mut String,
    ) -> String {
        let mut lines = Vec::new();
        for entry in entries.iter().filter(|e| e.level <= levels) {
            let above = file.clone();
            let (label, href) = self.ep_entry(title, entry, file);
            let link = format!("<li><a href=\"{href}\">{label}</a>");
            if entry.children.is_empty() {
                lines.push(format!("{link}</li>"));
            } else {
                lines.push(link);
                lines.push(self.ep_nav_level(title, &entry.children, levels, file));
                lines.push("</li>".to_owned());
            }
            *file = above;
        }
        if lines.is_empty() {
            return String::new();
        }
        format!("<ol>\n{}\n</ol>", lines.join(LF))
    }

    /// `ncx_doc`.
    fn ep_ncx(&self, title: &str, entries: &[Entry], levels: usize) -> String {
        let (mut index, mut depth) = (0, 0);
        let points = self.ep_ncx_level(
            title,
            entries,
            levels,
            &mut index,
            1,
            &mut depth,
            &mut String::new(),
        );
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>
<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\" xml:lang=\"{}\">
<head>
<meta name=\"dtb:uid\" content=\"{{identifier}}\"/>
<meta name=\"dtb:depth\" content=\"{depth}\"/>
<meta name=\"dtb:totalPageCount\" content=\"0\"/>
<meta name=\"dtb:maxPageNumber\" content=\"0\"/>
</head>
<docTitle><text>{}</text></docTitle>
<navMap>
{points}
</navMap>
</ncx>",
            self.doc_attr("lang").unwrap_or("en"),
            without_elements(title)
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn ep_ncx_level(
        &self,
        title: &str,
        entries: &[Entry],
        levels: usize,
        index: &mut usize,
        level: usize,
        depth: &mut usize,
        file: &mut String,
    ) -> String {
        let mut lines = Vec::new();
        for entry in entries.iter().filter(|e| e.level <= levels) {
            *depth = level.max(*depth);
            *index += 1;
            let above = file.clone();
            let (label, href) = self.ep_entry(title, entry, file);
            lines.push(format!(
                "<navPoint id=\"nav_{index}\" playOrder=\"{index}\">\n<navLabel><text>{}</text></navLabel>\n<content src=\"{href}\"/>",
                without_elements(&label)
            ));
            let children = self.ep_ncx_level(
                title,
                &entry.children,
                levels,
                index,
                level + 1,
                depth,
                file,
            );
            if !children.is_empty() {
                lines.push(children);
            }
            lines.push("</navPoint>".to_owned());
            *file = above;
        }
        lines.join(LF)
    }

    // ---------------------------------------------------------------------------------
    // Blocks
    // ---------------------------------------------------------------------------------

    /// `output_content`: the text of a block as a paragraph, or its blocks.
    fn ep_content(&self, block: &Block) -> String {
        let content = self.block_content(block);
        if block.simple || matches!(block.content, Content::Inlines(_)) {
            format!("<p>{content}</p>")
        } else {
            content
        }
    }

    fn ep_id(block: &Block) -> String {
        id_attribute(block.id.as_deref())
    }

    /// The title of a figure, with its caption.
    fn ep_figcaption(&self, block: &Block) -> String {
        self.captioned_title(block)
            .map_or(String::new(), |t| format!("<figcaption>{t}</figcaption>"))
    }

    pub(super) fn ep_block(&self, block: &Block) -> String {
        match block.name.as_str() {
            "section" => self.ep_section(block),
            "heading" => {
                let h = block.level.unwrap_or(1) + 1;
                format!(
                    "<h{h}{} class=\"discrete{}\">{}</h{h}>",
                    Self::ep_id(block),
                    spaced(self.role(block).as_deref()),
                    self.title(block).unwrap_or_default()
                )
            }
            "paragraph" => self.ep_paragraph(block),
            "admonition" => self.ep_admonition(block),
            "listing" => self.ep_listing(block),
            "literal" => format!(
                "<figure{} class=\"literalblock{}\">\n{}\n<div class=\"content\"><pre class=\"screen\">{}</pre></div>\n</figure>",
                Self::ep_id(block),
                spaced(self.role(block).as_deref()),
                self.ep_figcaption(block),
                self.block_content(block)
            ),
            "example" => format!(
                "<div{} class=\"example\">\n{}<div class=\"example-content\">\n{}\n</div>\n</div>",
                Self::ep_id(block),
                self.captioned_title(block)
                    .map_or(String::new(), |t| format!(
                        "<div class=\"example-title\">{t}</div>"
                    )),
                self.ep_content(block)
            ),
            "sidebar" => {
                let (class, title, heading) = match self.title(block) {
                    Some(title) => (
                        "sidebar titled",
                        format!(" title=\"{}\"", attribute_text(&title)),
                        format!("<h2>{title}</h2>\n"),
                    ),
                    None => ("sidebar", String::new(), String::new()),
                };
                format!(
                    "<aside{} class=\"{class}\"{title} epub:type=\"sidebar\">\n{heading}<div class=\"content\">\n{}\n</div>\n</aside>",
                    Self::ep_id(block),
                    self.ep_content(block)
                )
            }
            "open" => {
                let content = self.ep_content(block);
                let role = self.role(block);
                if block.id.is_none() && role.is_none() {
                    return content;
                }
                format!(
                    "<div{}{}>\n{content}\n</div>",
                    Self::ep_id(block),
                    role.map_or(String::new(), |r| format!(" class=\"{r}\""))
                )
            }
            "quote" => self.ep_quote(block),
            "verse" => self.ep_verse(block),
            "pass" => {
                let content = self.block_content(block);
                if content == "<?hard-pagebreak?>" {
                    "<hr epub:type=\"pagebreak\" class=\"pagebreak\"/>".to_owned()
                } else {
                    content
                }
            }
            "stem" => self.ep_stem(block),
            "list" => match block.variant.as_deref() {
                Some("ordered") => self.ep_list(block, true),
                Some("callout") => self.ep_colist(block),
                _ => self.ep_list(block, false),
            },
            "dlist" => self.ep_dlist(block),
            "break" if block.variant.as_deref() == Some("page") => {
                "<hr epub:type=\"pagebreak\" class=\"pagebreak\"/>".to_owned()
            }
            "break" => "<hr class=\"thematicbreak\"/>".to_owned(),
            "image" => self.ep_image(block),
            "audio" => self.ep_audio(block),
            "video" => self.ep_video(block),
            "table" => self.ep_table(block),
            // `toc::[]`: the table of contents is a document of its own
            _ => String::new(),
        }
    }

    fn ep_section_content(&self, block: &Block) -> String {
        let before = self.in_part.replace(block.level == Some(0));
        let content = self.block_content(block);
        self.in_part.set(before);
        content
    }

    fn ep_section(&self, block: &Block) -> String {
        if self.ep_is_chapter(block)
            && let Some(id) = &block.id
        {
            self.ep_chapter(id, Source::Section(block), "");
            return String::new();
        }
        let level = block.level.unwrap_or(1);
        let h = level.clamp(1, 6);
        let kind = match block.metadata.attr("sectname") {
            None | Some("section") => String::new(),
            Some(name) => format!(" epub:type=\"{name}\""),
        };
        let title = self.ep_numbered_title(block);
        let content = self.ep_section_content(block);
        let content = if content.is_empty() {
            String::new()
        } else {
            format!("\n          {content}")
        };
        format!(
            "<section class=\"sect{level}{}\" title={}{kind}>\n<h{h} id=\"{}\">{title}</h{h}>{content}\n</section>",
            spaced(self.role(block).as_deref()),
            quoted(&title),
            block.id.as_deref().unwrap_or_default()
        )
    }

    fn ep_paragraph(&self, block: &Block) -> String {
        let has_role = |r: &str| block.metadata.roles.iter().any(|x| x == r);
        // a title runs in the text
        let head = self.title(block).map_or(String::new(), |title| {
            let stop = block
                .metadata
                .attr("head-stop")
                .unwrap_or(if has_role("stack-head") { "" } else { "." });
            let stop = if ends_with_punctuation(&title) {
                ""
            } else {
                stop
            };
            format!("<strong class=\"head\">{title}{stop}</strong> ")
        });
        let content = if has_role("signature") {
            let mut block = block.clone();
            block.metadata.options.push("hardbreaks".to_owned());
            self.block_content(&block)
        } else {
            self.block_content(block)
        };
        format!(
            "<p{}{}>{head}{content}</p>",
            Self::ep_id(block),
            self.role(block)
                .map_or(String::new(), |r| format!(" class=\"{r}\""))
        )
    }

    fn ep_admonition(&self, block: &Block) -> String {
        let name = block.variant.as_deref().unwrap_or("note");
        let label = block
            .caption
            .clone()
            .or_else(|| {
                self.attr(block, &format!("{name}-caption"))
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let (title, heading) = match self.title(block) {
            Some(title) => (
                format!("{label}: {}", attribute_text(&title)),
                format!("<h2>{title}</h2>\n"),
            ),
            None => (label, String::new()),
        };
        format!(
            "<aside{} class=\"admonition {name}{}\" title=\"{title}\" epub:type=\"{}\">\n{heading}<div class=\"content\">\n{}\n</div>\n</aside>",
            Self::ep_id(block),
            spaced(self.role(block).as_deref()),
            if name == "tip" { "tip" } else { "notice" },
            self.ep_content(block)
        )
    }

    fn ep_listing(&self, block: &Block) -> String {
        let nowrap = block.metadata.has_option("nowrap") || self.doc_attr("prewrap").is_none();
        let nowrap_class = if nowrap { " nowrap" } else { "" };
        let source = self.is_source(block);
        let lang = source.then(|| self.source_language(block)).flatten();
        let highlighted = source
            .then(|| self.doc_attr("source-highlighter"))
            .flatten()
            .and_then(|name| self.syntax_highlighted(block, name, lang, nowrap));
        let pre = highlighted.unwrap_or_else(|| {
            let content = self.block_content(block);
            if source {
                let lang = lang.map_or(String::new(), |l| {
                    format!(" class=\"language-{l}\" data-lang=\"{l}\"")
                });
                format!("<pre class=\"highlight{nowrap_class}\"><code{lang}>{content}</code></pre>")
            } else if nowrap {
                format!("<pre class=\"nowrap\">{content}</pre>")
            } else {
                format!("<pre>{content}</pre>")
            }
        });
        format!(
            "<figure{} class=\"listing{}\">{}\n        {pre}\n</figure>",
            Self::ep_id(block),
            if block.metadata.has_option("unbreakable") {
                " coalesce"
            } else {
                ""
            },
            self.ep_figcaption(block)
        )
    }

    /// A formula: in MathML from AsciiMath (Ruby needs the asciimath gem for it), as written
    /// from LaTeX.
    fn ep_stem(&self, block: &Block) -> String {
        if self.stem_style(block) != "asciimath" {
            return self.ep_listing(block);
        }
        let before = self.unescaped.replace(true);
        let equation = self.block_content(block);
        self.unescaped.set(before);
        self.ep().in_chapter(|c| c.mathml = true);
        format!(
            "<figure{} class=\"{}\">\n{}\n<div class=\"content\">\n{}\n</div>\n</figure>",
            Self::ep_id(block),
            spaced(self.role(block).as_deref()),
            self.ep_figcaption(block),
            mathml(&equation)
        )
    }

    /// The attribution of a quote or a verse, and its source in a `cite`.
    fn ep_attribution(&self, block: &Block) -> Vec<String> {
        let value = |name: &str| match block.metadata.inline(name) {
            Some(inlines) => Some(self.inlines(inlines)),
            None => block.metadata.attr(name).map(str::to_owned),
        };
        let mut result: Vec<String> = value("attribution").into_iter().collect();
        result.extend(
            value("citetitle")
                .map(|c| format!("<cite title=\"{}\">{c}</cite>", attribute_text(&c))),
        );
        result
    }

    fn ep_quote(&self, block: &Block) -> String {
        let mut footer = self.ep_attribution(block);
        footer.extend(
            self.title(block)
                .map(|t| format!("<span class=\"context\">{t}</span>")),
        );
        let footer = if footer.is_empty() {
            String::new()
        } else {
            format!("\n<footer>~ {}</footer>", footer.join(" "))
        };
        format!(
            "<div{} class=\"blockquote{}\">\n<blockquote>\n{}{footer}\n</blockquote>\n</div>",
            Self::ep_id(block),
            spaced(self.role(block).as_deref()),
            self.ep_content(block).trim()
        )
    }

    fn ep_verse(&self, block: &Block) -> String {
        let footer = self.ep_attribution(block);
        let footer = if footer.is_empty() {
            String::new()
        } else {
            format!(
                "\n<span class=\"attribution\">~ {}</span>",
                footer.join(", ")
            )
        };
        format!(
            "<div{} class=\"verse{}\">\n<pre>{}{footer}</pre>\n</div>",
            Self::ep_id(block),
            spaced(self.role(block).as_deref()),
            self.block_content(block)
        )
    }

    fn ep_list_heading(&self, block: &Block) -> Option<String> {
        self.title(block)
            .map(|t| format!("<div class=\"list-heading\">{t}</div>"))
    }

    fn ep_list(&self, block: &Block, ordered: bool) -> String {
        let (tag, kind) = if ordered {
            ("ol", "ordered-list")
        } else {
            ("ul", "itemized-list")
        };
        let style = if ordered {
            Some(Self::olist_style(block))
        } else {
            block.style.clone()
        };
        let m = &block.metadata;
        let classes: Vec<&str> = style
            .as_deref()
            .into_iter()
            .chain(m.has_option("brief").then_some("brief"))
            .collect();
        let class = if classes.is_empty() {
            String::new()
        } else {
            format!(" class=\"{}\"", classes.join(" "))
        };
        let start = m
            .attr("start")
            .filter(|_| ordered)
            .map_or(String::new(), |s| format!(" start=\"{s}\""));
        let reversed = if ordered && m.has_option("reversed") {
            " reversed=\"reversed\""
        } else {
            ""
        };
        // whether an item holds more than a list
        let complex = Self::items(block).iter().any(|item| {
            !matches!(
                item.blocks.as_slice(),
                [] | [Block { .. }] if item.blocks.iter().all(|b| matches!(b.name.as_str(), "list" | "dlist"))
            )
        });
        let mut lines = vec![format!(
            "<div{} class=\"{kind}{}{}{}\">",
            Self::ep_id(block),
            spaced(style.as_deref()),
            spaced(self.role(block).as_deref()),
            if complex { " complex" } else { "" }
        )];
        lines.extend(self.ep_list_heading(block));
        lines.push(format!("<{tag}{class}{start}{reversed}>"));
        for item in Self::items(block) {
            lines.push(format!(
                "<li>\n<span class=\"principal\">{}</span>",
                self.item_text(item)
            ));
            if !item.blocks.is_empty() {
                lines.push(self.blocks(&item.blocks));
            }
            lines.push("</li>".to_owned());
        }
        lines.push(format!("</{tag}>\n</div>"));
        lines.join(LF)
    }

    fn ep_colist(&self, block: &Block) -> String {
        let mut lines = vec!["<div class=\"callout-list\">".to_owned()];
        let items = Self::items(block);
        if self.attr(block, "icons") == Some("font") {
            lines.push("<ol>".to_owned());
            for (k, item) in items.iter().enumerate() {
                lines.push(format!(
                    "<li><i class=\"conum\" data-value=\"{}\">{}</i> {}{}</li>",
                    k + 1,
                    conum(k + 1),
                    self.item_text(item),
                    self.blocks(&item.blocks)
                ));
            }
            lines.push("</ol>".to_owned());
        } else {
            lines.push("<table class=\"callout-list\">".to_owned());
            for (k, item) in items.iter().enumerate() {
                let number = k + 1;
                let src = self.ep_register(
                    &self.icon_uri(block, &format!("callouts/{number}")),
                    "image",
                );
                let blocks = if item.blocks.is_empty() {
                    String::new()
                } else {
                    format!("\n{}", self.blocks(&item.blocks))
                };
                lines.push("<tr>".to_owned());
                lines.push(format!(
                    "<td class=\"conum\"><img class=\"conum\" src=\"{src}\" alt=\"{number}\"/></td>"
                ));
                lines.push(format!("<td>{}{blocks}</td>", self.item_text(item)));
                lines.push("</tr>".to_owned());
            }
            lines.push("</table>".to_owned());
        }
        lines.push("</div>".to_owned());
        lines.join(LF)
    }

    fn ep_dlist(&self, block: &Block) -> String {
        let m = &block.metadata;
        let role = self.role(block);
        let style = block.style.as_deref();
        let class = match style {
            Some("horizontal") => format!("hdlist{}", spaced(role.as_deref())),
            Some(style @ ("itemized" | "ordered")) => {
                format!("dlist {style}-list{}", spaced(role.as_deref()))
            }
            _ => "description-list".to_owned(),
        };
        let mut lines = vec![format!("<div{} class=\"{class}\">", Self::ep_id(block))];
        lines.extend(self.ep_list_heading(block));
        let items = Self::items(block);
        match style {
            Some(style @ ("itemized" | "ordered")) => {
                let tag = if style == "itemized" { "ul" } else { "ol" };
                let stop =
                    m.attr("subject-stop")
                        .unwrap_or(if m.roles.iter().any(|r| r == "stack") {
                            ""
                        } else {
                            ":"
                        });
                lines.push(format!(
                    "<{tag}{}{}>",
                    if m.has_option("brief") {
                        " class=\"brief\""
                    } else {
                        ""
                    },
                    if tag == "ol" && m.has_option("reversed") {
                        " reversed=\"reversed\""
                    } else {
                        ""
                    }
                ));
                for item in items {
                    let subject = item
                        .terms
                        .first()
                        .map(|t| self.inlines(t))
                        .unwrap_or_default();
                    let stop = if ends_with_punctuation(&plain(&subject)) {
                        ""
                    } else {
                        stop
                    };
                    let text = if item.principal.is_some() {
                        format!(
                            " <span class=\"supporting\">{}</span>",
                            self.item_text(item)
                        )
                    } else {
                        String::new()
                    };
                    lines.push("<li>".to_owned());
                    lines.push(format!(
                        "<span class=\"principal\"><strong class=\"subject\">{subject}{stop}</strong>{text}</span>"
                    ));
                    if !item.blocks.is_empty() {
                        lines.push(self.blocks(&item.blocks));
                    }
                    lines.push("</li>".to_owned());
                }
                lines.push(format!("</{tag}>"));
            }
            Some("horizontal") => {
                lines.push("<table>".to_owned());
                let widths = [m.attr("labelwidth"), m.attr("itemwidth")];
                if widths.iter().any(Option::is_some) {
                    lines.push("<colgroup>".to_owned());
                    for width in widths {
                        lines.push(format!(
                            "<col{} />",
                            width.map_or(String::new(), |w| format!(
                                " style=\"width: {}%;\"",
                                w.strip_suffix('%').unwrap_or(w)
                            ))
                        ));
                    }
                    lines.push("</colgroup>".to_owned());
                }
                for item in items {
                    lines.push("<tr>".to_owned());
                    lines.push(format!(
                        "<td class=\"hdlist1{}\">",
                        if m.has_option("strong") {
                            " strong"
                        } else {
                            ""
                        }
                    ));
                    for (k, term) in item.terms.iter().enumerate() {
                        if k > 0 {
                            lines.push("<br />".to_owned());
                        }
                        lines.push(format!("<p>\n{}\n</p>", self.inlines(term)));
                    }
                    lines.push("</td>\n<td class=\"hdlist2\">".to_owned());
                    if item.principal.is_some() {
                        lines.push(format!("<p>{}</p>", self.item_text(item)));
                    }
                    if !item.blocks.is_empty() {
                        lines.push(self.blocks(&item.blocks));
                    }
                    lines.push("</td>\n</tr>".to_owned());
                }
                lines.push("</table>".to_owned());
            }
            _ => {
                lines.push("<dl>".to_owned());
                for item in items {
                    for term in &item.terms {
                        lines.push(format!(
                            "<dt>\n<span class=\"term\">{}</span>\n</dt>",
                            self.inlines(term)
                        ));
                    }
                    if item.principal.is_none() && item.blocks.is_empty() {
                        continue;
                    }
                    lines.push("<dd>".to_owned());
                    if item.principal.is_some() {
                        lines.push(format!(
                            "<span class=\"principal\">{}</span>",
                            self.item_text(item)
                        ));
                    }
                    if !item.blocks.is_empty() {
                        lines.push(self.blocks(&item.blocks));
                    }
                    lines.push("</dd>".to_owned());
                }
                lines.push("</dl>".to_owned());
            }
        }
        lines.push("</div>".to_owned());
        lines.join(LF)
    }

    // ---------------------------------------------------------------------------------
    // Images, sounds and videos
    // ---------------------------------------------------------------------------------

    /// `register_media_file`: a file the publication must have. Returns its address there: its
    /// path from the directory of the document, or for a file outside of it, one in `media/`
    /// (Ruby leaves it out of the publication).
    fn ep_register(&self, target: &str, kind: &'static str) -> String {
        // an absolute path in the document's directory (`:imagesdir: {docdir}/images`)
        let target = self
            .doc_attr("docdir")
            .and_then(|dir| target.strip_prefix(dir)?.strip_prefix('/'))
            .unwrap_or(target);
        let remote = is_uriish(target) && !target.starts_with("data:");
        let href = if target.starts_with("data:") || remote {
            target.to_owned()
        } else {
            let mut inside = target;
            while let Some(rest) = inside
                .strip_prefix("../")
                .or_else(|| inside.strip_prefix("./"))
                .or_else(|| inside.strip_prefix('/'))
            {
                inside = rest;
            }
            let outside = target.starts_with("../") || target.starts_with('/');
            format!(
                "{}{}",
                if outside { "media/" } else { "" },
                inside.replace(' ', "%20")
            )
        };
        // `./images/icons/note.png` stays so in the chapter
        let src = if href.starts_with("media/") {
            href.clone()
        } else {
            target.replace(' ', "%20")
        };
        let state = self.ep();
        if state.dry.get() {
            return src;
        }
        let svg = target.ends_with(".svg") || target.starts_with("data:image/svg+xml");
        state.in_chapter(|c| {
            c.svg |= svg;
            c.remote |= remote;
        });
        if !target.starts_with("data:") {
            let mut media = state.media.borrow_mut();
            if media.iter().all(|m| m.href != href) {
                media.push(Media {
                    target: target.to_owned(),
                    href: href.clone(),
                    kind,
                });
            }
        }
        src
    }

    /// `resolve_image_attrs`: the alternate text and the width of an image. Never its height:
    /// some readers stretch an image that has only one.
    fn ep_image_attributes(attributes: &BTreeMap<String, String>, alt: &str) -> Vec<String> {
        let mut result = Vec::new();
        if !alt.is_empty() {
            result.push(format!("alt=\"{}\"", encode_attribute_value(alt)));
        }
        if let Some(width) = attributes.get("scaledwidth") {
            result.push(format!("style=\"width: {width}\""));
        } else if let Some(width) = attributes.get("width") {
            let percent = width
                .strip_suffix('%')
                .is_some_and(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit()));
            result.push(if percent {
                format!("style=\"width: {width}\"")
            } else {
                format!("width=\"{width}\"")
            });
        }
        result
    }

    fn ep_image(&self, block: &Block) -> String {
        let target = self.ep_register(
            &self.image_uri(block, block.target.as_deref().unwrap_or_default()),
            "image",
        );
        let attributes =
            Self::ep_image_attributes(&block.metadata.attributes, &self.image_alt(block));
        let caption = self
            .captioned_title(block)
            .map_or(String::new(), |t| format!("\n<figcaption>{t}</figcaption>"));
        format!(
            "<figure{} class=\"image{}{}\">\n<div class=\"content\">\n<img src=\"{target}\"{} />\n</div>{caption}\n</figure>",
            Self::ep_id(block),
            spaced(self.role(block).as_deref()),
            spaced(block.metadata.attr("float")),
            spaced(Some(&attributes.join(" ")))
        )
    }

    /// The part of a sound or a video to play.
    fn ep_time(block: &Block) -> String {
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

    fn ep_flag(block: &Block, option: &str, on: bool, name: &str) -> String {
        if block.metadata.has_option(option) == on {
            format!(" {name}=\"{name}\"")
        } else {
            String::new()
        }
    }

    fn ep_audio(&self, block: &Block) -> String {
        let target = self.ep_register(
            &self.media_uri(block, block.target.as_deref().unwrap_or_default()),
            "audio",
        );
        let caption = self
            .captioned_title(block)
            .map_or(String::new(), |t| format!("\n<figcaption>{t}</figcaption>"));
        format!(
            "<figure{} class=\"audioblock{}\">{caption}\n<div class=\"content\">\n<audio src=\"{target}{}\"{}{}{}>\n<div>Your Reading System does not support (this) audio.</div>\n</audio>\n</div>\n</figure>",
            Self::ep_id(block),
            spaced(self.role(block).as_deref()),
            Self::ep_time(block),
            Self::ep_flag(block, "autoplay", true, "autoplay"),
            Self::ep_flag(block, "nocontrols", false, "controls"),
            Self::ep_flag(block, "loop", true, "loop"),
        )
    }

    fn ep_video(&self, block: &Block) -> String {
        let m = &block.metadata;
        let target = self.ep_register(
            &self.media_uri(block, block.target.as_deref().unwrap_or_default()),
            "video",
        );
        let caption = self
            .captioned_title(block)
            .map_or(String::new(), |t| format!("\n<figcaption>{t}</figcaption>"));
        let size = |name: &str| {
            m.attr(name)
                .map_or(String::new(), |v| format!(" {name}=\"{v}\""))
        };
        let poster = match m.attr("poster").filter(|p| !p.is_empty()) {
            Some(poster) => {
                let poster = self.ep_register(&self.media_uri(block, poster), "image");
                format!(" poster=\"{poster}\"")
            }
            None => String::new(),
        };
        format!(
            "<figure{} class=\"video{}{}\">{caption}\n<div class=\"content\">\n<video src=\"{target}{}\"{}{}{}{poster}{}{}>\n<div>Your Reading System does not support (this) video.</div>\n</video>\n</div>\n</figure>",
            Self::ep_id(block),
            spaced(self.role(block).as_deref()),
            spaced(m.attr("float")),
            Self::ep_time(block),
            size("width"),
            size("height"),
            Self::ep_flag(block, "autoplay", true, "autoplay"),
            Self::ep_flag(block, "nocontrols", false, "controls"),
            Self::ep_flag(block, "loop", true, "loop"),
        )
    }

    // ---------------------------------------------------------------------------------
    // Tables
    // ---------------------------------------------------------------------------------

    fn ep_table(&self, block: &Block) -> String {
        let Content::Table(table) = &block.content else {
            return String::new();
        };
        let m = &block.metadata;
        let attr = |name: &str| {
            m.attr(name)
                .or_else(|| self.attr(block, &format!("table-{name}")))
                .unwrap_or("rows")
        };
        let mut classes = vec![
            "table".to_owned(),
            format!("table-framed-{}", attr("frame")),
            format!("table-grid-{}", attr("grid")),
        ];
        classes.extend(self.role(block));
        classes.extend(m.attr("float").map(str::to_owned));
        let autowidth = m.has_option("autowidth");
        let style = if autowidth && m.attr("width").is_none() {
            classes.push("fit-content".to_owned());
            String::new()
        } else {
            format!(
                " style=\"width: {}%;\"",
                m.attr("tablepcwidth").unwrap_or("100")
            )
        };
        let mut lines = vec![
            "<div class=\"table\">\n<div class=\"content\">".to_owned(),
            format!(
                "<table{} class=\"{}\"{style}>",
                Self::ep_id(block),
                classes.join(" ")
            ),
        ];
        lines.extend(
            self.captioned_title(block)
                .map(|t| format!("<caption>{t}</caption>")),
        );
        let groups = [
            ("head", &table.head),
            ("body", &table.body),
            ("foot", &table.foot),
        ];
        if groups.iter().any(|(_, rows)| !rows.is_empty()) {
            lines.push("<colgroup>".to_owned());
            for column in &table.columns {
                lines.push(if autowidth || column.autowidth {
                    "<col/>".to_owned()
                } else {
                    format!("<col style=\"width: {}%;\" />", column.pcwidth)
                });
            }
            lines.push("</colgroup>".to_owned());
        }
        for (group, rows) in groups {
            if rows.is_empty() {
                continue;
            }
            lines.push(format!("<t{group}>"));
            for row in rows {
                lines.push("<tr>".to_owned());
                for cell in row {
                    let head = group == "head";
                    let tag = if head || cell.style == Some('h') {
                        "th"
                    } else {
                        "td"
                    };
                    let span = |name: &str, n: Option<usize>| {
                        n.map_or(String::new(), |n| format!(" {name}=\"{n}\""))
                    };
                    let content = self.ep_cell(cell, head);
                    let color = cell.bgcolor.as_ref().map_or(String::new(), |c| {
                        format!(" style=\"background-color: {c}\"")
                    });
                    lines.push(format!(
                        "<{tag} class=\"halign-{} valign-{}\"{}{}{color}>{content}</{tag}>",
                        cell.halign,
                        cell.valign,
                        span("colspan", cell.colspan),
                        span("rowspan", cell.rowspan)
                    ));
                }
                lines.push("</tr>".to_owned());
            }
            lines.push(format!("</t{group}>"));
        }
        lines.push("</table>\n</div>\n</div>".to_owned());
        lines.join(LF)
    }

    fn ep_cell(&self, cell: &model::Cell, head: bool) -> String {
        let paragraphs: Vec<String> = match &cell.content {
            CellContent::Document(doc) => {
                let content = match &doc.nested {
                    Some(nested) => {
                        let inner = self.nested(&nested.0, &doc.blocks);
                        let content = inner.blocks(&doc.blocks);
                        if inner.highlighted.get() {
                            self.highlighted.set(true);
                        }
                        content
                    }
                    None => self.blocks(&doc.blocks),
                };
                return format!("<div class=\"embed\">{content}</div>");
            }
            CellContent::Literal(text) => {
                let before = self.verbatim.replace(true);
                let text = self.inlines(text);
                self.verbatim.set(before);
                return format!("<div class=\"literal\"><pre>{text}</pre></div>");
            }
            CellContent::Text(text) => vec![self.inlines(text)],
            CellContent::Paragraphs(paragraphs) => {
                paragraphs.iter().map(|p| self.inlines(p)).collect()
            }
        };
        if head {
            return paragraphs.join("\n\n");
        }
        if paragraphs.iter().all(String::is_empty) {
            return String::new();
        }
        paragraphs
            .iter()
            .map(|text| {
                let text = match cell.style {
                    Some('e') => format!("<em>{text}</em>"),
                    Some('m') => format!("<code class=\"literal\">{text}</code>"),
                    Some('s') => format!("<strong>{text}</strong>"),
                    _ => text.clone(),
                };
                format!("<p class=\"tableblock\">{text}</p>")
            })
            .collect()
    }

    // ---------------------------------------------------------------------------------
    // Inlines
    // ---------------------------------------------------------------------------------

    /// The XHTML of an inline node; the text itself is [`Html5::inline`]'s.
    pub(super) fn ep_inline(&self, inline: &Inline) -> String {
        match inline {
            Inline::Text { .. } | Inline::IndexTerms { .. } => String::new(),
            Inline::IndexTerm { inlines, .. } => self.inlines(inlines),
            Inline::Span {
                variant,
                attrlist,
                inlines,
                ..
            } => {
                let text = self.inlines(inlines);
                let (tag, open, close) = match variant {
                    SpanVariant::Strong => ("strong", "", ""),
                    SpanVariant::Emphasis => ("em", "", ""),
                    SpanVariant::Code => ("code", "", ""),
                    SpanVariant::Mark if attrlist.is_some() => ("", "", ""),
                    SpanVariant::Mark => ("mark", "", ""),
                    SpanVariant::Superscript => ("sup", "", ""),
                    SpanVariant::Subscript => ("sub", "", ""),
                    SpanVariant::DoubleQuoted => ("", "\u{201c}", "\u{201d}"),
                    SpanVariant::SingleQuoted => ("", "\u{2018}", "\u{2019}"),
                };
                let (id, mut role) = attrlist
                    .as_deref()
                    .map(quoted_text_attributes)
                    .unwrap_or_default();
                if tag == "code" {
                    role = Some(match role {
                        Some(role) => format!("{role} literal"),
                        None => "literal".to_owned(),
                    });
                }
                let attributes = format!(
                    "{}{}",
                    id_attribute(id.as_deref()),
                    role.map_or(String::new(), |r| format!(" class=\"{r}\""))
                );
                if !tag.is_empty() {
                    format!("<{tag}{attributes}>{text}</{tag}>")
                } else if attributes.is_empty() {
                    format!("{open}{text}{close}")
                } else {
                    format!("<span{attributes}>{open}{text}{close}</span>")
                }
            }
            Inline::Ref {
                variant: RefVariant::Link,
                target,
                inlines,
                ..
            } => format!(
                "<a href=\"{}\" class=\"link\">{}</a>",
                super::escape_attr(target),
                self.inlines(inlines)
            ),
            Inline::Ref {
                variant: RefVariant::Xref,
                target,
                inlines,
                xref,
                attributes,
                location,
            } => {
                let style = self.xrefstyle(attributes, *location);
                self.ep_xref(target, xref.as_ref(), inlines, style)
            }
            Inline::Pass {
                name,
                monospace,
                inlines,
                location,
            } => {
                let latex = match name.as_deref() {
                    Some("latexmath:") => true,
                    Some("asciimath:") => false,
                    Some("stem:") => matches!(
                        self.attr_at("stem", location.map_or(0, |l| l.0)),
                        Some("latexmath" | "latex" | "tex")
                    ),
                    _ if *monospace => {
                        return format!("<code class=\"literal\">{}</code>", self.inlines(inlines));
                    }
                    _ => return self.inlines(inlines),
                };
                let equation = if latex {
                    self.inlines(inlines)
                } else {
                    let before = self.unescaped.replace(true);
                    let equation = self.inlines(inlines);
                    self.unescaped.set(before);
                    self.ep().in_chapter(|c| c.mathml = true);
                    mathml(&equation)
                };
                format!("<code class=\"literal\">{equation}</code>")
            }
            Inline::Footnote {
                id,
                reference,
                unresolved,
                inlines,
                location,
            } => {
                if let Some(loc) = location
                    && let Some(html) = self.converted_footnotes.borrow().get(loc)
                {
                    return html.clone();
                }
                let html = self.ep_footnote(id.as_deref(), *reference, *unresolved, inlines);
                if let Some(loc) = location {
                    self.converted_footnotes
                        .borrow_mut()
                        .insert(*loc, html.clone());
                }
                html
            }
            Inline::Image {
                icon,
                target,
                attributes,
                alt,
                ..
            } => self.ep_inline_image(*icon, target, attributes, alt),
            Inline::Kbd { keys, .. } => {
                let keys: Vec<String> = keys
                    .iter()
                    .map(|k| format!("<kbd>{}</kbd>", escape(k)))
                    .collect();
                match keys.as_slice() {
                    [key] => key.clone(),
                    keys => format!("<span class=\"keyseq\">{}</span>", keys.join("+")),
                }
            }
            Inline::Button { inlines } => {
                format!("<b class=\"button\">{}</b>", self.inlines(inlines))
            }
            Inline::Menu { items, .. } => {
                const CARET: &str = "&#xa0;<span class=\"caret\">&#x203a;</span> ";
                let items: Vec<String> = items.iter().map(|i| self.inlines(i)).collect();
                match items.as_slice() {
                    [] => String::new(),
                    [menu] => format!("<span class=\"menu\">{menu}</span>"),
                    [menu, submenus @ .., item] => {
                        let submenus: String = submenus
                            .iter()
                            .map(|s| format!("<span class=\"submenu\">{s}</span>{CARET}"))
                            .collect();
                        format!(
                            "<span class=\"menuseq\"><span class=\"menu\">{menu}</span>{CARET}{submenus}<span class=\"menuitem\">{item}</span></span>"
                        )
                    }
                }
            }
            Inline::Anchor {
                id,
                reftext,
                bibliography,
                ..
            } => {
                let label = if *bibliography {
                    let text = escape(reftext.as_ref().unwrap_or(id));
                    if text.starts_with('[') {
                        text
                    } else {
                        format!("[{text}]")
                    }
                } else {
                    String::new()
                };
                format!("<a id=\"{id}\"></a>{label}")
            }
            Inline::Break { .. } => self.line_break().to_owned(),
            Inline::Callout { number, .. } => {
                if self.doc_attr("icons") == Some("font") {
                    let sign = conum(ruby_to_i(number).max(1) as usize);
                    format!("<i class=\"conum\" data-value=\"{number}\">{sign}</i>")
                } else {
                    let src = self.ep_register(
                        &self.inline_icon_uri(&format!("callouts/{number}")),
                        "image",
                    );
                    format!("<img src=\"{src}\" class=\"inline conum\"/>")
                }
            }
        }
    }

    fn ep_xref(
        &self,
        target: &str,
        xref: Option<&model::XrefTarget>,
        inlines: &[Inline],
        style: Option<&str>,
    ) -> String {
        let state = self.ep();
        let text = (!inlines.is_empty()).then(|| self.inlines(inlines));
        let mut fragment = target.to_owned();
        if let Some(x) = xref
            && let Some(path) = &x.path
        {
            if x.src2src && self.is_this_document(path) {
                fragment = x.fragment.clone().unwrap_or_default();
            } else {
                let (href, file) = self.xref_file(x, path);
                return format!(
                    "<a href=\"{href}\" class=\"xref\">{}</a>",
                    text.unwrap_or(file)
                );
            }
        }
        let mut id = self.resolve_fragment(fragment);
        let chapter = state
            .current
            .borrow()
            .last()
            .map(|&k| state.chapters.borrow()[k].name.clone());
        let root = state.root_id.borrow().clone();
        let to_document = id.is_empty() || id == root;
        let text = text.or_else(|| {
            if to_document {
                self.document_xreftext()
            } else {
                self.ep_reftext(&id, style)
            }
        });
        if to_document && self.ep_book() {
            // the first chapter stands for the document
            if let Some(first) = state.chapters.borrow().first() {
                id = first.name.clone();
            }
        } else if id.is_empty() {
            id = root;
        }
        let own = state.chapter_ids.borrow().get(&id).cloned();
        let home = own
            .clone()
            .or_else(|| state.homes.borrow().get(&id).cloned());
        let (mark, href) = match home {
            None => {
                state.warn(format!("invalid reference to unknown anchor: {id}"));
                (None, format!("#{id}"))
            }
            Some(home) if Some(&home) == chapter.as_ref() => (
                Some(format!("xref-{id}")),
                format!("#{}", own.as_ref().unwrap_or(&id)),
            ),
            Some(home) if own.is_some() => (Some(format!("xref--{id}")), format!("{home}.xhtml")),
            Some(home) => (
                Some(format!("xref--{home}--{id}")),
                format!("{home}.xhtml#{id}"),
            ),
        };
        let mark = mark.filter(|_| state.seen.borrow_mut().insert(id.clone()));
        format!(
            "<a{} href=\"{href}\" class=\"xref\">{}</a>",
            id_attribute(mark.as_deref()),
            text.unwrap_or_else(|| format!("[{id}]"))
        )
    }

    /// The text of the target of a cross reference (`xreftext`).
    fn ep_reftext(&self, id: &str, style: Option<&str>) -> Option<String> {
        let reftext = self.refs.borrow().get(id).cloned()??;
        if self.resolving_xref.replace(true) {
            return None;
        }
        let text = self.reference_text(reftext, style);
        self.resolving_xref.set(false);
        Some(if text.contains("<a") {
            drop_anchors(&text)
        } else {
            text
        })
    }

    fn ep_footnote(
        &self,
        id: Option<&str>,
        reference: bool,
        unresolved: bool,
        inlines: &[Inline],
    ) -> String {
        let state = self.ep();
        if unresolved {
            return format!(
                "<mark class=\"noteref\" title=\"Unresolved note reference\">{}</mark>",
                escape(id.unwrap_or_default())
            );
        }
        let link = |id: String, index: usize| {
            // a footnote of a chapter before is there (Ruby's link leads nowhere)
            let homes = state.note_homes.borrow();
            let file = homes.get(&index).map(|name| format!("{name}.xhtml"));
            let file = file.unwrap_or_default();
            format!(
                "<sup class=\"noteref\">[<a{id} href=\"{file}#note-{index}\" epub:type=\"noteref\">{index}</a>]</sup>"
            )
        };
        if reference && let Some(index) = id.and_then(|id| state.note_ids.borrow().get(id).copied())
        {
            return link(String::new(), index);
        }
        let text = self.inlines(inlines);
        let index = self.footnote_number.get() + 1;
        self.footnote_number.set(index);
        if !state.dry.get() {
            state.notes.borrow_mut().push((index, text));
            if let Some(id) = id {
                state.note_ids.borrow_mut().insert(id.to_owned(), index);
            }
        }
        link(id_attribute(id), index)
    }

    fn ep_inline_image(
        &self,
        icon: bool,
        target: &str,
        attributes: &BTreeMap<String, String>,
        alt: &[Inline],
    ) -> String {
        let get = |k: &str| attributes.get(k).map(String::as_str);
        if icon {
            let state = self.ep();
            if !state.dry.get() && !state.icons.borrow().iter().any(|i| i == target) {
                state.icons.borrow_mut().push(target.to_owned());
            }
            let mut class = format!("icon i-{target}");
            if let Some(size) = get("size") {
                class.push_str(&format!(" icon-{size}"));
            }
            if let Some(flip) = get("flip").and_then(|f| f.chars().next()) {
                class.push_str(&format!(" icon-flip-{flip}"));
            }
            if let Some(rotate) = get("rotate") {
                class.push_str(&format!(" icon-rotate-{rotate}"));
            }
            class.push_str(&spaced(get("role")));
            class.push_str(&spaced(get("float")));
            return format!("<i class=\"{class}\"></i>");
        }
        let dir = get("imagesdir")
            .or_else(|| self.doc_attr("imagesdir"))
            .unwrap_or_default();
        let target = self.ep_register(&self.asset_uri(target, dir, get("format")), "image");
        let mut result = Self::ep_image_attributes(attributes, &self.inlines(alt));
        result.push(format!(
            "class=\"inline{}{}\"",
            spaced(get("role")),
            spaced(get("float"))
        ));
        format!("<img src=\"{target}\" {}/>", result.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas() {
        let of = |equation: &str| {
            let math = mathml(equation);
            math.strip_prefix(&format!("<math xmlns=\"{MATHML}\">"))
                .and_then(|m| m.strip_suffix("</math>"))
                .unwrap_or_else(|| panic!("{math}"))
                .to_owned()
        };
        assert_eq!(of("x < y"), "<mi>x</mi><mo>&lt;</mo><mi>y</mi>");
        assert_eq!(of("\"a < é\""), "<mtext>a &lt; é</mtext>");
        assert_eq!(of("π r^2"), "<mi>π</mi><msup><mi>r</mi><mn>2</mn></msup>");
        assert_eq!(
            numeric_references("a&nbsp;&amp;&x;".to_owned()),
            "a&#160;&amp;&x;"
        );
    }

    /// No sequence of symbols stops the converter.
    #[test]
    fn random_formulas() {
        const PARTS: [&str; 40] = [
            "x", "y", "1", "2.5", ".", "sqrt", "root", "frac", "sum", "int", "(", ")", "[", "]",
            "{", "}", "|", "||", "^", "_", "/", "//", "\\", "\"", "text(", "é", "π", "<", ">", "&",
            "&#", " ", "\n", "bb", "color", "{:", ":}", ",", "hat", "\u{1}",
        ];
        let mut seed = 7u32;
        for _ in 0..100_000 {
            let mut formula = String::new();
            for _ in 0..(seed >> 8) % 12 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                formula.push_str(PARTS[(seed >> 16) as usize % PARTS.len()]);
            }
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let math = mathml(&formula);
            assert_eq!(math.matches("<math").count(), 1, "{formula:?}: {math}");
        }
    }
}
