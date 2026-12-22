//! What the editor knows beyond the text of a document: its workspace folders, its settings,
//! the `.asciidoctorconfig` files, Antora; and the documents of the workspace.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use asciidocrs_html::{Options, SafeMode};
use asciidocrs_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidocrs_parser::{Attributes, Parse, SyntaxNode, parse_document};
use serde_json::Value;

use crate::antora::{self, Target};
use crate::links::Catalog;
use crate::text::{path_to_uri, uri_to_path};

type Attribute = (String, Option<String>);

/// What a document defines, and when it was last modified (`None` for the text of an editor).
type Cached = (Option<SystemTime>, Rc<Defines>);

#[derive(Default)]
pub struct Workspace {
    pub folders: Vec<PathBuf>,
    /// Whether to lint the documents.
    pub diagnostics: bool,
    /// Whether the documents under an `antora.yml` are Antora's (`antora.enabled`).
    antora: bool,
    site_manifest: Option<PathBuf>,
    /// The attributes of the editor's settings (`attributes`).
    attributes: Vec<Attribute>,
    catalog: RefCell<Option<Rc<antora::Catalog>>>,
    /// What each document of the workspace defines, as of its last modification.
    documents: RefCell<HashMap<PathBuf, Cached>>,
}

/// What a document defines, for the others of the workspace.
#[derive(Default)]
pub struct Defines {
    pub text: String,
    /// Its title and those of its sections, and where they are.
    pub titles: Vec<(String, (usize, usize))>,
    /// Its ids, with the titles of what has them.
    pub ids: Vec<(String, Option<String>)>,
}

/// Attributes given as a JSON object: `false` and `null` unset one.
pub fn json_attributes(object: &Value) -> Vec<Attribute> {
    object
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, value)| {
            let value = match value {
                Value::Null | Value::Bool(false) => None,
                Value::Bool(true) => Some(String::new()),
                Value::String(s) => Some(s.clone()),
                other => Some(other.to_string()),
            };
            // `!name` unsets it
            match name.strip_prefix('!') {
                Some(name) => (name.to_owned(), None),
                None => (name.clone(), value),
            }
        })
        .collect()
}

pub fn is_asciidoc(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e, "adoc" | "asciidoc" | "asc" | "ad"))
}

impl Workspace {
    /// The folders of the `initialize` request, and its `initializationOptions`.
    pub fn new(params: &Value) -> Workspace {
        let mut workspace = Workspace::default();
        match params["workspaceFolders"].as_array() {
            Some(folders) => {
                for folder in folders {
                    workspace
                        .folders
                        .extend(folder["uri"].as_str().and_then(uri_to_path));
                }
            }
            None => workspace
                .folders
                .extend(params["rootUri"].as_str().and_then(uri_to_path)),
        }
        workspace.configure(&params["initializationOptions"]);
        workspace
    }

    /// Takes the settings: `{ "antora": { "enabled", "siteManifest" }, "attributes",
    /// "diagnostics" }`.
    pub fn configure(&mut self, settings: &Value) {
        // as the client sends them, or in their section
        let settings = settings.get("asciidocrs").unwrap_or(settings);
        self.diagnostics = settings["diagnostics"] != false;
        self.antora = settings["antora"]["enabled"] == true;
        self.site_manifest = settings["antora"]["siteManifest"]
            .as_str()
            .filter(|p| !p.is_empty())
            .map(|p| match self.folders.first() {
                Some(folder) => folder.join(p),
                None => PathBuf::from(p),
            });
        self.attributes = json_attributes(&settings["attributes"]);
        self.changed();
    }

    /// `workspace/didChangeWorkspaceFolders`.
    pub fn change_folders(&mut self, event: &Value) {
        let paths = |key: &str| -> Vec<PathBuf> {
            event[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f["uri"].as_str().and_then(uri_to_path))
                .collect()
        };
        let removed = paths("removed");
        self.folders.retain(|f| !removed.contains(f));
        self.folders.extend(paths("added"));
        self.changed();
    }

    /// Files changed: Antora's components are read again when they are needed.
    pub fn changed(&mut self) {
        self.catalog.replace(None);
    }

    fn catalog(&self) -> Option<Rc<antora::Catalog>> {
        self.antora.then(|| {
            self.catalog
                .borrow_mut()
                .get_or_insert_with(|| {
                    Rc::new(antora::Catalog::build(
                        &self.folders,
                        self.site_manifest.as_deref(),
                    ))
                })
                .clone()
        })
    }

    /// The workspace folder a file is in (the innermost).
    pub fn folder_of(&self, path: &Path) -> Option<&PathBuf> {
        self.folders
            .iter()
            .filter(|f| path.starts_with(f))
            .max_by_key(|f| f.components().count())
    }

