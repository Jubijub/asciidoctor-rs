//! `asciidocrs-lsp`: a language server for AsciiDoc, over the standard input and output.
//!
//! * Diagnostics: `asciidocrs-lint` on each document as it is opened, changed and saved, with
//!   the configuration of the nearest `asciidoc.toml` (the rules about meaning read the
//!   includes from the document's directory).
//! * Formatting: `asciidocrs-format` (`textDocument/formatting`), checked as on the command
//!   line; and `source.fixAll`.
//! * Code actions on a diagnostic: format the document (for a rule the formatter fixes),
//!   turn the rule off for the next line or for the file (an `asciidocrs-lint-disable` comment).
//! * The outline (`textDocument/documentSymbol`): the document title and the sections.
//! * Go to definition: from a cross reference to the element with its id (in the document,
//!   or in the document it names), from an `include::` line to the file.
//! * Completion: attribute names after `{`, ids (with their titles) after `<<` and `xref:`,
//!   files after `include::`, `image::` and `image:`.
//! * Document links: the files of `include::` and images, the documents cross references
//!   name (`xref:other.adoc#id[]`).
//! * Folding: sections, delimited blocks, runs of comment lines.
//! * `asciidoc/render` (an extension of the protocol, for previews): the document as
//!   `asciidoctor-rs` converts it, a whole HTML document, its includes read from its
//!   directory in the `safe` mode, each block marked with its source line (`data-line`).
//! * `asciidoc/export` (another extension): the document converted to HTML or PDF next to
//!   its file (`<name>.html`, `<name>.pdf`), in the `unsafe` mode as the command lines.

mod text;

use std::collections::HashMap;
use std::error::Error;
use std::path::Path;

use asciidocrs_parser::model::{Block, CellContent, Content, Inline, RefVariant};
use asciidocrs_parser::syntax::SyntaxKind::*;
use asciidocrs_parser::{Attributes, SyntaxNode, parse_document};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use serde_json::{Value, json};

use text::{LineIndex, path_to_uri, uri_to_path};

/// A language server for AsciiDoc, over the standard input and output: an editor starts it.
#[derive(clap::Parser)]
#[command(name = "asciidocrs-lsp", version, max_term_width = 100)]
struct Cli {
    /// Talk over the standard input and output (the only way; accepted as editors pass it)
    #[arg(long)]
    stdio: bool,
    /// Print the completion script of a shell
    #[arg(long, value_name = "SHELL")]
    completions: Option<clap_complete::Shell>,
}

