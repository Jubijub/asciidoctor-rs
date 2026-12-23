//! `asciidocrs-pdf`: converts AsciiDoc files to PDF, with the options of Ruby's `asciidoctor-pdf`.
//!
//! ```sh
//! asciidocrs-pdf doc.adoc                     # writes doc.pdf
//! asciidocrs-pdf -a pdf-theme=my.yml doc.adoc
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asciidocrs_pdf::convert::{Options, convert};
use clap::{CommandFactory, Parser};

/// Converts AsciiDoc files to PDF (`-` reads the standard input), with asciidoctor-pdf's
/// themes, fonts and layout.
#[derive(Parser)]
#[command(name = "asciidocrs-pdf", version, max_term_width = 100)]
#[command(after_long_help = asciidocrs_html::highlight::themes::HOW_TO)]
struct Cli {
    /// The files to convert (`-`: the standard input)
    #[arg(required_unless_present_any = ["completions", "list_shiki_themes"])]
    files: Vec<String>,
    /// Write to FILE; default: the input with .pdf (for the standard input, the standard
    /// output)
    #[arg(short, long = "out-file", value_name = "FILE")]
    out_file: Option<String>,
    /// Write the output files in DIR
    #[arg(short = 'D', long = "destination-dir", value_name = "DIR")]
    destination_dir: Option<PathBuf>,
    /// The directory includes and images resolve against (default: the document's)
    #[arg(short = 'B', long = "base-dir", value_name = "DIR")]
    base_dir: Option<PathBuf>,
    /// Set a document attribute: NAME, NAME=VALUE, NAME! or !NAME to unset it (pdf-theme,
    /// pdf-themesdir and pdf-fontsdir choose the theme and the fonts)
    #[arg(short, long = "attribute", value_name = "NAME[=VALUE]")]
    attribute: Vec<String>,
    /// unsafe (the default), safe, server or secure: from safe on, includes stay in the base
    /// directory
    #[arg(short = 'S', long = "safe-mode", value_name = "MODE", value_parser = asciidocrs_html::cli::safe_mode)]
    safe_mode: Option<asciidocrs_html::SafeMode>,
    /// The theme: a name (default, base, default-for-print, default-sans...), or a .yml file
    #[arg(long, value_name = "THEME")]
    theme: Option<String>,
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
            "asciidocrs-pdf",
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
    options.theme = cli.theme.clone();
    options.parse.attributes.extend(
        cli.attribute
            .iter()
            .map(|a| asciidocrs_html::attribute_arg(a)),
    );
    for input in &cli.files {
        if let Err(e) = run(input, &cli, &options) {
            eprintln!("asciidocrs-pdf: {input}: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn run(input: &str, cli: &Cli, options: &Options) -> Result<(), String> {
    let mut options = options.clone();
    let src = asciidocrs_html::cli::read_input(input, cli.base_dir.as_deref(), &mut options.parse)
        .map_err(|e| e.to_string())?;
    let pdf = convert(&src, &options)?;
    let out = asciidocrs_html::cli::output(
        input,
        cli.out_file.as_deref(),
        cli.destination_dir.as_deref(),
        || Path::new(input).with_extension("pdf"),
    );
    asciidocrs_html::cli::write(&out, &pdf).map_err(|e| e.to_string())
}
