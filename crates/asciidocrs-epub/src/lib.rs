//! EPUB 3, following asciidoctor-epub3 (Ruby).
//!
//! `asciidocrs_html::html5::epub3` writes the XHTML documents; this crate packs them as
//! asciidoctor-epub3 and the gepub library do: the package document, the stylesheets, the
//! fonts, the covers, the front matter and the images.
//!
//! ```no_run
//! let epub = asciidocrs_epub::convert("= Title\n\nText.", &Default::default()).unwrap();
//! std::fs::write("doc.epub", epub.to_zip().unwrap()).unwrap();
//! ```

mod fonts;
mod package;

use std::io::Write;
use std::path::{Component, Path, PathBuf};

use asciidocrs_html::SafeMode;
use asciidocrs_html::html5::epub3::{self, Landmark, Publication};
use asciidocrs_parser::Attributes;

use package::{Item, Package};

/// What to convert, and how.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// How to parse the document. The attributes of the backend are added to it.
    pub parse: asciidocrs_html::Options,
}

/// A publication: its files.
#[derive(Debug, Clone)]
pub struct Epub {
    /// The files, by their paths in the archive, in its order.
    pub files: Vec<(String, Vec<u8>)>,
    /// What there was to say about the document: images not found, unknown references...
    pub warnings: Vec<String>,
    attributes: Attributes,
}

const STYLES: [(&str, &str); 5] = [
    ("epub3.scss", include_str!("../data/styles/epub3.scss")),
    (
        "epub3-css3-only.scss",
        include_str!("../data/styles/epub3-css3-only.scss"),
    ),
    (
        "epub3-fonts.scss",
        include_str!("../data/styles/epub3-fonts.scss"),
    ),
    ("_colors.scss", include_str!("../data/styles/_colors.scss")),
    ("_reset.scss", include_str!("../data/styles/_reset.scss")),
];
const AVATAR: &[u8] = include_bytes!("../data/images/default-avatar.jpg");
const HEADSHOT: &[u8] = include_bytes!("../data/images/default-headshot.jpg");
const APPLE_FONTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<display_options>
<platform name="*">
<option name="specified-fonts">true</option>
</platform>
</display_options>"#;
const CONTAINER: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
  <rootfiles>
    <rootfile full-path="EPUB/package.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#;

/// Converts a document to an EPUB 3 publication.
pub fn convert(src: &str, options: &Options) -> Result<Epub, String> {
    let mut parse_options = options.parse.clone();
    set_backend(&mut parse_options);
    let parse = asciidocrs_html::parse(src, &parse_options);
    convert_parsed(&parse, parse_options.safe)
}

/// Adds the attributes of the backend to the options to parse a document with; those already
/// there win.
pub fn set_backend(options: &mut asciidocrs_html::Options) {
    options.standalone = true;
    let given = std::mem::take(&mut options.attributes);
    options.set_backend("epub3");
    options.attributes.extend(given);
}

/// Converts a document parsed with the attributes of the backend ([`set_backend`]).
pub fn convert_parsed(parse: &asciidocrs_parser::Parse, safe: SafeMode) -> Result<Epub, String> {
    let mut builder = Builder::new(safe);
    let publication = epub3::convert(parse, |attributes, title| {
        builder.set_attributes(attributes);
        let mut landmarks = Vec::new();
        let mut add = |kind: &str, href: Option<String>, title: &str| {
            landmarks.extend(href.map(|href| Landmark {
                kind: kind.to_owned(),
                href,
                title: title.to_owned(),
            }));
        };
        add("cover", builder.cover("front-cover", title), "Front Cover");
        add("frontmatter", builder.front_matter(), "Front Matter");
        landmarks
    });
    builder.publication(&publication)?;
    Ok(builder.finish(&publication))
}

