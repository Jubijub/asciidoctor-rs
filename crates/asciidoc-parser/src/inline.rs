//! Inline markup: spans (strong, emphasis, code, mark).
//!
//! Asciidoctor does not parse inline markup, it rewrites the text with a sequence of regular
//! expression substitutions (`QUOTE_SUBS` in `lib/asciidoctor.rb`), each pass running over
//! the output of the previous one. Which spans you get depends on that order, so this module
//! emulates it: the text is a sequence of atoms (characters, or spans made by an earlier
//! pass), and each pass scans it the way its regular expression would.
//!
//! Where a regular expression would match across the boundary of a span made by an earlier
//! pass (Asciidoctor then produces badly nested HTML), this emulation does not: spans are
//! opaque atoms here, so the tree stays well formed. A span atom counts as a non-word,
//! non-space character, which is what its HTML tags look like to the later passes.
//!
//! NOTE: not handled yet: curved quotes, superscript and subscript, passthroughs,
//! attribute references, replacements, macros, hard line breaks.

use std::ops::Range;

use crate::lines::is_word_char;
use crate::syntax::SyntaxKind::{self, *};

/// An inline element. Offsets are into the text given to [`parse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    /// Plain text: a run of consecutive characters.
    Text(Range<usize>),
    Span(Span),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// The node kind, e.g. `STRONG_SPAN`.
    pub kind: SyntaxKind,
    /// The mark token kind, e.g. `STRONG_MARK`.
    pub mark: SyntaxKind,
    pub constrained: bool,
    /// The attribute list in front of the span, brackets included.
    pub attrlist: Option<Range<usize>>,
    pub open: Range<usize>,
    pub close: Range<usize>,
    pub children: Vec<Inline>,
}

impl Inline {
    pub fn range(&self) -> Range<usize> {
        match self {
            Inline::Text(r) => r.clone(),
            Inline::Span(s) => s.attrlist.as_ref().map_or(s.open.start, |a| a.start)..s.close.end,
        }
    }
}

/// The result of parsing a run of inline markup.
#[derive(Debug, Clone, Default)]
pub struct Parsed {
    pub inlines: Vec<Inline>,
    /// Offsets of the backslashes that escape markup; they are not part of the text.
    pub escapes: Vec<usize>,
}

#[derive(Debug, Clone)]
enum Atom {
    Ch(usize, char),
    Span(Box<SpanAtom>),
}

#[derive(Debug, Clone)]
struct SpanAtom {
    pass: usize,
    attrlist: Option<Range<usize>>,
    open: Range<usize>,
    close: Range<usize>,
    children: Vec<Atom>,
}

impl Atom {
    fn ch(&self) -> Option<char> {
        match self {
            Atom::Ch(_, c) => Some(*c),
            Atom::Span(_) => None,
        }
    }

    fn is(&self, c: char) -> bool {
        self.ch() == Some(c)
    }

    fn offset(&self) -> usize {
        match self {
            Atom::Ch(o, _) => *o,
            Atom::Span(s) => s.attrlist.as_ref().map_or(s.open.start, |a| a.start),
        }
    }

    fn end(&self) -> usize {
        match self {
            Atom::Ch(o, c) => o + c.len_utf8(),
            Atom::Span(s) => s.close.end,
        }
    }

    /// `\S`; a span stands for its HTML tags.
    fn is_non_space(&self) -> bool {
        self.ch().is_none_or(|c| !c.is_whitespace())
    }

    fn is_word(&self) -> bool {
        self.ch().is_some_and(is_word_char)
    }
}

struct Pass {
    kind: SyntaxKind,
    mark: SyntaxKind,
    ch: char,
    constrained: bool,
    /// Characters, besides word characters, that may not precede a constrained span.
    not_before: &'static str,
    /// Characters, besides word characters, that may not follow a constrained span.
    not_after: &'static str,
}

/// The passes of `QUOTE_SUBS[false]` this module supports, in their order.
const PASSES: [Pass; 8] = [
    Pass {
        kind: STRONG_SPAN,
        mark: STRONG_MARK,
        ch: '*',
        constrained: false,
        not_before: "",
        not_after: "",
    },
    Pass {
        kind: STRONG_SPAN,
        mark: STRONG_MARK,
        ch: '*',
        constrained: true,
        not_before: ";:}",
        not_after: "",
    },
    Pass {
        kind: CODE_SPAN,
        mark: CODE_MARK,
        ch: '`',
        constrained: false,
        not_before: "",
        not_after: "",
    },
    Pass {
        kind: CODE_SPAN,
        mark: CODE_MARK,
        ch: '`',
        constrained: true,
        not_before: ";:\"'`}",
        not_after: "\"'`",
    },
    Pass {
        kind: EMPHASIS_SPAN,
        mark: EMPHASIS_MARK,
        ch: '_',
        constrained: false,
        not_before: "",
        not_after: "",
    },
    Pass {
        kind: EMPHASIS_SPAN,
        mark: EMPHASIS_MARK,
        ch: '_',
        constrained: true,
        not_before: ";:}",
        not_after: "",
    },
    Pass {
        kind: MARK_SPAN,
        mark: MARK_MARK,
        ch: '#',
        constrained: false,
        not_before: "",
        not_after: "",
    },
    Pass {
        kind: MARK_SPAN,
        mark: MARK_MARK,
        ch: '#',
        constrained: true,
        not_before: "&;:}",
        not_after: "",
    },
];

