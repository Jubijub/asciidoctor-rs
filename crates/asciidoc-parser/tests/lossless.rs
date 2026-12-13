//! The syntax tree must be lossless: its text is the source, byte for byte.
//!
//! Besides hand-written cases, this parses every `.adoc` file of the sibling clones of the
//! workspace (asciidoc-lang, asciidoc-tck, asciidoctor, asciidoctor.org), when they are there,
//! and lowers each to the ASG, which must not panic.

use std::path::{Path, PathBuf};

use asciidoc_parser::{Attributes, asg, parse_document, parse_inline};

fn assert_lossless(src: &str, what: &str) {
    let parse = parse_document(src, Attributes::with_defaults());
    let text = parse.syntax().text().to_string();
    assert!(text == src, "{what}: the tree text differs from the source");
    let _ = asg::document(&parse.syntax(), src);
    let parse = parse_inline(src);
    assert!(
        parse.syntax().text() == src,
        "{what}: the inline tree text differs from the source"
    );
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

#[test]
fn corpus_from_sibling_clones() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut files = Vec::new();
    for clone in [
        "asciidoc-lang",
        "asciidoc-tck",
        "asciidoctor",
        "asciidoctor.org",
    ] {
        adoc_files(&workspace.join(clone), &mut files);
    }
    if files.is_empty() {
        eprintln!("no sibling clones found next to asciidoctor-rs; skipping the corpus");
        return;
    }
    let mut failures = Vec::new();
    for file in &files {
        let Ok(src) = std::fs::read_to_string(file) else {
            continue;
        };
        let result =
            std::panic::catch_unwind(|| assert_lossless(&src, &file.display().to_string()));
        if let Err(e) = result {
            let message = e
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            failures.push(format!("{}: {message}", file.display()));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} files failed:\n{}",
        failures.len(),
        files.len(),
        failures.join("\n")
    );
    eprintln!("{} files parsed losslessly", files.len());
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
        "[quote, A, B]",
        "[[anchor]]",
        "[#id.role]",
        ".Block title",
        "// comment",
        "/// not a comment",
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
