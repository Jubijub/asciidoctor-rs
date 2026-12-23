//! Syntax highlighting of source blocks, behind an interface of our own (`docs/converters.adoc`):
//! today [giallo], which uses the TextMate grammars and themes of VS Code and Shiki.
//!
//! The output follows Shiki's markup inside Asciidoctor's: each line is a
//! `<span class="line">`, each token a `<span>` with an inline `style` (`color:#D73A49`); with a
//! light and a dark theme, the dark values are CSS variables (`--shiki-dark`), which
//! [`STYLESHEET_DARK`] applies when the reader prefers a dark scheme.

pub mod themes;

use giallo::{FontStyle, HighlightOptions, Registry, Style, ThemeVariant};

/// The theme when the document names none.
pub const DEFAULT_THEME: &str = "github-light";

/// The rules the highlighted blocks need beside the default stylesheet: line numbers.
pub const STYLESHEET: &str = "pre.shiki .linenos{display:inline-block;margin-right:.75em;opacity:.35;-webkit-user-select:none;user-select:none}";

/// With a dark theme: its colours when the reader prefers a dark scheme.
pub const STYLESHEET_DARK: &str = "@media (prefers-color-scheme:dark){pre.shiki,pre.shiki span{color:var(--shiki-dark)!important;background-color:var(--shiki-dark-bg)!important;font-style:var(--shiki-dark-font-style)!important;font-weight:var(--shiki-dark-font-weight)!important;text-decoration:var(--shiki-dark-text-decoration)!important}}";

/// The themes of a document: one, or a light and a dark one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Themes {
    pub light: String,
    pub dark: Option<String>,
}

/// Highlighted source.
#[derive(Debug, Clone)]
pub struct Highlighted {
    /// The `style` of the `<pre>`: the background and text colours of the theme(s).
    pub pre_style: String,
    /// The HTML of each line: its tokens.
    pub lines: Vec<String>,
    /// The `style` of a highlighted line (the theme's line highlight colour), if it has one.
    pub highlight_style: Option<String>,
}

/// A token of highlighted code, for converters that don't write HTML (PDF).
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub text: String,
    /// `RRGGBB`.
    pub color: [u8; 3],
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

/// The tokens of each line of highlighted code, and the background and text colours of the
/// theme.
#[derive(Debug, Clone)]
pub struct Tokens {
    pub lines: Vec<Vec<Token>>,
    pub background: [u8; 3],
    pub foreground: [u8; 3],
}

fn rgb(color: &giallo::Color) -> [u8; 3] {
    rgb_of(&color.as_hex())
}

