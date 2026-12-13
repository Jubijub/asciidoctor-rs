fn main() {
    let src = std::env::args().nth(1).unwrap();
    let parse = asciidoc_parser::parse_document(&src, asciidoc_parser::Attributes::with_defaults());
    print!("{:#?}", parse.syntax());
}
