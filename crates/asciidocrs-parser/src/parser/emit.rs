//! Emits the nodes of inline content: the text is parsed by [`crate::inline`], and its nodes
//! are mapped back to the source the text was put together from.

use std::collections::HashMap;

use crate::attributes::Attributes;
use crate::inline::{self, Inline};
use crate::sink::Sink;
use crate::syntax::SyntaxKind::*;

/// Emits inline content made of line segments `(source offset, text)`, joined by line
/// terminators, as an `INLINES` node. The values of its attribute references go in `values`,
/// by source offset, and what `pass:` macros made of them in `markup`.
pub(super) fn emit_inline_content(
    sink: &mut Sink<'_>,
    segments: &[(usize, &str)],
    attributes: &mut Attributes,
    stored: &HashMap<String, String>,
    values: &mut HashMap<usize, String>,
    markup: &mut HashMap<usize, inline::ValueMarkup>,
    context: inline::Context,
) {
    let map = TextMap::new(segments);
    if map.text.is_empty() {
        return;
    }
    let parsed = inline::parse(
        &map.text,
        &mut |body| attributes.resolve_reference(body),
        context,
    );
    for (offset, value) in parsed.values {
        let mut value = value;
        let name = map.text[offset..]
            .strip_prefix('{')
            .and_then(|r| r.split_once('}'))
            .map(|(name, _)| name.to_lowercase());
        let parts = name.as_deref().and_then(|n| attributes.markup(n));
        let after = parsed.values_subs.get(&offset).copied();
        if after.is_some()
            && parts.is_none()
            && let Some(as_stored) = name.as_deref().and_then(|n| stored.get(n))
        {
            // the special characters of the value were escaped when it was set
            value = as_stored.clone();
        }
        if parts.is_some() || after.is_some() {
            let parts = parts.cloned().unwrap_or_default();
            markup.insert(map.to_source(offset), inline::ValueMarkup { parts, after });
        }
        values.insert(map.to_source(offset), value);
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
            Inline::Break(r) => {
                sink.token(HARD_BREAK, map.to_source(r.start), map.to_source(r.end));
            }
            Inline::Reference(r) => {
                sink.token(
                    ATTRIBUTE_REFERENCE,
                    map.to_source(r.start),
                    map.to_source(r.end),
                );
            }
            Inline::Macro(m) => {
                sink.start(m.kind, map.to_source(r.start));
                let mut at = r.start;
                for part in &m.parts {
                    // between parts, only escaping backslashes (`[\{name}]`)
                    let range = part.range();
                    emit_gap(sink, map, escapes, at, range.start);
                    at = range.end;
                    match part {
                        inline::Part::Token(kind, t) => {
                            sink.token(*kind, map.to_source(t.start), map.to_source(t.end));
                        }
                        inline::Part::Reference(t) => sink.token(
                            ATTRIBUTE_REFERENCE,
                            map.to_source(t.start),
                            map.to_source(t.end),
                        ),
                        inline::Part::Text(t, children) => {
                            let kind = if m.kind == PASS {
                                PASS_CONTENT
                            } else {
                                LINK_TEXT
                            };
                            sink.start(kind, map.to_source(t.start));
                            emit_inlines(sink, map, escapes, children, t.start, t.end);
                            sink.finish();
                        }
                    }
                }
                sink.finish();
            }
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

/// The last of the replacements (`REPLACEMENTS`, "restore entities"):
/// `\\?(&)amp;((?:[a-zA-Z][a-zA-Z]+\d{0,2}|#\d\d\d{0,4}|#x[\da-fA-F][\da-fA-F][\da-fA-F]{0,3});)`
/// gives `&` and the reference back, and an escaped one stays escaped (backslash dropped).
pub(super) fn restore_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("&amp;") {
        let after = &rest[at + 5..];
        let b = after.as_bytes();
        let run = |from: usize, pred: fn(&u8) -> bool| {
            b.get(from..)
                .map_or(0, |r| r.iter().take_while(|c| pred(c)).count())
        };
        let len = if b.first() == Some(&b'#') {
            if b.get(1) == Some(&b'x') {
                let n = run(2, u8::is_ascii_hexdigit);
                (2..=5).contains(&n).then_some(2 + n)
            } else {
                let n = run(1, u8::is_ascii_digit);
                (2..=6).contains(&n).then_some(1 + n)
            }
        } else {
            let letters = run(0, u8::is_ascii_alphabetic);
            let digits = run(letters, u8::is_ascii_digit).min(2);
            (letters >= 2).then_some(letters + digits)
        }
        .filter(|&n| b.get(n) == Some(&b';'));
        let escaped = rest[..at].ends_with('\\');
        match len {
            Some(n) => {
                out.push_str(&rest[..at - usize::from(escaped)]);
                if escaped {
                    out.push_str("&amp;");
                } else {
                    out.push('&');
                }
                out.push_str(&after[..=n]);
                rest = &after[n + 1..];
            }
            None => {
                out.push_str(&rest[..at + 5]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `sub_specialchars`: `&`, `<` and `>` as character references.
pub(crate) fn escape_specialchars(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
