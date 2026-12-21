fn main() {
    let src = std::env::args().nth(1).unwrap();
    let parse =
        asciidocrs_parser::parse_document(&src, asciidocrs_parser::Attributes::with_defaults());
    print!("{:#?}", parse.syntax());
}
