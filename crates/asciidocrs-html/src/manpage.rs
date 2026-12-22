//! The `manpage` backend: a man page (groff/troff), as Asciidoctor's `ManPageConverter`
//! (`lib/asciidoctor/converter/manpage.rb`) writes it, one function per `convert_*` method.
//!
//! Inline markup becomes troff escapes marked with [`ESC`] (`\fB`, `\fI`, `\f(CR`, `\(oq`...,
//! and the `.URL`/`.MTO` macros of links), which [`manify`] keeps while it escapes the text
//! (backslashes, hyphens, apostrophes, leading periods, special characters), then unmarks.
//!
//! NOTE: the model holds characters where Asciidoctor's text holds the character references
//! of its replacements (`&#8212;` for `--`): the characters those give become their troff
//! names (`\(em`, `\(cq`, `\(co`...) wherever they come from, a `—` typed as is too, where
//! Asciidoctor would keep it as UTF-8 (groff shows both the same).

use std::cell::RefCell;
use std::collections::HashMap;

use crate::html5::xrefstyle::Numbering;
use asciidocrs_parser::Parse;
use asciidocrs_parser::ast::SpanVariant;
use asciidocrs_parser::model::{self, Block, CellContent, Content, Inline, ListItem, RefVariant};

/// The marker of a troff escape or request the text must keep (`\u{1b}`, as Asciidoctor's).
pub const ESC: char = '\u{1b}';
const ESC_BS: &str = "\u{1b}\\";
const ESC_FS: &str = "\u{1b}.";

/// Converts a parsed `manpage` document to a man page; `standalone` for the whole page (the
/// title, the macros, NAME), else its body (`convert_embedded`). An error when the document
/// isn't a man page (no `name(volume)` title, as Asciidoctor requires `doctype: manpage`).
pub fn convert(parse: &Parse, standalone: bool) -> Result<String, String> {
    let doc = crate::html5::prepare(parse);
    let man = ManPage::new(parse, &doc);
    if standalone {
        man.document(&doc)
    } else {
        Ok(man.embedded(&doc))
    }
}

/// The file a man page goes to (`docname` and `outfilesuffix` as `parse_manpage_header` sets
/// them for the manpage backend): its name and its volume, `git-commit.1`.
pub fn file_name(parse: &Parse) -> Option<String> {
    let doc = model::document(parse);
    let title = model::plain_text(&doc.header.as_ref()?.title);
    let (title, volume) = title_and_volume(&title)?;
    let name = doc
        .manpage_name
        .as_ref()
        .and_then(|n| n.names.first().cloned())
        .unwrap_or(title);
    Some(format!("{name}.{volume}"))
}

/// The name and volume of a man page from its title (`ManpageTitleVolnumRx`): `git-commit(1)`
/// gives `git-commit` (lowercased) and `1`.
pub fn title_and_volume(title: &str) -> Option<(String, String)> {
    let title = title.trim_end();
    let body = title.strip_suffix(')')?;
    let open = body.rfind('(')?;
    let (name, volume) = (body[..open].trim_end(), body[open + 1..].trim());
    (!name.is_empty() && !volume.is_empty()).then(|| (name.to_lowercase(), volume.to_owned()))
}

/// What a cross reference to an id shows without text of its own: the target's title, and
/// whether it is a section of level 0 or 1 (whose title is upper case in a man page).
struct RefInfo {
    title: Vec<Inline>,
    reftext: Option<String>,
    /// Its number, for `xrefstyle`.
    numbering: Option<Numbering>,
    top_section: bool,
}

struct ManPage<'p> {
    parse: &'p Parse,
    refs: HashMap<String, RefInfo>,
    /// The footnotes in order: their index and text; and the index of each with an id.
    footnotes: RefCell<Vec<(usize, String)>>,
    footnote_ids: RefCell<HashMap<String, usize>>,
    /// Where the body starts: the document's attributes are those the header leaves.
    body_start: usize,
}

impl<'p> ManPage<'p> {
    fn new(parse: &'p Parse, doc: &model::Document) -> Self {
        let mut refs = HashMap::new();
        collect_refs(&doc.blocks, &mut refs);
        ManPage {
            parse,
            refs,
            footnotes: RefCell::new(Vec::new()),
            footnote_ids: RefCell::new(HashMap::new()),
            body_start: doc
                .blocks
                .first()
                .and_then(|b| b.location)
                .map_or(parse.source.len(), |l| l.0),
        }
    }

    /// A document attribute as the header leaves it (Asciidoctor restores the header's
    /// attributes before it converts, and plays the entries of the body back as it goes).
    fn attr(&self, name: &str) -> Option<&str> {
        self.parse.attributes.get(name, self.body_start)
    }

    /// A document attribute as in effect at `block`.
    fn attr_at(&self, block: &Block, name: &str) -> Option<&str> {
        let offset = block.location.map_or(self.body_start, |l| l.0);
        self.parse.attributes.get(name, offset)
    }

    /// A document attribute as the end of the document leaves it.
    fn final_attr(&self, name: &str) -> Option<&str> {
        self.parse.attributes.get(name, self.parse.source.len() + 1)
    }

    // ---------------------------------------------------------------------------------
    // The document
    // ---------------------------------------------------------------------------------

