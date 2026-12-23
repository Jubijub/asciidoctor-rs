//! Text layout: styled text broken into lines with parley, as glyph runs ready to draw.

use std::ops::Range;
use std::rc::Rc;

use parley::style::{FontFamily, FontFamilyName, FontStyle, FontWeight, LineHeight, StyleProperty};
use parley::{Alignment, AlignmentOptions, LayoutContext};

use crate::fonts::Fonts;

/// Where Prawn's line wrap breaks (`word_division_scan_pattern`): after a space, a tab, a
/// hyphen, a zero-width space or a soft hyphen; nowhere else (not after `/`, as Unicode's line
/// breaking would).
static PRAWN_LINE_BREAKS: &parley::LineBreakOverrideFn =
    &(prawn_line_breaks as fn(parley::LineBreakContext) -> Option<bool>);

fn prawn_line_breaks(cx: parley::LineBreakContext) -> Option<bool> {
    // Prawn's pieces of a word (`scan_pattern`): characters and the hyphens after them
    // (`foo-` `bar`), or hyphens and the characters after them, up to the next hyphen
    // (`--template` `-dir`); a line breaks only between pieces, so `--eruby` and `-e` stay
    // whole. Whether the current piece started with a hyphen is remembered, as parley asks
    // in order
    thread_local! {
        static HYPHEN_FIRST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    // not a no-break or thin space, which Prawn doesn't break at
    let space = |c: char| matches!(c, ' ' | '\t' | '\u{200b}' | '\u{ad}');
    if cx.before_before.is_none() {
        HYPHEN_FIRST.with(|h| h.set(cx.before == '-'));
    }
    let allowed = if space(cx.before) {
        true
    } else if HYPHEN_FIRST.with(|h| h.get()) {
        cx.before != '-' && cx.after == '-'
    } else {
        cx.before == '-' && cx.after != '-'
    };
    if allowed {
        HYPHEN_FIRST.with(|h| h.set(cx.after == '-'));
    }
    Some(allowed && cx.after != ' ')
}

/// The size of the zero-width spaces put where the formatting changes: so small they take no
/// room, whatever the font, and aren't drawn.
pub const BREAK_MARK_SIZE: f32 = 0.01;

const MARK: &str = "\u{200b}";

/// Where the formatting changes between two characters that aren't spaces (nor a break of
/// their own), the second not joined to the first (`wj`): where Prawn may break a line.
fn fragment_boundaries(rich: &Rich) -> Vec<usize> {
    if rich.spans.is_empty() {
        return Vec::new();
    }
    // the span whose style each byte has (the last one over it)
    let mut owner: Vec<Option<usize>> = vec![None; rich.text.len()];
    for (k, (range, _)) in rich.spans.iter().enumerate() {
        for o in owner
            .iter_mut()
            .take(range.end.min(rich.text.len()))
            .skip(range.start)
        {
            *o = Some(k);
        }
    }
    let default = Style::default();
    let style = |o: Option<usize>| o.map_or(&default, |k| &rich.spans[k].1);
    let breakable =
        |c: char| matches!(c, ' ' | '\t' | '-' | '\u{200b}' | '\u{ad}') || c.is_whitespace();
    let chars: Vec<(usize, char)> = rich.text.char_indices().collect();
    (1..chars.len())
        .filter(|&i| {
            let (a, b) = (style(owner[chars[i - 1].0]), style(owner[chars[i].0]));
            a != b && !breakable(chars[i - 1].1) && !breakable(chars[i].1) && !b.joined
        })
        .map(|i| chars[i].0)
        .collect()
}

/// The text with a zero-width space at each of `at` (byte offsets, sorted), where the line
/// breaking allows a break: at a size so small it takes no room, and isn't drawn.
fn with_marks(rich: &Rich, at: &[usize]) -> Rich {
    if at.is_empty() {
        return rich.clone();
    }
    let shift = |x: usize, end: bool| {
        let n = at
            .iter()
            .filter(|&&b| if end { b < x } else { b <= x })
            .count();
        x + n * MARK.len()
    };
    let mut text = String::with_capacity(rich.text.len() + at.len() * MARK.len());
    let mut last = 0;
    let mut marks = Vec::new();
    for &b in at {
        text.push_str(&rich.text[last..b]);
        marks.push(text.len()..text.len() + MARK.len());
        text.push_str(MARK);
        last = b;
    }
    text.push_str(&rich.text[last..]);
    let mut spans: Vec<(Range<usize>, Style)> = rich
        .spans
        .iter()
        .map(|(r, st)| (shift(r.start, false)..shift(r.end, true), st.clone()))
        .collect();
    for range in marks {
        spans.push((
            range,
            Style {
                size: Some(BREAK_MARK_SIZE),
                ..Default::default()
            },
        ));
    }
    Rich { text, spans }
}

/// An RGB colour.
pub type Rgb = [u8; 3];

/// What parley carries along a run: its colour, the link it is part of, and the box drawn
/// around it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Brush {
    pub color: Rgb,
    pub link: Option<Rc<str>>,
    pub script: Option<Script>,
    pub boxed: Option<Rc<TextBox>>,
    /// The inline image drawn in place of the text.
    pub image: Option<Rc<InlineImage>>,
}