/// Parses `text` as inline markup.
pub fn parse(text: &str) -> Parsed {
    let mut atoms: Vec<Atom> = text.char_indices().map(|(i, c)| Atom::Ch(i, c)).collect();
    let mut escapes = Vec::new();
    for (index, pass) in PASSES.iter().enumerate() {
        atoms = apply(atoms, index, pass, &mut escapes);
    }
    escapes.sort_unstable();
    Parsed {
        inlines: to_inlines(atoms),
        escapes,
    }
}

/// The atom index ranges of a span's attribute list (if any), opening mark and closing mark.
type Body = (Option<Range<usize>>, Range<usize>, Range<usize>);

/// What a pass does at one place. Ranges ending in `_idx` are atom indices, the others
/// are text offsets.
enum Action {
    /// Make a span. `drop` is an escaping backslash to remove; atoms before the attribute
    /// list (or the opening mark) stay as text.
    Span {
        drop: Option<usize>,
        attrlist_idx: Option<Range<usize>>,
        open_idx: Range<usize>,
        close_idx: Range<usize>,
        attrlist: Option<Range<usize>>,
        open: Range<usize>,
        close: Range<usize>,
    },
    /// An escaped span: remove the backslash, leave the rest as text.
    Escape { backslash: usize },
}

struct Match {
    /// Index of the first atom the match affects (atoms before it stay).
    start: usize,
    /// Index after the last atom of the match.
    end: usize,
    action: Action,
}

fn apply(atoms: Vec<Atom>, index: usize, pass: &Pass, escapes: &mut Vec<usize>) -> Vec<Atom> {
    // The pass runs over the content of the spans made by earlier passes too, but not over
    // the spans it makes itself: a regex substitution does not rescan its replacements.
    let atoms: Vec<Atom> = atoms
        .into_iter()
        .map(|atom| match atom {
            Atom::Span(mut s) => {
                s.children = apply(std::mem::take(&mut s.children), index, pass, escapes);
                Atom::Span(s)
            }
            ch => ch,
        })
        .collect();

    let mut matches = Vec::new();
    let mut s = 0;
    while s < atoms.len() {
        let found = if pass.constrained {
            constrained_at(&atoms, s, pass)
        } else {
            unconstrained_at(&atoms, s, pass)
        };
        match found {
            Some(m) => {
                s = m.end;
                matches.push(m);
            }
            None => s += 1,
        }
    }
    if matches.is_empty() {
        return atoms;
    }

    let mut out = Vec::with_capacity(atoms.len());
    let mut iter = atoms.into_iter().enumerate().peekable();
    for m in matches {
        while iter.peek().is_some_and(|(i, _)| *i < m.start) {
            out.push(iter.next().unwrap().1);
        }
        match m.action {
            Action::Escape { backslash } => {
                for (i, atom) in iter.by_ref().take(m.end - m.start) {
                    if i == backslash {
                        escapes.push(atom.offset());
                    } else {
                        out.push(atom);
                    }
                }
            }
            Action::Span {
                drop,
                attrlist_idx,
                open_idx,
                close_idx,
                attrlist,
                open,
                close,
            } => {
                let first = attrlist_idx.as_ref().map_or(open_idx.start, |r| r.start);
                let mut children = Vec::new();
                for (i, atom) in iter.by_ref().take(m.end - m.start) {
                    if Some(i) == drop {
                        escapes.push(atom.offset());
                    } else if i < first {
                        // e.g. an attribute list kept as text after an escaping backslash
                        out.push(atom);
                    } else if i >= open_idx.end && i < close_idx.start {
                        children.push(atom);
                    }
                }
                out.push(Atom::Span(Box::new(SpanAtom {
                    pass: index,
                    attrlist,
                    open,
                    close,
                    children,
                })));
            }
        }
    }
    out.extend(iter.map(|(_, atom)| atom));
    out
}

/// Tries the constrained regex at scan position `s`:
/// `(^|[^\p{Word}<not_before>])(?:\[([^\[\]]+)\])?<m>(\S|\S.*?\S)<m>(?![\p{Word}<not_after>])`
fn constrained_at(atoms: &[Atom], s: usize, pass: &Pass) -> Option<Match> {
    // `^`: the mark (or attribute list) starts a line.
    let line_start = s == 0 || atoms[s - 1].is('\n');
    if line_start && let Some((attrlist, open, close)) = constrained_body(atoms, s, pass) {
        return Some(span_match(atoms, s, None, attrlist, open, close));
    }
    // A character that may precede the span. Asciidoctor escapes `&`, `<` and `>` as
    // `&amp;`, `&lt;` and `&gt;` first, so the regex sees `;` before the mark.
    let before_ok = match atoms[s].ch() {
        None => true,
        Some(c) => {
            let c = if matches!(c, '&' | '<' | '>') { ';' } else { c };
            !is_word_char(c) && !pass.not_before.contains(c)
        }
    };
    if !before_ok {
        return None;
    }
    let (attrlist, open, close) = constrained_body(atoms, s + 1, pass)?;
    if atoms[s].is('\\') {
        // An escaped constrained span: with an attribute list, the list stays as text and
        // the span is still made; without one, the backslash goes and the rest stays text.
        return Some(match attrlist {
            Some(_) => span_match(atoms, s, Some(s), None, open, close),
            None => Match {
                start: s,
                end: close.end,
                action: Action::Escape { backslash: s },
            },
        });
    }
    Some(span_match(atoms, s + 1, None, attrlist, open, close))
}

