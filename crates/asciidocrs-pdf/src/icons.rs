//! Font Awesome icons, as prawn-icon provides them to asciidoctor-pdf: the solid (`fas`),
//! regular (`far`) and brands (`fab`) fonts, embedded, with the maps from the names of their
//! icons to their characters, and the names of Font Awesome 4 (`fa`) mapped to those sets.

use std::collections::HashMap;
use std::sync::OnceLock;

/// The icon sets, as `FontAwesomeIconSets`, and their fonts.
pub const SETS: [(&str, &[u8]); 3] = [
    ("fab", include_bytes!("../data/fonts/fa/fa-brands.ttf")),
    ("far", include_bytes!("../data/fonts/fa/fa-regular.ttf")),
    ("fas", include_bytes!("../data/fonts/fa/fa-solid.ttf")),
];

const MAPS: [(&str, &str); 3] = [
    ("fab", include_str!("../data/fonts/fa/fab.yml")),
    ("far", include_str!("../data/fonts/fa/far.yml")),
    ("fas", include_str!("../data/fonts/fa/fas.yml")),
];

const SHIMS: &str = include_str!("../data/fonts/fa/shims.yml");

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

fn maps() -> &'static HashMap<&'static str, HashMap<&'static str, char>> {
    static MAPS_CELL: OnceLock<HashMap<&'static str, HashMap<&'static str, char>>> =
        OnceLock::new();
    MAPS_CELL.get_or_init(|| {
        MAPS.iter()
            .map(|(set, yaml)| {
                let glyphs = entries(yaml)
                    .filter(|(key, _)| !key.starts_with("__"))
                    .filter_map(|(key, value)| {
                        let mut chars = value.chars();
                        let c = chars.next()?;
                        chars.next().is_none().then_some((key, c))
                    })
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

/// The set and name of an icon of Font Awesome 4 (`resolve_legacy_icon_name`, prawn-icon's
/// `shims.yml`).
pub fn legacy(name: &str) -> Option<(&'static str, &'static str)> {
    static SHIMS_CELL: OnceLock<HashMap<&'static str, (&'static str, &'static str)>> =
        OnceLock::new();
    SHIMS_CELL
        .get_or_init(|| {
            entries(SHIMS)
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
/// the names of Font Awesome 4, then those of the three sets); else a name with the prefix of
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
        // the other sets prawn-icon has (Foundation, Material Design) aren't embedded
        None if matches!(set, "fi" | "mdi") => None,
        None => match legacy(name) {
            Some((set, name)) => glyph(set, name).map(|c| (set, c)),
            None => SETS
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
        // the first of fab, far and fas to have it
        assert_eq!(resolve("heart", None, None).map(|(s, _)| s), Some("far"));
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
        assert!(resolve("no-such-icon", None, None).is_none());
    }
}
