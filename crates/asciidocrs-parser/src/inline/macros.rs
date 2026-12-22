//! The inline macros (`sub_macros` and `extract_passthroughs` in `substitutors.rb`).
//!
//! Asciidoctor finds them with regular expressions over the text the earlier substitutions
//! produced: special characters escaped (`<` is `&lt;`), spans turned into HTML tags,
//! attribute references replaced by their values. Each kind of macro is a `gsub` of its own,
//! over the output of the previous one, in this order: `kbd:`, `btn:` and `menu:`
//! (`InlineKbdBtnMacroRx`, `InlineMenuMacroRx`, `InlineMenuRx`, with the `experimental`
//! attribute only), images and icons (`InlineImageMacroRx`), index terms
//! (`InlineIndextermMacroRx`), URLs (`InlineLinkRx`), `link:` and `mailto:` macros
//! (`InlineLinkMacroRx`), email addresses (`InlineEmailRx`), bibliography anchors
//! (`InlineBiblioAnchorRx`, in the items of a bibliography list), inline anchors
//! (`InlineAnchorRx`), cross references (`InlineXrefMacroRx`) and footnotes
//! (`InlineFootnoteMacroRx`). Passthroughs are taken out before all other substitutions.
//!
//! Each pass here scans a [`View`] of the atoms: the characters Asciidoctor's regular
//! expression would see. A match becomes a macro atom only when it starts and ends on atom
//! boundaries, and its target holds only characters, attribute references and passthroughs; otherwise it
//! is left as text (Asciidoctor would then produce badly nested HTML, or a link from part of
//! an attribute value, which a syntax tree cannot hold).
//!
//! NOTE: the view leaves out the replacements (`--`, `(C)`, ...), which Asciidoctor applies
//! before the macros.

use std::collections::HashMap;
use std::ops::Range;

use super::{Atom, MacroAtom, PartAtom, Subs};
use crate::lines::is_word_char;
use crate::syntax::SyntaxKind::{self, *};

/// Finds the macros in `atoms`. `text` is the parsed text, `values` the values of its
/// attribute references; `bibliography` for the text of a bibliography list item; `raw` when
/// the special characters of the text aren't escaped by then.
pub(super) fn run(
    mut atoms: Vec<Atom>,
    text: &str,
    values: &HashMap<usize, String>,
    bibliography: bool,
    experimental: bool,
    raw: bool,
    escapes: &mut Vec<usize>,
) -> Vec<Atom> {
    let cx = Cx {
        text,
        values,
        raw,
        compat: false,
    };
    let mut matchers: Vec<Matcher> = Vec::new();
    if experimental {
        matchers.extend([kbd_btn as Matcher, menu_macro, menu_quoted]);
    }
    matchers.extend([image as Matcher, indexterm, url, link_macro, email]);
    if bibliography {
        matchers.push(biblio_anchor);
    }
    matchers.extend([anchor as Matcher, xref, footnote]);
    for matcher in matchers {
        atoms = pass(atoms, matcher, &cx, escapes);
    }
    atoms
}

struct Cx<'a> {
    text: &'a str,
    values: &'a HashMap<usize, String>,
    /// The text has its special characters as written: passthroughs are found before
    /// `specialcharacters`, macros too if the substitutions say so.
    raw: bool,
    /// `compat-mode` (see [`super::Context::compat`]).
    compat: bool,
}

/// Takes out the passthroughs (`extract_passthroughs`): `InlinePassMacroRx` (`+++`, `++`,
/// `$$`, `pass:[]`), `InlinePassRx` (`+`) and `InlineStemMacroRx`.
pub(super) fn passthroughs(
    mut atoms: Vec<Atom>,
    text: &str,
    compat: bool,
    escapes: &mut Vec<usize>,
) -> Vec<Atom> {
    let values = HashMap::new();
    let cx = Cx {
        text,
        values: &values,
        raw: true,
        compat,
    };
    for matcher in [pass_macro as Matcher, inline_pass, stem] {
        atoms = pass(atoms, matcher, &cx, escapes);
    }
    atoms
}

/// Tries a regular expression at a position of the view; returns where the match ends and
/// what to do with it.
type Matcher = fn(&Scan<'_>, usize) -> Option<(usize, Outcome)>;

enum Outcome {
    /// Leave the match as it is.
    Keep,
    /// Drop the escaping backslash at this view index; the rest stays text.
    Escape(usize),
    /// Replace the atoms of this view range with a macro.
    Macro(Range<usize>, Build),
}

/// The characters a regular expression sees, with the atom each comes from.
struct View {
    chars: Vec<char>,
    atom: Vec<usize>,
    /// The view index where each atom starts, and the length of the view at the end.
    starts: Vec<usize>,
}

impl View {
    fn new(atoms: &[Atom], cx: &Cx<'_>) -> Self {
        let mut view = View {
            chars: Vec::new(),
            atom: Vec::new(),
            starts: Vec::with_capacity(atoms.len() + 1),
        };
        let escape = !cx.raw;
        for (k, atom) in atoms.iter().enumerate() {
            view.starts.push(view.chars.len());
            match atom {
                Atom::Ch(_, c) | Atom::Edge(c) => view.push(k, c.encode_utf8(&mut [0; 4]), escape),
                // what Asciidoctor puts in the text for a span: tags, or character references
                Atom::Span(s) if s.pass.entities => view.push(k, "&;", false),
                // the placeholder of a passthrough: `PASS_START`, index, `PASS_END`
                Atom::Macro(m) if m.kind == PASS => view.push(k, "\u{96}0\u{97}", false),
                Atom::Span(_) | Atom::Macro(_) | Atom::Break(_) | Atom::Tag(_) => {
                    view.push(k, "<>", false)
                }
                Atom::Ref(r) => match cx.values.get(&r.start) {
                    Some(v) => view.push(k, v, escape),
                    None => view.push(k, &cx.text[r.clone()], escape),
                },
            }
        }
        view.starts.push(view.chars.len());
        view
    }

    /// Appends the characters of atom `k`, with `<`, `>` and `&` as character references if
    /// `escape`.
    fn push(&mut self, k: usize, s: &str, escape: bool) {
        for c in s.chars() {
            let escaped = match c {
                '<' if escape => "&lt;",
                '>' if escape => "&gt;",
                '&' if escape => "&amp;",
                _ => {
                    self.chars.push(c);
                    self.atom.push(k);
                    continue;
                }
            };
            for e in escaped.chars() {
                self.chars.push(e);
                self.atom.push(k);
            }
        }
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    fn at(&self, i: usize) -> Option<char> {
        self.chars.get(i).copied()
    }

    fn starts_with(&self, i: usize, s: &str) -> bool {
        (i..).zip(s.chars()).all(|(k, c)| self.at(k) == Some(c))
    }

    /// The atom at view index `i` (or the number of atoms at the end).
    fn atom_at(&self, i: usize) -> usize {
        self.atom.get(i).copied().unwrap_or(self.starts.len() - 1)
    }

    fn is_boundary(&self, i: usize) -> bool {
        i == self.len() || self.starts[self.atom[i]] == i
    }

    /// The atoms of a view range that starts and ends on atom boundaries.
    fn atoms(&self, r: &Range<usize>) -> Option<Range<usize>> {
        (self.is_boundary(r.start) && self.is_boundary(r.end))
            .then(|| self.atom_at(r.start)..self.atom_at(r.end))
    }
}

/// `\s`
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

/// `\p{Blank}`
fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

struct Scan<'a> {
    view: &'a View,
    atoms: &'a [Atom],
    compat: bool,
}

impl Scan<'_> {
    fn at(&self, i: usize) -> Option<char> {
        self.view.at(i)
    }

    fn is(&self, i: usize, pred: impl Fn(char) -> bool) -> bool {
        self.at(i).is_some_and(pred)
    }

    fn starts_with(&self, i: usize, s: &str) -> bool {
        self.view.starts_with(i, s)
    }

    /// `(|.*?[^\\])\]` from `i` (after the `[`): the text, and where the match ends.
    ///
    /// A `]` that closes a `[` in the value of the same attribute reference is skipped: such
    /// a value is a macro (`https://x.y[text]`), which Asciidoctor has replaced by then
    /// (unless the `[` is that of the macro looked at, which is in that value then).
    fn bracket_text(&self, i: usize) -> Option<(Range<usize>, usize)> {
        if self.at(i) == Some(']') {
            return Some((i..i, i + 1));
        }
        (i + 1..self.view.len())
            .find(|&j| {
                self.at(j) == Some(']')
                    && self.at(j - 1) != Some('\\')
                    && !self.closes_in_value(i, j)
            })
            .map(|j| (i..j, j + 1))
    }

    /// Whether the `]` at view index `j` is in the value of an attribute reference, after a
    /// `[` of that value; `i` is where the text in brackets starts.
    fn closes_in_value(&self, i: usize, j: usize) -> bool {
        let k = self.view.atom[j];
        matches!(self.atoms.get(k), Some(Atom::Ref(_)))
            && self.view.starts[k] >= i
            && self.view.chars[self.view.starts[k]..j].contains(&'[')
    }

    fn new_build(&self, kind: SyntaxKind) -> Build {
        Build {
            kind,
            parts: Vec::new(),
            escapes: Vec::new(),
            drop: None,
            subs: Subs::NONE,
            ok: true,
        }
    }
}

