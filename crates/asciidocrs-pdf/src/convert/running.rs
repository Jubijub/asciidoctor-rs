//! The running content: the header and the footer of each page (`ink_running_content`,
//! `allocate_running_content_layout`), and where it and the page numbers start
//! (`num_front_matter_pages`).

use super::*;

/// The attributes the running content may show that hold a title: they are set to a
/// placeholder character, which the title (with its markup) replaces once the content is
/// converted.
const TITLES: [&str; 7] = [
    "doctitle",
    "document-title",
    "document-subtitle",
    "part-title",
    "chapter-title",
    "section-title",
    "section-or-chapter-title",
];

/// The first placeholder character (`TITLES[k]` is this plus `k`), in a private use plane
/// the parser leaves alone (it marks its own substitutions from U+E000).
const PLACEHOLDER: u32 = 0xF0000;

/// What a part, a chapter or a section of the running content is on a page
/// (`SectionInfoByPage`).
#[derive(Clone)]
enum Info {
    /// Nothing (`nil`): an empty title.
    None,
    /// A title that isn't a section's: the document title, `Preface`, the title of the table
    /// of contents, an empty part after an appendix.
    Text(Rich),
    /// A section (an index into the sections).
    Section(usize),
}

/// A side of a page: `recto` (odd) or `verso` (even).
fn side_of(number: i64, inverted: bool) -> &'static str {
    let verso = number % 2 == 0;
    if verso != inverted { "verso" } else { "recto" }
}

/// A margin or padding (`expand_margin_value`), `None` for `inherit`.
fn edges(value: Option<&Value>, default: [Option<f32>; 4]) -> [Option<f32>; 4] {
    let one = |v: &Value| match v {
        Value::Str(s) if s == "inherit" => None,
        v => Some(v.as_f64().unwrap_or(0.0) as f32),
    };
    match value {
        Some(Value::Array(items)) => {
            let v: Vec<Option<f32>> = items.iter().map(one).collect();
            match v.as_slice() {
                [] => default,
                [a] => [*a; 4],
                [a, b] => [*a, *b, *a, *b],
                [a, b, c] => [*a, *b, *c, *b],
                [a, b, c, d, ..] => [*a, *b, *c, *d],
            }
        }
        Some(v) => [one(v); 4],
        None => default,
    }
}

/// `title` partitioned at the last `separator` and a space (`Document::Title`): the main
/// title and the subtitle.
pub(super) fn partition(title: &Rich, separator: &str) -> (Rich, Option<Rich>) {
    let sep = format!("{separator} ");
    match title.text.rfind(&sep) {
        Some(k) if !separator.is_empty() => (
            rich_slice(title, 0..k),
            Some(rich_slice(title, k + sep.len()..title.text.len())),
        ),
        _ => (title.clone(), None),
    }
}

/// Replaces the placeholders of `rich` by the titles, with their styles over those around
/// them.
fn splice(rich: &Rich, titles: &[Option<Rich>; 7]) -> Rich {
    let mut out = Rich::default();
    // where each offset of `rich` goes in `out`
    let mut map = vec![0; rich.text.len() + 1];
    let mut inserted = Vec::new();
    for (k, c) in rich.text.char_indices() {
        for m in &mut map[k..k + c.len_utf8()] {
            *m = out.text.len();
        }
        match (c as u32).checked_sub(PLACEHOLDER) {
            Some(n) if (n as usize) < TITLES.len() => {
                if let Some(title) = &titles[n as usize] {
                    let at = out.text.len();
                    out.text.push_str(&title.text);
                    inserted.push((at, title));
                }
            }
            _ => out.text.push(c),
        }
    }
    map[rich.text.len()] = out.text.len();
    for (range, style) in &rich.spans {
        // a span over a placeholder covers its title
        out.spans
            .push((map[range.start]..map[range.end], style.clone()));
    }
    for (at, title) in inserted {
        for (range, style) in &title.spans {
            out.spans
                .push((at + range.start..at + range.end, style.clone()));
        }
    }
    out
}

