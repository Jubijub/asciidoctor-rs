use super::*;

/// The codes found in `src` with every rule on, with their lines.
fn found(src: &str) -> Vec<(&'static str, usize)> {
    let settings = Settings {
        rules: RULES.iter().map(|r| r.code).collect(),
        line_width: 40,
        attributes: Vec::new(),
    };
    lint(src, None, &settings)
        .into_iter()
        .map(|d| (d.rule.code, d.line))
        .collect()
}

#[test]
fn clean_document() {
    let src = "= Title\n:product: X\n\n== Section\n\nSee <<_section>>, {product}.\n\n* item\n\n----\ncode\n----\n";
    assert_eq!(found(src), []);
}

#[test]
fn style() {
    assert_eq!(found("text  \n"), [("AD001", 1)]);
    assert_eq!(found("a\n\n\n\nb\n"), [("AD002", 3), ("AD002", 4)]);
    assert_eq!(found("\n\na\n\n\n"), [("AD005", 1), ("AD005", 4)]);
    assert_eq!(found("a"), [("AD006", 1)]);
    // front matter is left alone; the line after it is the first of the document
    assert_eq!(found("---\nk: v  \n---\ntext  \n"), [("AD001", 4)]);
    assert_eq!(found("== S\ntext\n"), [("AD003", 2)]);
    assert_eq!(found("----\ncode // <1>\n----\n<1> The code.\n"), []);
    assert_eq!(found("Section\n-------\n\ntext\n"), [("AD004", 1)]);
    assert_eq!(found("## Section\n\ntext\n"), [("AD004", 1)]);
    assert_eq!(found("== Section ==\n\ntext\n"), [("AD004", 1)]);
    // a setext document title turns on compat-mode: it stays
    assert_eq!(found("Title\n=====\n\ntext\n"), []);
    // blank lines in verbatim content are content
    assert_eq!(found("----\na\n\n\nb\n----\n"), []);
    assert_eq!(
        found("one two three four five six seven eight nine ten\n"),
        [("AD007", 1)]
    );
}

#[test]
fn sections() {
    assert_eq!(found("== A\n\n==== B\n\ntext\n"), [("AD101", 3)]);
    assert_eq!(found("= Doc\n\n= Part\n\ntext\n"), [("AD102", 3)]);
    assert_eq!(
        found("= Doc\n:doctype: book\n\n= Part\n\n== Chapter\n\ntext\n"),
        []
    );
}

#[test]
fn ids_and_xrefs() {
    assert_eq!(found("[[a]]\npara\n\n[#a]\npara\n"), [("AD103", 4)]);
    assert_eq!(found("See <<nowhere>>.\n"), [("AD104", 1)]);
    assert_eq!(
        found("== The Title\n\nSee <<The Title>> and <<_the_title>>.\n"),
        []
    );
    assert_eq!(found("See xref:other.adoc#x[].\n"), []);
    assert_eq!(found("[[here]]Text. See <<here>>.\n"), []);
}

#[test]
fn attributes() {
    assert_eq!(found("{missing} and \\{escaped}\n"), [("AD105", 1)]);
    assert_eq!(found(":set: 1\n\n{set} {nbsp} {docname}\n"), []);
    // used before it is set
    assert_eq!(found("{later}\n\n:later: x\n"), [("AD105", 1)]);
    let settings = Settings {
        attributes: vec!["external".to_owned()],
        ..Settings::default()
    };
    assert!(lint("{external}\n", None, &settings).is_empty());
}

#[test]
fn blocks_and_preprocessor() {
    assert_eq!(found("----\ncode\n"), [("AD106", 1)]);
    assert_eq!(found("ifdef::x[]\ntext\n"), [("AD107", 2)]);
    assert_eq!(found("image::a.png[]\n"), [("AD108", 1)]);
    assert_eq!(found("image::a.png[A cat]\n"), []);
}

#[test]
fn settings_from_config() {
    let config = asciidoc_format::config::Config::parse(
        "[lint]\nselect = [\"ALL\"]\nignore = [\"line-too-long\", \"AD108\"]\n",
    )
    .unwrap();
    let settings = Settings::from_config(&config.lint, 80).unwrap();
    assert!(settings.rules.contains("AD101"));
    assert!(!settings.rules.contains("AD007"));
    assert!(!settings.rules.contains("AD108"));
    let config = asciidoc_format::config::Config::parse("[lint]\nignore = [\"nope\"]\n").unwrap();
    assert!(Settings::from_config(&config.lint, 80).is_err());
}
