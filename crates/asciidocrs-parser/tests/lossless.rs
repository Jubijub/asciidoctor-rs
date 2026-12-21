//! The syntax tree must be lossless: its text is the source, byte for byte.
//!
//! Besides hand-written cases, this parses every `.adoc` file of the sibling clones of the
//! workspace (asciidoc-lang, asciidoc-tck, asciidoctor, asciidoctor.js, asciidoctor.org), and
//! the AsciiDoc inputs of Asciidoctor's own test suite, when they are there, and lowers each to
//! the ASG, which must not panic. Those files are parsed again with their includes expanded:
//! the tree text is then the expanded text, and taking the included pieces out of it gives the
//! source back.

use std::path::{Path, PathBuf};

use asciidocrs_parser::{
    Attributes, FsLoader, Includes, asg, parse_document, parse_document_with_includes, parse_inline,
};

fn assert_lossless(src: &str, what: &str) {
    let parse = parse_document(src, Attributes::with_defaults());
    let text = parse.syntax().text().to_string();
    assert!(text == src, "{what}: the tree text differs from the source");
    let _ = asg::document(&parse);
    let parse = parse_inline(src);
    assert!(
        parse.syntax().text() == src,
        "{what}: the inline tree text differs from the source"
    );
}

/// Parses `src` with its includes resolved in `dir`.
fn assert_lossless_with_includes(src: &str, dir: &Path, what: &str) {
    let loader = FsLoader {
        base_dir: dir.to_owned(),
        jail: true,
    };
    let includes = Includes {
        loader: &loader,
        dir: ".".to_owned(),
        path: "<stdin>".to_owned(),
    };
    let parse = parse_document_with_includes(src, Attributes::with_defaults(), &includes);
    assert!(
        parse.syntax().text() == parse.source.as_str(),
        "{what}: the tree text differs from the expanded text"
    );
    assert!(
        parse.source_map.original(&parse.source) == src,
        "{what}: the expanded text without the included pieces differs from the source"
    );
    let _ = asg::document(&parse);
}

#[test]
fn hand_written_cases() {
    for src in [
        "",
        "\n",
        "\n\n\n",
        "  \n\t\n",
        "\u{FEFF}= Title\r\n\r\nbody  \r\n",
        "= Title\nAuthor Name <a@b.c>\nv1.0, 2026-01-01\n:a: b \\\n  continued\n// comment\n\nbody",
        "para\n// comment\nmore\n\n// trailing comment\n",
        "ifdef::x[]\nskipped\nendif::[]\nifndef::x[kept]\n\\ifdef::y[]\n",
        "ifdef::x[]\nunterminated",
        "endif::[]\n",
        "----\nunterminated listing",
        "****\n* a\n+\n----\ncode\n----\n** b\n\n. c\n****",
        "[source,ruby]\n.Title\n[[id]]\n----\nx\n----\n",
        "[discrete]\n== Heading\n\n'''\n\n<<<\n\nimage::a.png[Alt]\n",
        "== A\n\n=== B\n\ntext\n\n== C ==\n",
        "*a **b** c* _d_ `e` #f# \\*g* [.r]*h*",
        "NOTE: admonition\n\n  literal\n  lines\n",
        "[NOTE]\n====\nexample\n====\n\n--\nopen\n--\n",
        "```ruby\nputs 1\n```\n",
        "|===\n|a |b\n|===\n",
        "[source]\n",
        "*",
        "**\n**",
        "* \n*",
        "trailing whitespace only line\n   \nnext",
        "t1::\n  indented description\nt2:: d\n\nt3::\n\n  after blank\n",
        "* a\n// c\n* b\n\n// d\n\n* e\n<1> x\n<.> y\n",
        "> a *b*  \n>\n> > c\n// x\n> ----\n> d\n> ----\n>  \n> -- E, F\n\n\"q\n// c\nr\"\n-- s\n",
    ] {
        assert_lossless(src, &format!("{src:?}"));
    }
}

fn adoc_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') || name == "node_modules" {
            continue;
        }
        if path.is_dir() {
            adoc_files(&path, out);
        } else if path
            .extension()
            .is_some_and(|e| e == "adoc" || e == "asciidoc" || e == "asc")
        {
            out.push(path);
        }
    }
}

