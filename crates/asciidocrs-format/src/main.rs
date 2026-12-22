//! `asciidocrs-format`: formats AsciiDoc documents in place.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asciidocrs_format::config::{self, Config};
use asciidocrs_format::{Options, ProseWrap, format};

/// Formats AsciiDoc documents in place: the files given, and the .adoc, .asciidoc, .asc and .ad
/// files of the directories given (the current directory by default); `-` formats the
/// standard input to the standard output. The configuration is the nearest asciidoc.toml.
///
/// Exit status: 0 when all went well, 1 with --check when a file would change, 2 on an
/// error.
#[derive(clap::Parser)]
#[command(name = "asciidocrs-format", version, max_term_width = 100)]
struct Args {
    /// Files or directories (`-`: the standard input)
    #[arg(default_value = ".")]
    paths: Vec<PathBuf>,
    /// Write nothing; list the files that would change and exit with 1 if any would
    #[arg(long)]
    check: bool,
    /// Wrap prose at N characters (default 80)
    #[arg(long = "line-width", value_name = "N")]
    line_width: Option<usize>,
    /// How to lay out prose
    #[arg(long = "prose-wrap", value_name = "MODE", value_parser = ["wrap", "keep", "sentence", "never"])]
    prose_wrap: Option<String>,
    /// Changes not to make (rule codes or names, comma-separated)
    #[arg(long, value_name = "RULES", value_delimiter = ',')]
    ignore: Vec<String>,
    /// Use this configuration file rather than the nearest asciidoc.toml
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    /// Print the completion script of a shell
    #[arg(long, value_name = "SHELL", exclusive = true)]
    completions: Option<clap_complete::Shell>,
}

fn parse_args() -> Result<Args, String> {
    use clap::{CommandFactory, Parser};
    let args = Args::parse();
    if let Some(shell) = args.completions {
        clap_complete::generate(
            shell,
            &mut Args::command(),
            "asciidocrs-format",
            &mut std::io::stdout(),
        );
        std::process::exit(0);
    }
    Ok(args)
}

const USAGE: &str = "Run asciidocrs-format --help for the options.";

fn options(args: &Args, path: &Path) -> Result<Options, String> {
    let config = match &args.config {
        Some(file) => Config::load(file)?,
        None => Config::for_path(path)?,
    };
    let mut options = config.format_options()?;
    if let Some(width) = args.line_width {
        options.line_width = width;
    }
    if let Some(wrap) = &args.prose_wrap {
        options.prose_wrap = match wrap.as_str() {
            "keep" => ProseWrap::Keep,
            "sentence" => ProseWrap::Sentence,
            "never" => ProseWrap::Never,
            _ => ProseWrap::Wrap,
        };
    }
    options
        .disabled
        .extend(asciidocrs_format::rules::resolve(&args.ignore)?);
    Ok(options)
}

fn main() -> ExitCode {
    asciidocrs_parser::with_large_stack(run_cli)
}

fn run_cli() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("asciidocrs-format: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let mut changed = 0;
    let mut errors = 0;
    for path in &args.paths {
        if path.as_os_str() == "-" {
            let mut src = String::new();
            if let Err(e) = std::io::stdin().read_to_string(&mut src) {
                eprintln!("asciidocrs-format: cannot read the standard input: {e}");
                errors += 1;
                continue;
            }
            let cwd = PathBuf::from(".");
            let result =
                options(&args, &cwd).and_then(|o| format(&src, &o).map_err(|e| e.to_string()));
            match result {
                Ok(formatted) => {
                    if args.check {
                        if formatted.text != src {
                            println!("would reformat: -");
                            changed += 1;
                        }
                    } else {
                        let _ = std::io::stdout().write_all(formatted.text.as_bytes());
                    }
                }
                Err(e) => {
                    eprintln!("asciidocrs-format: -: {e}");
                    // the input as it is, so a pipe loses nothing
                    if !args.check {
                        let _ = std::io::stdout().write_all(src.as_bytes());
                    }
                    errors += 1;
                }
            }
            continue;
        }
        if !path.exists() {
            eprintln!(
                "asciidocrs-format: {}: no such file or directory",
                path.display()
            );
            errors += 1;
            continue;
        }
        for file in config::documents(path) {
            let src = match std::fs::read_to_string(&file) {
                Ok(src) => src,
                Err(e) => {
                    eprintln!("asciidocrs-format: {}: {e}", file.display());
                    errors += 1;
                    continue;
                }
            };
            let formatted = match options(&args, &file)
                .and_then(|o| format(&src, &o).map_err(|e| e.to_string()))
            {
                Ok(formatted) => formatted,
                Err(e) => {
                    eprintln!("asciidocrs-format: {}: {e}", file.display());
                    errors += 1;
                    continue;
                }
            };
            if formatted.blocks_kept {
                eprintln!(
                    "asciidocrs-format: {}: prose, delimiters, list markers and tables kept as written (changing them would change the document)",
                    file.display()
                );
            } else if formatted.prose_kept {
                eprintln!(
                    "asciidocrs-format: {}: prose kept as written (wrapping it would change the document)",
                    file.display()
                );
            }
            if formatted.text == src {
                continue;
            }
            changed += 1;
            if args.check {
                println!("would reformat: {}", file.display());
            } else if let Err(e) = std::fs::write(&file, &formatted.text) {
                eprintln!("asciidocrs-format: {}: {e}", file.display());
                errors += 1;
            }
        }
    }
    if !args.check && changed > 0 {
        eprintln!(
            "{changed} file{} reformatted",
            if changed == 1 { "" } else { "s" }
        );
    }
    if errors > 0 {
        ExitCode::from(2)
    } else if args.check && changed > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
