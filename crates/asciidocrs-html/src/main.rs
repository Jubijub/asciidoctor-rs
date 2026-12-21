//! `asciidocrs`: converts AsciiDoc files to HTML 5, with the options of Asciidoctor's command
//! line, so that it can stand in for it (as a program named `asciidoctor`, for Hugo).
//!
//! ```sh
//! asciidocrs doc.adoc            # writes doc.html
//! asciidocrs -s -o - doc.adoc    # the body only, on stdout
//! asciidocrs -a toc -a icons=font doc.adoc
//! ```

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asciidocrs_html::Options;
use clap::{CommandFactory, Parser};

/// The levels of messages, as Ruby's `Logger::Severity` orders them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Info,
    Warning,
    Error,
    Fatal,
}

/// A level of `--failure-level`: a name or a unique start of one, in any case (as Ruby's
/// option parser takes it: `warn` is `warning`).
fn level(name: &str) -> Result<Level, String> {
    let lower = name.to_lowercase();
    let found: Vec<Level> = [
        ("info", Level::Info),
        ("warning", Level::Warning),
        ("error", Level::Error),
        ("fatal", Level::Fatal),
    ]
    .iter()
    .filter(|(full, _)| !lower.is_empty() && full.starts_with(lower.as_str()))
    .map(|&(_, level)| level)
    .collect();
    match found.as_slice() {
        [level] => Ok(*level),
        _ => Err(format!("{name}: expected info, warning, error or fatal")),
    }
}

fn safe_mode(name: &str) -> Result<asciidocrs_html::SafeMode, String> {
    asciidocrs_html::SafeMode::from_name(name)
        .ok_or_else(|| format!("{name}: expected unsafe, safe, server or secure"))
}

