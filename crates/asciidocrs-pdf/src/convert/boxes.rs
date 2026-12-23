//! Boxes drawn behind the content of blocks once it is laid out (`theme_fill_and_stroke_block`),
//! and what keeps a block with its caption or on one page (`arrange_block`).

use super::*;

impl Layout<'_> {
    /// The width of a category's border (`<category>_border_width`); of its widest side when
    /// each has its own.
    pub(super) fn border_width(&self, category: &str) -> Option<f32> {
        match self.theme.get(&format!("{category}_border_width"))? {
            sides @ Value::Array(_) => Some(
                expand_box(Some(sides), [0.0; 4])
                    .into_iter()
                    .fold(0.0, f32::max),
            ),
            _ => self.num(&format!("{category}_border_width")),
        }
    }

    /// A border colour of the theme (`key`), else `base_border_color`, else light grey.
    pub(super) fn border_color(&self, key: &str) -> Rgb {
        self.color(key)
            .or(self.color("base_border_color"))
            .unwrap_or([238, 238, 238])
    }

    pub(super) fn begin_box(&self) -> BoxStart {
        let page = self.pages.cursor;
        BoxStart {
            page,
            op: self.pages.pages[page].ops.len(),
            y: self.y,
        }
    }

    /// The paint of a block's box from the theme (`theme_fill_and_stroke_block`): `fill` and
    /// `border` as the block resolved them (its background colour, its border colour and
    /// width), the style and radius of `<category>_border_*`, and the continuation line where
    /// it breaks across pages.
    pub(super) fn block_paint(
        &self,
        category: &str,
        fill: Option<Rgb>,
        border: Option<(Rgb, f32)>,
    ) -> BoxPaint {
        let sides = self
            .theme
            .get(&format!("{category}_border_width"))
            .filter(|w| border.is_some() && matches!(w, Value::Array(_)))
            .map(|w| expand_box(Some(w), [0.0; 4]));
        let radius = match sides {
            Some(_) => 0.0,
            None => self
                .num(&format!("{category}_border_radius"))
                .unwrap_or(0.0),
        };
        let page_bg = self
            .color("page_background_color")
            .unwrap_or([255, 255, 255]);
        let gap = match (border, fill) {
            (None, None) => None,
            // the page background cuts into the block's background
            (None, Some(_)) => Some((page_bg, 0.5, 0.25, radius + 0.5)),
            (Some((color, width)), fill) => {
                let (gap, shift) = if color == page_bg {
                    (page_bg, width / 2.0)
                } else if let Some(fill) = fill.filter(|f| *f != color) {
                    (fill, 0.0)
                } else {
                    (page_bg, 0.0)
                };
                Some((
                    gap,
                    width,
                    shift,
                    if sides.is_some() { 0.0 } else { radius + width },
                ))
            }
        };
        BoxPaint {
            fill,
            stroke: border,
            left_rule: None,
            radius,
            sides,
            style: LineStyle::from_name(self.str(&format!("{category}_border_style"))),
            gap,
        }
    }

    /// Draws the box of content laid out since `start`, behind it, on each page it spans.
    pub(super) fn end_box(&mut self, start: BoxStart, x: f32, w: f32, paint: BoxPaint) {
        let last = self.pages.cursor;
        for page in start.page..=last {
            let top = if page == start.page {
                start.y
            } else {
                self.margin[0]
            };
            let bottom = if page == last { self.y } else { self.bottom() };
            if bottom <= top {
                continue;
            }
            let ops = box_ops(
                &paint,
                (x, w),
                (top, bottom),
                (page != start.page, page != last),
            );
            let at = if page == start.page { start.op } else { 0 };
            let page_ops = &mut self.pages.pages[page].ops;
            for (k, op) in ops.into_iter().enumerate() {
                page_ops.insert(at + k, op);
            }
        }
    }

    /// The content of a box with `gutter` of bottom padding: the last line of its text, or of
    /// a paragraph that ends it, keeps the padding free on its page (`pad_box`'s
    /// `bottom_gutter`).
    pub(super) fn padded_content(&mut self, block: &Block, gutter: f32) {
        match &block.content {
            Content::Blocks(blocks) => {
                let outer = self.gutter_for;
                self.gutter_for = blocks
                    .last()
                    .filter(|b| b.name == "paragraph" && gutter > 0.0)
                    .map(|b| (b as *const Block as usize, gutter));
                self.blocks(blocks);
                self.gutter_for = outer;
            }
            Content::Inlines(inlines) => {
                let base = self.base("base", None);
                let rich = self.rich(inlines, &base);
                let laid = self.lay_out(&rich, &base, self.width);
                let x = self.x;
                self.draw_text_above(&laid, x, gutter);
                self.margin_bottom(self.prose_margin());
            }
            _ => {}
        }
    }

    /// `arrange_block`: a block starts on the next page unless its caption (the title above it)
    /// and `first`, the beginning of its content, fit on this one.
    pub(super) fn keep_caption(&mut self, block: &Block, first: f32) {
        let caption = self.caption_height(block);
        self.ensure(caption + first);
    }

    /// Whether something of a block is on this page when it starts `below` the cursor
    /// (`stop_if_first_page_empty`): it is laid out there, and what that changed is undone.
    pub(super) fn starts_here(&mut self, block: &Block, below: f32) -> bool {
        if self.y + below > self.bottom() {
            return false;
        }
        let pages = self.pages.pages.clone();
        let (cursor, y) = (self.pages.cursor, self.y);
        let (footnotes, sections) = (self.footnotes.len(), self.sections.len());
        let (dests, block_pages) = (self.dests.clone(), self.block_pages.clone());
        let float_box = self.float_box;
        let next = (self.next_block, self.next_name.clone(), self.item_next);
        let open_tags = self.open_tags.clone();
        self.y += below;
        let before = self.pages.pages[cursor].ops.len();
        self.next_block = false;
        self.block(block);
        let here = self.pages.pages[cursor].ops.len() > before;
        self.pages.pages = pages;
        (self.pages.cursor, self.y) = (cursor, y);
        self.footnotes.truncate(footnotes);
        self.sections.truncate(sections);
        (self.dests, self.block_pages) = (dests, block_pages);
        self.float_box = float_box;
        (self.next_block, self.next_name, self.item_next) = next;
        self.open_tags = open_tags;
        here
    }

    /// The height of a block laid out from the top of a page, without its bottom margin
    /// (`dry_run`), if it fits on one page; what it changed is undone.
    pub(super) fn measure_block(&mut self, block: &Block) -> Option<f32> {
        let pages = self.pages.pages.clone();
        let (cursor, y) = (self.pages.cursor, self.y);

        let (footnotes, sections) = (self.footnotes.len(), self.sections.len());
        let float_box = self.float_box;
        let (next_block, next_name, item_next) =
            (self.next_block, self.next_name.clone(), self.item_next);
        self.measuring = true;
        self.new_page();
        let start = self.pages.cursor;
        self.next_block = false;
        self.block(block);
        let height = (self.pages.cursor == start).then(|| self.y - self.margin[0]);
        self.measuring = false;
        self.pages.pages = pages;
        (self.pages.cursor, self.y) = (cursor, y);

        self.footnotes.truncate(footnotes);
        self.sections.truncate(sections);
        self.float_box = float_box;
        (self.next_block, self.next_name, self.item_next) = (next_block, next_name, item_next);
        height
    }

    /// What of `blocks` must fit on a page with the caption of the block they are in
    /// (`arrange_block`, which starts that block on the next page when nothing of its content
    /// would be on this one): an image with its caption, or else a line.
    pub(super) fn first_content(&mut self, blocks: &[Block]) -> f32 {
        let line = self.base_line();
        let Some(first) = blocks.first().filter(|b| b.name == "image") else {
            return line;
        };
        let target = first.target.as_deref().unwrap_or_default();
        let Some((_, image_height)) = self
            .read_image(target, first.metadata.attr("imagesdir"))
            .and_then(|d| self.image_size(first, &d, self.width))
        else {
            return line;
        };
        let caption = if first.title.is_some() {
            self.caption_height(first)
        } else {
            0.0
        };
        let height = image_height + caption;
        // one taller than a page is shrunk to what is left of it
        if height > self.bottom() - self.margin[0] {
            line
        } else {
            height
        }
    }
}

