//! Document attributes, as far as parsing needs them.

use std::collections::{BTreeMap, BTreeSet};

/// The document attributes in effect, and which of them the API locked.
///
/// Attributes passed through the API override (and lock) those set by attribute entries in
/// the document, as in Asciidoctor; a name ending in `@` sets a soft default instead, which
/// the document may override.
#[derive(Debug, Clone, Default)]
pub struct Attributes {
    values: BTreeMap<String, String>,
    locked: BTreeSet<String>,
}

impl Attributes {
    /// The intrinsic attributes Asciidoctor defines for an HTML 5 article in safe mode,
    /// as far as they matter to preprocessor conditionals and attribute references.
    pub fn with_defaults() -> Self {
        let mut attrs = Self::default();
        for (name, value) in [
            ("asciidoctor", ""),
            ("asciidoctor-version", "2.1.0"),
            ("backend", "html5"),
            ("backend-html5", ""),
            ("basebackend", "html"),
            ("basebackend-html", ""),
            ("doctype", "article"),
            ("doctype-article", ""),
            ("filetype", "html"),
            ("filetype-html", ""),
            ("outfilesuffix", ".html"),
            ("safe-mode-name", "safe"),
            ("safe-mode-safe", ""),
            ("safe-mode-level", "1"),
            ("embedded", ""),
            ("notitle", ""),
            ("attribute-missing", "skip"),
            ("attribute-undefined", "drop-line"),
            ("empty", ""),
            ("sp", " "),
            ("nbsp", "&#160;"),
            ("zwsp", "&#8203;"),
            ("wj", "&#8288;"),
            ("apos", "&#39;"),
            ("quot", "&#34;"),
            ("lsquo", "&#8216;"),
            ("rsquo", "&#8217;"),
            ("ldquo", "&#8220;"),
            ("rdquo", "&#8221;"),
            ("deg", "&#176;"),
            ("plus", "&#43;"),
            ("brvbar", "&#166;"),
            ("vbar", "|"),
            ("amp", "&"),
            ("lt", "<"),
            ("gt", ">"),
            ("startsb", "["),
            ("endsb", "]"),
            ("caret", "^"),
            ("asterisk", "*"),
            ("tilde", "~"),
            ("backslash", "\\"),
            ("backtick", "`"),
            ("two-colons", "::"),
            ("two-semicolons", ";;"),
            ("cpp", "C++"),
            ("pp", "&#43;&#43;"),
        ] {
            attrs.values.insert(name.to_owned(), value.to_owned());
        }
        attrs
    }

    /// Applies attributes passed through the API: `Some(value)` sets, `None` unsets.
    pub fn apply_api<'a>(&mut self, attrs: impl IntoIterator<Item = (&'a str, Option<&'a str>)>) {
        for (name, value) in attrs {
            let (name, soft) = match name.strip_suffix('@') {
                Some(name) => (name, true),
                None => (name, false),
            };
            let (name, value) = match name.strip_suffix('!') {
                Some(name) => (name, None),
                None => (name, value),
            };
            match value {
                Some(value) => {
                    self.values.insert(name.to_owned(), value.to_owned());
                }
                None => {
                    self.values.remove(name);
                }
            }
            if !soft {
                self.locked.insert(name.to_owned());
            }
        }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    pub fn is_set(&self, name: &str) -> bool {
        self.values.contains_key(name)
    }

    /// Whether the API locked the attribute: attribute entries in the document can't change it.
    pub fn is_locked(&self, name: &str) -> bool {
        self.locked.contains(name)
    }

    /// Sets (`Some`) or unsets (`None`) an attribute from an attribute entry in the document.
    /// Returns false if the API locked the attribute.
    pub fn set_from_document(&mut self, name: &str, value: Option<&str>) -> bool {
        if self.locked.contains(name) {
            return false;
        }
        match value {
            Some(value) => self.values.insert(name.to_owned(), value.to_owned()),
            None => self.values.remove(name),
        };
        true
    }

    /// Replaces attribute references (`{name}`) with the value of the attribute.
    /// A reference to a missing attribute is left as is (`attribute-missing: skip`).
    ///
    /// NOTE: this does not handle `{set:...}`, `{counter:...}`, nor escaped references yet.
    pub fn substitute(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            let name_len = after
                .char_indices()
                .take_while(|&(i, c)| {
                    if i == 0 {
                        crate::lines::is_word_char(c)
                    } else {
                        crate::lines::is_word_char(c) || c == '-'
                    }
                })
                .map(|(i, c)| i + c.len_utf8())
                .last()
                .unwrap_or(0);
            if name_len > 0 && after[name_len..].starts_with('}') {
                let name = &after[..name_len];
                match self.get(name) {
                    Some(value) => out.push_str(value),
                    None => out.push_str(&rest[open..open + name_len + 2]),
                }
                rest = &after[name_len + 1..];
            } else {
                out.push('{');
                rest = after;
            }
        }
        out.push_str(rest);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_attributes_are_locked() {
        let mut attrs = Attributes::default();
        attrs.apply_api([("a", Some("1")), ("b@", Some("2")), ("c", None)]);
        assert!(!attrs.set_from_document("a", Some("x")));
        assert!(attrs.set_from_document("b", Some("x")));
        assert_eq!(
            (attrs.get("a"), attrs.get("b"), attrs.get("c")),
            (Some("1"), Some("x"), None)
        );
    }

    #[test]
    fn substitutes_references() {
        let mut attrs = Attributes::default();
        attrs.apply_api([("name", Some("value"))]);
        assert_eq!(
            attrs.substitute("a {name} {missing} {"),
            "a value {missing} {"
        );
    }
}
