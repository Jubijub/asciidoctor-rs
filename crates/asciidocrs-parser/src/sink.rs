//! Builds the green tree from source ranges, putting the preprocessor trivia back in place.
//!
//! The parser decides the structure and says which source range each token covers; the sink
//! emits every trivia piece that lies before or inside that range, in source order, so the
//! text of the tree is the source.

use std::collections::BTreeMap;

use rowan::{Checkpoint, GreenNode, GreenNodeBuilder};

use crate::syntax::SyntaxKind::{self, *};

pub(crate) struct Sink<'s> {
    src: &'s str,
    builder: GreenNodeBuilder<'static>,
    /// Trivia by start offset: (end, kind).
    trivia: BTreeMap<usize, (usize, SyntaxKind)>,
    /// Everything before this offset has been emitted.
    pos: usize,
}

impl<'s> Sink<'s> {
    pub fn new(
        src: &'s str,
        trivia: impl IntoIterator<Item = (std::ops::Range<usize>, SyntaxKind)>,
    ) -> Self {
        let trivia = trivia
            .into_iter()
            .filter(|(r, _)| !r.is_empty())
            .map(|(r, k)| (r.start, (r.end, k)))
            .collect();
        Self {
            src,
            builder: GreenNodeBuilder::new(),
            trivia,
            pos: 0,
        }
    }

    /// Adds a trivia piece the parser found (e.g. a comment line inside a paragraph).
    /// It must not overlap anything emitted yet.
    pub fn add_trivia(&mut self, start: usize, end: usize, kind: SyntaxKind) {
        debug_assert!(start >= self.pos);
        if start < end {
            self.trivia.insert(start, (end, kind));
        }
    }

    /// Takes the trailing whitespace and line terminator after `end` out of the trivia, and
    /// returns where they end, so the caller can cover the whole line with one token.
    pub fn take_line_end(&mut self, mut end: usize) -> usize {
        while let Some(&(e, kind)) = self.trivia.get(&end) {
            if !matches!(kind, WHITESPACE | NEWLINE) {
                break;
            }
            self.trivia.remove(&end);
            end = e;
            if kind == NEWLINE {
                break;
            }
        }
        end
    }

    /// Emits the trivia that ends at or before `pos`.
    pub fn flush(&mut self, pos: usize) {
        while let Some((&start, &(end, kind))) = self.trivia.first_key_value() {
            if start >= pos {
                break;
            }
            self.trivia.pop_first();
            self.raw_token(kind, start, end);
        }
    }

    /// Emits the trivia that follows directly, up to and including the end of the current line
    /// (trailing whitespace and the line terminator), so a line's terminator stays with its line.
    pub fn eol(&mut self) {
        while let Some((&start, &(end, kind))) = self.trivia.first_key_value() {
            if start != self.pos || !matches!(kind, WHITESPACE | NEWLINE) {
                break;
            }
            self.trivia.pop_first();
            self.raw_token(kind, start, end);
            if kind == NEWLINE {
                break;
            }
        }
    }

    /// Emits all the remaining trivia.
    pub fn flush_all(&mut self) {
        self.flush(usize::MAX);
    }

    pub fn start(&mut self, kind: SyntaxKind, pos: usize) {
        self.flush(pos);
        self.builder.start_node(kind.into());
    }

    pub fn checkpoint(&mut self, pos: usize) -> Checkpoint {
        self.flush(pos);
        self.builder.checkpoint()
    }

    pub fn start_at(&mut self, checkpoint: Checkpoint, kind: SyntaxKind) {
        self.builder.start_node_at(checkpoint, kind.into());
    }

    pub fn finish(&mut self) {
        self.builder.finish_node();
    }

    /// Emits a token of `kind` covering `start..end`, split around any trivia inside it.
    pub fn token(&mut self, kind: SyntaxKind, start: usize, end: usize) {
        self.flush(start);
        let mut cur = start;
        while cur < end {
            let next = self
                .trivia
                .range(cur..end)
                .next()
                .map(|(&s, &(e, k))| (s, e, k));
            match next {
                Some((s, e, k)) => {
                    self.content(kind, cur, s);
                    self.trivia.remove(&s);
                    self.raw_token(k, s, e);
                    cur = e;
                }
                None => {
                    self.content(kind, cur, end);
                    cur = end;
                }
            }
        }
    }

    /// Emits content, giving any line terminator in it (only in inline-only parsing,
    /// where there are no preprocessor lines) a token of its own.
    fn content(&mut self, kind: SyntaxKind, start: usize, end: usize) {
        let mut cur = start;
        while cur < end {
            match self.src[cur..end].find('\n') {
                Some(nl) => {
                    let nl = cur + nl;
                    let term_start = if nl > cur && self.src.as_bytes()[nl - 1] == b'\r' {
                        nl - 1
                    } else {
                        nl
                    };
                    self.raw_token(kind, cur, term_start);
                    self.raw_token(NEWLINE, term_start, nl + 1);
                    cur = nl + 1;
                }
                None => {
                    self.raw_token(kind, cur, end);
                    cur = end;
                }
            }
        }
    }

    fn raw_token(&mut self, kind: SyntaxKind, start: usize, end: usize) {
        if start < end {
            debug_assert_eq!(
                start, self.pos,
                "token {kind:?} at {start}..{end}, but emitted up to {}",
                self.pos
            );
            self.builder.token(kind.into(), &self.src[start..end]);
            self.pos = end;
        }
    }

    pub fn finish_tree(mut self) -> GreenNode {
        self.flush_all();
        self.builder.finish()
    }
}
