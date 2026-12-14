//! The preprocessor: splits the source into lines and evaluates conditional directives.
//!
//! It never rewrites text. Each line it outputs is a slice of the source, and everything else
//! (line terminators, trailing whitespace, directive lines, excluded lines) is recorded as
//! trivia with its source range. The parser works on the lines and puts the trivia back into
//! the tree, which keeps the tree lossless.
//!
//! Include directives are processed by [`crate::include`]: it inserts the included lines after
//! the directive line, and this pass then turns the directive line into trivia. Without
//! include processing, an `include::` line is passed through as text.
//! NOTE: Asciidoctor evaluates conditionals lazily, as the parser reads lines, so an attribute
//! entry affects the conditionals below it. This pass tracks attribute entries itself to get
//! the same effect, but it cannot tell an attribute entry from a line that looks like one
//! inside a verbatim block, where Asciidoctor would not apply it.

use std::ops::Range;

use crate::attributes::Attributes;
use crate::include::{self, Pending, SourceMap};
use crate::lines::{self, is_rstrip_char};
use crate::syntax::SyntaxKind;

/// A line of the preprocessor output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line<'s> {
    /// The text of the line, without its line terminator and trailing whitespace.
    pub text: &'s str,
    /// The byte offset of `text` in the source.
    pub offset: usize,
    /// The 1-based number of the source line it comes from.
    pub lineno: usize,
}

impl Line<'_> {
    pub fn end(&self) -> usize {
        self.offset + self.text.len()
    }

    pub fn range(&self) -> Range<usize> {
        self.offset..self.end()
    }
}

/// A piece of the source that is not part of any output line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trivia {
    pub range: Range<usize>,
    pub kind: SyntaxKind,
}

/// The severity of a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// A problem found while processing the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    /// The 1-based line, in the file it is reported on.
    pub line: usize,
    /// The file it is reported on, for an included file (as the source map shows it).
    pub path: Option<String>,
    pub message: String,
}

/// The output of the preprocessor.
#[derive(Debug, Clone, Default)]
pub struct Preprocessed<'s> {
    pub lines: Vec<Line<'s>>,
    /// Sorted by position, never overlapping each other nor any line.
    pub trivia: Vec<Trivia>,
    pub diagnostics: Vec<Diagnostic>,
    /// The attributes in effect at the end of the source.
    pub attributes: Attributes,
}

struct Frame {
    target: String,
    /// Whether lines are skipped while this frame is open (including because of an outer frame).
    skipping: bool,
}

/// A conditional directive line (`ConditionalDirectiveRx`).
struct Directive<'s> {
    escaped: bool,
    name: &'s str,
    target: &'s str,
    /// The text between the brackets, with its range in the line.
    text: Option<(&'s str, Range<usize>)>,
}

/// `ConditionalDirectiveRx = /^(\\)?(ifdef|ifndef|ifeval|endif)::(\S*?(?:([,+])\S*?)?)\[(.+)?\]$/`
fn directive(line: &str) -> Option<Directive<'_>> {
    let (escaped, rest) = match line.strip_prefix('\\') {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let name = ["ifdef", "ifndef", "ifeval", "endif"]
        .into_iter()
        .find(|n| rest.starts_with(n))?;
    let rest = rest[name.len()..].strip_prefix("::")?;
    if !rest.ends_with(']') {
        return None;
    }
    // The target has no whitespace; the text runs from the first `[` to the last `]`.
    let open = rest.find('[')?;
    let target = &rest[..open];
    if target.contains(char::is_whitespace) {
        return None;
    }
    let base = line.len() - rest.len();
    let text_range = base + open + 1..line.len() - 1;
    let text = (!text_range.is_empty()).then(|| (&line[text_range.clone()], text_range));
    Some(Directive {
        escaped,
        name,
        target,
        text,
    })
}

/// Runs the preprocessor over `src`, passing include directives through as text.
pub fn preprocess<'s>(src: &'s str, attributes: Attributes) -> Preprocessed<'s> {
    run(src, attributes, &SourceMap::default(), false).0
}

/// Runs the preprocessor over the text [`include::expand`] gave: an include directive line is
/// trivia, and the included lines follow it.
pub fn preprocess_expanded<'s>(
    text: &'s str,
    attributes: Attributes,
    map: &SourceMap,
) -> Preprocessed<'s> {
    run(text, attributes, map, false).0
}

