//! Paragraphs and abstracts (`convert_paragraph`, `convert_abstract`), and the hyphenation of
//! prose.

use super::*;

impl Layout<'_> {
    pub(super) fn paragraph(&mut self, block: &Block) {
        if self.embed(block) {
            return;
        }
        self.block_title(block);
        let lead = block.metadata.roles.iter().any(|r| r == "lead");
        let mut base = if lead {
            let mut base = self.base("base", None);
            base.size = self.num("role_lead_font_size").unwrap_or(base.size * 1.25);
            base
        } else {
            self.base("base", None)
        };
        if let Some(align) = self.role_align(&block.metadata.roles, true) {
            base.align = align;
        }
        let Content::Inlines(inlines) = &block.content else {
            return;
        };
        let keep = self.hardbreaks(block);
        let before = std::mem::replace(&mut self.keep_newlines, keep);
        let rich = self.rich(inlines, &base);
        let rich = self.hyphenate(rich);
        self.keep_newlines = before;
        if let Some(float) = self
            .float_box
            .take()
            .filter(|f| f.page == self.pages.cursor)
        {
            self.paragraph_in_float_box(&rich, &base, float);
            return;
        }
        // the last paragraph of a box keeps its bottom padding free
        let gutter = self
            .gutter_for
            .filter(|&(at, _)| at == block as *const Block as usize)
            .map_or(0.0, |(_, g)| g);
        let x = self.x;
        if let Some(first) = self.first_line.take() {
            // the first line in its own font, then the rest of the text
            // (`text_with_formatted_first_line`)
            let first_base = Base {
                align: base.align,
                ..first
            };
            let laid = self.lay_out(&rich, &first_base, self.width);
            match laid.first_line() {
                Some((line, end)) => {
                    self.draw_text(&line, x);
                    let rest = rich_slice(&rich, end..rich.text.len());
                    let laid = self.lay_out(&rest, &base, self.width);
                    self.draw_text_above(&laid, x, gutter);
                }
                None => self.draw_text_above(&laid, x, gutter),
            }
        } else {
            let laid = self.lay_out_here(&rich, &base, self.width);
            self.draw_text_above(&laid, x, gutter);
        }
        self.margin_bottom(self.prose_margin());
    }

    /// Whether a section is an article's abstract (its first section, `[abstract]`), which
    /// asciidoctor-pdf converts as an abstract block, out of the table of contents.
    pub(super) fn demoted_abstract(&self, block: &Block) -> bool {
        self.parse.doctype == "article"
            && block.name == "section"
            && block.metadata.attr("sectname") == Some("abstract")
            && self
                .doc_blocks
                .iter()
                .find(|b| b.name == "section")
                .is_some_and(|first| std::ptr::eq(first, block))
    }

    /// `convert_abstract`: the title in `abstract_title` (aligned by `abstract_title_text_align`,
    /// with the heading margins), then the content in the `abstract` font, its first
    /// paragraph's first line in `abstract_first_line_font_style` and `_font_color`.
    pub(super) fn abstract_block(&mut self, block: &Block) {
        let padding = expand_box(self.theme.get("abstract_padding"), [0.0; 4]);
        let (x, width) = (self.x, self.width);
        self.space(padding[0]);
        self.x += padding[3];
        self.width -= padding[1] + padding[3];
        if let Some(title) = &block.title {
            let mut base = self.base("abstract_title", None);
            base.align = alignment(
                self.str("abstract_title_text_align")
                    .or(self.str("base_text_align")),
            );
            base.line_height = self
                .num("heading_line_height")
                .or(self.num("base_line_height"))
                .unwrap_or(1.15);
            let rich = self.rich(title, &base);
            self.space(self.num("heading_margin_top").unwrap_or(4.8));
            self.text(&rich, &base, 0.0);
            self.space(self.num("heading_margin_bottom").unwrap_or(10.8));
        }
        let base = self.base("abstract", None);
        let font_style = self
            .str("abstract_font_style")
            .unwrap_or("normal")
            .to_owned();
        let mut first = base.clone();
        let mut styled = false;
        if let Some(line1) = self.str("abstract_first_line_font_style")
            && line1 != font_style
        {
            styled = true;
            match line1 {
                "normal" => (first.bold, first.italic) = (false, false),
                "normal_italic" => (first.bold, first.italic) = (false, true),
                other => {
                    first.bold |= other.contains("bold");
                    first.italic |= other.contains("italic");
                }
            }
        }
        if let Some(color) = self.color("abstract_first_line_font_color") {
            styled = true;
            first.color = color;
        }
        let outer_next = self.next_block;
        let inherited = self.inherited.replace(base.clone());
        match &block.content {
            Content::Blocks(blocks) => {
                let outer_item = self.item_next;
                for (k, child) in blocks.iter().enumerate() {
                    // an abstract confines the margins of its blocks (`next_enclosed_block`)
                    self.next_block = k + 1 < blocks.len();
                    self.item_next = None;
                    if child.name == "paragraph" && styled {
                        self.first_line = Some(first.clone());
                        styled = false;
                    }
                    self.block(child);
                    self.first_line = None;
                }
                self.item_next = outer_item;
            }
            Content::Inlines(inlines) => {
                let mut base = base.clone();
                if let Some(align) = self.role_align(&block.metadata.roles, false) {
                    base.align = align;
                }
                let rich = self.rich(inlines, &base);
                if styled {
                    let line = self.lay_out(&rich, &first, self.width);
                    let x = self.x;
                    match line.first_line() {
                        Some((one, end)) => {
                            self.draw_text(&one, x);
                            let rest = rich_slice(&rich, end..rich.text.len());
                            self.text(&rest, &base, 0.0);
                        }
                        None => self.draw_text(&line, x),
                    }
                } else {
                    self.text(&rich, &base, 0.0);
                }
            }
            _ => {}
        }
        self.inherited = inherited;
        self.next_block = outer_next;
        (self.x, self.width) = (x, width);
        self.space(padding[2]);
        self.margin_bottom(self.block_margin());
    }

    /// The alignment a role gives the text of a block (`resolve_text_align_from_role`): the
    /// last of `text-left`, `text-center`, `text-right` and `text-justify`, else (`query_theme`)
    /// the `role_<name>_text_align` of the last role that has one.
    pub(super) fn role_align(&self, roles: &[String], query_theme: bool) -> Option<Alignment> {
        if let Some(role) = roles.iter().rev().find(|r| {
            matches!(
                r.as_str(),
                "text-left" | "text-center" | "text-right" | "text-justify"
            )
        }) {
            return Some(alignment(Some(&role[5..])));
        }
        if query_theme {
            for role in roles.iter().rev() {
                if let Some(align) = self.str(&format!("role_{role}_text_align")) {
                    return Some(alignment(Some(align)));
                }
            }
        }
        None
    }

    /// The language of hyphenation (`init_pdf`): `hyphens` (else the theme's `base_hyphens`),
    /// a language code, else `lang`, else English. `None` without either.
    pub(super) fn hyphen_language(&self) -> Option<hypher::Lang> {
        let given = match self.doc_attr("hyphens") {
            Some(v) => Some(v.to_owned()),
            None if !self.parse.attributes.is_locked("hyphens") => self
                .theme
                .get("base_hyphens")
                .map(|v| v.as_str().unwrap_or_default().to_owned()),
            None => None,
        }?;
        let lang = if given.is_empty() {
            self.doc_attr("lang").unwrap_or("en").to_owned()
        } else {
            given
        };
        let code = lang.to_ascii_lowercase();
        let code: [u8; 2] = code.as_bytes().get(..2)?.try_into().ok()?;
        hypher::Lang::from_iso(code).or(Some(hypher::Lang::English))
    }

    /// Prose with soft hyphens where its words may break (`hyphenate_words_pcdata`), when the
    /// document is hyphenated: every word but those of a bare URL (`<a class="bare">`).
    pub(super) fn hyphenate(&self, rich: Rich) -> Rich {
        let Some(lang) = self.hyphens else {
            return rich;
        };
        // the letters a break leaves on each side, at least: text-hyphen's
        // default is 2, but it also clears the break after that many (`(0..@left)`), so 3
        let letters = |name: &str| {
            self.doc_attr(name)
                .and_then(|v| v.trim().parse::<usize>().ok())
                .map_or(3, |n| n.max(1))
        };
        let (before, after) = (letters("hyphens-min-before"), letters("hyphens-min-after"));
        let bare = |at: usize| {
            rich.spans.iter().any(|(r, s)| {
                r.contains(&at)
                    && s.link
                        .as_deref()
                        .is_some_and(|l| rich.text.get(r.clone()) == Some(l))
            })
        };
        let mut out = Rich::default();
        let mut map = vec![0; rich.text.len() + 1];
        let mut shys = Vec::new();
        let mut k = 0;
        let text = rich.text.as_str();
        while k < text.len() {
            let c = text[k..].chars().next().unwrap_or(' ');
            if c.is_alphanumeric() || c == '_' {
                let end = text[k..]
                    .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .map_or(text.len(), |e| k + e);
                let word = &text[k..end];
                let pieces: Vec<&str> = if bare(k) {
                    vec![word]
                } else {
                    hypher::hyphenate_bounded(word, lang, before, after).collect()
                };
                let mut at = k;
                for (n, piece) in pieces.iter().enumerate() {
                    if n > 0 {
                        // as small as a break mark: no room, not drawn (a hyphen is drawn where
                        // the line breaks)
                        let at = out.text.len();
                        out.text.push('\u{ad}');
                        shys.push(at..out.text.len());
                    }
                    for (i, ch) in piece.char_indices() {
                        for m in &mut map[at + i..at + i + ch.len_utf8()] {
                            *m = out.text.len() + i;
                        }
                    }
                    out.text.push_str(piece);
                    at += piece.len();
                }
                k = end;
            } else {
                for m in &mut map[k..k + c.len_utf8()] {
                    *m = out.text.len();
                }
                out.text.push(c);
                k += c.len_utf8();
            }
        }
        map[text.len()] = out.text.len();
        out.spans = rich
            .spans
            .iter()
            .map(|(r, st)| (map[r.start]..map[r.end], st.clone()))
            .collect();
        for range in shys {
            out.spans.push((
                range,
                Style {
                    size: Some(text::BREAK_MARK_SIZE),
                    ..Default::default()
                },
            ));
        }
        out
    }

    /// Whether the lines of a block's text end with hard line breaks (`%hardbreaks`,
    /// `:hardbreaks-option:`).
    pub(super) fn hardbreaks(&self, block: &Block) -> bool {
        // the document attributes where the block is
        let at = block.location.map_or(0, |l| l.0);
        let attr = |name: &str| self.parse.attributes.get(name, at).is_some();
        block.metadata.has_option("hardbreaks") || attr("hardbreaks-option") || attr("hardbreaks")
    }
}
