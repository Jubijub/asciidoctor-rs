//! Sections and their titles (`convert_section`, `ink_heading`), the Name section of a man page
//! and the footnotes.

use super::*;

impl Layout<'_> {
    /// `generate_manname_section`: a section `manname-title` (the title of the Name section the
    /// document's names come from; in capitals when the first section's title is), its text
    /// `manname - manpurpose`.
    pub(super) fn manname_section(
        &self,
        doc: &model::Document,
        name: &model::ManpageName,
    ) -> Block {
        let attributes = self.doc_attributes();
        let mut title = match model::plain_text(&name.title) {
            t if t.is_empty() => "Name".to_owned(),
            t => t,
        };
        let first = doc
            .blocks
            .iter()
            .find(|b| b.name == "section")
            .and_then(|b| b.title.as_ref())
            .map(|t| model::plain_text(t));
        if first.is_some_and(|t| t.to_uppercase() == t) {
            title = title.to_uppercase();
        }
        let text = format!("{} - {}", name.names.join(", "), name.purpose);
        Block {
            name: "section".to_owned(),
            level: Some(1),
            id: name.id.clone(),
            title: Some(model::text(&title, attributes.clone())),
            content: Content::Blocks(vec![Block {
                name: "paragraph".to_owned(),
                content: Content::Inlines(model::text(&text, attributes)),
                ..Default::default()
            }]),
            ..Default::default()
        }
    }

    /// `ink_footnotes`: the footnotes at the end of the document, each a bold `n.` and its
    /// text, pushed down to the bottom of the page when they fit on it (`footnotes_margin_top`,
    /// `auto` by default).
    pub(super) fn footnotes_section(&mut self) {
        if self.footnotes.is_empty() {
            return;
        }
        let footnotes = std::mem::take(&mut self.footnotes);
        self.space(self.block_margin());
        let auto = self
            .theme
            .get("footnotes_margin_top")
            .is_none_or(|v| v.as_str() == Some("auto"));
        if !auto {
            self.space(self.num("footnotes_margin_top").unwrap_or(0.0));
        }
        let base = self.base("footnotes", None);
        let spacing = self.num("footnotes_item_spacing").unwrap_or(0.0);
        let label_style = Style {
            bold: Some(true),
            color: self.color("link_font_color"),
            ..Default::default()
        };
        let notes: Vec<Laid> = footnotes
            .iter()
            .enumerate()
            .map(|(k, note)| {
                let mut rich = Rich::default();
                rich.push(&format!("{}.", k + 1), Some(label_style.clone()));
                rich.push(" ", None);
                append(&mut rich, &self.hyphenate(note.clone()));
                self.lay_out(&rich, &base, self.width)
            })
            .collect();
        if auto {
            let height: f32 = notes.iter().map(|n| n.height() + spacing).sum();
            let room = self.bottom() - self.y;
            if height <= room {
                self.y += room - height;
            }
        }
        for laid in &notes {
            let x = self.x;
            self.draw_text(laid, x);
            self.space(spacing);
        }
    }

    pub(super) fn section(&mut self, block: &Block) {
        // the index (`convert_section`): left out when there are no index terms, else its
        // categories in place of its blocks
        let index = block.metadata.attr("sectname") == Some("index");
        if index && self.index.is_empty() {
            return;
        }
        let level = block.level.unwrap_or(1);
        let book = self.parse.doctype == "book";
        if book && level <= 1 && !self.at_page_top() {
            // a chapter or part starts a page
            self.new_page();
        }
        // a recto page for prepress (`start_new_chapter`), unless `nonfacing`
        if self.prepress
            && book
            && level <= 1
            && self.verso()
            && !block.metadata.has_option("nonfacing")
        {
            self.new_page();
        }
        self.heading(block, level);
        if index {
            self.index_section();
        } else if let Content::Blocks(blocks) = &block.content {
            self.blocks_in(blocks, true, None);
        }
    }

    /// The margins above and below the headings of a category (`heading_h2`), else of all
    /// headings.
    pub(super) fn heading_margins(&self, category: &str) -> (f32, f32) {
        (
            self.num(&format!("{category}_margin_top"))
                .or(self.num("heading_margin_top"))
                .unwrap_or(4.8),
            self.num(&format!("{category}_margin_bottom"))
                .or(self.num("heading_margin_bottom"))
                .unwrap_or(10.8),
        )
    }

    pub(super) fn heading(&mut self, block: &Block, level: usize) {
        let category = format!("heading_h{}", (level + 1).min(6));
        let mut base = self.base(&category, Some("heading"));
        base.align = alignment(
            self.str(&format!("{category}_text_align"))
                .or(self.str("heading_text_align")),
        );
        // a discrete heading takes the alignment of its role (`convert_floating_title`)
        if block.name == "heading"
            && let Some(align) = self.role_align(&block.metadata.roles, false)
        {
            base.align = align;
        }
        let rich = self.section_title(block, &base, true);
        let formal = rich.clone();
        let rich = self.split_subtitle(block, rich, &base);
        let laid = self.lay_out(&rich, &base, self.width);
        let (margin_top, margin_bottom) = self.heading_margins(&category);
        // `arrange_heading`: the heading goes to the next page unless it fits with
        // `heading_min_height_after` and its bottom margin below it (when its section has
        // blocks, or something follows a discrete heading)
        let has_after = match &block.content {
            Content::Blocks(blocks) => !blocks.is_empty(),
            _ => self.next_block,
        };
        let after = match self.num("heading_min_height_after").unwrap_or(18.0) {
            after if after > 0.0 && has_after => after + margin_bottom,
            _ => 0.0,
        };
        self.space(margin_top);
        self.ensure(laid.height() + after);
        // `heading_min_height_after: auto`, or `%breakable`: with the beginning of what follows
        if (self.str("heading_min_height_after") == Some("auto")
            || block.metadata.has_option("breakable"))
            && !self.at_page_top()
        {
            let next = match &block.content {
                Content::Blocks(blocks) if block.name == "section" => blocks.first().map(first_of),
                _ => self.following.take().map(|b| first_of(&b)),
            };
            if let Some(next) = next
                && !self.starts_here(&next, laid.height() + margin_bottom)
            {
                self.new_page();
            }
        }
        // where the heading is: its destination, its entry in the outline and the toc
        if let Some(id) = &block.id {
            self.dests.insert(id.clone(), (self.pages.cursor, self.y));
        }
        if block.name == "section" {
            // the outline has the title without the signifier
            let title = self.section_title(block, &base, false);
            let basic = self.rich(block.title.as_deref().unwrap_or_default(), &base);
            let numeral = block.metadata.attr("sectnum").and_then(|n| {
                n.trim_end_matches('.')
                    .rsplit('.')
                    .next()
                    .filter(|n| !n.is_empty())
                    .map(str::to_owned)
            });
            self.sections.push(SectionEntry {
                level,
                title,
                formal,
                basic,
                sectname: block.metadata.attr("sectname").map(str::to_owned),
                numeral,
                page: self.pages.cursor,
                y: self.y,
            });
        }
        let x = self.x;
        self.draw_text(&laid, x);
        self.space(margin_bottom);
    }

    /// `convert_section`: a title with the section's `separator` (or the document's
    /// `title-separator`) and a space in it is a title and, on a line of its own, a subtitle
    /// (`role_subtitle_*`), split at the last of them.
    fn split_subtitle(&self, block: &Block, rich: Rich, base: &Base) -> Rich {
        let sep = block
            .metadata
            .attr("separator")
            .or(self.doc_attr("title-separator"))
            .unwrap_or_default();
        if sep.is_empty() {
            return rich;
        }
        let sep = format!("{sep} ");
        let Some(k) = rich.text.rfind(&sep) else {
            return rich;
        };
        let mut out = rich_slice(&rich, 0..k);
        // a newline in the title (`title\n<em class="subtitle">`), not a hard line break: the
        // subtitle's line has its own font's height
        out.push("\n", None);
        let mut subtitle = rich_slice(&rich, k + sep.len()..rich.text.len());
        let size = match self.theme.get("role_subtitle_font_size") {
            Some(Value::Str(v)) if v.ends_with("em") => v
                .trim_end_matches("em")
                .parse::<f32>()
                .ok()
                .map(|em| em * base.size),
            Some(v) => v.as_f64().map(|v| v as f32),
            None => None,
        };
        let font_style = self
            .str("role_subtitle_font_style")
            .unwrap_or("normal_italic");
        // the `<em class="subtitle">` (italic) of a heading, which keeps its bold: a role's
        // `normal_*` style clears it only the first time it applies (`update_fragment` deletes
        // `:normal` from the theme's own set), which is in the heading's dry run
        let style = Style {
            size,
            color: self.color("role_subtitle_font_color"),
            italic: Some(true),
            bold: (font_style.contains("bold")).then_some(true),
            ..Default::default()
        };
        subtitle.spans.insert(0, (0..subtitle.text.len(), style));
        append(&mut out, &subtitle);
        out
    }

    /// The title of a section with its number (`numbered_title`): an appendix's caption, the
    /// number of a numbered section within `sectnumlevels`, the signifier of a book's chapter
    /// or part.
    /// `formal` (a heading's, `numbered_title formal: true`): with the signifier of a part or a
    /// chapter of a book, `Part` or `Chapter` unless the attribute is given (asciidoctor-pdf's
    /// `numbered_title`); the table of contents and the outline have the title without it.
    pub(super) fn section_title(&mut self, block: &Block, base: &Base, formal: bool) -> Rich {
        let title = self.rich(block.title.as_deref().unwrap_or_default(), base);
        let level = block.level.unwrap_or(1);
        let sectnumlevels = self.count_attr("sectnumlevels").unwrap_or(3);
        let book = self.parse.doctype == "book";
        let prefix = if let Some(caption) = &block.caption {
            Some(caption.clone())
        } else {
            match block.metadata.attr("sectnum") {
                Some(number) if level <= sectnumlevels && block.name == "section" => {
                    let signifier = |name: &str, default: &str| {
                        if !formal {
                            return String::new();
                        }
                        let given = self.doc_attr(name);
                        let unspecified = given.is_none() && !self.parse.attributes.is_locked(name);
                        match given.or(unspecified.then_some(default)) {
                            Some(s) if !s.is_empty() => format!("{s} "),
                            _ => String::new(),
                        }
                    };
                    Some(match block.metadata.attr("sectname") {
                        Some("chapter") if book && level < 2 => {
                            format!("{}{number} ", signifier("chapter-signifier", "Chapter"))
                        }
                        Some("part") if book && level < 2 => format!(
                            "{}{}: ",
                            signifier("part-signifier", "Part"),
                            number.trim_end_matches('.')
                        ),
                        _ => format!("{number} "),
                    })
                }
                _ => None,
            }
        };
        let mut rich = Rich::default();
        if let Some(prefix) = prefix {
            rich.push(&prefix, None);
        }
        append(&mut rich, &title);
        rich
    }

    /// Records the destination of a block and of the anchors in its text, at the cursor.
    pub(super) fn record_dests(&mut self, block: &Block) {
        let here = (self.pages.cursor, self.y);
        if let Some(id) = &block.id
            && block.name != "section"
        {
            self.dests.insert(id.clone(), here);
        }
        let mut anchors = Vec::new();
        if let Content::Inlines(inlines) = &block.content {
            collect_anchor_ids(inlines, &mut anchors);
        }
        if let Content::Items(items) = &block.content {
            for item in items {
                for term in &item.terms {
                    collect_anchor_ids(term, &mut anchors);
                }
                if let Some(p) = &item.principal {
                    collect_anchor_ids(p, &mut anchors);
                }
            }
        }
        for id in anchors {
            self.dests.entry(id).or_insert(here);
        }
    }
}

/// A block, or a section with its first block only: what comes first, to lay out.
fn first_of(block: &Block) -> Block {
    match &block.content {
        Content::Blocks(blocks) if block.name == "section" => Block {
            name: block.name.clone(),
            level: block.level,
            title: block.title.clone(),
            metadata: block.metadata.clone(),
            location: block.location,
            content: Content::Blocks(blocks.first().map(first_of).into_iter().collect()),
            ..Default::default()
        },
        _ => block.clone(),
    }
}

/// The ids of the inline anchors of a text.
fn collect_anchor_ids(inlines: &[Inline], out: &mut Vec<String>) {
    for inline in inlines {
        match inline {
            Inline::Anchor { id, .. } => out.push(id.clone()),
            Inline::Span { inlines, .. }
            | Inline::Ref { inlines, .. }
            | Inline::Pass { inlines, .. }
            | Inline::Footnote { inlines, .. } => collect_anchor_ids(inlines, out),
            _ => {}
        }
    }
}
