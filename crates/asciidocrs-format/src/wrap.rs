//! Laying out prose: the words of a paragraph (or of a list item's text) wrapped at the line
//! width, one sentence per line, or on one line.
//!
//! The text is broken only at whitespace that is prose: in plain text or in the text of a
//! span (`*strong*`, `_emphasis_`...), not inside a macro, a link, a cross reference or a
//! passthrough, which stay whole. A paragraph holding what a line break means something to
//! (a comment line, a preprocessor directive, a hard line break, a multi-line macro) is kept
//! as written. Then no line may start or end where Asciidoctor would read other syntax: a
//! break that would is moved, and when the first line itself would read as other syntax the
//! prose is kept as written.

use std::collections::HashSet;

use asciidocrs_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidocrs_parser::{SyntaxNode, lines};

use crate::{Options, ProseWrap};

/// The preprocessor directives, which apply to a line that starts with them, and the
/// `embed::` macro of asciidoctor-rs, which must stay a line of its own.
const DIRECTIVES: &[&str] = &[
    "include::",
    "ifdef::",
    "ifndef::",
    "ifeval::",
    "endif::",
    "embed::",
];

/// The text of `inlines` laid out as `options` say, its first line starting at `column`;
/// `None` to keep it as written.
pub(crate) fn lay_out(inlines: &SyntaxNode, column: usize, options: &Options) -> Option<String> {
    let words = words(inlines)?;
    if words.is_empty() {
        return None;
    }
    let mut forbidden = HashSet::new();
    loop {
        let breaks = breaks(&words, column, options, &forbidden);
        let lines: Vec<String> = breaks
            .iter()
            .enumerate()
            .map(|(i, &start)| {
                let end = breaks.get(i + 1).copied().unwrap_or(words.len());
                words[start..end].join(" ")
            })
            .collect();
        match lines
            .iter()
            .enumerate()
            .find_map(|(i, line)| unsafe_line(&lines, i, line).then_some(i))
        {
            None => return Some(lines.join("\n")),
            // the first line reads as something else: no break can help
            Some(0) => return None,
            // the line starts (or the line before ends) like something else: no break there
            Some(i) => {
                forbidden.insert(breaks[i]);
            }
        }
    }
}

/// The words of the prose: runs of characters between the whitespace of plain text and of
/// spans. `None` when the prose holds something its line breaks matter to.
fn words(inlines: &SyntaxNode) -> Option<Vec<String>> {
    // the lines as written: one starting with a preprocessor directive is one, which an
    // include (not expanded here) reads as text
    let text = inlines.text().to_string();
    if text.lines().any(|line| {
        let line = line.trim_start().trim_start_matches('\\');
        DIRECTIVES.iter().any(|d| line.starts_with(d))
    }) {
        return None;
    }
    let mut words = Vec::new();
    let mut word = String::new();
    for token in inlines
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
    {
        if matches!(
            token.kind(),
            COMMENT
                | DIRECTIVE
                | SKIPPED_LINE
                | HARD_BREAK
                | DROPPED_METADATA
                | LIST_CONTINUATION
                // the `> ` of each line of a Markdown blockquote
                | QUOTE_MARKER
                | ATTRIBUTION_MARKER
        ) {
            return None;
        }
        // prose: text whose ancestors (below the inlines) are spans
        let prose = matches!(token.kind(), TEXT | WHITESPACE | NEWLINE)
            && token
                .parent_ancestors()
                .take_while(|n| n != inlines)
                .all(|n| n.kind().is_span());
        for c in token.text().chars() {
            if matches!(c, ' ' | '\t' | '\n' | '\r') {
                if !prose && c == '\n' {
                    return None;
                }
                if prose {
                    if !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                    continue;
                }
            }
            word.push(c);
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    Some(words)
}

/// Where the lines start (indexes of words), the breaks in `forbidden` left out.
fn breaks(
    words: &[String],
    column: usize,
    options: &Options,
    forbidden: &HashSet<usize>,
) -> Vec<usize> {
    let mut starts = vec![0];
    let mut width = column + words[0].chars().count();
    for k in 1..words.len() {
        let len = words[k].chars().count();
        let wanted = match options.prose_wrap {
            ProseWrap::Wrap => width + 1 + len > options.line_width,
            ProseWrap::Sentence => ends_sentence(&words[k - 1]) && starts_sentence(&words[k]),
            ProseWrap::Never | ProseWrap::Keep => false,
        };
        if wanted && !forbidden.contains(&k) {
            starts.push(k);
            width = len;
        } else {
            width += 1 + len;
        }
    }
    starts
}

/// Abbreviations that end with a period without ending a sentence.
const ABBREVIATIONS: &[&str] = &[
    "Mr.", "Mrs.", "Ms.", "Dr.", "Prof.", "St.", "vs.", "etc.", "cf.", "Fig.", "fig.", "No.",
    "no.", "Vol.", "vol.", "p.", "pp.", "approx.", "Inc.", "Ltd.", "Jr.", "Sr.",
];

fn ends_sentence(word: &str) -> bool {
    let core = word.trim_end_matches([')', ']', '"', '\'', '\u{201D}', '\u{2019}', '*', '_']);
    if !core.ends_with(['.', '!', '?']) || ABBREVIATIONS.contains(&core) {
        return false;
    }
    // `e.g.`, `i.e.`, `U.S.`: a period inside
    let body = core.trim_end_matches(['.', '!', '?']);
    !body.is_empty() && !body.contains('.')
}

fn starts_sentence(word: &str) -> bool {
    word.trim_start_matches(['(', '[', '"', '\'', '\u{201C}', '\u{2018}', '*', '_'])
        .chars()
        .next()
        .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit())
}

/// Whether line `i` of the prose would read as something other than prose: the first line
/// as a description list term; another line as any line the block parser or the
/// preprocessor recognizes, or after a line ending with a hard line break (` +`).
fn unsafe_line(lines: &[String], i: usize, line: &str) -> bool {
    if lines::dlist_item(line).is_some() {
        return true;
    }
    if i == 0 {
        return false;
    }
    if lines[i - 1].ends_with(" +") || lines[i - 1] == "+" {
        return true;
    }
    let directive = line.trim_start_matches('\\');
    lines::section_title(line).is_some()
        || line.chars().all(|c| "=-~^+".contains(c))
        || lines::delimiter(line).is_some()
        || lines::list_item(line).is_some()
        || lines::is_list_continuation(line)
        || lines::block_anchor(line).is_some()
        || lines::is_block_attribute_line(line)
        || lines::block_title(line).is_some()
        || lines::is_comment_line(line)
        || lines::admonition_label(line).is_some()
        || lines::break_line(line).is_some()
        || lines::block_macro(line).is_some()
        || lines::attribute_entry(line).is_some()
        || DIRECTIVES.iter().any(|d| directive.starts_with(d))
        || line.starts_with('>')
}
