//! Recognizers for the kinds of lines the block parser cares about.
//!
//! Each one mirrors a regular expression of Asciidoctor (`lib/asciidoctor/rx.rb`), named in
//! its doc comment, and works on a line that has its trailing whitespace already removed
//! (Asciidoctor's reader strips it from every line). Ranges are byte offsets into the line.

use std::ops::Range;

/// Whether `c` is a word character, standing in for Ruby's `\p{Word}`
/// (letters, marks, decimal numbers, connector punctuation).
///
/// NOTE: Rust has no general category lookup in `std`, so this uses `is_alphanumeric`
/// (Alphabetic + Numeric) without the numbers that aren't digits (`½`, `₂`). It differs from
/// `\p{Word}` on combining marks that are not Alphabetic, and on connector punctuation other
/// than `_`.
pub fn is_word_char(c: char) -> bool {
    c.is_alphabetic()
        || c.is_ascii_digit()
        || c == '_'
        || c == '\u{203F}'
        || c == '\u{2040}'
        || (!c.is_ascii() && c.is_numeric() && is_decimal_digit(c))
}

/// Whether a numeric character is a decimal digit (`Nd`), as those of Arabic or Devanagari:
/// they come in runs of ten. The others are superscripts and subscripts, fractions, circled
/// and ideographic numbers (`No`; those of `Nl` are Alphabetic).
fn is_decimal_digit(c: char) -> bool {
    !matches!(u32::from(c),
        0xB2..=0xB3 | 0xB9 | 0xBC..=0xBE
        | 0x09F4..=0x09F9 | 0x0B72..=0x0B77 | 0x0BF0..=0x0BF2 | 0x0C78..=0x0C7E
        | 0x0D58..=0x0D5E | 0x0D70..=0x0D78 | 0x0F2A..=0x0F33
        | 0x1369..=0x137C | 0x17F0..=0x17F9 | 0x19DA
        | 0x2070..=0x2189 | 0x2460..=0x249B | 0x24EA..=0x24FF | 0x2776..=0x2793 | 0x2CFD
        | 0x3192..=0x3195 | 0x3220..=0x3229 | 0x3248..=0x324F | 0x3251..=0x325F
        | 0x3280..=0x3289 | 0x32B1..=0x32BF | 0xA830..=0xA835)
        && !(0x10107..=0x10133).contains(&u32::from(c))
        && !(0x1F100..=0x1F10C).contains(&u32::from(c))
}

/// Ruby's `String#rstrip` set: whitespace and NUL.
pub fn is_rstrip_char(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r' | '\0')
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Length of the run of `ch` at the start of `s`, in bytes (`ch` must be ASCII).
fn run_of(s: &str, ch: u8) -> usize {
    s.bytes().take_while(|&b| b == ch).count()
}

/// Length of the run of blanks (space, tab) at the start of `s`.
fn blanks(s: &str) -> usize {
    run_of_any(s, |c| is_blank(c as char))
}

fn run_of_any(s: &str, pred: impl Fn(u8) -> bool) -> usize {
    s.bytes().take_while(|&b| pred(b)).count()
}

// ------------------------------------------------------------------ attribute entries

/// An attribute entry line: `:name: value`, `:name!:` or `:!name:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeEntryLine {
    /// The range of the name, without any `!`.
    pub name: Range<usize>,
    /// The range of the `!`, before or after the name, if any.
    pub bang: Option<Range<usize>>,
    /// The range of the value, if any (it is never empty).
    pub value: Option<Range<usize>>,
}

/// `AttributeEntryRx = /^:(!?\p{Word}[^:]*):(?:[ \t]+(.*))?$/`
pub fn attribute_entry(line: &str) -> Option<AttributeEntryLine> {
    let rest = line.strip_prefix(':')?;
    let close = 1 + rest.find(':')?;
    let raw_name = &line[1..close];
    let (name_start, leading_bang) = match raw_name.strip_prefix('!') {
        Some(_) => (2, true),
        None => (1, false),
    };
    let first = line[name_start..close].chars().next()?;
    if !is_word_char(first) {
        return None;
    }
    let mut name = name_start..close;
    let mut bang = leading_bang.then_some(1..2);
    if !leading_bang && line[..close].ends_with('!') && close - 1 > name_start {
        name = name_start..close - 1;
        bang = Some(close - 1..close);
    }
    let after = &line[close + 1..];
    let value = if after.is_empty() {
        None
    } else {
        let ws = blanks(after);
        if ws == 0 {
            return None;
        }
        let start = close + 1 + ws;
        (start < line.len()).then_some(start..line.len())
    };
    Some(AttributeEntryLine { name, bang, value })
}

