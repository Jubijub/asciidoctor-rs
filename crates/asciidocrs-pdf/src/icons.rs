//! Icon fonts, as prawn-icon provides them to asciidoctor-pdf (`IconSets`): Font Awesome's
//! solid (`fas`), regular (`far`) and brands (`fab`), Foundation (`fi`) and Material Design
//! (`mdi`), embedded, with the maps from the names of their icons to their characters, and the
//! names of Font Awesome 4 (`fa`) mapped to its sets.

use std::collections::HashMap;
use std::sync::OnceLock;

/// The icon sets (`IconSets`; the first three, `FontAwesomeIconSets`), and their fonts.
pub const SETS: [(&str, &[u8]); 5] = [
    ("fab", include_bytes!("../data/fonts/fa/fa-brands.ttf")),
    ("far", include_bytes!("../data/fonts/fa/fa-regular.ttf")),
    ("fas", include_bytes!("../data/fonts/fa/fa-solid.ttf")),
    (
        "fi",
        include_bytes!("../data/fonts/fi/foundation-icons.ttf"),
    ),
    (
        "mdi",
        include_bytes!("../data/fonts/mdi/materialdesignicons-webfont.ttf"),
    ),
];

const MAPS: [(&str, &str); 5] = [
    ("fab", include_str!("../data/fonts/fa/fab.yml")),
    ("far", include_str!("../data/fonts/fa/far.yml")),
    ("fas", include_str!("../data/fonts/fa/fas.yml")),
    ("fi", include_str!("../data/fonts/fi/fi.yml")),
    ("mdi", include_str!("../data/fonts/mdi/mdi.yml")),
];

const LEGACY: &str = include_str!("../data/fonts/fa/fa-legacy-mapping.yml");

/// The `key: 'value'` entries of one of prawn-icon's YAML maps.
fn entries(yaml: &str) -> impl Iterator<Item = (&str, &str)> {
    fn unquote(s: &str) -> &str {
        let s = s.trim();
        s.strip_prefix(['\'', '"'])
            .and_then(|s| s.strip_suffix(['\'', '"']))
            .unwrap_or(s)
    }
    yaml.lines().filter_map(move |line| {
        let line = line.trim();
        let (key, value) = line.split_once(": ")?;
        Some((unquote(key), unquote(value)))
    })
}

/// The character a value of the maps stands for: itself, or a YAML escape (`\uf100`,
/// `\U000F01C9`).
fn character(value: &str) -> Option<char> {
    let hex = value
        .strip_prefix("\\u")
        .or_else(|| value.strip_prefix("\\U"));
    if let Some(hex) = hex {
        return char::from_u32(u32::from_str_radix(hex, 16).ok()?);
    }
    let mut chars = value.chars();
    let c = chars.next()?;
    chars.next().is_none().then_some(c)
}

fn maps() -> &'static HashMap<&'static str, HashMap<&'static str, char>> {
    static MAPS_CELL: OnceLock<HashMap<&'static str, HashMap<&'static str, char>>> =
        OnceLock::new();
    MAPS_CELL.get_or_init(|| {
        MAPS.iter()
            .map(|(set, yaml)| {
                let glyphs = entries(yaml)
                    .filter(|(key, _)| !key.starts_with("__"))
                    .filter_map(|(key, value)| Some((key, character(value)?)))
                    .collect();
                (*set, glyphs)
            })
            .collect()
    })
}

/// The character of an icon of a set (`icon_font_glyph`).
pub fn glyph(set: &str, name: &str) -> Option<char> {
    maps().get(set)?.get(name).copied()
}

/// The set and name of an icon of Font Awesome 4 (`resolve_legacy_icon_name`, asciidoctor-pdf's
/// `fa-legacy-mapping.yml`).
pub fn legacy(name: &str) -> Option<(&'static str, &'static str)> {
    static LEGACY_CELL: OnceLock<HashMap<&'static str, (&'static str, &'static str)>> =
        OnceLock::new();
    LEGACY_CELL
        .get_or_init(|| {
            entries(LEGACY)
                .filter_map(|(key, value)| Some((key.strip_prefix("fa-")?, value.split_once('-')?)))
                .collect()
        })
        .get(name)
        .copied()
}

/// The set and character of an icon named with the prefix of its set (`fas-info-circle`).
pub fn prefixed(name: &str) -> Option<(&'static str, char)> {
    let (set, key) = name.split_once('-')?;
    let set = SETS.iter().find(|(s, _)| *s == set)?.0;
    Some((set, glyph(set, key)?))
}

/// The set and character of the icon of an `icon:` macro (`convert_inline_icon`): its target
/// (`name@set`), in its `set`, or in the document's `icon-set` (`fa` by default, which looks up
/// the names of Font Awesome 4, then those of its three sets); else a name with the prefix of
/// its set.
pub fn resolve(
    target: &str,
    set: Option<&str>,
    icon_set: Option<&str>,
) -> Option<(&'static str, char)> {
    let (name, set, explicit) = match target.split_once('@') {
        Some((name, set)) => (name, set, true),
        None => match set {
            Some(set) => (target, set, true),
            None => (target, icon_set.unwrap_or("fa"), false),
        },
    };
    let known = SETS.iter().find(|(s, _)| *s == set).map(|(s, _)| *s);
    let found = match known {
        Some(set) => glyph(set, name).map(|c| (set, c)),
        None => match legacy(name) {
            Some((set, name)) => glyph(set, name).map(|c| (set, c)),
            None => SETS[..3]
                .iter()
                .find_map(|(set, _)| glyph(set, name).map(|c| (*set, c))),
        },
    };
    found.or_else(|| if explicit { None } else { prefixed(name) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_resolve_as_prawn_icon() {
        assert_eq!(prefixed("fas-info-circle"), Some(("fas", '\u{f05a}')));
        // as Font Awesome 4 had it: solid
        assert_eq!(resolve("heart", None, None).map(|(s, _)| s), Some("fas"));
        assert_eq!(resolve("cog", None, None).map(|(s, _)| s), Some("fas"));
        assert_eq!(resolve("github", None, None).map(|(s, _)| s), Some("fab"));
        assert_eq!(
            resolve("lightbulb@far", None, None).map(|(s, _)| s),
            Some("far")
        );
        assert_eq!(
            resolve("fab-github", None, None).map(|(s, _)| s),
            Some("fab")
        );
        assert_eq!(resolve("fi-heart", None, None).map(|(s, _)| s), Some("fi"));
        assert_eq!(
            resolve("ab-testing@mdi", None, None),
            Some(("mdi", '\u{f01c9}'))
        );
        assert!(resolve("no-such-icon", None, None).is_none());
    }
}
