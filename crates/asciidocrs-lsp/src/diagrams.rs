//! Diagrams: `[mermaid]` and `[plantuml]` blocks become images holding their source, which a
//! script of the page draws (as asciidoctor-vscode does); with Kroki on, the other kinds, and
//! PlantUML, become images of a Kroki server (as asciidoctor-kroki makes them).

use std::io::Write;

use asciidocrs_html::html5::base64_encode;
use asciidocrs_parser::Attributes;
use asciidocrs_parser::model::{Block, Content, Inline, plain_text};

pub const MERMAID: &str = "data:text/vnd.mermaid;base64,";
pub const PLANTUML: &str = "data:text/vnd.plantuml;base64,";

/// The kinds of diagrams Kroki draws (asciidoctor-kroki's list).
pub const KROKI: &[&str] = &[
    "actdiag",
    "blockdiag",
    "bpmn",
    "bytefield",
    "c4plantuml",
    "d2",
    "dbml",
    "diagramsnet",
    "ditaa",
    "erd",
    "excalidraw",
    "goat",
    "graphviz",
    "lini",
    "nomnoml",
    "nwdiag",
    "packetdiag",
    "pikchr",
    "plantuml",
    "rackdiag",
    "seqdiag",
    "structurizr",
    "svgbob",
    "symbolator",
    "tikz",
    "umlet",
    "vega",
    "vegalite",
    "wavedrom",
    "wireviz",
];

/// The scripts that draw the diagrams of an exported page, which an editor's preview has in
/// itself (the versions are those `editors/vscode` bundles).
pub const MERMAID_SCRIPT: &str = include_str!("../data/mermaid.html");
pub const PLANTUML_SCRIPT: &str = include_str!("../data/plantuml.html");

/// How diagrams are drawn.
pub struct Diagrams {
    /// The Kroki server, if it may be used.
    pub kroki: Option<String>,
    /// Whether a diagram needed Kroki, which is off.
    pub missed: bool,
}

/// The base64 alphabet for URLs of a text compressed with zlib, as Kroki reads diagrams.
fn deflate(source: &str) -> String {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    // writing to a vector doesn't fail
    let _ = encoder.write_all(source.as_bytes());
    base64_encode(&encoder.finish().unwrap_or_default())
        .replace('+', "-")
        .replace('/', "_")
}

/// Whether the browser's PlantUML can't draw a diagram: it has no files to include, and no
/// icons.
fn needs_server(source: &str) -> bool {
    source
        .lines()
        .any(|l| l.trim_start().starts_with("!include") || l.contains("<&") || l.contains("<:"))
}

impl Diagrams {
    /// The Kroki server of a document: its `kroki-server-url`, else the public one.
    pub fn new(kroki: bool, attributes: &Attributes) -> Diagrams {
        Diagrams {
            kroki: kroki.then(|| {
                attributes
                    .get("kroki-server-url")
                    .filter(|u| !u.is_empty())
                    .unwrap_or("https://kroki.io")
                    .trim_end_matches('/')
                    .to_owned()
            }),
            missed: false,
        }
    }

    /// Turns a diagram block into an image; `read` reads the file of a block macro
    /// (`plantuml::file.puml[]`).
    pub fn rewrite(&mut self, block: &mut Block, read: &dyn Fn(&str) -> Option<String>) {
        let (kind, source, format) = match (block.name.as_str(), &block.content) {
            ("listing" | "literal", Content::Inlines(inlines)) => {
                let Some(kind) = block.style.clone() else {
                    return;
                };
                if kind != "mermaid" && !KROKI.contains(&kind.as_str()) {
                    return;
                }
                let format = block.metadata.attr("format").map(str::to_owned);
                (kind, plain_text(inlines), format)
            }
            // a block macro nothing defines is a paragraph
            ("paragraph", Content::Inlines(inlines)) => {
                let [Inline::Text { value, .. }] = inlines.as_slice() else {
                    return;
                };
                let Some((kind, rest)) = value.split_once("::") else {
                    return;
                };
                let Some((target, attrs)) =
                    rest.strip_suffix(']').and_then(|rest| rest.split_once('['))
                else {
                    return;
                };
                if !KROKI.contains(&kind) || target.contains(char::is_whitespace) {
                    return;
                }
                if self.kroki.is_none() {
                    self.missed = true;
                    return;
                }
                let Some(source) = read(target) else {
                    return;
                };
                let format = attrs
                    .split(',')
                    .find_map(|a| a.trim().strip_prefix("format="))
                    .map(|f| f.trim_matches('"').to_owned());
                (kind.to_owned(), source, format)
            }
            _ => return,
        };
        let server = self
            .kroki
            .as_deref()
            .filter(|_| kind != "mermaid" && KROKI.contains(&kind.as_str()));
        let (target, role) = match (kind.as_str(), server) {
            ("mermaid", _) => (
                format!("{MERMAID}{}", base64_encode(source.as_bytes())),
                "mermaidblock",
            ),
            (_, Some(server)) => {
                let format = format.unwrap_or_else(|| "svg".to_owned());
                (
                    format!("{server}/{kind}/{format}/{}", deflate(&source)),
                    "kroki",
                )
            }
            ("plantuml", None) => {
                self.missed |= needs_server(&source);
                let source = if source.lines().any(|l| l.trim_start().starts_with("@start")) {
                    source
                } else {
                    format!("@startuml\n{source}\n@enduml")
                };
                (
                    format!("{PLANTUML}{}", base64_encode(source.as_bytes())),
                    "plantumlblock",
                )
            }
            _ => {
                self.missed = true;
                return;
            }
        };
        let alt = block
            .title
            .as_deref()
            .map_or_else(|| "Diagram".to_owned(), plain_text);
        block.name = "image".to_owned();
        block.form = None;
        block.delimiter = None;
        block.style = None;
        block.simple = false;
        block.target = Some(target);
        block.content = Content::Empty;
        // `format` would read a data URI as SVG
        block.metadata.attributes.remove("format");
        block
            .metadata
            .attributes
            .entry("alt".to_owned())
            .or_insert(alt);
        block.metadata.roles.insert(0, role.to_owned());
    }
}

/// An exported page with the scripts that draw its diagrams.
pub fn add_scripts(html: String) -> String {
    let mut scripts = String::new();
    if html.contains(&format!("src=\"{MERMAID}")) {
        scripts.push_str(MERMAID_SCRIPT);
    }
    if html.contains(&format!("src=\"{PLANTUML}")) {
        scripts.push_str(PLANTUML_SCRIPT);
    }
    match html.rfind("</body>") {
        Some(k) if !scripts.is_empty() => format!("{}{scripts}{}", &html[..k], &html[k..]),
        _ => html + &scripts,
    }
}
