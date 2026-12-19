//! `asciidoc-lint`: lints AsciiDoc documents.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asciidoc_format::config::{self, Config};
use asciidoc_lint::{Diagnostic, RULES, Settings, find_rule, lint};

const USAGE: &str = "\
Usage: asciidoc-lint [OPTIONS] [PATH]...

Lints AsciiDoc documents: the files given, and the .adoc, .asciidoc, .asc and .ad files in the
directories given (the current directory by default); `-` reads the standard input.

Options:
      --select <RULES>         Run these rules (codes or names, comma-separated, or ALL)
      --extend-select <RULES>  Run these rules too
      --ignore <RULES>         Don't run these rules
      --line-width <N>         The width of line-too-long (default 80)
  -a, --attribute <NAME>       Take this attribute as set (as `-a` when converting)
      --fix                    Format the files first (asciidoc-format, with their
                               configuration), which fixes the rules marked [*]
      --output-format <FORMAT> text (default) or json
      --config <FILE>          Use this configuration file rather than the nearest
                               asciidoc.toml
      --list-rules             List the rules
  -h, --help                   Print this help
  -V, --version                Print the version

Exit status: 0 when nothing is found, 1 when something is, 2 on an error.
";

#[derive(Default)]
struct Args {
    select: Option<Vec<String>>,
    extend_select: Vec<String>,
    ignore: Vec<String>,
    line_width: Option<usize>,
    attributes: Vec<String>,
    json: bool,
    fix: bool,
    config: Option<PathBuf>,
    paths: Vec<PathBuf>,
}

fn split(list: &str) -> Vec<String> {
    list.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let mut value = |what: &str| {
            inline
                .clone()
                .or_else(|| it.next())
                .ok_or_else(|| format!("{name} needs {what}"))
        };
        match name.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("asciidoc-lint {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--list-rules" => {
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
                            " [fixed by asciidoc-format]"
                        } else {
                            ""
                        },
                    );
                }
                std::process::exit(0);
            }
            "--fix" => args.fix = true,
            "--select" => args.select = Some(split(&value("rules")?)),
            "--extend-select" => args.extend_select.extend(split(&value("rules")?)),
            "--ignore" => args.ignore.extend(split(&value("rules")?)),
            "--line-width" => {
                let v = value("a number")?;
                args.line_width = Some(v.parse().map_err(|_| format!("bad line width: {v}"))?);
            }
            "-a" | "--attribute" => {
                let v = value("an attribute")?;
                let name = v.split('=').next().unwrap_or("").trim_end_matches('@');
                args.attributes.push(name.to_owned());
            }
            "--output-format" => match value("a format")?.as_str() {
                "text" => args.json = false,
                "json" => args.json = true,
                other => return Err(format!("bad output format: {other}")),
            },
            "--config" => args.config = Some(PathBuf::from(value("a file")?)),
            "-" => args.paths.push(PathBuf::from("-")),
            _ if name.starts_with('-') => return Err(format!("unknown option: {arg}")),
            _ => args.paths.push(PathBuf::from(arg)),
        }
    }
    if args.paths.is_empty() {
        args.paths.push(PathBuf::from("."));
    }
    Ok(args)
}

/// The settings of the linter and the formatting options for a file: its configuration
/// (`--config`, else the nearest `asciidoc.toml`), its `per-file-ignores`, the command line.
fn settings(args: &Args, path: &Path) -> Result<(Settings, asciidoc_format::Options), String> {
    let file = match &args.config {
        Some(file) => Some(file.clone()),
        None => Config::find(path),
    };
    let mut config = match &file {
        Some(file) => Config::load(file)?,
        None => Config::default(),
    };
    if let Some(base) = file.as_deref().and_then(Path::parent) {
        let base = std::path::absolute(base).unwrap_or_else(|_| base.to_path_buf());
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        if let Ok(relative) = path.strip_prefix(&base) {
            let relative = relative.to_string_lossy().replace('\\', "/");
            let ignored: Vec<String> = config
                .lint
                .per_file_ignores
                .iter()
                .filter(|(glob, _)| config::glob_match(glob, &relative))
                .flat_map(|(_, rules)| rules.iter().cloned())
                .collect();
            config.lint.ignore.extend(ignored);
        }
    }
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
    let args = match parse_args() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("asciidoc-lint: {e}\n\n{USAGE}");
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
            eprintln!("asciidoc-lint: unknown rule: {key}");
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
                    "asciidoc-lint: --fix works on files (asciidoc-format - formats the standard input)"
                );
                errors += 1;
                continue;
            }
            let mut src = String::new();
            if let Err(e) = std::io::stdin().read_to_string(&mut src) {
                eprintln!("asciidoc-lint: cannot read the standard input: {e}");
                errors += 1;
                continue;
            }
            match settings(&args, Path::new(".")) {
                Ok((settings, _)) => report("-", &src, lint(&src, None, &settings)),
                Err(e) => {
                    eprintln!("asciidoc-lint: {e}");
                    errors += 1;
                }
            }
            continue;
        }
        if !path.exists() {
            eprintln!(
                "asciidoc-lint: {}: no such file or directory",
                path.display()
            );
            errors += 1;
            continue;
        }
        for file in config::documents(path) {
            let src = match std::fs::read_to_string(&file) {
                Ok(src) => src,
                Err(e) => {
                    eprintln!("asciidoc-lint: {}: {e}", file.display());
                    errors += 1;
                    continue;
                }
            };
            match settings(&args, &file) {
                Ok((settings, options)) => {
                    let mut src = src;
                    if args.fix {
                        match asciidoc_format::format(&src, &options) {
                            Ok(formatted) if formatted.text != src => {
                                if let Err(e) = std::fs::write(&file, &formatted.text) {
                                    eprintln!("asciidoc-lint: {}: {e}", file.display());
                                    errors += 1;
                                } else {
                                    src = formatted.text;
                                }
                            }
                            Ok(_) => {}
                            Err(e) => eprintln!("asciidoc-lint: {}: {e}", file.display()),
                        }
                    }
                    let shown = file.display().to_string();
                    report(&shown, &src, lint(&src, Some(&file), &settings));
                }
                Err(e) => {
                    eprintln!("asciidoc-lint: {e}");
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
                "Found {count} problem{plural} ({fixable} fixed by asciidoc-format, marked [*])."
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
