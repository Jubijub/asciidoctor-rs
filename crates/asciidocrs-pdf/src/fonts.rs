//! Fonts: the theme's font catalog (`font_catalog`), registered with parley under the theme's
//! family names, from the fonts embedded in the binary (`GEM_FONTS_DIR/...`) or from files.
//!
//! The PDF base fonts a theme may name without a catalog (`Helvetica`, `Times-Roman`,
//! `Courier`) aren't free fonts, and Prawn leaves them to the PDF reader: here, their free
//! clones of the same widths (TeX Gyre Heros, Termes and Cursor) are embedded, laid out with the
//! metrics Prawn has for the originals. For the characters these don't have (Greek, Cyrillic),
//! which Asciidoctor PDF can't show with the base fonts, Noto Sans, Noto Serif and M+ 1mn
//! stand in.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use parley::FontContext;
use parley::fontique::{
    Blob, Collection, CollectionOptions, FontInfoOverride, FontStyle, FontWeight, SourceCache,
};

use crate::theme::{FONTS_DIR, Theme, Value};

/// The fonts embedded in the binary: asciidoctor-pdf's subsets (`data/fonts`).
const EMBEDDED: &[(&str, &[u8])] = &[
    (
        "notoserif-regular-subset.ttf",
        include_bytes!("../data/fonts/notoserif-regular-subset.ttf"),
    ),
    (
        "notoserif-bold-subset.ttf",
        include_bytes!("../data/fonts/notoserif-bold-subset.ttf"),
    ),
    (
        "notoserif-italic-subset.ttf",
        include_bytes!("../data/fonts/notoserif-italic-subset.ttf"),
    ),
    (
        "notoserif-bold_italic-subset.ttf",
        include_bytes!("../data/fonts/notoserif-bold_italic-subset.ttf"),
    ),
    (
        "notosans-regular-subset.ttf",
        include_bytes!("../data/fonts/notosans-regular-subset.ttf"),
    ),
    (
        "notosans-bold-subset.ttf",
        include_bytes!("../data/fonts/notosans-bold-subset.ttf"),
    ),
    (
        "notosans-italic-subset.ttf",
        include_bytes!("../data/fonts/notosans-italic-subset.ttf"),
    ),
    (
        "notosans-bold_italic-subset.ttf",
        include_bytes!("../data/fonts/notosans-bold_italic-subset.ttf"),
    ),
    (
        "mplus1mn-regular-subset.ttf",
        include_bytes!("../data/fonts/mplus1mn-regular-subset.ttf"),
    ),
    (
        "mplus1mn-bold-subset.ttf",
        include_bytes!("../data/fonts/mplus1mn-bold-subset.ttf"),
    ),
    (
        "mplus1mn-italic-subset.ttf",
        include_bytes!("../data/fonts/mplus1mn-italic-subset.ttf"),
    ),
    (
        "mplus1mn-bold_italic-subset.ttf",
        include_bytes!("../data/fonts/mplus1mn-bold_italic-subset.ttf"),
    ),
    (
        "mplus1p-regular-fallback.ttf",
        include_bytes!("../data/fonts/mplus1p-regular-fallback.ttf"),
    ),
    (
        "notoemoji-subset.ttf",
        include_bytes!("../data/fonts/notoemoji-subset.ttf"),
    ),
];

