//! Pages: what to draw on each page, kept as a display list, then written with krilla once the
//! document is laid out (so that running content can show the number of pages).
//!
//! Coordinates are in points, from the top left corner of the page, as krilla's.

use std::collections::HashMap;
use std::rc::Rc;

use krilla::Document;
use krilla::action::LinkAction;
use krilla::annotation::{Annotation, LinkAnnotation, Target};
use krilla::color::rgb;
use krilla::geom::{PathBuilder, Point, Rect};
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::{Fill, Stroke};
use krilla::text::{Font, GlyphId, KrillaGlyph};

use crate::text::{GlyphRun, Laid, Rgb};

/// Something to draw.
#[derive(Debug, Clone)]
pub enum Op {
    /// A run of glyphs, its baseline at `(x, y)`.
    Glyphs {
        x: f32,
        y: f32,
        run: GlyphRun,
        text: Rc<str>,
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        fill: Option<Rgb>,
        stroke: Option<(Rgb, f32)>,
        /// The radius of the corners.
        radius: f32,
        /// The dash and the gap of a dashed or dotted border.
        dash: Option<(f32, f32)>,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: Rgb,
        width: f32,
        /// The dash and the gap of a dashed or dotted line.
        dash: Option<(f32, f32)>,
    },
    Link {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        uri: Rc<str>,
    },
    /// A raster image (PNG, JPEG, GIF, WebP), its top left corner at `(x, y)`.
    Image {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        data: Rc<Vec<u8>>,
    },
}

impl Op {
    /// The operation moved by `(dx, dy)`.
    pub fn translated(mut self, dx: f32, dy: f32) -> Op {
        match &mut self {
            Op::Glyphs { x, y, .. }
            | Op::Rect { x, y, .. }
            | Op::Link { x, y, .. }
            | Op::Image { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            Op::Line { x1, y1, x2, y2, .. } => {
                *x1 += dx;
                *x2 += dx;
                *y1 += dy;
                *y2 += dy;
            }
        }
        self
    }
}

/// Whether image data is an SVG document.
pub fn is_svg(data: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&data[..data.len().min(4096)]);
    head.contains("<svg")
}

/// An SVG document parsed with usvg, its text set in the system's fonts (and those usvg finds),
/// its relative references resolved from `dir`.
pub fn svg_tree(data: &[u8], dir: Option<&std::path::Path>) -> Option<usvg::Tree> {
    static FONTS: std::sync::OnceLock<std::sync::Arc<usvg::fontdb::Database>> =
        std::sync::OnceLock::new();
    let fontdb = FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            std::sync::Arc::new(db)
        })
        .clone();
    let options = usvg::Options {
        resources_dir: dir.map(std::path::Path::to_owned),
        fontdb,
        ..Default::default()
    };
    usvg::Tree::from_data(data, &options).ok()
}

/// The size of an SVG document in points as prawn-svg's `DocumentSizing` gives it: its `width`
/// and `height` (a pixel is a point; `%` of the container), the other from the ratio of its
/// `viewBox`, the container's when neither is given (its width with a `viewBox`, its whole size
/// without); then scaled to `requested` width, if given.
pub fn svg_size(
    data: &[u8],
    container: (f32, f32),
    requested: Option<f32>,
) -> Option<(f32, f32, bool)> {
    let text = String::from_utf8_lossy(data);
    let start = text.find("<svg")?;
    let end = start + text[start..].find('>')?;
    let tag = &text[start + 4..end];
    let attr = |name: &str| -> Option<String> {
        let mut rest = tag;
        while let Some(k) = rest.find(name) {
            let before = rest[..k].chars().last();
            let after = rest[k + name.len()..].trim_start();
            if before.is_none_or(char::is_whitespace) && after.starts_with('=') {
                let value = after[1..].trim_start();
                let quote = value.chars().next()?;
                if quote == '"' || quote == '\'' {
                    let value = &value[1..];
                    return value.find(quote).map(|e| value[..e].to_owned());
                }
            }
            rest = &rest[k + name.len()..];
        }
        None
    };
    let length = |value: &str, axis: f32| -> Option<f32> {
        let value = value.trim();
        if let Some(pc) = value.strip_suffix('%') {
            return pc.trim().parse::<f32>().ok().map(|p| p / 100.0 * axis);
        }
        let digits = value
            .find(|c: char| c.is_ascii_alphabetic())
            .unwrap_or(value.len());
        let n: f32 = value[..digits].parse().ok()?;
        Some(match &value[digits..].to_ascii_lowercase()[..] {
            "em" | "rem" => n * 16.0,
            "ex" => n * 8.0,
            "pc" => n * 12.0,
            "in" => n * 72.0,
            "cm" => n * 10.0 * (72.0 / 25.4),
            "mm" => n * (72.0 / 25.4),
            _ => n,
        })
    };
    let (cw, ch) = container;
    let has_width = attr("width").is_some();
    let mut w = attr("width").and_then(|v| length(&v, cw));
    let mut h = attr("height").and_then(|v| length(&v, ch));
    let view_box: Option<Vec<f32>> = attr("viewBox").map(|v| {
        v.split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect()
    });
    match view_box.as_deref() {
        Some([_, _, vw, vh]) if *vw > 0.0 && *vh > 0.0 => {
            if w.is_none() && h.is_none() {
                w = Some(cw);
            }
            if w.is_none() {
                w = h.map(|h| h * vw / vh);
            }
            if h.is_none() {
                h = w.map(|w| w * vh / vw);
            }
        }
        _ => {
            w = w.or(Some(cw));
            h = h.or(Some(ch));
        }
    }
    let (mut w, mut h) = (w?, h?);
    if let Some(requested) = requested.filter(|&r| r > 0.0 && w > 0.0) {
        h *= requested / w;
        w = requested;
    }
    (w > 0.0 && h > 0.0).then_some((w, h, has_width))
}

