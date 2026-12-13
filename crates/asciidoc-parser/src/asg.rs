//! Lowering of the syntax tree to the AsciiDoc Abstract Semantic Graph (ASG), the JSON
//! structure the TCK checks (`asciidoc-lang/asg/schema.json`).
//!
//! Locations are `[start, end]`, both inclusive, with 1-based lines and 1-based columns
//! counted in characters.

use serde_json::{Map, Value, json};

use crate::ast::{self, AstNode, Block, Inline};
use crate::lines::DelimiterKind;
use crate::syntax::{SyntaxElement, SyntaxKind::*, SyntaxNode, SyntaxToken};

/// Maps byte offsets of the source to lines and columns.
pub struct LineIndex<'s> {
    src: &'s str,
    starts: Vec<usize>,
}

impl<'s> LineIndex<'s> {
    pub fn new(src: &'s str) -> Self {
        let mut starts = vec![0];
        starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
        Self { src, starts }
    }

    /// The (line, column) of the character at `offset`, both 1-based.
    pub fn line_col(&self, offset: usize) -> (usize, usize) {
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let col = self.src[self.starts[line]..offset].chars().count() + 1;
        (line + 1, col)
    }

    fn boundary(&self, offset: usize) -> Value {
        let (line, col) = self.line_col(offset);
        json!({ "line": line, "col": col })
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

/// Lowers a document to its ASG.
pub fn document(root: &SyntaxNode, src: &str) -> Value {
    let doc = ast::Document::cast(root.clone()).expect("a DOCUMENT node");
    let lx = Lowering {
        index: LineIndex::new(src),
    };
    lx.document(&doc)
}

/// Lowers inline markup parsed on its own to its ASG (an array of inlines).
pub fn inlines(root: &SyntaxNode, src: &str) -> Value {
    let lx = Lowering {
        index: LineIndex::new(src),
    };
    let root = ast::InlineRoot::cast(root.clone()).expect("an INLINE_ROOT node");
    Value::Array(lx.inlines(&root.inlines()))
}

struct Lowering<'s> {
    index: LineIndex<'s>,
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
        if let Some(header) = doc.header() {
            let mut attributes = Map::new();
            for entry in header.attribute_entries() {
                let value = if entry.is_unset() {
                    Value::Null
                } else {
                    json!(entry.value())
                };
                attributes.insert(entry.name(), value);
            }
            out.insert("attributes".into(), Value::Object(attributes));
            if let Some(title) = header.title() {
                let mut h = Map::new();
                h.insert(
                    "title".into(),
                    Value::Array(
                        title
                            .inlines()
                            .map(|i| self.inlines(&i.inlines()))
                            .unwrap_or_default(),
                    ),
                );
                if let Some(author) = header.author_line() {
                    h.insert("authors".into(), Value::Array(authors(&author.text())));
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
        let blocks: Vec<Block> = doc.blocks().collect();
        let (lowered, range) = self.blocks(&blocks);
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
        let meta = block.metadata();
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
                    .map(|i| self.inlines(&i.inlines()))
                    .unwrap_or_default();
                set(&mut out, "title", Value::Array(title));
                let level = crate::lines::effective_section_level(s.level(), style.as_deref());
                set(&mut out, "level", json!(level));
                let children: Vec<Block> = s.blocks().collect();
                set(&mut out, "blocks", Value::Array(self.blocks(&children).0));
            }
            Block::DiscreteHeading(h) => {
                set(&mut out, "name", json!("heading"));
                set(&mut out, "type", json!("block"));
                let title = h
                    .inlines()
                    .map(|i| self.inlines(&i.inlines()))
                    .unwrap_or_default();
                set(&mut out, "title", Value::Array(title));
                set(&mut out, "level", json!(h.level()));
            }
            Block::Paragraph(p) => {
                let inlines = match (p.verbatim(), p.inlines()) {
                    (Some(v), _) => self.verbatim(&v, false),
                    (None, Some(i)) => self.inlines(&i.inlines()),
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
                    // A paragraph styled as a parent block: its text is a paragraph in it.
                    // NOTE: the reference adapters leave the text out (`blocks` is empty, since
                    // Asciidoctor gives such a block simple content), which loses it.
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
                        Some(s @ ("literal" | "pass" | "stem" | "verse")) => s,
                        Some("latexmath" | "asciimath") => "stem",
                        _ => "paragraph",
                    };
                    set(&mut out, "name", json!(name));
                    if name != "paragraph" {
                        set(&mut out, "form", json!("paragraph"));
                    }
                    set(&mut out, "inlines", Value::Array(inlines));
                }
            }
            Block::LiteralParagraph(p) => {
                set(&mut out, "name", json!("literal"));
                set(&mut out, "type", json!("block"));
                set(&mut out, "form", json!("indented"));
                let inlines = p
                    .content()
                    .map(|v| self.verbatim(&v, true))
                    .unwrap_or_default();
                set(&mut out, "inlines", Value::Array(inlines));
            }
            Block::Delimited(d) => {
                let kind = d.delimiter_kind()?;
                if kind == DelimiterKind::Comment || style.as_deref() == Some("comment") {
                    return None;
                }
                let delimiter = d
                    .delimiter()
                    .map(|t| t.text().to_owned())
                    .unwrap_or_default();
                let admonition = style
                    .clone()
                    .filter(|s| crate::lines::ADMONITION_STYLES.contains(&s.as_str()));
                let name = match (kind, style.as_deref()) {
                    (DelimiterKind::Example | DelimiterKind::Open, _) if admonition.is_some() => {
                        "admonition"
                    }
                    (DelimiterKind::Listing | DelimiterKind::Fenced, Some("literal")) => "literal",
                    (DelimiterKind::Listing | DelimiterKind::Fenced, _) => "listing",
                    (DelimiterKind::Literal, Some("source" | "listing")) => "listing",
                    (DelimiterKind::Literal, _) => "literal",
                    (DelimiterKind::Example, _) => "example",
                    (DelimiterKind::Sidebar, _) => "sidebar",
                    (DelimiterKind::Quote, Some("verse")) => "verse",
                    (DelimiterKind::Quote, _) => "quote",
                    (DelimiterKind::Pass, Some("stem" | "latexmath" | "asciimath")) => "stem",
                    (DelimiterKind::Pass, _) => "pass",
                    (DelimiterKind::Table, _) => "table",
                    (DelimiterKind::Open, Some("source" | "listing")) => "listing",
                    (
                        DelimiterKind::Open,
                        Some(s @ ("literal" | "pass" | "verse" | "quote" | "example" | "sidebar")),
                    ) => s,
                    (DelimiterKind::Open, Some("stem" | "latexmath" | "asciimath")) => "stem",
                    (DelimiterKind::Open, _) => "open",
                    (DelimiterKind::Comment, _) => unreachable!(),
                };
                set(&mut out, "name", json!(name));
                set(&mut out, "type", json!("block"));
                set(&mut out, "form", json!("delimited"));
                set(&mut out, "delimiter", json!(delimiter));
                if let Some(variant) = admonition {
                    set(&mut out, "variant", json!(variant.to_lowercase()));
                }
                match d.verbatim() {
                    Some(v) => set(&mut out, "inlines", Value::Array(self.verbatim(&v, false))),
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
                    .map(|item| self.list_item(&item, variant))
                    .collect();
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
                if let Some(target) = m.target() {
                    set(&mut out, "target", json!(target));
                }
            }
        }
        if let Some(id) = &meta.shorthand.id {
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
                (names, Some((m.attributes(), m.target())))
            }
            _ if matches!(style.as_deref(), Some("quote" | "verse")) => {
                (&["attribution", "citetitle"], None)
            }
            _ => (&[], None),
        };
        if let Some(metadata) = self.metadata(&meta, positional_names, macro_attrs) {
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
                          first: usize| {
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
                named_from(&mut attributes, list, 0);
                if let Some(target) = target {
                    attributes.insert("target".into(), json!(target));
                }
            }
            None => named_from(&mut attributes, &meta.attributes, 1),
        }
        let sh = &meta.shorthand;
        if attributes.is_empty() && sh.roles.is_empty() && sh.options.is_empty() {
            return None;
        }
        Some(json!({ "attributes": attributes, "options": sh.options, "roles": sh.roles }))
    }

