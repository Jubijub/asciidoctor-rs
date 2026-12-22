//! Delimiters out of step: a delimiter too many, or one missing, makes every later delimiter
//! of the kind open what it was to close. Asciidoctor only sees it at the end, where the last
//! block has no closing delimiter; the place to fix is where the blocks start to hold what
//! goes between blocks (section titles, block attribute lines).

use std::ops::Range;

use asciidocrs_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidocrs_parser::{Attributes, SyntaxNode, lines, parse_document};

/// Where the delimiters of a document get out of step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutOfStep {
    /// The range of the delimiter that opens the first block that looks wrong, in bytes.
    pub start: usize,
    pub end: usize,
    /// The start of the block Asciidoctor finds unterminated; `None` when another mistake
    /// (often the example of a block in another one) puts the delimiters back in step.
    pub last: Option<usize>,
    /// What is wrong, for a message.
    pub message: String,
}

/// A line of what is between two delimiters that shows it isn't the content of a block, and
/// how sure that is.
struct Evidence {
    weight: usize,
    /// Whether the last line introduces the block the next delimiter was to open.
    introduces: bool,
    line: Option<(usize, String)>,
}

/// The block around some delimiters, the closing delimiter they share, and their ranges.
type Group<'a> = (Option<SyntaxNode>, &'a str, Vec<Range<usize>>);

/// The places where the delimiters of `src` get out of step. A block without its closing
/// delimiter whose content looks right (say, a listing that runs to the end) isn't one.
pub fn out_of_step(src: &str) -> Vec<OutOfStep> {
    let (body, _) = asciidocrs_parser::include::skip_front_matter(src);
    let front = src.len() - body.len();
    let front_lines = src[..front].matches('\n').count();
    let root = parse_document(body, Attributes::with_defaults()).syntax();
    let blocks: Vec<(SyntaxNode, Vec<Range<usize>>)> = root
        .descendants()
        .filter(|n| n.kind() == DELIMITED_BLOCK)
        .map(|n| {
            let delimiters = n
                .children_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .filter(|t| t.kind() == DELIMITER)
                .map(|t| t.text_range().start().into()..t.text_range().end().into())
                .collect();
            (n, delimiters)
        })
        .collect();
    // the delimiters that can be out of step with each other: of one kind, in the same block
    let mut groups: Vec<Group> = Vec::new();
    for (node, delimiters) in &blocks {
        let Some(closing) = delimiters.first().and_then(|d| opaque(&body[d.clone()])) else {
            continue;
        };
        let parent = parent_block(node);
        match groups
            .iter_mut()
            .find(|(p, c, _)| *c == closing && *p == parent)
        {
            Some((_, _, fences)) => fences.extend(delimiters.iter().cloned()),
            None => groups.push((parent, closing, delimiters.clone())),
        }
    }
    let mut found: Vec<OutOfStep> = groups
        .into_iter()
        .filter_map(|(parent, closing, fences)| {
            let limit = parent.map_or(body.len(), |p| p.text_range().end().into());
            locate(body, &fences, limit, closing, front_lines)
        })
        .map(|place| OutOfStep {
            start: place.start + front,
            end: place.end + front,
            last: place.last.map(|l| l + front),
            ..place
        })
        .collect();
    found.sort_by_key(|p| p.start);
    found
}

/// The closing delimiter of a block whose content isn't made of blocks, given its opening one.
fn opaque(delimiter: &str) -> Option<&str> {
    let text = delimiter.trim_end();
    if text.starts_with("```") {
        return Some("```");
    }
    (text != "--" && text.starts_with(['-', '.', '+', '/', '|', ',', ':', '!'])).then_some(text)
}

fn parent_block(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.ancestors()
        .skip(1)
        .find(|n| n.kind() == DELIMITED_BLOCK)
}

/// The delimiter from which the pairs look wrong: without it, the pairs before it and those
/// after it look right, or as right as can be.
fn locate(
    body: &str,
    fences: &[Range<usize>],
    limit: usize,
    closing: &str,
    front_lines: usize,
) -> Option<OutOfStep> {
    let last = fences.len().checked_sub(1)?;
    // what is after each delimiter, up to the next one
    let after: Vec<Evidence> = (0..=last)
        .map(|k| {
            let end = fences.get(k + 1).map_or(limit, |f| f.start);
            evidence(body, fences[k].clone(), end, k < last)
        })
        .collect();
    let weight = |k: usize| after[k].weight;
    let unterminated = last.is_multiple_of(2);
    let place = if unterminated {
        extra_delimiter(&weight, last)?
    } else {
        shifted_run(&weight, &|k| after[k].introduces, last)?
    };
    let open = fences[place].clone();
    let what = match &after[place].line {
        Some((at, text)) => format!("`{text}` (line {})", front_lines + line_number(body, *at)),
        None => "what looks like text between two blocks".to_owned(),
    };
    let cause = if introduced(body, open.start) {
        format!("its closing `{closing}` is probably missing")
    } else {
        format!("this `{closing}` is probably extra, or one is missing or extra just before it")
    };
    Some(OutOfStep {
        start: open.start,
        end: open.end,
        last: unterminated.then(|| fences[last].start),
        message: format!(
            "{}he `{closing}` delimiters are out of step from here on, where a \
             block takes in {what}: {cause}",
            if unterminated {
                "Unterminated block: t"
            } else {
                "T"
            }
        ),
    })
}

