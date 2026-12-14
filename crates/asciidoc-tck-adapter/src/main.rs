//! AsciiDoc TCK adapter for asciidoc-parser.
//!
//! Reads a TCK request as JSON on stdin (`asciidoc-tck/harness/schema/input.json`) and prints
//! the ASG on stdout, or for a `preprocessor` request the output lines with their provenance
//! (`asciidoc-tck/harness/schema/preprocessor-output.json`).

use std::io::{self, Read, Write};
use std::process::ExitCode;

use asciidoc_parser::preprocessor::preprocess_expanded;
use asciidoc_parser::{
    Attributes, FsLoader, Includes, Severity, asg, include, parse_document_with_includes,
    parse_inline,
};
use serde_json::{Value, json};

fn main() -> ExitCode {
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        eprintln!("asciidoc-tck-adapter: cannot read stdin: {e}");
        return ExitCode::FAILURE;
    }
    let request: Value = match serde_json::from_str(&input) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("asciidoc-tck-adapter: invalid request: {e}");
            return ExitCode::FAILURE;
        }
    };
    let output = respond(&request);
    let mut stdout = io::stdout().lock();
    if serde_json::to_writer(&mut stdout, &output).is_err() || stdout.flush().is_err() {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn respond(request: &Value) -> Value {
    let contents = request["contents"].as_str().unwrap_or("");
    let path = request["path"].as_str().unwrap_or("");
    let attributes = attributes(&request["options"]["attributes"]);
    // Includes resolve against the current directory, as the reference adapters do (the
    // virtual root of the test is the directory the processor runs in).
    let loader = FsLoader {
        base_dir: std::env::current_dir().unwrap_or_default(),
        jail: true,
    };
    let includes = |path: &str| Includes {
        loader: &loader,
        dir: ".".to_owned(),
        path: path.to_owned(),
    };
    match request["type"].as_str() {
        Some("inline") => {
            let parse = parse_inline(contents);
            asg::inlines(&parse.syntax(), contents)
        }
        Some("preprocessor") => {
            let (text, map, mut diagnostics) =
                include::expand(contents, &attributes, &includes(path));
            let out = preprocess_expanded(&text, attributes, &map);
            diagnostics.extend(out.diagnostics);
            let lines: Vec<Value> = out
                .lines
                .iter()
                .map(|l| {
                    let path = map.path_at(l.offset).unwrap_or(path);
                    json!({ "text": l.text, "path": path, "line": l.lineno })
                })
                .collect();
            let diagnostics: Vec<Value> = diagnostics
                .iter()
                .map(|d| {
                    let severity = match d.severity {
                        Severity::Info => "info",
                        Severity::Warning => "warning",
                        Severity::Error => "error",
                    };
                    let path = d.path.as_deref().unwrap_or(path);
                    json!({ "severity": severity, "path": path, "line": d.line, "message": d.message })
                })
                .collect();
            json!({ "lines": lines, "diagnostics": diagnostics })
        }
        _ => {
            // Asciidoctor names a document read from a string `<stdin>`.
            let parse = parse_document_with_includes(contents, attributes, &includes("<stdin>"));
            asg::document(&parse)
        }
    }
}

/// The document attributes of the request: a string sets, `true` sets to empty,
/// `false` and `null` unset.
fn attributes(options: &Value) -> Attributes {
    let mut attrs = Attributes::with_defaults();
    if let Some(map) = options.as_object() {
        let entries: Vec<(&str, Option<&str>)> = map
            .iter()
            .map(|(name, value)| {
                let value = match value {
                    Value::String(s) => Some(s.as_str()),
                    Value::Bool(true) => Some(""),
                    _ => None,
                };
                (name.as_str(), value)
            })
            .collect();
        attrs.apply_api(entries);
    }
    attrs
}