    fn document(&self, doc: &model::Document) -> Result<String, String> {
        let title = doc
            .header
            .as_ref()
            .map(|h| model::plain_text(&h.title))
            .unwrap_or_default();
        let (title, volume) = match title_and_volume(&title) {
            Some(found) => found,
            None if self.attr("doctype") == Some("manpage") => {
                // `parse_manpage_header`'s fallbacks
                let title = Some(title)
                    .filter(|t| !t.is_empty())
                    .or_else(|| self.attr("docname").map(str::to_owned))
                    .unwrap_or_else(|| "command".to_owned());
                (title, "1".to_owned())
            }
            None => {
                return Err("doctype must be set to manpage when using manpage backend".to_owned());
            }
        };
        let mantitle: String = title
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '_' | ' ' | '-' | '.'))
            .collect();
        let manvolnum = self.attr("manvolnum").unwrap_or(&volume).to_owned();
        let name_section = doc.manpage_name.as_ref();
        let manname = self
            .attr("manname")
            .map(str::to_owned)
            .or_else(|| name_section.and_then(|n| n.names.first().cloned()))
            // without a Name section, `parse_manpage_header`'s fallback
            .unwrap_or_else(|| self.attr("docname").unwrap_or("command").to_owned());
        let manmanual = self.attr("manmanual");
        let mansource = self.attr("mansource");
        let docdate = if self.attr("reproducible").is_some() {
            None
        } else {
            self.attr("docdate")
        };
        let squeeze = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let authors: Vec<String> = doc
            .header
            .as_ref()
            .map(|h| h.authors.iter().filter_map(|a| a.name.clone()).collect())
            .unwrap_or_default();
        let mut result = vec![format!(
            "'\\\" t\n.\\\"     Title: {mantitle}\n.\\\"    Author: {}\n.\\\" Generator: Asciidoctor {}",
            self.attr("authors")
                .unwrap_or("[see the \"AUTHOR(S)\" section]"),
            self.attr("asciidoctor-version").unwrap_or_default()
        )];
        if let Some(date) = docdate {
            result.push(format!(".\\\"      Date: {date}"));
        }
        result.push(format!(
            ".\\\"    Manual: {}\n.\\\"    Source: {}\n.\\\"  Language: English\n.\\\"",
            manmanual.map_or("\\ \\&".to_owned(), squeeze),
            mansource.map_or("\\ \\&".to_owned(), squeeze),
        ));
        result.push(format!(
            ".TH \"{}\" \"{manvolnum}\" \"{}\" \"{}\" \"{}\"",
            manify(&manname.to_uppercase(), Space::Collapse),
            docdate.unwrap_or_default(),
            mansource.map_or("\\ \\&".to_owned(), |s| manify(s, Space::Collapse)),
            manmanual.map_or("\\ \\&".to_owned(), |s| manify(s, Space::Collapse)),
        ));
        result.push(".ie \\n(.g .ds Aq \\(aq".to_owned());
        result.push(".el       .ds Aq '".to_owned());
        result.push(".ss \\n[.ss] 0".to_owned());
        result.push(".nh".to_owned());
        result.push(".ad l".to_owned());
        result.push(
            ".de URL\n\\fI\\\\$2\\fP <\\\\$1>\\\\$3\n..\n.als MTO URL\n.if \\n[.g] \\{\\\n.  mso www.tmac\n.  am URL\n.    ad l\n.  .\n.  am MTO\n.    ad l\n.  ."
                .to_owned(),
        );
        result.push(format!(
            ".  LINKSTYLE {}",
            self.attr("man-linkstyle").unwrap_or("blue R < >")
        ));
        result.push(".\\}".to_owned());
        if self.attr("noheader").is_none()
            && let Some(purpose) = self
                .attr("manpurpose")
                .map(str::to_owned)
                .or_else(|| name_section.map(|n| n.purpose.clone()))
        {
            let names: Vec<String> = match name_section {
                Some(n) if !n.names.is_empty() => n.names.clone(),
                _ => vec![manname.clone()],
            };
            let section_title = self
                .attr("manname-title")
                .map(str::to_owned)
                .or_else(|| name_section.map(|n| model::plain_text(&n.title)))
                .unwrap_or_else(|| "Name".to_owned());
            result.push(format!(
                ".SH \"{}\"\n{} \\- {}",
                section_title.to_uppercase(),
                names
                    .iter()
                    .map(|n| manify(n, Space::Collapse).replace("\\-", "-"))
                    .collect::<Vec<_>>()
                    .join(", "),
                manify(&purpose, Space::Normalize)
            ));
        }
        result.push(self.blocks(&doc.blocks));
        self.append_footnotes(&mut result);
        match authors.len() {
            0 => {}
            1 => result.push(format!(".SH \"AUTHOR\"\n.sp\n{}", authors[0])),
            _ => {
                result.push(".SH \"AUTHORS\"".to_owned());
                for author in &authors {
                    result.push(format!(".sp\n{author}"));
                }
            }
        }
        Ok(result.join("\n"))
    }

    fn embedded(&self, doc: &model::Document) -> String {
        let mut result = vec![self.blocks(&doc.blocks)];
        self.append_footnotes(&mut result);
        result.join("\n")
    }

    fn append_footnotes(&self, result: &mut Vec<String>) {
        let footnotes = self.footnotes.borrow();
        if footnotes.is_empty() || self.final_attr("nofootnotes").is_some() {
            return;
        }
        result.push(".SH \"NOTES\"".to_owned());
        for (index, text) in footnotes.iter() {
            result.push(format!(".IP [{index}]"));
            result.push(manify(text, Space::Normalize));
        }
    }

    // ---------------------------------------------------------------------------------
    // Blocks
    // ---------------------------------------------------------------------------------

    /// The blocks, converted, one after the other (a compound block's `content`).
    /// `AbstractBlock#content`: the blocks joined by line feeds, those that give nothing
    /// (`convert_toc`, a missing handler) as an empty line.
    fn blocks(&self, blocks: &[Block]) -> String {
        blocks
            .iter()
            .map(|b| self.block(b))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn block(&self, block: &Block) -> String {
        match block.name.as_str() {
            "section" => self.section(block),
            "heading" => format!(".SS \"{}\"", manify(&self.title(block), Space::Collapse)),
            "paragraph" => self.paragraph(block),
            "admonition" => self.admonition(block),
            "listing" | "literal" => self.verbatim(block),
            "example" => self.boxed(block, true),
            "sidebar" => self.boxed(block, false),
            "open" => match block.style.as_deref() {
                Some("abstract" | "partintro") => self.enclose_content(block),
                _ => self.content(block),
            },
            "quote" => self.quote(block),
            "verse" => self.verse(block),
            "pass" => self.content(block),
            "preamble" => self.content(block),
            "stem" => self.stem(block),
            "list" => match block.variant.as_deref() {
                Some("ordered") => self.olist(block),
                Some("callout") => self.colist(block),
                _ => self.ulist(block),
            },
            "dlist" => self.dlist(block),
            "table" => self.table(block),
            "image" => self.image(block),
            "video" => self.video(block),
            "break" if block.variant.as_deref() == Some("page") => ".bp".to_owned(),
            "break" => ".sp\n.ce\n\\l'\\n(.lu*25u/100u\\(ap'".to_owned(),
            "toc" | "audio" => String::new(),
            _ => self.content(block),
        }
    }

    fn title(&self, block: &Block) -> String {
        block
            .title
            .as_ref()
            .map_or_else(String::new, |t| self.inlines(t))
    }

    /// The title with its caption (`Example 1. `, `Table 1. `), as `captioned_title`.
    fn captioned_title(&self, block: &Block) -> String {
        format!(
            "{}{}",
            block.caption.as_deref().unwrap_or_default(),
            self.title(block)
        )
    }

    /// The title line of a block, if it has a title (`.sp`, `.B title`, `.br`).
    fn title_line(&self, block: &Block, captioned: bool) -> Option<String> {
        block.title.as_ref()?;
        let title = if captioned {
            self.captioned_title(block)
        } else {
            self.title(block)
        };
        Some(format!(".sp\n.B {}\n.br", manify(&title, Space::Collapse)))
    }

    /// A block's `content`: its blocks converted, or its text.
    fn content(&self, block: &Block) -> String {
        match &block.content {
            Content::Blocks(blocks) => self.blocks(blocks),
            Content::Inlines(inlines) => self.inlines(inlines),
            _ => String::new(),
        }
    }

    /// `enclose_content`: the blocks of a compound block, or its text as a paragraph.
    fn enclose_content(&self, block: &Block) -> String {
        match &block.content {
            Content::Blocks(blocks) => self.blocks(blocks),
            _ => format!(".sp\n{}", manify(&self.content(block), Space::Normalize)),
        }
    }

    fn section(&self, block: &Block) -> String {
        let level = block.level.unwrap_or(1);
        let (macro_name, title) = if level > 1 {
            ("SS", self.captioned_title(block))
        } else {
            ("SH", uppercase_pcdata(&self.title(block)))
        };
        format!(
            ".{macro_name} \"{}\"\n{}",
            manify(&title, Space::Collapse),
            self.content(block)
        )
    }

    fn paragraph(&self, block: &Block) -> String {
        let text = manify(&self.content(block), Space::Normalize);
        match block.title {
            Some(_) => format!(
                ".sp\n.B {}\n.br\n{text}",
                manify(&self.title(block), Space::Collapse)
            ),
            None => format!(".sp\n{text}"),
        }
    }

    fn admonition(&self, block: &Block) -> String {
        let name = block.variant.as_deref().unwrap_or("note");
        let label = block
            .caption
            .clone()
            .or_else(|| {
                self.attr_at(block, &format!("{name}-caption"))
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let title = block.title.as_ref().map_or(String::new(), |_| {
            format!("\\fP: {}", manify(&self.title(block), Space::Collapse))
        });
        format!(
            ".if n .sp\n.RS 4\n.it 1 an-trap\n.nr an-no-space-flag 1\n.nr an-break-flag 1\n.br\n.ps +1\n.B {label}{title}\n.ps -1\n.br\n{}\n.sp .5v\n.RE",
            self.enclose_content(block)
        )
    }

    fn verbatim(&self, block: &Block) -> String {
        let mut result = Vec::new();
        if let Some(line) = self.title_line(block, block.name == "listing") {
            result.push(line);
        }
        result.push(format!(
            ".sp\n.if n .RS 4\n.nf\n.fam C\n{}\n.fam\n.fi\n.if n .RE",
            manify(&self.content(block), Space::Preserve)
        ));
        result.join("\n")
    }

    /// An example (with its caption) or a sidebar: the title, then the content indented.
    fn boxed(&self, block: &Block, captioned: bool) -> String {
        let head = self
            .title_line(block, captioned)
            .unwrap_or_else(|| ".sp".to_owned());
        format!("{head}\n.RS 4\n{}\n.RE", self.enclose_content(block))
    }

    fn attribution(&self, block: &Block) -> Option<String> {
        let m = &block.metadata;
        // as stored: with its substitutions, or as written (Ruby leaves the marks of the
        // formatting in the line, `<\fB>`: broken troff)
        let value = |name: &str| match m.inline(name) {
            Some(inlines) => Some(manify(&self.inlines(inlines), Space::Collapse)),
            None => m.attr(name).map(str::to_owned),
        };
        let citetitle = value("citetitle").map(|c| format!("{c} "));
        value("attribution").map(|a| format!("{}\\(em {a}", citetitle.unwrap_or_default()))
    }

    fn quote(&self, block: &Block) -> String {
        let mut result = Vec::new();
        if block.title.is_some() {
            result.push(format!(
                ".sp\n.RS 3\n.B {}\n.br\n.RE",
                manify(&self.title(block), Space::Collapse)
            ));
        }
        result.push(format!(
            ".RS 3\n.ll -.6i\n{}\n.br\n.RE\n.ll",
            self.enclose_content(block)
        ));
        if let Some(line) = self.attribution(block) {
            result.push(format!(".RS 5\n.ll -.10i\n{line}\n.RE\n.ll"));
        }
        result.join("\n")
    }

    fn verse(&self, block: &Block) -> String {
        let mut result = Vec::new();
        if block.title.is_some() {
            result.push(format!(
                ".sp\n.B {}\n.br",
                manify(&self.title(block), Space::Collapse)
            ));
        }
        result.push(format!(
            ".sp\n.nf\n{}\n.fi\n.br",
            manify(&self.content(block), Space::Preserve)
        ));
        if let Some(line) = self.attribution(block) {
            result.push(format!(".in +.5i\n.ll -.5i\n{line}\n.in\n.ll"));
        }
        result.join("\n")
    }

    fn stem(&self, block: &Block) -> String {
        let head = self
            .title_line(block, false)
            .unwrap_or_else(|| ".sp".to_owned());
        let style = block.style.as_deref().unwrap_or("stem");
        let mut equation = self.content(block);
        let (open, close) = match style {
            "latexmath" => ("\\[", "\\]"),
            _ => ("\\$", "\\$"),
        };
        if equation.starts_with(open)
            && equation.ends_with(close)
            && equation.len() >= open.len() + close.len()
        {
            equation = equation[open.len()..equation.len() - close.len()].to_owned();
        }
        format!("{head}\n{} ({style})", manify(&equation, Space::Preserve))
    }

    fn image(&self, block: &Block) -> String {
        let head = self
            .title_line(block, true)
            .unwrap_or_else(|| ".sp".to_owned());
        // `AbstractBlock#alt`: an alt text of its own gets the replacements
        let own = block
            .metadata
            .attr("alt")
            .filter(|&alt| Some(alt) != block.metadata.attr("default-alt"));
        let alt = own.map(|alt| {
            use asciidocrs_parser::subs::{Edge, decode_references, replacements};
            decode_references(&replacements(alt, Edge::Text, Edge::Text))
        });
        let alt = alt
            .or_else(|| block.metadata.attr("alt").map(str::to_owned))
            .unwrap_or_else(|| {
                // the default alt text: the file name without its extension, dashes and
                // underscores as spaces
                let target = block.target.as_deref().unwrap_or_default();
                let name = target.rsplit('/').next().unwrap_or(target);
                let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
                stem.replace(['-', '_'], " ")
            });
        format!("{head}\n[{}]", manify(&alt, Space::Collapse))
    }

    fn video(&self, block: &Block) -> String {
        let head = self
            .title_line(block, false)
            .unwrap_or_else(|| ".sp".to_owned());
        let m = &block.metadata;
        let start = m
            .attr("start")
            .map_or(String::new(), |s| format!("&start={s}"));
        let end = m.attr("end").map_or(String::new(), |e| format!("&end={e}"));
        format!(
            "{head}\n<{}{start}{end}> (video)",
            block.target.as_deref().unwrap_or_default()
        )
    }

    /// The text of a list item, and its blocks (the first `.sp` dropped when there is no
    /// text, so that the blocks start on the item's line).
    /// The blocks of a list item; without a text before them, their first `.sp` dropped.
    fn item_body(&self, item: &ListItem, result: &mut Vec<String>, has_text: bool) {
        if item.blocks.is_empty() {
            return;
        }
        let content = self.blocks(&item.blocks);
        let content = match (has_text, content.strip_prefix(".sp\n")) {
            (false, Some(rest)) => rest.to_owned(),
            _ => content,
        };
        result.push(content);
    }

    fn principal(&self, item: &ListItem) -> String {
        manify(
            &item
                .principal
                .as_ref()
                .map_or_else(String::new, |p| self.inlines(p)),
            Space::Normalize,
        )
    }

    fn ulist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        if let Some(line) = self.title_line(block, false) {
            result.push(line);
        }
        if let Content::Items(items) = &block.content {
            for item in items {
                let text = self.principal(item);
                result.push(format!(
                    ".sp\n.RS 4\n.ie n \\{{\\\n\\h'-04'\\(bu\\h'+03'\\c\n.\\}}\n.el \\{{\\\n.  sp -1\n.  IP \\(bu 2.3\n.\\}}{}",
                    if text.is_empty() { String::new() } else { format!("\n{text}") }
                ));
                self.item_body(item, &mut result, !text.is_empty());
                result.push(".RE".to_owned());
            }
        }
        result.join("\n")
    }

    fn olist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        if let Some(line) = self.title_line(block, false) {
            result.push(line);
        }
        let start = block
            .metadata
            .attr("start")
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(1);
        if let Content::Items(items) = &block.content {
            for (k, item) in items.iter().enumerate() {
                let numeral = k as i64 + start;
                let text = self.principal(item);
                result.push(format!(
                    ".sp\n.RS 4\n.ie n \\{{\\\n\\h'-04' {numeral}.\\h'+01'\\c\n.\\}}\n.el \\{{\\\n.  sp -1\n.  IP \" {numeral}.\" 4.2\n.\\}}{}",
                    if text.is_empty() { String::new() } else { format!("\n{text}") }
                ));
                self.item_body(item, &mut result, !text.is_empty());
                result.push(".RE".to_owned());
            }
        }
        result.join("\n")
    }

    fn colist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        if block.title.is_some() {
            result.push(format!(
                ".sp\n.B {}\n.br",
                manify(&self.title(block), Space::Collapse)
            ));
        }
        result.push(".TS\ntab(:);\nr lw(\\n(.lu*75u/100u).".to_owned());
        if let Content::Items(items) = &block.content {
            for (k, item) in items.iter().enumerate() {
                result.push(format!("\\fB({})\\fP\\h'-2n':T{{", k + 1));
                result.push(self.principal(item));
                if !item.blocks.is_empty() {
                    result.push(self.blocks(&item.blocks));
                }
                result.push("T}".to_owned());
            }
        }
        result.push(".TE".to_owned());
        result.join("\n")
    }

    fn dlist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        if block.title.is_some() {
            result.push(format!(
                ".sp\n.B {}\n.br",
                manify(&self.title(block), Space::Collapse)
            ));
        }
        let qanda = block.style.as_deref() == Some("qanda");
        if let Content::Items(items) = &block.content {
            for (k, item) in items.iter().enumerate() {
                let terms: Vec<String> = item.terms.iter().map(|t| self.inlines(t)).collect();
                if qanda {
                    result.push(format!(
                        ".sp\n{}. {}\n.RS 4",
                        k + 1,
                        manify(&terms.join(" "), Space::Collapse)
                    ));
                } else {
                    result.push(format!(
                        ".sp\n{}\n.RS 4",
                        manify(&terms.join(", "), Space::Normalize)
                    ));
                }
                // `dd.text?` is about the source: a text the substitutions empty (a line
                // `attribute-missing` drops) is an empty line
                let text = self.principal(item);
                let has_text = item.principal.is_some();
                if has_text {
                    result.push(text);
                }
                self.item_body(item, &mut result, has_text);
                result.push(".RE".to_owned());
            }
        }
        result.join("\n")
    }

    fn table(&self, block: &Block) -> String {
        let Content::Table(table) = &block.content else {
            return String::new();
        };
        let mut result = String::new();
        if block.title.is_some() {
            result.push_str(&format!(
                ".sp\n.it 1 an-trap\n.nr an-no-space-flag 1\n.nr an-break-flag 1\n.br\n.B {}\n",
                manify(&self.captioned_title(block), Space::Collapse)
            ));
        }
        result.push_str(".TS\nallbox tab(:);");
        let mut header: Vec<Vec<Vec<String>>> = Vec::new();
        let mut text: Vec<Vec<String>> = Vec::new();
        let mut row_index = 0;
        let sections = [
            (false, &table.head),
            (true, &table.body),
            (false, &table.foot),
        ];
        for (body, rows) in sections {
            for row in rows {
                if header.len() <= row_index {
                    header.resize(row_index + 1, Vec::new());
                }
                if text.len() <= row_index {
                    text.resize(row_index + 1, Vec::new());
                }
                let mut remaining = row.len();
                for (cell_index, cell) in row.iter().enumerate() {
                    remaining -= 1;
                    let row_header = &mut header[row_index];
                    if row_header.len() <= cell_index {
                        row_header.resize(cell_index + 1, Vec::new());
                    }
                    // a placeholder for a cell a row span covers
                    if row_header[cell_index] == ["^t"] {
                        text[row_index].push("T{\nT}:".to_owned());
                    }
                    text[row_index].push("T{\n".to_owned());
                    let halign = cell.halign.chars().next().unwrap_or('l');
                    let spec = if body {
                        format!("{halign}t")
                    } else {
                        format!("{halign}tB")
                    };
                    let target = if row_header.is_empty() || row_header[cell_index].is_empty() {
                        cell_index
                    } else {
                        cell_index + 1
                    };
                    if row_header.len() <= target {
                        row_header.resize(target + 1, Vec::new());
                    }
                    row_header[target].push(spec);
                    let content = if body {
                        match &cell.content {
                            CellContent::Document(doc) => self.blocks(&doc.blocks),
                            CellContent::Literal(inlines) => format!(
                                ".nf\n{}\n.fi",
                                manify(&self.inlines(inlines), Space::Preserve)
                            ),
                            CellContent::Paragraphs(paragraphs) => paragraphs
                                .iter()
                                .map(|p| manify(&self.inlines(p), Space::Normalize))
                                .collect::<Vec<_>>()
                                .join("\n.sp\n"),
                            CellContent::Text(inlines) => {
                                manify(&self.inlines(inlines), Space::Normalize)
                            }
                        }
                    } else {
                        let inlines: Vec<Inline> = match &cell.content {
                            CellContent::Text(i) | CellContent::Literal(i) => i.clone(),
                            CellContent::Paragraphs(p) => p.iter().flatten().cloned().collect(),
                            CellContent::Document(_) => Vec::new(),
                        };
                        manify(&self.inlines(&inlines), Space::Normalize)
                    };
                    text[row_index].push(format!("{content}\n"));
                    let empty = row_header.is_empty() || row_header[cell_index].is_empty();
                    if let Some(span) = cell.colspan.filter(|&s| s > 1) {
                        for i in 0..span - 1 {
                            let at = if empty {
                                cell_index + i
                            } else {
                                cell_index + 1 + i
                            };
                            if row_header.len() <= at {
                                row_header.resize(at + 1, Vec::new());
                            }
                            row_header[at].push("st".to_owned());
                        }
                    }
                    if let Some(span) = cell.rowspan.filter(|&s| s > 1) {
                        for i in 0..span - 1 {
                            let r = row_index + 1 + i;
                            if header.len() <= r {
                                header.resize(r + 1, Vec::new());
                            }
                            let next = &mut header[r];
                            let at = if next.is_empty()
                                || next.get(cell_index).is_none_or(Vec::is_empty)
                            {
                                cell_index
                            } else {
                                cell_index + 1
                            };
                            if next.len() <= at {
                                next.resize(at + 1, Vec::new());
                            }
                            next[at].push("^t".to_owned());
                        }
                    }
                    text[row_index].push(if remaining >= 1 {
                        "T}:".to_owned()
                    } else {
                        "T}\n".to_owned()
                    });
                }
                row_index += 1;
            }
        }
        // `Array#join` joins the specs of a cell with the same space
        let join_header = |row: &Vec<Vec<String>>| {
            row.iter()
                .map(|specs| specs.join(" "))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let mut rows_text = text;
        if !table.head.is_empty() && !rows_text.is_empty() {
            result.push_str(&format!("\n{}.", join_header(&header[0])));
            result.push_str(&format!("\n{}", rows_text[0].join("")));
            result.push_str(".T&");
            rows_text.remove(0);
        }
        let first = header.first().map_or(0, Vec::len);
        result.push_str(&format!("\n{}.\n", vec!["lt"; first].join(" ")));
        for row in &rows_text {
            result.push_str(&row.join(""));
        }
        result.push_str(".TE\n.sp");
        result
    }

    // ---------------------------------------------------------------------------------
    // Inlines
    // ---------------------------------------------------------------------------------

    /// Inline markup as text with marked troff escapes (what `manify` takes).
    fn inlines(&self, inlines: &[Inline]) -> String {
        let mut out = String::new();
        for inline in inlines {
            self.inline(&mut out, inline);
        }
        out
    }

    fn inline(&self, out: &mut String, inline: &Inline) {
        match inline {
            Inline::Text { value, .. } => out.push_str(&asciidocrs_parser::subs::unmark(value)),
            Inline::Span {
                variant, inlines, ..
            } => {
                let text = self.inlines(inlines);
                let (open, close) = match variant {
                    SpanVariant::Strong => ("\\fB", "\\fP"),
                    SpanVariant::Emphasis => ("\\fI", "\\fP"),
                    SpanVariant::Code => ("\\f(CR", "\\fP"),
                    SpanVariant::SingleQuoted => ("\\(oq", "\\(cq"),
                    SpanVariant::DoubleQuoted => ("\\(lq", "\\(rq"),
                    _ => ("", ""),
                };
                if open.is_empty() {
                    out.push_str(&text);
                } else {
                    out.push_str(&format!("{ESC}{open}{text}{ESC}{close}"));
                }
            }
            Inline::Ref {
                variant: RefVariant::Link,
                target,
                inlines,
                ..
            } => {
                let (macro_name, address) = match target.strip_prefix("mailto:") {
                    Some(address) => ("MTO", address),
                    None => ("URL", target.as_str()),
                };
                let text = self.inlines(inlines);
                // the text the converter gets, compared with the target without `mailto:`
                let shown = if inlines.is_empty() || text == address {
                    String::new()
                } else {
                    text.replace('"', &format!("{ESC_BS}(dq"))
                };
                let target = match macro_name {
                    "MTO" => address.replacen('@', &format!("{ESC_BS}(at"), 1),
                    _ => address.to_owned(),
                };
                out.push_str(&format!(
                    "{ESC_BS}c\n{ESC_FS}{macro_name} \"{target}\" \"{shown}\" "
                ));
            }
            Inline::Ref {
                variant: RefVariant::Xref,
                inlines,
                xref,
                attributes,
                location,
                ..
            } => {
                if !inlines.is_empty() {
                    out.push_str(&self.inlines(inlines));
                    return;
                }
                let refid = xref
                    .as_ref()
                    .map(|x| match (&x.path, &x.fragment) {
                        // another document (`refid` is then its path and the fragment)
                        (Some(path), fragment)
                            if !(x.src2src
                                && (self.attr("docname") == Some(path.as_str())
                                    || self.parse.source_map.includes(path))) =>
                        {
                            match fragment {
                                Some(fragment) => format!("{path}#{fragment}"),
                                None => path.clone(),
                            }
                        }
                        (_, fragment) => fragment.clone().unwrap_or_default(),
                    })
                    .unwrap_or_default();
                match self.refs.get(&refid) {
                    Some(info) => {
                        let text = match &info.reftext {
                            Some(reftext) => reftext.clone(),
                            None => self.inlines(&info.title),
                        };
                        let style = attributes.get("xrefstyle").map(String::as_str).or_else(|| {
                            self.parse.attributes.get("xrefstyle", location.as_ref()?.0)
                        });
                        let styled = match (style, &info.numbering, &info.reftext) {
                            (Some(style), Some(numbering), None) => Some(self.inlines(
                                &numbering.text(style, info.title.clone(), |name| {
                                    self.attr(name).map(str::to_owned)
                                }),
                            ))
                            .filter(|styled| *styled != text),
                            _ => None,
                        };
                        if let Some(styled) = styled {
                            out.push_str(&styled);
                        } else if info.top_section && info.reftext.is_none() {
                            out.push_str(&uppercase_pcdata(&text));
                        } else {
                            out.push_str(&text);
                        }
                    }
                    None => out.push_str(&format!("[{refid}]")),
                }
            }
            // the old monospace passthrough (`[x-]+text+`, a backtick in compat mode) is
            // `convert_inline_quoted` for `:monospaced`; stem's delimiters are dropped
            Inline::Pass {
                monospace: true,
                inlines,
                ..
            } => out.push_str(&format!("{ESC_BS}f(CR{}{ESC_BS}fP", self.inlines(inlines))),
            Inline::Pass { inlines, .. } => out.push_str(&self.inlines(inlines)),
            Inline::Footnote {
                id,
                reference,
                unresolved,
                inlines,
                ..
            } => {
                if *unresolved {
                    out.push_str(&format!("[{}]", id.as_deref().unwrap_or_default()));
                    return;
                }
                if *reference
                    && let Some(index) = id
                        .as_ref()
                        .and_then(|i| self.footnote_ids.borrow().get(i).copied())
                {
                    out.push_str(&format!("[{index}]"));
                    return;
                }
                let text = self.inlines(inlines);
                let index = self.footnotes.borrow().len() + 1;
                self.footnotes.borrow_mut().push((index, text));
                if let Some(id) = id {
                    self.footnote_ids.borrow_mut().insert(id.clone(), index);
                }
                out.push_str(&format!("[{index}]"));
            }
            Inline::Image {
                alt, attributes, ..
            } => {
                let alt = self.inlines(alt);
                match attributes.get("link") {
                    Some(link) => out.push_str(&format!("[{alt}] <{link}>")),
                    None => out.push_str(&format!("[{alt}]")),
                }
            }
            Inline::IndexTerm { inlines, .. } => out.push_str(&self.inlines(inlines)),
            Inline::IndexTerms { .. } | Inline::Anchor { .. } => {}
            Inline::Kbd { keys, .. } => {
                let keys = keys.join(&format!("{ESC_BS}0+{ESC_BS}0"));
                out.push_str(&format!("{ESC_BS}f(CR{keys}{ESC_BS}fP"));
            }
            Inline::Button { inlines } => out.push_str(&format!(
                "{ESC_BS}fB[{ESC_BS}0{}{ESC_BS}0]{ESC_BS}fP",
                self.inlines(inlines)
            )),
            Inline::Menu { items, .. } => {
                let caret = format!("{ESC_BS}0{ESC_BS}(fc{ESC_BS}0");
                let items: Vec<String> = items.iter().map(|i| self.inlines(i)).collect();
                match items.as_slice() {
                    [menu] => out.push_str(&format!("{ESC_BS}fI{menu}{ESC_BS}fP")),
                    [menu, item] => {
                        out.push_str(&format!("{ESC_BS}fI{menu}{caret}{item}{ESC_BS}fP"))
                    }
                    [menu, middle @ .., item] => {
                        let path = middle
                            .iter()
                            .map(|s| format!("{ESC_BS}fI{s}{ESC_BS}fP"))
                            .collect::<Vec<_>>()
                            .join(&caret);
                        out.push_str(&format!(
                            "{ESC_BS}fI{menu}{ESC_BS}fP{caret}{path}{caret}{ESC_BS}fI{item}{ESC_BS}fP"
                        ));
                    }
                    [] => {}
                }
            }
            Inline::Break { .. } => out.push_str(&format!("\n{ESC_FS}br")),
            Inline::Callout { number, .. } => {
                out.push_str(&format!("{ESC_BS}fB({number}){ESC_BS}fP"));
            }
        }
    }
}

