//! `asciidocrs-epub`: converts AsciiDoc files to EPUB 3, with the options of Ruby's
//! `asciidoctor-epub3`.
//!
//! ```sh
//! asciidocrs-epub book.adoc                    # writes book.epub
//! asciidocrs-epub -a ebook-extract book.adoc   # and its files in book/
//! asciidocrs-epub -a ebook-validate book.adoc  # and checks it with EPUBCheck
//! ```

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asciidocrs_epub::{Options, convert};
use clap::{CommandFactory, Parser};

fn safe_mode(name: &str) -> Result<asciidocrs_html::SafeMode, String> {
    asciidocrs_html::SafeMode::from_name(name)
        .ok_or_else(|| format!("{name}: expected unsafe, safe, server or secure"))
}

/// Converts AsciiDoc files to EPUB 3 (`-` reads the standard input), with asciidoctor-epub3's
/// markup and styles.
#[derive(Parser)]
#[command(name = "asciidocrs-epub", version, max_term_width = 100)]
#[command(after_long_help = asciidocrs_html::highlight::themes::HOW_TO)]
struct Cli {
    /// The files to convert (`-`: the standard input)
    #[arg(required_unless_present_any = ["completions", "list_shiki_themes"])]
    files: Vec<String>,
    /// Write to FILE; default: the input with .epub (for the standard input, the standard
    /// output)
    #[arg(short, long = "out-file", value_name = "FILE")]
    out_file: Option<String>,
    /// Write the output files in DIR
    #[arg(short = 'D', long = "destination-dir", value_name = "DIR")]
    destination_dir: Option<PathBuf>,
    /// The directory includes and images resolve against (default: the document's)
    #[arg(short = 'B', long = "base-dir", value_name = "DIR")]
    base_dir: Option<PathBuf>,
    /// Set a document attribute: NAME, NAME=VALUE, NAME! or !NAME to unset it (ebook-extract
    /// also writes the files in a directory, ebook-validate checks the file with EPUBCheck:
    /// ebook-epubcheck-path, the EPUBCHECK variable, or epubcheck)
    #[arg(short, long = "attribute", value_name = "NAME[=VALUE]")]
    attribute: Vec<String>,
    /// unsafe (the default), safe, server or secure: from safe on, includes stay in the base
    /// directory
    #[arg(short = 'S', long = "safe-mode", value_name = "MODE", value_parser = safe_mode)]
    safe_mode: Option<asciidocrs_html::SafeMode>,
    /// List the themes for highlighted code (shiki-theme), built in and added
    #[arg(long)]
    list_shiki_themes: bool,
    /// Print the completion script of a shell
    #[arg(long, value_name = "SHELL", exclusive = true)]
    completions: Option<clap_complete::Shell>,
}

fn main() -> ExitCode {
    asciidocrs_parser::with_large_stack(run_cli)
}

fn run_cli() -> ExitCode {
    let cli = Cli::parse();
    if let Some(shell) = cli.completions {
        clap_complete::generate(
            shell,
            &mut Cli::command(),
            "asciidocrs-epub",
            &mut std::io::stdout(),
        );
        return ExitCode::SUCCESS;
    }
    if cli.list_shiki_themes {
        return asciidocrs_html::print_shiki_themes(&cli.attribute);
    }
    let mut options = Options::default();
    // unsafe by default, as Asciidoctor's CLI
    options.parse.safe = cli.safe_mode.unwrap_or(asciidocrs_html::SafeMode::Unsafe);
    options.parse.attributes.extend(
        cli.attribute
            .iter()
            .map(|a| asciidocrs_html::attribute_arg(a)),
    );
    for input in &cli.files {
        if let Err(e) = run(input, &cli, &options) {
            eprintln!("asciidocrs-epub: {input}: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn run(input: &str, cli: &Cli, options: &Options) -> Result<(), String> {
    let mut options = options.clone();
    let (src, dir) = if input == "-" {
        let mut src = String::new();
        std::io::stdin()
            .read_to_string(&mut src)
            .map_err(|e| e.to_string())?;
        (src, PathBuf::from("."))
    } else {
        let path = Path::new(input);
        options.parse.path = Some(input.to_owned());
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_owned(),
            _ => PathBuf::from("."),
        };
        (
            asciidocrs_parser::source::read(path).map_err(|e| e.to_string())?,
            dir,
        )
    };
    let dir = cli.base_dir.clone().unwrap_or(dir);
    options.parse.base_dir = Some(dir.canonicalize().map_err(|e| e.to_string())?);
    let epub = convert(&src, &options)?;
    for warning in &epub.warnings {
        eprintln!("asciidocrs-epub: {input}: {warning}");
    }
    let content = epub.to_zip()?;
    let out = match (&cli.out_file, input) {
        (Some(out), _) => out.clone(),
        (None, "-") => "-".to_owned(),
        (None, _) => {
            let name = Path::new(input).with_extension("epub");
            match &cli.destination_dir {
                Some(dir) => dir.join(name.file_name().unwrap_or_default()),
                None => name,
            }
            .to_string_lossy()
            .into_owned()
        }
    };
    if out == "-" {
        use std::io::Write;
        return std::io::stdout()
            .write_all(&content)
            .map_err(|e| e.to_string());
    }
    std::fs::write(&out, content).map_err(|e| e.to_string())?;
    let given = |name: &str| {
        options
            .parse
            .attributes
            .iter()
            .rev()
            .find(|(n, _)| n.trim_end_matches('@') == name)
            .and_then(|(_, value)| value.as_deref())
    };
    if epub.attribute("ebook-extract").is_some() {
        epub.extract(&Path::new(&out).with_extension(""))?;
    }
    if epub.attribute("ebook-validate").is_some() {
        // the program comes from the command line or the environment, never from the document
        let program = given("ebook-epubcheck-path")
            .map(str::to_owned)
            .or_else(|| std::env::var("EPUBCHECK").ok())
            .unwrap_or_else(|| "epubcheck".to_owned());
        let status = std::process::Command::new(&program)
            .args(["-w", &out])
            .status()
            .map_err(|e| format!("{program}: {e} (ebook-validate needs EPUBCheck)"))?;
        if !status.success() {
            return Err("EPUBCheck found errors".to_owned());
        }
    }
    Ok(())
}