/// `#RRGGBB` or `#RGB`, whatever its opacity; black if it is something else.
fn rgb_of(hex: &str) -> [u8; 3] {
    let hex = hex.trim_start_matches('#');
    let digits: String = match hex.len() {
        3 | 4 => hex.chars().take(3).flat_map(|c| [c, c]).collect(),
        _ => hex.chars().take(6).collect(),
    };
    let v = u32::from_str_radix(&digits, 16).unwrap_or(0);
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

/// The grammars and themes.
pub struct Highlighter {
    registry: Registry,
}

impl Highlighter {
    /// Loads the built-in grammars and themes (a few tens of milliseconds).
    pub fn new() -> Option<Self> {
        let mut registry = Registry::builtin().ok()?;
        registry.link_grammars();
        Some(Self { registry })
    }

    /// Loads the grammars and themes with what the document asks for (`attr` gives its
    /// attributes; files are relative to its directory), and what is wrong with it:
    ///
    /// * `shiki-theme` (default `github-light`) and `shiki-theme-dark`: a theme's name, or a
    ///   VS Code theme file (`.json`);
    /// * `shiki-themesdir`: a folder of theme files, found by their names, as are those of the
    ///   user's folder ([`themes::user_folder`]); they go before the built-in ones;
    /// * `shiki-langs`: TextMate grammar files (JSON), separated by commas; one with the name
    ///   of a built-in grammar takes its place;
    /// * `shiki-lang-alias`: other names for languages, `alias=language`, separated by commas.
    pub fn for_document<'a>(
        attr: impl Fn(&str) -> Option<&'a str>,
    ) -> Option<(Self, Themes, Vec<String>)> {
        let mut registry = Registry::builtin().ok()?;
        let mut warnings = Vec::new();
        let docdir = std::path::Path::new(attr("docdir").unwrap_or("."));
        let list = |name: &str| {
            attr(name)
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
        };
        for file in list("shiki-langs") {
            let added = themes::read(&docdir.join(file)).and_then(|grammar| {
                registry
                    .add_grammar_from_bytes(grammar.to_string().as_bytes())
                    .map_err(|e| e.to_string())
            });
            if let Err(e) = added {
                warnings.push(format!("shiki-langs: {file}: {e}"));
            }
        }
        for item in list("shiki-lang-alias") {
            match item.split_once('=').map(|(a, l)| (a.trim(), l.trim())) {
                Some((alias, lang)) if registry.contains_grammar(lang) => {
                    registry.add_alias(lang, alias);
                }
                Some((_, lang)) => {
                    warnings.push(format!("shiki-lang-alias: unknown language: {lang}"));
                }
                None => warnings.push(format!("shiki-lang-alias: expected alias=language: {item}")),
            }
        }
        registry.link_grammars();
        let mut highlighter = Self { registry };
        let folders: Vec<std::path::PathBuf> = attr("shiki-themesdir")
            .filter(|dir| !dir.is_empty())
            .map(|dir| docdir.join(dir))
            .into_iter()
            .chain(themes::user_folder())
            .collect();
        let mut theme = |name: &str| -> Option<String> {
            let value = attr(name).filter(|value| !value.is_empty())?;
            let built_in = themes::plain_name(value);
            let file = if value.ends_with(".json") {
                docdir.join(value)
            } else if let Some(file) = themes::by_file_name(value, &folders) {
                file
            } else if highlighter.registry.contains_theme(&built_in) {
                return Some(built_in);
            } else if let Some(file) = themes::by_own_name(value, &folders) {
                file
            } else {
                warnings.push(format!(
                    "{name}: unknown theme: {value} (--list-shiki-themes lists them)"
                ));
                return None;
            };
            highlighter
                .add_theme_file(&file)
                .map_err(|e| warnings.push(format!("{name}: {}: {e}", file.display())))
                .ok()
        };
        let light = theme("shiki-theme").unwrap_or_else(|| DEFAULT_THEME.to_owned());
        let dark = theme("shiki-theme-dark");
        Some((highlighter, Themes { light, dark }, warnings))
    }

    /// Adds a theme from a VS Code theme file; returns its name here (its path: another theme
    /// may have the same name).
    pub fn add_theme_file(&mut self, path: &std::path::Path) -> Result<String, String> {
        let name = path.to_string_lossy().to_lowercase();
        let theme = themes::load(path, &name)?;
        self.registry
            .add_theme_from_bytes(theme.to_string().as_bytes())
            .map_err(|e| e.to_string())?;
        Ok(name)
    }

    /// Highlights `code` as `lang` with one theme, as tokens.
    pub fn tokens(&self, code: &str, lang: Option<&str>, theme: &str) -> Option<Tokens> {
        let lang = lang.unwrap_or("plain").to_lowercase();
        let options =
            HighlightOptions::new(&lang, ThemeVariant::Single(theme)).fallback_to_plain(true);
        let highlighted = self.registry.highlight(code, &options).ok()?;
        let ThemeVariant::Single(compiled) = &highlighted.theme else {
            return None;
        };
        let mut lines: Vec<Vec<Token>> = highlighted
            .tokens
            .iter()
            .map(|tokens| {
                tokens
                    .iter()
                    .filter_map(|t| match &t.style {
                        ThemeVariant::Single(style) => Some(Token {
                            text: t.text.clone(),
                            color: rgb(&style.foreground),
                            bold: style.font_style.contains(FontStyle::BOLD),
                            italic: style.font_style.contains(FontStyle::ITALIC),
                            underline: style.font_style.contains(FontStyle::UNDERLINE),
                        }),
                        ThemeVariant::Dual { .. } => None,
                    })
                    .collect()
            })
            .collect();
        lines.truncate(code.split('\n').count());
        Some(Tokens {
            lines,
            background: rgb(&compiled.default_style.background),
            foreground: rgb(&compiled.default_style.foreground),
        })
    }

    /// Highlights `code` as `lang` (plain text if it has no grammar for it).
    pub fn highlight(
        &self,
        code: &str,
        lang: Option<&str>,
        themes: &Themes,
    ) -> Option<Highlighted> {
        let lang = lang.unwrap_or("plain").to_lowercase();
        let variant = match &themes.dark {
            Some(dark) => ThemeVariant::Dual {
                light: themes.light.as_str(),
                dark: dark.as_str(),
            },
            None => ThemeVariant::Single(themes.light.as_str()),
        };
        let options = HighlightOptions::new(&lang, variant).fallback_to_plain(true);
        let highlighted = self.registry.highlight(code, &options).ok()?;
        let (pre_style, highlight_style) = match &highlighted.theme {
            ThemeVariant::Single(t) => (
                format!(
                    "background-color:{};color:{}",
                    t.default_style.background.as_hex(),
                    t.default_style.foreground.as_hex()
                ),
                t.highlight_background_color
                    .map(|c| format!("background-color:{}", c.as_hex())),
            ),
            ThemeVariant::Dual { light, dark } => (
                format!(
                    "background-color:{};--shiki-dark-bg:{};color:{};--shiki-dark:{}",
                    light.default_style.background.as_hex(),
                    dark.default_style.background.as_hex(),
                    light.default_style.foreground.as_hex(),
                    dark.default_style.foreground.as_hex()
                ),
                match (
                    light.highlight_background_color,
                    dark.highlight_background_color,
                ) {
                    (Some(l), Some(d)) => Some(format!(
                        "background-color:{};--shiki-dark-bg:{}",
                        l.as_hex(),
                        d.as_hex()
                    )),
                    _ => None,
                },
            ),
        };
        let mut lines: Vec<String> = highlighted
            .tokens
            .iter()
            .map(|tokens| {
                let mut html = String::new();
                for token in tokens {
                    let style = match &token.style {
                        ThemeVariant::Single(s) => css(s),
                        ThemeVariant::Dual { light, dark } => {
                            let mut style = css(light);
                            style.push_str(&format!(";--shiki-dark:{}", dark.foreground.as_hex()));
                            // the font properties the dark theme gives differently
                            let light_font = font_css(light.font_style);
                            for (k, (property, value)) in
                                font_css(dark.font_style).into_iter().enumerate()
                            {
                                if light_font[k].1 != value {
                                    style.push_str(&format!(";--shiki-dark-{property}:{value}"));
                                }
                            }
                            style
                        }
                    };
                    html.push_str(&format!("<span style=\"{style}\">"));
                    escape_into(&mut html, &token.text);
                    html.push_str("</span>");
                }
                html
            })
            .collect();
        // a line per line of the code, the tokenizer may give one more for a final newline
        lines.truncate(code.split('\n').count());
        Some(Highlighted {
            pre_style,
            lines,
            highlight_style,
        })
    }
}

