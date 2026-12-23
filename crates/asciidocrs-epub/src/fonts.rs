//! The fonts of asciidoctor-epub3 (`data/fonts`), by their paths in the publication.

/// The fonts, from their names: `fonts/<name>.ttf` in the publication and in `data`.
macro_rules! fonts {
    ($($name:literal),* $(,)?) => {
        &[$((
            concat!("fonts/", $name, ".ttf"),
            include_bytes!(concat!("../data/fonts/", $name, ".ttf")).as_slice(),
        )),*]
    };
}

const FONTS: &[(&str, &[u8])] = fonts![
    "assorted-icons",
    "awesome/fa-solid-900",
    "mplus1mn-bold-ascii",
    "mplus1mn-bolditalic-ascii",
    "mplus1mn-italic-ascii",
    "mplus1mn-regular-ascii-conums",
    "mplus1p-bold-latin-cyrillic",
    "mplus1p-bold-latin-ext",
    "mplus1p-bold-latin",
    "mplus1p-bold-multilingual",
    "mplus1p-light-latin-cyrillic",
    "mplus1p-light-latin-ext",
    "mplus1p-light-latin",
    "mplus1p-light-multilingual",
    "mplus1p-regular-latin-cyrillic",
    "mplus1p-regular-latin-ext",
    "mplus1p-regular-latin",
    "mplus1p-regular-multilingual",
    "notoserif-bold-latin-cyrillic",
    "notoserif-bold-latin-ext",
    "notoserif-bold-latin",
    "notoserif-bold-multilingual",
    "notoserif-bolditalic-latin-cyrillic",
    "notoserif-bolditalic-latin-ext",
    "notoserif-bolditalic-latin",
    "notoserif-bolditalic-multilingual",
    "notoserif-italic-latin-cyrillic",
    "notoserif-italic-latin-ext",
    "notoserif-italic-latin",
    "notoserif-italic-multilingual",
    "notoserif-regular-latin-cyrillic",
    "notoserif-regular-latin-ext",
    "notoserif-regular-latin",
    "notoserif-regular-multilingual",
];

/// The font at `path` (`fonts/notoserif-regular-latin.ttf`).
pub fn font(path: &str) -> Option<&'static [u8]> {
    FONTS
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, font)| *font)
}