    /// The `.asciidoctorconfig` files of a document, from the most general: those of the
    /// other workspace folders, then of each directory down to the document's.
    fn config_files(&self, dir: &Path) -> Vec<PathBuf> {
        let root = self.folder_of(dir);
        let mut chain: Vec<PathBuf> = dir
            .ancestors()
            .take_while(|d| root.is_none_or(|r| d.starts_with(r)))
            .map(Path::to_path_buf)
            .collect();
        chain.reverse();
        let mut others: Vec<PathBuf> = self
            .folders
            .iter()
            .filter(|f| Some(*f) != root && !chain.contains(f))
            .cloned()
            .collect();
        others.sort();
        others.extend(chain);
        others
            .iter()
            .flat_map(|d| {
                [".asciidoctorconfig", ".asciidoctorconfig.adoc"]
                    .into_iter()
                    .map(|n| d.join(n))
            })
            .filter(|f| f.is_file())
            .collect()
    }

    /// The attributes the `.asciidoctorconfig` files set, which the document can change.
    fn config_attributes(&self, path: &Path, given: &[Attribute]) -> Vec<Attribute> {
        let Some(dir) = path.parent() else {
            return Vec::new();
        };
        let mut text = String::new();
        for file in self.config_files(dir) {
            let (Ok(contents), Some(dir)) = (std::fs::read_to_string(&file), file.parent()) else {
                continue;
            };
            text.push_str(&format!(
                ":asciidoctorconfigdir: {}\n\n{}\n\n",
                dir.display(),
                contents.trim()
            ));
        }
        if text.is_empty() {
            return Vec::new();
        }
        let parse = asciidocrs_html::parse(
            &text,
            &Options {
                attributes: given.to_vec(),
                base_dir: Some(dir.to_path_buf()),
                path: Some(path.display().to_string()),
                safe: SafeMode::Unsafe,
                ..Options::default()
            },
        );
        let names: BTreeSet<String> = entry_names(&parse.syntax())
            .into_iter()
            .map(|n| asciidocrs_parser::attributes::stored_name(n.trim_matches('!')))
            .collect();
        let end = parse.source.len() + 1;
        names
            .into_iter()
            // those of the settings stay as they are
            .filter(|name| !given.iter().any(|(n, _)| n.trim_end_matches('!') == name))
            .map(|name| {
                let value = parse.attributes.get(&name, end).map(str::to_owned);
                (format!("{name}@"), value)
            })
            .collect()
    }

    /// The context of a document, with attributes of its own request.
    pub fn context(&self, path: Option<&Path>, given: &[Attribute]) -> Context {
        let mut attributes = self.attributes.clone();
        attributes.extend(given.iter().cloned());
        let mut resource = None;
        if let Some(path) = path {
            if let Some(catalog) = self.catalog()
                && let Some(component) = catalog.component_of(path)
            {
                attributes.extend(component.attributes.iter().cloned());
                if let Some(source) = catalog.resource(path) {
                    let mut set = |name: &str, value: &str| {
                        attributes.push((name.to_owned(), Some(value.to_owned())));
                    };
                    set("page-component-name", &source.component);
                    set("page-component-version", &source.version);
                    set("page-version", &source.version);
                    set("page-module", &source.module);
                    set("page-relative", &source.relative);
                    set(
                        "page-component-title",
                        component.title.as_deref().unwrap_or(&source.component),
                    );
                    resource = Some((source.clone(), catalog.clone()));
                }
            }
            let (soft, hard): (Vec<_>, Vec<_>) =
                attributes.into_iter().partition(|(n, _)| n.ends_with('@'));
            attributes = soft;
            attributes.extend(self.config_attributes(path, &hard));
            attributes.extend(hard);
        }
        Context {
            path: path.map(Path::to_path_buf),
            attributes,
            base_dir: None,
            resource,
        }
    }

    /// What the documents of the workspace define, by path; `open` has the text of those
    /// being edited.
    pub fn documents(&self, open: &HashMap<String, String>) -> Vec<(PathBuf, Rc<Defines>)> {
        let mut paths = BTreeSet::new();
        for folder in &self.folders {
            antora::walk(folder, &mut |file| {
                if is_asciidoc(file) {
                    paths.insert(file.to_path_buf());
                }
            });
        }
        let mut cache = self.documents.borrow_mut();
        cache.retain(|path, _| paths.contains(path));
        paths
            .into_iter()
            .filter_map(|path| {
                if let Some(text) = open.get(&path_to_uri(&path)) {
                    if let Some((None, defines)) = cache.get(&path)
                        && defines.text == *text
                    {
                        return Some((path, defines.clone()));
                    }
                    let defines = Rc::new(Defines::of(text.clone()));
                    cache.insert(path.clone(), (None, defines.clone()));
                    return Some((path, defines));
                }
                let modified = std::fs::metadata(&path).ok()?.modified().ok();
                if let Some((at, defines)) = cache.get(&path)
                    && at.is_some()
                    && *at == modified
                {
                    return Some((path, defines.clone()));
                }
                let defines = Rc::new(Defines::of(std::fs::read_to_string(&path).ok()?));
                cache.insert(path.clone(), (modified, defines.clone()));
                Some((path, defines))
            })
            .collect()
    }
}

