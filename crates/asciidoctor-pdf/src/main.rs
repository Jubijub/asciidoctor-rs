//! `asciidoctor-pdf`: converts AsciiDoc files to PDF, with the options of Ruby's `asciidoctor-pdf`.
//!
//! ```sh
//! asciidoctor-pdf doc.adoc                     # writes doc.pdf
//! asciidoctor-pdf -a pdf-theme=my.yml doc.adoc
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asciidoctor_pdf::convert::{Options, convert};

const USAGE: &str = "\
Usage: asciidoctor-pdf [OPTION]... FILE...
Converts AsciiDoc files to PDF.

  -o, --out-file FILE       write to FILE; default: the input with .pdf
  -a, --attribute NAME[=VALUE]
                            set a document attribute (NAME! unsets it); pdf-theme,
                            pdf-themesdir and pdf-fontsdir choose the theme and fonts
  -S, --safe-mode MODE      unsafe (the default), safe, server or secure: from safe on,
                            includes stay in the document's directory
      --theme THEME         the theme: a name, or a file ending in .yml
  -h, --help                show this help
  -V, --version             show the version
";

fn main() -> ExitCode {
    let mut options = Options::default();
    // unsafe by default, as Asciidoctor's CLI
    options.parse.safe = asciidoctor::SafeMode::Unsafe;
    let mut out_file: Option<String> = None;
    let mut inputs = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next().ok_or_else(|| {
                eprintln!("asciidoctor-pdf: {name} needs a value\n\n{USAGE}");
                ExitCode::FAILURE
            })
        };
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!(
                    "asciidoctor-pdf (asciidoctor-rs) {}",
                    env!("CARGO_PKG_VERSION")
                );
                return ExitCode::SUCCESS;
            }
            "-o" | "--out-file" => match value(&arg) {
                Ok(v) => out_file = Some(v),
                Err(code) => return code,
            },
            "-S" | "--safe-mode" => match value(&arg) {
                Ok(v) => match asciidoctor::SafeMode::from_name(&v) {
                    Some(mode) => options.parse.safe = mode,
                    None => {
                        eprintln!("asciidoctor-pdf: unknown safe mode {v}\n\n{USAGE}");
                        return ExitCode::FAILURE;
                    }
                },
                Err(code) => return code,
            },
            "-a" | "--attribute" => match value(&arg) {
                Ok(v) => options.parse.attributes.push(attribute(&v)),
                Err(code) => return code,
            },
            "--theme" => match value(&arg) {
                Ok(v) => options.theme = Some(v),
                Err(code) => return code,
            },
            _ if arg.starts_with('-') && arg != "-" => {
                eprintln!("asciidoctor-pdf: unknown option {arg}\n\n{USAGE}");
                return ExitCode::FAILURE;
            }
            _ => inputs.push(arg),
        }
    }
    if inputs.is_empty() {
        eprint!("{USAGE}");
        return ExitCode::FAILURE;
    }
    for input in &inputs {
        if let Err(e) = run(input, out_file.as_deref(), &options) {
            eprintln!("asciidoctor-pdf: {input}: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// `NAME`, `NAME=VALUE` or `NAME!` (unset).
fn attribute(arg: &str) -> (String, Option<String>) {
    match arg.split_once('=') {
        Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
        None if arg.ends_with('!') => (arg.to_owned(), None),
        None => (arg.to_owned(), Some(String::new())),
    }
}

fn run(input: &str, out_file: Option<&str>, options: &Options) -> Result<(), String> {
    let mut options = options.clone();
    let path = Path::new(input);
    let src = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_owned(),
        _ => PathBuf::from("."),
    };
    options.parse.base_dir = Some(dir.canonicalize().map_err(|e| e.to_string())?);
    options.parse.path = Some(input.to_owned());
    let pdf = convert(&src, &options)?;
    let out = match out_file {
        Some(out) => out.to_owned(),
        None => path.with_extension("pdf").to_string_lossy().into_owned(),
    };
    std::fs::write(out, pdf).map_err(|e| e.to_string())
}
