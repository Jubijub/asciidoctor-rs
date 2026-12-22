//! `asciidocrs-lint`: lints AsciiDoc documents.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asciidocrs_format::config::{self, Config};
use asciidocrs_lint::{Diagnostic, RULES, Settings, find_rule, lint};

/// Lints AsciiDoc documents: the files given, and the .adoc, .asciidoc, .asc and .ad files of
/// the directories given (the current directory by default); `-` reads the standard input.
/// The configuration is the nearest asciidoc.toml.
///
/// Exit status: 0 when nothing is found, 1 when something is, 2 on an error.
#[derive(clap::Parser)]
#[command(name = "asciidocrs-lint", version, max_term_width = 100)]
struct Args {
    /// Files or directories (`-`: the standard input)
    #[arg(default_value = ".")]
    paths: Vec<PathBuf>,
    /// Run these rules (codes or names, comma-separated, or ALL)
    #[arg(long, value_name = "RULES", value_delimiter = ',')]
    select: Option<Vec<String>>,
    /// Run these rules too
    #[arg(long = "extend-select", value_name = "RULES", value_delimiter = ',')]
    extend_select: Vec<String>,
    /// Don't run these rules
    #[arg(long, value_name = "RULES", value_delimiter = ',')]
    ignore: Vec<String>,
    /// The width of line-too-long (default 80)
    #[arg(long = "line-width", value_name = "N")]
    line_width: Option<usize>,
    /// Take this attribute as set (as `-a` when converting)
    #[arg(short = 'a', long = "attribute", value_name = "NAME")]
    attributes: Vec<String>,
    /// Format the files first (asciidocrs-format, with their configuration), which fixes the
    /// rules marked [*]
    #[arg(long)]
    fix: bool,
    /// The format of the report
    #[arg(long = "output-format", value_name = "FORMAT", value_parser = ["text", "json"], default_value = "text")]
    output_format: String,
    /// Use this configuration file rather than the nearest asciidoc.toml
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    /// List the rules
    #[arg(long = "list-rules", exclusive = true)]
    list_rules: bool,
    /// Print the completion script of a shell
    #[arg(long, value_name = "SHELL", exclusive = true)]
    completions: Option<clap_complete::Shell>,
    #[arg(skip)]
    json: bool,
}

fn parse_args() -> Result<Args, String> {
    use clap::{CommandFactory, Parser};
    let mut args = Args::parse();
    if let Some(shell) = args.completions {
        clap_complete::generate(
            shell,
            &mut Args::command(),
            "asciidocrs-lint",
            &mut std::io::stdout(),
        );
        std::process::exit(0);
    }
    if args.list_rules {
        for rule in RULES {
            println!(
                "{} {:<26} {}{}{}",
                rule.code,
                rule.name,
                rule.summary,
                if rule.default {
                    ""
                } else {
                    " [off by default]"
                },
                if rule.fixable {
                    " [fixed by asciidocrs-format]"
                } else {
                    ""
                },
            );
        }
        std::process::exit(0);
    }
    // the attributes are named, without their value
    args.attributes = args
        .attributes
        .iter()
        .map(|a| {
            a.split('=')
                .next()
                .unwrap_or("")
                .trim_end_matches('@')
                .to_owned()
        })
        .collect();
    args.json = args.output_format == "json";
    Ok(args)
}

const USAGE: &str = "Run asciidocrs-lint --help for the options.";

fn settings(args: &Args, path: &Path) -> Result<(Settings, asciidocrs_format::Options), String> {
    let file = match &args.config {
        Some(file) => Some(file.clone()),
        None => Config::find(path),
    };
    let mut config = match &file {
        Some(file) => Config::load(file)?,
        None => Config::default(),
    };
    asciidocrs_lint::apply_per_file_ignores(&mut config, file.as_deref(), path);
    if let Some(select) = &args.select {
        config.lint.select = Some(select.clone());
    }
    config
        .lint
        .extend_select
        .extend(args.extend_select.iter().cloned());
    config.lint.ignore.extend(args.ignore.iter().cloned());
    config
        .lint
        .attributes
        .extend(args.attributes.iter().cloned());
    let width = args.line_width.unwrap_or(config.lint_line_width());
    let mut options = config.format_options()?;
    if let Some(width) = args.line_width {
        options.line_width = width;
    }
    Ok((Settings::from_config(&config.lint, width)?, options))
}

