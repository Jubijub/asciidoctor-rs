//! Positions in a text, as the protocol counts them, and `file:` URIs.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The lines of a text, to turn byte offsets into protocol positions and back. Columns are
/// counted in UTF-16 code units, or in bytes when the client and the server agree on UTF-8.
pub struct LineIndex<'t> {
    text: &'t str,
    starts: Vec<usize>,
    utf8: bool,
}

impl<'t> LineIndex<'t> {
    pub fn new(text: &'t str, utf8: bool) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        LineIndex { text, starts, utf8 }
    }

    /// The position (`{line, character}`) of a byte offset.
    pub fn position(&self, offset: usize) -> Value {
        let offset = offset.min(self.text.len());
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let start = self.starts[line];
        // an offset inside a character counts from its start
        let mut end = offset;
        while !self.text.is_char_boundary(end) {
            end -= 1;
        }
        let before = &self.text[start..end];
        let character = if self.utf8 {
            before.len()
        } else {
            before.encode_utf16().count()
        };
        json!({ "line": line, "character": character })
    }

    pub fn range(&self, start: usize, end: usize) -> Value {
        json!({ "start": self.position(start), "end": self.position(end.max(start)) })
    }

    /// The range of the whole text.
    pub fn whole(&self) -> Value {
        self.range(0, self.text.len())
    }

    /// The byte offset of a position (`{line, character}`), clamped to the text.
    pub fn offset(&self, position: &Value) -> usize {
        let line = position["line"].as_u64().unwrap_or(0) as usize;
        let character = position["character"].as_u64().unwrap_or(0) as usize;
        let Some(&start) = self.starts.get(line) else {
            return self.text.len();
        };
        let end = self.starts.get(line + 1).map_or(self.text.len(), |&e| e);
        let line_text = &self.text[start..end];
        if self.utf8 {
            let mut k = character.min(line_text.len());
            while !line_text.is_char_boundary(k) {
                k -= 1;
            }
            return start + k;
        }
        let mut units = 0;
        for (k, c) in line_text.char_indices() {
            if units >= character {
                return start + k;
            }
            units += c.len_utf16();
        }
        end
    }

    /// Whether columns count bytes (UTF-8) rather than UTF-16 code units.
    pub fn utf8(&self) -> bool {
        self.utf8
    }

    /// The offset of the start of the line holding `offset`.
    pub fn line_start(&self, offset: usize) -> usize {
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        self.starts[line]
    }
}

/// The path of a `file:` URI (percent-decoded); `None` for another scheme.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // `file:///c%3A/...` on Windows: no leading slash before the drive
    let bytes = rest.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?, 16)
        {
            decoded.push(b);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let mut path = String::from_utf8(decoded).ok()?;
    if cfg!(windows) && path.len() > 2 && path.as_bytes()[2] == b':' {
        path.remove(0);
    }
    Some(PathBuf::from(path))
}

/// The `file:` URI of a path, percent-encoded as VS Code writes them.
pub fn path_to_uri(path: &Path) -> String {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = path.to_string_lossy().replace('\\', "/");
    let mut uri = String::from("file://");
    if !text.starts_with('/') {
        uri.push('/');
    }
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_round_trip() {
        let text = "a\nél😀x\n";
        for utf8 in [false, true] {
            let index = LineIndex::new(text, utf8);
            // a, é, l, 😀, x, the line end
            for offset in [0, 2, 4, 5, 9, 10, text.len()] {
                assert_eq!(
                    index.offset(&index.position(offset)),
                    offset,
                    "{utf8} {offset}"
                );
            }
        }
        // the x: in UTF-16 é is one unit, 😀 two; in UTF-8 two and four bytes
        assert_eq!(LineIndex::new(text, false).position(9)["character"], 4);
        assert_eq!(LineIndex::new(text, true).position(9)["character"], 7);
    }

    #[test]
    fn uris() {
        // on Windows a path has a drive, which the URI keeps
        let (path, expected) = if cfg!(windows) {
            (r"C:\tmp\a b\é.adoc", "file:///C%3A/tmp/a%20b/%C3%A9.adoc")
        } else {
            ("/tmp/a b/é.adoc", "file:///tmp/a%20b/%C3%A9.adoc")
        };
        let path = Path::new(path);
        let uri = path_to_uri(path);
        assert_eq!(uri, expected);
        assert_eq!(uri_to_path(&uri).unwrap(), path);
    }
}
