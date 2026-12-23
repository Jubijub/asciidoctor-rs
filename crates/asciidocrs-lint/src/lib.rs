//! A linter for AsciiDoc.
//!
//! Two kinds of rules:
//!
//! * style rules (`AD0xx`), on the syntax tree of the file alone; `asciidocrs-format` fixes
//!   them all but `line-too-long`;
//! * rules about meaning (`AD1xx`), on the document as Asciidoctor (Ruby) reads it: the
//!   attributes its API sets, its includes expanded. They report only what is in the file
//!   itself (an included file is linted on its own).
//!
//! [`RULES`] lists them; [`Settings`] selects them from the `[lint]` table of an
//! `asciidoc.toml`.

mod builtin;
mod meaning;
mod style;

use std::collections::BTreeSet;
use std::path::Path;

use asciidocrs_format::config::{Config, LintConfig};

pub use asciidocrs_format::rules::{RULES, Rule, find_rule};

/// A problem found in a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub rule: &'static Rule,
    pub message: String,
    /// Its range in the source, in bytes.
    pub start: usize,
    pub end: usize,
    /// Where it starts: the 1-based line, and column in characters.
    pub line: usize,
    pub column: usize,
}

/// What to lint with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The codes of the rules to run.
    pub rules: BTreeSet<&'static str>,
    pub line_width: usize,
    /// Attributes taken as defined (those the documents are converted with).
    pub attributes: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            rules: RULES.iter().filter(|r| r.default).map(|r| r.code).collect(),
            line_width: 80,
            attributes: Vec::new(),
        }
    }
}

impl Settings {
    /// The settings of a `[lint]` table: `select` (else the default rules), plus
    /// `extend-select`, minus `ignore`. A rule is named by its code or name; `ALL` is every
    /// rule.
    pub fn from_config(config: &LintConfig, line_width: usize) -> Result<Settings, String> {
        let resolve = asciidocrs_format::rules::resolve;
        let mut rules: BTreeSet<&'static str> = match &config.select {
            Some(select) => resolve(select)?.into_iter().collect(),
            None => Settings::default().rules,
        };
        rules.extend(resolve(&config.extend_select)?);
        for code in resolve(&config.ignore)? {
            rules.remove(code);
        }
        Ok(Settings {
            rules,
            line_width,
            attributes: config.attributes.clone(),
        })
    }

    fn on(&self, code: &str) -> bool {
        self.rules.contains(code)
    }
}

/// Lints `src`, the document at `path` (which its includes resolve against; `None` for a
/// document without a file).
pub fn lint(src: &str, path: Option<&Path>, settings: &Settings) -> Vec<Diagnostic> {
    lint_with(src, path, settings, &Context::default())
}

/// How the document is converted, beyond its settings: what an editor knows of it
/// (`.asciidoctorconfig`, Antora).
#[derive(Default)]
pub struct Context<'a> {
    /// The attributes the document is converted with (as `asciidocrs_html::Options`').
    pub attributes: Vec<(String, Option<String>)>,
    /// The file of the include targets that aren't paths.
    pub resolve: Option<&'a Resolve<'a>>,
}

/// Gives the file of a target.
pub type Resolve<'a> = dyn Fn(&str) -> Option<std::path::PathBuf> + 'a;

/// [`lint`], for a document converted in a context.
pub fn lint_with(
    src: &str,
    path: Option<&Path>,
    settings: &Settings,
    context: &Context,
) -> Vec<Diagnostic> {
    let index = LineIndex::new(src);
    let mut found = Vec::new();
    // the style rules leave front matter (`---` or `+++` lines at the top) alone
    let (body, _) = asciidocrs_parser::include::skip_front_matter(src);
    let front = src.len() - body.len();
    let mut style_found = Vec::new();
    style::check(body, settings, &mut style_found);
    found.extend(style_found.into_iter().map(|mut f| {
        f.start += front;
        f.end += front;
        f
    }));
    meaning::check(src, path, settings, context, &mut found);
    let comments = Comments::read(src);
    let mut diagnostics: Vec<Diagnostic> = found
        .into_iter()
        .filter(|f| settings.on(f.code))
        .filter(|f| !comments.suppress(index.position(f.start).0, f.code))
        .map(|f| {
            let (line, column) = index.position(f.start);
            Diagnostic {
                rule: find_rule(f.code).expect("a known rule"),
                message: f.message,
                start: f.start,
                end: f.end,
                line,
                column,
            }
        })
        .collect();
    diagnostics.sort_by(|a, b| (a.start, a.rule.code).cmp(&(b.start, b.rule.code)));
    diagnostics.dedup_by(|a, b| a.start == b.start && a.rule == b.rule && a.message == b.message);
    diagnostics
}

/// A finding of a rule, before it is placed.
pub(crate) struct Finding {
    pub code: &'static str,
    pub message: String,
    pub start: usize,
    pub end: usize,
}

impl Finding {
    pub fn new(code: &'static str, start: usize, end: usize, message: impl Into<String>) -> Self {
        Finding {
            code,
            message: message.into(),
            start,
            end,
        }
    }
}

/// The lines of a source, to place an offset.
pub(crate) struct LineIndex<'s> {
    src: &'s str,
    starts: Vec<usize>,
}

impl<'s> LineIndex<'s> {
    pub fn new(src: &'s str) -> Self {
        let mut starts = vec![0];
        starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
        LineIndex { src, starts }
    }

