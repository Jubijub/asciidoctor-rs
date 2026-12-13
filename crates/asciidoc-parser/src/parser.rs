//! The block parser: turns the preprocessed lines into the concrete syntax tree.
//!
//! The structure follows `Asciidoctor::Parser` (`lib/asciidoctor/parser.rb`): which lines
//! start, continue and end each kind of block. The tree keeps every byte of the source; the
//! [`Sink`] slots the preprocessor's trivia (line terminators, trailing whitespace,
//! directives) back in between the tokens the parser emits.

use std::ops::Range;

use rowan::{Checkpoint, GreenNode};

use crate::attributes::Attributes;
use crate::attrlist::AttrList;
use crate::inline::{self, Inline};
use crate::lines::{self, DelimiterKind, DelimiterLine, DlistLine, ListItemLine, SectionTitleLine};
use crate::preprocessor::{self, Diagnostic, Line, Severity};
use crate::sink::Sink;
use crate::syntax::{SyntaxKind::*, SyntaxNode};

/// The result of parsing: a lossless syntax tree and what went wrong on the way.
#[derive(Debug, Clone)]
pub struct Parse {
    green: GreenNode,
    pub diagnostics: Vec<Diagnostic>,
}

impl Parse {
    /// The root of the syntax tree (`DOCUMENT` or `INLINE_ROOT`).
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }

    pub fn green(&self) -> &GreenNode {
        &self.green
    }
}

/// Parses a whole document.
pub fn parse_document(src: &str, attributes: Attributes) -> Parse {
    let pre = preprocessor::preprocess(src, attributes);
    let trivia = pre.trivia.iter().map(|t| (t.range.clone(), t.kind));
    let mut p = Parser {
        lines: pre.lines.clone(),
        i: 0,
        sink: Sink::new(src, trivia),
        diagnostics: pre.diagnostics.clone(),
        list_traits: Vec::new(),
        limit: pre.lines.len(),
    };
    p.sink.start(DOCUMENT, 0);
    p.header();
    p.blocks(Ctx {
        sections: Some(None),
        in_list: false,
    });
    p.sink.flush_all();
    p.sink.finish();
    Parse {
        green: p.sink.finish_tree(),
        diagnostics: p.diagnostics,
    }
}

/// Parses `src` as inline markup only (no blocks, no preprocessing), as the TCK's
/// `inline` tests do.
pub fn parse_inline(src: &str) -> Parse {
    let mut sink = Sink::new(src, []);
    sink.start(INLINE_ROOT, 0);
    if !src.is_empty() {
        emit_inline_content(&mut sink, &[(0, src)]);
    }
    sink.finish();
    Parse {
        green: sink.finish_tree(),
        diagnostics: Vec::new(),
    }
}

/// Where a run of blocks is: what ends it and what it may contain.
#[derive(Debug, Clone, Copy)]
struct Ctx {
    /// `Some(level)` where sections may start: `Some(None)` in the document body,
    /// `Some(Some(n))` in a section of level `n`. `None` inside other blocks, where a
    /// section title line is just text.
    sections: Option<Option<usize>>,
    /// Inside a list item: list item lines and list continuations end paragraphs.
    in_list: bool,
}

/// What the metadata lines in front of a block say.
#[derive(Debug, Default)]
struct Meta {
    /// Whether there is any block attribute line, anchor or title.
    any: bool,
    style: Option<String>,
}

impl Meta {
    fn style_is(&self, styles: &[&str]) -> bool {
        self.style.as_deref().is_some_and(|s| styles.contains(&s))
    }
}

struct Parser<'s> {
    lines: Vec<Line<'s>>,
    i: usize,
    sink: Sink<'s>,
    diagnostics: Vec<Diagnostic>,
    /// The sibling traits of the markers of the enclosing lists, outermost first.
    list_traits: Vec<String>,
    /// The lines from here on are out of reach: the content of a delimited block ends at its
    /// closing delimiter, whatever is nested in it (Asciidoctor reads those lines first, then
    /// parses them on their own).
    limit: usize,
}

impl<'s> Parser<'s> {
    // ------------------------------------------------------------------ helpers