/// The ids of a document's blocks and anchors, with what a cross reference to them shows.
fn collect_refs(blocks: &[Block], refs: &mut HashMap<String, RefInfo>) {
    for block in blocks {
        if let Some(id) = &block.id {
            refs.entry(id.clone()).or_insert_with(|| RefInfo {
                title: block.title.clone().unwrap_or_default(),
                reftext: block.reftext.clone(),
                numbering: Numbering::of(block),
                top_section: block.name == "section" && block.level.unwrap_or(1) < 2,
            });
        }
        match &block.content {
            Content::Blocks(children) => collect_refs(children, refs),
            Content::Items(items) => {
                for item in items {
                    collect_refs(&item.blocks, refs);
                }
            }
            _ => {}
        }
    }
}

/// How `manify` treats whitespace.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Space {
    /// Tabs expanded, runs of spaces kept (`\&` before them).
    Preserve,
    /// The spaces around line breaks removed.
    Normalize,
    /// Each run of whitespace one space.
    Collapse,
}

/// The troff names of the characters Asciidoctor's replacements and references give.
fn troff_char(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{a0}' => "\\~",
        '©' => "\\(co",
        '®' => "\\(rg",
        '™' => "\\(tm",
        '°' => "\\(de",
        '\u{2009}' => " ",
        '–' => "\\(en",
        '—' => "\\(em",
        '‘' => "\\(oq",
        '’' => "\\(cq",
        '“' => "\\(lq",
        '”' => "\\(rq",
        '←' => "\\(<-",
        '→' => "\\(->",
        '⇐' => "\\(lA",
        '⇒' => "\\(rA",
        '\u{200b}' => "\\:",
        _ => return None,
    })
}

