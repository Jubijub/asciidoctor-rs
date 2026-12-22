//! What a document refers to: the files of its includes and images, its cross references, its
//! attribute references; for the links, go to definition and hovers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use asciidocrs_parser::Parse;
use asciidocrs_parser::model::{Block, CellContent, Content, Inline, RefVariant};
use asciidocrs_parser::syntax::{SyntaxElement, SyntaxKind::*};
use serde_json::{Value, json};

use crate::antora::Target;
use crate::text::{LineIndex, path_to_uri};
use crate::workspace::{Context, Document};

/// A cross reference: where it is, the document it names and the fragment.
struct Xref {
    location: (usize, usize),
    path: Option<String>,
    fragment: Option<String>,
}

/// What a document defines and refers to: the location of each id (and of each title and
/// reference text, which natural cross references name), and its cross references.
#[derive(Default)]
pub struct Catalog {
    ids: HashMap<String, (usize, usize)>,
    titles: HashMap<String, (usize, usize)>,
    /// The cross references: where each is, the document it names and the fragment.
    xrefs: Vec<Xref>,
}

impl Catalog {
    /// The catalog of a document parsed alone (its locations are those of its text).
    pub fn of(parse: &Parse) -> Catalog {
        // with the ids Asciidoctor generates for sections
        let doc = asciidocrs_html::html5::prepare(parse);
        let mut catalog = Catalog::default();
        catalog.blocks(&doc.blocks);
        catalog
    }

    /// The ids of a document, with the titles of what has them.
    pub fn ids(parse: &Parse) -> Vec<(String, Option<String>)> {
        let doc = asciidocrs_html::html5::prepare(parse);
        let mut out = Vec::new();
        collect_ids(&doc.blocks, &mut out);
        out
    }

    fn blocks(&mut self, blocks: &[Block]) {
        for block in blocks {
            if let Some(location) = block.location {
                if let Some(id) = &block.id {
                    self.ids.entry(id.clone()).or_insert(location);
                }
                if let Some(title) = &block.title {
                    let title = asciidocrs_parser::model::plain_text(title);
                    self.titles.entry(title).or_insert(location);
                }
                if let Some(reftext) = &block.reftext {
                    self.titles.entry(reftext.clone()).or_insert(location);
                }
            }
            if let Some(title) = &block.title {
                self.inlines(title);
            }
            match &block.content {
                Content::Inlines(inlines) => self.inlines(inlines),
                Content::Blocks(blocks) => self.blocks(blocks),
                Content::Items(items) => {
                    for item in items {
                        for term in &item.terms {
                            self.inlines(term);
                        }
                        if let Some(principal) = &item.principal {
                            self.inlines(principal);
                        }
                        self.blocks(&item.blocks);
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
                                self.inlines(inlines)
                            }
                            CellContent::Paragraphs(paragraphs) => {
                                for p in paragraphs {
                                    self.inlines(p);
                                }
                            }
                            // its locations are in the text of the cell
                            CellContent::Document(_) => {}
                        }
                    }
                }
                Content::Empty => {}
            }
        }
    }

    fn inlines(&mut self, inlines: &[Inline]) {
        for inline in inlines {
            match inline {
                Inline::Anchor {
                    id,
                    location: Some(location),
                    ..
                } => {
                    self.ids.entry(id.clone()).or_insert(*location);
                }
                Inline::Ref {
                    variant,
                    inlines,
                    xref,
                    location,
                    ..
                } => {
                    if *variant == RefVariant::Xref
                        && let (Some(xref), Some(location)) = (xref, location)
                    {
                        self.xrefs.push(Xref {
                            location: *location,
                            path: xref.path.clone(),
                            fragment: xref.fragment.clone(),
                        });
                    }
                    self.inlines(inlines);
                }
                Inline::Span { inlines, .. }
                | Inline::Pass { inlines, .. }
                | Inline::Footnote { inlines, .. }
                | Inline::IndexTerm { inlines, .. }
                | Inline::Button { inlines } => self.inlines(inlines),
                Inline::Image { alt, .. } => self.inlines(alt),
                Inline::Menu { items, .. } => {
                    for item in items {
                        self.inlines(item);
                    }
                }
                _ => {}
            }
        }
    }

    /// Where a fragment points: an id, else a title or reference text.
    fn find(&self, fragment: &str) -> Option<(usize, usize)> {
        self.ids
            .get(fragment)
            .or_else(|| self.titles.get(fragment))
            .copied()
    }
}

