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
Converts AsciiDoc files to HTML 5 (FILE - reads stdin). Takes the options of Asciidoctor's
CLI, so that it can stand in for it (as a program named asciidoctor, for Hugo).

  -s, -e, --embedded, --no-header-footer
                            output the body content only, without <html>, <head> and the
                            header and footer
  -o, --out-file FILE       write to FILE (- for stdout); default: the input with .html
                            (stdout for stdin)
  -D, --destination-dir DIR write the output files in DIR
  -B, --base-dir DIR        the directory includes and other files resolve against
                            (default: the document's; for stdin, the current directory)
  -b, --backend BACKEND     html5 (the default) or xhtml5 (void elements closed with />,
                            boolean attributes with values)
  -d, --doctype DOCTYPE     article (the default), book, manpage or inline
  -a, --attribute NAME[=VALUE]
                            set a document attribute (NAME! or !NAME unsets it; a
                            trailing @ lets the document change it)
  -n, --section-numbers     number the section titles (the sectnums attribute)
  -S, --safe-mode MODE      unsafe (the default), safe, server or secure: from safe on,
                            includes stay in the base directory
  -r, --require LIBRARY     a Ruby library to load: none is loaded (asciidoctor-rs runs no
                            Ruby extensions), with a warning
      --failure-level LEVEL info, warning, error or fatal (the default): exit with 1 when a
                            message of this level or above is reported
  -q, --quiet               report no messages
  -v, --verbose, -w, --warnings, --trace, -t, --timings
                            accepted; they change nothing
  -h, --help                show this help
  -V, --version             show the version
";

/// The levels of messages, as Ruby's `Logger::Severity` orders them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Info,
    Warning,
    Error,
    Fatal,
}

impl Level {
    /// A level of `--failure-level`: a name or a unique start of one, in any case (as
    /// Ruby's option parser takes it: `warn` is `warning`).
    fn parse(name: &str) -> Option<Level> {
        let name = name.to_lowercase();
        let levels = [
            ("info", Level::Info),
            ("warning", Level::Warning),
            ("error", Level::Error),
            ("fatal", Level::Fatal),
        ];
        let found: Vec<Level> = levels
            .iter()
            .filter(|(full, _)| !name.is_empty() && full.starts_with(name.as_str()))
            .map(|&(_, level)| level)
            .collect();
        match found.as_slice() {
            [level] => Some(*level),
            _ => None,
        }
    }
}

/// What the command line asks for besides the conversion options.
struct Run {
    out_file: Option<String>,
    destination_dir: Option<PathBuf>,
    base_dir: Option<PathBuf>,
    quiet: bool,
    failure_level: Level,
    /// The name the program was run as (`asciidoctor` through a link), for its messages.
    program: String,
}

