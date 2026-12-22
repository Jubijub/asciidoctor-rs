//! Formats every AsciiDoc file of the sibling clones (asciidoc-lang, asciidoc-tck,
//! asciidoctor, asciidoctor.js, asciidoctor.org) and the AsciiDoc inputs of Asciidoctor's test
//! suite, in each prose wrap mode: each must format (the result means the same as the source,
//! which `format` checks), and formatting the result must change nothing.

use std::path::{Path, PathBuf};

use asciidocrs_format::{Error, Options, ProseWrap, format};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn corpus() -> Vec<(String, String)> {
    let mut files = Vec::new();
    for clone in [
        "asciidoc-lang",
        "asciidoc-tck",
        "asciidoctor",
        "asciidoctor.js",
        "asciidoctor.org",
    ] {
        let dir = workspace().join(clone);
        if dir.is_dir() {
            files.extend(asciidocrs_format::config::documents(&dir));
        }
    }
    let mut cases: Vec<(String, String)> = files
        .iter()
        .filter_map(|f| Some((f.display().to_string(), std::fs::read_to_string(f).ok()?)))
        .collect();
    // the inputs of Asciidoctor's test suite, when Ruby can extract them
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/extract-ruby-test-inputs.rb");
    let test_dir = workspace().join("asciidoctor/test");
    if test_dir.is_dir()
        && let Ok(output) = std::process::Command::new("ruby")
            .arg(&script)
            .arg(&test_dir)
            .output()
        && output.status.success()
        && let Ok(serde_json::Value::Array(inputs)) = serde_json::from_slice(&output.stdout)
    {
        for (k, input) in inputs.iter().enumerate() {
            if let Some(src) = input["contents"].as_str() {
                let label = format!(
                    "{}:{} (#{k})",
                    input["file"].as_str().unwrap_or("?"),
                    input["line"]
                );
                cases.push((label, src.to_owned()));
            }
        }
    }
    cases
}

#[test]
fn corpus_formats_and_is_idempotent() {
    let cases = corpus();
    if cases.is_empty() {
        eprintln!("no sibling clones found next to asciidoctor-rs; skipping the corpus");
        return;
    }
    let mut failures = Vec::new();
    for prose_wrap in [
        ProseWrap::Wrap,
        ProseWrap::Sentence,
        ProseWrap::Never,
        ProseWrap::Keep,
    ] {
        let options = Options {
            line_width: 80,
            prose_wrap,
            ..Options::default()
        };
        let (mut changed, mut kept) = (0, 0);
        // the few whose delimiters are out of step (two examples of asciidoc-lang) are
        // formatted all the same, to exercise the formatter
        let anyway = Options {
            disabled: ["AD106"].into_iter().collect(),
            ..options.clone()
        };
        for (label, src) in &cases {
            let mut options = &options;
            let mut result = format(src, options);
            if let Err(e @ Error::OutOfStep { .. }) = &result {
                eprintln!("{prose_wrap:?}: {label}: {e}");
                options = &anyway;
                result = format(src, options);
            }
            match result {
                Ok(formatted) => {
                    changed += usize::from(formatted.text != *src);
                    if formatted.prose_kept {
                        kept += 1;
                        eprintln!("{prose_wrap:?}: prose kept: {label}");
                    }
                    match format(&formatted.text, options) {
                        Ok(again) if again.text == formatted.text => {}
                        Ok(_) => failures.push(format!("{prose_wrap:?}: not idempotent: {label}")),
                        Err(e) => {
                            failures.push(format!("{prose_wrap:?}: second pass: {label}: {e}"))
                        }
                    }
                }
                Err(e) => failures.push(format!("{prose_wrap:?}: {label}: {e}")),
            }
        }
        eprintln!(
            "{prose_wrap:?}: {} documents, {changed} changed, prose kept as written in {kept}",
            cases.len()
        );
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
