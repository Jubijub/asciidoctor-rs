//! A linter for AsciiDoc.
//!
//! Two kinds of rules:
//!
//! * style rules (`AD0xx`), on the syntax tree of the file alone; `asciidoc-format` fixes
//!   them all but `line-too-long`;
//! * rules about meaning (`AD1xx`), on the document as Asciidoctor (Ruby) reads it: the
//!   attributes its API sets, its includes expanded. They report only what is in the file
//!   itself (an included file is linted on its own).
//!
//! [`RULES`] lists them; [`Settings`] selects them from the `[lint]` table of an
//! `asciidoc.toml`.

mod meaning;
mod style;

use std::collections::BTreeSet;
use std::path::Path;

use asciidoc_format::config::LintConfig;

/// A rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub code: &'static str,
    pub name: &'static str,
    /// Whether it runs when the configuration doesn't select rules.
    pub default: bool,
    /// Whether `asciidoc-format` fixes what it finds.
    pub fixable: bool,
    pub summary: &'static str,
}

const fn rule(
    code: &'static str,
    name: &'static str,
    default: bool,
    fixable: bool,
    summary: &'static str,
) -> Rule {
    Rule {
        code,
        name,
        default,
        fixable,
        summary,
    }
}

/// The rules, by code.
pub const RULES: &[Rule] = &[
    rule(
        "AD001",
        "trailing-whitespace",
        true,
        true,
        "Whitespace at the end of a line (Asciidoctor ignores it)",
    ),
    rule(
        "AD002",
        "multiple-blank-lines",
        true,
        true,
        "More than one blank line in a row between blocks",
    ),
    rule(
        "AD003",
        "blocks-without-blank-line",
        true,
        true,
        "Two blocks with no blank line between them",
    ),
    rule(
        "AD004",
        "heading-style",
        true,
        true,
        "A section title that isn't in the `== Title` form (setext, Markdown `#`, a closing \
         marker, several spaces after the marker)",
    ),
    rule(
        "AD005",
        "blank-lines-at-edges",
        true,
        true,
        "Blank lines at the start or the end of the document",
    ),
    rule(
        "AD006",
        "missing-final-newline",
        true,
        true,
        "The document doesn't end with a line terminator",
    ),
    rule(
        "AD007",
        "line-too-long",
        false,
        false,
        "A line of prose longer than the line width",
    ),
    rule(
        "AD101",
        "section-level-skip",
        true,
        false,
        "A section more than one level below its parent (Asciidoctor: section title out of \
         sequence)",
    ),
    rule(
        "AD102",
        "level-0-section",
        true,
        false,
        "A level-0 section (`= Title`) in a document that isn't a book",
    ),
    rule(
        "AD103",
        "duplicate-id",
        true,
        false,
        "An id given to more than one element",
    ),
    rule(
        "AD104",
        "unresolved-xref",
        true,
        false,
        "A cross reference to an id the document doesn't have",
    ),
    rule(
        "AD105",
        "undefined-attribute",
        true,
        false,
        "A reference to an attribute that isn't set where it is",
    ),
    rule(
        "AD106",
        "unterminated-block",
        true,
        false,
        "A delimited block without its closing delimiter",
    ),
    rule(
        "AD107",
        "preprocessor",
        true,
        false,
        "An error of the preprocessor (an include that can't be read, an unterminated \
         conditional...)",
    ),
    rule(
        "AD108",
        "image-alt",
        false,
        false,
        "An image without alt text",
    ),
];

/// The rule with this code or name.
pub fn find_rule(key: &str) -> Option<&'static Rule> {
    RULES
        .iter()
        .find(|r| r.code.eq_ignore_ascii_case(key) || r.name == key)
}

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
        let resolve = |keys: &[String]| -> Result<Vec<&'static str>, String> {
            let mut codes = Vec::new();
            for key in keys {
                if key == "ALL" {
                    codes.extend(RULES.iter().map(|r| r.code));
                } else {
                    codes.push(
                        find_rule(key)
                            .ok_or_else(|| format!("unknown rule: {key}"))?
                            .code,
                    );
                }
            }
            Ok(codes)
        };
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
    let index = LineIndex::new(src);
    let mut found = Vec::new();
    // the style rules leave front matter (`---` or `+++` lines at the top) alone
    let (body, _) = asciidoc_parser::include::skip_front_matter(src);
    let front = src.len() - body.len();
    let mut style_found = Vec::new();
    style::check(body, settings, &mut style_found);
    found.extend(style_found.into_iter().map(|mut f| {
        f.start += front;
        f.end += front;
        f
    }));
    meaning::check(src, path, settings, &mut found);
    let mut diagnostics: Vec<Diagnostic> = found
        .into_iter()
        .filter(|f| settings.on(f.code))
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