    fn list_item(&self, item: &ast::ListItem, variant: ast::ListVariant) -> Value {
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
        if let Some((start, end)) = content_range(item.syntax()) {
            out.insert("location".into(), self.location(start, end));
        }
        Value::Object(out)
    }

    /// The text of verbatim content: its lines without leading and trailing blank lines
    /// (and, for an indented literal paragraph, without their common indentation).
    fn verbatim(&self, content: &ast::VerbatimContent, outdent: bool) -> Vec<Value> {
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
        let indent = if outdent {
            lines
                .iter()
                .filter(|l| !l.0.trim().is_empty())
                .map(|l| l.0.len() - l.0.trim_start().len())
                .min()
                .unwrap_or(0)
        } else {
            0
        };
        let value = lines
            .iter()
            .map(|l| l.0.get(indent..).unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        vec![json!({
            "name": "text", "type": "string", "value": value,
            "location": self.location(start_of(&first_token) + indent, end_of(&last_token)),
        })]
    }

    fn inlines(&self, inlines: &[Inline]) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();
        for inline in inlines {
            match inline {
                Inline::Text { value, first, last } => push_text(
                    &mut out,
                    json!({
                        "name": "text", "type": "string", "value": value,
                        "location": self.location(start_of(first), end_of(last)),
                    }),
                ),
                // `[attrs]#text#` is not a mark but a custom span, which the ASG has no node
                // for; Asciidoctor's ASG keeps its text only.
                Inline::Span(span)
                    if span.variant() == ast::SpanVariant::Mark && span.attrlist().is_some() =>
                {
                    for value in self.inlines(&span.inlines()) {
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
                        Value::Array(self.inlines(&span.inlines())),
                    );
                    if let Some(loc) = self.node_location(span.syntax()) {
                        node.insert("location".into(), loc);
                    }
                    out.push(Value::Object(node));
                }
            }
        }
        out
    }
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

/// Parses an author line (`AuthorInfoLineRx`, `Parser.process_authors`): authors separated
/// by `;`, each `First [Middle] [Last] [<email>]`.
fn authors(line: &str) -> Vec<Value> {
    line.split(';')
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(|entry| {
            let (names, address) = match entry.find('<') {
                Some(i) if entry.ends_with('>') => {
                    (entry[..i].trim(), Some(&entry[i + 1..entry.len() - 1]))
                }
                _ => (entry, None),
            };
            let parts: Vec<String> = names
                .split_whitespace()
                .map(|p| p.replace('_', " "))
                .collect();
            let mut out = Map::new();
            let (first, middle, last) = match parts.len() {
                0 => (None, None, None),
                1 => (Some(parts[0].clone()), None, None),
                2 => (Some(parts[0].clone()), None, Some(parts[1].clone())),
                3 => (
                    Some(parts[0].clone()),
                    Some(parts[1].clone()),
                    Some(parts[2].clone()),
                ),
                // More than three names: Asciidoctor keeps the whole line as the first name.
                _ => (Some(parts.join(" ")), None, None),
            };
            let fullname = [&first, &middle, &last]
                .iter()
                .filter_map(|p| p.as_deref())
                .collect::<Vec<_>>()
                .join(" ");
            let initials: String = [&first, &middle, &last]
                .iter()
                .filter_map(|p| p.as_deref()?.chars().next())
                .collect();
            out.insert("fullname".into(), json!(fullname));
            out.insert("initials".into(), json!(initials));
            if let Some(f) = first {
                out.insert("firstname".into(), json!(f));
            }
            if let Some(m) = middle {
                out.insert("middlename".into(), json!(m));
            }
            if let Some(l) = last {
                out.insert("lastname".into(), json!(l));
            }
            if let Some(a) = address {
                out.insert("address".into(), json!(a));
            }
            Value::Object(out)
        })
        .collect()
}
