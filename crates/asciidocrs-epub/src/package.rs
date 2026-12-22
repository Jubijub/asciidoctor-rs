//! The package document (`package.opf`), as gepub writes it.

use std::collections::HashSet;

use asciidocrs_html::html5::epub3::Publication;
use asciidocrs_parser::Attributes;

/// A file of the publication.
#[derive(Debug, Clone)]
pub struct Item {
    /// Its address from the package document.
    pub href: String,
    /// Its id, made from its name if `None`.
    pub id: Option<String>,
    /// `None` for one on the web.
    pub content: Option<Vec<u8>>,
    pub media_type: String,
    pub properties: Vec<&'static str>,
}

impl Item {
    pub fn new(href: &str, content: Vec<u8>) -> Self {
        Item {
            href: href.to_owned(),
            id: None,
            content: Some(content),
            media_type: media_type(href, ""),
            properties: Vec::new(),
        }
    }
}

/// The type of a file, by its extension; `kind` (`image`, `audio`, `video`) chooses for the
/// extensions that have several.
pub fn media_type(href: &str, kind: &str) -> String {
    let path = href.split(['?', '#']).next().unwrap_or_default();
    let name = path.rsplit('/').next().unwrap_or_default();
    let extension = name.rsplit_once('.').map_or("", |(_, e)| e);
    match (extension.to_ascii_lowercase().as_str(), kind) {
        ("xhtml" | "html", _) => "application/xhtml+xml",
        ("css", _) => "text/css",
        ("js", _) => "text/javascript",
        ("ncx", _) => "application/x-dtbncx+xml",
        ("ttf" | "otf", _) => "application/vnd.ms-opentype",
        ("jpg" | "jpeg", _) => "image/jpeg",
        ("png", _) => "image/png",
        ("gif", _) => "image/gif",
        ("svg", _) => "image/svg+xml",
        ("webp", _) => "image/webp",
        ("avif", _) => "image/avif",
        ("bmp", _) => "image/bmp",
        ("tif" | "tiff", _) => "image/tiff",
        ("mp3", _) => "audio/mpeg",
        ("m4a" | "aac", _) | ("mp4", "audio") => "audio/mp4",
        ("wav", _) => "audio/x-wav",
        ("flac", _) => "audio/flac",
        ("opus" | "oga", _) | ("ogg", "" | "audio") => "audio/ogg",
        ("mp4" | "m4v", _) => "video/mp4",
        ("ogv" | "ogg", _) => "video/ogg",
        ("webm", "audio") => "audio/webm",
        ("webm", _) => "video/webm",
        ("mov", _) => "video/quicktime",
        ("mpg" | "mpeg", _) => "video/mpeg",
        ("avi", _) => "video/x-msvideo",
        _ => "application/octet-stream",
    }
    .to_owned()
}

/// Text for XML.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The files of the publication, and those to read, in order.
#[derive(Debug, Default)]
pub struct Package {
    items: Vec<Item>,
    spine: Vec<String>,
}

impl Package {
    /// Adds a file, unless there is one at its address.
    pub fn add(&mut self, item: Item) {
        if !self.items.iter().any(|i| i.href == item.href) {
            self.items.push(item);
        }
    }

    /// Adds a document to read after those before.
    pub fn add_in_order(&mut self, item: Item) {
        self.spine.push(item.href.clone());
        self.add(item);
    }

    /// The files, by their paths in the archive.
    pub fn into_files(self) -> Vec<(String, Vec<u8>)> {
        self.items
            .into_iter()
            .filter_map(|i| Some((format!("EPUB/{}", i.href.replace("%20", " ")), i.content?)))
            .collect()
    }

    /// Gives an id to every item: `item_` and its name, as gepub does, without what an id
    /// can't have, and one of its own.
    fn ids(&mut self) {
        let mut used: HashSet<String> = self.items.iter().filter_map(|i| i.id.clone()).collect();
        for item in self.items.iter_mut().filter(|i| i.id.is_none()) {
            let name = item.href.rsplit('/').next().unwrap_or_default();
            let base: String = format!("item_{name}")
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let mut id = base.clone();
            let mut n = 0;
            while !used.insert(id.clone()) {
                n += 1;
                id = format!("{base}_{n}");
            }
            item.id = Some(id);
        }
    }

    /// The package document, and what there is to say about its metadata.
    pub fn opf(&mut self, publication: &Publication) -> (String, Vec<String>) {
        self.ids();
        let attributes = &publication.attributes;
        let mut warnings = Vec::new();
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"pub-identifier\"",
        );
        if self
            .items
            .iter()
            .any(|i| i.properties.contains(&"calibre:title-page"))
        {
            out.push_str(" prefix=\"calibre: https://calibre-ebook.com\"");
        }
        out.push_str(
            ">\n  <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:opf=\"http://www.idpf.org/2007/opf\">\n",
        );
        for line in metadata(publication, attributes, &mut warnings) {
            out.push_str(&format!("    {line}\n"));
        }
        if let Some(cover) = self
            .items
            .iter()
            .find(|i| i.properties.contains(&"cover-image"))
        {
            // for the readers of EPUB 2
            out.push_str(&format!(
                "    <meta name=\"cover\" content=\"{}\"/>\n",
                cover.id.as_deref().unwrap_or_default()
            ));
        }
        out.push_str("  </metadata>\n  <manifest>\n");
        for item in &self.items {
            let properties = if item.properties.is_empty() {
                String::new()
            } else {
                format!(" properties=\"{}\"", item.properties.join(" "))
            };
            out.push_str(&format!(
                "    <item id=\"{}\" href=\"{}\" media-type=\"{}\"{properties}/>\n",
                item.id.as_deref().unwrap_or_default(),
                escape(&item.href),
                item.media_type
            ));
        }
        out.push_str("  </manifest>\n  <spine toc=\"ncx\">\n");
        for href in &self.spine {
            let id = self
                .items
                .iter()
                .find(|i| i.href == *href)
                .and_then(|i| i.id.as_deref())
                .unwrap_or_default();
            out.push_str(&format!("    <itemref idref=\"{id}\"/>\n"));
        }
        out.push_str("  </spine>\n</package>\n");
        (out, warnings)
    }
}

