//! The converter: the semantic model laid out on pages, block by block, with the keys of the
//! theme, following asciidoctor-pdf's `converter.rb`.
//!
//! The cursor moves down the page; a block that doesn't fit goes on to the next page (text by
//! line, tables by row). Boxed blocks (listings, sidebars, examples, admonitions, quotes) draw
//! their box once their content is laid out, on each page it spans.
//!
//! This module holds the conversion's state ([`Layout`]), the cursor and the pages, and the
//! dispatch of blocks; each kind of content is in a submodule.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use asciidocrs_parser::ast::SpanVariant;
use asciidocrs_parser::model::{self, Block, CellContent, Content, Inline, ListItem, RefVariant};
use parley::{Alignment, LayoutContext};

use crate::fonts::Fonts;
use crate::page::{Op, Pages};
use crate::text::{self, Base, Brush, Laid, Line, Rgb, Rich, Script, Style};
use crate::theme::{Color, Theme, Value};
use asciidocrs_html::html5::ruby_to_i;
use asciidocrs_html::html5::xrefstyle::Numbering;

mod admonitions;
mod blocks;
mod boxes;
mod captions;
mod covers;
mod images;
mod index;
mod inline;
mod lists;
mod output;
mod paragraphs;
mod running;
mod sections;
mod tables;
mod title_page;
mod toc;
mod verbatim;

/// How to convert a document to PDF.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The options of the parse (attributes, base directory, path).
    pub parse: asciidocrs_html::Options,
    /// The theme (`pdf-theme`): a name, or a file ending in `.yml`.
    pub theme: Option<String>,
    /// Where themes are (`pdf-themesdir`).
    pub themes_dir: Option<PathBuf>,
    /// Where fonts are (`pdf-fontsdir`).
    pub fonts_dir: Option<PathBuf>,
}

/// Converts a document to PDF.
pub fn convert(src: &str, options: &Options) -> Result<Vec<u8>, String> {
    let mut parse_options = options.parse.clone();
    // the traits of asciidoctor-pdf's backend (`init_backend_traits`)
    for (name, value) in [
        ("backend", Some("pdf")),
        ("backend-pdf", Some("")),
        ("backend-html5", None),
        ("basebackend", Some("html")),
        ("filetype", Some("pdf")),
        ("filetype-pdf", Some("")),
        ("filetype-html", None),
        ("outfilesuffix", Some(".pdf")),
    ] {
        parse_options
            .attributes
            .push((name.to_owned(), value.map(str::to_owned)));
    }
    parse_options.standalone = true;
    let parse = asciidocrs_html::parse(src, &parse_options);
    let end = parse.source.len() + 1;
    let attr = |name: &str| parse.attributes.get(name, end).map(str::to_owned);
    let theme_name = options.theme.clone().or_else(|| attr("pdf-theme"));
    let themes_dir = options
        .themes_dir
        .clone()
        .or_else(|| attr("pdf-themesdir").map(PathBuf::from));
    let theme = match Theme::load(theme_name.as_deref(), themes_dir.as_deref()) {
        Ok(theme) => theme,
        Err(e) => {
            // asciidoctor-pdf logs the error and reverts to the default theme
            eprintln!(
                "asciidocrs-pdf: ERROR: could not load PDF theme: {e}; reverting to default theme"
            );
            Theme::load(None, None)?
        }
    };
    let fonts_dir = options
        .fonts_dir
        .clone()
        .or_else(|| attr("pdf-fontsdir").map(PathBuf::from));
    let fonts = Fonts::new(&theme, fonts_dir.as_deref());
    // ids, numbers and captions, as the HTML converter's first pass gives them
    let doc = asciidocrs_html::html5::prepare(&parse);
    let (width, height) = page_size(&theme);
    let margin = expand_box(theme.get("page_margin"), [36.0, 48.24, 48.24, 48.24]);
    let mut layout = Layout {
        theme: &theme,
        parse: &parse,
        fonts,
        lcx: LayoutContext::new(),
        pages: Pages::new(width, height),
        margin,
        y: margin[0],
        x: margin[3],
        width: width - margin[1] - margin[3],
        footnotes: Vec::new(),
        title_page: false,
        list_depth: 0,
        keep_newlines: false,
        dests: Default::default(),
        sections: Vec::new(),
        body_start: 0,
        front: (0, 0),
        toc_pages: None,
        toc_at_top: false,
        no_running: Default::default(),
        titles: Default::default(),
        numberings: Default::default(),
        title_ids: Default::default(),
        highlighter: None,
        next_block: false,
        item_next: None,
        doc_blocks: &doc.blocks,
        toc_start: None,
        open_tags: Vec::new(),
        footnote_at: Default::default(),
        footnote_ids: Default::default(),
        gutter_for: None,
        inherited: None,
        first_line: None,
        next_name: None,
        float_box: None,
        unnormalized: false,
        measuring: false,
        hyphens: None,
        embeds: None,
        index: Vec::new(),
        has_front_cover: false,
        pdf_files: Default::default(),
        remote: Default::default(),
        following: None,
        prepress: false,
        margins: [margin, margin],
        block_pages: Default::default(),
        column_flow: None,
        at: 0,
        pinned: false,
        after_text: false,
        header_end: doc
            .header
            .as_ref()
            .and_then(|h| h.location)
            .map(|l| l.1)
            .or_else(|| doc.blocks.first().and_then(|b| b.location).map(|l| l.0))
            .unwrap_or(0),
    };
    layout.document(&doc);
    layout.shift_sides();
    layout.running_content(&doc);
    layout.page_backgrounds();
    layout.back_cover();
    let title = doc
        .header
        .as_ref()
        .map(|h| model::plain_text(&h.title))
        .filter(|t| !t.is_empty());
    let outline = layout.outline();
    let output = layout.output(title)?;
    layout
        .pages
        .render(output, &layout.dests, outline, &layout.fonts.data)
}

