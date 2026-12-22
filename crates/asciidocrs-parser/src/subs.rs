//! Substitutions that change the text of the ASG but not the structure of the tree.
//!
//! The tree keeps the source text: `(C)` is text there. The ASG has the text a reader sees,
//! so the lowering applies Asciidoctor's `replacements` substitution (`REPLACEMENTS` in
//! `lib/asciidoctor.rb`) to each text node, with the character it gives rather than its HTML
//! character reference (`©` for `&#169;`). Character references written in the source are
//! decoded the same way, as Asciidoctor passes them through to the HTML.
//!
//! Asciidoctor runs each replacement over the whole text of a paragraph, after the quotes
//! substitution has turned spans into HTML tags. So a text node is processed with what
//! surrounds it: the start or the end of the text, or a tag.

/// What is on one side of a text node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// The start (or the end) of the text: `^` (or `$`) matches there.
    Text,
    /// An HTML tag in Asciidoctor's output (a span or another inline element).
    Tag,
}

/// Stands in the text for an `&` that HTML must escape although a character reference
/// follows it: that of `&amp;` (`&amp;sect;` shows `&sect;`) and of an escaped reference
/// (`\&sect;`). A real reference (`&sect;`) keeps its `&`. The ASG has `&` for it.
pub const AMP: char = '\u{E002}';

/// Stand for the `<`, `>` and `&` that `{lt}`, `{gt}` and `{amp}` put in the text: Asciidoctor
/// substitutes attributes after the special characters, so HTML has them as they are (and the
/// replacements don't see them). The ASG has the characters.
pub const RAW_LT: char = '\u{E003}';
pub const RAW_GT: char = '\u{E004}';
pub const RAW_AMP: char = '\u{E005}';

/// The text with the marks of this module ([`AMP`], [`RAW_LT`]...) as the characters they stand
/// for.
pub fn unmark(text: &str) -> String {
    if !text.contains([AMP, RAW_LT, RAW_GT, RAW_AMP]) {
        return text.to_owned();
    }
    text.chars()
        .map(|c| match c {
            AMP | RAW_AMP => '&',
            RAW_LT => '<',
            RAW_GT => '>',
            c => c,
        })
        .collect()
}

/// Stands for the `<` or `>` of an HTML tag around a text node: no pattern matches it.
const TAG: char = '\u{E000}';

