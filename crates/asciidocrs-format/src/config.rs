//! The configuration of the formatter and the linter: an `asciidoc.toml` (or
//! `.asciidoc.toml`), found in the directory of a document or the nearest above it.
//!
//! ```toml
//! line-width = 80            # for both
//!
//! [format]
//! prose-wrap = "wrap"        # wrap, keep, sentence, never
//! ignore = ["list-markers"]  # changes not to make (rule codes or names)
//!
//! [lint]
//! select = ["ALL"]           # rule codes or names, or ALL (default: the default rules)
//! ignore = ["AD007"]
//! attributes = ["product"]   # set when converting (`-a product=...`)
//!
//! [lint.per-file-ignores]
//! "docs/legacy/**" = ["AD004", "heading-style"]
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{Options, ProseWrap};

/// The names of a configuration file, in the order they are looked for.
const FILE_NAMES: &[&str] = &["asciidoc.toml", ".asciidoc.toml"];

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Config {
    /// The line width of both the formatter and the linter (`line-too-long`).
    pub line_width: Option<usize>,
    #[serde(default)]
    pub format: FormatConfig,
    #[serde(default)]
    pub lint: LintConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct FormatConfig {
    pub line_width: Option<usize>,
    pub prose_wrap: Option<ProseWrap>,
    /// The rules whose changes are not made.
    #[serde(default)]
    pub ignore: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct LintConfig {
    /// The rules to run (codes, names or `ALL`); the default rules when not given.
    pub select: Option<Vec<String>>,
    /// Rules to add to the selection.
    #[serde(default)]
    pub extend_select: Vec<String>,
    /// Rules not to run.
    #[serde(default)]
    pub ignore: Vec<String>,
    pub line_width: Option<usize>,
    /// Attributes the documents are converted with (`-a name`), which `undefined-attribute`
    /// takes as defined.
    #[serde(default)]
    pub attributes: Vec<String>,
    /// Rules not to run on the files a glob matches (relative to the configuration file's
    /// directory: `*` within a directory, `**` across them).
    #[serde(default)]
    pub per_file_ignores: std::collections::BTreeMap<String, Vec<String>>,
}

impl Config {
    /// Reads a configuration file.
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    /// The configuration file of `path` (a document or a directory): in its directory or the
    /// nearest above it.
    pub fn find(path: &Path) -> Option<PathBuf> {
        let start = if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent()?.to_path_buf()
        };
        let start = std::path::absolute(&start).unwrap_or(start);
        start.ancestors().find_map(|dir| {
            FILE_NAMES
                .iter()
                .map(|name| dir.join(name))
                .find(|p| p.is_file())
        })
    }

    /// The configuration of `path`: that of its file, or the defaults.
    pub fn for_path(path: &Path) -> Result<Config, String> {
        match Config::find(path) {
            Some(file) => Config::load(&file),
            None => Ok(Config::default()),
        }
    }

    /// The formatting options it gives (an error for an unknown rule in `ignore`).
    pub fn format_options(&self) -> Result<Options, String> {
        let defaults = Options::default();
        Ok(Options {
            line_width: self
                .format
                .line_width
                .or(self.line_width)
                .unwrap_or(defaults.line_width),
            prose_wrap: self.format.prose_wrap.unwrap_or(defaults.prose_wrap),
            disabled: crate::rules::resolve(&self.format.ignore)?
                .into_iter()
                .collect(),
        })
    }

    /// The line width of the linter.
    pub fn lint_line_width(&self) -> usize {
        self.lint
            .line_width
            .or(self.line_width)
            .unwrap_or(Options::default().line_width)
    }
}

/// Whether a file is an AsciiDoc document, by its extension: `.adoc`, `.asciidoc`, `.asc` or
/// `.ad`.
pub fn is_document(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| matches!(e.to_str(), Some("adoc" | "asciidoc" | "asc" | "ad")))
}

/// The AsciiDoc documents under `path`: the file itself, or the documents ([`is_document`])
/// in the directory and below, hidden directories, `target` and `node_modules` aside; sorted.
pub fn documents(path: &Path) -> Vec<PathBuf> {
    if !path.is_dir() {
        return vec![path.to_path_buf()];
    }
    let mut found = Vec::new();
    let mut dirs = vec![path.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if !name.starts_with('.') && name != "target" && name != "node_modules" {
                    dirs.push(p);
                }
            } else if is_document(&p) {
                found.push(p);
            }
        }
    }
    found.sort();
    found
}

/// Whether `path` (with `/` separators) matches a glob: `*` and `?` within a path
/// component, `**` across components.
pub fn glob_match(glob: &str, path: &str) -> bool {
    fn matches(g: &[u8], p: &[u8]) -> bool {
        match g.first() {
            None => p.is_empty(),
            // a last `**` takes all that is left
            Some(b'*') if g == b"**" => true,
            Some(b'*') if g.get(1) == Some(&b'*') => {
                // `**/` also matches nothing
                let rest = if g.get(2) == Some(&b'/') {
                    &g[3..]
                } else {
                    &g[2..]
                };
                (0..=p.len()).any(|k| (k == 0 || p[k - 1] == b'/') && matches(rest, &p[k..]))
                    || matches(&g[2..], p)
            }
            Some(b'*') => (0..=p.len())
                .take_while(|&k| k == 0 || p[k - 1] != b'/')
                .any(|k| matches(&g[1..], &p[k..])),
            Some(b'?') => !p.is_empty() && p[0] != b'/' && matches(&g[1..], &p[1..]),
            Some(&c) => p.first() == Some(&c) && matches(&g[1..], &p[1..]),
        }
    }
    matches(glob.as_bytes(), path.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::glob_match;

    #[test]
    fn globs() {
        for (glob, path, expected) in [
            ("docs/legacy/**", "docs/legacy/a.adoc", true),
            ("docs/legacy/**", "docs/legacy/sub/a.adoc", true),
            ("docs/legacy/**", "docs/other/a.adoc", false),
            ("**", "a/b.adoc", true),
            ("**/*.adoc", "a.adoc", true),
            ("**/*.adoc", "a/b/c.adoc", true),
            ("sub/**/*.adoc", "sub/b.adoc", true),
            ("sub/*", "sub/b.adoc", true),
            ("sub/*", "sub/c/b.adoc", false),
            ("*.adoc", "a/b.adoc", false),
            ("a?.adoc", "ab.adoc", true),
            ("a?.adoc", "a/.adoc", false),
        ] {
            assert_eq!(glob_match(glob, path), expected, "{glob} on {path}");
        }
    }
}
