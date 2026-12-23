//! Lists (`convert_olist`, `convert_ulist`, `convert_colist`) and description lists
//! (`convert_dlist`).

use super::*;

/// Where the marker of a list item goes.
#[derive(Clone, Copy)]
enum Marker {
    /// Centred in the indent of the given width (a callout list).
    Centered(f32),
    /// An indent, and how far before its end the marker starts.
    Before(f32, f32),
}

impl Layout<'_> {
    pub(super) fn list(&mut self, block: &Block) {
        self.block_title(block);
        let Content::Items(items) = &block.content else {
            return;
        };
        let mut indent = self.num("list_indent").unwrap_or(30.0);
        let callout = block.variant.as_deref() == Some("callout");
        let spacing = callout
            .then(|| self.num("callout_list_item_spacing"))
            .flatten()
            .or_else(|| self.num("list_item_spacing"))
            .unwrap_or(6.0);
        // item text in lines normalized to the base font (`normalize_line_height`)
        let mut base = Base {
            normalize: true,
            ..self.base("base", None)
        };
        // aligned by a role, else `list_text_align` (`convert_list`; a bibliography to the
        // left)
        if let Some(align) = self.role_align(&block.metadata.roles, false) {
            base.align = align;
        } else if block.style.as_deref() == Some("bibliography") {
            base.align = Alignment::Left;
        } else if let Some(align) = self.str("list_text_align") {
            base.align = alignment(Some(align));
        }
        let ordered = block.variant.as_deref() == Some("ordered");
        // `%reversed` counts down from the number of items (`convert_olist`)
        let reversed = block.metadata.has_option("reversed");
        let start = block
            .metadata
            .attr("start")
            .map(ruby_to_i)
            .unwrap_or(if reversed { items.len() as i64 } else { 1 });
        let checklist = block.metadata.has_option("checklist");
        // a list without markers (`convert_list`): no indent when `unstyled`, else less the
        // width of a marker and an `x`
        let unmarked = !callout
            && match block.style.as_deref() {
                Some("unstyled" | "no-bullet") => true,
                Some("unnumbered") => ordered,
                _ => false,
            };
        if unmarked {
            indent = if block.style.as_deref() == Some("unstyled") {
                0.0
            } else {
                let marker = if ordered { "1.x" } else { "\u{2022}x" };
                (indent - self.width_of(marker, &base)).max(0.0)
            };
        }
        let style = block
            .style
            .clone()
            .unwrap_or_else(|| marker_style(block.marker.as_deref().unwrap_or(".")));
        // directly in a list item: whether something follows that item
        let nested = self.item_next;
        let list_next = self.next_block;
        let item_spacing = self.num("list_item_spacing").unwrap_or(6.0);
        // the level of a list counts the ordered and unordered lists around it (`list_level`)
        let counted = !callout;
        if counted {
            self.list_depth += 1;
        }
        for (k, item) in items.iter().enumerate() {
            let marker = if unmarked || (ordered && block.style.as_deref() == Some("none")) {
                String::new()
            } else if callout {
                circled(k + 1)
            } else if ordered {
                let n = if reversed {
                    start - k as i64
                } else {
                    start + k as i64
                };
                // an explicit `decimal` has a leading zero below 10 (`convert_list_item`)
                if block.style.as_deref() == Some("decimal") && n.abs() < 10 {
                    format!("{}0{}.", if n < 0 { "-" } else { "" }, n.abs())
                } else {
                    format!("{}.", list_number(n, &style))
                }
            } else if item.metadata.attr("checkbox").is_some() {
                if item.metadata.attr("checked").is_some() {
                    "\u{2611}".to_owned()
                } else {
                    "\u{2610}".to_owned()
                }
            } else if checklist {
                // an item of a checklist without a checkbox has no marker
                String::new()
            } else {
                match block.style.as_deref() {
                    Some("disc") => "\u{2022}".to_owned(),
                    Some("circle") => "\u{25e6}".to_owned(),
                    Some("square") => "\u{25aa}".to_owned(),
                    Some("unstyled" | "no-bullet") => String::new(),
                    // disc, circle, then square
                    _ => ["\u{2022}", "\u{25e6}", "\u{25aa}"]
                        [self.list_depth.saturating_sub(1).min(2)]
                    .to_owned(),
                }
            };
            let mut marker_base = base.clone();
            marker_base.normalize = false;
            marker_base.color = self.color("list_marker_font_color").unwrap_or(base.color);
            let placement = if callout {
                // `convert_colist_item`: the marker centred in the width of itself and an `x`,
                // in the font of the callout numbers, the text after it
                marker_base.family = self
                    .str("conum_font_family")
                    .unwrap_or(&base.family)
                    .to_owned();
                marker_base.size = self.num("conum_font_size").unwrap_or(base.size);
                marker_base.line_height = self.num("conum_line_height").unwrap_or(base.line_height);
                marker_base.color = self
                    .color("callout_list_marker_font_color")
                    .unwrap_or(base.color);
                let width = self.width_of(&format!("{marker}x"), &marker_base);
                Marker::Centered(width)
            } else {
                // `convert_list_item`: the marker ends the width of an `x` before the text
                // (drawn with a character spacing of -0.5, which isn't applied here)
                let gap = self.width_of("x", &base);
                let width = self.width_of(&marker, &marker_base);
                Marker::Before(indent, width + gap - 0.5 * marker.chars().count() as f32)
            };
            // whether something follows the item (`next_enclosed_block`): the next item, or
            // what follows the item a nested list is in
            let item_next = k + 1 < items.len() || nested == Some(true);
            // the margin below its text (`convert_list_item`, `convert_colist`)
            let after_text = if callout {
                if k + 1 < items.len() { spacing } else { 0.0 }
            } else if compound(item) {
                self.prose_margin()
            } else if !item.blocks.is_empty() || item_next {
                item_spacing
            } else {
                0.0
            };
            // `allocate_space_for_list_item`: a line of the current font at the base line
            // height, with its leading and top padding; for a callout list, of the callout
            // numbers at their line height (`theme_font :conum` sets the base line height)
            let room = if callout {
                self.line_room(&marker_base, marker_base.line_height)
            } else {
                let line_height = self.base("base", None).line_height;
                self.line_room(&base, line_height)
            };
            self.ensure(room);
            self.item(
                item,
                &marker,
                placement,
                (&base, &marker_base),
                after_text,
                item_next,
            );
        }
        if counted {
            self.list_depth -= 1;
        }
        // a nested list has no margin below it (`node.nested?`), a callout list always has
        // one when a block follows it (`convert_colist`)
        if nested.is_none() || callout {
            self.next_block = list_next;
            self.margin_bottom(self.prose_margin());
        }
    }

    /// The blocks of a list item (or of a description), beside its marker: they end with the
    /// item, which passes on whether something follows it.
    fn item_blocks(&mut self, blocks: &[Block], indent: f32, item_next: bool) {
        let (x, width, next) = (self.x, self.width, self.next_block);
        self.x += indent;
        self.width -= indent;
        self.next_block = item_next;
        self.blocks_in(blocks, true, Some(item_next));
        (self.x, self.width, self.next_block) = (x, width, next);
    }

    /// An item: its marker, its text and blocks beside it.
    fn item(
        &mut self,
        item: &ListItem,
        marker: &str,
        placement: Marker,
        (base, marker_base): (&Base, &Base),
        after_text: f32,
        item_next: bool,
    ) {
        let indent = match placement {
            Marker::Centered(width) | Marker::Before(width, _) => width,
        };
        let text = item
            .principal
            .as_deref()
            .map(|p| self.rich(p, base))
            .map(|r| self.hyphenate(r))
            .unwrap_or_default();
        // an item without text but with blocks has no line of text: its marker is beside its
        // first block (`traverse_list_item` inks no prose then)
        let textless = text.text.is_empty() && !item.blocks.is_empty();
        let laid = self.lay_out(&text, base, self.width - indent);
        let mut marker_base = marker_base.clone();
        marker_base.align = Alignment::Start;
        let marker_laid = self.lay_out(&Rich::plain(marker), &marker_base, f32::MAX);
        let first = laid.lines.first().map_or(base.size, |l| l.fit);
        self.ensure(first);
        if let Some(marker_line) = marker_laid.lines.first() {
            // in a box of its own at the top of the item
            let width = marker_line.width();
            let x = match placement {
                Marker::Centered(box_width) => self.x + (box_width - width) / 2.0,
                Marker::Before(indent, before) => self.x + indent - before,
            };
            self.pages.draw_line(&marker_laid, 0, x, self.y);
        }
        let x = self.x + indent;
        if !textless {
            self.draw_text(&laid, x);
            if item.principal.is_some() {
                self.space(after_text);
            }
        }
        if !item.blocks.is_empty() {
            self.item_blocks(&item.blocks, indent, item_next);
        }
    }

    pub(super) fn dlist(&mut self, block: &Block) {
        self.block_title(block);
        let Content::Items(items) = &block.content else {
            return;
        };
        match block.style.as_deref() {
            Some("horizontal") => return self.horizontal_dlist(items),
            Some("qanda") => return self.qanda(items),
            _ => {}
        }
        let base = Base {
            normalize: true,
            ..self.base("base", None)
        };
        let indent = self
            .num("description_list_description_indent")
            .unwrap_or(15.0);
        let term_spacing = self.num("description_list_term_spacing").unwrap_or(3.0);
        let nested = self.item_next;
        let list_next = self.next_block;
        let mut term_base = base.clone();
        term_base.bold = self
            .str("description_list_term_font_style")
            .is_some_and(|s| s.contains("bold"));
        let line = self.lay_out(&Rich::plain("A"), &base, f32::MAX).height();
        let term_line = self
            .lay_out(&Rich::plain("A"), &term_base, f32::MAX)
            .height();
        for (k, item) in items.iter().enumerate() {
            let item_next = k + 1 < items.len() || nested == Some(true);
            // room for the terms and the first line of the description
            let lines = item.terms.len() + usize::from(item.principal.is_some());
            let blocks_only = item.principal.is_none() && !item.blocks.is_empty();
            let need = lines as f32 * term_line
                + lines.saturating_sub(1) as f32 * term_spacing
                + if blocks_only {
                    term_spacing + line
                } else {
                    0.0
                };
            self.ensure(need);
            for (t, term) in item.terms.iter().enumerate() {
                if t > 0 {
                    self.space(term_spacing);
                }
                let mut rich = self.rich(term, &base);
                if term_base.bold {
                    let len = rich.text.len();
                    rich.spans.insert(
                        0,
                        (
                            0..len,
                            Style {
                                bold: Some(true),
                                ..Default::default()
                            },
                        ),
                    );
                }
                self.text(&rich, &base, 0.0);
            }
            if item.principal.is_none() && item.blocks.is_empty() {
                continue;
            }
            self.space(term_spacing);
            if let Some(principal) = &item.principal {
                let rich = self.rich(principal, &base);
                self.text(&rich, &base, indent);
                if !item.blocks.is_empty() || item_next {
                    self.space(self.prose_margin());
                }
            }
            if !item.blocks.is_empty() {
                self.item_blocks(&item.blocks, indent, item_next);
            }
        }
        if nested.is_none() {
            self.next_block = list_next;
            self.margin_bottom(self.prose_margin());
        }
    }

    /// A question and answer list (`qanda`): numbered as an ordered list, each item its
    /// questions in italics, then its answer (`convert_list_item`, `traverse_list_item`).
    fn qanda(&mut self, items: &[ListItem]) {
        let indent = self.num("list_indent").unwrap_or(30.0);
        let item_spacing = self.num("list_item_spacing").unwrap_or(6.0);
        let term_spacing = self.num("description_list_term_spacing").unwrap_or(3.0);
        let base = Base {
            normalize: true,
            ..self.base("base", None)
        };
        let question = Style {
            italic: Some(true),
            ..Default::default()
        };
        let nested = self.item_next;
        let list_next = self.next_block;
        let (x, width) = (self.x, self.width);
        for (k, item) in items.iter().enumerate() {
            let item_next = k + 1 < items.len() || nested == Some(true);
            let marker = format!("{}.", k + 1);
            let mut marker_base = base.clone();
            marker_base.normalize = false;
            marker_base.align = Alignment::Start;
            marker_base.color = self.color("list_marker_font_color").unwrap_or(base.color);
            let gap = self.width_of("x", &base);
            let marker_width = self.width_of(&marker, &marker_base);
            let line = self.lay_out(&Rich::plain("A"), &base, f32::MAX);
            self.ensure(line.lines.first().map_or(base.size, |l| l.fit));
            let marker_laid = self.lay_out(&Rich::plain(&marker), &marker_base, f32::MAX);
            let marker_x = x + indent - (marker_width + gap - 0.5 * marker.chars().count() as f32);
            if !marker_laid.lines.is_empty() {
                self.pages.draw_line(&marker_laid, 0, marker_x, self.y);
            }
            (self.x, self.width) = (x + indent, width - indent);
            for term in &item.terms {
                let mut rich = Rich::default();
                let text = self.rich(term, &base);
                append(&mut rich, &text);
                rich.spans.insert(0, (0..rich.text.len(), question.clone()));
                self.text(&rich, &base, 0.0);
                self.space(term_spacing);
            }
            if let Some(principal) = &item.principal {
                let rich = self.rich(principal, &base);
                self.text(&rich, &base, 0.0);
                let after = if compound(item) {
                    self.prose_margin()
                } else if !item.blocks.is_empty() || item_next {
                    item_spacing
                } else {
                    0.0
                };
                self.space(after);
            }
            if !item.blocks.is_empty() {
                self.item_blocks(&item.blocks, 0.0, item_next);
            }
            (self.x, self.width) = (x, width);
        }
        if nested.is_none() {
            self.next_block = list_next;
            self.margin_bottom(self.prose_margin());
        }
    }

    /// A horizontal description list (`convert_dlist`): the terms in a column as wide as the
    /// widest of them (at most half the width), each description beside its terms.
    fn horizontal_dlist(&mut self, items: &[ListItem]) {
        let base = Base {
            normalize: true,
            ..self.base("base", None)
        };
        let mut term_base = base.clone();
        term_base.bold = self
            .str("description_list_term_font_style")
            .is_none_or(|s| s.contains("bold"));
        term_base.align = Alignment::Left;
        let term_spacing = self.num("description_list_term_spacing").unwrap_or(3.0);
        let (pad_left, pad_right) = (10.0, 10.0);
        let mut widest: f32 = 0.0;
        let terms: Vec<Vec<Rich>> = items
            .iter()
            .map(|item| {
                item.terms
                    .iter()
                    .map(|term| {
                        let rich = self.rich(term, &term_base);
                        let laid = self.lay_out(&rich, &term_base, f32::MAX);
                        let width = laid.lines.first().map_or(0.0, Line::width);
                        widest = widest.max(width);
                        rich
                    })
                    .collect()
            })
            .collect();
        let column = (widest + pad_left + pad_right).min(self.width * 0.5 - pad_left - pad_right);
        let term_line = self
            .lay_out(&Rich::plain("A"), &term_base, f32::MAX)
            .height();
        let line = self.lay_out(&Rich::plain("A"), &base, f32::MAX).height();
        let nested = self.item_next;
        let list_next = self.next_block;
        let (x, width) = (self.x, self.width);
        for (k, (item, terms)) in items.iter().zip(&terms).enumerate() {
            let item_next = k + 1 < items.len() || nested == Some(true);
            let has_desc = item.principal.is_some() || !item.blocks.is_empty();
            let n = terms.len() as f32;
            self.ensure(
                ((term_spacing + term_line) * n - term_spacing).max(if has_desc {
                    line
                } else {
                    0.0
                }),
            );
            let start = (self.pages.cursor, self.y);
            (self.x, self.width) = (x + pad_left, column - pad_left);
            for (t, term) in terms.iter().enumerate() {
                if t > 0 {
                    self.space(term_spacing);
                }
                self.text(term, &term_base, 0.0);
            }
            let after_terms = (self.pages.cursor, self.y);
            if has_desc {
                (self.pages.cursor, self.y) = start;
                (self.x, self.width) =
                    (x + column + pad_left, width - column - pad_left - pad_right);
                if let Some(principal) = &item.principal {
                    let rich = self.rich(principal, &base);
                    self.text(&rich, &base, 0.0);
                    if !item.blocks.is_empty() || item_next {
                        self.space(self.prose_margin());
                    }
                }
                if !item.blocks.is_empty() {
                    self.item_blocks(&item.blocks, 0.0, item_next);
                }
                // below the last term, whichever ends lower
                if (self.pages.cursor, self.y) < after_terms {
                    (self.pages.cursor, self.y) = after_terms;
                }
            }
            (self.x, self.width) = (x, width);
        }
        if nested.is_none() {
            self.next_block = list_next;
            self.margin_bottom(self.prose_margin());
        }
    }
}

/// Whether an item is compound (`ListItem#compound?`): it has blocks other than one nested
/// ordered or unordered list.
fn compound(item: &ListItem) -> bool {
    match item.blocks.as_slice() {
        [] => false,
        [list] => {
            !(list.name == "list"
                && matches!(list.variant.as_deref(), Some("ordered" | "unordered")))
        }
        _ => true,
    }
}

/// The style an ordered list's marker gives it: `.` (by the number of dots), `1.`, `a.`, `A.`,
/// `i)`, `I)`.
fn marker_style(marker: &str) -> String {
    const DEPTH: [&str; 5] = [
        "arabic",
        "loweralpha",
        "lowerroman",
        "upperalpha",
        "upperroman",
    ];
    if marker.chars().all(|c| c == '.') {
        return DEPTH[(marker.len().max(1) - 1) % 5].to_owned();
    }
    let first = marker.chars().next().unwrap_or('1');
    if marker.ends_with(')') {
        if first.is_ascii_uppercase() {
            "upperroman"
        } else {
            "lowerroman"
        }
    } else if first.is_ascii_digit() {
        "arabic"
    } else if first.is_ascii_uppercase() {
        "upperalpha"
    } else {
        "loweralpha"
    }
    .to_owned()
}