fn main() -> Result<(), Box<dyn Error + Sync + Send>> {
    use clap::{CommandFactory, Parser};
    let cli = Cli::parse();
    if let Some(shell) = cli.completions {
        clap_complete::generate(
            shell,
            &mut Cli::command(),
            "asciidocrs-lsp",
            &mut std::io::stdout(),
        );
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
        "completionProvider": { "triggerCharacters": ["{", "<", ":", "/"] },
        "documentLinkProvider": { "resolveProvider": false },
        "foldingRangeProvider": true,
    });
    connection.initialize_finish(
        id,
        json!({
            "capabilities": capabilities,
            "serverInfo": { "name": "asciidocrs-lsp", "version": env!("CARGO_PKG_VERSION") },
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
fn settings(path: Option<&Path>) -> (asciidocrs_lint::Settings, asciidocrs_format::Options) {
    path.and_then(|p| asciidocrs_lint::settings_for(p).ok())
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
                | "asciidoc/export"
                | "textDocument/completion"
                | "textDocument/documentLink"
                | "textDocument/foldingRange"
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
                match asciidocrs_format::format(&text, &options) {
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
            "asciidoc/export" => {
                let format = request.params["format"].as_str().unwrap_or("html");
                match export(&text, path.as_deref(), format) {
                    Ok(out) => json!({ "path": out.display().to_string() }),
                    Err(e) => {
                        return Response::new_err(request.id, ErrorCode::RequestFailed as i32, e);
                    }
                }
            }
            "textDocument/completion" => {
                let offset = index.offset(&request.params["position"]);
                completion(&text, path.as_deref(), offset)
            }
            "textDocument/documentLink" => document_links(&text, path.as_deref(), &index),
            "textDocument/foldingRange" => folding(&text, &index),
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
        let diagnostics: Vec<Value> = asciidocrs_lint::lint(text, path.as_deref(), &settings)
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
                    "source": "asciidocrs-lint",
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
    let formatted = asciidocrs_format::format(text, &options)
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
            "title": "Format the document (asciidocrs-format)",
            "kind": "source.fixAll",
            "edit": format_edit(&formatted.text),
        }));
    }
    // the front matter stays first: a comment for the whole file goes after it
    let (body, _) = asciidocrs_parser::include::skip_front_matter(text);
    let file_top = text.len() - body.len();
    for diagnostic in params["context"]["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if diagnostic["source"] != "asciidocrs-lint" {
            continue;
        }
        let Some(code) = diagnostic["code"].as_str() else {
            continue;
        };
        let Some(rule) = asciidocrs_lint::find_rule(code) else {
            continue;
        };
        if rule.fixable
            && let Some(formatted) = &formatted
        {
            actions.push(json!({
                "title": format!("Fix with asciidocrs-format ({code} {})", rule.name),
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
                    "newText": format!("// asciidocrs-lint-disable-next-line {code}\n"),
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
                "newText": format!("// asciidocrs-lint-disable-file {code}\n"),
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
        let doc = asciidocrs_html::html5::prepare(&parse);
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
    let options = asciidocrs_html::Options {
        standalone: true,
        attributes: Vec::new(),
        base_dir: path
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok()),
        path: path.map(|p| p.display().to_string()),
        safe: asciidocrs_html::SafeMode::Safe,
    };
    let parse = asciidocrs_html::parse(text, &options);
    asciidocrs_html::html5::convert_for_preview(&parse, true)
}

/// Converts the document to HTML or PDF next to its file; the path written.
fn export(text: &str, path: Option<&Path>, format: &str) -> Result<std::path::PathBuf, String> {
    let path = path.ok_or("save the document to a file first")?;
    let parse_options = asciidocrs_html::Options {
        standalone: true,
        attributes: Vec::new(),
        base_dir: path.parent().map(Path::to_path_buf),
        path: Some(path.display().to_string()),
        safe: asciidocrs_html::SafeMode::Unsafe,
    };
    match format {
        "html" => {
            let out = path.with_extension("html");
            let html = asciidocrs_html::convert(text, &parse_options);
            std::fs::write(&out, html).map_err(|e| e.to_string())?;
            let parse = asciidocrs_html::parse(text, &parse_options);
            let dir = out.parent().unwrap_or(Path::new("."));
            asciidocrs_html::copy_stylesheet(&parse, &parse_options, dir)
                .map_err(|e| e.to_string())?;
            Ok(out)
        }
        "pdf" => {
            let out = path.with_extension("pdf");
            let options = asciidocrs_pdf::convert::Options {
                parse: parse_options,
                ..Default::default()
            };
            let bytes = asciidocrs_pdf::convert::convert(text, &options)?;
            std::fs::write(&out, bytes).map_err(|e| e.to_string())?;
            Ok(out)
        }
        other => Err(format!("unknown export format {other}")),
    }
}

/// What can complete the text before `offset`: attribute names after `{`, ids after `<<`
/// or `xref:`, files after `include::`, `image::` or `image:`.
fn completion(text: &str, path: Option<&Path>, offset: usize) -> Value {
    let line_start = text[..offset].rfind('\n').map_or(0, |k| k + 1);
    let before = &text[line_start..offset];
    let item = |label: String, kind: u32, detail: Option<String>| json!({ "label": label, "kind": kind, "detail": detail });
    // `{name`: the attributes set in the document, and those Asciidoctor knows
    if let Some(k) = before.rfind('{')
        && !before[k..].contains('}')
        && before[k + 1..]
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        let parse = parse_document(text, attributes(path));
        let mut names: Vec<String> = parse
            .syntax()
            .descendants()
            .filter(|n| n.kind() == ATTRIBUTE_ENTRY)
            .filter_map(|e| {
                e.children_with_tokens()
                    .filter_map(asciidocrs_parser::syntax::SyntaxElement::into_token)
                    .find(|t| t.kind() == ATTRIBUTE_NAME)
                    .map(|t| t.text().to_owned())
            })
            .collect();
        names.sort();
        names.dedup();
        let mut items: Vec<Value> = names
            .into_iter()
            .map(|n| item(n, 6, Some("set in this document".to_owned())))
            .collect();
        for name in [
            "nbsp",
            "empty",
            "sp",
            "zwsp",
            "deg",
            "plus",
            "amp",
            "lt",
            "gt",
            "startsb",
            "endsb",
            "vbar",
            "caret",
            "asterisk",
            "tilde",
            "backslash",
            "backtick",
            "two-colons",
            "two-semicolons",
            "quot",
            "apos",
            "lsquo",
            "rsquo",
            "ldquo",
            "rdquo",
            "wj",
            "docname",
            "docdir",
            "docdate",
            "doctime",
            "localdate",
            "localtime",
            "doctitle",
            "author",
            "email",
            "revnumber",
            "revdate",
        ] {
            items.push(item(name.to_owned(), 21, Some("built in".to_owned())));
        }
        return Value::Array(items);
    }
    // `<<id` or `xref:id`: the ids of the document, with their titles
    let xref = before
        .rfind("<<")
        .filter(|&k| !before[k..].contains(">>") && !before[k..].contains(','))
        .map(|k| k + 2)
        .or_else(|| {
            before
                .rfind("xref:")
                .filter(|&k| !before[k..].contains('['))
                .map(|k| k + 5)
        });
    if xref.is_some() {
        let parse = parse_document(text, attributes(path));
        let doc = asciidocrs_html::html5::prepare(&parse);
        let mut items = Vec::new();
        collect_ids(&doc.blocks, &mut items);
        return Value::Array(
            items
                .into_iter()
                .map(|(id, title)| item(id, 18, title))
                .collect(),
        );
    }
    // a file after `include::`, `image::` or `image:`: those of the directory written so far
    let target = ["include::", "image::", "image:"]
        .iter()
        .filter_map(|m| before.rfind(m).map(|k| (k + m.len(), *m)))
        .max_by_key(|(k, _)| *k)
        .filter(|(k, _)| !before[*k..].contains('['));
    if let (Some((k, macro_name)), Some(dir)) = (target, path.and_then(Path::parent)) {
        let written = &before[k..];
        let (sub, _) = written.rsplit_once('/').unwrap_or(("", written));
        let mut base = dir.to_path_buf();
        // an image is looked for in `imagesdir`
        if macro_name.starts_with("image") {
            let parse = parse_document(text, attributes(Some(dir.join("x.adoc").as_path())));
            if let Some(images) = parse.attributes.get("imagesdir", offset) {
                base = base.join(images);
            }
        }
        let folder = base.join(sub);
        let Ok(entries) = std::fs::read_dir(&folder) else {
            return json!([]);
        };
        let mut items = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let is_dir = entry.path().is_dir();
            items.push(item(
                if is_dir { format!("{name}/") } else { name },
                if is_dir { 19 } else { 17 },
                None,
            ));
        }
        return Value::Array(items);
    }
    json!([])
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

/// The links of a document: the files of `include::` lines and of images, the documents
/// cross references name.
fn document_links(text: &str, path: Option<&Path>, index: &LineIndex) -> Value {
    let Some(dir) = path.and_then(Path::parent) else {
        return json!([]);
    };
    let parse = parse_document(text, attributes(path));
    let mut links = Vec::new();
    let mut add = |start: usize, end: usize, file: std::path::PathBuf| {
        if file.is_file() {
            links.push(json!({ "range": index.range(start, end), "target": path_to_uri(&file) }));
        }
    };
    // include directives, as written on their line
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("include::")
            && let Some(close) = rest.find('[')
        {
            let target = &rest[..close];
            if !target.contains('{') {
                add(at + 9, at + 9 + close, dir.join(target));
            }
        }
        at += line.len();
    }
    for node in parse.syntax().descendants() {
        let target = node
            .children_with_tokens()
            .filter_map(asciidocrs_parser::syntax::SyntaxElement::into_token)
            .find(|t| t.kind() == MACRO_TARGET);
        let Some(target) = target else { continue };
        let range = target.text_range();
        let (start, end) = (usize::from(range.start()), usize::from(range.end()));
        let written = target.text();
        if written.contains("://") || written.contains('{') {
            continue;
        }
        match node.kind() {
            BLOCK_MACRO | INLINE_IMAGE if node.text().to_string().starts_with("image") => {
                let images = parse.attributes.get("imagesdir", start).unwrap_or("");
                add(start, end, dir.join(images).join(written));
            }
            XREF => {
                // `other.adoc#id` or `other#id`: the document
                let file = written.split('#').next().unwrap_or("");
                if !file.is_empty() {
                    let named = dir.join(file);
                    let file = if named.extension().is_some() {
                        named
                    } else {
                        named.with_extension("adoc")
                    };
                    add(start, end, file);
                }
            }
            _ => {}
        }
    }
    Value::Array(links)
}

/// The folding ranges: sections (from their title to their end), delimited blocks, runs of
/// comment lines.
fn folding(text: &str, index: &LineIndex) -> Value {
    let root = parse_document(text, Attributes::with_defaults()).syntax();
    let line = |offset: usize| index.position(offset)["line"].as_u64().unwrap_or(0);
    let mut ranges = Vec::new();
    for node in root.descendants() {
        if !matches!(node.kind(), SECTION | DELIMITED_BLOCK) {
            continue;
        }
        let (start, end) = node_range(&node);
        let body = text[start..end].trim_end();
        let (first, last) = (line(start), line(start + body.len()));
        if last > first {
            let kind = if node.kind() == DELIMITED_BLOCK
                && node.text().to_string().trim_start().starts_with("////")
            {
                "comment"
            } else {
                "region"
            };
            ranges.push(json!({ "startLine": first, "endLine": last, "kind": kind }));
        }
    }
    // runs of line comments
    let mut run: Option<(usize, usize)> = None;
    for (k, l) in text.lines().enumerate() {
        let comment = l.starts_with("//") && !l.starts_with("////");
        match (&mut run, comment) {
            (Some((_, end)), true) => *end = k,
            (None, true) => run = Some((k, k)),
            (Some((s, e)), false) => {
                if e > s {
                    ranges.push(json!({ "startLine": s, "endLine": e, "kind": "comment" }));
                }
                run = None;
            }
            (None, false) => {}
        }
    }
    Value::Array(ranges)
}
