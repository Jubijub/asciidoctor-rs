//! `asciidoc-lsp`: a language server for AsciiDoc, over the standard input and output.
//!
//! * Diagnostics: `asciidoc-lint` on each document as it is opened, changed and saved, with
//!   the configuration of the nearest `asciidoc.toml` (the rules about meaning read the
//!   includes from the document's directory).
//! * Formatting: `asciidoc-format` (`textDocument/formatting`), checked as on the command
//!   line; and `source.fixAll`.
//! * Code actions on a diagnostic: format the document (for a rule the formatter fixes),
//!   turn the rule off for the next line or for the file (an `asciidoc-lint-disable` comment).
//! * The outline (`textDocument/documentSymbol`): the document title and the sections.
//! * Go to definition: from a cross reference to the element with its id (in the document,
//!   or in the document it names), from an `include::` line to the file.
//! * `asciidoc/render` (an extension of the protocol, for previews): the document as
//!   `asciidoctor-rs` converts it, a whole HTML document, its includes read from its
//!   directory in the `safe` mode.

mod text;

use std::collections::HashMap;
use std::error::Error;
use std::path::Path;

use asciidoc_parser::model::{Block, CellContent, Content, Inline, RefVariant};
use asciidoc_parser::syntax::SyntaxKind::*;
use asciidoc_parser::{Attributes, SyntaxNode, parse_document};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use serde_json::{Value, json};

use text::{LineIndex, path_to_uri, uri_to_path};

fn main() -> Result<(), Box<dyn Error + Sync + Send>> {
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("asciidoc-lsp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let (connection, io) = Connection::stdio();
    let (id, params) = connection.initialize_start()?;
    // UTF-8 positions if the client takes them, else the protocol's UTF-16
    let utf8 = params["capabilities"]["general"]["positionEncodings"]
        .as_array()
        .is_some_and(|encodings| encodings.iter().any(|e| e == "utf-8"));
    let capabilities = json!({
        "positionEncoding": if utf8 { "utf-8" } else { "utf-16" },
        "textDocumentSync": { "openClose": true, "change": 1, "save": { "includeText": false } },
        "documentFormattingProvider": true,
        "codeActionProvider": { "codeActionKinds": ["quickfix", "source.fixAll"] },
        "documentSymbolProvider": true,
        "definitionProvider": true,
    });
    connection.initialize_finish(
        id,
        json!({
            "capabilities": capabilities,
            "serverInfo": { "name": "asciidoc-lsp", "version": env!("CARGO_PKG_VERSION") },
        }),
    )?;
    let mut server = Server {
        documents: HashMap::new(),
        utf8,
    };
    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    break;
                }
                let response = server.request(request);
                connection.sender.send(response.into())?;
            }
            Message::Notification(notification) => {
                for out in server.notification(notification) {
                    connection.sender.send(out.into())?;
                }
            }
            Message::Response(_) => {}
        }
    }
    // the writer thread ends with the last sender
    drop(connection);
    io.join()?;
    Ok(())
}

struct Server {
    /// The text of each open document, by URI.
    documents: HashMap<String, String>,
    utf8: bool,
}

/// The settings for a document: those of its file's configuration, or the defaults (a
/// document without a file, a configuration that can't be read).
fn settings(path: Option<&Path>) -> (asciidoc_lint::Settings, asciidoc_format::Options) {
    path.and_then(|p| asciidoc_lint::settings_for(p).ok())
        .unwrap_or_default()
}

