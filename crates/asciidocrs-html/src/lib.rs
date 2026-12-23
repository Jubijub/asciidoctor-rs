//! Converts AsciiDoc to HTML 5, following Asciidoctor (Ruby)'s `html5` converter.
//!
//! The converter reads the semantic model of [`asciidocrs_parser::model`]; see
//! `docs/converters.adoc` for the architecture.
//!
//! ```
//! let html = asciidocrs_html::convert("Some *strong* text.", &asciidocrs_html::Options::default());
//! assert_eq!(html, "<div class=\"paragraph\">\n<p>Some <strong>strong</strong> text.</p>\n</div>");
//! ```

pub mod cli;
pub mod embed;
pub mod fetch;
pub mod highlight;
pub mod html5;
pub mod manpage;

use std::path::{Path, PathBuf};

use asciidocrs_parser::{Attributes, FsLoader, Includes, parse_document_with_includes};

/// How to convert a document.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Whether to output a whole HTML document (`<html>`, `<head>`, the header and footer),
    /// rather than the body content only (Asciidoctor's `standalone`, `-s` turning it off).
    pub standalone: bool,
    /// Attributes passed through the API (`-a name=value`): `Some` sets, `None` unsets. A
    /// name ending in `@` lets the document change it.
    pub attributes: Vec<(String, Option<String>)>,
    /// The directory includes resolve against (the document's); the current directory if
    /// `None`.
    pub base_dir: Option<PathBuf>,
    /// The name of the document, for messages (`<stdin>` if `None`).
    pub path: Option<String>,
    /// The safe mode: `safe` and above keep includes in the base directory. The API's
    /// default is `secure`, the CLI's `unsafe`; `safe` by default here.
    pub safe: SafeMode,
}

impl Options {
    /// `update_backend_attributes`: the attributes of a backend other than `html5`:
    /// `xhtml5`, `docbook5`, `epub3` or `manpage` (or an alias).
    pub fn set_backend(&mut self, backend: &str) {
        let (backend, base, filetype) = match backend {
            "xhtml5" | "xhtml" => {
                // the html5 converter in XML syntax
                self.attributes
                    .push(("htmlsyntax".to_owned(), Some("xml".to_owned())));
                self.attributes
                    .push(("backend".to_owned(), Some("html5".to_owned())));
                return;
            }
            "docbook5" | "docbook" => ("docbook5", "docbook", "xml"),
            "epub3" | "epub" => {
                self.set_epub_backend();
                return;
            }
            "manpage" => ("manpage", "manpage", "man"),
            _ => return,
        };
        let mut set = |name: String, value: Option<&str>| {
            self.attributes.push((name, value.map(str::to_owned)));
        };
        set("backend-html5".into(), None);
        set("backend-html5-doctype-article".into(), None);
        set("basebackend-html".into(), None);
        set("basebackend-html-doctype-article".into(), None);
        set("filetype-html".into(), None);
        set("htmlsyntax".into(), None);
        set("backend".into(), Some(backend));
        set(format!("backend-{backend}"), Some(""));
        set("basebackend".into(), Some(base));
        set(format!("basebackend-{base}"), Some(""));
        set("filetype".into(), Some(filetype));
        set(format!("filetype-{filetype}"), Some(""));
        // of the doctype a document has by default (`doctype` updates them)
        set(format!("backend-{backend}-doctype-article@"), Some(""));
        set(format!("basebackend-{base}-doctype-article@"), Some(""));
        if base == "docbook" {
            // on by default (`save_attributes`)
            set("toc@".into(), Some(""));
            set("sectnums@".into(), Some(""));
            set("outfilesuffix@".into(), Some(".xml"));
            // `DEFAULT_PAGE_WIDTHS`
            set("pagewidth@".into(), Some("425"));
        }
    }