/// The ids of blocks (sections first among them), with their titles.
fn collect_ids(blocks: &[Block], out: &mut Vec<(String, Option<String>)>) {
    for block in blocks {
        if let Some(id) = &block.id {
            let title = block
                .title
                .as_ref()
                .map(|t| asciidocrs_parser::model::plain_text(t));
            out.push((id.clone(), title));
        }
        match &block.content {
            Content::Blocks(blocks) => collect_ids(blocks, out),
            Content::Items(items) => {
                for item in items {
                    collect_ids(&item.blocks, out);
                }
            }
            _ => {}
        }
    }
}

/// A place of a document that names a file.
struct Reference {
    /// Where its target is written.
    range: (usize, usize),
    target: Target,
    fragment: Option<String>,
}

/// The files `include::` lines, images and cross references name: those that exist, and the
/// pages of Antora's site manifest.
fn references(text: &str, context: &Context) -> Vec<Reference> {
    let Some(dir) = context.dir() else {
        return Vec::new();
    };
    let parse = context.parse_alone(text);
    // the values of attributes come from the includes too
    let mut read: Option<Document> = None;
    let mut attributes = |offset: usize| {
        read.get_or_insert_with(|| context.read(text))
            .attributes(offset)
    };
    let mut out = Vec::new();
    let mut add = |range, target, fragment| {
        if let Some(target) = target {
            out.push(Reference {
                range,
                target,
                fragment,
            });
        }
    };
    let file = |path: PathBuf| path.is_file().then_some(Target::File(path));
    let base = context.base_dir.as_deref().unwrap_or(dir);
    // include directives, as written on their line
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("include::")
            && let Some(close) = rest.find('[')
        {
            let mut target = rest[..close].to_owned();
            if target.contains('{') {
                target = attributes(at).substitute(&target);
            }
            let found = match context.include(&target) {
                Some(path) => Some(Target::File(path)),
                None => file(base.join(&target)),
            };
            add((at + 9, at + 9 + close), found, None);
        }
        at += line.len();
    }
    for node in parse.syntax().descendants() {
        let target = node
            .children_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .find(|t| t.kind() == MACRO_TARGET);
        let Some(target) = target else { continue };
        let range = target.text_range();
        let range = (usize::from(range.start()), usize::from(range.end()));
        let mut written = target.text().to_owned();
        if written.contains('{') {
            written = attributes(range.0).substitute(&written);
        }
        if written.contains("://") || written.is_empty() {
            continue;
        }
        match node.kind() {
            BLOCK_MACRO | INLINE_IMAGE if node.text().to_string().starts_with("image") => {
                let found = context.antora(&written, "image").or_else(|| {
                    let attributes = attributes(range.0);
                    let images = attributes.get("imagesdir").unwrap_or("");
                    file(dir.join(images).join(&written))
                });
                add(range, found, None);
            }
            XREF => {
                // `other.adoc#id` or `other#id`: the document
                let (name, fragment) = match written.split_once('#') {
                    Some((name, fragment)) => (name, Some(fragment.to_owned())),
                    None => (written.as_str(), None),
                };
                if name.is_empty() || (fragment.is_none() && !name.contains('.')) {
                    continue;
                }
                let found = context.antora(name, "page").or_else(|| {
                    let named = dir.join(name);
                    if Path::new(name).extension().is_some() {
                        file(named)
                    } else {
                        ["adoc", "asciidoc", "asc", "ad"]
                            .iter()
                            .find_map(|ext| file(named.with_extension(ext)))
                    }
                });
                add(range, found, fragment);
            }
            _ => {}
        }
    }
    out
}

