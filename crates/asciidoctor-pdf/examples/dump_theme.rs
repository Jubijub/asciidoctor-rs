//! Prints a theme as JSON: `cargo run -p asciidoctor-pdf --example dump_theme -- [NAME|FILE.yml]`.

fn main() {
    let arg = std::env::args().nth(1);
    let (name, dir) = match arg.as_deref() {
        Some(path) if path.ends_with(".yml") => {
            let path = std::path::Path::new(path);
            (
                path.file_name().map(|n| n.to_string_lossy().into_owned()),
                path.parent().map(std::path::Path::to_owned),
            )
        }
        other => (other.map(str::to_owned), None),
    };
    match asciidoctor_pdf::theme::Theme::load(name.as_deref(), dir.as_deref()) {
        Ok(theme) => println!("{}", theme.to_json()),
        Err(e) => {
            eprintln!("dump_theme: {e}");
            std::process::exit(1);
        }
    }
}