    fn peek(&self) -> Option<Line<'s>> {
        self.line_at(self.i)
    }

    fn line_at(&self, k: usize) -> Option<Line<'s>> {
        if k < self.limit {
            self.lines.get(k).copied()
        } else {
            None
        }
    }

    /// Emits `range` of `line` as one token.
    fn tok(&mut self, kind: crate::syntax::SyntaxKind, line: Line<'s>, range: Range<usize>) {
        self.sink
            .token(kind, line.offset + range.start, line.offset + range.end);
    }

    fn skip_blank_lines(&mut self) {
        while self.peek().is_some_and(|l| l.text.is_empty()) {
            self.i += 1;
        }
    }

    fn next_nonblank(&self, mut k: usize) -> usize {
        while self.line_at(k).is_some_and(|l| l.text.is_empty()) {
            k += 1;
        }
        k
    }

    /// Where the next list item could be, from line `k`: past the comment lines right after
    /// the previous item, then past blank lines. A comment line after a blank line ends the
    /// list (it is the idiom to separate two adjacent lists).
    fn next_significant(&self, mut k: usize) -> usize {
        while self
            .line_at(k)
            .is_some_and(|l| lines::is_comment_line(l.text))
        {
            k += 1;
        }
        self.next_nonblank(k)
    }

    /// Advances to line `k`, emitting the comment lines on the way.
    fn advance_to(&mut self, k: usize) {
        while self.i < k {
            match self.peek() {
                Some(l) if lines::is_comment_line(l.text) => self.comment_line(l),
                _ => self.i += 1,
            }
        }
    }

    fn warn(&mut self, line: Line<'_>, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            line: line.lineno,
            message: message.into(),
        });
    }

    // ------------------------------------------------------------------- header

    /// The document header: `Parser.parse_document_header` and `parse_header_metadata`.
    fn header(&mut self) {
        // Blank lines and comments may come first; they stay outside the header.
        loop {
            self.skip_blank_lines();
            match self.peek() {
                Some(l) if lines::is_comment_line(l.text) => {
                    self.comment_line(l);
                }
                Some(l)
                    if lines::delimiter(l.text)
                        .is_some_and(|d| d.kind == DelimiterKind::Comment) =>
                {
                    let d = lines::delimiter(l.text).unwrap();
                    self.delimited(None, l, d, &Meta::default());
                }
                _ => break,
            }
        }
        let Some(first) = self.peek() else { return };
        let atx = lines::section_title(first.text).filter(|t| t.level == 0);
        let setext = self.setext_at(self.i) == Some(0);
        if atx.is_some() || setext {
            self.sink.start(HEADER, first.offset);
            self.sink.start(DOCUMENT_TITLE, first.offset);
            match &atx {
                Some(title) => {
                    self.heading_tokens(first, title);
                    self.i += 1;
                }
                None => self.setext_tokens(),
            }
            self.sink.finish();
            self.sink.eol();
            self.header_entries();
            if self.peek().is_some_and(|l| !l.text.is_empty()) {
                let l = self.peek().unwrap();
                self.sink.start(AUTHOR_LINE, l.offset);
                self.tok(TEXT, l, 0..l.text.len());
                self.sink.finish();
                self.sink.eol();
                self.i += 1;
                self.header_entries();
                if self.peek().is_some_and(|l| !l.text.is_empty()) {
                    let l = self.peek().unwrap();
                    self.sink.start(REVISION_LINE, l.offset);
                    self.tok(TEXT, l, 0..l.text.len());
                    self.sink.finish();
                    self.sink.eol();
                    self.i += 1;
                    self.header_entries();
                }
            }
            self.sink.finish();
        } else if lines::attribute_entry(first.text).is_some() {
            // A header without a title: the attribute entries at the top of the document.
            // Asciidoctor skips blank lines between them (`parse_block_metadata_lines`).
            self.sink.start(HEADER, first.offset);
            loop {
                let k = self.next_nonblank(self.i);
                match self.line_at(k) {
                    Some(l) if lines::attribute_entry(l.text).is_some() => {
                        self.i = k;
                        self.attribute_entry(l);
                    }
                    Some(l) if lines::is_comment_line(l.text) => {
                        self.i = k;
                        self.comment_line(l);
                    }
                    _ => break,
                }
            }
            self.sink.finish();
        }
    }

    /// Attribute entries and comments, up to the first other line (`process_attribute_entries`).
    fn header_entries(&mut self) {
        while let Some(l) = self.peek() {
            if lines::attribute_entry(l.text).is_some() {
                self.attribute_entry(l);
            } else if lines::is_comment_line(l.text) {
                self.comment_line(l);
            } else if let Some(d) =
                lines::delimiter(l.text).filter(|d| d.kind == DelimiterKind::Comment)
            {
                self.delimited(None, l, d, &Meta::default());
            } else {
                break;
            }
        }
    }

    fn comment_line(&mut self, l: Line<'s>) {
        self.tok(COMMENT, l, 0..l.text.len());
        self.sink.eol();
        self.i += 1;
    }

    /// An attribute entry, with any value continuation lines.
    fn attribute_entry(&mut self, l: Line<'s>) {
        let e = lines::attribute_entry(l.text).expect("attribute entry");
        self.sink.start(ATTRIBUTE_ENTRY, l.offset);
        self.tok(COLON, l, 0..1);
        if let Some(b) = e.bang.clone().filter(|b| b.start < e.name.start) {
            self.tok(BANG, l, b);
        }
        self.tok(ATTRIBUTE_NAME, l, e.name.clone());
        if let Some(b) = e.bang.clone().filter(|b| b.start > e.name.start) {
            self.tok(BANG, l, b);
        }
        let colon =
            e.name.end + usize::from(e.bang.as_ref().is_some_and(|b| b.start > e.name.start));
        self.tok(COLON, l, colon..colon + 1);
        self.i += 1;
        if let Some(value) = e.value {
            self.tok(WHITESPACE, l, colon + 1..value.start);
            let mut line = l;
            let mut range = value;
            loop {
                let text = &line.text[range.clone()];
                match lines::value_continuation(text) {
                    Some(cont) => {
                        let cont = range.start + cont.start..range.start + cont.end;
                        self.tok(ATTRIBUTE_VALUE, line, range.start..cont.start);
                        self.tok(LINE_CONTINUATION, line, cont);
                        match self.peek() {
                            Some(next) if !next.text.is_empty() => {
                                self.sink.eol();
                                let indent = next.text.len() - next.text.trim_start().len();
                                self.tok(WHITESPACE, next, 0..indent);
                                line = next;
                                range = indent..next.text.len();
                                self.i += 1;
                            }
                            _ => break,
                        }
                    }
                    None => {
                        self.tok(ATTRIBUTE_VALUE, line, range);
                        break;
                    }
                }
            }
        }
        self.sink.finish();
        self.sink.eol();
    }

    /// The setext title level of the line at `k` and the next one, if they form one.
    fn setext_at(&self, k: usize) -> Option<usize> {
        let (l1, l2) = (self.line_at(k)?, self.line_at(k + 1)?);
        lines::setext_title(l1.text, l2.text)
    }

    /// The title and underline of a setext title at the current line.
    fn setext_tokens(&mut self) {
        let (title, underline) = (self.peek().unwrap(), self.line_at(self.i + 1).unwrap());
        emit_inline_content(&mut self.sink, &[(title.offset, title.text)]);
        self.sink.eol();
        self.tok(HEADING_UNDERLINE, underline, 0..underline.text.len());
        self.i += 2;
    }

    /// The marker, title and optional closing marker of a heading line.
    fn heading_tokens(&mut self, l: Line<'s>, t: &SectionTitleLine) {
        self.tok(HEADING_MARKER, l, t.marker.clone());
        self.tok(WHITESPACE, l, t.marker.end..t.title.start);
        emit_inline_content(
            &mut self.sink,
            &[(l.offset + t.title.start, &l.text[t.title.clone()])],
        );
        if let Some(closing) = &t.closing {
            let marker_start = closing.end - t.marker.len();
            self.tok(WHITESPACE, l, closing.start..marker_start);
            self.tok(HEADING_MARKER, l, marker_start..closing.end);
        }
    }

    // ------------------------------------------------------------------- blocks

    /// Blocks up to the end of the context.
    fn blocks(&mut self, ctx: Ctx) {
        while self.block(ctx) {}
    }

    /// Looks past the metadata lines in front of the next block.
    /// Returns the index of the block's first line and what the metadata says.
    fn scan_metadata(&self) -> (usize, Meta) {
        let mut meta = Meta::default();
        let mut k = self.i;
        while let Some(l) = self.line_at(k) {
            let text = l.text;
            if text.is_empty() {
                // blank lines between the metadata and the block are skipped
            } else if lines::block_anchor(text).is_some() {
                meta.any = true;
            } else if let Some(r) = lines::block_attribute_list(text) {
                meta.any = true;
                let shorthand = AttrList::parse(&text[r]).shorthand();
                if shorthand.style.is_some() {
                    meta.style = shorthand.style;
                }
            } else if lines::block_title(text).is_some() {
                meta.any = true;
            } else if lines::is_comment_line(text) {
                // comments and attribute entries may sit between metadata lines
            } else if lines::attribute_entry(text).is_some() {
                k = self.attribute_entry_end(k);
                continue;
            } else if let Some(d) =
                lines::delimiter(text).filter(|d| d.kind == DelimiterKind::Comment)
            {
                let closing = &text[d.delimiter.clone()];
                k += 1;
                while self.line_at(k).is_some_and(|l| l.text != closing) {
                    k += 1;
                }
                if self.line_at(k).is_none() {
                    // unterminated: it runs to the end
                    break;
                }
            } else {
                break;
            }
            k += 1;
        }
        (k, meta)
    }

    /// The index of the line after the attribute entry at `k`, past its continuation lines
    /// (as [`Self::attribute_entry`] reads them).
    fn attribute_entry_end(&self, mut k: usize) -> usize {
        let l = self.line_at(k).expect("an attribute entry line");
        let mut value = lines::attribute_entry(l.text)
            .and_then(|e| e.value)
            .map_or("", |v| &l.text[v]);
        while lines::value_continuation(value).is_some() {
            match self.line_at(k + 1) {
                Some(next) if !next.text.is_empty() => {
                    k += 1;
                    value = next.text.trim_start();
                }
                _ => break,
            }
        }
        k + 1
    }

    /// Emits the metadata lines up to `end`. Returns a checkpoint at the first block attribute
    /// line, anchor or title, where the block node must start so it includes them.
    fn metadata(&mut self, end: usize) -> Option<Checkpoint> {
        let mut checkpoint = None;
        while self.i < end {
            let l = self.peek().unwrap();
            let text = l.text;
            if text.is_empty() {
                self.i += 1;
                continue;
            }
            if lines::is_comment_line(text) {
                self.comment_line(l);
                continue;
            }
            if lines::attribute_entry(text).is_some() {
                self.attribute_entry(l);
                continue;
            }
            if let Some(d) = lines::delimiter(text).filter(|d| d.kind == DelimiterKind::Comment) {
                self.delimited(None, l, d, &Meta::default());
                continue;
            }
            if checkpoint.is_none() {
                checkpoint = Some(self.sink.checkpoint(l.offset));
            }
            if let Some(inner) = lines::block_anchor(text) {
                self.sink.start(BLOCK_ANCHOR, l.offset);
                self.tok(L_BRACKET, l, 0..2);
                self.tok(ATTRLIST, l, inner.clone());
                self.tok(R_BRACKET, l, inner.end..text.len());
            } else if let Some(inner) = lines::block_attribute_list(text) {
                self.sink.start(BLOCK_ATTRIBUTE_LINE, l.offset);
                self.tok(L_BRACKET, l, 0..1);
                self.tok(ATTRLIST, l, inner.clone());
                self.tok(R_BRACKET, l, inner.end..text.len());
            } else {
                let start = lines::block_title(text).expect("block title");
                self.sink.start(BLOCK_TITLE, l.offset);
                self.tok(DOT, l, 0..start);
                emit_inline_content(&mut self.sink, &[(l.offset + start, &text[start..])]);
            }
            self.sink.finish();
            self.sink.eol();
            self.i += 1;
        }
        checkpoint
    }

    fn start_block(
        &mut self,
        checkpoint: Option<Checkpoint>,
        kind: crate::syntax::SyntaxKind,
        l: Line<'s>,
    ) {
        match checkpoint {
            Some(cp) => self.sink.start_at(cp, kind),
            None => self.sink.start(kind, l.offset),
        }
    }

    /// Parses the next block, with its metadata. Returns false at the end of the context.
    fn block(&mut self, ctx: Ctx) -> bool {
        self.skip_blank_lines();
        if self.peek().is_none() {
            return false;
        }
        let (k, meta) = self.scan_metadata();
        let discrete = meta.style_is(&["discrete", "float"]);
        let block_line = self.line_at(k);
        // A section title, atx (`== Title`) or setext (underlined).
        let section = match (ctx.sections, block_line) {
            (Some(parent), Some(b)) if !discrete => match lines::section_title(b.text) {
                Some(t) => Some((parent, t.level, Some(t))),
                None => self.setext_at(k).map(|level| (parent, level, None)),
            }
            .map(|(parent, level, atx)| {
                (
                    parent,
                    crate::lines::effective_section_level(level, meta.style.as_deref()),
                    atx,
                )
            }),
            _ => None,
        };
        // A section title that ends the current section stays for the enclosing one.
        if let Some((Some(parent), level, _)) = &section
            && level <= parent
        {
            return false;
        }
        let checkpoint = self.metadata(k);
        let Some(b) = block_line else {
            // Metadata with no block after it: the end of the context.
            return false;
        };
        let text = b.text;

        if let Some((_, level, atx)) = section {
            self.section(checkpoint, b, level, atx);
        } else if let Some(d) = lines::delimiter(text) {
            self.delimited(checkpoint, b, d, &meta);
        } else if let Some(t) = lines::section_title(text).filter(|_| discrete) {
            self.start_block(checkpoint, DISCRETE_HEADING, b);
            self.heading_tokens(b, &t);
            self.sink.finish();
            self.sink.eol();
            self.i += 1;
        } else if let Some(kind) = lines::break_line(text) {
            self.start_block(
                checkpoint,
                if kind == lines::BreakKind::Page {
                    PAGE_BREAK
                } else {
                    THEMATIC_BREAK
                },
                b,
            );
            self.tok(BREAK_MARKER, b, 0..text.len());
            self.sink.finish();
            self.sink.eol();
            self.i += 1;
        } else if let Some(m) = lines::block_macro(text) {
            self.start_block(checkpoint, BLOCK_MACRO, b);
            self.tok(MACRO_NAME, b, m.name.clone());
            if let Some(target) = m.target {
                self.tok(MACRO_TARGET, b, target);
            }
            self.tok(L_BRACKET, b, m.attrlist.start - 1..m.attrlist.start);
            self.tok(ATTRLIST, b, m.attrlist.clone());
            self.tok(R_BRACKET, b, m.attrlist.end..text.len());
            self.sink.finish();
            self.sink.eol();
            self.i += 1;
        } else if let Some(item) = lines::list_item(text) {
            self.list(checkpoint, b, item);
        } else if let Some(d) = lines::dlist_item(text) {
            self.dlist(checkpoint, b, d);
        } else if lines::is_literal_line(text) && !meta.style_is(&["normal"]) {
            self.literal_paragraph(checkpoint, b, ctx);
        } else {
            self.paragraph(checkpoint, b, ctx, &meta);
        }
        true
    }

    fn section(
        &mut self,
        checkpoint: Option<Checkpoint>,
        l: Line<'s>,
        level: usize,
        atx: Option<SectionTitleLine>,
    ) {
        self.start_block(checkpoint, SECTION, l);
        self.sink.start(SECTION_TITLE, l.offset);
        match &atx {
            Some(t) => {
                self.heading_tokens(l, t);
                self.i += 1;
            }
            None => self.setext_tokens(),
        }
        self.sink.finish();
        self.sink.eol();
        self.blocks(Ctx {
            sections: Some(Some(level)),
            in_list: false,
        });
        self.sink.finish();
    }

    /// A delimited block: `Parser.build_block` with the content model of its kind.
    fn delimited(
        &mut self,
        checkpoint: Option<Checkpoint>,
        open: Line<'s>,
        d: DelimiterLine,
        meta: &Meta,
    ) {
        self.start_block(checkpoint, DELIMITED_BLOCK, open);
        self.tok(DELIMITER, open, 0..open.text.len());
        self.sink.eol();
        self.i += 1;
        // An extended delimiter must be closed by the same line; fenced code by ```.
        let closing: &'s str = if d.kind == DelimiterKind::Fenced {
            &open.text[..3]
        } else {
            open.text
        };
        let verbatim = match d.kind {
            DelimiterKind::Open => meta.style_is(&[
                "comment",
                "listing",
                "literal",
                "pass",
                "source",
                "stem",
                "latexmath",
                "asciimath",
                "verse",
            ]),
            DelimiterKind::Quote => meta.style_is(&["verse"]),
            kind => kind.is_verbatim(),
        };
        if verbatim {
            let mut started = false;
            while let Some(l) = self.peek().filter(|l| l.text != closing) {
                if !started {
                    self.sink.start(VERBATIM_CONTENT, l.offset);
                    started = true;
                }
                self.tok(TEXT, l, 0..l.text.len());
                self.sink.eol();
                self.i += 1;
            }
            if started {
                self.sink.finish();
            }
        } else {
            let end = (self.i..self.limit)
                .find(|&k| self.lines[k].text == closing)
                .unwrap_or(self.limit);
            let outer = std::mem::replace(&mut self.limit, end);
            self.blocks(Ctx {
                sections: None,
                in_list: false,
            });
            self.limit = outer;
        }
        match self.peek() {
            Some(l) if l.text == closing => {
                self.tok(DELIMITER, l, 0..l.text.len());
                self.sink.eol();
                self.i += 1;
            }
            _ => self.warn(open, format!("unterminated block: {}", open.text)),
        }
        self.sink.finish();
    }

    /// Whether `text` ends a paragraph (`StartOfBlockProc`, plus `StartOfListProc` in lists).
    fn ends_paragraph(text: &str, ctx: Ctx) -> bool {
        text.is_empty()
            || lines::delimiter(text).is_some()
            || lines::is_block_attribute_line(text)
            || (ctx.in_list
                && (Self::item_trait(text).is_some() || lines::is_list_continuation(text)))
    }

    /// Reads the lines of a paragraph starting at the current line: up to a blank line or a
    /// line that starts a block. Comment lines in between are dropped from the text.
    /// Returns (content lines, comment lines).
    fn paragraph_lines(&mut self, ctx: Ctx) -> (Vec<Line<'s>>, Vec<Line<'s>>) {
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
    fn comment_trivia(&mut self, comments: &[Line<'s>], before: usize) {
        for c in comments.iter().filter(|c| c.offset < before) {
            let end = self.sink.take_line_end(c.end());
            self.sink.add_trivia(c.offset, end, COMMENT);
        }
    }

    fn paragraph(
        &mut self,
        checkpoint: Option<Checkpoint>,
        first: Line<'s>,
        ctx: Ctx,
        meta: &Meta,
    ) {
        self.start_block(checkpoint, PARAGRAPH, first);
        let (content, comments) = self.paragraph_lines(ctx);
        let last_end = content.last().unwrap().end();
        self.comment_trivia(&comments, last_end);
        let verbatim = meta.style_is(&[
            "listing",
            "source",
            "literal",
            "pass",
            "stem",
            "latexmath",
            "asciimath",
            "comment",
        ]);
        let mut segments: Vec<(usize, &str)> = content.iter().map(|l| (l.offset, l.text)).collect();
        if !verbatim && let Some((label, text_start)) = lines::admonition_label(first.text) {
            self.tok(ADMONITION_LABEL, first, label.clone());
            self.tok(WHITESPACE, first, label.end..text_start);
            segments[0] = (first.offset + text_start, &first.text[text_start..]);
        }
        if verbatim {
            self.sink.start(VERBATIM_CONTENT, first.offset);
            for l in &content {
                self.tok(TEXT, *l, 0..l.text.len());
            }
            self.sink.finish();
        } else {
            emit_inline_content(&mut self.sink, &segments);
        }
        self.sink.eol();
        self.sink.finish();
    }

    /// An indented (literal) paragraph.
    fn literal_paragraph(&mut self, checkpoint: Option<Checkpoint>, first: Line<'s>, ctx: Ctx) {
        self.start_block(checkpoint, LITERAL_PARAGRAPH, first);
        // Unlike a normal paragraph, comment lines are kept: the content is verbatim.
        let mut content = vec![first];
        self.i += 1;
        while let Some(l) = self.peek() {
            if Self::ends_paragraph(l.text, ctx) {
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

    // -------------------------------------------------------------------- lists

    /// The sibling trait of `text` if it is a list item line of any kind
    /// (`AnyListRx` with `Parser.resolve_list_marker`).
    fn item_trait(text: &str) -> Option<String> {
        if let Some(item) = lines::list_item(text) {
            return Some(lines::marker_trait(&text[item.marker]));
        }
        lines::dlist_item(text).map(|d| format!("dlist:{}", &text[d.marker]))
    }

    /// Whether `text` is an item of the current list or of a list it is nested in.
    fn is_sibling_or_ancestor(&self, text: &str) -> bool {
        Self::item_trait(text).is_some_and(|t| self.list_traits.contains(&t))
    }

    /// A list nested in a list item, starting at `l`.
    fn nested_list(&mut self, l: Line<'s>) {
        match lines::list_item(l.text) {
            Some(item) => self.list(None, l, item),
            None => {
                let d = lines::dlist_item(l.text).expect("a list item line");
                self.dlist(None, l, d);
            }
        }
    }

    fn list(&mut self, checkpoint: Option<Checkpoint>, first: Line<'s>, item: ListItemLine) {
        let trait_ = lines::marker_trait(&first.text[item.marker.clone()]);
        self.start_block(checkpoint, LIST, first);
        self.list_traits.push(trait_.clone());
        let mut line = first;
        let mut item = item;
        loop {
            self.sink.start(LIST_ITEM, line.offset);
            self.tok(WHITESPACE, line, 0..item.marker.start);
            self.tok(LIST_MARKER, line, item.marker.clone());
            self.tok(WHITESPACE, line, item.marker.end..item.text);
            self.principal(line, item.text);
            self.attachments(false);
            self.sink.finish();
            // The next item may follow after blank lines and comment lines.
            let k = self.next_significant(self.i);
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
        self.list_traits.pop();
        self.sink.finish();
    }

    /// A description list (`Parser.parse_description_list`). A term with no description is
    /// grouped with the next one into the same item.
    fn dlist(&mut self, checkpoint: Option<Checkpoint>, first: Line<'s>, d: DlistLine) {
        let trait_ = format!("dlist:{}", &first.text[d.marker.clone()]);
        self.start_block(checkpoint, LIST, first);
        self.list_traits.push(trait_.clone());
        let (mut line, mut d) = (first, d);
        let mut item_open = false;
        loop {
            if !item_open {
                self.sink.start(LIST_ITEM, line.offset);
                item_open = true;
            }
            self.sink.start(DLIST_TERM, line.offset);
            self.tok(WHITESPACE, line, 0..d.term.start);
            emit_inline_content(
                &mut self.sink,
                &[(line.offset + d.term.start, &line.text[d.term.clone()])],
            );
            self.tok(LIST_MARKER, line, d.marker.clone());
            self.sink.finish();
            let described = match d.text {
                Some(text) => {
                    self.tok(WHITESPACE, line, d.marker.end..text);
                    self.principal(line, text);
                    self.attachments(false);
                    true
                }
                None => {
                    self.sink.eol();
                    self.i += 1;
                    self.attachments(true)
                }
            };
            if described {
                self.sink.finish();
                item_open = false;
            }
            let k = self.next_significant(self.i);
            match self
                .line_at(k)
                .and_then(|l| lines::dlist_item(l.text).map(|d| (l, d)))
            {
                Some((l, next)) if format!("dlist:{}", &l.text[next.marker.clone()]) == trait_ => {
                    self.advance_to(k);
                    line = l;
                    d = next;
                }
                _ => break,
            }
        }
        if item_open {
            self.sink.finish();
        }
        self.list_traits.pop();
        self.sink.finish();
    }

    /// The principal text of a list item: a paragraph starting at `text_start` on the current
    /// line, which list item lines and list continuations also end.
    fn principal(&mut self, first: Line<'s>, text_start: usize) {
        let ctx = Ctx {
            sections: None,
            in_list: true,
        };
        let (content, comments) = self.paragraph_lines(ctx);
        self.comment_trivia(&comments, content.last().unwrap().end());
        let mut segments: Vec<(usize, &str)> = content.iter().map(|l| (l.offset, l.text)).collect();
        segments[0] = (first.offset + text_start, &first.text[text_start..]);
        emit_inline_content(&mut self.sink, &segments);
        self.sink.eol();
    }

    /// The blocks attached to a list item: list continuations, nested lists, and (after blank
    /// lines) nested lists or literal paragraphs (`Parser.read_lines_for_list_item`).
    ///
    /// `greedy` is for a description list term with no text: then the text that follows is
    /// its description. Returns whether anything was attached.
    fn attachments(&mut self, greedy: bool) -> bool {
        let ctx = Ctx {
            sections: None,
            in_list: true,
        };
        let mut attached = false;
        if greedy {
            // The text that follows (even after blank lines, even indented) is the principal
            // text; a line that starts a block ends the item instead.
            let k = self.next_nonblank(self.i);
            if let Some(next) = self.line_at(k) {
                let text = next.text.trim_start_matches([' ', '\t']);
                let starts_block = lines::delimiter(text).is_some()
                    || lines::is_block_attribute_line(text)
                    || lines::block_title(text).is_some()
                    || lines::is_comment_line(text)
                    || lines::is_list_continuation(text)
                    || lines::break_line(text).is_some()
                    || lines::block_macro(text).is_some()
                    || Self::item_trait(next.text).is_some();
                if !starts_block {
                    self.i = k;
                    let indent = next.text.len() - text.len();
                    self.tok(WHITESPACE, next, 0..indent);
                    self.principal(next, indent);
                    attached = true;
                }
            }
        }
        while let Some(l) = self.peek() {
            if lines::is_list_continuation(l.text) {
                self.tok(LIST_CONTINUATION, l, 0..1);
                self.sink.eol();
                self.i += 1;
                self.block(ctx);
                attached = true;
                continue;
            }
            if Self::item_trait(l.text).is_some() {
                if self.is_sibling_or_ancestor(l.text) {
                    break;
                }
                self.nested_list(l);
                attached = true;
                continue;
            }
            if l.text.is_empty() || lines::is_comment_line(l.text) {
                let k = self.next_significant(self.i);
                let Some(next) = self.line_at(k) else { break };
                if Self::item_trait(next.text).is_some() {
                    if self.is_sibling_or_ancestor(next.text) {
                        break;
                    }
                    self.advance_to(k);
                    self.nested_list(next);
                    attached = true;
                    continue;
                }
                if l.text.is_empty()
                    && self.next_nonblank(self.i) == k
                    && lines::is_literal_line(next.text)
                {
                    // A literal paragraph offset by blank lines runs to the next blank line,
                    // even over list item lines.
                    self.i = k;
                    self.literal_paragraph(
                        None,
                        next,
                        Ctx {
                            sections: None,
                            in_list: false,
                        },
                    );
                    attached = true;
                    continue;
                }
            }
            break;
        }
        attached
    }
}

/// Emits inline content made of line segments `(source offset, text)`, joined by line
/// terminators, as an `INLINES` node.
fn emit_inline_content(sink: &mut Sink<'_>, segments: &[(usize, &str)]) {
    let map = TextMap::new(segments);
    let parsed = inline::parse(&map.text);
    if map.text.is_empty() {
        return;
    }
    sink.start(INLINES, map.to_source(0));
    emit_inlines(
        sink,
        &map,
        &parsed.escapes,
        &parsed.inlines,
        0,
        map.text.len(),
    );
    sink.finish();
}

fn emit_inlines(
    sink: &mut Sink<'_>,
    map: &TextMap,
    escapes: &[usize],
    items: &[Inline],
    start: usize,
    end: usize,
) {
    let mut cur = start;
    for item in items {
        let r = item.range();
        emit_gap(sink, map, escapes, cur, r.start);
        match item {
            Inline::Text(r) => sink.token(TEXT, map.to_source(r.start), map.to_source(r.end)),
            Inline::Span(s) => {
                sink.start(s.kind, map.to_source(r.start));
                if let Some(a) = &s.attrlist {
                    sink.start(INLINE_ATTRLIST, map.to_source(a.start));
                    sink.token(
                        L_BRACKET,
                        map.to_source(a.start),
                        map.to_source(a.start + 1),
                    );
                    sink.token(
                        ATTRLIST,
                        map.to_source(a.start + 1),
                        map.to_source(a.end - 1),
                    );
                    sink.token(R_BRACKET, map.to_source(a.end - 1), map.to_source(a.end));
                    sink.finish();
                }
                sink.token(
                    s.mark,
                    map.to_source(s.open.start),
                    map.to_source(s.open.end),
                );
                emit_inlines(sink, map, escapes, &s.children, s.open.end, s.close.start);
                sink.token(
                    s.mark,
                    map.to_source(s.close.start),
                    map.to_source(s.close.end),
                );
                sink.finish();
            }
        }
        cur = r.end;
    }
    emit_gap(sink, map, escapes, cur, end);
}

/// Emits what lies between inline elements: only escaping backslashes.
fn emit_gap(sink: &mut Sink<'_>, map: &TextMap, escapes: &[usize], start: usize, end: usize) {
    let mut cur = start;
    while cur < end {
        let next = escapes.iter().copied().find(|&e| e >= cur && e < end);
        match next {
            Some(e) => {
                sink.token(TEXT, map.to_source(cur), map.to_source(e));
                sink.token(BACKSLASH, map.to_source(e), map.to_source(e + 1));
                cur = e + 1;
            }
            None => {
                sink.token(TEXT, map.to_source(cur), map.to_source(end));
                cur = end;
            }
        }
    }
}

/// The text of a run of lines joined by `\n`, and the mapping of its offsets to the source.
struct TextMap {
    text: String,
    /// (offset in `text`, offset in the source) of each segment.
    segments: Vec<(usize, usize)>,
}

impl TextMap {
    fn new(segments: &[(usize, &str)]) -> Self {
        let mut text = String::new();
        let mut map = Vec::with_capacity(segments.len());
        for (n, (src_offset, segment)) in segments.iter().enumerate() {
            if n > 0 {
                text.push('\n');
            }
            map.push((text.len(), *src_offset));
            text.push_str(segment);
        }
        Self {
            text,
            segments: map,
        }
    }

    /// The source offset of a text offset. The `\n` joining two segments maps to the end of
    /// the first; the source in between (line terminator, trivia) is not part of the text.
    fn to_source(&self, offset: usize) -> usize {
        let index = self.segments.partition_point(|&(start, _)| start <= offset) - 1;
        let (start, src) = self.segments[index];
        src + (offset - start)
    }
}
