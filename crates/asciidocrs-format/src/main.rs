//! `asciidocrs-format`: formats AsciiDoc documents in place.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use asciidocrs_format::config::{self, Config};
use asciidocrs_format::{Options, ProseWrap, format};

const USAGE: &str = "\
Usage: asciidocrs-format [OPTIONS] [PATH]...

Formats AsciiDoc documents in place: the files given, and the .adoc, .asciidoc, .asc and .ad
files in the directories given (the current directory by default). With `-`, formats the
standard input to the standard output.

Options:
      --check              Write nothing; list the files that would change and exit with 1
                           if any would
      --line-width <N>     Wrap prose at N characters (default 80)
      --prose-wrap <MODE>  wrap (default), keep, sentence or never
      --config <FILE>      Use this configuration file rather than the nearest
                           asciidoc.toml
  -h, --help               Print this help
  -V, --version            Print the version

Exit status: 0 when all went well, 1 with --check when a file would change, 2 on an error.
";

struct Args {
    check: bool,
    line_width: Option<usize>,
    prose_wrap: Option<ProseWrap>,
    config: Option<PathBuf>,
    paths: Vec<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        check: false,
        line_width: None,
        prose_wrap: None,
        config: None,
        paths: Vec::new(),
    };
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
                println!("asciidocrs-format {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--check" => args.check = true,
            "--line-width" => {
                let v = value("a number")?;
                args.line_width = Some(v.parse().map_err(|_| format!("bad line width: {v}"))?);
            }
            "--prose-wrap" => {
                let v = value("a mode")?;
                args.prose_wrap = Some(match v.as_str() {
                    "wrap" => ProseWrap::Wrap,
                    "keep" => ProseWrap::Keep,
                    "sentence" => ProseWrap::Sentence,
                    "never" => ProseWrap::Never,
                    _ => return Err(format!("bad prose wrap mode: {v}")),
                });
            }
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

fn options(args: &Args, path: &Path) -> Result<Options, String> {
    let config = match &args.config {
        Some(file) => Config::load(file)?,
        None => Config::for_path(path)?,
    };
    let mut options = config.format_options()?;
    if let Some(width) = args.line_width {
        options.line_width = width;
    }
    if let Some(wrap) = args.prose_wrap {
        options.prose_wrap = wrap;
    }
    Ok(options)
}

fn main() -> ExitCode {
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
