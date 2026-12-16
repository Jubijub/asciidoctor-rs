//! Fonts: the theme's font catalog (`font_catalog`), registered with parley under the theme's
//! family names, from the fonts embedded in the binary (`GEM_FONTS_DIR/...`) or from files.
//!
//! The PDF base fonts a theme may name without a catalog (`Helvetica`, `Times-Roman`,
//! `Courier`) have no font file here: they are mapped to the embedded Noto Sans, Noto Serif and
//! M+ 1mn.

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

/// The PDF base fonts, and the embedded fonts that stand for them.
const BASE_FONTS: [(&str, &str); 3] = [
    ("Helvetica", "notosans"),
    ("Times-Roman", "notoserif"),
    ("Courier", "mplus1mn"),
];

const STYLES: [&str; 4] = ["normal", "bold", "italic", "bold_italic"];

/// The fonts of a document.
pub struct Fonts {
    pub cx: FontContext,
    /// The families registered.
    families: Vec<String>,
    /// The fallback families, from the theme (`font_fallbacks`).
    pub fallbacks: Vec<String>,
    /// The data of each font file, for the PDF, by the id of its blob.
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
        for (base, file) in BASE_FONTS {
            if !fonts.families.iter().any(|f| f == base) {
                for (style, suffix) in STYLES.iter().zip(STYLES) {
                    let name = format!("{file}-{suffix}-subset.ttf");
                    if let Some((_, bytes)) = EMBEDDED.iter().find(|(n, _)| *n == name) {
                        fonts.register(base, style, bytes.to_vec());
                    }
                }
            }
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
        let bytes = Arc::new(bytes);
        let blob = Blob::new(bytes.clone());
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
