//! `convert_image`, `convert_audio`, `convert_video` and `convert_inline_image`, and the
//! addresses of images, icons and media (`image_uri`, `icon_uri`, `media_uri`).

use asciidocrs_parser::model::{Block, Inline};

use super::{
    Html5, base64_encode, encode_attribute_value, escape, has_extname,
    inline_link_constraint_attrs, is_uriish, link_constraint_attrs, ruby_to_i, system_path,
    time_anchor, web_path,
};

impl Html5<'_> {
    /// `icon_uri`: the image of an icon, in `iconsdir`.
    pub(super) fn icon_uri(&self, block: &Block, name: &str) -> String {
        let dir = self
            .attr(block, "iconsdir")
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let images = self.attr(block, "imagesdir").unwrap_or_default();
                if images.is_empty() {
                    "./images/icons".to_owned()
                } else {
                    format!("{images}/icons")
                }
            });
        let ext = self.attr(block, "icontype").unwrap_or("png");
        // an icon of its own takes the icon type if it has no extension
        let icon = match block.metadata.attr("icon") {
            Some(icon) if has_extname(icon) => icon.to_owned(),
            Some(icon) => format!("{icon}.{ext}"),
            None => format!("{name}.{ext}"),
        };
        self.asset_uri(&icon, &dir, None)
    }

    /// `icon_uri` of an inline icon.
    pub(super) fn inline_icon_uri(&self, target: &str) -> String {
        let dir = self.doc_attr("iconsdir").map_or_else(
            || match self.doc_attr("imagesdir").unwrap_or_default() {
                "" => "./images/icons".to_owned(),
                d => format!("{d}/icons"),
            },
            str::to_owned,
        );
        let ext = self.doc_attr("icontype").unwrap_or("png");
        self.asset_uri(&format!("{target}.{ext}"), &dir, None)
    }

    /// `AbstractBlock#alt`: an alt text of its own gets the replacements.
    pub(super) fn image_alt(&self, block: &Block) -> String {
        let alt = block.metadata.attr("alt").unwrap_or_default();
        if Some(alt) == block.metadata.attr("default-alt") {
            escape(alt)
        } else {
            escape(&asciidocrs_parser::subs::replacements(
                alt,
                asciidocrs_parser::subs::Edge::Text,
                asciidocrs_parser::subs::Edge::Text,
            ))
        }
    }

    pub(super) fn image(&self, block: &Block) -> String {
        let slash = self.slash;
        let target = block.target.as_deref().unwrap_or_default();
        let src = self.image_uri(block, target);
        let mut attrs = String::new();
        if let Some(w) = block.metadata.attr("width") {
            attrs.push_str(&format!(" width=\"{w}\""));
        }
        if let Some(h) = block.metadata.attr("height") {
            attrs.push_str(&format!(" height=\"{h}\""));
        }
        let alt = self.image_alt(block);
        let mut img = format!(
            "<img src=\"{src}\" alt=\"{}\"{attrs}{slash}>",
            encode_attribute_value(&alt)
        );
        if image_format(block.metadata.attr("format"), &src).as_deref() == Some("svg") {
            let (width, height) = (block.metadata.attr("width"), block.metadata.attr("height"));
            if block.metadata.has_option("inline") {
                img = self
                    .read_svg(&src, width, height)
                    .unwrap_or_else(|| format!("<span class=\"alt\">{alt}</span>"));
            } else if block.metadata.has_option("interactive") {
                let fallback = match block.metadata.attr("fallback") {
                    Some(f) => format!(
                        "<img src=\"{}\" alt=\"{}\"{attrs}{slash}>",
                        self.image_uri(block, f),
                        encode_attribute_value(&alt)
                    ),
                    None => format!("<span class=\"alt\">{alt}</span>"),
                };
                img = format!(
                    "<object type=\"image/svg+xml\" data=\"{src}\"{attrs}>{fallback}</object>"
                );
            }
        }
        if let Some(link) = block.metadata.attr("link") {
            let href = if link == "self" { src.as_str() } else { link };
            img = format!(
                "<a class=\"image\" href=\"{href}\"{}>{img}</a>",
                link_constraint_attrs(&block.metadata.attributes, &block.metadata.options)
            );
        }
        let mut classes = vec!["imageblock".to_owned()];
        if let Some(float) = block.metadata.attr("float") {
            classes.push(float.to_owned());
        }
        if let Some(align) = block.metadata.attr("align") {
            classes.push(format!("text-{align}"));
        }
        if let Some(role) = self.role(block) {
            classes.push(role);
        }
        let title = self.captioned_title(block).map_or(String::new(), |t| {
            format!("\n<div class=\"title\">{t}</div>")
        });
        format!(
            "<div{} class=\"{}\">\n<div class=\"content\">\n{img}\n</div>{title}\n</div>",
            Self::id_attr(block),
            classes.join(" ")
        )
    }

    /// `read_svg_contents`: the SVG of an image to put in the HTML, from a data URI or from a
    /// file under the document's directory (in the `safe` mode, no other), without what
    /// comes before `<svg`, with `width` and `height` in place of the dimensions of its start
    /// tag. `None` if it can't be read or is empty.
    fn read_svg(&self, src: &str, width: Option<&str>, height: Option<&str>) -> Option<String> {
        let svg = if let Some(data) = src.strip_prefix("data:") {
            let (_, encoded) = data.split_once(";base64,")?;
            String::from_utf8(base64_decode(encoded)?)
                .ok()?
                .trim_end()
                .to_owned()
        } else {
            if src.contains("://") {
                return None;
            }
            let docdir = std::path::Path::new(self.doc_attr("docdir").unwrap_or("."));
            let path = docdir.join(src).canonicalize().ok()?;
            if !path.starts_with(docdir.canonicalize().ok()?) {
                return None;
            }
            // `normalize`: lines without their trailing blanks
            let text = std::fs::read_to_string(path).ok()?;
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            text.lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n")
                .trim_end_matches('\n')
                .to_owned()
        };
        if svg.is_empty() {
            return None;
        }
        let mut svg = match svg.find("<svg") {
            Some(i) if !svg.starts_with("<svg") => svg[i..].to_owned(),
            _ => svg,
        };
        if width.is_some() || height.is_some() {
            // `SvgStartTagRx`, without its `width`, `height` and `style` (`DimensionAttributeRx`)
            if svg.starts_with("<svg")
                && let Some(end) = svg.find('>')
                && svg[4..end].chars().next().is_none_or(char::is_whitespace)
            {
                let mut tag = without_dimensions(&svg[..end]);
                for (name, value) in [("width", width), ("height", height)] {
                    if let Some(value) = value {
                        tag.push_str(&format!(" {name}=\"{value}\""));
                    }
                }
                svg = format!("{tag}>{}", &svg[end + 1..]);
            }
        }
        Some(svg)
    }

    /// `image_uri`: the target, in `imagesdir` unless it is a URL or an absolute path; with
    /// `data-uri`, the image itself ([`Self::asset_uri`]).
    pub(super) fn image_uri(&self, block: &Block, target: &str) -> String {
        let dir = self.attr(block, "imagesdir").unwrap_or_default();
        self.asset_uri(target, dir, block.metadata.attr("format"))
    }

    /// `media_uri`: the target of a video or audio, in `imagesdir` (never a data URI).
    pub(super) fn media_uri(&self, block: &Block, target: &str) -> String {
        let dir = self.attr(block, "imagesdir").unwrap_or_default();
        web_path(target, dir)
    }

    /// `AbstractNode#image_uri` for a target in `dir`: below the `secure` mode and with
    /// `data-uri`, the image read from its file as a data URI (`generate_data_uri`), or from
    /// its URL with `allow-uri-read`; else its web path.
    pub(super) fn asset_uri(&self, target: &str, dir: &str, format: Option<&str>) -> String {
        let level = self.doc_attr("safe-mode-level").map_or(1, ruby_to_i);
        if level >= 20 || self.doc_attr("data-uri").is_none() {
            return web_path(target, dir);
        }
        if is_uriish(target) || is_uriish(dir) {
            let url = web_path(target, dir);
            if self.doc_attr("allow-uri-read").is_none() || !url.starts_with("http") {
                return url;
            }
            // `generate_data_uri_from_uri`
            return match crate::fetch::fetch(&url) {
                Ok(fetched) => {
                    let media_type = image_media_type(format, &url)
                        .or(fetched.media_type)
                        .unwrap_or_else(|| "application/octet-stream".to_owned());
                    format!("data:{media_type};base64,{}", base64_encode(&fetched.bytes))
                }
                Err(e) => {
                    eprintln!("WARNING: could not retrieve image data from URI: {url} ({e})");
                    url
                }
            };
        }
        let mimetype = image_media_type(format, target)
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        let base = self.doc_attr("docdir").unwrap_or(".");
        // `SafeMode::SAFE` (1) and above keep the path in the base directory
        let path = system_path(target, dir, base, level >= 1);
        match std::fs::read(&path) {
            Ok(bytes) => format!("data:{mimetype};base64,{}", base64_encode(&bytes)),
            Err(_) => format!("data:{mimetype};base64,"),
        }
    }

    pub(super) fn audio(&self, block: &Block) -> String {
        let m = &block.metadata;
        let classes: Vec<String> = [Some("audioblock".to_owned()), self.role(block)]
            .into_iter()
            .flatten()
            .collect();
        let anchor = time_anchor(block);
        let src = self.media_uri(block, block.target.as_deref().unwrap_or_default());
        let flag = |o: &str, name: &str| {
            if m.has_option(o) {
                self.boolean(name)
            } else {
                String::new()
            }
        };
        format!(
            "<div{} class=\"{}\">\n{}<div class=\"content\">\n<audio src=\"{src}{anchor}\"{}{}{}>\nYour browser does not support the audio tag.\n</audio>\n</div>\n</div>",
            Self::id_attr(block),
            classes.join(" "),
            self.title_div(self.title(block)),
            flag("autoplay", "autoplay"),
            if m.has_option("nocontrols") {
                String::new()
            } else {
                self.boolean("controls")
            },
            flag("loop", "loop"),
        )
    }

    pub(super) fn video(&self, block: &Block) -> String {
        let m = &block.metadata;
        let mut classes = vec!["videoblock".to_owned()];
        if let Some(float) = m.attr("float") {
            classes.push(float.to_owned());
        }
        if let Some(align) = m.attr("align") {
            classes.push(format!("text-{align}"));
        }
        if let Some(role) = self.role(block) {
            classes.push(role);
        }
        let head = format!(
            "<div{} class=\"{}\">{}\n<div class=\"content\">",
            Self::id_attr(block),
            classes.join(" "),
            self.title(block).map_or(String::new(), |t| format!(
                "\n<div class=\"title\">{t}</div>"
            ))
        );
        let width = m
            .attr("width")
            .map_or(String::new(), |w| format!(" width=\"{w}\""));
        let height = m
            .attr("height")
            .map_or(String::new(), |h| format!(" height=\"{h}\""));
        let target = block.target.as_deref().unwrap_or_default();
        let scheme = match self.attr(block, "asset-uri-scheme").unwrap_or("https") {
            "" => String::new(),
            s => format!("{s}:"),
        };
        let opt = |o: &str| m.has_option(o);
        let fullscreen = if opt("nofullscreen") {
            String::new()
        } else {
            self.boolean("allowfullscreen")
        };
        let body = match m.attr("poster") {
            Some("vimeo") => {
                let mut delimiter = Some('?');
                let mut param = |p: String| {
                    format!(
                        "{}{p}",
                        delimiter.take().map_or("&amp;".to_owned(), String::from)
                    )
                };
                let (target, hash) = match target.split_once('/') {
                    Some((t, h)) => (t, Some(h)),
                    None => (target, m.attr("hash")),
                };
                let mut src = format!("{scheme}//player.vimeo.com/video/{target}");
                if let Some(hash) = hash {
                    src.push_str(&param(format!("h={hash}")));
                }
                for (o, p) in [
                    ("autoplay", "autoplay=1"),
                    ("loop", "loop=1"),
                    ("muted", "muted=1"),
                ] {
                    if opt(o) {
                        src.push_str(&param(p.to_owned()));
                    }
                }
                if let Some(start) = m.attr("start") {
                    src.push_str(&format!("#at={start}"));
                }
                format!(
                    "<iframe{width}{height} src=\"{src}\" frameborder=\"0\"{fullscreen}></iframe>"
                )
            }
            Some("wistia") => {
                // the delimiters go to the parameters in the order Ruby works them out
                // (start, end behaviour, autoplay, muted), which isn't their order in the URL
                let mut delimiter = Some('?');
                let mut param = |on: bool, p: String| -> String {
                    if !on {
                        return String::new();
                    }
                    format!(
                        "{}{p}",
                        delimiter.take().map_or("&amp;".to_owned(), String::from)
                    )
                };
                let start = param(
                    m.attr("start").is_some(),
                    format!("time={}", m.attr("start").unwrap_or_default()),
                );
                let end_behavior = if opt("loop") {
                    param(true, "endVideoBehavior=loop".to_owned())
                } else {
                    param(opt("reset"), "endVideoBehavior=reset".to_owned())
                };
                let autoplay = param(opt("autoplay"), "autoPlay=true".to_owned());
                let muted = param(opt("muted"), "muted=true".to_owned());
                format!(
                    "<iframe{width}{height} src=\"{scheme}//fast.wistia.com/embed/iframe/{target}{start}{autoplay}{end_behavior}{muted}\" frameborder=\"0\"{fullscreen} class=\"wistia_embed\" name=\"wistia_embed\"></iframe>"
                )
            }
            Some("youtube") => {
                let mut params = format!("?rel={}", if opt("related") { 1 } else { 0 });
                if let Some(start) = m.attr("start") {
                    params.push_str(&format!("&amp;start={start}"));
                }
                if let Some(end) = m.attr("end") {
                    params.push_str(&format!("&amp;end={end}"));
                }
                for (o, p) in [
                    ("autoplay", "&amp;autoplay=1"),
                    ("loop", "&amp;loop=1"),
                    ("muted", "&amp;mute=1"),
                    ("nocontrols", "&amp;controls=0"),
                ] {
                    if opt(o) {
                        params.push_str(p);
                    }
                }
                let (mut target, list) = match target.split_once('/') {
                    Some((t, l)) => (t.to_owned(), Some(l.to_owned())),
                    None => (target.to_owned(), m.attr("list").map(str::to_owned)),
                };
                if let Some(list) = list {
                    params.push_str(&format!("&amp;list={list}"));
                } else {
                    let playlist = match target.split_once(',') {
                        Some((t, p)) => {
                            let p = p.to_owned();
                            target = t.to_owned();
                            Some(p)
                        }
                        None => m.attr("playlist").map(str::to_owned),
                    };
                    if let Some(playlist) = playlist {
                        params.push_str(&format!("&amp;playlist={target},{playlist}"));
                    } else if opt("loop") {
                        params.push_str(&format!("&amp;playlist={target}"));
                    }
                }
                if opt("nofullscreen") {
                    params.push_str("&amp;fs=0");
                }
                if opt("modest") {
                    params.push_str("&amp;modestbranding=1");
                }
                if let Some(theme) = m.attr("theme") {
                    params.push_str(&format!("&amp;theme={theme}"));
                }
                if let Some(lang) = m.attr("lang") {
                    params.push_str(&format!("&amp;hl={lang}"));
                }
                format!(
                    "<iframe{width}{height} src=\"{scheme}//www.youtube.com/embed/{target}{params}\" referrerpolicy=\"strict-origin-when-cross-origin\" frameborder=\"0\"{fullscreen}></iframe>"
                )
            }
            poster => {
                let poster = poster.filter(|p| !p.is_empty()).map_or(String::new(), |p| {
                    format!(" poster=\"{}\"", self.media_uri(block, p))
                });
                let preload = m
                    .attr("preload")
                    .filter(|p| !p.is_empty())
                    .map_or(String::new(), |p| format!(" preload=\"{p}\""));
                let anchor = time_anchor(block);
                let flag = |o: &str, name: &str| {
                    if opt(o) {
                        self.boolean(name)
                    } else {
                        String::new()
                    }
                };
                format!(
                    "<video src=\"{}{anchor}\"{width}{height}{poster}{}{}{}{}{}{preload}>\nYour browser does not support the video tag.\n</video>",
                    self.media_uri(block, target),
                    flag("autoplay", "autoplay"),
                    flag("muted", "muted"),
                    if opt("nocontrols") {
                        String::new()
                    } else {
                        self.boolean("controls")
                    },
                    flag("loop", "loop"),
                    flag("nopip", "disablepictureinpicture"),
                )
            }
        };
        format!("{head}\n{body}\n</div>\n</div>")
    }

    pub(super) fn inline_image(
        &self,
        icon: bool,
        target: &str,
        attributes: &std::collections::BTreeMap<String, String>,
        alt: &[Inline],
    ) -> String {
        let slash = self.slash;
        let alt = self.inlines(alt);
        let get = |k: &str| attributes.get(k).map(String::as_str);
        let mut attrs = String::new();
        for k in ["width", "height", "title"] {
            if let Some(v) = get(k) {
                attrs.push_str(&format!(" {k}=\"{v}\""));
            }
        }
        let mut src = String::new();
        let mut img = if icon {
            match self.doc_attr("icons") {
                Some("font") => {
                    let mut class = format!("fa fa-{target}");
                    if let Some(size) = get("size") {
                        class.push_str(&format!(" fa-{size}"));
                    }
                    if let Some(flip) = get("flip") {
                        class.push_str(&format!(" fa-flip-{flip}"));
                    } else if let Some(rotate) = get("rotate") {
                        class.push_str(&format!(" fa-rotate-{rotate}"));
                    }
                    let title = get("title").map_or(String::new(), |t| format!(" title=\"{t}\""));
                    format!("<i class=\"{class}\"{title}></i>")
                }
                Some(_) => {
                    src = self.inline_icon_uri(target);
                    format!(
                        "<img src=\"{src}\" alt=\"{}\"{attrs}{slash}>",
                        encode_attribute_value(&alt)
                    )
                }
                None => format!("[{alt}&#93;"),
            }
        } else {
            let dir = get("imagesdir")
                .or_else(|| self.doc_attr("imagesdir"))
                .unwrap_or_default();
            src = self.asset_uri(target, dir, get("format"));
            let options: Vec<&str> = get("opts")
                .or(get("options"))
                .map(|o| o.split(',').map(str::trim).collect())
                .unwrap_or_default();
            let img = format!(
                "<img src=\"{src}\" alt=\"{}\"{attrs}{slash}>",
                encode_attribute_value(&alt)
            );
            if image_format(get("format"), &src).as_deref() != Some("svg") {
                img
            } else if options.contains(&"inline") {
                self.read_svg(&src, get("width"), get("height"))
                    .unwrap_or_else(|| format!("<span class=\"alt\">{alt}</span>"))
            } else if options.contains(&"interactive") {
                let fallback = match get("fallback") {
                    Some(f) => format!(
                        "<img src=\"{}\" alt=\"{}\"{attrs}{slash}>",
                        self.asset_uri(f, dir, get("format")),
                        encode_attribute_value(&alt)
                    ),
                    None => format!("<span class=\"alt\">{alt}</span>"),
                };
                format!("<object type=\"image/svg+xml\" data=\"{src}\"{attrs}>{fallback}</object>")
            } else {
                img
            }
        };
        if let Some(link) = get("link") {
            let href = if link == "self" { src.as_str() } else { link };
            img = format!(
                "<a class=\"image\" href=\"{href}\"{}>{img}</a>",
                inline_link_constraint_attrs(attributes)
            );
        }
        let id_attr = get("id").map_or(String::new(), |id| format!(" id=\"{id}\""));
        let mut class = if icon { "icon" } else { "image" }.to_owned();
        if let Some(float) = get("float") {
            class.push_str(&format!(" {float}"));
        }
        if let Some(role) = get("role") {
            class.push_str(&format!(" {role}"));
        }
        format!("<span{id_attr} class=\"{class}\">{img}</span>")
    }
}

