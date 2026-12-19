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
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: Rgb,
        width: f32,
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

/// The size in pixels of a raster image krilla can read, if it is one.
pub fn image_size(data: &[u8]) -> Option<(u32, u32)> {
    load_image(data).map(|image| image.size())
}

fn load_image(data: &[u8]) -> Option<krilla::image::Image> {
    use krilla::image::Image;
    let bytes: krilla::Data = data.to_vec().into();
    if data.starts_with(b"\x89PNG") {
        Image::from_png(bytes, true).ok()
    } else if data.starts_with(&[0xFF, 0xD8]) {
        Image::from_jpeg(bytes, true).ok()
    } else if data.starts_with(b"GIF8") {
        Image::from_gif(bytes, true).ok()
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        Image::from_webp(bytes, true).ok()
    } else {
        None
    }
}

/// A page and what is drawn on it.
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub ops: Vec<Op>,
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
                });
            }
            open = boxed;
            // the zero-width spaces that mark where a line may break aren't drawn
            if run.size <= crate::text::BREAK_MARK_SIZE {
                continue;
            }
            let rx = x + run.x;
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
        title: Option<&str>,
        dests: &HashMap<String, (usize, f32)>,
        outline: Option<krilla::outline::Outline>,
        font_data: &HashMap<u64, std::sync::Arc<Vec<u8>>>,
    ) -> Result<Vec<u8>, String> {
        let mut document = Document::new();
        if let Some(title) = title {
            document.set_metadata(krilla::metadata::Metadata::new().title(title.to_owned()));
        }
        if let Some(outline) = outline {
            document.set_outline(outline);
        }
        let mut fonts: HashMap<(u64, u32), Font> = HashMap::new();
        for page in &self.pages {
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
                            } else {
                                path.push_rect(rect);
                            }
                            let Some(path) = path.finish() else { continue };
                            surface.set_fill(f.map(fill));
                            surface.set_stroke(stroke.map(|(color, width)| Stroke {
                                paint: rgb::Color::new(color[0], color[1], color[2]).into(),
                                width,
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
                        } => {
                            let mut path = PathBuilder::new();
                            path.move_to(*x1, *y1);
                            path.line_to(*x2, *y2);
                            let Some(path) = path.finish() else { continue };
                            surface.set_fill(None);
                            surface.set_stroke(Some(Stroke {
                                paint: rgb::Color::new(color[0], color[1], color[2]).into(),
                                width: *width,
                                ..Default::default()
                            }));
                            surface.draw_path(&path);
                            surface.set_stroke(None);
                        }
                        Op::Image { x, y, w, h, data } => {
                            let (Some(image), Some(size)) =
                                (load_image(data), krilla::geom::Size::from_wh(*w, *h))
                            else {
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
        document.finish().map_err(|e| format!("{e:?}"))
    }
}

fn fill(color: Rgb) -> Fill {
    Fill {
        paint: rgb::Color::new(color[0], color[1], color[2]).into(),
        opacity: NormalizedF32::ONE,
        rule: Default::default(),
    }
}
