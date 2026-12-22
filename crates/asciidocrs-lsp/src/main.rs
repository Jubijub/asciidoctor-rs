//! `asciidocrs-lsp`: a language server for AsciiDoc, over the standard input and output.
//!
//! * Diagnostics: `asciidocrs-lint` on each document as it is opened, changed and saved, with
//!   the configuration of the nearest `asciidoc.toml` (the rules about meaning read the
//!   includes from the document's directory).
//! * Formatting: `asciidocrs-format` (`textDocument/formatting`), checked as on the command
//!   line; and `source.fixAll`.
//! * Code actions on a diagnostic: format the document (for a rule the formatter fixes),
//!   turn the rule off for the next line or for the file (an `asciidocrs-lint-disable` comment).
//! * The outline (`textDocument/documentSymbol`): the document title and the sections; and
//!   those of every document of the workspace (`workspace/symbol`).
//! * Go to definition: from a cross reference to the element with its id (in the document,
//!   or in the document it names), from an `include::` line or an image to the file.
//! * Hover: the value of an attribute reference.
//! * Completion (`completion.rs`): attribute entries and references, ids, documents and files,
//!   Antora's resource ids, citation keys.
//! * Document links: the files of `include::` and images, the documents cross references
//!   name (`xref:other.adoc#id[]`).
//! * Folding: sections, delimited blocks, runs of comment lines.
//! * `asciidoc/render` (an extension of the protocol, for previews): the document as
//!   `asciidoctor-rs` converts it, a whole HTML document, each block marked with its source
//!   line (`data-line`), diagrams as images (`diagrams.rs`).
//! * `asciidoc/export` (another extension): the document converted to HTML, PDF, DocBook 5 or
//!   a man page, next to its file or where the request tells.
//! * `asciidoc/images` (another): where the images of a document are, at a position, for an
//!   editor to put one there.
//!
//! The documents are read with the attributes of the `.asciidoctorconfig` files, those of the
//! client's settings (`initializationOptions`, `workspace/didChangeConfiguration`), and, when
//! these turn Antora on, those of their component (`workspace.rs`, `antora.rs`). A request to
//! render or export may give more (`attributes`), and a base directory (`baseDir`).

mod antora;
mod completion;
mod constructs;
mod convert;
mod diagrams;
mod links;
mod outline;
mod text;
mod workspace;

use std::collections::HashMap;
use std::error::Error;
use std::path::{Path, PathBuf};

use asciidocrs_parser::syntax::SyntaxKind::*;
use asciidocrs_parser::{Attributes, SyntaxNode, parse_document};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use serde_json::{Value, json};

use text::{LineIndex, uri_to_path};
use workspace::{Workspace, json_attributes};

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
    asciidocrs_parser::with_large_stack(run_cli)
}

fn run_cli() -> Result<(), Box<dyn Error + Sync + Send>> {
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
        "hoverProvider": true,
        "workspaceSymbolProvider": true,
        "completionProvider": { "triggerCharacters": [
                "{", "<", ":", "/", "$", "[", "-", ".", "=", "*", "_", "+", "`", "|",
            ] },
        "documentLinkProvider": { "resolveProvider": false },
        "foldingRangeProvider": true,
        "workspace": {
            "workspaceFolders": { "supported": true, "changeNotifications": true },
        },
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
        workspace: Workspace::new(&params),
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
    workspace: Workspace,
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
            "workspace/didChangeConfiguration" => {
                self.workspace.configure(&params["settings"]);
                self.all_diagnostics()
            }
            "workspace/didChangeWorkspaceFolders" => {
                self.workspace.change_folders(&params["event"]);
                self.all_diagnostics()
            }
            // `asciidoc.toml`, `.asciidoctorconfig`, Antora's files
            "workspace/didChangeWatchedFiles" => {
                self.workspace.changed();
                self.all_diagnostics()
            }
            _ => Vec::new(),
        }
    }

    fn all_diagnostics(&self) -> Vec<Notification> {
        self.documents
            .keys()
            .map(|uri| self.diagnostics(uri))
            .collect()
    }

    fn request(&mut self, request: Request) -> Response {
        let uri = request.params["textDocument"]["uri"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if request.method == "workspace/symbol" {
            let query = request.params["query"].as_str().unwrap_or_default();
            let symbols =
                outline::workspace_symbols(&self.workspace, &self.documents, query, self.utf8);
            return Response::new_ok(request.id, symbols);
        }
        let Some(text) = self.documents.get(&uri).cloned() else {
            return match request.method.as_str() {
                "textDocument/formatting"
                | "asciidoc/render"
                | "asciidoc/export"
                | "asciidoc/images"
                | "asciidoc/context"
                | "asciidoc/resolve"
                | "textDocument/completion"
                | "textDocument/documentLink"
                | "textDocument/foldingRange"
                | "textDocument/codeAction"
                | "textDocument/documentSymbol"
                | "textDocument/hover"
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
        let mut context = self.workspace.context(
            path.as_deref(),
            &json_attributes(&request.params["attributes"]),
        );
        context.base_dir = request.params["baseDir"].as_str().map(PathBuf::from);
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
            "textDocument/documentSymbol" => outline::symbols(&text, &index),
            "asciidoc/render" => convert::render(&text, &context, &request.params),
            "asciidoc/context" => convert::context(&context),
            "asciidoc/resolve" => convert::resolve(&context, &request.params),
            "asciidoc/images" => {
                let offset = index.offset(&request.params["position"]);
                convert::images(&text, &context, offset)
            }
            "asciidoc/export" => match convert::export(&text, &context, &request.params) {
                Ok(out) => json!({ "path": out.display().to_string() }),
                Err(e) => {
                    return Response::new_err(request.id, ErrorCode::RequestFailed as i32, e);
                }
            },
            "textDocument/completion" => {
                let offset = index.offset(&request.params["position"]);
                completion::complete(
                    &text,
                    &context,
                    &self.workspace,
                    &self.documents,
                    offset,
                    &index,
                )
            }
            "textDocument/documentLink" => links::document_links(&text, &context, &index),
            "textDocument/foldingRange" => outline::folding(&text, &index),
            "textDocument/definition" => {
                let offset = index.offset(&request.params["position"]);
                links::definition(&text, &context, offset, &index)
            }
            "textDocument/hover" => {
                let offset = index.offset(&request.params["position"]);
                links::hover(&text, &context, offset, &index)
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
        if !self.workspace.diagnostics {
            return Notification::new(
                "textDocument/publishDiagnostics".to_owned(),
                json!({ "uri": uri, "diagnostics": [] }),
            );
        }
        let context = self.workspace.context(path.as_deref(), &[]);
        let resolve = |target: &str| context.include(target);
        let lint_context = asciidocrs_lint::Context {
            attributes: context.attributes.clone(),
            resolve: Some(&resolve),
        };
        let diagnostics: Vec<Value> =
            asciidocrs_lint::lint_with(text, path.as_deref(), &settings, &lint_context)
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
