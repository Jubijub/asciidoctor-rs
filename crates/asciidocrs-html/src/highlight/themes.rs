//! The themes of the highlighter that aren't built in: VS Code theme files, read as VS Code
//! reads them, and the folders where they are found by their names.

use std::path::{Path, PathBuf};

use giallo::Registry;
use serde_json::{Map, Value, json};

/// How to add a theme, for the help of the commands.
pub const HOW_TO: &str = "\
Themes for highlighted code (:source-highlighter: shiki):
  --list-shiki-themes lists them; choose one with -a shiki-theme=NAME, or :shiki-theme: NAME
  in the document. To add a theme of VS Code:
    1. Install it in VS Code, choose it, and run the command \"Developer: Generate Color
       Theme From Current Settings\" (or find its .json file, in the \"themes\" folder of the
       extension, under ~/.vscode/extensions).
    2. Save the file as my-theme.json in ~/.config/asciidocrs/themes
       (Windows: %APPDATA%\\asciidocrs\\themes).
    3. Name it: -a shiki-theme=my-theme
  A project can have its own folder: -a shiki-themesdir=DIR.";

/// The built-in themes (giallo doesn't list them).
const BUILT_IN: &[&str] = &[
    "andromeeda",
    "aurora-x",
    "ayu-dark",
    "ayu-light",
    "ayu-mirage",
    "catppuccin-frappe",
    "catppuccin-latte",
    "catppuccin-macchiato",
    "catppuccin-mocha",
    "dark-plus",
    "dracula",
    "dracula-soft",
    "everforest-dark",
    "everforest-light",
    "github-dark",
    "github-dark-default",
    "github-dark-dimmed",
    "github-dark-high-contrast",
    "github-light",
    "github-light-default",
    "github-light-high-contrast",
    "gruvbox-dark-hard",
    "gruvbox-dark-medium",
    "gruvbox-dark-soft",
    "gruvbox-light-hard",
    "gruvbox-light-medium",
    "gruvbox-light-soft",
    "horizon",
    "horizon-bright",
    "houston",
    "kanagawa-dragon",
    "kanagawa-lotus",
    "kanagawa-wave",
    "laserwave",
    "light-plus",
    "material-theme",
    "material-theme-darker",
    "material-theme-lighter",
    "material-theme-ocean",
    "material-theme-palenight",
    "min-dark",
    "min-light",
    "monokai",
    "night-owl",
    "night-owl-light",
    "nord",
    "one-dark-pro",
    "one-light",
    "plastic",
    "poimandres",
    "red",
    "rose-pine",
    "rose-pine-dawn",
    "rose-pine-moon",
    "slack-dark",
    "slack-ochin",
    "snazzy-light",
    "solarized-dark",
    "solarized-light",
    "synthwave-84",
    "tokyo-night",
    "vesper",
    "vitesse-black",
    "vitesse-dark",
    "vitesse-light",
];

/// The user's folder of themes: `asciidocrs/themes` in `$XDG_CONFIG_HOME`, else in
/// `~/.config` (on macOS too), else in `%APPDATA%`.
pub fn user_folder() -> Option<PathBuf> {
    let folder = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let config = folder("XDG_CONFIG_HOME").or_else(|| {
        if cfg!(windows) {
            folder("APPDATA")
        } else {
            folder("HOME").map(|home| home.join(".config"))
        }
    })?;
    Some(config.join("asciidocrs").join("themes"))
}

/// A name as it is looked for: `Tokyo Night`, `tokyo_night` and `tokyo-night` are the same.
pub(super) fn plain_name(name: &str) -> String {
    let name = name.trim().to_lowercase().replace([' ', '_'], "-");
    name.strip_suffix("-color-theme")
        .map_or(name.clone(), str::to_owned)
}

/// The theme files of a folder, with their names, in order.
fn files(folder: &Path) -> Vec<(String, PathBuf)> {
    let mut files: Vec<(String, PathBuf)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        })
        .filter_map(|path| Some((plain_name(path.file_stem()?.to_str()?), path)))
        .collect();
    files.sort();
    files
}

/// The file of a theme, by its name: that of the file.
pub(super) fn by_file_name(name: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    let name = plain_name(name);
    folders
        .iter()
        .flat_map(|folder| files(folder))
        .find_map(|(n, path)| (n == name).then_some(path))
}

/// The file of a theme, by the name it gives itself.
pub(super) fn by_own_name(name: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    let name = plain_name(name);
    folders
        .iter()
        .flat_map(|folder| files(folder))
        .find_map(|(_, path)| {
            let theme = read(&path).ok()?;
            (plain_name(theme.get("name")?.as_str()?) == name).then_some(path)
        })
}

/// A JSON file as VS Code reads its own: with comments and trailing commas.
pub(super) fn read(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&without_comments(&text)).map_err(|e| e.to_string())
}