/// With a delimiter without its pair: the one to do without for the blocks to look right, if
/// they don't as they are read. `weight(k)` is the evidence that what follows the delimiter
/// `k` isn't the content of a block.
fn extra_delimiter(weight: &dyn Fn(usize) -> usize, last: usize) -> Option<usize> {
    let as_read: usize = (0..=last).step_by(2).map(weight).sum();
    // without the first delimiter: every other pair
    let mut cost: usize = (1..last).step_by(2).map(weight).sum();
    let (mut best, mut place, mut run) = (cost, 0, true);
    for k in (2..=last).step_by(2) {
        cost = cost + weight(k - 2) - weight(k - 1);
        if cost < best {
            (best, place, run) = (cost, k, true);
        } else if cost == best && run {
            // nothing tells them apart: the last one, where it shows
            place = k;
        } else {
            run = false;
        }
    }
    (as_read > best && weight(place) > 0).then_some(place)
}

/// With every delimiter paired: the start of a run of blocks that look wrong, two at least
/// ending with the attributes of another block, while what is between them looks like blocks.
fn shifted_run(
    weight: &dyn Fn(usize) -> usize,
    introduces: &dyn Fn(usize) -> bool,
    last: usize,
) -> Option<usize> {
    let (mut start, mut gain, mut wrong) = (0, 0_isize, 0);
    let mut best = (0, 0);
    for k in (0..last).step_by(2) {
        if gain <= 0 {
            (start, gain, wrong) = (k, 0, 0);
        }
        gain += weight(k).cast_signed();
        wrong += usize::from(introduces(k));
        if gain > best.0 && wrong >= 2 {
            best = (gain, start);
        }
        gain -= weight(k + 1).cast_signed();
    }
    (best.0 >= SURE).then_some(best.1)
}

/// The evidence it takes to say that delimiters that all have their pair are out of step.
const SURE: isize = 5;

/// The 1-based line of an offset.
fn line_number(text: &str, offset: usize) -> usize {
    text[..offset].matches('\n').count() + 1
}

/// The line above the one at `offset`.
fn line_above(body: &str, offset: usize) -> &str {
    body[..offset].lines().next_back().unwrap_or("").trim_end()
}

/// Whether the delimiter at `offset` has the attributes or the title of a block above it.
fn introduced(body: &str, offset: usize) -> bool {
    let above = line_above(body, offset);
    is_attributes(above) || is_title(above)
}

/// A block attribute line with a style, a role, an id, an option or a list of them; not what
/// ends the code of many languages (`]`, `[1, 2]`).
fn is_attributes(line: &str) -> bool {
    line.strip_prefix('[')
        .and_then(|l| l.strip_suffix(']'))
        .is_some_and(|l| {
            l.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '.' | '#' | '%' | ','))
                && !l.contains(['[', ']'])
        })
}

fn is_title(line: &str) -> bool {
    line.strip_prefix('.')
        .is_some_and(|l| l.starts_with(char::is_uppercase))
}

fn is_section_title(line: &str) -> bool {
    let title = line.trim_start_matches('=');
    (2..=6).contains(&(line.len() - title.len()))
        && title.starts_with(' ')
        && title.trim_end() == title.trim_end().trim_end_matches('=')
}

/// How much what is between the delimiter `open` and `end` (a delimiter when `closed`) looks
/// like what goes between two blocks.
fn evidence(body: &str, open: Range<usize>, end: usize, closed: bool) -> Evidence {
    let mut found = Evidence {
        weight: 0,
        introduces: false,
        line: None,
    };
    let above = line_above(body, open.start);
    let own = &body[open.clone()];
    // a block that shows AsciiDoc holds all of it
    if own.contains("adoc")
        || own.contains("asciidoc")
        || (is_attributes(above) && (above.contains("adoc") || above.contains("asciidoc")))
    {
        return found;
    }
    let start = body[open.end..end]
        .find('\n')
        .map_or(end, |k| open.end + k + 1);
    let mut at = start;
    let mut content = Vec::new();
    for line in body[start..end].split_inclusive('\n') {
        content.push((at, line.trim_end()));
        at += line.len();
    }
    let blank = |k: usize| content.get(k).is_none_or(|(_, l)| l.is_empty());
    for (k, (at, line)) in content.iter().enumerate() {
        let before = k == 0 || blank(k - 1) || is_attributes(content[k - 1].1);
        let weight = if is_section_title(line) && before && blank(k + 1) {
            2
        } else if closed && k + 1 == content.len() && is_attributes(line) {
            3
        } else if closed && k + 1 == content.len() && is_title(line) && before {
            2
        } else if own.starts_with("```")
            && line.starts_with("```")
            && lines::delimiter(line).is_some()
        {
            3
        } else {
            0
        };
        if weight > 0 {
            found.weight = found.weight.max(weight);
            found.introduces |= weight == 3;
            found.line.get_or_insert((*at, (*line).to_owned()));
        }
    }
    if closed && content.len() > 1 && blank(0) && (found.weight > 0 || blank(content.len() - 1)) {
        found.weight += 1;
    }
    found
}