impl Epub {
    /// The `.epub` file.
    pub fn to_zip(&self) -> Result<Vec<u8>, String> {
        use zip::write::SimpleFileOptions;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        // the same archive for the same files
        let options = SimpleFileOptions::default()
            .last_modified_time(zip::DateTime::default())
            .unix_permissions(0o644);
        let error = |e: zip::result::ZipError| e.to_string();
        for (name, content) in &self.files {
            // `mimetype` can't be compressed
            let method = if name == "mimetype" {
                zip::CompressionMethod::Stored
            } else {
                zip::CompressionMethod::Deflated
            };
            zip.start_file(name.as_str(), options.compression_method(method))
                .map_err(error)?;
            zip.write_all(content).map_err(|e| e.to_string())?;
        }
        Ok(zip.finish().map_err(error)?.into_inner())
    }

    /// Writes the files in a directory (`ebook-extract`), which is emptied if it holds an
    /// extracted publication; another one that isn't empty is left alone.
    pub fn extract(&self, dir: &Path) -> Result<(), String> {
        let error = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
        let holds_something =
            std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some());
        if holds_something {
            let mimetype = std::fs::read(dir.join("mimetype")).unwrap_or_default();
            if mimetype != b"application/epub+zip" {
                return Err(format!(
                    "{}: not extracted there: the directory holds something else",
                    dir.display()
                ));
            }
            std::fs::remove_dir_all(dir).map_err(|e| error(dir, e))?;
        }
        for (name, content) in &self.files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| error(parent, e))?;
            }
            std::fs::write(&path, content).map_err(|e| error(&path, e))?;
        }
        Ok(())
    }

    /// A document attribute, as the header leaves it.
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes.get(name)
    }

    /// The text of a file of the publication.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.files
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, content)| std::str::from_utf8(content).ok())
    }
}

struct Builder {
    attributes: Attributes,
    safe: SafeMode,
    /// The directory of the document.
    dir: PathBuf,
    package: Package,
    warnings: Vec<String>,
}

impl Builder {
    fn new(safe: SafeMode) -> Self {
        Builder {
            attributes: Attributes::default(),
            safe,
            dir: PathBuf::from("."),
            package: Package::default(),
            warnings: Vec::new(),
        }
    }

    fn set_attributes(&mut self, attributes: &Attributes) {
        self.attributes = attributes.clone();
        if let Some(dir) = attributes.get("docdir").filter(|d| !d.is_empty()) {
            self.dir = PathBuf::from(dir);
        }
    }

    fn attr(&self, name: &str) -> Option<String> {
        self.attributes.get(name).map(str::to_owned)
    }

    /// `imagesdir` with a slash at its end, nothing for the directory of the document.
    fn imagesdir(&self) -> String {
        let dir = self.attr("imagesdir").unwrap_or_default();
        match dir.strip_suffix('/').unwrap_or(&dir) {
            "." | "" => String::new(),
            dir => format!("{dir}/"),
        }
    }