/// A macro being put together from view ranges.
struct Build {
    kind: SyntaxKind,
    parts: Vec<PartAtom>,
    escapes: Vec<usize>,
    /// An escaping backslash before the macro to drop (its view index).
    drop: Option<usize>,
    /// For a passthrough, the substitutions its content gets.
    subs: Subs,
    /// Cleared when a part does not fall on atom boundaries, or holds what it may not.
    ok: bool,
}

impl Build {
    fn atoms<'a>(&mut self, scan: &Scan<'a>, r: &Range<usize>) -> &'a [Atom] {
        match scan.view.atoms(r) {
            Some(a)
                if !scan.atoms[a.clone()]
                    .iter()
                    .any(|x| matches!(x, Atom::Edge(_))) =>
            {
                &scan.atoms[a]
            }
            _ => {
                self.ok = false;
                &[]
            }
        }
    }

    fn token(&mut self, scan: &Scan<'_>, kind: SyntaxKind, r: Range<usize>) {
        if r.is_empty() {
            return;
        }
        let atoms = self.atoms(scan, &r);
        if let (Some(first), Some(last)) = (atoms.first(), atoms.last()) {
            self.parts
                .push(PartAtom::Token(kind, first.offset()..last.end()));
        }
    }

    /// The macro name and the target. A name that comes from an attribute value
    /// (`:base: link:` ... `{base}file.html[text]`, or `{url}[text]` with `:url: link:path`)
    /// is part of the target, which then starts with it.
    fn name_and_target(&mut self, scan: &Scan<'_>, name: Range<usize>, target: Range<usize>) {
        let atoms = scan.view.atoms(&name);
        let plain = atoms.is_some_and(|a| {
            scan.atoms[a]
                .iter()
                .all(|atom| matches!(atom, Atom::Ch(..)))
        });
        if plain {
            self.token(scan, MACRO_NAME, name);
            self.target(scan, target);
        } else {
            self.target(scan, name.start..target.end);
        }
    }

    /// The target: runs of characters, attribute references and passthroughs.
    fn target(&mut self, scan: &Scan<'_>, r: Range<usize>) {
        for atom in self.atoms(scan, &r) {
            match atom {
                Atom::Ch(o, c) => self.target_char(*o, *c),
                Atom::Ref(r) => self.parts.push(PartAtom::Ref(r.clone())),
                Atom::Macro(m) if m.kind == PASS => self.target_passthrough(m),
                _ => self.ok = false,
            }
        }
    }

    fn target_char(&mut self, o: usize, c: char) {
        match self.parts.last_mut() {
            Some(PartAtom::Token(MACRO_TARGET, t)) if t.end == o => t.end = o + c.len_utf8(),
            _ => self
                .parts
                .push(PartAtom::Token(MACRO_TARGET, o..o + c.len_utf8())),
        }
    }

    /// A passthrough in a target (`link:++https://example.org/?q=[a b]++[text]`,
    /// `link:pass:[My Documents/report.pdf][text]`), which lets it have spaces and brackets:
    /// Asciidoctor puts its content back once the link is made. What is around the content is
    /// a `PASS_MARK`. A target is text, so the content may not be markup.
    fn target_passthrough(&mut self, m: &MacroAtom) {
        let content = m.parts.iter().find_map(|p| match p {
            PartAtom::Text(r, children) => Some((r, children)),
            _ => None,
        });
        let Some((r, children)) = content else {
            self.ok = false;
            return;
        };
        let has = |c| children.iter().any(|a| a.is(c));
        if m.subs.quotes || m.subs.macros || (m.subs.attributes && has('{')) {
            self.ok = false;
            return;
        }
        let start = m.parts[0].range().start;
        let end = m.parts[m.parts.len() - 1].range().end;
        self.parts.push(PartAtom::Token(PASS_MARK, start..r.start));
        for atom in children {
            match atom {
                Atom::Ch(o, c) => self.target_char(*o, *c),
                _ => self.ok = false,
            }
        }
        self.parts.push(PartAtom::Token(PASS_MARK, r.end..end));
    }

    /// The text of the link. `\]` is `]` in it, if `unescape`.
    fn text(&mut self, scan: &Scan<'_>, r: Range<usize>, unescape: bool) {
        if r.is_empty() {
            return;
        }
        let atoms = self.atoms(scan, &r);
        let mut children = Vec::with_capacity(atoms.len());
        for (k, atom) in atoms.iter().enumerate() {
            if unescape && atom.is('\\') && atoms.get(k + 1).is_some_and(|a| a.is(']')) {
                self.escapes.push(atom.offset());
            } else {
                children.push(atom.clone());
            }
        }
        if let (Some(first), Some(last)) = (atoms.first(), atoms.last()) {
            self.parts
                .push(PartAtom::Text(first.offset()..last.end(), children));
        }
    }

    /// `[text]` at `l`, `text` and the `]` at `text.end`. The text becomes the link text, or
    /// when it holds attributes (`split` is in it: `=`, or `,` for `mailto:`) the first
    /// positional attribute does; a trailing `^` (`window=_blank`) is not text if `caret`.
    fn bracket(&mut self, scan: &Scan<'_>, l: usize, text: Range<usize>, split: char, caret: bool) {
        let mut value = text.clone();
        if (text.clone()).any(|i| scan.at(i) == Some(split)) {
            value = first_positional(&scan.view.chars, text.clone()).unwrap_or(text.end..text.end);
        }
        if caret && !value.is_empty() && scan.at(value.end - 1) == Some('^') {
            value.end -= 1;
        }
        self.bracket_with(scan, l, text, value, true);
    }

    /// `[text]` at `l`, `text` and the `]` at `text.end`, with `value` (in `text`) as the
    /// text part, the rest attribute list. `\]` is `]` in the text, if `unescape`.
    fn bracket_with(
        &mut self,
        scan: &Scan<'_>,
        l: usize,
        text: Range<usize>,
        value: Range<usize>,
        unescape: bool,
    ) {
        let value = if value.is_empty() {
            text.end..text.end
        } else {
            value
        };
        self.token(scan, L_BRACKET, l..l + 1);
        self.token(scan, ATTRLIST, text.start..value.start);
        self.text(scan, value.clone(), unescape);
        self.token(scan, ATTRLIST, value.end..text.end);
        self.token(scan, R_BRACKET, text.end..text.end + 1);
    }

    /// The macro name: characters only, not an attribute value.
    fn name(&mut self, scan: &Scan<'_>, r: Range<usize>) {
        let plain = scan.view.atoms(&r).is_some_and(|a| {
            scan.atoms[a]
                .iter()
                .all(|atom| matches!(atom, Atom::Ch(..)))
        });
        if plain {
            self.token(scan, MACRO_NAME, r);
        } else {
            self.ok = false;
        }
    }

    fn done(self, range: Range<usize>) -> Outcome {
        if self.ok {
            Outcome::Macro(range, self)
        } else {
            Outcome::Keep
        }
    }
}

