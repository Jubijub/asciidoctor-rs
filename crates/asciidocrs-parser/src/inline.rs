//! Inline markup: spans (strong, emphasis, code, mark, superscript, subscript, curved
//! quotes).
//!
//! Asciidoctor does not parse inline markup, it rewrites the text with a sequence of regular
//! expression substitutions (`QUOTE_SUBS` in `lib/asciidoctor.rb`), each pass running over
//! the output of the previous one. Which spans you get depends on that order, so this module
//! emulates it: the text is a sequence of atoms (characters, or spans made by an earlier
//! pass), and each pass scans it the way its regular expression would.
//!
//! Where a regular expression would match across the boundary of a span made by an earlier
//! pass (Asciidoctor then produces badly nested HTML), this emulation does not: spans are
//! opaque atoms here, so the tree stays well formed. To the later passes, a span atom looks
//! like what Asciidoctor puts in the text for it: HTML tags (`<strong>...</strong>`), or for
//! curved quotes character references (`&#8220;...&#8221;`). So the character before a span
//! is `>` or `;`, and inside a span, the text starts after `>` or `;` (not at a line start).
//!
//! Attribute references (`{name}`) are found after the quote passes, as Asciidoctor
//! substitutes them after quotes: an attribute value is never parsed for spans.
//!
//! Macros (links, cross references, images, footnotes...) are found after them, in
//! `macros.rs`: they see the values of the attribute references.
//!
//! Passthroughs (`+text+`, `+++text+++`, `pass:[text]`, ...) are taken out first, as
//! Asciidoctor does: to the other passes they are opaque atoms, and their content gets the
//! substitutions of the passthrough (none, special characters, or those `pass:q[]` names).
//!
//! Hard line breaks (` +` at the end of a line) are found after the macros, as Asciidoctor's
//! post replacements.
//!
//! The substitutions run in the order a `subs` attribute or a `pass:` macro names them in
//! ([`Order`]). NOTE: except that spans and macros made before the special characters are
//! escaped (`subs="quotes+"`) stay what they are, where Asciidoctor shows their HTML tags.
//!
//! Replacements are applied to the text of the ASG (`subs.rs`).

mod macros;

use std::collections::HashMap;
use std::ops::Range;

use crate::lines::is_word_char;
use crate::syntax::SyntaxKind::{self, *};

/// An inline element. Offsets are into the text given to [`parse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    /// Plain text: a run of consecutive characters.
    Text(Range<usize>),
    Span(Span),
    /// An attribute reference, braces included: `{name}`, `{set:name:value}`,
    /// `{counter:name}`.
    Reference(Range<usize>),
    /// An inline macro: a link, a cross reference, an image...
    Macro(Macro),
    /// A hard line break: the ` +` at the end of a line.
    Break(Range<usize>),
}

/// A link (`LINK`) or cross reference (`XREF`): a URL, a `link:`, `mailto:` or `xref:`
/// macro, an email address, `<url>` or `<<id,text>>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Macro {
    pub kind: SyntaxKind,
    /// The parts, in order and contiguous.
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// A token: the macro name, a piece of the target, a bracket, an attribute list...
    Token(SyntaxKind, Range<usize>),
    /// An attribute reference in the target.
    Reference(Range<usize>),
    /// The text of a link and the like (`LINK_TEXT`), or the content of a passthrough (`PASS_CONTENT`).
    Text(Range<usize>, Vec<Inline>),
}

impl Part {
    pub fn range(&self) -> Range<usize> {
        match self {
            Part::Token(_, r) | Part::Reference(r) | Part::Text(r, _) => r.clone(),
        }
    }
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
            Inline::Reference(r) | Inline::Break(r) => r.clone(),
            Inline::Macro(m) => {
                m.parts.first().map_or(0, |p| p.range().start)
                    ..m.parts.last().map_or(0, |p| p.range().end)
            }
        }
    }
}

/// The result of parsing a run of inline markup.
#[derive(Debug, Clone, Default)]
pub struct Parsed {
    pub inlines: Vec<Inline>,
    /// Offsets of the backslashes that escape markup; they are not part of the text.
    pub escapes: Vec<usize>,
    /// The values of the attribute references that resolve, by offset.
    pub values: HashMap<usize, String>,
    /// The substitutions these values get, by offset, when they aren't the usual ones
    /// ([`Subs::unusual_after_attributes`]).
    pub values_subs: HashMap<usize, Subs>,
}

#[derive(Debug, Clone)]
enum Atom {
    Ch(usize, char),
    Span(Box<SpanAtom>),
    /// What precedes or follows the content of a span in Asciidoctor's output, put around
    /// the children of a span while a pass runs over them.
    Edge(char),
    /// An attribute reference.
    Ref(Range<usize>),
    /// A link or cross reference.
    Macro(Box<MacroAtom>),
    /// A hard line break: the ` +` at the end of a line, at this offset.
    Break(usize),
    /// The start or end tag of a span, for [`overlaps`] only.
    Tag(Tag),
}

/// The start or end tag of a span in Asciidoctor's output, at the range of its mark.
#[derive(Debug, Clone)]
struct Tag {
    span: usize,
    opens: bool,
    mark: Range<usize>,
    entities: bool,
}

#[derive(Debug, Clone)]
struct MacroAtom {
    kind: SyntaxKind,
    parts: Vec<PartAtom>,
    /// For a passthrough, the substitutions its content gets.
    subs: Subs,
}

#[derive(Debug, Clone)]
enum PartAtom {
    Token(SyntaxKind, Range<usize>),
    Ref(Range<usize>),
    Text(Range<usize>, Vec<Atom>),
}