/// Runs the preprocessor over `src`, an expanded text whose inserted pieces `map` records.
/// With `stop`, stops at the first include directive line not processed yet and returns it,
/// the attributes then being those in effect at that line.
pub(crate) fn run<'s>(
    src: &'s str,
    attributes: Attributes,
    map: &SourceMap,
    stop: bool,
) -> (Preprocessed<'s>, Option<Pending>) {
    let mut out = Preprocessed {
        attributes,
        ..Default::default()
    };
    let mut stack: Vec<Frame> = Vec::new();
    let mut pos = 0;
    let mut lineno = 0;
    // The inclusions the current line is in, innermost last, with the line number to go
    // back to after each one.
    let mut within: Vec<(usize, usize)> = Vec::new();
    let mut next_inclusion = 0;
    if src.starts_with('\u{FEFF}') {
        out.trivia.push(Trivia {
            range: 0..3,
            kind: SyntaxKind::BOM,
        });
        pos = 3;
    }
    while pos < src.len() {
        while let Some(&(i, saved)) = within.last() {
            if map.inclusions[i].range.end > pos {
                break;
            }
            lineno = saved;
            within.pop();
        }
        while let Some(inc) = map.inclusions.get(next_inclusion)
            && inc.range.start <= pos
        {
            if inc.range.start == pos && inc.range.end > pos {
                within.push((next_inclusion, lineno));
                lineno = inc.lineno - 1;
            }
            next_inclusion += 1;
        }
        lineno += 1;
        let current = within.last().map(|&(i, _)| &map.inclusions[i]);
        let asciidoc = current.is_none_or(|inc| inc.asciidoc);
        // The file the line is in: generated lines are in the file of their directive.
        let file = within
            .iter()
            .rev()
            .map(|&(i, _)| &map.inclusions[i])
            .find(|inc| inc.path.is_some());
        let (content_end, term_end) = match src[pos..].find('\n') {
            Some(nl) => {
                let nl = pos + nl;
                let content_end = if nl > pos && src.as_bytes()[nl - 1] == b'\r' {
                    nl - 1
                } else {
                    nl
                };
                (content_end, nl + 1)
            }
            None => (src.len(), src.len()),
        };
        let raw = &src[pos..content_end];
        let text = raw.trim_end_matches(is_rstrip_char);
        let text_end = pos + text.len();
        let skipping = stack.last().is_some_and(|f| f.skipping);
        let diagnostics_before = out.diagnostics.len();

        if !asciidoc {
            // The lines of a file that isn't AsciiDoc aren't preprocessed.
            push_line(&mut out, src, pos, text_end, content_end, term_end, lineno);
            pos = term_end;
            continue;
        }
        if let Some((escaped, target, attrlist)) = include::include_directive(text)
            .filter(|_| !skipping && map.handled(pos) != Some(false))
        {
            if map.handled(pos) == Some(true) {
                out.trivia.push(Trivia {
                    range: pos..term_end,
                    kind: SyntaxKind::DIRECTIVE,
                });
                pos = term_end;
                continue;
            }
            if escaped {
                // An escaped directive is kept, without its backslash.
                out.trivia.push(Trivia {
                    range: pos..pos + 1,
                    kind: SyntaxKind::BACKSLASH,
                });
                push_line(
                    &mut out,
                    src,
                    pos + 1,
                    text_end,
                    content_end,
                    term_end,
                    lineno,
                );
                pos = term_end;
                continue;
            }
            if stop {
                let pending = Pending {
                    line_start: pos,
                    content_end,
                    term_end,
                    target: target.to_owned(),
                    attrlist: attrlist.map(str::to_owned),
                    lineno,
                    file: file.and_then(|inc| inc.file.clone()),
                    path: file.and_then(|inc| inc.path.clone()),
                    depth: current.map_or(0, |inc| inc.depth),
                    max_depth: current.map_or(map.max_depth, |inc| inc.max_depth),
                };
                return (out, Some(pending));
            }
        }
        if let Some(d) = directive(text) {
            if d.escaped {
                if !skipping {
                    // An escaped directive is kept, without its backslash.
                    out.trivia.push(Trivia {
                        range: pos..pos + 1,
                        kind: SyntaxKind::BACKSLASH,
                    });
                    push_line(
                        &mut out,
                        src,
                        pos + 1,
                        text_end,
                        content_end,
                        term_end,
                        lineno,
                    );
                } else {
                    out.trivia.push(Trivia {
                        range: pos..term_end,
                        kind: SyntaxKind::SKIPPED_LINE,
                    });
                }
                pos = term_end;
                continue;
            }
            let kept = evaluate(&d, &mut stack, skipping, &mut out, lineno);
            let path = file.and_then(|inc| inc.path.clone());
            for d in &mut out.diagnostics[diagnostics_before..] {
                d.path = path.clone();
            }
            match (kept, d.text) {
                (true, Some((_, range))) => {
                    // A single-line conditional whose condition holds: its text is the line.
                    let start = pos + range.start;
                    let end = pos + range.end;
                    out.trivia.push(Trivia {
                        range: pos..start,
                        kind: SyntaxKind::DIRECTIVE,
                    });
                    out.lines.push(Line {
                        text: &src[start..end],
                        offset: start,
                        lineno,
                    });
                    out.trivia.push(Trivia {
                        range: end..text_end,
                        kind: SyntaxKind::DIRECTIVE,
                    });
                    push_line_end(&mut out, text_end, content_end, term_end);
                }
                _ => out.trivia.push(Trivia {
                    range: pos..term_end,
                    kind: SyntaxKind::DIRECTIVE,
                }),
            }
            pos = term_end;
            continue;
        }

        if skipping {
            out.trivia.push(Trivia {
                range: pos..term_end,
                kind: SyntaxKind::SKIPPED_LINE,
            });
        } else {
            if let Some(entry) = lines::attribute_entry(text) {
                let name = &text[entry.name.clone()];
                let value = entry.value.map(|v| &text[v]).unwrap_or("");
                let mut value = (entry.bang.is_none()).then(|| out.attributes.substitute(value));
                // `Parser.store_attribute`: a `leveloffset` of `+n` or `-n` is relative.
                if name == "leveloffset"
                    && let Some(v) = value.as_mut()
                    && v.starts_with(['+', '-'])
                {
                    let current = out.attributes.get("leveloffset").map_or(0, leading_int);
                    *v = (current + leading_int(v)).to_string();
                }
                out.attributes.set_from_document(name, value.as_deref());
            }
            push_line(&mut out, src, pos, text_end, content_end, term_end, lineno);
        }
        pos = term_end;
    }
    if let Some(frame) = stack.last() {
        out.diagnostics.push(Diagnostic {
            severity: Severity::Error,
            line: lineno.max(1),
            path: None,
            message: format!(
                "unterminated preprocessor conditional directive: {}",
                frame.target
            ),
        });
    }
    (out, None)
}

