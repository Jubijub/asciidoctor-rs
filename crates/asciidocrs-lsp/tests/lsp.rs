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
        Client::start_in(encodings, None, Value::Null)
    }

    /// Starts the server on a workspace folder, with settings.
    fn start_in(encodings: &[&str], folder: Option<&std::path::Path>, settings: Value) -> Client {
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
            json!({ "processId": null,
                    "rootUri": folder.map(|f| format!("file://{}", f.display())),
                    "initializationOptions": settings,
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

    let place = client.request("asciidoc/images", at(11, 0));
    assert_eq!(place["imagesdir"], "images");
    assert_eq!(place["directory"], json!(dir.join("images")), "{place}");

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

    for format in ["html", "pdf", "docbook5"] {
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

fn labels(result: &Value) -> Vec<String> {
    result
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str().map(str::to_owned))
        .collect()
}

/// A workspace of files, and the URI of one of them.
fn workspace(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("lsp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

#[test]
fn configuration_hover_and_the_other_documents() {
    let text = "= Doc\n:imagesdir: {shared}/img\n:here: x\n\ninclude::{shared}/part.adoc[]\n\n\
                {product} {here} {nope} {part}\n\nimage::cat.png[Cat]\n\nxref:\n\nciten\u{70}:[\n\n\
                ----\n{here}\n----\n\n[subs=attributes]\n----\n{here}\n----\n";
    let dir = workspace(
        "config",
        &[
            (
                ".asciidoctorconfig",
                ":product: Rocket\n:shared: {asciidoctorconfigdir}/shared\n",
            ),
            ("docs/.asciidoctorconfig.adoc", ":product: Shuttle\n"),
            ("docs/doc.adoc", text),
            ("docs/other.adoc", "= Other One\n\n[#deep]\n== Deep Thing\n"),
            ("shared/part.adoc", ":part: from the include\n"),
            ("shared/img/cat.png", "png"),
            ("refs.bib", "@book{knuth, title={T}}\n"),
        ],
    );
    let mut client = Client::start_in(&["utf-8"], Some(&dir), json!({ "attributes": {} }));
    let uri = format!("file://{}", dir.join("docs/doc.adoc").display());
    let diagnostics = client.open(&uri, text);
    let undefined: Vec<&Value> = diagnostics
        .iter()
        .filter(|d| d["code"] == "AD105")
        .collect();
    assert_eq!(undefined.len(), 1, "{undefined:?}");
    let at = |line: u32, character: u32| json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
    let mut hover = |line, character| {
        client.request("textDocument/hover", at(line, character))["contents"]["value"].clone()
    };
    assert_eq!(hover(6, 3), "```asciidoc\n{product} = Shuttle\n```");
    assert_eq!(hover(6, 12), "```asciidoc\n{here} = x\n```");
    assert_eq!(hover(6, 19), "`{nope}` is not set here.");
    assert_eq!(hover(6, 26), "```asciidoc\n{part} = from the include\n```");
    assert_eq!(hover(15, 2), Value::Null);
    assert_eq!(hover(20, 2), "```asciidoc\n{here} = x\n```");

    let links = client.request(
        "textDocument/documentLink",
        json!({ "textDocument": { "uri": uri } }),
    );
    assert!(links.to_string().contains("/shared/part.adoc"), "{links}");
    assert!(links.to_string().contains("/shared/img/cat.png"), "{links}");

    let ids = labels(&client.request("textDocument/completion", at(10, 5)));
    assert!(ids.contains(&"other.adoc#deep".to_owned()), "{ids:?}");
    let keys = client.request("textDocument/completion", at(12, 8));
    assert_eq!(labels(&keys), ["knuth"]);

    let symbols = client.request("workspace/symbol", json!({ "query": "deep" }));
    assert_eq!(symbols[0]["name"], "Deep Thing", "{symbols}");
    assert_eq!(symbols[0]["location"]["range"]["start"]["line"], 3);

    // the attributes of the request, and where to write
    let out = dir.join("out/x.html");
    client.request(
        "asciidoc/export",
        json!({ "textDocument": { "uri": uri }, "format": "html", "output": out,
                "attributes": { "here": "there" } }),
    );
    let html = std::fs::read_to_string(&out).unwrap();
    assert!(
        html.contains("<p>Shuttle there {nope} from the include</p>"),
        "{html}"
    );
    client.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn diagrams() {
    let text = "[mermaid]\n----\ngraph TD\n----\n\n.D\n[plantuml,x,svg]\n....\nA -> B\n....\n\n[d2]\n----\na -> b\n----\n";
    let mut client = Client::start(&["utf-8"]);
    client.open(URI, text);
    let rendered = client.request("asciidoc/render", json!({ "textDocument": { "uri": URI } }));
    let html = rendered["html"].as_str().unwrap();
    assert!(
        html.contains("src=\"data:text/vnd.mermaid;base64,"),
        "{html}"
    );
    assert!(
        html.contains("src=\"data:text/vnd.plantuml;base64,"),
        "{html}"
    );
    assert!(html.contains("Figure 1. D"), "{html}");
    assert!(html.contains("a -&gt; b"), "{html}");
    assert_eq!(rendered["needsKroki"], true);
    // a client that converts by itself
    let context = client.request(
        "asciidoc/context",
        json!({ "textDocument": { "uri": URI }, "attributes": { "a": "b", "c@": null } }),
    );
    assert_eq!(context["attributes"], json!([["a", "b"], ["c@", null]]));
    assert_eq!(context["antora"], false);
    let rendered = client.request(
        "asciidoc/render",
        json!({ "textDocument": { "uri": URI }, "kroki": true }),
    );
    let html = rendered["html"].as_str().unwrap();
    assert!(
        html.contains("src=\"data:text/vnd.mermaid;base64,"),
        "{html}"
    );
    assert!(
        html.contains("src=\"https://kroki.io/plantuml/svg/eN"),
        "{html}"
    );
    assert!(html.contains("src=\"https://kroki.io/d2/svg/eN"), "{html}");
    assert_eq!(rendered["needsKroki"], false);
    client.stop();
}

#[test]
fn antora() {
    let page = "= Page\n\n{edition}\n\ninclude::partial$p.adoc[]\n\nimage::api:auth:s.png[S]\n\n\
                xref:api:auth:two.adoc#x[] xref:far::index.adoc[Far]\n\nimage::\n";
    let dir = workspace(
        "antora",
        &[
            (
                "cli/antora.yml",
                "name: cli\nversion: 2.0\nasciidoc:\n  attributes:\n    edition: Pro\n",
            ),
            ("cli/modules/ROOT/pages/page.adoc", page),
            ("cli/modules/ROOT/partials/p.adoc", "Partial text.\n"),
            ("cli/modules/cmd/images/i.png", "png"),
            ("api/antora.yml", "name: api\nversion: '1.0'\n"),
            ("api/modules/auth/images/s.png", "png"),
            (
                "api/modules/auth/pages/two.adoc",
                "= Page Two\n\n[#x]\n== X\n",
            ),
            (
                "site-manifest.json",
                r#"{"url":"https://docs.example.org","components":{"far":{"latest":"3","versions":{"3":{"url":"/far","pages":[{"path":"index.adoc","url":"/far/3/index.html","module":"ROOT"}]}}}}}"#,
            ),
        ],
    );
    let settings = json!({ "antora": { "enabled": true, "siteManifest": "site-manifest.json" } });
    let mut client = Client::start_in(&["utf-8"], Some(&dir), settings);
    let uri = format!(
        "file://{}",
        dir.join("cli/modules/ROOT/pages/page.adoc").display()
    );
    client.open(&uri, page);
    let rendered = client.request("asciidoc/render", json!({ "textDocument": { "uri": uri } }));
    assert_eq!(rendered["antora"], true);
    let html = rendered["html"].as_str().unwrap();
    for expected in [
        "<p>Pro</p>",
        "Partial text.",
        "src=\"../../../../api/modules/auth/images/s.png\"",
        "/api/modules/auth/pages/two.html#x\">Page Two</a>",
        "href=\"https://docs.example.org/far/3/index.html\">Far</a>",
    ] {
        assert!(html.contains(expected), "{expected}: {html}");
    }
    let mut resolve = |id: &str, family: &str| {
        client.request(
            "asciidoc/resolve",
            json!({ "textDocument": { "uri": uri }, "id": id, "family": family }),
        )
    };
    assert_eq!(
        resolve("api:auth:two.adoc", "page"),
        json!({ "target": "../../../../api/modules/auth/pages/two", "page": true, "title": "Page Two" })
    );
    assert_eq!(
        resolve("api:auth:s.png", "image"),
        json!({ "target": "../../../../api/modules/auth/images/s.png" })
    );
    assert_eq!(resolve("partial$none.adoc", "include"), Value::Null);
    let at = |line: u32, character: u32| json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
    let target = client.request("textDocument/definition", at(8, 8));
    assert!(
        target["uri"].as_str().unwrap().ends_with("/two.adoc"),
        "{target}"
    );
    assert_eq!(target["range"]["start"]["line"], 3, "{target}");
    let images = labels(&client.request("textDocument/completion", at(10, 7)));
    for id in ["cmd:i.png", "2.0@cli:cmd:i.png", "api:auth:s.png"] {
        assert!(images.contains(&id.to_owned()), "{images:?}");
    }
    client.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn completion_of_macros_and_blocks() {
    let uri = "file:///tmp/constructs.adoc";
    let text =
        "= T\n\nPress kbd:\n\n----\n\n[\n\n|==\n\nHello.\n\n----\nkbd:\n----\n\n====\nx\n\n====\n";
    let mut client = Client::start(&["utf-16"]);
    client.open(uri, text);
    let mut complete = |line: u32, character: u32| -> Vec<(String, String)> {
        let params = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
        client
            .request("textDocument/completion", params)
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                let text = |v: &Value| v.as_str().unwrap().to_owned();
                (text(&i["label"]), text(&i["textEdit"]["newText"]))
            })
            .collect()
    };
    let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    assert_eq!(complete(2, 10), [pair("kbd:[]", "kbd:[${1:Ctrl+C}]")]);
    assert_eq!(complete(4, 4), [pair("----", "----\n$0\n----")]);
    // the listing the line above opens holds what follows
    assert_eq!(complete(6, 1), []);
    // text is only text
    assert_eq!(complete(10, 6), []);
    client.stop();

    let text = "[]\n\n|==\n\n====\nx\n\n====\n\n:experimental:\n\nim\n";
    let mut client = Client::start(&["utf-16"]);
    client.open(uri, text);
    let mut labels = |line: u32, character: u32| -> Vec<String> {
        let params = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
        client
            .request("textDocument/completion", params)
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["label"].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(labels(0, 1).contains(&"[source]".to_owned()));
    assert_eq!(labels(2, 3), ["|==="]);
    assert_eq!(labels(4, 4), ["===="]);
    // this one closes the example
    assert_eq!(labels(7, 4), Vec::<String>::new());
    assert_eq!(labels(11, 2), ["image:", "image::"]);
    client.stop();
}
