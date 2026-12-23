//! Lists (`Parser.parse_list`, `parse_description_list`, `parse_list_item`) and the lines
//! of their items (`read_lines_for_list_item`).

use std::collections::HashSet;

use rowan::Checkpoint;

use super::{Ctx, Parser};
use crate::inline;
use crate::lines::{self, DlistLine, ListItemLine, ListKind};
use crate::preprocessor::Line;
use crate::syntax::SyntaxKind::*;

impl<'s> Parser<'s> {
    /// The sibling trait of `text` if it is a list item line of any kind
    /// (`AnyListRx` with `Parser.resolve_list_marker`).
    pub(super) fn item_trait(text: &str) -> Option<String> {
        if let Some(item) = lines::list_item(text) {
            return Some(lines::marker_trait(&text[item.marker]));
        }
        lines::dlist_item(text).map(|d| format!("dlist:{}", &text[d.marker]))
    }

    /// Whether `text` is a sibling of the items of a list whose trait is `sibling`
    /// (`is_sibling_list_item?`).
    fn is_sibling(text: &str, sibling: &str) -> bool {
        Self::item_trait(text).is_some_and(|t| t == sibling)
    }

    /// `NESTABLE_LIST_CONTEXTS` (or only `:dlist` within a nested list): whether `text` starts
    /// a list an item can hold, and whether it is a description list term with no text.
    fn nestable(text: &str, only_dlist: bool) -> Option<bool> {
        if !only_dlist
            && lines::list_item(text)
                .is_some_and(|i| matches!(i.kind, ListKind::Unordered | ListKind::Ordered))
        {
            return Some(false);
        }
        lines::dlist_item(text).map(|d| d.text.is_none())
    }

    /// The lines of a literal paragraph a list item takes (`read_lines_until
    /// break_on_blank_lines, break_on_list_continuation`, for a description list not over a
    /// sibling): where they end.
    fn literal_lines_end(&self, mut k: usize, dlist: bool, sibling: &str) -> usize {
        let first = k;
        while let Some(l) = self.line_at(k) {
            if l.text.is_empty()
                || (k > first && lines::is_list_continuation(l.text))
                || (dlist && Self::is_sibling(l.text, sibling))
            {
                break;
            }
            k += 1;
        }
        k
    }