/// `manify`: text as troff: whitespace as `space` says, literal backslashes, periods at the
/// start of a line, hyphens, apostrophes and special characters escaped, the link macros on
/// lines of their own, the marked escapes unmarked; without trailing whitespace.
fn manify(text: &str, space: Space) -> String {
    let text = match space {
        Space::Preserve => {
            let expanded = text.replace('\t', "        ");
            let mut out = String::with_capacity(expanded.len());
            for (k, line) in expanded.split('\n').enumerate() {
                if k > 0 {
                    out.push('\n');
                }
                // runs of two spaces or more, after the start of the line, get `\&` before
                let chars: Vec<char> = line.chars().collect();
                let mut i = 0;
                while i < chars.len() {
                    if chars[i] == ' ' && chars.get(i + 1) == Some(&' ') {
                        let start = i;
                        while i < chars.len() && chars[i] == ' ' {
                            i += 1;
                        }
                        if start > 0 {
                            out.push_str(ESC_BS);
                            out.push('&');
                        }
                        out.extend(&chars[start..i]);
                    } else {
                        out.push(chars[i]);
                        i += 1;
                    }
                }
            }
            out
        }
        Space::Normalize => {
            let mut out = String::with_capacity(text.len());
            for (k, line) in text.split('\n').enumerate() {
                if k > 0 {
                    // the blanks before the line break are gone
                    let trimmed = out.trim_end_matches([' ', '\t']).len();
                    out.truncate(trimmed);
                    out.push('\n');
                    out.push_str(line.trim_start_matches([' ', '\t']));
                } else {
                    out.push_str(line);
                }
            }
            out
        }
        Space::Collapse => {
            let mut out = String::with_capacity(text.len());
            let mut last_space = false;
            for c in text.chars() {
                if matches!(c, ' ' | '\t' | '\n') {
                    if !last_space {
                        out.push(' ');
                    }
                    last_space = true;
                } else {
                    out.push(c);
                    last_space = false;
                }
            }
            out
        }
    };
    // literal backslashes (not marked as troff)
    let mut escaped = String::with_capacity(text.len());
    let mut previous = None;
    for c in text.chars() {
        if c == '\\' && previous != Some(ESC) {
            escaped.push_str("\\(rs");
        } else {
            escaped.push(c);
        }
        previous = Some(c);
    }
    // the ellipsis, before the periods at the start of a line (`EllipsisCharRefRx`)
    let escaped = escaped.replace("…\u{200b}", "…").replace('…', ".\\|.\\|.");
    // a period at the start of a line would be a request
    let mut lines: Vec<String> = escaped
        .split('\n')
        .map(|l| match l.strip_prefix('.') {
            Some(rest) => format!("\\&.{rest}"),
            None => l.to_owned(),
        })
        .collect();
    // the link macros: on a line of their own, the character after them quoted
    lines = escaped_macros(lines);
    let text = lines.join("\n").replace('-', "\\-");
    // the characters of replacements and references
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match troff_char(c) {
            Some(name) => {
                out.push_str(name);
                // an em dash takes the zero-width space after it
                if c == '—' && chars.peek() == Some(&'\u{200b}') {
                    chars.next();
                }
            }
            None if c == '\'' => out.push_str("\\*(Aq"),
            None => out.push(c),
        }
    }
    let out = out.replace(ESC_BS, "\\").replace(ESC_FS, ".");
    out.trim_end().to_owned()
}