impl Defines {
    fn of(text: String) -> Defines {
        let parse = parse_document(&text, Attributes::with_defaults());
        let titles = parse
            .syntax()
            .descendants()
            .filter(|n| matches!(n.kind(), DOCUMENT_TITLE | SECTION_TITLE))
            .map(|n| (crate::outline::title_text(&n), crate::outline::range(&n)))
            .collect();
        let ids = Catalog::ids(&parse);
        Defines { text, titles, ids }
    }
}

/// The names the attribute entries of a tree set or unset.
pub fn entry_names(root: &SyntaxNode) -> Vec<String> {
    root.descendants()
        .filter(|n| n.kind() == ATTRIBUTE_ENTRY)
        .filter_map(|e| {
            e.children_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .find(|t| t.kind() == ATTRIBUTE_NAME)
                .map(|t| t.text().to_owned())
        })
        .collect()
}

/// How a document is read and converted: its file, the attributes given to it, what it is for
/// Antora.
pub struct Context {
    pub path: Option<PathBuf>,
    pub attributes: Vec<Attribute>,
    /// The base directory, if it isn't the document's.
    pub base_dir: Option<PathBuf>,
    /// For an Antora document, what it is in its component, and the components.
    pub resource: Option<(antora::Resource, Rc<antora::Catalog>)>,
}

impl Context {
    /// The directory of the document.
    pub fn dir(&self) -> Option<&Path> {
        self.path.as_deref().and_then(Path::parent)
    }

    /// What an Antora resource id of the document names.
    pub fn antora(&self, id: &str, family: &str) -> Option<Target> {
        let (from, catalog) = self.resource.as_ref()?;
        catalog.resolve(id, from, family)
    }

    /// The file of an include target that is a resource id (`partial$x.adoc`), not a path.
    pub fn include(&self, target: &str) -> Option<PathBuf> {
        if !target.contains(['$', ':', '@']) {
            return None;
        }
        match self.antora(target, "page")? {
            Target::File(file) => Some(file),
            Target::Url(_) => None,
        }
    }

    pub fn options(&self, standalone: bool) -> Options {
        let mut attributes = self.attributes.clone();
        if let Some(base) = &self.base_dir {
            attributes.push(("docdir".to_owned(), Some(base.display().to_string())));
        }
        Options {
            standalone,
            attributes,
            base_dir: self
                .base_dir
                .clone()
                .or_else(|| self.dir().map(Path::to_path_buf))
                .or_else(|| std::env::current_dir().ok()),
            path: self.path.as_ref().map(|p| p.display().to_string()),
            // as the command lines, and the editors: a document includes files of the
            // directories next to its own
            safe: SafeMode::Unsafe,
        }
    }

    /// The document with its includes, as it is converted.
    pub fn parse(&self, text: &str, options: &Options) -> Parse {
        asciidocrs_html::parse_with(text, options, &|target| self.include(target))
    }

    /// The document with its includes, its places those of the source.
    pub fn read(&self, text: &str) -> Document {
        Document(self.parse(text, &self.options(true)))
    }

    /// The document alone, without its includes: the locations are those of the text.
    pub fn parse_alone(&self, text: &str) -> Parse {
        let mut attributes = Attributes::with_defaults();
        if let Some(path) = &self.path {
            let dir = path.parent().map(|d| d.to_string_lossy().into_owned());
            let name = path.file_stem().map(|n| n.to_string_lossy().into_owned());
            attributes.apply_api([("docdir", dir.as_deref()), ("docname", name.as_deref())]);
        }
        attributes.apply_api(
            self.attributes
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_deref())),
        );
        parse_document(text, attributes)
    }
}

/// A document with its includes, asked about places of its own source.
pub struct Document(pub Parse);

impl Document {
    /// The offset in the expanded text of an offset of the source.
    fn expanded(&self, offset: usize) -> usize {
        let mut at = offset;
        let mut covered = 0;
        for inclusion in &self.0.source_map.inclusions {
            let range = &inclusion.range;
            if range.start < covered || range.is_empty() {
                continue;
            }
            if range.start > at {
                break;
            }
            at += range.len();
            covered = range.end;
        }
        at
    }

    /// The attributes at an offset of the source.
    pub fn attributes(&self, offset: usize) -> Attributes {
        self.0.attributes.at(self.expanded(offset))
    }
}