/// `transform_text`: the text in upper or lower case, its styles kept on the same
/// characters.
fn transform(rich: &Rich, how: &str) -> Rich {
    let mut out = Rich::default();
    let mut map = vec![0; rich.text.len() + 1];
    for (k, c) in rich.text.char_indices() {
        for m in &mut map[k..k + c.len_utf8()] {
            *m = out.text.len();
        }
        match how {
            "uppercase" => out.text.extend(c.to_uppercase()),
            "lowercase" => out.text.extend(c.to_lowercase()),
            _ => out.text.push(c),
        }
    }
    map[rich.text.len()] = out.text.len();
    out.spans = rich
        .spans
        .iter()
        .map(|(r, s)| (map[r.start]..map[r.end], s.clone()))
        .collect();
    out
}

/// A column of the running content: where it starts in the content box, its width and its
/// alignment.
#[derive(Clone, Copy)]
struct Column {
    x: f32,
    width: f32,
    align: Alignment,
}

/// The columns of a side (`<side>_columns`, else `columns`): left, center and right.
fn columns(spec: Option<String>, width: f32) -> [Column; 3] {
    let Some(spec) = spec else {
        return [Alignment::Left, Alignment::Center, Alignment::Right].map(|align| Column {
            x: 0.0,
            width,
            align,
        });
    };
    let specs: Vec<String> = spec
        .replace(',', " ")
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let specs: [String; 3] = match specs.as_slice() {
        [] => ["0".into(), "100".into(), "0".into()],
        [c] => ["0".into(), c.clone(), "0".into()],
        [l, r] => [l.clone(), "0".into(), r.clone()],
        [l, c, r, ..] => [l.clone(), c.clone(), r.clone()],
    };
    let parsed = specs.map(|spec| {
        let first = spec.chars().next().unwrap_or('0');
        let (align, rest) = if first.is_ascii_digit() {
            (Alignment::Left, spec.as_str())
        } else {
            let align = match first {
                '=' => Alignment::Center,
                '>' => Alignment::Right,
                _ => Alignment::Left,
            };
            (align, &spec[first.len_utf8()..])
        };
        // Ruby's `to_f`: the leading number
        let end = rest
            .char_indices()
            .find(|&(k, c)| !(c.is_ascii_digit() || c == '.' || (k == 0 && c == '-')))
            .map_or(rest.len(), |(k, _)| k);
        (align, rest[..end].parse::<f32>().unwrap_or(0.0))
    });
    let total: f32 = parsed.iter().map(|p| p.1).sum();
    let mut out = parsed.map(|(align, w)| Column {
        x: 0.0,
        width: if total > 0.0 { w / total * width } else { 0.0 },
        align,
    });
    out[1].x = out[0].width;
    out[2].x = out[1].x + out[1].width;
    out
}