/// `EscapedMacroRx`: a line `ESC\c` before a macro line goes, and a macro line
/// (`ESC.URL "target" "text" ` then what follows on the line) becomes `.URL "target" "text"
/// "adjacent"`, the rest of the line on the next.
fn escaped_macros(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let is_macro = |l: &str| {
        l.strip_prefix(ESC_FS)
            .is_some_and(|r| r.starts_with("URL \"") || r.starts_with("MTO \""))
    };
    for line in lines {
        if is_macro(&line) {
            if out.last().is_some_and(|l| l == &format!("{ESC_BS}c")) {
                out.pop();
            }
            match macro_line(&line[ESC_FS.len()..]) {
                Some((head, adjacent, rest)) => {
                    let rest = rest.trim_start();
                    if rest.is_empty() {
                        out.push(format!(".{head}\"{adjacent}\""));
                    } else {
                        out.push(format!(".{head}\"{}\"", adjacent.trim_end()));
                        out.push(rest.to_owned());
                    }
                }
                None => out.push(line),
            }
        } else {
            out.push(line);
        }
    }
    out
}

/// The parts of a macro line after its `ESC.`: `URL "target" "text" ` (each quoted part to its
/// first closing quote), the adjacent text (a space, or a run of non-spaces), and the rest
/// (without a trailing `ESC\c`).
fn macro_line(line: &str) -> Option<(String, String, String)> {
    let name_end = 4; // `URL ` or `MTO `
    let mut at = name_end;
    for _ in 0..2 {
        if line.as_bytes().get(at) != Some(&b'"') {
            return None;
        }
        let close = line[at + 1..].find('"')? + at + 1;
        at = close + 1;
        if line.as_bytes().get(at) != Some(&b' ') {
            return None;
        }
        at += 1;
    }
    let head = line[..at].to_owned();
    let rest = &line[at..];
    let (adjacent, rest) = if let Some(r) = rest.strip_prefix(' ') {
        (" ".to_owned(), r)
    } else {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        (rest[..end].to_owned(), &rest[end..])
    };
    let rest = rest.trim_end();
    let rest = rest
        .strip_suffix(&format!("{ESC_BS}c"))
        .unwrap_or(rest)
        .trim_end();
    Some((head, adjacent, rest.to_owned()))
}

