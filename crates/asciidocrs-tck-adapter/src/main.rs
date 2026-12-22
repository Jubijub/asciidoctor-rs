//! AsciiDoc TCK adapter for asciidocrs-parser.
//!
//! Reads a TCK request as JSON on stdin (`asciidoc-tck/harness/schema/input.json`) and prints
//! the ASG on stdout, or for a `preprocessor` request the output lines with their provenance
//! (`asciidoc-tck/harness/schema/preprocessor-output.json`).

use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use asciidocrs_parser::preprocessor::preprocess_expanded;
use asciidocrs_parser::{
    Attributes, FsLoader, Includes, Severity, asg, include, parse_document_with_includes,
    parse_inline,
};
use serde_json::{Value, json};

fn main() -> ExitCode {
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        eprintln!("asciidocrs-tck-adapter: cannot read stdin: {e}");
        return ExitCode::FAILURE;
    }
    let request: Value = match serde_json::from_str(&input) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("asciidocrs-tck-adapter: invalid request: {e}");
            return ExitCode::FAILURE;
        }
    };
    let files = match additional_files(&request) {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("asciidocrs-tck-adapter: cannot write the supplemental files: {e}");
            return ExitCode::FAILURE;
        }
    };
    let output = respond(&request, files.as_deref());
    if let Some(dir) = &files {
        let _ = std::fs::remove_dir_all(dir);
    }
    let mut stdout = io::stdout().lock();
    if serde_json::to_writer(&mut stdout, &output).is_err() || stdout.flush().is_err() {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Writes the supplemental files of the test (`additionalFiles`) to a directory of their own,
/// which stands for the virtual root of the test; `None` when it has none.
fn additional_files(request: &Value) -> io::Result<Option<PathBuf>> {
    let Some(files) = request["additionalFiles"]
        .as_array()
        .filter(|f| !f.is_empty())
    else {
        return Ok(None);
    };
    let root = std::env::temp_dir().join(format!("asciidocrs-tck-{}", std::process::id()));
    for file in files {
        let path = Path::new(file["path"].as_str().unwrap_or(""));
        if !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(io::Error::other("a path outside of the root of the test"));
        }
        let path = root.join(path);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, file["contents"].as_str().unwrap_or(""))?;
    }
    Ok(Some(root))
}

fn respond(request: &Value, files: Option<&Path>) -> Value {
    let contents = request["contents"].as_str().unwrap_or("");
    let path = request["path"].as_str().unwrap_or("");
    let attributes = attributes(&request["options"]["attributes"]);
    // Includes resolve against the supplemental files of the test, or without any against the
    // current directory, as the reference adapters do.
    let loader = FsLoader {
        base_dir: files
            .map(Path::to_owned)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default(),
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
            asg::inlines(&parse)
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
