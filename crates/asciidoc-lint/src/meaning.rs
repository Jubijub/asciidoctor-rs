//! The rules about meaning (`AD1xx`), on the document as Asciidoctor reads it: the attributes
//! its API sets for a file, its includes expanded. Only what is in the file itself is
//! reported.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use asciidoc_parser::attrlist::AttrList;
use asciidoc_parser::include::SourceMap;
use asciidoc_parser::model::{self, Block, CellContent, Content, Inline, RefVariant};
use asciidoc_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidoc_parser::{Parse, SyntaxNode};

use crate::{Finding, LineIndex, Settings};

/// Attributes Asciidoctor (or its CLI) sets that the parse may not know of, and the
/// intrinsic ones (`INTRINSIC_ATTRIBUTES`), which a reference gives even when they're not set.
const RUNTIME: &[&str] = &[
    "startsb",
    "endsb",
    "vbar",
    "caret",
    "asterisk",
    "tilde",
    "plus",
    "backslash",
    "backtick",
    "blank",
    "empty",
    "sp",
    "two-colons",
    "two-semicolons",
    "nbsp",
    "deg",
    "zwsp",
    "quot",
    "apos",
    "lsquo",
    "rsquo",
    "ldquo",
    "rdquo",
    "wj",
    "brvbar",
    "pp",
    "cpp",
    "cxx",
    "amp",
    "lt",
    "gt",
    "asciidoctor",
    "asciidoctor-version",
    "backend",
    "basebackend",
    "docdate",
    "docdatetime",
    "docdir",
    "docfile",
    "docfilesuffix",
    "docname",
    "doctime",
    "doctype",
    "docyear",
    "embedded",
    "filetype",
    "htmlsyntax",
    "localdate",
    "localdatetime",
    "localtime",
    "localyear",
    "outdir",
    "outfile",
    "outfilesuffix",
    "safe-mode-level",
    "safe-mode-name",
    "user-home",
];

pub(crate) fn check(src: &str, path: Option<&Path>, settings: &Settings, found: &mut Vec<Finding>) {
    let options = asciidoctor::Options {
        standalone: true,
        attributes: settings
            .attributes
            .iter()
            .map(|name| (name.clone(), Some(String::new())))
            .collect(),
        base_dir: path
            .and_then(Path::parent)
            .map(|dir| std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf())),
        path: path.map(|p| p.display().to_string()),
        safe: asciidoctor::SafeMode::Unsafe,
    };
    let parse = asciidoctor::parse(src, &options);
    let lint = Lint {
        src,
        parse: &parse,
        index: LineIndex::new(src),
    };
    let root = parse.syntax();
    lint.sections(&root, found);
    lint.duplicate_ids(&root, found);
    lint.xrefs(found);
    lint.attribute_references(&root, settings, found);
    lint.unterminated(&root, found);
    lint.preprocessor(found);
    lint.images(&root, found);
}

struct Lint<'a> {
    src: &'a str,
    parse: &'a Parse,
    index: LineIndex<'a>,
}