/// Whether an attribute entry value line ends with a line continuation: ` \`, or the legacy
/// ` +` (`LINE_CONTINUATION`, `LINE_CONTINUATION_LEGACY`); after the first line, only `con`,
/// the one that line ends with. Returns the range of the continuation (including the space
/// before it).
pub fn value_continuation(line: &str, con: Option<char>) -> Option<Range<usize>> {
    let c = line.chars().last()?;
    if !matches!(c, '\\' | '+') || con.is_some_and(|k| k != c) {
        return None;
    }
    line[..line.len() - 1]
        .ends_with(' ')
        .then(|| line.len() - 2..line.len())
}

// -------------------------------------------------------------------- section titles

/// An ATX section title line: `== Title`, optionally closed by the same marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionTitleLine {
    pub marker: Range<usize>,
    pub title: Range<usize>,
    /// The closing marker, with the blanks in front of it.
    pub closing: Option<Range<usize>>,
    /// 0 for `=` (or `#`), 1 for `==`, ... up to 5.
    pub level: usize,
}

/// `ExtAtxSectionTitleRx = /^(=={0,5}|#\#{0,5})[ \t]+(.+?)(?:[ \t]+\1)?$/`
pub fn section_title(line: &str) -> Option<SectionTitleLine> {
    let ch = *line.as_bytes().first()?;
    if ch != b'=' && ch != b'#' {
        return None;
    }
    let marker_len = run_of(line, ch);
    if marker_len > 6 {
        return None;
    }
    let ws = blanks(&line[marker_len..]);
    if ws == 0 {
        return None;
    }
    let title_start = marker_len + ws;
    if title_start >= line.len() {
        return None;
    }
    let marker = &line[..marker_len];
    let mut title = title_start..line.len();
    let mut closing = None;
    if let Some(before) = line.strip_suffix(marker) {
        let trimmed = before.trim_end_matches(is_blank);
        if trimmed.len() < before.len() && trimmed.len() > title_start {
            title = title_start..trimmed.len();
            closing = Some(trimmed.len()..line.len());
        }
    }
    Some(SectionTitleLine {
        marker: 0..marker_len,
        title,
        closing,
        level: marker_len - 1,
    })
}

/// `Parser.setext_section_title?`: a title line underlined with a run of `=`, `-`, `~`, `^`
/// or `+` (levels 0 to 4) about as long as the title (within one character).
/// The title must contain an alphanumeric character and not start with `.`
/// (`SetextSectionTitleRx = /^((?!\.).*?\p{Alnum}.*)$/`).
pub fn setext_title(line1: &str, line2: &str) -> Option<usize> {
    let ch = line2.chars().next()?;
    let level = "=-~^+".find(ch)?;
    if !line2.chars().all(|c| c == ch) {
        return None;
    }
    if line1.starts_with('.') || !line1.chars().any(char::is_alphanumeric) {
        return None;
    }
    let (len1, len2) = (line1.chars().count(), line2.chars().count());
    (len1.abs_diff(len2) < 2).then_some(level)
}

/// The level of a setext underline (`=` is 0, `-` 1, `~` 2, `^` 3, `+` 4).
pub fn setext_level(underline: &str) -> Option<usize> {
    "=-~^+".find(underline.chars().next()?)
}

/// The level of a section from the level of its title and its style
/// (`Parser.initialize_section`): a styled section (`[appendix]`, `[preface]`, ...) at
/// level 0 is at level 1; the `sectN` styles change nothing.
pub fn effective_section_level(level: usize, style: Option<&str>) -> usize {
    match style {
        Some(style) if level == 0 && !is_sect_style(style) => 1,
        _ => level,
    }
}

/// `SectionLevelStyleRx = /^sect\d$/`
fn is_sect_style(style: &str) -> bool {
    style.len() == 5 && style.starts_with("sect") && style.as_bytes()[4].is_ascii_digit()
}

// ---------------------------------------------------------------- delimited blocks