    /// The attributes of the `epub3` backend, whose base is HTML in XML syntax
    /// (`Epub3::Converter#initialize`).
    fn set_epub_backend(&mut self) {
        for (name, value) in [
            ("backend-html5", None),
            ("backend-html5-doctype-article", None),
            ("filetype-html", None),
            ("backend", Some("epub3")),
            ("backend-epub3", Some("")),
            ("backend-epub3-doctype-article@", Some("")),
            ("basebackend", Some("html")),
            ("basebackend-html", Some("")),
            ("filetype", Some("epub")),
            ("filetype-epub", Some("")),
            ("htmlsyntax", Some("xml")),
            ("outfilesuffix@", Some(".epub")),
            ("ebook-format", Some("epub3")),
            ("ebook-format-epub3", Some("")),
            ("icons@", Some("font")),
            ("listing-caption@", Some("Listing")),
            // the chapters are named after the ids of their sections
            ("sectids", Some("")),
        ] {
            self.attributes
                .push((name.to_owned(), value.map(str::to_owned)));
        }
    }
}

/// Asciidoctor's safe modes (`Asciidoctor::SafeMode`), by level.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum SafeMode {
    Unsafe,
    #[default]
    Safe,
    Server,
    Secure,
}

impl SafeMode {
    /// The mode of a name (`-S`, `--safe-mode`).
    pub fn from_name(name: &str) -> Option<SafeMode> {
        Some(match name {
            "unsafe" => SafeMode::Unsafe,
            "safe" => SafeMode::Safe,
            "server" => SafeMode::Server,
            "secure" => SafeMode::Secure,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            SafeMode::Unsafe => "unsafe",
            SafeMode::Safe => "safe",
            SafeMode::Server => "server",
            SafeMode::Secure => "secure",
        }
    }

    pub fn level(self) -> u8 {
        match self {
            SafeMode::Unsafe => 0,
            SafeMode::Safe => 1,
            SafeMode::Server => 10,
            SafeMode::Secure => 20,
        }
    }
}

/// `Document#fill_datetime_attributes`: `localdate`, `localtime`, `localyear`,
/// `localdatetime` from now, and `docdate`, `doctime`, `docyear`, `docdatetime` from the
/// modification time of the input (or now), in the local time zone; both from
/// `SOURCE_DATE_EPOCH` (in UTC) if it is set. The API's values win; the document may set them.
fn datetime_attributes(
    attributes: &mut Attributes,
    mtime: Option<std::time::SystemTime>,
    api: &[(String, Option<String>)],
) {
    use jiff::{Timestamp, Zoned, tz::TimeZone};
    let given = |name: &str| {
        api.iter()
            .any(|(k, _)| k.trim_end_matches(['@', '!']) == name)
    };
    let epoch = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .and_then(|s| Timestamp::from_second(s).ok())
        .map(|t| t.to_zoned(TimeZone::UTC));
    let now = epoch.clone().unwrap_or_else(Zoned::now);
    let input = epoch.clone().unwrap_or_else(|| {
        mtime
            .and_then(|m| Timestamp::try_from(m).ok())
            .map_or_else(|| now.clone(), |t| t.to_zoned(TimeZone::system()))
    });
    let time = |z: &Zoned| {
        let offset = if z.offset().seconds() == 0 {
            "UTC".to_owned()
        } else {
            z.strftime("%z").to_string()
        };
        format!("{} {offset}", z.strftime("%T"))
    };
    let mut set = |name: &str, value: String| {
        if !given(name) {
            attributes.apply_api([(format!("{name}@").as_str(), Some(value.as_str()))]);
        }
    };
    for (prefix, z) in [("local", &now), ("doc", &input)] {
        let date = z.strftime("%F").to_string();
        let time = time(z);
        set(&format!("{prefix}year"), z.year().to_string());
        set(&format!("{prefix}datetime"), format!("{date} {time}"));
        set(&format!("{prefix}date"), date);
        set(&format!("{prefix}time"), time);
    }
}

/// Converts an AsciiDoc document to HTML.
pub fn convert(src: &str, options: &Options) -> String {
    html5::convert(&parse(src, options), options.standalone)
}

/// `Asciidoctor.convert`'s copy of the stylesheet next to a document written to `outdir`
/// with `linkcss` and `copycss` (below the `secure` mode): the default stylesheet as
/// `asciidoctor.css`, or the document's own (`stylesheet`, read from `copycss` when it names a
/// file), into `stylesdir` under `outdir`.
pub fn copy_stylesheet(
    parse: &asciidocrs_parser::Parse,
    options: &Options,
    outdir: &Path,
) -> std::io::Result<()> {
    let end = parse.source.len() + 1;
    let attr = |name: &str| parse.attributes.get(name, end);
    let uriish = |s: &str| s.contains("://");
    if options.safe >= SafeMode::Secure || attr("linkcss").is_none() {
        return Ok(());
    }
    let Some(copycss) = attr("copycss") else {
        return Ok(());
    };
    let stylesdir = attr("stylesdir").unwrap_or_default();
    if uriish(stylesdir) {
        return Ok(());
    }
    let Some(stylesheet) = attr("stylesheet") else {
        return Ok(());
    };
    let out = outdir.join(stylesdir);
    if matches!(stylesheet, "" | "DEFAULT") {
        std::fs::create_dir_all(&out)?;
        return std::fs::write(
            out.join("asciidoctor.css"),
            html5::DEFAULT_STYLESHEET.trim_end(),
        );
    }
    if uriish(stylesheet) {
        return Ok(());
    }
    let docdir = options
        .base_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("."));
    let source = docdir.join(if copycss.is_empty() {
        stylesheet
    } else {
        copycss
    });
    let dest = out.join(stylesheet);
    if source.canonicalize().ok() == dest.canonicalize().ok() {
        return Ok(());
    }
    match std::fs::read(&source) {
        Ok(data) => {
            if let Some(dir) = dest.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(dest, data)
        }
        Err(_) => {
            if !dest.is_file() {
                eprintln!(
                    "asciidoctor: WARNING: stylesheet does not exist or cannot be read: {}",
                    source.display()
                );
            }
            Ok(())
        }
    }
}