/// The size in pixels of a raster image krilla can read, if it is one.
pub fn image_size(data: &[u8]) -> Option<(u32, u32)> {
    load_image(data, true).map(|image| image.size())
}

/// `interpolate`: smoothed when enlarged, which PDF/A forbids.
fn load_image(data: &[u8], interpolate: bool) -> Option<krilla::image::Image> {
    use krilla::image::Image;
    let bytes: krilla::Data = data.to_vec().into();
    if data.starts_with(b"\x89PNG") {
        Image::from_png(bytes, interpolate).ok()
    } else if data.starts_with(&[0xFF, 0xD8]) {
        Image::from_jpeg(bytes, interpolate).ok()
    } else if data.starts_with(b"GIF8") {
        Image::from_gif(bytes, interpolate).ok()
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        Image::from_webp(bytes, interpolate).ok()
    } else {
        None
    }
}

/// A page and what is drawn on it.
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub ops: Vec<Op>,
    /// A page of another PDF file this one is, as it is there (`import_page`).
    pub import: Option<PdfPage>,
}

/// A page of a PDF file.
#[derive(Debug, Clone)]
pub struct PdfPage {
    pub file: Rc<PdfFile>,
    /// From 0.
    pub index: usize,
}

/// A PDF file pages are imported from.
pub struct PdfFile {
    document: krilla::pdf::PdfDocument,
    count: usize,
    version: krilla::configure::PdfVersion,
}

impl std::fmt::Debug for PdfFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PdfFile({} pages)", self.count)
    }
}

impl PdfFile {
    pub fn new(data: Vec<u8>) -> Option<PdfFile> {
        use krilla::configure::PdfVersion;
        let pdf = krilla::pdf::Pdf::new(data).ok()?;
        let count = pdf.pages().len();
        // the PDF made can't be of an older version
        let version = match format!("{:?}", pdf.version()).as_str() {
            "Pdf20" => PdfVersion::Pdf20,
            _ => PdfVersion::Pdf17,
        };
        Some(PdfFile {
            document: krilla::pdf::PdfDocument::new(std::sync::Arc::new(pdf)),
            count,
            version,
        })
    }

    /// How many pages it has.
    pub fn count(&self) -> usize {
        self.count
    }
}

/// Whether data is a PDF file.
pub fn is_pdf(data: &[u8]) -> bool {
    data[..data.len().min(1024)]
        .windows(5)
        .any(|w| w == b"%PDF-")
}

/// How the PDF is written, but its pages.
#[derive(Default)]
pub struct Output {
    pub metadata: krilla::metadata::Metadata,
    /// The version asked for (`pdf-version`).
    pub version: Option<krilla::configure::PdfVersion>,
    /// The PDF/A level it must conform to (`optimize`).
    pub archival: Option<krilla::configure::Archival>,
}