impl Layout<'_> {
    /// The label of the page at index `page`: its number counted from the first numbered
    /// page, else its physical number in lower case roman numerals.
    pub(super) fn page_label(&self, page: usize) -> String {
        let number = page as i64 + 1 - self.front.1 as i64;
        if number < 1 {
            to_roman(page + 1)
        } else {
            number.to_string()
        }
    }

    /// `num_front_matter_pages`: how many pages come before the running content, and before
    /// the page numbers (`running_content_start_at`, `page_numbering_start_at`: `title`, `toc`,
    /// `after-toc`, `body` or a page of the body).
    pub(super) fn front_matter(&self) -> (usize, usize) {
        let book = self.parse.doctype == "book";
        let at = |key: &str| -> Result<i64, String> {
            match self.theme.get(key) {
                Some(Value::Int(n)) => Ok(*n),
                Some(Value::Float(f)) => Ok(*f as i64),
                Some(v) => Err(v.as_str().unwrap_or("body").to_owned()),
                None => Err("body".to_owned()),
            }
        };
        let body_offset = self.body_start;
        let after = |n: i64, min: i64| body_offset + (n - 1).max(min) as usize;
        let cover = self.has_front_cover;
        if !(book || self.title_page) {
            let running = match at("running_content_start_at") {
                Ok(n) => after(n, 0),
                Err(_) => body_offset,
            };
            let numbering = match at("page_numbering_start_at") {
                Ok(n) => after(n, 0),
                Err(name) if name == "cover" && cover => 0,
                Err(_) => body_offset,
            };
            return (running, numbering);
        }
        let has_title_page = self.title_page;
        // the pages before the title page (the front cover) and before the table of contents
        let zero = usize::from(cover);
        let first_page_offset = zero + usize::from(has_title_page);
        let (mut uses_toc, mut uses_after_toc) = (false, false);
        let mut resolve = |value: Result<i64, String>, numbering: bool| -> (String, usize) {
            match value {
                Ok(n) => ("body".to_owned(), after(n, 0)),
                Err(name) => {
                    let name = match name.as_str() {
                        // page numbers from the front cover, if there is one
                        "cover" if numbering && cover => return ("cover".to_owned(), 0),
                        "cover" if numbering => "title".to_owned(),
                        "title" if !has_title_page => "toc".to_owned(),
                        "toc" => {
                            uses_toc = true;
                            if self.toc_at_top {
                                name
                            } else {
                                "body".to_owned()
                            }
                        }
                        "after-toc" => {
                            uses_after_toc = true;
                            "body".to_owned()
                        }
                        _ => name,
                    };
                    (name, body_offset)
                }
            }
        };
        let running_value = at("running_content_start_at");
        let numbering_value = at("page_numbering_start_at");
        let (running_at, running_offset) = resolve(running_value.clone(), false);
        let (numbering_at, numbering_offset) = resolve(numbering_value.clone(), true);
        let mut front = match (running_at.as_str(), numbering_at.as_str()) {
            ("title", "cover") | ("title", "body") => (zero, numbering_offset),
            ("title", "title") => (zero, zero),
            ("title", "toc") => (zero, first_page_offset),
            ("toc", "cover") | ("toc", "body") => (first_page_offset, numbering_offset),
            ("toc", "title") => (first_page_offset, zero),
            ("toc", "toc") => (first_page_offset, first_page_offset),
            ("body", "cover") => (running_offset, numbering_offset),
            ("body", "title") => (running_offset, zero),
            ("body", "toc") => (running_offset, first_page_offset),
            _ => (running_offset, numbering_offset),
        };
        // a table of contents further down: from its pages
        if let Some((from, to)) = self.toc_pages
            && !self.toc_at_top
        {
            let named = |v: &Result<i64, String>, name: &str| {
                v.as_ref().err().map(String::as_str) == Some(name)
            };
            if uses_toc {
                if named(&running_value, "toc") {
                    front.0 = from;
                }
                if named(&numbering_value, "toc") {
                    front.1 = from;
                }
            }
            if uses_after_toc {
                if named(&running_value, "after-toc") {
                    front.0 = to + 1;
                }
                if named(&numbering_value, "after-toc") {
                    front.1 = to + 1;
                }
            }
        }
        front
    }

    /// `ink_running_content` for the header and the footer, unless the document turns them off
    /// (`noheader`, `nofooter`) or the theme gives them no height.
    pub(super) fn running_content(&mut self, doc: &model::Document) {
        if self.pages.pages.len() < self.body_start + 1 {
            return;
        }
        for periphery in ["header", "footer"] {
            if self.doc_attr(&format!("no{periphery}")).is_some()
                || self.num(&format!("{periphery}_height")).unwrap_or(0.0) == 0.0
            {
                continue;
            }
            self.ink_running_content(periphery, doc);
        }
    }

    /// The title of each page's part, chapter and section, as `ink_running_content` indexes
    /// them (by the page they start on, a part or chapter ending the section before it).
    fn titles_by_page(&mut self, periphery: &str, doc: &model::Document) -> Vec<[Info; 3]> {
        let book = self.parse.doctype == "book";
        let count = self.pages.pages.len();
        let sectlevels = self
            .theme
            .get(&format!("{periphery}_sectlevels"))
            .and_then(Value::as_f64)
            .map_or(2, |n| n as usize);
        let mut part_starts = std::collections::HashMap::new();
        let mut chapter_starts = std::collections::HashMap::new();
        let mut section_starts = std::collections::HashMap::new();
        let mut trailing_starts = std::collections::HashMap::new();
        for (k, section) in self.sections.iter().enumerate() {
            if section.level > sectlevels {
                continue;
            }
            let page = section.page + 1;
            let part = section.sectname.as_deref() == Some("part");
            if book && (part || section.level == 1) {
                if part {
                    part_starts.entry(page).or_insert(Info::Section(k));
                } else {
                    chapter_starts.entry(page).or_insert(Info::Section(k));
                    if section.sectname.as_deref() == Some("appendix") && !part_starts.is_empty() {
                        part_starts.insert(page, Info::Text(Rich::default()));
                    }
                }
            } else {
                trailing_starts.insert(page, k);
                section_starts.entry(page).or_insert(k);
            }
        }
        let toc_title = self.doc_attr("toc-title").unwrap_or_default().to_owned();
        let mut toc = self.toc_pages.map(|(from, to)| (from + 1, to + 1));
        let doctitle = self.doctitle(doc);
        let preface = match self.doc_attr("preface-title") {
            Some(title) => title.to_owned(),
            None if !self.parse.attributes.is_locked("preface-title") => "Preface".to_owned(),
            None => String::new(),
        };
        let preface = self.text_rich(&preface);
        let toc_title = self.text_rich(&toc_title);
        let mut out = vec![[Info::None, Info::None, Info::None]];
        let (mut last_part, mut last_chapter, mut last_section) = (Info::None, None, None);
        // `:pre`: before the first chapter of a book
        let mut pre = book;
        let mut threshold = 1;
        for page in 1..=count {
            let part = part_starts.get(&page).cloned();
            if let Some(part) = &part {
                last_part = part.clone();
                last_chapter = None;
                pre = false;
                last_section = None;
            }
            let chapter = chapter_starts.get(&page).cloned();
            if let Some(chapter) = &chapter {
                last_chapter = Some(chapter.clone());
                pre = false;
                last_section = None;
            }
            if let Some(&section) = section_starts.get(&page) {
                last_section = Some(section);
            } else if part.is_some() || chapter.is_some() {
                threshold = page;
            } else if last_section.is_some() {
                // no section starts on this page: the last one that started before it
                for prev in (threshold..page).rev() {
                    if let Some(&section) = trailing_starts.get(&prev) {
                        last_section = Some(section);
                        break;
                    }
                }
            }
            let (chapter_info, section_info) = match toc {
                Some((from, to)) if (from..=to).contains(&page) => {
                    if to == page {
                        toc = None;
                    }
                    if book {
                        (Info::Text(toc_title.clone()), Info::None)
                    } else {
                        (
                            Info::None,
                            section_starts
                                .get(&page)
                                .map_or(Info::Text(toc_title.clone()), |&k| Info::Section(k)),
                        )
                    }
                }
                _ if pre => (
                    Info::Text(if page < self.body_start + 1 {
                        doctitle.clone()
                    } else {
                        preface.clone()
                    }),
                    last_section.map_or(Info::None, Info::Section),
                ),
                _ => (
                    last_chapter.clone().unwrap_or(Info::None),
                    last_section.map_or(Info::None, Info::Section),
                ),
            };
            out.push([last_part.clone(), chapter_info, section_info]);
        }
        out
    }

    /// `resolve_doctitle doc`: the document title (its `title` attribute, else its header's),
    /// else `untitled-label`.
    fn doctitle(&mut self, doc: &model::Document) -> Rich {
        let base = self.base("base", None);
        if let Some(header) = &doc.header {
            if let Some(title) = self.doc_attr("title").map(str::to_owned) {
                return self.text_rich(&title);
            }
            if !header.title.is_empty() {
                return self.rich(&header.title, &base);
            }
        }
        let untitled = self
            .doc_attr("untitled-label")
            .unwrap_or("Untitled")
            .to_owned();
        self.text_rich(&untitled)
    }

    /// Text converted with the normal substitutions and the document's attributes.
    fn text_rich(&mut self, text: &str) -> Rich {
        let attributes = self.parse.attributes.at(self.parse.source.len() + 1);
        let inlines = model::text(text, attributes);
        let base = self.base("base", None);
        self.rich(&inlines, &base)
    }

    /// The title of a part, chapter or section in the running content
    /// (`<periphery>_title_style`: the title with its signifier, `toc` with its number,
    /// `basic` alone), and its number.
    fn info_title(&self, info: &Info, style: Option<&str>) -> (Option<Rich>, Option<String>) {
        match info {
            Info::None => (None, None),
            Info::Text(rich) => (Some(rich.clone()), None),
            Info::Section(k) => {
                let section = &self.sections[*k];
                let title = match style {
                    Some("toc") => &section.title,
                    Some("basic") => &section.basic,
                    _ => &section.formal,
                };
                (Some(title.clone()), section.numeral.clone())
            }
        }
    }

    /// The base font of a cascade of theme categories (`theme_font_cascade`): each sets what
    /// its keys give over the one before.
    fn cascade(&self, mut base: Base, categories: &[String]) -> Base {
        for category in categories {
            if let Some(family) = self.str(&format!("{category}_font_family")) {
                base.family = family.to_owned();
            }
            if let Some(size) = self.num(&format!("{category}_font_size")) {
                base.size = size;
            }
            if let Some(color) = self.color(&format!("{category}_font_color")) {
                base.color = color;
            }
            if let Some(style) = self.str(&format!("{category}_font_style")) {
                base.bold = style.contains("bold");
                base.italic = style.contains("italic");
            }
        }
        base
    }

    fn ink_running_content(&mut self, periphery: &str, doc: &model::Document) {
        let (skip_pages, skip_numbers) = self.front;
        let count = self.pages.pages.len();
        if skip_pages >= count {
            return;
        }
        let titles = self.titles_by_page(periphery, doc);
        let title_style = self
            .str(&format!("{periphery}_title_style"))
            .map(str::to_owned);
        let doctitle = self.doctitle(doc);
        let separator = self.doc_attr("title-separator").unwrap_or(":").to_owned();
        let (main_title, subtitle) = partition(&doctitle, &separator);
        let pagenums =
            self.doc_attr("pagenums").is_some() || !self.parse.attributes.is_locked("pagenums");
        let page_count = count - skip_numbers;
        // physical by default for prepress
        let placement = self
            .doc_attr("pdf-folio-placement")
            .unwrap_or(if self.prepress { "physical" } else { "virtual" });
        let inverted = matches!(placement, "physical-inverted" | "virtual-inverted");
        let physical = matches!(placement, "physical" | "physical-inverted");

        // the layout (`allocate_running_content_layout`)
        let key = |side: &str, name: &str| -> Option<Value> {
            self.theme
                .get(&format!("{periphery}_{side}_{name}"))
                .or_else(|| self.theme.get(&format!("{periphery}_{name}")))
                .cloned()
        };
        let page_margins = [self.side_margin(0), self.side_margin(1)];
        let base_font = self.base("base", None);
        let line_height = self
            .num(&format!("{periphery}_line_height"))
            .unwrap_or(base_font.line_height);
        // `calc_line_metrics` in the base font
        let leading = (line_height - 1.0) * base_font.size;
        let base_gap = self
            .lay_out(
                &Rich::plain("x"),
                &Base {
                    line_height: 1.0,
                    ..base_font.clone()
                },
                f32::MAX,
            )
            .lines
            .first()
            .map_or(0.0, |l| l.gap);
        let (line_padding_top, line_padding_bottom) = (leading / 2.0 + base_gap, leading / 2.0);
        let height = self.num(&format!("{periphery}_height")).unwrap_or(0.0);
        let fill = self.color(&format!("{periphery}_background_color"));
        let border_width = self
            .num(&format!("{periphery}_border_width"))
            .unwrap_or(0.0);
        let border_color = (border_width > 0.0).then(|| {
            self.color(&format!("{periphery}_border_color"))
                .or(self.color("base_border_color"))
                .unwrap_or([238, 238, 238])
        });
        let rule_width = self
            .num(&format!("{periphery}_column_rule_width"))
            .unwrap_or(0.0);
        let rule_color = (rule_width > 0.0)
            .then(|| self.color(&format!("{periphery}_column_rule_color")))
            .flatten();
        let border_style =
            super::LineStyle::from_name(self.str(&format!("{periphery}_border_style")));
        let rule_style =
            super::LineStyle::from_name(self.str(&format!("{periphery}_column_rule_style")));
        let rule_spacing = self
            .num(&format!("{periphery}_column_rule_spacing"))
            .unwrap_or(0.0);
        let (valign, valign_offset) = match self.theme.get(&format!("{periphery}_vertical_align")) {
            Some(Value::Array(items)) => (
                items
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or("middle")
                    .to_owned(),
                items.get(1).and_then(Value::as_f64).unwrap_or(0.0) as f32,
            ),
            Some(v) => (v.as_str().unwrap_or("middle").to_owned(), 0.0),
            None => ("middle".to_owned(), 0.0),
        };
        let content_offset = if periphery == "footer" {
            border_width / 2.0
        } else {
            0.0
        };
        struct SideLayout {
            top: f32,
            left: f32,
            width: f32,
            padding: [f32; 4],
            columns: [Column; 3],
            content: [Option<String>; 3],
        }
        let side_layout = |side: &str| -> SideLayout {
            let page_margin = page_margins[usize::from(side == "verso")].map(Some);
            let margin = edges(
                key(side, "margin").as_ref(),
                [Some(0.0), None, Some(0.0), None],
            );
            let margin: [f32; 4] =
                std::array::from_fn(|i| margin[i].unwrap_or(page_margin[i].unwrap_or(0.0)));
            let content_margin = edges(
                key(side, "content_margin").as_ref(),
                [Some(0.0), None, Some(0.0), None],
            );
            let content_margin: [f32; 4] = std::array::from_fn(|i| {
                content_margin[i].unwrap_or(page_margin[i].unwrap_or(0.0) - margin[i])
            });
            let padding = match key(side, "padding") {
                Some(v) => {
                    let p = expand_box(Some(&v), [0.0; 4]);
                    std::array::from_fn(|i| p[i] + content_margin[i])
                }
                None => content_margin,
            };
            let top = if periphery == "header" {
                margin[0]
            } else {
                self.pages.height - height - margin[2]
            };
            let width = self.pages.width - margin[3] - margin[1];
            let content_width = width - padding[1] - padding[3];
            let spec = self
                .theme
                .get(&format!("{periphery}_{side}_columns"))
                .or_else(|| self.theme.get(&format!("{periphery}_columns")))
                .map(value_string);
            let content = ["left", "center", "right"].map(|position| {
                self.theme
                    .get(&format!("{periphery}_{side}_{position}_content"))
                    .map(value_string)
                    .filter(|s| !s.is_empty())
            });
            SideLayout {
                top,
                left: margin[3],
                width,
                padding,
                columns: columns(spec, content_width),
                content,
            }
        };
        let layouts = [side_layout("recto"), side_layout("verso")];
        // `<periphery>_background_image`, fitted to the box of each side, centred in it
        let backgrounds = [&layouts[0], &layouts[1]].map(|l| {
            self.fitted_image(
                "",
                &format!("{periphery}_background_image"),
                false,
                (l.width, height),
            )
            .flatten()
        });
        let text_transform = self
            .str(&format!("{periphery}_text_transform"))
            .map(str::to_owned);

        let disabled = self.no_running[usize::from(periphery == "footer")].clone();
        for index in skip_pages..count {
            if disabled.contains(&index) {
                continue;
            }
            let number = index + 1;
            let virtual_number = number as i64 - skip_numbers as i64;
            let label = self.page_label(index);
            let side = side_of(
                if physical {
                    number as i64
                } else {
                    virtual_number
                },
                inverted,
            );
            let layout = &layouts[usize::from(side == "verso")];
            let [part, chapter, section] = &titles[number];
            let style = title_style.as_deref();
            let (part_title, part_numeral) = self.info_title(part, style);
            let (chapter_title, chapter_numeral) = self.info_title(chapter, style);
            let (section_title, _) = self.info_title(section, style);
            let either = section_title.clone().or_else(|| chapter_title.clone());
            let title_values: [Option<Rich>; 7] = [
                Some(doctitle.clone()),
                Some(main_title.clone()),
                subtitle.clone(),
                part_title,
                chapter_title,
                section_title,
                either,
            ];
            let mut attributes = self.parse.attributes.at(self.parse.source.len() + 1);
            attributes.set_from_document("attribute-missing", Some("skip"));
            for (k, name) in TITLES.iter().enumerate() {
                let value = match (k, &title_values[k]) {
                    // `document-subtitle` is unset without a subtitle
                    (2, None) => None,
                    _ => char::from_u32(PLACEHOLDER + k as u32).map(String::from),
                };
                attributes.set_from_document(name, value.as_deref());
            }
            if pagenums {
                attributes.set_from_document("page-number", Some(&label));
            }
            attributes.set_from_document("page-count", Some(&page_count.to_string()));
            attributes.set_from_document("page-layout", Some("portrait"));
            attributes.set_from_document("part-numeral", part_numeral.as_deref());
            attributes.set_from_document("chapter-numeral", chapter_numeral.as_deref());

            // drawn on a page of its own, then moved to that page
            let mut page = Pages::new(self.pages.width, self.pages.height);
            let background = &backgrounds[usize::from(side == "verso")];
            if fill.is_some() || border_color.is_some() || background.is_some() {
                if let Some(fill) = fill {
                    page.push(Op::Rect {
                        x: layout.left,
                        y: layout.top,
                        w: layout.width,
                        h: height,
                        fill: Some(fill),
                        stroke: None,
                        radius: 0.0,
                        dash: None,
                    });
                }
                if let Some(color) = border_color {
                    // the border before the background image (`create_stamp`)
                    let y = if periphery == "header" {
                        layout.top + height
                    } else {
                        layout.top
                    };
                    for op in super::rule(
                        (layout.left, y, layout.left + layout.width, y),
                        color,
                        border_width,
                        border_style,
                    ) {
                        page.push(op);
                    }
                }
                if let Some(image) = background {
                    page.push(Op::Image {
                        x: layout.left + (layout.width - image.width) / 2.0,
                        y: layout.top + (height - image.height) / 2.0,
                        w: image.width,
                        h: image.height,
                        data: Rc::new(image.data.clone()),
                    });
                }
            }
            let content_left = layout.left + layout.padding[3];
            let content_top = layout.top + layout.padding[0] + content_offset;
            let content_height =
                height - layout.padding[0] - layout.padding[2] - border_width / 2.0;
            let prose_height = content_height - line_padding_top - line_padding_bottom;
            let side_base = self.cascade(
                base_font.clone(),
                &[periphery.to_owned(), format!("{periphery}_{side}")],
            );
            let mut previous = false;
            for (k, position) in ["left", "center", "right"].iter().enumerate() {
                let Some(content) = &layout.content[k] else {
                    continue;
                };
                let column = layout.columns[k];
                if column.width <= 0.0 {
                    continue;
                }
                let (mut left, mut width) = (column.x, column.width);
                let ruled = rule_color.is_some()
                    && column.width < layout.width - layout.padding[1] - layout.padding[3];
                if ruled {
                    if previous {
                        left += rule_spacing / 2.0;
                        width -= rule_spacing;
                    } else {
                        width -= rule_spacing / 2.0;
                    }
                }
                let mut base = self.cascade(
                    side_base.clone(),
                    &[format!("{periphery}_{side}_{position}")],
                );
                base.align = column.align;
                base.line_height = 1.0 + leading / base.size;
                // `formatted_text_box` without the styles of the font
                base.own_styles = true;
                // an image (`image:path[alt,width]`, the path from the theme's directory), fitted
                // in the column (`resolve_image_options`), placed by the column's alignment and
                // `<periphery>_image_vertical_align`; one that can't be read is its alt text
                let mut drawn = false;
                if let Some((path, attrlist)) = image_macro(content) {
                    let path = attributes.substitute(&path);
                    let path = std::path::Path::new(&path);
                    let full = if path.is_absolute() {
                        path.to_owned()
                    } else {
                        self.theme
                            .dir
                            .clone()
                            .unwrap_or_else(|| std::path::PathBuf::from("."))
                            .join(path)
                    };
                    let list = asciidocrs_parser::attrlist::AttrList::parse(&attrlist);
                    let attr = |n: &str| -> Option<&str> {
                        list.get(n).or_else(|| {
                            let k = ["alt", "width"].iter().position(|p| *p == n)?;
                            list.positional.get(k)?.as_deref()
                        })
                    };
                    let fitted = std::fs::read(&full).ok().and_then(|data| {
                        self.fit_image(&data, &attr, (width, content_height))
                            .map(|size| (data, size))
                    });
                    if let Some((data, (w, h))) = fitted {
                        let x = content_left
                            + left
                            + match column.align {
                                Alignment::Center => (width - w) / 2.0,
                                Alignment::Right | Alignment::End => width - w,
                                _ => 0.0,
                            };
                        let top = layout.top + layout.padding[0] + content_offset;
                        let image_valign = self
                            .str(&format!("{periphery}_image_vertical_align"))
                            .map_or(valign.as_str(), |v| v);
                        let y = top
                            + match image_valign {
                                "middle" | "center" => (content_height - h) / 2.0,
                                "bottom" => content_height - h,
                                _ => 0.0,
                            };
                        page.push(Op::Image {
                            x,
                            y,
                            w,
                            h,
                            data: Rc::new(data),
                        });
                        if let Some(link) = attr("link") {
                            page.push(Op::Link {
                                x,
                                y,
                                w,
                                h,
                                uri: Rc::from(link),
                            });
                        }
                        drawn = true;
                    }
                }
                let rich = if drawn {
                    None
                } else if content == "{page-number}" {
                    pagenums.then(|| Rich::plain(&label))
                } else {
                    // the lines with an attribute that isn't set are left out
                    // (`drop_lines_with_unresolved_attributes`)
                    let kept: Vec<&str> = content
                        .split('\n')
                        .filter(|line| !unresolved(line, &attributes))
                        .collect();
                    let inlines = model::text(&kept.join("\n"), attributes.clone());
                    let rich = self.rich(&inlines, &base);
                    let rich = splice(&rich, &title_values);
                    Some(match &text_transform {
                        Some(how) => transform(&rich, how),
                        None => rich,
                    })
                };
                if let Some(mut rich) = rich {
                    // `normalize: true`: tabs and newlines are spaces
                    rich.text = rich.text.replace(['\n', '\t'], " ");
                    // Prawn strips the spaces that start and end a line (an empty title)
                    let end = rich.text.trim_end_matches(' ').len();
                    let start =
                        rich.text[..end].len() - rich.text[..end].trim_start_matches(' ').len();
                    let rich = rich_slice(&rich, start..end);
                    let laid = self.lay_out(&rich, &base, width);
                    let descender = self
                        .lay_out(&Rich::plain("x"), &base, f32::MAX)
                        .lines
                        .first()
                        .map_or(0.0, |l| l.fit - l.baseline);
                    let at = content_top
                        - if valign == "middle" || valign == "center" {
                            descender / 2.0
                        } else {
                            0.0
                        };
                    text_box(
                        &mut page,
                        &laid,
                        content_left + left,
                        at,
                        prose_height,
                        leading,
                        &valign,
                        valign_offset,
                    );
                }
                if ruled
                    && previous
                    && let Some(color) = rule_color
                {
                    let x = content_left + column.x;
                    let y = layout.top + layout.padding[0] + content_offset;
                    for op in
                        super::rule((x, y, x, y + content_height), color, rule_width, rule_style)
                    {
                        page.push(op);
                    }
                }
                previous = true;
            }
            let ops = std::mem::take(&mut page.pages[0].ops);
            self.pages.pages[index].ops.extend(ops);
        }
    }
}