/// The kind of a delimited block, from its delimiter alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelimiterKind {
    /// `--`
    Open,
    /// `~~~~`, an open block that only masquerades as `abstract` or `partintro`
    TildeOpen,
    /// `----`
    Listing,
    /// `....`
    Literal,
    /// `====`
    Example,
    /// `****`
    Sidebar,
    /// `____`
    Quote,
    /// `++++`
    Pass,
    /// `|===`, `,===`, `:===`, `!===`
    Table,
    /// `////`
    Comment,
    /// ```` ``` ```` (Markdown fenced code), optionally followed by a language
    Fenced,
}

impl DelimiterKind {
    /// Whether the content of the block is verbatim (raw lines) rather than blocks.
    pub fn is_verbatim(self) -> bool {
        !matches!(
            self,
            Self::Open | Self::TildeOpen | Self::Example | Self::Sidebar | Self::Quote
        )
    }

    /// The block context a delimited block of this kind takes with `style` (the first
    /// positional attribute): `Parser.next_block` with the masquerade sets of
    /// `DELIMITED_BLOCKS` (`lib/asciidoctor.rb`). The names are Asciidoctor's contexts
    /// (`open`, `listing`, `source`, `stem`, `admonition`, ...). A style a block can't
    /// masquerade as leaves it in its own context.
    pub fn block_context(self, style: Option<&str>) -> &'static str {
        let (context, masq): (&'static str, &[&'static str]) = match self {
            Self::Open => (
                "open",
                &[
                    "comment",
                    "example",
                    "literal",
                    "listing",
                    "pass",
                    "quote",
                    "sidebar",
                    "source",
                    "verse",
                    "admonition",
                    "abstract",
                    "partintro",
                ],
            ),
            Self::TildeOpen => ("open", &["abstract", "partintro"]),
            Self::Listing => ("listing", &["literal", "source"]),
            Self::Literal => ("literal", &["listing", "source"]),
            Self::Example => ("example", &["admonition"]),
            Self::Sidebar => ("sidebar", &[]),
            Self::Quote => ("quote", &["verse"]),
            Self::Pass => ("pass", &["stem", "latexmath", "asciimath"]),
            Self::Table => ("table", &[]),
            Self::Comment => ("comment", &[]),
            Self::Fenced => ("fenced_code", &[]),
        };
        let Some(style) = style else {
            return context;
        };
        if let Some(m) = masq.iter().find(|m| **m == style) {
            m
        } else if masq.contains(&"admonition") && ADMONITION_STYLES.contains(&style) {
            "admonition"
        } else {
            context
        }
    }
}

/// Whether a block of this context (see [`DelimiterKind::block_context`]) holds raw lines
/// rather than blocks. Tables are split into cells on their own (see [`crate::table`]).
pub fn is_verbatim_context(context: &str) -> bool {
    !matches!(
        context,
        "open" | "abstract" | "partintro" | "example" | "sidebar" | "quote" | "admonition"
    )
}

/// A delimiter line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelimiterLine {
    pub kind: DelimiterKind,
    /// The delimiter proper; for fenced code, ```` ``` ```` without the language.
    pub delimiter: Range<usize>,
    /// For fenced code, the language after ```` ``` ````.
    pub language: Option<Range<usize>>,
}

/// `Parser.is_delimited_block?` with the delimiters of `DELIMITED_BLOCKS`: a known delimiter,
/// possibly extended by repeating its last character (except `--` and fenced code).
pub fn delimiter(line: &str) -> Option<DelimiterLine> {
    let len = line.len();
    if len < 2 {
        return None;
    }
    if len == 2 {
        return (line == "--").then_some(DelimiterLine {
            kind: DelimiterKind::Open,
            delimiter: 0..2,
            language: None,
        });
    }
    if line.starts_with('`') {
        // Markdown fenced code: exactly three backticks, then an optional language.
        if line.starts_with("````") || !line.starts_with("```") {
            return None;
        }
        return Some(DelimiterLine {
            kind: DelimiterKind::Fenced,
            delimiter: 0..3,
            language: (len > 3).then_some(3..len),
        });
    }
    if len == 3 || !line.is_char_boundary(4) {
        return None;
    }
    let kind = match &line[..4] {
        "----" => DelimiterKind::Listing,
        "...." => DelimiterKind::Literal,
        "====" => DelimiterKind::Example,
        "****" => DelimiterKind::Sidebar,
        "____" => DelimiterKind::Quote,
        "++++" => DelimiterKind::Pass,
        "|===" | ",===" | ":===" | "!===" => DelimiterKind::Table,
        "~~~~" => DelimiterKind::TildeOpen,
        "////" => DelimiterKind::Comment,
        _ => return None,
    };
    let tail = line.as_bytes()[3];
    if line.bytes().skip(4).all(|b| b == tail) {
        Some(DelimiterLine {
            kind,
            delimiter: 0..len,
            language: None,
        })
    } else {
        None
    }
}