/// The pages of a document.
#[derive(Debug, Clone)]
pub struct Pages {
    pub width: f32,
    pub height: f32,
    pub pages: Vec<Page>,
    /// The page being drawn on (layout can go back to pages it reserved).
    pub cursor: usize,
}

impl Pages {
    pub fn new(width: f32, height: f32) -> Pages {
        Pages {
            width,
            height,
            pages: vec![Page::default()],
            cursor: 0,
        }
    }

    pub fn current(&mut self) -> &mut Page {
        if self.pages.is_empty() {
            self.pages.push(Page::default());
        }
        let cursor = self.cursor.min(self.pages.len() - 1);
        &mut self.pages[cursor]
    }

    /// Moves to the next page, adding one after the last.
    pub fn advance(&mut self) {
        if self.cursor + 1 >= self.pages.len() {
            self.pages.push(Page::default());
        }
        self.cursor += 1;
    }

    pub fn push(&mut self, op: Op) {
        self.current().ops.push(op);
    }

    /// Draws a line of laid out text, its top at `(x, top)`.
    pub fn draw_line(&mut self, laid: &Laid, line: usize, x: f32, top: f32) {
        let line = &laid.lines[line];
        let baseline = top + line.baseline;
        // the boxes behind fragments (their room was made in the layout)
        let mut open: Option<&std::rc::Rc<crate::text::TextBox>> = None;
        for (k, run) in line.runs.iter().enumerate() {
            let boxed = run.brush.boxed.as_ref();
            if let Some(b) = boxed
                && !open.is_some_and(|o| std::rc::Rc::ptr_eq(o, b))
            {
                let width: f32 = line.runs[k..]
                    .iter()
                    .take_while(|r| {
                        r.brush
                            .boxed
                            .as_ref()
                            .is_some_and(|n| std::rc::Rc::ptr_eq(n, b))
                    })
                    .map(|r| r.width)
                    .sum();
                self.push(Op::Rect {
                    x: x + run.x - b.offset,
                    y: baseline - run.ascent - b.offset,
                    w: width + 2.0 * b.offset,
                    h: run.ascent + run.descent + 2.0 * b.offset,
                    fill: b.fill,
                    stroke: b.border,
                    radius: b.radius,
                    dash: None,
                });
            }
            open = boxed;
            // the zero-width spaces that mark where a line may break aren't drawn
            if run.size <= crate::text::BREAK_MARK_SIZE {
                continue;
            }
            let rx = x + run.x;
            // an inline image in place of its placeholder (`InlineImageRenderer`): centred in
            // the run, at the bottom of the line when it made it higher, else in its middle
            if let Some(image) = &run.brush.image {
                let top = if image.tall {
                    baseline + image.descender - image.height
                } else {
                    baseline - run.ascent + (run.ascent + run.descent - image.height) / 2.0
                };
                self.push(Op::Image {
                    x: rx + (run.width - image.width) / 2.0,
                    y: top,
                    w: image.width,
                    h: image.height,
                    data: image.data.clone(),
                });
                if let Some(uri) = &run.brush.link {
                    self.push(Op::Link {
                        x: rx,
                        y: top,
                        w: run.width,
                        h: image.height,
                        uri: uri.clone(),
                    });
                }
                continue;
            }
            if run.underline || run.strikethrough {
                let thickness = (run.size / 18.0).max(0.5);
                let y = if run.underline {
                    baseline + run.size * 0.12
                } else {
                    baseline - run.size * 0.3
                };
                self.push(Op::Line {
                    x1: rx,
                    y1: y,
                    x2: rx + run.width,
                    y2: y,
                    color: run.brush.color,
                    width: thickness,
                    dash: None,
                });
            }
            if let Some(uri) = &run.brush.link {
                self.push(Op::Link {
                    x: rx,
                    y: top,
                    w: run.width,
                    h: line.height,
                    uri: uri.clone(),
                });
            }
            self.push(Op::Glyphs {
                x: rx,
                y: baseline - run.rise,
                run: run.clone(),
                text: laid.text.clone(),
            });
        }
    }