/// `uppercase_pcdata`: the text in upper case, its marked troff escapes kept, and the
/// monospace spans (`\f(CR` up to the first `\fP`) as they are.
fn uppercase_pcdata(text: &str) -> String {
    let monospace = format!("{ESC_BS}f(CR");
    let end = format!("{ESC_BS}fP");
    if let Some(start) = text.find(&monospace)
        && let Some(stop) = text[start..].find(&end)
    {
        let stop = start + stop + end.len();
        return format!(
            "{}{}{}",
            uppercase_pcdata(&text[..start]),
            &text[start..stop],
            uppercase_pcdata(&text[stop..])
        );
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != ESC {
            out.extend(c.to_uppercase());
            continue;
        }
        out.push(c);
        // the escape after the marker: `\f` and a font (`B`, `(CR`), `\(` and a name, `\0`,
        // `\c`, `\&`, or a request `.name`
        match chars.next() {
            Some('\\') => {
                out.push('\\');
                match chars.next() {
                    Some('f') => {
                        out.push('f');
                        if chars.peek() == Some(&'(') {
                            out.extend(chars.by_ref().take(3));
                        } else {
                            out.extend(chars.next());
                        }
                    }
                    Some('(') => {
                        out.push('(');
                        out.extend(chars.by_ref().take(2));
                    }
                    Some(other) => out.push(other),
                    None => {}
                }
            }
            Some('.') => {
                out.push('.');
                while let Some(&next) = chars.peek() {
                    if next == ' ' || next == '\n' {
                        break;
                    }
                    out.push(next);
                    chars.next();
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manify_escapes() {
        assert_eq!(
            manify("a-b 'c' \\d", Space::Collapse),
            "a\\-b \\*(Aqc\\*(Aq \\(rsd"
        );
        assert_eq!(
            manify(".start\nx — y", Space::Normalize),
            "\\&.start\nx \\(em y"
        );
        assert_eq!(
            manify("a  b\n  c\td", Space::Preserve),
            "a\\&  b\n  c\\&        d"
        );
        assert_eq!(
            manify(
                &format!("see {ESC_BS}c\n{ESC_FS}URL \"https://x.org\" \"site\" , and more"),
                Space::Normalize
            ),
            // the `\c` after text continues its line (only one alone on its line goes)
            "see \\c\n.URL \"https://x.org\" \"site\" \",\"\nand more"
        );
    }

    #[test]
    fn titles() {
        assert_eq!(
            title_and_volume("git-commit(1)"),
            Some(("git-commit".to_owned(), "1".to_owned()))
        );
        assert_eq!(title_and_volume("Title"), None);
        assert_eq!(
            uppercase_pcdata(&format!("a {ESC}\\fBb{ESC}\\fP")),
            format!("A {ESC}\\fBB{ESC}\\fP")
        );
    }
}
