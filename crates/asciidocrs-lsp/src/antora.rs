//! Antora: the components of the workspace (`antora.yml`), their files, and what the resource
//! ids of a page (`version@component:module:family$relative`) name. The pages of components
//! that aren't in the workspace come from a site manifest (Antora Atlas's
//! `site-manifest.json`), as URLs.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use saphyr::{LoadableYamlNode, ScalarOwned, YamlOwned};
use serde_json::Value;

/// A version of a component: what an `antora.yml` describes.
#[derive(Debug, Clone)]
pub struct Component {
    pub name: String,
    /// Empty for a component without versions.
    pub version: String,
    pub title: Option<String>,
    /// The directory of its `antora.yml`.
    pub root: PathBuf,
    /// `asciidoc.attributes`, as the API takes them.
    pub attributes: Vec<(String, Option<String>)>,
}

/// A file of a component.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Resource {
    pub component: String,
    pub version: String,
    pub module: String,
    pub family: &'static str,
    /// Its path in the directory of its family.
    pub relative: String,
}

/// Where a resource id leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    File(PathBuf),
    /// A page of the site manifest.
    Url(String),
}

/// A page the site manifest lists.
struct Remote {
    resource: Resource,
    url: String,
}

#[derive(Default)]
pub struct Catalog {
    pub components: Vec<Component>,
    files: Vec<(Resource, PathBuf)>,
    index: HashMap<Resource, usize>,
    by_path: HashMap<PathBuf, usize>,
    remote: Vec<Remote>,
    /// The latest version of each component of the site manifest.
    remote_latest: HashMap<String, String>,
}

const FAMILIES: [&str; 5] = ["page", "partial", "example", "image", "attachment"];

/// The files under a directory, without hidden directories, `node_modules` and symbolic
/// links to directories.
pub fn walk(dir: &Path, keep: &mut dyn FnMut(&Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if !name.to_string_lossy().starts_with('.') && name != "node_modules" {
                walk(&entry.path(), keep);
            }
        } else if entry.path().is_file() {
            keep(&entry.path());
        }
    }
}

fn scalar(yaml: &YamlOwned) -> Option<String> {
    match yaml {
        YamlOwned::Value(ScalarOwned::String(s)) => Some(s.clone()),
        YamlOwned::Value(ScalarOwned::Integer(i)) => Some(i.to_string()),
        YamlOwned::Value(ScalarOwned::FloatingPoint(f)) => {
            // `version: 2.0` keeps its decimal
            let f = f.into_inner();
            Some(if f.fract() == 0.0 {
                format!("{f:.1}")
            } else {
                f.to_string()
            })
        }
        YamlOwned::Value(ScalarOwned::Boolean(true)) => Some(String::new()),
        _ => None,
    }
}

fn entries(yaml: &YamlOwned) -> Vec<(String, &YamlOwned)> {
    match yaml {
        YamlOwned::Mapping(map) => map
            .iter()
            .filter_map(|(k, v)| scalar(k).map(|k| (k, v)))
            .collect(),
        _ => Vec::new(),
    }
}

/// The component an `antora.yml` describes; `None` without a name.
fn component(file: &Path) -> Option<Component> {
    let text = std::fs::read_to_string(file).ok()?;
    let docs = YamlOwned::load_from_str(&text).ok()?;
    let mut out = Component {
        name: String::new(),
        version: String::new(),
        title: None,
        root: file.parent()?.to_path_buf(),
        attributes: Vec::new(),
    };
    for (key, value) in entries(docs.first()?) {
        match key.as_str() {
            "name" => out.name = scalar(value)?,
            // no version (`~`), or one Antora takes from the git reference (`true`)
            "version" => out.version = scalar(value).unwrap_or_default(),
            "title" => out.title = scalar(value),
            "asciidoc" => {
                for (key, value) in entries(value) {
                    if key != "attributes" {
                        continue;
                    }
                    for (name, value) in entries(value) {
                        // a value ending in `@` lets the page change it
                        let (name, value) = match scalar(value) {
                            Some(v) if v.len() > 1 && v.ends_with('@') => {
                                (format!("{name}@"), Some(v[..v.len() - 1].to_owned()))
                            }
                            value => (name, value),
                        };
                        out.attributes.push((name, value));
                    }
                }
            }
            _ => {}
        }
    }
    (!out.name.is_empty()).then_some(out)
}

/// The module, family and relative path of a file of a component, from its path in it.
fn classify(path: &str) -> Option<(String, &'static str, String)> {
    let mut parts = path.splitn(4, '/');
    if parts.next() != Some("modules") {
        return None;
    }
    let module = parts.next()?.to_owned();
    let family = parts.next()?;
    let rest = parts.next()?;
    let (family, relative) = match family {
        "pages" => match rest.strip_prefix("_partials/") {
            Some(rest) => ("partial", rest),
            None => ("page", rest),
        },
        "partials" => ("partial", rest),
        "examples" => ("example", rest),
        "images" => ("image", rest),
        "attachments" => ("attachment", rest),
        "assets" => match rest.split_once('/')? {
            ("images", rest) => ("image", rest),
            ("attachments", rest) => ("attachment", rest),
            _ => return None,
        },
        _ => return None,
    };
    Some((module, family, relative.to_owned()))
}

