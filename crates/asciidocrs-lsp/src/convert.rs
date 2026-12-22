//! The conversions: `asciidoc/render` for previews, `asciidoc/export` to files; and what a client
//! that converts by itself has to know: `asciidoc/context`, `asciidoc/resolve`.

use std::path::{Path, PathBuf};

use asciidocrs_html::html5;
use asciidocrs_parser::Parse;
use asciidocrs_parser::model::{Block, CellContent, Content, Document, Inline, RefVariant};
use serde_json::{Value, json};

use crate::antora::Target;
use crate::completion::relative;
use crate::diagrams::{Diagrams, KROKI, MERMAID_SCRIPT, PLANTUML_SCRIPT, add_scripts};
use crate::workspace::Context;

/// Calls `on_block` on each block of a document, and `on_inline` on each inline node.
struct Walk<'a> {
    on_block: &'a mut dyn FnMut(&mut Block),
    on_inline: &'a mut dyn FnMut(&mut Inline),
}

impl Walk<'_> {
    fn blocks(&mut self, blocks: &mut [Block]) {
        for block in blocks {
            (self.on_block)(block);
            if let Some(title) = &mut block.title {
                self.inlines(title);
            }
            match &mut block.content {
                Content::Inlines(inlines) => self.inlines(inlines),
                Content::Blocks(blocks) => self.blocks(blocks),
                Content::Items(items) => {
                    for item in items {
                        for term in &mut item.terms {
                            self.inlines(term);
                        }
                        if let Some(principal) = &mut item.principal {
                            self.inlines(principal);
                        }
                        self.blocks(&mut item.blocks);
                    }
                }
                Content::Table(table) => {
                    for cell in table
                        .head
                        .iter_mut()
                        .chain(&mut table.body)
                        .chain(&mut table.foot)
                        .flatten()
                    {
                        match &mut cell.content {
                            CellContent::Text(inlines) | CellContent::Literal(inlines) => {
                                self.inlines(inlines)
                            }
                            CellContent::Paragraphs(paragraphs) => {
                                for p in paragraphs {
                                    self.inlines(p);
                                }
                            }
                            CellContent::Document(doc) => self.blocks(&mut doc.blocks),
                        }
                    }
                }
                Content::Empty => {}
            }
        }
    }

    fn inlines(&mut self, inlines: &mut [Inline]) {
        for inline in inlines {
            (self.on_inline)(inline);
            match inline {
                Inline::Ref { inlines, .. }
                | Inline::Span { inlines, .. }
                | Inline::Pass { inlines, .. }
                | Inline::Footnote { inlines, .. }
                | Inline::IndexTerm { inlines, .. }
                | Inline::Button { inlines } => self.inlines(inlines),
                _ => {}
            }
        }
    }
}

/// The title of a page: the text of its first `= ` line.
fn page_title(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let title = text.lines().find_map(|l| l.strip_prefix("= "))?;
    Some(title.trim().to_owned())
}

impl Context {
    /// What an image resource id names, as a target: from the document's directory when
    /// there is no `imagesdir`.
    fn image(&self, target: &str, imagesdir: bool) -> Option<String> {
        match (self.antora(target, "image")?, self.dir()) {
            (Target::File(file), Some(dir)) if !imagesdir => Some(relative(dir, &file)),
            // an absolute path isn't looked for in `imagesdir`
            (Target::File(file), _) => Some(file.display().to_string()),
            (Target::Url(url), _) => Some(url),
        }
    }

