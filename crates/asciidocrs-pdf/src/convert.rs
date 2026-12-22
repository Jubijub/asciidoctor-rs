//! The converter: the semantic model laid out on pages, block by block, with the keys of the
//! theme, following asciidoctor-pdf's `converter.rb`.
//!
//! The cursor moves down the page; a block that doesn't fit goes on to the next page (text by
//! line, tables by row). Boxed blocks (listings, sidebars, examples, admonitions, quotes) draw
//! their box once their content is laid out, on each page it spans.

use std::path::PathBuf;
use std::rc::Rc;

use asciidocrs_parser::ast::SpanVariant;
use asciidocrs_parser::model::{self, Block, CellContent, Content, Inline, ListItem, RefVariant};
use parley::{Alignment, LayoutContext};

use crate::fonts::Fonts;
use crate::page::{Op, Pages};
use crate::text::{self, Base, Brush, Laid, Rgb, Rich, Script, Style};
use crate::theme::{Color, Theme, Value};
use asciidocrs_html::html5::ruby_to_i;
use asciidocrs_html::html5::xrefstyle::Numbering;

mod covers;
mod index;
mod output;
mod running;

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
    let front = layout.has_front_cover;
    layout.page_backgrounds((front, false));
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
    dests: std::collections::HashMap<String, (usize, f32)>,
    /// The sections, in order: their level, title, id, page and position (the outline, the
    /// table of contents).
    sections: Vec<SectionEntry>,
    /// The title (or reference text) of each id, for cross references without text.
    titles: std::collections::HashMap<String, Vec<Inline>>,
    /// The numbers of the targets in `titles` that have one, for `xrefstyle`.
    numberings: std::collections::HashMap<String, Numbering>,
    /// The id of each section by its title, for references by title (`<<Section Title>>`).
    title_ids: std::collections::HashMap<String, String>,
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
    no_running: [std::collections::HashSet<usize>; 2],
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
    footnote_at: std::collections::HashMap<(usize, usize), usize>,
    footnote_ids: std::collections::HashMap<String, usize>,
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
    pdf_files: std::collections::HashMap<usize, OpenedPdf>,
    /// The remote images read (`allow-uri-read`), by URL; `None` for one that can't be.
    remote: std::cell::RefCell<std::collections::HashMap<String, Option<Rc<Vec<u8>>>>>,
    /// The block after a discrete heading, to keep them together.
    following: Option<Box<Block>>,
    /// `media=prepress`: recto and verso pages have their own margins (`page_margin_inner`,
    /// `page_margin_outer`), and a book's chapters start on a recto page.
    prepress: bool,
    /// The margins of recto and verso pages.
    margins: [[f32; 4]; 2],
    /// The page each block starts on, by where it starts in the source.
    block_pages: std::collections::HashMap<usize, usize>,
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

/// The character an inline image takes the place of (Prawn's U+2063), spaced to the image's
/// width: a private use character, which the shaper doesn't drop as it drops U+2063.
const IMAGE_PLACEHOLDER: &str = "\u{F8FF}";

/// The borders of a table: its frame (top, right, bottom, left), its grid (rows, columns) and
/// the line under its header, each a colour (none when transparent) and a width.
struct TableBorders {
    frame: [(Option<Rgb>, f32, LineStyle); 4],
    grid: [(Option<Rgb>, f32, LineStyle); 2],
    head: Option<(Option<Rgb>, f32, LineStyle)>,
    /// Neither a grid nor a frame: only the line under the header.
    none: bool,
}

impl TableBorders {
    /// The borders of a cell starting at row `r` and column `col`, `span` columns wide (top,
    /// right, bottom, left), as prawn-table's settings leave them: the grid, the line under the
    /// header (below its last row and above the first after it), then the frame on the edges
    /// of the table. `None` where nothing is drawn.
    fn cell(
        &self,
        r: usize,
        col: usize,
        span: usize,
        rows: usize,
        cols: usize,
        head_rows: usize,
    ) -> [Option<(Rgb, f32, LineStyle)>; 4] {
        let none = (None, 0.0, LineStyle::Solid);
        let mut sides = if self.none {
            [none; 4]
        } else {
            [self.grid[0], self.grid[1], self.grid[0], self.grid[1]]
        };
        if let Some(head) = self.head
            && head_rows > 0
        {
            if r + 1 == head_rows {
                sides[2] = head;
            }
            if !self.none && r == head_rows && rows > head_rows {
                sides[0] = head;
            }
        }
        if !self.none {
            if r == 0 {
                sides[0] = self.frame[0];
            }
            if col + span >= cols {
                sides[1] = self.frame[1];
            }
            if r + 1 == rows {
                sides[2] = self.frame[2];
            }
            if col == 0 {
                sides[3] = self.frame[3];
            }
        }
        sides.map(|(c, w, style)| c.filter(|_| w > 0.0).map(|c| (c, w, style)))
    }
}

/// The width an image is given explicitly (`resolve_explicit_width`).
#[derive(Clone, Copy)]
enum ExplicitWidth {
    /// In points.
    Pt(f32),
    /// A scale of the image's own width (`iw`, `scale`).
    Scale(f32),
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

/// A block, or a section with its first block only: what comes first, to lay out.
fn first_of(block: &Block) -> Block {
    match &block.content {
        Content::Blocks(blocks) if block.name == "section" => Block {
            name: block.name.clone(),
            level: block.level,
            title: block.title.clone(),
            metadata: block.metadata.clone(),
            location: block.location,
            content: Content::Blocks(blocks.first().map(first_of).into_iter().collect()),
            ..Default::default()
        },
        _ => block.clone(),
    }
}

/// Whether an item is compound (`ListItem#compound?`): it has blocks other than one nested
/// ordered or unordered list.
fn compound(item: &ListItem) -> bool {
    match item.blocks.as_slice() {
        [] => false,
        [list] => {
            !(list.name == "list"
                && matches!(list.variant.as_deref(), Some("ordered" | "unordered")))
        }
        _ => true,
    }
}

/// The icon of an admonition: its set and character, colour, the width of its column and its
/// size.
struct AdmonitionIcon {
    set: &'static str,
    glyph: char,
    color: Rgb,
    /// An image icon (`:icons:` other than `font`, or an `icon` of the block's own) in place of
    /// the character: its data, and its height for a width of 1.
    image: Option<(Rc<Vec<u8>>, f32)>,
    width: f32,
    size: f32,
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

/// What a table cell holds, laid out.
enum CellBody {
    /// Its text, the line gap of its font, and how much lower than its content's bottom
    /// it may go when aligned to the middle or bottom.
    Text {
        laid: Laid,
        base_gap: f32,
        slack: f32,
    },
    /// The blocks of an AsciiDoc cell: what they draw from (0, 0), and their height.
    Blocks { ops: Vec<Op>, height: f32 },
}

impl CellBody {
    /// The height the cell's content takes in its row.
    fn height(&self) -> f32 {
        match self {
            // the line gap of the cell's font is in its top padding (`calc_line_metrics`),
            // as well as in Prawn's height of its text (`height + line_gap`)
            CellBody::Text { laid, base_gap, .. } => laid.height() + base_gap,
            CellBody::Blocks { height, .. } => *height,
        }
    }

    /// The height of the content for its vertical alignment: text down to its last
    /// descender.
    fn extent(&self) -> f32 {
        match self {
            CellBody::Text { laid, .. } => laid.lines.split_last().map_or(0.0, |(last, others)| {
                others.iter().map(|l| l.height).sum::<f32>() + last.fit
            }),
            CellBody::Blocks { height, .. } => *height,
        }
    }
}

/// The bytes of a PDF file, and the file they are, if they can be read as one.
type OpenedPdf = (Rc<Vec<u8>>, Option<Rc<crate::page::PdfFile>>);

/// Where the marker of a list item goes.
#[derive(Clone, Copy)]
enum Marker {
    /// Centred in the indent of the given width (a callout list).
    Centered(f32),
    /// An indent, and how far before its end the marker starts.
    Before(f32, f32),
}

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

    /// The width of a category's border (`<category>_border_width`); of its widest side when
    /// each has its own.
    fn border_width(&self, category: &str) -> Option<f32> {
        match self.theme.get(&format!("{category}_border_width"))? {
            sides @ Value::Array(_) => Some(
                expand_box(Some(sides), [0.0; 4])
                    .into_iter()
                    .fold(0.0, f32::max),
            ),
            _ => self.num(&format!("{category}_border_width")),
        }
    }

    fn begin_box(&self) -> BoxStart {
        let page = self.pages.cursor;
        BoxStart {
            page,
            op: self.pages.pages[page].ops.len(),
            y: self.y,
        }
    }

    /// The paint of a block's box from the theme (`theme_fill_and_stroke_block`): `fill` and
    /// `border` as the block resolved them (its background colour, its border colour and
    /// width), the style and radius of `<category>_border_*`, and the continuation line where
    /// it breaks across pages.
    fn block_paint(
        &self,
        category: &str,
        fill: Option<Rgb>,
        border: Option<(Rgb, f32)>,
    ) -> BoxPaint {
        let sides = self
            .theme
            .get(&format!("{category}_border_width"))
            .filter(|w| border.is_some() && matches!(w, Value::Array(_)))
            .map(|w| expand_box(Some(w), [0.0; 4]));
        let radius = match sides {
            Some(_) => 0.0,
            None => self
                .num(&format!("{category}_border_radius"))
                .unwrap_or(0.0),
        };
        let page_bg = self
            .color("page_background_color")
            .unwrap_or([255, 255, 255]);
        let gap = match (border, fill) {
            (None, None) => None,
            // the page background cuts into the block's background
            (None, Some(_)) => Some((page_bg, 0.5, 0.25, radius + 0.5)),
            (Some((color, width)), fill) => {
                let (gap, shift) = if color == page_bg {
                    (page_bg, width / 2.0)
                } else if let Some(fill) = fill.filter(|f| *f != color) {
                    (fill, 0.0)
                } else {
                    (page_bg, 0.0)
                };
                Some((
                    gap,
                    width,
                    shift,
                    if sides.is_some() { 0.0 } else { radius + width },
                ))
            }
        };
        BoxPaint {
            fill,
            stroke: border,
            left_rule: None,
            radius,
            sides,
            style: LineStyle::from_name(self.str(&format!("{category}_border_style"))),
            gap,
        }
    }

    /// Draws the box of content laid out since `start`, behind it, on each page it spans.
    fn end_box(&mut self, start: BoxStart, x: f32, w: f32, paint: BoxPaint) {
        let BoxPaint {
            fill,
            stroke,
            left_rule,
            radius,
            sides,
            style,
            gap,
        } = paint;
        let last = self.pages.cursor;
        for page in start.page..=last {
            let top = if page == start.page {
                start.y
            } else {
                self.margin[0]
            };
            let bottom = if page == last { self.y } else { self.bottom() };
            if bottom <= top {
                continue;
            }
            let mut ops = Vec::new();
            match stroke {
                // `fill_and_stroke_bounds` with an array: a rule along each side, the
                // horizontal ones from the outer edge of the left border to the inner edge of
                // the right one, the vertical ones over the whole height
                Some((color, _)) if let Some([t, r, b, l]) = sides => {
                    if fill.is_some() {
                        ops.push(Op::Rect {
                            x,
                            y: top,
                            w,
                            h: bottom - top,
                            fill,
                            stroke: None,
                            radius: 0.0,
                            dash: None,
                        });
                    }
                    let (left, right) = (x - l / 2.0, x + w - r / 2.0);
                    let (high, low) = (top - t / 2.0, bottom + b / 2.0);
                    for (line, width) in [
                        ((left, top, right, top), t),
                        ((x + w, high, x + w, low), r),
                        ((left, bottom, right, bottom), b),
                        ((x, high, x, low), l),
                    ] {
                        if width > 0.0 {
                            ops.extend(rule(line, color, width, style));
                        }
                    }
                }
                // `fill_and_stroke_bounds`: two rectangles a third of the width each, the
                // inner one two thirds of the width inside
                Some((color, width)) if style == LineStyle::Double => {
                    let single = width / 3.0;
                    let inset = single * 2.0;
                    ops.push(Op::Rect {
                        x,
                        y: top,
                        w,
                        h: bottom - top,
                        fill,
                        stroke: Some((color, single)),
                        radius,
                        dash: None,
                    });
                    ops.push(Op::Rect {
                        x: x + inset,
                        y: top + inset,
                        w: w - inset * 2.0,
                        h: bottom - top - inset * 2.0,
                        fill: None,
                        stroke: Some((color, single)),
                        radius,
                        dash: None,
                    });
                }
                _ if fill.is_some() || stroke.is_some() => ops.push(Op::Rect {
                    x,
                    y: top,
                    w,
                    h: bottom - top,
                    fill,
                    stroke,
                    radius,
                    dash: stroke.and_then(|(_, width)| style.dash(width)),
                }),
                _ => {}
            }
            // the dashed line over the edge where the box goes on from or to another page
            if let Some((color, width, shift, indent)) = gap {
                let width = width * 1.2;
                let mut continued = |y: f32| {
                    ops.extend(rule(
                        (x + indent, y, x + w - indent, y),
                        color,
                        width,
                        LineStyle::Dashed,
                    ))
                };
                if page != start.page {
                    continued(top + shift);
                }
                if page != last {
                    continued(bottom - shift);
                }
            }
            if let Some((color, width)) = left_rule {
                ops.push(Op::Rect {
                    x,
                    y: top,
                    w: width,
                    h: bottom - top,
                    fill: Some(color),
                    stroke: None,
                    radius: 0.0,
                    dash: None,
                });
            }
            let at = if page == start.page { start.op } else { 0 };
            let page_ops = &mut self.pages.pages[page].ops;
            for (k, op) in ops.into_iter().enumerate() {
                page_ops.insert(at + k, op);
            }
        }
    }

    // -------------------------------------------------------------------------------------
    // The document
    // -------------------------------------------------------------------------------------

