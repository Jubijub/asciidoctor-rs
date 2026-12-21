//! The linter and the formatter agree: once `asciidocrs-format` has formatted a document of
//! the sibling clones, the linter finds nothing it marks as fixed by the formatter.

use std::path::Path;

use asciidocrs_format::{Options, format};
use asciidocrs_lint::{RULES, Settings, lint};

#[test]
fn formatted_corpus_has_no_fixable_findings() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut files = Vec::new();
    for clone in [
        "asciidoc-lang",
        "asciidoc-tck",
        "asciidoctor",
        "asciidoctor.js",
        "asciidoctor.org",
    ] {
        let dir = workspace.join(clone);
        if dir.is_dir() {
            files.extend(asciidocrs_format::config::documents(&dir));
        }
    }
    if files.is_empty() {
        eprintln!("no sibling clones found next to asciidoctor-rs; skipping");
        return;
    }
    let settings = Settings {
        rules: RULES.iter().filter(|r| r.fixable).map(|r| r.code).collect(),
        ..Settings::default()
    };
    let mut failures = Vec::new();
    for file in &files {
        let Ok(src) = std::fs::read_to_string(file) else {
            continue;
        };
        let Ok(formatted) = format(&src, &Options::default()) else {
            continue;
        };
        for d in lint(&formatted.text, None, &settings) {
            failures.push(format!(
                "{}:{}:{}: {} {}",
                file.display(),
                d.line,
                d.column,
                d.rule.code,
                d.message
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} findings:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