    /// `Parser.read_lines_for_list_item`: the lines of the list item whose content starts at
    /// line `from`. `sibling` is the trait of the list's items; `has_text`, whether the item
    /// has text (always, but for a description list term without any).
    fn item_lines(&self, from: usize, dlist: bool, sibling: &str, mut has_text: bool) -> ItemLines {
        #[derive(Clone, Copy, PartialEq)]
        enum Continuation {
            Inactive,
            Active,
            Frozen,
        }
        // What the buffer holds: a line, a list continuation (`ListContinuationString`), or a
        // list continuation replaced by an empty line (`ListContinuationPlaceholder`), which is
        // also a list continuation.
        #[derive(Clone, Copy, PartialEq)]
        enum Kind {
            Line,
            Marker,
            Placeholder,
        }
        let mut buffer: Vec<(usize, Kind)> = Vec::new();
        let mut blanked = Vec::new();
        let mut continuation = Continuation::Inactive;
        let mut within_nested_list = false;
        let mut detached = None;
        let mut k = from;
        let empty = |this: &Self, entry: &(usize, Kind)| match entry.1 {
            Kind::Placeholder => true,
            Kind::Marker => false,
            Kind::Line => this.line_at(entry.0).is_some_and(|l| l.text.is_empty()),
        };
        while let Some(l) = self.line_at(k) {
            let text = l.text;
            if Self::is_sibling(text, sibling) {
                break;
            }
            // a list continuation an outer item's reader made a placeholder is one still
            // (Ruby's placeholder is a `ListContinuationMarker`)
            let placeholder = self.blanked.contains(&k);
            let marker = placeholder || lines::is_list_continuation(text);
            let kind = if placeholder {
                Kind::Placeholder
            } else if marker {
                Kind::Marker
            } else {
                Kind::Line
            };
            if let Some(last) = buffer.last_mut()
                && last.1 != Kind::Line
            {
                if continuation == Continuation::Inactive {
                    continuation = Continuation::Active;
                    has_text = true;
                    if !within_nested_list {
                        last.1 = Kind::Placeholder;
                    }
                }
                // adjacent list continuations (a syntax error): the second stays, the others go
                if marker {
                    if continuation != Continuation::Frozen {
                        continuation = Continuation::Frozen;
                        buffer.push((k, kind));
                    } else {
                        blanked.push(k);
                    }
                    k += 1;
                    continue;
                }
            }
            let prev_empty = buffer.last().is_some_and(|e| empty(self, e));
            if let Some(d) = lines::delimiter(text) {
                // a delimited block breaks the item unless a list continuation attaches it
                if continuation != Continuation::Active {
                    break;
                }
                let closing = match d.kind {
                    lines::DelimiterKind::Fenced => "```",
                    _ => text,
                };
                buffer.push((k, Kind::Line));
                k += 1;
                while let Some(l) = self.line_at(k) {
                    buffer.push((k, Kind::Line));
                    k += 1;
                    if l.text == closing {
                        break;
                    }
                }
                continuation = Continuation::Inactive;
                continue;
            } else if dlist
                && continuation != Continuation::Active
                && lines::is_block_attribute_line(text)
            {
                // block attribute lines break a description list unless a list follows
                let mut j = k + 1;
                let interrupt = loop {
                    match self.line_at(j) {
                        Some(n) if lines::delimiter(n.text).is_some() => break true,
                        Some(n) if n.text.is_empty() || lines::is_block_attribute_line(n.text) => {
                            j += 1;
                        }
                        Some(n)
                            if Self::item_trait(n.text).is_some()
                                && !Self::is_sibling(n.text, sibling) =>
                        {
                            break false;
                        }
                        Some(_) => break true,
                        None => break false,
                    }
                };
                if interrupt {
                    break;
                }
                buffer.extend((k..j).map(|j| (j, Kind::Line)));
                k = j;
                continue;
            } else if continuation == Continuation::Active && !text.is_empty() {
                if lines::is_literal_line(text) {
                    let end = self.literal_lines_end(k, dlist, sibling);
                    buffer.extend((k..end).map(|j| (j, Kind::Line)));
                    k = end;
                    continuation = Continuation::Inactive;
                    continue;
                }
                buffer.push((k, kind));
                // block metadata plays out until the block comes
                if !(lines::block_title(text).is_some()
                    || lines::is_block_attribute_line(text)
                    || lines::attribute_entry(text).is_some())
                {
                    if let Some(no_text) = Self::nestable(text, within_nested_list) {
                        within_nested_list = true;
                        if no_text {
                            has_text = false;
                        }
                    }
                    continuation = Continuation::Inactive;
                }
            } else if prev_empty {
                // after a blank line: on to the next line of content
                if text.is_empty() {
                    let next = self.next_nonblank(k);
                    let Some(n) = self.line_at(next) else {
                        k = next;
                        break;
                    };
                    k = next;
                    if Self::is_sibling(n.text, sibling) {
                        break;
                    }
                }
                let text = self.line_at(k).map_or("", |l| l.text);
                if lines::is_list_continuation(text) {
                    detached = Some(buffer.len());
                    buffer.push((k, Kind::Marker));
                } else if has_text {
                    if Self::is_sibling(text, sibling) {
                        break;
                    }
                    if let Some(no_text) = Self::nestable(text, false) {
                        buffer.push((k, Kind::Line));
                        within_nested_list = true;
                        if no_text {
                            has_text = false;
                        }
                    } else if lines::is_literal_line(text) {
                        // a literal paragraph offset by blank lines
                        let end = self.literal_lines_end(k, dlist, sibling);
                        buffer.extend((k..end).map(|j| (j, Kind::Line)));
                        k = end;
                        continue;
                    } else {
                        break;
                    }
                } else {
                    // a description list term without text takes what follows as its text
                    if !within_nested_list {
                        buffer.pop();
                    }
                    buffer.push((k, Kind::Line));
                    has_text = true;
                }
            } else if marker {
                has_text = true;
                buffer.push((k, kind));
            } else {
                if !text.is_empty() {
                    has_text = true;
                    if let Some(no_text) = Self::nestable(text, within_nested_list) {
                        within_nested_list = true;
                        if no_text {
                            has_text = false;
                        }
                    }
                }
                buffer.push((k, Kind::Line));
            }
            k += 1;
        }
        if let Some(d) = detached {
            buffer[d].1 = Kind::Placeholder;
        }
        // a trailing list continuation goes, and the blank lines before it
        while let Some(last) = buffer.last().copied() {
            if last.1 != Kind::Line {
                buffer.pop();
                blanked.push(last.0);
                break;
            } else if empty(self, &last) {
                buffer.pop();
            } else {
                break;
            }
        }
        blanked.extend(
            buffer
                .iter()
                .filter(|e| e.1 == Kind::Placeholder)
                .map(|e| e.0),
        );
        // the lines skipped over: blank lines, and list continuations that go
        let kept: HashSet<usize> = buffer.iter().map(|e| e.0).collect();
        for j in from..k {
            if !kept.contains(&j)
                && self
                    .line_at(j)
                    .is_some_and(|l| lines::is_list_continuation(l.text))
            {
                blanked.push(j);
            }
        }
        blanked.sort_unstable();
        blanked.dedup();
        // `parse_list_item`: the content is adjacent if its first line (past comment lines)
        // has text
        let adjacent = buffer
            .iter()
            .find(|e| {
                e.1 != Kind::Line
                    || !self
                        .line_at(e.0)
                        .is_some_and(|l| lines::is_comment_line(l.text))
            })
            .is_some_and(|e| !empty(self, e));
        let has_content = buffer.iter().any(|e| {
            e.1 == Kind::Line
                && self
                    .line_at(e.0)
                    .is_some_and(|l| !l.text.is_empty() && !lines::is_comment_line(l.text))
        });
        ItemLines {
            has_content,
            start: buffer.first().map_or(from, |e| e.0),
            end: buffer.last().map_or(from, |e| e.0 + 1),
            consumed: k,
            blanked,
            adjacent,
        }
    }