/// JSON without its comments (spaces take their place, so positions stay) and trailing commas.
fn without_comments(text: &str) -> String {
    let mut out: Vec<u8> = Vec::with_capacity(text.len());
    let bytes = text.as_bytes();
    // the last comma, while only spaces and comments follow it
    let mut comma = None;
    let mut i = 0;
    if text.starts_with('\u{feff}') {
        i = 3;
    }
    while i < bytes.len() {
        let end = match &bytes[i..] {
            [b'"', ..] => {
                let mut k = i + 1;
                while k < bytes.len() && bytes[k] != b'"' {
                    k += if bytes[k] == b'\\' { 2 } else { 1 };
                }
                comma = None;
                let end = (k + 1).min(bytes.len());
                out.extend(&bytes[i..end]);
                i = end;
                continue;
            }
            [b'/', b'/', ..] => text[i..].find('\n').map_or(bytes.len(), |n| i + n),
            [b'/', b'*', ..] => text[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |n| i + 2 + n + 2),
            [b, ..] => {
                match b {
                    b',' => comma = Some(out.len()),
                    b'}' | b']' => {
                        if let Some(at) = comma.take() {
                            out[at] = b' ';
                        }
                    }
                    b if b.is_ascii_whitespace() => {}
                    _ => comma = None,
                }
                out.push(*b);
                i += 1;
                continue;
            }
            [] => break,
        };
        out.extend(
            bytes[i..end]
                .iter()
                .map(|&b| if b == b'\n' { b'\n' } else { b' ' }),
        );
        i = end;
    }
    // whole characters are kept or replaced
    String::from_utf8(out).unwrap_or_default()
}

/// A theme file as giallo wants it, named `name`: with the themes it includes, and VS Code's
/// default colours for those it doesn't set.
pub(super) fn load(path: &Path, name: &str) -> Result<Value, String> {
    let mut theme = with_included(path, 0)?;
    let colors = theme["colors"].as_object().cloned().unwrap_or_default();
    let rules = theme["tokenColors"].as_array().cloned().unwrap_or_default();
    if colors.is_empty() && rules.is_empty() {
        return Err("not a theme: no colors, no tokenColors".to_owned());
    }
    let global = |key: &str| {
        rules
            .iter()
            .filter(|rule| rule.get("scope").is_none())
            .find_map(|rule| rule["settings"].get(key).filter(|v| v.is_string()).cloned())
    };
    let background = (colors.get("editor.background").cloned())
        .or_else(|| colors.get("background").cloned())
        .or_else(|| global("background"));
    let kind = theme["type"].as_str().map(str::to_owned);
    let light = match (&kind, &background) {
        (Some(kind), _) => kind.to_lowercase().ends_with("light"),
        (None, Some(color)) => is_light(super::rgb_of(color.as_str().unwrap_or_default())),
        (None, None) => {
            let own = theme["name"].as_str().unwrap_or_default().to_lowercase();
            own.contains("light") || name.to_lowercase().contains("light")
        }
    };
    let (default_background, default_foreground) = if light {
        ("#FFFFFF", "#333333")
    } else {
        ("#1E1E1E", "#BBBBBB")
    };
    let foreground = (colors.get("editor.foreground").cloned())
        .or_else(|| colors.get("foreground").cloned())
        .or_else(|| global("foreground"));
    // the names without `editor.` are giallo's too: only those that count are given
    let mut given = Map::new();
    given.insert(
        "editor.background".to_owned(),
        background.unwrap_or_else(|| json!(default_background)),
    );
    given.insert(
        "editor.foreground".to_owned(),
        foreground.unwrap_or_else(|| json!(default_foreground)),
    );
    for key in [
        "editor.lineHighlightBackground",
        "editorLineNumber.foreground",
    ] {
        if let Some(color) = colors.get(key) {
            given.insert(key.to_owned(), color.clone());
        }
    }
    theme["name"] = json!(name);
    theme["type"] = json!(if light { "light" } else { "dark" });
    theme["colors"] = Value::Object(given);
    theme["tokenColors"] = Value::Array(rules);
    Ok(theme)
}

/// A theme file over the one it includes: its colours take the place of the other's, its rules
/// come after.
fn with_included(path: &Path, depth: usize) -> Result<Value, String> {
    let mut theme = read(path)?;
    let Some(fields) = theme.as_object_mut() else {
        return Err("not a theme".to_owned());
    };
    if fields.get("tokenColors").is_some_and(Value::is_string) {
        return Err(
            "its tokenColors are in another file (a TextMate theme): not supported".to_owned(),
        );
    }
    // VS Code leaves out what isn't a colour (`null`, an empty text)
    if let Some(colors) = fields.get_mut("colors").and_then(Value::as_object_mut) {
        colors.retain(|_, color| is_color(color));
    }
    let rules = fields.get_mut("tokenColors").and_then(Value::as_array_mut);
    for settings in rules
        .into_iter()
        .flatten()
        .filter_map(|rule| rule.get_mut("settings")?.as_object_mut())
    {
        settings.retain(|key, value| key == "fontStyle" || is_color(value));
    }
    let Some(included) = fields.get("include").and_then(Value::as_str) else {
        return Ok(theme);
    };
    if depth == 8 {
        return Err("too many themes include each other".to_owned());
    }
    let included = path.with_file_name("").join(included);
    let mut base = with_included(&included, depth + 1).map_err(|e| {
        let name = included.file_name().unwrap_or_default().to_string_lossy();
        format!("it includes {name}, to be copied with it: {e}")
    })?;
    for key in ["name", "type"] {
        if let Some(value) = fields.get(key) {
            base[key] = value.clone();
        }
    }
    if let Some(Value::Object(colors)) = fields.remove("colors") {
        match base.get_mut("colors").and_then(Value::as_object_mut) {
            Some(all) => all.extend(colors),
            None => base["colors"] = Value::Object(colors),
        }
    }
    if let Some(Value::Array(rules)) = fields.remove("tokenColors") {
        match base.get_mut("tokenColors").and_then(Value::as_array_mut) {
            Some(all) => all.extend(rules),
            None => base["tokenColors"] = Value::Array(rules),
        }
    }
    Ok(base)
}

