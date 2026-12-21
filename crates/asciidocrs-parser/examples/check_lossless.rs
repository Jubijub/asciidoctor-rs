//! Reads AsciiDoc on stdin and says whether its syntax tree is lossless (exit code 1 if not).
use std::io::Read;

fn main() {
    let mut src = String::new();
    std::io::stdin().read_to_string(&mut src).unwrap();
    let parse =
        asciidocrs_parser::parse_document(&src, asciidocrs_parser::Attributes::with_defaults());
    let text = parse.syntax().text().to_string();
    if text != src {
        println!("NOT LOSSLESS\nsource: {src:?}\ntree:   {text:?}");
        std::process::exit(1);
    }
}