    /// Makes the list continuations an item's reader drops or reads as blank lines blank, their
    /// text trivia.
    fn blank_continuations(&mut self, blanked: &[usize]) {
        for &j in blanked {
            let l = self.lines[j];
            if self.blanked.insert(j) {
                self.sink.add_trivia(l.offset, l.end(), LIST_CONTINUATION);
            }
        }
    }

    /// The body of a list item, its lines read by [`Self::item_lines`]: its text (from
    /// `text_start` on the item line, folding the adjacent lines in) and its blocks
    /// (`Parser.parse_list_item`). Without `text_start` (a description list term without
    /// text), adjacent lines are its text.
    fn item_body(
        &mut self,
        item_line: usize,
        text_start: Option<usize>,
        fold: bool,
        lines: &ItemLines,
    ) {
        self.blank_continuations(&lines.blanked);
        let ctx = Ctx {
            sections: None,
            in_list: true,
        };
        let limit = lines.end.min(self.limit).max(item_line + 1);
        let outer = std::mem::replace(&mut self.limit, limit);
        let first = self.lines[item_line];
        match text_start {
            Some(start) => {
                self.i = item_line;
                self.principal(first, start, fold, false);
            }
            None => {
                self.sink.eol();
                self.i = item_line + 1;
                if lines.adjacent {
                    self.text_only_principal();
                }
            }
        }
        if self.i < lines.start {
            self.i = lines.start.min(self.limit);
        }
        self.blocks(ctx);
        self.limit = outer;
        self.i = self.i.max(lines.consumed);
    }