fn main() -> ExitCode {
    // unsafe by default, as Asciidoctor's CLI
    let mut options = Options {
        standalone: true,
        safe: asciidoctor::SafeMode::Unsafe,
        ..Default::default()
    };
    let program = std::env::args()
        .next()
        .and_then(|p| {
            Path::new(&p)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "asciidoctor-rs".to_owned());
    let mut run_options = Run {
        out_file: None,
        destination_dir: None,
        base_dir: None,
        quiet: false,
        failure_level: Level::Fatal,
        program,
    };
    let mut inputs: Vec<String> = Vec::new();
    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        // `--name=value` as `--name value`
        let (arg, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => {
                (name.to_owned(), Some(value.to_owned()))
            }
            _ => (arg, None),
        };
        let mut value = |name: &str| {
            inline.clone().or_else(|| args.next()).ok_or_else(|| {
                eprintln!("asciidoctor-rs: {name} needs a value\n\n{USAGE}");
                ExitCode::FAILURE
            })
        };
        macro_rules! value {
            () => {
                match value(&arg) {
                    Ok(v) => v,
                    Err(code) => return code,
                }
            };
        }
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("asciidoctor-rs {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "-s" | "-e" | "--embedded" | "--no-header-footer" => options.standalone = false,
            "-o" | "--out-file" => run_options.out_file = Some(value!()),
            "-D" | "--destination-dir" => {
                run_options.destination_dir = Some(PathBuf::from(value!()))
            }
            "-B" | "--base-dir" => run_options.base_dir = Some(PathBuf::from(value!())),
            "-S" | "--safe-mode" => {
                let v = value!();
                match asciidoctor::SafeMode::from_name(&v) {
                    Some(mode) => options.safe = mode,
                    None => {
                        eprintln!("asciidoctor-rs: unknown safe mode {v}\n\n{USAGE}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            "-b" | "--backend" => match value!().as_str() {
                "html5" | "html" => {}
                // `update_backend_attributes`: the html5 converter in XML syntax
                "xhtml5" | "xhtml" => options
                    .attributes
                    .push(("htmlsyntax".to_owned(), Some("xml".to_owned()))),
                other => {
                    eprintln!(
                        "asciidoctor-rs: unsupported backend {other} (html5 and xhtml5 are)\n\n{USAGE}"
                    );
                    return ExitCode::FAILURE;
                }
            },
            "-d" | "--doctype" => {
                let doctype = value!();
                options
                    .attributes
                    .push(("doctype".to_owned(), Some(doctype)));
            }
            "-a" | "--attribute" => options.attributes.push(attribute(&value!())),
            "-n" | "--section-numbers" => options
                .attributes
                .push(("sectnums".to_owned(), Some(String::new()))),
            "-r" | "--require" => {
                let library = value!();
                if !run_options.quiet {
                    eprintln!(
                        "{}: WARNING: cannot load the Ruby library {library}: asciidoctor-rs runs no Ruby extensions",
                        run_options.program
                    );
                }
            }
            "--failure-level" => {
                let v = value!();
                match Level::parse(&v) {
                    Some(level) => run_options.failure_level = level,
                    None => {
                        eprintln!("asciidoctor-rs: invalid failure level {v}\n\n{USAGE}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            "-q" | "--quiet" => run_options.quiet = true,
            "-v" | "--verbose" | "-w" | "--warnings" | "--trace" | "-t" | "--timings" => {}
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
    let mut failed = false;
    for input in &inputs {
        match run(input, &run_options, &options) {
            Ok(worst) => failed |= worst.is_some_and(|w| w >= run_options.failure_level),
            Err(e) => {
                eprintln!("asciidoctor-rs: {input}: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// `NAME`, `NAME=VALUE` or `NAME!` (unset).
fn attribute(arg: &str) -> (String, Option<String>) {
    match arg.split_once('=') {
        Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
        None if arg.ends_with('!') || arg.ends_with("!@") => (arg.to_owned(), None),
        // `!name`: unset, as `name!`
        None if arg.starts_with('!') && arg.len() > 1 => (
            format!(
                "{}!{}",
                arg[1..].trim_end_matches('@'),
                if arg.ends_with('@') { "@" } else { "" }
            ),
            None,
        ),
        None => (arg.to_owned(), Some(String::new())),
    }
}

/// Converts one input; the worst level of the messages reported.
fn run(input: &str, run_options: &Run, options: &Options) -> io::Result<Option<Level>> {
    let out_file = run_options.out_file.as_deref();
    let mut options = options.clone();
    let src = if input == "-" {
        let mut src = String::new();
        io::stdin().read_to_string(&mut src)?;
        if let Some(dir) = &run_options.base_dir {
            options.base_dir = Some(std::path::absolute(dir)?);
        }
        src
    } else {
        let path = Path::new(input);
        let dir = match &run_options.base_dir {
            Some(dir) => dir.clone(),
            None => path
                .parent()
                .map(|p| {
                    if p.as_os_str().is_empty() {
                        PathBuf::from(".")
                    } else {
                        p.to_owned()
                    }
                })
                .unwrap_or_default(),
        };
        options.base_dir = Some(dir.canonicalize()?);
        options.path = Some(input.to_owned());
        std::fs::read_to_string(path)?
    };
    let parse = asciidoctor::parse(&src, &options);
    // the messages, as Asciidoctor's logger writes them
    let shown = if input == "-" { "<stdin>" } else { input };
    let mut worst = None;
    for d in &parse.diagnostics {
        let level = match d.severity {
            asciidoc_parser::Severity::Info => Level::Info,
            asciidoc_parser::Severity::Warning => Level::Warning,
            asciidoc_parser::Severity::Error => Level::Error,
        };
        worst = worst.max(Some(level));
        if run_options.quiet || level == Level::Info {
            continue;
        }
        let name = if level == Level::Warning {
            "WARNING"
        } else {
            "ERROR"
        };
        let file = d.path.as_deref().unwrap_or(shown);
        eprintln!(
            "{}: {name}: {file}: line {}: {}",
            run_options.program, d.line, d.message
        );
    }
    let html = asciidoctor::html5::convert(&parse, options.standalone);
    let out = match out_file {
        Some(out) => out.to_owned(),
        None if input == "-" => "-".to_owned(),
        None => {
            let name = Path::new(input).with_extension("html");
            match &run_options.destination_dir {
                Some(dir) => dir
                    .join(name.file_name().unwrap_or_default())
                    .to_string_lossy()
                    .into_owned(),
                None => name.to_string_lossy().into_owned(),
            }
        }
    };
    if out == "-" {
        let mut stdout = io::stdout().lock();
        stdout.write_all(html.as_bytes())?;
        stdout.write_all(b"\n")?;
        stdout.flush()?;
    } else {
        // as `Document#write`: a file gets the output as it is (`File.write`), the standard
        // output a line terminator after it
        std::fs::write(&out, &html)?;
        let outdir = Path::new(&out)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        asciidoctor::copy_stylesheet(&parse, &options, outdir)?;
    }
    Ok(worst)
}