/// The value of the first entry of an attribute list (`AttributeList`), if it is a
/// positional one: quoted, or up to the next comma.
fn first_positional(chars: &[char], r: Range<usize>) -> Option<Range<usize>> {
    let mut i = r.start;
    while i < r.end && is_blank(chars[i]) {
        i += 1;
    }
    if i == r.end {
        return None;
    }
    if let q @ ('"' | '\'') = chars[i]
        && let Some(j) = (i + 1..r.end).find(|&j| chars[j] == q && chars[j - 1] != '\\')
    {
        return Some(i + 1..j);
    }
    let end = (i..r.end).find(|&j| chars[j] == ',').unwrap_or(r.end);
    let mut value_end = end;
    while value_end > i && is_blank(chars[value_end - 1]) {
        value_end -= 1;
    }
    if let Some(eq) = (i..value_end).find(|&j| chars[j] == '=') {
        let mut name_end = eq;
        while name_end > i && is_blank(chars[name_end - 1]) {
            name_end -= 1;
        }
        if name_end > i
            && chars[i..name_end]
                .iter()
                .all(|&c| is_word_char(c) || c == '-')
        {
            return None;
        }
    }
    (value_end > i).then_some(i..value_end)
}

/// Runs one macro pass over `atoms`, and over the content of their spans and macros.
fn pass(atoms: Vec<Atom>, matcher: Matcher, cx: &Cx<'_>, escapes: &mut Vec<usize>) -> Vec<Atom> {
    let mut nested = |children: Vec<Atom>, before: char, after: char| {
        let mut with_edges = Vec::with_capacity(children.len() + 2);
        with_edges.push(Atom::Edge(before));
        with_edges.extend(children);
        with_edges.push(Atom::Edge(after));
        pass(with_edges, matcher, cx, escapes)
            .into_iter()
            .filter(|a| !matches!(a, Atom::Edge(_)))
            .collect::<Vec<_>>()
    };
    let atoms: Vec<Atom> = atoms
        .into_iter()
        .map(|atom| match atom {
            Atom::Span(mut s) => {
                let (before, after) = if s.pass.entities {
                    (';', '&')
                } else {
                    ('>', '<')
                };
                s.children = nested(std::mem::take(&mut s.children), before, after);
                Atom::Span(s)
            }
            // the content of a passthrough gets its own substitutions, later
            Atom::Macro(m) if m.kind == PASS => Atom::Macro(m),
            Atom::Macro(mut m) => {
                for part in &mut m.parts {
                    if let PartAtom::Text(_, children) = part {
                        *children = nested(std::mem::take(children), '>', '<');
                    }
                }
                Atom::Macro(m)
            }
            atom => atom,
        })
        .collect();

    let view = View::new(&atoms, cx);
    let scan = Scan {
        view: &view,
        atoms: &atoms,
        compat: cx.compat,
    };
    let mut found = Vec::new();
    let mut p = 0;
    while p < view.len() {
        match matcher(&scan, p) {
            Some((end, outcome)) => {
                p = end.max(p + 1);
                match outcome {
                    Outcome::Keep => {}
                    Outcome::Escape(i) if view.is_boundary(i) => found.push((i..i + 1, None)),
                    Outcome::Escape(_) => {}
                    Outcome::Macro(r, build) => {
                        if let Some(d) = build.drop {
                            found.push((d..d + 1, None));
                        }
                        found.push((r, Some(build)));
                    }
                }
            }
            None => p += 1,
        }
    }
    if found.is_empty() {
        return atoms;
    }

    let mut out = Vec::with_capacity(atoms.len());
    let mut iter = atoms.into_iter().enumerate().peekable();
    for (r, build) in found {
        let (first, end) = (view.atom_at(r.start), view.atom_at(r.end));
        while iter.peek().is_some_and(|(k, _)| *k < first) {
            out.push(iter.next().unwrap().1);
        }
        match build {
            None => {
                let (_, backslash) = iter.next().unwrap();
                escapes.push(backslash.offset());
            }
            Some(build) => {
                iter.by_ref().take(end - first).for_each(drop);
                escapes.extend(build.escapes);
                out.push(Atom::Macro(Box::new(MacroAtom {
                    kind: build.kind,
                    parts: build.parts,
                    subs: build.subs,
                })));
            }
        }
    }
    out.extend(iter.map(|(_, atom)| atom));
    out
}

/// `\\?(?:https?|file|ftp|irc)://` at `i`; returns where it ends.
fn scheme(scan: &Scan<'_>, i: usize) -> Option<usize> {
    let s = i + usize::from(scan.at(i) == Some('\\'));
    ["https", "http", "file", "ftp", "irc"]
        .iter()
        .find(|name| scan.starts_with(s, name) && scan.starts_with(s + name.len(), "://"))
        .map(|name| s + name.len() + 3)
}

/// The prefix group of `InlineLinkRx`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Prefix {
    /// `^`, a blank or one of `>()[];`.
    Other,
    /// `link:`
    Link,
    /// `"` or `'`
    Quote,
    /// `&lt;` (`<`), escaped or not.
    Lt { escaped: bool },
}