/// An inline image (`InlineImageArranger`): drawn in place of a placeholder character as wide
/// as it; one more than 1.5 times as high as its line's font makes the line as high as itself,
/// its descender the font's, and sits on that descender, else it is centred in the line.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct InlineImage {
    pub data: Rc<Vec<u8>>,
    pub width: f32,
    pub height: f32,
    /// Whether it makes the line higher.
    pub tall: bool,
    /// The descender of the line's font (for a tall image).
    pub descender: f32,
}

/// A box drawn behind a fragment of text (`TextBackgroundAndBorderRenderer`: a key, a
/// highlight): `offset` around the text, which the text takes room for once laid out (Prawn's
/// `Fragment#width` with a `border_offset`, which the line breaking doesn't count).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextBox {
    pub offset: f32,
    pub fill: Option<Rgb>,
    pub border: Option<(Rgb, f32)>,
    pub radius: f32,
}

/// Superscript or subscript text: Prawn sets it at 0.583 of the size, raised by 0.85 of its
/// ascender or lowered by its descender (`Fragment#y_offset`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Script {
    Super,
    Sub,
}

/// The style of a range of text.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Style {
    pub family: Option<String>,
    pub size: Option<f32>,
    pub color: Option<Rgb>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: bool,
    pub strikethrough: bool,
    pub link: Option<Rc<str>>,
    pub script: Option<Script>,
    /// Kept on the line of the text before it (asciidoctor-pdf's `wj`: a footnote reference).
    pub joined: bool,
    /// The box drawn behind it (a key, a highlight).
    pub boxed: Option<Rc<TextBox>>,
    /// The image drawn in its place (an inline image's placeholder).
    pub image: Option<Rc<InlineImage>>,
    /// Room added after each of its characters (Prawn's character spacing).
    pub spacing: Option<f32>,
}

/// Text with styled ranges.
#[derive(Debug, Clone, Default)]
pub struct Rich {
    pub text: String,
    pub spans: Vec<(Range<usize>, Style)>,
}

impl Rich {
    pub fn plain(text: &str) -> Rich {
        Rich {
            text: text.to_owned(),
            spans: Vec::new(),
        }
    }

    /// Appends text with a style.
    pub fn push(&mut self, text: &str, style: Option<Style>) {
        let start = self.text.len();
        self.text.push_str(text);
        if let Some(style) = style
            && !text.is_empty()
        {
            self.spans.push((start..self.text.len(), style));
        }
    }

    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }
}

/// The base style of a text block.
#[derive(Debug, Clone)]
pub struct Base {
    pub family: String,
    pub size: f32,
    pub color: Rgb,
    pub bold: bool,
    pub italic: bool,
    /// The line height, relative to the font size.
    pub line_height: f32,
    pub align: Alignment,
    /// Lines at least as high as the base font's (`normalize_line_height`: a zero-width space
    /// in the base font starts each line), whatever fonts they hold.
    pub normalize: bool,
    /// Whether text with font styles of its own (bold, italic, another font) takes its font
    /// style from them alone, not over the base's (Prawn's `Arranger#font_style`: what
    /// asciidoctor-pdf typesets without passing the styles of its font down, such as the
    /// running content).
    pub own_styles: bool,
}

/// A glyph, positioned in its run.
#[derive(Debug, Clone)]
pub struct Glyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub advance: f32,
    pub range: Range<usize>,
}

/// A run of glyphs of one font, size and brush.
#[derive(Debug, Clone)]
pub struct GlyphRun {
    /// Where the run starts, from the start of the line.
    pub x: f32,
    pub font: parley::FontData,
    pub size: f32,
    pub brush: Brush,
    pub glyphs: Vec<Glyph>,
    pub width: f32,
    pub underline: bool,
    pub strikethrough: bool,
    /// How far the run is raised from the baseline (a superscript; lowered when negative).
    pub rise: f32,
    /// The ascender and descender of its font at its size (the height of its box).
    pub ascent: f32,
    pub descent: f32,
}

/// A line of text.
#[derive(Debug, Clone)]
pub struct Line {
    pub height: f32,
    /// How much of the line must fit on a page: down to its descender (Prawn's
    /// `enough_height_for_this_line?`), without the leading below it.
    pub fit: f32,
    /// The line gap of its highest font, which a Prawn text box doesn't put above its first
    /// line.
    pub gap: f32,
    /// Its width before justification, with the spaces at its end (parley's `advance`).
    pub natural: f32,
    /// The baseline, from the top of the line.
    pub baseline: f32,
    pub runs: Vec<GlyphRun>,
}

impl Line {
    /// The width of its runs.
    pub fn width(&self) -> f32 {
        self.runs.iter().map(|r| r.width).sum()
    }
}