    /// The first block of a description list term without text, read for text only
    /// (`next_block text_only: true`): past comment and block attribute lines (dropped), the
    /// paragraph that follows, whatever its lines look like, is its text.
    fn text_only_principal(&mut self) {
        let mut k = self.i;
        while self.line_at(k).is_some_and(|l| {
            l.text.is_empty()
                || lines::is_block_attribute_line(l.text)
                || lines::is_comment_line(l.text)
        }) {
            k += 1;
        }
        let Some(next) = self.line_at(k) else { return };
        // a delimited block, a list, or a styled block is no text; breaks and block macros
        // aren't looked for (`next_block` with `text_only`)
        let indented = lines::is_literal_line(next.text);
        let styled = (self.i..k).any(|j| {
            let t = self.lines[j].text;
            lines::is_block_attribute_line(t) && !t.starts_with("[[") && {
                let style = t[1..t.len() - 1].split(',').next().unwrap_or("").trim();
                !style.is_empty() && style != "normal" && !style.starts_with(['#', '.', '%'])
            }
        });
        if styled
            || lines::delimiter(next.text).is_some()
            || lines::dlist_item(next.text).is_some()
            || lines::list_item(next.text)
                .is_some_and(|i| !(indented && i.kind == ListKind::Callout))
        {
            return;
        }
        self.drop_metadata_lines(k);
        let indent = next.text.len() - next.text.trim_start_matches([' ', '\t']).len();
        self.tok(WHITESPACE, next, 0..indent);
        self.principal(next, indent, false, true);
    }

    /// Moves on to line `k`, the comment and block attribute lines before it being trivia:
    /// metadata that is dropped (blank lines are left to the next token).
    fn drop_metadata_lines(&mut self, k: usize) {
        for j in self.i..k {
            let l = self.lines[j];
            if l.text.is_empty() {
                continue;
            }
            let end = self.sink.take_line_end(l.end());
            let kind = if lines::is_comment_line(l.text) {
                COMMENT
            } else {
                DROPPED_METADATA
            };
            self.sink.add_trivia(l.offset, end, kind);
        }
        self.i = k;
    }

    pub(super) fn list(
        &mut self,
        checkpoint: Option<Checkpoint>,
        first: Line<'s>,
        item: ListItemLine,
    ) {
        let trait_ = lines::marker_trait(&first.text[item.marker.clone()]);
        self.start_block(checkpoint, LIST, first);
        let mut line = first;
        let mut item = item;
        loop {
            let at = self.i;
            self.sink.start(LIST_ITEM, line.offset);
            self.tok(WHITESPACE, line, 0..item.marker.start);
            self.tok(LIST_MARKER, line, item.marker.clone());
            self.tok(WHITESPACE, line, item.marker.end..item.text);
            // `Parser.parse_list_item`: an unordered list item whose text starts with a
            // checkbox is a checklist item
            let rest = &line.text[item.text..];
            let checkbox = matches!(line.text.as_bytes()[item.marker.start], b'*' | b'-')
                && !self.bibliography_items
                && ["[ ] ", "[x] ", "[*] "].iter().any(|c| rest.starts_with(c));
            let text_start = if checkbox {
                self.tok(CHECKBOX, line, item.text..item.text + 3);
                self.tok(WHITESPACE, line, item.text + 3..item.text + 4);
                item.text + 4
            } else {
                item.text
            };
            let lines = self.item_lines(at + 1, false, &trait_, true);
            self.item_body(at, Some(text_start), true, &lines);
            self.sink.finish();
            // `Parser.parse_list`: the next item, past blank lines
            let k = self.next_nonblank(self.i);
            match self
                .line_at(k)
                .and_then(|l| lines::list_item(l.text).map(|it| (l, it)))
            {
                Some((l, it)) if lines::marker_trait(&l.text[it.marker.clone()]) == trait_ => {
                    self.advance_to(k);
                    line = l;
                    item = it;
                }
                _ => break,
            }
        }
        self.sink.finish();
    }