/// Parses a document with the attributes the options give (the API's, the document's file,
/// dates), its includes resolved: what a converter converts.
pub fn parse(src: &str, options: &Options) -> asciidocrs_parser::Parse {
    parse_with(src, options, &|_| None)
}

/// The includes `resolve` finds a file for (whatever the safe mode: Antora's resource ids),
/// the others as the file system has them.
struct Resolving<'a> {
    fs: FsLoader,
    resolve: &'a dyn Fn(&str) -> Option<PathBuf>,
}

impl asciidocrs_parser::include::Loader for Resolving<'_> {
    fn fs(&self) -> Option<&FsLoader> {
        Some(&self.fs)
    }

    fn load(
        &self,
        dir: &str,
        target: &str,
    ) -> Result<asciidocrs_parser::include::Loaded, asciidocrs_parser::include::LoadError> {
        match (self.resolve)(target) {
            Some(file) => FsLoader {
                base_dir: self.fs.base_dir.clone(),
                jail: false,
            }
            .load(".", &file.to_string_lossy()),
            None => self.fs.load(dir, target),
        }
    }

    fn load_uri(
        &self,
        uri: &str,
    ) -> Result<asciidocrs_parser::include::Loaded, asciidocrs_parser::include::LoadError> {
        match fetch::fetch(uri) {
            Ok(fetched) => Ok(asciidocrs_parser::include::Loaded::new(
                uri.to_owned(),
                uri.to_owned(),
                fetched.bytes,
            )),
            Err(_) => Err(asciidocrs_parser::include::LoadError::Unreadable(
                uri.to_owned(),
            )),
        }
    }
}

