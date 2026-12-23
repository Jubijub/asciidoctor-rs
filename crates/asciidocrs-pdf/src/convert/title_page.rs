//! The title page (`ink_title_page`) and its logo.

use super::*;

impl Layout<'_> {
    /// The title page of a book: the title, the authors and the revision.
    pub(super) fn title_page(&mut self, header: &model::Header) {
        self.title_page = true;

        let align = alignment(
            self.str("title_page_text_align")
                .or(self.str("base_text_align")),
        );
        let top = |key: &str, default: f32| -> f32 {
            match self.theme.get(key) {
                Some(Value::Str(s)) if s.ends_with('%') => {
                    s.trim_end_matches('%').parse::<f32>().unwrap_or(default) / 100.0
                        * (self.pages.height - self.margin[0] - self.margin[2])
                }
                Some(v) => v.as_f64().map_or(default, |v| v as f32),
                None => default,
            }
        };
        let title_top = top("title_page_title_top", 0.55 * self.pages.height);
        self.title_logo(align);
        self.y = self.margin[0] + title_top;
        let mut base = self.base("title_page_title", Some("heading_h1"));
        base.align = align;
        let rich = self.rich(&header.title, &base);
        // the title partitioned at the last `title-separator` and a space: the title, then
        // the subtitle (`doc.doctitle partition: true`)
        let separator = self.doc_attr("title-separator").unwrap_or(":").to_owned();
        let (main, subtitle) = running::partition(&rich, &separator);
        self.space(self.num("title_page_title_margin_top").unwrap_or(0.0));
        self.text(&main, &base, 0.0);
        self.space(self.num("title_page_title_margin_bottom").unwrap_or(0.0));
        if let Some(subtitle) = subtitle
            && self.str("title_page_subtitle_display") != Some("none")
        {
            self.space(self.num("title_page_subtitle_margin_top").unwrap_or(0.0));
            let mut base = self.base("title_page_subtitle", Some("title_page"));
            base.align = align;
            self.text(&subtitle, &base, 0.0);
            self.space(self.num("title_page_subtitle_margin_bottom").unwrap_or(0.0));
        }
        if !header.authors.is_empty() {
            self.space(self.num("title_page_authors_margin_top").unwrap_or(13.0));
            let mut base = self.base("title_page_authors", None);
            base.align = align;
            let names: Vec<String> = header
                .authors
                .iter()
                .filter_map(|a| a.name.clone())
                .collect();
            self.text(&Rich::plain(&names.join(", ")), &base, 0.0);
        }
        let revision: Vec<String> = [
            self.doc_attr("revnumber").map(|r| {
                format!(
                    "{} {r}",
                    self.doc_attr("version-label").unwrap_or("Version")
                )
            }),
            self.doc_attr("revdate").map(str::to_owned),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !revision.is_empty() {
            self.space(self.num("title_page_revision_margin_top").unwrap_or(13.0));
            let mut base = self.base("title_page_revision", None);
            base.align = align;
            self.text(&Rich::plain(&revision.join(", ")), &base, 0.0);
        }
        self.new_page();
    }

    /// The logo of the title page (`ink_title_page`): `title-logo-image` (from `imagesdir`)
    /// or the theme's `title_page_logo_image` (from its directory), an image macro or a path,
    /// converted as a block image kept on the page at `title_page_logo_top` (its `top`),
    /// aligned by its `align`, `title_page_logo_align` or the title page's.
    fn title_logo(&mut self, title_align: Alignment) {
        if self.str("title_page_logo_display") == Some("none") {
            return;
        }
        let (value, from_theme) = match self.doc_attr("title-logo-image") {
            Some(v) => (v.to_owned(), false),
            None => match self.str("title_page_logo_image") {
                Some(v) => (v.to_owned(), true),
                None => return,
            },
        };
        let (path, attrlist) = image_macro(&value).unwrap_or((value.clone(), String::new()));
        let list = asciidocrs_parser::attrlist::AttrList::parse(&attrlist);
        let mut attributes = std::collections::BTreeMap::new();
        for (k, name) in ["alt", "width", "height"].iter().enumerate() {
            if let Some(Some(v)) = list.positional.get(k) {
                attributes.insert((*name).to_owned(), v.clone());
            }
        }
        for (k, v) in &list.named {
            attributes.insert(k.clone(), v.clone());
        }
        let path = if from_theme {
            let path = self.doc_attributes().substitute(&path);
            let p = std::path::Path::new(&path);
            if p.is_absolute() {
                path
            } else {
                self.theme
                    .dir
                    .clone()
                    .unwrap_or_else(|| std::path::PathBuf::from("."))
                    .join(p)
                    .to_string_lossy()
                    .into_owned()
            }
        } else {
            path
        };
        let named = |v: &str| matches!(v, "left" | "center" | "right");
        let align = attributes
            .get("align")
            .filter(|a| named(a))
            .cloned()
            .or_else(|| {
                self.str("title_page_logo_align")
                    .filter(|a| named(a))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                match title_align {
                    Alignment::Center => "center",
                    Alignment::Right | Alignment::End => "right",
                    _ => "left",
                }
                .to_owned()
            });
        attributes.insert("align".into(), align);
        let top = attributes.get("top").cloned().or_else(|| {
            self.theme
                .get("title_page_logo_top")
                .map(running::value_string)
        });
        let mut block = Block {
            name: "image".into(),
            target: Some(path),
            ..Default::default()
        };
        block.metadata.attributes = attributes.into_iter().collect();
        if from_theme {
            block
                .metadata
                .attributes
                .insert("imagesdir".into(), String::new());
        }
        let before = self.y;
        if let Some(top) = top {
            let height = self.pages.height - self.margin[0] - self.margin[2];
            self.y = if let Some(vh) = top.strip_suffix("vh") {
                vh.trim().parse::<f32>().unwrap_or(0.0) / 100.0 * self.pages.height
            } else if let Some(pct) = top.strip_suffix('%') {
                self.margin[0] + pct.trim().parse::<f32>().unwrap_or(0.0) / 100.0 * height
            } else {
                self.margin[0] + self.measure(Some(&top)).unwrap_or(0.0)
            };
        }
        let (x, width) = (self.x, self.width);
        let left = self.num("title_page_logo_margin_left").unwrap_or(0.0);
        let right = self.num("title_page_logo_margin_right").unwrap_or(0.0);
        self.x += left;
        self.width -= left + right;
        let pinned = std::mem::replace(&mut self.pinned, true);
        self.image(&block);
        self.pinned = pinned;
        (self.x, self.width) = (x, width);
        self.y = before;
    }
}