/// `InlineLinkRx`: a URL, `link:` followed by a URL, `<url>`, each with an optional
/// `[text]`.
///
/// ```text
/// (^|link:|\p{Blank}|\\?&lt;()|[>\(\)\[\];"'])(\\?(?:https?|file|ftp|irc)://)
/// (?:([^\s\[\]]+)\[(|.*?[^\\])\]|\2([^\s]+?)&gt;|([^\s\[\]<]*([^\s,.?!\[\]<\)])))
/// ```
fn url(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    let mut prefixes: Vec<(Range<usize>, Prefix)> = Vec::with_capacity(2);
    if p == 0 || scan.at(p - 1) == Some('\n') {
        prefixes.push((p..p, Prefix::Other));
    }
    if scan.starts_with(p, "link:") {
        prefixes.push((p..p + 5, Prefix::Link));
    }
    match scan.at(p)? {
        c if is_blank(c) => prefixes.push((p..p + 1, Prefix::Other)),
        '\\' if scan.starts_with(p + 1, "&lt;") => {
            prefixes.push((p..p + 5, Prefix::Lt { escaped: true }))
        }
        '&' if scan.starts_with(p, "&lt;") => {
            prefixes.push((p..p + 4, Prefix::Lt { escaped: false }))
        }
        '>' | '(' | ')' | '[' | ']' | ';' => prefixes.push((p..p + 1, Prefix::Other)),
        '"' | '\'' => prefixes.push((p..p + 1, Prefix::Quote)),
        _ => {}
    }
    for (prefix, kind) in prefixes {
        let s = prefix.end;
        let Some(b) = scheme(scan, s) else { continue };
        let escaped_scheme = scan.at(s) == Some('\\');
        let lt = matches!(kind, Prefix::Lt { .. });

        // `([^\s\[\]]+)\[(|.*?[^\\])\]`
        let mut k = b;
        while scan.is(k, |c| !is_space(c) && c != '[' && c != ']') {
            k += 1;
        }
        if k > b
            && scan.at(k) == Some('[')
            && let Some((text, end)) = scan.bracket_text(k + 1)
        {
            if escaped_scheme {
                return Some((end, Outcome::Escape(s)));
            }
            let mut build = scan.new_build(LINK);
            let start = if kind == Prefix::Link {
                build.name_and_target(scan, prefix.clone(), s..k);
                prefix.start
            } else {
                build.target(scan, s..k);
                s
            };
            build.bracket(scan, k, text, '=', true);
            return Some((end, build.done(start..end)));
        }

        // `\2([^\s]+?)&gt;`, after `&lt;`
        if lt {
            let mut e = b + 1;
            let mut angle = None;
            while e <= scan.view.len() && !scan.is(e - 1, is_space) {
                if scan.starts_with(e, "&gt;") {
                    angle = Some(e);
                    break;
                }
                e += 1;
            }
            if let Some(e) = angle {
                let end = e + 4;
                return Some(match kind {
                    Prefix::Lt { escaped: true } => (end, Outcome::Escape(prefix.start)),
                    _ if escaped_scheme => (end, Outcome::Escape(s)),
                    _ => {
                        let mut build = scan.new_build(LINK);
                        build.token(scan, ANGLE, prefix.clone());
                        build.target(scan, s..e);
                        build.token(scan, ANGLE, e..end);
                        (end, build.done(prefix.start..end))
                    }
                });
            }
        }

        // `([^\s\[\]<]*([^\s,.?!\[\]<\)]))`
        let mut k = b;
        while scan.is(k, |c| !is_space(c) && !matches!(c, '[' | ']' | '<')) {
            k += 1;
        }
        let Some(last) = (b..k)
            .rev()
            .find(|&e| !scan.is(e, |c| matches!(c, ',' | '.' | '?' | '!' | ')')))
        else {
            continue;
        };
        let end = last + 1;
        return Some(match kind {
            Prefix::Lt { escaped: true } => (end, Outcome::Escape(prefix.start)),
            _ if escaped_scheme => (end, Outcome::Escape(s)),
            // `<url` without `>`; `link:` without brackets; a URL in quotes
            Prefix::Lt { .. } | Prefix::Link | Prefix::Quote => (end, Outcome::Keep),
            Prefix::Other => {
                // a trailing `;` or `:` (and a `)` before it) is not part of the URL
                let mut target_end = end;
                if matches!(scan.at(last), Some(';' | ':')) {
                    target_end -= 1;
                    if scan.at(target_end - 1) == Some(')') {
                        target_end -= 1;
                    }
                    if target_end == b {
                        return Some((end, Outcome::Keep));
                    }
                }
                let mut build = scan.new_build(LINK);
                build.target(scan, s..target_end);
                (end, build.done(s..target_end))
            }
        });
    }
    None
}

/// `InlineLinkMacroRx`: `link:target[text]`, `mailto:address[text]`.
///
/// ```text
/// \\?(?:link|(mailto)):(|[^:\s\[][^\s\[]*)\[(|.*?[^\\])\]
/// ```
fn link_macro(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    let q = p + usize::from(scan.at(p) == Some('\\'));
    let name = ["link:", "mailto:"]
        .into_iter()
        .find(|n| scan.starts_with(q, n))?;
    let t = q + name.len();
    let mut l = t;
    if scan.at(t) != Some('[') {
        if !scan.is(t, |c| c != ':' && !is_space(c)) {
            return None;
        }
        l = t + 1;
        while scan.is(l, |c| !is_space(c) && c != '[') {
            l += 1;
        }
        if scan.at(l) != Some('[') {
            return None;
        }
    }
    let (text, end) = scan.bracket_text(l + 1)?;
    if q > p {
        return Some((end, Outcome::Escape(p)));
    }
    let mut build = scan.new_build(LINK);
    build.name_and_target(scan, q..t, t..l);
    let split = if name == "mailto:" { ',' } else { '=' };
    build.bracket(scan, l, text, split, true);
    Some((end, build.done(p..end)))
}

/// `InlineEmailRx`: an email address.
///
/// ```text
/// ([\\>:/])?\p{Word}(?:&amp;|[\p{Word}\-.%+])*@\p{Alnum}[\p{Alnum}_\-.]*\.[a-zA-Z]{2,5}\b
/// ```
fn email(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    if let Some(c @ ('\\' | '>' | ':' | '/')) = scan.at(p)
        && let Some(end) = address(scan, p + 1)
    {
        // an address after `>`, `:` or `/` (a link's text, a URL, `mailto:`) stays as it is
        return Some((
            end,
            if c == '\\' {
                Outcome::Escape(p)
            } else {
                Outcome::Keep
            },
        ));
    }
    let end = address(scan, p)?;
    let mut build = scan.new_build(LINK);
    build.target(scan, p..end);
    Some((end, build.done(p..end)))
}

/// The part of `InlineEmailRx` after the group, at `i`; returns where it ends.
fn address(scan: &Scan<'_>, i: usize) -> Option<usize> {
    if !scan.is(i, is_word_char) {
        return None;
    }
    let mut k = i + 1;
    loop {
        if scan.starts_with(k, "&amp;") {
            k += 5;
        } else if scan.is(k, |c| is_word_char(c) || matches!(c, '-' | '.' | '%' | '+')) {
            k += 1;
        } else {
            break;
        }
    }
    if scan.at(k) != Some('@') || !scan.is(k + 1, char::is_alphanumeric) {
        return None;
    }
    let mut m = k + 2;
    while scan.is(m, |c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.')) {
        m += 1;
    }
    // `[\p{Alnum}_\-.]*` gives back characters until `\.[a-zA-Z]{2,5}\b` matches
    for dot in (k + 2..=m).rev() {
        if scan.at(dot) != Some('.') {
            continue;
        }
        let letters = (dot + 1..)
            .take(5)
            .take_while(|&j| scan.is(j, |c| c.is_ascii_alphabetic()))
            .count();
        for n in (2..=letters).rev() {
            if !scan.is(dot + 1 + n, is_word_char) {
                return Some(dot + 1 + n);
            }
        }
    }
    None
}

/// `InlineXrefMacroRx`: `<<id>>`, `<<id,text>>`, `xref:id[text]`.
///
/// ```text
/// \\?(?:&lt;&lt;([\p{Word}#/.:{].*?)&gt;&gt;|xref:([\p{Word}#/.:{].*?)\[(?:\]|(.*?[^\\])\]))
/// ```
fn xref(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    let q = p + usize::from(scan.at(p) == Some('\\'));
    let first = |i: usize| {
        scan.is(i, |c| {
            is_word_char(c) || matches!(c, '#' | '/' | '.' | ':' | '{')
        })
    };
    if scan.starts_with(q, "&lt;&lt;") && first(q + 8) {
        let f = q + 8;
        let e = (f + 1..scan.view.len()).find(|&e| scan.starts_with(e, "&gt;&gt;"))?;
        let end = e + 8;
        if q > p {
            return Some((end, Outcome::Escape(p)));
        }
        let mut build = scan.new_build(XREF);
        build.token(scan, ANGLE, q..f);
        match (f..e).find(|&k| scan.at(k) == Some(',')) {
            Some(comma) => {
                build.target(scan, f..comma);
                build.token(scan, COMMA, comma..comma + 1);
                let mut ws = comma + 1;
                while ws < e && scan.is(ws, |c| c.is_whitespace() || c == '\0') {
                    ws += 1;
                }
                build.token(scan, WHITESPACE, comma + 1..ws);
                build.text(scan, ws..e, false);
            }
            None => build.target(scan, f..e),
        }
        build.token(scan, ANGLE, e..end);
        return Some((end, build.done(p..end)));
    }
    if scan.starts_with(q, "xref:") && first(q + 5) {
        let f = q + 5;
        for e in f + 1..scan.view.len() {
            if scan.at(e) != Some('[') {
                continue;
            }
            let Some((text, end)) = scan.bracket_text(e + 1) else {
                break;
            };
            if q > p {
                return Some((end, Outcome::Escape(p)));
            }
            let mut build = scan.new_build(XREF);
            build.name_and_target(scan, q..f, f..e);
            build.bracket(scan, e, text, '=', false);
            return Some((end, build.done(p..end)));
        }
    }
    None
}

