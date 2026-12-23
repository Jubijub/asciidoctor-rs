//! Listing, literal and source blocks (`convert_listing_or_literal`), highlighted with giallo, and
//! passthrough blocks.

use super::*;

impl Layout<'_> {
    /// Whether a code block has fewer lines than `code_breakable_min_lines`, and so isn't
    /// broken across pages.
    pub(super) fn few_lines(&self, block: &Block) -> bool {
        if !matches!(block.name.as_str(), "listing" | "literal") {
            return false;
        }
        let Some(min) = self.num("code_breakable_min_lines") else {
            return false;
        };
        let Content::Inlines(inlines) = &block.content else {
            return false;
        };
        ((model::plain_text(inlines).matches('\n').count() + 1) as f32) < min
    }

    pub(super) fn listing(&mut self, block: &Block) {
        // `theme_font :code` makes `code_line_height` the base line height
        let base = self.base("code", Some("codespan"));
        let Content::Inlines(inlines) = &block.content else {
            return;
        };
        let highlighted = self.highlight(block, inlines);
        let rich = match &highlighted {
            Some((rich, _)) => rich.clone(),
            None => {
                let before = std::mem::replace(&mut self.keep_newlines, true);
                let rich = self.rich(inlines, &base);
                self.keep_newlines = before;
                rich
            }
        };
        let rich = expand_tabs(&rich);
        let padding = expand_box(self.theme.get("code_padding"), [11.0; 4]);
        let border_width = self.border_width("code").unwrap_or(0.75);
        let laid = self.lay_out(
            &rich,
            &Base {
                align: Alignment::Left,
                ..base
            },
            self.width - padding[1] - padding[3],
        );
        // `arrange_block`: the block starts on the next page unless its caption and its first
        // line fit on this one (the caption and the box don't count as content)
        let first = laid.lines.first().map_or(0.0, |l| l.fit);
        let gutter = if laid.lines.len() <= 1 {
            padding[2]
        } else {
            0.0
        };
        let caption = self.caption_height(block);
        // no less room than `code_orphans_min_height`
        let orphans = self
            .num("code_orphans_min_height")
            .filter(|_| laid.lines.len() > 1)
            .unwrap_or(0.0);
        self.ensure(caption + (padding[0] + first + gutter).max(orphans));
        self.block_title(block);
        let start = self.begin_box();
        self.y += padding[0];
        let x = self.x + padding[3];
        if rich.text.is_empty() {
            // no line: Prawn typesets nothing, and the box has the padding of the line metrics
            // (`typeset_text`'s initial gap and `padding_bottom`): the leading and the line gap
            let gap = laid.lines.first().map_or(0.0, |l| l.gap);
            self.y += (base.line_height - 1.0) * base.size + gap;
        } else {
            self.draw_text_above(&laid, x, padding[2]);
        }
        self.y += padding[2];
        let fill = match &highlighted {
            Some((_, Some(background))) => Some(*background),
            _ => self.color("code_background_color"),
        };
        let stroke = self
            .color("code_border_color")
            .or(self.color("base_border_color"))
            .filter(|_| border_width > 0.0)
            .map(|c| (c, border_width));
        let (x, w) = (self.x, self.width);
        let paint = self.block_paint("code", fill, stroke);
        self.end_box(start, x, w, paint);
        self.margin_bottom(self.block_margin());
    }

    /// A source block highlighted with giallo (`:source-highlighter: shiki`): its text with the
    /// colours of the tokens, the callouts after their lines; and the background of the
    /// highlighting theme if the document chose one (`shiki-theme`). `None` when it isn't
    /// highlighted.
    fn highlight(&mut self, block: &Block, inlines: &[Inline]) -> Option<(Rich, Option<Rgb>)> {
        if !matches!(
            self.doc_attr("source-highlighter"),
            Some("shiki" | "giallo")
        ) {
            return None;
        }
        let source = match block.style.as_deref() {
            Some("source") => true,
            None => {
                block.metadata.attr("$2").is_some()
                    || (block
                        .delimiter
                        .as_deref()
                        .is_some_and(|d| d.starts_with('-'))
                        && self.doc_attr("source-language").is_some())
            }
            _ => false,
        };
        if !source {
            return None;
        }
        let lang = block
            .delimiter
            .as_deref()
            .and_then(|d| d.strip_prefix("```"))
            .map(|f| f.split(',').next().unwrap_or_default().trim().to_owned())
            .filter(|l| !l.is_empty())
            .or_else(|| block.metadata.attr("language").map(str::to_owned))
            .or_else(|| block.metadata.attr("$2").map(str::to_owned))
            .or_else(|| self.doc_attr("source-language").map(str::to_owned));
        // the lines, and the callouts at the end of each
        let mut lines: Vec<(String, Vec<&Inline>)> = vec![(String::new(), Vec::new())];
        for inline in inlines {
            match inline {
                Inline::Text {
                    value, raw: false, ..
                } => {
                    let value = asciidocrs_parser::subs::unmark(value);
                    for (k, part) in value.split('\n').enumerate() {
                        if k > 0 {
                            lines.push((String::new(), Vec::new()));
                        }
                        lines.last_mut()?.0.push_str(part);
                    }
                }
                Inline::Callout { .. } => lines.last_mut()?.1.push(inline),
                _ => return None,
            }
        }
        if self.highlighter.is_none() {
            let loaded =
                asciidocrs_html::highlight::Highlighter::for_document(|name| self.doc_attr(name));
            self.highlighter = Some(loaded.map(|(highlighter, themes, warnings)| {
                for warning in warnings {
                    eprintln!("asciidocrs-pdf: WARNING: {warning}");
                }
                (highlighter, themes)
            }));
        }
        let chosen = self.doc_attr("shiki-theme").is_some();
        let (highlighter, themes) = self.highlighter.as_ref()?.as_ref()?;
        let code: Vec<&str> = lines.iter().map(|(l, _)| l.as_str()).collect();
        let tokens = highlighter.tokens(&code.join("\n"), lang.as_deref(), &themes.light)?;
        let mut rich = Rich::default();
        for (k, ((_, callouts), line)) in lines.iter().zip(&tokens.lines).enumerate() {
            if k > 0 {
                rich.push("\n", None);
            }
            for token in line {
                rich.push(
                    &token.text,
                    Some(Style {
                        color: Some(token.color),
                        bold: token.bold.then_some(true),
                        italic: token.italic.then_some(true),
                        underline: token.underline,
                        ..Default::default()
                    }),
                );
            }
            for callout in callouts {
                if let Inline::Callout { number, .. } = callout {
                    rich.push(" ", None);
                    let style = Style {
                        family: self.str("conum_font_family").map(str::to_owned),
                        color: self.color("conum_font_color"),
                        ..Default::default()
                    };
                    rich.push(&circled(number.parse().unwrap_or(0)), Some(style));
                }
            }
        }
        let background = chosen.then_some(tokens.background);
        Some((rich, background))
    }

    /// `convert_pass`: the content as it is, in the code font and the base font's colour,
    /// without a box.
    pub(super) fn pass_block(&mut self, block: &Block) {
        let Content::Inlines(inlines) = &block.content else {
            return;
        };
        let mut base = self.base("code", Some("codespan"));
        base.color = self.color("base_font_color").unwrap_or(base.color);
        base.align = Alignment::Left;
        // as it is: the formatter doesn't read its markup
        let text = asciidocrs_parser::subs::unmark(&model::plain_text(inlines));
        self.text(&expand_tabs(&Rich::plain(&text)), &base, 0.0);
        self.margin_bottom(self.block_margin());
    }
}