/// The inline style of a token: its colour and font style.
fn css(style: &Style) -> String {
    let mut css = format!("color:{}", style.foreground.as_hex());
    for (property, value) in font_css(style.font_style) {
        if value != "normal" && value != "none" {
            css.push_str(&format!(";{property}:{value}"));
        }
    }
    css
}

/// The CSS properties of a font style (all three, `normal`/`none` when not set).
fn font_css(font: FontStyle) -> [(&'static str, &'static str); 3] {
    let decoration = match (
        font.contains(FontStyle::UNDERLINE),
        font.contains(FontStyle::STRIKETHROUGH),
    ) {
        (true, true) => "underline line-through",
        (true, false) => "underline",
        (false, true) => "line-through",
        (false, false) => "none",
    };
    [
        (
            "font-style",
            if font.contains(FontStyle::ITALIC) {
                "italic"
            } else {
                "normal"
            },
        ),
        (
            "font-weight",
            if font.contains(FontStyle::BOLD) {
                "bold"
            } else {
                "normal"
            },
        ),
        ("text-decoration", decoration),
    ]
}

fn escape_into(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

/// `resolve_lines_to_highlight`: the lines a `highlight` attribute names (`1-5, !2, 10`,
/// `1..5;!2;10`), relative to the first line number `start`; sorted.
pub fn lines_to_highlight(spec: &str, line_count: usize, start: i64) -> Vec<i64> {
    let spec: String = spec.chars().filter(|&c| c != ' ').collect();
    let entries: Vec<&str> = if spec.contains(',') {
        spec.split(',').collect()
    } else {
        spec.split(';').collect()
    };
    let to_i = |s: &str| -> i64 {
        let digits: String = s
            .chars()
            .enumerate()
            .take_while(|&(k, c)| c.is_ascii_digit() || (k == 0 && c == '-'))
            .map(|(_, c)| c)
            .collect();
        digits.parse().unwrap_or(0)
    };
    let mut lines: Vec<i64> = Vec::new();
    for entry in entries {
        let (negate, entry) = match entry.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, entry),
        };
        let delim = if entry.contains("..") {
            Some("..")
        } else if entry.contains('-') {
            Some("-")
        } else {
            None
        };
        match delim {
            Some(delim) => {
                let (from, to) = entry.split_once(delim).unwrap_or((entry, ""));
                let from = to_i(from);
                let to = match to_i(to) {
                    n if to.is_empty() || n < 0 => line_count as i64,
                    n => n,
                };
                if negate {
                    lines.retain(|l| !(from..=to).contains(l));
                } else {
                    for l in from..=to {
                        if !lines.contains(&l) {
                            lines.push(l);
                        }
                    }
                }
            }
            None if negate => lines.retain(|&l| l != to_i(entry)),
            None => {
                let line = to_i(entry);
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
        }
    }
    let shift = start - 1;
    let mut lines: Vec<i64> = lines.into_iter().map(|l| l - shift).collect();
    lines.sort_unstable();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_rust_with_github_light() {
        let h = Highlighter::new().unwrap();
        let themes = Themes {
            light: DEFAULT_THEME.to_owned(),
            dark: None,
        };
        let out = h.highlight("fn main() {}", Some("rust"), &themes).unwrap();
        assert_eq!(out.lines.len(), 1);
        assert!(out.lines[0].contains("<span style=\"color:#D73A49\">fn</span>"));
        assert!(out.pre_style.starts_with("background-color:#FFFFFF"));
    }

    #[test]
    fn dual_themes_use_css_variables() {
        let h = Highlighter::new().unwrap();
        let themes = Themes {
            light: "github-light".to_owned(),
            dark: Some("github-dark".to_owned()),
        };
        let out = h
            .highlight("fn x() {}\nlet y = 1;", Some("rust"), &themes)
            .unwrap();
        assert_eq!(out.lines.len(), 2);
        assert!(out.lines[0].contains("--shiki-dark:#F97583"));
        assert!(out.pre_style.contains("--shiki-dark-bg:"));
    }

    #[test]
    fn grammars_and_aliases_of_the_document() {
        let dir = std::env::temp_dir().join(format!("asciidocrs-shiki-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("toy.json"),
            r#"{"name": "toy", "scopeName": "source.toy", "patterns": [
                {"match": "\\bbegin\\b", "name": "keyword.control.toy"},
                {"include": "source.json"}]}"#,
        )
        .unwrap();
        let docdir = dir.to_str().unwrap().to_owned();
        let (h, themes, warnings) = Highlighter::for_document(|name| match name {
            "docdir" => Some(docdir.as_str()),
            "shiki-langs" => Some("toy.json, none.json"),
            "shiki-lang-alias" => Some("play=toy, x=nothing, y"),
            "shiki-theme" => Some("No-Theme"),
            "shiki-theme-dark" => Some("Github-Dark"),
            _ => None,
        })
        .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(themes.light, DEFAULT_THEME);
        assert_eq!(themes.dark.as_deref(), Some("github-dark"));
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert_eq!(
            warnings[3],
            "shiki-theme: unknown theme: No-Theme (--list-shiki-themes lists them)"
        );
        for lang in ["toy", "play"] {
            let out = h.highlight("begin true", Some(lang), &themes).unwrap();
            assert!(out.lines[0].contains("color:#D73A49;--shiki-dark:#F97583\">begin<"));
            assert!(out.lines[0].contains("color:#005CC5;--shiki-dark:#79B8FF\"> true<"));
        }
    }

    #[test]
    fn unknown_language_is_plain() {
        let h = Highlighter::new().unwrap();
        let themes = Themes {
            light: DEFAULT_THEME.to_owned(),
            dark: None,
        };
        let out = h.highlight("a < b", Some("nosuchlang"), &themes).unwrap();
        assert_eq!(out.lines, ["<span style=\"color:#24292E\">a &lt; b</span>"]);
    }

    #[test]
    fn resolves_lines_to_highlight() {
        assert_eq!(lines_to_highlight("1-5, !2, 10", 12, 1), [1, 3, 4, 5, 10]);
        assert_eq!(lines_to_highlight("2..", 4, 1), [2, 3, 4]);
        assert_eq!(lines_to_highlight("11;12", 3, 10), [2, 3]);
    }
}