/// Decodes the character references HTML would show as characters: `&lt;`, `&gt;`, `&amp;`
/// and numeric ones (`&#169;`, `&#xA9;`), as in text that no substitution escaped (a
/// passthrough), and as the reference adapters decode Asciidoctor's output.
pub fn decode_references(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let decoded = rest.find(';').and_then(|semi| {
            let body = &rest[1..semi];
            let c = match body {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "amp" => Some('&'),
                _ => {
                    let number = body.strip_prefix('#')?;
                    let code = match number.strip_prefix('x') {
                        Some(hex)
                            if !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()) =>
                        {
                            u32::from_str_radix(hex, 16).ok()
                        }
                        Some(_) => None,
                        None if !number.is_empty()
                            && number.chars().all(|c| c.is_ascii_digit()) =>
                        {
                            number.parse().ok()
                        }
                        None => None,
                    };
                    code.and_then(char::from_u32)
                }
            };
            c.map(|c| (c, semi + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Applies the `replacements` substitution to a text node, `before` and `after` being what
/// surrounds it.
pub fn replacements(text: &str, before: Edge, after: Edge) -> String {
    if !PATTERNS.iter().any(|(needle, _)| text.contains(needle)) {
        return text.to_owned();
    }
    let mut chars: Vec<char> = Vec::with_capacity(text.len() + 2);
    if before == Edge::Tag {
        chars.push(TAG);
    }
    chars.extend(text.chars());
    if after == Edge::Tag {
        chars.push(TAG);
    }
    // one may leave what another looks for: `<\->` is `<->` once the arrow is unescaped
    let mut changed = false;
    for (needle, pattern) in PATTERNS {
        if changed || text.contains(needle) {
            chars = gsub(&chars, *pattern);
            changed = true;
        }
    }
    chars.into_iter().filter(|&c| c != TAG).collect()
}

/// A replacement pattern: at a position, the length of the match and its replacement.
type Pattern = fn(&[char], usize) -> Option<(usize, String)>;

/// The patterns, each with what its matches hold.
const PATTERNS: &[(&str, Pattern)] = &[
    ("(C)", |c, i| fixed(c, i, "(C)", "\u{a9}")),
    ("(R)", |c, i| fixed(c, i, "(R)", "\u{ae}")),
    ("(TM)", |c, i| fixed(c, i, "(TM)", "\u{2122}")),
    ("--", spaced_em_dash),
    ("--", em_dash),
    ("...", |c, i| fixed(c, i, "...", "\u{2026}\u{200b}")),
    ("`'", |c, i| fixed(c, i, "`'", "\u{2019}")),
    ("'", apostrophe),
    ("->", |c, i| fixed(c, i, "->", "\u{2192}")),
    ("=>", |c, i| fixed(c, i, "=>", "\u{21d2}")),
    ("<-", |c, i| fixed(c, i, "<-", "\u{2190}")),
    ("<=", |c, i| fixed(c, i, "<=", "\u{21d0}")),
    ("&", entity),
];

/// `String#gsub`: replaces every match, scanning from the end of the previous one.
fn gsub(chars: &[char], pattern: Pattern) -> Vec<char> {
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        match pattern(chars, i) {
            Some((len, replacement)) if len > 0 => {
                out.extend(replacement.chars());
                i += len;
            }
            _ => {
                out.push(chars[i]);
                i += 1;
            }
        }
    }
    out
}

fn starts_with(chars: &[char], i: usize, s: &str) -> bool {
    (i..).zip(s.chars()).all(|(k, c)| chars.get(k) == Some(&c))
}

/// `\\?<literal>`: an escaped match keeps the literal, without the backslash.
fn fixed(chars: &[char], i: usize, literal: &str, replacement: &str) -> Option<(usize, String)> {
    let n = literal.chars().count();
    if chars[i] == '\\' && starts_with(chars, i + 1, literal) {
        return Some((n + 1, literal.to_owned()));
    }
    starts_with(chars, i, literal).then(|| (n, replacement.to_owned()))
}

fn is_line_start(chars: &[char], i: usize) -> bool {
    i == 0 || chars[i - 1] == '\n'
}

fn is_line_end(chars: &[char], i: usize) -> bool {
    i == chars.len() || chars[i] == '\n'
}

/// `(?: |\n|^|\\)--(?: |\n|$)`: an em dash between spaces, which it replaces with thin spaces.
fn spaced_em_dash(chars: &[char], i: usize) -> Option<(usize, String)> {
    let lead = if matches!(chars[i], ' ' | '\n' | '\\') && starts_with(chars, i + 1, "--") {
        1
    } else if is_line_start(chars, i) && starts_with(chars, i, "--") {
        0
    } else {
        return None;
    };
    let after = i + lead + 2;
    let trail = match chars.get(after) {
        Some(' ' | '\n') => 1,
        _ if is_line_end(chars, after) => 0,
        _ => return None,
    };
    let len = lead + 2 + trail;
    Some(if lead == 1 && chars[i] == '\\' {
        (len, chars[i + 1..i + len].iter().collect())
    } else {
        (len, "\u{2009}\u{2014}\u{2009}".to_owned())
    })
}

/// `(\p{Word})\\?--(?=\p{Word})`
fn em_dash(chars: &[char], i: usize) -> Option<(usize, String)> {
    let word = |k: usize| chars.get(k).is_some_and(|&c| crate::lines::is_word_char(c));
    if !word(i) {
        return None;
    }
    let escaped = chars.get(i + 1) == Some(&'\\');
    let dash = i + 1 + usize::from(escaped);
    if !(starts_with(chars, dash, "--") && word(dash + 2)) {
        return None;
    }
    let len = dash + 2 - i;
    Some(if escaped {
        (len, format!("{}--", chars[i]))
    } else {
        (len, format!("{}\u{2014}\u{200b}", chars[i]))
    })
}

/// `(\p{Alnum})\\?'(?=\p{Alpha})`
fn apostrophe(chars: &[char], i: usize) -> Option<(usize, String)> {
    if !chars[i].is_alphanumeric() {
        return None;
    }
    let escaped = chars.get(i + 1) == Some(&'\\');
    let quote = i + 1 + usize::from(escaped);
    if chars.get(quote) != Some(&'\'') || !chars.get(quote + 1).is_some_and(|c| c.is_alphabetic()) {
        return None;
    }
    Some(if escaped {
        (3, format!("{}'", chars[i]))
    } else {
        (2, format!("{}\u{2019}", chars[i]))
    })
}

/// `\\?&((?:[a-zA-Z][a-zA-Z]+\d{0,2}|#\d\d\d{0,4}|#x[\da-fA-F][\da-fA-F][\da-fA-F]{0,3});)`:
/// a character reference in the source. Asciidoctor passes it through to the HTML; the ASG
/// has the character for a numeric one and for `&lt;`, `&gt;` and `&amp;`, and keeps the
/// other named ones as they are. An escaped one stays as written, without the backslash.
fn entity(chars: &[char], i: usize) -> Option<(usize, String)> {
    let escaped = chars[i] == '\\';
    let amp = i + usize::from(escaped);
    if chars.get(amp) != Some(&'&') {
        return None;
    }
    let rest = &chars[amp + 1..];
    let count = |from: usize, pred: fn(&char) -> bool| {
        rest.get(from..)
            .map_or(0, |r| r.iter().take_while(|c| pred(c)).count())
    };
    let (len, decoded) = if rest.first() == Some(&'#') {
        if rest.get(1) == Some(&'x') {
            let n = count(2, char::is_ascii_hexdigit);
            if !(2..=5).contains(&n) || rest.get(2 + n) != Some(&';') {
                return None;
            }
            let hex: String = rest[2..2 + n].iter().collect();
            (
                n + 3,
                u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32),
            )
        } else {
            let n = count(1, char::is_ascii_digit);
            if !(2..=6).contains(&n) || rest.get(1 + n) != Some(&';') {
                return None;
            }
            let dec: String = rest[1..1 + n].iter().collect();
            (n + 2, dec.parse().ok().and_then(char::from_u32))
        }
    } else {
        let letters = count(0, char::is_ascii_alphabetic);
        if letters < 2 {
            return None;
        }
        let digits = count(letters, char::is_ascii_digit).min(2);
        if rest.get(letters + digits) != Some(&';') {
            return None;
        }
        let name: String = rest[..letters + digits].iter().collect();
        let decoded = match name.as_str() {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            _ => None,
        };
        (letters + digits + 1, decoded)
    };
    let written: String = chars[amp..=amp + len].iter().collect();
    let total = len + 1 + usize::from(escaped);
    Some(match decoded {
        Some('&') if !escaped => (total, AMP.to_string()),
        Some(c) if !escaped => (total, c.to_string()),
        _ if escaped => (total, written.replacen('&', &AMP.to_string(), 1)),
        _ => (total, written),
    })
}

/// Applies the `callouts` substitution to verbatim text (`sub_callouts` with
/// `CalloutSourceRx`): each callout at the end of a line (`<1>`, `<.>`, `<!--1-->`, maybe
/// after a line comment `//`, `#`, `--` or `;;`) is `<n>`, as the reference adapters give it;
/// `<.>` is numbered in order. An escaped one (`\<1>`) stays, without the backslash.
pub fn callouts(text: &str) -> String {
    callouts_found(text, None).0
}

/// [`callouts`], and the numbers of the callouts found, in order (escaped ones left out), as
/// `catalog_callouts` registers them. With a `line_comment` (the `line-comment` attribute),
/// a callout may follow that comment rather than `//`, `#`, `--` or `;;`, and has no XML
/// guard (`CalloutExtractRxMap`).
pub fn callouts_found(text: &str, line_comment: Option<&str>) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut found = Vec::new();
    for piece in callout_pieces(text, line_comment) {
        match piece {
            CalloutPiece::Text(t) => out.push_str(&t),
            CalloutPiece::Callout { number, .. } => {
                out.push('<');
                out.push_str(&number);
                out.push('>');
                found.push(number);
            }
        }
    }
    (out, found)
}

/// A piece of verbatim text, split at its callouts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalloutPiece {
    Text(String),
    /// A callout, numbered (`<.>` in order), with the line comment before it (`// `), its
    /// guard, or `<!--` for an XML one (`<!--1-->`).
    Callout {
        number: String,
        guard: String,
    },
}

