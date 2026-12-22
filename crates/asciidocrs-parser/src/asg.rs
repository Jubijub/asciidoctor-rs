//! The AsciiDoc Abstract Semantic Graph (ASG), the JSON structure the TCK checks
//! (`asciidoc-lang/asg/schema.json`): a serialization of the [semantic model](crate::model).
//!
//! The ASG has no node for some inline nodes of the model. Like the reference adapters, it
//! keeps the text HTML shows for them: the text of superscript, subscript, a footnote, a
//! visible index term or a button; the curved quotation marks and their text; the alt text
//! of an image; the keys of a keyboard shortcut; the path of a menu; `[id]` for a
//! bibliography anchor; nothing for an anchor or a hard line break. That text joins the
//! text around it. Raw text has its character references decoded, as HTML shows them.
//!
//! Locations are `[start, end]`, both inclusive, with 1-based lines and 1-based columns
//! counted in characters.

use serde_json::{Map, Value, json};

use crate::model::{self, Block, Content, Inline, ListItem, Loc, Metadata, RefVariant};
use crate::subs;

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

/// Lowers a parsed document to its ASG.
pub fn document(parse: &crate::Parse) -> Value {
    let index = LineIndex::with_source_map(&parse.source, &parse.source_map);
    Serializer { index: &index }.document(&model::document(parse))
}

/// Lowers inline markup parsed on its own to its ASG (an array of inlines).
pub fn inlines(parse: &crate::Parse) -> Value {
    let index = LineIndex::new(&parse.source);
    Value::Array(Serializer { index: &index }.inlines(&model::inlines(parse)))
}

struct Serializer<'a, 's> {
    index: &'a LineIndex<'s>,
}

impl Serializer<'_, '_> {
    fn location(&self, loc: Loc) -> Value {
        self.index.location(loc.0, loc.1)
    }

    fn document(&self, doc: &model::Document) -> Value {
        let mut out = Map::new();
        out.insert("name".into(), json!("document"));
        out.insert("type".into(), json!("block"));
        if let Some(attributes) = &doc.attributes {
            let attributes: Map<String, Value> = attributes
                .iter()
                .map(|(k, v)| (k.clone(), v.as_ref().map_or(Value::Null, |v| json!(v))))
                .collect();
            out.insert("attributes".into(), Value::Object(attributes));
        }
        if let Some(header) = &doc.header {
            let mut h = Map::new();
            h.insert("title".into(), Value::Array(self.inlines(&header.title)));
            // the authors the header attributes give (`Document#authors`)
            let authors: Vec<Value> = header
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
            if let Some(loc) = header.location {
                h.insert("location".into(), self.location(loc));
            }
            out.insert("header".into(), Value::Object(h));
        }
        out.insert("blocks".into(), self.blocks(&doc.blocks));
        if let Some(loc) = doc.location {
            out.insert("location".into(), self.location(loc));
        }
        Value::Object(out)
    }

    fn blocks(&self, blocks: &[Block]) -> Value {
        Value::Array(blocks.iter().map(|b| self.block(b)).collect())
    }

    fn block(&self, block: &Block) -> Value {
        let mut out = Map::new();
        out.insert("name".into(), json!(block.name));
        out.insert("type".into(), json!("block"));
        if let Some(form) = block.form {
            out.insert("form".into(), json!(form));
        }
        if let Some(delimiter) = &block.delimiter {
            out.insert("delimiter".into(), json!(delimiter));
        }
        if let Some(variant) = &block.variant {
            out.insert("variant".into(), json!(variant));
        }
        if let Some(level) = block.level {
            out.insert("level".into(), json!(level));
        }
        if let Some(id) = &block.id {
            out.insert("id".into(), json!(id));
        }
        if let Some(title) = &block.title {
            out.insert("title".into(), Value::Array(self.inlines(title)));
        }
        if let Some(target) = &block.target {
            out.insert("target".into(), json!(target));
        }
        if matches!(block.name.as_str(), "list" | "dlist") {
            out.insert("marker".into(), json!(block.marker));
        }
        match &block.content {
            Content::Empty | Content::Table(_) => {}
            Content::Inlines(inlines) => {
                out.insert("inlines".into(), Value::Array(self.inlines(inlines)));
            }
            Content::Blocks(blocks) => {
                out.insert("blocks".into(), self.blocks(blocks));
            }
            Content::Items(items) => {
                let items = items.iter().map(|i| self.list_item(i)).collect();
                out.insert("items".into(), Value::Array(items));
            }
        }
        if !block.metadata.is_empty() {
            out.insert("metadata".into(), metadata(&block.metadata));
        }
        if let Some(loc) = block.location {
            out.insert("location".into(), self.location(loc));
        }
        Value::Object(out)
    }

    fn list_item(&self, item: &ListItem) -> Value {
        let mut out = Map::new();
        if item.description {
            out.insert("name".into(), json!("dlistItem"));
            out.insert("type".into(), json!("block"));
            out.insert("marker".into(), json!(item.marker));
            let terms = item
                .terms
                .iter()
                .map(|t| Value::Array(self.inlines(t)))
                .collect();
            out.insert("terms".into(), Value::Array(terms));
        } else {
            out.insert("name".into(), json!("listItem"));
            out.insert("type".into(), json!("block"));
            out.insert("marker".into(), json!(item.marker));
        }
        if let Some(principal) = &item.principal {
            out.insert("principal".into(), Value::Array(self.inlines(principal)));
        }
        if !item.blocks.is_empty() {
            out.insert("blocks".into(), self.blocks(&item.blocks));
        }
        if !item.metadata.is_empty() {
            out.insert("metadata".into(), metadata(&item.metadata));
        }
        if let Some(loc) = item.location {
            out.insert("location".into(), self.location(loc));
        }
        Value::Object(out)
    }

