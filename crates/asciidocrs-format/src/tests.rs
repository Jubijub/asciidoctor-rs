use super::*;

fn fmt(src: &str) -> String {
    fmt_with(src, &Options::default())
}

fn fmt_with(src: &str, options: &Options) -> String {
    let out = format(src, options).expect("formats").text;
    // formatting is idempotent
    assert_eq!(format(&out, options).expect("formats again").text, out);
    out
}

fn width(line_width: usize, prose_wrap: ProseWrap) -> Options {
    Options {
        line_width,
        prose_wrap,
        ..Options::default()
    }
}

#[test]
fn trailing_whitespace_and_blank_lines() {
    assert_eq!(
        fmt("\n\n= Title  \n\npara  \n\n\n\nnext\t\n\n\n"),
        "= Title\n\npara\n\nnext\n"
    );
}

#[test]
fn verbatim_blank_lines_stay() {
    let src = "----\na  \n\n\n\nb\n----\n";
    assert_eq!(fmt(src), "----\na\n\n\n\nb\n----\n");
}

#[test]
fn blocks_that_touch_get_a_blank_line() {
    assert_eq!(
        fmt("== Section\nparagraph\n----\ncode\n----\n"),
        "== Section\n\nparagraph\n\n----\ncode\n----\n"
    );
}

#[test]
fn callout_lists_stay_under_their_block() {
    let src = "----\ncode // <1>\n----\n<1> The code.\n";
    assert_eq!(fmt(src), src);
}

#[test]
fn headings_in_the_equals_form() {
    assert_eq!(
        fmt("Doc Title\n=========\n\nSection\n-------\n\ntext\n"),
        "Doc Title\n=========\n\n== Section\n\ntext\n"
    );
    assert_eq!(fmt("## Markdown ##\n\ntext\n"), "== Markdown\n\ntext\n");
    assert_eq!(fmt("==   Spaced\n\ntext\n"), "== Spaced\n\ntext\n");
}

#[test]
fn prose_is_wrapped() {
    let src = "one two three four five six seven\neight nine ten\n";
    assert_eq!(
        fmt_with(src, &width(20, ProseWrap::Wrap)),
        "one two three four\nfive six seven eight\nnine ten\n"
    );
    assert_eq!(
        fmt_with(src, &width(20, ProseWrap::Never)),
        "one two three four five six seven eight nine ten\n"
    );
    assert_eq!(fmt_with(src, &width(20, ProseWrap::Keep)), src);
}

#[test]
fn sentences_one_per_line() {
    assert_eq!(
        fmt_with(
            "First one. Second, e.g. this\none! Third? Yes.\n",
            &width(80, ProseWrap::Sentence)
        ),
        "First one.\nSecond, e.g. this one!\nThird?\nYes.\n"
    );
}

#[test]
fn no_line_starts_like_other_syntax() {
    // `* b`, `1. c` and `-- d` would start a list item or a delimited block
    let src = "a xxxxxxxx * b xxxxxxxx 1. c xxxxxxxx -- dd\n";
    let out = fmt_with(src, &width(10, ProseWrap::Wrap));
    for line in out.lines().skip(1) {
        assert!(
            !line.starts_with("* ") && !line.starts_with("1. ") && line != "--",
            "{out:?}"
        );
    }
}

#[test]
fn hard_breaks_and_comments_keep_the_lines() {
    let src = "one +\ntwo three\n";
    assert_eq!(fmt_with(src, &width(80, ProseWrap::Never)), src);
    let src = "one\n// note\ntwo\n";
    assert_eq!(fmt_with(src, &width(80, ProseWrap::Never)), src);
    let src = "[%hardbreaks]\none\ntwo\n";
    assert_eq!(fmt_with(src, &width(80, ProseWrap::Never)), src);
    let src = "[verse]\none\ntwo\n";
    assert_eq!(fmt_with(src, &width(80, ProseWrap::Never)), src);
}

#[test]
fn macros_stay_whole() {
    let src = "see link:https://example.org[the example site] for more\n";
    let out = fmt_with(src, &width(20, ProseWrap::Wrap));
    assert!(
        out.contains("link:https://example.org[the example site]"),
        "{out:?}"
    );
}

#[test]
fn list_item_text_is_wrapped() {
    assert_eq!(
        fmt_with(
            "* one two three\nfour\n* five\n",
            &width(80, ProseWrap::Wrap)
        ),
        "* one two three four\n* five\n"
    );
}

#[test]
fn includes_are_not_joined() {
    let src = "text\ninclude::other.adoc[]\n";
    assert_eq!(fmt_with(src, &width(80, ProseWrap::Never)), src);
    let src = "text\nembed::https://example.org[]\n";
    assert_eq!(fmt_with(src, &width(80, ProseWrap::Never)), src);
}