    fn rewrite(&self, doc: &mut Document, imagesdir: bool, diagrams: &mut Diagrams) {
        let read = |target: &str| {
            let file = self.dir()?.join(target);
            std::fs::read_to_string(file).ok()
        };
        let mut on_block = |block: &mut Block| {
            if block.name == "image"
                && let Some(target) = &block.target
                && let Some(image) = self.image(target, imagesdir)
            {
                block.target = Some(image);
            }
            diagrams.rewrite(block, &read);
        };
        let mut on_inline = |inline: &mut Inline| match inline {
            Inline::Image {
                icon: false,
                target,
                ..
            } => {
                if let Some(image) = self.image(target, imagesdir) {
                    *target = image;
                }
            }
            Inline::Ref {
                variant: RefVariant::Xref,
                inlines,
                xref: Some(xref),
                ..
            } => {
                let Some(path) = &xref.path else {
                    return;
                };
                let id = if xref.src2src {
                    format!("{path}.adoc")
                } else {
                    path.clone()
                };
                match self.antora(&id, "page") {
                    Some(Target::File(file)) => {
                        // Antora shows the title of the page
                        if inlines.is_empty()
                            && let Some(value) = page_title(&file)
                        {
                            inlines.push(Inline::Text {
                                value,
                                raw: false,
                                location: None,
                            });
                        }
                        let path = relative(self.dir().unwrap_or(Path::new("")), &file);
                        match path.strip_suffix(".adoc") {
                            Some(stem) => {
                                xref.path = Some(stem.to_owned());
                                xref.src2src = true;
                            }
                            None => {
                                xref.path = Some(path);
                                xref.src2src = false;
                            }
                        }
                    }
                    Some(Target::Url(url)) => {
                        xref.path = Some(url);
                        xref.src2src = false;
                    }
                    None => {}
                }
            }
            _ => {}
        };
        Walk {
            on_block: &mut on_block,
            on_inline: &mut on_inline,
        }
        .blocks(&mut doc.blocks);
    }

    fn html(&self, parse: &Parse, preview: bool, kroki: bool) -> (String, Diagrams) {
        let end = parse.source.len() + 1;
        let mut diagrams = Diagrams::new(kroki, &parse.attributes.at(end));
        let imagesdir = parse
            .attributes
            .get("imagesdir", end)
            .is_some_and(|d| !d.is_empty());
        let html = html5::convert_with(parse, true, preview, |doc| {
            self.rewrite(doc, imagesdir, &mut diagrams)
        });
        (html, diagrams)
    }
}

/// The document as a whole HTML document, each block marked with its source line. `kroki` in
/// the request lets a Kroki server draw diagrams; `stylesheet: false` leaves out the default
/// stylesheet (the document may have its own).
///
/// The result tells what the preview has to know of the document: whether it has a stylesheet
/// of its own, whether it is Antora's, the Kroki server its images come from, whether it has
/// diagrams only Kroki draws.
pub fn render(text: &str, context: &Context, params: &Value) -> Value {
    let mut options = context.options(true);
    if params["stylesheet"] == false {
        options
            .attributes
            .insert(0, ("stylesheet@".to_owned(), None));
    }
    let parse = context.parse(text, &options);
    let (html, diagrams) = context.html(&parse, true, params["kroki"] == true);
    let end = parse.source.len() + 1;
    json!({
        "html": html,
        "stylesheet": parse.attributes.get("stylesheet", end).is_some_and(|s| !s.is_empty()),
        "antora": context.resource.is_some(),
        "kroki": diagrams.kroki,
        "needsKroki": diagrams.missed,
        "eqnums": parse.attributes.get("eqnums", end),
    })
}