/// The lines of the metadata.
fn metadata(
    publication: &Publication,
    attributes: &Attributes,
    warnings: &mut Vec<String>,
) -> Vec<String> {
    let attr = |name: &str| attributes.get(name).filter(|v| !v.is_empty());
    // attribute values are in the text form of the source, with the special characters of
    // the header replaced
    let text = |value: &str| escape(&unescape(value));
    let mut lines = vec![
        format!(
            "<dc:identifier id=\"pub-identifier\">{}</dc:identifier>",
            text(attr("uuid").unwrap_or(&publication.id))
        ),
        "<meta refines=\"#pub-identifier\" property=\"identifier-type\">uuid</meta>".to_owned(),
        format!(
            "<dc:title id=\"pub-title\">{}</dc:title>",
            escape(&publication.title)
        ),
        format!(
            "<dc:language id=\"pub-language\">{}</dc:language>",
            text(attr("lang").unwrap_or("en"))
        ),
    ];
    for (k, author) in publication.authors.iter().enumerate() {
        let id = format!("pub-creator-{}", k + 1);
        lines.push(format!(
            "<dc:creator id=\"{id}\">{}</dc:creator>",
            escape(author)
        ));
        lines.push(format!(
            "<meta refines=\"#{id}\" property=\"role\" scheme=\"marc:relators\">aut</meta>"
        ));
    }
    if let Some(publisher) = attr("publisher").or(attr("producer")) {
        lines.push(format!("<dc:publisher>{}</dc:publisher>", text(publisher)));
    }
    let modified = if attributes.get("reproducible").is_some() {
        "1970-01-01T00:00:00Z".to_owned()
    } else {
        let date = match attr("revdate") {
            Some(revdate) => parse_date(revdate).or_else(|| {
                warnings.push(format!("the revision date isn't a date: {revdate}"));
                None
            }),
            None => None,
        };
        let date = date.or_else(|| attr("docdatetime").and_then(timestamp));
        lines.extend(date.map(|d| format!("<dc:date>{d}</dc:date>")));
        attr("localdatetime")
            .and_then(timestamp)
            .unwrap_or_else(|| now(jiff::Timestamp::now()))
    };
    lines.push(format!(
        "<meta property=\"dcterms:modified\">{modified}</meta>"
    ));
    for (name, element) in [
        ("description", "description"),
        ("source", "source"),
        ("copyright", "rights"),
    ] {
        if let Some(value) = attr(name) {
            lines.push(format!("<dc:{element}>{}</dc:{element}>", text(value)));
        }
    }
    let keywords = attr("keywords").unwrap_or_default();
    for keyword in keywords.split(',').map(str::trim).filter(|k| !k.is_empty()) {
        lines.push(format!("<dc:subject>{}</dc:subject>", text(keyword)));
    }
    if let Some(series) = attr("series-name") {
        lines.push(format!(
            "<meta property=\"belongs-to-collection\" id=\"pub-collection\">{}</meta>",
            text(series)
        ));
        let mut refine = |property: &str, value: &str| {
            lines.push(format!(
                "<meta refines=\"#pub-collection\" property=\"{property}\">{}</meta>",
                text(value)
            ));
        };
        refine("group-position", attr("series-volume").unwrap_or("1"));
        if let Some(id) = attr("series-id") {
            refine("dcterms:identifier", id);
        }
        // the only type Calibre knows
        refine("collection-type", "series");
    }
    lines
}

/// The special characters of text written in XML.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

fn now(timestamp: jiff::Timestamp) -> String {
    timestamp.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// A date and time of Asciidoctor (`2026-12-22 10:00:00 +0100`, or `UTC`) in UTC.
fn timestamp(value: &str) -> Option<String> {
    let value = value.replace(" UTC", " +0000");
    jiff::fmt::strtime::parse("%Y-%m-%d %H:%M:%S %z", &value)
        .and_then(|t| t.to_timestamp())
        .ok()
        .map(now)
}

/// The date of a revision, as it is written in most documents.
fn parse_date(value: &str) -> Option<String> {
    let value = value.trim();
    if let Some(time) = timestamp(value) {
        return Some(time);
    }
    if let Ok(time) = value.parse::<jiff::Timestamp>() {
        return Some(now(time));
    }
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    if digits(value, 4) {
        return Some(value.to_owned());
    }
    if let Some((year, month)) = value.split_once('-')
        && digits(year, 4)
        && digits(month, 2)
        && ("01"..="12").contains(&month)
    {
        return Some(value.to_owned());
    }
    [
        "%Y-%m-%d",
        "%Y/%m/%d",
        "%B %d, %Y",
        "%b %d, %Y",
        "%d %B %Y",
        "%d %b %Y",
        "%d.%m.%Y",
    ]
    .iter()
    .find_map(|format| {
        jiff::civil::Date::strptime(format, value)
            .ok()
            .map(|d| d.to_string())
    })
}