#[test]
fn front_matter_stays() {
    let src = "---\ntitle: A  \nlayout: post\n---\n= Title\n\n\nText\nhere.\n";
    assert_eq!(
        fmt_with(src, &width(80, ProseWrap::Never)),
        "---\ntitle: A  \nlayout: post\n---\n= Title\n\nText here.\n"
    );
}

#[test]
fn crlf_is_kept() {
    assert_eq!(fmt("a  \r\n\r\n\r\nb\r\n"), "a\r\n\r\nb\r\n");
}

#[test]
fn config() {
    let config = config::Config::parse(
        "line-width = 72\n[format]\nprose-wrap = \"sentence\"\n[lint]\nignore = [\"AD001\"]\n",
    )
    .unwrap();
    assert_eq!(
        config.format_options().unwrap(),
        Options {
            line_width: 72,
            prose_wrap: ProseWrap::Sentence,
            ..Options::default()
        }
    );
    assert_eq!(config.lint.ignore, ["AD001"]);
    assert!(config::Config::parse("unknown = 1").is_err());
}

#[test]
fn delimiters_are_as_short_as_they_can_be() {
    assert_eq!(
        fmt("[source,ruby]\n--------\nputs 1\n--------\n\n|=====\n|a\n|=====\n"),
        "[source,ruby]\n----\nputs 1\n----\n\n|===\n| a\n|===\n"
    );
    // nested blocks of the same kind stay apart: the outer one is longer
    assert_eq!(
        fmt("==========\nOuter.\n\n======\nInner.\n======\n==========\n"),
        "=====\nOuter.\n\n====\nInner.\n====\n=====\n"
    );
    // a line of the content that would read as the shorter delimiter
    assert_eq!(
        fmt("......\n....\n......\n"),
        "......\n....\n......\n".replace("......", ".....")
    );
    // the open block and fences stay
    let src = "--\ntext\n--\n\n```ruby\nx\n```\n";
    assert_eq!(fmt(src), src);
}

#[test]
fn list_markers_are_canonical() {
    assert_eq!(
        fmt("- one\n- two\n** nested\n*** deeper\n"),
        "* one\n* two\n** nested\n*** deeper\n"
    );
    assert_eq!(fmt("1. one\n2. two\n3. three\n"), ". one\n. two\n. three\n");
    // numbers not from 1 in sequence, a start, or dots giving a style, stay
    for src in [
        "2. two\n3. three\n",
        "1. one\n3. three\n",
        "[start=1]\n1. one\n2. two\n",
        ". one\n... deep\n",
        "a. one\nb. two\n",
    ] {
        assert_eq!(fmt(src), src);
    }
}

#[test]
fn tables_are_aligned() {
    assert_eq!(
        fmt("|===\n|Name|Value\n\n|a|1\n|longer name|22\n|===\n"),
        "|===\n| Name        | Value\n\n| a           | 1\n| longer name | 22\n|===\n"
    );
    // a row over several lines, or cell specs, stay as written
    for src in [
        "|===\n|a\n|b\n\n|c\n|d\n|===\n",
        "|===\n2+|wide\n|a |b\n|===\n",
    ] {
        let out = fmt(src);
        assert!(!out.contains("| wide  "), "{out:?}");
    }
}

#[test]
fn rules_can_be_turned_off() {
    let options = Options {
        disabled: ["AD009", "AD010", "AD001"].into_iter().collect(),
        ..Options::default()
    };
    let src = "- item  \n\n------\ncode\n------\n";
    assert_eq!(fmt_with(src, &options), src);
}

#[test]
fn regions_can_be_turned_off() {
    let src = "a  \n\n// asciidocrs-format off\n- kept  \n\n\n\n|===\n|x|yy\n|===\n// asciidocrs-format on\n\n\n- changed\n";
    assert_eq!(
        fmt(src),
        "a\n\n// asciidocrs-format off\n- kept  \n\n\n\n|===\n|x|yy\n|===\n// asciidocrs-format on\n\n* changed\n"
    );
}

#[test]
fn delimiters_out_of_step_are_an_error() {
    let src = "== A\n\n----\na\n----\n\n----\n\n== B\n\n[source,c]\n----\nb\n----\n";
    let Err(Error::OutOfStep { line, message }) = format(src, &Options::default()) else {
        panic!("formatted");
    };
    assert_eq!(line, 7);
    assert!(message.contains("`== B` (line 9)"), "{message}");
    let options = Options {
        disabled: ["AD106"].into_iter().collect(),
        ..Options::default()
    };
    assert!(format(src, &options).is_ok());
}
