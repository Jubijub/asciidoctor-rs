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
        config.format_options(),
        Options {
            line_width: 72,
            prose_wrap: ProseWrap::Sentence
        }
    );
    assert_eq!(config.lint.ignore, ["AD001"]);
    assert!(config::Config::parse("unknown = 1").is_err());
}