/// What draws the part of a box on a page, from `top` to `bottom`: its background and border,
/// and the dashed line over the edge where it goes on from the page before (`from_before`) or
/// to the next one (`goes_on`).
fn box_ops(
    paint: &BoxPaint,
    (x, w): (f32, f32),
    (top, bottom): (f32, f32),
    (from_before, goes_on): (bool, bool),
) -> Vec<Op> {
    let &BoxPaint {
        fill,
        stroke,
        left_rule,
        radius,
        sides,
        style,
        gap,
    } = paint;
    let mut ops = Vec::new();
    match stroke {
        // `fill_and_stroke_bounds` with an array: a rule along each side, the
        // horizontal ones from the outer edge of the left border to the inner edge of
        // the right one, the vertical ones over the whole height
        Some((color, _)) if let Some([t, r, b, l]) = sides => {
            if fill.is_some() {
                ops.push(Op::Rect {
                    x,
                    y: top,
                    w,
                    h: bottom - top,
                    fill,
                    stroke: None,
                    radius: 0.0,
                    dash: None,
                });
            }
            let (left, right) = (x - l / 2.0, x + w - r / 2.0);
            let (high, low) = (top - t / 2.0, bottom + b / 2.0);
            for (line, width) in [
                ((left, top, right, top), t),
                ((x + w, high, x + w, low), r),
                ((left, bottom, right, bottom), b),
                ((x, high, x, low), l),
            ] {
                if width > 0.0 {
                    ops.extend(rule(line, color, width, style));
                }
            }
        }
        // `fill_and_stroke_bounds`: two rectangles a third of the width each, the
        // inner one two thirds of the width inside
        Some((color, width)) if style == LineStyle::Double => {
            let single = width / 3.0;
            let inset = single * 2.0;
            ops.push(Op::Rect {
                x,
                y: top,
                w,
                h: bottom - top,
                fill,
                stroke: Some((color, single)),
                radius,
                dash: None,
            });
            ops.push(Op::Rect {
                x: x + inset,
                y: top + inset,
                w: w - inset * 2.0,
                h: bottom - top - inset * 2.0,
                fill: None,
                stroke: Some((color, single)),
                radius,
                dash: None,
            });
        }
        _ if fill.is_some() || stroke.is_some() => ops.push(Op::Rect {
            x,
            y: top,
            w,
            h: bottom - top,
            fill,
            stroke,
            radius,
            dash: stroke.and_then(|(_, width)| style.dash(width)),
        }),
        _ => {}
    }
    // the dashed line over the edge where the box goes on from or to another page
    if let Some((color, width, shift, indent)) = gap {
        let width = width * 1.2;
        let mut continued = |y: f32| {
            ops.extend(rule(
                (x + indent, y, x + w - indent, y),
                color,
                width,
                LineStyle::Dashed,
            ))
        };
        if from_before {
            continued(top + shift);
        }
        if goes_on {
            continued(bottom - shift);
        }
    }
    if let Some((color, width)) = left_rule {
        ops.push(Op::Rect {
            x,
            y: top,
            w: width,
            h: bottom - top,
            fill: Some(color),
            stroke: None,
            radius: 0.0,
            dash: None,
        });
    }
    ops
}