fn span_match(
    atoms: &[Atom],
    start: usize,
    drop: Option<usize>,
    attrlist_idx: Option<Range<usize>>,
    open_idx: Range<usize>,
    close_idx: Range<usize>,
) -> Match {
    let offsets = |r: &Range<usize>| atoms[r.start].offset()..atoms[r.end - 1].end();
    Match {
        start,
        end: close_idx.end,
        action: Action::Span {
            drop,
            attrlist: attrlist_idx.as_ref().map(offsets),
            open: offsets(&open_idx),
            close: offsets(&close_idx),
            attrlist_idx,
            open_idx,
            close_idx,
        },
    }
}

/// Matches `(?:\[([^\[\]]+)\])?` at `b`; returns where the mark must start, for each
/// alternative in the order the regex tries them.
fn attrlist_alternatives(atoms: &[Atom], b: usize) -> Vec<(Option<Range<usize>>, usize)> {
    let mut alts = Vec::with_capacity(2);
    if b < atoms.len() && atoms[b].is('[') {
        let mut j = b + 1;
        while j < atoms.len() && atoms[j].ch().is_some_and(|c| c != '[' && c != ']') {
            j += 1;
        }
        if j > b + 1 && j < atoms.len() && atoms[j].is(']') {
            alts.push((Some(b..j + 1), j + 1));
        }
    }
    alts.push((None, b));
    alts
}

/// The part of the constrained regex after the leading group, at `b`.
/// Returns the attribute list, opening mark and closing mark, as atom index ranges.
fn constrained_body(atoms: &[Atom], b: usize, pass: &Pass) -> Option<Body> {
    for (attrlist, m) in attrlist_alternatives(atoms, b) {
        if m >= atoms.len() || !atoms[m].is(pass.ch) {
            continue;
        }
        let c0 = m + 1;
        if c0 >= atoms.len() || !atoms[c0].is_non_space() {
            continue;
        }
        for k in c0 + 1..atoms.len() {
            if atoms[k].is(pass.ch) && atoms[k - 1].is_non_space() {
                let after_ok = atoms.get(k + 1).is_none_or(|a| {
                    !a.is_word() && a.ch().is_none_or(|c| !pass.not_after.contains(c))
                });
                if after_ok {
                    return Some((attrlist, m..m + 1, k..k + 1));
                }
            }
        }
    }
    None
}

/// Tries the unconstrained regex at scan position `s`:
/// `\\?(?:\[([^\[\]]+)\])?<m><m>(.+?)<m><m>`
fn unconstrained_at(atoms: &[Atom], s: usize, pass: &Pass) -> Option<Match> {
    if atoms[s].is('\\')
        && let Some((_, _, close)) = unconstrained_body(atoms, s + 1, pass)
    {
        return Some(Match {
            start: s,
            end: close.end,
            action: Action::Escape { backslash: s },
        });
    }
    let (attrlist, open, close) = unconstrained_body(atoms, s, pass)?;
    Some(span_match(atoms, s, None, attrlist, open, close))
}

fn unconstrained_body(atoms: &[Atom], b: usize, pass: &Pass) -> Option<Body> {
    let is_mark = |i: usize| atoms.get(i).is_some_and(|a| a.is(pass.ch));
    for (attrlist, m) in attrlist_alternatives(atoms, b) {
        if !(is_mark(m) && is_mark(m + 1)) {
            continue;
        }
        let c0 = m + 2;
        for k in c0 + 1..atoms.len() {
            if is_mark(k) && is_mark(k + 1) {
                return Some((attrlist, m..m + 2, k..k + 2));
            }
        }
    }
    None
}

fn to_inlines(atoms: Vec<Atom>) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::new();
    for atom in atoms {
        match atom {
            Atom::Ch(o, c) => {
                let end = o + c.len_utf8();
                match out.last_mut() {
                    Some(Inline::Text(r)) if r.end == o => r.end = end,
                    _ => out.push(Inline::Text(o..end)),
                }
            }
            Atom::Span(s) => out.push(Inline::Span(*s.into_span())),
        }
    }
    out
}

impl SpanAtom {
    fn into_span(self) -> Box<Span> {
        let pass = &PASSES[self.pass];
        Box::new(Span {
            kind: pass.kind,
            mark: pass.mark,
            constrained: pass.constrained,
            attrlist: self.attrlist,
            open: self.open,
            close: self.close,
            children: to_inlines(self.children),
        })
    }
}
