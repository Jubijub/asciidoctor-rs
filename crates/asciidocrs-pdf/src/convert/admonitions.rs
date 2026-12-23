//! Admonitions (`convert_admonition`) and their icons.

use super::*;

/// The icon of an admonition: its set and character, colour, the width of its column and its
/// size.
struct AdmonitionIcon {
    set: &'static str,
    glyph: char,
    color: Rgb,
    /// An image icon (`:icons:` other than `font`, or an `icon` of the block's own) in place of
    /// the character: its data, and its height for a width of 1.
    image: Option<(Rc<Vec<u8>>, f32)>,
    width: f32,
    size: f32,
}

impl Layout<'_> {
    /// `convert_admonition`: the label in a column on the left, centred on the content, a rule
    /// after it, then the content; with the padding of the theme around each.
    pub(super) fn admonition(&mut self, block: &Block) {
        let name = block.variant.as_deref().unwrap_or("note");
        let label = block
            .caption
            .clone()
            .or_else(|| self.doc_attr(&format!("{name}-caption")).map(str::to_owned))
            .unwrap_or_else(|| name.to_uppercase());
        let label = match self.str("admonition_label_text_transform") {
            Some("uppercase") => label.to_uppercase(),
            Some("lowercase") => label.to_lowercase(),
            _ => label,
        };
        let mut label_base = self.base("admonition_label", None);
        label_base.align = Alignment::Left;
        label_base.line_height = 1.0;
        let cpad = expand_box(self.theme.get("admonition_padding"), [4.0, 12.0, 4.0, 12.0]);
        let lpad = match self.theme.get("admonition_label_padding") {
            Some(v) => expand_box(Some(v), cpad),
            None => cpad,
        };
        // the label's width (`rendered_width_of_string`), at least `admonition_label_min_width`
        let natural = self
            .lay_out(&Rich::plain(&label), &label_base, self.width)
            .lines
            .iter()
            .flat_map(|l| l.runs.iter().map(|r| r.x + r.width))
            .fold(0.0, f32::max);
        // under `:icons: font`, an icon (`admonition_icon_data`): its column `size` wide, the
        // icon `scale` of that
        let icon = self.admonition_icon(block, name);
        let label_width = match &icon {
            Some(icon) => icon.width,
            None => natural,
        }
        .max(self.num("admonition_label_min_width").unwrap_or(0.0));
        label_base.align = match self.str("admonition_label_text_align") {
            Some("left") => Alignment::Left,
            Some("right") => Alignment::Right,
            _ => Alignment::Center,
        };
        let label_laid = self.lay_out(&Rich::plain(&label), &label_base, label_width);
        let rule_color = self.border_color("admonition_column_rule_color");
        let rule_width = self.num("admonition_column_rule_width").unwrap_or(0.0);
        self.ensure(label_laid.height() + cpad[0] + cpad[2]);
        let start = self.begin_box();
        let (x, width) = (self.x, self.width);
        let label_x = x + lpad[3];
        let rule_x = label_x + label_width + lpad[1];
        self.x = rule_x + cpad[3];
        self.width = x + width - cpad[1] - self.x;
        self.y += cpad[0];
        // the title as a caption, without the label (`ink_caption ... labeled: false`)
        self.caption(block, false, false);
        self.padded_content(block, cpad[2]);
        self.y += cpad[2];
        self.x = x;
        self.width = width;
        // its background and border, if the theme gives them
        let fill = self.color("admonition_background_color");
        let border_width = self.border_width("admonition").unwrap_or(0.0);
        let border = (border_width > 0.0)
            .then(|| (self.border_color("admonition_border_color"), border_width));
        let paint = self.block_paint("admonition", fill, border);
        self.end_box(start, x, width, paint);
        // the label, centred on the block (on its first page)
        let first_bottom = if self.pages.cursor == start.page {
            self.y
        } else {
            self.bottom()
        };
        let ops = self.admonition_label(
            icon.as_ref(),
            &label_laid,
            label_base.align,
            (label_x, label_width),
            (start.y, first_bottom),
        );
        self.pages.pages[start.page].ops.extend(ops);
        // the rule, on each page the block spans
        if rule_width > 0.0 {
            for page in start.page..=self.pages.cursor {
                let top = if page == start.page {
                    start.y
                } else {
                    self.margin[0]
                };
                let bottom = if page == self.pages.cursor {
                    self.y
                } else {
                    self.bottom()
                };
                let style = LineStyle::from_name(self.str("admonition_column_rule_style"));
                self.pages.pages[page].ops.extend(rule(
                    (rule_x, top, rule_x, bottom),
                    rule_color,
                    rule_width,
                    style,
                ));
            }
        }
        self.margin_bottom(self.block_margin());
    }

    /// The label of an admonition, centred on the part of the block on its first page (from
    /// `top_y` to `bottom`), in a column at `label_x`: its image icon, its font icon, or its text.
    fn admonition_label(
        &mut self,
        icon: Option<&AdmonitionIcon>,
        label_laid: &Laid,
        align: Alignment,
        (label_x, label_width): (f32, f32),
        (top_y, bottom): (f32, f32),
    ) -> Vec<Op> {
        let mut label_ops = crate::page::Pages::new(self.pages.width, self.pages.height);
        if let Some((AdmonitionIcon { size, .. }, (data, ratio))) =
            icon.and_then(|i| Some((i, i.image.as_ref()?)))
        {
            // as wide as the icon, no higher than the block, centred on it
            let label_height = bottom - top_y;
            let (mut w, mut h) = (*size, size * ratio);
            if h > label_height {
                w *= label_height / h;
                h = label_height;
            }
            let left = match align {
                Alignment::Left => 0.0,
                Alignment::Right => label_width - w,
                _ => (label_width - w) / 2.0,
            };
            label_ops.push(Op::Image {
                x: label_x + left,
                y: top_y + (label_height - h) / 2.0,
                w,
                h,
                data: data.clone(),
            });
        } else if let Some(icon) = icon {
            // `fit_icon_to_bounds`: no larger than the block, and smaller when the font is
            // taller than its size; then centred
            let label_height = bottom - top_y;
            let preferred = icon.size.min(label_height);
            let mut base = Base {
                family: icon.set.to_owned(),
                size: preferred,
                color: icon.color,
                bold: false,
                italic: false,
                line_height: 1.0,
                align: Alignment::Start,
                normalize: false,
                own_styles: false,
            };
            let laid = self.lay_out(&Rich::plain(&icon.glyph.to_string()), &base, f32::MAX);
            let rendered = laid
                .lines
                .first()
                .and_then(|l| l.runs.first())
                .map(|run| {
                    let m = self.fonts.metrics(&run.font);
                    (m.ascender - m.descender) * preferred
                })
                .unwrap_or(preferred);
            let laid = if rendered > preferred {
                base.size = preferred / rendered * preferred;
                self.lay_out(&Rich::plain(&icon.glyph.to_string()), &base, f32::MAX)
            } else {
                laid
            };
            let advance = laid.lines.first().map_or(0.0, Line::width);
            let top = top_y + ((label_height - preferred) / 2.0).max(0.0) - laid.box_offset();
            if !laid.lines.is_empty() {
                label_ops.draw_line(&laid, 0, label_x + (label_width - advance) / 2.0, top);
            }
        } else {
            let label_y = top_y + ((bottom - top_y) - label_laid.height()).max(0.0) / 2.0;
            for k in 0..label_laid.lines.len() {
                let top = label_y + label_laid.lines[..k].iter().map(|l| l.height).sum::<f32>();
                label_ops.draw_line(label_laid, k, label_x, top);
            }
        }
        std::mem::take(&mut label_ops.pages[0].ops)
    }

    /// The icon of an admonition under `:icons: font` (`admonition_icon_data`): the theme's
    /// `admonition_icon_<type>` (`name`, `stroke_color`, `size`, `scale`) over asciidoctor-pdf's
    /// `AdmonitionIcons`. `None` without font icons, or with an `icon` of the block's own.
    fn admonition_icon(&self, block: &Block, name: &str) -> Option<AdmonitionIcon> {
        let icons = self.attr_here("icons")?;
        let own = block.metadata.attr("icon");
        let image = if icons != "font" || own.is_some() {
            Some(self.admonition_image(own, name)?)
        } else {
            None
        };
        let (default, color) = match name {
            "caution" => ("fas-fire", [0xBF, 0x34, 0x00]),
            "important" => ("fas-exclamation-circle", [0xBF, 0x00, 0x00]),
            "tip" => ("far-lightbulb", [0x11, 0x11, 0x11]),
            "warning" => ("fas-exclamation-triangle", [0xBF, 0x69, 0x00]),
            _ => ("fas-info-circle", [0x19, 0x40, 0x7C]),
        };
        let theme = match self.theme.get(&format!("admonition_icon_{name}")) {
            Some(Value::Map(map)) => Some(map),
            _ => None,
        };
        let get = |key: &str| theme.and_then(|m| m.get(key));
        let icon_name = get("name").and_then(Value::as_str).unwrap_or(default);
        // a name without a set is one of Font Awesome 4 (`fa-`)
        let (set, glyph) = crate::icons::prefixed(icon_name)
            .or_else(|| {
                let bare = icon_name.strip_prefix("fa-").unwrap_or(icon_name);
                crate::icons::resolve(bare, None, None)
            })
            .or_else(|| crate::icons::prefixed("fas-info-circle"))?;
        let color = match get("stroke_color") {
            Some(Value::Color(c)) => to_rgb(c).unwrap_or(color),
            _ => color,
        };
        let size = if image.is_some() { "width" } else { "size" };
        let width = get(size).and_then(Value::as_f64).unwrap_or(36.0) as f32;
        let scale = get("scale").and_then(Value::as_f64).unwrap_or(2.0 / 3.0) as f32;
        Some(AdmonitionIcon {
            set,
            glyph,
            color,
            image,
            width,
            size: width * scale,
        })
    }

    /// The image of an admonition's icon (`get_icon_image_path`): the block's own (`own`), or
    /// the one of its type, in `iconsdir`; and its height for a width of 1. `None` with a
    /// warning when it can't be read: the label is shown.
    fn admonition_image(&self, own: Option<&str>, name: &str) -> Option<(Rc<Vec<u8>>, f32)> {
        let target = match own {
            Some(own) if std::path::Path::new(own).extension().is_some() => own.to_owned(),
            own => self.icon_target(own.unwrap_or(name)),
        };
        let size = |data: &[u8]| {
            if crate::page::is_svg(data) {
                crate::page::svg_size(data, (self.width, self.bottom()), None)
                    .map(|(w, h, _)| (w, h))
            } else {
                crate::page::image_size(data).map(|(w, h)| (w as f32, h as f32))
            }
        };
        let found = self
            .read_image(&target, Some(&self.icons_dir()))
            .and_then(|data| {
                let (w, h) = size(&data)?;
                (w > 0.0).then_some((data, h / w))
            });
        if found.is_none() {
            let what = match own {
                Some(_) => String::new(),
                None => format!(" for {}", name.to_uppercase()),
            };
            eprintln!(
                "asciidocrs-pdf: WARNING: admonition icon image{what} not found or not readable: {target}"
            );
        }
        found
    }

    /// The file of an image icon: its name with `icontype` (`png`).
    pub(super) fn icon_target(&self, name: &str) -> String {
        format!("{name}.{}", self.doc_attr("icontype").unwrap_or("png"))
    }

    /// `iconsdir`, by default `icons` in `imagesdir`.
    pub(super) fn icons_dir(&self) -> String {
        match self.doc_attr("iconsdir") {
            Some(dir) => dir.to_owned(),
            None => match self.doc_attr("imagesdir").unwrap_or_default() {
                "" => "./images/icons".to_owned(),
                dir => format!("{dir}/icons"),
            },
        }
    }
}
