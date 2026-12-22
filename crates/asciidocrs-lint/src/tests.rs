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
    assert_eq!(
        found("== A\n\n==== B\n\ntext\n"),
        [("AD115", 1), ("AD101", 3)]
    );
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
    let config = asciidocrs_format::config::Config::parse(
        "[lint]\nselect = [\"ALL\"]\nignore = [\"line-too-long\", \"AD108\"]\n",
    )
    .unwrap();
    let settings = Settings::from_config(&config.lint, 80).unwrap();
    assert!(settings.rules.contains("AD101"));
    assert!(!settings.rules.contains("AD007"));
    assert!(!settings.rules.contains("AD108"));
    let config = asciidocrs_format::config::Config::parse("[lint]\nignore = [\"nope\"]\n").unwrap();
    assert!(Settings::from_config(&config.lint, 80).is_err());
}

#[test]
fn block_style() {
    assert_eq!(
        found("--------\ncode\n--------\n"),
        [("AD009", 1), ("AD009", 3)]
    );
    assert_eq!(found("- a\n- b\n"), [("AD010", 1), ("AD010", 2)]);
    assert_eq!(found("|===\n|a|bb\n|ccc|d\n|===\n"), [("AD011", 2)]);
}

#[test]
fn ruby_warnings() {
    assert_eq!(found("1. a\n3. b\n"), [("AD109", 2)]);
    assert_eq!(found("[start=3]\n4. a\n"), [("AD109", 2)]);
    assert_eq!(found("a. one\nc. two\n"), [("AD109", 2)]);
    // `<1>` has its callout: only the index is wrong
    assert_eq!(found("----\nx <1>\n----\n<2> wrong\n"), [("AD110", 4)]);
    assert_eq!(
        found("----\nx <1>\n----\n<1> one\n<2> two\n"),
        [("AD110", 5)]
    );
    assert_eq!(found("----\nx <1>\n----\n"), [("AD110", 2)]);
    assert_eq!(
        found("[cols=2]\n|===\n| a | b\n| c\n|===\n"),
        [("AD111", 4)]
    );
    assert_eq!(found("Text.footnote:nope[]\n"), [("AD112", 1)]);
    assert_eq!(found("Text.footnoteref:[a,b]\n"), [("AD112", 1)]);
    assert_eq!(found("[#a#b]\npara\n"), [("AD113", 1)]);
    assert_eq!(found("[.]\npara\n"), [("AD113", 1)]);
}

#[test]
fn optional_rules() {
    assert_eq!(found("== A\n\ntext\n\n== A\n\ntext\n"), [("AD114", 5)]);
    assert_eq!(found("== A\n\n=== B\n\ntext\n"), [("AD115", 1)]);
    assert_eq!(
        found(":mine: 1\n:toc:\n:used: 2\n\n{used}\n"),
        [("AD116", 1)]
    );
    assert_eq!(found("See link:https://example.org[].\n"), [("AD117", 1)]);
}

#[test]
fn comments_turn_rules_off() {
    assert_eq!(
        found("// asciidocrs-lint-disable-next-line AD001\na  \nb  \n"),
        [("AD001", 3)]
    );
    assert_eq!(
        found(
            "// asciidocrs-lint-disable trailing-whitespace\na  \n// asciidocrs-lint-enable\nb  \n"
        ),
        [("AD001", 4)]
    );
    assert_eq!(found("a  \n// asciidocrs-lint-disable-file\nb  \n"), []);
    // what the formatter leaves alone, the linter doesn't report
    assert_eq!(
        found("// asciidocrs-format off\n- a  \n// asciidocrs-format on\n"),
        []
    );
}

#[test]
fn experimental_macros() {
    assert_eq!(
        found("kbd:[0] btn:[OK]\nmenu:File[Save]\n"),
        [("AD118", 1), ("AD118", 1), ("AD118", 2)]
    );
    assert_eq!(found(":experimental:\n\nPress kbd:[0].\n"), []);
    // escaped, in code blocks, or not a macro
    assert_eq!(found("\\kbd:[0] and kbd: [0]\n\n----\nkbd:[0]\n----\n"), []);
}

#[test]
fn overlapping_markup() {
    assert_eq!(found("*a _b* c_\n"), [("AD119", 1)]);
    // tildes in code spans that touch
    assert_eq!(found("x\n`~/.a`/`~/.b`\n"), [("AD119", 2)]);
    assert_eq!(
        found("|===\n|a |`~/.a`/`~/.b`\n|===\n"),
        [("AD011", 2), ("AD119", 2)]
    );
    // nested, in passthroughs, or not markup there
    assert_eq!(found("*a _b_ c* `+~/.a+`/`+~/.b+`.\n"), []);
    assert_eq!(found("[subs=attributes]\n*a _b* c_\n"), []);
    assert_eq!(found("----\n*a _b* c_\n----\n"), []);
    assert_eq!(found("|===\nl|*a _b* c_\n|===\n"), []);
}

#[test]
fn long_code_fences() {
    assert_eq!(found("````ruby\nputs 1\n\nputs 2\n````\n"), [("AD120", 1)]);
    assert_eq!(found("```ruby\nputs 1\n```\n"), []);
    assert_eq!(found("----\n````\n----\n"), []);
}

#[test]
fn delimiters_out_of_step() {
    let section = |k: usize| format!("== S{k}\n\nText.\n\n[source,ruby]\n----\nputs {k}\n----\n\n");
    let head = "= T\n\n";
    let all: String = (1..=5).map(section).collect();
    let line = |src: &str, needle: &str| src[..src.find(needle).unwrap()].matches('\n').count() + 1;
    assert_eq!(found(&format!("{head}{}\n", all.trim_end())), []);
    // one too many, between two blocks: there, and nothing on the blocks after it
    let extra = format!(
        "{head}{}\n",
        all.replace("== S3", "----\n\n== S3").trim_end()
    );
    assert_eq!(found(&extra), [("AD106", line(&extra, "----\n\n== S3"))]);
    // one missing: where the block without it starts
    let missing = format!(
        "{head}{}\n",
        all.replace("puts 3\n----\n", "puts 3\n").trim_end()
    );
    assert_eq!(found(&missing), [("AD106", line(&missing, "puts 3") - 1)]);
    // front matter counts in the lines
    let front = format!("---\na: b\n---\n{extra}");
    assert!(found(&front).contains(&("AD106", line(&front, "----\n\n== S3"))));
    // a listing that runs to the end is only unterminated
    assert_eq!(found("text\n\n----\ncode\n"), [("AD106", 3)]);
    // in a cell
    assert_eq!(
        found("|===\na|\n----\nx\n----\n\n----\n|===\n"),
        [("AD106", 7)]
    );
}