impl PartAtom {
    fn range(&self) -> Range<usize> {
        match self {
            PartAtom::Token(_, r) | PartAtom::Ref(r) | PartAtom::Text(r, _) => r.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct SpanAtom {
    pass: &'static Pass,
    attrlist: Option<Range<usize>>,
    open: Range<usize>,
    close: Range<usize>,
    children: Vec<Atom>,
}

impl Atom {
    fn ch(&self) -> Option<char> {
        match self {
            Atom::Ch(_, c) | Atom::Edge(c) => Some(*c),
            Atom::Span(_) | Atom::Ref(_) | Atom::Macro(_) | Atom::Break(_) | Atom::Tag(_) => None,
        }
    }

    /// The character a regex sees just before what follows this atom.
    fn last_char(&self) -> char {
        match self {
            // `&`, `<` and `>` are `&amp;`, `&lt;` and `&gt;` by then
            Atom::Ch(_, '&' | '<' | '>') => ';',
            Atom::Ch(_, c) | Atom::Edge(c) => *c,
            Atom::Span(s) if s.pass.entities => ';',
            Atom::Tag(t) if t.entities => ';',
            // `PASS_END`, the end of the placeholder of a passthrough
            Atom::Macro(m) if m.kind == PASS => '\u{97}',
            // `<br>`
            Atom::Span(_) | Atom::Macro(_) | Atom::Break(_) | Atom::Tag(_) => '>',
            Atom::Ref(_) => '}',
        }
    }

    fn is(&self, c: char) -> bool {
        self.ch() == Some(c)
    }

    fn offset(&self) -> usize {
        match self {
            Atom::Ch(o, _) => *o,
            Atom::Span(s) => s.attrlist.as_ref().map_or(s.open.start, |a| a.start),
            Atom::Ref(r) => r.start,
            Atom::Macro(m) => m.parts[0].range().start,
            Atom::Break(o) => *o,
            Atom::Tag(t) => t.mark.start,
            Atom::Edge(_) => unreachable!("an edge is never part of a span"),
        }
    }

    fn end(&self) -> usize {
        match self {
            Atom::Ch(o, c) => o + c.len_utf8(),
            Atom::Span(s) => s.close.end,
            Atom::Ref(r) => r.end,
            Atom::Macro(m) => m.parts[m.parts.len() - 1].range().end,
            Atom::Break(o) => o + 2,
            Atom::Tag(t) => t.mark.end,
            Atom::Edge(_) => unreachable!("an edge is never part of a span"),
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

/// The ASCII characters of a text: a pass whose marks aren't among them has nothing to find, so
/// it doesn't run (Asciidoctor looks for them in the text too, before most of its passes).
#[derive(Debug, Clone, Copy, Default)]
struct Chars(u128);

impl Chars {
    fn of(text: &str) -> Self {
        let mut chars = Self::default();
        chars.add(text);
        chars
    }

    fn add(&mut self, text: &str) {
        for b in text.bytes().filter(u8::is_ascii) {
            self.0 |= 1 << b;
        }
    }

    fn has(self, c: char) -> bool {
        c.is_ascii() && self.0 & (1 << c as u32) != 0
    }

    fn any(self, chars: &str) -> bool {
        chars.chars().any(|c| self.has(c))
    }
}

/// What the content of a span may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Content {
    /// `(\S|\S.*?\S)`, after a character that may precede the span or a line start.
    Constrained,
    /// `(.+?)`, anywhere.
    Unconstrained,
    /// `(\S+?)`, anywhere (superscript and subscript).
    NoSpace,
}

#[derive(Debug)]
struct Pass {
    kind: SyntaxKind,
    mark: SyntaxKind,
    open: &'static str,
    close: &'static str,
    content: Content,
    /// Characters, besides word characters, that may not precede a constrained span.
    not_before: &'static str,
    /// Characters, besides word characters, that may not follow a constrained span.
    not_after: &'static str,
    /// Whether Asciidoctor renders the span with character references rather than tags.
    entities: bool,
}

const fn pass(
    kind: SyntaxKind,
    mark: SyntaxKind,
    open: &'static str,
    close: &'static str,
    content: Content,
    not_before: &'static str,
) -> Pass {
    Pass {
        kind,
        mark,
        open,
        close,
        content,
        not_before,
        not_after: "",
        entities: false,
    }
}

/// The passes of `QUOTE_SUBS[false]`, in their order.
static PASSES: [Pass; 12] = [
    pass(
        STRONG_SPAN,
        STRONG_MARK,
        "**",
        "**",
        Content::Unconstrained,
        "",
    ),
    pass(
        STRONG_SPAN,
        STRONG_MARK,
        "*",
        "*",
        Content::Constrained,
        ";:}",
    ),
    Pass {
        entities: true,
        ..pass(
            DOUBLE_QUOTED_SPAN,
            CURVED_QUOTE_MARK,
            "\"`",
            "`\"",
            Content::Constrained,
            ";:}",
        )
    },
    Pass {
        entities: true,
        ..pass(
            SINGLE_QUOTED_SPAN,
            CURVED_QUOTE_MARK,
            "'`",
            "`'",
            Content::Constrained,
            ";:`}",
        )
    },
    pass(CODE_SPAN, CODE_MARK, "``", "``", Content::Unconstrained, ""),
    Pass {
        not_after: "\"'`",
        ..pass(
            CODE_SPAN,
            CODE_MARK,
            "`",
            "`",
            Content::Constrained,
            ";:\"'`}",
        )
    },
    pass(
        EMPHASIS_SPAN,
        EMPHASIS_MARK,
        "__",
        "__",
        Content::Unconstrained,
        "",
    ),
    pass(
        EMPHASIS_SPAN,
        EMPHASIS_MARK,
        "_",
        "_",
        Content::Constrained,
        ";:}",
    ),
    pass(MARK_SPAN, MARK_MARK, "##", "##", Content::Unconstrained, ""),
    pass(MARK_SPAN, MARK_MARK, "#", "#", Content::Constrained, "&;:}"),
    pass(
        SUPERSCRIPT_SPAN,
        SUPERSCRIPT_MARK,
        "^",
        "^",
        Content::NoSpace,
        "",
    ),
    pass(
        SUBSCRIPT_SPAN,
        SUBSCRIPT_MARK,
        "~",
        "~",
        Content::NoSpace,
        "",
    ),
];

/// The passes of `QUOTE_SUBS[true]` (`compat-mode`), in their order: ``` ``text'' ``` and
/// `` `text' `` are curved quotes, `'text'` is emphasis, `+text+` and `++text++` are
/// monospace, and `` `text` `` is a passthrough (see `inline/macros.rs`).
static COMPAT_PASSES: [Pass; 13] = [
    pass(
        STRONG_SPAN,
        STRONG_MARK,
        "**",
        "**",
        Content::Unconstrained,
        "",
    ),
    pass(
        STRONG_SPAN,
        STRONG_MARK,
        "*",
        "*",
        Content::Constrained,
        ";:}",
    ),
    Pass {
        entities: true,
        ..pass(
            DOUBLE_QUOTED_SPAN,
            CURVED_QUOTE_MARK,
            "``",
            "''",
            Content::Constrained,
            ";:}",
        )
    },
    pass(
        EMPHASIS_SPAN,
        EMPHASIS_MARK,
        "'",
        "'",
        Content::Constrained,
        ";:}",
    ),
    Pass {
        entities: true,
        ..pass(
            SINGLE_QUOTED_SPAN,
            CURVED_QUOTE_MARK,
            "`",
            "'",
            Content::Constrained,
            ";:}",
        )
    },
    pass(CODE_SPAN, CODE_MARK, "++", "++", Content::Unconstrained, ""),
    pass(CODE_SPAN, CODE_MARK, "+", "+", Content::Constrained, ";:}"),
    pass(
        EMPHASIS_SPAN,
        EMPHASIS_MARK,
        "__",
        "__",
        Content::Unconstrained,
        "",
    ),
    pass(
        EMPHASIS_SPAN,
        EMPHASIS_MARK,
        "_",
        "_",
        Content::Constrained,
        ";:}",
    ),
    pass(MARK_SPAN, MARK_MARK, "##", "##", Content::Unconstrained, ""),
    pass(MARK_SPAN, MARK_MARK, "#", "#", Content::Constrained, "&;:}"),
    pass(
        SUPERSCRIPT_SPAN,
        SUPERSCRIPT_MARK,
        "^",
        "^",
        Content::NoSpace,
        "",
    ),
    pass(
        SUBSCRIPT_SPAN,
        SUBSCRIPT_MARK,
        "~",
        "~",
        Content::NoSpace,
        "",
    ),
];

/// A set of substitutions (`SUB_GROUPS` and `NORMAL_SUBS` in `substitutors.rb`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Subs {
    pub specialchars: bool,
    pub quotes: bool,
    pub attributes: bool,
    pub replacements: bool,
    pub macros: bool,
    pub post_replacements: bool,
    /// Only for blocks: callouts in verbatim text (`<1>`).
    pub callouts: bool,
    /// The order they apply in.
    pub order: Order,
}

/// The order substitutions apply in: the usual one (that of `NORMAL_SUBS`), unless a `subs`
/// attribute or a `pass:` macro names them in another (`subs="attributes,quotes"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Order([Option<Sub>; 7]);

/// A substitution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sub {
    SpecialChars,
    Quotes,
    Attributes,
    Replacements,
    Macros,
    PostReplacements,
    Callouts,
}

impl Sub {
    /// All of them, in the usual order.
    const USUAL: [Sub; 7] = [
        Sub::SpecialChars,
        Sub::Quotes,
        Sub::Attributes,
        Sub::Replacements,
        Sub::Macros,
        Sub::PostReplacements,
        Sub::Callouts,
    ];

    /// The substitutions a name or group stands for (`SUB_GROUPS`, `SUB_HINTS`), in a block
    /// or (`inline`) in a macro; none for an unknown name.
    fn named(name: &str, inline: bool) -> &'static [Sub] {
        match name {
            "normal" => &Self::USUAL[..6],
            "verbatim" if !inline => &[Sub::SpecialChars, Sub::Callouts],
            "specialchars" | "specialcharacters" => &[Sub::SpecialChars],
            "quotes" => &[Sub::Quotes],
            "attributes" => &[Sub::Attributes],
            "replacements" => &[Sub::Replacements],
            "macros" => &[Sub::Macros],
            "post_replacements" => &[Sub::PostReplacements],
            "callouts" if !inline => &[Sub::Callouts],
            "n" if inline => &Self::USUAL[..6],
            "verbatim" | "v" | "c" if inline => &[Sub::SpecialChars],
            "q" if inline => &[Sub::Quotes],
            "a" if inline => &[Sub::Attributes],
            "r" if inline => &[Sub::Replacements],
            "m" if inline => &[Sub::Macros],
            "p" if inline => &[Sub::PostReplacements],
            _ => &[],
        }
    }
}

impl Subs {
    pub const NONE: Subs = Subs {
        specialchars: false,
        quotes: false,
        attributes: false,
        replacements: false,
        macros: false,
        post_replacements: false,
        callouts: false,
        order: Order([None; 7]),
    };
    pub const BASIC: Subs = Subs {
        specialchars: true,
        ..Subs::NONE
    };
    pub const NORMAL: Subs = Subs {
        specialchars: true,
        quotes: true,
        attributes: true,
        replacements: true,
        macros: true,
        post_replacements: true,
        callouts: false,
        order: Order([None; 7]),
    };
    /// `VERBATIM_SUBS`.
    pub const VERBATIM: Subs = Subs {
        specialchars: true,
        callouts: true,
        ..Subs::NONE
    };

    /// The default substitutions of the text of a block of this context (`commit_subs`):
    /// normal for a paragraph or verse, none for a passthrough or comment, special characters
    /// for stem, verbatim (with callouts) for listing and literal.
    pub fn for_context(context: &str) -> Subs {
        match context {
            "paragraph" | "verse" | "normal" => Subs::NORMAL,
            "pass" | "comment" => Subs::NONE,
            "stem" | "latexmath" | "asciimath" => Subs::BASIC,
            _ => Subs::VERBATIM,
        }
    }

    /// Whether these substitutions do more to the text than the verbatim ones: whether it
    /// is inline markup rather than lines kept as they are.
    pub fn is_inline(self) -> bool {
        self.quotes || self.attributes || self.replacements || self.macros || self.post_replacements
    }

    /// The substitutions of a block (`resolve_block_subs`), from its `subs` attribute and its
    /// default ones: names and groups (`normal`, `verbatim`, `specialchars`, `none`), with
    /// `+name` (after the defaults), `name+` (before them) and `-name` modifiers. Unknown
    /// names are left out.
    pub fn resolve_block(spec: &str, defaults: Subs) -> Subs {
        Self::resolve(spec, Some(defaults), false)
    }

    /// The substitutions a `pass:` or `stem:` macro names (`resolve_pass_subs`): names,
    /// one-letter hints (`q`, `a`, ...) and groups (`normal`, `none`, ...), with `+name`,
    /// `name+` and `-name` modifiers (relative to none). Unknown names are left out.
    pub fn resolve_inline(spec: &str) -> Subs {
        Self::resolve(spec, None, true)
    }

    /// `resolve_subs`
    fn resolve(spec: &str, defaults: Option<Subs>, inline: bool) -> Subs {
        let spec: String = spec.chars().filter(|&c| c != ' ').collect();
        let modifiers = spec
            .split(',')
            .any(|k| k.len() > 1 && (k.starts_with(['+', '-']) || k.ends_with('+')));
        let mut subs: Option<Vec<Sub>> = None;
        for key in spec.split(',') {
            let (key, op) = match key {
                k if modifiers && k.starts_with(['+', '-']) => k.split_at(1),
                k if modifiers && k.ends_with('+') => (&k[..k.len() - 1], "<"),
                k => (k, ""),
            };
            let (key, op) = if matches!(key, "+" | "-") {
                (op, key)
            } else {
                (key, op)
            };
            let named = Sub::named(key, inline);
            let current = subs.get_or_insert_with(|| match defaults {
                Some(defaults) if !op.is_empty() => defaults.sequence(),
                _ => Vec::new(),
            });
            match op {
                "-" => current.retain(|s| !named.contains(s)),
                "<" => {
                    current.splice(0..0, named.iter().copied());
                }
                _ => current.extend(named),
            }
        }
        Self::from_sequence(&subs.unwrap_or_default())
    }

    /// These substitutions, in the order they apply in.
    fn sequence(self) -> Vec<Sub> {
        let order = match self.order.0 {
            [None, ..] => Sub::USUAL.map(Some),
            order => order,
        };
        order
            .into_iter()
            .flatten()
            .filter(|&sub| self.has(sub))
            .collect()
    }

    /// The substitutions of `sequence`, in its order; the first occurrence of one counts.
    fn from_sequence(sequence: &[Sub]) -> Subs {
        let mut subs = Subs::NONE;
        let mut order = [None; 7];
        let mut n = 0;
        for (k, &sub) in sequence.iter().enumerate() {
            if sequence[..k].contains(&sub) {
                continue;
            }
            // callouts are looked for in text with its special characters escaped
            if sub == Sub::Callouts && !subs.specialchars {
                continue;
            }
            match sub {
                Sub::SpecialChars => subs.specialchars = true,
                Sub::Quotes => subs.quotes = true,
                Sub::Attributes => subs.attributes = true,
                Sub::Replacements => subs.replacements = true,
                Sub::Macros => subs.macros = true,
                Sub::PostReplacements => subs.post_replacements = true,
                Sub::Callouts => subs.callouts = true,
            }
            order[n] = Some(sub);
            n += 1;
        }
        let relevant = |sub: &Sub| *sub != Sub::Callouts;
        let usual = subs.sequence().into_iter().filter(relevant);
        if !order.into_iter().flatten().filter(relevant).eq(usual) {
            subs.order = Order(order);
        }
        subs
    }

    /// These substitutions, after the attributes.
    pub(crate) fn after_attributes(self) -> Subs {
        let mut sequence = self.sequence();
        sequence.insert(0, Sub::Attributes);
        Self::from_sequence(&sequence)
    }

    /// These substitutions, then those of `after`.
    pub(crate) fn and(self, after: Subs) -> Subs {
        let mut sequence = self.sequence();
        sequence.extend(after.sequence());
        Self::from_sequence(&sequence)
    }

    fn has(self, sub: Sub) -> bool {
        match sub {
            Sub::SpecialChars => self.specialchars,
            Sub::Quotes => self.quotes,
            Sub::Attributes => self.attributes,
            Sub::Replacements => self.replacements,
            Sub::Macros => self.macros,
            Sub::PostReplacements => self.post_replacements,
            Sub::Callouts => self.callouts,
        }
    }

    /// Whether `a` is among these substitutions and applies before `b`.
    fn before(self, a: Sub, b: Sub) -> bool {
        self.sequence()
            .into_iter()
            .take_while(|&s| s != b)
            .any(|s| s == a)
    }

    /// The substitutions the value of an attribute reference gets, those after the
    /// attributes, when they aren't the usual ones: the special characters of the text are
    /// escaped before, and the quotes don't apply. `None` when they are.
    pub(crate) fn unusual_after_attributes(self) -> Option<Subs> {
        if !self.attributes {
            return None;
        }
        let sequence = self.sequence();
        let at = sequence.iter().position(|&s| s == Sub::Attributes)?;
        let after = Self::from_sequence(&sequence[at + 1..]);
        let usual = self.before(Sub::SpecialChars, Sub::Attributes)
            && !after.quotes
            && after.macros == self.replacements
            && after.replacements == self.replacements;
        (!usual).then_some(after)
    }
}

/// The parts of an attribute value that hold markup, with the substitutions they were set
/// with: the whole value for `pass:subs[content]`, and the values of the references to such
/// attributes in another value (`:bigfoot: {big}foot`).
pub type Markup = Vec<(Range<usize>, Subs)>;

/// What makes the value of an attribute reference more than text that gets the usual
/// substitutions.
#[derive(Debug, Clone, Default)]
pub struct ValueMarkup {
    /// Its parts set by `pass:subs[content]`.
    pub parts: Markup,
    /// The substitutions it gets, when they aren't the usual ones: those the block or
    /// passthrough it is in has after the attributes.
    pub after: Option<Subs>,
}

/// Where inline markup is.
#[derive(Debug, Clone, Copy)]
pub struct Context {
    /// In the text of a bibliography list item, where `[[[id]]]` is an anchor.
    pub bibliography: bool,
    /// Whether the `experimental` attribute is set, which enables `kbd:`, `btn:` and `menu:`.
    pub experimental: bool,
    /// The text is the value of an attribute reference, put in the text it is in after the
    /// passthroughs were taken out of that: it has none.
    pub value: bool,
    /// The `hardbreaks` option: every line ends with a hard line break.
    pub hardbreaks: bool,
    /// `compat-mode`: the quotes and passthroughs of AsciiDoc.py (`QUOTE_SUBS[true]`,
    /// `InlinePassRx[true]`).
    pub compat: bool,
    /// The substitutions the text gets.
    pub subs: Subs,
}

impl Default for Context {
    fn default() -> Self {
        Context {
            bibliography: false,
            experimental: false,
            value: false,
            hardbreaks: false,
            compat: false,
            subs: Subs::NORMAL,
        }
    }
}

/// Parses `text` as inline markup, in `context`. `resolve` gives the value of an attribute
/// reference from what is between its braces; it is called for each reference in order, as
/// a reference can have effects (`{counter:name}`).
pub fn parse(
    text: &str,
    resolve: &mut dyn FnMut(&str) -> Option<String>,
    context: Context,
) -> Parsed {
    let atoms: Vec<Atom> = text.char_indices().map(|(i, c)| Atom::Ch(i, c)).collect();
    let mut state = State {
        text,
        chars: Chars::of(text),
        resolve,
        values: HashMap::new(),
        values_subs: HashMap::new(),
        escapes: Vec::new(),
        bibliography: context.bibliography,
        experimental: context.experimental,
        value: context.value,
        hardbreaks: context.hardbreaks,
        compat: context.compat,
    };
    let atoms = state.substitute(atoms, context.subs);
    let mut escapes = state.escapes;
    escapes.sort_unstable();
    Parsed {
        inlines: to_inlines(atoms),
        escapes,
        values: state.values,
        values_subs: state.values_subs,
    }
}

struct State<'a> {
    text: &'a str,
    /// Those of `text`.
    chars: Chars,
    resolve: &'a mut dyn FnMut(&str) -> Option<String>,
    values: HashMap<usize, String>,
    values_subs: HashMap<usize, Subs>,
    escapes: Vec<usize>,
    bibliography: bool,
    experimental: bool,
    value: bool,
    hardbreaks: bool,
    compat: bool,
}

impl State<'_> {
    /// Applies `subs` to `atoms` (`apply_subs`).
    fn substitute(&mut self, mut atoms: Vec<Atom>, subs: Subs) -> Vec<Atom> {
        if subs.macros && !self.value {
            atoms =
                macros::passthroughs(atoms, self.text, self.chars, self.compat, &mut self.escapes);
        }
        for sub in subs.sequence() {
            atoms = match sub {
                Sub::Quotes => {
                    let passes: &'static [Pass] =
                        if self.compat { &COMPAT_PASSES } else { &PASSES };
                    passes
                        .iter()
                        .filter(|pass| {
                            pass.open.chars().all(|c| self.chars.has(c))
                                && pass.close.chars().all(|c| self.chars.has(c))
                        })
                        .fold(atoms, |atoms, pass| apply(atoms, pass, &mut self.escapes))
                }
                Sub::Attributes if !self.chars.has('{') => atoms,
                Sub::Attributes => {
                    let State {
                        text,
                        resolve,
                        values,
                        values_subs,
                        escapes,
                        value,
                        ..
                    } = self;
                    // the references in a value stand for parts of it, with their own
                    let unusual = subs.unusual_after_attributes().filter(|_| !*value);
                    references(atoms, escapes, &mut |r: Range<usize>| {
                        if let Some(v) = resolve(&text[r.start + 1..r.end - 1]) {
                            values.insert(r.start, v);
                            if let Some(subs) = unusual {
                                values_subs.insert(r.start, subs);
                            }
                        }
                    })
                }
                Sub::Macros => macros::run(
                    atoms,
                    self.text,
                    self.chars,
                    &self.values,
                    self.bibliography,
                    self.experimental,
                    !self.value && !subs.before(Sub::SpecialChars, Sub::Macros),
                    &mut self.escapes,
                ),
                Sub::PostReplacements if !self.chars.has('+') => atoms,
                Sub::PostReplacements => hard_breaks(atoms, !self.hardbreaks),
                // these don't change the structure: the model applies them to the text
                Sub::SpecialChars | Sub::Replacements | Sub::Callouts => atoms,
            };
        }
        self.pass_contents(atoms)
    }

