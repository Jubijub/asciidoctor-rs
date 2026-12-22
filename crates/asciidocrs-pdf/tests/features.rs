//! Runs `asciidocrs-pdf` and checks what can be seen in the PDF without drawing it.

use std::io::Write;
use std::process::{Command, Stdio};

/// The PDF of a document given on the standard input (read as text, lossily) and the messages;
/// its paths are relative to `docs/showcase/pdf`.
fn convert(arguments: &[&str], source: &str) -> Result<(String, String), String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_asciidocrs-pdf"))
        .args(arguments)
        .args(["-o", "-", "-"])
        .current_dir(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/showcase/pdf"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(source.as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let messages = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        return Err(messages);
    }
    Ok((
        String::from_utf8_lossy(&output.stdout).into_owned(),
        messages,
    ))
}

fn pages(pdf: &str) -> usize {
    pdf.matches("/Type/Page/").count() + pdf.matches("/Type/Page>").count()
}

#[test]
fn archival() {
    let source = "= T\nJane Doe\n:lang: en\n\nText with *bold*.\n";
    for (level, part) in [("PDF/A", "2"), ("PDF/A-1b", "1"), ("PDF/A-3u", "3")] {
        let (pdf, _) = convert(&["-a", &format!("optimize={level}")], source).unwrap();
        assert!(
            pdf.contains(&format!("<pdfaid:part>{part}<")),
            "{level} isn't {part}"
        );
    }
    // a level that asks for a tagged PDF is refused rather than written wrongly
    let refused = convert(&["-a", "optimize=PDF/A-2a"], source).unwrap_err();
    assert!(refused.contains("PDF/A-2a isn't supported"), "{refused}");
    // as is a document that can't be one
    let refused = convert(&["-a", "optimize=PDF/A"], "\u{E123}\n").unwrap_err();
    assert!(refused.contains("can't be PDF/A"), "{refused}");
}

#[test]
fn covers_from_pdf_files() {
    let (without, _) = convert(&[], "= T\n:doctype: book\n\nText.\n").unwrap();
    let source = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/showcase/pdf/12-pdf-cover.adoc"
    ))
    .unwrap();
    let (with, messages) = convert(&[], &source).unwrap();
    assert_eq!(messages, "");
    let bare: String = source
        .lines()
        .filter(|l| !l.contains("cover-image"))
        .map(|l| format!("{l}\n"))
        .collect();
    let (bare, _) = convert(&[], &bare).unwrap();
    assert_eq!(pages(&with), pages(&bare) + 1);
    assert!(pages(&without) > 0);
}

/// Only the command line can allow reading URLs (as in Asciidoctor).
#[test]
fn remote_images_need_the_command_line() {
    let source = "= T\n:allow-uri-read:\n\nimage::http://127.0.0.1:9/a.png[]\n";
    let (_, messages) = convert(&[], source).unwrap();
    assert!(
        messages.contains("allow-uri-read attribute not enabled"),
        "{messages}"
    );
    let (_, messages) = convert(&["-a", "allow-uri-read"], source).unwrap();
    assert!(
        messages.contains("could not retrieve remote image"),
        "{messages}"
    );
}

/// The base fonts are embedded as their free clones, with the others for what these lack.
#[test]
fn base_fonts() {
    let (pdf, _) = convert(&["-a", "pdf-theme=base"], "A `b`\n").unwrap();
    assert!(pdf.contains("TeXGyreHeros") && pdf.contains("TeXGyreCursor"));
    assert!(!pdf.contains("NotoSans"));
    let (pdf, _) = convert(&["-a", "pdf-theme=base"], "Привет\n").unwrap();
    assert!(pdf.contains("NotoSans"));
}

#[test]
fn hyphenation_leaves_enough_letters() {
    let text = "characteristically incomprehensible internationalization ".repeat(20);
    let pdf = |header: &str| {
        let source = format!("= T\n:reproducible:\n{header}\n{text}\n");
        convert(&[], &source).unwrap().0
    };
    let plain = pdf("");
    assert_ne!(pdf(":hyphens: en\n"), plain);
    for side in ["before", "after"] {
        assert_eq!(
            pdf(&format!(":hyphens: en\n:hyphens-min-{side}: 30\n")),
            plain
        );
    }
}