/// The order of versions: numbers compared as such, no version after any other.
fn compare_versions(a: &str, b: &str) -> Ordering {
    if a.is_empty() || b.is_empty() {
        return a.is_empty().cmp(&b.is_empty());
    }
    let split = |s: &str| -> Vec<Result<u64, String>> {
        s.trim_start_matches('v')
            .split(['.', '-'])
            .map(|p| p.parse::<u64>().map_err(|_| p.to_owned()))
            .collect()
    };
    let (a, b) = (split(a), split(b));
    for k in 0..a.len().max(b.len()) {
        let order = match (a.get(k), b.get(k)) {
            (Some(Ok(x)), Some(Ok(y))) => x.cmp(y),
            (Some(Err(x)), Some(Err(y))) => x.cmp(y),
            // `2.0-beta` is before `2.0`, `2.0` before `2.0.1`
            (Some(Err(_)), _) => Ordering::Less,
            (_, Some(Err(_))) => Ordering::Greater,
            (Some(_), None) => Ordering::Greater,
            (None, Some(_)) => Ordering::Less,
            (None, None) => Ordering::Equal,
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

/// The parts of a resource id: version, component, module, family, relative path.
struct Id<'a> {
    version: Option<&'a str>,
    component: Option<&'a str>,
    module: Option<&'a str>,
    family: Option<&'a str>,
    relative: &'a str,
}

fn split_id(id: &str) -> Option<Id<'_>> {
    let (coordinates, rest) = match id.rsplit_once(':') {
        Some((c, r)) => (Some(c), r),
        None => (None, id),
    };
    let (coordinates, version, rest) = match (coordinates, rest) {
        (Some(c), rest) => match c.split_once('@') {
            Some((v, c)) => (Some(c), Some(v), rest),
            None => (Some(c), None, rest),
        },
        // `version@page.adoc`
        (None, rest) => match rest.split_once('@') {
            Some((v, r)) => (None, Some(v), r),
            None => (None, None, rest),
        },
    };
    let (component, module) = match coordinates {
        None => (None, None),
        Some(c) => match c.split_once(':') {
            Some((component, module)) => (Some(component), Some(module)),
            None => (None, Some(c)),
        },
    };
    let (family, relative) = match rest.split_once('$') {
        Some((f, r)) => (Some(f), r),
        None => (None, rest),
    };
    if relative.is_empty() || component == Some("") {
        return None;
    }
    Some(Id {
        version,
        component,
        module,
        family,
        relative,
    })
}

impl Catalog {
    /// The components of the workspace folders, and the pages of a site manifest.
    pub fn build(folders: &[PathBuf], manifest: Option<&Path>) -> Catalog {
        let mut catalog = Catalog::default();
        let mut configs = Vec::new();
        for folder in folders {
            walk(folder, &mut |file| {
                if file.file_name().is_some_and(|n| n == "antora.yml") {
                    configs.push(file.to_path_buf());
                }
            });
        }
        configs.sort();
        configs.dedup();
        for component in configs.iter().filter_map(|c| component(c)) {
            let mut files = Vec::new();
            walk(&component.root.join("modules"), &mut |file| {
                files.push(file.to_path_buf());
            });
            for file in files {
                let Ok(path) = file.strip_prefix(&component.root) else {
                    continue;
                };
                let path = path.to_string_lossy().replace('\\', "/");
                let Some((module, family, relative)) = classify(&path) else {
                    continue;
                };
                let resource = Resource {
                    component: component.name.clone(),
                    version: component.version.clone(),
                    module,
                    family,
                    relative,
                };
                let at = catalog.files.len();
                catalog.by_path.insert(file.clone(), at);
                // a component version may be in several places: the first file wins
                catalog.index.entry(resource.clone()).or_insert(at);
                catalog.files.push((resource, file));
            }
            catalog.components.push(component);
        }
        if let Some(manifest) = manifest {
            catalog.read_manifest(manifest);
        }
        catalog
    }

    fn read_manifest(&mut self, file: &Path) {
        let Some(manifest) = std::fs::read_to_string(file)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            return;
        };
        let site = manifest["url"]
            .as_str()
            .unwrap_or("")
            .trim_end_matches('/')
            .to_owned();
        for (name, component) in manifest["components"].as_object().into_iter().flatten() {
            if let Some(latest) = component["latest"].as_str() {
                self.remote_latest.insert(name.clone(), latest.to_owned());
            }
            for (version, described) in component["versions"].as_object().into_iter().flatten() {
                // a component version of the workspace is fresher than the manifest
                if self
                    .components
                    .iter()
                    .any(|c| c.name == *name && c.version == *version)
                {
                    continue;
                }
                for page in described["pages"].as_array().into_iter().flatten() {
                    let (Some(path), Some(url)) = (page["path"].as_str(), page["url"].as_str())
                    else {
                        continue;
                    };
                    self.remote.push(Remote {
                        resource: Resource {
                            component: name.clone(),
                            version: version.clone(),
                            module: page["module"].as_str().unwrap_or("ROOT").to_owned(),
                            family: "page",
                            relative: path.to_owned(),
                        },
                        url: if url.contains("://") {
                            url.to_owned()
                        } else {
                            format!("{site}{url}")
                        },
                    });
                }
            }
        }
    }

    /// The component version whose directory a file is in: that of the nearest `antora.yml`.
    pub fn component_of(&self, path: &Path) -> Option<&Component> {
        self.components
            .iter()
            .filter(|c| path.starts_with(&c.root))
            .max_by_key(|c| c.root.components().count())
    }

    /// What a file is in its component.
    pub fn resource(&self, path: &Path) -> Option<&Resource> {
        self.by_path.get(path).map(|&k| &self.files[k].0)
    }

    /// The files and the pages of the site manifest, of some families.
    pub fn resources<'a>(
        &'a self,
        families: &'a [&'a str],
    ) -> impl Iterator<Item = &'a Resource> + 'a {
        self.files
            .iter()
            .map(|(r, _)| r)
            .chain(self.remote.iter().map(|r| &r.resource))
            .filter(move |r| families.contains(&r.family))
    }

    /// What a resource id names for a page: `family` unless the id has one.
    pub fn resolve(&self, id: &str, from: &Resource, family: &str) -> Option<Target> {
        let parts = split_id(id)?;
        let family = parts.family.unwrap_or(family);
        let family = FAMILIES.into_iter().find(|f| *f == family)?;
        let component = parts.component.unwrap_or(&from.component).to_owned();
        let version = match parts.version {
            Some("_") => String::new(),
            Some(v) => v.to_owned(),
            // the version of the page, unless the id names a component: its latest
            None if parts.component.is_none_or(|c| c == from.component) => from.version.clone(),
            None => self
                .components
                .iter()
                .filter(|c| c.name == component)
                .map(|c| c.version.as_str())
                .max_by(|a, b| compare_versions(a, b))
                .map(str::to_owned)
                .or_else(|| self.remote_latest.get(&component).cloned())?,
        };
        let module = match parts.module {
            Some("") => "ROOT",
            Some(m) => m,
            None if parts.component.is_some() => "ROOT",
            None => &from.module,
        };
        // `./x` is relative to the page
        let relative = match parts.relative.strip_prefix("./") {
            Some(rest) => match from.relative.rsplit_once('/') {
                Some((dir, _)) => format!("{dir}/{rest}"),
                None => rest.to_owned(),
            },
            None => parts.relative.to_owned(),
        };
        let mut resource = Resource {
            component,
            version,
            module: module.to_owned(),
            family,
            relative,
        };
        if family == "page" && !resource.relative.contains('.') {
            resource.relative.push_str(".adoc");
        }
        if let Some(&k) = self.index.get(&resource) {
            return Some(Target::File(self.files[k].1.clone()));
        }
        self.remote
            .iter()
            .find(|r| r.resource == resource)
            .map(|r| Target::Url(r.url.clone()))
    }
}