fn push_line<'s>(
    out: &mut Preprocessed<'s>,
    src: &'s str,
    start: usize,
    text_end: usize,
    content_end: usize,
    term_end: usize,
    lineno: usize,
) {
    out.lines.push(Line {
        text: &src[start..text_end],
        offset: start,
        lineno,
    });
    push_line_end(out, text_end, content_end, term_end);
}

fn push_line_end(out: &mut Preprocessed<'_>, text_end: usize, content_end: usize, term_end: usize) {
    if text_end < content_end {
        out.trivia.push(Trivia {
            range: text_end..content_end,
            kind: SyntaxKind::WHITESPACE,
        });
    }
    if content_end < term_end {
        out.trivia.push(Trivia {
            range: content_end..term_end,
            kind: SyntaxKind::NEWLINE,
        });
    }
}

/// Evaluates a conditional directive, updating the stack. Returns whether a single-line
/// directive keeps its text (always false for the other forms).
fn evaluate(
    d: &Directive<'_>,
    stack: &mut Vec<Frame>,
    skipping: bool,
    out: &mut Preprocessed<'_>,
    lineno: usize,
) -> bool {
    let mut error = |message: String| {
        out.diagnostics.push(Diagnostic {
            severity: Severity::Error,
            line: lineno,
            path: None,
            message,
        });
    };
    if d.name == "endif" {
        match stack.last() {
            None => error(format!(
                "unmatched preprocessor directive: endif::{}[]",
                d.target
            )),
            Some(frame) if !d.target.is_empty() && frame.target != d.target => error(format!(
                "mismatched preprocessor directive: endif::{}[], expected endif::{}[]",
                d.target, frame.target
            )),
            Some(_) => {
                stack.pop();
            }
        }
        return false;
    }
    if skipping {
        if d.text.is_none() {
            stack.push(Frame {
                target: d.target.to_owned(),
                skipping: true,
            });
        }
        return false;
    }
    let attrs = &out.attributes;
    let holds = match d.name {
        "ifdef" | "ifndef" => {
            if d.target.is_empty() {
                error(format!(
                    "malformed preprocessor directive - missing target: {}::[]",
                    d.name
                ));
                return false;
            }

            if d.target.contains(',') {
                let any = d.target.split(',').any(|n| attrs.is_set(n));
                if d.name == "ifdef" { any } else { !any }
            } else if d.target.contains('+') {
                let all = d.target.split('+').all(|n| attrs.is_set(n));
                if d.name == "ifdef" { all } else { !all }
            } else {
                attrs.is_set(d.target) == (d.name == "ifdef")
            }
        }
        _ => {
            // ifeval: no target, an expression. A malformed one is dropped without opening a
            // block, as in Ruby (the spec, since SDR-9's 2026-12 revision, differs).
            if !d.target.is_empty() {
                let text = d.text.as_ref().map_or("", |(t, _)| t);
                error(format!(
                    "malformed preprocessor directive - target not permitted: ifeval::{}[{text}]",
                    d.target
                ));
                return false;
            }
            let Some((expr, _)) = d.text.as_ref() else {
                error(
                    "malformed preprocessor directive - missing expression: ifeval::[]".to_owned(),
                );
                return false;
            };
            match eval_expression(expr, attrs) {
                Some(result) => result,
                None => {
                    error(format!(
                        "malformed preprocessor directive - invalid expression: ifeval::[{expr}]"
                    ));
                    return false;
                }
            }
        }
    };
    if d.text.is_some() && d.name != "ifeval" {
        return holds;
    }
    stack.push(Frame {
        target: d.target.to_owned(),
        skipping: !holds,
    });
    false
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Nil,
}