    fn document(&mut self, doc: &model::Document) {
        let book = self.parse.doctype == "book";
        // `media=prepress`: the inner and outer margins of recto and verso pages
        if self.doc_attr("media") == Some("prepress") {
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
        // a page started that nothing was written on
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
        self.front = self.front_matter();
        if let Some(start) = self.toc_start {
            let end = (self.pages.cursor, self.y);
            self.ink_toc(start, &doc.blocks);
            self.go_to(end.0);
            self.y = end.1;
        }
    }

    /// `generate_manname_section`: a section `manname-title` (the title of the Name section the
    /// document's names come from; in capitals when the first section's title is), its text
    /// `manname - manpurpose`.
    fn manname_section(&self, doc: &model::Document, name: &model::ManpageName) -> Block {
        let attributes = self.parse.attributes.at(self.parse.source.len() + 1);
        let mut title = match model::plain_text(&name.title) {
            t if t.is_empty() => "Name".to_owned(),
            t => t,
        };
        let first = doc
            .blocks
            .iter()
            .find(|b| b.name == "section")
            .and_then(|b| b.title.as_ref())
            .map(|t| model::plain_text(t));
        if first.is_some_and(|t| t.to_uppercase() == t) {
            title = title.to_uppercase();
        }
        let text = format!("{} - {}", name.names.join(", "), name.purpose);
        Block {
            name: "section".to_owned(),
            level: Some(1),
            id: name.id.clone(),
            title: Some(model::text(&title, attributes.clone())),
            content: Content::Blocks(vec![Block {
                name: "paragraph".to_owned(),
                content: Content::Inlines(model::text(&text, attributes)),
                ..Default::default()
            }]),
            ..Default::default()
        }
    }

    /// `convert_audio`, `convert_video` (without a poster): a play symbol, the linked target and
    /// what it is, then the caption below.
    fn media(&mut self, block: &Block) {
        let target = block.target.as_deref().unwrap_or_default();
        let (path, kind) = match (block.name.as_str(), block.metadata.attr("poster")) {
            ("video", Some("youtube")) => (
                format!("https://www.youtube.com/watch?v={target}"),
                "YouTube video",
            ),
            ("video", Some("vimeo")) => (format!("https://vimeo.com/{target}"), "Vimeo video"),
            ("video", _) => (self.media_uri(target), "video"),
            _ => (self.media_uri(target), "audio"),
        };
        // another poster: the image it names, linked to the video
        if let Some(poster) = block.metadata.attr("poster").filter(|p| {
            block.name == "video" && !p.is_empty() && !matches!(*p, "youtube" | "vimeo")
        }) {
            let mut image = block.clone();
            image.target = Some(poster.to_owned());
            image
                .metadata
                .attributes
                .insert("link".into(), path.clone());
            return self.image(&image);
        }
        let base = self.base("base", None);
        let mut rich = Rich::default();
        match crate::icons::glyph("fas", "play").filter(|_| self.attr_here("icons") == Some("font"))
        {
            Some(play) => rich.push(
                &play.to_string(),
                Some(Style {
                    family: Some("fas".to_owned()),
                    ..Default::default()
                }),
            ),
            None => rich.push("\u{25ba}", None),
        }
        rich.push("\u{a0}", None);
        rich.push(
            &path,
            Some(Style {
                link: Some(Rc::from(path.as_str())),
                color: self.color("link_font_color"),
                ..Default::default()
            }),
        );
        rich.push(" ", None);
        rich.push(
            &format!("({kind})"),
            Some(Style {
                italic: Some(true),
                ..Default::default()
            }),
        );
        self.text(&rich, &base, 0.0);
        self.bottom_caption(block);
        self.margin_bottom(self.block_margin());
    }

    /// `media_uri`: a target in `imagesdir`, unless it is a URL or absolute.
    fn media_uri(&self, target: &str) -> String {
        let url = target.contains("://") || target.starts_with('/');
        match self.doc_attr("imagesdir").filter(|d| !d.is_empty() && !url) {
            Some(dir) => format!("{}/{target}", dir.trim_end_matches('/')),
            None => target.to_owned(),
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

    /// Where the table of contents goes (`auto`, `preamble`, `macro`), as Asciidoctor's
    /// `save_attributes` works it out from `toc`, `toc-placement` and `toc-position`; `None`
    /// without `toc`.
    fn toc_placement(&self) -> Option<&'static str> {
        let toc = match self.header_attr("toc2") {
            Some(_) => "left",
            None => self.header_attr("toc")?,
        };
        let placement = self.header_attr("toc-placement").unwrap_or("macro");
        let position = if placement != "auto" {
            Some(placement)
        } else {
            self.header_attr("toc-position")
        };
        let position = match position {
            Some(p) if !p.is_empty() => p,
            _ if toc.is_empty() => {
                return Some(match placement {
                    "preamble" => "preamble",
                    "macro" => "macro",
                    _ => "auto",
                });
            }
            _ => toc,
        };
        Some(match position {
            "preamble" => "preamble",
            "macro" => "macro",
            _ => "auto",
        })
    }

    /// `toc::[]`: the table of contents here, under `toc-placement: macro`.
    fn toc_macro(&mut self, block: &Block) {
        if self.toc_start.is_none()
            && self.toc_placement() == Some("macro")
            && self.doc_blocks.iter().any(|b| b.name == "section")
        {
            let blocks = self.doc_blocks;
            self.toc_start = Some(self.allocate_toc(blocks, self.title_as_page()));
            // `noheader`, `nofooter`: no running content on its pages
            if let Some((from, to)) = self.toc_pages {
                for (k, option) in ["noheader", "nofooter"].into_iter().enumerate() {
                    if block.metadata.has_option(option) {
                        self.no_running[k].extend(from..=to);
                    }
                }
            }
        }
    }

    /// Whether the title is on a page of its own (a book, `title-page`), after which the table
    /// of contents has pages of its own (`allocate_toc`'s `break_after_toc`).
    fn title_as_page(&self) -> bool {
        self.parse.doctype == "book" || self.doc_attr("title-page").is_some()
    }

    /// The levels of sections in the table of contents (`toclevels`, 2 by default).
    fn toc_levels(&self) -> usize {
        self.doc_attr("toclevels")
            .map(|n| ruby_to_i(n).max(0) as usize)
            .unwrap_or(2)
            .max(1)
    }

    /// `allocate_toc`: lays the table of contents out once (a dry run) to learn how much room it
    /// takes, and reserves that room; returns where it starts. In a book it has pages of its
    /// own.
    fn allocate_toc(&mut self, blocks: &[Block], break_after: bool) -> (usize, f32) {
        let start = (self.pages.cursor, self.y);
        let saved_pages = self.pages.pages.clone();
        self.ink_toc(start, blocks);
        let end = (self.pages.cursor, self.y);
        self.toc_pages = Some((start.0, end.0));
        self.pages.pages = saved_pages;
        self.go_to(start.0);
        self.y = start.1;
        // reserve the pages it takes
        while self.pages.cursor < end.0 {
            self.new_page();
        }
        if break_after {
            self.new_page();
        } else {
            self.y = end.1;
            self.space(self.block_margin());
        }
        start
    }

    /// `ink_toc`: the title of the table of contents, then an entry per section: its title, a dot
    /// leader and its page number, linked to the section.
    fn ink_toc(&mut self, start: (usize, f32), blocks: &[Block]) {
        self.go_to(start.0);
        self.y = start.1;
        if let Some(title) = self.doc_attr("toc-title").map(str::to_owned) {
            let mut base = self.base("toc_title", Some("heading_h2"));
            base.align = alignment(
                self.str("toc_title_text_align")
                    .or(self.str("heading_h2_text_align"))
                    .or(self.str("heading_text_align")),
            );
            if self.str("toc_title_font_style").is_none() {
                base.bold = true;
            }
            // a heading of level 2 (`theme_font_cascade [[:heading, level: 2], :toc_title]`,
            // `ink_heading`)
            base.line_height = self
                .num("toc_title_line_height")
                .or(self.num("heading_h2_line_height"))
                .or(self.num("heading_line_height"))
                .unwrap_or(base.line_height);
            self.space(
                self.num("heading_h2_margin_top")
                    .or(self.num("heading_margin_top"))
                    .unwrap_or(4.8),
            );
            self.text(&Rich::plain(&title), &base, 0.0);
            self.space(
                self.num("heading_h2_margin_bottom")
                    .or(self.num("heading_margin_bottom"))
                    .unwrap_or(10.8),
            );
        }
        let levels = self.toc_levels();
        let mut base = self.base("toc", None);
        base.normalize = true;
        base.align = Alignment::Left;
        let indent = self.num("toc_indent").unwrap_or(15.0);
        let dot_color = self
            .color("toc_dot_leader_font_color")
            .unwrap_or([169, 169, 169]);
        let mut entries = Vec::new();
        toc_entries(blocks, levels, &mut entries);
        for (section, level) in entries {
            if self.demoted_abstract(section)
                || (section.metadata.attr("sectname") == Some("index") && self.index.is_empty())
            {
                continue;
            }
            let title = self.section_title(section, &base, false);
            let page = section
                .id
                .as_ref()
                .and_then(|id| self.dests.get(id))
                .map(|&(page, _)| page);
            let label = page.map_or("?".to_owned(), |p| self.page_label(p));
            // `ink_toc_level`: the title within the width less a placeholder for the page
            // number (`toc-max-pagenum-digits` zeros), then on its last line, right aligned,
            // as many `dot_leader` contents as fit, a no-break space a quarter of the font
            // size wide, and the page number
            let x = self.x + indent * (level.saturating_sub(1)) as f32;
            let bounds = self.width - (x - self.x);
            let digits = self
                .doc_attr("toc-max-pagenum-digits")
                .map(|d| ruby_to_i(d).max(0) as usize)
                .unwrap_or(3);
            let placeholder = self.width_of(&"0".repeat(digits), &base);
            let mut title = title;
            if let Some(id) = &section.id {
                // linked as a whole: the link under the title's own styles (a later span
                // sets the whole brush: one over the title would drop its images, colours),
                // and in each of them
                let link: Rc<str> = Rc::from(format!("#{id}").as_str());
                let len = title.text.len();
                for (_, style) in &mut title.spans {
                    style.link = Some(link.clone());
                }
                title.spans.insert(
                    0,
                    (
                        0..len,
                        Style {
                            link: Some(link),
                            ..Default::default()
                        },
                    ),
                );
            }
            let laid = self.lay_out(&title, &base, bounds - placeholder);
            let last_end = laid.lines.last().map_or(0.0, |l| {
                l.runs.iter().map(|r| r.x + r.width).fold(0.0, f32::max)
            });
            self.draw_text(&laid, x);
            let right = self.x + self.width;
            let number = self.lay_out(&Rich::plain(&label), &base, f32::MAX);
            // the dots and the number on the baseline of the title's last line (taller with
            // an inline image)
            let last = laid.lines.last();
            let line_height = last.map_or(base.size, |l| l.height);
            let baseline = last.map_or(0.0, |l| l.baseline);
            let on_baseline =
                |laid: &Laid| baseline - laid.lines.first().map_or(baseline, |l| l.baseline);
            let line_top = self.y - line_height;
            let top = line_top + on_baseline(&number);
            let number_width = self.width_of(&label, &base);
            let leader = self
                .str("toc_dot_leader_content")
                .unwrap_or(". ")
                .to_owned();
            let mut dot_base = base.clone();
            dot_base.color = dot_color;
            dot_base.size = self.num("toc_dot_leader_font_size").unwrap_or(base.size);
            let leader_width = if leader.is_empty() {
                0.0
            } else {
                self.width_of(&leader, &dot_base)
            };
            if leader_width > 0.0 {
                let mut spacer_base = base.clone();
                spacer_base.size = base.size * 0.25;
                let spacer = self.width_of("\u{a0}", &spacer_base);
                let count = ((bounds - last_end - spacer - number_width) / leader_width)
                    .floor()
                    .max(0.0) as usize;
                if count > 0 {
                    let dots = leader.repeat(count);
                    let laid_dots = self.lay_out(&Rich::plain(&dots), &dot_base, f32::MAX);
                    if !laid_dots.lines.is_empty() {
                        let from = right - number_width - spacer - count as f32 * leader_width;
                        self.pages.draw_line(
                            &laid_dots,
                            0,
                            from,
                            line_top + on_baseline(&laid_dots),
                        );
                    }
                }
            }
            if !number.lines.is_empty() {
                self.pages.draw_line(&number, 0, right - number_width, top);
            }
        }
    }

    /// The PDF outline: the sections, nested by level, to `outlinelevels` (or `toclevels`).
    fn outline(&self) -> Option<krilla::outline::Outline> {
        use krilla::destination::XyzDestination;
        use krilla::geom::Point;
        use krilla::outline::{Outline, OutlineNode};
        if self.sections.is_empty() {
            return None;
        }
        let levels = self
            .doc_attr("outlinelevels")
            .map(|n| ruby_to_i(n).max(0) as usize)
            .unwrap_or_else(|| self.toc_levels());
        // nodes are built bottom up: a stack of (level, node)
        let mut stack: Vec<(usize, OutlineNode)> = Vec::new();
        let mut outline = Outline::new();
        let pop = |stack: &mut Vec<(usize, OutlineNode)>, outline: &mut Outline| {
            if let Some((_, node)) = stack.pop() {
                match stack.last_mut() {
                    Some((_, parent)) => parent.push_child(node),
                    None => outline.push_child(node),
                }
            }
        };
        for entry in self.sections.iter().filter(|e| e.level <= levels) {
            while stack.last().is_some_and(|(l, _)| *l >= entry.level) {
                pop(&mut stack, &mut outline);
            }
            let node = OutlineNode::new(
                entry.title.text.replace('\u{2028}', " "),
                XyzDestination::new(entry.page, Point::from_xy(0.0, entry.y)),
            );
            stack.push((entry.level, node));
        }
        while !stack.is_empty() {
            pop(&mut stack, &mut outline);
        }
        Some(outline)
    }

    /// The title page of a book: the title, the authors and the revision.
    fn title_page(&mut self, header: &model::Header) {
        self.title_page = true;

        let align = alignment(
            self.str("title_page_text_align")
                .or(self.str("base_text_align")),
        );
        let top = |key: &str, default: f32| -> f32 {
            match self.theme.get(key) {
                Some(Value::Str(s)) if s.ends_with('%') => {
                    s.trim_end_matches('%').parse::<f32>().unwrap_or(default) / 100.0
                        * (self.pages.height - self.margin[0] - self.margin[2])
                }
                Some(v) => v.as_f64().map_or(default, |v| v as f32),
                None => default,
            }
        };
        let title_top = top("title_page_title_top", 0.55 * self.pages.height);
        self.title_logo(align);
        self.y = self.margin[0] + title_top;
        let mut base = self.base("title_page_title", Some("heading_h1"));
        base.align = align;
        let rich = self.rich(&header.title, &base);
        // the title partitioned at the last `title-separator` and a space: the title, then
        // the subtitle (`doc.doctitle partition: true`)
        let separator = self.doc_attr("title-separator").unwrap_or(":").to_owned();
        let (main, subtitle) = running::partition(&rich, &separator);
        self.space(self.num("title_page_title_margin_top").unwrap_or(0.0));
        self.text(&main, &base, 0.0);
        self.space(self.num("title_page_title_margin_bottom").unwrap_or(0.0));
        if let Some(subtitle) = subtitle
            && self.str("title_page_subtitle_display") != Some("none")
        {
            self.space(self.num("title_page_subtitle_margin_top").unwrap_or(0.0));
            let mut base = self.base("title_page_subtitle", Some("title_page"));
            base.align = align;
            self.text(&subtitle, &base, 0.0);
            self.space(self.num("title_page_subtitle_margin_bottom").unwrap_or(0.0));
        }
        if !header.authors.is_empty() {
            self.space(self.num("title_page_authors_margin_top").unwrap_or(13.0));
            let mut base = self.base("title_page_authors", None);
            base.align = align;
            let names: Vec<String> = header
                .authors
                .iter()
                .filter_map(|a| a.name.clone())
                .collect();
            self.text(&Rich::plain(&names.join(", ")), &base, 0.0);
        }
        let revision: Vec<String> = [
            self.doc_attr("revnumber").map(|r| {
                format!(
                    "{} {r}",
                    self.doc_attr("version-label").unwrap_or("Version")
                )
            }),
            self.doc_attr("revdate").map(str::to_owned),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !revision.is_empty() {
            self.space(self.num("title_page_revision_margin_top").unwrap_or(13.0));
            let mut base = self.base("title_page_revision", None);
            base.align = align;
            self.text(&Rich::plain(&revision.join(", ")), &base, 0.0);
        }
        self.new_page();
    }

    /// The logo of the title page (`ink_title_page`): `title-logo-image` (from `imagesdir`)
    /// or the theme's `title_page_logo_image` (from its directory), an image macro or a path,
    /// converted as a block image kept on the page at `title_page_logo_top` (its `top`),
    /// aligned by its `align`, `title_page_logo_align` or the title page's.
    fn title_logo(&mut self, title_align: Alignment) {
        if self.str("title_page_logo_display") == Some("none") {
            return;
        }
        let (value, from_theme) = match self.doc_attr("title-logo-image") {
            Some(v) => (v.to_owned(), false),
            None => match self.str("title_page_logo_image") {
                Some(v) => (v.to_owned(), true),
                None => return,
            },
        };
        let (path, attrlist) = image_macro(&value).unwrap_or((value.clone(), String::new()));
        let list = asciidocrs_parser::attrlist::AttrList::parse(&attrlist);
        let mut attributes = std::collections::BTreeMap::new();
        for (k, name) in ["alt", "width", "height"].iter().enumerate() {
            if let Some(Some(v)) = list.positional.get(k) {
                attributes.insert((*name).to_owned(), v.clone());
            }
        }
        for (k, v) in &list.named {
            attributes.insert(k.clone(), v.clone());
        }
        let path = if from_theme {
            let attrs = self.parse.attributes.at(self.parse.source.len() + 1);
            let path = attrs.substitute(&path);
            let p = std::path::Path::new(&path);
            if p.is_absolute() {
                path
            } else {
                self.theme
                    .dir
                    .clone()
                    .unwrap_or_else(|| std::path::PathBuf::from("."))
                    .join(p)
                    .to_string_lossy()
                    .into_owned()
            }
        } else {
            path
        };
        let named = |v: &str| matches!(v, "left" | "center" | "right");
        let align = attributes
            .get("align")
            .filter(|a| named(a))
            .cloned()
            .or_else(|| {
                self.str("title_page_logo_align")
                    .filter(|a| named(a))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                match title_align {
                    Alignment::Center => "center",
                    Alignment::Right | Alignment::End => "right",
                    _ => "left",
                }
                .to_owned()
            });
        attributes.insert("align".into(), align);
        let top = attributes.get("top").cloned().or_else(|| {
            self.theme
                .get("title_page_logo_top")
                .map(running::value_string)
        });
        let mut block = Block {
            name: "image".into(),
            target: Some(path),
            ..Default::default()
        };
        block.metadata.attributes = attributes.into_iter().collect();
        if from_theme {
            block
                .metadata
                .attributes
                .insert("imagesdir".into(), String::new());
        }
        let before = self.y;
        if let Some(top) = top {
            let height = self.pages.height - self.margin[0] - self.margin[2];
            self.y = if let Some(vh) = top.strip_suffix("vh") {
                vh.trim().parse::<f32>().unwrap_or(0.0) / 100.0 * self.pages.height
            } else if let Some(pct) = top.strip_suffix('%') {
                self.margin[0] + pct.trim().parse::<f32>().unwrap_or(0.0) / 100.0 * height
            } else {
                self.margin[0] + self.measure(Some(&top)).unwrap_or(0.0)
            };
        }
        let (x, width) = (self.x, self.width);
        let left = self.num("title_page_logo_margin_left").unwrap_or(0.0);
        let right = self.num("title_page_logo_margin_right").unwrap_or(0.0);
        self.x += left;
        self.width -= left + right;
        let pinned = std::mem::replace(&mut self.pinned, true);
        self.image(&block);
        self.pinned = pinned;
        (self.x, self.width) = (x, width);
        self.y = before;
    }

    /// The footnotes, at the end of the document.
    /// `ink_footnotes`: the footnotes at the end of the document, each a bold `n.` and its
    /// text, pushed down to the bottom of the page when they fit on it (`footnotes_margin_top`,
    /// `auto` by default).
    fn footnotes_section(&mut self) {
        if self.footnotes.is_empty() {
            return;
        }
        let footnotes = std::mem::take(&mut self.footnotes);
        self.space(self.block_margin());
        let auto = self
            .theme
            .get("footnotes_margin_top")
            .is_none_or(|v| v.as_str() == Some("auto"));
        if !auto {
            self.space(self.num("footnotes_margin_top").unwrap_or(0.0));
        }
        let base = self.base("footnotes", None);
        let spacing = self.num("footnotes_item_spacing").unwrap_or(0.0);
        let label_style = Style {
            bold: Some(true),
            color: self.color("link_font_color"),
            ..Default::default()
        };
        let notes: Vec<Laid> = footnotes
            .iter()
            .enumerate()
            .map(|(k, note)| {
                let mut rich = Rich::default();
                rich.push(&format!("{}.", k + 1), Some(label_style.clone()));
                rich.push(" ", None);
                append(&mut rich, &self.hyphenate(note.clone()));
                self.lay_out(&rich, &base, self.width)
            })
            .collect();
        if auto {
            let height: f32 = notes.iter().map(|n| n.height() + spacing).sum();
            let room = self.bottom() - self.y;
            if height <= room {
                self.y += room - height;
            }
        }
        for laid in &notes {
            let x = self.x;
            self.draw_text(laid, x);
            self.space(spacing);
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

    /// The content of a box with `gutter` of bottom padding: the last line of its text, or of
    /// a paragraph that ends it, keeps the padding free on its page (`pad_box`'s
    /// `bottom_gutter`).
    fn padded_content(&mut self, block: &Block, gutter: f32) {
        match &block.content {
            Content::Blocks(blocks) => {
                let outer = self.gutter_for;
                self.gutter_for = blocks
                    .last()
                    .filter(|b| b.name == "paragraph" && gutter > 0.0)
                    .map(|b| (b as *const Block as usize, gutter));
                self.blocks(blocks);
                self.gutter_for = outer;
            }
            Content::Inlines(inlines) => {
                let base = self.base("base", None);
                let rich = self.rich(inlines, &base);
                let laid = self.lay_out(&rich, &base, self.width);
                let x = self.x;
                self.draw_text_above(&laid, x, gutter);
                self.margin_bottom(self.prose_margin());
            }
            _ => {}
        }
    }

    /// The title of a block, as a caption above it.
    fn block_title(&mut self, block: &Block) {
        self.caption(block, false, true);
    }

    /// The title of a block as a caption below it (`ink_caption ... end: :bottom`): the inside
    /// margin above it, the outside one below.
    fn bottom_caption(&mut self, block: &Block) {
        self.caption(block, true, true);
    }

    /// `arrange_block`: a block starts on the next page unless its caption (the title above it)
    /// and `first`, the beginning of its content, fit on this one.
    fn keep_caption(&mut self, block: &Block, first: f32) {
        let caption = self.caption_height(block);
        self.ensure(caption + first);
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

    /// The height of the caption of a block above it, with its margins.
    fn caption_height(&mut self, block: &Block) -> f32 {
        let Some(title) = &block.title else {
            return 0.0;
        };
        let base = Base {
            normalize: true,
            ..self.base("caption", None)
        };
        let mut rich = Rich::default();
        if let Some(caption) = &block.caption {
            rich.push(caption, None);
        }
        let titled = self.rich(title, &base);
        append(&mut rich, &titled);
        self.lay_out(&rich, &base, self.width).height()
            + self.num("caption_margin_inside").unwrap_or(4.0)
            + self.num("caption_margin_outside").unwrap_or(0.0)
    }

    /// The title of a block as a caption, above or below it, after its label (`Figure 1.`,
    /// `Example 1.`) when `labeled`.
    fn caption(&mut self, block: &Block, bottom: bool, labeled: bool) {
        let Some(title) = &block.title else { return };
        let (inside, outside) = (
            self.num("caption_margin_inside").unwrap_or(4.0),
            self.num("caption_margin_outside").unwrap_or(0.0),
        );
        self.space(if bottom { inside } else { outside });
        let mut base = Base {
            normalize: true,
            ..self.base("caption", None)
        };
        base.align = self.caption_align(block);
        let mut rich = Rich::default();
        if labeled && let Some(caption) = &block.caption {
            rich.push(caption, None);
        }
        let titled = self.rich(title, &base);
        append(&mut rich, &titled);
        // the blocks that keep their caption with their content do so before
        // (`keep_caption`); a list's or a table's may be left at the bottom of a page
        self.text(&rich, &base, 0.0);
        self.space(if bottom { outside } else { inside });
    }

    /// The alignment of a caption's text (`ink_caption`): `<category>_caption_text_align` or
    /// `caption_text_align`, else its box's (`<category>_caption_align` or `caption_align`,
    /// `inherit` for the block's alignment), else the base text alignment.
    fn caption_align(&self, block: &Block) -> Alignment {
        let category = match block.name.as_str() {
            "table" => Some("table"),
            "image" => Some("image"),
            "listing" | "literal" => Some("code"),
            _ => None,
        };
        let key = |name: &str| {
            category
                .and_then(|c| self.str(&format!("{c}_caption_{name}")))
                .or_else(|| self.str(&format!("caption_{name}")))
        };
        let block_align = || {
            block
                .metadata
                .attr("align")
                .or_else(|| category.and_then(|c| self.str(&format!("{c}_align"))))
                .or(self.str("base_text_align"))
        };
        let align = match key("align") {
            Some("inherit") => block_align(),
            Some(align) => Some(align),
            None => self.str("base_text_align"),
        };
        let text_align = match key("text_align") {
            Some("inherit") => align,
            Some(text_align) => Some(text_align),
            None => align,
        };
        alignment(text_align)
    }

    /// `convert_collapsible`: a caption of `▼` and the title (or `Details`), the content
    /// indented by the width of the marker, without a box.
    fn collapsible(&mut self, block: &Block) {
        let base = self.base("caption", None);
        let marker = "\u{25bc} ";
        let mut rich = Rich::plain(marker);
        match &block.title {
            Some(title) => {
                let titled = self.rich(title, &base);
                append(&mut rich, &titled);
            }
            None => rich.push("Details", None),
        }
        self.text(&rich, &base, 0.0);
        self.space(self.num("caption_margin_inside").unwrap_or(4.0));
        let indent = self.width_of(marker, &base);
        let (x, width) = (self.x, self.width);
        self.x += indent;
        self.width -= indent;
        self.content(block);
        (self.x, self.width) = (x, width);
        self.margin_bottom(self.block_margin());
    }

    fn section(&mut self, block: &Block) {
        // the index (`convert_section`): left out when there are no index terms, else its
        // categories in place of its blocks
        let index = block.metadata.attr("sectname") == Some("index");
        if index && self.index.is_empty() {
            return;
        }
        let level = block.level.unwrap_or(1);
        let book = self.parse.doctype == "book";
        if book && level <= 1 && !self.at_page_top() {
            // a chapter or part starts a page
            self.new_page();
        }
        // a recto page for prepress (`start_new_chapter`), unless `nonfacing`
        if self.prepress
            && book
            && level <= 1
            && self.verso()
            && !block.metadata.has_option("nonfacing")
        {
            self.new_page();
        }
        self.heading(block, level);
        if index {
            self.index_section();
        } else if let Content::Blocks(blocks) = &block.content {
            self.blocks_in(blocks, true, None);
        }
    }

    fn heading(&mut self, block: &Block, level: usize) {
        let category = format!("heading_h{}", (level + 1).min(6));
        let mut base = self.base(&category, Some("heading"));
        base.align = alignment(
            self.str(&format!("{category}_text_align"))
                .or(self.str("heading_text_align")),
        );
        // a discrete heading takes the alignment of its role (`convert_floating_title`)
        if block.name == "heading"
            && let Some(align) = self.role_align(&block.metadata.roles, false)
        {
            base.align = align;
        }
        let rich = self.section_title(block, &base, true);
        let formal = rich.clone();
        let rich = self.split_subtitle(block, rich, &base);
        let laid = self.lay_out(&rich, &base, self.width);
        let margin_bottom = self
            .num(&format!("{category}_margin_bottom"))
            .or(self.num("heading_margin_bottom"))
            .unwrap_or(10.8);
        // `arrange_heading`: the heading goes to the next page unless it fits with
        // `heading_min_height_after` and its bottom margin below it (when its section has
        // blocks, or something follows a discrete heading)
        let has_after = match &block.content {
            Content::Blocks(blocks) => !blocks.is_empty(),
            _ => self.next_block,
        };
        let after = match self.num("heading_min_height_after").unwrap_or(18.0) {
            after if after > 0.0 && has_after => after + margin_bottom,
            _ => 0.0,
        };
        self.space(
            self.num(&format!("{category}_margin_top"))
                .or(self.num("heading_margin_top"))
                .unwrap_or(4.8),
        );
        self.ensure(laid.height() + after);
        // `heading_min_height_after: auto`, or `%breakable`: with the beginning of what follows
        if (self.str("heading_min_height_after") == Some("auto")
            || block.metadata.has_option("breakable"))
            && !self.at_page_top()
        {
            let next = match &block.content {
                Content::Blocks(blocks) if block.name == "section" => blocks.first().map(first_of),
                _ => self.following.take().map(|b| first_of(&b)),
            };
            if let Some(next) = next
                && !self.starts_here(&next, laid.height() + margin_bottom)
            {
                self.new_page();
            }
        }
        // where the heading is: its destination, its entry in the outline and the toc
        if let Some(id) = &block.id {
            self.dests.insert(id.clone(), (self.pages.cursor, self.y));
        }
        if block.name == "section" {
            // the outline has the title without the signifier
            let title = self.section_title(block, &base, false);
            let basic = self.rich(block.title.as_deref().unwrap_or_default(), &base);
            let numeral = block.metadata.attr("sectnum").and_then(|n| {
                n.trim_end_matches('.')
                    .rsplit('.')
                    .next()
                    .filter(|n| !n.is_empty())
                    .map(str::to_owned)
            });
            self.sections.push(SectionEntry {
                level,
                title,
                formal,
                basic,
                sectname: block.metadata.attr("sectname").map(str::to_owned),
                numeral,
                page: self.pages.cursor,
                y: self.y,
            });
        }
        let x = self.x;
        self.draw_text(&laid, x);
        self.space(margin_bottom);
    }

    /// `convert_section`: a title with the section's `separator` (or the document's
    /// `title-separator`) and a space in it is a title and, on a line of its own, a subtitle
    /// (`role_subtitle_*`), split at the last of them.
    fn split_subtitle(&self, block: &Block, rich: Rich, base: &Base) -> Rich {
        let sep = block
            .metadata
            .attr("separator")
            .or(self.doc_attr("title-separator"))
            .unwrap_or_default();
        if sep.is_empty() {
            return rich;
        }
        let sep = format!("{sep} ");
        let Some(k) = rich.text.rfind(&sep) else {
            return rich;
        };
        let mut out = rich_slice(&rich, 0..k);
        // a newline in the title (`title\n<em class="subtitle">`), not a hard line break: the
        // subtitle's line has its own font's height
        out.push("\n", None);
        let mut subtitle = rich_slice(&rich, k + sep.len()..rich.text.len());
        let size = match self.theme.get("role_subtitle_font_size") {
            Some(Value::Str(v)) if v.ends_with("em") => v
                .trim_end_matches("em")
                .parse::<f32>()
                .ok()
                .map(|em| em * base.size),
            Some(v) => v.as_f64().map(|v| v as f32),
            None => None,
        };
        let font_style = self
            .str("role_subtitle_font_style")
            .unwrap_or("normal_italic");
        // the `<em class="subtitle">` (italic) of a heading, which keeps its bold: a role's
        // `normal_*` style clears it only the first time it applies (`update_fragment` deletes
        // `:normal` from the theme's own set), which is in the heading's dry run
        let style = Style {
            size,
            color: self.color("role_subtitle_font_color"),
            italic: Some(true),
            bold: (font_style.contains("bold")).then_some(true),
            ..Default::default()
        };
        subtitle.spans.insert(0, (0..subtitle.text.len(), style));
        append(&mut out, &subtitle);
        out
    }

    /// The title of a section with its number (`numbered_title`): an appendix's caption, the
    /// number of a numbered section within `sectnumlevels`, the signifier of a book's chapter
    /// or part.
    /// `formal` (a heading's, `numbered_title formal: true`): with the signifier of a part or a
    /// chapter of a book, `Part` or `Chapter` unless the attribute is given (asciidoctor-pdf's
    /// `numbered_title`); the table of contents and the outline have the title without it.
    fn section_title(&mut self, block: &Block, base: &Base, formal: bool) -> Rich {
        let title = self.rich(block.title.as_deref().unwrap_or_default(), base);
        let level = block.level.unwrap_or(1);
        let sectnumlevels = self
            .doc_attr("sectnumlevels")
            .map(|n| ruby_to_i(n).max(0) as usize)
            .unwrap_or(3);
        let book = self.parse.doctype == "book";
        let prefix = if let Some(caption) = &block.caption {
            Some(caption.clone())
        } else {
            match block.metadata.attr("sectnum") {
                Some(number) if level <= sectnumlevels && block.name == "section" => {
                    let signifier = |name: &str, default: &str| {
                        if !formal {
                            return String::new();
                        }
                        let given = self.doc_attr(name);
                        let unspecified = given.is_none() && !self.parse.attributes.is_locked(name);
                        match given.or(unspecified.then_some(default)) {
                            Some(s) if !s.is_empty() => format!("{s} "),
                            _ => String::new(),
                        }
                    };
                    Some(match block.metadata.attr("sectname") {
                        Some("chapter") if book && level < 2 => {
                            format!("{}{number} ", signifier("chapter-signifier", "Chapter"))
                        }
                        Some("part") if book && level < 2 => format!(
                            "{}{}: ",
                            signifier("part-signifier", "Part"),
                            number.trim_end_matches('.')
                        ),
                        _ => format!("{number} "),
                    })
                }
                _ => None,
            }
        };
        let mut rich = Rich::default();
        if let Some(prefix) = prefix {
            rich.push(&prefix, None);
        }
        append(&mut rich, &title);
        rich
    }

    /// Records the destination of a block and of the anchors in its text, at the cursor.
    fn record_dests(&mut self, block: &Block) {
        let here = (self.pages.cursor, self.y);
        if let Some(id) = &block.id
            && block.name != "section"
        {
            self.dests.insert(id.clone(), here);
        }
        let mut anchors = Vec::new();
        if let Content::Inlines(inlines) = &block.content {
            collect_anchor_ids(inlines, &mut anchors);
        }
        if let Content::Items(items) = &block.content {
            for item in items {
                for term in &item.terms {
                    collect_anchor_ids(term, &mut anchors);
                }
                if let Some(p) = &item.principal {
                    collect_anchor_ids(p, &mut anchors);
                }
            }
        }
        for id in anchors {
            self.dests.entry(id).or_insert(here);
        }
    }

    fn paragraph(&mut self, block: &Block) {
        if self.embed(block) {
            return;
        }
        self.block_title(block);
        let lead = block.metadata.roles.iter().any(|r| r == "lead");
        let mut base = if lead {
            let mut base = self.base("base", None);
            base.size = self.num("role_lead_font_size").unwrap_or(base.size * 1.25);
            base
        } else {
            self.base("base", None)
        };
        if let Some(align) = self.role_align(&block.metadata.roles, true) {
            base.align = align;
        }
        let Content::Inlines(inlines) = &block.content else {
            return;
        };
        let keep = self.hardbreaks(block);
        let before = std::mem::replace(&mut self.keep_newlines, keep);
        let rich = self.rich(inlines, &base);
        let rich = self.hyphenate(rich);
        self.keep_newlines = before;
        if let Some(float) = self
            .float_box
            .take()
            .filter(|f| f.page == self.pages.cursor)
        {
            self.paragraph_in_float_box(&rich, &base, float);
            return;
        }
        // the last paragraph of a box keeps its bottom padding free
        let gutter = self
            .gutter_for
            .filter(|&(at, _)| at == block as *const Block as usize)
            .map_or(0.0, |(_, g)| g);
        let x = self.x;
        if let Some(first) = self.first_line.take() {
            // the first line in its own font, then the rest of the text
            // (`text_with_formatted_first_line`)
            let first_base = Base {
                align: base.align,
                ..first
            };
            let laid = self.lay_out(&rich, &first_base, self.width);
            match laid.line_start(1) {
                Some(end) if laid.lines.len() > 1 => {
                    let line = Laid {
                        lines: laid.lines[..1].to_vec(),
                        ..laid.clone()
                    };
                    self.draw_text(&line, x);
                    let rest = rich_slice(&rich, end..rich.text.len());
                    let laid = self.lay_out(&rest, &base, self.width);
                    self.draw_text_above(&laid, x, gutter);
                }
                _ => self.draw_text_above(&laid, x, gutter),
            }
        } else {
            let laid = self.lay_out_here(&rich, &base, self.width);
            self.draw_text_above(&laid, x, gutter);
        }
        self.margin_bottom(self.prose_margin());
    }

    /// Whether a section is an article's abstract (its first section, `[abstract]`), which
    /// asciidoctor-pdf converts as an abstract block, out of the table of contents.
    fn demoted_abstract(&self, block: &Block) -> bool {
        self.parse.doctype == "article"
            && block.name == "section"
            && block.metadata.attr("sectname") == Some("abstract")
            && self
                .doc_blocks
                .iter()
                .find(|b| b.name == "section")
                .is_some_and(|first| std::ptr::eq(first, block))
    }

    /// `convert_abstract`: the title in `abstract_title` (aligned by `abstract_title_text_align`,
    /// with the heading margins), then the content in the `abstract` font, its first
    /// paragraph's first line in `abstract_first_line_font_style` and `_font_color`.
    fn abstract_block(&mut self, block: &Block) {
        let padding = expand_box(self.theme.get("abstract_padding"), [0.0; 4]);
        let (x, width) = (self.x, self.width);
        self.space(padding[0]);
        self.x += padding[3];
        self.width -= padding[1] + padding[3];
        if let Some(title) = &block.title {
            let mut base = self.base("abstract_title", None);
            base.align = alignment(
                self.str("abstract_title_text_align")
                    .or(self.str("base_text_align")),
            );
            base.line_height = self
                .num("heading_line_height")
                .or(self.num("base_line_height"))
                .unwrap_or(1.15);
            let rich = self.rich(title, &base);
            self.space(self.num("heading_margin_top").unwrap_or(4.8));
            self.text(&rich, &base, 0.0);
            self.space(self.num("heading_margin_bottom").unwrap_or(10.8));
        }
        let base = self.base("abstract", None);
        let font_style = self
            .str("abstract_font_style")
            .unwrap_or("normal")
            .to_owned();
        let mut first = base.clone();
        let mut styled = false;
        if let Some(line1) = self.str("abstract_first_line_font_style")
            && line1 != font_style
        {
            styled = true;
            match line1 {
                "normal" => (first.bold, first.italic) = (false, false),
                "normal_italic" => (first.bold, first.italic) = (false, true),
                other => {
                    first.bold |= other.contains("bold");
                    first.italic |= other.contains("italic");
                }
            }
        }
        if let Some(color) = self.color("abstract_first_line_font_color") {
            styled = true;
            first.color = color;
        }
        let outer_next = self.next_block;
        let inherited = self.inherited.replace(base.clone());
        match &block.content {
            Content::Blocks(blocks) => {
                let outer_item = self.item_next;
                for (k, child) in blocks.iter().enumerate() {
                    // an abstract confines the margins of its blocks (`next_enclosed_block`)
                    self.next_block = k + 1 < blocks.len();
                    self.item_next = None;
                    if child.name == "paragraph" && styled {
                        self.first_line = Some(first.clone());
                        styled = false;
                    }
                    self.block(child);
                    self.first_line = None;
                }
                self.item_next = outer_item;
            }
            Content::Inlines(inlines) => {
                let mut base = base.clone();
                if let Some(align) = self.role_align(&block.metadata.roles, false) {
                    base.align = align;
                }
                let rich = self.rich(inlines, &base);
                if styled {
                    let line = self.lay_out(&rich, &first, self.width);
                    let x = self.x;
                    match line.line_start(1) {
                        Some(end) if line.lines.len() > 1 => {
                            let one = Laid {
                                lines: line.lines[..1].to_vec(),
                                ..line.clone()
                            };
                            self.draw_text(&one, x);
                            let rest = rich_slice(&rich, end..rich.text.len());
                            self.text(&rest, &base, 0.0);
                        }
                        _ => self.draw_text(&line, x),
                    }
                } else {
                    self.text(&rich, &base, 0.0);
                }
            }
            _ => {}
        }
        self.inherited = inherited;
        self.next_block = outer_next;
        (self.x, self.width) = (x, width);
        self.space(padding[2]);
        self.margin_bottom(self.block_margin());
    }

    /// The alignment a role gives the text of a block (`resolve_text_align_from_role`): the
    /// last of `text-left`, `text-center`, `text-right` and `text-justify`, else (`query_theme`)
    /// the `role_<name>_text_align` of the last role that has one.
    fn role_align(&self, roles: &[String], query_theme: bool) -> Option<Alignment> {
        if let Some(role) = roles.iter().rev().find(|r| {
            matches!(
                r.as_str(),
                "text-left" | "text-center" | "text-right" | "text-justify"
            )
        }) {
            return Some(alignment(Some(&role[5..])));
        }
        if query_theme {
            for role in roles.iter().rev() {
                if let Some(align) = self.str(&format!("role_{role}_text_align")) {
                    return Some(alignment(Some(align)));
                }
            }
        }
        None
    }

    /// The language of hyphenation (`init_pdf`): `hyphens` (else the theme's `base_hyphens`),
    /// a language code, else `lang`, else English. `None` without either.
    fn hyphen_language(&self) -> Option<hypher::Lang> {
        let given = match self.doc_attr("hyphens") {
            Some(v) => Some(v.to_owned()),
            None if !self.parse.attributes.is_locked("hyphens") => self
                .theme
                .get("base_hyphens")
                .map(|v| v.as_str().unwrap_or_default().to_owned()),
            None => None,
        }?;
        let lang = if given.is_empty() {
            self.doc_attr("lang").unwrap_or("en").to_owned()
        } else {
            given
        };
        let code = lang.to_ascii_lowercase();
        let code: [u8; 2] = code.as_bytes().get(..2)?.try_into().ok()?;
        hypher::Lang::from_iso(code).or(Some(hypher::Lang::English))
    }

    /// Prose with soft hyphens where its words may break (`hyphenate_words_pcdata`), when the
    /// document is hyphenated: every word but those of a bare URL (`<a class="bare">`).
    fn hyphenate(&self, rich: Rich) -> Rich {
        let Some(lang) = self.hyphens else {
            return rich;
        };
        // the letters a break leaves on each side, at least: text-hyphen's
        // default is 2, but it also clears the break after that many (`(0..@left)`), so 3
        let letters = |name: &str| {
            self.doc_attr(name)
                .and_then(|v| v.trim().parse::<usize>().ok())
                .map_or(3, |n| n.max(1))
        };
        let (before, after) = (letters("hyphens-min-before"), letters("hyphens-min-after"));
        let bare = |at: usize| {
            rich.spans.iter().any(|(r, s)| {
                r.contains(&at)
                    && s.link
                        .as_deref()
                        .is_some_and(|l| rich.text.get(r.clone()) == Some(l))
            })
        };
        let mut out = Rich::default();
        let mut map = vec![0; rich.text.len() + 1];
        let mut shys = Vec::new();
        let mut k = 0;
        let text = rich.text.as_str();
        while k < text.len() {
            let c = text[k..].chars().next().unwrap_or(' ');
            if c.is_alphanumeric() || c == '_' {
                let end = text[k..]
                    .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .map_or(text.len(), |e| k + e);
                let word = &text[k..end];
                let pieces: Vec<&str> = if bare(k) {
                    vec![word]
                } else {
                    hypher::hyphenate_bounded(word, lang, before, after).collect()
                };
                let mut at = k;
                for (n, piece) in pieces.iter().enumerate() {
                    if n > 0 {
                        // as small as a break mark: no room, not drawn (a hyphen is drawn where
                        // the line breaks)
                        let at = out.text.len();
                        out.text.push('\u{ad}');
                        shys.push(at..out.text.len());
                    }
                    for (i, ch) in piece.char_indices() {
                        for m in &mut map[at + i..at + i + ch.len_utf8()] {
                            *m = out.text.len() + i;
                        }
                    }
                    out.text.push_str(piece);
                    at += piece.len();
                }
                k = end;
            } else {
                for m in &mut map[k..k + c.len_utf8()] {
                    *m = out.text.len();
                }
                out.text.push(c);
                k += c.len_utf8();
            }
        }
        map[text.len()] = out.text.len();
        out.spans = rich
            .spans
            .iter()
            .map(|(r, st)| (map[r.start]..map[r.end], st.clone()))
            .collect();
        for range in shys {
            out.spans.push((
                range,
                Style {
                    size: Some(text::BREAK_MARK_SIZE),
                    ..Default::default()
                },
            ));
        }
        out
    }

    /// Whether a code block has fewer lines than `code_breakable_min_lines`, and so isn't
    /// broken across pages.
    fn few_lines(&self, block: &Block) -> bool {
        if !matches!(block.name.as_str(), "listing" | "literal") {
            return false;
        }
        let Some(min) = self.num("code_breakable_min_lines") else {
            return false;
        };
        let Content::Inlines(inlines) = &block.content else {
            return false;
        };
        ((model::plain_text(inlines).matches('\n').count() + 1) as f32) < min
    }

    /// Whether something of a block is on this page when it starts `below` the cursor
    /// (`stop_if_first_page_empty`): it is laid out there, and what that changed is undone.
    fn starts_here(&mut self, block: &Block, below: f32) -> bool {
        if self.y + below > self.bottom() {
            return false;
        }
        let pages = self.pages.pages.clone();
        let (cursor, y) = (self.pages.cursor, self.y);
        let (footnotes, sections) = (self.footnotes.len(), self.sections.len());
        let (dests, block_pages) = (self.dests.clone(), self.block_pages.clone());
        let float_box = self.float_box;
        let next = (self.next_block, self.next_name.clone(), self.item_next);
        let open_tags = self.open_tags.clone();
        self.y += below;
        let before = self.pages.pages[cursor].ops.len();
        self.next_block = false;
        self.block(block);
        let here = self.pages.pages[cursor].ops.len() > before;
        self.pages.pages = pages;
        (self.pages.cursor, self.y) = (cursor, y);
        self.footnotes.truncate(footnotes);
        self.sections.truncate(sections);
        (self.dests, self.block_pages) = (dests, block_pages);
        self.float_box = float_box;
        (self.next_block, self.next_name, self.item_next) = next;
        self.open_tags = open_tags;
        here
    }

    /// The height of a block laid out from the top of a page, without its bottom margin
    /// (`dry_run`), if it fits on one page; what it changed is undone.
    fn measure_block(&mut self, block: &Block) -> Option<f32> {
        let pages = self.pages.pages.clone();
        let (cursor, y) = (self.pages.cursor, self.y);

        let (footnotes, sections) = (self.footnotes.len(), self.sections.len());
        let float_box = self.float_box;
        let (next_block, next_name, item_next) =
            (self.next_block, self.next_name.clone(), self.item_next);
        self.measuring = true;
        self.new_page();
        let start = self.pages.cursor;
        self.next_block = false;
        self.block(block);
        let height = (self.pages.cursor == start).then(|| self.y - self.margin[0]);
        self.measuring = false;
        self.pages.pages = pages;
        (self.pages.cursor, self.y) = (cursor, y);

        self.footnotes.truncate(footnotes);
        self.sections.truncate(sections);
        self.float_box = float_box;
        (self.next_block, self.next_name, self.item_next) = (next_block, next_name, item_next);
        height
    }

    /// Whether the lines of a block's text end with hard line breaks (`%hardbreaks`,
    /// `:hardbreaks-option:`).
    fn hardbreaks(&self, block: &Block) -> bool {
        // the document attributes where the block is
        let at = block.location.map_or(0, |l| l.0);
        let attr = |name: &str| self.parse.attributes.get(name, at).is_some();
        block.metadata.has_option("hardbreaks") || attr("hardbreaks-option") || attr("hardbreaks")
    }

    fn listing(&mut self, block: &Block) {
        // `theme_font :code` makes `code_line_height` the base line height
        let base = self.base("code", Some("codespan"));
        let Content::Inlines(inlines) = &block.content else {
            return;
        };
        let highlighted = self.highlight(block, inlines, &base);
        let rich = match &highlighted {
            Some((rich, _)) => rich.clone(),
            None => {
                let before = std::mem::replace(&mut self.keep_newlines, true);
                let rich = self.rich(inlines, &base);
                self.keep_newlines = before;
                rich
            }
        };
        let rich = expand_tabs(&rich);
        let padding = expand_box(self.theme.get("code_padding"), [11.0; 4]);
        let border_width = self.border_width("code").unwrap_or(0.75);
        let laid = self.lay_out(
            &rich,
            &Base {
                align: Alignment::Left,
                ..base
            },
            self.width - padding[1] - padding[3],
        );
        // `arrange_block`: the block starts on the next page unless its caption and its first
        // line fit on this one (the caption and the box don't count as content)
        let first = laid.lines.first().map_or(0.0, |l| l.fit);
        let gutter = if laid.lines.len() <= 1 {
            padding[2]
        } else {
            0.0
        };
        let caption = self.caption_height(block);
        // no less room than `code_orphans_min_height`
        let orphans = self
            .num("code_orphans_min_height")
            .filter(|_| laid.lines.len() > 1)
            .unwrap_or(0.0);
        self.ensure(caption + (padding[0] + first + gutter).max(orphans));
        self.block_title(block);
        let start = self.begin_box();
        self.y += padding[0];
        let x = self.x + padding[3];
        if rich.text.is_empty() {
            // no line: Prawn typesets nothing, and the box has the padding of the line metrics
            // (`typeset_text`'s initial gap and `padding_bottom`): the leading and the line gap
            let gap = laid.lines.first().map_or(0.0, |l| l.gap);
            self.y += (base.line_height - 1.0) * base.size + gap;
        } else {
            self.draw_text_above(&laid, x, padding[2]);
        }
        self.y += padding[2];
        let fill = match &highlighted {
            Some((_, Some(background))) => Some(*background),
            _ => self.color("code_background_color"),
        };
        let stroke = self
            .color("code_border_color")
            .or(self.color("base_border_color"))
            .filter(|_| border_width > 0.0)
            .map(|c| (c, border_width));
        let (x, w) = (self.x, self.width);
        let paint = self.block_paint("code", fill, stroke);
        self.end_box(start, x, w, paint);
        self.margin_bottom(self.block_margin());
    }

    /// A source block highlighted with giallo (`:source-highlighter: shiki`): its text with the
    /// colours of the tokens, the callouts after their lines; and the background of the
    /// highlighting theme if the document chose one (`shiki-theme`). `None` when it isn't
    /// highlighted.
    fn highlight(
        &mut self,
        block: &Block,
        inlines: &[Inline],
        base: &Base,
    ) -> Option<(Rich, Option<Rgb>)> {
        if !matches!(
            self.doc_attr("source-highlighter"),
            Some("shiki" | "giallo")
        ) {
            return None;
        }
        let source = match block.style.as_deref() {
            Some("source") => true,
            None => {
                block.metadata.attr("$2").is_some()
                    || (block
                        .delimiter
                        .as_deref()
                        .is_some_and(|d| d.starts_with('-'))
                        && self.doc_attr("source-language").is_some())
            }
            _ => false,
        };
        if !source {
            return None;
        }
        let lang = block
            .delimiter
            .as_deref()
            .and_then(|d| d.strip_prefix("```"))
            .map(|f| f.split(',').next().unwrap_or_default().trim().to_owned())
            .filter(|l| !l.is_empty())
            .or_else(|| block.metadata.attr("language").map(str::to_owned))
            .or_else(|| block.metadata.attr("$2").map(str::to_owned))
            .or_else(|| self.doc_attr("source-language").map(str::to_owned));
        // the lines, and the callouts at the end of each
        let mut lines: Vec<(String, Vec<&Inline>)> = vec![(String::new(), Vec::new())];
        for inline in inlines {
            match inline {
                Inline::Text {
                    value, raw: false, ..
                } => {
                    let value = asciidocrs_parser::subs::unmark(value);
                    for (k, part) in value.split('\n').enumerate() {
                        if k > 0 {
                            lines.push((String::new(), Vec::new()));
                        }
                        lines.last_mut()?.0.push_str(part);
                    }
                }
                Inline::Callout { .. } => lines.last_mut()?.1.push(inline),
                _ => return None,
            }
        }
        if self.highlighter.is_none() {
            let loaded =
                asciidocrs_html::highlight::Highlighter::for_document(|name| self.doc_attr(name));
            self.highlighter = Some(loaded.map(|(highlighter, themes, warnings)| {
                for warning in warnings {
                    eprintln!("asciidocrs-pdf: WARNING: {warning}");
                }
                (highlighter, themes)
            }));
        }
        let chosen = self.doc_attr("shiki-theme").is_some();
        let (highlighter, themes) = self.highlighter.as_ref()?.as_ref()?;
        let code: Vec<&str> = lines.iter().map(|(l, _)| l.as_str()).collect();
        let tokens = highlighter.tokens(&code.join("\n"), lang.as_deref(), &themes.light)?;
        let mut rich = Rich::default();
        for (k, ((_, callouts), line)) in lines.iter().zip(&tokens.lines).enumerate() {
            if k > 0 {
                rich.push("\n", None);
            }
            for token in line {
                rich.push(
                    &token.text,
                    Some(Style {
                        color: Some(token.color),
                        bold: token.bold.then_some(true),
                        italic: token.italic.then_some(true),
                        underline: token.underline,
                        ..Default::default()
                    }),
                );
            }
            for callout in callouts {
                if let Inline::Callout { number, .. } = callout {
                    rich.push(" ", None);
                    let style = Style {
                        family: self.str("conum_font_family").map(str::to_owned),
                        color: self.color("conum_font_color"),
                        ..Default::default()
                    };
                    rich.push(&circled(number.parse().unwrap_or(0)), Some(style));
                }
            }
        }
        let _ = base;
        let background = chosen.then_some(tokens.background);
        Some((rich, background))
    }

    /// An example or sidebar: a box with padding around the content.
    fn boxed(&mut self, block: &Block, category: &str) {
        let padding = expand_box(
            self.theme.get(&format!("{category}_padding")),
            [12.0, 12.0, 12.0, 12.0],
        );
        // the first line, with the bottom padding when it is also the last (`bottom_gutter`)
        let line = self.base_line()
            + if self.one_line(block, self.width - padding[1] - padding[3]) {
                padding[2]
            } else {
                0.0
            };
        if category == "example" {
            let first = match &block.content {
                Content::Blocks(blocks) => {
                    let width = self.width;
                    self.width -= padding[1] + padding[3];
                    let first = self.first_content(blocks).max(line);
                    self.width = width;
                    first
                }
                _ => line,
            };
            self.keep_caption(block, padding[0] + first);
            self.block_title(block);
        } else {
            self.ensure(padding[0] + line);
        }
        let border_width = self.border_width(category).unwrap_or(0.5);
        let start = self.begin_box();
        self.y += padding[0];
        let (x, width) = (self.x, self.width);
        self.x += padding[3];
        self.width -= padding[1] + padding[3];
        if category == "sidebar"
            && let Some(title) = &block.title
        {
            let mut base = self.base("sidebar_title", Some("heading_h4"));
            base.align = alignment(
                self.str("sidebar_title_text_align")
                    .or(self.str("heading_text_align")),
            );
            // `convert_sidebar`: in the heading line height
            base.line_height = self.num("heading_line_height").unwrap_or(base.line_height);
            let rich = self.rich(title, &base);
            self.text(&rich, &base, 0.0);
            self.space(self.num("heading_margin_bottom").unwrap_or(10.0));
        }
        self.padded_content(block, padding[2]);
        self.y += padding[2];
        self.x = x;
        self.width = width;
        let fill = self
            .color(&format!("{category}_background_color"))
            .filter(|c| *c != [255, 255, 255]);
        let stroke = self
            .color(&format!("{category}_border_color"))
            .or(self.color("base_border_color"))
            .filter(|_| border_width > 0.0)
            .map(|c| (c, border_width));
        let paint = self.block_paint(category, fill, stroke);
        self.end_box(start, x, width, paint);
        self.margin_bottom(self.block_margin());
    }

    fn quote(&mut self, block: &Block) {
        // `verse_*` for a verse, `quote_*` for a quote
        let category = if block.name == "verse" {
            "verse"
        } else {
            "quote"
        };
        let padding = expand_box(
            self.theme.get(&format!("{category}_padding")),
            [3.0, 12.0, 3.0, 14.0],
        );
        let line = self.base_line();
        self.keep_caption(block, padding[0] + line);
        self.block_title(block);
        let left_width = self
            .num(&format!("{category}_border_left_width"))
            .unwrap_or(4.0);
        let border_color = self
            .color(&format!("{category}_border_color"))
            .or(self.color("base_border_color"))
            .unwrap_or([238, 238, 238]);
        let start = self.begin_box();
        self.y += padding[0];
        let (x, width) = (self.x, self.width);
        self.x += padding[3];
        self.width -= padding[1] + padding[3];
        let mut base = self.base(category, Some("quote"));
        if block.name == "verse" {
            base.align = Alignment::Left;
        }
        let keep = block.name == "verse" || self.hardbreaks(block);
        let before = std::mem::replace(&mut self.keep_newlines, keep);
        match &block.content {
            Content::Inlines(inlines) => {
                let rich = self.rich(inlines, &base);
                let rich = if block.name == "verse" {
                    expand_tabs(&rich)
                } else {
                    rich
                };
                self.text(&rich, &base, 0.0);
            }
            Content::Blocks(blocks) => {
                let outer = (self.next_block, self.item_next);
                let inherited = self.inherited.replace(base.clone());
                for (k, child) in blocks.iter().enumerate() {
                    self.next_block = k + 1 < blocks.len();
                    self.item_next = None;
                    if child.name == "paragraph"
                        && let Content::Inlines(inlines) = &child.content
                    {
                        let rich = self.rich(inlines, &base);
                        self.text(&rich, &base, 0.0);
                        self.margin_bottom(self.prose_margin());
                    } else {
                        self.block(child);
                    }
                }
                (self.next_block, self.item_next) = outer;
                self.inherited = inherited;
            }
            _ => {}
        }
        self.keep_newlines = before;
        let has = |name: &str| block.metadata.attr(name).is_some();
        if has("attribution") || has("citetitle") {
            let cite = self.base(&format!("{category}_cite"), Some("quote_cite"));
            // `— attribution, citetitle`: substituted if single-quoted, else as written
            let mut rich = Rich::plain("\u{2014} ");
            let mut first = true;
            for name in ["attribution", "citetitle"] {
                let part = match block.metadata.inline(name) {
                    Some(inlines) => self.rich(inlines, &cite),
                    None => match block.metadata.attr(name) {
                        Some(text) => Rich::plain(text),
                        None => continue,
                    },
                };
                if !first {
                    rich.push(", ", None);
                }
                first = false;
                append(&mut rich, &part);
            }
            // a block margin above it (`convert_quote_or_verse`)
            self.space(self.block_margin());
            self.text(&rich, &cite, 0.0);
        }
        self.y += padding[2];
        self.x = x;
        self.width = width;
        // a rule on the left (`<category>_border_left_width`), else a border all round
        let fill = self.color(&format!("{category}_background_color"));
        let paint = if left_width > 0.0 {
            BoxPaint {
                left_rule: Some((border_color, left_width)),
                ..self.block_paint(category, fill, None)
            }
        } else {
            let border_width = self.border_width(category).unwrap_or(0.0);
            let border = (border_width > 0.0).then_some((border_color, border_width));
            self.block_paint(category, fill, border)
        };
        self.end_box(start, x, width, paint);
        self.margin_bottom(self.block_margin());
    }

    /// `convert_admonition`: the label in a column on the left, centred on the content, a rule
    /// after it, then the content; with the padding of the theme around each.
    fn admonition(&mut self, block: &Block) {
        let name = block.variant.as_deref().unwrap_or("note");
        let label = block
            .caption
            .clone()
            .or_else(|| self.doc_attr(&format!("{name}-caption")).map(str::to_owned))
            .unwrap_or_else(|| name.to_uppercase());
        let label = match self.str("admonition_label_text_transform") {
            Some("uppercase") => label.to_uppercase(),
            Some("lowercase") => label.to_lowercase(),
            _ => label,
        };
        let mut label_base = self.base("admonition_label", None);
        label_base.align = Alignment::Left;
        label_base.line_height = 1.0;
        let cpad = expand_box(self.theme.get("admonition_padding"), [4.0, 12.0, 4.0, 12.0]);
        let lpad = match self.theme.get("admonition_label_padding") {
            Some(v) => expand_box(Some(v), cpad),
            None => cpad,
        };
        // the label's width (`rendered_width_of_string`), at least `admonition_label_min_width`
        let natural = self
            .lay_out(&Rich::plain(&label), &label_base, self.width)
            .lines
            .iter()
            .flat_map(|l| l.runs.iter().map(|r| r.x + r.width))
            .fold(0.0, f32::max);
        // under `:icons: font`, an icon (`admonition_icon_data`): its column `size` wide, the
        // icon `scale` of that
        let icon = self.admonition_icon(block, name);
        let label_width = match &icon {
            Some(icon) => icon.width,
            None => natural,
        }
        .max(self.num("admonition_label_min_width").unwrap_or(0.0));
        label_base.align = match self.str("admonition_label_text_align") {
            Some("left") => Alignment::Left,
            Some("right") => Alignment::Right,
            _ => Alignment::Center,
        };
        let label_laid = self.lay_out(&Rich::plain(&label), &label_base, label_width);
        let rule_color = self
            .color("admonition_column_rule_color")
            .or(self.color("base_border_color"))
            .unwrap_or([238, 238, 238]);
        let rule_width = self.num("admonition_column_rule_width").unwrap_or(0.0);
        self.ensure(label_laid.height() + cpad[0] + cpad[2]);
        let start = self.begin_box();
        let (x, width) = (self.x, self.width);
        let label_x = x + lpad[3];
        let rule_x = label_x + label_width + lpad[1];
        self.x = rule_x + cpad[3];
        self.width = x + width - cpad[1] - self.x;
        self.y += cpad[0];
        // the title as a caption, without the label (`ink_caption ... labeled: false`)
        self.caption(block, false, false);
        self.padded_content(block, cpad[2]);
        self.y += cpad[2];
        self.x = x;
        self.width = width;
        // its background and border, if the theme gives them
        let fill = self.color("admonition_background_color");
        let border_width = self.border_width("admonition").unwrap_or(0.0);
        let border = (border_width > 0.0).then(|| {
            let color = self
                .color("admonition_border_color")
                .or(self.color("base_border_color"))
                .unwrap_or([238, 238, 238]);
            (color, border_width)
        });
        let paint = self.block_paint("admonition", fill, border);
        self.end_box(start, x, width, paint);
        // the label, centred on the block (on its first page)
        let first_bottom = if self.pages.cursor == start.page {
            self.y
        } else {
            self.bottom()
        };
        let mut label_ops = crate::page::Pages::new(self.pages.width, self.pages.height);
        if let Some((AdmonitionIcon { size, .. }, (data, ratio))) =
            icon.as_ref().and_then(|i| Some((i, i.image.as_ref()?)))
        {
            // as wide as the icon, no higher than the block, centred on it
            let label_height = first_bottom - start.y;
            let (mut w, mut h) = (*size, size * ratio);
            if h > label_height {
                w *= label_height / h;
                h = label_height;
            }
            let left = match label_base.align {
                Alignment::Left => 0.0,
                Alignment::Right => label_width - w,
                _ => (label_width - w) / 2.0,
            };
            label_ops.push(Op::Image {
                x: label_x + left,
                y: start.y + (label_height - h) / 2.0,
                w,
                h,
                data: data.clone(),
            });
        } else if let Some(icon) = &icon {
            // `fit_icon_to_bounds`: no larger than the block, and smaller when the font is
            // taller than its size; then centred
            let label_height = first_bottom - start.y;
            let preferred = icon.size.min(label_height);
            let mut base = Base {
                family: icon.set.to_owned(),
                size: preferred,
                color: icon.color,
                bold: false,
                italic: false,
                line_height: 1.0,
                align: Alignment::Start,
                normalize: false,
                own_styles: false,
            };
            let laid = self.lay_out(&Rich::plain(&icon.glyph.to_string()), &base, f32::MAX);
            let rendered = laid
                .lines
                .first()
                .and_then(|l| l.runs.first())
                .map(|run| {
                    let m = self.fonts.metrics(&run.font);
                    (m.ascender - m.descender) * preferred
                })
                .unwrap_or(preferred);
            let laid = if rendered > preferred {
                base.size = preferred / rendered * preferred;
                self.lay_out(&Rich::plain(&icon.glyph.to_string()), &base, f32::MAX)
            } else {
                laid
            };
            let advance: f32 = laid
                .lines
                .first()
                .map_or(0.0, |l| l.runs.iter().map(|r| r.width).sum());
            let top = start.y + ((label_height - preferred) / 2.0).max(0.0) - laid.box_offset();
            if !laid.lines.is_empty() {
                label_ops.draw_line(&laid, 0, label_x + (label_width - advance) / 2.0, top);
            }
        } else {
            let label_y = start.y + ((first_bottom - start.y) - label_laid.height()).max(0.0) / 2.0;
            for k in 0..label_laid.lines.len() {
                let top = label_y + label_laid.lines[..k].iter().map(|l| l.height).sum::<f32>();
                label_ops.draw_line(&label_laid, k, label_x, top);
            }
        }
        let ops = std::mem::take(&mut label_ops.pages[0].ops);
        self.pages.pages[start.page].ops.extend(ops);
        // the rule, on each page the block spans
        if rule_width > 0.0 {
            for page in start.page..=self.pages.cursor {
                let top = if page == start.page {
                    start.y
                } else {
                    self.margin[0]
                };
                let bottom = if page == self.pages.cursor {
                    self.y
                } else {
                    self.bottom()
                };
                let style = LineStyle::from_name(self.str("admonition_column_rule_style"));
                self.pages.pages[page].ops.extend(rule(
                    (rule_x, top, rule_x, bottom),
                    rule_color,
                    rule_width,
                    style,
                ));
            }
        }
        self.margin_bottom(self.block_margin());
    }

    /// The icon of an admonition under `:icons: font` (`admonition_icon_data`): the theme's
    /// `admonition_icon_<type>` (`name`, `stroke_color`, `size`, `scale`) over asciidoctor-pdf's
    /// `AdmonitionIcons`. `None` without font icons, or with an `icon` of the block's own.
    fn admonition_icon(&self, block: &Block, name: &str) -> Option<AdmonitionIcon> {
        let icons = self.attr_here("icons")?;
        let own = block.metadata.attr("icon");
        let image = if icons != "font" || own.is_some() {
            Some(self.admonition_image(own, name)?)
        } else {
            None
        };
        let (default, color) = match name {
            "caution" => ("fas-fire", [0xBF, 0x34, 0x00]),
            "important" => ("fas-exclamation-circle", [0xBF, 0x00, 0x00]),
            "tip" => ("far-lightbulb", [0x11, 0x11, 0x11]),
            "warning" => ("fas-exclamation-triangle", [0xBF, 0x69, 0x00]),
            _ => ("fas-info-circle", [0x19, 0x40, 0x7C]),
        };
        let theme = match self.theme.get(&format!("admonition_icon_{name}")) {
            Some(Value::Map(map)) => Some(map),
            _ => None,
        };
        let get = |key: &str| theme.and_then(|m| m.get(key));
        let icon_name = get("name").and_then(Value::as_str).unwrap_or(default);
        // a name without a set is one of Font Awesome 4 (`fa-`)
        let (set, glyph) = crate::icons::prefixed(icon_name)
            .or_else(|| {
                let bare = icon_name.strip_prefix("fa-").unwrap_or(icon_name);
                crate::icons::resolve(bare, None, None)
            })
            .or_else(|| crate::icons::prefixed("fas-info-circle"))?;
        let color = match get("stroke_color") {
            Some(Value::Color(c)) => to_rgb(c).unwrap_or(color),
            _ => color,
        };
        let size = if image.is_some() { "width" } else { "size" };
        let width = get(size).and_then(Value::as_f64).unwrap_or(36.0) as f32;
        let scale = get("scale").and_then(Value::as_f64).unwrap_or(2.0 / 3.0) as f32;
        Some(AdmonitionIcon {
            set,
            glyph,
            color,
            image,
            width,
            size: width * scale,
        })
    }

    /// The image of an admonition's icon (`get_icon_image_path`): the block's own (`own`), or
    /// the one of its type, in `iconsdir`; and its height for a width of 1. `None` with a
    /// warning when it can't be read: the label is shown.
    fn admonition_image(&self, own: Option<&str>, name: &str) -> Option<(Rc<Vec<u8>>, f32)> {
        let target = match own {
            Some(own) if std::path::Path::new(own).extension().is_some() => own.to_owned(),
            own => self.icon_target(own.unwrap_or(name)),
        };
        let size = |data: &[u8]| {
            if crate::page::is_svg(data) {
                crate::page::svg_size(data, (self.width, self.bottom()), None)
                    .map(|(w, h, _)| (w, h))
            } else {
                crate::page::image_size(data).map(|(w, h)| (w as f32, h as f32))
            }
        };
        let found = self
            .read_image(&target, Some(&self.icons_dir()))
            .and_then(|data| {
                let (w, h) = size(&data)?;
                (w > 0.0).then_some((data, h / w))
            });
        if found.is_none() {
            let what = match own {
                Some(_) => String::new(),
                None => format!(" for {}", name.to_uppercase()),
            };
            eprintln!(
                "asciidocrs-pdf: WARNING: admonition icon image{what} not found or not readable: {target}"
            );
        }
        found
    }

    /// The file of an image icon: its name with `icontype` (`png`).
    fn icon_target(&self, name: &str) -> String {
        format!("{name}.{}", self.doc_attr("icontype").unwrap_or("png"))
    }

    /// `iconsdir`, by default `icons` in `imagesdir`.
    fn icons_dir(&self) -> String {
        match self.doc_attr("iconsdir") {
            Some(dir) => dir.to_owned(),
            None => match self.doc_attr("imagesdir").unwrap_or_default() {
                "" => "./images/icons".to_owned(),
                dir => format!("{dir}/icons"),
            },
        }
    }

    /// `convert_pass`: the content as it is, in the code font and the base font's colour,
    /// without a box.
    fn pass_block(&mut self, block: &Block) {
        let Content::Inlines(inlines) = &block.content else {
            return;
        };
        let mut base = self.base("code", Some("codespan"));
        base.color = self.color("base_font_color").unwrap_or(base.color);
        base.align = Alignment::Left;
        // as it is: the formatter doesn't read its markup
        let text = asciidocrs_parser::subs::unmark(&model::plain_text(inlines));
        self.text(&expand_tabs(&Rich::plain(&text)), &base, 0.0);
        self.margin_bottom(self.block_margin());
    }

    fn thematic_break(&mut self) {
        let padding = expand_box(
            self.theme.get("thematic_break_padding"),
            [6.0, 0.0, 6.0, 0.0],
        );
        let color = self
            .color("thematic_break_border_color")
            .unwrap_or([238, 238, 238]);
        let width = self.num("thematic_break_border_width").unwrap_or(0.5);
        self.ensure(padding[0] + padding[2] + width);
        self.y += padding[0];
        let style = LineStyle::from_name(self.str("thematic_break_border_style"));
        for op in rule(
            (self.x, self.y, self.x + self.width, self.y),
            color,
            width,
            style,
        ) {
            self.pages.push(op);
        }
        self.y += padding[2];
        self.margin_bottom(self.block_margin());
    }

    /// The alignment of a block image (`convert_image`): its `float` (left or right), its
    /// `align`, its last role that is an alignment, the theme's `image_align`.
    fn image_alignment<'b>(&'b self, block: &'b Block) -> &'b str {
        const ALIGNMENTS: [&str; 3] = ["left", "center", "right"];
        if let Some(float) = block
            .metadata
            .attr("float")
            .filter(|f| matches!(*f, "left" | "right"))
        {
            return float;
        }
        if let Some(align) = block.metadata.attr("align") {
            return if ALIGNMENTS.contains(&align) {
                align
            } else {
                "left"
            };
        }
        if let Some(role) = block
            .metadata
            .roles
            .iter()
            .rev()
            .find(|r| ALIGNMENTS.contains(&r.as_str()))
        {
            return role;
        }
        self.str("image_align").unwrap_or("left")
    }

    /// The size of an image in a container (`resolve_image_options` and Prawn's `image`): by its
    /// `fit` (`none`: its explicit or own width; `scale-down`: within the container only when
    /// larger; `cover`: covering it; `fill`: it, an SVG contained; `contain`), else its explicit
    /// width, else contained.
    fn fit_image<'v>(
        &self,
        data: &[u8],
        attr: &dyn Fn(&str) -> Option<&'v str>,
        (cw, ch): (f32, f32),
    ) -> Option<(f32, f32)> {
        let svg = crate::page::is_svg(data);
        let (iw, ih) = if svg {
            crate::page::svg_size(data, (cw, ch), None).map(|(w, h, _)| (w, h))?
        } else {
            crate::page::image_size(data).map(|(w, h)| (w as f32 * 0.75, h as f32 * 0.75))?
        };
        let ratio = ih / iw.max(0.001);
        let contain = || {
            let w = cw.min(ch / ratio);
            (w, w * ratio)
        };
        let width = |w: f32| (w, w * ratio);
        let explicit = || match self.explicit_width_of(attr, cw, false) {
            Some(ExplicitWidth::Pt(w)) => Some(w),
            Some(ExplicitWidth::Scale(s)) => Some(iw * s),
            None => None,
        };
        Some(match attr("fit") {
            Some("none") => width(explicit().unwrap_or(iw)),
            Some("scale-down") => match explicit() {
                Some(w) if w > cw || w * ratio > ch => contain(),
                Some(w) => width(w),
                None if iw > cw || ih > ch => contain(),
                None => (iw, ih),
            },
            Some("cover") => {
                if cw * ratio < ch {
                    (ch / ratio, ch)
                } else {
                    width(cw)
                }
            }
            Some("fill") if !svg => (cw, ch),
            Some(_) => contain(),
            None => explicit().map_or_else(contain, width),
        })
    }

    /// The width a block image is given (`resolve_explicit_width` with the theme's fallback).
    fn explicit_width(&self, block: &Block, bounds: f32) -> Option<ExplicitWidth> {
        self.explicit_width_of(&|n| block.metadata.attr(n), bounds, true)
    }

    /// The width an image is given (`resolve_explicit_width`): `pdfwidth` (`%` of `bounds`,
    /// `iw` a scale of its own width, `vw` of the page's), `scale`, `scaledwidth`, the theme's
    /// `image_width` (with `fallback`), else `width` (pixels, or `%`; at most `bounds`).
    fn explicit_width_of<'v>(
        &self,
        attr: &dyn Fn(&str) -> Option<&'v str>,
        bounds: f32,
        fallback: bool,
    ) -> Option<ExplicitWidth> {
        let pct = |v: &str| {
            v.strip_suffix('%')
                .and_then(|p| p.trim().parse::<f32>().ok())
        };
        let lead = |v: &str| -> f32 {
            let end = v
                .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
                .unwrap_or(v.len());
            v[..end].parse().unwrap_or(0.0)
        };
        if let Some(w) = attr("pdfwidth") {
            return Some(if let Some(p) = pct(w) {
                ExplicitWidth::Pt(p / 100.0 * bounds)
            } else if let Some(iw) = w.strip_suffix("iw") {
                ExplicitWidth::Scale(lead(iw) / 100.0)
            } else if let Some(vw) = w.strip_suffix("vw") {
                ExplicitWidth::Pt(self.pages.width * lead(vw) / 100.0)
            } else {
                ExplicitWidth::Pt(self.measure(Some(w)).unwrap_or(0.0))
            });
        }
        if let Some(scale) = attr("scale") {
            return Some(ExplicitWidth::Scale(lead(scale) / 100.0));
        }
        if let Some(w) = attr("scaledwidth") {
            return Some(match pct(w) {
                Some(p) => ExplicitWidth::Pt(p / 100.0 * bounds),
                None => ExplicitWidth::Pt(self.measure(Some(w)).unwrap_or(0.0)),
            });
        }
        if let Some(w) = self.theme.get("image_width").filter(|_| fallback) {
            return Some(match w {
                Value::Str(v) if v.ends_with('%') => {
                    ExplicitWidth::Pt(pct(v).unwrap_or(100.0) / 100.0 * bounds)
                }
                Value::Str(v) if v.ends_with("vw") => {
                    ExplicitWidth::Pt(self.pages.width * lead(v) / 100.0)
                }
                Value::Str(v) => ExplicitWidth::Pt(self.measure(Some(v)).unwrap_or(0.0)),
                v => ExplicitWidth::Pt(v.as_f64().unwrap_or(0.0) as f32),
            });
        }
        let w = attr("width")?;
        let width = match pct(w) {
            Some(p) => p / 100.0 * bounds,
            None if !w.is_empty() && w.chars().all(|c| c.is_ascii_digit()) => {
                w.parse::<f32>().ok()? * 0.75
            }
            None => return None,
        };
        Some(ExplicitWidth::Pt(width.min(bounds)))
    }

    /// The size an image is drawn at (`convert_image`) in a column `available` wide: a raster
    /// image at its explicit width, else its own (pixels at 96 dpi) within the column; an SVG
    /// as prawn-svg sizes it, to its explicit width or scaled, within the column when it gives
    /// its width.
    fn image_size(&self, block: &Block, data: &[u8], available: f32) -> Option<(f32, f32)> {
        let explicit = self.explicit_width(block, available);
        if crate::page::is_svg(data) {
            let requested = match explicit {
                Some(ExplicitWidth::Pt(w)) => Some(w),
                _ => None,
            };
            let container = (available, self.bottom() - self.margin[0]);
            let (mut w, mut h, has_width) = crate::page::svg_size(data, container, requested)?;
            if let Some(ExplicitWidth::Scale(scale)) = explicit {
                let to = (w * scale).min(available);
                h *= to / w;
                w = to;
            } else if requested.is_none() && has_width && w > available {
                h *= available / w;
                w = available;
            }
            return Some((w, h));
        }
        let (px_w, px_h) = crate::page::image_size(data)?;
        let actual = px_w as f32 * 0.75;
        let width = match explicit {
            Some(ExplicitWidth::Pt(w)) => w,
            Some(ExplicitWidth::Scale(scale)) => actual * scale,
            None => available.min(actual),
        };
        Some((width, width * px_h as f32 / px_w.max(1) as f32))
    }

    /// What of `blocks` must fit on a page with the caption of the block they are in
    /// (`arrange_block`, which starts that block on the next page when nothing of its content
    /// would be on this one): an image with its caption, or else a line.
    fn first_content(&mut self, blocks: &[Block]) -> f32 {
        let line = self.base_line();
        let Some(first) = blocks.first().filter(|b| b.name == "image") else {
            return line;
        };
        let target = first.target.as_deref().unwrap_or_default();
        let Some((_, image_height)) = self
            .read_image(target, first.metadata.attr("imagesdir"))
            .and_then(|d| self.image_size(first, &d, self.width))
        else {
            return line;
        };
        let caption = if first.title.is_some() {
            self.caption_height(first)
        } else {
            0.0
        };
        let height = image_height + caption;
        // one taller than a page is shrunk to what is left of it
        if height > self.bottom() - self.margin[0] {
            line
        } else {
            height
        }
    }

    /// `image::file.pdf[page=2]`, `[pages=1;3..5]`: the pages of a PDF file, in place of the
    /// block, each a page of its own (`import_page`); the first takes the current page if there
    /// is nothing on it.
    fn pdf_pages(&mut self, block: &Block, data: &Rc<Vec<u8>>) {
        let number = |n: &str| usize::try_from(asciidocrs_html::html5::ruby_to_i(n)).unwrap_or(0);
        let numbers: Vec<usize> = match block.metadata.attr("pages") {
            Some(pages) => pages
                .split(if pages.contains(',') { ',' } else { ';' })
                .flat_map(|entry| match entry.split_once("..") {
                    Some((from, to)) => number(from).max(1)..=number(to).max(1),
                    None => number(entry)..=number(entry),
                })
                .collect(),
            None => vec![block.metadata.attr("page").map_or(1, number).max(1)],
        };
        let mut first = true;
        for number in numbers {
            if !self.pages.current().ops.is_empty() || self.pages.current().import.is_some() {
                self.new_page();
            }
            if !self.import_page(data, number) {
                eprintln!(
                    "asciidocrs-pdf: WARNING: {}: no page {number}, or it can't be read",
                    block.target.as_deref().unwrap_or_default()
                );
                continue;
            }
            if std::mem::take(&mut first)
                && let Some(id) = &block.id
            {
                self.dests.insert(id.clone(), (self.pages.cursor, 0.0));
            }
            self.new_page();
        }
    }

    fn image(&mut self, block: &Block) {
        let target = block.target.as_deref().unwrap_or_default();
        let data = self.read_image(target, block.metadata.attr("imagesdir"));
        if let Some(data) = data.as_ref().filter(|d| crate::page::is_pdf(d)) {
            self.pdf_pages(block, data);
            return;
        }
        let size = data
            .as_ref()
            .and_then(|d| self.image_size(block, d, self.width));
        let (Some(data), Some((width, height))) = (data, size) else {
            // an image that can't be read (or isn't raster) shows its alt text and its target
            // (`on_image_error`: `image_alt_content`, by default
            // `%{link}[%{alt}]%{/link} | <em>%{target}</em>`)
            let alt = block.metadata.attr("alt").unwrap_or_default();
            let mut base = self.base("image_alt", None);
            base.align = alignment(Some(self.image_alignment(block)));
            let mut rich = Rich::default();
            match self.str("image_alt_content").map(str::to_owned) {
                Some(content) if content.is_empty() => {}
                Some(content) => {
                    let text = content
                        .replace("%{alt}", alt)
                        .replace("%{target}", target)
                        .replace("%{link}", "")
                        .replace("%{/link}", "");
                    rich.push(&text, None);
                }
                None => {
                    let link = block.metadata.attr("link").map(Rc::from);
                    rich.push(
                        &format!("[{alt}]"),
                        link.map(|link| Style {
                            link: Some(link),
                            color: self.color("link_font_color"),
                            ..Default::default()
                        }),
                    );
                    rich.push(" | ", None);
                    rich.push(
                        target,
                        Some(Style {
                            italic: Some(true),
                            ..Default::default()
                        }),
                    );
                }
            }
            if !rich.text.is_empty() {
                self.text(&rich, &base, 0.0);
            }
            if block.title.is_some() {
                self.bottom_caption(block);
            }
            self.margin_bottom(self.block_margin());
            return;
        };
        let (mut width, mut height) = (width, height);
        let ratio = height / width.max(0.001);
        // the image and its caption (`convert_image`): on the next page unless they fit, and
        // no taller than a page
        let caption = if block.title.is_some() {
            self.caption_height(block)
        } else {
            0.0
        };
        if !self.pinned {
            self.ensure(height + caption);
        }
        let available = self.bottom() - self.y - caption;
        if height > available {
            height = available;
            width = height / ratio;
        }
        let align = self.image_alignment(block);
        let x = match align {
            "center" => self.x + (self.width - width) / 2.0,
            "right" => self.x + self.width - width,
            _ => self.x,
        };
        self.pages.push(Op::Image {
            x,
            y: self.y,
            w: width,
            h: height,
            data,
        });
        if let Some(link) = block.metadata.attr("link") {
            self.pages.push(Op::Link {
                x,
                y: self.y,
                w: width,
                h: height,
                uri: Rc::from(link),
            });
        }
        let top = self.y;
        self.y += height;
        if block.title.is_some() {
            self.bottom_caption(block);
        }
        // a floated image narrower than the column, before a paragraph: the paragraph goes
        // beside it (`init_float_box`), from its top
        let float = block
            .metadata
            .attr("float")
            .filter(|f| matches!(*f, "left" | "right"));
        if let Some(float) = float
            && self.next_name.as_deref() == Some("paragraph")
            && width < self.width
        {
            let gap = match self.theme.get("image_float_gap") {
                Some(Value::Array(items)) => (
                    items.first().and_then(Value::as_f64).unwrap_or(12.0) as f32,
                    items.get(1).and_then(Value::as_f64).unwrap_or(6.0) as f32,
                ),
                Some(v) => {
                    let g = v.as_f64().unwrap_or(12.0) as f32;
                    (g, g)
                }
                None => (12.0, 6.0),
            };
            let float_width = width + gap.0;
            let float_height = self.y - top + gap.1;
            let height = (self.bottom() - top).min(float_height);
            self.float_box = Some(FloatBox {
                page: self.pages.cursor,
                bottom: top + height,
                left: if float == "right" {
                    self.x
                } else {
                    self.x + float_width
                },
                width: self.width - float_width,
                gap: gap.1,
            });
            self.y = top;
            return;
        }
        if !self.pinned {
            self.margin_bottom(self.block_margin());
        }
    }

    /// `ink_paragraph_in_float_box`: the lines of a paragraph beside a floated image while they
    /// fit there, the rest below it in the whole column.
    /// An embed (`embed::url[]`, or with `embed-links` a paragraph that is only a URL), which
    /// a PDF can't play or run: a card in a box, the site, the title (a link), the
    /// description and the URL, from what the HTML converter would embed. Whether it is one.
    fn embed(&mut self, block: &Block) -> bool {
        use asciidocrs_html::embed::{Card, Embed};
        let Some((start, end)) = block.location else {
            return false;
        };
        let Some(source) = self.parse.source.get(start..end) else {
            return false;
        };
        let links = self.doc_attr("embed-links").is_some();
        let Some((url, attrs)) = asciidocrs_html::embed::of_paragraph(source, links) else {
            return false;
        };
        let (want, link_only, list) = asciidocrs_html::embed::options(&attrs);
        let (embed, warning) = if link_only {
            (Embed::Link, None)
        } else {
            if self.embeds.is_none() {
                let resolver =
                    asciidocrs_html::embed::resolver(|name| self.doc_attr(name).map(str::to_owned));
                self.embeds = Some(resolver);
            }
            self.embeds
                .as_ref()
                .map_or((Embed::Link, None), |r| r.resolve(&url, want))
        };
        if let Some(warning) = warning {
            eprintln!("asciidocrs-pdf: WARNING: {warning}");
        }
        let provider = |name: &str| {
            let mut chars = name.chars();
            chars
                .next()
                .map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
        };
        let mut card = match embed {
            Embed::Card(card) => card,
            Embed::Video { provider: p, .. } => Card {
                site: Some(provider(if p == "youtube" { "YouTube" } else { p })),
                title: Some("Video".to_owned()),
                ..Card::default()
            },
            Embed::Html {
                provider: p,
                html,
                author,
            } => Card {
                site: Some(match p.as_str() {
                    "x" | "twitter" => "X".to_owned(),
                    other => provider(other),
                }),
                title: author,
                description: asciidocrs_html::embed::first_paragraph_text(&html),
                ..Card::default()
            },
            Embed::Photo { title, .. } => Card {
                title,
                ..Card::default()
            },
            Embed::Link => Card::default(),
        };
        if let Some(t) = list.get("title") {
            card.title = Some(t.to_owned());
        }
        if let Some(d) = list.get("description") {
            card.description = Some(d.to_owned());
        }
        self.block_title(block);
        let mut base = self.base("base", None);
        base.align = Alignment::Left;
        let link: Rc<str> = Rc::from(url.as_str());
        let link_style = Style {
            link: Some(link.clone()),
            color: self.color("link_font_color"),
            ..Style::default()
        };
        let mut rich = Rich::default();
        let line = |rich: &mut Rich, text: &str, style: Style| {
            if !rich.text.is_empty() {
                rich.push("\n", None);
            }
            rich.push(text, Some(style));
        };
        let small = Style {
            size: Some(base.size * 0.8),
            color: Some([94, 94, 94]),
            ..Style::default()
        };
        if let Some(site) = &card.site {
            line(&mut rich, &site.to_uppercase(), small.clone());
        }
        if let Some(title) = &card.title {
            line(
                &mut rich,
                title,
                Style {
                    bold: Some(true),
                    ..link_style.clone()
                },
            );
        }
        if let Some(description) = &card.description {
            line(&mut rich, description, Style::default());
        }
        line(
            &mut rich,
            &url,
            Style {
                size: Some(base.size * 0.8),
                ..link_style
            },
        );
        let padding = 8.0;
        let laid = self.lay_out(&rich, &base, self.width - 2.0 * padding);
        self.ensure(laid.lines.first().map_or(0.0, |l| l.fit) + 2.0 * padding);
        let start = self.begin_box();
        self.y += padding;
        let (x, width) = (self.x, self.width);
        self.draw_text_above(&laid, x + padding, padding);
        self.y += padding;
        let border = self.color("base_border_color").unwrap_or([221, 221, 221]);
        let paint = BoxPaint {
            stroke: Some((border, 0.5)),
            radius: 3.0,
            ..BoxPaint::default()
        };
        self.end_box(start, x, width, paint);
        self.margin_bottom(self.block_margin());
        true
    }

    fn paragraph_in_float_box(&mut self, rich: &Rich, base: &Base, float: FloatBox) {
        // the height of a line with its leading and the padding above it (`line_height_length`)
        let line = self.lay_out(&Rich::plain("A"), base, f32::MAX);
        let gap = line.lines.first().map_or(0.0, |l| l.gap);
        let leading = (base.line_height - 1.0) * base.size;
        let room_below = base.line_height * base.size + leading + leading / 2.0 + gap;
        let start = self.y;
        let height = (self.bottom() - start).min(float.bottom - start + room_below);
        let laid = self.lay_out(rich, base, float.width);
        let mut fitting = 0;
        let mut used = 0.0;
        for line in &laid.lines {
            if used + line.fit > height + 0.01 {
                break;
            }
            used += line.height;
            fitting += 1;
        }
        let mut y = start;
        for k in 0..fitting {
            self.pages.draw_line(&laid, k, float.left, y);
            y += laid.lines[k].height;
        }
        if fitting == laid.lines.len() {
            self.y = y;
            if self.next_name.as_deref() == Some("paragraph") {
                self.margin_bottom(self.prose_margin());
                // the next paragraph goes beside the image too, if there is room left
                if self.y < start + height {
                    self.float_box = Some(float);
                }
            } else if y < float.bottom + float.gap {
                self.y = float.bottom + float.gap;
                self.margin_bottom(self.block_margin());
            } else {
                self.margin_bottom(self.prose_margin());
            }
            return;
        }
        // the rest of the text in the whole column, below the image if nothing fitted beside it
        if fitting == 0 {
            self.y = self.y.max(float.bottom);
        } else {
            self.y = y;
        }
        let from = laid.line_start(fitting).unwrap_or(0);
        let rest = rich_slice(rich, from..rich.text.len());
        let x = self.x;
        let rest_laid = self.lay_out(&rest, base, self.width);
        self.draw_text_above(&rest_laid, x, 0.0);
        self.margin_bottom(self.prose_margin());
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

    /// The bytes of an image (`resolve_image_path`): a data URI's, a file's (the target in
    /// `imagesdir`, from the document's directory, which it can't leave from the `safe` mode
    /// on), or with `allow-uri-read` those at a URL.
    fn read_image(&self, target: &str, imagesdir: Option<&str>) -> Option<Rc<Vec<u8>>> {
        // a data URI: its base64 data (`Base64Encoded`)
        if let Some(rest) = target.strip_prefix("data:") {
            let (_, data) = rest.split_once(";base64,")?;
            return base64_decode(data).map(Rc::new);
        }
        let dir = imagesdir.or(self.doc_attr("imagesdir")).unwrap_or_default();
        if target.contains("://") {
            return self.read_remote(target);
        }
        if dir.contains("://") && !target.starts_with('/') {
            return self.read_remote(&format!("{}/{target}", dir.trim_end_matches('/')));
        }
        let jail = self
            .doc_attr("safe-mode-level")
            .and_then(|level| level.parse::<u32>().ok())
            .is_some_and(|level| level > 0);
        let base = self.doc_attr("docdir").unwrap_or(".");
        let base = std::path::absolute(base).ok()?;
        let path = asciidocrs_html::html5::system_path(target, dir, &base.to_string_lossy(), jail);
        std::fs::read(path).ok().map(Rc::new)
    }

    /// An image of the theme: a path from its directory, or a URL.
    fn read_theme_image(&self, path: &str) -> Option<Rc<Vec<u8>>> {
        if path.contains("://") {
            return self.read_remote(path);
        }
        let dir = self.theme.dir.clone().unwrap_or_else(|| ".".into());
        std::fs::read(dir.join(path)).ok().map(Rc::new)
    }

    /// The bytes at a URL, read once, with `allow-uri-read`; a warning when they can't be.
    fn read_remote(&self, url: &str) -> Option<Rc<Vec<u8>>> {
        if let Some(read) = self.remote.borrow().get(url) {
            return read.clone();
        }
        let read = if self.doc_attr("allow-uri-read").is_none() {
            eprintln!(
                "asciidocrs-pdf: WARNING: cannot embed remote image: {url} (allow-uri-read \
                 attribute not enabled)"
            );
            None
        } else {
            match asciidocrs_html::fetch::fetch(url) {
                Ok(fetched) => Some(Rc::new(fetched.bytes)),
                Err(e) => {
                    eprintln!(
                        "asciidocrs-pdf: WARNING: could not retrieve remote image: {url}; {e}"
                    );
                    None
                }
            }
        };
        self.remote
            .borrow_mut()
            .insert(url.to_owned(), read.clone());
        read
    }

    // -------------------------------------------------------------------------------------
    // Lists
    // -------------------------------------------------------------------------------------

    fn list(&mut self, block: &Block) {
        self.block_title(block);
        let Content::Items(items) = &block.content else {
            return;
        };
        let mut indent = self.num("list_indent").unwrap_or(30.0);
        let callout = block.variant.as_deref() == Some("callout");
        let spacing = callout
            .then(|| self.num("callout_list_item_spacing"))
            .flatten()
            .or_else(|| self.num("list_item_spacing"))
            .unwrap_or(6.0);
        // item text in lines normalized to the base font (`normalize_line_height`)
        let mut base = Base {
            normalize: true,
            ..self.base("base", None)
        };
        // aligned by a role, else `list_text_align` (`convert_list`; a bibliography to the
        // left)
        if let Some(align) = self.role_align(&block.metadata.roles, false) {
            base.align = align;
        } else if block.style.as_deref() == Some("bibliography") {
            base.align = Alignment::Left;
        } else if let Some(align) = self.str("list_text_align") {
            base.align = alignment(Some(align));
        }
        let ordered = block.variant.as_deref() == Some("ordered");
        // `%reversed` counts down from the number of items (`convert_olist`)
        let reversed = block.metadata.has_option("reversed");
        let start = block
            .metadata
            .attr("start")
            .map(ruby_to_i)
            .unwrap_or(if reversed { items.len() as i64 } else { 1 });
        let checklist = block.metadata.has_option("checklist");
        // a list without markers (`convert_list`): no indent when `unstyled`, else less the
        // width of a marker and an `x`
        let unmarked = !callout
            && match block.style.as_deref() {
                Some("unstyled" | "no-bullet") => true,
                Some("unnumbered") => ordered,
                _ => false,
            };
        if unmarked {
            indent = if block.style.as_deref() == Some("unstyled") {
                0.0
            } else {
                let marker = if ordered { "1.x" } else { "\u{2022}x" };
                (indent - self.width_of(marker, &base)).max(0.0)
            };
        }
        let style = block
            .style
            .clone()
            .unwrap_or_else(|| marker_style(block.marker.as_deref().unwrap_or(".")));
        // directly in a list item: whether something follows that item
        let nested = self.item_next;
        let list_next = self.next_block;
        let item_spacing = self.num("list_item_spacing").unwrap_or(6.0);
        // the level of a list counts the ordered and unordered lists around it (`list_level`)
        let counted = !callout;
        if counted {
            self.list_depth += 1;
        }
        for (k, item) in items.iter().enumerate() {
            let marker = if unmarked || (ordered && block.style.as_deref() == Some("none")) {
                String::new()
            } else if callout {
                circled(k + 1)
            } else if ordered {
                let n = if reversed {
                    start - k as i64
                } else {
                    start + k as i64
                };
                // an explicit `decimal` has a leading zero below 10 (`convert_list_item`)
                if block.style.as_deref() == Some("decimal") && n.abs() < 10 {
                    format!("{}0{}.", if n < 0 { "-" } else { "" }, n.abs())
                } else {
                    format!("{}.", list_number(n, &style))
                }
            } else if item.metadata.attr("checkbox").is_some() {
                if item.metadata.attr("checked").is_some() {
                    "\u{2611}".to_owned()
                } else {
                    "\u{2610}".to_owned()
                }
            } else if checklist {
                // an item of a checklist without a checkbox has no marker
                String::new()
            } else {
                match block.style.as_deref() {
                    Some("disc") => "\u{2022}".to_owned(),
                    Some("circle") => "\u{25e6}".to_owned(),
                    Some("square") => "\u{25aa}".to_owned(),
                    Some("unstyled" | "no-bullet") => String::new(),
                    // disc, circle, then square
                    _ => ["\u{2022}", "\u{25e6}", "\u{25aa}"]
                        [self.list_depth.saturating_sub(1).min(2)]
                    .to_owned(),
                }
            };
            let mut marker_base = base.clone();
            marker_base.normalize = false;
            marker_base.color = self.color("list_marker_font_color").unwrap_or(base.color);
            let placement = if callout {
                // `convert_colist_item`: the marker centred in the width of itself and an `x`,
                // in the font of the callout numbers, the text after it
                marker_base.family = self
                    .str("conum_font_family")
                    .unwrap_or(&base.family)
                    .to_owned();
                marker_base.size = self.num("conum_font_size").unwrap_or(base.size);
                marker_base.line_height = self.num("conum_line_height").unwrap_or(base.line_height);
                marker_base.color = self
                    .color("callout_list_marker_font_color")
                    .unwrap_or(base.color);
                let width = self.width_of(&format!("{marker}x"), &marker_base);
                Marker::Centered(width)
            } else {
                // `convert_list_item`: the marker ends the width of an `x` before the text
                // (drawn with a character spacing of -0.5, which isn't applied here)
                let gap = self.width_of("x", &base);
                let width = self.width_of(&marker, &marker_base);
                Marker::Before(indent, width + gap - 0.5 * marker.chars().count() as f32)
            };
            // whether something follows the item (`next_enclosed_block`): the next item, or
            // what follows the item a nested list is in
            let item_next = k + 1 < items.len() || nested == Some(true);
            // the margin below its text (`convert_list_item`, `convert_colist`)
            let after_text = if callout {
                if k + 1 < items.len() { spacing } else { 0.0 }
            } else if compound(item) {
                self.prose_margin()
            } else if !item.blocks.is_empty() || item_next {
                item_spacing
            } else {
                0.0
            };
            // `allocate_space_for_list_item`: a line of the current font at the base line
            // height, with its leading and top padding; for a callout list, of the callout
            // numbers at their line height (`theme_font :conum` sets the base line height)
            let room = if callout {
                self.line_room(&marker_base, marker_base.line_height)
            } else {
                let line_height = self.base("base", None).line_height;
                self.line_room(&base, line_height)
            };
            self.ensure(room);
            self.item(
                item,
                &marker,
                placement,
                (&base, &marker_base),
                after_text,
                item_next,
            );
        }
        if counted {
            self.list_depth -= 1;
        }
        // a nested list has no margin below it (`node.nested?`), a callout list always has
        // one when a block follows it (`convert_colist`)
        if nested.is_none() || callout {
            self.next_block = list_next;
            self.margin_bottom(self.prose_margin());
        }
    }

    /// The blocks of a list item (or of a description), beside its marker: they end with the
    /// item, which passes on whether something follows it.
    fn item_blocks(&mut self, blocks: &[Block], indent: f32, item_next: bool) {
        let (x, width, next) = (self.x, self.width, self.next_block);
        self.x += indent;
        self.width -= indent;
        self.next_block = item_next;
        self.blocks_in(blocks, true, Some(item_next));
        (self.x, self.width, self.next_block) = (x, width, next);
    }

    /// An item: its marker, its text and blocks beside it.
    fn item(
        &mut self,
        item: &ListItem,
        marker: &str,
        placement: Marker,
        (base, marker_base): (&Base, &Base),
        after_text: f32,
        item_next: bool,
    ) {
        let indent = match placement {
            Marker::Centered(width) | Marker::Before(width, _) => width,
        };
        let text = item
            .principal
            .as_deref()
            .map(|p| self.rich(p, base))
            .map(|r| self.hyphenate(r))
            .unwrap_or_default();
        // an item without text but with blocks has no line of text: its marker is beside its
        // first block (`traverse_list_item` inks no prose then)
        let textless = text.text.is_empty() && !item.blocks.is_empty();
        let laid = self.lay_out(&text, base, self.width - indent);
        let mut marker_base = marker_base.clone();
        marker_base.align = Alignment::Start;
        let marker_laid = self.lay_out(&Rich::plain(marker), &marker_base, f32::MAX);
        let first = laid.lines.first().map_or(base.size, |l| l.fit);
        self.ensure(first);
        if let Some(marker_line) = marker_laid.lines.first() {
            // in a box of its own at the top of the item
            let width: f32 = marker_line.runs.iter().map(|r| r.width).sum();
            let x = match placement {
                Marker::Centered(box_width) => self.x + (box_width - width) / 2.0,
                Marker::Before(indent, before) => self.x + indent - before,
            };
            self.pages.draw_line(&marker_laid, 0, x, self.y);
        }
        let x = self.x + indent;
        if !textless {
            self.draw_text(&laid, x);
            if item.principal.is_some() {
                self.space(after_text);
            }
        }
        if !item.blocks.is_empty() {
            self.item_blocks(&item.blocks, indent, item_next);
        }
    }

    /// The style of a role (`role_<name>_*` of the theme, `Transform#initialize`) over `s`:
    /// its font size (`em` or `%` of the size there), color, family and style, and its text
    /// decoration; `underline` and `line-through` decorate, `big` and `small` scale the text
    /// as `base_font_size_large` and `base_font_size_small` (else by 7/6 and 5/6) unless the
    /// theme styles them.
    fn apply_role(&self, s: &mut Style, role: &str, base: &Base) {
        let key = |k: &str| format!("role_{role}_{k}");
        let styled = [
            "font_size",
            "font_color",
            "font_family",
            "font_style",
            "text_decoration",
        ]
        .iter()
        .any(|k| self.theme.get(&key(k)).is_some());
        let current = s.size.unwrap_or(base.size);
        let em = |v: f32| Some(v * current);
        if !styled {
            let ratio = |large: &str, default: f32| {
                let base_size = self.num("base_font_size").unwrap_or(12.0);
                self.num(large)
                    .map_or(default, |l| (l / base_size * 1e5).round() / 1e5)
            };
            match role {
                "underline" => s.underline = true,
                "line-through" => s.strikethrough = true,
                "big" => s.size = em(ratio("base_font_size_large", 1.1667)),
                "small" => s.size = em(ratio("base_font_size_small", 0.8333)),
                _ => {}
            }
            return;
        }
        match self.theme.get(&key("font_size")) {
            Some(Value::Str(v)) => {
                let v = v.trim();
                let size = if let Some(n) = v.strip_suffix("em") {
                    n.parse::<f32>().ok().and_then(em)
                } else if let Some(n) = v.strip_suffix('%') {
                    n.parse::<f32>().ok().and_then(|n| em(n / 100.0))
                } else {
                    v.parse::<f32>().ok()
                };
                s.size = size.or(s.size);
            }
            Some(v) => s.size = v.as_f64().map(|v| v as f32).or(s.size),
            None => {}
        }
        if let Some(color) = self.color(&key("font_color")) {
            s.color = Some(color);
        }
        if let Some(family) = self.str(&key("font_family")) {
            s.family = Some(family.to_owned());
        }
        if let Some(font_style) = self.str(&key("font_style")) {
            let (bold, italic) = match font_style {
                "bold" => (true, false),
                "italic" => (false, true),
                "bold_italic" => (true, true),
                "normal_italic" => (false, true),
                _ => (false, false),
            };
            s.bold = Some(bold);
            s.italic = Some(italic);
        }
        match self.str(&key("text_decoration")) {
            Some("underline") => s.underline = true,
            Some("line-through") => s.strikethrough = true,
            _ => {}
        }
    }

    /// An inline image (`convert_inline_image`, `InlineImageArranger`): its width (an
    /// explicit one, `%` of the column, a scale of its own; else its own, within the column),
    /// its height (within the page, a line's with `fit=line`), and whether it makes its line
    /// higher (more than 1.5 times its font's height: then the font size that gives the line
    /// that height); with the size its placeholder takes and the character spacing that makes
    /// it as wide as the image. `None` when it can't be read.
    fn inline_image(
        &mut self,
        target: &str,
        attributes: &std::collections::BTreeMap<String, String>,
        style: &Style,
        base: &Base,
    ) -> Option<(text::InlineImage, f32, f32)> {
        let data = self.read_image(target, attributes.get("imagesdir").map(String::as_str))?;
        let svg = crate::page::is_svg(&data);
        let available = self.width;
        let page_height = self.bottom() - self.margin[0];
        let intrinsic = |data: &[u8], requested: Option<f32>| -> Option<(f32, f32)> {
            if svg {
                crate::page::svg_size(data, (available, page_height), requested)
                    .map(|(w, h, _)| (w, h))
            } else {
                crate::page::image_size(data).map(|(w, h)| (w as f32 * 0.75, h as f32 * 0.75))
            }
        };
        let (own_w, own_h) = intrinsic(&data, None)?;
        let attr = |n: &str| attributes.get(n).map(String::as_str);
        let pct = |v: &str| {
            v.strip_suffix('%')
                .and_then(|p| p.trim().parse::<f32>().ok())
        };
        let lead = |v: &str| -> f32 {
            let end = v
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(v.len());
            v[..end].parse().unwrap_or(0.0)
        };
        // `resolve_explicit_width` without bounds, then the arranger's `image_width`
        let explicit = if let Some(w) = attr("pdfwidth") {
            if let Some(p) = pct(w) {
                Some(p / 100.0 * available)
            } else if let Some(iw) = w.strip_suffix("iw") {
                Some(own_w * lead(iw) / 100.0)
            } else {
                Some(self.measure(Some(w)).unwrap_or_else(|| lead(w)))
            }
        } else if let Some(scale) = attr("scale") {
            Some(own_w * lead(scale) / 100.0)
        } else if let Some(w) = attr("scaledwidth") {
            Some(match pct(w) {
                Some(p) => p / 100.0 * available,
                None => self.measure(Some(w)).unwrap_or(0.0),
            })
        } else if let Some(w) = attr("width") {
            match pct(w) {
                Some(p) => Some(p / 100.0 * available),
                None if !w.is_empty() && w.chars().all(|c| c.is_ascii_digit()) => {
                    w.parse::<f32>().ok().map(|w| w * 0.75)
                }
                None => None,
            }
        } else {
            None
        };
        let mut width = explicit.unwrap_or(own_w).min(available);
        // the font of the line
        let mut font = base.clone();
        if let Some(size) = style.size {
            font.size = size;
        }
        if let Some(family) = &style.family {
            font.family = family.clone();
        }
        font.line_height = 1.0;
        font.normalize = false;
        let probe = self.lay_out(&Rich::plain("x"), &font, f32::MAX);
        let (font_height, descender) = probe
            .lines
            .first()
            .map_or((font.size * 1.2, font.size * 0.2), |l| {
                (l.height, l.fit - l.baseline)
            });
        let max_height = if attr("fit") == Some("line") {
            font_height.min(page_height)
        } else {
            page_height
        };
        let mut height = if svg {
            intrinsic(&data, Some(width)).map_or(own_h, |(_, h)| h)
        } else {
            width * own_h / own_w.max(0.001)
        };
        if height > max_height {
            width *= max_height / height;
            height = max_height;
        }
        let tall = height > font_height * 1.5;
        let size = if tall {
            height * font.size / font_height
        } else {
            font.size
        };
        // the placeholder takes the image's width (Prawn measures its U+2063 as nothing): the
        // character spacing makes up for the width of ours
        let mut sized = font.clone();
        sized.size = size;
        let placeholder = self.lay_out(&Rich::plain(IMAGE_PLACEHOLDER), &sized, f32::MAX);
        let drawn = placeholder
            .lines
            .first()
            .map_or(0.0, |l| l.runs.iter().map(|r| r.width).sum::<f32>());
        let image = text::InlineImage {
            data,
            width,
            height,
            tall,
            descender,
        };
        Some((image, size, width - drawn))
    }

    /// The box drawn behind a key, a button, a code span, a link or a highlight
    /// (`<category>_background_color`, `_border_width`, `_border_color`, `_border_offset`,
    /// `_border_radius`; `Transform`'s theme settings): none unless it has a background or (but a
    /// link and a highlight) a border. A new one for each fragment, so that two side by side are
    /// two boxes.
    fn text_box(&self, category: &str) -> Option<Rc<text::TextBox>> {
        let key = |k: &str| format!("{category}_{k}");
        let fill = self.color(&key("background_color"));
        let bordered = matches!(category, "button" | "codespan" | "kbd");
        let width = bordered.then(|| self.num(&key("border_width"))).flatten();
        if fill.is_none() && width.is_none() {
            return None;
        }
        let border = width.map(|w| {
            let color = self
                .color(&key("border_color"))
                .or(self.color("base_border_color"))
                .unwrap_or([238, 238, 238]);
            (color, w)
        });
        Some(Rc::new(text::TextBox {
            offset: self.num(&key("border_offset")).unwrap_or(0.0),
            fill,
            border,
            radius: if bordered {
                self.num(&key("border_radius")).unwrap_or(0.0)
            } else {
                0.0
            },
        }))
    }

    /// The style of an HTML element of a passthrough (`<strong>`, `<a href>`...), over `s`.
    fn apply_tag(&self, s: &mut Style, (name, attributes): &Tag) {
        let attr = |n: &str| {
            attributes
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, v)| v.as_str())
        };
        match name.as_str() {
            "strong" | "menu" => s.bold = Some(true),
            "button" => {
                s.bold = Some(true);
                s.boxed = self.text_box("button");
            }
            "em" => s.italic = Some(true),
            "code" | "kbd" => {
                s.family = self
                    .str("codespan_font_family")
                    .map(str::to_owned)
                    .or(s.family.take());
                if name == "code" {
                    s.color = self.color("codespan_font_color").or(s.color);
                    s.boxed = self.text_box("codespan");
                } else {
                    s.color = self.color("kbd_font_color").or(s.color);
                    s.boxed = self.text_box("kbd");
                }
            }
            "mark" => {
                s.color = self.color("mark_font_color").or(s.color);
                s.boxed = self.text_box("mark");
            }
            "del" => s.strikethrough = true,
            "span" => {
                for role in attr("class").unwrap_or_default().split_whitespace() {
                    self.apply_role(s, role, &self.base("base", None));
                }
            }
            "sup" => s.script = Some(Script::Super),
            "sub" => s.script = Some(Script::Sub),
            "a" => {
                if let Some(href) = attr("href") {
                    s.link = Some(Rc::from(href));
                }
                s.color = self.color("link_font_color").or(s.color);
                s.boxed = self.text_box("link").or(s.boxed.take());
            }
            "font" => {
                if let Some(color) = attr("color")
                    && let Some(rgb) = hex_color(color.trim_start_matches('#'))
                {
                    s.color = Some(rgb);
                }
                // `size`: points, or `em` of the size there
                if let Some(size) = attr("size") {
                    let current = s.size.unwrap_or_else(|| self.base("base", None).size);
                    s.size = match size.strip_suffix("em") {
                        Some(em) => em.parse::<f32>().ok().map(|em| em * current),
                        None => size.parse::<f32>().ok(),
                    }
                    .or(s.size);
                }
            }
            _ => {}
        }
    }

    /// The width of a single line of text.
    fn width_of(&mut self, text: &str, base: &Base) -> f32 {
        let mut base = base.clone();
        base.align = Alignment::Start;
        let laid = self.lay_out(&Rich::plain(text), &base, f32::MAX);
        laid.lines
            .first()
            .map_or(0.0, |l| l.runs.iter().map(|r| r.width).sum())
    }

    fn dlist(&mut self, block: &Block) {
        self.block_title(block);
        let Content::Items(items) = &block.content else {
            return;
        };
        match block.style.as_deref() {
            Some("horizontal") => return self.horizontal_dlist(items),
            Some("qanda") => return self.qanda(items),
            _ => {}
        }
        let base = Base {
            normalize: true,
            ..self.base("base", None)
        };
        let indent = self
            .num("description_list_description_indent")
            .unwrap_or(15.0);
        let term_spacing = self.num("description_list_term_spacing").unwrap_or(3.0);
        let nested = self.item_next;
        let list_next = self.next_block;
        let mut term_base = base.clone();
        term_base.bold = self
            .str("description_list_term_font_style")
            .is_some_and(|s| s.contains("bold"));
        let line = self.lay_out(&Rich::plain("A"), &base, f32::MAX).height();
        let term_line = self
            .lay_out(&Rich::plain("A"), &term_base, f32::MAX)
            .height();
        for (k, item) in items.iter().enumerate() {
            let item_next = k + 1 < items.len() || nested == Some(true);
            // room for the terms and the first line of the description
            let lines = item.terms.len() + usize::from(item.principal.is_some());
            let blocks_only = item.principal.is_none() && !item.blocks.is_empty();
            let need = lines as f32 * term_line
                + lines.saturating_sub(1) as f32 * term_spacing
                + if blocks_only {
                    term_spacing + line
                } else {
                    0.0
                };
            self.ensure(need);
            for (t, term) in item.terms.iter().enumerate() {
                if t > 0 {
                    self.space(term_spacing);
                }
                let mut rich = self.rich(term, &base);
                if term_base.bold {
                    let len = rich.text.len();
                    rich.spans.insert(
                        0,
                        (
                            0..len,
                            Style {
                                bold: Some(true),
                                ..Default::default()
                            },
                        ),
                    );
                }
                self.text(&rich, &base, 0.0);
            }
            if item.principal.is_none() && item.blocks.is_empty() {
                continue;
            }
            self.space(term_spacing);
            if let Some(principal) = &item.principal {
                let rich = self.rich(principal, &base);
                self.text(&rich, &base, indent);
                if !item.blocks.is_empty() || item_next {
                    self.space(self.prose_margin());
                }
            }
            if !item.blocks.is_empty() {
                self.item_blocks(&item.blocks, indent, item_next);
            }
        }
        if nested.is_none() {
            self.next_block = list_next;
            self.margin_bottom(self.prose_margin());
        }
    }

    /// A question and answer list (`qanda`): numbered as an ordered list, each item its
    /// questions in italics, then its answer (`convert_list_item`, `traverse_list_item`).
    fn qanda(&mut self, items: &[ListItem]) {
        let indent = self.num("list_indent").unwrap_or(30.0);
        let item_spacing = self.num("list_item_spacing").unwrap_or(6.0);
        let term_spacing = self.num("description_list_term_spacing").unwrap_or(3.0);
        let base = Base {
            normalize: true,
            ..self.base("base", None)
        };
        let question = Style {
            italic: Some(true),
            ..Default::default()
        };
        let nested = self.item_next;
        let list_next = self.next_block;
        let (x, width) = (self.x, self.width);
        for (k, item) in items.iter().enumerate() {
            let item_next = k + 1 < items.len() || nested == Some(true);
            let marker = format!("{}.", k + 1);
            let mut marker_base = base.clone();
            marker_base.normalize = false;
            marker_base.align = Alignment::Start;
            marker_base.color = self.color("list_marker_font_color").unwrap_or(base.color);
            let gap = self.width_of("x", &base);
            let marker_width = self.width_of(&marker, &marker_base);
            let line = self.lay_out(&Rich::plain("A"), &base, f32::MAX);
            self.ensure(line.lines.first().map_or(base.size, |l| l.fit));
            let marker_laid = self.lay_out(&Rich::plain(&marker), &marker_base, f32::MAX);
            let marker_x = x + indent - (marker_width + gap - 0.5 * marker.chars().count() as f32);
            if !marker_laid.lines.is_empty() {
                self.pages.draw_line(&marker_laid, 0, marker_x, self.y);
            }
            (self.x, self.width) = (x + indent, width - indent);
            for term in &item.terms {
                let mut rich = Rich::default();
                let text = self.rich(term, &base);
                append(&mut rich, &text);
                rich.spans.insert(0, (0..rich.text.len(), question.clone()));
                self.text(&rich, &base, 0.0);
                self.space(term_spacing);
            }
            if let Some(principal) = &item.principal {
                let rich = self.rich(principal, &base);
                self.text(&rich, &base, 0.0);
                let after = if compound(item) {
                    self.prose_margin()
                } else if !item.blocks.is_empty() || item_next {
                    item_spacing
                } else {
                    0.0
                };
                self.space(after);
            }
            if !item.blocks.is_empty() {
                self.item_blocks(&item.blocks, 0.0, item_next);
            }
            (self.x, self.width) = (x, width);
        }
        if nested.is_none() {
            self.next_block = list_next;
            self.margin_bottom(self.prose_margin());
        }
    }

    /// A horizontal description list (`convert_dlist`): the terms in a column as wide as the
    /// widest of them (at most half the width), each description beside its terms.
    fn horizontal_dlist(&mut self, items: &[ListItem]) {
        let base = Base {
            normalize: true,
            ..self.base("base", None)
        };
        let mut term_base = base.clone();
        term_base.bold = self
            .str("description_list_term_font_style")
            .is_none_or(|s| s.contains("bold"));
        term_base.align = Alignment::Left;
        let term_spacing = self.num("description_list_term_spacing").unwrap_or(3.0);
        let (pad_left, pad_right) = (10.0, 10.0);
        let mut widest: f32 = 0.0;
        let terms: Vec<Vec<Rich>> = items
            .iter()
            .map(|item| {
                item.terms
                    .iter()
                    .map(|term| {
                        let rich = self.rich(term, &term_base);
                        let laid = self.lay_out(&rich, &term_base, f32::MAX);
                        let width = laid
                            .lines
                            .first()
                            .map_or(0.0, |l| l.runs.iter().map(|r| r.width).sum::<f32>());
                        widest = widest.max(width);
                        rich
                    })
                    .collect()
            })
            .collect();
        let column = (widest + pad_left + pad_right).min(self.width * 0.5 - pad_left - pad_right);
        let term_line = self
            .lay_out(&Rich::plain("A"), &term_base, f32::MAX)
            .height();
        let line = self.lay_out(&Rich::plain("A"), &base, f32::MAX).height();
        let nested = self.item_next;
        let list_next = self.next_block;
        let (x, width) = (self.x, self.width);
        for (k, (item, terms)) in items.iter().zip(&terms).enumerate() {
            let item_next = k + 1 < items.len() || nested == Some(true);
            let has_desc = item.principal.is_some() || !item.blocks.is_empty();
            let n = terms.len() as f32;
            self.ensure(
                ((term_spacing + term_line) * n - term_spacing).max(if has_desc {
                    line
                } else {
                    0.0
                }),
            );
            let start = (self.pages.cursor, self.y);
            (self.x, self.width) = (x + pad_left, column - pad_left);
            for (t, term) in terms.iter().enumerate() {
                if t > 0 {
                    self.space(term_spacing);
                }
                self.text(term, &term_base, 0.0);
            }
            let after_terms = (self.pages.cursor, self.y);
            if has_desc {
                (self.pages.cursor, self.y) = start;
                (self.x, self.width) =
                    (x + column + pad_left, width - column - pad_left - pad_right);
                if let Some(principal) = &item.principal {
                    let rich = self.rich(principal, &base);
                    self.text(&rich, &base, 0.0);
                    if !item.blocks.is_empty() || item_next {
                        self.space(self.prose_margin());
                    }
                }
                if !item.blocks.is_empty() {
                    self.item_blocks(&item.blocks, 0.0, item_next);
                }
                // below the last term, whichever ends lower
                if (self.pages.cursor, self.y) < after_terms {
                    (self.pages.cursor, self.y) = after_terms;
                }
            }
            (self.x, self.width) = (x, width);
        }
        if nested.is_none() {
            self.next_block = list_next;
            self.margin_bottom(self.prose_margin());
        }
    }

    // -------------------------------------------------------------------------------------
    // Tables
    // -------------------------------------------------------------------------------------

    fn table(&mut self, block: &Block) {
        let Content::Table(table) = &block.content else {
            self.block_title(block);
            return;
        };
        let padding = expand_box(self.theme.get("table_cell_padding"), [3.0; 4]);
        let borders = self.table_borders(block, !table.head.is_empty());
        let pcwidth: f32 = block
            .metadata
            .attr("tablepcwidth")
            .and_then(|w| w.parse().ok())
            .unwrap_or(100.0);
        let total = self.width * pcwidth / 100.0;
        let rows: Vec<(&[model::Cell], bool)> = table
            .head
            .iter()
            .map(|r| (r.as_slice(), true))
            .chain(table.body.iter().map(|r| (r.as_slice(), false)))
            .chain(table.foot.iter().map(|r| (r.as_slice(), false)))
            .collect();
        let widths: Vec<f32> = if block.metadata.has_option("autowidth") {
            // Prawn's column widths from the content, in the width given, else as wide as
            // the content (at most the column's)
            let width = (block.metadata.attr("width").is_some()
                || block.metadata.roles.iter().any(|r| r == "stretch"))
            .then_some(total);
            self.natural_columns(&rows, table.columns.len(), padding[1] + padding[3], width)
        } else {
            table
                .columns
                .iter()
                .map(|c| {
                    total
                        * c.pcwidth
                            .parse::<f32>()
                            .unwrap_or(100.0 / table.columns.len() as f32)
                        / 100.0
                })
                .collect()
        };
        // a table narrower than the column is aligned in it (`align`, a role, `table_align`),
        // its caption as wide as it (`table_caption_max_width: fit-content`)
        let table_width: f32 = widths.iter().sum();
        const ALIGNMENTS: [&str; 3] = ["left", "center", "right"];
        let align = block
            .metadata
            .attr("align")
            .filter(|a| ALIGNMENTS.contains(a))
            .or_else(|| {
                block
                    .metadata
                    .roles
                    .iter()
                    .rev()
                    .find(|r| ALIGNMENTS.contains(&r.as_str()))
                    .map(String::as_str)
            })
            .or(self.str("table_align"))
            .unwrap_or("left");
        let offset = match align {
            "center" => (self.width - table_width) / 2.0,
            "right" => self.width - table_width,
            _ => 0.0,
        }
        .max(0.0);
        let (column_x, column_width) = (self.x, self.width);
        self.x += offset;
        self.width = table_width.min(column_width);
        self.block_title(block);
        self.table_rows(block, table, &rows, &widths, padding, &borders);
        (self.x, self.width) = (column_x, column_width);
    }

    /// The rows of a table in the current column, its columns that wide.
    #[allow(clippy::too_many_arguments)]
    fn table_rows(
        &mut self,
        block: &Block,
        table: &model::Table,
        rows: &[(&[model::Cell], bool)],
        widths: &[f32],
        padding: [f32; 4],
        borders: &TableBorders,
    ) {
        let stripe = self.color("table_body_stripe_background_color");
        // a cell narrower than a character of its text: Prawn can't fit it (`CannotFit`, while
        // it measures the rows), and asciidoctor-pdf leaves the table out
        if self.cannot_fit(rows, widths, padding[1] + padding[3]) {
            eprintln!(
                "asciidocrs-pdf: ERROR: cannot fit contents of table cell into specified column width"
            );
            return;
        }
        let (places, _) = place_cells(rows, widths.len());
        // the cells laid out in their columns: (row, x, width, rowspan, laid)
        let mut cells = Vec::new();
        for (r, (row, head)) in rows.iter().enumerate() {
            for (cell, &col) in row.iter().zip(&places[r]) {
                let span = cell.colspan.unwrap_or(1);
                let width: f32 = widths[col.min(widths.len())..(col + span).min(widths.len())]
                    .iter()
                    .sum();
                let x: f32 = widths[..col.min(widths.len())].iter().sum();
                let mut base = self.cell_base(cell, *head);
                base.align = match cell.halign {
                    "center" => Alignment::Center,
                    "right" => Alignment::Right,
                    _ => Alignment::Left,
                };
                let rowspan = cell.rowspan.unwrap_or(1).max(1).min(rows.len() - r);
                let body = match &cell.content {
                    // an AsciiDoc cell: its blocks (`Cell::AsciiDoc`)
                    CellContent::Document(doc) => {
                        let (ops, height) = self.cell_blocks(doc, width - padding[1] - padding[3]);
                        CellBody::Blocks { ops, height }
                    }
                    _ => {
                        let rich = self.cell_rich(cell, &base);
                        // a point wider than the cell's content (prawn-table's `FPTolerance`)
                        let laid = text::lay_out_unnormalized(
                            &mut self.fonts,
                            &mut self.lcx,
                            &rich,
                            &base,
                            width - padding[1] - padding[3] + 1.0,
                        );
                        // the line gap of the cell's font, which asciidoctor-pdf puts above
                        // its text (`padding_top`), where the first line's own (a code span's)
                        // isn't
                        let base_gap = self
                            .lay_out(&Rich::plain("x"), &base, f32::MAX)
                            .lines
                            .first()
                            .map_or(0.0, |l| l.gap);
                        // Prawn's text box is a point taller than the content (`FPTolerance`),
                        // and its text starts without the half leading above it
                        let slack = 1.0 - (base.line_height - 1.0) * base.size / 2.0;
                        CellBody::Text {
                            laid,
                            base_gap,
                            slack,
                        }
                    }
                };
                // `cellbgcolor` as the cell leaves it: a `#hex` colour, or `transparent` for the
                // table's background
                let bgcolor = match cell.bgcolor.as_deref() {
                    Some("transparent") => self.color("table_background_color"),
                    Some(c) if c.starts_with('#') => hex_color(&c[1..]),
                    _ => None,
                };
                let span = cell.colspan.unwrap_or(1).max(1);
                cells.push((r, x, width, rowspan, body, cell.valign, bgcolor, col, span));
            }
        }
        // the height of each row: that of its highest cell, a cell over several rows counting
        // for an even share in each (`Table#row_heights`)
        let mut heights = vec![0.0f32; rows.len()];
        for (r, _, _, rowspan, body, _, _, _, _) in &cells {
            let share = (body.height() + padding[0] + padding[2]) / *rowspan as f32;
            for height in &mut heights[*r..*r + rowspan] {
                *height = height.max(share);
            }
        }
        let head_rows = table.head.len();
        let head_height: f32 = heights[..head_rows].iter().sum();
        let mut next = 0;
        let mut r = 0;
        let mut repeat_from = None;
        while r < rows.len() {
            let head = rows[r].1;
            // `fits_on_current_page?`: the row with the whole of the cells that start in it
            // and span the rows below (`height_with_span`)
            let height = cells
                .iter()
                .filter(|c| c.0 == r)
                .map(|&(_, _, _, rowspan, ..)| heights[r..r + rowspan].iter().sum::<f32>())
                .fold(heights[r], f32::max);
            // the header stays with the first row of the body, and is repeated on each page the
            // table goes on to (Prawn's `header: true`)
            let page = self.pages.cursor;
            if r == 0 && head_rows > 0 {
                self.ensure(head_height + heights.get(head_rows).copied().unwrap_or(0.0));
            } else {
                self.ensure(height);
            }
            let fits = head_height + height <= self.bottom() - self.margin[0];
            if r >= head_rows
                && head_rows > 0
                && self.pages.cursor != page
                && repeat_from.is_none()
                && fits
            {
                // draw the header rows again, then this row
                repeat_from = Some((r, next));
                r = 0;
                next = 0;
                continue;
            }
            let top = self.y;
            // `stripes` (or `table-stripes`): none by default
            let body_row = r.saturating_sub(table.head.len());
            let striped = !head
                && match block
                    .metadata
                    .attr("stripes")
                    .or(self.doc_attr("table-stripes"))
                {
                    Some("all") => true,
                    Some("even") => body_row % 2 == 1,
                    Some("odd") => body_row % 2 == 0,
                    _ => false,
                };
            while next < cells.len() && cells[next].0 < r {
                next += 1;
            }
            while next < cells.len() && cells[next].0 == r {
                let (_, x, width, rowspan, body, valign, bgcolor, col, span) = &cells[next];
                next += 1;
                let x = self.x + x;
                let h: f32 = heights[r..r + rowspan].iter().sum();
                let fill = bgcolor.or(if striped { stripe } else { None });
                if fill.is_some() {
                    self.pages.push(Op::Rect {
                        x,
                        y: top,
                        w: *width,
                        h,
                        fill,
                        stroke: None,
                        radius: 0.0,
                        dash: None,
                    });
                }
                // its borders (`Cell#draw_borders`): the left and right ones half a border
                // beyond the corners
                let sides = borders.cell(r, *col, *span, rows.len(), widths.len(), head_rows);
                let (top_w, bottom_w) =
                    (sides[0].map_or(0.0, |s| s.1), sides[2].map_or(0.0, |s| s.1));
                let lines = [
                    (x, top, x + width, top),
                    (
                        x + width,
                        top - top_w / 2.0,
                        x + width,
                        top + h + bottom_w / 2.0,
                    ),
                    (x, top + h, x + width, top + h),
                    (x, top - top_w / 2.0, x, top + h + bottom_w / 2.0),
                ];
                for (side, (x1, y1, x2, y2)) in sides.iter().zip(lines) {
                    if let Some((color, width, style)) = side {
                        self.pages.push(Op::Line {
                            x1,
                            y1,
                            x2,
                            y2,
                            color: *color,
                            width: *width,
                            dash: style.dash(*width),
                        });
                    }
                }
                // `valign`: the text, down to its last descender, at the top, middle or bottom
                // of the cell
                let slack = match body {
                    CellBody::Text { slack, .. } => *slack,
                    CellBody::Blocks { .. } => 0.0,
                };
                let room = h - padding[0] - padding[2] - body.extent() + slack;
                let shift = match *valign {
                    "bottom" => room,
                    "middle" => room / 2.0,
                    _ => 0.0,
                }
                .max(0.0);
                // a cell's text is a Prawn text box (`Cell::Text#draw_content`), without the
                // line gap above its first line
                match body {
                    CellBody::Text { laid, base_gap, .. } => {
                        let mut y = top + padding[0] + shift - (laid.box_offset() - base_gap);
                        for k in 0..laid.lines.len() {
                            self.pages.draw_line(laid, k, x + padding[3], y);
                            y += laid.lines[k].height;
                        }
                    }
                    CellBody::Blocks { ops, .. } => {
                        for op in ops {
                            let op = op
                                .clone()
                                .translated(x + padding[3], top + padding[0] + shift);
                            self.pages.push(op);
                        }
                    }
                }
            }
            self.y = top + heights[r];
            r += 1;
            if r == head_rows
                && let Some((resume, resume_next)) = repeat_from.take()
            {
                (r, next) = (resume, resume_next);
            }
        }
        self.margin_bottom(self.block_margin());
    }

    /// The borders of a table (`convert_table`): the frame (`table_border_color`, `_width`,
    /// per side), the grid (`table_grid_color`, `_width`, for rows and columns; else the frame's
    /// top and left), the line under the header (`table_head_border_bottom_color`, `_width`;
    /// else the grid's rows', 2.5 times as wide), as `grid` and `frame` (`table-grid`,
    /// `table-frame`) keep them.
    fn table_borders(&self, block: &Block, has_head: bool) -> TableBorders {
        let sides = |key: &str| -> Vec<Value> {
            match self.theme.get(key) {
                Some(Value::Array(items)) => items.clone(),
                Some(v) => vec![v.clone()],
                None => Vec::new(),
            }
        };
        let rect = |values: Vec<Value>| -> [Option<Value>; 4] {
            let v = |k: usize| values.get(k).cloned();
            match values.len() {
                0 => [None, None, None, None],
                1 => [v(0), v(0), v(0), v(0)],
                2 => [v(0), v(1), v(0), v(1)],
                3 => [v(0), v(1), v(2), v(1)],
                _ => [v(0), v(1), v(2), v(3)],
            }
        };
        let axes = |values: Vec<Value>| -> Option<[Option<Value>; 2]> {
            match values.len() {
                0 => None,
                1 => Some([values.first().cloned(), values.first().cloned()]),
                _ => Some([values.first().cloned(), values.get(1).cloned()]),
            }
        };
        let color = |v: &Option<Value>| match v {
            Some(Value::Color(c)) => to_rgb(c),
            Some(Value::Str(s)) => hex_color(s.trim_start_matches('#')),
            _ => None,
        };
        let width = |v: &Option<Value>| v.as_ref().and_then(Value::as_f64).unwrap_or(0.0) as f32;
        // prawn-table draws solid, dashed and dotted lines only
        let style =
            |v: &Option<Value>| match LineStyle::from_name(v.as_ref().and_then(Value::as_str)) {
                LineStyle::Double => LineStyle::Solid,
                style => style,
            };
        let frame_styles = rect(sides("table_border_style")).map(|s| style(&s));
        let grid_styles = axes(sides("table_grid_style"))
            .map_or([frame_styles[0], frame_styles[3]], |a| a.map(|s| style(&s)));
        let frame_colors = rect(sides("table_border_color")).map(|c| color(&c));
        let mut frame_widths = rect(sides("table_border_width")).map(|w| width(&w));
        let grid_colors = axes(sides("table_grid_color"))
            .map_or([frame_colors[0], frame_colors[3]], |a| a.map(|c| color(&c)));
        let mut grid_widths = axes(sides("table_grid_width"))
            .map_or([frame_widths[0], frame_widths[3]], |a| a.map(|w| width(&w)));
        let head = has_head.then(|| {
            (
                self.color("table_head_border_bottom_color")
                    .or(grid_colors[0]),
                self.num("table_head_border_bottom_width")
                    .unwrap_or(grid_widths[0] * 2.5),
                self.str("table_head_border_bottom_style")
                    .map_or(grid_styles[0], |s| style(&Some(Value::Str(s.to_owned())))),
            )
        });
        let grid = block
            .metadata
            .attr("grid")
            .or(self.doc_attr("table-grid"))
            .unwrap_or("all")
            .to_owned();
        match grid.as_str() {
            "all" => {}
            "cols" => grid_widths[0] = 0.0,
            "rows" => grid_widths[1] = 0.0,
            _ => grid_widths = [0.0, 0.0],
        }
        let frame = block
            .metadata
            .attr("frame")
            .or(self.doc_attr("table-frame"))
            .unwrap_or("all")
            .to_owned();
        match frame.as_str() {
            "all" => {}
            "topbot" | "ends" => (frame_widths[1], frame_widths[3]) = (0.0, 0.0),
            "sides" => (frame_widths[0], frame_widths[2]) = (0.0, 0.0),
            _ => frame_widths = [0.0; 4],
        }
        TableBorders {
            frame: std::array::from_fn(|k| (frame_colors[k], frame_widths[k], frame_styles[k])),
            grid: [
                (grid_colors[0], grid_widths[0], grid_styles[0]),
                (grid_colors[1], grid_widths[1], grid_styles[1]),
            ],
            head,
            none: !matches!(grid.as_str(), "all" | "cols" | "rows")
                && !matches!(frame.as_str(), "all" | "topbot" | "ends" | "sides"),
        }
    }

    /// The text of a cell (the paragraphs of an AsciiDoc cell, as text).
    /// The widths of the columns of an autowidth table, as Prawn works them out
    /// (`ColumnWidthCalculator`, `Table#column_widths`): each column as wide as its widest
    /// cell unwrapped (rows with a cell over several columns aside), at least as wide as an `M`;
    /// shrunk towards those minimums in proportion when the table is wider than `width` (the
    /// column's width by default), stretched towards the column's when `width` is given and
    /// wider.
    fn natural_columns(
        &mut self,
        rows: &[(&[model::Cell], bool)],
        columns: usize,
        padding: f32,
        width: Option<f32>,
    ) -> Vec<f32> {
        let columns = columns.max(rows.iter().map(|(r, _)| r.len()).max().unwrap_or(0));
        let (mut natural, mut minimum) = (vec![0.0f32; columns], vec![0.0f32; columns]);
        let bounds = self.width;
        let (places, spanned) = place_cells(rows, columns);
        // each cell: (row, column, columns spanned, natural width, minimum width)
        let mut measured = Vec::new();
        for (r, (row, head)) in rows.iter().enumerate() {
            for (cell, &col) in row.iter().zip(&places[r]) {
                if col >= columns {
                    continue;
                }
                let mut base = self.cell_base(cell, *head);
                base.align = Alignment::Left;
                let rich = self.cell_rich(cell, &base);
                let laid = self.lay_out(&rich, &base, f32::MAX);
                // Prawn measures the whole text on one line (`width_of`), its line breaks
                // included, but a hard line break (`<br>`) ends a line it measures apart
                // (`styled_width_of`): the widest such line, at most as wide as the column
                let mut content: f32 = 0.0;
                let mut current: f32 = 0.0;
                for line in &laid.lines {
                    current += line.runs.iter().map(|r| r.width).sum::<f32>();
                    let end = line
                        .runs
                        .iter()
                        .flat_map(|r| r.glyphs.iter())
                        .map(|g| g.range.end)
                        .max()
                        .unwrap_or(0);
                    if laid.text[end..].starts_with('\u{2028}') {
                        content = content.max(current);
                        current = 0.0;
                    }
                }
                let content = content.max(current);
                let m = self.width_of("M", &base);
                let span = cell.colspan.unwrap_or(1).max(1).min(columns - col);
                // an AsciiDoc cell is as wide as it may be, and no narrower than its padding
                // (`Cell::AsciiDoc#natural_content_width`)
                let (natural, min) = match cell.content {
                    CellContent::Document(_) => (bounds, padding),
                    _ => (content.min(bounds) + padding, content.min(m) + padding),
                };
                measured.push((r, col, span, natural, min));
            }
        }
        // a row holding part of a cell over several columns or rows (a span dummy)
        let dummy: Vec<bool> = (0..rows.len())
            .map(|r| {
                spanned[r]
                    || measured
                        .iter()
                        .any(|&(mr, _, span, ..)| mr == r && span > 1)
            })
            .collect();
        // `natural_widths`: the rows without span dummies, then the others, in order
        for &(r, col, _, width, _) in &measured {
            if !dummy[r] {
                natural[col] = natural[col].max(width);
            }
        }
        for &(r, col, span, width, _) in &measured {
            if !dummy[r] {
                continue;
            }
            if span == 1 {
                natural[col] = natural[col].max(width);
            } else if width - natural[col..col + span].iter().sum::<f32>() > 0.0001 {
                for n in &mut natural[col..col + span] {
                    *n = width / span as f32;
                }
            }
        }
        for &(_, col, span, _, min) in &measured {
            if span == 1 {
                minimum[col] = minimum[col].max(min);
            }
        }
        let natural_sum: f32 = natural.iter().sum();
        let min_sum: f32 = minimum.iter().sum();
        let width = width.unwrap_or_else(|| natural_sum.min(bounds));
        if width < natural_sum - 0.0001 && natural_sum > min_sum {
            let f = (width - min_sum) / (natural_sum - min_sum);
            natural
                .iter()
                .zip(&minimum)
                .map(|(nat, min)| min + f * (nat - min))
                .collect()
        } else if width > natural_sum + 0.0001 {
            let max_sum = bounds * columns as f32;
            let f = (width - natural_sum) / (max_sum - natural_sum);
            natural.iter().map(|nat| nat + f * (bounds - nat)).collect()
        } else {
            natural
        }
    }

    /// Whether a cell of the table is narrower than one of the characters of its text.
    fn cannot_fit(
        &mut self,
        rows: &[(&[model::Cell], bool)],
        widths: &[f32],
        padding: f32,
    ) -> bool {
        for (row, head) in rows {
            let mut col = 0;
            for cell in row.iter() {
                let span = cell.colspan.unwrap_or(1);
                let width: f32 = widths[col.min(widths.len())..(col + span).min(widths.len())]
                    .iter()
                    .sum::<f32>()
                    - padding;
                col += span;
                // no character is this wide
                if width >= 40.0 {
                    continue;
                }
                let mut base = self.cell_base(cell, *head);
                base.align = Alignment::Left;
                let rich = self.cell_rich(cell, &base);
                if rich.text.trim().is_empty() {
                    continue;
                }
                // a character a line
                let laid = self.lay_out(&rich, &base, 1.0);
                let widest = laid
                    .lines
                    .iter()
                    .map(|l| l.runs.iter().map(|r| r.width).sum::<f32>())
                    .fold(0.0, f32::max);
                if widest > width + 0.01 {
                    return true;
                }
            }
        }
        false
    }

    /// The blocks of an AsciiDoc cell laid out in `width`, from (0, 0) on a page as long as
    /// they need: what they draw, and their height. They start as though not at the top of a
    /// page (`conceal_page_top`), and the last of them has no margin below it.
    fn cell_blocks(&mut self, doc: &model::Document, width: f32) -> (Vec<Op>, f32) {
        let scratch = Pages::new(self.pages.width, 1.0e7);
        let saved_pages = std::mem::replace(&mut self.pages, scratch);
        let saved = (self.x, self.y, self.width, self.next_block, self.item_next);
        // the ids in it would point into the scratch page: not kept
        let dests = self.dests.clone();
        // below the top margin, so as not to be at the top of the page
        let start = self.margin[0] + 1.0;
        (self.x, self.y, self.width) = (0.0, start, width);
        self.blocks_in(&doc.blocks, false, None);
        self.dests = dests;
        let height = self.y - start;
        let ops = std::mem::take(&mut self.pages.pages[0].ops)
            .into_iter()
            .map(|op| op.translated(0.0, -start))
            .collect();
        self.pages = saved_pages;
        (self.x, self.y, self.width, self.next_block, self.item_next) = saved;
        (ops, height)
    }

    /// The font of a cell (`convert_table`): the header's in the header and for `h`, italic for
    /// `e`, bold for `s`, the codespan font for `m`, the code font for `l`.
    fn cell_base(&self, cell: &model::Cell, head: bool) -> Base {
        let mut base = self.base("base", None);
        if head || cell.style == Some('h') {
            base.bold = true;
            return base;
        }
        match cell.style {
            Some('e') => base.italic = true,
            Some('s') => base.bold = true,
            Some('m') => {
                if let Some(family) = self.str("codespan_font_family") {
                    base.family = family.to_owned();
                }
                base.size = self.num("codespan_font_size").unwrap_or(base.size);
            }
            Some('l') => {
                if let Some(family) = self
                    .str("code_font_family")
                    .or(self.str("codespan_font_family"))
                {
                    base.family = family.to_owned();
                }
                base.size = self.num("code_font_size").unwrap_or(base.size);
                // its line metrics are taken in `theme_font :code`
                base.line_height = self.num("code_line_height").unwrap_or(base.line_height);
            }
            _ => {}
        }
        base
    }

    fn cell_rich(&mut self, cell: &model::Cell, base: &Base) -> Rich {
        // a cell of one paragraph is normalized as prose (`inline_format: [normalize: true]`),
        // one of several (a double line feed in its text) isn't (`inline_format: true`)
        let several = match &cell.content {
            CellContent::Paragraphs(paragraphs) => paragraphs.len() > 1,
            CellContent::Document(_) | CellContent::Literal(_) => true,
            CellContent::Text(_) => false,
        };
        let outer = std::mem::replace(&mut self.unnormalized, several);
        let rich = self.cell_rich_in(cell, base);
        self.unnormalized = outer;
        let rich = match cell.content {
            CellContent::Literal(_) => rich,
            _ => self.hyphenate(rich),
        };
        // `guard_indentation` of the cell's text
        expand_tabs(&rich)
    }

    fn cell_rich_in(&mut self, cell: &model::Cell, base: &Base) -> Rich {
        let mut rich = Rich::default();
        match &cell.content {
            CellContent::Text(inlines) => {
                let r = self.rich(inlines, base);
                append(&mut rich, &r);
            }
            CellContent::Literal(inlines) => {
                let before = std::mem::replace(&mut self.keep_newlines, true);
                let r = self.rich(inlines, base);
                self.keep_newlines = before;
                append(&mut rich, &r);
            }
            CellContent::Paragraphs(paragraphs) => {
                for (k, p) in paragraphs.iter().enumerate() {
                    if k > 0 {
                        rich.push("\n\n", None);
                    }
                    let r = self.rich(p, base);
                    append(&mut rich, &r);
                }
            }
            CellContent::Document(doc) => {
                for (k, b) in doc.blocks.iter().enumerate() {
                    if k > 0 {
                        rich.push("\n\n", None);
                    }
                    if let Content::Inlines(inlines) = &b.content {
                        let r = self.rich(inlines, base);
                        append(&mut rich, &r);
                    }
                }
            }
        }
        rich
    }

    // -------------------------------------------------------------------------------------
    // Inlines
    // -------------------------------------------------------------------------------------

    /// The text of inlines, with the styles of their spans.
    fn rich(&mut self, inlines: &[Inline], base: &Base) -> Rich {
        let mut rich = Rich::default();
        let outer = std::mem::take(&mut self.open_tags);
        self.inlines(&mut rich, inlines, &Style::default(), base);
        self.open_tags = outer;
        rich
    }

    fn inlines(&mut self, rich: &mut Rich, inlines: &[Inline], style: &Style, base: &Base) {
        for (k, inline) in inlines.iter().enumerate() {
            // whether the text before is a sibling's (`Transform#apply` strips the space that
            // starts a text after one that ends with a space, among siblings)
            self.after_text =
                k > 0 && matches!(inlines[k - 1], Inline::Text { .. } | Inline::Pass { .. });
            let markup = matches!(inline, Inline::Text { value, raw: true, .. }
                if markup(&asciidocrs_parser::subs::unmark(value)).is_some());
            if markup || self.open_tags.is_empty() {
                self.inline(rich, inline, style, base);
            } else {
                // in the elements a passthrough opened
                let mut s = style.clone();
                for tag in self.open_tags.clone() {
                    self.apply_tag(&mut s, &tag);
                }
                self.inline(rich, inline, &s, base);
            }
        }
    }

    fn inline(&mut self, rich: &mut Rich, inline: &Inline, style: &Style, base: &Base) {
        let styled = |s: &Style| (s != &Style::default()).then(|| s.clone());
        match inline {
            // a concealed index term shows nothing (the index gathers it beforehand)
            Inline::IndexTerms { .. } => {}
            Inline::Text {
                value, raw: true, ..
            } if markup(&asciidocrs_parser::subs::unmark(value)).is_some() => {
                // HTML in a passthrough, which asciidoctor-pdf's text formatter reads; its
                // elements may close in a later passthrough
                let value = asciidocrs_parser::subs::unmark(value);
                for token in markup(&value).unwrap_or_default() {
                    match token {
                        Markup::Open(tag) => self.open_tags.push(tag),
                        Markup::Close(name) => {
                            if let Some(k) = self.open_tags.iter().rposition(|(n, _)| *n == name) {
                                self.open_tags.remove(k);
                            }
                        }
                        Markup::Break => rich.push("\u{2028}", styled(style)),
                        Markup::Text(text) => {
                            let mut s = style.clone();
                            for tag in self.open_tags.clone() {
                                self.apply_tag(&mut s, &tag);
                            }
                            let text = asciidocrs_parser::subs::decode_references(&text);
                            rich.push(&text, styled(&s));
                        }
                    }
                }
            }
            Inline::Text { value, raw, .. } => {
                let value = asciidocrs_parser::subs::unmark(value);
                let mut value = if *raw {
                    asciidocrs_parser::subs::decode_references(&value)
                } else {
                    value
                };
                if !self.keep_newlines {
                    // the line break after a hard line break is the break
                    if rich.text.ends_with('\u{2028}') && value.starts_with('\n') {
                        value.remove(0);
                    }
                    value = value.replace('\n', " ");
                    // prose is normalized (`Transform#apply` with `normalize_space`): a run of
                    // spaces is one, and text after a space starts without one. A table cell of
                    // several paragraphs isn't, but its whitespace is squeezed (`tr_s`) within
                    // each piece of text, not across markup
                    while value.contains("  ") {
                        value = value.replace("  ", " ");
                    }
                    if !self.unnormalized && self.after_text && rich.text.ends_with(' ') {
                        value = value.trim_start_matches(' ').to_owned();
                    }
                }
                rich.push(&value, styled(style));
            }
            Inline::Span {
                variant,
                inlines,
                attrlist,
                ..
            } => {
                let mut s = style.clone();
                // the roles of `[.role]#text#` (`<span class="role">`)
                let roles = attrlist
                    .as_deref()
                    .and_then(|a| asciidocrs_html::html5::quoted_text_attributes(a).1);
                for role in roles.iter().flat_map(|r| r.split_whitespace()) {
                    self.apply_role(&mut s, role, base);
                }
                match variant {
                    SpanVariant::Strong => s.bold = Some(true),
                    SpanVariant::Emphasis => s.italic = Some(true),
                    SpanVariant::Code => {
                        s.family = self
                            .str("codespan_font_family")
                            .map(str::to_owned)
                            .or(s.family);
                        s.color = self.color("codespan_font_color").or(s.color);
                        s.boxed = self.text_box("codespan").or(s.boxed);
                    }
                    SpanVariant::Superscript => s.script = Some(Script::Super),
                    SpanVariant::Subscript => s.script = Some(Script::Sub),
                    SpanVariant::DoubleQuoted => {
                        rich.push("\u{201c}", styled(style));
                        self.inlines(rich, inlines, &s, base);
                        rich.push("\u{201d}", styled(style));
                        return;
                    }
                    SpanVariant::SingleQuoted => {
                        rich.push("\u{2018}", styled(style));
                        self.inlines(rich, inlines, &s, base);
                        rich.push("\u{2019}", styled(style));
                        return;
                    }
                    // `#text#` is a highlight (`<mark>`); with attributes, a span
                    SpanVariant::Mark if attrlist.is_none() => {
                        s.color = self.color("mark_font_color").or(s.color);
                        s.boxed = self.text_box("mark").or(s.boxed);
                    }
                    SpanVariant::Mark => {}
                }
                self.inlines(rich, inlines, &s, base);
            }
            Inline::Ref {
                variant,
                target,
                inlines,
                xref,
                attributes,
                ..
            } => {
                let mut s = style.clone();
                s.color = self.color("link_font_color").or(s.color);
                s.boxed = self.text_box("link").or(s.boxed);
                // a document included in this one is this one
                let this_document = xref.as_ref().filter(|x| {
                    x.src2src
                        && x.path.as_ref().is_some_and(|path| {
                            self.doc_attr("docname") == Some(path.as_str())
                                || self.parse.source_map.includes(path)
                        })
                });
                let fragment = this_document.map(|x| x.fragment.clone().unwrap_or_default());
                let target = fragment.as_ref().unwrap_or(target);
                // a cross reference to another document: its file (`path.pdf`)
                if this_document.is_none()
                    && let Some(x) = xref
                    && let Some(path) = &x.path
                {
                    let suffix = if x.src2src {
                        self.doc_attr("relfilesuffix")
                            .or(self.doc_attr("outfilesuffix"))
                            .unwrap_or(".pdf")
                    } else {
                        ""
                    };
                    let file = format!(
                        "{}{path}{suffix}",
                        self.doc_attr("relfileprefix").unwrap_or_default()
                    );
                    let href = match &x.fragment {
                        Some(f) => format!("{file}#{f}"),
                        None => file.clone(),
                    };
                    s.link = Some(Rc::from(href.as_str()));
                    if inlines.is_empty() {
                        rich.push(&file, styled(&s));
                    } else {
                        self.inlines(rich, inlines, &s, base);
                    }
                    return;
                }
                let internal = *variant == RefVariant::Xref && !target.contains('#');
                // a reference to a section by its title (`resolve_id`), when no id is so named
                let resolved;
                let target = match self.title_ids.get(target) {
                    Some(id)
                        if internal
                            && !self.titles.contains_key(target)
                            && !self.dests.contains_key(target)
                            && (target.contains(' ') || target.to_lowercase() != *target) =>
                    {
                        resolved = id.clone();
                        &resolved
                    }
                    _ => target,
                };
                s.link = Some(Rc::from(if internal {
                    format!("#{target}")
                } else {
                    target.clone()
                }));
                let mut role = attributes.get("role").cloned();
                let media = self.doc_attr("media").unwrap_or("screen").to_owned();
                // for print, an email whose text is its address is bare (`convert_inline_anchor`)
                let mut shown = target.clone();
                if media != "screen"
                    && *variant == RefVariant::Link
                    && let Some(address) = target.strip_prefix("mailto:")
                {
                    if address == model::plain_text(inlines) {
                        role = Some(role.map_or("bare".to_owned(), |r| format!("{r} bare")));
                    }
                    if self.attr_here("hide-uri-scheme").is_some() {
                        shown = address.to_owned();
                    }
                }
                let role = role.as_deref();
                let bare = role.is_some_and(|r| r.split(' ').any(|r| r == "bare"));
                // the URL after the text (`show-link-uri`, by default for print)
                let show_uri = *variant == RefVariant::Link
                    && !bare
                    && (self.attr_here("show-link-uri").is_some()
                        || (media != "screen"
                            && !self.parse.attributes.is_locked("show-link-uri")));
                if *variant == RefVariant::Link
                    && bare
                    && (role == Some("bare") || !role.is_some_and(|r| r.contains("nobreak")))
                {
                    // a URL may break after its slashes (`breakable_uri`)
                    let text = model::plain_text(inlines);
                    rich.push(&breakable_uri(&text), styled(&s));
                } else if !inlines.is_empty() {
                    self.inlines(rich, inlines, &s, base);
                } else if let Some(title) = internal.then(|| self.titles.get(target)).flatten() {
                    // the reference text, or the title, of the target
                    let mut title = title.clone();
                    let xrefstyle = attributes
                        .get("xrefstyle")
                        .map(String::as_str)
                        .or_else(|| self.attr_here("xrefstyle"));
                    if let (Some(style), Some(numbering)) = (xrefstyle, self.numberings.get(target))
                    {
                        title = numbering
                            .text(style, title, |name| self.attr_here(name).map(str::to_owned));
                    }
                    self.inlines(rich, &title, &s, base);
                } else {
                    rich.push(&format!("[{target}]"), styled(&s));
                }
                if show_uri {
                    if self.attr_here("hide-uri-scheme").is_some()
                        && let Some((_, rest)) = shown.split_once("://")
                    {
                        shown = rest.to_owned();
                    }
                    rich.push(" [", styled(style));
                    let mut small = style.clone();
                    small.size = Some(style.size.unwrap_or(base.size) * 0.85);
                    rich.push(&breakable_uri(&shown), Some(small));
                    rich.push("]", styled(style));
                }
            }
            // inline stem, and `[x-]+text+`, as code (`convert_inline_quoted`)
            Inline::Pass {
                name,
                monospace,
                inlines,
                ..
            } if *monospace
                || matches!(name.as_deref(), Some("stem:" | "latexmath:" | "asciimath:")) =>
            {
                let mut s = style.clone();
                s.family = self
                    .str("codespan_font_family")
                    .map(str::to_owned)
                    .or(s.family);
                s.color = self.color("codespan_font_color").or(s.color);
                self.inlines(rich, inlines, &s, base);
            }
            Inline::Pass { inlines, .. } | Inline::IndexTerm { inlines, .. } => {
                self.inlines(rich, inlines, style, base)
            }
            // not drawn yet: its alt text, as asciidoctor-pdf shows an image it can't find
            // (`convert_inline_image`)
            Inline::Image {
                icon: true,
                target,
                attributes,
                alt,
                ..
            } => {
                // `convert_inline_icon`: under `:icons: font`, the icon's character in the font
                // of its set; else (or when there's no such icon) its alt text, bracketed (an
                // image icon: its name)
                let icons = self.attr_here("icons");
                let found = (icons == Some("font"))
                    .then(|| {
                        crate::icons::resolve(
                            target,
                            attributes.get("set").map(String::as_str),
                            self.doc_attr("icon-set"),
                        )
                    })
                    .flatten();
                match found {
                    Some((set, glyph)) => {
                        let mut s = style.clone();
                        s.family = Some(set.to_owned());
                        let size = s.size.unwrap_or(base.size);
                        match attributes.get("size").map(String::as_str) {
                            Some("lg") => s.size = Some(size * 1.333),
                            Some("fw") | None => {}
                            Some(n) => {
                                let n: f32 = n.trim_end_matches('x').parse().unwrap_or(1.0);
                                s.size = Some(size * n);
                            }
                        }
                        rich.push(&glyph.to_string(), Some(s));
                    }
                    // an image icon, as high as its line (`fit="line"`)
                    None if icons.is_some() && icons != Some("font") => {
                        let mut fit = std::collections::BTreeMap::new();
                        fit.insert("fit".to_owned(), "line".to_owned());
                        fit.insert("imagesdir".to_owned(), self.icons_dir());
                        let file = self.icon_target(target);
                        match self.inline_image(&file, &fit, style, base) {
                            Some(image) => {
                                let mut s = style.clone();
                                s.size = Some(image.1);
                                s.spacing = Some(image.2);
                                s.image = Some(Rc::new(image.0));
                                rich.push(IMAGE_PLACEHOLDER, Some(s));
                            }
                            None => rich.push(&format!("[{target}]"), styled(style)),
                        }
                    }
                    None => {
                        rich.push("[", styled(style));
                        self.inlines(rich, alt, style, base);
                        rich.push("]", styled(style));
                    }
                }
            }
            Inline::Image {
                target,
                attributes,
                alt: inlines,
                ..
            } => {
                if let Some(image) = self.inline_image(target, attributes, style, base) {
                    let mut s = style.clone();
                    if let Some(link) = attributes.get("link") {
                        s.link = Some(Rc::from(link.as_str()));
                    }
                    s.size = Some(image.1);
                    s.spacing = Some(image.2);
                    s.image = Some(Rc::new(image.0));
                    rich.push(IMAGE_PLACEHOLDER, Some(s));
                    return;
                }
                rich.push("[", styled(style));
                self.inlines(rich, inlines, style, base);
                rich.push("]", styled(style));
            }
            Inline::Footnote {
                id,
                inlines,
                reference,
                unresolved,
                location,
            } => {
                // `<sup>[n]</sup>` (`convert_inline_footnote`); a reference has the number of
                // the footnote with its id, an unresolved one its id in red
                let mut s = style.clone();
                s.script = Some(Script::Super);
                // kept with the text before it (`<sup class="wj">`)
                s.joined = true;
                let label = if *unresolved {
                    s.color = self
                        .color("role_unresolved_font_color")
                        .or(Some([255, 0, 0]));
                    format!("[{}]", id.as_deref().unwrap_or_default())
                } else if *reference {
                    s.color = self.color("link_font_color").or(s.color);
                    let index = id
                        .as_ref()
                        .and_then(|id| self.footnote_ids.get(id))
                        .copied();
                    format!("[{}]", index.unwrap_or(self.footnotes.len()))
                } else {
                    s.color = self.color("link_font_color").or(s.color);
                    // once, though its text may be laid out more than once (measured first)
                    let index = match location.and_then(|l| self.footnote_at.get(&l)) {
                        Some(&index) => index,
                        None => {
                            let note = self.rich(inlines, base);
                            self.footnotes.push(note);
                            let index = self.footnotes.len();
                            if let Some(l) = location {
                                self.footnote_at.insert(*l, index);
                            }
                            if let Some(id) = id {
                                self.footnote_ids.entry(id.clone()).or_insert(index);
                            }
                            index
                        }
                    };
                    format!("[{index}]")
                };
                rich.push(&label, Some(s));
            }
            // `convert_inline_kbd`: the keys in the kbd font, `kbd_separator_content` between them
            Inline::Kbd { keys, .. } => {
                let mut s = style.clone();
                s.family = self
                    .str("kbd_font_family")
                    .or(self.str("codespan_font_family"))
                    .map(str::to_owned)
                    .or(s.family);
                s.color = self.color("kbd_font_color").or(s.color);
                let separator = self
                    .str("kbd_separator_content")
                    .unwrap_or("+\u{200b}")
                    .to_owned();
                for (k, key) in keys.iter().enumerate() {
                    if k > 0 {
                        rich.push(&separator, styled(style));
                    }
                    // each key in a box of its own
                    s.boxed = self.text_box("kbd");
                    rich.push(key, styled(&s));
                }
            }
            // `convert_inline_button`: `button_content` (`[%s]` with thin spaces), in bold
            Inline::Button { inlines } => {
                let mut s = style.clone();
                s.bold = Some(
                    self.str("button_font_style")
                        .is_none_or(|f| f.contains("bold")),
                );
                s.boxed = self.text_box("button");
                let content = self.str("button_content").unwrap_or("%s").to_owned();
                let (before, after) = content.split_once("%s").unwrap_or((&content, ""));
                rich.push(before, styled(&s));
                self.inlines(rich, inlines, &s, base);
                rich.push(after, styled(&s));
            }
            // `convert_inline_menu`: the items in bold (`menu_font_style`), separated by
            // `menu_caret_content` (markup)
            Inline::Menu { items, .. } => {
                let mut s = style.clone();
                s.bold = Some(
                    self.str("menu_font_style")
                        .is_none_or(|f| f.contains("bold")),
                );
                let caret = self
                    .str("menu_caret_content")
                    .unwrap_or("\u{a0}\u{203a} ")
                    .to_owned();
                for (k, item) in items.iter().enumerate() {
                    if k > 0 {
                        let caret = Inline::Text {
                            value: caret.clone(),
                            raw: true,
                            location: None,
                        };
                        self.inlines(rich, std::slice::from_ref(&caret), &s, base);
                    }
                    self.inlines(rich, item, &s, base);
                }
            }
            Inline::Anchor {
                id,
                reftext,
                bibliography: true,
                ..
            } => rich.push(
                &format!("[{}]", reftext.as_ref().unwrap_or(id)),
                styled(style),
            ),
            Inline::Anchor { .. } => {}
            Inline::Break { .. } => rich.push("\u{2028}", None),
            Inline::Callout { number, .. } => {
                let mut s = style.clone();
                s.family = self
                    .str("conum_font_family")
                    .map(str::to_owned)
                    .or(s.family);
                s.color = self.color("conum_font_color").or(s.color);
                rich.push(&circled(number.parse().unwrap_or(0)), Some(s));
            }
        }
    }
}

/// The sections of the table of contents, with their level, to `levels`.
/// The sections of the table of contents, to `levels`, each with its depth in the tree (1 for
/// the top ones): an entry is indented by its depth, as `ink_toc_level` nests them.
fn toc_entries<'b>(blocks: &'b [Block], levels: usize, out: &mut Vec<(&'b Block, usize)>) {
    toc_entries_at(blocks, levels, 1, out);
}

fn toc_entries_at<'b>(
    blocks: &'b [Block],
    levels: usize,
    depth: usize,
    out: &mut Vec<(&'b Block, usize)>,
) {
    for block in blocks {
        if block.name != "section" {
            continue;
        }
        if block.level.unwrap_or(1) > levels {
            continue;
        }
        out.push((block, depth));
        if let Content::Blocks(children) = &block.content {
            toc_entries_at(children, levels, depth + 1, out);
        }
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

/// Base64 data, decoded (padding and whitespace ignored); `None` if it isn't base64.
fn base64_decode(data: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in data.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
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

/// A page number in lower case roman numerals (front matter).
fn to_roman(n: usize) -> String {
    list_number(n as i64, "lowerroman")
}

/// The ids of the inline anchors of a text.
fn collect_anchor_ids(inlines: &[Inline], out: &mut Vec<String>) {
    for inline in inlines {
        match inline {
            Inline::Anchor { id, .. } => out.push(id.clone()),
            Inline::Span { inlines, .. }
            | Inline::Ref { inlines, .. }
            | Inline::Pass { inlines, .. }
            | Inline::Footnote { inlines, .. } => collect_anchor_ids(inlines, out),
            _ => {}
        }
    }
}

/// The titles (or reference texts) of the ids of blocks, for cross references.
/// The id of each block, by its reference text or else its title as text (the first block
/// with that text), for natural cross references (`Document#resolve_id`).
fn collect_title_ids(blocks: &[Block], out: &mut std::collections::HashMap<String, String>) {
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

fn collect_titles(
    blocks: &[Block],
    out: &mut std::collections::HashMap<String, Vec<Inline>>,
    numberings: &mut std::collections::HashMap<String, Numbering>,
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
fn collect_anchor_texts(
    inlines: &[Inline],
    out: &mut std::collections::HashMap<String, Vec<Inline>>,
) {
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

/// `breakable_uri`: a zero-width space after each `/`, `?`, `&` and `#` of the address of a
/// URL (after its scheme), but not before its last character.
fn breakable_uri(uri: &str) -> String {
    let (scheme, address) = match uri.find("://") {
        Some(k) => uri.split_at(k + 3),
        None => ("", uri),
    };
    let mut out = String::from(scheme);
    let count = address.chars().count();
    for (k, c) in address.chars().enumerate() {
        out.push(c);
        // not after the last character, nor before it
        if matches!(c, '/' | '?' | '&' | '#') && k + 2 < count {
            out.push('\u{200b}');
        }
    }
    out
}

/// An HTML element of a passthrough: its name and attributes.
type Tag = (String, Vec<(String, String)>);

/// A piece of the HTML of a passthrough.
enum Markup {
    Text(String),
    Open(Tag),
    Close(String),
    Break,
}

/// The raw text of a passthrough as asciidoctor-pdf's text formatter (`parser.treetop`) reads
/// it: text, line breaks, and the elements it knows opening and closing (they may close in
/// another passthrough). `None` when there is no element, or something it can't parse
/// (another element, a lone `<`), when the text is shown as it is.
fn markup(value: &str) -> Option<Vec<Markup>> {
    const ELEMENTS: [&str; 13] = [
        "a", "strong", "em", "code", "font", "span", "button", "kbd", "sup", "sub", "mark", "menu",
        "del",
    ];
    if !value.contains('<') {
        return None;
    }
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(k) = rest.find('<') {
        if k > 0 {
            out.push(Markup::Text(rest[..k].to_owned()));
        }
        let end = rest[k..].find('>')? + k;
        let tag = &rest[k + 1..end];
        rest = &rest[end + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim();
            if !ELEMENTS.contains(&name) {
                return None;
            }
            out.push(Markup::Close(name.to_owned()));
            continue;
        }
        let tag = tag.trim_end_matches('/').trim_end();
        let (name, attrs) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        let attributes = parse_tag_attributes(attrs)?;
        match name {
            "br" => out.push(Markup::Break),
            "img" => {}
            _ if ELEMENTS.contains(&name) => out.push(Markup::Open((name.to_owned(), attributes))),
            _ => return None,
        }
    }
    if !rest.is_empty() {
        out.push(Markup::Text(rest.to_owned()));
    }
    Some(out)
}

/// The attributes of an element: `name="value"` or `name='value'`, separated by blanks.
fn parse_tag_attributes(mut s: &str) -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    loop {
        s = s.trim_start();
        if s.is_empty() {
            return Some(out);
        }
        let eq = s.find('=')?;
        let name = s[..eq].trim().to_owned();
        let after = &s[eq + 1..];
        let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let close = after[1..].find(quote)? + 1;
        out.push((name, after[1..close].to_owned()));
        s = &after[close + 1..];
    }
}

/// The column of each cell of the rows of a table, a cell going in the first column that a
/// cell above over several rows doesn't take; and for each row, whether such a cell above
/// reaches into it.
fn place_cells(rows: &[(&[model::Cell], bool)], columns: usize) -> (Vec<Vec<usize>>, Vec<bool>) {
    let mut taken = vec![0usize; columns];
    let mut places = Vec::with_capacity(rows.len());
    let mut spanned = Vec::with_capacity(rows.len());
    for (row, _) in rows {
        spanned.push(taken.iter().any(|&n| n > 0));
        let mut col = 0;
        let mut row_places = Vec::with_capacity(row.len());
        for cell in row.iter() {
            while col < columns && taken[col] > 0 {
                col += 1;
            }
            row_places.push(col);
            let span = cell.colspan.unwrap_or(1).max(1);
            let rowspan = cell.rowspan.unwrap_or(1).max(1);
            for t in taken.iter_mut().skip(col).take(span) {
                *t = rowspan;
            }
            col += span;
        }
        for t in &mut taken {
            *t = t.saturating_sub(1);
        }
        places.push(row_places);
    }
    (places, spanned)
}

/// A circled number (`conum_glyphs: circled`): ① to ⑳.
fn circled(n: usize) -> String {
    match n {
        1..=20 => char::from_u32(0x2460 + n as u32 - 1)
            .map(String::from)
            .unwrap_or_default(),
        _ => format!("({n})"),
    }
}

/// The style an ordered list's marker gives it: `.` (by the number of dots), `1.`, `a.`, `A.`,
/// `i)`, `I)`.
fn marker_style(marker: &str) -> String {
    const DEPTH: [&str; 5] = [
        "arabic",
        "loweralpha",
        "lowerroman",
        "upperalpha",
        "upperroman",
    ];
    if marker.chars().all(|c| c == '.') {
        return DEPTH[(marker.len().max(1) - 1) % 5].to_owned();
    }
    let first = marker.chars().next().unwrap_or('1');
    if marker.ends_with(')') {
        if first.is_ascii_uppercase() {
            "upperroman"
        } else {
            "lowerroman"
        }
    } else if first.is_ascii_digit() {
        "arabic"
    } else if first.is_ascii_uppercase() {
        "upperalpha"
    } else {
        "loweralpha"
    }
    .to_owned()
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