    fn inlines(&self, values: &[Inline]) -> Vec<Value> {
        let mut out = Vec::new();
        for value in values {
            self.inline(&mut out, value);
        }
        out
    }

    fn text(&self, value: &str, location: Option<Loc>) -> Value {
        let mut node = Map::new();
        node.insert("name".into(), json!("text"));
        node.insert("type".into(), json!("string"));
        node.insert("value".into(), json!(value));
        if let Some(loc) = location {
            node.insert("location".into(), self.location(loc));
        }
        Value::Object(node)
    }

    /// Appends the ASG of an inline to `out`, its text joining the text before it.
    fn inline(&self, out: &mut Vec<Value>, value: &Inline) {
        match value {
            Inline::Text {
                value,
                raw,
                location,
            } => {
                let value = if *raw {
                    subs::unmark(&subs::decode_references(value))
                } else {
                    subs::unmark(value)
                };
                push_text(out, self.text(&value, *location));
            }
            Inline::Span {
                variant,
                constrained,
                attrlist,
                inlines,
                marks,
                location,
            } => {
                use crate::ast::SpanVariant::*;
                match variant {
                    Superscript | Subscript | DoubleQuoted | SingleQuoted => {
                        let (open, close) = match variant {
                            DoubleQuoted => ("\u{201c}", "\u{201d}"),
                            SingleQuoted => ("\u{2018}", "\u{2019}"),
                            _ => ("", ""),
                        };
                        if let Some((first, _)) = marks
                            && !open.is_empty()
                        {
                            push_text(out, self.text(open, Some(*first)));
                        }
                        for value in inlines {
                            self.inline(out, value);
                        }
                        if let Some((_, last)) = marks
                            && !close.is_empty()
                        {
                            push_text(out, self.text(close, Some(*last)));
                        }
                    }
                    // `[attrs]#text#` is not a mark but a custom span, which the ASG has no
                    // node for; Asciidoctor's ASG keeps its text only.
                    Mark if attrlist.is_some() => {
                        for value in inlines {
                            self.inline(out, value);
                        }
                    }
                    _ => {
                        let mut node = Map::new();
                        node.insert("name".into(), json!("span"));
                        node.insert("type".into(), json!("inline"));
                        node.insert("variant".into(), json!(variant.as_str()));
                        let form = if *constrained {
                            "constrained"
                        } else {
                            "unconstrained"
                        };
                        node.insert("form".into(), json!(form));
                        node.insert("inlines".into(), Value::Array(self.inlines(inlines)));
                        if let Some(loc) = location {
                            node.insert("location".into(), self.location(*loc));
                        }
                        out.push(Value::Object(node));
                    }
                }
            }
            Inline::Ref {
                variant,
                target,
                inlines,
                location,
                ..
            } => {
                let mut node = Map::new();
                node.insert("name".into(), json!("ref"));
                node.insert("type".into(), json!("inline"));
                let variant = match variant {
                    RefVariant::Link => "link",
                    RefVariant::Xref => "xref",
                };
                node.insert("variant".into(), json!(variant));
                node.insert("target".into(), json!(target));
                node.insert("inlines".into(), Value::Array(self.inlines(inlines)));
                if let Some(loc) = location {
                    node.insert("location".into(), self.location(*loc));
                }
                out.push(Value::Object(node));
            }
            // the old `[x-]+text+` is a code span
            Inline::Pass {
                monospace: true,
                inlines,
                location,
                ..
            } => {
                let mut node = Map::new();
                node.insert("name".into(), json!("span"));
                node.insert("type".into(), json!("inline"));
                node.insert("variant".into(), json!("code"));
                node.insert("form".into(), json!("constrained"));
                node.insert("inlines".into(), Value::Array(self.inlines(inlines)));
                if let Some(loc) = location {
                    node.insert("location".into(), self.location(*loc));
                }
                out.push(Value::Object(node));
            }
            Inline::Pass { inlines, .. }
            | Inline::Footnote { inlines, .. }
            | Inline::IndexTerm { inlines, .. }
            | Inline::Button { inlines }
            | Inline::Image { alt: inlines, .. } => {
                for value in inlines {
                    self.inline(out, value);
                }
            }
            Inline::Kbd { keys, location } => {
                let text = keys.join("+");
                if !text.is_empty() {
                    push_text(out, self.text(&text, *location));
                }
            }
            Inline::Menu { path, location, .. } => {
                let text = path.join(" > ");
                if !text.is_empty() {
                    push_text(out, self.text(&text, *location));
                }
            }
            Inline::Anchor {
                id,
                reftext,
                bibliography: true,
                location,
            } => {
                let text = format!("[{}]", reftext.as_ref().unwrap_or(id));
                push_text(out, self.text(&text, *location));
            }
            Inline::Anchor { .. } | Inline::Break { .. } | Inline::IndexTerms { .. } => {}
            Inline::Callout {
                number, location, ..
            } => push_text(out, self.text(&format!("<{number}>"), *location)),
        }
    }
}

fn metadata(metadata: &Metadata) -> Value {
    json!({
        "attributes": metadata.attributes,
        "options": metadata.options,
        "roles": metadata.roles,
    })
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
