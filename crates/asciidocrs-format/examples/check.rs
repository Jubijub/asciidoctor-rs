//! Formats a file without the fallback, and shows how the result parts from the source:
//! `cargo run -p asciidocrs-format --example check -- FILE [wrap|sentence|never|keep] [WIDTH]`.

use asciidocrs_format::{Options, ProseWrap, equivalent, format_unchecked};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let src = std::fs::read_to_string(&args[0]).expect("a readable file");
    let prose_wrap = match args.get(1).map(String::as_str) {
        Some("keep") => ProseWrap::Keep,
        Some("sentence") => ProseWrap::Sentence,
        Some("never") => ProseWrap::Never,
        _ => ProseWrap::Wrap,
    };
    let line_width = args.get(2).and_then(|w| w.parse().ok()).unwrap_or(80);
    let out = format_unchecked(
        &src,
        &Options {
            line_width,
            prose_wrap,
            ..Options::default()
        },
    );
    match equivalent(&src, &out) {
        Ok(()) => println!("equivalent"),
        Err(detail) => println!("{detail}"),
    }
}
