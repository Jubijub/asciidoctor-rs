//! Drives the `asciidocrs-lsp` binary over its standard input and output, as an editor does.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl Client {
    fn start(encodings: &[&str]) -> Client {
        let mut child = Command::new(env!("CARGO_BIN_EXE_asciidocrs-lsp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the server starts");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut client = Client {
            child,
            stdin,
            stdout,
            next_id: 1,
        };
        let result = client.request(
            "initialize",
            json!({ "processId": null, "rootUri": null,
                    "capabilities": { "general": { "positionEncodings": encodings } } }),
        );
        assert!(result["capabilities"]["documentFormattingProvider"] == true);
        client.notify("initialized", json!({}));
        client
    }

    fn send(&mut self, message: Value) {
        let body = message.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn receive(&mut self) -> Value {
        let mut length = 0;
        loop {
            let mut line = String::new();
            self.stdout.read_line(&mut line).unwrap();
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(n) = line.strip_prefix("Content-Length: ") {
                length = n.parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        self.stdout.read_exact(&mut body).unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        v
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// The result of a request (notifications received meanwhile are dropped).
    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let message = self.receive();
            if message["id"] == id {
                return message["result"].clone();
            }
        }
    }

    /// The next diagnostics published.
    fn diagnostics(&mut self) -> Vec<Value> {
        loop {
            let message = self.receive();
            if message["method"] == "textDocument/publishDiagnostics" {
                return message["params"]["diagnostics"].as_array().unwrap().clone();
            }
        }
    }

    fn open(&mut self, uri: &str, text: &str) -> Vec<Value> {
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": uri, "languageId": "asciidoc", "version": 1, "text": text } }),
        );
        self.diagnostics()
    }

    fn stop(mut self) {
        self.request("shutdown", Value::Null);
        self.notify("exit", Value::Null);
        // the server ends once its input is closed, as an editor does
        drop(self.stdin);
        self.child.wait().unwrap();
    }
}

const URI: &str = "untitled:doc.adoc";

#[test]
fn diagnostics_formatting_and_actions() {
    let mut client = Client::start(&["utf-16"]);
    let diagnostics = client.open(URI, "= Title\n\nSee <<nowhere>>.  \n\n- item\n");
    let codes: Vec<&str> = diagnostics
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert_eq!(codes, ["AD104", "AD001", "AD010"], "{diagnostics:?}");
    assert_eq!(
        diagnostics[0]["range"]["start"],
        json!({ "line": 2, "character": 4 })
    );

    let edits = client.request(
        "textDocument/formatting",
        json!({ "textDocument": { "uri": URI }, "options": { "tabSize": 2, "insertSpaces": true } }),
    );
    assert_eq!(
        edits[0]["newText"],
        "= Title\n\nSee <<nowhere>>.\n\n* item\n"
    );

    let actions = client.request(
        "textDocument/codeAction",
        json!({ "textDocument": { "uri": URI },
                "range": diagnostics[1]["range"],
                "context": { "diagnostics": [diagnostics[1]] } }),
    );
    let titles: Vec<&str> = actions
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["title"].as_str())
        .collect();
    assert!(
        titles.contains(&"Fix with asciidocrs-format (AD001 trailing-whitespace)"),
        "{titles:?}"
    );
    assert!(
        titles.contains(&"Disable AD001 (trailing-whitespace) for this line"),
        "{titles:?}"
    );

    // a change publishes new diagnostics
    client.notify(
        "textDocument/didChange",
        json!({ "textDocument": { "uri": URI, "version": 2 }, "contentChanges": [{ "text": "Clean.\n" }] }),
    );
    assert_eq!(client.diagnostics(), Vec::<Value>::new());
    client.stop();
}

