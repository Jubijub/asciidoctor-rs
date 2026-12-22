//! The text of source files: the encodings of includes, and the byte order marks
//! (`Helpers.prepare_source_string`).

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE};

/// Reads a document: UTF-8, or UTF-16 with a byte order mark. (The mark of UTF-8 stays; the
/// parser leaves it out.)
pub fn read(path: &std::path::Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    match decode_utf16(&bytes) {
        Some(text) => Ok(text),
        None => String::from_utf8(bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.utf8_error())),
    }
}

/// The text of UTF-16 that starts with a byte order mark; `None` for anything else.
pub(crate) fn decode_utf16(bytes: &[u8]) -> Option<String> {
    let encoding = match bytes {
        [0xff, 0xfe, ..] => UTF_16LE,
        [0xfe, 0xff, ..] => UTF_16BE,
        _ => return None,
    };
    Some(encoding.decode_with_bom_removal(bytes).0.into_owned())
}

/// `bytes` read in the encoding of this name (the `encoding` attribute of an include);
/// `None` for one that isn't known.
///
/// The names are those of the Encoding Standard of the web (`windows-1252`, `shift_jis`,
/// `euc-kr`, `utf-16le`...), and the ones Ruby gives some of them.
pub(crate) fn decode_as(bytes: &[u8], name: &str) -> Option<String> {
    let name = name.trim().to_lowercase();
    // the web reads ISO-8859-1 as Windows-1252, which differs in 0x80 to 0x9f
    if matches!(
        name.as_str(),
        "iso-8859-1" | "iso8859-1" | "latin1" | "latin-1"
    ) {
        return Some(bytes.iter().map(|&b| char::from(b)).collect());
    }
    let label = match name.as_str() {
        "cp932" | "csshiftjis" => "shift_jis",
        "cp936" => "gbk",
        "cp949" => "euc-kr",
        "cp950" | "big5-uao" => "big5",
        "cp65001" => "utf-8",
        "eucjp" => "euc-jp",
        "euckr" => "euc-kr",
        "maccyrillic" => "x-mac-cyrillic",
        "macroman" => "macintosh",
        name => name,
    };
    let encoding = Encoding::for_label(label.as_bytes())?;
    Some(encoding.decode_with_bom_removal(bytes).0.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        let read = |bytes: &[u8], name| decode_as(bytes, name);
        assert_eq!(read(b"caf\xe9", "ISO-8859-1").as_deref(), Some("caf\u{e9}"));
        assert_eq!(read(b"\x80", "Windows-1252").as_deref(), Some("\u{20ac}"));
        assert_eq!(read(b"\x80", "CP1252").as_deref(), Some("\u{20ac}"));
        assert_eq!(read(b"\xb1", "iso-8859-2").as_deref(), Some("\u{105}"));
        assert_eq!(read(b"\x93\xfa", "Shift_JIS").as_deref(), Some("\u{65e5}"));
        assert_eq!(read(b"\x93\xfa", "CP932").as_deref(), Some("\u{65e5}"));
        assert_eq!(read(b"a\0b\0", "UTF-16LE").as_deref(), Some("ab"));
        assert_eq!(read(b"a", "no-such-encoding"), None);
    }

    #[test]
    fn byte_order_marks() {
        assert_eq!(decode_utf16(b"\xff\xfea\0").as_deref(), Some("a"));
        assert_eq!(decode_utf16(b"\xfe\xff\0a").as_deref(), Some("a"));
        assert_eq!(decode_utf16(b"plain"), None);
    }
}