/// `[\p{Alpha}_:][\p{Word}\-:.]*` at `i`: an anchor id; returns where it ends.
fn anchor_id(scan: &Scan<'_>, i: usize) -> Option<usize> {
    if !scan.is(i, |c| c.is_alphabetic() || c == '_' || c == ':') {
        return None;
    }
    let mut k = i + 1;
    while scan.is(k, |c| is_word_char(c) || matches!(c, '-' | ':' | '.')) {
        k += 1;
    }
    Some(k)
}

/// `(?:, *(.+?))?` then `close` at `i` (after the id), on one line; returns where the match
/// ends. `space` allows one space before `close` (` ?`).
fn anchor_reftext(scan: &Scan<'_>, i: usize, close: &str, space: bool) -> Option<usize> {
    let closes = |e: usize| {
        if space && scan.at(e) == Some(' ') && scan.starts_with(e + 1, close) {
            Some(e + 1 + close.len())
        } else if scan.starts_with(e, close) {
            Some(e + close.len())
        } else {
            None
        }
    };
    if scan.at(i) == Some(',') {
        let mut spaces = i + 1;
        while scan.at(spaces) == Some(' ') {
            spaces += 1;
        }
        // ` *` gives back spaces when `.+?` can't match otherwise
        for r0 in (i + 1..=spaces).rev() {
            let mut e = r0 + 1;
            while scan.is(e - 1, |c| c != '\n') && e <= scan.view.len() {
                if let Some(end) = closes(e) {
                    return Some(end);
                }
                e += 1;
            }
        }
        return None;
    }
    closes(i)
}

/// `InlineAnchorRx`: `[[id]]`, `[[id,reftext]]`, `anchor:id[reftext]`.
///
/// ```text
/// (\\)?(?:\[\[([\p{Alpha}_:][\p{Word}\-:.]*)(?:, *(.+?))? ?\]\]|anchor:([\p{Alpha}_:][\p{Word}\-:.]*)\[(?:\]|(.*?[^\\])\]))
/// ```
fn anchor(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    let q = p + usize::from(scan.at(p) == Some('\\'));
    let mut build = scan.new_build(INLINE_ANCHOR);
    let end = if scan.starts_with(q, "[[") {
        let id_end = anchor_id(scan, q + 2)?;
        let end = anchor_reftext(scan, id_end, "]]", true)?;
        if q == p {
            build.token(scan, L_BRACKET, q..q + 2);
            build.token(scan, ATTRLIST, q + 2..end - 2);
            build.token(scan, R_BRACKET, end - 2..end);
        }
        end
    } else if scan.starts_with(q, "anchor:") {
        let id_end = anchor_id(scan, q + 7)?;
        if scan.at(id_end) != Some('[') {
            return None;
        }
        // `(?:\]|(.*?[^\\])\])`, on one line
        let (text, end) = scan.bracket_text(id_end + 1)?;
        if (text.clone()).any(|k| scan.at(k) == Some('\n')) {
            return None;
        }
        if q == p {
            build.token(scan, MACRO_NAME, q..q + 7);
            build.target(scan, q + 7..id_end);
            build.token(scan, L_BRACKET, id_end..id_end + 1);
            build.token(scan, ATTRLIST, text.clone());
            build.token(scan, R_BRACKET, text.end..end);
        }
        end
    } else {
        return None;
    };
    if q > p {
        return Some((end, Outcome::Escape(p)));
    }
    Some((end, build.done(p..end)))
}

/// `InlineBiblioAnchorRx`: `[[[id]]]` or `[[[id,reftext]]]` at the start of a line.
///
/// ```text
/// ^\[\[\[([\p{Alpha}_:][\p{Word}\-:.]*)(?:, *(.+?))?\]\]\]
/// ```
fn biblio_anchor(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    if !(p == 0 || scan.at(p - 1) == Some('\n')) || !scan.starts_with(p, "[[[") {
        return None;
    }
    let id_end = anchor_id(scan, p + 3)?;
    let end = anchor_reftext(scan, id_end, "]]]", false)?;
    let mut build = scan.new_build(INLINE_ANCHOR);
    build.token(scan, L_BRACKET, p..p + 3);
    build.token(scan, ATTRLIST, p + 3..end - 3);
    build.token(scan, R_BRACKET, end - 3..end);
    Some((end, build.done(p..end)))
}

/// `\[([^\[\]]+)\]` at `i`: an attribute list; returns where its text ends (at the `]`).
fn attrlist_at(scan: &Scan<'_>, i: usize) -> Option<usize> {
    if scan.at(i) != Some('[') {
        return None;
    }
    let mut k = i + 1;
    while scan.is(k, |c| c != '[' && c != ']') {
        k += 1;
    }
    (k > i + 1 && scan.at(k) == Some(']')).then_some(k)
}

/// `([a-z]+(?:,[a-z-]+)*)?\[` at `i`: the substitutions of a `pass:` or `stem:` macro; returns
/// where they end (at the `[`).
fn pass_subs_at(scan: &Scan<'_>, i: usize) -> Option<usize> {
    if scan.at(i) == Some('[') {
        return Some(i);
    }
    let mut k = i;
    while scan.is(k, |c| c.is_ascii_lowercase()) {
        k += 1;
    }
    if k == i {
        return None;
    }
    while scan.at(k) == Some(',') && scan.is(k + 1, |c| c.is_ascii_lowercase() || c == '-') {
        k += 1;
        while scan.is(k, |c| c.is_ascii_lowercase() || c == '-') {
            k += 1;
        }
    }
    (scan.at(k) == Some('[')).then_some(k)
}

/// The substitutions a `pass:` or `stem:` macro names in `r`.
fn named_subs(scan: &Scan<'_>, r: Range<usize>) -> Subs {
    let spec: String = r.map(|k| scan.view.chars[k]).collect();
    Subs::resolve_inline(&spec)
}

/// Whether an attribute list asks for the old behaviour of a passthrough (`x-`).
fn is_legacy(scan: &Scan<'_>, r: &Range<usize>) -> bool {
    let list: String = r.clone().map(|k| scan.view.chars[k]).collect();
    list == "x-" || list.ends_with(" x-")
}