/// Converts AsciiDoc files to HTML 5 (`-` reads the standard input), with the options of
/// Asciidoctor's command line.
#[derive(Parser)]
#[command(name = "asciidocrs", version, max_term_width = 100)]
struct Cli {
    /// The files to convert (`-`: the standard input, written to the standard output)
    #[arg(required_unless_present = "completions")]
    files: Vec<String>,
    /// Output the body only, without <html>, <head>, the header and the footer
    #[arg(
        short = 's',
        long = "no-header-footer",
        visible_short_alias = 'e',
        visible_alias = "embedded"
    )]
    embedded: bool,
    /// Write to FILE (`-`: the standard output); default: the input with .html
    #[arg(short, long = "out-file", value_name = "FILE")]
    out_file: Option<String>,
    /// Write the output files in DIR
    #[arg(short = 'D', long = "destination-dir", value_name = "DIR")]
    destination_dir: Option<PathBuf>,
    /// The directory includes and other files resolve against (default: the document's;
    /// for the standard input, the current directory)
    #[arg(short = 'B', long = "base-dir", value_name = "DIR")]
    base_dir: Option<PathBuf>,
    /// html5 (the default), xhtml5 (void elements closed with />, boolean attributes with
    /// values) or manpage (a man page, troff: the document's doctype must be manpage)
    #[arg(short, long, value_name = "BACKEND", value_parser = ["html5", "html", "xhtml5", "xhtml", "manpage"])]
    backend: Option<String>,
    /// article (the default), book, manpage or inline
    #[arg(short, long, value_name = "DOCTYPE")]
    doctype: Option<String>,
    /// Set a document attribute: NAME, NAME=VALUE, NAME! or !NAME to unset it, a trailing @
    /// letting the document change it
    #[arg(short, long = "attribute", value_name = "NAME[=VALUE]")]
    attribute: Vec<String>,
    /// Number the section titles (the sectnums attribute)
    #[arg(short = 'n', long = "section-numbers")]
    section_numbers: bool,
    /// unsafe (the default), safe, server or secure: from safe on, includes stay in the
    /// base directory
    #[arg(short = 'S', long = "safe-mode", value_name = "MODE", value_parser = safe_mode)]
    safe_mode: Option<asciidocrs_html::SafeMode>,
    /// A Ruby library to load: none is (asciidocrs runs no Ruby extensions), with a warning
    #[arg(short = 'r', long = "require", value_name = "LIBRARY")]
    require: Vec<String>,
    /// Exit with 1 when a message of this level or above is reported: info, warning, error
    /// or fatal (the default)
    #[arg(long = "failure-level", value_name = "LEVEL", value_parser = level)]
    failure_level: Option<Level>,
    /// Report no messages
    #[arg(short, long)]
    quiet: bool,
    /// Accepted, as Asciidoctor's: changes nothing
    #[arg(short = 'v', long = "verbose", hide = true)]
    _verbose: bool,
    /// Accepted, as Asciidoctor's: changes nothing
    #[arg(short = 'w', long = "warnings", hide = true)]
    _warnings: bool,
    /// Accepted, as Asciidoctor's: changes nothing
    #[arg(long = "trace", hide = true)]
    _trace: bool,
    /// Accepted, as Asciidoctor's: changes nothing
    #[arg(short = 't', long = "timings", hide = true)]
    _timings: bool,
    /// Print the completion script of a shell (bash, zsh, fish, elvish, powershell)
    #[arg(long, value_name = "SHELL")]
    completions: Option<clap_complete::Shell>,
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
    /// Whether to write a man page (`-b manpage`).
    manpage: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(shell) = cli.completions {
        clap_complete::generate(shell, &mut Cli::command(), "asciidocrs", &mut io::stdout());
        return ExitCode::SUCCESS;
    }
    // unsafe by default, as Asciidoctor's CLI
    let mut options = Options {
        standalone: !cli.embedded,
        safe: cli.safe_mode.unwrap_or(asciidocrs_html::SafeMode::Unsafe),
        ..Default::default()
    };
    let manpage = cli.backend.as_deref() == Some("manpage");
    if manpage {
        // `update_backend_attributes` for the manpage converter
        for (name, value) in [
            ("backend", Some("manpage")),
            ("backend-manpage", Some("")),
            ("backend-html5", None),
            ("basebackend", Some("manpage")),
            ("basebackend-manpage", Some("")),
            ("basebackend-html", None),
            ("filetype", Some("man")),
            ("filetype-man", Some("")),
            ("filetype-html", None),
        ] {
            options
                .attributes
                .push((name.to_owned(), value.map(str::to_owned)));
        }
    }
    if matches!(cli.backend.as_deref(), Some("xhtml5" | "xhtml")) {
        // `update_backend_attributes`: the html5 converter in XML syntax
        options
            .attributes
            .push(("htmlsyntax".to_owned(), Some("xml".to_owned())));
    }
    if let Some(doctype) = cli.doctype {
        options
            .attributes
            .push(("doctype".to_owned(), Some(doctype)));
    }
    if cli.section_numbers {
        options
            .attributes
            .push(("sectnums".to_owned(), Some(String::new())));
    }
    options.attributes.extend(
        cli.attribute
            .iter()
            .map(|a| asciidocrs_html::attribute_arg(a)),
    );
    let program = std::env::args()
        .next()
        .and_then(|p| {
            Path::new(&p)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "asciidocrs".to_owned());
    if !cli.quiet {
        for library in &cli.require {
            eprintln!(
                "{program}: WARNING: cannot load the Ruby library {library}: asciidocrs runs no Ruby extensions"
            );
        }
    }
    let run_options = Run {
        out_file: cli.out_file,
        destination_dir: cli.destination_dir,
        base_dir: cli.base_dir,
        quiet: cli.quiet,
        failure_level: cli.failure_level.unwrap_or(Level::Fatal),
        program,
        manpage,
    };
    let mut failed = false;
    for input in &cli.files {
        match run(input, &run_options, &options) {
            Ok(worst) => failed |= worst.is_some_and(|w| w >= run_options.failure_level),
            Err(e) => {
                eprintln!("asciidocrs: {input}: {e}");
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
    let parse = asciidocrs_html::parse(&src, &options);
    // the messages, as Asciidoctor's logger writes them
    let shown = if input == "-" { "<stdin>" } else { input };
    let mut worst = None;
    for d in &parse.diagnostics {
        let level = match d.severity {
            asciidocrs_parser::Severity::Info => Level::Info,
            asciidocrs_parser::Severity::Warning => Level::Warning,
            asciidocrs_parser::Severity::Error => Level::Error,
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
    let html = if run_options.manpage {
        asciidocrs_html::manpage::convert(&parse, options.standalone)
            .map_err(|e| io::Error::other(format!("ERROR: {e}")))?
    } else {
        asciidocrs_html::html5::convert(&parse, options.standalone)
    };
    let out = match out_file {
        Some(out) => out.to_owned(),
        None if input == "-" => "-".to_owned(),
        None => {
            // a man page goes to `name.volume`, in the input's directory
            let name =
                match asciidocrs_html::manpage::file_name(&parse).filter(|_| run_options.manpage) {
                    Some(file) => Path::new(input).with_file_name(file),
                    None => Path::new(input).with_extension("html"),
                };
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
        asciidocrs_html::copy_stylesheet(&parse, &options, outdir)?;
    }
    Ok(worst)
}