/// Converts the document to a file: HTML, PDF, EPUB 3, DocBook 5 or a man page, next to its own or
/// where `output` tells; the path written.
pub fn export(text: &str, context: &Context, params: &Value) -> Result<PathBuf, String> {
    let format = params["format"].as_str().unwrap_or("html");
    let extension = match format {
        "html" | "pdf" | "epub" => format,
        "docbook5" => "xml",
        "manpage" => "man",
        other => return Err(format!("unknown export format {other}")),
    };
    let out = match (params["output"].as_str(), &context.path) {
        (Some(out), _) => PathBuf::from(out),
        (None, Some(path)) => path.with_extension(extension),
        (None, None) => return Err("save the document to a file first".to_owned()),
    };
    let dir = out.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut options = context.options(true);
    let write = |contents: &[u8]| {
        std::fs::write(&out, contents).map_err(|e| format!("{}: {e}", out.display()))
    };
    match format {
        "html" => {
            let parse = context.parse(text, &options);
            let (html, _) = context.html(&parse, false, params["kroki"] == true);
            write(add_scripts(html).as_bytes())?;
            asciidocrs_html::copy_stylesheet(&parse, &options, dir).map_err(|e| e.to_string())?;
        }
        "docbook5" => {
            options.set_backend("docbook5");
            let parse = context.parse(text, &options);
            write(html5::docbook5::convert(&parse, true).as_bytes())?;
        }
        "epub" => {
            asciidocrs_epub::set_backend(&mut options);
            let parse = context.parse(text, &options);
            let epub = asciidocrs_epub::convert_parsed(&parse, options.safe)?;
            write(&epub.to_zip()?)?;
        }
        "manpage" => {
            options.set_backend("manpage");
            let parse = context.parse(text, &options);
            write(asciidocrs_html::manpage::convert(&parse, true)?.as_bytes())?;
        }
        _ => {
            let options = asciidocrs_pdf::convert::Options {
                parse: options,
                ..Default::default()
            };
            write(&asciidocrs_pdf::convert::convert(text, &options)?)?;
        }
    }
    Ok(out)
}

/// For a client that converts the document by itself (with Asciidoctor.js): the attributes
/// given to it, whether it is Antora's, the kinds of diagrams Kroki draws, and the scripts that
/// draw the others in an exported page.
pub fn context(context: &Context) -> Value {
    json!({
        "attributes": context.attributes,
        "antora": context.resource.is_some(),
        "diagrams": KROKI,
        "scripts": { "mermaid": MERMAID_SCRIPT, "plantuml": PLANTUML_SCRIPT },
    })
}

/// What a resource id of Antora names in the document, as [`Context::rewrite`] writes it: the
/// `target` of an image, the path of an include, or a page (`page`: without its extension;
/// `title`); null if it names nothing.
pub fn resolve(context: &Context, params: &Value) -> Value {
    let id = params["id"].as_str().unwrap_or_default();
    match params["family"].as_str() {
        Some("image") => match context.image(id, params["imagesdir"] == true) {
            Some(target) => json!({ "target": target }),
            None => Value::Null,
        },
        Some("include") => match context.include(id) {
            Some(file) => json!({ "target": file.display().to_string() }),
            None => Value::Null,
        },
        _ => match context.antora(id, "page") {
            Some(Target::File(file)) => {
                let path = relative(context.dir().unwrap_or(Path::new("")), &file);
                let stem = path.strip_suffix(".adoc");
                json!({
                    "target": stem.unwrap_or(&path),
                    "page": stem.is_some(),
                    "title": page_title(&file),
                })
            }
            Some(Target::Url(url)) => json!({ "target": url }),
            None => Value::Null,
        },
    }
}

/// The `imagesdir` at a place of the document, and the directory where its images are: that
/// of its module for an Antora document; none when `imagesdir` is a URL.
pub fn images(text: &str, context: &Context, offset: usize) -> Value {
    if let Some((resource, catalog)) = &context.resource
        && let Some(path) = &context.path
        && let Some(component) = catalog.component_of(path)
    {
        let module = component.root.join("modules").join(&resource.module);
        return json!({ "imagesdir": "", "directory": module.join("images"), "antora": true });
    }
    let attributes = context.read(text).attributes(offset);
    let imagesdir = attributes.get("imagesdir").unwrap_or_default();
    let directory = context
        .dir()
        .filter(|_| !imagesdir.contains("://"))
        .map(|dir| dir.join(imagesdir));
    json!({ "imagesdir": imagesdir, "directory": directory, "antora": false })
}