struct Layout<'a> {
    /// The resolver of embeds (`embed::url[]`), made with the first one.
    embeds: Option<asciidocrs_html::embed::Resolver>,
    theme: &'a Theme,
    parse: &'a asciidocrs_parser::Parse,
    fonts: Fonts,
    lcx: LayoutContext<Brush>,
    pages: Pages,
    /// The page margins: top, right, bottom, left.
    margin: [f32; 4],
    /// The cursor, from the top of the page.
    y: f32,
    /// The left edge and the width of the current column.
    x: f32,
    width: f32,
    /// The footnotes, in order: their text.
    footnotes: Vec<Rich>,
    /// Whether the first page is a title page (no running content on it).
    title_page: bool,
    list_depth: usize,
    /// The page and position of each id (sections, blocks, anchors), for internal links.
    dests: HashMap<String, (usize, f32)>,
    /// The sections, in order: their level, title, id, page and position (the outline, the
    /// table of contents).
    sections: Vec<SectionEntry>,
    /// The title (or reference text) of each id, for cross references without text.
    titles: HashMap<String, Vec<Inline>>,
    /// The numbers of the targets in `titles` that have one, for `xrefstyle`.
    numberings: HashMap<String, Numbering>,
    /// The id of each section by its title, for references by title (`<<Section Title>>`).
    title_ids: HashMap<String, String>,
    /// The highlighter, loaded with the first source block that needs it (`None` inside: it
    /// couldn't load).
    highlighter: Option<
        Option<(
            asciidocrs_html::highlight::Highlighter,
            asciidocrs_html::highlight::Themes,
        )>,
    >,
    /// The index of the first page of the body (after the title page and the table of
    /// contents of a book), where page numbers start.
    body_start: usize,
    /// How many pages come before the running content, and before the page numbers
    /// (`num_front_matter_pages`).
    front: (usize, usize),
    /// The first and last pages of the table of contents (`toc_extent.page_range`), and
    /// whether it is at the top of the document.
    toc_pages: Option<(usize, usize)>,
    toc_at_top: bool,
    /// The pages without a header, and without a footer (a `toc::[]` with `noheader`,
    /// `nofooter`).
    no_running: [HashSet<usize>; 2],
    /// Whether the newlines of the text are line breaks (verbatim text, verses, hard line
    /// breaks); elsewhere a newline is a space.
    keep_newlines: bool,
    /// Whether a block follows the one being laid out in its enclosure, which gives it its
    /// bottom margin (`next_enclosed_block`).
    next_block: bool,
    /// For the blocks of a list item: whether something follows the item.
    item_next: Option<bool>,
    /// The blocks of the document, for the table of contents.
    doc_blocks: &'a [Block],
    /// Where the table of contents goes, once its room is reserved.
    toc_start: Option<(usize, f32)>,
    /// Where the header ends: the attributes there are those the conversion starts with.
    header_end: usize,
    /// The HTML elements of passthroughs open where the text is (`<del>` in one passthrough,
    /// `</del>` in a later one), which style the text in between.
    open_tags: Vec<Tag>,
    /// The number of each footnote, by its source location and by its id.
    footnote_at: HashMap<(usize, usize), usize>,
    footnote_ids: HashMap<String, usize>,
    /// The paragraph that ends a box (by its address), and the box's bottom padding.
    gutter_for: Option<(usize, f32)>,
    /// The font the content of a block inherits (a quote's), in place of the base font.
    inherited: Option<Base>,
    /// The font of the first line of the next paragraph (an abstract's first line:
    /// `first_line_options`).
    first_line: Option<Base>,
    /// The name of the block after the one being laid out, in its enclosure.
    next_name: Option<String>,
    /// Whether the text keeps its runs of spaces (a table cell's), where prose has one.
    unnormalized: bool,
    /// Whether a block is being laid out only to measure it (`dry_run`).
    measuring: bool,
    /// The language prose is hyphenated in (`hyphens`), if it is.
    hyphens: Option<hypher::Lang>,
    /// The index terms of the document, in order (`IndexCatalog`).
    index: Vec<index::Occurrence>,
    /// Whether the document starts with a front cover.
    has_front_cover: bool,
    /// The PDF files pages are imported from, by the address of their data.
    pdf_files: HashMap<usize, OpenedPdf>,
    /// The remote images read (`allow-uri-read`), by URL; `None` for one that can't be.
    remote: std::cell::RefCell<HashMap<String, Option<Rc<Vec<u8>>>>>,
    /// The block after a discrete heading, to keep them together.
    following: Option<Box<Block>>,
    /// `media=prepress`: recto and verso pages have their own margins (`page_margin_inner`,
    /// `page_margin_outer`), and a book's chapters start on a recto page.
    prepress: bool,
    /// The margins of recto and verso pages.
    margins: [[f32; 4]; 2],
    /// The page each block starts on, by where it starts in the source.
    block_pages: HashMap<usize, usize>,
    /// The columns the content flows into (the index's).
    column_flow: Option<index::ColumnFlow>,
    /// Where the block being converted starts: the document attributes there are those the
    /// conversion has played back (`icons` set in the body).
    at: usize,
    /// Whether the image being converted stays on the page (the title page's logo: `pinned`).
    pinned: bool,
    /// Whether the inline being converted follows a text among its siblings.
    after_text: bool,
    /// The room beside a floated image, for the paragraphs after it (`init_float_box`).
    float_box: Option<FloatBox>,
}

/// A section, for the outline and the table of contents.
struct SectionEntry {
    level: usize,
    /// Its title with its number (`numbered_title`).
    title: Rich,
    /// Its title with its signifier (`numbered_title formal: true`), and the title alone, for
    /// the running content.
    formal: Rich,
    basic: Rich,
    /// `sectname` (`part`, `chapter`, `appendix`, `section`...) and its own number
    /// (`numeral`), if numbered.
    sectname: Option<String>,
    numeral: Option<String>,
    page: usize,
    y: f32,
}

/// How a box is painted behind its content.
#[derive(Default)]
struct BoxPaint {
    fill: Option<Rgb>,
    stroke: Option<(Rgb, f32)>,
    /// A rule down the box's left side (a quote's), its colour and width.
    left_rule: Option<(Rgb, f32)>,
    radius: f32,
    /// The widths of the border's sides (top, right, bottom, left), when the theme gives them
    /// each (`<category>_border_width: [0, 0, 0, 5]`): rules, and square corners.
    sides: Option<[f32; 4]>,
    /// The style of the border (`<category>_border_style`).
    style: LineStyle,
    /// Where the box breaks across pages, the dashed line over its edge that marks the
    /// continuation (`theme_fill_and_stroke_block`): its colour, width, how far it is moved
    /// into the box and how far it is kept from the sides.
    gap: Option<(Rgb, f32, f32, f32)>,
}

