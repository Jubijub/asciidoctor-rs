//! Whether two documents mean the same: the check of every formatting.

use asciidocrs_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidocrs_parser::{Attributes, SyntaxNode, model, parse_document};

/// Checks that `a` and `b` mean the same: the same semantic model (blocks, their attributes
/// and inlines, the header, tables...) apart from source locations and the whitespace in
/// text, and the same verbatim content (the lines of listing, literal, passthrough... blocks)
/// apart from the whitespace at the end of lines, which Asciidoctor strips. `Err` shows where
/// they part.
pub fn equivalent(a: &str, b: &str) -> Result<(), String> {
    let (pa, pb) = (
        parse_document(a, Attributes::with_defaults()),
        parse_document(b, Attributes::with_defaults()),
    );
    let (ma, mb) = (
        canonical(&format!("{:?}", model::document(&pa))),
        canonical(&format!("{:?}", model::document(&pb))),
    );
    if ma != mb {
        return Err(first_difference(&ma, &mb));
    }
    let (va, vb) = (verbatim(&pa.syntax()), verbatim(&pb.syntax()));
    if va != vb {
        let k = va.iter().zip(&vb).position(|(x, y)| x != y).unwrap_or(0);
        return Err(format!(
            "verbatim content: {:?} became {:?}",
            va.get(k),
            vb.get(k)
        ));
    }
    Ok(())
}

/// The debug form of a model without its locations, each run of whitespace in its strings
/// one space.
fn canonical(debug: &str) -> String {
    let mut out = String::with_capacity(debug.len());
    let mut chars = debug.chars().peekable();
    let mut in_string = false;
    let mut space = false;
    while let Some(c) = chars.next() {
        if !in_string {
            match c {
                '"' => in_string = true,
                // a character literal (`'"'`)
                '\'' => {
                    out.push(c);
                    while let Some(d) = chars.next() {
                        out.push(d);
                        if d == '\\' {
                            if let Some(e) = chars.next() {
                                out.push(e);
                            }
                        } else if d == '\'' {
                            break;
                        }
                    }
                    continue;
                }
                _ => {}
            }
            out.push(c);
            continue;
        }
        // in a string: `\n`, `\t`, `\r` and spaces are whitespace
        let whitespace = match c {
            ' ' => true,
            '\\' => match chars.peek() {
                Some('n' | 't' | 'r') => {
                    chars.next();
                    true
                }
                Some(_) => {
                    flush(&mut out, &mut space);
                    out.push('\\');
                    out.push(chars.next().unwrap_or_default());
                    continue;
                }
                None => false,
            },
            '"' => {
                space = false;
                in_string = false;
                out.push(c);
                continue;
            }
            _ => false,
        };
        if whitespace {
            space = true;
        } else {
            flush(&mut out, &mut space);
            out.push(c);
        }
    }
    strip_locations(&out)
}

fn flush(out: &mut String, space: &mut bool) {
    if *space {
        out.push(' ');
        *space = false;
    }
}

/// Removes the fields of a debug form that hold source offsets (`location`, `marks`) or
/// record syntax the formatter may rewrite without changing what it means: the
/// `delimiter` of a block (its length) and the `marker` of a list and its items (`*` or
/// `-`, `1.` or `.` for an arabic list). The value is `None`, `Some(...)` or a string.
fn strip_locations(debug: &str) -> String {
    let mut out = String::with_capacity(debug.len());
    let mut rest = debug;
    loop {
        let next = ["location: ", "marks: ", "delimiter: ", "marker: "]
            .iter()
            .filter_map(|field| rest.find(field).map(|k| (k, field.len())))
            .min();
        let Some((k, len)) = next else { break };
        out.push_str(&rest[..k]);
        let after = &rest[k + len..];
        let skip = if after.starts_with("None") {
            4
        } else if after.starts_with("Some(") {
            // to the parenthesis that closes `Some(`
            let mut depth = 0;
            after
                .char_indices()
                .find_map(|(i, c)| {
                    match c {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                return Some(i + 1);
                            }
                        }
                        _ => {}
                    }
                    None
                })
                .unwrap_or(after.len())
        } else if after.starts_with('"') {
            // to the closing quote, past escaped characters
            let mut escaped = false;
            after
                .char_indices()
                .skip(1)
                .find_map(|(i, c)| {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        return Some(i + 1);
                    }
                    None
                })
                .unwrap_or(after.len())
        } else {
            0
        };
        rest = &after[skip..];
    }
    out.push_str(rest);
    out
}

/// The lines of the verbatim content of a tree, without the whitespace at their ends.
fn verbatim(root: &SyntaxNode) -> Vec<String> {
    root.descendants()
        .filter(|n| n.kind() == VERBATIM_CONTENT)
        .flat_map(|n| {
            let text: String = n
                .descendants_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .map(|t| t.text().to_string())
                .collect();
            text.lines()
                .map(|l| {
                    l.trim_end_matches(asciidocrs_parser::lines::is_rstrip_char)
                        .to_owned()
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Where two canonical forms part, with some context.
fn first_difference(a: &str, b: &str) -> String {
    let k = a
        .char_indices()
        .zip(b.chars())
        .find(|((_, x), y)| x != y)
        .map_or(a.len().min(b.len()), |((k, _), _)| k);
    let start = a[..k].char_indices().rev().nth(60).map_or(0, |(i, _)| i);
    let end = |s: &str| {
        s[k.min(s.len())..]
            .char_indices()
            .nth(60)
            .map_or(s.len(), |(i, _)| k + i)
    };
    format!(
        "…{}… became …{}…",
        &a[start..end(a)],
        &b[start.min(b.len())..end(b)]
    )
}