/// [`parse`], with `resolve` giving the file of the include targets it knows.
pub fn parse_with(
    src: &str,
    options: &Options,
    resolve: &dyn Fn(&str) -> Option<PathBuf>,
) -> asciidocrs_parser::Parse {
    let mut attributes = Attributes::with_defaults();
    // what `Document#initialize` sets for the API's `standalone` option
    let mode: Vec<(&str, Option<&str>)> = if options.standalone {
        vec![("embedded", None)]
    } else {
        vec![("embedded", Some(""))]
    };
    attributes.apply_api(mode);
    if options.standalone {
        // defaults the document can change (`Document#initialize`)
        attributes.apply_api([
            // the document may set it
            ("notitle@", None),
            ("copycss@", Some("")),
            ("iconfont-remote@", Some("")),
            ("stylesheet@", Some("")),
            ("webfonts@", Some("")),
        ]);
    }
    if !options.standalone {
        // `notitle` is set unless the API sets `showtitle`, but the document can change it
        attributes.apply_api([("notitle@", Some(""))]);
    }
    if let Some(path) = &options.path {
        // what `Asciidoctor.load_file` sets
        let file = std::path::Path::new(path);
        let docname = file.file_stem().map(|s| s.to_string_lossy().into_owned());
        let suffix = file
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let docfile = file
            .canonicalize()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.clone());
        let docdir = std::path::Path::new(&docfile)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        attributes.apply_api([
            ("docfile", Some(docfile.as_str())),
            ("docdir", Some(docdir.as_str())),
            ("docname", docname.as_deref()),
            ("docfilesuffix", Some(suffix.as_str())),
        ]);
    }
    let mtime = options
        .path
        .as_deref()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok());
    datetime_attributes(&mut attributes, mtime, &options.attributes);
    attributes.apply_api(
        options
            .attributes
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_deref())),
    );
    // set before the document is read: its `imagesdir` doesn't change it
    let images = options
        .attributes
        .iter()
        .find(|(k, _)| k.trim_end_matches('@') == "imagesdir")
        .and_then(|(_, v)| v.as_deref())
        .unwrap_or("./images");
    if !options
        .attributes
        .iter()
        .any(|(k, _)| k.trim_end_matches(['@', '!']) == "iconsdir")
    {
        attributes.apply_api([("iconsdir@", Some(format!("{images}/icons").as_str()))]);
    }
    let base_dir = options
        .base_dir
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    if options.path.is_none() {
        // a document from a string is in the base directory (`docdir`)
        let docdir = base_dir.to_string_lossy().into_owned();
        attributes.apply_api([("docdir", Some(docdir.as_str()))]);
    }
    if options.safe != SafeMode::Safe {
        // `safe-mode-name`, `safe-mode-level` and `safe-mode-<name>` (the defaults are safe's)
        let flag = format!("safe-mode-{}", options.safe.name());
        let level = options.safe.level().to_string();
        attributes.apply_api([
            ("safe-mode-safe", None),
            (flag.as_str(), Some("")),
            ("safe-mode-name", Some(options.safe.name())),
            ("safe-mode-level", Some(level.as_str())),
        ]);
    }
    let loader = Resolving {
        fs: FsLoader {
            base_dir,
            jail: options.safe >= SafeMode::Safe,
        },
        resolve,
    };
    let includes = Includes {
        loader: &loader,
        dir: ".".to_owned(),
        // Asciidoctor names the document by its path from the base directory
        path: options
            .path
            .as_deref()
            .and_then(|p| std::path::Path::new(p).file_name())
            .map_or_else(
                || "<stdin>".to_owned(),
                |n| n.to_string_lossy().into_owned(),
            ),
    };
    parse_document_with_includes(src, attributes, &includes)
}

/// `--list-shiki-themes` of the commands: `attributes` are those of the command line, for
/// `shiki-themesdir`.
pub fn print_shiki_themes(attributes: &[String]) -> std::process::ExitCode {
    use std::io::Write;
    let themesdir = attributes
        .iter()
        .filter_map(|a| a.strip_prefix("shiki-themesdir="))
        .next_back();
    match highlight::themes::list(themesdir) {
        Ok(list) => {
            // a reader that stops early (`| head`) is no error
            let _ = std::io::stdout().write_all(list.as_bytes());
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("asciidocrs: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// An attribute of the command line (`-a`): `NAME`, `NAME=VALUE`, or `NAME!` or `!NAME` to
/// unset it, `@` at the end letting the document change it (as Asciidoctor's CLI and API
/// take it).
pub fn attribute_arg(arg: &str) -> (String, Option<String>) {
    match arg.split_once('=') {
        Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
        None if arg.ends_with('!') || arg.ends_with("!@") => (arg.to_owned(), None),
        None if arg.starts_with('!') && arg.len() > 1 => {
            let soft = if arg.ends_with('@') { "@" } else { "" };
            (format!("{}!{soft}", arg[1..].trim_end_matches('@')), None)
        }
        None => (arg.to_owned(), Some(String::new())),
    }
}