/// `EvalExpressionRx = /^(.+?) *([=!><]=|[><]) *(.+)$/`, then `resolve_expr_val` on both sides.
fn eval_expression(expr: &str, attrs: &Attributes) -> Option<bool> {
    let bytes = expr.as_bytes();
    let (op_start, op) = (1..bytes.len()).find_map(|i| {
        let two = expr
            .get(i..i + 2)
            .filter(|s| matches!(*s, "==" | "!=" | "<=" | ">="));
        match two {
            Some(op) => Some((i, op)),
            None if matches!(bytes[i], b'<' | b'>') => Some((i, &expr[i..i + 1])),
            None => None,
        }
    })?;
    let lhs = expr[..op_start].trim_end_matches(' ');
    let rhs = expr[op_start + op.len()..].trim_start_matches(' ');
    if lhs.is_empty() || rhs.is_empty() {
        return None;
    }
    let (l, r) = (resolve_value(lhs, attrs), resolve_value(rhs, attrs));
    use std::cmp::Ordering;
    let ord = match (&l, &r) {
        (Value::Str(a), Value::Str(b)) => Some(a.cmp(b)),
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
        (Value::Int(a), Value::Float(b)) => (*a as f64).partial_cmp(b),
        (Value::Float(a), Value::Int(b)) => a.partial_cmp(&(*b as f64)),
        _ => None,
    };
    Some(match op {
        "==" => ord.map_or(l == r, |o| o == Ordering::Equal),
        "!=" => ord.map_or(l != r, |o| o != Ordering::Equal),
        "<" => ord? == Ordering::Less,
        "<=" => ord? != Ordering::Greater,
        ">" => ord? == Ordering::Greater,
        _ => ord? != Ordering::Less,
    })
}

fn resolve_value(val: &str, attrs: &Attributes) -> Value {
    let quoted = val.len() >= 2
        && ((val.starts_with('"') && val.ends_with('"'))
            || (val.starts_with('\'') && val.ends_with('\'')));
    if quoted {
        return Value::Str(attrs.substitute(&val[1..val.len() - 1]));
    }
    let val = attrs.substitute(val);
    match val.as_str() {
        "" | "nil" => Value::Nil,
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        v if v.contains('.') => v.parse().map(Value::Float).unwrap_or(Value::Float(0.0)),
        v => Value::Int(leading_int(v)),
    }
}