/// The style of a border or a rule (`*_border_style`, `*_column_rule_style`, `table_*_style`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum LineStyle {
    #[default]
    Solid,
    Dashed,
    Dotted,
    Double,
}

impl LineStyle {
    pub(crate) fn from_name(name: Option<&str>) -> Self {
        match name {
            Some("dashed") => LineStyle::Dashed,
            Some("dotted") => LineStyle::Dotted,
            Some("double") => LineStyle::Double,
            _ => LineStyle::Solid,
        }
    }

    /// The dash and the gap of a line `width` wide in this style, as Prawn's `dash`: four
    /// times the width when dashed, the width when dotted.
    pub(crate) fn dash(self, width: f32) -> Option<(f32, f32)> {
        match self {
            LineStyle::Dashed => Some((width * 4.0, width * 4.0)),
            LineStyle::Dotted => Some((width, width)),
            _ => None,
        }
    }
}

/// A horizontal or vertical rule in a style (`stroke_horizontal_rule`, `stroke_vertical_rule`):
/// a double one is two lines, a third of the width each and as far apart for a horizontal
/// rule, the full width each and a width either side of the line for a vertical one.
pub(crate) fn rule(
    (x1, y1, x2, y2): (f32, f32, f32, f32),
    color: Rgb,
    width: f32,
    style: LineStyle,
) -> Vec<Op> {
    let line = |x1, y1, x2, y2, width| Op::Line {
        x1,
        y1,
        x2,
        y2,
        color,
        width,
        dash: style.dash(width),
    };
    if style != LineStyle::Double {
        return vec![line(x1, y1, x2, y2, width)];
    }
    if y1 == y2 {
        let single = width / 3.0;
        vec![
            line(x1, y1 - single, x2, y2 - single, single),
            line(x1, y1 + single, x2, y2 + single, single),
        ]
    } else {
        vec![
            line(x1 - width, y1, x2 - width, y2, width),
            line(x1 + width, y1, x2 + width, y2, width),
        ]
    }
}

/// The room beside a floated image: on its page, down to below it (less the gap below it),
/// left and wide as the column less the image and the gap.
#[derive(Clone, Copy)]
struct FloatBox {
    page: usize,
    bottom: f32,
    left: f32,
    width: f32,
    /// The gap below the image.
    gap: f32,
}

/// The bytes of a PDF file, and the file they are, if they can be read as one.
type OpenedPdf = (Rc<Vec<u8>>, Option<Rc<crate::page::PdfFile>>);

/// Where a box starts, to draw it once its content is laid out.
#[derive(Clone, Copy)]
struct BoxStart {
    page: usize,
    op: usize,
    y: f32,
}