/// Checks every `(label, source, directory)`, reporting all failures at once. With a
/// directory, the source is also parsed with its includes resolved there.
fn assert_all_lossless(cases: &[(String, String, Option<PathBuf>)]) {
    let mut failures = Vec::new();
    for (label, src, dir) in cases {
        let result = std::panic::catch_unwind(|| {
            assert_lossless(src, label);
            if let Some(dir) = dir {
                assert_lossless_with_includes(src, dir, label);
            }
        });
        if let Err(e) = result {
            let message = e
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            failures.push(format!("{label}: {message}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

#[test]
fn corpus_from_sibling_clones() {
    let mut files = Vec::new();
    for clone in [
        "asciidoc-lang",
        "asciidoc-tck",
        "asciidoctor",
        "asciidoctor.js",
        "asciidoctor.org",
    ] {
        adoc_files(&workspace().join(clone), &mut files);
    }
    if files.is_empty() {
        eprintln!("no sibling clones found next to asciidoctor-rs; skipping the corpus");
        return;
    }
    let cases: Vec<_> = files
        .iter()
        .filter_map(|f| {
            let dir = f.parent()?.canonicalize().ok()?;
            Some((
                f.display().to_string(),
                std::fs::read_to_string(f).ok()?,
                Some(dir),
            ))
        })
        .collect();
    assert_all_lossless(&cases);
    eprintln!("{} files parsed losslessly", cases.len());
}

/// The AsciiDoc inputs written inline in Asciidoctor's test suite (`../asciidoctor/test`),
/// extracted by `scripts/extract-ruby-test-inputs.rb`. Needs Ruby (with Prism, Ruby >= 3.3).
#[test]
fn asciidoctor_test_suite_inputs() {
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/extract-ruby-test-inputs.rb");
    let test_dir = workspace().join("asciidoctor/test");
    if !test_dir.is_dir() {
        eprintln!("no ../asciidoctor clone; skipping its test suite inputs");
        return;
    }
    let output = match std::process::Command::new("ruby")
        .arg(&script)
        .arg(&test_dir)
        .output()
    {
        Ok(o) if o.status.success() => o.stdout,
        Ok(o) => panic!(
            "{} failed: {}",
            script.display(),
            String::from_utf8_lossy(&o.stderr)
        ),
        Err(e) => {
            eprintln!("cannot run ruby ({e}); skipping Asciidoctor's test suite inputs");
            return;
        }
    };
    let inputs: Vec<serde_json::Value> =
        serde_json::from_slice(&output).expect("JSON from the extractor");
    let dir = test_dir.canonicalize().ok();
    let cases: Vec<_> = inputs
        .iter()
        .map(|i| {
            (
                format!("{}:{}", i["file"].as_str().unwrap(), i["line"]),
                i["contents"].as_str().unwrap().to_owned(),
                dir.clone(),
            )
        })
        .collect();
    assert!(cases.len() > 1000, "only {} inputs extracted", cases.len());
    assert_all_lossless(&cases);
    eprintln!(
        "{} inputs of Asciidoctor's test suite parsed losslessly",
        cases.len()
    );
}

/// Documents made of random sequences of lines that start or end constructs, so that every
/// way they can follow each other is tried. Deterministic: a fixed seed.
#[test]
fn random_line_sequences() {
    const LINES: &[&str] = &[
        "",
        "  ",
        "text",
        "more *strong* _em_ `code` #mark#",
        "  indented",
        "\tindented",
        "= Title",
        "== Section",
        "=== Sub ===",
        "# Markdown",
        "Title",
        "=====",
        "-----",
        "~~~~~",
        "^^^^^",
        "+++++",
        "----",
        "....",
        "====",
        "****",
        "____",
        "++++",
        "--",
        "////",
        "|===",
        "```",
        "```ruby",
        "[source,ruby]",
        "[NOTE]",
        "[discrete]",
        "[normal]",
        "[comment]",
        "[verse]",
        "[listing]",
        "[quote, A, B]",
        "[[anchor]]",
        "[#id.role]",
        ".Block title",
        "// comment",
        "/// not a comment",
        "> quoted",
        "> > nested quote",
        ">",
        "> -- Author, Source",
        "> ----",
        "> * item",
        "\"air quote",
        "quote end\"",
        "\"\"",
        "-- Author, Source",
        ":attr: value",
        ":attr!:",
        ":long: a \\",
        "  continued",
        "* item",
        "** nested",
        "- dash",
        ". ordered",
        ".. nested",
        "1. one",
        "a. alpha",
        "iv) roman",
        "<1> callout",
        "<.> auto",
        "term:: description",
        "term::",
        "term;; semi",
        "+",
        "'''",
        "<<<",
        "- - -",
        "image::a.png[Alt]",
        "toc::[]",
        "NOTE: admonition",
        "ifdef::x[]",
        "ifndef::x[]",
        "ifdef::x[inline]",
        "endif::[]",
        "ifeval::[1 < 2]",
        "\\ifdef::y[]",
        "include::other.adoc[]",
        "café é",
        "\\*escaped* [.r]*s* **u**",
        "trailing   ",
        "\r",
    ];
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    // LOSSLESS_ITERATIONS=100000 cargo test --release random, for a longer run
    let iterations = std::env::var("LOSSLESS_ITERATIONS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(5000);
    for _ in 0..iterations {
        let n = 1 + (next() % 14) as usize;
        let mut src = String::new();
        for _ in 0..n {
            src.push_str(LINES[(next() % LINES.len() as u64) as usize]);
            src.push_str(if next() % 10 == 0 { "\r\n" } else { "\n" });
        }
        if next() % 3 == 0 {
            src.pop();
        }
        let result = std::panic::catch_unwind(|| assert_lossless(&src, "random"));
        assert!(result.is_ok(), "not lossless or panicked: {src:?}");
    }
}
