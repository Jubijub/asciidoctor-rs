//! Paragraphs, as `Parser.next_block` reads them: plain, verbatim (`[source]`, `[listing]`,
//! `[literal]`), literal (indented) and quoted ones.

use rowan::Checkpoint;

use super::{Ctx, Layout, Meta, Parser, VERBATIM_STYLES};
use crate::inline;
use crate::lines;
use crate::preprocessor::Line;
use crate::syntax::SyntaxKind::*;

impl<'s> Parser<'s> {
    /// Whether `text` ends a paragraph (`StartOfBlockProc`, plus `StartOfListProc` in lists).
    /// Whether a line after the first ends a paragraph (`read_paragraph_lines`: a blank line,
    /// a list continuation, wherever the paragraph is, and a block's start).
    pub(super) fn ends_paragraph(text: &str, ctx: Ctx) -> bool {
        text.is_empty()
            || lines::is_list_continuation(text)
            || lines::delimiter(text).is_some()
            || lines::is_block_attribute_line(text)
            || (ctx.in_list && Self::item_trait(text).is_some())
    }

    /// Reads the lines of a paragraph starting at the current line: up to a blank line or a
    /// line that starts a block. Comment lines in between are dropped from the text.
    /// Returns (content lines, comment lines).
    pub(super) fn paragraph_lines(&mut self, ctx: Ctx) -> (Vec<Line<'s>>, Vec<Line<'s>>) {
        let mut content = vec![self.peek().unwrap()];
        let mut comments = Vec::new();
        self.i += 1;
        while let Some(l) = self.peek() {
            if Self::ends_paragraph(l.text, ctx) {
                break;
            }
            if lines::is_comment_line(l.text) {
                comments.push((self.i, l));
            } else {
                content.push(l);
            }
            self.i += 1;
        }
        // Comment lines after the last line of text are left to stand on their own.
        let last = content.last().unwrap().offset;
        if let Some(&(index, _)) = comments.iter().find(|(_, c)| c.offset > last) {
            self.i = index;
        }
        let comments = comments
            .into_iter()
            .map(|(_, c)| c)
            .filter(|c| c.offset < last)
            .collect();
        (content, comments)
    }