// -------------------------------------------------------------------------- lists

/// The kind of a list, from the marker of its items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    Unordered,
    Ordered,
    /// `<1>` or `<.>`
    Callout,
}

/// A list item line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItemLine {
    pub kind: ListKind,
    pub marker: Range<usize>,
    /// Where the principal text starts (it is never empty).
    pub text: usize,
}

/// `UnorderedListRx = /^[ \t]*(-|\*\**|•)[ \t]+(.*)$/` and
/// `OrderedListRx = /^[ \t]*(\.\.*|\d+\.|[a-zA-Z]\.|[IVXivx]+\))[ \t]+(.*)$/`
/// (and `CalloutListRx = /^<(\d+|\.)>[ \t]+(.*)$/` for callout list items)
pub fn list_item(line: &str) -> Option<ListItemLine> {
    if let Some(rest) = line.strip_prefix('<') {
        let num = run_of_any(rest, |b| b.is_ascii_digit());
        let num = if num == 0 && rest.starts_with('.') {
            1
        } else {
            num
        };
        if num == 0 || rest.as_bytes().get(num) != Some(&b'>') {
            return None;
        }
        let marker_end = num + 2;
        let ws = blanks(&line[marker_end..]);
        if ws == 0 || marker_end + ws == line.len() {
            return None;
        }
        return Some(ListItemLine {
            kind: ListKind::Callout,
            marker: 0..marker_end,
            text: marker_end + ws,
        });
    }
    let indent = blanks(line);
    let rest = &line[indent..];
    let (kind, marker_len) = if rest.starts_with('-') {
        (ListKind::Unordered, 1)
    } else if rest.starts_with('*') {
        (ListKind::Unordered, run_of(rest, b'*'))
    } else if rest.starts_with('\u{2022}') {
        (ListKind::Unordered, '\u{2022}'.len_utf8())
    } else if rest.starts_with('.') {
        (ListKind::Ordered, run_of(rest, b'.'))
    } else {
        let digits = run_of_any(rest, |b| b.is_ascii_digit());
        let roman = run_of_any(rest, |b| b"IVXivx".contains(&b));
        let first = rest.as_bytes().first().copied().unwrap_or(0);
        if digits > 0 && rest.as_bytes().get(digits) == Some(&b'.') {
            (ListKind::Ordered, digits + 1)
        } else if first.is_ascii_alphabetic() && rest.as_bytes().get(1) == Some(&b'.') {
            (ListKind::Ordered, 2)
        } else if roman > 0 && rest.as_bytes().get(roman) == Some(&b')') {
            (ListKind::Ordered, roman + 1)
        } else {
            return None;
        }
    };
    let after = &rest[marker_len..];
    let ws = blanks(after);
    if ws == 0 || ws == after.len() {
        return None;
    }
    Some(ListItemLine {
        kind,
        marker: indent..indent + marker_len,
        text: indent + marker_len + ws,
    })
}

/// The sibling trait of a list marker: two items belong to the same list when their markers
/// have the same trait (`Parser.resolve_list_marker`/`is_sibling_list_item?`).
pub fn marker_trait(marker: &str) -> String {
    let marker = marker.trim();
    let first = marker.chars().next().unwrap_or(' ');
    if first == '<' {
        "<1>".to_owned()
    } else if first == '*' || first == '.' || first == '-' || first == '\u{2022}' {
        marker.to_owned()
    } else if first.is_ascii_digit() {
        "1.".to_owned()
    } else if marker.ends_with(')') {
        if first.is_ascii_lowercase() {
            "i)".to_owned()
        } else {
            "I)".to_owned()
        }
    } else if first.is_ascii_lowercase() {
        "a.".to_owned()
    } else {
        "A.".to_owned()
    }
}