/// Makes room for the boxes of a line (keys, highlights): Prawn breaks lines without it, then
/// draws each boxed fragment `offset` wider on each side (`Fragment#width`), the line as wide
/// as its fragments (`Arranger#line_width`): what follows a box moves right, a centred or
/// right-aligned line moves back left (a justified line's spaces give the room back when it
/// is justified).
fn pad_boxes(line: &mut Line, align: Alignment) {
    let same = |a: Option<&Rc<TextBox>>, b: Option<&Rc<TextBox>>| match (a, b) {
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        _ => false,
    };
    let mut shift = 0.0;
    let mut room = 0.0;
    for k in 0..line.runs.len() {
        let this = line.runs[k].brush.boxed.clone();
        let starts = this.is_some()
            && (k == 0 || !same(line.runs[k - 1].brush.boxed.as_ref(), this.as_ref()));
        if let Some(b) = &this
            && starts
        {
            shift += b.offset;
            room += 2.0 * b.offset;
        }
        line.runs[k].x += shift;
        let ends = this.is_some()
            && line
                .runs
                .get(k + 1)
                .is_none_or(|next| !same(next.brush.boxed.as_ref(), this.as_ref()));
        if let Some(b) = &this
            && ends
        {
            shift += b.offset;
        }
    }
    if room == 0.0 {
        return;
    }
    match align {
        Alignment::Center => line.runs.iter_mut().for_each(|r| r.x -= room / 2.0),
        Alignment::Right | Alignment::End => line.runs.iter_mut().for_each(|r| r.x -= room),
        _ => {}
    }
}

/// A hyphen at the end of a line broken at a soft hyphen: a glyph run after its last run, in
/// its font, size and colour.
fn add_hyphen(line: &mut Line, text: &str, fonts: &Fonts) {
    let Some(end) = line
        .runs
        .iter()
        .filter(|r| r.size > BREAK_MARK_SIZE)
        .flat_map(|r| r.glyphs.iter())
        .map(|g| g.range.end)
        .max()
    else {
        return;
    };
    // the soft hyphen right after the line's last visible glyph, with text after it
    let after = text[end..].trim_start_matches(MARK);
    let Some(rest) = after.strip_prefix('\u{ad}') else {
        return;
    };
    if rest.trim_start_matches(MARK).is_empty() {
        return;
    }
    let Some(last) = line.runs.iter().rposition(|r| r.size > BREAK_MARK_SIZE) else {
        return;
    };
    let run = &line.runs[last];
    let Some(id) = fonts.glyph(&run.font, '-') else {
        return;
    };
    let advance = fonts.advance(&run.font, id).unwrap_or(0.0) * run.size;
    let shy = text.len() - after.len();
    let hyphen = GlyphRun {
        x: run.x + run.width,
        width: advance,
        glyphs: vec![Glyph {
            id,
            x: 0.0,
            y: 0.0,
            advance,
            range: shy..shy + '\u{ad}'.len_utf8(),
        }],
        underline: false,
        strikethrough: false,
        ..run.clone()
    };
    line.runs.insert(last + 1, hyphen);
}

/// Justifies a line as Prawn does (`word_spacing_for_this_line`): the room left between its
/// last visible character (by its own advance) and `width` shared by its spaces (not those
/// that end it), each glyph after them moved right.
fn justify_line(line: &mut Line, text: &str, width: f32, fonts: &Fonts) {
    // a space Prawn stretches (with the zero-width characters that may share its cluster),
    // and a glyph that isn't seen (spaces, zero-width characters)
    let invisible =
        |c: char| c.is_whitespace() || matches!(c, '\u{200b}' | '\u{2060}' | '\u{feff}');
    let is_space = |g: &Glyph| {
        text.get(g.range.clone())
            .is_some_and(|t| t.contains(' ') && t.chars().all(invisible))
    };
    let is_blank = |g: &Glyph| {
        text.get(g.range.clone())
            .is_none_or(|t| t.chars().all(invisible))
    };
    let mut last = None;
    let mut end = 0.0;
    for (r, run) in line.runs.iter().enumerate() {
        if run.size <= BREAK_MARK_SIZE {
            continue;
        }
        for (g, glyph) in run.glyphs.iter().enumerate() {
            if !is_blank(glyph) {
                last = Some((r, g));
                // its own advance: Prawn measures the line without the space after it, so
                // without kerning with it
                let advance = fonts
                    .advance(&run.font, glyph.id)
                    .map_or(glyph.advance, |a| a * run.size);
                end = run.x + glyph.x + advance;
            }
        }
    }
    let Some(last) = last else { return };
    let spaces = line
        .runs
        .iter()
        .enumerate()
        .flat_map(|(r, run)| {
            run.glyphs
                .iter()
                .enumerate()
                .map(move |(g, gl)| ((r, g), gl))
        })
        .filter(|&(at, gl)| at < last && is_space(gl))
        .count();
    // narrower when the line is too wide (boxes the line breaking didn't count)
    if spaces == 0 {
        return;
    }
    let more = (width - end) / spaces as f32;
    let mut taken = 0.0;
    for (r, run) in line.runs.iter_mut().enumerate() {
        run.x += taken;
        let mut within = 0.0;
        for (g, glyph) in run.glyphs.iter_mut().enumerate() {
            glyph.x += within;
            if (r, g) < last && is_space(glyph) {
                glyph.advance += more;
                within += more;
            }
        }
        run.width += within;
        taken += within;
    }
}

