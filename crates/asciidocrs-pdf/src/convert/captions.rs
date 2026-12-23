//! The titles of blocks, as captions above or below them (`ink_caption`).

use super::*;

impl Layout<'_> {
    /// The title of a block, as a caption above it.
    pub(super) fn block_title(&mut self, block: &Block) {
        self.caption(block, false, true);
    }

    /// The title of a block as a caption below it (`ink_caption ... end: :bottom`): the inside
    /// margin above it, the outside one below.
    pub(super) fn bottom_caption(&mut self, block: &Block) {
        self.caption(block, true, true);
    }

    /// The height of the caption of a block above it, with its margins.
    pub(super) fn caption_height(&mut self, block: &Block) -> f32 {
        let Some(title) = &block.title else {
            return 0.0;
        };
        let base = Base {
            normalize: true,
            ..self.base("caption", None)
        };
        let mut rich = Rich::default();
        if let Some(caption) = &block.caption {
            rich.push(caption, None);
        }
        let titled = self.rich(title, &base);
        append(&mut rich, &titled);
        self.lay_out(&rich, &base, self.width).height()
            + self.num("caption_margin_inside").unwrap_or(4.0)
            + self.num("caption_margin_outside").unwrap_or(0.0)
    }

    /// The title of a block as a caption, above or below it, after its label (`Figure 1.`,
    /// `Example 1.`) when `labeled`.
    pub(super) fn caption(&mut self, block: &Block, bottom: bool, labeled: bool) {
        let Some(title) = &block.title else { return };
        let (inside, outside) = (
            self.num("caption_margin_inside").unwrap_or(4.0),
            self.num("caption_margin_outside").unwrap_or(0.0),
        );
        self.space(if bottom { inside } else { outside });
        let mut base = Base {
            normalize: true,
            ..self.base("caption", None)
        };
        base.align = self.caption_align(block);
        let mut rich = Rich::default();
        if labeled && let Some(caption) = &block.caption {
            rich.push(caption, None);
        }
        let titled = self.rich(title, &base);
        append(&mut rich, &titled);
        // the blocks that keep their caption with their content do so before
        // (`keep_caption`); a list's or a table's may be left at the bottom of a page
        self.text(&rich, &base, 0.0);
        self.space(if bottom { outside } else { inside });
    }

    /// The alignment of a caption's text (`ink_caption`): `<category>_caption_text_align` or
    /// `caption_text_align`, else its box's (`<category>_caption_align` or `caption_align`,
    /// `inherit` for the block's alignment), else the base text alignment.
    fn caption_align(&self, block: &Block) -> Alignment {
        let category = match block.name.as_str() {
            "table" => Some("table"),
            "image" => Some("image"),
            "listing" | "literal" => Some("code"),
            _ => None,
        };
        let key = |name: &str| {
            category
                .and_then(|c| self.str(&format!("{c}_caption_{name}")))
                .or_else(|| self.str(&format!("caption_{name}")))
        };
        let block_align = || {
            block
                .metadata
                .attr("align")
                .or_else(|| category.and_then(|c| self.str(&format!("{c}_align"))))
                .or(self.str("base_text_align"))
        };
        let align = match key("align") {
            Some("inherit") => block_align(),
            Some(align) => Some(align),
            None => self.str("base_text_align"),
        };
        let text_align = match key("text_align") {
            Some("inherit") => align,
            Some(text_align) => Some(text_align),
            None => align,
        };
        alignment(text_align)
    }
}