impl Layout<'_> {
    // -------------------------------------------------------------------------------------
    // The theme
    // -------------------------------------------------------------------------------------

    fn num(&self, key: &str) -> Option<f32> {
        self.theme.f64(key).map(|v| v as f32)
    }

    fn color(&self, key: &str) -> Option<Rgb> {
        match self.theme.color(key) {
            Some(color) => to_rgb(color),
            // the base theme is read as it is: its colours are strings
            None => to_rgb(&Color::Hex(self.theme.str(key)?.to_owned())),
        }
    }

    fn str(&self, key: &str) -> Option<&str> {
        self.theme.str(key)
    }

    /// A document attribute as it is where the block being converted starts.
    fn attr_here(&self, name: &str) -> Option<&str> {
        self.parse.attributes.get(name, self.at)
    }

    fn doc_attr(&self, name: &str) -> Option<&str> {
        self.parse.attributes.get(name, self.parse.source.len() + 1)
    }

    /// The document attributes as they are at the end of the document.
    fn doc_attributes(&self) -> asciidocrs_parser::Attributes {
        self.parse.attributes.at(self.parse.source.len() + 1)
    }

    /// A document attribute that is a count (Ruby's `to_i`, and no less than 0).
    fn count_attr(&self, name: &str) -> Option<usize> {
        self.doc_attr(name).map(|n| ruby_to_i(n).max(0) as usize)
    }

    /// A document attribute as the header leaves it: what Ruby reads before the body's
    /// attribute entries are played back (the table of contents, for one).
    fn header_attr(&self, name: &str) -> Option<&str> {
        self.parse.attributes.get(name, self.header_end)
    }

    /// The base style of a category of the theme (`heading_h2`, `code`...), falling back to
    /// `fallback` (a category) and then to `base`.
    fn base(&self, category: &str, fallback: Option<&str>) -> Base {
        // in a block that sets the font for its content (`theme_font :quote` around
        // `traverse`), the base font is that one
        if category == "base"
            && fallback.is_none()
            && let Some(inherited) = &self.inherited
        {
            return inherited.clone();
        }
        let get_num = |k: &str| {
            self.num(&format!("{category}_{k}"))
                .or_else(|| fallback.and_then(|f| self.num(&format!("{f}_{k}"))))
                .or_else(|| self.num(&format!("base_{k}")))
        };
        let get_str = |k: &str| {
            self.str(&format!("{category}_{k}"))
                .or_else(|| fallback.and_then(|f| self.str(&format!("{f}_{k}"))))
                .or_else(|| self.str(&format!("base_{k}")))
                .map(str::to_owned)
        };
        let color = self
            .color(&format!("{category}_font_color"))
            .or_else(|| fallback.and_then(|f| self.color(&format!("{f}_font_color"))))
            .or_else(|| self.color("base_font_color"))
            .unwrap_or([0, 0, 0]);
        let style = get_str("font_style").unwrap_or_else(|| "normal".to_owned());
        Base {
            family: get_str("font_family").unwrap_or_else(|| "Helvetica".to_owned()),
            size: get_num("font_size").unwrap_or(12.0),
            color,
            bold: style.contains("bold"),
            italic: style.contains("italic"),
            line_height: get_num("line_height").unwrap_or(1.15),
            align: alignment(get_str("text_align").as_deref()),
            normalize: false,
            own_styles: false,
        }
    }

    // -------------------------------------------------------------------------------------
    // Pages and the cursor
    // -------------------------------------------------------------------------------------

    fn bottom(&self) -> f32 {
        self.pages.height - self.margin[2]
    }

    fn at_page_top(&self) -> bool {
        let top = self.column_flow.map_or(self.margin[0], |f| f.top);
        self.y <= top + 0.01
    }

    /// The margins of a page by its index (recto: odd physical numbers).
    fn side_margin(&self, page: usize) -> [f32; 4] {
        self.margins[usize::from(page % 2 == 1)]
    }

    /// Goes to a page.
    fn go_to(&mut self, page: usize) {
        self.pages.cursor = page;
    }

    /// For prepress, the content of the pages laid out with the recto margins moved to their
    /// own: verso pages by the difference of their left margins, a title page on the first page
    /// to the cover's (the page's own margins).
    fn shift_sides(&mut self) {
        if !self.prepress {
            return;
        }
        let recto = self.margins[0][3];
        let verso = self.margins[1][3] - recto;
        let cover =
            expand_box(self.theme.get("page_margin"), [36.0, 48.24, 48.24, 48.24])[3] - recto;
        let title = (self.title_page && !self.has_front_cover).then_some(0);
        for (k, page) in self.pages.pages.iter_mut().enumerate() {
            let dx = if title == Some(k) {
                cover
            } else if k % 2 == 1 {
                verso
            } else {
                continue;
            };
            for op in std::mem::take(&mut page.ops) {
                page.ops.push(op.translated(dx, 0.0));
            }
        }
    }

    /// Whether the current page is a verso page (even physical number).
    fn verso(&self) -> bool {
        self.pages.cursor % 2 == 1
    }

    /// The next page, or in a column flow the next column (`ColumnBox#move_past_bottom`).
    fn new_page(&mut self) {
        if let Some(flow) = &mut self.column_flow {
            flow.bottom = flow.bottom.max(self.y);
            // what is indented in a column is as indented in the next
            let offset = self.x - (flow.left + flow.index as f32 * (flow.width + flow.gap));
            if flow.index + 1 < flow.count {
                flow.index += 1;
                self.x = flow.left + flow.index as f32 * (flow.width + flow.gap) + offset;
                self.y = flow.top;
                return;
            }
            flow.index = 0;
            flow.top = self.margin[0];
            flow.bottom = self.margin[0];
            self.x = flow.left + offset;
        }
        self.pages.advance();
        self.y = self.margin[0];
    }

    /// Moves the cursor down (not at the top of a page, where a margin isn't kept).
    fn space(&mut self, h: f32) {
        if h > 0.0 && !self.at_page_top() {
            self.y = (self.y + h).min(self.bottom());
        }
    }

    /// Goes to the next page unless `h` fits on this one.
    fn ensure(&mut self, h: f32) {
        if self.y + h > self.bottom() && !self.at_page_top() {
            self.new_page();
        }
    }

    fn lay_out(&mut self, rich: &Rich, base: &Base, width: f32) -> Laid {
        text::lay_out(&mut self.fonts, &mut self.lcx, rich, base, width.max(1.0))
    }

    /// [`Self::lay_out`] for text drawn at the cursor. When its first line doesn't fit on this
    /// page, Prawn tries it there, then repacks what it took for that line from the fragments'
    /// processed text, without their zero-width spaces (`Fragment#process_text`,
    /// `Arranger#repack_unretrieved`): the text is laid out again for the next page without
    /// those of the fragments the first line reached (a URL no longer breaks there).
    fn lay_out_here(&mut self, rich: &Rich, base: &Base, width: f32) -> Laid {
        let laid = self.lay_out(rich, base, width);
        let Some(first) = laid.lines.first() else {
            return laid;
        };
        if self.at_page_top()
            || self.y + first.fit <= self.bottom()
            || !rich.text.contains('\u{200b}')
        {
            return laid;
        }
        // the end of the fragment the first line ends in
        let line_end = laid.line_start(1).unwrap_or(rich.text.len());
        let end = rich
            .spans
            .iter()
            .flat_map(|(r, _)| [r.start, r.end])
            .filter(|&b| b > line_end)
            .min()
            .unwrap_or(rich.text.len());
        let mut stripped = rich.clone();
        let mut at = end.min(stripped.text.len());
        while let Some(k) = stripped.text[..at].rfind('\u{200b}') {
            stripped = text::rich_without(&stripped, k..k + '\u{200b}'.len_utf8());
            at = k;
        }
        self.lay_out(&stripped, base, width)
    }

    /// Draws laid out text at the cursor, going to the next page between lines as needed.
    fn draw_text(&mut self, laid: &Laid, x: f32) {
        self.draw_text_above(laid, x, 0.0);
    }

    /// [`Self::draw_text`], keeping `gutter` free below the last line on its page (the bottom
    /// padding of the box it ends: `pad_box`'s `bottom_gutter`).
    fn draw_text_above(&mut self, laid: &Laid, x: f32, gutter: f32) {
        let last = laid.lines.len().saturating_sub(1);
        let mut x = x;
        // ours: `base_orphans` and `base_widows`, the least lines of a text at the bottom of a
        // page and at the top of the next one (asciidoctor-pdf has no such thing)
        let orphans = self.num("base_orphans").map_or(1, |n| n as usize);
        let widows = self.num("base_widows").map_or(1, |n| n as usize);
        let mut break_at = self.page_break(laid, 0, gutter, orphans, widows);
        for k in 0..laid.lines.len() {
            if break_at == Some(k) {
                let column = self.x;
                self.new_page();
                x += self.x - column;
                break_at = self.page_break(laid, k, gutter, orphans, widows);
            }
            let (h, fit) = (laid.lines[k].height, laid.lines[k].fit);
            // the next column of a column flow is further right
            let column = self.x;
            self.ensure(if k == last { fit + gutter } else { fit });
            x += self.x - column;
            self.pages.draw_line(laid, k, x, self.y);
            self.y += h;
        }
    }

    /// The line to start the next page with so that a text, from line `from` at the cursor, has
    /// at least `orphans` lines on this page and `widows` on the next, where it wouldn't
    /// otherwise.
    fn page_break(
        &self,
        laid: &Laid,
        from: usize,
        gutter: f32,
        orphans: usize,
        widows: usize,
    ) -> Option<usize> {
        let count = laid.lines.len();
        if (orphans <= 1 && widows <= 1) || count - from < 2 {
            return None;
        }
        let mut y = self.y;
        let next = (from..count).find(|&k| {
            let line = &laid.lines[k];
            let below = if k + 1 == count { gutter } else { 0.0 };
            let over = y + line.fit + below > self.bottom();
            y += line.height;
            over
        })?;
        let wanted = next.min(count.saturating_sub(widows)).max(from);
        let start = if wanted - from < orphans {
            from
        } else {
            wanted
        };
        // nothing to gain when the text is at the top of a page already
        if start == next || (start == from && self.at_page_top()) {
            return None;
        }
        Some(start)
    }

    /// Lays out and draws text in the current column, with an indent on the left.
    fn text(&mut self, rich: &Rich, base: &Base, indent: f32) {
        let laid = self.lay_out_here(rich, base, self.width - indent);
        let x = self.x + indent;
        self.draw_text(&laid, x);
    }

    // -------------------------------------------------------------------------------------
    // The document
    // -------------------------------------------------------------------------------------

    fn document(&mut self, doc: &model::Document) {
        let book = self.parse.doctype == "book";
        if self.doc_attr("media") == Some("prepress") {
            self.prepress_margins();
        }
        self.has_front_cover = self.front_cover();
        if self.has_front_cover {
            // the body starts after the cover (`body_start_page_number`)
            self.body_start = self.pages.cursor;
        }
        if let Some(header) = &doc.header
            && !header.title.is_empty()
            && self.doc_attr("notitle").is_none()
        {
            if book || self.doc_attr("title-page").is_some() {
                self.title_page(header);
            } else {
                let base = self.base("heading_h1", Some("heading"));
                let rich = self.rich(&header.title, &base);
                self.text(
                    &rich,
                    &Base {
                        // `heading_h1_text_align`, else centred (`ink_general_heading`)
                        align: alignment(Some(
                            self.str("heading_h1_text_align").unwrap_or("center"),
                        )),
                        ..base
                    },
                    0.0,
                );
                self.space(self.num("heading_margin_bottom").unwrap_or(10.8));
            }
        }
        self.hyphens = self.hyphen_language();
        collect_titles(&doc.blocks, &mut self.titles, &mut self.numberings);
        index::collect(&doc.blocks, &mut self.index);
        collect_title_ids(&doc.blocks, &mut self.title_ids);
        let has_sections = doc.blocks.iter().any(|b| b.name == "section");
        let placement = self.toc_placement();
        let ppbook = self.prepress && book;
        if placement == Some("auto") && has_sections {
            if ppbook && self.verso() {
                self.new_page();
            }
            self.toc_at_top = true;
            let break_after = self.title_as_page() && self.str("toc_break_after") != Some("auto");
            self.toc_start = Some(self.allocate_toc(&doc.blocks, break_after));
        }
        // a book's body starts on a recto page for prepress, unless its first block is
        // `nonfacing`
        if ppbook && self.verso() {
            let first = match doc.blocks.first() {
                Some(b) if b.name == "preamble" => match &b.content {
                    Content::Blocks(blocks) => blocks.first(),
                    _ => None,
                },
                first => first,
            };
            if !first.is_some_and(|b| b.metadata.has_option("nonfacing")) {
                self.new_page();
            }
        }
        if book || self.title_page {
            self.body_start = self.pages.cursor;
        }
        // the page numbers, for the index (again once the body is laid out, for a table of
        // contents further down)
        self.front = self.front_matter();
        // the first paragraph of the preamble is a lead (`convert_preamble`)
        let first_section = doc.blocks.iter().position(|b| b.name == "section");
        let has_title = doc.header.as_ref().is_some_and(|h| !h.title.is_empty());
        // a preamble: the blocks before the first section of a document with a title
        let preamble = first_section.filter(|&n| n > 0 && has_title);
        let lead = preamble.is_some()
            && doc
                .blocks
                .first()
                .is_some_and(|first| first.name == "paragraph" && first.metadata.roles.is_empty());
        // a man page starts with its Name section (`generate_manname_section`)
        if self.parse.doctype == "manpage"
            && let Some(name) = &doc.manpage_name
        {
            let section = self.manname_section(doc, name);
            // not among the document's blocks: nothing follows it for `next_enclosed_block`,
            // so its paragraph has no margin below it
            self.next_block = false;
            self.block(&section);
        }
        match preamble {
            Some(end) => {
                // `convert_preamble`: its last block has no margin of its own (the preamble
                // encloses it), the preamble has a block's, then the table of contents placed
                // after the preamble
                self.body(&doc.blocks[..end], lead);
                self.space(self.block_margin());
                if placement == Some("preamble") {
                    self.toc_start = Some(self.allocate_toc(&doc.blocks, self.title_as_page()));
                }
                self.blocks_in(&doc.blocks[end..], false, None);
            }
            _ => self.body(&doc.blocks, lead),
        }
        self.footnotes_section();
        self.drop_empty_last_page();
        self.front = self.front_matter();
        if let Some(start) = self.toc_start {
            let end = (self.pages.cursor, self.y);
            self.ink_toc(start, &doc.blocks);
            self.go_to(end.0);
            self.y = end.1;
        }
    }

    /// `media=prepress`: the inner and outer margins of recto and verso pages
    /// (`page_margin_inner`, `page_margin_outer`).
    fn prepress_margins(&mut self) {
        self.prepress = true;
        let mut recto = self.margin;
        let mut verso = self.margin;
        if let Some(outer) = self.num("page_margin_outer") {
            (recto[1], verso[3]) = (outer, outer);
        }
        if let Some(inner) = self.num("page_margin_inner") {
            (recto[3], verso[1]) = (inner, inner);
        }
        self.margins = [recto, verso];
        // laid out with the recto margins, verso pages moved after (`shift_sides`)
        self.margin = recto;
        self.x = recto[3];
        self.width = self.pages.width - recto[1] - recto[3];
    }

    /// Takes away a last page that was started and that nothing was written on.
    fn drop_empty_last_page(&mut self) {
        let last = self.pages.pages.len() - 1;
        if last > 0
            && self.pages.cursor == last
            && last > self.body_start
            && self.pages.pages[last].ops.is_empty()
            && self.pages.pages[last].import.is_none()
        {
            self.pages.pages.pop();
            self.pages.cursor = last - 1;
        }
    }

    /// The top blocks of the document, the first one made a lead paragraph.
    fn body(&mut self, blocks: &[Block], lead: bool) {
        match blocks.split_first() {
            Some((first, rest)) if lead => {
                let mut first = first.clone();
                first.metadata.roles.push("lead".to_owned());
                self.next_block = !rest.is_empty();
                self.block(&first);
                self.blocks_in(rest, false, None);
            }
            _ => self.blocks_in(blocks, false, None),
        }
    }

    // -------------------------------------------------------------------------------------
    // Blocks
    // -------------------------------------------------------------------------------------

    /// The blocks of an enclosure. The last of them has a block after it only if the enclosure
    /// passes on its own (`inherit`: a section, an open block, a list item); `item` is set for
    /// the blocks of a list item, with whether something follows the item.
    fn blocks_in(&mut self, blocks: &[Block], inherit: bool, item: Option<bool>) {
        let outer = (self.next_block, self.item_next);
        let outer_name = self.next_name.take();
        for (k, block) in blocks.iter().enumerate() {
            self.next_block = k + 1 < blocks.len() || inherit && outer.0;
            self.next_name = blocks.get(k + 1).map(|b| b.name.clone());
            self.item_next = item;
            self.following = blocks
                .get(k + 1)
                .filter(|_| block.name == "heading")
                .map(|b| Box::new(b.clone()));
            // a callout list pulls up under its code (`callout_list_margin_top_after_code`)
            if block.variant.as_deref() == Some("callout")
                && k > 0
                && matches!(blocks[k - 1].name.as_str(), "listing" | "literal")
                && !self.at_page_top()
            {
                let margin = self
                    .num("callout_list_margin_top_after_code")
                    .unwrap_or(0.0);
                // negative by default: up
                if margin < 0.0 {
                    self.y += margin;
                } else {
                    self.space(margin);
                }
            }
            self.block(block);
        }
        (self.next_block, self.item_next) = outer;
        self.next_name = outer_name;
        // a float box doesn't reach out of its enclosure
        self.float_box = None;
    }

    /// The blocks of a block that ends their enclosure (an example, a sidebar...).
    fn blocks(&mut self, blocks: &[Block]) {
        self.blocks_in(blocks, false, None);
    }

    /// A bottom margin, if a block follows (`theme_margin ... next_enclosed_block`).
    fn margin_bottom(&mut self, margin: f32) {
        if self.next_block {
            self.space(margin);
        }
    }

    fn prose_margin(&self) -> f32 {
        self.num("prose_margin_bottom").unwrap_or(12.0)
    }

    fn block_margin(&self) -> f32 {
        self.num("block_margin_bottom").unwrap_or(12.0)
    }

    fn block(&mut self, block: &Block) {
        if let Some(location) = block.location {
            self.at = location.0;
        }
        // `%unbreakable` (`arrange_block` with `keep_together`): a block that fits on a page
        // starts on the next one unless it fits on this one
        if !self.measuring
            && (block.metadata.has_option("unbreakable") || self.few_lines(block))
            && matches!(
                block.name.as_str(),
                "admonition"
                    | "listing"
                    | "literal"
                    | "example"
                    | "open"
                    | "quote"
                    | "verse"
                    | "sidebar"
                    | "stem"
                    | "table"
            )
            && !self.at_page_top()
            && let Some(height) = self.measure_block(block)
            && self.y + height > self.bottom()
        {
            self.new_page();
        }
        // `%breakable`: a table starts on the next page unless its caption and the beginning of
        // it fit on this one
        if block.name == "table"
            && block.metadata.has_option("breakable")
            && block.title.is_some()
            && !self.at_page_top()
        {
            let caption = self.caption_height(block);
            let bare = Block {
                title: None,
                ..block.clone()
            };
            if !self.starts_here(&bare, caption) {
                self.new_page();
            }
        }
        if !self.measuring
            && let Some(location) = block.location
        {
            self.block_pages
                .entry(location.0)
                .or_insert(self.pages.cursor);
        }
        self.record_dests(block);
        match block.name.as_str() {
            "section" if self.demoted_abstract(block) => self.abstract_block(block),
            "section" => self.section(block),
            "heading" => self.heading(block, block.level.unwrap_or(1)),
            "paragraph" => self.paragraph(block),
            "admonition" => self.admonition(block),
            "listing" | "literal" => self.listing(block),
            "example" if block.metadata.has_option("collapsible") => self.collapsible(block),
            "example" => self.boxed(block, "example"),
            "sidebar" => self.boxed(block, "sidebar"),
            "quote" | "verse" => self.quote(block),
            "open" if block.style.as_deref() == Some("abstract") => self.abstract_block(block),
            "open" => {
                if block.title.is_some() {
                    let line = self.base_line();
                    self.keep_caption(block, line);
                }
                self.block_title(block);
                match &block.content {
                    Content::Blocks(blocks) => self.blocks_in(blocks, true, None),
                    _ => self.content(block),
                }
            }
            "pass" => self.pass_block(block),
            "stem" => self.listing(block),
            "toc" => self.toc_macro(block),
            "list" => self.list(block),
            "dlist" => self.dlist(block),
            "table" => self.table(block),
            "image" => self.image(block),
            "audio" | "video" => self.media(block),
            "break" if block.variant.as_deref() == Some("page") => {
                if !self.at_page_top() {
                    self.new_page();
                }
            }
            "break" => self.thematic_break(),
            _ => {}
        }
    }

    /// The blocks of a block, or its text for simple content.
    fn content(&mut self, block: &Block) {
        self.padded_content(block, 0.0);
    }

    /// Whether a block's content is one line of text: its text, or a single paragraph, that
    /// fits on a line of `width`.
    fn one_line(&mut self, block: &Block, width: f32) -> bool {
        let inlines = match &block.content {
            Content::Inlines(inlines) => inlines,
            Content::Blocks(blocks) => match blocks.as_slice() {
                [only] if only.name == "paragraph" => match &only.content {
                    Content::Inlines(inlines) => inlines,
                    _ => return false,
                },
                _ => return false,
            },
            _ => return false,
        };
        let base = self.base("base", None);
        let rich = self.rich(inlines, &base);
        self.lay_out(&rich, &base, width).lines.len() <= 1
    }

    /// The fit of a line of the base font: the least a block's content takes.
    fn base_line(&mut self) -> f32 {
        let base = self.base("base", None);
        self.lay_out(&Rich::plain("A"), &base, f32::MAX)
            .lines
            .first()
            .map_or(base.size, |l| l.fit)
    }

    /// `calc_line_metrics line_height` in `font`: the height of a line, its leading and its
    /// top padding (half the leading and the line gap), as `allocate_space_for_list_item`
    /// adds them.
    fn line_room(&mut self, font: &Base, line_height: f32) -> f32 {
        let font = Base {
            line_height,
            align: Alignment::Start,
            ..font.clone()
        };
        let gap = self
            .lay_out(&Rich::plain("A"), &font, f32::MAX)
            .lines
            .first()
            .map_or(0.0, |l| l.gap);
        let leading = (line_height - 1.0) * font.size;
        line_height * font.size + leading + leading / 2.0 + gap
    }

    /// A length of a block attribute: `50%` (of the column), `3in`, `2cm`, `100` (points), or
    /// `200px` (at 96 dpi).
    fn measure(&self, value: Option<&str>) -> Option<f32> {
        let value = value?.trim();
        if let Some(pct) = value.strip_suffix('%') {
            return pct.parse::<f32>().ok().map(|p| self.width * p / 100.0);
        }
        if let Some(px) = value.strip_suffix("px") {
            return px.parse::<f32>().ok().map(|p| p * 0.75);
        }
        for unit in ["in", "mm", "cm", "pt", "pc"] {
            if let Some(n) = value.strip_suffix(unit) {
                return n
                    .parse::<f64>()
                    .ok()
                    .map(|n| crate::theme::to_pt(n, unit) as f32);
            }
        }
        value.parse::<f32>().ok()
    }

    /// The width of a single line of text.
    fn width_of(&mut self, text: &str, base: &Base) -> f32 {
        let mut base = base.clone();
        base.align = Alignment::Start;
        let laid = self.lay_out(&Rich::plain(text), &base, f32::MAX);
        laid.lines.first().map_or(0.0, Line::width)
    }
}