/// [`lay_out`] for text whose spaces aren't normalized (a table cell's): the space that follows
/// a hard line break stays in the text Prawn wraps (and is stripped from the line printed), so
/// when the first word after the break doesn't fit next to it, the space is a line of its own.
pub fn lay_out_unnormalized(
    fonts: &mut Fonts,
    lcx: &mut LayoutContext<Brush>,
    rich: &Rich,
    base: &Base,
    width: f32,
) -> Laid {
    let mut laid = lay_out(fonts, lcx, rich, base, width);
    if !laid.text.contains('\u{2028}') {
        return laid;
    }
    let space = lay_out(fonts, lcx, &Rich::plain(" "), base, f32::MAX);
    let Some(blank) = space.lines.first().cloned() else {
        return laid;
    };
    let space_width = blank.width();
    let mut k = 1;
    while k < laid.lines.len() {
        let Some(start) = laid.line_start(k) else {
            k += 1;
            continue;
        };
        if !laid.text[..start].ends_with('\u{2028}') {
            k += 1;
            continue;
        }
        // the first word after the break, over as many lines as it was cut into
        let end = laid.text[start..]
            .find([' ', '\u{2028}'])
            .map_or(laid.text.len(), |e| start + e);
        let word: f32 = laid.lines[k..]
            .iter()
            .flat_map(|l| l.runs.iter())
            .flat_map(|r| r.glyphs.iter())
            .filter(|g| g.range.start >= start && g.range.start < end)
            .map(|g| g.advance)
            .sum();
        if space_width + word > width + 0.001 {
            let mut line = blank.clone();
            line.runs.clear();
            laid.lines.insert(k, line);
            k += 1;
        }
        k += 1;
    }
    laid
}

/// Laid out text: its lines, and the text its glyphs point into.
#[derive(Debug, Clone)]
pub struct Laid {
    pub text: Rc<str>,
    pub lines: Vec<Line>,
    /// Where the zero-width spaces that mark breaks were put in `text` (offsets), to map its
    /// offsets back to the text laid out.
    pub marks: Vec<usize>,
}

impl Laid {
    /// How much lower the first line is than in a Prawn text box (a table cell's): its line
    /// gap.
    pub fn box_offset(&self) -> f32 {
        self.lines.first().map_or(0.0, |l| l.gap)
    }

    pub fn height(&self) -> f32 {
        self.lines.iter().map(|l| l.height).sum()
    }

    /// The first line alone, and where the second one starts in the text laid out; `None` for
    /// a single line.
    pub fn first_line(&self) -> Option<(Laid, usize)> {
        let rest = self.line_start(1)?;
        let first = Laid {
            text: self.text.clone(),
            lines: self.lines[..1].to_vec(),
            marks: self.marks.clone(),
        };
        Some((first, rest))
    }

    /// Where line `k` starts in the text laid out (not counting the marks).
    pub fn line_start(&self, k: usize) -> Option<usize> {
        let start = self
            .lines
            .get(k)?
            .runs
            .iter()
            .flat_map(|r| r.glyphs.iter())
            .map(|g| g.range.start)
            .min()?;
        Some(start - self.marks.iter().filter(|&&m| m < start).count() * MARK.len())
    }
}

/// Lays out `rich` text in `width`.
pub fn lay_out(
    fonts: &mut Fonts,
    lcx: &mut LayoutContext<Brush>,
    rich: &Rich,
    base: &Base,
    width: f32,
) -> Laid {
    if !rich.text.contains('\u{ad}') {
        return lay_out_fragments(fonts, lcx, rich, base, width);
    }
    // a line may end at a soft hyphen only if its hyphen fits too (Prawn's line wrap counts
    // the soft hyphen's width at the end of a line): one that doesn't is taken out, and the
    // text laid out again
    let mut rich = rich.clone();
    for _ in 0..16 {
        let laid = lay_out_fragments(fonts, lcx, &rich, base, width);
        let mut over = None;
        for line in &laid.lines {
            let Some(hyphen) = line.runs.iter().rposition(|r| {
                r.glyphs.len() == 1
                    && laid.text.get(r.glyphs[0].range.clone()) == Some("\u{ad}")
                    && r.size > BREAK_MARK_SIZE
            }) else {
                continue;
            };
            let run = &line.runs[hyphen];
            if run.x + run.width > width + 0.001 {
                // the soft hyphen in the text (the laid out text may hold marks)
                let at = run.glyphs[0].range.start;
                let marks = laid.marks.iter().filter(|&&m| m < at).count() * MARK.len();
                over = Some(at - marks);
                break;
            }
        }
        let Some(at) = over else {
            return laid;
        };
        let shy = '\u{ad}'.len_utf8();
        let mut next = rich_without(&rich, at..at + shy);
        std::mem::swap(&mut rich, &mut next);
    }
    lay_out_fragments(fonts, lcx, &rich, base, width)
}