    /// Writes the PDF. A link to `#id` goes to the destination of that id (a page index and
    /// the position on it); `outline` gives the bookmarks; `font_data` the file of each font
    /// laid out with, by the id of its blob.
    pub fn render(
        &self,
        output: Output,
        dests: &HashMap<String, (usize, f32)>,
        outline: Option<krilla::outline::Outline>,
        font_data: &HashMap<u64, std::sync::Arc<Vec<u8>>>,
    ) -> Result<Vec<u8>, String> {
        use krilla::configure::ConfigurationBuilder;
        let mut configuration = ConfigurationBuilder::new();
        if let Some(archival) = output.archival {
            configuration = configuration.with_archival_validator(archival);
        }
        let imported = self
            .pages
            .iter()
            .filter_map(|p| p.import.as_ref().map(|i| i.file.version))
            .max();
        if let Some(version) = output.version.max(imported) {
            configuration = configuration.with_version(version);
        }
        let settings = krilla::SerializeSettings {
            configuration: configuration.finish().map_err(|e| {
                format!("the PDF version and the PDF/A level don't go together: {e:?}")
            })?,
            ..Default::default()
        };
        let archival = output.archival.is_some();
        let mut document = Document::new_with(settings);
        document.set_metadata(output.metadata);
        if let Some(outline) = outline {
            document.set_outline(outline);
        }
        let mut fonts: HashMap<(u64, u32), Font> = HashMap::new();
        for page in &self.pages {
            if let Some(import) = &page.import {
                document.embed_pdf_pages(&import.file.document, &[import.index]);
                continue;
            }
            let settings =
                PageSettings::from_wh(self.width, self.height).ok_or("invalid page size")?;
            let mut pdf_page = document.start_page_with(settings);
            let mut annotations = Vec::new();
            {
                let mut surface = pdf_page.surface();
                for op in &page.ops {
                    match op {
                        Op::Glyphs { x, y, run, text } => {
                            let key = (run.font.data.id(), run.font.index);
                            let font = match fonts.get(&key) {
                                Some(f) => f.clone(),
                                None => {
                                    // the font file itself, not the copy measured with
                                    let data: Vec<u8> = match font_data.get(&key.0) {
                                        Some(data) => data.to_vec(),
                                        None => run.font.data.data().to_vec(),
                                    };
                                    let Some(font) = Font::new(data.into(), run.font.index) else {
                                        continue;
                                    };
                                    fonts.insert(key, font.clone());
                                    font
                                }
                            };
                            let size = run.size;
                            let glyphs: Vec<KrillaGlyph> = run
                                .glyphs
                                .iter()
                                .enumerate()
                                .map(|(k, g)| {
                                    // the offsets are relative to where the glyph would be
                                    // without them: the advances of those before it
                                    let pen: f32 = run.glyphs[..k].iter().map(|p| p.advance).sum();
                                    KrillaGlyph::new(
                                        GlyphId::new(g.id),
                                        g.advance / size,
                                        (g.x - pen) / size,
                                        g.y / size,
                                        0.0,
                                        g.range.clone(),
                                        None,
                                    )
                                })
                                .collect();
                            surface.set_fill(Some(fill(run.brush.color)));
                            surface.draw_glyphs(
                                Point::from_xy(*x, *y),
                                &glyphs,
                                font,
                                text,
                                size,
                                false,
                            );
                        }
                        Op::Rect {
                            x,
                            y,
                            w,
                            h,
                            fill: f,
                            stroke,
                            radius,
                            dash,
                        } => {
                            let Some(rect) = Rect::from_xywh(*x, *y, w.max(0.01), h.max(0.01))
                            else {
                                continue;
                            };
                            let mut path = PathBuilder::new();
                            let r = radius.min(w / 2.0).min(h / 2.0);
                            if r > 0.0 {
                                // a rounded rectangle, its corners as quarter circles (cubic)
                                let k = 0.552_284_8 * r;
                                let (x0, y0, x1, y1) = (*x, *y, x + w, y + h);
                                path.move_to(x0 + r, y0);
                                path.line_to(x1 - r, y0);
                                path.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
                                path.line_to(x1, y1 - r);
                                path.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
                                path.line_to(x0 + r, y1);
                                path.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);
                                path.line_to(x0, y0 + r);
                                path.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
                                path.close();
                            } else if dash.is_some() {
                                // from the bottom left corner, as Prawn's `re`, so the dashes
                                // fall where its do
                                let (x0, y0, x1, y1) = (*x, *y, x + w, y + h);
                                path.move_to(x0, y1);
                                path.line_to(x1, y1);
                                path.line_to(x1, y0);
                                path.line_to(x0, y0);
                                path.close();
                            } else {
                                path.push_rect(rect);
                            }
                            let Some(path) = path.finish() else { continue };
                            surface.set_fill(f.map(fill));
                            surface.set_stroke(stroke.map(|(color, width)| Stroke {
                                paint: rgb::Color::new(color[0], color[1], color[2]).into(),
                                width,
                                dash: dash.map(|(on, off)| krilla::paint::StrokeDash {
                                    array: vec![on, off],
                                    offset: 0.0,
                                }),
                                ..Default::default()
                            }));
                            surface.draw_path(&path);
                            surface.set_stroke(None);
                        }
                        Op::Line {
                            x1,
                            y1,
                            x2,
                            y2,
                            color,
                            width,
                            dash,
                        } => {
                            let mut path = PathBuilder::new();
                            path.move_to(*x1, *y1);
                            path.line_to(*x2, *y2);
                            let Some(path) = path.finish() else { continue };
                            surface.set_fill(None);
                            surface.set_stroke(Some(Stroke {
                                paint: rgb::Color::new(color[0], color[1], color[2]).into(),
                                width: *width,
                                dash: dash.map(|(on, off)| krilla::paint::StrokeDash {
                                    array: vec![on, off],
                                    offset: 0.0,
                                }),
                                ..Default::default()
                            }));
                            surface.draw_path(&path);
                            surface.set_stroke(None);
                        }
                        Op::Image { x, y, w, h, data } if is_svg(data) => {
                            use krilla_svg::SurfaceExt;
                            let (Some(tree), Some(size)) =
                                (svg_tree(data, None), krilla::geom::Size::from_wh(*w, *h))
                            else {
                                continue;
                            };
                            surface
                                .push_transform(&krilla::geom::Transform::from_translate(*x, *y));
                            surface.draw_svg(&tree, size, krilla_svg::SvgSettings::default());
                            surface.pop();
                        }
                        Op::Image { x, y, w, h, data } => {
                            let (Some(image), Some(size)) = (
                                load_image(data, !archival),
                                krilla::geom::Size::from_wh(*w, *h),
                            ) else {
                                continue;
                            };
                            surface
                                .push_transform(&krilla::geom::Transform::from_translate(*x, *y));
                            surface.draw_image(image, size);
                            surface.pop();
                        }
                        Op::Link { x, y, w, h, uri } => {
                            if let Some(rect) = Rect::from_xywh(*x, *y, w.max(0.01), h.max(0.01)) {
                                annotations.push((rect, uri.to_string()));
                            }
                        }
                    }
                }
                surface.finish();
            }
            for (rect, uri) in annotations {
                let target = match uri.strip_prefix('#') {
                    Some(id) => match dests.get(id) {
                        Some(&(page, y)) => Target::Destination(
                            krilla::destination::XyzDestination::new(page, Point::from_xy(0.0, y))
                                .into(),
                        ),
                        None => continue,
                    },
                    None => Target::Action(LinkAction::new(uri).into()),
                };
                pdf_page.add_annotation(Annotation::new_link(
                    LinkAnnotation::new(rect, target),
                    None,
                ));
            }
            pdf_page.finish();
        }
        document.finish().map_err(describe)
    }
}

