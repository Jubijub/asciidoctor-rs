//! `asciidocrs-lint`: lints AsciiDoc documents.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asciidocrs_format::config;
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

/// The arguments; `--completions` and `--list-rules` are answered here.
fn parse_args() -> Args {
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
    args
}

fn settings(args: &Args, path: &Path) -> Result<(Settings, asciidocrs_format::Options), String> {
    let mut config = asciidocrs_lint::config_for(path, args.config.as_deref())?;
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

/// What was found so far: printed as it comes, or kept for the end (JSON).
#[derive(Default)]
struct Report {
    json: bool,
    count: usize,
    fixable: usize,
    errors: usize,
    out: Vec<serde_json::Value>,
}

impl Report {
    fn add(&mut self, file: &str, src: &str, diagnostics: Vec<Diagnostic>) {
        for d in diagnostics {
            self.count += 1;
            self.fixable += usize::from(d.rule.fixable);
            if self.json {
                self.out.push(json(file, &d, src));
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
    }

    fn error(&mut self, message: impl std::fmt::Display) {
        eprintln!("asciidocrs-lint: {message}");
        self.errors += 1;
    }

    /// The end of the report, and the exit status.
    fn finish(self) -> ExitCode {
        let (count, fixable) = (self.count, self.fixable);
        if self.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::Value::Array(self.out))
                    .unwrap_or_default()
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
        if self.errors > 0 {
            ExitCode::from(2)
        } else if count > 0 {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        }
    }
}

/// Lints the standard input.
fn lint_stdin(args: &Args, report: &mut Report) {
    if args.fix {
        return report
            .error("--fix works on files (asciidocrs-format - formats the standard input)");
    }
    let mut src = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut src) {
        return report.error(format_args!("cannot read the standard input: {e}"));
    }
    match settings(args, Path::new(".")) {
        Ok((settings, _)) => report.add("-", &src, lint(&src, None, &settings)),
        Err(e) => report.error(e),
    }
}

/// Lints a file, formatted first with `--fix`.
fn lint_file(args: &Args, file: &Path, report: &mut Report) {
    let mut src = match std::fs::read_to_string(file) {
        Ok(src) => src,
        Err(e) => return report.error(format_args!("{}: {e}", file.display())),
    };
    let (settings, options) = match settings(args, file) {
        Ok(found) => found,
        Err(e) => return report.error(e),
    };
    if args.fix {
        match asciidocrs_format::format(&src, &options) {
            Ok(formatted) if formatted.text != src => match std::fs::write(file, &formatted.text) {
                Ok(()) => src = formatted.text,
                Err(e) => report.error(format_args!("{}: {e}", file.display())),
            },
            Ok(_) => {}
            Err(e) => eprintln!("asciidocrs-lint: {}: {e}", file.display()),
        }
    }
    let shown = file.display().to_string();
    report.add(&shown, &src, lint(&src, Some(file), &settings));
}

fn run_cli() -> ExitCode {
    let args = parse_args();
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
    let mut report = Report {
        json: args.json,
        ..Report::default()
    };
    for path in &args.paths {
        if path.as_os_str() == "-" {
            lint_stdin(&args, &mut report);
        } else if !path.exists() {
            report.error(format_args!(
                "{}: no such file or directory",
                path.display()
            ));
        } else {
            for file in config::documents(path) {
                lint_file(&args, &file, &mut report);
            }
        }
    }
    report.finish()
}