/// `InlinePassMacroRx`: `+++text+++`, `++text++`, `$$text$$` (with an optional attribute
/// list), `pass:subs[text]`.
///
/// ```text
/// (?:(?:(\\?)\[([^\[\]]+)\])?(\\{0,2})(\+\+\+?|\$\$)(.*?)\4|(\\?)pass:([a-z]+(?:,[a-z-]+)*)?\[(|.*?[^\\])\])
/// ```
fn pass_macro(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    // `(?:(\\?)\[([^\[\]]+)\])?`, tried with the attribute list first
    let mut starts = Vec::with_capacity(2);
    let escaped_list = scan.at(p) == Some('\\');
    if let Some(close) = attrlist_at(scan, p + usize::from(escaped_list)) {
        starts.push((Some((p + usize::from(escaped_list), close)), close + 1));
    }
    starts.push((None, p));
    for (list, q) in starts {
        // `(\\{0,2})`, greedy, then the boundary
        let mut backslashes = 0;
        while backslashes < 2 && scan.at(q + backslashes) == Some('\\') {
            backslashes += 1;
        }
        for n in (0..=backslashes).rev() {
            let b = q + n;
            let boundaries: &[&str] = if scan.starts_with(b, "+++") {
                &["+++", "++"]
            } else if scan.starts_with(b, "++") {
                &["++"]
            } else if scan.starts_with(b, "$$") {
                &["$$"]
            } else {
                &[]
            };
            for boundary in boundaries {
                let c0 = b + boundary.len();
                let Some(e) = (c0..scan.view.len()).find(|&e| scan.starts_with(e, boundary)) else {
                    continue;
                };
                let end = e + boundary.len();
                if scan.compat && *boundary == "++" {
                    // `++text++` is monospace in compat mode, left to the quotes
                    return Some((end, Outcome::Keep));
                }
                return Some(pass_macro_outcome(
                    scan,
                    p,
                    list,
                    escaped_list,
                    q..b,
                    boundary,
                    c0..e,
                    end,
                ));
            }
        }
        if list.is_none() {
            break;
        }
    }

    // `(\\?)pass:([a-z]+(?:,[a-z-]+)*)?\[(|.*?[^\\])\]`
    let q = p + usize::from(scan.at(p) == Some('\\'));
    if !scan.starts_with(q, "pass:") {
        return None;
    }
    let l = pass_subs_at(scan, q + 5)?;
    let (text, end) = scan.bracket_text(l + 1)?;
    if q > p {
        return Some((end, Outcome::Escape(p)));
    }
    let mut build = scan.new_build(PASS);
    build.subs = if l > q + 5 {
        named_subs(scan, q + 5..l)
    } else {
        Subs::NONE
    };
    build.token(scan, MACRO_NAME, q..q + 5);
    build.token(scan, MACRO_TARGET, q + 5..l);
    build.token(scan, L_BRACKET, l..l + 1);
    build.text(scan, text.clone(), true);
    build.token(scan, R_BRACKET, text.end..end);
    Some((end, build.done(p..end)))
}

/// What `extract_passthroughs` does with a match of the first alternative of
/// `InlinePassMacroRx`: `list` is the attribute list (its `[` and `]`), `escapes` the
/// backslashes before the boundary.
#[allow(clippy::too_many_arguments)]
fn pass_macro_outcome(
    scan: &Scan<'_>,
    p: usize,
    list: Option<(usize, usize)>,
    escaped_list: bool,
    escapes: Range<usize>,
    boundary: &str,
    content: Range<usize>,
    end: usize,
) -> (usize, Outcome) {
    if !escapes.is_empty() {
        // an escaped boundary: one backslash goes, the rest stays text
        return (end, Outcome::Escape(escapes.start));
    }
    let b = escapes.end;
    let mut build = scan.new_build(PASS);
    build.subs = if boundary == "+++" {
        Subs::NONE
    } else {
        Subs::BASIC
    };
    let mut start = b;
    match list {
        // `\[attrs]++text++`: the attribute list is text
        Some(_) if escaped_list => build.drop = Some(p),
        Some((open, close)) => {
            if boundary == "++" && is_legacy(scan, &(open + 1..close)) {
                build.subs = Subs::NORMAL;
            }
            build.token(scan, L_BRACKET, open..open + 1);
            build.token(scan, ATTRLIST, open + 1..close);
            build.token(scan, R_BRACKET, close..close + 1);
            start = open;
        }
        None => {}
    }
    build.token(scan, PASS_MARK, b..content.start);
    build.text(scan, content.clone(), false);
    build.token(scan, PASS_MARK, content.end..end);
    (end, build.done(start..end))
}

/// `InlinePassRx`: `+text+`, `[attrs]+text+`, and `[x-]+text+` or ``[x-]`text` `` (the old
/// monospace).
///
/// ```text
/// ((?:^|[^\p{Word};:\\])(?=(\[)|\+)|\\(?=\[)|(?=\\\+))
/// (?:\2(x-|[^\[\]]+ x-)\]|(?:\[([^\[\]]+)\])?(?=(\\)?\+))
/// (\5?(\+|`)(\S|\S.*?\S)\7)(?!\p{Word})
/// ```
fn inline_pass(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    if scan.compat {
        return compat_inline_pass(scan, p);
    }
    // the alternatives of the first group: (where what follows starts, `\2` is set, it is `\`)
    let mut preceding: Vec<(usize, bool, bool)> = Vec::with_capacity(3);
    let line_start = p == 0 || scan.at(p - 1) == Some('\n');
    let c = scan.at(p)?;
    if line_start && (c == '[' || c == '+') {
        preceding.push((p, c == '[', false));
    }
    if !is_word_char(c) && !matches!(c, ';' | ':' | '\\') {
        match scan.at(p + 1) {
            Some('[') => preceding.push((p + 1, true, false)),
            Some('+') => preceding.push((p + 1, false, false)),
            _ => {}
        }
    }
    if c == '\\' && scan.at(p + 1) == Some('[') {
        preceding.push((p + 1, false, true));
    }
    if c == '\\' && scan.at(p + 1) == Some('+') {
        preceding.push((p, false, false));
    }
    for (r, bracket, backslash) in preceding {
        // `\2(x-|[^\[\]]+ x-)\]`, then the mark is `+` or `` ` ``
        if bracket
            && let Some(close) = attrlist_at(scan, r)
            && is_legacy(scan, &(r + 1..close))
            && let Some(m) = pass_content(scan, close + 1, &['+', '`'])
        {
            return Some(inline_pass_outcome(
                scan,
                p,
                r,
                Some((r, close)),
                backslash,
                false,
                m,
            ));
        }
        // `(?:\[([^\[\]]+)\])?(?=(\\)?\+)`, then the mark is `+`
        let mut lists = Vec::with_capacity(2);
        if let Some(close) = attrlist_at(scan, r) {
            lists.push((Some((r, close)), close + 1));
        }
        lists.push((None, r));
        for (list, k) in lists {
            let escaped = scan.at(k) == Some('\\');
            if scan.at(k + usize::from(escaped)) != Some('+') {
                continue;
            }
            if let Some(m) = pass_content(scan, k + usize::from(escaped), &['+']) {
                return Some(inline_pass_outcome(scan, p, r, list, backslash, escaped, m));
            }
        }
    }
    None
}

/// `InlinePassRx[true]` (compat mode): `` `text` `` and `` [attrs]`text` ``, a monospace
/// passthrough whose content gets the basic substitutions.
///
/// ```text
/// (^|[^`\p{Word}])(?:(\Z)()|\[([^\[\]]+)\](?=(\\))?)?(\5?(`)([^`\s]|[^`\s].*?\S)\7)(?![`\p{Word}])
/// ```
fn compat_inline_pass(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    // `(^|[^`\p{Word}])`: the match starts at a line start, or after such a character
    let mut starts = Vec::with_capacity(2);
    if p == 0 || scan.at(p - 1) == Some('\n') {
        starts.push((p, None));
    }
    let c = scan.at(p)?;
    if c != '`' && !is_word_char(c) {
        starts.push((p + 1, Some(c)));
    }
    for (r, preceding) in starts {
        let mut lists = Vec::with_capacity(2);
        if let Some(close) = attrlist_at(scan, r) {
            lists.push((Some((r, close)), close + 1));
        }
        lists.push((None, r));
        for (list, k) in lists {
            // `(?=(\\))?` after an attribute list, then `\5?`
            let escaped = list.is_some() && scan.at(k) == Some('\\');
            let mark = k + usize::from(escaped);
            if scan.at(mark) != Some('`') || !scan.is(mark + 1, |c| c != '`' && !is_space(c)) {
                continue;
            }
            let Some(close) = (mark + 1..scan.view.len()).find(|&e| {
                scan.at(e) == Some('`')
                    && (e == mark + 2 || scan.is(e - 1, |c| !is_space(c)))
                    && e > mark + 1
                    && !scan.is(e + 1, |c| c == '`' || is_word_char(c))
            }) else {
                continue;
            };
            let end = close + 1;
            if escaped {
                // `[attrs]\`text``: the backslash goes, the rest is text
                return Some((end, Outcome::Escape(k)));
            }
            let backslash = preceding == Some('\\');
            if list.is_none() && backslash {
                // `\`text``: the backslash goes, the rest is text
                return Some((end, Outcome::Escape(p)));
            }
            let mut build = scan.new_build(PASS);
            build.subs = Subs::BASIC;
            let mut start = mark;
            match list {
                // `\[attrs]`text``: the backslash goes, the attribute list is text
                Some(_) if backslash => build.drop = Some(p),
                Some((open, close)) => {
                    build.token(scan, L_BRACKET, open..open + 1);
                    build.token(scan, ATTRLIST, open + 1..close);
                    build.token(scan, R_BRACKET, close..close + 1);
                    start = open;
                }
                None => {}
            }
            build.token(scan, PASS_MARK, mark..mark + 1);
            build.text(scan, mark + 1..close, false);
            build.token(scan, PASS_MARK, close..end);
            return Some((end, build.done(start..end)));
        }
    }
    None
}