    /// Reads a file the document names. From the safe mode `safe` on, only those in the
    /// directory of the document, and none in the mode `secure`.
    fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        let full = self.dir.join(path);
        let error = |e: std::io::Error| format!("{}: {e}", path.display());
        if self.safe >= SafeMode::Safe {
            let file = full.canonicalize().map_err(error)?;
            let dir = self.dir.canonicalize().map_err(error)?;
            if self.safe >= SafeMode::Secure || !file.starts_with(dir) {
                return Err(format!(
                    "{}: not read in the safe mode {}",
                    path.display(),
                    self.safe.name()
                ));
            }
        }
        std::fs::read(&full).map_err(error)
    }

    /// `add_cover_page`: the page of a cover and its image. Returns the address of the page.
    fn cover(&mut self, name: &str, title: &str) -> Option<String> {
        let attribute = format!("{name}-image");
        let value = self.attr(&attribute)?;
        let imagesdir = self.imagesdir();
        let (mut path, mut size) = (value.clone(), None);
        // `image:cover.png[Alt,1050,1600]`
        if let Some((target, list)) = value
            .strip_prefix("image:")
            .and_then(|v| v.strip_suffix(']'))
            .map(|v| v.strip_prefix(':').unwrap_or(v))
            .and_then(|v| v.split_once('['))
        {
            if value.starts_with("image::") {
                self.warnings.push(format!(
                    "deprecated block macro syntax in the attribute {attribute}"
                ));
            }
            path = format!("{imagesdir}{target}");
            size = cover_size(list);
        }
        let content = match self.read(Path::new(&path)) {
            Ok(content) => content,
            Err(e) => {
                self.warnings
                    .push(format!("no cover from the attribute {attribute}: {e}"));
                return None;
            }
        };
        let extension = Path::new(&path)
            .extension()
            .map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
        if extension.eq_ignore_ascii_case(".pdf") {
            // (a cover for the PDF of the same document; Ruby writes a page that can't show it)
            self.warnings.push(format!(
                "no cover from the attribute {attribute}: a PDF file can't be shown in an EPUB"
            ));
            return None;
        }
        let image = inside(&format!("{imagesdir}jacket/{name}{extension}"));
        let mut item = Item::new(&image, content);
        // one image is the cover of the publication
        if name == "front-cover" {
            item.properties.push("cover-image");
        }
        self.package.add(item);
        let (width, height) = size.unwrap_or(("1050".to_owned(), "1600".to_owned()));
        let page = format!(
            r#"<?xml version='1.0' encoding='utf-8'?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="en" lang="en">
<head>
<title>{title}</title>
<style type="text/css">
@page {{
  margin: 0;
}}
html {{
  margin: 0 !important;
  padding: 0 !important;
}}
body {{
  margin: 0;
  padding: 0 !important;
  text-align: center;
}}
body > svg {{
  /* prevent bleed onto second page (removes descender space) */
  display: block;
}}
</style>
</head>
<body epub:type="cover"><svg version="1.1" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"
  width="100%" height="100%" viewBox="0 0 {width} {height}" preserveAspectRatio="xMidYMid meet">
<image width="{width}" height="{height}" xlink:href="{image}"/>
</svg></body>
</html>"#
        );
        let mut item = Item::new(&format!("{name}.xhtml"), page.into_bytes());
        item.id = Some(name.to_owned());
        item.properties = vec!["svg", "calibre:title-page"];
        let href = item.href.clone();
        self.package.add_in_order(item);
        Some(href)
    }

    /// `add_front_matter_page`: the pages written in HTML that come before the chapters:
    /// `front-matter.html`, or the `front-matter*.html` of `epub3-frontmatterdir`. Returns the
    /// address of the first.
    fn front_matter(&mut self) -> Option<String> {
        let mut files = Vec::new();
        if let Some(dir) = self.attr("epub3-frontmatterdir") {
            if let Ok(entries) = std::fs::read_dir(self.dir.join(&dir)) {
                files.extend(entries.flatten().filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    (name.starts_with("front-matter") && name.ends_with(".html"))
                        .then(|| Path::new(&dir).join(name))
                }));
                files.sort();
            }
            if files.is_empty() {
                self.warnings.push(format!(
                    "no front-matter*.html in {dir} (epub3-frontmatterdir)"
                ));
            }
        } else if self.dir.join("front-matter.html").is_file() {
            files.push(PathBuf::from("front-matter.html"));
        }
        let mut first = None;
        for file in files {
            let content = match self.read(&file) {
                Ok(content) => content,
                Err(e) => {
                    self.warnings.push(e);
                    continue;
                }
            };
            let text = String::from_utf8_lossy(&content).into_owned();
            let stem = file.file_stem().unwrap_or_default().to_string_lossy();
            let mut item = Item::new(&format!("{stem}.xhtml"), content);
            let images: Vec<&str> = text
                .split("<img src=\"")
                .skip(1)
                .filter_map(|rest| rest.split_once('"').map(|(src, _)| src))
                .collect();
            if images.iter().any(|i| i.ends_with(".svg")) {
                item.properties.push("svg");
            }
            first.get_or_insert_with(|| item.href.clone());
            self.package.add_in_order(item);
            for image in images {
                let path = file.parent().unwrap_or(Path::new("")).join(image);
                match self.read(&path) {
                    Ok(content) if is_inside(image) => self.package.add(Item::new(image, content)),
                    Ok(_) => self
                        .warnings
                        .push(format!("{image}: outside of the publication")),
                    Err(e) => self.warnings.push(e),
                }
            }
        }
        first
    }

    fn publication(&mut self, publication: &Publication) -> Result<(), String> {
        let mut nav = Item::new("nav.xhtml", publication.nav.clone().into_bytes());
        nav.id = Some("nav".to_owned());
        nav.properties.push("nav");
        self.package.add(nav);
        if let Some(toc) = &publication.toc {
            let mut toc = Item::new("toc.xhtml", toc.clone().into_bytes());
            toc.id = Some("toc".to_owned());
            self.package.add_in_order(toc);
        }
        for chapter in &publication.chapters {
            let mut item = Item::new(
                &format!("{}.xhtml", chapter.name),
                chapter.xhtml.clone().into_bytes(),
            );
            // the script that tells the stylesheet the reading system
            item.properties.push("scripted");
            for (property, on) in [
                ("svg", chapter.svg),
                ("mathml", chapter.mathml),
                ("remote-resources", chapter.remote),
            ] {
                if on {
                    item.properties.push(property);
                }
            }
            self.package.add_in_order(item);
        }
        self.cover("back-cover", &publication.title_xhtml);
        let identifier = self.attr("uuid").unwrap_or(publication.id.clone());
        let mut ncx = Item::new(
            "toc.ncx",
            publication
                .ncx
                .replacen("{identifier}", &package::escape(&identifier), 1)
                .into_bytes(),
        );
        ncx.id = Some("ncx".to_owned());
        self.package.add(ncx);

        for media in &publication.media {
            let mut item = Item::new(&media.href, Vec::new());
            item.media_type = package::media_type(&media.href, media.kind);
            if media.href == media.target && media.href.contains("://") {
                item.content = None;
            } else {
                // a space may be written `%20`
                let content = self.read(Path::new(&media.target)).or_else(|e| {
                    self.read(Path::new(&media.target.replace("%20", " ")))
                        .map_err(|_| e)
                });
                match content {
                    Ok(content) => item.content = Some(content),
                    Err(e) => {
                        self.warnings
                            .push(format!("media file not found or not readable: {e}"));
                        continue;
                    }
                }
            }
            self.package.add(item);
        }
        self.theme()?;
        if let Some(css) = &publication.highlighting {
            self.package
                .add(Item::new("shiki.css", css.clone().into_bytes()));
        }
        if self.attr("doctype").as_deref() != Some("book") {
            self.profiles();
        }
        Ok(())
    }

    /// `add_theme_assets`: the stylesheets, from `epub3-stylesdir` if it is set, and the fonts
    /// of the `scripts` of the document.
    fn theme(&mut self) -> Result<(), String> {
        let custom = self.attr("epub3-stylesdir").map(|dir| self.dir.join(dir));
        if custom.is_some() && self.safe >= SafeMode::Safe {
            let dir = self.attr("epub3-stylesdir").unwrap_or_default();
            self.read(&Path::new(&dir).join("epub3.scss"))
                .map_err(|e| format!("epub3-stylesdir: {e}"))?;
        }
        for name in ["epub3", "epub3-css3-only"] {
            let css = compile(&format!("{name}.scss"), custom.as_deref())?;
            self.package
                .add(Item::new(&format!("styles/{name}.css"), css.into_bytes()));
        }
        let mut css = compile("epub3-fonts.scss", None)?;
        let scripts = self.attr("scripts").unwrap_or("latin".to_owned());
        if scripts != "latin" {
            css = css.replace("-latin.ttf)", &format!("-{scripts}.ttf)"));
        }
        let mut paths: Vec<String> = Vec::new();
        for part in css.split("url(../").skip(1) {
            if let Some((path, _)) = part.split_once(')')
                && path.ends_with(".ttf")
                && !paths.iter().any(|p| p == path)
            {
                paths.push(path.to_owned());
            }
        }
        self.package
            .add(Item::new("styles/epub3-fonts.css", css.into_bytes()));
        for path in paths {
            let font = fonts::font(&path).ok_or_else(|| {
                format!(
                    "scripts={scripts}: expected latin, latin-ext, latin-cyrillic or multilingual"
                )
            })?;
            self.package.add(Item::new(&path, font.to_vec()));
        }
        Ok(())
    }

    /// `add_profile_images`: the pictures of the author of an article.
    fn profiles(&mut self) {
        let dir = self.imagesdir();
        for (kind, default) in [("avatars", AVATAR), ("headshots", HEADSHOT)] {
            let href = inside(&format!("{dir}{kind}/default.jpg"));
            self.package.add(Item::new(&href, default.to_vec()));
        }
        let Some(username) = self.attr("username") else {
            return;
        };
        for (kind, default) in [("avatars", Some(AVATAR)), ("headshots", None)] {
            let path = format!("{dir}{kind}/{username}.jpg");
            match (self.read(Path::new(&path)), default) {
                (Ok(content), _) => self.package.add(Item::new(&inside(&path), content)),
                (Err(e), Some(default)) => {
                    self.warnings
                        .push(format!("the default avatar for {username}: {e}"));
                    self.package
                        .add(Item::new(&inside(&path), default.to_vec()));
                }
                (Err(_), None) => {}
            }
        }
    }

    fn finish(mut self, publication: &Publication) -> Epub {
        let (opf, warnings) = self.package.opf(publication);
        self.warnings.extend(warnings);
        let mut files = vec![
            ("mimetype".to_owned(), b"application/epub+zip".to_vec()),
            (
                "META-INF/container.xml".to_owned(),
                CONTAINER.as_bytes().to_vec(),
            ),
            (
                "META-INF/com.apple.ibooks.display-options.xml".to_owned(),
                APPLE_FONTS.as_bytes().to_vec(),
            ),
            ("EPUB/package.opf".to_owned(), opf.into_bytes()),
        ];
        files.extend(self.package.into_files());
        // `mimetype` comes first
        files[1..].sort_by(|a, b| a.0.cmp(&b.0));
        let mut all = publication.warnings.clone();
        all.extend(self.warnings);
        Epub {
            files,
            warnings: all,
            attributes: publication.attributes.clone(),
        }
    }
}