/// The tabs of verbatim text as spaces to the next multiple of 4 columns on their line
/// (`expand_tabs`, asciidoctor-pdf's when `tabsize` isn't set), the styles kept on the same
/// characters.
fn expand_tabs(rich: &Rich) -> Rich {
    if !rich.text.contains('\t') {
        return rich.clone();
    }
    let mut out = Rich::default();
    let mut map = vec![0; rich.text.len() + 1];
    let mut column = 0;
    for (k, c) in rich.text.char_indices() {
        for m in &mut map[k..k + c.len_utf8()] {
            *m = out.text.len();
        }
        match c {
            '\t' => {
                let spaces = 4 - column % 4;
                out.text.push_str(&" ".repeat(spaces));
                column += spaces;
            }
            '\n' => {
                out.text.push(c);
                column = 0;
            }
            _ => {
                out.text.push(c);
                column += 1;
            }
        }
    }
    map[rich.text.len()] = out.text.len();
    out.spans = rich
        .spans
        .iter()
        .map(|(r, st)| (map[r.start]..map[r.end], st.clone()))
        .collect();
    out
}

/// `ImageAttributeValueRx`: a theme or attribute value that is an image macro
/// (`image:path[attrs]`), its path and attribute list.
fn image_macro(value: &str) -> Option<(String, String)> {
    let rest = value.strip_prefix("image:")?;
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    let rest = rest.strip_suffix(']')?;
    let open = rest.find('[')?;
    Some((rest[..open].to_owned(), rest[open + 1..].to_owned()))
}