/// `#RGB`, `#RGBA`, `#RRGGBB` or `#RRGGBBAA`.
fn is_color(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|v| v.strip_prefix('#'))
        .is_some_and(|hex| {
            matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

fn is_light([r, g, b]: [u8; 3]) -> bool {
    299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) > 127_500
}

/// The themes a document can name, as text: the built-in ones, then those of the folders
/// (`themesdir` is the `shiki-themesdir` attribute).
pub fn list(themesdir: Option<&str>) -> Result<String, String> {
    let registry = Registry::builtin().map_err(|e| e.to_string())?;
    let mut highlighter = super::Highlighter { registry };
    let kind = |highlighter: &super::Highlighter, name: &str| {
        highlighter.tokens("", None, name).map_or("", |t| {
            if is_light(t.background) {
                "light"
            } else {
                "dark"
            }
        })
    };
    highlighter.registry.link_grammars();
    let mut out = String::from("Built in:\n");
    for name in BUILT_IN {
        out.push_str(&format!("  {name:32}{}\n", kind(&highlighter, name)));
    }
    let folders = themesdir
        .map(PathBuf::from)
        .into_iter()
        .chain(user_folder());
    for folder in folders {
        out.push_str(&format!("\nIn {}:\n", folder.display()));
        let files = files(&folder);
        if files.is_empty() {
            out.push_str("  none (the theme files of VS Code, .json, go there: see --help)\n");
        }
        for (name, path) in files {
            let shown = match highlighter.add_theme_file(&path) {
                Ok(added) => kind(&highlighter, &added).to_owned(),
                Err(e) => format!("can't be used: {e}"),
            };
            out.push_str(&format!("  {name:32}{shown}\n"));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_themes_exist() {
        let registry = Registry::builtin().unwrap();
        for name in BUILT_IN {
            assert!(registry.contains_theme(name), "{name}");
        }
    }

    #[test]
    fn json_with_comments() {
        let text = "\u{feff}{ // a, \"b\"\n \"u\": \"http://x/*y*/,}\\\"\", /* é, */ \"l\": [1, 2, // z\n ], }";
        let value: Value = serde_json::from_str(&without_comments(text)).unwrap();
        assert_eq!(value, json!({"u": "http://x/*y*/,}\"", "l": [1, 2]}));
    }

    #[test]
    fn themes_as_vs_code_reads_them() {
        let dir = std::env::temp_dir().join(format!("asciidocrs-themes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        write(
            "base.json",
            r##"{"type": "dark", "colors": {"editor.background": "#101010", "editor.foreground": null},
                "tokenColors": [{"scope": "keyword", "settings": {"foreground": "#AA0000"}}]}"##,
        );
        write(
            "My Own-color-theme.json",
            r##"{"name": "Fancy Name", "include": "./base.json",
                "tokenColors": [{"scope": "keyword.control", "settings": {"foreground": "#BB0000", "background": ""}}]}"##,
        );
        write("alone.json", r#"{"include": "missing.json"}"#);
        write("loop.json", r#"{"include": "loop.json"}"#);
        write("other.json", r#"{"private": true}"#);
        let folders = [dir.clone()];
        let path = by_file_name("My Own", &folders).unwrap();
        assert_eq!(by_file_name("my-own", &folders).as_ref(), Some(&path));
        assert_eq!(by_own_name("fancy-name", &folders).as_ref(), Some(&path));
        assert_eq!(by_file_name("fancy-name", &folders), None);
        let theme = load(&path, "x").unwrap();
        assert_eq!(theme["colors"]["editor.background"], "#101010");
        assert_eq!(theme["colors"]["editor.foreground"], "#BBBBBB");
        assert_eq!(theme["tokenColors"].as_array().unwrap().len(), 2);
        let error = |name: &str| load(&dir.join(name), "x").unwrap_err();
        assert!(error("alone.json").contains("missing.json"));
        assert!(error("loop.json").contains("too many"));
        assert!(error("other.json").contains("not a theme"));
        let listed = list(dir.to_str()).unwrap();
        assert!(
            listed.contains("  catppuccin-mocha                dark\n"),
            "{listed}"
        );
        assert!(
            listed.contains("  github-light                    light\n"),
            "{listed}"
        );
        assert!(
            listed.contains("  my-own                          dark\n"),
            "{listed}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
