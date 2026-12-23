//! The table of contents (`allocate_toc`, `ink_toc`) and the PDF outline.

use super::*;

impl Layout<'_> {
    /// Where the table of contents goes (`auto`, `preamble`, `macro`), as Asciidoctor's
    /// `save_attributes` works it out from `toc`, `toc-placement` and `toc-position`; `None`
    /// without `toc`.
    pub(super) fn toc_placement(&self) -> Option<&'static str> {
        let toc = match self.header_attr("toc2") {
            Some(_) => "left",
            None => self.header_attr("toc")?,
        };
        let placement = self.header_attr("toc-placement").unwrap_or("macro");
        let position = if placement != "auto" {
            Some(placement)
        } else {
            self.header_attr("toc-position")
        };
        let position = match position {
            Some(p) if !p.is_empty() => p,
            _ if toc.is_empty() => {
                return Some(match placement {
                    "preamble" => "preamble",
                    "macro" => "macro",
                    _ => "auto",
                });
            }
            _ => toc,
        };
        Some(match position {
            "preamble" => "preamble",
            "macro" => "macro",
            _ => "auto",
        })
    }

    /// `toc::[]`: the table of contents here, under `toc-placement: macro`.
    pub(super) fn toc_macro(&mut self, block: &Block) {
        if self.toc_start.is_none()
            && self.toc_placement() == Some("macro")
            && self.doc_blocks.iter().any(|b| b.name == "section")
        {
            let blocks = self.doc_blocks;
            self.toc_start = Some(self.allocate_toc(blocks, self.title_as_page()));
            // `noheader`, `nofooter`: no running content on its pages
            if let Some((from, to)) = self.toc_pages {
                for (k, option) in ["noheader", "nofooter"].into_iter().enumerate() {
                    if block.metadata.has_option(option) {
                        self.no_running[k].extend(from..=to);
                    }
                }
            }
        }
    }

    /// Whether the title is on a page of its own (a book, `title-page`), after which the table
    /// of contents has pages of its own (`allocate_toc`'s `break_after_toc`).
    pub(super) fn title_as_page(&self) -> bool {
        self.parse.doctype == "book" || self.doc_attr("title-page").is_some()
    }

    /// The levels of sections in the table of contents (`toclevels`, 2 by default).
    fn toc_levels(&self) -> usize {
        self.count_attr("toclevels").unwrap_or(2).max(1)
    }

    /// `allocate_toc`: lays the table of contents out once (a dry run) to learn how much room it
    /// takes, and reserves that room; returns where it starts. In a book it has pages of its
    /// own.
    pub(super) fn allocate_toc(&mut self, blocks: &[Block], break_after: bool) -> (usize, f32) {
        let start = (self.pages.cursor, self.y);
        let saved_pages = self.pages.pages.clone();
        self.ink_toc(start, blocks);
        let end = (self.pages.cursor, self.y);
        self.toc_pages = Some((start.0, end.0));
        self.pages.pages = saved_pages;
        self.go_to(start.0);
        self.y = start.1;
        // reserve the pages it takes
        while self.pages.cursor < end.0 {
            self.new_page();
        }
        if break_after {
            self.new_page();
        } else {
            self.y = end.1;
            self.space(self.block_margin());
        }
        start
    }

    /// `ink_toc`: the title of the table of contents, then an entry per section: its title, a dot
    /// leader and its page number, linked to the section.
    pub(super) fn ink_toc(&mut self, start: (usize, f32), blocks: &[Block]) {
        self.go_to(start.0);
        self.y = start.1;
        self.ink_toc_title();
        let levels = self.toc_levels();
        let mut base = self.base("toc", None);
        base.normalize = true;
        base.align = Alignment::Left;
        let indent = self.num("toc_indent").unwrap_or(15.0);
        let dot_color = self
            .color("toc_dot_leader_font_color")
            .unwrap_or([169, 169, 169]);
        let mut entries = Vec::new();
        toc_entries(blocks, levels, &mut entries);
        for (section, level) in entries {
            if self.demoted_abstract(section)
                || (section.metadata.attr("sectname") == Some("index") && self.index.is_empty())
            {
                continue;
            }
            self.ink_toc_entry(section, level, &base, indent, dot_color);
        }
    }

    /// The title of the table of contents (`toc-title`), as a heading of level 2
    /// (`theme_font_cascade [[:heading, level: 2], :toc_title]`, `ink_heading`).
    fn ink_toc_title(&mut self) {
        if let Some(title) = self.doc_attr("toc-title").map(str::to_owned) {
            let mut base = self.base("toc_title", Some("heading_h2"));
            base.align = alignment(
                self.str("toc_title_text_align")
                    .or(self.str("heading_h2_text_align"))
                    .or(self.str("heading_text_align")),
            );
            if self.str("toc_title_font_style").is_none() {
                base.bold = true;
            }
            base.line_height = self
                .num("toc_title_line_height")
                .or(self.num("heading_h2_line_height"))
                .or(self.num("heading_line_height"))
                .unwrap_or(base.line_height);
            let (margin_top, margin_bottom) = self.heading_margins("heading_h2");
            self.space(margin_top);
            self.text(&Rich::plain(&title), &base, 0.0);
            self.space(margin_bottom);
        }
    }

    /// `ink_toc_level`: the entry of a section, indented by its depth: its title within the
    /// width less a placeholder for the page number (`toc-max-pagenum-digits` zeros), then on
    /// its last line, right aligned, as many `dot_leader` contents as fit, a no-break space a
    /// quarter of the font size wide, and the page number.
    fn ink_toc_entry(
        &mut self,
        section: &Block,
        level: usize,
        base: &Base,
        indent: f32,
        dot_color: Rgb,
    ) {
        let title = self.section_title(section, base, false);
        let page = section
            .id
            .as_ref()
            .and_then(|id| self.dests.get(id))
            .map(|&(page, _)| page);
        let label = page.map_or("?".to_owned(), |p| self.page_label(p));
        let x = self.x + indent * (level.saturating_sub(1)) as f32;
        let bounds = self.width - (x - self.x);
        let digits = self.count_attr("toc-max-pagenum-digits").unwrap_or(3);
        let placeholder = self.width_of(&"0".repeat(digits), base);
        let mut title = title;
        if let Some(id) = &section.id {
            // linked as a whole: the link under the title's own styles (a later span
            // sets the whole brush: one over the title would drop its images, colours),
            // and in each of them
            let link: Rc<str> = Rc::from(format!("#{id}").as_str());
            let len = title.text.len();
            for (_, style) in &mut title.spans {
                style.link = Some(link.clone());
            }
            title.spans.insert(
                0,
                (
                    0..len,
                    Style {
                        link: Some(link),
                        ..Default::default()
                    },
                ),
            );
        }
        let laid = self.lay_out(&title, base, bounds - placeholder);
        let last_end = laid.lines.last().map_or(0.0, |l| {
            l.runs.iter().map(|r| r.x + r.width).fold(0.0, f32::max)
        });
        self.draw_text(&laid, x);
        let right = self.x + self.width;
        let number = self.lay_out(&Rich::plain(&label), base, f32::MAX);
        // the dots and the number on the baseline of the title's last line (taller with
        // an inline image)
        let last = laid.lines.last();
        let line_height = last.map_or(base.size, |l| l.height);
        let baseline = last.map_or(0.0, |l| l.baseline);
        let on_baseline =
            |laid: &Laid| baseline - laid.lines.first().map_or(baseline, |l| l.baseline);
        let line_top = self.y - line_height;
        let top = line_top + on_baseline(&number);
        let number_width = self.width_of(&label, base);
        let leader = self
            .str("toc_dot_leader_content")
            .unwrap_or(". ")
            .to_owned();
        let mut dot_base = base.clone();
        dot_base.color = dot_color;
        dot_base.size = self.num("toc_dot_leader_font_size").unwrap_or(base.size);
        let leader_width = if leader.is_empty() {
            0.0
        } else {
            self.width_of(&leader, &dot_base)
        };
        if leader_width > 0.0 {
            let mut spacer_base = base.clone();
            spacer_base.size = base.size * 0.25;
            let spacer = self.width_of("\u{a0}", &spacer_base);
            let count = ((bounds - last_end - spacer - number_width) / leader_width)
                .floor()
                .max(0.0) as usize;
            if count > 0 {
                let dots = leader.repeat(count);
                let laid_dots = self.lay_out(&Rich::plain(&dots), &dot_base, f32::MAX);
                if !laid_dots.lines.is_empty() {
                    let from = right - number_width - spacer - count as f32 * leader_width;
                    self.pages
                        .draw_line(&laid_dots, 0, from, line_top + on_baseline(&laid_dots));
                }
            }
        }
        if !number.lines.is_empty() {
            self.pages.draw_line(&number, 0, right - number_width, top);
        }
    }

    /// The PDF outline: the sections, nested by level, to `outlinelevels` (or `toclevels`).
    pub(super) fn outline(&self) -> Option<krilla::outline::Outline> {
        use krilla::destination::XyzDestination;
        use krilla::geom::Point;
        use krilla::outline::{Outline, OutlineNode};
        if self.sections.is_empty() {
            return None;
        }
        let levels = self
            .count_attr("outlinelevels")
            .unwrap_or_else(|| self.toc_levels());
        // nodes are built bottom up: a stack of (level, node)
        let mut stack: Vec<(usize, OutlineNode)> = Vec::new();
        let mut outline = Outline::new();
        let pop = |stack: &mut Vec<(usize, OutlineNode)>, outline: &mut Outline| {
            if let Some((_, node)) = stack.pop() {
                match stack.last_mut() {
                    Some((_, parent)) => parent.push_child(node),
                    None => outline.push_child(node),
                }
            }
        };
        for entry in self.sections.iter().filter(|e| e.level <= levels) {
            while stack.last().is_some_and(|(l, _)| *l >= entry.level) {
                pop(&mut stack, &mut outline);
            }
            let node = OutlineNode::new(
                entry.title.text.replace('\u{2028}', " "),
                XyzDestination::new(entry.page, Point::from_xy(0.0, entry.y)),
            );
            stack.push((entry.level, node));
        }
        while !stack.is_empty() {
            pop(&mut stack, &mut outline);
        }
        Some(outline)
    }
}

/// The sections of the table of contents, to `levels`, each with its depth in the tree (1 for
/// the top ones): an entry is indented by its depth, as `ink_toc_level` nests them.
fn toc_entries<'b>(blocks: &'b [Block], levels: usize, out: &mut Vec<(&'b Block, usize)>) {
    toc_entries_at(blocks, levels, 1, out);
}

fn toc_entries_at<'b>(
    blocks: &'b [Block],
    levels: usize,
    depth: usize,
    out: &mut Vec<(&'b Block, usize)>,
) {
    for block in blocks {
        if block.name != "section" {
            continue;
        }
        if block.level.unwrap_or(1) > levels {
            continue;
        }
        out.push((block, depth));
        if let Content::Blocks(children) = &block.content {
            toc_entries_at(children, levels, depth + 1, out);
        }
    }
}
