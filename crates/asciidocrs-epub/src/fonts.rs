//! The fonts of asciidoctor-epub3 (`data/fonts`), by their paths in the publication.

/// The font at `path` (`fonts/notoserif-regular-latin.ttf`).
pub fn font(path: &str) -> Option<&'static [u8]> {
    Some(match path {
        "fonts/assorted-icons.ttf" => include_bytes!("../data/fonts/assorted-icons.ttf"),
        "fonts/awesome/fa-solid-900.ttf" => {
            include_bytes!("../data/fonts/awesome/fa-solid-900.ttf")
        }
        "fonts/mplus1mn-bold-ascii.ttf" => include_bytes!("../data/fonts/mplus1mn-bold-ascii.ttf"),
        "fonts/mplus1mn-bolditalic-ascii.ttf" => {
            include_bytes!("../data/fonts/mplus1mn-bolditalic-ascii.ttf")
        }
        "fonts/mplus1mn-italic-ascii.ttf" => {
            include_bytes!("../data/fonts/mplus1mn-italic-ascii.ttf")
        }
        "fonts/mplus1mn-regular-ascii-conums.ttf" => {
            include_bytes!("../data/fonts/mplus1mn-regular-ascii-conums.ttf")
        }
        "fonts/mplus1p-bold-latin-cyrillic.ttf" => {
            include_bytes!("../data/fonts/mplus1p-bold-latin-cyrillic.ttf")
        }
        "fonts/mplus1p-bold-latin-ext.ttf" => {
            include_bytes!("../data/fonts/mplus1p-bold-latin-ext.ttf")
        }
        "fonts/mplus1p-bold-latin.ttf" => include_bytes!("../data/fonts/mplus1p-bold-latin.ttf"),
        "fonts/mplus1p-bold-multilingual.ttf" => {
            include_bytes!("../data/fonts/mplus1p-bold-multilingual.ttf")
        }
        "fonts/mplus1p-light-latin-cyrillic.ttf" => {
            include_bytes!("../data/fonts/mplus1p-light-latin-cyrillic.ttf")
        }
        "fonts/mplus1p-light-latin-ext.ttf" => {
            include_bytes!("../data/fonts/mplus1p-light-latin-ext.ttf")
        }
        "fonts/mplus1p-light-latin.ttf" => include_bytes!("../data/fonts/mplus1p-light-latin.ttf"),
        "fonts/mplus1p-light-multilingual.ttf" => {
            include_bytes!("../data/fonts/mplus1p-light-multilingual.ttf")
        }
        "fonts/mplus1p-regular-latin-cyrillic.ttf" => {
            include_bytes!("../data/fonts/mplus1p-regular-latin-cyrillic.ttf")
        }
        "fonts/mplus1p-regular-latin-ext.ttf" => {
            include_bytes!("../data/fonts/mplus1p-regular-latin-ext.ttf")
        }
        "fonts/mplus1p-regular-latin.ttf" => {
            include_bytes!("../data/fonts/mplus1p-regular-latin.ttf")
        }
        "fonts/mplus1p-regular-multilingual.ttf" => {
            include_bytes!("../data/fonts/mplus1p-regular-multilingual.ttf")
        }
        "fonts/notoserif-bold-latin-cyrillic.ttf" => {
            include_bytes!("../data/fonts/notoserif-bold-latin-cyrillic.ttf")
        }
        "fonts/notoserif-bold-latin-ext.ttf" => {
            include_bytes!("../data/fonts/notoserif-bold-latin-ext.ttf")
        }
        "fonts/notoserif-bold-latin.ttf" => {
            include_bytes!("../data/fonts/notoserif-bold-latin.ttf")
        }
        "fonts/notoserif-bold-multilingual.ttf" => {
            include_bytes!("../data/fonts/notoserif-bold-multilingual.ttf")
        }
        "fonts/notoserif-bolditalic-latin-cyrillic.ttf" => {
            include_bytes!("../data/fonts/notoserif-bolditalic-latin-cyrillic.ttf")
        }
        "fonts/notoserif-bolditalic-latin-ext.ttf" => {
            include_bytes!("../data/fonts/notoserif-bolditalic-latin-ext.ttf")
        }
        "fonts/notoserif-bolditalic-latin.ttf" => {
            include_bytes!("../data/fonts/notoserif-bolditalic-latin.ttf")
        }
        "fonts/notoserif-bolditalic-multilingual.ttf" => {
            include_bytes!("../data/fonts/notoserif-bolditalic-multilingual.ttf")
        }
        "fonts/notoserif-italic-latin-cyrillic.ttf" => {
            include_bytes!("../data/fonts/notoserif-italic-latin-cyrillic.ttf")
        }
        "fonts/notoserif-italic-latin-ext.ttf" => {
            include_bytes!("../data/fonts/notoserif-italic-latin-ext.ttf")
        }
        "fonts/notoserif-italic-latin.ttf" => {
            include_bytes!("../data/fonts/notoserif-italic-latin.ttf")
        }
        "fonts/notoserif-italic-multilingual.ttf" => {
            include_bytes!("../data/fonts/notoserif-italic-multilingual.ttf")
        }
        "fonts/notoserif-regular-latin-cyrillic.ttf" => {
            include_bytes!("../data/fonts/notoserif-regular-latin-cyrillic.ttf")
        }
        "fonts/notoserif-regular-latin-ext.ttf" => {
            include_bytes!("../data/fonts/notoserif-regular-latin-ext.ttf")
        }
        "fonts/notoserif-regular-latin.ttf" => {
            include_bytes!("../data/fonts/notoserif-regular-latin.ttf")
        }
        "fonts/notoserif-regular-multilingual.ttf" => {
            include_bytes!("../data/fonts/notoserif-regular-multilingual.ttf")
        }
        _ => return None,
    })
}