/// A description list term line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DlistLine {
    pub term: Range<usize>,
    /// `::`, `:::`, `::::` or `;;`
    pub marker: Range<usize>,
    /// Where the description starts, if it is on the same line.
    pub text: Option<usize>,
}

/// `DescriptionListRx = %r(^(?!//[^/])[ \t]*([^ \t].*?)(:::{0,2}|;;)(?:$|[ \t]+(.*)$))`
pub fn dlist_item(line: &str) -> Option<DlistLine> {
    if is_comment_line(line) {
        return None;
    }
    let term_start = blanks(line);
    let bytes = line.as_bytes();
    // The term is lazy: the first marker followed by the end of the line or a blank wins.
    let mut i = term_start + 1;
    while i < bytes.len() {
        let len = if bytes[i] == b':' {
            match run_of(&line[i..], b':') {
                n @ 2..=4 => n,
                _ => {
                    i += 1;
                    continue;
                }
            }
        } else if bytes[i] == b';' && bytes.get(i + 1) == Some(&b';') {
            2
        } else {
            i += 1;
            continue;
        };
        // `:::{0,2}` is greedy, but backtracks to a shorter marker if the longer one
        // is not followed by the end of the line or a blank.
        for len in (2..=len).rev() {
            let end = i + len;
            if end == bytes.len() {
                return Some(DlistLine {
                    term: term_start..i,
                    marker: i..end,
                    text: None,
                });
            }
            if is_blank(bytes[end] as char) {
                let text = end + blanks(&line[end..]);
                return Some(DlistLine {
                    term: term_start..i,
                    marker: i..end,
                    text: (text < line.len()).then_some(text),
                });
            }
            if bytes[i] == b';' {
                break;
            }
        }
        i += 1;
    }
    None
}

/// `LIST_CONTINUATION = '+'`
pub fn is_list_continuation(line: &str) -> bool {
    line == "+"
}

// ----------------------------------------------------------------- block metadata

/// `BlockAnchorRx = /^\[\[(?:|([\p{Alpha}_:][\p{Word}\-:.]*)(?:, *(.+))?)\]\]$/`
/// Returns the range of the inside of the brackets.
pub fn block_anchor(line: &str) -> Option<Range<usize>> {
    let inner = line.strip_prefix("[[")?.strip_suffix("]]")?;
    if !inner.is_empty() {
        let (id, _reftext) = inner.split_once(',').unwrap_or((inner, ""));
        let mut chars = id.chars();
        let first = chars.next()?;
        if !(first.is_alphabetic() || first == '_' || first == ':') {
            return None;
        }
        if !chars.all(|c| is_word_char(c) || matches!(c, '-' | ':' | '.')) {
            return None;
        }
    }
    Some(2..line.len() - 2)
}

/// `BlockAttributeListRx = /^\[(|[\p{Word}.#%{,"'].*)\]$/`
/// Returns the range of the inside of the brackets.
pub fn block_attribute_list(line: &str) -> Option<Range<usize>> {
    let inner = line.strip_prefix('[')?.strip_suffix(']')?;
    match inner.chars().next() {
        None => Some(1..1),
        Some(c) if is_word_char(c) || ".#%{,\"'".contains(c) => Some(1..line.len() - 1),
        _ => None,
    }
}

/// `BlockAttributeLineRx`: an attribute list or an anchor line.
pub fn is_block_attribute_line(line: &str) -> bool {
    block_attribute_list(line).is_some() || block_anchor(line).is_some()
}

/// `BlockTitleRx = /^\.(\.?[^ \t.].*)$/`. Returns where the title starts.
pub fn block_title(line: &str) -> Option<usize> {
    let rest = line.strip_prefix('.')?;
    let rest2 = rest.strip_prefix('.').unwrap_or(rest);
    match rest2.chars().next() {
        Some(c) if c != ' ' && c != '\t' && c != '.' => Some(1),
        _ => None,
    }
}

/// `CommentLineRx = %r(^//(?=[^/]|$))`
pub fn is_comment_line(line: &str) -> bool {
    line.starts_with("//") && !line.starts_with("///")
}

// ------------------------------------------------------------------ other blocks

