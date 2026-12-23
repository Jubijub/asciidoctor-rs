//! Inline content: the model's inlines as rich text, with the styles of the theme's roles, of
//! the HTML elements of passthroughs, and inline images.

use super::*;

/// The character an inline image takes the place of (Prawn's U+2063), spaced to the image's
/// width: a private use character, which the shaper doesn't drop as it drops U+2063.
const IMAGE_PLACEHOLDER: &str = "\u{F8FF}";

impl Layout<'_> {
    /// The style of a role (`role_<name>_*` of the theme, `Transform#initialize`) over `s`:
    /// its font size (`em` or `%` of the size there), color, family and style, and its text
    /// decoration; `underline` and `line-through` decorate, `big` and `small` scale the text
    /// as `base_font_size_large` and `base_font_size_small` (else by 7/6 and 5/6) unless the
    /// theme styles them.
    fn apply_role(&self, s: &mut Style, role: &str, base: &Base) {
        let key = |k: &str| format!("role_{role}_{k}");
        let styled = [
            "font_size",
            "font_color",
            "font_family",
            "font_style",
            "text_decoration",
        ]
        .iter()
        .any(|k| self.theme.get(&key(k)).is_some());
        let current = s.size.unwrap_or(base.size);
        let em = |v: f32| Some(v * current);
        if !styled {
            let ratio = |large: &str, default: f32| {
                let base_size = self.num("base_font_size").unwrap_or(12.0);
                self.num(large)
                    .map_or(default, |l| (l / base_size * 1e5).round() / 1e5)
            };
            match role {
                "underline" => s.underline = true,
                "line-through" => s.strikethrough = true,
                "big" => s.size = em(ratio("base_font_size_large", 1.1667)),
                "small" => s.size = em(ratio("base_font_size_small", 0.8333)),
                _ => {}
            }
            return;
        }
        match self.theme.get(&key("font_size")) {
            Some(Value::Str(v)) => {
                let v = v.trim();
                let size = if let Some(n) = v.strip_suffix("em") {
                    n.parse::<f32>().ok().and_then(em)
                } else if let Some(n) = v.strip_suffix('%') {
                    n.parse::<f32>().ok().and_then(|n| em(n / 100.0))
                } else {
                    v.parse::<f32>().ok()
                };
                s.size = size.or(s.size);
            }
            Some(v) => s.size = v.as_f64().map(|v| v as f32).or(s.size),
            None => {}
        }
        if let Some(color) = self.color(&key("font_color")) {
            s.color = Some(color);
        }
        if let Some(family) = self.str(&key("font_family")) {
            s.family = Some(family.to_owned());
        }
        if let Some(font_style) = self.str(&key("font_style")) {
            let (bold, italic) = match font_style {
                "bold" => (true, false),
                "italic" => (false, true),
                "bold_italic" => (true, true),
                "normal_italic" => (false, true),
                _ => (false, false),
            };
            s.bold = Some(bold);
            s.italic = Some(italic);
        }
        match self.str(&key("text_decoration")) {
            Some("underline") => s.underline = true,
            Some("line-through") => s.strikethrough = true,
            _ => {}
        }
    }

    /// An inline image (`convert_inline_image`, `InlineImageArranger`): its width (an
    /// explicit one, `%` of the column, a scale of its own; else its own, within the column),
    /// its height (within the page, a line's with `fit=line`), and whether it makes its line
    /// higher (more than 1.5 times its font's height: then the font size that gives the line
    /// that height); with the size its placeholder takes and the character spacing that makes
    /// it as wide as the image. `None` when it can't be read.
    fn inline_image(
        &mut self,
        target: &str,
        attributes: &std::collections::BTreeMap<String, String>,
        style: &Style,
        base: &Base,
    ) -> Option<(text::InlineImage, f32, f32)> {
        let data = self.read_image(target, attributes.get("imagesdir").map(String::as_str))?;
        let svg = crate::page::is_svg(&data);
        let available = self.width;
        let page_height = self.bottom() - self.margin[0];
        let intrinsic = |data: &[u8], requested: Option<f32>| -> Option<(f32, f32)> {
            if svg {
                crate::page::svg_size(data, (available, page_height), requested)
                    .map(|(w, h, _)| (w, h))
            } else {
                crate::page::image_size(data).map(|(w, h)| (w as f32 * 0.75, h as f32 * 0.75))
            }
        };
        let (own_w, own_h) = intrinsic(&data, None)?;
        let attr = |n: &str| attributes.get(n).map(String::as_str);
        let pct = |v: &str| {
            v.strip_suffix('%')
                .and_then(|p| p.trim().parse::<f32>().ok())
        };
        let lead = |v: &str| -> f32 {
            let end = v
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(v.len());
            v[..end].parse().unwrap_or(0.0)
        };
        // `resolve_explicit_width` without bounds, then the arranger's `image_width`
        let explicit = if let Some(w) = attr("pdfwidth") {
            if let Some(p) = pct(w) {
                Some(p / 100.0 * available)
            } else if let Some(iw) = w.strip_suffix("iw") {
                Some(own_w * lead(iw) / 100.0)
            } else {
                Some(self.measure(Some(w)).unwrap_or_else(|| lead(w)))
            }
        } else if let Some(scale) = attr("scale") {
            Some(own_w * lead(scale) / 100.0)
        } else if let Some(w) = attr("scaledwidth") {
            Some(match pct(w) {
                Some(p) => p / 100.0 * available,
                None => self.measure(Some(w)).unwrap_or(0.0),
            })
        } else if let Some(w) = attr("width") {
            match pct(w) {
                Some(p) => Some(p / 100.0 * available),
                None if !w.is_empty() && w.chars().all(|c| c.is_ascii_digit()) => {
                    w.parse::<f32>().ok().map(|w| w * 0.75)
                }
                None => None,
            }
        } else {
            None
        };
        let mut width = explicit.unwrap_or(own_w).min(available);
        // the font of the line
        let mut font = base.clone();
        if let Some(size) = style.size {
            font.size = size;
        }
        if let Some(family) = &style.family {
            font.family = family.clone();
        }
        font.line_height = 1.0;
        font.normalize = false;
        let probe = self.lay_out(&Rich::plain("x"), &font, f32::MAX);
        let (font_height, descender) = probe
            .lines
            .first()
            .map_or((font.size * 1.2, font.size * 0.2), |l| {
                (l.height, l.fit - l.baseline)
            });
        let max_height = if attr("fit") == Some("line") {
            font_height.min(page_height)
        } else {
            page_height
        };
        let mut height = if svg {
            intrinsic(&data, Some(width)).map_or(own_h, |(_, h)| h)
        } else {
            width * own_h / own_w.max(0.001)
        };
        if height > max_height {
            width *= max_height / height;
            height = max_height;
        }
        let tall = height > font_height * 1.5;
        let size = if tall {
            height * font.size / font_height
        } else {
            font.size
        };
        // the placeholder takes the image's width (Prawn measures its U+2063 as nothing): the
        // character spacing makes up for the width of ours
        let mut sized = font.clone();
        sized.size = size;
        let placeholder = self.lay_out(&Rich::plain(IMAGE_PLACEHOLDER), &sized, f32::MAX);
        let drawn = placeholder.lines.first().map_or(0.0, Line::width);
        let image = text::InlineImage {
            data,
            width,
            height,
            tall,
            descender,
        };
        Some((image, size, width - drawn))
    }

    /// The box drawn behind a key, a button, a code span, a link or a highlight
    /// (`<category>_background_color`, `_border_width`, `_border_color`, `_border_offset`,
    /// `_border_radius`; `Transform`'s theme settings): none unless it has a background or (but a
    /// link and a highlight) a border. A new one for each fragment, so that two side by side are
    /// two boxes.
    fn text_box(&self, category: &str) -> Option<Rc<text::TextBox>> {
        let key = |k: &str| format!("{category}_{k}");
        let fill = self.color(&key("background_color"));
        let bordered = matches!(category, "button" | "codespan" | "kbd");
        let width = bordered.then(|| self.num(&key("border_width"))).flatten();
        if fill.is_none() && width.is_none() {
            return None;
        }
        let border = width.map(|w| (self.border_color(&key("border_color")), w));
        Some(Rc::new(text::TextBox {
            offset: self.num(&key("border_offset")).unwrap_or(0.0),
            fill,
            border,
            radius: if bordered {
                self.num(&key("border_radius")).unwrap_or(0.0)
            } else {
                0.0
            },
        }))
    }

    /// The style of an HTML element of a passthrough (`<strong>`, `<a href>`...), over `s`.
    fn apply_tag(&self, s: &mut Style, (name, attributes): &Tag) {
        let attr = |n: &str| {
            attributes
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, v)| v.as_str())
        };
        match name.as_str() {
            "strong" | "menu" => s.bold = Some(true),
            "button" => {
                s.bold = Some(true);
                s.boxed = self.text_box("button");
            }
            "em" => s.italic = Some(true),
            "code" | "kbd" => {
                s.family = self
                    .str("codespan_font_family")
                    .map(str::to_owned)
                    .or(s.family.take());
                if name == "code" {
                    s.color = self.color("codespan_font_color").or(s.color);
                    s.boxed = self.text_box("codespan");
                } else {
                    s.color = self.color("kbd_font_color").or(s.color);
                    s.boxed = self.text_box("kbd");
                }
            }
            "mark" => {
                s.color = self.color("mark_font_color").or(s.color);
                s.boxed = self.text_box("mark");
            }
            "del" => s.strikethrough = true,
            "span" => {
                for role in attr("class").unwrap_or_default().split_whitespace() {
                    self.apply_role(s, role, &self.base("base", None));
                }
            }
            "sup" => s.script = Some(Script::Super),
            "sub" => s.script = Some(Script::Sub),
            "a" => {
                if let Some(href) = attr("href") {
                    s.link = Some(Rc::from(href));
                }
                s.color = self.color("link_font_color").or(s.color);
                s.boxed = self.text_box("link").or(s.boxed.take());
            }
            "font" => {
                if let Some(color) = attr("color")
                    && let Some(rgb) = hex_color(color.trim_start_matches('#'))
                {
                    s.color = Some(rgb);
                }
                // `size`: points, or `em` of the size there
                if let Some(size) = attr("size") {
                    let current = s.size.unwrap_or_else(|| self.base("base", None).size);
                    s.size = match size.strip_suffix("em") {
                        Some(em) => em.parse::<f32>().ok().map(|em| em * current),
                        None => size.parse::<f32>().ok(),
                    }
                    .or(s.size);
                }
            }
            _ => {}
        }
    }

    /// The font of a code span (`codespan_font_family`, `codespan_font_color`), over `s`.
    fn codespan_font(&self, s: &mut Style) {
        s.family = self
            .str("codespan_font_family")
            .map(str::to_owned)
            .or(s.family.take());
        s.color = self.color("codespan_font_color").or(s.color);
    }

    /// A style with those of the HTML elements that passthroughs opened.
    fn in_open_tags(&self, style: &Style) -> Style {
        let mut s = style.clone();
        for tag in &self.open_tags {
            self.apply_tag(&mut s, tag);
        }
        s
    }

    /// The text of inlines, with the styles of their spans.
    pub(super) fn rich(&mut self, inlines: &[Inline], base: &Base) -> Rich {
        let mut rich = Rich::default();
        let outer = std::mem::take(&mut self.open_tags);
        self.inlines(&mut rich, inlines, &Style::default(), base);
        self.open_tags = outer;
        rich
    }

    fn inlines(&mut self, rich: &mut Rich, inlines: &[Inline], style: &Style, base: &Base) {
        for (k, inline) in inlines.iter().enumerate() {
            // whether the text before is a sibling's (`Transform#apply` strips the space that
            // starts a text after one that ends with a space, among siblings)
            self.after_text =
                k > 0 && matches!(inlines[k - 1], Inline::Text { .. } | Inline::Pass { .. });
            let markup = matches!(inline, Inline::Text { value, raw: true, .. }
                if markup(&asciidocrs_parser::subs::unmark(value)).is_some());
            if markup || self.open_tags.is_empty() {
                self.inline(rich, inline, style, base);
            } else {
                // in the elements a passthrough opened
                let s = self.in_open_tags(style);
                self.inline(rich, inline, &s, base);
            }
        }
    }

    pub(super) fn inline(&mut self, rich: &mut Rich, inline: &Inline, style: &Style, base: &Base) {
        match inline {
            // a concealed index term shows nothing (the index gathers it beforehand)
            Inline::IndexTerms { .. } => {}
            Inline::Text {
                value, raw: true, ..
            } if markup(&asciidocrs_parser::subs::unmark(value)).is_some() => {
                // HTML in a passthrough, which asciidoctor-pdf's text formatter reads; its
                // elements may close in a later passthrough
                let value = asciidocrs_parser::subs::unmark(value);
                for token in markup(&value).unwrap_or_default() {
                    match token {
                        Markup::Open(tag) => self.open_tags.push(tag),
                        Markup::Close(name) => {
                            if let Some(k) = self.open_tags.iter().rposition(|(n, _)| *n == name) {
                                self.open_tags.remove(k);
                            }
                        }
                        Markup::Break => rich.push("\u{2028}", styled(style)),
                        Markup::Text(text) => {
                            let s = self.in_open_tags(style);
                            let text = asciidocrs_parser::subs::decode_references(&text);
                            rich.push(&text, styled(&s));
                        }
                    }
                }
            }
            Inline::Text { value, raw, .. } => {
                let value = asciidocrs_parser::subs::unmark(value);
                let mut value = if *raw {
                    asciidocrs_parser::subs::decode_references(&value)
                } else {
                    value
                };
                if !self.keep_newlines {
                    // the line break after a hard line break is the break
                    if rich.text.ends_with('\u{2028}') && value.starts_with('\n') {
                        value.remove(0);
                    }
                    value = value.replace('\n', " ");
                    // prose is normalized (`Transform#apply` with `normalize_space`): a run of
                    // spaces is one, and text after a space starts without one. A table cell of
                    // several paragraphs isn't, but its whitespace is squeezed (`tr_s`) within
                    // each piece of text, not across markup
                    while value.contains("  ") {
                        value = value.replace("  ", " ");
                    }
                    if !self.unnormalized && self.after_text && rich.text.ends_with(' ') {
                        value = value.trim_start_matches(' ').to_owned();
                    }
                }
                rich.push(&value, styled(style));
            }
            Inline::Span {
                variant,
                inlines,
                attrlist,
                ..
            } => {
                let mut s = style.clone();
                // the roles of `[.role]#text#` (`<span class="role">`)
                let roles = attrlist
                    .as_deref()
                    .and_then(|a| asciidocrs_html::html5::quoted_text_attributes(a).1);
                for role in roles.iter().flat_map(|r| r.split_whitespace()) {
                    self.apply_role(&mut s, role, base);
                }
                match variant {
                    SpanVariant::Strong => s.bold = Some(true),
                    SpanVariant::Emphasis => s.italic = Some(true),
                    SpanVariant::Code => {
                        self.codespan_font(&mut s);
                        s.boxed = self.text_box("codespan").or(s.boxed);
                    }
                    SpanVariant::Superscript => s.script = Some(Script::Super),
                    SpanVariant::Subscript => s.script = Some(Script::Sub),
                    SpanVariant::DoubleQuoted => {
                        rich.push("\u{201c}", styled(style));
                        self.inlines(rich, inlines, &s, base);
                        rich.push("\u{201d}", styled(style));
                        return;
                    }
                    SpanVariant::SingleQuoted => {
                        rich.push("\u{2018}", styled(style));
                        self.inlines(rich, inlines, &s, base);
                        rich.push("\u{2019}", styled(style));
                        return;
                    }
                    // `#text#` is a highlight (`<mark>`); with attributes, a span
                    SpanVariant::Mark if attrlist.is_none() => {
                        s.color = self.color("mark_font_color").or(s.color);
                        s.boxed = self.text_box("mark").or(s.boxed);
                    }
                    SpanVariant::Mark => {}
                }
                self.inlines(rich, inlines, &s, base);
            }
            Inline::Ref { .. } => self.inline_ref(rich, inline, style, base),
            // inline stem, and `[x-]+text+`, as code (`convert_inline_quoted`)
            Inline::Pass {
                name,
                monospace,
                inlines,
                ..
            } if *monospace
                || matches!(name.as_deref(), Some("stem:" | "latexmath:" | "asciimath:")) =>
            {
                let mut s = style.clone();
                self.codespan_font(&mut s);
                self.inlines(rich, inlines, &s, base);
            }
            Inline::Pass { inlines, .. } | Inline::IndexTerm { inlines, .. } => {
                self.inlines(rich, inlines, style, base)
            }
            Inline::Image { icon: true, .. } => self.inline_icon(rich, inline, style, base),
            Inline::Image {
                target,
                attributes,
                alt: inlines,
                ..
            } => {
                if let Some(image) = self.inline_image(target, attributes, style, base) {
                    let mut s = style.clone();
                    if let Some(link) = attributes.get("link") {
                        s.link = Some(Rc::from(link.as_str()));
                    }
                    s.size = Some(image.1);
                    s.spacing = Some(image.2);
                    s.image = Some(Rc::new(image.0));
                    rich.push(IMAGE_PLACEHOLDER, Some(s));
                    return;
                }
                // its alt text, as asciidoctor-pdf shows an image it can't find
                // (`convert_inline_image`)
                rich.push("[", styled(style));
                self.inlines(rich, inlines, style, base);
                rich.push("]", styled(style));
            }
            Inline::Footnote { .. } => self.inline_footnote(rich, inline, style, base),
            // `convert_inline_kbd`: the keys in the kbd font, `kbd_separator_content` between them
            Inline::Kbd { keys, .. } => {
                let mut s = style.clone();
                s.family = self
                    .str("kbd_font_family")
                    .or(self.str("codespan_font_family"))
                    .map(str::to_owned)
                    .or(s.family);
                s.color = self.color("kbd_font_color").or(s.color);
                let separator = self
                    .str("kbd_separator_content")
                    .unwrap_or("+\u{200b}")
                    .to_owned();
                for (k, key) in keys.iter().enumerate() {
                    if k > 0 {
                        rich.push(&separator, styled(style));
                    }
                    // each key in a box of its own
                    s.boxed = self.text_box("kbd");
                    rich.push(key, styled(&s));
                }
            }
            // `convert_inline_button`: `button_content` (`[%s]` with thin spaces), in bold
            Inline::Button { inlines } => {
                let mut s = style.clone();
                s.bold = Some(
                    self.str("button_font_style")
                        .is_none_or(|f| f.contains("bold")),
                );
                s.boxed = self.text_box("button");
                let content = self.str("button_content").unwrap_or("%s").to_owned();
                let (before, after) = content.split_once("%s").unwrap_or((&content, ""));
                rich.push(before, styled(&s));
                self.inlines(rich, inlines, &s, base);
                rich.push(after, styled(&s));
            }
            // `convert_inline_menu`: the items in bold (`menu_font_style`), separated by
            // `menu_caret_content` (markup)
            Inline::Menu { items, .. } => {
                let mut s = style.clone();
                s.bold = Some(
                    self.str("menu_font_style")
                        .is_none_or(|f| f.contains("bold")),
                );
                let caret = self
                    .str("menu_caret_content")
                    .unwrap_or("\u{a0}\u{203a} ")
                    .to_owned();
                for (k, item) in items.iter().enumerate() {
                    if k > 0 {
                        let caret = Inline::Text {
                            value: caret.clone(),
                            raw: true,
                            location: None,
                        };
                        self.inlines(rich, std::slice::from_ref(&caret), &s, base);
                    }
                    self.inlines(rich, item, &s, base);
                }
            }
            Inline::Anchor {
                id,
                reftext,
                bibliography: true,
                ..
            } => rich.push(
                &format!("[{}]", reftext.as_ref().unwrap_or(id)),
                styled(style),
            ),
            Inline::Anchor { .. } => {}
            Inline::Break { .. } => rich.push("\u{2028}", None),
            Inline::Callout { number, .. } => {
                let mut s = style.clone();
                s.family = self
                    .str("conum_font_family")
                    .map(str::to_owned)
                    .or(s.family);
                s.color = self.color("conum_font_color").or(s.color);
                rich.push(&circled(number.parse().unwrap_or(0)), Some(s));
            }
        }
    }

    /// `convert_inline_anchor`: a link or a cross reference, with the text of its target when it
    /// has none.
    fn inline_ref(&mut self, rich: &mut Rich, inline: &Inline, style: &Style, base: &Base) {
        let Inline::Ref {
            variant,
            target,
            inlines,
            xref,
            attributes,
            ..
        } = inline
        else {
            return;
        };
        let mut s = style.clone();
        s.color = self.color("link_font_color").or(s.color);
        s.boxed = self.text_box("link").or(s.boxed);
        // a document included in this one is this one
        let this_document = xref.as_ref().filter(|x| {
            x.src2src
                && x.path.as_ref().is_some_and(|path| {
                    self.doc_attr("docname") == Some(path.as_str())
                        || self.parse.source_map.includes(path)
                })
        });
        let fragment = this_document.map(|x| x.fragment.clone().unwrap_or_default());
        let target = fragment.as_ref().unwrap_or(target);
        // a cross reference to another document: its file (`path.pdf`)
        if this_document.is_none()
            && let Some(x) = xref
            && let Some(path) = &x.path
        {
            let suffix = if x.src2src {
                self.doc_attr("relfilesuffix")
                    .or(self.doc_attr("outfilesuffix"))
                    .unwrap_or(".pdf")
            } else {
                ""
            };
            let file = format!(
                "{}{path}{suffix}",
                self.doc_attr("relfileprefix").unwrap_or_default()
            );
            let href = match &x.fragment {
                Some(f) => format!("{file}#{f}"),
                None => file.clone(),
            };
            s.link = Some(Rc::from(href.as_str()));
            if inlines.is_empty() {
                rich.push(&file, styled(&s));
            } else {
                self.inlines(rich, inlines, &s, base);
            }
            return;
        }
        let internal = *variant == RefVariant::Xref && !target.contains('#');
        // a reference to a section by its title (`resolve_id`), when no id is so named
        let resolved;
        let target = match self.title_ids.get(target) {
            Some(id)
                if internal
                    && !self.titles.contains_key(target)
                    && !self.dests.contains_key(target)
                    && (target.contains(' ') || target.to_lowercase() != *target) =>
            {
                resolved = id.clone();
                &resolved
            }
            _ => target,
        };
        s.link = Some(Rc::from(if internal {
            format!("#{target}")
        } else {
            target.clone()
        }));
        let mut role = attributes.get("role").cloned();
        let media = self.doc_attr("media").unwrap_or("screen").to_owned();
        // for print, an email whose text is its address is bare (`convert_inline_anchor`)
        let mut shown = target.clone();
        if media != "screen"
            && *variant == RefVariant::Link
            && let Some(address) = target.strip_prefix("mailto:")
        {
            if address == model::plain_text(inlines) {
                role = Some(role.map_or("bare".to_owned(), |r| format!("{r} bare")));
            }
            if self.attr_here("hide-uri-scheme").is_some() {
                shown = address.to_owned();
            }
        }
        let role = role.as_deref();
        let bare = role.is_some_and(|r| r.split(' ').any(|r| r == "bare"));
        // the URL after the text (`show-link-uri`, by default for print)
        let show_uri = *variant == RefVariant::Link
            && !bare
            && (self.attr_here("show-link-uri").is_some()
                || (media != "screen" && !self.parse.attributes.is_locked("show-link-uri")));
        if *variant == RefVariant::Link
            && bare
            && (role == Some("bare") || !role.is_some_and(|r| r.contains("nobreak")))
        {
            // a URL may break after its slashes (`breakable_uri`)
            let text = model::plain_text(inlines);
            rich.push(&breakable_uri(&text), styled(&s));
        } else if !inlines.is_empty() {
            self.inlines(rich, inlines, &s, base);
        } else if let Some(title) = internal.then(|| self.titles.get(target)).flatten() {
            // the reference text, or the title, of the target
            let mut title = title.clone();
            let xrefstyle = attributes
                .get("xrefstyle")
                .map(String::as_str)
                .or_else(|| self.attr_here("xrefstyle"));
            if let (Some(style), Some(numbering)) = (xrefstyle, self.numberings.get(target)) {
                title =
                    numbering.text(style, title, |name| self.attr_here(name).map(str::to_owned));
            }
            self.inlines(rich, &title, &s, base);
        } else {
            rich.push(&format!("[{target}]"), styled(&s));
        }
        if show_uri {
            if self.attr_here("hide-uri-scheme").is_some()
                && let Some((_, rest)) = shown.split_once("://")
            {
                shown = rest.to_owned();
            }
            rich.push(" [", styled(style));
            let mut small = style.clone();
            small.size = Some(style.size.unwrap_or(base.size) * 0.85);
            rich.push(&breakable_uri(&shown), Some(small));
            rich.push("]", styled(style));
        }
    }

    /// `convert_inline_icon`: under `:icons: font`, the icon's character in the font of its set;
    /// else (or when there's no such icon) its alt text, bracketed (an image icon: its name).
    fn inline_icon(&mut self, rich: &mut Rich, inline: &Inline, style: &Style, base: &Base) {
        let Inline::Image {
            icon: true,
            target,
            attributes,
            alt,
            ..
        } = inline
        else {
            return;
        };
        let icons = self.attr_here("icons");
        let found = (icons == Some("font"))
            .then(|| {
                crate::icons::resolve(
                    target,
                    attributes.get("set").map(String::as_str),
                    self.doc_attr("icon-set"),
                )
            })
            .flatten();
        match found {
            Some((set, glyph)) => {
                let mut s = style.clone();
                s.family = Some(set.to_owned());
                let size = s.size.unwrap_or(base.size);
                match attributes.get("size").map(String::as_str) {
                    Some("lg") => s.size = Some(size * 1.333),
                    Some("fw") | None => {}
                    Some(n) => {
                        let n: f32 = n.trim_end_matches('x').parse().unwrap_or(1.0);
                        s.size = Some(size * n);
                    }
                }
                rich.push(&glyph.to_string(), Some(s));
            }
            // an image icon, as high as its line (`fit="line"`)
            None if icons.is_some() && icons != Some("font") => {
                let mut fit = std::collections::BTreeMap::new();
                fit.insert("fit".to_owned(), "line".to_owned());
                fit.insert("imagesdir".to_owned(), self.icons_dir());
                let file = self.icon_target(target);
                match self.inline_image(&file, &fit, style, base) {
                    Some(image) => {
                        let mut s = style.clone();
                        s.size = Some(image.1);
                        s.spacing = Some(image.2);
                        s.image = Some(Rc::new(image.0));
                        rich.push(IMAGE_PLACEHOLDER, Some(s));
                    }
                    None => rich.push(&format!("[{target}]"), styled(style)),
                }
            }
            None => {
                rich.push("[", styled(style));
                self.inlines(rich, alt, style, base);
                rich.push("]", styled(style));
            }
        }
    }

    /// `convert_inline_footnote`: the number of a footnote, whose text is kept for the end of the
    /// document.
    fn inline_footnote(&mut self, rich: &mut Rich, inline: &Inline, style: &Style, base: &Base) {
        let Inline::Footnote {
            id,
            inlines,
            reference,
            unresolved,
            location,
        } = inline
        else {
            return;
        };
        // `<sup>[n]</sup>` (`convert_inline_footnote`); a reference has the number of
        // the footnote with its id, an unresolved one its id in red
        let mut s = style.clone();
        s.script = Some(Script::Super);
        // kept with the text before it (`<sup class="wj">`)
        s.joined = true;
        let label = if *unresolved {
            s.color = self
                .color("role_unresolved_font_color")
                .or(Some([255, 0, 0]));
            format!("[{}]", id.as_deref().unwrap_or_default())
        } else if *reference {
            s.color = self.color("link_font_color").or(s.color);
            let index = id
                .as_ref()
                .and_then(|id| self.footnote_ids.get(id))
                .copied();
            format!("[{}]", index.unwrap_or(self.footnotes.len()))
        } else {
            s.color = self.color("link_font_color").or(s.color);
            // once, though its text may be laid out more than once (measured first)
            let index = match location.and_then(|l| self.footnote_at.get(&l)) {
                Some(&index) => index,
                None => {
                    let note = self.rich(inlines, base);
                    self.footnotes.push(note);
                    let index = self.footnotes.len();
                    if let Some(l) = location {
                        self.footnote_at.insert(*l, index);
                    }
                    if let Some(id) = id {
                        self.footnote_ids.entry(id.clone()).or_insert(index);
                    }
                    index
                }
            };
            format!("[{index}]")
        };
        rich.push(&label, Some(s));
    }
}