/// A PDF base font: its name, the clone that is embedded for it, the embedded fonts that stand
/// in for the characters it doesn't have, and the metrics of the original.
struct BaseFont {
    name: &'static str,
    /// Its files (regular, bold, italic, bold italic).
    files: [&'static [u8]; 4],
    /// The family the other fonts are registered under, and what their files are called.
    stand_in: (&'static str, &'static str),
    ascender: i16,
    descender: i16,
    /// The height of the font's box (`FontBBox`) in each style, which makes the line height.
    heights: [i16; 4],
}

macro_rules! gyre {
    ($name:literal) => {
        [
            include_bytes!(concat!("../data/fonts/gyre/texgyre", $name, "-regular.otf")),
            include_bytes!(concat!("../data/fonts/gyre/texgyre", $name, "-bold.otf")),
            include_bytes!(concat!("../data/fonts/gyre/texgyre", $name, "-italic.otf")),
            include_bytes!(concat!(
                "../data/fonts/gyre/texgyre",
                $name,
                "-bolditalic.otf"
            )),
        ]
    };
}

/// The PDF base fonts; the metrics are those of the AFM files of Prawn (`data/fonts`).
const BASE_FONTS: [BaseFont; 3] = [
    BaseFont {
        name: "Helvetica",
        files: gyre!("heros"),
        stand_in: ("Helvetica (Noto Sans)", "notosans"),
        ascender: 718,
        descender: -207,
        heights: [931 + 225, 962 + 228, 931 + 225, 962 + 228],
    },
    BaseFont {
        name: "Times-Roman",
        files: gyre!("termes"),
        stand_in: ("Times-Roman (Noto Serif)", "notoserif"),
        ascender: 683,
        descender: -217,
        heights: [898 + 218, 935 + 218, 883 + 217, 921 + 218],
    },
    BaseFont {
        name: "Courier",
        files: gyre!("cursor"),
        stand_in: ("Courier (M+ 1mn)", "mplus1mn"),
        ascender: 629,
        descender: -157,
        heights: [805 + 250, 801 + 250, 805 + 250, 801 + 250],
    },
];

const STYLES: [&str; 4] = ["normal", "bold", "italic", "bold_italic"];
/// What the names of the embedded files call these styles.
const SUFFIXES: [&str; 4] = ["regular", "bold", "italic", "bold_italic"];

/// The fonts of a document.
pub struct Fonts {
    pub cx: FontContext,
    /// The families registered.
    families: Vec<String>,
    /// The fallback families, from the theme (`font_fallbacks`).
    pub fallbacks: Vec<String>,
    /// The data of each font file, for the PDF, by the id of the blob parley lays out with
    /// (which may be a copy with Prawn's metrics: see [`prawn_metrics`]).
    pub data: HashMap<u64, Arc<Vec<u8>>>,
    /// The metrics Prawn uses of each font, by the id of its blob.
    metrics: HashMap<u64, Metrics>,
}

/// The vertical metrics of a font as Prawn reads them (ttfunk): the OS/2 typographic ascender,
/// descender and line gap when the font has them, else those of `hhea`; in ems.
#[derive(Debug, Clone, Copy)]
pub struct Metrics {
    pub ascender: f32,
    pub descender: f32,
    pub line_gap: f32,
}

impl Metrics {
    /// `Font#height`: from the top of the ascender to the bottom of the line gap, in ems.
    pub fn height(&self) -> f32 {
        self.ascender - self.descender + self.line_gap
    }
}

/// The advance of a glyph in ems (`hmtx`, the last advance for the glyphs past
/// `numberOfHMetrics`), `None` if the font can't tell.
fn glyph_advance(data: &[u8], glyph: u32) -> Option<f32> {
    let u16_at =
        |o: usize| -> Option<u16> { Some(u16::from_be_bytes([*data.get(o)?, *data.get(o + 1)?])) };
    let u32_at = |o: usize| -> Option<u32> {
        Some(u32::from_be_bytes(data.get(o..o + 4)?.try_into().ok()?))
    };
    let tables = u16_at(4)? as usize;
    let table = |tag: &[u8; 4]| -> Option<usize> {
        (0..tables).find_map(|k| {
            let record = 12 + 16 * k;
            (data.get(record..record + 4)? == tag)
                .then(|| u32_at(record + 8).map(|o| o as usize))?
        })
    };
    let units = u16_at(table(b"head")? + 18)?;
    let metrics = u16_at(table(b"hhea")? + 34)? as u32;
    if units == 0 || metrics == 0 {
        return None;
    }
    let advance = u16_at(table(b"hmtx")? + 4 * glyph.min(metrics - 1) as usize)?;
    Some(f32::from(advance) / f32::from(units))
}

/// A copy of a TrueType font with the metrics Prawn lays out with, for parley to measure text
/// as Prawn does: Prawn (`Prawn::Fonts::TTF`) works in thousandths of an em, the advance of a
/// glyph and the ascender, descender and line gap truncated to whole thousandths
/// (`Integer(width * 1000 / units_per_em)`), and kerns with the pairs of the `kern` table. The
/// copy is a font of 1000 units per em with its `hmtx` advances so truncated and its other
/// metrics and kerning pairs scaled; its outlines aren't scaled, so the PDF draws the original
/// font. `None` when the font has nothing to change, or isn't one TrueType font.
fn prawn_metrics(data: &[u8]) -> Option<Vec<u8>> {
    let mut font = data.to_vec();
    let u16_at = |d: &[u8], o: usize| -> Option<u16> {
        Some(u16::from_be_bytes([*d.get(o)?, *d.get(o + 1)?]))
    };
    let u32_at = |o: usize| -> Option<u32> {
        Some(u32::from_be_bytes(data.get(o..o + 4)?.try_into().ok()?))
    };
    if !matches!(u32_at(0)?, 0x0001_0000 | 0x7472_7565) {
        return None; // a collection, or CFF outlines
    }
    let tables = u16_at(data, 4)? as usize;
    let table = |tag: &[u8; 4]| -> Option<usize> {
        (0..tables).find_map(|k| {
            let record = 12 + 16 * k;
            (data.get(record..record + 4)? == tag)
                .then(|| u32_at(record + 8).map(|o| o as usize))?
        })
    };
    let head = table(b"head")?;
    let units = u16_at(data, head + 18)?;
    if units == 0 {
        return None;
    }
    let scale = 1000.0 / f64::from(units);
    let set = |font: &mut Vec<u8>, at: usize, value: i64| -> Option<()> {
        let bytes = (value.clamp(i64::from(i16::MIN), i64::from(u16::MAX)) as u16).to_be_bytes();
        font.get_mut(at..at + 2)?.copy_from_slice(&bytes);
        Some(())
    };
    // `Integer()`: towards zero
    let trunc = |v: i64| (v as f64 * scale).trunc() as i64;
    let signed = |font: &[u8], at: usize| u16_at(font, at).map(|v| i64::from(v as i16));
    let unsigned = |font: &[u8], at: usize| u16_at(font, at).map(i64::from);
    set(&mut font, head + 18, 1000)?;
    let hhea = table(b"hhea")?;
    // ttfunk's ascent, descent and line gap: the typographic ones of `OS/2`, unless they are 0
    for (at, typographic) in [(4, 68), (6, 70), (8, 72)] {
        let v = table(b"OS/2")
            .and_then(|os2| signed(data, os2 + typographic))
            .filter(|v| *v != 0);
        let v = match v {
            Some(v) => v,
            None => signed(data, hhea + at)?,
        };
        set(&mut font, hhea + at, trunc(v))?;
    }
    let v = unsigned(data, hhea + 10)?;
    set(&mut font, hhea + 10, trunc(v))?;
    let metrics = u16_at(data, hhea + 34)? as usize;
    let hmtx = table(b"hmtx")?;
    for k in 0..metrics {
        let at = hmtx + 4 * k;
        let advance = unsigned(data, at)?;
        set(&mut font, at, trunc(advance))?;
        let bearing = signed(data, at + 2)?;
        set(&mut font, at + 2, trunc(bearing))?;
    }
    if let Some(os2) = table(b"OS/2") {
        // xAvgCharWidth, strikeout size and position, typographic and Windows metrics
        for at in [2, 26, 28, 68, 70, 72, 74, 76] {
            if let Some(v) = signed(data, os2 + at) {
                let v = if at >= 74 { v as u16 as i64 } else { v };
                set(&mut font, os2 + at, trunc(v))?;
            }
        }
    }
    if let Some(post) = table(b"post") {
        // underline position and thickness
        for at in [8, 10] {
            if let Some(v) = signed(data, post + at) {
                set(&mut font, post + at, trunc(v))?;
            }
        }
    }
    // the kerning pairs of a `kern` table (version 0), which Prawn scales without truncating
    // them, and only those of its first subtable (ttfunk's `kerning.tables.first`)
    if let Some(kern) = table(b"kern")
        && u16_at(data, kern) == Some(0)
        && u16_at(data, kern + 2)? > 0
    {
        set(&mut font, kern + 2, 1)?;
        let at = kern + 4;
        if u16_at(data, at + 4)? >> 8 == 0 {
            let pairs = u16_at(data, at + 6)? as usize;
            for k in 0..pairs {
                let value = at + 14 + 6 * k + 4;
                let v = signed(data, value)?;
                set(&mut font, value, (v as f64 * scale).round() as i64)?;
            }
        }
    }
    (font != data).then_some(font)
}

/// A copy of a font of 1000 units per em with another ascender, descender and line gap.
fn with_metrics(data: &[u8], metrics: [i16; 3]) -> Option<Vec<u8>> {
    let mut font = data.to_vec();
    let tables = u16::from_be_bytes(data.get(4..6)?.try_into().ok()?) as usize;
    for k in 0..tables {
        let record = data.get(12 + 16 * k..28 + 16 * k)?;
        let first = match &record[..4] {
            b"hhea" => 4,
            b"OS/2" => 68,
            _ => continue,
        };
        let table = u32::from_be_bytes(record[8..12].try_into().ok()?) as usize;
        for (k, value) in metrics.iter().enumerate() {
            let at = table + first + 2 * k;
            font.get_mut(at..at + 2)?
                .copy_from_slice(&value.to_be_bytes());
        }
    }
    Some(font)
}

/// The metrics of a TrueType or OpenType font from its tables.
fn read_metrics(data: &[u8]) -> Option<Metrics> {
    let u16_at =
        |o: usize| -> Option<u16> { Some(u16::from_be_bytes([*data.get(o)?, *data.get(o + 1)?])) };
    let i16_at = |o: usize| -> Option<i16> { u16_at(o).map(|v| v as i16) };
    let u32_at = |o: usize| -> Option<u32> {
        Some(u32::from_be_bytes([
            *data.get(o)?,
            *data.get(o + 1)?,
            *data.get(o + 2)?,
            *data.get(o + 3)?,
        ]))
    };
    let tables = u16_at(4)? as usize;
    let table = |tag: &[u8; 4]| -> Option<usize> {
        (0..tables).find_map(|k| {
            let record = 12 + 16 * k;
            (data.get(record..record + 4)? == tag)
                .then(|| u32_at(record + 8).map(|o| o as usize))?
        })
    };
    let head = table(b"head")?;
    let units = u16_at(head + 18)? as f32;
    let hhea = table(b"hhea");
    let os2 = table(b"OS/2");
    let pick = |os2_offset: usize, hhea_offset: usize| -> Option<f32> {
        let typo = os2.and_then(|o| i16_at(o + os2_offset)).filter(|v| *v != 0);
        typo.or_else(|| hhea.and_then(|h| i16_at(h + hhea_offset)))
            .map(|v| v as f32 / units)
    };
    Some(Metrics {
        ascender: pick(68, 4)?,
        descender: pick(70, 6)?,
        line_gap: pick(72, 8).unwrap_or(0.0),
    })
}

impl Fonts {
    /// The fonts of the theme's catalog (and the base fonts).
    pub fn new(theme: &Theme, fonts_dir: Option<&Path>) -> Fonts {
        let collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        });
        let mut fonts = Fonts {
            cx: FontContext {
                collection,
                source_cache: SourceCache::default(),
            },
            families: Vec::new(),
            fallbacks: Vec::new(),
            data: HashMap::new(),
            metrics: HashMap::new(),
        };
        if let Some(Value::Map(catalog)) = theme.get("font_catalog") {
            for (family, styles) in catalog {
                let Value::Map(styles) = styles else { continue };
                for style in STYLES {
                    if let Some(Value::Str(path)) = styles.get(style)
                        && let Some(bytes) = load(path, theme.dir.as_deref(), fonts_dir)
                    {
                        fonts.register(family, style, bytes);
                    }
                }
            }
        }
        for base in &BASE_FONTS {
            if fonts.families.iter().any(|f| f == base.name) {
                continue;
            }
            let (stand_in, file) = base.stand_in;
            for (k, style) in STYLES.into_iter().enumerate() {
                let height = base.ascender - base.descender;
                let metrics = [base.ascender, base.descender, base.heights[k] - height];
                let laid = with_metrics(base.files[k], metrics);
                fonts.register_as(base.name, style, base.files[k].to_vec(), laid);
                let name = format!("{file}-{}-subset.ttf", SUFFIXES[k]);
                if let Some((_, bytes)) = EMBEDDED.iter().find(|(n, _)| *n == name) {
                    fonts.register(stand_in, style, bytes.to_vec());
                }
            }
        }
        // the icon fonts, under the names of their sets (`fas`, `far`, `fab`)
        for (set, bytes) in crate::icons::SETS {
            fonts.register(set, "normal", bytes.to_vec());
        }
        if let Some(Value::Array(fallbacks)) = theme.get("font_fallbacks") {
            fonts.fallbacks = fallbacks
                .iter()
                .filter_map(|f| f.as_str().map(str::to_owned))
                .collect();
        }
        fonts
    }

    fn register(&mut self, family: &str, style: &str, bytes: Vec<u8>) {
        let laid = prawn_metrics(&bytes);
        self.register_as(family, style, bytes, laid);
    }

    /// Registers a font, and the copy of it to lay out with, if not itself.
    fn register_as(&mut self, family: &str, style: &str, bytes: Vec<u8>, laid: Option<Vec<u8>>) {
        let bytes = Arc::new(bytes);
        let blob = match laid {
            Some(metrics) => Blob::new(Arc::new(metrics)),
            None => Blob::new(bytes.clone()),
        };
        self.data.insert(blob.id(), bytes);
        let (weight, italic) = match style {
            "bold" => (700.0, false),
            "italic" => (400.0, true),
            "bold_italic" => (700.0, true),
            _ => (400.0, false),
        };
        self.cx.collection.register_fonts(
            blob,
            Some(FontInfoOverride {
                family_name: Some(family),
                weight: Some(FontWeight::new(weight)),
                style: Some(if italic {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                }),
                ..Default::default()
            }),
        );
        if !self.families.iter().any(|f| f == family) {
            self.families.push(family.to_owned());
        }
    }

    /// The glyph of a character in a font laid out with (its `cmap`), if it has one.
    pub fn glyph(&self, font: &parley::FontData, c: char) -> Option<u32> {
        use skrifa::MetadataProvider;
        let font = skrifa::FontRef::from_index(font.data.data(), font.index).ok()?;
        font.charmap()
            .map(c)
            .map(|g| g.to_u32())
            .filter(|&g| g != 0)
    }

    /// The advance of a glyph of a font laid out with, in ems, without kerning (its `hmtx`).
    pub fn advance(&self, font: &parley::FontData, glyph: u32) -> Option<f32> {
        glyph_advance(font.data.data(), glyph)
    }

    /// The metrics of a font Prawn would use.
    pub fn metrics(&mut self, font: &parley::FontData) -> Metrics {
        *self.metrics.entry(font.data.id()).or_insert_with(|| {
            read_metrics(font.data.data()).unwrap_or(Metrics {
                ascender: 0.8,
                descender: -0.2,
                line_gap: 0.0,
            })
        })
    }

    /// The families to look for the characters of a text in: that of `name`, the fallbacks of
    /// the theme, and for a base font the font that stands in for it.
    pub fn stack(&self, name: &str) -> Vec<String> {
        let family = self.family(name);
        let stand_in = BASE_FONTS
            .iter()
            .find(|b| b.name == family)
            .map(|b| b.stand_in.0)
            .filter(|s| self.families.iter().any(|f| f == s));
        std::iter::once(family)
            .chain(self.fallbacks.iter().cloned())
            .chain(stand_in.map(str::to_owned))
            .collect()
    }

    /// A family to use for `name`: itself if registered, else the base font standing for it.
    pub fn family(&self, name: &str) -> String {
        if self.families.iter().any(|f| f == name) {
            return name.to_owned();
        }
        let lower = name.to_lowercase();
        if lower.contains("courier") || lower.contains("mono") {
            "Courier".to_owned()
        } else if lower.contains("times") || lower.contains("serif") && !lower.contains("sans") {
            "Times-Roman".to_owned()
        } else {
            "Helvetica".to_owned()
        }
    }
}

/// The bytes of a font file of the catalog: embedded (`GEM_FONTS_DIR/...`), or a file relative
/// to the theme's directory or `pdf-fontsdir`.
fn load(path: &str, theme_dir: Option<&Path>, fonts_dir: Option<&Path>) -> Option<Vec<u8>> {
    if let Some(name) = path
        .strip_prefix(FONTS_DIR)
        .map(|p| p.trim_start_matches(['/', '\\']))
    {
        return EMBEDDED
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, b)| b.to_vec());
    }
    let candidates = [
        fonts_dir.map(|d| d.join(path)),
        theme_dir.map(|d| d.join(path)),
        Some(Path::new(path).to_owned()),
    ];
    candidates
        .into_iter()
        .flatten()
        .find_map(|p| std::fs::read(p).ok())
}