impl Server {
    fn notification(&mut self, notification: Notification) -> Vec<Notification> {
        let params = &notification.params;
        let uri = params["textDocument"]["uri"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        match notification.method.as_str() {
            "textDocument/didOpen" => {
                let text = params["textDocument"]["text"].as_str().unwrap_or_default();
                self.documents.insert(uri.clone(), text.to_owned());
                vec![self.diagnostics(&uri)]
            }
            "textDocument/didChange" => {
                // full synchronization: the last change is the whole text
                if let Some(text) = params["contentChanges"]
                    .as_array()
                    .and_then(|c| c.last())
                    .and_then(|c| c["text"].as_str())
                {
                    self.documents.insert(uri.clone(), text.to_owned());
                }
                vec![self.diagnostics(&uri)]
            }
            // the configuration or an included file may have changed
            "textDocument/didSave" => vec![self.diagnostics(&uri)],
            "textDocument/didClose" => {
                self.documents.remove(&uri);
                vec![Notification::new(
                    "textDocument/publishDiagnostics".to_owned(),
                    json!({ "uri": uri, "diagnostics": [] }),
                )]
            }
            _ => Vec::new(),
        }
    }

    fn request(&mut self, request: Request) -> Response {
        let uri = request.params["textDocument"]["uri"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let Some(text) = self.documents.get(&uri).cloned() else {
            return match request.method.as_str() {
                "textDocument/formatting"
                | "asciidoc/render"
                | "textDocument/codeAction"
                | "textDocument/documentSymbol"
                | "textDocument/definition" => Response::new_ok(request.id, Value::Null),
                _ => Response::new_err(
                    request.id,
                    ErrorCode::MethodNotFound as i32,
                    format!("unsupported request {}", request.method),
                ),
            };
        };
        let path = uri_to_path(&uri);
        let index = LineIndex::new(&text, self.utf8);
        let result = match request.method.as_str() {
            "textDocument/formatting" => {
                let (_, options) = settings(path.as_deref());
                match asciidoc_format::format(&text, &options) {
                    Ok(formatted) if formatted.text != text => {
                        json!([{ "range": index.whole(), "newText": formatted.text }])
                    }
                    Ok(_) => json!([]),
                    Err(e) => {
                        return Response::new_err(
                            request.id,
                            ErrorCode::RequestFailed as i32,
                            e.to_string(),
                        );
                    }
                }
            }
            "textDocument/codeAction" => {
                code_actions(&uri, &text, path.as_deref(), &index, &request.params)
            }
            "textDocument/documentSymbol" => symbols(&text, &index),
            "asciidoc/render" => json!({ "html": render(&text, path.as_deref()) }),
            "textDocument/definition" => {
                let offset = index.offset(&request.params["position"]);
                definition(&text, path.as_deref(), offset, &index)
            }
            _ => {
                return Response::new_err(
                    request.id,
                    ErrorCode::MethodNotFound as i32,
                    format!("unsupported request {}", request.method),
                );
            }
        };
        Response::new_ok(request.id, result)
    }

    /// The diagnostics of an open document.
    fn diagnostics(&self, uri: &str) -> Notification {
        let text = self.documents.get(uri).map_or("", String::as_str);
        let path = uri_to_path(uri);
        let (settings, _) = settings(path.as_deref());
        let index = LineIndex::new(text, self.utf8);
        let diagnostics: Vec<Value> = asciidoc_lint::lint(text, path.as_deref(), &settings)
            .iter()
            .map(|d| {
                // what Asciidoctor reports as errors, then its warnings, then style
                let severity = match d.rule.code {
                    "AD106" | "AD107" | "AD111" => 1,
                    code if code.starts_with("AD1") => 2,
                    _ => 3,
                };
                json!({
                    "range": index.range(d.start, d.end),
                    "severity": severity,
                    "code": d.rule.code,
                    "source": "asciidoc-lint",
                    "message": format!("{} ({})", d.message, d.rule.name),
                    "data": { "fixable": d.rule.fixable },
                })
            })
            .collect();
        Notification::new(
            "textDocument/publishDiagnostics".to_owned(),
            json!({ "uri": uri, "diagnostics": diagnostics }),
        )
    }
}

/// Whether a line comment may be inserted before the line at `offset`: not in verbatim
/// content or a table, where it would be content.
fn comment_allowed(root: &SyntaxNode, offset: usize) -> bool {
    let Ok(at) = u32::try_from(offset) else {
        return false;
    };
    let Some(token) = root.token_at_offset(at.into()).right_biased() else {
        return true;
    };
    !token
        .parent_ancestors()
        .any(|n| matches!(n.kind(), VERBATIM_CONTENT | TABLE_CELL | HEADER))
}

fn code_actions(
    uri: &str,
    text: &str,
    path: Option<&Path>,
    index: &LineIndex,
    params: &Value,
) -> Value {
    let root = parse_document(text, Attributes::with_defaults()).syntax();
    let (_, options) = settings(path);
    let formatted = asciidoc_format::format(text, &options)
        .ok()
        .filter(|f| f.text != text);
    let format_edit = |formatted: &str| json!({ "changes": { uri: [{ "range": index.whole(), "newText": formatted }] } });
    let mut actions = Vec::new();
    let only: Vec<&str> = params["context"]["only"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if let Some(formatted) = &formatted
        && (only.is_empty() || only.iter().any(|k| k.starts_with("source")))
    {
        actions.push(json!({
            "title": "Format the document (asciidoc-format)",
            "kind": "source.fixAll",
            "edit": format_edit(&formatted.text),
        }));
    }
    // the front matter stays first: a comment for the whole file goes after it
    let (body, _) = asciidoc_parser::include::skip_front_matter(text);
    let file_top = text.len() - body.len();
    for diagnostic in params["context"]["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if diagnostic["source"] != "asciidoc-lint" {
            continue;
        }
        let Some(code) = diagnostic["code"].as_str() else {
            continue;
        };
        let Some(rule) = asciidoc_lint::find_rule(code) else {
            continue;
        };
        if rule.fixable
            && let Some(formatted) = &formatted
        {
            actions.push(json!({
                "title": format!("Fix with asciidoc-format ({code} {})", rule.name),
                "kind": "quickfix",
                "diagnostics": [diagnostic],
                "isPreferred": true,
                "edit": format_edit(&formatted.text),
            }));
        }
        let start = index.offset(&diagnostic["range"]["start"]);
        let line_start = index.line_start(start);
        if comment_allowed(&root, line_start) {
            let position = index.position(line_start);
            actions.push(json!({
                "title": format!("Disable {code} ({}) for this line", rule.name),
                "kind": "quickfix",
                "diagnostics": [diagnostic],
                "edit": { "changes": { uri: [{
                    "range": { "start": position, "end": position },
                    "newText": format!("// asciidoc-lint-disable-next-line {code}\n"),
                }] } },
            }));
        }
        let top = index.position(file_top);
        actions.push(json!({
            "title": format!("Disable {code} ({}) for this file", rule.name),
            "kind": "quickfix",
            "diagnostics": [diagnostic],
            "edit": { "changes": { uri: [{
                "range": { "start": top, "end": top },
                "newText": format!("// asciidoc-lint-disable-file {code}\n"),
            }] } },
        }));
    }
    Value::Array(actions)
}

/// The text of a title node (its inlines), as written.
fn title_text(title: &SyntaxNode) -> String {
    title
        .children()
        .find(|c| c.kind() == INLINES)
        .map_or_else(|| title.text().to_string(), |t| t.text().to_string())
        .trim()
        .to_owned()
}

fn node_range(node: &SyntaxNode) -> (usize, usize) {
    let range = node.text_range();
    (range.start().into(), range.end().into())
}

/// The outline: the document title, then the sections and their subsections.
fn symbols(text: &str, index: &LineIndex) -> Value {
    fn sections(node: &SyntaxNode, index: &LineIndex) -> Vec<Value> {
        node.children()
            .filter(|c| c.kind() == SECTION)
            .filter_map(|section| {
                let title = section.children().find(|c| c.kind() == SECTION_TITLE)?;
                let (s, _) = node_range(&section);
                let (ts, te) = node_range(&title);
                // a section's range ends with its last line, not after it
                let e = s + section.text().to_string().trim_end().len().max(1);
                Some(json!({
                    "name": title_text(&title),
                    "kind": 15,
                    "range": index.range(s, e.max(te)),
                    "selectionRange": index.range(ts, te),
                    "children": sections(&section, index),
                }))
            })
            .collect()
    }
    let root = parse_document(text, Attributes::with_defaults()).syntax();
    let mut out = Vec::new();
    if let Some(title) = root.descendants().find(|n| n.kind() == DOCUMENT_TITLE) {
        let (s, e) = node_range(&title);
        out.push(json!({
            "name": title_text(&title),
            "kind": 1,
            "range": index.range(s, e),
            "selectionRange": index.range(s, e),
        }));
    }
    out.extend(sections(&root, index));
    Value::Array(out)
}

/// A cross reference: where it is, the document it names and the fragment.
struct Xref {
    location: (usize, usize),
    path: Option<String>,
    fragment: Option<String>,
}

/// What a document defines and refers to: the location of each id (and of each title and
/// reference text, which natural cross references name), and its cross references.
#[derive(Default)]
struct Catalog {
    ids: HashMap<String, (usize, usize)>,
    titles: HashMap<String, (usize, usize)>,
    /// The cross references: where each is, the document it names and the fragment.
    xrefs: Vec<Xref>,
}

impl Catalog {
    fn of(text: &str, path: Option<&Path>) -> Catalog {
        let parse = parse_document(text, attributes(path));
        // with the ids Asciidoctor generates for sections
        let doc = asciidoctor::html5::prepare(&parse);
        let mut catalog = Catalog::default();
        catalog.blocks(&doc.blocks);
        catalog
    }

    fn blocks(&mut self, blocks: &[Block]) {
        for block in blocks {
            if let Some(location) = block.location {
                if let Some(id) = &block.id {
                    self.ids.entry(id.clone()).or_insert(location);
                }
                if let Some(title) = &block.title {
                    let title = asciidoc_parser::model::plain_text(title);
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
                | Inline::IndexTerm { inlines }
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

/// The attributes a document at `path` is parsed with (`docdir`, `docname`...).
fn attributes(path: Option<&Path>) -> Attributes {
    let mut attributes = Attributes::with_defaults();
    if let Some(path) = path {
        let dir = path.parent().map(|d| d.to_string_lossy().into_owned());
        let name = path.file_stem().map(|n| n.to_string_lossy().into_owned());
        attributes.apply_api([("docdir", dir.as_deref()), ("docname", name.as_deref())]);
    }
    attributes
}

/// The location of a range of another file.
fn file_location(path: &Path, range: Option<(usize, usize)>, utf8: bool) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let index = LineIndex::new(&text, utf8);
    let (s, e) = range.unwrap_or((0, 0));
    json!({ "uri": path_to_uri(path), "range": index.range(s, e) })
}

fn definition(text: &str, path: Option<&Path>, offset: usize, index: &LineIndex) -> Value {
    let dir = path.and_then(Path::parent).map(Path::to_path_buf);
    // an include directive: the file it names
    let line_start = index.line_start(offset);
    let line = text[line_start..].lines().next().unwrap_or("");
    if let Some(rest) = line.strip_prefix("include::")
        && let Some((target, _)) = rest.split_once('[')
        && !target.contains('{')
        && let Some(dir) = &dir
    {
        let file = dir.join(target);
        if file.is_file() {
            return json!({ "uri": path_to_uri(&file), "range": index_zero() });
        }
        return Value::Null;
    }
    let catalog = Catalog::of(text, path);
    let Some(Xref {
        path: xref_path,
        fragment,
        ..
    }) = catalog
        .xrefs
        .iter()
        .find(|x| (x.location.0..=x.location.1).contains(&offset))
    else {
        return Value::Null;
    };
    match xref_path {
        None => {
            let Some((s, e)) = fragment.as_deref().and_then(|f| catalog.find(f)) else {
                return Value::Null;
            };
            let uri = path.map_or_else(String::new, path_to_uri);
            json!({ "uri": uri, "range": index.range(s, e) })
        }
        Some(other) => {
            // another document, by its path without its extension
            let Some(dir) = &dir else {
                return Value::Null;
            };
            let file = ["adoc", "asciidoc", "asc", "ad"]
                .iter()
                .map(|ext| dir.join(format!("{other}.{ext}")))
                .chain(std::iter::once(dir.join(other)))
                .find(|f| f.is_file());
            let Some(file) = file else {
                return Value::Null;
            };
            let range = fragment.as_deref().and_then(|f| {
                let other_text = std::fs::read_to_string(&file).ok()?;
                Catalog::of(&other_text, Some(&file)).find(f)
            });
            file_location(&file, range, index.utf8())
        }
    }
}

fn index_zero() -> Value {
    json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } })
}

/// The document as `asciidoctor-rs` converts it: a whole HTML document (the default
/// stylesheet in it), includes and images relative to the document's directory.
fn render(text: &str, path: Option<&Path>) -> String {
    let options = asciidoctor::Options {
        standalone: true,
        attributes: Vec::new(),
        base_dir: path
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok()),
        path: path.map(|p| p.display().to_string()),
        safe: asciidoctor::SafeMode::Safe,
    };
    let parse = asciidoctor::parse(text, &options);
    asciidoctor::html5::convert(&parse, true)
}