/// `rich` without the text in `range`, its styles kept on the rest.
pub fn rich_without(rich: &Rich, range: Range<usize>) -> Rich {
    let shift = |p: usize| {
        if p >= range.end {
            p - range.len()
        } else {
            p.min(range.start)
        }
    };
    let mut text = rich.text.clone();
    text.replace_range(range.clone(), "");
    Rich {
        text,
        spans: rich
            .spans
            .iter()
            .map(|(r, s)| (shift(r.start)..shift(r.end), s.clone()))
            .collect(),
    }
}

/// [`lay_out`] once the soft hyphens are settled.
fn lay_out_fragments(
    fonts: &mut Fonts,
    lcx: &mut LayoutContext<Brush>,
    rich: &Rich,
    base: &Base,
    width: f32,
) -> Laid {
    let candidates = fragment_boundaries(rich);
    if candidates.is_empty() {
        return lay_out_once(fonts, lcx, rich, base, width);
    }
    // Prawn may break a line where the formatting changes (between two fragments that touch):
    // when a fragment doesn't fit, it takes the last word of the fragment before it to the
    // next line too (`pull_preceding_fragment_to_join_this_one?`). Laid out with breaks at
    // spaces first, then with a break allowed where Prawn would put one, until none is added
    let mut chosen: Vec<usize> = Vec::new();
    // the breaks don't depend on the alignment: decided on lines that aren't justified
    let start_aligned = Base {
        align: Alignment::Start,
        ..base.clone()
    };
    for _ in 0..8 {
        let marked = with_marks(rich, &chosen);
        let laid = lay_out_once(fonts, lcx, &marked, &start_aligned, width);
        // the marks' offsets in the marked text, to map its offsets back
        let marks: Vec<usize> = chosen
            .iter()
            .enumerate()
            .map(|(i, c)| c + i * MARK.len())
            .collect();
        let to_original = |p: usize| p - marks.iter().filter(|&&m| m < p).count() * MARK.len();
        let mut added = Vec::new();
        for k in 0..laid.lines.len().saturating_sub(1) {
            let Some(start) = laid.lines[k + 1]
                .runs
                .iter()
                .flat_map(|r| r.glyphs.iter())
                .map(|g| g.range.start)
                .min()
            else {
                continue;
            };
            let start = to_original(start);
            // a line that ends between two of Prawn's pieces (at a space, after a hyphen, or
            // before one), not at a fragment boundary, before a word of touching fragments
            let between_pieces = rich.text[..start].ends_with(char::is_whitespace)
                || rich.text[..start].ends_with('-')
                || rich.text[start..].starts_with('-');
            if !between_pieces || chosen.contains(&start) {
                continue;
            }
            let end = rich.text[start..]
                .find(char::is_whitespace)
                .map_or(rich.text.len(), |e| start + e);
            let bounds: Vec<usize> = candidates
                .iter()
                .copied()
                .filter(|&c| c > start && c < end)
                .collect();
            if bounds.is_empty() {
                continue;
            }
            let room = width - laid.lines[k].natural;
            // the width of the word up to each boundary
            let glyphs: Vec<(usize, f32)> = laid.lines[k + 1]
                .runs
                .iter()
                .flat_map(|r| r.glyphs.iter())
                .map(|g| (to_original(g.range.start), g.advance))
                .collect();
            let upto = |p: usize| -> f32 {
                glyphs
                    .iter()
                    .filter(|(o, _)| *o >= start && *o < p)
                    .map(|(_, a)| a)
                    .sum()
            };
            let ends: Vec<usize> = bounds.iter().copied().chain([end]).collect();
            // the first fragment that doesn't fit: the one before it goes to the next line
            if let Some(j) = ends.iter().position(|&e| upto(e) > room + 0.001)
                && j >= 2
            {
                let at = bounds[j - 2];
                if !chosen.contains(&at) && !added.contains(&at) {
                    added.push(at);
                }
            }
        }
        if added.is_empty() {
            break;
        }
        chosen.extend(added);
        chosen.sort_unstable();
    }
    let marked = with_marks(rich, &chosen);
    let mut laid = lay_out_once(fonts, lcx, &marked, base, width);
    laid.marks = chosen
        .iter()
        .enumerate()
        .map(|(i, c)| c + i * MARK.len())
        .collect();
    laid
}

fn weight(bold: bool) -> FontWeight {
    FontWeight::new(if bold { 700.0 } else { 400.0 })
}

fn slant(italic: bool) -> FontStyle {
    if italic {
        FontStyle::Italic
    } else {
        FontStyle::Normal
    }
}

