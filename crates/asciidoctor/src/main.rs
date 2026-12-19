//! `asciidoctor-rs`: converts AsciiDoc files to HTML 5, with the options of `asciidoctor`.
//!
//! ```sh
//! asciidoctor-rs doc.adoc            # writes doc.html
//! asciidoctor-rs -s -o - doc.adoc    # the body only, on stdout
//! asciidoctor-rs -a toc -a icons=font doc.adoc
//! ```

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asciidoctor::Options;

const USAGE: &str = "\
Usage: asciidoctor-rs [OPTION]... FILE...
Converts AsciiDoc files to HTML 5 (FILE - reads stdin).

  -s, --embedded            output the body content only, without <html>, <head> and the
                            header and footer
  -o, --out-file FILE       write to FILE (- for stdout); default: the input with .html
  -b, --backend BACKEND     html5 (the default) or xhtml5 (void elements closed with />,
                            boolean attributes with values)
  -a, --attribute NAME[=VALUE]
                            set a document attribute (NAME! unsets it; a trailing @ lets
                            the document change it)
  -S, --safe-mode MODE      unsafe (the default), safe, server or secure: from safe on,
                            includes stay in the document's directory
  -h, --help                show this help
  -V, --version             show the version
";

fn main() -> ExitCode {
    // unsafe by default, as Asciidoctor's CLI
    let mut options = Options {
        standalone: true,
        safe: asciidoctor::SafeMode::Unsafe,
        ..Default::default()
    };
    let mut out_file: Option<String> = None;
    let mut inputs: Vec<String> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next().ok_or_else(|| {
                eprintln!("asciidoctor-rs: {name} needs a value\n\n{USAGE}");
                ExitCode::FAILURE
            })
        };
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("asciidoctor-rs {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "-s" | "--embedded" | "--no-header-footer" => options.standalone = false,
            "-o" | "--out-file" => match value(&arg) {
                Ok(v) => out_file = Some(v),
                Err(code) => return code,
            },
            "-S" | "--safe-mode" => match value(&arg) {
                Ok(v) => match asciidoctor::SafeMode::from_name(&v) {
                    Some(mode) => options.safe = mode,
                    None => {
                        eprintln!("asciidoctor-rs: unknown safe mode {v}\n\n{USAGE}");
                        return ExitCode::FAILURE;
                    }
                },
                Err(code) => return code,
            },
            "-b" | "--backend" => match value(&arg).as_deref() {
                Ok("html5" | "html") => {}
                // `update_backend_attributes`: the html5 converter in XML syntax
                Ok("xhtml5" | "xhtml") => options
                    .attributes
                    .push(("htmlsyntax".to_owned(), Some("xml".to_owned()))),
                Ok(other) => {
                    eprintln!("asciidoctor-rs: unknown backend {other}\n\n{USAGE}");
                    return ExitCode::FAILURE;
                }
                Err(_) => return ExitCode::FAILURE,
            },
            "-a" | "--attribute" => match value(&arg) {
                Ok(v) => options.attributes.push(attribute(&v)),
                Err(code) => return code,
            },
            _ if arg.starts_with("--out-file=") => out_file = Some(arg[11..].to_owned()),
            _ if arg.starts_with("--attribute=") => options.attributes.push(attribute(&arg[12..])),
            _ if arg.starts_with('-') && arg != "-" => {
                eprintln!("asciidoctor-rs: unknown option {arg}\n\n{USAGE}");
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
            eprintln!("asciidoctor-rs: {input}: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// `NAME`, `NAME=VALUE` or `NAME!` (unset).
fn attribute(arg: &str) -> (String, Option<String>) {
    match arg.split_once('=') {
        Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
        None if arg.ends_with('!') || arg.ends_with("!@") => (arg.to_owned(), None),
        None => (arg.to_owned(), Some(String::new())),
    }
}

fn run(input: &str, out_file: Option<&str>, options: &Options) -> io::Result<()> {
    let mut options = options.clone();
    let src = if input == "-" {
        let mut src = String::new();
        io::stdin().read_to_string(&mut src)?;
        src
    } else {
        let path = Path::new(input);
        options.base_dir = Some(
            path.parent()
                .map(|p| {
                    if p.as_os_str().is_empty() {
                        PathBuf::from(".")
                    } else {
                        p.to_owned()
                    }
                })
                .unwrap_or_default()
                .canonicalize()?,
        );
        options.path = Some(input.to_owned());
        std::fs::read_to_string(path)?
    };
    let parse = asciidoctor::parse(&src, &options);
    let html = asciidoctor::html5::convert(&parse, options.standalone);
    let out = match out_file {
        Some(out) => out.to_owned(),
        None if input == "-" => "-".to_owned(),
        None => Path::new(input)
            .with_extension("html")
            .to_string_lossy()
            .into_owned(),
    };
    if out == "-" {
        let mut stdout = io::stdout().lock();
        stdout.write_all(html.as_bytes())?;
        stdout.write_all(b"\n")?;
        stdout.flush()
    } else {
        // as `Document#write`: a file gets the output as it is (`File.write`), the standard
        // output a line terminator after it
        std::fs::write(&out, &html)?;
        let outdir = Path::new(&out)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        asciidoctor::copy_stylesheet(&parse, &options, outdir)
    }
}