/// `(\+|`)(\S|\S.*?\S)\7(?!\p{Word})` at `i`, the mark being one of `marks`; returns the
/// range of the content (between the marks).
fn pass_content(scan: &Scan<'_>, i: usize, marks: &[char]) -> Option<Range<usize>> {
    let mark = scan.at(i).filter(|m| marks.contains(m))?;
    let c0 = i + 1;
    if !scan.is(c0, |c| !is_space(c)) {
        return None;
    }
    (c0 + 1..scan.view.len())
        .find(|&k| {
            scan.at(k) == Some(mark)
                && scan.is(k - 1, |c| !is_space(c))
                && !scan.is(k + 1, is_word_char)
        })
        .map(|k| c0..k)
}

/// What `extract_passthroughs` does with a match of `InlinePassRx`. `r` is where the match
/// starts after the preceding character, `list` the attribute list, `backslash` whether
/// the preceding character is a `\` that escapes it, `escaped` whether a `\` escapes the
/// mark, `content` what is between the marks.
fn inline_pass_outcome(
    scan: &Scan<'_>,
    p: usize,
    r: usize,
    list: Option<(usize, usize)>,
    backslash: bool,
    escaped: bool,
    content: Range<usize>,
) -> (usize, Outcome) {
    let end = content.end + 1;
    let mark = content.start - 1;
    if escaped {
        // the mark is escaped: the backslash goes, the rest is text
        return (end, Outcome::Escape(mark - 1));
    }
    let legacy = list.is_some_and(|(open, close)| is_legacy(scan, &(open + 1..close)));
    let mut build = scan.new_build(PASS);
    build.subs = Subs::BASIC;
    let mut start = mark;
    match list {
        Some(_) if backslash => {
            if legacy && scan.at(mark) == Some('`') {
                return (end, Outcome::Keep);
            }
            // `\[attrs]+text+`: the attribute list is text
            build.drop = Some(p);
        }
        Some((open, close)) => {
            if legacy && scan.at(mark) == Some('+') {
                build.subs = Subs::NORMAL;
            }
            build.token(scan, L_BRACKET, open..open + 1);
            build.token(scan, ATTRLIST, open + 1..close);
            build.token(scan, R_BRACKET, close..close + 1);
            start = open;
        }
        None => {}
    }
    debug_assert!(start >= r);
    build.token(scan, PASS_MARK, mark..mark + 1);
    build.text(scan, content.clone(), false);
    build.token(scan, PASS_MARK, content.end..end);
    (end, build.done(start..end))
}

/// `InlineStemMacroRx`: `stem:[text]`, `latexmath:[text]`, `asciimath:[text]`.
///
/// ```text
/// \\?(stem|(?:latex|ascii)math):([a-z]+(?:,[a-z-]+)*)?\[(.*?[^\\])\]
/// ```
fn stem(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    let q = p + usize::from(scan.at(p) == Some('\\'));
    let name = ["stem:", "latexmath:", "asciimath:"]
        .into_iter()
        .find(|n| scan.starts_with(q, n))?;
    let t = q + name.len();
    let l = pass_subs_at(scan, t)?;
    let (text, end) = scan.bracket_text(l + 1)?;
    if text.is_empty() {
        return None;
    }
    if q > p {
        return Some((end, Outcome::Escape(p)));
    }
    let mut build = scan.new_build(PASS);
    build.subs = if l > t {
        named_subs(scan, t..l)
    } else {
        Subs::BASIC
    };
    build.token(scan, MACRO_NAME, q..t);
    build.token(scan, MACRO_TARGET, t..l);
    build.token(scan, L_BRACKET, l..l + 1);
    build.text(scan, text.clone(), true);
    build.token(scan, R_BRACKET, text.end..end);
    Some((end, build.done(p..end)))
}

/// `r` without the whitespace at its ends (`strip`).
fn trimmed(scan: &Scan<'_>, mut r: Range<usize>) -> Range<usize> {
    while r.start < r.end && scan.is(r.start, char::is_whitespace) {
        r.start += 1;
    }
    while r.end > r.start && scan.is(r.end - 1, char::is_whitespace) {
        r.end -= 1;
    }
    r
}

/// `(.*?[^\\])\]` from `i` (after the `[`): text that is not empty.
fn bracket_text_not_empty(scan: &Scan<'_>, i: usize) -> Option<(Range<usize>, usize)> {
    scan.bracket_text(i).filter(|(text, _)| !text.is_empty())
}

/// `InlineKbdBtnMacroRx`: `kbd:[keys]`, `btn:[label]`.
///
/// ```text
/// (\\)?(kbd|btn):\[(.*?[^\\])\]
/// ```
fn kbd_btn(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    let q = p + usize::from(scan.at(p) == Some('\\'));
    let (name, kind) = [("kbd:[", KBD), ("btn:[", BUTTON)]
        .into_iter()
        .find(|(n, _)| scan.starts_with(q, n))?;
    let l = q + name.len() - 1;
    let (text, end) = bracket_text_not_empty(scan, l + 1)?;
    if q > p {
        return Some((end, Outcome::Escape(p)));
    }
    let mut build = scan.new_build(kind);
    build.name(scan, q..l);
    let value = trimmed(scan, text.clone());
    build.bracket_with(scan, l, text, value, true);
    Some((end, build.done(p..end)))
}

/// `InlineMenuMacroRx`: `menu:name[path]`.
///
/// ```text
/// \\?menu:(\p{Word}+|[\p{Word}&][^\n\[]*[^\s\[])\[ *(?:|(.*?[^\\]))\]
/// ```
fn menu_macro(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    let q = p + usize::from(scan.at(p) == Some('\\'));
    if !scan.starts_with(q, "menu:") {
        return None;
    }
    let t = q + 5;
    if !scan.is(t, |c| is_word_char(c) || c == '&') {
        return None;
    }
    let l = (t + 1..scan.view.len()).find(|&k| matches!(scan.at(k), Some('[' | '\n')))?;
    let one_word = l == t + 1 && scan.is(t, is_word_char);
    if scan.at(l) != Some('[') || !(one_word || (l > t + 1 && !scan.is(l - 1, is_space))) {
        return None;
    }
    let mut s = l + 1;
    while scan.at(s) == Some(' ') {
        s += 1;
    }
    let (text, end) = scan.bracket_text(s)?;
    if q > p {
        return Some((end, Outcome::Escape(p)));
    }
    let mut build = scan.new_build(MENU);
    build.name(scan, q..t);
    build.target(scan, t..l);
    build.token(scan, L_BRACKET, l..l + 1);
    build.text(scan, text.clone(), true);
    build.token(scan, R_BRACKET, text.end..end);
    Some((end, build.done(p..end)))
}