    /// A description list (`Parser.parse_description_list`). A term with no description is
    /// grouped with the next one into the same item.
    pub(super) fn dlist(&mut self, checkpoint: Option<Checkpoint>, first: Line<'s>, d: DlistLine) {
        let trait_ = format!("dlist:{}", &first.text[d.marker.clone()]);
        self.start_block(checkpoint, LIST, first);
        let (mut line, mut d) = (first, d);
        let mut item_open = false;
        loop {
            let at = self.i;
            if !item_open {
                self.sink.start(LIST_ITEM, line.offset);
                item_open = true;
            }
            self.sink.start(DLIST_TERM, line.offset);
            self.tok(WHITESPACE, line, 0..d.term.start);
            self.inline(&[(line.offset + d.term.start, &line.text[d.term.clone()])]);
            self.tok(LIST_MARKER, line, d.marker.clone());
            self.sink.finish();
            let lines = self.item_lines(at + 1, true, &trait_, d.text.is_some());
            if let Some(text) = d.text {
                self.tok(WHITESPACE, line, d.marker.end..text);
            }
            self.item_body(at, d.text, false, &lines);
            // a term with neither text nor blocks is grouped with the next one
            let described = d.text.is_some() || lines.has_content;
            if described {
                self.sink.finish();
                item_open = false;
            }
            match self
                .line_at(self.i)
                .and_then(|l| lines::dlist_item(l.text).map(|d| (l, d)))
            {
                Some((l, next)) if format!("dlist:{}", &l.text[next.marker.clone()]) == trait_ => {
                    line = l;
                    d = next;
                }
                _ => break,
            }
        }
        if item_open {
            self.sink.finish();
        }
        self.sink.finish();
    }

    /// The principal text of a list item: a paragraph starting at `text_start` on the current
    /// line, which list item lines and list continuations also end. With `fold` (the items of
    /// lists other than description lists), text after block attribute lines right below the
    /// item line is part of it. `own_line`: the text starts on a line of its own, below the
    /// term of a description list item, rather than on the item line.
    fn principal(&mut self, first: Line<'s>, text_start: usize, fold: bool, own_line: bool) {
        let ctx = Ctx {
            sections: None,
            in_list: true,
        };
        let (mut content, mut comments) = self.paragraph_lines(ctx);
        if fold && content.len() == 1 {
            // `Parser.parse_list_item`: the item's next lines are parsed as text only, so
            // block attribute lines and anchors (and comments) are read as metadata; if a
            // paragraph follows, it is folded into the principal text, and the metadata is lost.
            let mut k = self.i;
            while self.line_at(k).is_some_and(|l| {
                lines::is_block_attribute_line(l.text) || lines::is_comment_line(l.text)
            }) {
                k += 1;
            }
            let folds = k > self.i
                && self.line_at(k).is_some_and(|l| {
                    !Self::ends_paragraph(l.text, ctx) && lines::delimiter(l.text).is_none()
                });
            if folds {
                self.drop_metadata_lines(k);
                let (more, more_comments) = self.paragraph_lines(ctx);
                content.extend(more);
                comments.extend(more_comments);
            }
        }
        self.comment_trivia(&comments, content.last().unwrap().end());
        let mut segments: Vec<(usize, &str)> = content.iter().map(|l| (l.offset, l.text)).collect();
        segments[0] = (first.offset + text_start, &first.text[text_start..]);
        // `Parser.parse_list_item`: the lines after the item line are read as a block of their
        // own (`next_block`), folded into the text; if its first line is indented, their
        // common indentation goes (`adjust_indentation!`)
        let own = usize::from(!own_line);
        if content
            .get(own)
            .is_some_and(|l| l.text.starts_with([' ', '\t']))
        {
            let indent = |t: &str| t.len() - t.trim_start().len();
            let common = content[own..]
                .iter()
                .map(|l| indent(l.text))
                .min()
                .unwrap_or(0);
            for (segment, l) in segments.iter_mut().zip(&content).skip(1) {
                self.sink
                    .add_trivia(l.offset, l.offset + common, WHITESPACE);
                *segment = (l.offset + common, &l.text[common..]);
            }
        }
        self.inline_in(
            &segments,
            inline::Context {
                bibliography: self.bibliography_items,
                ..Default::default()
            },
        );
        self.sink.eol();
    }
}

/// What `read_lines_for_list_item` gives for a list item (see [`Parser::item_lines`]).
struct ItemLines {
    /// The first and past the last line of its content.
    start: usize,
    end: usize,
    /// Past the lines it read: a trailing list continuation and blank lines are read, but no
    /// content.
    consumed: usize,
    /// The list continuations read as blank lines (placeholders) or dropped.
    blanked: Vec<usize>,
    /// Whether its first line (past comment lines) has text, which is then the item's text.
    adjacent: bool,
    /// Whether it has lines of content (not only blank or comment lines).
    has_content: bool,
}