/// The width and the height of a cover, from the attribute list of its macro, if it has both.
fn cover_size(list: &str) -> Option<(String, String)> {
    let (mut width, mut height, mut position) = (None, None, 0);
    for part in list.split(',').map(str::trim) {
        let unquoted = |v: &str| v.trim().trim_matches('"').to_owned();
        match part.split_once('=') {
            Some((name, value)) => match name.trim() {
                "width" => width = Some(unquoted(value)),
                "height" => height = Some(unquoted(value)),
                _ => {}
            },
            None => {
                position += 1;
                match position {
                    2 => width = Some(unquoted(part)),
                    3 => height = Some(unquoted(part)),
                    _ => {}
                }
            }
        }
    }
    // they go in the `viewBox`
    let number = |v: Option<String>| v.filter(|v| v.parse::<f64>().is_ok());
    number(width).zip(number(height))
}

/// Whether a path stays in the publication.
fn is_inside(path: &str) -> bool {
    Path::new(path)
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// A path in the publication for one that may be outside of it (`imagesdir`).
fn inside(path: &str) -> String {
    if is_inside(path) {
        return path.to_owned();
    }
    let parts: Vec<String> = Path::new(path)
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    format!("media/{}", parts.join("/"))
}

/// The stylesheets of the crate, as files for the compiler.
#[derive(Debug)]
struct Bundled;

impl grass::Fs for Bundled {
    fn is_dir(&self, _: &Path) -> bool {
        false
    }

    fn is_file(&self, path: &Path) -> bool {
        self.read(path).is_ok()
    }

    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        STYLES
            .iter()
            .find(|(name, _)| Path::new(name) == path)
            .map(|(_, text)| text.as_bytes().to_vec())
            .ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }
}

/// `load_css_file`: a stylesheet compiled from SCSS, of the crate or in `dir`.
fn compile(name: &str, dir: Option<&Path>) -> Result<String, String> {
    let options = grass::Options::default().style(grass::OutputStyle::Compressed);
    let css = match dir {
        None => grass::from_path(name, &options.fs(&Bundled)),
        Some(dir) => grass::from_path(dir.join(name), &options.load_path(dir)),
    };
    css.map_err(|e| format!("{name}: {e}"))
}
