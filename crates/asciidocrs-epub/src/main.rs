//! `asciidocrs-epub`: converts AsciiDoc files to EPUB 3, with the options of Ruby's
//! `asciidoctor-epub3`.
//!
//! ```sh
//! asciidocrs-epub book.adoc                    # writes book.epub
//! asciidocrs-epub -a ebook-extract book.adoc   # and its files in book/
//! asciidocrs-epub -a ebook-validate book.adoc  # and checks it with EPUBCheck
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asciidocrs_epub::{Options, convert};
use clap::{CommandFactory, Parser};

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
    #[arg(short = 'S', long = "safe-mode", value_name = "MODE", value_parser = asciidocrs_html::cli::safe_mode)]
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
    let src = asciidocrs_html::cli::read_input(input, cli.base_dir.as_deref(), &mut options.parse)
        .map_err(|e| e.to_string())?;
    let epub = convert(&src, &options)?;
    for warning in &epub.warnings {
        eprintln!("asciidocrs-epub: {input}: {warning}");
    }
    let content = epub.to_zip()?;
    let out = asciidocrs_html::cli::output(
        input,
        cli.out_file.as_deref(),
        cli.destination_dir.as_deref(),
        || Path::new(input).with_extension("epub"),
    );
    asciidocrs_html::cli::write(&out, &content).map_err(|e| e.to_string())?;
    if out == "-" {
        return Ok(());
    }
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