/// The integer at the start of `v` (Ruby's `String#to_i`), 0 if there is none.
pub(crate) fn leading_int(v: &str) -> i64 {
    let v = v.trim_start();
    let sign = usize::from(v.starts_with(['-', '+']));
    let digits = v[sign..].bytes().take_while(u8::is_ascii_digit).count();
    v[..sign + digits].parse().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(src: &str, attrs: &[(&str, Option<&str>)]) -> Vec<(String, usize)> {
        let mut a = Attributes::with_defaults();
        a.apply_api(attrs.iter().copied());
        preprocess(src, a)
            .lines
            .iter()
            .map(|l| (l.text.to_owned(), l.lineno))
            .collect()
    }

    #[test]
    fn ifdef_blocks() {
        let src =
            "ifdef::cloud[]\ncloud\nendif::[]\nifdef::on-premises[]\non premises\nendif::[]\nboth";
        assert_eq!(
            texts(src, &[("cloud", Some(""))]),
            [("cloud".into(), 2), ("both".into(), 7)]
        );
    }

    #[test]
    fn single_line_ifdef() {
        assert_eq!(
            texts("ifdef::cloud[cloud only]", &[("cloud", Some(""))]),
            [("cloud only".into(), 1)]
        );
        assert!(texts("ifdef::cloud[cloud only]", &[]).is_empty());
        assert_eq!(texts("ifndef::cloud[x]", &[]), [("x".into(), 1)]);
    }

    #[test]
    fn nested_and_any_all() {
        let src = "ifdef::a,b[]\nany\nifndef::a+b[]\nnot all\nendif::[]\nendif::[]";
        assert_eq!(
            texts(src, &[("b", Some(""))]),
            [("any".into(), 2), ("not all".into(), 4)]
        );
        let src = "ifdef::x[]\nifdef::y[]\nno\nendif::[]\nendif::[]\nyes";
        assert_eq!(texts(src, &[("y", Some(""))]), [("yes".into(), 6)]);
    }

    #[test]
    fn ifeval() {
        let src = "ifeval::[{level} >= 2]\nhigh\nendif::[]\nifeval::[\"{backend}\" == \"html5\"]\nhtml\nendif::[]";
        assert_eq!(
            texts(src, &[("level", Some("3"))]),
            [("high".into(), 2), ("html".into(), 5)]
        );
    }

    /// As in Ruby, a malformed `ifeval` (with a target, or without an expression) is dropped
    /// and opens no block, so the lines after it are kept. The spec (SDR-9, revised 2026-12)
    /// says to ignore the target and to evaluate an empty expression as false.
    #[test]
    fn malformed_ifeval_is_dropped() {
        for src in [
            "ifeval::x[1 == 2]\nyes\nendif::[]",
            "ifeval::[]\nyes\nendif::[]",
        ] {
            assert_eq!(texts(src, &[]), [("yes".into(), 2)], "{src}");
            let messages: Vec<_> = preprocess(src, Attributes::with_defaults())
                .diagnostics
                .into_iter()
                .map(|d| d.message)
                .collect();
            assert!(messages[0].starts_with("malformed"), "{messages:?}");
            assert!(messages[1].starts_with("unmatched"), "{messages:?}");
        }
    }

    #[test]
    fn attribute_entries_affect_conditionals() {
        let src = ":flag:\nifdef::flag[]\nyes\nendif::[]";
        assert_eq!(texts(src, &[]), [(":flag:".into(), 1), ("yes".into(), 3)]);
    }

    #[test]
    fn trivia_cover_the_source() {
        let src = "\u{FEFF}a  \r\nifdef::x[]\nskipped\nendif::[]\n\\ifdef::y[]\nb";
        let p = preprocess(src, Attributes::default());
        let mut pieces: Vec<Range<usize>> = p.lines.iter().map(|l| l.range()).collect();
        pieces.extend(p.trivia.iter().map(|t| t.range.clone()));
        pieces.sort_by_key(|r| r.start);
        let mut pos = 0;
        for r in pieces.into_iter().filter(|r| !r.is_empty()) {
            assert_eq!(r.start, pos);
            pos = r.end;
        }
        assert_eq!(pos, src.len());
        assert_eq!(
            p.lines.iter().map(|l| l.text).collect::<Vec<_>>(),
            ["a", "ifdef::y[]", "b"]
        );
    }
}
