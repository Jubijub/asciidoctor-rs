//! Examples and sidebars, quotes and verses, collapsible blocks and thematic breaks.

use super::*;

impl Layout<'_> {
    /// `convert_collapsible`: a caption of `▼` and the title (or `Details`), the content
    /// indented by the width of the marker, without a box.
    pub(super) fn collapsible(&mut self, block: &Block) {
        let base = self.base("caption", None);
        let marker = "\u{25bc} ";
        let mut rich = Rich::plain(marker);
        match &block.title {
            Some(title) => {
                let titled = self.rich(title, &base);
                append(&mut rich, &titled);
            }
            None => rich.push("Details", None),
        }
        self.text(&rich, &base, 0.0);
        self.space(self.num("caption_margin_inside").unwrap_or(4.0));
        let indent = self.width_of(marker, &base);
        let (x, width) = (self.x, self.width);
        self.x += indent;
        self.width -= indent;
        self.content(block);
        (self.x, self.width) = (x, width);
        self.margin_bottom(self.block_margin());
    }

    /// An example or sidebar: a box with padding around the content.
    pub(super) fn boxed(&mut self, block: &Block, category: &str) {
        let padding = expand_box(
            self.theme.get(&format!("{category}_padding")),
            [12.0, 12.0, 12.0, 12.0],
        );
        // the first line, with the bottom padding when it is also the last (`bottom_gutter`)
        let line = self.base_line()
            + if self.one_line(block, self.width - padding[1] - padding[3]) {
                padding[2]
            } else {
                0.0
            };
        if category == "example" {
            let first = match &block.content {
                Content::Blocks(blocks) => {
                    let width = self.width;
                    self.width -= padding[1] + padding[3];
                    let first = self.first_content(blocks).max(line);
                    self.width = width;
                    first
                }
                _ => line,
            };
            self.keep_caption(block, padding[0] + first);
            self.block_title(block);
        } else {
            self.ensure(padding[0] + line);
        }
        let border_width = self.border_width(category).unwrap_or(0.5);
        let start = self.begin_box();
        self.y += padding[0];
        let (x, width) = (self.x, self.width);
        self.x += padding[3];
        self.width -= padding[1] + padding[3];
        if category == "sidebar"
            && let Some(title) = &block.title
        {
            let mut base = self.base("sidebar_title", Some("heading_h4"));
            base.align = alignment(
                self.str("sidebar_title_text_align")
                    .or(self.str("heading_text_align")),
            );
            // `convert_sidebar`: in the heading line height
            base.line_height = self.num("heading_line_height").unwrap_or(base.line_height);
            let rich = self.rich(title, &base);
            self.text(&rich, &base, 0.0);
            self.space(self.num("heading_margin_bottom").unwrap_or(10.0));
        }
        self.padded_content(block, padding[2]);
        self.y += padding[2];
        self.x = x;
        self.width = width;
        let fill = self
            .color(&format!("{category}_background_color"))
            .filter(|c| *c != [255, 255, 255]);
        let stroke = self
            .color(&format!("{category}_border_color"))
            .or(self.color("base_border_color"))
            .filter(|_| border_width > 0.0)
            .map(|c| (c, border_width));
        let paint = self.block_paint(category, fill, stroke);
        self.end_box(start, x, width, paint);
        self.margin_bottom(self.block_margin());
    }

    pub(super) fn quote(&mut self, block: &Block) {
        // `verse_*` for a verse, `quote_*` for a quote
        let category = if block.name == "verse" {
            "verse"
        } else {
            "quote"
        };
        let padding = expand_box(
            self.theme.get(&format!("{category}_padding")),
            [3.0, 12.0, 3.0, 14.0],
        );
        let line = self.base_line();
        self.keep_caption(block, padding[0] + line);
        self.block_title(block);
        let left_width = self
            .num(&format!("{category}_border_left_width"))
            .unwrap_or(4.0);
        let border_color = self.border_color(&format!("{category}_border_color"));
        let start = self.begin_box();
        self.y += padding[0];
        let (x, width) = (self.x, self.width);
        self.x += padding[3];
        self.width -= padding[1] + padding[3];
        let mut base = self.base(category, Some("quote"));
        if block.name == "verse" {
            base.align = Alignment::Left;
        }
        let keep = block.name == "verse" || self.hardbreaks(block);
        let before = std::mem::replace(&mut self.keep_newlines, keep);
        match &block.content {
            Content::Inlines(inlines) => {
                let rich = self.rich(inlines, &base);
                let rich = if block.name == "verse" {
                    expand_tabs(&rich)
                } else {
                    rich
                };
                self.text(&rich, &base, 0.0);
            }
            Content::Blocks(blocks) => {
                let outer = (self.next_block, self.item_next);
                let inherited = self.inherited.replace(base.clone());
                for (k, child) in blocks.iter().enumerate() {
                    self.next_block = k + 1 < blocks.len();
                    self.item_next = None;
                    if child.name == "paragraph"
                        && let Content::Inlines(inlines) = &child.content
                    {
                        let rich = self.rich(inlines, &base);
                        self.text(&rich, &base, 0.0);
                        self.margin_bottom(self.prose_margin());
                    } else {
                        self.block(child);
                    }
                }
                (self.next_block, self.item_next) = outer;
                self.inherited = inherited;
            }
            _ => {}
        }
        self.keep_newlines = before;
        let has = |name: &str| block.metadata.attr(name).is_some();
        if has("attribution") || has("citetitle") {
            let cite = self.base(&format!("{category}_cite"), Some("quote_cite"));
            // `— attribution, citetitle`: substituted if single-quoted, else as written
            let mut rich = Rich::plain("\u{2014} ");
            let mut first = true;
            for name in ["attribution", "citetitle"] {
                let part = match block.metadata.inline(name) {
                    Some(inlines) => self.rich(inlines, &cite),
                    None => match block.metadata.attr(name) {
                        Some(text) => Rich::plain(text),
                        None => continue,
                    },
                };
                if !first {
                    rich.push(", ", None);
                }
                first = false;
                append(&mut rich, &part);
            }
            // a block margin above it (`convert_quote_or_verse`)
            self.space(self.block_margin());
            self.text(&rich, &cite, 0.0);
        }
        self.y += padding[2];
        self.x = x;
        self.width = width;
        // a rule on the left (`<category>_border_left_width`), else a border all round
        let fill = self.color(&format!("{category}_background_color"));
        let paint = if left_width > 0.0 {
            BoxPaint {
                left_rule: Some((border_color, left_width)),
                ..self.block_paint(category, fill, None)
            }
        } else {
            let border_width = self.border_width(category).unwrap_or(0.0);
            let border = (border_width > 0.0).then_some((border_color, border_width));
            self.block_paint(category, fill, border)
        };
        self.end_box(start, x, width, paint);
        self.margin_bottom(self.block_margin());
    }

    pub(super) fn thematic_break(&mut self) {
        let padding = expand_box(
            self.theme.get("thematic_break_padding"),
            [6.0, 0.0, 6.0, 0.0],
        );
        let color = self
            .color("thematic_break_border_color")
            .unwrap_or([238, 238, 238]);
        let width = self.num("thematic_break_border_width").unwrap_or(0.5);
        self.ensure(padding[0] + padding[2] + width);
        self.y += padding[0];
        let style = LineStyle::from_name(self.str("thematic_break_border_style"));
        for op in rule(
            (self.x, self.y, self.x + self.width, self.y),
            color,
            width,
            style,
        ) {
            self.pages.push(op);
        }
        self.y += padding[2];
        self.margin_bottom(self.block_margin());
    }
}