#[test]
fn outline_and_definition() {
    let mut client = Client::start(&["utf-8", "utf-16"]);
    let text = "= Doc\n\n== First\n\n=== Sub\n\nSee <<_second>>.\n\n== Second\n\ntext\n";
    client.open(URI, text);
    let symbols = client.request(
        "textDocument/documentSymbol",
        json!({ "textDocument": { "uri": URI } }),
    );
    let names: Vec<&str> = symbols
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert_eq!(names, ["Doc", "First", "Second"]);
    assert_eq!(symbols[1]["children"][0]["name"], "Sub");

    let target = client.request(
        "textDocument/definition",
        json!({ "textDocument": { "uri": URI }, "position": { "line": 6, "character": 6 } }),
    );
    assert_eq!(target["range"]["start"]["line"], 8, "{target:?}");

    // the preview's HTML
    let rendered = client.request("asciidoc/render", json!({ "textDocument": { "uri": URI } }));
    let html = rendered["html"].as_str().unwrap();
    assert!(html.starts_with("<!DOCTYPE html>"), "{html}");
    assert!(html.contains("<h2 id=\"_second\">Second</h2>"), "{html}");
    client.stop();
}

#[test]
fn completion_links_folding_preview_and_export() {
    let dir = std::env::temp_dir().join(format!("lsp-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("images")).unwrap();
    std::fs::write(dir.join("part.adoc"), "Included.\n").unwrap();
    std::fs::write(dir.join("images/cat.png"), b"png").unwrap();
    let text = ":product: X\n:imagesdir: images\n\n== One\n\nSee {pro\n\n<<\n\ninclude::part.adoc[]\n\nimage::cat.png[]\n\n----\na\nb\n----\n";
    std::fs::write(dir.join("doc.adoc"), text).unwrap();
    let uri = format!("file://{}", dir.join("doc.adoc").display());
    let mut client = Client::start(&["utf-16"]);
    client.open(&uri, text);
    let labels = |result: &Value| -> Vec<String> {
        result
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["label"].as_str().map(str::to_owned))
            .collect()
    };
    let at = |line: u32, character: u32| json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
    let attributes = client.request("textDocument/completion", at(5, 8));
    assert!(
        labels(&attributes).contains(&"product".to_owned()),
        "{attributes}"
    );
    let ids = client.request("textDocument/completion", at(7, 2));
    assert!(labels(&ids).contains(&"_one".to_owned()), "{ids}");
    let files = client.request("textDocument/completion", at(9, 9));
    assert!(labels(&files).contains(&"part.adoc".to_owned()), "{files}");
    let images = client.request("textDocument/completion", at(11, 7));
    assert!(labels(&images).contains(&"cat.png".to_owned()), "{images}");

    let links = client.request(
        "textDocument/documentLink",
        json!({ "textDocument": { "uri": uri } }),
    );
    let targets: Vec<&str> = links
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l["target"].as_str())
        .collect();
    assert!(targets.iter().any(|t| t.ends_with("/part.adoc")), "{links}");
    assert!(
        targets.iter().any(|t| t.ends_with("/images/cat.png")),
        "{links}"
    );

    let folds = client.request(
        "textDocument/foldingRange",
        json!({ "textDocument": { "uri": uri } }),
    );
    let starts: Vec<u64> = folds
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["startLine"].as_u64())
        .collect();
    assert!(starts.contains(&3) && starts.contains(&13), "{folds}");

    let rendered = client.request("asciidoc/render", json!({ "textDocument": { "uri": uri } }));
    let html = rendered["html"].as_str().unwrap();
    assert!(
        html.contains("<div data-line=\"3\" class=\"sect1\">"),
        "{html}"
    );

    for format in ["html", "pdf"] {
        let out = client.request(
            "asciidoc/export",
            json!({ "textDocument": { "uri": uri }, "format": format }),
        );
        let path = out["path"].as_str().unwrap();
        assert!(std::path::Path::new(path).is_file(), "{out}");
    }
    client.stop();
    let _ = std::fs::remove_dir_all(&dir);
}