/// An attribute of an image macro in a theme or attribute value: a named one, or the
/// positional `alt` and `width`.
fn macro_attr<'a>(list: &'a asciidocrs_parser::attrlist::AttrList, name: &str) -> Option<&'a str> {
    list.get(name).or_else(|| {
        let k = ["alt", "width"].iter().position(|p| *p == name)?;
        list.positional.get(k)?.as_deref()
    })
}

/// A page number in lower case roman numerals (front matter).
fn to_roman(n: usize) -> String {
    list_number(n as i64, "lowerroman")
}

/// The id of each block, by its reference text or else its title as text (the first block
/// with that text), for natural cross references (`Document#resolve_id`).
fn collect_title_ids(blocks: &[Block], out: &mut HashMap<String, String>) {
    for block in blocks {
        if let Some(id) = &block.id {
            let text = match (&block.reftext, &block.title) {
                (Some(reftext), _) if !reftext.is_empty() => Some(reftext.clone()),
                (_, Some(title)) => Some(model::plain_text(title)),
                _ => None,
            };
            if let Some(text) = text {
                out.entry(text).or_insert_with(|| id.clone());
            }
        }
        if let Content::Blocks(children) = &block.content {
            collect_title_ids(children, out);
        }
    }
}

/// The titles (or reference texts) of the ids of blocks, for cross references, and the numbers
/// of those that have one.
fn collect_titles(
    blocks: &[Block],
    out: &mut HashMap<String, Vec<Inline>>,
    numberings: &mut HashMap<String, Numbering>,
) {
    for block in blocks {
        if let Some(id) = &block.id {
            let text = match (&block.reftext, &block.title) {
                (Some(r), _) if !r.is_empty() => Some(vec![Inline::Text {
                    value: r.clone(),
                    raw: false,
                    location: None,
                }]),
                (_, Some(title)) => Some(title.clone()),
                _ => None,
            };
            if let Some(text) = text
                && !out.contains_key(id)
            {
                out.insert(id.clone(), text);
                if block.reftext.as_ref().is_none_or(String::is_empty)
                    && let Some(numbering) = Numbering::of(block)
                {
                    numberings.insert(id.clone(), numbering);
                }
            }
        }
        match &block.content {
            Content::Blocks(children) => collect_titles(children, out, numberings),
            Content::Inlines(inlines) => collect_anchor_texts(inlines, out),
            Content::Items(items) => {
                for item in items {
                    for term in &item.terms {
                        // an anchor that starts a term without reference text of its own has
                        // the rest of the term (`LeadingInlineAnchorRx`)
                        if let Some((
                            Inline::Anchor {
                                id,
                                reftext: None,
                                bibliography: false,
                                ..
                            },
                            rest,
                        )) = term.split_first()
                        {
                            out.entry(id.clone()).or_insert_with(|| rest.to_vec());
                        }
                        collect_anchor_texts(term, out);
                    }
                    if let Some(principal) = &item.principal {
                        collect_anchor_texts(principal, out);
                    }
                    collect_titles(&item.blocks, out, numberings);
                }
            }
            _ => {}
        }
    }
}