/// `LiteralParagraphRx = /^([ \t]+.*)$/`
pub fn is_literal_line(line: &str) -> bool {
    line.starts_with([' ', '\t'])
}

pub const ADMONITION_STYLES: [&str; 5] = ["NOTE", "TIP", "IMPORTANT", "WARNING", "CAUTION"];

/// `PARAGRAPH_STYLES`: the styles a paragraph takes; any other style (but an admonition's) is
/// ignored, and the paragraph is parsed as if it had none.
pub const PARAGRAPH_STYLES: [&str; 13] = [
    "comment",
    "example",
    "literal",
    "listing",
    "normal",
    "open",
    "pass",
    "quote",
    "sidebar",
    "source",
    "verse",
    "abstract",
    "partintro",
];

/// `AdmonitionParagraphRx = /^(NOTE|TIP|IMPORTANT|WARNING|CAUTION):[ \t]+/`.
/// Returns the range of the label (with its colon) and where the text starts.
pub fn admonition_label(line: &str) -> Option<(Range<usize>, usize)> {
    let (label, _) = line.split_once(':')?;
    if !ADMONITION_STYLES.contains(&label) {
        return None;
    }
    let after = &line[label.len() + 1..];
    let ws = blanks(after);
    (ws > 0 && ws < after.len()).then(|| (0..label.len() + 1, label.len() + 1 + ws))
}

/// The kind of a break line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakKind {
    Thematic,
    Page,
}

/// `ExtLayoutBreakRx = /^(?:'{3,}|<{3,}|([-*_])( *)\1\2\1)$/`
pub fn break_line(line: &str) -> Option<BreakKind> {
    let b = line.as_bytes();
    if b.len() >= 3 && b.iter().all(|&c| c == b'\'') {
        return Some(BreakKind::Thematic);
    }
    if b.len() >= 3 && b.iter().all(|&c| c == b'<') {
        return Some(BreakKind::Page);
    }
    let first = *b.first()?;
    if matches!(first, b'-' | b'*' | b'_') {
        let spaces = run_of(&line[1..], b' ');
        let unit = 1 + spaces;
        if b.len() == 1 + 2 * unit
            && b[unit] == first
            && b[2 * unit] == first
            && line[unit + 1..2 * unit].bytes().all(|c| c == b' ')
        {
            return Some(BreakKind::Thematic);
        }
    }
    None
}

/// A block macro line: `image::target[attrs]`, `video::`, `audio::`, `toc::[]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockMacroLine {
    /// The name with its `::`.
    pub name: Range<usize>,
    pub target: Option<Range<usize>>,
    /// The attribute list, inside its brackets.
    pub attrlist: Range<usize>,
}