/// The ids that name a resource for a page, from the shortest to the whole one: `x.png`,
/// `module:x.png`, `component:module:x.png`, `version@component:module:x.png`.
pub fn ids(target: &Resource, from: &Resource, family: &str) -> Vec<String> {
    let prefix = if target.family == family {
        String::new()
    } else {
        format!("{}$", target.family)
    };
    let relative = format!("{prefix}{}", target.relative);
    let module = if target.module == "ROOT" {
        ""
    } else {
        &target.module
    };
    let near = target.component == from.component && target.version == from.version;
    let mut out = Vec::new();
    if near && target.module == from.module {
        out.push(relative.clone());
    }
    if near && (target.module != from.module || !module.is_empty()) {
        out.push(format!("{module}:{relative}"));
    }
    out.push(format!("{}:{module}:{relative}", target.component));
    if !target.version.is_empty() {
        out.push(format!(
            "{}@{}:{module}:{relative}",
            target.version, target.component
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_ids() {
        assert_eq!(compare_versions("2.10", "2.9"), Ordering::Greater);
        assert_eq!(compare_versions("2.0-beta", "2.0"), Ordering::Less);
        assert_eq!(compare_versions("", "2.0"), Ordering::Greater);
        let id = split_id("2.0@cli:commands:partial$a/b.adoc").unwrap();
        assert_eq!(
            (id.version, id.component, id.module, id.family, id.relative),
            (
                Some("2.0"),
                Some("cli"),
                Some("commands"),
                Some("partial"),
                "a/b.adoc"
            )
        );
        let id = split_id("cli::x.adoc").unwrap();
        assert_eq!((id.component, id.module), (Some("cli"), Some("")));
        let target = Resource {
            component: "cli".into(),
            version: "2.0".into(),
            module: "commands".into(),
            family: "image",
            relative: "s.png".into(),
        };
        assert_eq!(
            ids(&target, &target.clone(), "image"),
            [
                "s.png",
                "commands:s.png",
                "cli:commands:s.png",
                "2.0@cli:commands:s.png"
            ]
        );
    }
}