/// Whether a line of running content refers to an attribute that isn't set
/// (`SimpleAttributeRefRx`: `{name}`, not escaped).
fn unresolved(line: &str, attributes: &asciidocrs_parser::Attributes) -> bool {
    let bytes = line.as_bytes();
    let mut k = 0;
    while let Some(open) = line[k..].find('{').map(|n| n + k) {
        k = open + 1;
        if open > 0 && bytes[open - 1] == b'\\' {
            continue;
        }
        let Some(close) = line[k..].find('}').map(|n| n + k) else {
            break;
        };
        let name = &line[k..close];
        let simple = !name.is_empty()
            && name.split('-').all(|part| {
                !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_')
            });
        if simple && attributes.reference(name).is_none() {
            return true;
        }
    }
    false
}

/// A theme value as Ruby's `to_s` gives it (the content of a column may be a number).
pub(super) fn value_string(value: &Value) -> String {
    match value {
        Value::Str(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => crate::theme::ruby_float(*f),
        other => other.as_str().unwrap_or_default().to_owned(),
    }
}

/// Draws text as a Prawn text box (`formatted_text_box`, `final_gap: false`,
/// `overflow: :truncate`) at `top`, `height` high: its first baseline an ascender below the
/// top, the lines that don't fit left out, aligned to the top, middle or bottom
/// (`process_vertical_alignment`, with asciidoctor-pdf's offset).
#[allow(clippy::too_many_arguments)]
fn text_box(
    page: &mut Pages,
    laid: &Laid,
    x: f32,
    top: f32,
    height: f32,
    leading: f32,
    valign: &str,
    offset: f32,
) {
    let Some(first) = laid.lines.first() else {
        return;
    };
    // each line's baseline from the top of the box, and its descender
    let mut baselines = Vec::new();
    let mut baseline = first.baseline - leading / 2.0 - first.gap;
    for (k, line) in laid.lines.iter().enumerate() {
        if k > 0 {
            baseline += laid.lines[k - 1].height;
        }
        let descender = line.fit - line.baseline;
        if baseline + descender > height + 0.0001 {
            break;
        }
        baselines.push((baseline, descender));
    }
    let Some(&(last, descender)) = baselines.last() else {
        return;
    };
    let rendered = last + descender;
    let shift = match valign {
        "middle" | "center" => (height - rendered + descender) * 0.5,
        "bottom" => height - rendered,
        _ => 0.0,
    } + offset;
    for (k, (baseline, _)) in baselines.into_iter().enumerate() {
        page.draw_line(laid, k, x, top + shift + baseline - laid.lines[k].baseline);
    }
}