/// The glyph runs of a line parley laid out, each glyph with the range of the text it stands
/// for; their ascent, descent and rise are set by the caller.
fn glyph_runs(line: &parley::layout::Line<'_, Brush>) -> Vec<GlyphRun> {
    let mut runs: Vec<GlyphRun> = Vec::new();
    // the clusters of each parley run consumed by the glyph runs before, in visual order
    let mut consumed: std::collections::HashMap<usize, usize> = Default::default();
    for item in line.items() {
        let parley::PositionedLayoutItem::GlyphRun(glyph_run) = item else {
            continue;
        };
        let run = glyph_run.run();
        let style = glyph_run.style();
        let shaped: Vec<parley::Glyph> = glyph_run.glyphs().collect();
        // the text range of each glyph, from the clusters that hold them
        let cursor = consumed.entry(run.index()).or_insert(0);
        let mut ranges: Vec<Range<usize>> = Vec::with_capacity(shaped.len());
        for cluster in run.visual_clusters().skip(*cursor) {
            if ranges.len() >= shaped.len() && !cluster.is_ligature_continuation() {
                break;
            }
            *cursor += 1;
            if cluster.is_ligature_continuation() {
                if let Some(last) = ranges.last_mut() {
                    let end = cluster.text_range().end.max(last.end);
                    last.end = end;
                }
                continue;
            }
            for _ in cluster.glyphs() {
                ranges.push(cluster.text_range());
            }
        }
        let mut x = 0.0;
        let mut glyphs = Vec::with_capacity(shaped.len());
        for (k, glyph) in shaped.iter().enumerate() {
            glyphs.push(Glyph {
                id: glyph.id,
                x: x + glyph.x,
                y: glyph.y,
                advance: glyph.advance,
                range: ranges.get(k).cloned().unwrap_or(0..0),
            });
            x += glyph.advance;
        }
        runs.push(GlyphRun {
            x: glyph_run.offset(),
            font: run.font().clone(),
            size: run.font_size(),
            brush: style.brush.clone(),
            glyphs,
            width: glyph_run.advance(),
            underline: style.underline.is_some(),
            strikethrough: style.strikethrough.is_some(),
            rise: 0.0,
            ascent: 0.0,
            descent: 0.0,
        });
    }
    runs
}