    /// Marks comment lines read as part of a paragraph as trivia (with their line terminator).
    pub(super) fn comment_trivia(&mut self, comments: &[Line<'s>], before: usize) {
        for c in comments.iter().filter(|c| c.offset < before) {
            let end = self.sink.take_line_end(c.end());
            self.sink.add_trivia(c.offset, end, COMMENT);
        }
    }

    pub(super) fn paragraph(
        &mut self,
        checkpoint: Option<Checkpoint>,
        first: Line<'s>,
        ctx: Ctx,
        meta: &Meta,
    ) {
        if meta.style_is(&VERBATIM_STYLES) {
            return self.verbatim_paragraph(checkpoint, first, meta);
        }
        let (content, comments) = self.paragraph_lines(ctx);
        // The quote shorthands apply to a paragraph with no style (or one it ignores).
        let plain = meta.style.as_deref().is_none_or(|s| {
            s == "normal"
                || !(lines::PARAGRAPH_STYLES.contains(&s) || lines::ADMONITION_STYLES.contains(&s))
        });
        if plain && first.text.starts_with("> ") {
            return self.markdown_quote(checkpoint, first, content, &comments);
        }
        if plain && let Some(n) = Self::air_quote_lines(&content) {
            return self.quoted_paragraph(checkpoint, &content[..n], content[n], &comments);
        }
        self.start_block(checkpoint, PARAGRAPH, first);
        let last_end = content.last().unwrap().end();
        self.comment_trivia(&comments, last_end);
        let verbatim = meta.style_is(&["pass", "comment"]);
        let mut segments: Vec<(usize, &str)> = content.iter().map(|l| (l.offset, l.text)).collect();
        if meta.style_is(&["normal"]) && lines::is_literal_line(first.text) {
            // `[normal]` over an indented paragraph: the common indentation is not part of
            // the text (`adjust_indentation!`).
            let indent = |t: &str| t.len() - t.trim_start_matches([' ', '\t']).len();
            let common = content.iter().map(|l| indent(l.text)).min().unwrap_or(0);
            for (segment, l) in segments.iter_mut().zip(&content) {
                self.sink
                    .add_trivia(l.offset, l.offset + common, WHITESPACE);
                *segment = (l.offset + common, &l.text[common..]);
            }
        }
        if !verbatim && let Some((label, text_start)) = lines::admonition_label(first.text) {
            self.tok(ADMONITION_LABEL, first, label.clone());
            self.tok(WHITESPACE, first, label.end..text_start);
            segments[0] = (first.offset + text_start, &first.text[text_start..]);
        }
        if verbatim {
            let subs = if meta.style_is(&["comment"]) {
                inline::Subs::NONE
            } else {
                Self::block_subs(meta, inline::Subs::NONE)
            };
            self.verbatim_content(&content, subs, meta, Layout::Kept);
        } else {
            self.inline_in(&segments, Self::text_context(meta));
        }
        self.sink.eol();
        self.sink.finish();
    }

    /// The context of the text of a paragraph: the normal substitutions unless it has `subs`,
    /// and its `hardbreaks` option.
    fn text_context(meta: &Meta) -> inline::Context {
        inline::Context {
            hardbreaks: meta.options.iter().any(|o| o == "hardbreaks"),
            subs: Self::block_subs(meta, inline::Subs::NORMAL),
            ..Default::default()
        }
    }

    /// A paragraph with a verbatim style (`[source]`, `[listing]`, `[literal]`, `[verse]`):
    /// its lines run to a blank line or a list continuation, comment lines included
    /// (`Parser.build_block` with the verbatim content model).
    fn verbatim_paragraph(&mut self, checkpoint: Option<Checkpoint>, first: Line<'s>, meta: &Meta) {
        self.start_block(checkpoint, PARAGRAPH, first);
        let mut content = vec![first];
        self.i += 1;
        while let Some(l) = self.peek() {
            if l.text.is_empty() || lines::is_list_continuation(l.text) {
                break;
            }
            content.push(l);
            self.i += 1;
        }
        if meta.style_is(&["verse"]) {
            // verse keeps its lines, but its text has the normal substitutions
            let segments: Vec<(usize, &str)> = content.iter().map(|l| (l.offset, l.text)).collect();
            self.inline_in(&segments, Self::text_context(meta));
        } else {
            let subs = Self::block_subs(meta, inline::Subs::VERBATIM);
            let layout = match meta.style.as_deref() {
                Some(style @ ("listing" | "source")) => {
                    self.source_attributes(first.offset, style, meta, None)
                }
                _ => Layout::Verbatim,
            };
            self.verbatim_content(&content, subs, meta, layout);
        }
        self.sink.eol();
        self.sink.finish();
    }

    /// A Markdown blockquote (`> text`): its lines without the `> ` are parsed as blocks, the
    /// last one possibly being an attribution (`-- Author, Source`). As `Parser.next_block`.
    fn markdown_quote(
        &mut self,
        checkpoint: Option<Checkpoint>,
        first: Line<'s>,
        content: Vec<Line<'s>>,
        comments: &[Line<'s>],
    ) {
        self.start_block(checkpoint, MARKDOWN_QUOTE, first);
        let last_end = content.last().unwrap().end();
        self.comment_trivia(comments, last_end);
        let mut inner = Vec::with_capacity(content.len());
        for l in content {
            let marker = if l.text == ">" {
                1
            } else if l.text.starts_with("> ") {
                2
            } else {
                0
            };
            if marker > 0 {
                self.sink
                    .add_trivia(l.offset, l.offset + marker, QUOTE_MARKER);
            }
            inner.push(Line {
                text: &l.text[marker..],
                offset: l.offset + marker,
                lineno: l.lineno,
            });
        }
        let credit = if inner.last().unwrap().text.starts_with("-- ") {
            let credit = inner.pop();
            while inner.last().is_some_and(|l| l.text.is_empty()) {
                inner.pop();
            }
            credit
        } else {
            None
        };
        // The content is parsed on its own, as Asciidoctor does with a new reader.
        let lines = std::mem::replace(&mut self.lines, inner);
        let blanked = std::mem::take(&mut self.blanked);
        let (i, limit) = (self.i, self.limit);
        self.i = 0;
        self.limit = self.lines.len();
        self.blocks(Ctx {
            sections: None,
            in_list: false,
        });
        self.lines = lines;
        self.blanked = blanked;
        (self.i, self.limit) = (i, limit);
        if let Some(c) = credit {
            self.attribution(c);
        }
        self.sink.finish();
    }

    /// If the lines of a paragraph are an air quote (`"text"` then `-- Author, Source`), the
    /// number of lines before the attribution.
    fn air_quote_lines(content: &[Line<'s>]) -> Option<usize> {
        let n = content.len().checked_sub(1).filter(|&n| n > 0)?;
        let last = content[n - 1].text;
        let ok = content[0].text.starts_with('"')
            && content[n].text.starts_with("-- ")
            && last.ends_with('"')
            && (n > 1 || last.len() >= 2);
        ok.then_some(n)
    }

    /// An air-quoted paragraph: the text between the quotes, then the attribution line.
    fn quoted_paragraph(
        &mut self,
        checkpoint: Option<Checkpoint>,
        content: &[Line<'s>],
        credit: Line<'s>,
        comments: &[Line<'s>],
    ) {
        let first = content[0];
        let last = content[content.len() - 1];
        self.start_block(checkpoint, QUOTED_PARAGRAPH, first);
        self.comment_trivia(comments, credit.offset);
        self.sink
            .add_trivia(first.offset, first.offset + 1, QUOTE_MARKER);
        self.sink
            .add_trivia(last.end() - 1, last.end(), QUOTE_MARKER);
        let n = content.len();
        let segments: Vec<(usize, &str)> = content
            .iter()
            .enumerate()
            .map(|(k, l)| {
                let start = usize::from(k == 0);
                let end = l.text.len() - usize::from(k == n - 1);
                (l.offset + start, &l.text[start..end])
            })
            .collect();
        self.inline(&segments);
        self.sink.eol();
        self.attribution(credit);
        self.sink.finish();
    }

    /// The attribution line of a quote shorthand (`-- Author, Source`).
    fn attribution(&mut self, l: Line<'s>) {
        self.sink.start(ATTRIBUTION, l.offset);
        self.tok(ATTRIBUTION_MARKER, l, 0..3);
        self.inline(&[(l.offset + 3, &l.text[3..])]);
        self.sink.finish();
        self.sink.eol();
    }

    /// An indented (literal) paragraph. `after_blank_in_list` is for one a list item takes after
    /// blank lines: it runs to the next blank line or list continuation, even over list item
    /// lines (`Parser.read_lines_for_list_item`).
    pub(super) fn literal_paragraph(
        &mut self,
        checkpoint: Option<Checkpoint>,
        first: Line<'s>,
        ctx: Ctx,
        after_blank_in_list: bool,
    ) {
        self.start_block(checkpoint, LITERAL_PARAGRAPH, first);
        // Unlike a normal paragraph, comment lines are kept: the content is verbatim.
        let mut content = vec![first];
        self.i += 1;
        while let Some(l) = self.peek() {
            let ends = if after_blank_in_list {
                l.text.is_empty() || lines::is_list_continuation(l.text)
            } else {
                Self::ends_paragraph(l.text, ctx)
            };
            if ends {
                break;
            }
            content.push(l);
            self.i += 1;
        }
        self.sink.start(VERBATIM_CONTENT, first.offset);
        for l in &content {
            self.tok(TEXT, *l, 0..l.text.len());
        }
        self.sink.finish();
        self.sink.eol();
        self.sink.finish();
    }
}