fn fill(color: Rgb) -> Fill {
    Fill {
        paint: rgb::Color::new(color[0], color[1], color[2]).into(),
        opacity: NormalizedF32::ONE,
        rule: Default::default(),
    }
}

/// An error of krilla's, in words.
fn describe(error: krilla::error::KrillaError) -> String {
    use krilla::configure::ValidationError as E;
    use krilla::error::KrillaError;
    let KrillaError::Validation(errors) = error else {
        return format!("{error:?}");
    };
    let mut messages: Vec<String> = Vec::new();
    for (error, _) in errors {
        let message = match error {
            E::ContainsNotDefGlyph(_, _, text) => {
                format!("no font has a glyph for {text:?}")
            }
            E::EmbeddedPDF(_) => "it has pages imported from a PDF file".to_owned(),
            E::Transparency(_) => {
                "it has transparency (an image or an SVG), which PDF/A-1 forbids".to_owned()
            }
            E::RestrictedLicense(_) => "the licence of a font doesn't allow embedding".to_owned(),
            E::ContainsPostScript(_) => "an SVG has a repeated or a conic gradient".to_owned(),
            E::TooHighQNestingLevel => "an SVG is nested too deeply".to_owned(),
            other => format!("{other:?}"),
        };
        if !messages.contains(&message) {
            messages.push(message);
        }
    }
    format!("the document can't be PDF/A: {}", messages.join("; "))
}
