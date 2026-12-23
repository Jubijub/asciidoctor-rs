//! Block images (`convert_image`), their sizes and their data, the text beside a floated image,
//! embeds, audio and video.

use super::*;

/// The width an image is given explicitly (`resolve_explicit_width`).
#[derive(Clone, Copy)]
enum ExplicitWidth {
    /// In points.
    Pt(f32),
    /// A scale of the image's own width (`iw`, `scale`).
    Scale(f32),
}

impl Layout<'_> {
    /// `convert_audio`, `convert_video` (without a poster): a play symbol, the linked target and
    /// what it is, then the caption below.
    pub(super) fn media(&mut self, block: &Block) {
        let target = block.target.as_deref().unwrap_or_default();
        let (path, kind) = match (block.name.as_str(), block.metadata.attr("poster")) {
            ("video", Some("youtube")) => (
                format!("https://www.youtube.com/watch?v={target}"),
                "YouTube video",
            ),
            ("video", Some("vimeo")) => (format!("https://vimeo.com/{target}"), "Vimeo video"),
            ("video", _) => (self.media_uri(target), "video"),
            _ => (self.media_uri(target), "audio"),
        };
        // another poster: the image it names, linked to the video
        if let Some(poster) = block.metadata.attr("poster").filter(|p| {
            block.name == "video" && !p.is_empty() && !matches!(*p, "youtube" | "vimeo")
        }) {
            let mut image = block.clone();
            image.target = Some(poster.to_owned());
            image
                .metadata
                .attributes
                .insert("link".into(), path.clone());
            return self.image(&image);
        }
        let base = self.base("base", None);
        let mut rich = Rich::default();
        match crate::icons::glyph("fas", "play").filter(|_| self.attr_here("icons") == Some("font"))
        {
            Some(play) => rich.push(
                &play.to_string(),
                Some(Style {
                    family: Some("fas".to_owned()),
                    ..Default::default()
                }),
            ),
            None => rich.push("\u{25ba}", None),
        }
        rich.push("\u{a0}", None);
        rich.push(
            &path,
            Some(Style {
                link: Some(Rc::from(path.as_str())),
                color: self.color("link_font_color"),
                ..Default::default()
            }),
        );
        rich.push(" ", None);
        rich.push(
            &format!("({kind})"),
            Some(Style {
                italic: Some(true),
                ..Default::default()
            }),
        );
        self.text(&rich, &base, 0.0);
        self.bottom_caption(block);
        self.margin_bottom(self.block_margin());
    }

    /// `media_uri`: a target in `imagesdir`, unless it is a URL or absolute.
    fn media_uri(&self, target: &str) -> String {
        let url = target.contains("://") || target.starts_with('/');
        match self.doc_attr("imagesdir").filter(|d| !d.is_empty() && !url) {
            Some(dir) => format!("{}/{target}", dir.trim_end_matches('/')),
            None => target.to_owned(),
        }
    }

    /// The alignment of a block image (`convert_image`): its `float` (left or right), its
    /// `align`, its last role that is an alignment, the theme's `image_align`.
    fn image_alignment<'b>(&'b self, block: &'b Block) -> &'b str {
        const ALIGNMENTS: [&str; 3] = ["left", "center", "right"];
        if let Some(float) = block
            .metadata
            .attr("float")
            .filter(|f| matches!(*f, "left" | "right"))
        {
            return float;
        }
        if let Some(align) = block.metadata.attr("align") {
            return if ALIGNMENTS.contains(&align) {
                align
            } else {
                "left"
            };
        }
        if let Some(role) = block
            .metadata
            .roles
            .iter()
            .rev()
            .find(|r| ALIGNMENTS.contains(&r.as_str()))
        {
            return role;
        }
        self.str("image_align").unwrap_or("left")
    }

    /// The size of an image in a container (`resolve_image_options` and Prawn's `image`): by its
    /// `fit` (`none`: its explicit or own width; `scale-down`: within the container only when
    /// larger; `cover`: covering it; `fill`: it, an SVG contained; `contain`), else its explicit
    /// width, else contained.
    pub(super) fn fit_image<'v>(
        &self,
        data: &[u8],
        attr: &dyn Fn(&str) -> Option<&'v str>,
        (cw, ch): (f32, f32),
    ) -> Option<(f32, f32)> {
        let svg = crate::page::is_svg(data);
        let (iw, ih) = if svg {
            crate::page::svg_size(data, (cw, ch), None).map(|(w, h, _)| (w, h))?
        } else {
            crate::page::image_size(data).map(|(w, h)| (w as f32 * 0.75, h as f32 * 0.75))?
        };
        let ratio = ih / iw.max(0.001);
        let contain = || {
            let w = cw.min(ch / ratio);
            (w, w * ratio)
        };
        let width = |w: f32| (w, w * ratio);
        let explicit = || match self.explicit_width_of(attr, cw, false) {
            Some(ExplicitWidth::Pt(w)) => Some(w),
            Some(ExplicitWidth::Scale(s)) => Some(iw * s),
            None => None,
        };
        Some(match attr("fit") {
            Some("none") => width(explicit().unwrap_or(iw)),
            Some("scale-down") => match explicit() {
                Some(w) if w > cw || w * ratio > ch => contain(),
                Some(w) => width(w),
                None if iw > cw || ih > ch => contain(),
                None => (iw, ih),
            },
            Some("cover") => {
                if cw * ratio < ch {
                    (ch / ratio, ch)
                } else {
                    width(cw)
                }
            }
            Some("fill") if !svg => (cw, ch),
            Some(_) => contain(),
            None => explicit().map_or_else(contain, width),
        })
    }

    /// The width a block image is given (`resolve_explicit_width` with the theme's fallback).
    fn explicit_width(&self, block: &Block, bounds: f32) -> Option<ExplicitWidth> {
        self.explicit_width_of(&|n| block.metadata.attr(n), bounds, true)
    }

    /// The width an image is given (`resolve_explicit_width`): `pdfwidth` (`%` of `bounds`,
    /// `iw` a scale of its own width, `vw` of the page's), `scale`, `scaledwidth`, the theme's
    /// `image_width` (with `fallback`), else `width` (pixels, or `%`; at most `bounds`).
    fn explicit_width_of<'v>(
        &self,
        attr: &dyn Fn(&str) -> Option<&'v str>,
        bounds: f32,
        fallback: bool,
    ) -> Option<ExplicitWidth> {
        let pct = |v: &str| {
            v.strip_suffix('%')
                .and_then(|p| p.trim().parse::<f32>().ok())
        };
        let lead = |v: &str| -> f32 {
            let end = v
                .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
                .unwrap_or(v.len());
            v[..end].parse().unwrap_or(0.0)
        };
        if let Some(w) = attr("pdfwidth") {
            return Some(if let Some(p) = pct(w) {
                ExplicitWidth::Pt(p / 100.0 * bounds)
            } else if let Some(iw) = w.strip_suffix("iw") {
                ExplicitWidth::Scale(lead(iw) / 100.0)
            } else if let Some(vw) = w.strip_suffix("vw") {
                ExplicitWidth::Pt(self.pages.width * lead(vw) / 100.0)
            } else {
                ExplicitWidth::Pt(self.measure(Some(w)).unwrap_or(0.0))
            });
        }
        if let Some(scale) = attr("scale") {
            return Some(ExplicitWidth::Scale(lead(scale) / 100.0));
        }
        if let Some(w) = attr("scaledwidth") {
            return Some(match pct(w) {
                Some(p) => ExplicitWidth::Pt(p / 100.0 * bounds),
                None => ExplicitWidth::Pt(self.measure(Some(w)).unwrap_or(0.0)),
            });
        }
        if let Some(w) = self.theme.get("image_width").filter(|_| fallback) {
            return Some(match w {
                Value::Str(v) if v.ends_with('%') => {
                    ExplicitWidth::Pt(pct(v).unwrap_or(100.0) / 100.0 * bounds)
                }
                Value::Str(v) if v.ends_with("vw") => {
                    ExplicitWidth::Pt(self.pages.width * lead(v) / 100.0)
                }
                Value::Str(v) => ExplicitWidth::Pt(self.measure(Some(v)).unwrap_or(0.0)),
                v => ExplicitWidth::Pt(v.as_f64().unwrap_or(0.0) as f32),
            });
        }
        let w = attr("width")?;
        let width = match pct(w) {
            Some(p) => p / 100.0 * bounds,
            None if !w.is_empty() && w.chars().all(|c| c.is_ascii_digit()) => {
                w.parse::<f32>().ok()? * 0.75
            }
            None => return None,
        };
        Some(ExplicitWidth::Pt(width.min(bounds)))
    }

    /// The size an image is drawn at (`convert_image`) in a column `available` wide: a raster
    /// image at its explicit width, else its own (pixels at 96 dpi) within the column; an SVG
    /// as prawn-svg sizes it, to its explicit width or scaled, within the column when it gives
    /// its width.
    pub(super) fn image_size(
        &self,
        block: &Block,
        data: &[u8],
        available: f32,
    ) -> Option<(f32, f32)> {
        let explicit = self.explicit_width(block, available);
        if crate::page::is_svg(data) {
            let requested = match explicit {
                Some(ExplicitWidth::Pt(w)) => Some(w),
                _ => None,
            };
            let container = (available, self.bottom() - self.margin[0]);
            let (mut w, mut h, has_width) = crate::page::svg_size(data, container, requested)?;
            if let Some(ExplicitWidth::Scale(scale)) = explicit {
                let to = (w * scale).min(available);
                h *= to / w;
                w = to;
            } else if requested.is_none() && has_width && w > available {
                h *= available / w;
                w = available;
            }
            return Some((w, h));
        }
        let (px_w, px_h) = crate::page::image_size(data)?;
        let actual = px_w as f32 * 0.75;
        let width = match explicit {
            Some(ExplicitWidth::Pt(w)) => w,
            Some(ExplicitWidth::Scale(scale)) => actual * scale,
            None => available.min(actual),
        };
        Some((width, width * px_h as f32 / px_w.max(1) as f32))
    }

    /// `image::file.pdf[page=2]`, `[pages=1;3..5]`: the pages of a PDF file, in place of the
    /// block, each a page of its own (`import_page`); the first takes the current page if there
    /// is nothing on it.
    fn pdf_pages(&mut self, block: &Block, data: &Rc<Vec<u8>>) {
        let number = |n: &str| usize::try_from(ruby_to_i(n)).unwrap_or(0);
        let numbers: Vec<usize> = match block.metadata.attr("pages") {
            Some(pages) => pages
                .split(if pages.contains(',') { ',' } else { ';' })
                .flat_map(|entry| match entry.split_once("..") {
                    Some((from, to)) => number(from).max(1)..=number(to).max(1),
                    None => number(entry)..=number(entry),
                })
                .collect(),
            None => vec![block.metadata.attr("page").map_or(1, number).max(1)],
        };
        let mut first = true;
        for number in numbers {
            if !self.pages.current().ops.is_empty() || self.pages.current().import.is_some() {
                self.new_page();
            }
            if !self.import_page(data, number) {
                eprintln!(
                    "asciidocrs-pdf: WARNING: {}: no page {number}, or it can't be read",
                    block.target.as_deref().unwrap_or_default()
                );
                continue;
            }
            if std::mem::take(&mut first)
                && let Some(id) = &block.id
            {
                self.dests.insert(id.clone(), (self.pages.cursor, 0.0));
            }
            self.new_page();
        }
    }

    pub(super) fn image(&mut self, block: &Block) {
        let target = block.target.as_deref().unwrap_or_default();
        let data = self.read_image(target, block.metadata.attr("imagesdir"));
        if let Some(data) = data.as_ref().filter(|d| crate::page::is_pdf(d)) {
            self.pdf_pages(block, data);
            return;
        }
        let size = data
            .as_ref()
            .and_then(|d| self.image_size(block, d, self.width));
        let (Some(data), Some((width, height))) = (data, size) else {
            return self.image_alt(block, target);
        };
        let (mut width, mut height) = (width, height);
        let ratio = height / width.max(0.001);
        // the image and its caption (`convert_image`): on the next page unless they fit, and
        // no taller than a page
        let caption = if block.title.is_some() {
            self.caption_height(block)
        } else {
            0.0
        };
        if !self.pinned {
            self.ensure(height + caption);
        }
        let available = self.bottom() - self.y - caption;
        if height > available {
            height = available;
            width = height / ratio;
        }
        let align = self.image_alignment(block);
        let x = match align {
            "center" => self.x + (self.width - width) / 2.0,
            "right" => self.x + self.width - width,
            _ => self.x,
        };
        self.pages.push(Op::Image {
            x,
            y: self.y,
            w: width,
            h: height,
            data,
        });
        if let Some(link) = block.metadata.attr("link") {
            self.pages.push(Op::Link {
                x,
                y: self.y,
                w: width,
                h: height,
                uri: Rc::from(link),
            });
        }
        let top = self.y;
        self.y += height;
        if block.title.is_some() {
            self.bottom_caption(block);
        }
        // a floated image narrower than the column, before a paragraph: the paragraph goes
        // beside it (`init_float_box`), from its top
        let float = block
            .metadata
            .attr("float")
            .filter(|f| matches!(*f, "left" | "right"));
        if let Some(float) = float
            && self.next_name.as_deref() == Some("paragraph")
            && width < self.width
        {
            self.init_float_box(float, width, top);
            return;
        }
        if !self.pinned {
            self.margin_bottom(self.block_margin());
        }
    }

    /// An image that can't be read (or isn't raster): its alt text and its target
    /// (`on_image_error`: `image_alt_content`, by default
    /// `%{link}[%{alt}]%{/link} | <em>%{target}</em>`), and its caption.
    fn image_alt(&mut self, block: &Block, target: &str) {
        let alt = block.metadata.attr("alt").unwrap_or_default();
        let mut base = self.base("image_alt", None);
        base.align = alignment(Some(self.image_alignment(block)));
        let mut rich = Rich::default();
        match self.str("image_alt_content").map(str::to_owned) {
            Some(content) if content.is_empty() => {}
            Some(content) => {
                let text = content
                    .replace("%{alt}", alt)
                    .replace("%{target}", target)
                    .replace("%{link}", "")
                    .replace("%{/link}", "");
                rich.push(&text, None);
            }
            None => {
                let link = block.metadata.attr("link").map(Rc::from);
                rich.push(
                    &format!("[{alt}]"),
                    link.map(|link| Style {
                        link: Some(link),
                        color: self.color("link_font_color"),
                        ..Default::default()
                    }),
                );
                rich.push(" | ", None);
                rich.push(
                    target,
                    Some(Style {
                        italic: Some(true),
                        ..Default::default()
                    }),
                );
            }
        }
        if !rich.text.is_empty() {
            self.text(&rich, &base, 0.0);
        }
        if block.title.is_some() {
            self.bottom_caption(block);
        }
        self.margin_bottom(self.block_margin());
    }

    /// `init_float_box`: the room beside a floated image `width` wide whose top is at `top`,
    /// the cursor back at its top.
    fn init_float_box(&mut self, float: &str, width: f32, top: f32) {
        let gap = match self.theme.get("image_float_gap") {
            Some(Value::Array(items)) => (
                items.first().and_then(Value::as_f64).unwrap_or(12.0) as f32,
                items.get(1).and_then(Value::as_f64).unwrap_or(6.0) as f32,
            ),
            Some(v) => {
                let g = v.as_f64().unwrap_or(12.0) as f32;
                (g, g)
            }
            None => (12.0, 6.0),
        };
        let float_width = width + gap.0;
        let float_height = self.y - top + gap.1;
        let height = (self.bottom() - top).min(float_height);
        self.float_box = Some(FloatBox {
            page: self.pages.cursor,
            bottom: top + height,
            left: if float == "right" {
                self.x
            } else {
                self.x + float_width
            },
            width: self.width - float_width,
            gap: gap.1,
        });
        self.y = top;
    }

    /// What an embed shows: the card of its page, or for a video, a post or a photo what is
    /// known of it, with the `title` and `description` of its attributes over them.
    fn embed_card(&mut self, url: &str, attrs: &str) -> asciidocrs_html::embed::Card {
        use asciidocrs_html::embed::{Card, Embed};
        let (want, link_only, list) = asciidocrs_html::embed::options(attrs);
        let (embed, warning) = if link_only {
            (Embed::Link, None)
        } else {
            if self.embeds.is_none() {
                let resolver =
                    asciidocrs_html::embed::resolver(|name| self.doc_attr(name).map(str::to_owned));
                self.embeds = Some(resolver);
            }
            self.embeds
                .as_ref()
                .map_or((Embed::Link, None), |r| r.resolve(url, want))
        };
        if let Some(warning) = warning {
            eprintln!("asciidocrs-pdf: WARNING: {warning}");
        }
        let provider = |name: &str| {
            let mut chars = name.chars();
            chars
                .next()
                .map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
        };
        let mut card = match embed {
            Embed::Card(card) => card,
            Embed::Video { provider: p, .. } => Card {
                site: Some(provider(if p == "youtube" { "YouTube" } else { p })),
                title: Some("Video".to_owned()),
                ..Card::default()
            },
            Embed::Html {
                provider: p,
                html,
                author,
            } => Card {
                site: Some(match p.as_str() {
                    "x" | "twitter" => "X".to_owned(),
                    other => provider(other),
                }),
                title: author,
                description: asciidocrs_html::embed::first_paragraph_text(&html),
                ..Card::default()
            },
            Embed::Photo { title, .. } => Card {
                title,
                ..Card::default()
            },
            Embed::Link => Card::default(),
        };
        if let Some(t) = list.get("title") {
            card.title = Some(t.to_owned());
        }
        if let Some(d) = list.get("description") {
            card.description = Some(d.to_owned());
        }
        card
    }

    /// An embed (`embed::url[]`, or with `embed-links` a paragraph that is only a URL), which
    /// a PDF can't play or run: a card in a box, the site, the title (a link), the
    /// description and the URL, from what the HTML converter would embed. Whether it is one.
    pub(super) fn embed(&mut self, block: &Block) -> bool {
        let Some((start, end)) = block.location else {
            return false;
        };
        let Some(source) = self.parse.source.get(start..end) else {
            return false;
        };
        let links = self.doc_attr("embed-links").is_some();
        let Some((url, attrs)) = asciidocrs_html::embed::of_paragraph(source, links) else {
            return false;
        };
        let card = self.embed_card(&url, &attrs);
        self.block_title(block);
        let mut base = self.base("base", None);
        base.align = Alignment::Left;
        let link: Rc<str> = Rc::from(url.as_str());
        let link_style = Style {
            link: Some(link.clone()),
            color: self.color("link_font_color"),
            ..Style::default()
        };
        let mut rich = Rich::default();
        let line = |rich: &mut Rich, text: &str, style: Style| {
            if !rich.text.is_empty() {
                rich.push("\n", None);
            }
            rich.push(text, Some(style));
        };
        let small = Style {
            size: Some(base.size * 0.8),
            color: Some([94, 94, 94]),
            ..Style::default()
        };
        if let Some(site) = &card.site {
            line(&mut rich, &site.to_uppercase(), small.clone());
        }
        if let Some(title) = &card.title {
            line(
                &mut rich,
                title,
                Style {
                    bold: Some(true),
                    ..link_style.clone()
                },
            );
        }
        if let Some(description) = &card.description {
            line(&mut rich, description, Style::default());
        }
        line(
            &mut rich,
            &url,
            Style {
                size: Some(base.size * 0.8),
                ..link_style
            },
        );
        let padding = 8.0;
        let laid = self.lay_out(&rich, &base, self.width - 2.0 * padding);
        self.ensure(laid.lines.first().map_or(0.0, |l| l.fit) + 2.0 * padding);
        let start = self.begin_box();
        self.y += padding;
        let (x, width) = (self.x, self.width);
        self.draw_text_above(&laid, x + padding, padding);
        self.y += padding;
        let border = self.color("base_border_color").unwrap_or([221, 221, 221]);
        let paint = BoxPaint {
            stroke: Some((border, 0.5)),
            radius: 3.0,
            ..BoxPaint::default()
        };
        self.end_box(start, x, width, paint);
        self.margin_bottom(self.block_margin());
        true
    }

    /// `ink_paragraph_in_float_box`: the lines of a paragraph beside a floated image while they
    /// fit there, the rest below it in the whole column.
    pub(super) fn paragraph_in_float_box(&mut self, rich: &Rich, base: &Base, float: FloatBox) {
        // the height of a line with its leading and the padding above it (`line_height_length`)
        let line = self.lay_out(&Rich::plain("A"), base, f32::MAX);
        let gap = line.lines.first().map_or(0.0, |l| l.gap);
        let leading = (base.line_height - 1.0) * base.size;
        let room_below = base.line_height * base.size + leading + leading / 2.0 + gap;
        let start = self.y;
        let height = (self.bottom() - start).min(float.bottom - start + room_below);
        let laid = self.lay_out(rich, base, float.width);
        let mut fitting = 0;
        let mut used = 0.0;
        for line in &laid.lines {
            if used + line.fit > height + 0.01 {
                break;
            }
            used += line.height;
            fitting += 1;
        }
        let mut y = start;
        for k in 0..fitting {
            self.pages.draw_line(&laid, k, float.left, y);
            y += laid.lines[k].height;
        }
        if fitting == laid.lines.len() {
            self.y = y;
            if self.next_name.as_deref() == Some("paragraph") {
                self.margin_bottom(self.prose_margin());
                // the next paragraph goes beside the image too, if there is room left
                if self.y < start + height {
                    self.float_box = Some(float);
                }
            } else if y < float.bottom + float.gap {
                self.y = float.bottom + float.gap;
                self.margin_bottom(self.block_margin());
            } else {
                self.margin_bottom(self.prose_margin());
            }
            return;
        }
        // the rest of the text in the whole column, below the image if nothing fitted beside it
        if fitting == 0 {
            self.y = self.y.max(float.bottom);
        } else {
            self.y = y;
        }
        let from = laid.line_start(fitting).unwrap_or(0);
        let rest = rich_slice(rich, from..rich.text.len());
        let x = self.x;
        let rest_laid = self.lay_out(&rest, base, self.width);
        self.draw_text_above(&rest_laid, x, 0.0);
        self.margin_bottom(self.prose_margin());
    }

    /// The bytes of an image (`resolve_image_path`): a data URI's, a file's (the target in
    /// `imagesdir`, from the document's directory, which it can't leave from the `safe` mode
    /// on), or with `allow-uri-read` those at a URL.
    pub(super) fn read_image(&self, target: &str, imagesdir: Option<&str>) -> Option<Rc<Vec<u8>>> {
        // a data URI: its base64 data (`Base64Encoded`)
        if let Some(rest) = target.strip_prefix("data:") {
            let (_, data) = rest.split_once(";base64,")?;
            return base64_decode(data).map(Rc::new);
        }
        let dir = imagesdir.or(self.doc_attr("imagesdir")).unwrap_or_default();
        if target.contains("://") {
            return self.read_remote(target);
        }
        if dir.contains("://") && !target.starts_with('/') {
            return self.read_remote(&format!("{}/{target}", dir.trim_end_matches('/')));
        }
        let jail = self
            .doc_attr("safe-mode-level")
            .and_then(|level| level.parse::<u32>().ok())
            .is_some_and(|level| level > 0);
        let base = self.doc_attr("docdir").unwrap_or(".");
        let base = std::path::absolute(base).ok()?;
        let path = asciidocrs_html::html5::system_path(target, dir, &base.to_string_lossy(), jail);
        std::fs::read(path).ok().map(Rc::new)
    }

    /// An image of the theme: a path from its directory, or a URL.
    pub(super) fn read_theme_image(&self, path: &str) -> Option<Rc<Vec<u8>>> {
        if path.contains("://") {
            return self.read_remote(path);
        }
        let dir = self.theme.dir.clone().unwrap_or_else(|| ".".into());
        std::fs::read(dir.join(path)).ok().map(Rc::new)
    }

    /// The bytes at a URL, read once, with `allow-uri-read`; a warning when they can't be.
    fn read_remote(&self, url: &str) -> Option<Rc<Vec<u8>>> {
        if let Some(read) = self.remote.borrow().get(url) {
            return read.clone();
        }
        let read = if self.doc_attr("allow-uri-read").is_none() {
            eprintln!(
                "asciidocrs-pdf: WARNING: cannot embed remote image: {url} (allow-uri-read \
                 attribute not enabled)"
            );
            None
        } else {
            match asciidocrs_html::fetch::fetch(url) {
                Ok(fetched) => Some(Rc::new(fetched.bytes)),
                Err(e) => {
                    eprintln!(
                        "asciidocrs-pdf: WARNING: could not retrieve remote image: {url}; {e}"
                    );
                    None
                }
            }
        };
        self.remote
            .borrow_mut()
            .insert(url.to_owned(), read.clone());
        read
    }
}

/// Base64 data, decoded (padding and whitespace ignored); `None` if it isn't base64.
fn base64_decode(data: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in data.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}
