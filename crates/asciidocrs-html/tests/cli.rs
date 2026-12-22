//! The command line of `asciidoctor-rs` as Hugo runs Asciidoctor (`markup/asciidocext`): the
//! document on the standard input, the HTML on the standard output.

use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_asciidocrs"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn hugo_default_command() {
    let out = run(&["--no-header-footer", "-"], ":toc:\n\n== One\n\ntext\n");
    assert!(out.status.success());
    let html = String::from_utf8(out.stdout).unwrap();
    // Hugo takes the table of contents out of this element
    assert!(html.starts_with("<div id=\"toc\" class=\"toc\">"), "{html}");
    assert!(
        html.contains("<li><a href=\"#_one\">One</a></li>"),
        "{html}"
    );
}

#[test]
fn hugo_options() {
    let out = run(
        &[
            "-b",
            "xhtml5",
            "-a",
            "!toc",
            "--section-numbers",
            "--verbose",
            "--trace",
            "--safe-mode",
            "safe",
            "--base-dir",
            ".",
            "-r",
            "asciidoctor-diagram",
            "-",
        ],
        ":toc:\n\n== One\n\nA +\nbreak\n",
    );
    assert!(out.status.success());
    let html = String::from_utf8(out.stdout).unwrap();
    assert!(!html.contains("id=\"toc\""), "{html}");
    assert!(html.contains("1. One"), "{html}");
    assert!(html.contains("<br/>"), "{html}");
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains("cannot load the Ruby library asciidoctor-diagram"),
        "{err}"
    );
}

#[test]
fn failure_level() {
    let src = "----\nunterminated\n";
    assert!(run(&["--no-header-footer", "-"], src).status.success());
    let out = run(&["--failure-level", "warn", "--no-header-footer", "-"], src);
    assert!(!out.status.success());
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains("WARNING: <stdin>: line 1: unterminated block"),
        "{err}"
    );
}

#[test]
fn docbook() {
    let src = "= Title: Sub\nAda Lovelace\n:reproducible:\n\n[abstract]\nShort.\n\n== One\n\nSee <<_one>> and ((term >> other)).\n\n----\nx <1>\n----\n<1> note\n\nstem:[a < b]\n";
    let out = run(&["-b", "docbook5", "-"], src);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<?asciidoc-toc?>
<?asciidoc-numbered?>
<article xmlns="http://docbook.org/ns/docbook" xmlns:xl="http://www.w3.org/1999/xlink" version="5.0" xml:lang="en">
<info>
<title>Title</title>
<subtitle>Sub</subtitle>
<author>
<personname>
<firstname>Ada</firstname>
<surname>Lovelace</surname>
</personname>
</author>
<authorinitials>AL</authorinitials>
<abstract>
<simpara>Short.</simpara>
</abstract>
</info>
<section xml:id="_one">
<title>One</title>
<simpara>See <xref linkend="_one"/> and <indexterm>
<primary>term</primary>
<see>other</see>
</indexterm>term.</simpara>
<screen>x <co xml:id="CO1-1"/></screen>
<calloutlist>
<callout arearefs="CO1-1">
<para>note</para>
</callout>
</calloutlist>
<simpara><inlineequation><mathphrase><![CDATA[a < b]]></mathphrase></inlineequation></simpara>
</section>
</article>
"#
    );
}
