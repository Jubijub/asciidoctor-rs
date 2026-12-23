//! What the command lines of the converters share (`asciidocrs`, `asciidocrs-pdf`,
//! `asciidocrs-epub`): the options they have in common, reading an input, naming an output.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::{Options, SafeMode};

/// The value of `-S`.
pub fn safe_mode(name: &str) -> Result<SafeMode, String> {
    SafeMode::from_name(name)
        .ok_or_else(|| format!("{name}: expected unsafe, safe, server or secure"))
}

/// The directory of an input file, where its includes and images resolve.
pub fn directory(input: &Path) -> PathBuf {
    match input.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_owned(),
        _ => PathBuf::from("."),
    }
}

/// Reads an input (`-`: the standard input) and sets its path and its base directory in the
/// options: `base_dir` (`-B`), or else the directory of the file, or the current one.
pub fn read_input(
    input: &str,
    base_dir: Option<&Path>,
    options: &mut Options,
) -> io::Result<String> {
    let (src, dir) = if input == "-" {
        let mut src = String::new();
        io::stdin().read_to_string(&mut src)?;
        (src, PathBuf::from("."))
    } else {
        let path = Path::new(input);
        options.path = Some(input.to_owned());
        (asciidocrs_parser::source::read(path)?, directory(path))
    };
    options.base_dir = Some(base_dir.unwrap_or(&dir).canonicalize()?);
    Ok(src)
}

/// Where the output of `input` goes: `out_file` (`-o`), or the standard output (`-`) for the
/// standard input, or `default` (the input with another extension), in `destination_dir`
/// (`-D`) if there is one.
pub fn output(
    input: &str,
    out_file: Option<&str>,
    destination_dir: Option<&Path>,
    default: impl FnOnce() -> PathBuf,
) -> String {
    match (out_file, input) {
        (Some(out), _) => out.to_owned(),
        (None, "-") => "-".to_owned(),
        (None, _) => {
            let name = default();
            match destination_dir {
                Some(dir) => dir.join(name.file_name().unwrap_or_default()),
                None => name,
            }
            .to_string_lossy()
            .into_owned()
        }
    }
}

/// Writes a binary output: to the standard output for `-`.
pub fn write(out: &str, content: &[u8]) -> io::Result<()> {
    if out == "-" {
        io::stdout().write_all(content)
    } else {
        std::fs::write(out, content)
    }
}
