//! The `docbook5` backend: DocBook 5, as Asciidoctor's `DocBook5Converter`
//! (`lib/asciidoctor/converter/docbook5.rb`) writes it, one function per `convert_*` method.
//!
//! It is the HTML converter with other elements: the first pass (ids, captions, references),
//! the titles converted once, the attributes and the text are those of [`Html5`], whose
//! `docbook` field sends the blocks and the inline nodes here.

use std::collections::BTreeMap;

use asciidocrs_parser::ast::SpanVariant;
use asciidocrs_parser::model::{self, Block, CellContent, Content, Inline, RefVariant};
use asciidocrs_parser::{Parse, subs};

use super::document::docinfo;
use super::{Html5, LF, escape, escape_into, quoted_text_attributes, ruby_to_i};

/// Converts a parsed document to DocBook 5; `standalone` for a whole document, else its body
/// (`convert_embedded`). The document must be parsed with the attributes of the backend
/// ([`crate::Options::set_backend`]).
pub fn convert(parse: &Parse, standalone: bool) -> String {
    let mut doc = model::document(parse);
    let mut converter = Html5::new(parse);
    converter.docbook = true;
    converter.prepare(&mut doc);
    if standalone && converter.doc_attr("doctype") != Some("inline") {
        converter.db_document(&doc)
    } else {
        converter.db_embedded(&doc)
    }
}

/// The callouts of the document (`Callouts`), numbered in order: the ids of a list are
/// `CO1-1`, `CO1-2`..., those of the next `CO2-1`...
#[derive(Default)]
pub(super) struct Callouts {
    /// How many lists came before.
    lists: usize,
    /// The numbers of the callouts of the next list, in order.
    numbers: Vec<String>,
}

impl Callouts {
    fn id(&self, index: usize) -> String {
        format!("CO{}-{}", self.lists + 1, index + 1)
    }

    /// The ids of the callouts an item of the list explains.
    fn ids(&self, number: usize) -> String {
        let number = number.to_string();
        let ids: Vec<String> = (0..self.numbers.len())
            .filter(|&k| self.numbers[k] == number)
            .map(|k| self.id(k))
            .collect();
        ids.join(" ")
    }
}

/// The blocks of a document as Asciidoctor's parser leaves them: those before the first
/// section in a preamble, if there is one, and the abstract taken out of them.
struct Body {
    /// The blocks of the preamble (`None` without one).
    preamble: Option<Vec<Block>>,
    blocks: Vec<Block>,
    /// The abstract of the document, which goes to its `info`; without its content when it is
    /// right in a book, which `convert_open` leaves out.
    root_abstract: Option<Block>,
    excluded: bool,
}

fn is_abstract(block: &Block) -> bool {
    block.name == "open" && block.style.as_deref() == Some("abstract")
}

/// Whether a block is a video of a hosting service, which DocBook has nothing for.
fn is_hosted_video(block: &Block) -> bool {
    block.name == "video"
        && matches!(
            block.metadata.attr("poster"),
            Some("vimeo" | "youtube" | "wistia")
        )
}

fn sectname(block: &Block) -> &str {
    block.metadata.attr("sectname").unwrap_or("section")
}

/// `image_size_attributes`.
fn image_size_attributes(attributes: &BTreeMap<String, String>) -> String {
    let get = |k: &str| attributes.get(k);
    if let Some(width) = get("scaledwidth") {
        format!(" width=\"{width}\"")
    } else if let Some(scale) = get("scale") {
        format!(" scale=\"{scale}\"")
    } else {
        let width = get("width").map_or(String::new(), |w| format!(" contentwidth=\"{w}\""));
        let depth = get("height").map_or(String::new(), |h| format!(" contentdepth=\"{h}\""));
        format!("{width}{depth}")
    }
}

/// The terms an index term refers to.
fn related_terms(see: Option<&str>, see_also: &[String]) -> String {
    match see {
        Some(see) => format!("\n<see>{}</see>", escape(see)),
        None => see_also
            .iter()
            .map(|s| format!("\n<seealso>{}</seealso>", escape(s)))
            .collect(),
    }
}

/// A width of a column in the units of the page (`colabswidth`): `pcwidth` percent of
/// `table`, cut to four decimals.
fn absolute_width(pcwidth: f64, table: f64) -> f64 {
    ((pcwidth / 100.0) * table * 10000.0).trunc() / 10000.0
}

/// Text without its tags, its spaces squeezed if it had some (`XmlSanitizeRx`).
fn without_tags(text: &str) -> String {
    if !text.contains('<') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            ' ' if !in_tag && out.ends_with(' ') => {}
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.trim_matches(' ').to_owned()
}