fn target_uri(target: &Target) -> String {
    match target {
        Target::File(path) => path_to_uri(path),
        Target::Url(url) => url.clone(),
    }
}

/// The links of a document: the files of `include::` lines and of images, the documents
/// cross references name.
pub fn document_links(text: &str, context: &Context, index: &LineIndex) -> Value {
    references(text, context)
        .iter()
        .map(|r| {
            json!({ "range": index.range(r.range.0, r.range.1), "target": target_uri(&r.target) })
        })
        .collect()
}

/// Where what is at `offset` is defined: the file it names, the place of the id it refers to.
pub fn definition(text: &str, context: &Context, offset: usize, index: &LineIndex) -> Value {
    if let Some(reference) = references(text, context)
        .iter()
        .find(|r| (r.range.0..=r.range.1).contains(&offset))
    {
        let Target::File(file) = &reference.target else {
            return Value::Null;
        };
        let place = reference.fragment.as_deref().and_then(|f| {
            let text = std::fs::read_to_string(file).ok()?;
            let (start, end) = Catalog::of(&context.parse_alone(&text)).find(f)?;
            Some(LineIndex::new(&text, index.utf8()).range(start, end))
        });
        let top =
            json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } });
        return json!({ "uri": path_to_uri(file), "range": place.unwrap_or(top) });
    }
    let catalog = Catalog::of(&context.parse_alone(text));
    let place = catalog
        .xrefs
        .iter()
        .find(|x| x.path.is_none() && (x.location.0..=x.location.1).contains(&offset))
        .and_then(|x| x.fragment.as_deref())
        .and_then(|f| catalog.find(f));
    match place {
        Some((start, end)) => {
            let uri = context
                .path
                .as_deref()
                .map_or_else(String::new, path_to_uri);
            json!({ "uri": uri, "range": index.range(start, end) })
        }
        None => Value::Null,
    }
}

/// The value of the attribute reference at `offset`, where it is; nothing where references
/// are left as written (verbatim blocks, comments).
pub fn hover(text: &str, context: &Context, offset: usize, index: &LineIndex) -> Value {
    let line_start = index.line_start(offset);
    let line = text[line_start..].lines().next().unwrap_or("");
    let column = offset - line_start;
    let name_char = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let found = line.match_indices('{').find_map(|(open, _)| {
        let close = open + line[open..].find('}')?;
        let name = &line[open + 1..close];
        (open <= column
            && column <= close + 1
            && !name.is_empty()
            && !name.starts_with('-')
            && name.chars().all(name_char))
        .then_some((open, close + 1, name))
    });
    let Some((open, close, name)) = found else {
        return Value::Null;
    };
    let root = context.parse_alone(text).syntax();
    let at = u32::try_from(line_start + open + 1).unwrap_or(0);
    if let Some(token) = root.token_at_offset(at.into()).right_biased() {
        if token.kind() == COMMENT {
            return Value::Null;
        }
        for node in token.parent_ancestors() {
            // `subs=attributes` (or `normal`, `+a`...) in the lines above the block
            let substituted = || {
                node.parent().is_some_and(|block| {
                    block
                        .children()
                        .filter(|c| c.kind() == BLOCK_ATTRIBUTE_LINE)
                        .any(|l| {
                            let line = l.text().to_string();
                            line.split_once("subs=").is_some_and(|(_, subs)| {
                                subs.contains("attributes") || subs.contains("normal")
                            })
                        })
                })
            };
            if node.kind() == VERBATIM_CONTENT && !substituted() {
                return Value::Null;
            }
        }
    }
    let attributes = context.read(text).attributes(line_start + open);
    let contents = match attributes.reference(name) {
        Some(value) => format!("```asciidoc\n{{{name}}} = {value}\n```"),
        None => format!("`{{{name}}}` is not set here."),
    };
    json!({
        "contents": { "kind": "markdown", "value": contents },
        "range": index.range(line_start + open, line_start + close),
    })
}