/// `BlockMediaMacroRx = /^(image|video|audio)::(\S|\S.*?\S)\[(.+)?\]$/` and
/// `BlockTocMacroRx = /^toc::\[(.+)?\]$/`
pub fn block_macro(line: &str) -> Option<BlockMacroLine> {
    if !line.ends_with(']') {
        return None;
    }
    if let Some(rest) = line.strip_prefix("toc::[") {
        let _ = rest;
        return Some(BlockMacroLine {
            name: 0..5,
            target: None,
            attrlist: 6..line.len() - 1,
        });
    }
    let name_len = ["image", "video", "audio"]
        .iter()
        .find(|n| line.starts_with(*n))?
        .len();
    let after = line[name_len..].strip_prefix("::")?;
    let target_start = name_len + 2;
    // The target is lazy: it ends at the first `[` from which the rest is `[...]`; since the
    // attribute list may contain `[`, Ruby's lazy match picks the first `[`.
    let open = target_start + after.find('[')?;
    let target = &line[target_start..open];
    if target.is_empty()
        || target.starts_with(char::is_whitespace)
        || target.ends_with(char::is_whitespace)
    {
        return None;
    }
    Some(BlockMacroLine {
        name: 0..target_start,
        target: Some(target_start..open),
        attrlist: open + 1..line.len() - 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attribute_entries() {
        let e = attribute_entry(":icons: font").unwrap();
        assert_eq!((e.name, e.bang, e.value), (1..6, None, Some(8..12)));
        let e = attribute_entry(":toc:").unwrap();
        assert_eq!((e.name, e.value), (1..4, None));
        let e = attribute_entry(":toc!:").unwrap();
        assert_eq!((e.name, e.bang), (1..4, Some(4..5)));
        let e = attribute_entry(":!toc:").unwrap();
        assert_eq!((e.name, e.bang), (2..5, Some(1..2)));
        assert!(attribute_entry(":toc:x").is_none());
        assert!(attribute_entry(": x:").is_none());
    }

    #[test]
    fn section_titles() {
        let t = section_title("== Section Title").unwrap();
        assert_eq!((t.level, t.title, t.closing), (1, 3..16, None));
        let t = section_title("== Title ==").unwrap();
        assert_eq!((t.title, t.closing), (3..8, Some(8..11)));
        assert_eq!(section_title("== ==").unwrap().title, 3..5);
        assert!(section_title("==").is_none());
        assert!(section_title("======= x").is_none());
        assert_eq!(section_title("# Title").unwrap().level, 0);
    }

    #[test]
    fn setext_titles() {
        assert_eq!(setext_title("Title", "====="), Some(0));
        assert_eq!(setext_title("Title", "----"), Some(1));
        assert_eq!(setext_title("Title", "---"), None);
        assert_eq!(setext_title(".Title", "------"), None);
        assert_eq!(setext_title("* *", "---"), None);
        assert_eq!(setext_title("Title", "-=-=-"), None);
    }

    #[test]
    fn delimiters() {
        assert_eq!(delimiter("----").unwrap().kind, DelimiterKind::Listing);
        assert_eq!(delimiter("------").unwrap().kind, DelimiterKind::Listing);
        assert!(delimiter("---").is_none());
        assert!(delimiter("----x").is_none());
        assert_eq!(delimiter("--").unwrap().kind, DelimiterKind::Open);
        assert_eq!(delimiter("~~~~~").unwrap().kind, DelimiterKind::TildeOpen);
        assert_eq!(delimiter("|====").unwrap().kind, DelimiterKind::Table);
        let f = delimiter("```ruby").unwrap();
        assert_eq!((f.kind, f.language), (DelimiterKind::Fenced, Some(3..7)));
    }

    #[test]
    fn list_items() {
        let i = list_item("* water").unwrap();
        assert_eq!((i.kind, i.marker, i.text), (ListKind::Unordered, 0..1, 2));
        assert_eq!(list_item("  ** x").unwrap().marker, 2..4);
        assert_eq!(list_item("10. x").unwrap().kind, ListKind::Ordered);
        assert_eq!(list_item("ii) x").unwrap().marker, 0..3);
        assert!(list_item("*strong*").is_none());
        assert!(list_item("*").is_none());
    }

    #[test]
    fn dlist_items() {
        let d = dlist_item("term:: def").unwrap();
        assert_eq!((d.term, d.marker, d.text), (0..4, 4..6, Some(7)));
        let d = dlist_item("a::b::: c").unwrap();
        assert_eq!((d.term, d.marker), (0..4, 4..7));
        assert_eq!(dlist_item("  t;;").unwrap().term, 2..3);
        assert!(dlist_item("http://x").is_none());
        assert!(dlist_item("// c:: x").is_none());
        assert!(dlist_item(":: x").is_none());
        assert_eq!(dlist_item("café;; x").unwrap().term, 0..5);
        assert!(dlist_item("é").is_none());
        let c = list_item("<1> one").unwrap();
        assert_eq!((c.kind, c.marker), (ListKind::Callout, 0..3));
        assert_eq!(list_item("<.> two").unwrap().marker, 0..3);
        assert!(list_item("<a> x").is_none());
    }

    #[test]
    fn breaks() {
        assert_eq!(break_line("'''"), Some(BreakKind::Thematic));
        assert_eq!(break_line("- - -"), Some(BreakKind::Thematic));
        assert_eq!(break_line("<<<"), Some(BreakKind::Page));
        assert_eq!(break_line("- -"), None);
    }

    #[test]
    fn metadata_lines() {
        assert_eq!(block_attribute_list("[source,ruby]"), Some(1..12));
        assert_eq!(block_anchor("[[id,Ref Text]]"), Some(2..13));
        assert!(block_anchor("[[1d]]").is_none());
        assert_eq!(block_title(".Title"), Some(1));
        assert_eq!(block_title("..."), None);
        assert!(is_comment_line("// x") && !is_comment_line("/// x"));
    }
}