    /// The 1-based line and column (in characters) of `offset`.
    pub fn position(&self, offset: usize) -> (usize, usize) {
        let offset = offset.min(self.src.len());
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let start = self.starts[line];
        let column = self.src[start..offset].chars().count() + 1;
        (line + 1, column)
    }

    /// The offset of the start of a 1-based line.
    pub fn line_start(&self, line: usize) -> usize {
        self.starts
            .get(line.saturating_sub(1))
            .copied()
            .unwrap_or(self.src.len())
    }
}

#[cfg(test)]
mod tests;

/// What the comments of a document turn off: rules, by line (`// asciidocrs-lint-disable`,
/// `-enable`, `-disable-next-line`, `-disable-file`, each followed by rule codes or names,
/// or by none for every rule), and the style rules the formatter fixes between
/// `// asciidocrs-format off` and `// asciidocrs-format on`.
#[derive(Debug, Default)]
pub(crate) struct Comments {
    /// For each 1-based line (index 0 unused): the rules off on it (`None`: all).
    lines: Vec<Vec<Option<&'static str>>>,
}

impl Comments {
    pub fn read(src: &str) -> Comments {
        let codes = |rest: &str| -> Vec<Option<&'static str>> {
            let keys: Vec<&str> = rest
                .split([' ', ',', '\t'])
                .filter(|k| !k.is_empty())
                .collect();
            if keys.is_empty() {
                vec![None]
            } else {
                keys.iter()
                    .filter_map(|k| find_rule(k).map(|r| Some(r.code)))
                    .collect()
            }
        };
        let fixable: Vec<Option<&'static str>> = RULES
            .iter()
            .filter(|r| r.fixable)
            .map(|r| Some(r.code))
            .collect();
        let mut lines = vec![Vec::new()];
        let mut active: Vec<Option<&'static str>> = Vec::new();
        let mut whole_file: Vec<Option<&'static str>> = Vec::new();
        let mut next_line: Vec<Option<&'static str>> = Vec::new();
        let mut format_off = false;
        for line in src.lines() {
            let mut off = active.clone();
            off.append(&mut next_line);
            if format_off {
                off.extend(fixable.iter().copied());
            }
            let comment = line
                .trim()
                .strip_prefix("//")
                .filter(|_| !line.trim().starts_with("///"))
                .map(str::trim);
            if let Some(comment) = comment {
                if let Some(rest) = comment.strip_prefix("asciidocrs-lint-disable-next-line") {
                    next_line = codes(rest);
                } else if let Some(rest) = comment.strip_prefix("asciidocrs-lint-disable-file") {
                    whole_file.extend(codes(rest));
                } else if let Some(rest) = comment.strip_prefix("asciidocrs-lint-disable") {
                    active.extend(codes(rest));
                } else if let Some(rest) = comment.strip_prefix("asciidocrs-lint-enable") {
                    let on = codes(rest);
                    if on == [None] {
                        active.clear();
                    } else {
                        active.retain(|c| !on.contains(c));
                    }
                } else if comment == "asciidocrs-format off" {
                    format_off = true;
                } else if comment == "asciidocrs-format on" {
                    format_off = false;
                }
            }
            lines.push(off);
        }
        for line in &mut lines {
            line.extend(whole_file.iter().copied());
        }
        Comments { lines }
    }

    /// Whether the rule `code` is off on a 1-based line.
    pub fn suppress(&self, line: usize, code: &str) -> bool {
        // a finding at the very end of the document is on its last line
        self.lines
            .get(line)
            .or(self.lines.last())
            .is_some_and(|off| off.iter().any(|c| c.is_none_or(|c| c == code)))
    }
}

/// Adds to `config` the rules its `per-file-ignores` turn off for `path`, the globs relative
/// to the directory of `config_file` (the configuration file `config` was read from).
fn apply_per_file_ignores(config: &mut Config, config_file: Option<&Path>, path: &Path) {
    let Some(base) = config_file.and_then(Path::parent) else {
        return;
    };
    let base = std::path::absolute(base).unwrap_or_else(|_| base.to_path_buf());
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let Ok(relative) = path.strip_prefix(&base) else {
        return;
    };
    let relative = relative.to_string_lossy().replace('\\', "/");
    let ignored: Vec<String> = config
        .lint
        .per_file_ignores
        .iter()
        .filter(|(glob, _)| asciidocrs_format::config::glob_match(glob, &relative))
        .flat_map(|(_, rules)| rules.iter().cloned())
        .collect();
    config.lint.ignore.extend(ignored);
}

/// The configuration for a document at `path`: that of `file`, else of the nearest
/// `asciidoc.toml` above the document (or none), with its `per-file-ignores` applied.
pub fn config_for(path: &Path, file: Option<&Path>) -> Result<Config, String> {
    let file = match file {
        Some(file) => Some(file.to_path_buf()),
        None => Config::find(path),
    };
    let mut config = match &file {
        Some(file) => Config::load(file)?,
        None => Config::default(),
    };
    apply_per_file_ignores(&mut config, file.as_deref(), path);
    Ok(config)
}

/// The settings of the linter and the formatting options for a document at `path`: the
/// nearest `asciidoc.toml` above it (or none), with its `per-file-ignores`.
pub fn settings_for(path: &Path) -> Result<(Settings, asciidocrs_format::Options), String> {
    let config = config_for(path, None)?;
    let settings = Settings::from_config(&config.lint, config.lint_line_width())?;
    Ok((settings, config.format_options()?))
}