    /// Applies the substitutions of each passthrough to its content (`restore_passthroughs`).
    fn pass_contents(&mut self, mut atoms: Vec<Atom>) -> Vec<Atom> {
        for atom in &mut atoms {
            match atom {
                Atom::Span(s) => {
                    s.children = self.pass_contents(std::mem::take(&mut s.children));
                }
                Atom::Macro(m) => {
                    let pass = m.kind == PASS;
                    for part in &mut m.parts {
                        if let PartAtom::Text(_, children) = part {
                            let content = std::mem::take(children);
                            *children = if pass {
                                self.substitute(content, m.subs)
                            } else {
                                self.pass_contents(content)
                            };
                        }
                    }
                }
                _ => {}
            }
        }
        atoms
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

fn apply(mut atoms: Vec<Atom>, pass: &'static Pass, escapes: &mut Vec<usize>) -> Vec<Atom> {
    // The pass runs over the content of the spans made by earlier passes too, but not over
    // the spans it makes itself: a regex substitution does not rescan its replacements.
    for_contents(&mut atoms, &mut |children| apply(children, pass, escapes));

    let matches = find_matches(&atoms, pass);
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
                    pass,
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

/// Runs `f` over the content of each span and the text of each macro, between what Asciidoctor
/// has around it by then: tags, or character references. (The content of a passthrough gets its
/// own substitutions, later.)
fn for_contents(atoms: &mut [Atom], f: &mut dyn FnMut(Vec<Atom>) -> Vec<Atom>) {
    let mut run = |children: &mut Vec<Atom>, before: char, after: char| {
        let mut inner = Vec::with_capacity(children.len() + 2);
        inner.push(Atom::Edge(before));
        inner.append(children);
        inner.push(Atom::Edge(after));
        *children = f(inner);
        children.retain(|a| !matches!(a, Atom::Edge(_)));
    };
    for atom in atoms {
        match atom {
            Atom::Span(s) if s.pass.entities => run(&mut s.children, ';', '&'),
            Atom::Span(s) => run(&mut s.children, '>', '<'),
            Atom::Macro(m) if m.kind != PASS => {
                for part in &mut m.parts {
                    if let PartAtom::Text(_, children) = part {
                        run(children, '>', '<');
                    }
                }
            }
            _ => {}
        }
    }
}

/// The matches of a pass's regular expression, from left to right.
fn find_matches(atoms: &[Atom], pass: &Pass) -> Vec<Match> {
    let mut matches = Vec::new();
    let mut s = 0;
    while s < atoms.len() {
        let found = if pass.content == Content::Constrained {
            constrained_at(atoms, s, pass)
        } else {
            unconstrained_at(atoms, s, pass)
        };
        match found {
            Some(m) => {
                s = m.end;
                matches.push(m);
            }
            None => s += 1,
        }
    }
    matches
}

/// Two spans that overlap in Asciidoctor's output: each has one of the other's marks inside.
/// The offsets of their opening and closing marks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlap {
    /// The marks of the span made last, by the pass that didn't see the other one.
    pub later: (Range<usize>, Range<usize>),
    /// The marks of the span it overlaps.
    pub earlier: (Range<usize>, Range<usize>),
}

/// The spans of `text` that overlap in Asciidoctor's output, whose HTML is then badly nested
/// (`*a _b* c_` gives `<strong>a <em>b</strong> c</em>`). [`parse`] never makes such spans:
/// this runs the passes as Asciidoctor does, over the tags of the earlier ones.
pub fn overlaps(text: &str, compat: bool) -> Vec<Overlap> {
    let atoms: Vec<Atom> = text.char_indices().map(|(i, c)| Atom::Ch(i, c)).collect();
    let mut atoms = macros::passthroughs(atoms, text, Chars::of(text), compat, &mut Vec::new());
    let mut spans: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    let passes: &'static [Pass] = if compat { &COMPAT_PASSES } else { &PASSES };
    for pass in passes {
        let matches = find_matches(&atoms, pass);
        if matches.is_empty() {
            continue;
        }
        let mut out = Vec::with_capacity(atoms.len());
        let mut next = 0;
        for m in matches {
            let end = m.end;
            match m.action {
                Action::Escape { backslash } => {
                    out.extend_from_slice(&atoms[next..backslash]);
                    out.extend_from_slice(&atoms[backslash + 1..end]);
                }
                Action::Span {
                    drop,
                    attrlist_idx,
                    open_idx,
                    close_idx,
                    open,
                    close,
                    ..
                } => {
                    let first = attrlist_idx.map_or(open_idx.start, |r| r.start);
                    out.extend(
                        (next..first)
                            .filter(|i| Some(*i) != drop)
                            .map(|i| atoms[i].clone()),
                    );
                    let tag = |opens, mark: &Range<usize>| {
                        Atom::Tag(Tag {
                            span: spans.len(),
                            opens,
                            mark: mark.clone(),
                            entities: pass.entities,
                        })
                    };
                    out.push(tag(true, &open));
                    out.extend_from_slice(&atoms[open_idx.end..close_idx.start]);
                    out.push(tag(false, &close));
                    spans.push((open, close));
                }
            }
            next = end;
        }
        out.extend_from_slice(&atoms[next..]);
        atoms = out;
    }
    let mut found = Vec::new();
    let mut open: Vec<&Tag> = Vec::new();
    for atom in &atoms {
        let Atom::Tag(tag) = atom else { continue };
        if tag.opens {
            open.push(tag);
            continue;
        }
        let Some(at) = open.iter().rposition(|t| t.span == tag.span) else {
            continue;
        };
        for other in &open[at + 1..] {
            // curved quotes aren't elements: nothing is badly nested
            if tag.entities || other.entities {
                continue;
            }
            let (a, b) = (tag.span.min(other.span), tag.span.max(other.span));
            found.push(Overlap {
                later: spans[b].clone(),
                earlier: spans[a].clone(),
            });
        }
        open.remove(at);
    }
    found
}

/// Tries the constrained regex at scan position `s`:
/// `(^|[^\p{Word}<not_before>])(?:\[([^\[\]]+)\])?<m>(\S|\S.*?\S)<m>(?![\p{Word}<not_after>])`
fn constrained_at(atoms: &[Atom], s: usize, pass: &Pass) -> Option<Match> {
    // `^`: the mark (or attribute list) starts a line.
    let line_start = s == 0 || atoms[s - 1].is('\n');
    if line_start && let Some((attrlist, open, close)) = constrained_body(atoms, s, pass) {
        return Some(span_match(atoms, s, None, attrlist, open, close));
    }
    // A character that may precede the span.
    let before_ok = {
        let c = atoms[s].last_char();
        !is_word_char(c) && !pass.not_before.contains(c)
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
fn attrlist_alternatives(
    atoms: &[Atom],
    b: usize,
) -> impl Iterator<Item = (Option<Range<usize>>, usize)> {
    let mut with_list = None;
    if b < atoms.len() && atoms[b].is('[') {
        let mut j = b + 1;
        while j < atoms.len() && atoms[j].ch().is_some_and(|c| c != '[' && c != ']') {
            j += 1;
        }
        if j > b + 1 && j < atoms.len() && atoms[j].is(']') {
            with_list = Some((Some(b..j + 1), j + 1));
        }
    }
    with_list.into_iter().chain([(None, b)])
}

/// Whether the characters of `marks` (ASCII) are at `i`.
fn marks_at(atoms: &[Atom], i: usize, marks: &str) -> bool {
    atoms.get(i..i + marks.len()).is_some_and(|atoms| {
        atoms
            .iter()
            .zip(marks.bytes())
            .all(|(a, b)| matches!(a, Atom::Ch(_, x) if *x == char::from(b)))
    })
}

/// The part of the constrained regex after the leading group, at `b`.
/// Returns the attribute list, opening mark and closing mark, as atom index ranges.
fn constrained_body(atoms: &[Atom], b: usize, pass: &Pass) -> Option<Body> {
    let (open, close) = (pass.open.len(), pass.close.len());
    for (attrlist, m) in attrlist_alternatives(atoms, b) {
        if !marks_at(atoms, m, pass.open) {
            continue;
        }
        let c0 = m + open;
        if !atoms.get(c0).is_some_and(Atom::is_non_space) {
            continue;
        }
        for k in c0 + 1..atoms.len() {
            if marks_at(atoms, k, pass.close) && atoms[k - 1].is_non_space() {
                let after_ok = atoms.get(k + close).is_none_or(|a| {
                    !a.is_word() && a.ch().is_none_or(|c| !pass.not_after.contains(c))
                });
                if after_ok {
                    return Some((attrlist, m..c0, k..k + close));
                }
            }
        }
    }
    None
}

/// Tries the unconstrained regex at scan position `s`: `\\?(?:\[([^\[\]]+)\])?<m>(.+?)<m>`,
/// or `(\S+?)` for the content of superscript and subscript.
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
    let (open, close) = (pass.open.len(), pass.close.len());
    for (attrlist, m) in attrlist_alternatives(atoms, b) {
        if !marks_at(atoms, m, pass.open) {
            continue;
        }
        let c0 = m + open;
        for k in c0 + 1..atoms.len() {
            if pass.content == Content::NoSpace && !atoms[k - 1].is_non_space() {
                break;
            }
            if marks_at(atoms, k, pass.close) {
                return Some((attrlist, m..c0, k..k + close));
            }
        }
    }
    None
}

/// `AttributeReferenceRx = /(\\)?\{(\p{Word}[\p{Word}-]*|(set|counter2?):.+?)(\\)?\}/`: the
/// attribute references, in the text and in spans. An escaped one (a backslash before the `{`
/// or the `}`) is text, without the backslash. `found` is called for each reference, in
/// order.
fn references(
    atoms: Vec<Atom>,
    escapes: &mut Vec<usize>,
    found: &mut dyn FnMut(Range<usize>),
) -> Vec<Atom> {
    let mut out = Vec::with_capacity(atoms.len());
    let mut i = 0;
    let ch = |k: usize| match atoms.get(k) {
        Some(Atom::Ch(_, c)) => Some(*c),
        _ => None,
    };
    while i < atoms.len() {
        let escaped = ch(i) == Some('\\');
        let open = i + usize::from(escaped);
        let Some(end) = (ch(open) == Some('{'))
            .then(|| reference_end(&ch, open + 1))
            .flatten()
        else {
            out.push(match &atoms[i] {
                Atom::Span(s) => {
                    let mut s = s.clone();
                    s.children = references(std::mem::take(&mut s.children), escapes, found);
                    Atom::Span(s)
                }
                // in the text of a macro, when the macros come before the attributes
                Atom::Macro(m) if m.kind != PASS => {
                    let mut m = m.clone();
                    for part in &mut m.parts {
                        if let PartAtom::Text(_, children) = part {
                            *children = references(std::mem::take(children), escapes, found);
                        }
                    }
                    Atom::Macro(m)
                }
                atom => atom.clone(),
            });
            i += 1;
            continue;
        };
        // `end` is after the `}`; a backslash before it escapes the reference too
        let escaped_close = ch(end - 2) == Some('\\') && end - 2 > open + 1;
        if escaped || escaped_close {
            for (k, atom) in atoms.iter().enumerate().take(end).skip(i) {
                if (escaped && k == i) || (escaped_close && k == end - 2) {
                    escapes.push(atom.offset());
                } else {
                    out.push(atom.clone());
                }
            }
        } else {
            let r = atoms[open].offset()..atoms[end - 1].end();
            found(r.clone());
            out.push(Atom::Ref(r));
        }
        i = end;
    }
    out
}

/// The end (after the `}`) of an attribute reference whose name starts at `start`.
pub(crate) fn reference_end(ch: &dyn Fn(usize) -> Option<char>, start: usize) -> Option<usize> {
    let close = |k: usize| match (ch(k), ch(k + 1)) {
        (Some('\\'), Some('}')) => Some(k + 2),
        (Some('}'), _) => Some(k + 1),
        _ => None,
    };
    let starts = |prefix: &str| {
        prefix
            .chars()
            .enumerate()
            .all(|(n, c)| ch(start + n) == Some(c))
    };
    for prefix in ["set:", "counter:", "counter2:"] {
        if starts(prefix) {
            // `.+?`: at least one character, no line break, up to the first `}`
            let mut k = start + prefix.len();
            if ch(k).is_none_or(|c| c == '\n') {
                return None;
            }
            k += 1;
            while let Some(c) = ch(k) {
                if let Some(end) = close(k) {
                    return Some(end);
                }
                if c == '\n' {
                    return None;
                }
                k += 1;
            }
            return None;
        }
    }
    if !ch(start).is_some_and(is_word_char) {
        return None;
    }
    let mut k = start + 1;
    while ch(k).is_some_and(|c| is_word_char(c) || c == '-') {
        k += 1;
    }
    close(k)
}

/// Finds the hard line breaks (`sub_post_replacements`, `HardLineBreakRx`): ` +` at the end
/// of a line of Asciidoctor's output, so also in the text of a span or link that a line ends
/// in. `at_end`: also at the end of the text (the last line), which the `hardbreaks` option
/// leaves alone.
fn hard_breaks(mut atoms: Vec<Atom>, at_end: bool) -> Vec<Atom> {
    for atom in &mut atoms {
        match atom {
            Atom::Span(s) => s.children = hard_breaks(std::mem::take(&mut s.children), false),
            // the content of a passthrough is put back after the post replacements
            Atom::Macro(m) if m.kind != PASS => {
                for part in &mut m.parts {
                    if let PartAtom::Text(_, children) = part {
                        *children = hard_breaks(std::mem::take(children), false);
                    }
                }
            }
            _ => {}
        }
    }
    let mut i = 0;
    while i + 1 < atoms.len() {
        let line_end = match atoms.get(i + 2) {
            Some(next) => next.is('\n'),
            None => at_end,
        };
        if let (Atom::Ch(o, ' '), Atom::Ch(_, '+')) = (&atoms[i], &atoms[i + 1])
            && line_end
        {
            let o = *o;
            atoms.splice(i..i + 2, [Atom::Break(o)]);
        }
        i += 1;
    }
    atoms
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
            Atom::Ref(r) => out.push(Inline::Reference(r)),
            Atom::Macro(m) => out.push(Inline::Macro(Macro {
                kind: m.kind,
                parts: m
                    .parts
                    .into_iter()
                    .map(|p| match p {
                        PartAtom::Token(kind, r) => Part::Token(kind, r),
                        PartAtom::Ref(r) => Part::Reference(r),
                        PartAtom::Text(r, children) => Part::Text(r, to_inlines(children)),
                    })
                    .collect(),
            })),
            Atom::Break(o) => out.push(Inline::Break(o..o + 2)),
            Atom::Tag(_) => unreachable!("only `overlaps` makes tags"),
            Atom::Edge(_) => {}
        }
    }
    out
}

impl SpanAtom {
    fn into_span(self) -> Box<Span> {
        let pass = self.pass;
        Box::new(Span {
            kind: pass.kind,
            mark: pass.mark,
            constrained: pass.content == Content::Constrained,
            attrlist: self.attrlist,
            open: self.open,
            close: self.close,
            children: to_inlines(self.children),
        })
    }
}