/// The reference texts of inline anchors: a bibliography entry's `[reftext]` (or `[id]`),
/// another anchor's reftext (`xreftext`).
fn collect_anchor_texts(inlines: &[Inline], out: &mut HashMap<String, Vec<Inline>>) {
    for inline in inlines {
        match inline {
            Inline::Anchor {
                id,
                reftext,
                bibliography,
                ..
            } => {
                let text = match (reftext, bibliography) {
                    (r, true) => Some(format!("[{}]", r.as_deref().unwrap_or(id))),
                    (Some(r), false) => Some(r.clone()),
                    (None, false) => None,
                };
                if let Some(text) = text {
                    out.entry(id.clone()).or_insert(vec![Inline::Text {
                        value: text,
                        raw: false,
                        location: None,
                    }]);
                }
            }
            Inline::Span { inlines, .. } | Inline::Footnote { inlines, .. } => {
                collect_anchor_texts(inlines, out)
            }
            _ => {}
        }
    }
}

/// Appends rich text.
fn append(rich: &mut Rich, other: &Rich) {
    let shift = rich.text.len();
    rich.text.push_str(&other.text);
    rich.spans.extend(
        other
            .spans
            .iter()
            .map(|(r, s)| (r.start + shift..r.end + shift, s.clone())),
    );
}