/// `InlineMenuRx`: `"Menu > Item"`.
///
/// ```text
/// \\?"([\p{Word}&][^"]*?[ \n]+&gt;[ \n]+[^"]*)"
/// ```
fn menu_quoted(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    let q = p + usize::from(scan.at(p) == Some('\\'));
    if scan.at(q) != Some('"') || !scan.is(q + 1, |c| is_word_char(c) || c == '&') {
        return None;
    }
    let close = (q + 2..scan.view.len()).find(|&k| scan.at(k) == Some('"'))?;
    let menu = (q + 2..close).any(|k| {
        scan.is(k, |c| c == ' ' || c == '\n')
            && scan.starts_with(k + 1, "&gt;")
            && scan.is(k + 5, |c| c == ' ' || c == '\n')
    });
    if !menu {
        return None;
    }
    let end = close + 1;
    if q > p {
        return Some((end, Outcome::Escape(p)));
    }
    let mut build = scan.new_build(MENU);
    build.token(scan, MACRO_MARK, q..q + 1);
    build.text(scan, q + 1..close, false);
    build.token(scan, MACRO_MARK, close..end);
    Some((end, build.done(p..end)))
}

/// `InlineImageMacroRx`: `image:target[alt,width,height]`, `icon:target[size]`.
///
/// ```text
/// \\?i(?:mage|con):([^:\s\[](?:[^\n\[]*[^\s\[])?)\[(|.*?[^\\])\]
/// ```
fn image(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    let q = p + usize::from(scan.at(p) == Some('\\'));
    let name = ["image:", "icon:"]
        .into_iter()
        .find(|n| scan.starts_with(q, n))?;
    let t = q + name.len();
    if !scan.is(t, |c| c != ':' && c != '[' && !is_space(c)) {
        return None;
    }
    let l = (t + 1..scan.view.len()).find(|&k| matches!(scan.at(k), Some('[' | '\n')))?;
    if scan.at(l) != Some('[') || scan.is(l - 1, is_space) {
        return None;
    }
    let (text, end) = scan.bracket_text(l + 1)?;
    if q > p {
        return Some((end, Outcome::Escape(p)));
    }
    let mut build = scan.new_build(INLINE_IMAGE);
    build.name(scan, q..t);
    build.target(scan, t..l);
    if name == "image:" {
        // the alt text is the first positional attribute
        let value = first_positional(&scan.view.chars, text.clone()).unwrap_or(text.end..text.end);
        build.bracket_with(scan, l, text, value, true);
    } else {
        build.token(scan, L_BRACKET, l..l + 1);
        build.token(scan, ATTRLIST, text.clone());
        build.token(scan, R_BRACKET, text.end..end);
    }
    Some((end, build.done(p..end)))
}

/// `InlineIndextermMacroRx`: `indexterm:[terms]`, `indexterm2:[term]`, `(((terms)))`,
/// `((term))`.
///
/// ```text
/// \\?(?:(indexterm2?):\[(.*?[^\\])\]|\(\((.+?)\)\)(?!\)))
/// ```
fn indexterm(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    let q = p + usize::from(scan.at(p) == Some('\\'));
    if let Some(name) = ["indexterm:[", "indexterm2:["]
        .into_iter()
        .find(|n| scan.starts_with(q, n))
    {
        let l = q + name.len() - 1;
        let (text, end) = bracket_text_not_empty(scan, l + 1)?;
        if q > p {
            return Some((end, Outcome::Escape(p)));
        }
        let mut build = scan.new_build(INDEXTERM);
        build.name(scan, q..l);
        if name == "indexterm:[" {
            build.token(scan, L_BRACKET, l..l + 1);
            build.token(scan, ATTRLIST, text.clone());
            build.token(scan, R_BRACKET, text.end..end);
        } else {
            // the term, or its first positional attribute if it has attributes
            let mut value = trimmed(scan, text.clone());
            if (text.clone()).any(|k| scan.at(k) == Some('=')) {
                value = first_positional(&scan.view.chars, value.clone()).unwrap_or(value);
            }
            build.bracket_with(scan, l, text, value, true);
        }
        return Some((end, build.done(p..end)));
    }
    if !scan.starts_with(q, "((") {
        return None;
    }
    let s = q + 2;
    let e = (s + 1..scan.view.len())
        .find(|&e| scan.starts_with(e, "))") && scan.at(e + 2) != Some(')'))?;
    let end = e + 2;
    let opens = scan.at(s) == Some('(');
    let closes = scan.at(e - 1) == Some(')');
    // the view range of the `((term))` that shows its term, and of the term
    let (visible, term) = if q > p {
        if !(opens && closes && e - s >= 2) {
            return Some((end, Outcome::Escape(p)));
        }
        // `\(((term)))`: the outer parentheses are text, the term shows
        (q + 1..end - 1, s + 1..e - 1)
    } else if opens && closes && e - s >= 2 {
        // `(((terms)))`: a concealed index term
        let mut build = scan.new_build(INDEXTERM);
        build.token(scan, MACRO_MARK, q..s + 1);
        build.token(scan, ATTRLIST, s + 1..e - 1);
        build.token(scan, MACRO_MARK, e - 1..end);
        return Some((end, build.done(p..end)));
    } else if opens {
        (q + 1..end, s + 1..e)
    } else if closes {
        (q..end - 1, s..e - 1)
    } else {
        (q..end, s..e)
    };
    let mut build = scan.new_build(INDEXTERM);
    if q > p {
        build.drop = Some(p);
    }
    build.token(scan, MACRO_MARK, visible.start..visible.start + 2);
    let term = trimmed(scan, term);
    // `term >> see` or `term &> see also`
    let see = (term.clone())
        .find(|&k| scan.starts_with(k, " &gt;&gt; ") || scan.starts_with(k, " &amp;&gt; "));
    let shown = term.start..see.unwrap_or(term.end);
    build.text(scan, shown.clone(), false);
    build.token(scan, ATTRLIST, shown.end..term.end);
    build.token(scan, MACRO_MARK, visible.end - 2..visible.end);
    Some((end, build.done(visible)))
}

/// `InlineFootnoteMacroRx`: `footnote:[text]`, `footnote:id[text]`, `footnoteref:[id,text]`.
///
/// ```text
/// \\?footnote(?:(ref):|:([\p{Word}-]+)?)\[(?:|(.*?[^\\]))\](?!</a>)
/// ```
fn footnote(scan: &Scan<'_>, p: usize) -> Option<(usize, Outcome)> {
    let q = p + usize::from(scan.at(p) == Some('\\'));
    let (t, l) = if scan.starts_with(q, "footnoteref:[") {
        (q + 12, q + 12)
    } else if scan.starts_with(q, "footnote:") {
        let t = q + 9;
        let mut l = t;
        while scan.is(l, |c| is_word_char(c) || c == '-') {
            l += 1;
        }
        if scan.at(l) != Some('[') {
            return None;
        }
        (t, l)
    } else {
        return None;
    };
    let (text, end) = scan.bracket_text(l + 1)?;
    if q > p {
        return Some((end, Outcome::Escape(p)));
    }
    let reference = t == q + 12;
    if text.is_empty() && (reference || l == t) {
        // `footnoteref:[]`, `footnote:[]`
        return Some((end, Outcome::Keep));
    }
    let mut build = scan.new_build(FOOTNOTE);
    build.name(scan, q..t);
    build.target(scan, t..l);
    build.token(scan, L_BRACKET, l..l + 1);
    let mut content = text.clone();
    if reference {
        // `id,text`
        let comma = (text.clone()).find(|&k| scan.at(k) == Some(','));
        let id = text.start..comma.unwrap_or(text.end);
        build.target(scan, id.clone());
        content = match comma {
            Some(c) => {
                build.token(scan, COMMA, c..c + 1);
                c + 1..text.end
            }
            None => text.end..text.end,
        };
    }
    let value = trimmed(scan, content);
    if !value.is_empty() {
        build.text(scan, value, true);
    }
    build.token(scan, R_BRACKET, text.end..end);
    Some((end, build.done(p..end)))
}