impl Html5<'_> {
    // ---------------------------------------------------------------------------------
    // The document
    // ---------------------------------------------------------------------------------

    fn db_body(&self, doc: &model::Document) -> Body {
        let has_title = doc.header.as_ref().is_some_and(|h| !h.title.is_empty());
        let book = self.doc_attr("doctype") == Some("book");
        let first_style = doc.blocks.first().and_then(|b| b.style.as_deref());
        let split = (has_title || (book && first_style != Some("abstract")))
            .then(|| {
                doc.blocks
                    .iter()
                    .position(|b| b.name == "section")
                    .or(book.then_some(doc.blocks.len()))
            })
            .flatten()
            .filter(|&n| n > 0);
        let (mut preamble, mut blocks) = match split {
            Some(n) => (Some(doc.blocks[..n].to_vec()), doc.blocks[n..].to_vec()),
            None => (None, doc.blocks.clone()),
        };
        // `find_root_abstract` and `extract_abstract`
        let mut root_abstract = None;
        let mut excluded = false;
        if let Some(inner) = &mut preamble {
            if inner.first().is_some_and(is_abstract) {
                root_abstract = Some(inner.remove(0));
                if inner.is_empty() {
                    preamble = None;
                }
            }
        } else if let Some(first) = blocks.first_mut() {
            if first.name == "section" {
                if sectname(first) == "abstract" {
                    root_abstract = Some(blocks.remove(0));
                } else if sectname(first) == "preface"
                    && let Content::Blocks(inner) = &mut first.content
                    && inner.first().is_some_and(is_abstract)
                {
                    root_abstract = Some(inner.remove(0));
                    if inner.is_empty() {
                        blocks.remove(0);
                    }
                }
            } else if is_abstract(first) {
                root_abstract = Some(blocks.remove(0));
                excluded = book;
            }
        }
        Body {
            preamble,
            blocks,
            root_abstract,
            excluded,
        }
    }

    /// The blocks of the document, those that give nothing (`nil`) left out.
    fn db_content(&self, body: &Body) -> String {
        let mut result = Vec::new();
        if let Some(preamble) = &body.preamble {
            let content = self.blocks(preamble);
            result.push(if self.doc_attr("doctype") == Some("book") {
                format!(
                    "<preface>\n<title>{}</title>\n{content}\n</preface>",
                    escape(self.doc_attr("preface-title").unwrap_or_default())
                )
            } else {
                content
            });
        }
        let book = self.doc_attr("doctype") == Some("book");
        for block in &body.blocks {
            // nothing for these (`skip`), and an abstract right in a book is left out
            if matches!(block.name.as_str(), "toc" | "audio") || is_hosted_video(block) {
                continue;
            }
            result.push(if book && is_abstract(block) {
                String::new()
            } else {
                self.block(block)
            });
        }
        result.join(LF)
    }

    pub(super) fn db_embedded(&self, doc: &model::Document) -> String {
        if self.doc_attr("doctype") == Some("inline") {
            return self.inline_doctype(doc);
        }
        self.db_content(&self.db_body(doc))
    }

    fn db_document(&self, doc: &model::Document) -> String {
        let attr = |name: &str| self.doc_attr(name);
        let mut result = vec!["<?xml version=\"1.0\" encoding=\"UTF-8\"?>".to_owned()];
        for (set, depth, name) in [
            ("toc", "toclevels", "asciidoc-toc"),
            ("sectnums", "sectnumlevels", "asciidoc-numbered"),
        ] {
            if attr(set).is_some() {
                result.push(match attr(depth) {
                    Some(depth) => format!("<?{name} maxdepth=\"{depth}\"?>"),
                    None => format!("<?{name}?>"),
                });
            }
        }
        let lang = match attr("nolang") {
            Some(_) => String::new(),
            None => format!(" xml:lang=\"{}\"", attr("lang").unwrap_or("en")),
        };
        let doctype = attr("doctype").unwrap_or("article").to_owned();
        let manpage = doctype == "manpage";
        let root = if manpage { "article" } else { doctype.as_str() };
        *self.root_id.borrow_mut() = doc.header.as_ref().and_then(|h| h.id.clone());
        let root_index = result.len();
        let body = self.db_body(doc);
        if attr("noheader").is_none() {
            result.push(self.db_info(doc, &body));
        }
        if manpage {
            result.extend(self.db_refmeta(doc));
        }
        result.extend(docinfo(self, "header"));
        if body.preamble.is_some() || !body.blocks.is_empty() {
            result.push(self.db_content(&body));
        }
        result.extend(docinfo(self, "footer"));
        if manpage {
            result.push("</refentry>".to_owned());
        }
        // last, as a reference to the document gives it an id
        let id = self.root_id.borrow().clone();
        result.insert(
            root_index,
            format!(
                "<{root} xmlns=\"http://docbook.org/ns/docbook\" xmlns:xl=\"http://www.w3.org/1999/xlink\" version=\"5.0\"{lang}{}>",
                self.db_attributes(id.as_deref(), None, None)
            ),
        );
        result.push(format!("</{root}>"));
        result.join(LF)
    }

    /// The start of a man page: its title, volume, names and purpose.
    fn db_refmeta(&self, doc: &model::Document) -> Vec<String> {
        let attr = |name: &str| self.doc_attr(name).map(escape);
        let title = doc
            .header
            .as_ref()
            .map(|h| model::plain_text(&h.title))
            .and_then(|t| crate::manpage::title_and_volume(&t));
        let (title, volume) = title.unzip();
        let mut result = vec!["<refentry>".to_owned(), "<refmeta>".to_owned()];
        if let Some(title) = attr("mantitle").or(title.map(|t| escape(&t))) {
            result.push(format!("<refentrytitle>{title}</refentrytitle>"));
        }
        if let Some(volume) = attr("manvolnum").or(volume) {
            result.push(format!("<manvolnum>{volume}</manvolnum>"));
        }
        for (class, name) in [("source", "mansource"), ("manual", "manmanual")] {
            result.push(format!(
                "<refmiscinfo class=\"{class}\">{}</refmiscinfo>",
                attr(name).unwrap_or_else(|| "&#160;".to_owned())
            ));
        }
        result.push("</refmeta>".to_owned());
        result.push("<refnamediv>".to_owned());
        let names = match &doc.manpage_name {
            Some(name) => name.names.iter().map(|n| escape(n)).collect(),
            // `parse_manpage_header`'s fallbacks
            None => vec![
                attr("manname")
                    .or(attr("docname"))
                    .unwrap_or_else(|| "command".to_owned()),
            ],
        };
        for name in names {
            result.push(format!("<refname>{name}</refname>"));
        }
        let purpose = doc.manpage_name.as_ref().map(|n| escape(&n.purpose));
        if let Some(purpose) = attr("manpurpose").or(purpose) {
            result.push(format!("<refpurpose>{purpose}</refpurpose>"));
        }
        result.push("</refnamediv>".to_owned());
        result
    }

    /// `document_info_tag`.
    fn db_info(&self, doc: &model::Document, body: &Body) -> String {
        let attr = |name: &str| self.doc_attr(name).map(escape);
        let mut result = vec!["<info>".to_owned()];
        if attr("notitle").is_none() {
            let title = attr("title")
                .or_else(|| {
                    doc.header
                        .as_ref()
                        .map(|h| &h.title)
                        .filter(|t| !t.is_empty())
                        .map(|t| self.inlines(t))
                })
                .or_else(|| {
                    doc.blocks
                        .iter()
                        .find(|b| b.name == "section")
                        .and_then(|b| self.title(b))
                })
                .or_else(|| attr("untitled-label"))
                .unwrap_or_default();
            let separator = self.doc_attr("title-separator").unwrap_or(":");
            match title
                .rsplit_once(&format!("{separator} "))
                .filter(|_| !separator.is_empty())
            {
                Some((main, subtitle)) => result.push(format!(
                    "<title>{main}</title>\n<subtitle>{subtitle}</subtitle>"
                )),
                None => result.push(format!("<title>{title}</title>")),
            }
        }
        let docdate = || {
            attr("reproducible")
                .is_none()
                .then(|| attr("docdate"))
                .flatten()
        };
        if let Some(date) = attr("revdate").or_else(docdate) {
            result.push(format!("<date>{date}</date>"));
        }
        if let Some(copyright) = attr("copyright") {
            // `CopyrightRx`: the holder, and the year or years at the end
            let year = copyright.rsplit_once(' ').filter(|(holder, years)| {
                let year = |y: &str| y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit());
                !holder.is_empty()
                    && match years.split_once('-') {
                        Some((from, to)) => year(from) && year(to),
                        None => year(years),
                    }
            });
            let holder = year.map_or(copyright.as_str(), |(holder, _)| holder);
            result.push("<copyright>".to_owned());
            result.push(format!("<holder>{holder}</holder>"));
            if let Some((_, year)) = year {
                result.push(format!("<year>{year}</year>"));
            }
            result.push("</copyright>".to_owned());
        }
        if let Some(header) = &doc.header {
            match header.authors.as_slice() {
                [] => {}
                [author] => {
                    result.push(self.db_author(author));
                    if let Some(initials) = &author.initials {
                        result.push(format!(
                            "<authorinitials>{}</authorinitials>",
                            escape(initials)
                        ));
                    }
                }
                authors => {
                    result.push("<authorgroup>".to_owned());
                    result.extend(authors.iter().map(|a| self.db_author(a)));
                    result.push("</authorgroup>".to_owned());
                }
            }
            let (number, date, remark) = (attr("revnumber"), attr("revdate"), attr("revremark"));
            if let Some(date) = date
                && (number.is_some() || remark.is_some())
            {
                result.push("<revhistory>\n<revision>".to_owned());
                if let Some(number) = number {
                    result.push(format!("<revnumber>{number}</revnumber>"));
                }
                result.push(format!("<date>{date}</date>"));
                if let Some(initials) = attr("authorinitials").or_else(|| {
                    let author = header.authors.first()?;
                    author.initials.as_deref().map(escape)
                }) {
                    result.push(format!("<authorinitials>{initials}</authorinitials>"));
                }
                if let Some(remark) = remark {
                    result.push(format!("<revremark>{remark}</revremark>"));
                }
                result.push("</revision>\n</revhistory>".to_owned());
            }
            match (self.db_cover("front"), self.db_cover("back")) {
                (front, Some(back)) => {
                    result.push(front.unwrap_or_else(|| "<cover role=\"front\"/>".to_owned()));
                    result.push(back);
                }
                (Some(front), None) => result.push(front),
                (None, None) => {}
            }
            if let Some(name) = attr("orgname") {
                result.push(format!("<orgname>{name}</orgname>"));
            }
            let keywords = attr("keywords").unwrap_or_default();
            let keywords: Vec<&str> = keywords
                .split(',')
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .collect();
            if !keywords.is_empty() {
                result.push("<keywordset>".to_owned());
                result.extend(keywords.iter().map(|k| format!("<keyword>{k}</keyword>")));
                result.push("</keywordset>".to_owned());
            }
            result.extend(docinfo(self, "head"));
        }
        if let Some(block) = &body.root_abstract {
            result.push(if body.excluded {
                String::new()
            } else {
                self.block(block)
            });
        }
        result.push("</info>".to_owned());
        result.join(LF)
    }

    fn db_author(&self, author: &asciidocrs_parser::Author) -> String {
        let mut result = vec!["<author>".to_owned(), "<personname>".to_owned()];
        for (tag, value) in [
            ("firstname", &author.firstname),
            ("othername", &author.middlename),
            ("surname", &author.lastname),
        ] {
            if let Some(value) = value {
                let value = escape(&subs::replacements(
                    value,
                    subs::Edge::Text,
                    subs::Edge::Text,
                ));
                result.push(format!("<{tag}>{value}</{tag}>"));
            }
        }
        result.push("</personname>".to_owned());
        if let Some(email) = &author.email {
            result.push(format!("<email>{}</email>", escape(email)));
        }
        result.push("</author>".to_owned());
        result.join(LF)
    }

    /// `cover_tag`: the cover image `front-cover-image` or `back-cover-image` names, as a
    /// path or as an image macro.
    fn db_cover(&self, face: &str) -> Option<String> {
        let cover = self.doc_attr(&format!("{face}-cover-image"))?;
        let macro_parts = cover
            .strip_prefix("image:")
            .map(|r| r.strip_prefix(':').unwrap_or(r))
            .and_then(|r| r.strip_suffix(']'))
            .and_then(|r| r.split_once('['));
        let (file, size) = match macro_parts {
            Some((target, list)) => {
                let list = asciidocrs_parser::attrlist::AttrList::parse(list);
                let mut attributes = BTreeMap::new();
                for (k, name) in [(1, "width"), (2, "height")] {
                    if let Some(Some(value)) = list.positional.get(k) {
                        attributes.insert(name.to_owned(), value.clone());
                    }
                }
                for name in ["width", "height", "scaledwidth", "scale"] {
                    if let Some(value) = list.get(name) {
                        attributes.insert(name.to_owned(), value.to_owned());
                    }
                }
                let dir = self.doc_attr("imagesdir").unwrap_or_default();
                (
                    self.asset_uri(target, dir, list.get("format")),
                    image_size_attributes(&attributes),
                )
            }
            None => (cover.to_owned(), String::new()),
        };
        Some(format!(
            "<cover role=\"{face}\">\n<mediaobject>\n<imageobject>\n<imagedata fileref=\"{file}\"{size}/>\n</imageobject>\n</mediaobject>\n</cover>"
        ))
    }

    // ---------------------------------------------------------------------------------
    // Helpers
    // ---------------------------------------------------------------------------------

    /// A reference text with its substitutions (`apply_reftext_subs`).
    fn db_reftext(&self, reftext: &str) -> String {
        if reftext
            .chars()
            .all(|c| c.is_alphanumeric() || c == ' ' || c == '.')
        {
            return reftext.to_owned();
        }
        self.inlines(&model::text(reftext, self.header_attributes()))
    }

    /// `common_attributes`; `reftext` is converted already.
    fn db_attributes(&self, id: Option<&str>, role: Option<&str>, reftext: Option<&str>) -> String {
        let mut attrs = String::new();
        if let Some(id) = id {
            attrs.push_str(&format!(" xml:id=\"{id}\""));
        }
        if let Some(role) = role {
            attrs.push_str(&format!(" role=\"{role}\""));
        }
        if let Some(reftext) = reftext {
            attrs.push_str(&format!(
                " xreflabel=\"{}\"",
                without_tags(reftext).replace('"', "&quot;")
            ));
        }
        attrs
    }

    /// The attributes of a block: its id, roles and reference text.
    fn db_common(&self, block: &Block) -> String {
        let reftext = block.reftext.as_deref().map(|r| self.db_reftext(r));
        self.db_attributes(
            block.id.as_deref(),
            self.role(block).as_deref(),
            reftext.as_deref(),
        )
    }

    /// `title_tag`: the title on a line of its own.
    fn db_title(&self, block: &Block) -> String {
        self.title(block)
            .map_or(String::new(), |t| format!("<title>{t}</title>\n"))
    }

    /// Whether a block holds blocks (the `compound` content model), not text.
    fn db_compound(block: &Block) -> bool {
        !block.simple && matches!(block.content, Content::Blocks(_))
    }

    /// `enclose_content`.
    fn db_enclosed(&self, block: &Block) -> String {
        let content = self.db_children(block);
        if Self::db_compound(block) || matches!(block.content, Content::Empty) {
            content
        } else {
            format!("<simpara>{content}</simpara>")
        }
    }

    /// The content of a block; an abstract that starts the introduction of a part goes in an
    /// `info`.
    fn db_children(&self, block: &Block) -> String {
        let intro = match block.name.as_str() {
            "open" => block.style.as_deref() == Some("partintro"),
            "section" => sectname(block) == "partintro",
            _ => false,
        };
        if intro
            && !block.simple
            && let Content::Blocks(blocks) = &block.content
            && let Some((first, rest)) = blocks.split_first()
            && is_abstract(first)
        {
            let mut out = format!("<info>\n{}\n</info>", self.block(first));
            for block in rest {
                out.push('\n');
                out.push_str(&self.block(block));
            }
            return out;
        }
        self.block_content(block)
    }

    /// A formal block if it has a title, else `informal`: `<formalpara>` around `content`.
    fn db_formalpara(&self, block: &Block, content: &str) -> Option<String> {
        self.title(block).map(|title| {
            format!(
                "<formalpara{}>\n<title>{title}</title>\n<para>{content}</para>\n</formalpara>",
                self.db_common(block)
            )
        })
    }

    // ---------------------------------------------------------------------------------
    // Blocks
    // ---------------------------------------------------------------------------------

    pub(super) fn db_block(&self, block: &Block) -> String {
        match block.name.as_str() {
            "section" => self.db_section(block),
            "heading" => format!(
                "<bridgehead{} renderas=\"sect{}\">{}</bridgehead>",
                self.db_common(block),
                block.level.unwrap_or(1),
                self.title(block).unwrap_or_default()
            ),
            "paragraph" => {
                let content = self.block_content(block);
                self.db_formalpara(block, &content).unwrap_or_else(|| {
                    format!("<simpara{}>{content}</simpara>", self.db_common(block))
                })
            }
            "admonition" => {
                let name = block.variant.as_deref().unwrap_or("note");
                format!(
                    "<{name}{}>\n{}{}\n</{name}>",
                    self.db_common(block),
                    self.db_title(block),
                    self.db_enclosed(block)
                )
            }
            "listing" => self.db_listing(block),
            "literal" => {
                let content = self.block_content(block);
                let formal =
                    format!("\n<literallayout class=\"monospaced\">{content}</literallayout>\n");
                self.db_formalpara(block, &formal).unwrap_or_else(|| {
                    format!(
                        "<literallayout{} class=\"monospaced\">{content}</literallayout>",
                        self.db_common(block)
                    )
                })
            }
            "example" => {
                let tag = if block.title.is_some() {
                    "example"
                } else {
                    "informalexample"
                };
                format!(
                    "<{tag}{}>\n{}{}\n</{tag}>",
                    self.db_common(block),
                    self.db_title(block),
                    self.db_enclosed(block)
                )
            }
            "sidebar" => format!(
                "<sidebar{}>\n{}{}\n</sidebar>",
                self.db_common(block),
                self.db_title(block),
                self.db_enclosed(block)
            ),
            "open" => self.db_open(block),
            "quote" => self.db_quotation(block, self.db_enclosed(block)),
            "verse" => {
                let content = self.block_content(block);
                self.db_quotation(block, format!("<literallayout>{content}</literallayout>"))
            }
            "pass" => self.block_content(block),
            "stem" => self.db_stem(block),
            "list" => match block.variant.as_deref() {
                Some("ordered") => self.db_olist(block),
                Some("callout") => self.db_colist(block),
                _ => self.db_ulist(block),
            },
            "dlist" => self.db_dlist(block),
            "break" if block.variant.as_deref() == Some("page") => {
                "<simpara><?asciidoc-pagebreak?></simpara>".to_owned()
            }
            "break" => "<simpara><?asciidoc-hr?></simpara>".to_owned(),
            "image" => self.db_image(block),
            "table" => self.db_table(block),
            "video" => self.db_video(block),
            // `toc` and `audio` are skipped
            _ => String::new(),
        }
    }

    fn db_section(&self, block: &Block) -> String {
        let name = sectname(block);
        let tag = match name {
            _ if self.doc_attr("doctype") != Some("manpage") => name,
            "section" => "refsection",
            "synopsis" => "refsynopsisdiv",
            other => other,
        };
        let special = block.metadata.attributes.contains_key("special");
        let untitled = special
            && (block.metadata.has_option("notitle") || block.metadata.has_option("untitled"));
        let title = if untitled {
            String::new()
        } else {
            format!("<title>{}</title>\n", self.title(block).unwrap_or_default())
        };
        let before = self.in_part.replace(block.level == Some(0));
        let content = self.db_children(block);
        self.in_part.set(before);
        format!(
            "<{tag}{}>\n{title}{content}\n</{tag}>",
            self.db_common(block)
        )
    }

    fn db_listing(&self, block: &Block) -> String {
        let common = match block.title {
            Some(_) => String::new(),
            None => self.db_common(block),
        };
        let content = self.block_content(block);
        let wrapped = if self.is_source(block) {
            let numbering = if block.metadata.has_option("linenums")
                || self.attr(block, "source-linenums-option").is_some()
            {
                match block.metadata.attr("start") {
                    Some(start) => format!(
                        " linenumbering=\"numbered\" startinglinenumber=\"{}\"",
                        ruby_to_i(start)
                    ),
                    None => " linenumbering=\"numbered\"".to_owned(),
                }
            } else {
                " linenumbering=\"unnumbered\"".to_owned()
            };
            match self.source_language(block) {
                Some(lang) => format!(
                    "<programlisting{common} language=\"{lang}\"{numbering}>{content}</programlisting>"
                ),
                None => format!("<screen{common}{numbering}>{content}</screen>"),
            }
        } else {
            format!("<screen{common}>{content}</screen>")
        };
        self.db_formalpara(block, &format!("\n{wrapped}\n"))
            .unwrap_or(wrapped)
    }

    fn db_open(&self, block: &Block) -> String {
        match block.style.as_deref() {
            Some("abstract") => format!(
                "<abstract>\n{}{}\n</abstract>",
                self.db_title(block),
                self.db_enclosed(block)
            ),
            Some("partintro") => {
                if !self.in_part.get() || self.doc_attr("doctype") != Some("book") {
                    // only the first block of a part of a book can be its introduction
                    return String::new();
                }
                format!(
                    "<partintro{}>\n{}{}\n</partintro>",
                    self.db_common(block),
                    self.db_title(block),
                    self.db_enclosed(block)
                )
            }
            _ => {
                let compound = Self::db_compound(block);
                let spacer = if compound { LF } else { "" };
                if block.title.is_some() {
                    let content = self.block_content(block);
                    self.db_formalpara(block, &format!("{spacer}{content}{spacer}"))
                        .unwrap_or_default()
                } else if block.id.is_some() || self.role(block).is_some() {
                    let tag = if compound { "para" } else { "simpara" };
                    format!(
                        "<{tag}{}>{spacer}{}{spacer}</{tag}>",
                        self.db_common(block),
                        self.block_content(block)
                    )
                } else {
                    self.db_enclosed(block)
                }
            }
        }
    }

    /// `blockquote_tag`: a quote or a verse, an epigraph by its role.
    fn db_quotation(&self, block: &Block, content: String) -> String {
        let tag = if block.metadata.roles.iter().any(|r| r == "epigraph") {
            "epigraph"
        } else {
            "blockquote"
        };
        let mut result = vec![format!("<{tag}{}>", self.db_common(block))];
        if let Some(title) = self.title(block) {
            result.push(format!("<title>{title}</title>"));
        }
        let value = |name: &str| match block.metadata.inline(name) {
            Some(inlines) => Some(self.inlines(inlines)),
            None => block.metadata.attr(name).map(str::to_owned),
        };
        let (attribution, citetitle) = (value("attribution"), value("citetitle"));
        if attribution.is_some() || citetitle.is_some() {
            result.push("<attribution>".to_owned());
            result.extend(attribution);
            result.extend(citetitle.map(|c| format!("<citetitle>{c}</citetitle>")));
            result.push("</attribution>".to_owned());
        }
        result.push(content);
        result.push(format!("</{tag}>"));
        result.join(LF)
    }

    /// Math, as written: the special characters are not escaped in its `CDATA`.
    fn db_equation(&self, latex: bool, convert: impl FnOnce() -> String) -> (String, String) {
        let before = self.unescaped.replace(true);
        let equation = convert();
        self.unescaped.set(before);
        let phrase = format!("<mathphrase><![CDATA[{equation}]]></mathphrase>");
        let alt = if latex {
            format!("<alt><![CDATA[{equation}]]></alt>")
        } else {
            String::new()
        };
        (alt, phrase)
    }

    fn db_stem(&self, block: &Block) -> String {
        let latex = self.stem_style(block) == "latexmath";
        let (alt, phrase) = self.db_equation(latex, || self.block_content(block));
        let data = if alt.is_empty() {
            phrase
        } else {
            format!("{alt}\n{phrase}")
        };
        let tag = if block.title.is_some() {
            "equation"
        } else {
            "informalequation"
        };
        format!(
            "<{tag}{}>\n{}{data}\n</{tag}>",
            self.db_common(block),
            self.db_title(block)
        )
    }

    /// The items' text and blocks of a list, after `open` and before `close`.
    fn db_item(&self, result: &mut Vec<String>, item: &model::ListItem) {
        if !item.blocks.is_empty() {
            result.push(self.blocks(&item.blocks));
        }
    }

    fn db_list_title(&self, block: &Block) -> Option<String> {
        self.title(block).map(|t| format!("<title>{t}</title>"))
    }

    fn db_olist(&self, block: &Block) -> String {
        let start = block
            .metadata
            .attr("start")
            .map_or(String::new(), |s| format!(" startingnumber=\"{s}\""));
        let mut result = vec![format!(
            "<orderedlist{} numeration=\"{}\"{start}>",
            self.db_common(block),
            Self::olist_style(block)
        )];
        result.extend(self.db_list_title(block));
        for item in Self::items(block) {
            result.push("<listitem>".to_owned());
            result.push(format!("<simpara>{}</simpara>", self.item_text(item)));
            self.db_item(&mut result, item);
            result.push("</listitem>".to_owned());
        }
        result.push("</orderedlist>".to_owned());
        result.join(LF)
    }

    fn db_ulist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        if block.style.as_deref() == Some("bibliography") {
            result.push(format!("<bibliodiv{}>", self.db_common(block)));
            result.extend(self.db_list_title(block));
            for item in Self::items(block) {
                result.push("<bibliomixed>".to_owned());
                result.push(format!("<bibliomisc>{}</bibliomisc>", self.item_text(item)));
                self.db_item(&mut result, item);
                result.push("</bibliomixed>".to_owned());
            }
            result.push("</bibliodiv>".to_owned());
            return result.join(LF);
        }
        let checklist = block.metadata.has_option("checklist");
        let mark = if checklist {
            Some("none")
        } else {
            block.style.as_deref()
        };
        let mark = mark.map_or(String::new(), |m| format!(" mark=\"{m}\""));
        result.push(format!("<itemizedlist{}{mark}>", self.db_common(block)));
        result.extend(self.db_list_title(block));
        for item in Self::items(block) {
            let marker = if checklist && item.metadata.attr("checkbox").is_some() {
                if item.metadata.attr("checked").is_some() {
                    "&#10003; "
                } else {
                    "&#10063; "
                }
            } else {
                ""
            };
            result.push("<listitem>".to_owned());
            result.push(format!(
                "<simpara>{marker}{}</simpara>",
                self.item_text(item)
            ));
            self.db_item(&mut result, item);
            result.push("</listitem>".to_owned());
        }
        result.push("</itemizedlist>".to_owned());
        result.join(LF)
    }

    fn db_colist(&self, block: &Block) -> String {
        let mut result = vec![format!("<calloutlist{}>", self.db_common(block))];
        result.extend(self.db_list_title(block));
        for (k, item) in Self::items(block).iter().enumerate() {
            result.push(format!(
                "<callout arearefs=\"{}\">",
                self.callouts.borrow().ids(k + 1)
            ));
            result.push(format!("<para>{}</para>", self.item_text(item)));
            self.db_item(&mut result, item);
            result.push("</callout>".to_owned());
        }
        result.push("</calloutlist>".to_owned());
        let mut callouts = self.callouts.borrow_mut();
        callouts.lists += 1;
        callouts.numbers.clear();
        result.join(LF)
    }

    fn db_dlist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        let dd = |result: &mut Vec<String>, item: &model::ListItem| {
            if item.principal.is_some() {
                result.push(format!("<simpara>{}</simpara>", self.item_text(item)));
            }
            self.db_item(result, item);
        };
        if block.style.as_deref() == Some("horizontal") {
            let tag = if block.title.is_some() {
                "table"
            } else {
                "informaltable"
            };
            let width = |name: &str, default: &'static str| {
                block
                    .metadata
                    .attr(name)
                    .map_or(default.to_owned(), str::to_owned)
            };
            result.push(format!(
                "<{tag}{} tabstyle=\"horizontal\" frame=\"none\" colsep=\"0\" rowsep=\"0\">\n{}<tgroup cols=\"2\">\n<colspec colwidth=\"{}*\"/>\n<colspec colwidth=\"{}*\"/>\n<tbody valign=\"top\">",
                self.db_common(block),
                self.db_title(block),
                width("labelwidth", "15"),
                width("itemwidth", "85")
            ));
            for item in Self::items(block) {
                result.push("<row>\n<entry>".to_owned());
                for term in &item.terms {
                    result.push(format!("<simpara>{}</simpara>", self.inlines(term)));
                }
                result.push("</entry>\n<entry>".to_owned());
                dd(&mut result, item);
                result.push("</entry>\n</row>".to_owned());
            }
            result.push(format!("</tbody>\n</tgroup>\n</{tag}>"));
            return result.join(LF);
        }
        let (list, entry, label, term_tag, item_tag) = match block.style.as_deref() {
            Some("qanda") => (
                Some("qandaset"),
                "qandaentry",
                Some("question"),
                "simpara",
                "answer",
            ),
            Some("glossary") => (None, "glossentry", None, "glossterm", "glossdef"),
            _ => (
                Some("variablelist"),
                "varlistentry",
                None,
                "term",
                "listitem",
            ),
        };
        if let Some(list) = list {
            result.push(format!("<{list}{}>", self.db_common(block)));
            result.extend(self.db_list_title(block));
        }
        for item in Self::items(block) {
            result.push(format!("<{entry}>"));
            result.extend(label.map(|l| format!("<{l}>")));
            for term in &item.terms {
                result.push(format!("<{term_tag}>{}</{term_tag}>", self.inlines(term)));
            }
            result.extend(label.map(|l| format!("</{l}>")));
            result.push(format!("<{item_tag}>"));
            dd(&mut result, item);
            result.push(format!("</{item_tag}>"));
            result.push(format!("</{entry}>"));
        }
        result.extend(list.map(|l| format!("</{l}>")));
        result.join(LF)
    }

    /// A `figure` (with a title) or an `informalfigure` around a media object.
    fn db_figure(&self, block: &Block, media: String) -> String {
        let tag = if block.title.is_some() {
            "figure"
        } else {
            "informalfigure"
        };
        format!(
            "<{tag}{}>\n{}{media}\n</{tag}>",
            self.db_common(block),
            self.db_title(block)
        )
    }

    fn db_image(&self, block: &Block) -> String {
        let m = &block.metadata;
        let align = m
            .attr("align")
            .map_or(String::new(), |a| format!(" align=\"{a}\""));
        let file = self.image_uri(block, block.target.as_deref().unwrap_or_default());
        let mut media = format!(
            "<mediaobject>\n<imageobject>\n<imagedata fileref=\"{file}\"{}{align}/>\n</imageobject>\n<textobject><phrase>{}</phrase></textobject>\n</mediaobject>",
            image_size_attributes(&m.attributes),
            self.image_alt(block)
        );
        if let Some(link) = m.attr("link") {
            let href = if link == "self" { file.as_str() } else { link };
            media = format!("<link xl:href=\"{href}\">{media}</link>");
        }
        self.db_figure(block, media)
    }

    fn db_video(&self, block: &Block) -> String {
        let m = &block.metadata;
        if is_hosted_video(block) {
            return String::new();
        }
        let poster = m.attr("poster").unwrap_or_default();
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
        let align = m
            .attr("align")
            .map_or(String::new(), |a| format!(" align=\"{a}\""));
        let size = image_size_attributes(&m.attributes);
        let poster = if poster.is_empty() {
            String::new()
        } else {
            format!(
                "\n<imageobject>\n<imagedata fileref=\"{}\"{size}{align}/>\n</imageobject>",
                self.media_uri(block, poster)
            )
        };
        let file = self.media_uri(block, block.target.as_deref().unwrap_or_default());
        self.db_figure(
            block,
            format!(
                "<mediaobject>\n<videoobject>\n<videodata fileref=\"{file}{anchor}\"{size}{align}/>\n</videoobject>{poster}\n</mediaobject>"
            ),
        )
    }

    fn db_table(&self, block: &Block) -> String {
        let Content::Table(table) = &block.content else {
            return String::new();
        };
        let m = &block.metadata;
        let attr = |name: &str, doc_name: &str| m.attr(name).or_else(|| self.attr(block, doc_name));
        let frame = match attr("frame", "table-frame").unwrap_or("all") {
            "ends" => "topbot",
            frame => frame,
        };
        let grid = attr("grid", "table-grid");
        let separated = |none: &str| match grid {
            Some(g) if g == "none" || g == none => 0,
            _ => 1,
        };
        let tag = if block.title.is_some() {
            "table"
        } else {
            "informaltable"
        };
        let mut result = vec![format!(
            "<{tag}{}{} frame=\"{frame}\" rowsep=\"{}\" colsep=\"{}\"{}>",
            self.db_common(block),
            if m.has_option("pgwide") {
                " pgwide=\"1\""
            } else {
                ""
            },
            separated("cols"),
            separated("rows"),
            if attr("orientation", "table-orientation") == Some("landscape") {
                " orient=\"land\""
            } else {
                ""
            }
        )];
        if m.has_option("unbreakable") {
            result.push("<?dbfo keep-together=\"always\"?>".to_owned());
        } else if m.has_option("breakable") {
            result.push("<?dbfo keep-together=\"auto\"?>".to_owned());
        }
        result.extend(self.db_list_title(block));
        // with a width of its own, the columns are in the units of the page (`pagewidth`)
        let absolute = m.attr("width").map(|width| {
            for name in ["dbhtml", "dbfo", "dblatex"] {
                result.push(format!("<?{name} table-width=\"{width}\"?>"));
            }
            let page = self
                .doc_attr("pagewidth")
                .and_then(|w| w.parse::<f64>().ok())
                .unwrap_or(425.0);
            let percent = m
                .attr("tablepcwidth")
                .and_then(|w| w.parse::<f64>().ok())
                .unwrap_or(100.0);
            absolute_width(percent, page)
        });
        result.push(format!("<tgroup cols=\"{}\">", table.columns.len()));
        for (k, column) in table.columns.iter().enumerate() {
            let width = match absolute {
                Some(table) => {
                    absolute_width(column.pcwidth.parse().unwrap_or(0.0), table).to_string()
                }
                None => column.pcwidth.clone(),
            };
            result.push(format!(
                "<colspec colname=\"col_{}\" colwidth=\"{width}*\"/>",
                k + 1
            ));
        }
        // in a table without `cols`, the first row makes the columns: its cells are at theirs
        let mut first_row = m.attr("cols").is_none();
        for (section, rows) in [
            ("head", &table.head),
            ("body", &table.body),
            ("foot", &table.foot),
        ] {
            if rows.is_empty() {
                continue;
            }
            result.push(format!("<t{section}>"));
            for row in rows {
                result.push("<row>".to_owned());
                let mut spanned = 0;
                for (k, cell) in row.iter().enumerate() {
                    // the column of a cell is its place in its row (`close_cell`)
                    let k = if first_row { spanned } else { k };
                    spanned += cell.colspan.unwrap_or(1);
                    let colspan = cell.colspan.map_or(String::new(), |n| {
                        format!(" namest=\"col_{}\" nameend=\"col_{}\"", k + 1, k + n)
                    });
                    let rowspan = cell
                        .rowspan
                        .map_or(String::new(), |n| format!(" morerows=\"{}\"", n - 1));
                    let color = cell
                        .bgcolor
                        .as_ref()
                        .map_or(String::new(), |c| format!("<?dbfo bgcolor=\"{c}\"?>"));
                    result.push(format!(
                        "<entry align=\"{}\" valign=\"{}\"{colspan}{rowspan}>{}{color}</entry>",
                        cell.halign,
                        cell.valign,
                        self.db_cell(cell, section == "head")
                    ));
                }
                result.push("</row>".to_owned());
                first_row = false;
            }
            result.push(format!("</t{section}>"));
        }
        result.push("</tgroup>".to_owned());
        result.push(format!("</{tag}>"));
        result.join(LF)
    }

    fn db_cell(&self, cell: &model::Cell, head: bool) -> String {
        let style = |text: String| match cell.style {
            Some('e') => format!("<emphasis>{text}</emphasis>"),
            Some('m') => format!("<literal>{text}</literal>"),
            Some('s' | 'h') => format!("<emphasis role=\"strong\">{text}</emphasis>"),
            _ => text,
        };
        let paragraphs: Vec<String> = match &cell.content {
            CellContent::Document(doc) => {
                return match &doc.nested {
                    Some(nested) => self.nested(&nested.0, &doc.blocks).db_embedded(doc),
                    None => self.blocks(&doc.blocks),
                };
            }
            CellContent::Literal(text) => {
                let before = self.verbatim.replace(true);
                let text = self.inlines(text);
                self.verbatim.set(before);
                return format!("<literallayout class=\"monospaced\">{text}</literallayout>");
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
            .into_iter()
            .map(|p| format!("<simpara>{}</simpara>", style(p)))
            .collect()
    }

    // ---------------------------------------------------------------------------------
    // Inlines
    // ---------------------------------------------------------------------------------

    /// The DocBook of an inline node; the text itself is [`Html5::inline`]'s.
    pub(super) fn db_inline(&self, inline: &Inline) -> String {
        match inline {
            Inline::Text { .. } => String::new(),
            Inline::Span {
                variant,
                attrlist,
                inlines,
                ..
            } => {
                let text = self.inlines(inlines);
                let (tag, tag_role, phrase) = match variant {
                    SpanVariant::Code => ("literal", None, false),
                    SpanVariant::Emphasis => ("emphasis", None, true),
                    SpanVariant::Strong => ("emphasis", Some("strong"), true),
                    SpanVariant::DoubleQuoted => ("quote", Some("double"), true),
                    SpanVariant::SingleQuoted => ("quote", Some("single"), true),
                    SpanVariant::Mark if attrlist.is_some() => ("", None, true),
                    SpanVariant::Mark => ("emphasis", Some("marked"), false),
                    SpanVariant::Superscript => ("superscript", None, false),
                    SpanVariant::Subscript => ("subscript", None, false),
                };
                let (id, role) = attrlist
                    .as_deref()
                    .map(quoted_text_attributes)
                    .unwrap_or_default();
                let (inner, element_role) = match role {
                    Some(role) if phrase => (
                        format!("<phrase role=\"{role}\">{text}</phrase>"),
                        tag_role.map(str::to_owned),
                    ),
                    role => (text, role.or(tag_role.map(str::to_owned))),
                };
                let role = element_role.map_or(String::new(), |r| format!(" role=\"{r}\""));
                let quoted = if tag.is_empty() {
                    inner
                } else {
                    format!("<{tag}{role}>{inner}</{tag}>")
                };
                match id {
                    Some(id) => format!("<anchor xml:id=\"{id}\"/>{quoted}"),
                    None => quoted,
                }
            }
            Inline::Ref {
                variant: RefVariant::Link,
                target,
                inlines,
                ..
            } => format!(
                "<link xl:href=\"{}\">{}</link>",
                super::escape_attr(target),
                self.inlines(inlines)
            ),
            Inline::Ref {
                variant: RefVariant::Xref,
                target,
                inlines,
                xref,
                ..
            } => self.db_xref(target, xref.as_ref(), inlines),
            Inline::Pass {
                name,
                monospace,
                inlines,
                location,
            } => {
                let offset = location.map_or(0, |l| l.0);
                let latex = match name.as_deref() {
                    Some("latexmath:") => true,
                    Some("asciimath:") => false,
                    Some("stem:") => matches!(
                        self.attr_at("stem", offset),
                        Some("latexmath" | "latex" | "tex")
                    ),
                    _ if *monospace => {
                        return format!("<literal>{}</literal>", self.inlines(inlines));
                    }
                    _ => return self.inlines(inlines),
                };
                let (alt, phrase) = self.db_equation(latex, || self.inlines(inlines));
                format!("<inlineequation>{alt}{phrase}</inlineequation>")
            }
            Inline::Footnote {
                id,
                reference,
                unresolved,
                inlines,
                ..
            } => {
                if (*reference || *unresolved)
                    && let Some(id) = id
                {
                    return format!("<footnoteref linkend=\"{}\"/>", escape(id));
                }
                format!(
                    "<footnote{}><simpara>{}</simpara></footnote>",
                    self.db_attributes(id.as_deref(), None, None),
                    self.inlines(inlines)
                )
            }
            Inline::Image {
                icon,
                target,
                attributes,
                alt,
                ..
            } => self.db_inline_image(*icon, target, attributes, alt),
            Inline::IndexTerm {
                inlines,
                see,
                see_also,
            } => {
                let term = self.inlines(inlines);
                let related = related_terms(see.as_deref(), see_also);
                format!("<indexterm>\n<primary>{term}</primary>{related}\n</indexterm>{term}")
            }
            Inline::IndexTerms {
                terms,
                see,
                see_also,
            } => self.db_index_terms(terms, see.as_deref(), see_also),
            Inline::Kbd { keys, .. } => {
                let keys: Vec<String> = keys
                    .iter()
                    .map(|k| format!("<keycap>{}</keycap>", escape(k)))
                    .collect();
                match keys.as_slice() {
                    [key] => key.clone(),
                    keys => format!("<keycombo>{}</keycombo>", keys.concat()),
                }
            }
            Inline::Button { inlines } => {
                format!("<guibutton>{}</guibutton>", self.inlines(inlines))
            }
            Inline::Menu { items, .. } => {
                let items: Vec<String> = items.iter().map(|i| self.inlines(i)).collect();
                match items.as_slice() {
                    [] => String::new(),
                    [menu] => format!("<guimenu>{menu}</guimenu>"),
                    [menu, submenus @ .., item] => {
                        let submenus: String = submenus
                            .iter()
                            .map(|s| format!("<guisubmenu>{s}</guisubmenu> "))
                            .collect();
                        format!(
                            "<menuchoice><guimenu>{menu}</guimenu> {submenus}<guimenuitem>{item}</guimenuitem></menuchoice>"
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
                let reftext = reftext.as_deref().map(|r| self.db_reftext(r));
                if *bibliography {
                    let text = format!("[{}]", reftext.as_ref().unwrap_or(id));
                    let attributes = self.db_attributes(Some(id), None, Some(&text));
                    return format!("<anchor{attributes}/>{text}");
                }
                let text = reftext.unwrap_or_else(|| format!("[{id}]"));
                format!(
                    "<anchor{}/>",
                    self.db_attributes(Some(id), None, Some(&text))
                )
            }
            Inline::Break { .. } => self.line_break().to_owned(),
            Inline::Callout { number, .. } => {
                let mut callouts = self.callouts.borrow_mut();
                callouts.numbers.push(number.clone());
                let id = callouts.id(callouts.numbers.len() - 1);
                format!("<co xml:id=\"{id}\"/>")
            }
        }
    }

    fn db_xref(
        &self,
        target: &str,
        xref: Option<&model::XrefTarget>,
        inlines: &[Inline],
    ) -> String {
        let text = (!inlines.is_empty()).then(|| self.inlines(inlines));
        let mut fragment = target.to_owned();
        if let Some(x) = xref
            && let Some(path) = &x.path
        {
            if x.src2src && self.is_this_document(path) {
                fragment = x.fragment.clone().unwrap_or_default();
            } else {
                let (href, file) = self.xref_file(x, path);
                return format!("<link xl:href=\"{href}\">{}</link>", text.unwrap_or(file));
            }
        }
        let fragment = self.resolve_fragment(fragment);
        let linkend = if fragment.is_empty() {
            // the document, which gets an id if it has none
            self.root_id
                .borrow_mut()
                .get_or_insert_with(|| {
                    format!("__{}-root__", self.doc_attr("doctype").unwrap_or("article"))
                })
                .clone()
        } else {
            fragment
        };
        match text {
            Some(text) => format!("<link linkend=\"{linkend}\">{text}</link>"),
            None => format!("<xref linkend=\"{linkend}\"/>"),
        }
    }

    fn db_inline_image(
        &self,
        icon: bool,
        target: &str,
        attributes: &BTreeMap<String, String>,
        alt: &[Inline],
    ) -> String {
        let get = |k: &str| attributes.get(k).map(String::as_str);
        let file = if icon {
            self.inline_icon_uri(target)
        } else {
            let dir = get("imagesdir")
                .or_else(|| self.doc_attr("imagesdir"))
                .unwrap_or_default();
            self.asset_uri(target, dir, get("format"))
        };
        let img = format!(
            "<inlinemediaobject{}>\n<imageobject>\n<imagedata fileref=\"{file}\"{}/>\n</imageobject>\n<textobject><phrase>{}</phrase></textobject>\n</inlinemediaobject>",
            self.db_attributes(get("id"), get("role"), None),
            image_size_attributes(attributes),
            self.inlines(alt)
        );
        match get("link").filter(|_| !icon) {
            Some(link) => {
                let href = if link == "self" { file.as_str() } else { link };
                format!("<link xl:href=\"{href}\">{img}</link>")
            }
            None => img,
        }
    }

    fn db_index_terms(&self, terms: &[String], see: Option<&str>, see_also: &[String]) -> String {
        let terms: Vec<String> = terms
            .iter()
            .map(|t| {
                let mut out = String::new();
                escape_into(&mut out, t);
                out
            })
            .collect();
        let related = related_terms(see, see_also);
        // `document.option? 'indexterm-promotion'`
        let promotion = self.doc_attr("indexterm-promotion-option").is_some();
        match terms.as_slice() {
            [] => String::new(),
            [term] => format!("<indexterm>\n<primary>{term}</primary>{related}\n</indexterm>"),
            [first, second] => {
                let mut out = format!(
                    "<indexterm>\n<primary>{first}</primary><secondary>{second}</secondary>{related}\n</indexterm>"
                );
                if promotion {
                    out.push_str(&format!(
                        "\n<indexterm>\n<primary>{second}</primary>\n</indexterm>"
                    ));
                }
                out
            }
            [first, second, third, ..] => {
                let mut out = format!(
                    "<indexterm>\n<primary>{first}</primary><secondary>{second}</secondary><tertiary>{third}</tertiary>{related}\n</indexterm>"
                );
                if promotion {
                    out.push_str(&format!(
                        "\n<indexterm>\n<primary>{second}</primary><secondary>{third}</secondary>\n</indexterm>\n<indexterm>\n<primary>{third}</primary>\n</indexterm>"
                    ));
                }
                out
            }
        }
    }
}