/// The part of a rich text in `range` (on character boundaries), with its styles.
fn rich_slice(rich: &Rich, range: std::ops::Range<usize>) -> Rich {
    Rich {
        text: rich.text[range.clone()].to_owned(),
        spans: rich
            .spans
            .iter()
            .filter(|(r, _)| r.start < range.end && r.end > range.start)
            .map(|(r, s)| {
                (
                    r.start.max(range.start) - range.start..r.end.min(range.end) - range.start,
                    s.clone(),
                )
            })
            .collect(),
    }
}

/// An HTML element of a passthrough: its name and attributes.
type Tag = (String, Vec<(String, String)>);

/// A circled number (`conum_glyphs: circled`): ① to ⑳.
fn circled(n: usize) -> String {
    match n {
        1..=20 => char::from_u32(0x2460 + n as u32 - 1)
            .map(String::from)
            .unwrap_or_default(),
        _ => format!("({n})"),
    }
}

/// The number of an ordered list item in a style.
fn list_number(n: i64, style: &str) -> String {
    let alpha = |n: i64, upper: bool| {
        let mut n = n.max(1);
        let mut s = Vec::new();
        while n > 0 {
            n -= 1;
            s.push((b'a' + (n % 26) as u8) as char);
            n /= 26;
        }
        let s: String = s.into_iter().rev().collect();
        if upper { s.to_uppercase() } else { s }
    };
    let roman = |n: i64, upper: bool| {
        const NUMERALS: [(i64, &str); 13] = [
            (1000, "m"),
            (900, "cm"),
            (500, "d"),
            (400, "cd"),
            (100, "c"),
            (90, "xc"),
            (50, "l"),
            (40, "xl"),
            (10, "x"),
            (9, "ix"),
            (5, "v"),
            (4, "iv"),
            (1, "i"),
        ];
        let mut n = n.max(1);
        let mut s = String::new();
        for (value, numeral) in NUMERALS {
            while n >= value {
                s.push_str(numeral);
                n -= value;
            }
        }
        if upper { s.to_uppercase() } else { s }
    };
    match style {
        "loweralpha" => alpha(n, false),
        "upperalpha" => alpha(n, true),
        "lowerroman" => roman(n, false),
        "upperroman" => roman(n, true),
        // from α, the next code point each time (Ruby's `String#next`)
        "lowergreek" => char::from_u32(0x3b1 + (n.max(1) - 1) as u32)
            .map_or_else(|| n.to_string(), String::from),
        _ => n.to_string(),
    }
}

/// The alignment of a `text_align` value.
fn alignment(value: Option<&str>) -> Alignment {
    match value {
        Some("center") => Alignment::Center,
        Some("right") => Alignment::Right,
        Some("justify") => Alignment::Justify,
        _ => Alignment::Left,
    }
}

/// A hexadecimal colour (`RRGGBB` or `RGB`) as RGB.
fn hex_color(hex: &str) -> Option<Rgb> {
    let hex = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 => hex.to_owned(),
        _ => return None,
    };
    to_rgb(&Color::Hex(hex))
}

/// A colour of the theme as RGB.
fn to_rgb(color: &Color) -> Option<Rgb> {
    match color {
        Color::Hex(hex) => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
        }
        Color::Cmyk([c, m, y, k]) => {
            let f = |x: f64| (255.0 * (1.0 - x / 100.0) * (1.0 - k / 100.0)).round() as u8;
            Some([f(*c), f(*m), f(*y)])
        }
        Color::Transparent => None,
    }
}

/// A box value (`padding`, `margin`): one value for all sides, two (vertical, horizontal), three
/// (top, horizontal, bottom) or four (top, right, bottom, left).
fn expand_box(value: Option<&Value>, default: [f32; 4]) -> [f32; 4] {
    let num = |v: &Value| v.as_f64().map(|f| f as f32);
    match value {
        Some(Value::Array(items)) => {
            let n: Vec<f32> = items.iter().map(|v| num(v).unwrap_or(0.0)).collect();
            match n.as_slice() {
                [a] => [*a; 4],
                [v, h] => [*v, *h, *v, *h],
                [t, h, b] => [*t, *h, *b, *h],
                [t, r, b, l, ..] => [*t, *r, *b, *l],
                [] => default,
            }
        }
        Some(v) => num(v).map_or(default, |a| [a; 4]),
        None => default,
    }
}

/// The page size of the theme (`page_size`, `page_layout`), in points.
fn page_size(theme: &Theme) -> (f32, f32) {
    let (w, h) = match theme.get("page_size") {
        Some(Value::Array(items)) if items.len() == 2 => (
            items[0].as_f64().unwrap_or(595.28) as f32,
            items[1].as_f64().unwrap_or(841.89) as f32,
        ),
        Some(Value::Str(name)) => match name.to_uppercase().as_str() {
            "LETTER" => (612.0, 792.0),
            "LEGAL" => (612.0, 1008.0),
            "A3" => (841.89, 1190.55),
            "A5" => (419.53, 595.28),
            "A6" => (297.64, 419.53),
            "EXECUTIVE" => (521.86, 756.0),
            _ => (595.28, 841.89),
        },
        _ => (595.28, 841.89),
    };
    if theme.str("page_layout") == Some("landscape") {
        (h, w)
    } else {
        (w, h)
    }
}