/// `image_format`: the `format` attribute, or what a data URI or the extension says.
fn image_format(format: Option<&str>, uri: &str) -> Option<String> {
    if let Some(format) = format.filter(|f| !f.is_empty()) {
        return Some(if format == "jpg" { "jpeg" } else { format }.to_owned());
    }
    if let Some(data) = uri.strip_prefix("data:image/")
        && let Some((format, _)) = data.split_once(';')
    {
        return Some(if format == "svg+xml" { "svg" } else { format }.to_owned());
    }
    let name = uri.rsplit('/').next().unwrap_or(uri);
    let ext = &name[name.rfind('.')? + 1..];
    if ext == "svg"
        || (ext.starts_with("svg") && matches!(ext.as_bytes().get(3), Some(b'?' | b'#')))
    {
        Some("svg".to_owned())
    } else {
        Some(ext.to_owned())
    }
}

/// The media type of an image for a data URI, when [`image_format`] gives its format.
fn image_media_type(format: Option<&str>, uri: &str) -> Option<String> {
    image_format(format, uri).map(|format| match format.as_str() {
        "svg" => "image/svg+xml".to_owned(),
        format => format!("image/{format}"),
    })
}

/// An SVG start tag (without its `>`) without its `width`, `height` and `style` attributes.
fn without_dimensions(tag: &str) -> String {
    let mut out = String::with_capacity(tag.len());
    let mut rest = tag;
    while let Some(i) = rest.find(char::is_whitespace) {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        let name_start = after.len() - after.trim_start().len();
        let attr = &after[name_start..];
        let removed = ["width=", "height=", "style="].iter().find_map(|name| {
            let value = attr.strip_prefix(name)?;
            let quote = value.chars().next().filter(|&q| q == '"' || q == '\'')?;
            let close = value[1..].find(quote)?;
            Some(name_start + name.len() + close + 2)
        });
        match removed {
            Some(len) => rest = &after[len..],
            None => {
                out.push_str(&after[..name_start.max(1)]);
                rest = &after[name_start.max(1)..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let bytes: Vec<u8> = text
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b'=')
        .collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        for (k, &b) in chunk.iter().enumerate() {
            n |= value(b)? << (18 - 6 * k);
        }
        let len = chunk.len() * 6 / 8;
        out.extend_from_slice(&n.to_be_bytes()[1..1 + len]);
    }
    Some(out)
}