fn json(file: &str, d: &Diagnostic, src: &str) -> serde_json::Value {
    let (end_line, end_column) = {
        let before = &src[..d.end.min(src.len())];
        let line = before.matches('\n').count() + 1;
        let start = before.rfind('\n').map_or(0, |k| k + 1);
        (line, before[start..].chars().count() + 1)
    };
    serde_json::json!({
        "file": file,
        "code": d.rule.code,
        "name": d.rule.name,
        "message": d.message,
        "line": d.line,
        "column": d.column,
        "end_line": end_line,
        "end_column": end_column,
        "fixable": d.rule.fixable,
    })
}

fn main() -> ExitCode {
    asciidocrs_parser::with_large_stack(run_cli)
}

fn run_cli() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("asciidocrs-lint: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    // a rule named on the command line must exist
    for key in args
        .select
        .iter()
        .flatten()
        .chain(&args.extend_select)
        .chain(&args.ignore)
    {
        if key != "ALL" && find_rule(key).is_none() {
            eprintln!("asciidocrs-lint: unknown rule: {key}");
            return ExitCode::from(2);
        }
    }
    let (mut count, mut fixable, mut errors) = (0, 0, 0);
    let mut out = Vec::new();
    let mut report = |file: &str, src: &str, diagnostics: Vec<Diagnostic>| {
        for d in diagnostics {
            count += 1;
            fixable += usize::from(d.rule.fixable);
            if args.json {
                out.push(json(file, &d, src));
            } else {
                println!(
                    "{file}:{}:{}: {} {}{}",
                    d.line,
                    d.column,
                    d.rule.code,
                    if d.rule.fixable { "[*] " } else { "" },
                    d.message
                );
            }
        }
    };
    for path in &args.paths {
        if path.as_os_str() == "-" {
            if args.fix {
                eprintln!(
                    "asciidocrs-lint: --fix works on files (asciidocrs-format - formats the standard input)"
                );
                errors += 1;
                continue;
            }
            let mut src = String::new();
            if let Err(e) = std::io::stdin().read_to_string(&mut src) {
                eprintln!("asciidocrs-lint: cannot read the standard input: {e}");
                errors += 1;
                continue;
            }
            match settings(&args, Path::new(".")) {
                Ok((settings, _)) => report("-", &src, lint(&src, None, &settings)),
                Err(e) => {
                    eprintln!("asciidocrs-lint: {e}");
                    errors += 1;
                }
            }
            continue;
        }
        if !path.exists() {
            eprintln!(
                "asciidocrs-lint: {}: no such file or directory",
                path.display()
            );
            errors += 1;
            continue;
        }
        for file in config::documents(path) {
            let src = match std::fs::read_to_string(&file) {
                Ok(src) => src,
                Err(e) => {
                    eprintln!("asciidocrs-lint: {}: {e}", file.display());
                    errors += 1;
                    continue;
                }
            };
            match settings(&args, &file) {
                Ok((settings, options)) => {
                    let mut src = src;
                    if args.fix {
                        match asciidocrs_format::format(&src, &options) {
                            Ok(formatted) if formatted.text != src => {
                                if let Err(e) = std::fs::write(&file, &formatted.text) {
                                    eprintln!("asciidocrs-lint: {}: {e}", file.display());
                                    errors += 1;
                                } else {
                                    src = formatted.text;
                                }
                            }
                            Ok(_) => {}
                            Err(e) => eprintln!("asciidocrs-lint: {}: {e}", file.display()),
                        }
                    }
                    let shown = file.display().to_string();
                    report(&shown, &src, lint(&src, Some(&file), &settings));
                }
                Err(e) => {
                    eprintln!("asciidocrs-lint: {e}");
                    errors += 1;
                }
            }
        }
    }
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::Value::Array(out)).unwrap_or_default()
        );
    } else if count > 0 {
        let plural = if count == 1 { "" } else { "s" };
        if fixable > 0 {
            println!(
                "Found {count} problem{plural} ({fixable} fixed by asciidocrs-format, marked [*])."
            );
        } else {
            println!("Found {count} problem{plural}.");
        }
    }
    if errors > 0 {
        ExitCode::from(2)
    } else if count > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
