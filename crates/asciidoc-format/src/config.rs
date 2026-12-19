//! The configuration of the formatter and the linter: an `asciidoc.toml` (or
//! `.asciidoc.toml`), found in the directory of a document or the nearest above it.
//!
//! ```toml
//! line-width = 80            # for both
//!
//! [format]
//! prose-wrap = "wrap"        # wrap, keep, sentence, never
//!
//! [lint]
//! select = ["ALL"]           # rule codes or names, or ALL (default: the default rules)
//! ignore = ["AD007"]
//! attributes = ["product"]   # set when converting (`-a product=...`)
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{Options, ProseWrap};

/// The names of a configuration file, in the order they are looked for.
pub const FILE_NAMES: &[&str] = &["asciidoc.toml", ".asciidoc.toml"];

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

    /// The formatting options it gives.
    pub fn format_options(&self) -> Options {
        let defaults = Options::default();
        Options {
            line_width: self
                .format
                .line_width
                .or(self.line_width)
                .unwrap_or(defaults.line_width),
            prose_wrap: self.format.prose_wrap.unwrap_or(defaults.prose_wrap),
        }
    }

    /// The line width of the linter.
    pub fn lint_line_width(&self) -> usize {
        self.lint
            .line_width
            .or(self.line_width)
            .unwrap_or(Options::default().line_width)
    }
}

/// The AsciiDoc documents under `path`: the file itself, or the `.adoc`, `.asciidoc`, `.asc`
/// and `.ad` files in the directory and below, hidden directories, `target` and
/// `node_modules` aside; sorted.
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
            } else if p
                .extension()
                .is_some_and(|e| matches!(e.to_str(), Some("adoc" | "asciidoc" | "asc" | "ad")))
            {
                found.push(p);
            }
        }
    }
    found.sort();
    found
}