/// The offset in the document's own source of an offset of the expanded text; `None` for
/// text an include inserted.
fn to_source(map: &SourceMap, offset: usize) -> Option<usize> {
    let mut shift = 0;
    let mut covered = 0;
    for inclusion in &map.inclusions {
        let range = &inclusion.range;
        if range.start < covered || range.is_empty() {
            // nested in an inclusion already counted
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

fn start(node: &SyntaxNode) -> usize {
    node.text_range().start().into()
}

impl Lint<'_> {
    /// A finding at a range of the expanded text, if it is in the document's own source.
    fn at(
        &self,
        code: &'static str,
        start: usize,
        end: usize,
        message: impl Into<String>,
    ) -> Option<Finding> {
        let map = &self.parse.source_map;
        let start = to_source(map, start)?;
        let end = to_source(map, end).unwrap_or(start).max(start);
        Some(Finding::new(code, start, end.min(self.src.len()), message))
    }

    /// AD101 and AD102: the levels of sections.
    fn sections(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        let level_of = |section: &SyntaxNode| -> Option<(usize, SyntaxNode)> {
            let title = section.children().find(|c| c.kind() == SECTION_TITLE)?;
            let line = title
                .children_with_tokens()
                .find(|e| matches!(e.kind(), HEADING_MARKER | INLINES))
                .map_or(start(&title), |e| e.text_range().start().into());
            let level = self.parse.section_levels.get(&line).copied().or_else(|| {
                title
                    .children_with_tokens()
                    .filter_map(SyntaxElement::into_token)
                    .find(|t| t.kind() == HEADING_MARKER)
                    .map(|m| m.text().len() - 1)
            })?;
            Some((level, title))
        };
        for section in root.descendants().filter(|n| n.kind() == SECTION) {
            let Some((level, title)) = level_of(&section) else {
                continue;
            };
            let parent = section
                .ancestors()
                .skip(1)
                .find(|n| n.kind() == SECTION)
                .and_then(|p| level_of(&p))
                .map(|(l, _)| l);
            let range = title.text_range();
            let (s, e) = (range.start().into(), range.end().into());
            if level == 0 && self.parse.doctype != "book" {
                found.extend(self.at(
                    "AD102",
                    s,
                    e,
                    "Level-0 section in a document that isn't a book (doctype `book`)",
                ));
                continue;
            }
            let expected = parent.map_or(1, |p| p + 1);
            if level > expected {
                found.extend(self.at(
                    "AD101",
                    s,
                    e,
                    format!("Section title out of sequence: expected level {expected}, got level {level}"),
                ));
            }
        }
    }

    /// The explicit ids of a tree: block anchors, the `#id` and `id=` of block attribute
    /// lines, inline anchors; with the offsets where they are given.
    fn explicit_ids(&self, root: &SyntaxNode) -> Vec<(String, usize, usize)> {
        let mut ids = Vec::new();
        for node in root.descendants() {
            let attrlist = || {
                node.children_with_tokens()
                    .filter_map(SyntaxElement::into_token)
                    .find(|t| t.kind() == ATTRLIST)
            };
            let id = match node.kind() {
                BLOCK_ANCHOR | INLINE_ANCHOR => match attrlist() {
                    Some(list) => list.text().split(',').next().map(|s| s.trim().to_owned()),
                    // `anchor:id[]`
                    None => node
                        .children_with_tokens()
                        .filter_map(SyntaxElement::into_token)
                        .find(|t| t.kind() == MACRO_TARGET)
                        .map(|t| t.text().to_owned()),
                },
                BLOCK_ATTRIBUTE_LINE => attrlist().and_then(|list| {
                    let list = AttrList::parse(list.text());
                    list.get("id").map(str::to_owned).or(list.shorthand().id)
                }),
                _ => None,
            };
            if let Some(id) = id.filter(|id| !id.is_empty() && !id.contains('{')) {
                let range = node.text_range();
                ids.push((id, range.start().into(), range.end().into()));
            }
        }
        ids
    }

    /// AD103: an id given more than once.
    fn duplicate_ids(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        let mut first: HashMap<String, usize> = HashMap::new();
        for (id, s, e) in self.explicit_ids(root) {
            match first.get(&id) {
                Some(&at) => {
                    let place = match to_source(&self.parse.source_map, at) {
                        Some(o) => format!("line {}", self.index.position(o).0),
                        None => "an included file".to_owned(),
                    };
                    found.extend(self.at(
                        "AD103",
                        s,
                        e,
                        format!("Id `{id}` is already used ({place})"),
                    ));
                }
                None => {
                    first.insert(id, s);
                }
            }
        }
    }

    /// AD104: cross references to ids the document doesn't have.
    fn xrefs(&self, found: &mut Vec<Finding>) {
        // with the ids Asciidoctor generates for sections and discrete headings
        let doc = asciidoctor::html5::prepare(self.parse);
        let mut targets = Targets::default();
        if let Some(header) = &doc.header {
            targets.inlines(&header.title, false);
            if let Some(id) = &header.id {
                targets.ids.insert(id.clone());
            }
        }
        targets.blocks(&doc.blocks, false);
        for (id, _, _) in self.explicit_ids(&self.parse.syntax()) {
            targets.ids.insert(id);
        }
        for (fragment, location) in &targets.xrefs {
            if targets.ids.contains(fragment) || targets.titles.contains(fragment) {
                continue;
            }
            found.extend(self.at(
                "AD104",
                location.0,
                location.1,
                format!(
                    "Cross reference to `{fragment}`, which no element of the document has as id"
                ),
            ));
        }
    }

    /// AD105: references to attributes that aren't set where they are.
    fn attribute_references(
        &self,
        root: &SyntaxNode,
        settings: &Settings,
        found: &mut Vec<Finding>,
    ) {
        for token in root
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .filter(|t| t.kind() == ATTRIBUTE_REFERENCE)
        {
            let name = token.text().trim_start_matches('{').trim_end_matches('}');
            if name.contains(':') || name.is_empty() {
                // `{counter:name}`, `{set:name:value}`
                continue;
            }
            if token.prev_token().is_some_and(|t| t.kind() == BACKSLASH) {
                continue;
            }
            let offset: usize = token.text_range().start().into();
            let lower = name.to_lowercase();
            if self.parse.attributes.get(name, offset).is_some()
                || settings
                    .attributes
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(name))
                || RUNTIME.contains(&lower.as_str())
            {
                continue;
            }
            found.extend(self.at(
                "AD105",
                offset,
                token.text_range().end().into(),
                format!("Attribute `{name}` isn't set here (Asciidoctor leaves the reference as written)"),
            ));
        }
    }

    /// AD106: delimited blocks without their closing delimiter.
    fn unterminated(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        for node in root.descendants().filter(|n| n.kind() == DELIMITED_BLOCK) {
            let delimiters: Vec<_> = node
                .children_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .filter(|t| t.kind() == DELIMITER)
                .collect();
            if delimiters.len() != 1 {
                continue;
            }
            let text = delimiters[0].text().trim_end();
            let kind = match text.chars().next() {
                Some('-') if text == "--" => "open",
                Some('-') => "listing",
                Some('.') => "literal",
                Some('=') => "example",
                Some('*') => "sidebar",
                Some('_') => "quote",
                Some('+') => "passthrough",
                Some('/') => "comment",
                Some('`') => "fenced code",
                Some('|' | ',' | ':' | '!') => "table",
                _ => "delimited",
            };
            let range = delimiters[0].text_range();
            found.extend(self.at(
                "AD106",
                range.start().into(),
                range.end().into(),
                format!("Unterminated {kind} block: no closing `{text}`"),
            ));
        }
    }

    /// AD107: what the preprocessor reports on the document itself.
    fn preprocessor(&self, found: &mut Vec<Finding>) {
        // the parser's own `unterminated block` is AD106's
        for d in self
            .parse
            .diagnostics
            .iter()
            .filter(|d| d.path.is_none() && !d.message.starts_with("unterminated block"))
        {
            let start = self.index.line_start(d.line);
            let end = start
                + self.src[start..]
                    .find('\n')
                    .unwrap_or(self.src.len() - start);
            found.push(Finding::new("AD107", start, end, d.message.clone()));
        }
    }

    /// AD108: images without alt text.
    fn images(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        for node in root.descendants() {
            let name = node
                .children_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .find(|t| t.kind() == MACRO_NAME)
                .map(|t| t.text().to_owned());
            let missing = match node.kind() {
                BLOCK_MACRO if name.as_deref() == Some("image::") => node
                    .children_with_tokens()
                    .filter_map(SyntaxElement::into_token)
                    .find(|t| t.kind() == ATTRLIST)
                    .is_none_or(|list| {
                        AttrList::parse(list.text())
                            .positional
                            .first()
                            .is_none_or(|alt| alt.as_deref().is_none_or(|a| a.trim().is_empty()))
                            && AttrList::parse(list.text()).get("alt").is_none()
                    }),
                INLINE_IMAGE if name.as_deref() == Some("image:") => {
                    !node.children().any(|c| c.kind() == LINK_TEXT)
                        && !node.text().to_string().contains("alt=")
                }
                _ => false,
            };
            if missing {
                let range = node.text_range();
                found.extend(self.at(
                    "AD108",
                    range.start().into(),
                    range.end().into(),
                    "Image without alt text",
                ));
            }
        }
    }
}

/// What cross references can point to, and the cross references, gathered from a model.
#[derive(Default)]
struct Targets {
    ids: HashSet<String>,
    /// Titles and reference texts (`<<Section Title>>` resolves by them).
    titles: HashSet<String>,
    /// The fragment of each cross reference inside the document, and where it is.
    xrefs: Vec<(String, (usize, usize))>,
}

impl Targets {
    /// `nested`: in an AsciiDoc table cell, whose locations aren't in the source.
    fn blocks(&mut self, blocks: &[Block], nested: bool) {
        for block in blocks {
            if let Some(id) = &block.id {
                self.ids.insert(id.clone());
            }
            if let Some(reftext) = &block.reftext {
                self.titles.insert(reftext.clone());
            }
            if let Some(title) = &block.title {
                self.titles.insert(model::plain_text(title));
                self.inlines(title, nested);
            }
            match &block.content {
                Content::Inlines(inlines) => self.inlines(inlines, nested),
                Content::Blocks(blocks) => self.blocks(blocks, nested),
                Content::Items(items) => {
                    for item in items {
                        for term in &item.terms {
                            self.inlines(term, nested);
                        }
                        if let Some(principal) = &item.principal {
                            self.inlines(principal, nested);
                        }
                        self.blocks(&item.blocks, nested);
                    }
                }
                Content::Table(table) => {
                    for cell in table
                        .head
                        .iter()
                        .chain(&table.body)
                        .chain(&table.foot)
                        .flatten()
                    {
                        match &cell.content {
                            CellContent::Text(inlines) | CellContent::Literal(inlines) => {
                                self.inlines(inlines, nested)
                            }
                            CellContent::Paragraphs(paragraphs) => {
                                for p in paragraphs {
                                    self.inlines(p, nested);
                                }
                            }
                            CellContent::Document(doc) => self.blocks(&doc.blocks, true),
                        }
                    }
                }
                Content::Empty => {}
            }
        }
    }

    fn inlines(&mut self, inlines: &[Inline], nested: bool) {
        for inline in inlines {
            match inline {
                Inline::Anchor { id, reftext, .. } => {
                    self.ids.insert(id.clone());
                    if let Some(reftext) = reftext {
                        self.titles.insert(reftext.clone());
                    }
                }
                Inline::Ref {
                    variant,
                    inlines,
                    xref,
                    location,
                    ..
                } => {
                    if *variant == RefVariant::Xref
                        && !nested
                        && let (Some(xref), Some(location)) = (xref, location)
                        && xref.path.is_none()
                        && let Some(fragment) = &xref.fragment
                        && !fragment.contains('{')
                    {
                        self.xrefs.push((fragment.clone(), *location));
                    }
                    self.inlines(inlines, nested);
                }
                Inline::Span { inlines, .. }
                | Inline::Pass { inlines, .. }
                | Inline::Footnote { inlines, .. }
                | Inline::IndexTerm { inlines }
                | Inline::Button { inlines } => self.inlines(inlines, nested),
                Inline::Image { alt, .. } => self.inlines(alt, nested),
                Inline::Menu { items, .. } => {
                    for item in items {
                        self.inlines(item, nested);
                    }
                }
                _ => {}
            }
        }
    }
}
