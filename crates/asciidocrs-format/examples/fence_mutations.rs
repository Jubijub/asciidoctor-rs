//! How well `fences::out_of_step` finds a delimiter too many or missing: over the documents
//! given, adds and removes each `----` in turn, and compares the place it gives with the
//! place of the change.
//!
//!     cargo run --release -p asciidocrs-format --example fence_mutations -- ../asciidoctor

use asciidocrs_format::{config::documents, fences::out_of_step};

fn main() {
    let (mut exact, mut near, mut far, mut none, mut total) = (0, 0, 0, 0, 0);
    let verbose = std::env::var_os("VERBOSE").is_some();
    for dir in std::env::args().skip(1) {
        for file in documents(std::path::Path::new(&dir)) {
            let Ok(src) = std::fs::read_to_string(&file) else {
                continue;
            };
            for p in out_of_step(&src) {
                println!("unchanged: {}: {}", file.display(), p.message);
            }
            let lines: Vec<&str> = src.lines().collect();
            let fences: Vec<usize> = (0..lines.len()).filter(|&k| lines[k] == "----").collect();
            if fences.len() < 6 {
                continue;
            }
            for (n, &k) in fences.iter().enumerate() {
                for add in [true, false] {
                    let mut changed = lines.clone();
                    if add {
                        // after the block, or in the middle of the text after it
                        changed.splice(k + 1..k + 1, ["", "----"]);
                    } else {
                        changed.remove(k);
                    }
                    total += 1;
                    let places = out_of_step(&(changed.join("\n") + "\n"));
                    let Some(p) = places.first() else {
                        none += 1;
                        if verbose {
                            println!("none {}:{} add={add}", file.display(), k + 1);
                        }
                        continue;
                    };
                    let text = changed.join("\n");
                    let line = text[..p.start].matches('\n').count();
                    // how many delimiters away
                    let away = |l: usize| fences.iter().filter(|&&f| f < l).count();
                    let distance = away(line).abs_diff(n);
                    match distance {
                        0 | 1 => exact += 1,
                        2 | 3 => near += 1,
                        _ => {
                            far += 1;
                            if verbose {
                                println!("{}:{} add={add} -> {}", file.display(), k + 1, line + 1);
                            }
                        }
                    }
                }
            }
        }
    }
    println!(
        "{total} changes: {exact} found at the block, {near} a block away, {far} further, {none} not found"
    );
}