/// [`lay_out`] with the breaks the text allows.
fn lay_out_once(
    fonts: &mut Fonts,
    lcx: &mut LayoutContext<Brush>,
    rich: &Rich,
    base: &Base,
    width: f32,
) -> Laid {
    let stack = fonts.stack(&base.family);
    // (the stacks of the spans: `fonts` is borrowed by the builder)
    let stacks: Vec<Vec<String>> = rich
        .spans
        .iter()
        .map(|(_, style)| {
            let family = style.family.as_deref();
            family.map_or_else(Vec::new, |family| fonts.stack(family))
        })
        .collect();
    let text = rich.text.as_str();
    let mut builder = lcx.ranged_builder(&mut fonts.cx, text, 1.0, false);
    builder.set_line_break_override(Some(PRAWN_LINE_BREAKS));
    // a word longer than the line breaks anywhere, as Prawn wraps by character
    builder.push_default(StyleProperty::OverflowWrap(
        parley::style::OverflowWrap::Anywhere,
    ));
    let names: Vec<FontFamilyName> = stack
        .iter()
        .map(|f| FontFamilyName::Named(f.clone().into()))
        .collect();
    builder.push_default(StyleProperty::FontFamily(FontFamily::List(names.into())));
    builder.push_default(StyleProperty::FontSize(base.size));
    // the font's own line height; the leading is added below, as Prawn does
    builder.push_default(StyleProperty::LineHeight(LineHeight::MetricsRelative(1.0)));
    builder.push_default(StyleProperty::Brush(Brush {
        color: base.color,
        link: None,
        script: None,
        boxed: None,
        image: None,
    }));
    builder.push_default(StyleProperty::FontWeight(weight(base.bold)));
    builder.push_default(StyleProperty::FontStyle(slant(base.italic)));
    for ((range, style), span_stack) in rich.spans.iter().zip(&stacks) {
        let range = range.clone();
        if style.family.is_some() {
            let names: Vec<FontFamilyName> = span_stack
                .iter()
                .chain(&stack)
                .map(|f| FontFamilyName::Named(f.clone().into()))
                .collect();
            builder.push(
                StyleProperty::FontFamily(FontFamily::List(names.into())),
                range.clone(),
            );
        }
        let size = match style.script {
            Some(_) => Some(style.size.unwrap_or(base.size) * 0.583),
            None => style.size,
        };
        if let Some(size) = size {
            builder.push(StyleProperty::FontSize(size), range.clone());
        }
        if style.color.is_some()
            || style.link.is_some()
            || style.script.is_some()
            || style.boxed.is_some()
            || style.image.is_some()
        {
            builder.push(
                StyleProperty::Brush(Brush {
                    color: style.color.unwrap_or(base.color),
                    link: style.link.clone(),
                    script: style.script,
                    boxed: style.boxed.clone(),
                    image: style.image.clone(),
                }),
                range.clone(),
            );
        }
        if let Some(bold) = style.bold {
            builder.push(StyleProperty::FontWeight(weight(bold)), range.clone());
        }
        if let Some(italic) = style.italic {
            builder.push(StyleProperty::FontStyle(slant(italic)), range.clone());
        }
        if let Some(spacing) = style.spacing {
            builder.push(StyleProperty::LetterSpacing(spacing), range.clone());
        }
        if style.underline {
            builder.push(StyleProperty::Underline(true), range.clone());
        }
        if style.strikethrough {
            builder.push(StyleProperty::Strikethrough(true), range.clone());
        }
    }
    // Prawn kerns within a fragment (`Fragment#process_text`), not across: the text is shaped
    // apart where the formatting changes
    for (range, _) in &rich.spans {
        for at in [range.start, range.end] {
            if at > 0 && at < text.len() && text.is_char_boundary(at) {
                builder.push_shaping_split(at);
            }
        }
    }
    if base.own_styles {
        // over each stretch of text with a style of its own, the weight and style of its
        // spans alone
        let mut cuts: Vec<usize> = rich
            .spans
            .iter()
            .flat_map(|(r, _)| [r.start, r.end])
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        for pair in cuts.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            let (mut bold, mut italic, mut family) = (None, None, false);
            for (range, style) in &rich.spans {
                if range.start <= start && end <= range.end {
                    bold = style.bold.or(bold);
                    italic = style.italic.or(italic);
                    family |= style.family.is_some();
                }
            }
            if bold == Some(true) || italic == Some(true) || family {
                let (bold, italic) = (bold == Some(true), italic == Some(true));
                builder.push(StyleProperty::FontWeight(weight(bold)), start..end);
                builder.push(StyleProperty::FontStyle(slant(italic)), start..end);
            }
        }
    }
    let mut layout = builder.build(text);
    // the base font's metrics (ascent, height, line gap), those of a line of it: for
    // normalized lines and empty ones
    let mut base_metrics = None;
    let mut base_metrics = |fonts: &mut Fonts, lcx: &mut LayoutContext<Brush>| {
        *base_metrics.get_or_insert_with(|| {
            let mut plain = base.clone();
            plain.normalize = false;
            let line = lay_out(fonts, lcx, &Rich::plain("x"), &plain, f32::MAX);
            line.lines.first().and_then(|l| l.runs.first()).map_or(
                (0.9 * base.size, base.size * 1.2, 0.0),
                |run| {
                    let m = fonts.metrics(&run.font);
                    (
                        m.ascender * run.size,
                        m.height() * run.size,
                        m.line_gap * run.size,
                    )
                },
            )
        })
    };
    let normalized = (base.normalize && !text.is_empty()).then(|| base_metrics(fonts, lcx));
    // justified text is laid out to the left, then justified as Prawn does (below)
    let parley_align = match base.align {
        Alignment::Justify => Alignment::Left,
        align => align,
    };
    layout.set_alignment(parley_align, AlignmentOptions::default());
    layout.break_all_lines(Some(width));
    let mut lines = Vec::new();
    // whether each line ends its paragraph (Prawn's `paragraph_finished?`: a hard break)
    let mut finished = Vec::new();
    for line in layout.lines() {
        let metrics = line.metrics();
        let mut runs = glyph_runs(&line);
        // Prawn's line: the height of its tallest font (`Font#height`, from the fonts'
        // typographic metrics, with their line gap), then the leading
        // `(line_height - 1) * size`; above the ascender, half the leading and the line gap
        // (`calc_line_metrics`'s `padding_top`, the first line's `initial_gap`)
        // the leading is the block's (`calc_line_metrics` at its font size), whatever the
        // sizes of the text on the line
        let leading = (base.line_height - 1.0) * base.size;
        // a line that ends with a hard break also has the base font's metrics: Prawn's break
        // (`\n`) is a fragment of its own, in the base font; so does the line after it, which
        // starts with what is left of the newline that followed it (a space, stripped)
        let hard_break = text[line.text_range()].ends_with('\u{2028}')
            || text[..line.text_range().start].ends_with('\u{2028}');
        finished.push(text[line.text_range()].ends_with(['\u{2028}', '\n']));
        let (mut ascent, mut height, mut gap) = match normalized {
            Some(m) => m,
            None if hard_break => base_metrics(fonts, lcx),
            None => Default::default(),
        };
        // spaces at the end of a line that don't fit in it aren't printed, nor is their
        // fragment (`add_fragment_to_line`): a run of only them doesn't count then
        let blank = |run: &GlyphRun| {
            run.glyphs
                .iter()
                .all(|g| text[g.range.clone()].chars().all(|c| c == ' ' || c == '\t'))
        };
        let counted = if metrics.advance > width + 0.001 {
            runs.iter()
                .rposition(|r| !blank(r))
                .map_or(runs.len(), |k| k + 1)
        } else {
            runs.len()
        };
        for (k, run) in runs.iter_mut().enumerate() {
            let m = fonts.metrics(&run.font);
            run.ascent = m.ascender * run.size;
            run.descent = -m.descender * run.size;
            run.rise = match run.brush.script {
                Some(Script::Super) => 0.85 * m.ascender * run.size,
                Some(Script::Sub) => m.descender * run.size,
                None => 0.0,
            };
            if k >= counted {
                continue;
            }
            // a tall image: as high as itself, its descender the font's
            if let Some(image) = run.brush.image.as_ref().filter(|i| i.tall) {
                ascent = ascent.max(image.height - image.descender);
                if image.height > height {
                    height = image.height;
                    gap = 0.0;
                }
                continue;
            }
            ascent = ascent.max(m.ascender * run.size);
            if m.height() * run.size > height {
                height = m.height() * run.size;
                gap = m.line_gap * run.size;
            }
        }
        if runs.is_empty() {
            // an empty line: the base font's metrics
            (ascent, height, gap) = base_metrics(fonts, lcx);
        }
        // above the first line, Prawn has the line gap of the text's own font
        // (`calc_line_metrics`), whatever the font that makes the line's height (an icon's)
        if lines.is_empty() && gap > 0.0 && !rich.spans.is_empty() {
            let (_, _, own) = base_metrics(fonts, lcx);
            if own != gap {
                let descent = runs.iter().map(|r| r.descent).fold(0.0, f32::max);
                gap = own;
                height = ascent + descent + gap;
            }
        }
        lines.push(Line {
            height: height + leading,
            fit: ascent + leading / 2.0 + gap + (height - ascent - gap),
            gap,
            natural: metrics.advance,
            baseline: ascent + leading / 2.0 + gap,
            runs,
        });
    }
    // a hard break that ends the text ends its last line, without an empty line after it
    // (Prawn prints a line after a newline only when text follows)
    if text.ends_with('\u{2028}')
        && lines.len() > 1
        && lines
            .last()
            .is_some_and(|l| l.runs.iter().all(|r| r.glyphs.is_empty() || r.width == 0.0))
    {
        lines.pop();
        finished.pop();
    }
    // a line broken at a soft hyphen ends with a hyphen (Prawn prints the soft hyphen there)
    for line in &mut lines {
        add_hyphen(line, text, fonts);
    }
    let count = lines.len();
    for (k, line) in lines.iter_mut().enumerate() {
        let justify = base.align == Alignment::Justify && k + 1 < count && !finished[k];
        pad_boxes(line, base.align);
        if justify && width < f32::MAX / 2.0 {
            justify_line(line, text, width, fonts);
        }
    }
    // Prawn puts each baseline below the one before by the height of its own line and the
    // leading (`move_baseline_down`): a line is as high as that puts the next line's baseline
    // (a line's `height` is its font's height and the leading, so the step to the next
    // baseline is the next line's `height`)
    for k in 1..lines.len() {
        let (next, this) = (&lines[k], &lines[k - 1]);
        lines[k - 1].height = next.height - next.baseline + this.baseline;
    }
    Laid {
        text: Rc::from(text),
        lines,
        marks: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line of asciidoctor-pdf's default theme that Prawn fills to 498.33 pt of its 498.8:
    /// it fits only with Prawn's truncated advances and its kerning.
    #[test]
    fn lines_break_where_prawn_breaks_them() {
        let theme = crate::theme::Theme::load(None, None).unwrap();
        let mut fonts = Fonts::new(&theme, None);
        let mut lcx = LayoutContext::new();
        let rich = Rich {
            text: "Line comments can be used strategically to separate blocks that otherwise \
                   have affinity, such as two adjacent lists. It goes on at a/b/c/d/e."
                .into(),
            spans: vec![],
        };
        let base = Base {
            family: "Noto Serif".into(),
            size: 10.5,
            color: Rgb::default(),
            bold: false,
            italic: false,
            line_height: 1.15,
            align: Alignment::Justify,
            normalize: false,
            own_styles: false,
        };
        let laid = lay_out(&mut fonts, &mut lcx, &rich, &base, 498.8);
        let line = |k: usize| {
            let line: &Line = &laid.lines[k];
            let start = line.runs[0].glyphs[0].range.start;
            let last = line.runs.last().unwrap().glyphs.last().unwrap();
            laid.text[start..last.range.end].trim_end().to_owned()
        };
        assert!(line(0).ends_with("such as two"), "{}", line(0));
        // no break after a slash
        assert!(line(1).ends_with("a/b/c/d/e."), "{}", line(1));
        // a line breaks between Prawn's pieces of a word: given the room for `fits` but not
        // for `text`, the first line is `first`
        let mut first_line = |text: &str, fits: &str| {
            let wide = lay_out(&mut fonts, &mut lcx, &Rich::plain(fits), &base, f32::MAX);
            let width = wide.lines[0].natural + 0.01;
            let laid = lay_out(&mut fonts, &mut lcx, &Rich::plain(text), &base, width);
            let line = &laid.lines[0];
            let last = line.runs.last().unwrap().glyphs.last().unwrap();
            laid.text[..last.range.end].trim_end().to_owned()
        };
        assert_eq!(
            first_line("x --template-dir", "x --template-di"),
            "x --template"
        );
        assert_eq!(first_line("x foo-bar", "x foo-ba"), "x foo-");
        assert_eq!(first_line("x --eruby", "x --erub"), "x");
        assert_eq!(first_line("x a--b", "x a--"), "x a--");
    }
}