/// The pieces of verbatim text around its callouts (see [`callouts_found`]): an escaped
/// callout is text, without its backslash.
pub fn callout_pieces(text: &str, line_comment: Option<&str>) -> Vec<CalloutPiece> {
    let mut autonum = 0;
    let mut pieces: Vec<CalloutPiece> = Vec::new();
    let push_text = |pieces: &mut Vec<CalloutPiece>, t: &str| {
        if let Some(CalloutPiece::Text(prev)) = pieces.last_mut() {
            prev.push_str(t);
        } else if !t.is_empty() {
            pieces.push(CalloutPiece::Text(t.to_owned()));
        }
    };
    for (k, line) in text.split('\n').enumerate() {
        if k > 0 {
            push_text(&mut pieces, "\n");
        }
        if !line.contains('<') {
            push_text(&mut pieces, line);
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut p = 0;
        let mut run = String::new();
        while p < chars.len() {
            match callout_at(&chars, p, line_comment) {
                Some(m) => {
                    if m.escaped {
                        // the match without its backslash
                        let kept: String = chars[p..m.end].iter().collect();
                        run.push_str(&kept.replacen('\\', "", 1));
                    } else {
                        let number = match m.number.as_str() {
                            "." => {
                                autonum += 1;
                                autonum.to_string()
                            }
                            n => n.to_owned(),
                        };
                        // `$1 || ($3 == '--' ? ['<!--', '-->'] : nil)`
                        let comment: String = chars[p..m.start].iter().collect();
                        let guard = match (comment.is_empty(), m.xml) {
                            (true, true) => "<!--".to_owned(),
                            _ => comment,
                        };
                        push_text(&mut pieces, &std::mem::take(&mut run));
                        pieces.push(CalloutPiece::Callout { number, guard });
                    }
                    p = m.end;
                }
                None => {
                    run.push(chars[p]);
                    p += 1;
                }
            }
        }
        push_text(&mut pieces, &run);
    }
    pieces
}

struct Callout {
    /// Where the callout mark (or its backslash) starts, after the line comment.
    start: usize,
    end: usize,
    escaped: bool,
    /// Whether it is an XML callout (`<!--1-->`).
    xml: bool,
    number: String,
}

/// `((?://|#|--|;;) ?)?(\\)?<!?(|--)(\d+|\.)\3>(?=(?: ?\\?<!?\3(?:\d+|\.)\3>)*$)` at `p`,
/// or with a `line_comment`, `(<line_comment> ?)?(\\)?<()(\d+|\.)>(?=(?: ?\\?<(?:\d+|\.)>)*$)`.
fn callout_at(chars: &[char], p: usize, line_comment: Option<&str>) -> Option<Callout> {
    let starts = |i: usize, s: &str| {
        s.chars()
            .enumerate()
            .all(|(k, c)| chars.get(i + k) == Some(&c))
    };
    let mut prefixes = Vec::with_capacity(3);
    let default_comments = ["//", "#", "--", ";;"];
    let comments: &[&str] = match line_comment {
        Some("") => &[],
        Some(comment) => &[comment][..],
        None => &default_comments,
    };
    // a custom line comment has no XML guard: `<1>` only
    let guarded = line_comment.is_none();
    for &comment in comments {
        if starts(p, comment) {
            let after = p + comment.chars().count();
            if chars.get(after) == Some(&' ') {
                prefixes.push(after + 1);
            }
            prefixes.push(after);
            break;
        }
    }
    prefixes.push(p);
    for q in prefixes {
        let escaped = chars.get(q) == Some(&'\\');
        let Some((guard, number, end)) = mark_at(
            chars,
            q + usize::from(escaped),
            (!guarded).then_some(false),
            guarded,
        ) else {
            continue;
        };
        // only more callouts with the same guard up to the end of the line
        let mut k = end;
        loop {
            if k == chars.len() {
                return Some(Callout {
                    start: q,
                    end,
                    escaped,
                    xml: guard,
                    number,
                });
            }
            let mut j = k + usize::from(chars[k] == ' ');
            j += usize::from(chars.get(j) == Some(&'\\'));
            match mark_at(chars, j, Some(guard), guarded) {
                Some((_, _, next)) => k = next,
                None => break,
            }
        }
    }
    None
}

/// `<!?(|--)(\d+|\.)\1>` at `i` (with the given guard, if any); returns the guard, the
/// number and where it ends. Without `bang`, `<!` is no mark.
fn mark_at(
    chars: &[char],
    i: usize,
    guard: Option<bool>,
    bang: bool,
) -> Option<(bool, String, usize)> {
    if chars.get(i) != Some(&'<') {
        return None;
    }
    let mut k = i + 1;
    k += usize::from(bang && chars.get(k) == Some(&'!'));
    for dashes in [false, true] {
        if guard.is_some_and(|g| g != dashes) {
            continue;
        }
        let mut j = k;
        if dashes {
            if chars.get(j) != Some(&'-') || chars.get(j + 1) != Some(&'-') {
                continue;
            }
            j += 2;
        }
        let number_start = j;
        if chars.get(j) == Some(&'.') {
            j += 1;
        } else {
            while chars.get(j).is_some_and(char::is_ascii_digit) {
                j += 1;
            }
        }
        if j == number_start {
            continue;
        }
        let number: String = chars[number_start..j].iter().collect();
        if dashes {
            if chars.get(j) != Some(&'-') || chars.get(j + 1) != Some(&'-') {
                continue;
            }
            j += 2;
        }
        if chars.get(j) == Some(&'>') {
            return Some((dashes, number, j + 1));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(text: &str) -> String {
        replacements(text, Edge::Text, Edge::Text)
    }

    #[test]
    fn callouts_are_numbered_and_lose_their_line_comment() {
        assert_eq!(
            callouts("a // <1>\nb # <.> <.>\nc \\<3>\nd <!--4-->\ne <1> x\nf <.>"),
            "a <1>\nb <1> <2>\nc <3>\nd <4>\ne <1> x\nf <3>"
        );
    }

    #[test]
    fn decoding_references() {
        assert_eq!(
            decode_references("&lt;a&gt; &amp;amp; &#169; &#xA9; &copy; & ;"),
            "<a> &amp; \u{a9} \u{a9} &copy; & ;"
        );
    }

    #[test]
    fn typographic_replacements() {
        assert_eq!(r("(C) (R) (TM)"), "\u{a9} \u{ae} \u{2122}");
        assert_eq!(r("a -- b"), "a\u{2009}\u{2014}\u{2009}b");
        assert_eq!(r("a\n-- b"), "a\u{2009}\u{2014}\u{2009}b");
        assert_eq!(r("-- b"), "\u{2009}\u{2014}\u{2009}b");
        assert_eq!(r("a--b--c"), "a\u{2014}\u{200b}b\u{2014}\u{200b}c");
        assert_eq!(r("wait..."), "wait\u{2026}\u{200b}");
        assert_eq!(r("it's `'90s"), "it\u{2019}s \u{2019}90s");
        assert_eq!(
            r("a -> b => c <- d <= e"),
            "a \u{2192} b \u{21d2} c \u{2190} d \u{21d0} e"
        );
        assert_eq!(
            r("&#169; &#x2014; &lt; &copy; &#1;"),
            "\u{a9} \u{2014} < &copy; &#1;"
        );
    }

    #[test]
    fn escaped_replacements() {
        assert_eq!(
            r("\\(C) a\\--b \\... it\\'s \\-> \\&#169;"),
            // the `&` of the escaped reference is one HTML escapes
            "(C) a--b ... it's -> \u{e002}#169;"
        );
        assert_eq!(r("&amp;sect; &sect;"), "\u{e002}sect; &sect;");
        assert_eq!(r("a \\-- b"), "a -- b");
    }

    #[test]
    fn tags_around_the_text() {
        // `*a*'s`: the apostrophe follows the closing tag, not a letter
        assert_eq!(replacements("'s", Edge::Tag, Edge::Text), "'s");
        // `--` at the start of a span's text is not at the start of a line
        assert_eq!(replacements("-- b", Edge::Tag, Edge::Tag), "-- b");
        assert_eq!(replacements("a --", Edge::Text, Edge::Tag), "a --");
    }
}