/// A style for [`Rich::push`]: none when it changes nothing.
fn styled(s: &Style) -> Option<Style> {
    (s != &Style::default()).then(|| s.clone())
}

/// `breakable_uri`: a zero-width space after each `/`, `?`, `&` and `#` of the address of a
/// URL (after its scheme), but not before its last character.
fn breakable_uri(uri: &str) -> String {
    let (scheme, address) = match uri.find("://") {
        Some(k) => uri.split_at(k + 3),
        None => ("", uri),
    };
    let mut out = String::from(scheme);
    let count = address.chars().count();
    for (k, c) in address.chars().enumerate() {
        out.push(c);
        // not after the last character, nor before it
        if matches!(c, '/' | '?' | '&' | '#') && k + 2 < count {
            out.push('\u{200b}');
        }
    }
    out
}

/// A piece of the HTML of a passthrough.
enum Markup {
    Text(String),
    Open(Tag),
    Close(String),
    Break,
}

/// The raw text of a passthrough as asciidoctor-pdf's text formatter (`parser.treetop`) reads
/// it: text, line breaks, and the elements it knows opening and closing (they may close in
/// another passthrough). `None` when there is no element, or something it can't parse
/// (another element, a lone `<`), when the text is shown as it is.
fn markup(value: &str) -> Option<Vec<Markup>> {
    const ELEMENTS: [&str; 13] = [
        "a", "strong", "em", "code", "font", "span", "button", "kbd", "sup", "sub", "mark", "menu",
        "del",
    ];
    if !value.contains('<') {
        return None;
    }
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(k) = rest.find('<') {
        if k > 0 {
            out.push(Markup::Text(rest[..k].to_owned()));
        }
        let end = rest[k..].find('>')? + k;
        let tag = &rest[k + 1..end];
        rest = &rest[end + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim();
            if !ELEMENTS.contains(&name) {
                return None;
            }
            out.push(Markup::Close(name.to_owned()));
            continue;
        }
        let tag = tag.trim_end_matches('/').trim_end();
        let (name, attrs) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        let attributes = parse_tag_attributes(attrs)?;
        match name {
            "br" => out.push(Markup::Break),
            "img" => {}
            _ if ELEMENTS.contains(&name) => out.push(Markup::Open((name.to_owned(), attributes))),
            _ => return None,
        }
    }
    if !rest.is_empty() {
        out.push(Markup::Text(rest.to_owned()));
    }
    Some(out)
}

/// The attributes of an element: `name="value"` or `name='value'`, separated by blanks.
fn parse_tag_attributes(mut s: &str) -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    loop {
        s = s.trim_start();
        if s.is_empty() {
            return Some(out);
        }
        let eq = s.find('=')?;
        let name = s[..eq].trim().to_owned();
        let after = &s[eq + 1..];
        let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let close = after[1..].find(quote)? + 1;
        out.push((name, after[1..close].to_owned()));
        s = &after[close + 1..];
    }
}
