//! Document attributes, as far as parsing needs them.

use std::collections::{BTreeMap, BTreeSet};

use crate::inline::Markup;

/// The name of an attribute as an entry sets it (`sanitize_attribute_name`): its word
/// characters and hyphens, in lower case (`:man manual:` sets `manmanual`).
pub fn sanitize_name(name: &str) -> String {
    name.chars()
        .filter(|&c| crate::lines::is_word_char(c) || c == '-')
        .collect::<String>()
        .to_lowercase()
}

/// The attribute an entry for `name` sets (`Parser.store_attribute`): its name sanitized,
/// `numbered` as `sectnums` and `hardbreaks` as `hardbreaks-option`.
pub fn stored_name(name: &str) -> String {
    match sanitize_name(name).as_str() {
        "numbered" => "sectnums".to_owned(),
        "hardbreaks" => "hardbreaks-option".to_owned(),
        name => name.to_owned(),
    }
}

/// `Document#update_doctype_attributes`: the attributes setting `doctype` to `new` changes,
/// from the current doctype, backend and basebackend (`doctype-book`,
/// `backend-html5-doctype-book`...); nothing if the doctype stays.
fn doctype_changes(
    current: Option<&str>,
    backend: Option<&str>,
    basebackend: Option<&str>,
    new: &str,
) -> Vec<(String, Option<String>)> {
    if current == Some(new) {
        return Vec::new();
    }
    let mut changes = Vec::new();
    if let Some(current) = current {
        changes.push((format!("doctype-{current}"), None));
        if let Some(b) = backend {
            changes.push((format!("backend-{b}-doctype-{current}"), None));
        }
        if let Some(b) = basebackend {
            changes.push((format!("basebackend-{b}-doctype-{current}"), None));
        }
    }
    if let Some(b) = backend {
        changes.push((format!("backend-{b}-doctype-{new}"), Some(String::new())));
    }
    if let Some(b) = basebackend {
        changes.push((
            format!("basebackend-{b}-doctype-{new}"),
            Some(String::new()),
        ));
    }
    changes.push((format!("doctype-{new}"), Some(String::new())));
    changes
}

/// `INTRINSIC_ATTRIBUTES`: what a reference to these gives when they are not set.
const INTRINSIC: &[(&str, &str)] = &[
    ("startsb", "["),
    ("endsb", "]"),
    ("vbar", "|"),
    ("caret", "^"),
    ("asterisk", "*"),
    ("tilde", "~"),
    ("plus", "&#43;"),
    ("backslash", "\\"),
    ("backtick", "`"),
    ("blank", ""),
    ("empty", ""),
    ("sp", " "),
    ("two-colons", "::"),
    ("two-semicolons", ";;"),
    ("nbsp", "&#160;"),
    ("deg", "&#176;"),
    ("zwsp", "&#8203;"),
    ("quot", "&#34;"),
    ("apos", "&#39;"),
    ("lsquo", "&#8216;"),
    ("rsquo", "&#8217;"),
    ("ldquo", "&#8220;"),
    ("rdquo", "&#8221;"),
    ("wj", "&#8288;"),
    ("brvbar", "&#166;"),
    ("pp", "&#43;&#43;"),
    ("cpp", "C&#43;&#43;"),
    ("cxx", "C&#43;&#43;"),
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
];

/// Stands for a reference whose line is dropped when nothing else is on it (`{set:...}`,
/// `{counter2:...}`, and a missing attribute with `attribute-missing: drop`), as `DEL` does
/// in Asciidoctor.
pub const DROP: char = '\u{7f}';

/// Stands for a reference whose whole line is dropped (`{set:name!}` under
/// `attribute-undefined: drop-line`, and a missing attribute under
/// `attribute-missing: drop-line`), as `CAN` does in Asciidoctor.
pub const DROP_LINE: char = '\u{18}';

/// The document attributes in effect, and which of them the API locked.
///
/// Attributes passed through the API override (and lock) those set by attribute entries in
/// the document, as in Asciidoctor; a name ending in `@` sets a soft default instead, which
/// the document may override.
#[derive(Debug, Clone, Default)]
pub struct Attributes {
    values: BTreeMap<String, String>,
    locked: BTreeSet<String>,
    /// The counters (`{counter:name}`), which a locked attribute doesn't hold.
    counters: BTreeMap<String, String>,
    /// The substitutions of the values set by `pass:subs[content]`: Asciidoctor stores their
    /// HTML, so a reference gives that rather than text. Here the value stays as written, and
    /// the references to it get these substitutions ([`Self::markup`]).
    markup: BTreeMap<String, Markup>,
    /// See [`BackendState`].
    backend: BackendState,
}

/// What a `backend` attribute entry depends on.
#[derive(Debug, Clone, Copy, Default)]
struct BackendState {
    /// Whether an entry set or unset `htmlsyntax` since the last `backend` one took effect
    /// (`@attributes_modified`).
    syntax_modified: bool,
    /// Past the document header, where `backend` is an attribute as any other.
    body: bool,
}

/// `Document#update_backend_attributes` for a `backend` entry of the header that names an
/// HTML backend: the values it gives `backend` and `htmlsyntax`; `None` when it changes
/// nothing. An entry `htmlsyntax` counts only when a `backend` one follows it.
fn html_backend(
    current: Option<&str>,
    syntax: Option<&str>,
    syntax_modified: bool,
    new: &str,
) -> Option<(String, String)> {
    if current == Some(new) && !syntax_modified {
        return None;
    }
    let (new, syntax) = match new.strip_prefix('x') {
        Some(html) if html.starts_with("html") => (html, "xml"),
        _ => (new, syntax.unwrap_or("html")),
    };
    let backend = if new == "html" { "html5" } else { new };
    Some((backend.to_owned(), syntax.to_owned()))
}

/// Whether `backend` is one of the names of the HTML converter.
fn is_html_backend(backend: &str) -> bool {
    matches!(backend, "html" | "html5" | "xhtml" | "xhtml5")
}

impl Attributes {
    /// The intrinsic attributes Asciidoctor defines for an HTML 5 article in safe mode,
    /// as far as they matter to preprocessor conditionals and attribute references.
    pub fn with_defaults() -> Self {
        let mut attrs = Self::default();
        for (name, value) in [
            ("asciidoctor", ""),
            // `Asciidoctor::VERSION` of the clone it follows
            ("asciidoctor-version", "2.1.0.alpha.0"),
            ("backend", "html5"),
            ("backend-html5", ""),
            ("basebackend", "html"),
            ("basebackend-html", ""),
            ("doctype", "article"),
            ("doctype-article", ""),
            // `#{backend}-#{doctype}` and `#{basebackend}-#{doctype}` (`update_backend_attributes`)
            ("backend-html5-doctype-article", ""),
            ("basebackend-html-doctype-article", ""),
            ("filetype", "html"),
            // `update_backend_attributes`: `xml` for the `xhtml5` backend
            ("htmlsyntax", "html"),
            ("filetype-html", ""),
            ("outfilesuffix", ".html"),
            ("stylesdir", "."),
            ("safe-mode-name", "safe"),
            ("safe-mode-safe", ""),
            ("safe-mode-level", "1"),
            ("embedded", ""),
            ("notitle", ""),
            ("attribute-missing", "skip"),
            ("attribute-undefined", "drop-line"),
            // `DEFAULT_ATTRIBUTES` (lib/asciidoctor.rb)
            ("appendix-caption", "Appendix"),
            ("appendix-refsig", "Appendix"),
            ("caution-caption", "Caution"),
            ("chapter-refsig", "Chapter"),
            ("example-caption", "Example"),
            ("figure-caption", "Figure"),
            ("important-caption", "Important"),
            ("last-update-label", "Last updated"),
            ("note-caption", "Note"),
            ("part-refsig", "Part"),
            ("prewrap", ""),
            ("sectids", ""),
            ("section-refsig", "Section"),
            ("table-caption", "Table"),
            ("tip-caption", "Tip"),
            ("toc-placement", "auto"),
            ("toc-title", "Table of Contents"),
            ("untitled-label", "Untitled"),
            ("version-label", "Version"),
            ("warning-caption", "Warning"),
        ] {
            attrs.values.insert(name.to_owned(), value.to_owned());
        }
        // what the API sets in any case, which a document can't change (`Document#initialize`)
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_owned());
        for (name, value) in [("max-include-depth", "64"), ("user-home", home.as_str())] {
            attrs.values.insert(name.to_owned(), value.to_owned());
            attrs.locked.insert(name.to_owned());
        }
        attrs.locked.insert("allow-uri-read".to_owned());
        attrs
    }

    /// Applies attributes passed through the API: `Some(value)` sets, `None` unsets.
    /// Sets `doctype`, and the attributes derived from it ([`doctype_changes`]).
    fn set_doctype(&mut self, new: &str) {
        let changes = doctype_changes(
            self.values.get("doctype").map(String::as_str),
            self.values.get("backend").map(String::as_str),
            self.values.get("basebackend").map(String::as_str),
            new,
        );
        for (name, value) in changes {
            match value {
                Some(v) => self.values.insert(name, v),
                None => self.values.remove(&name),
            };
        }
        self.values.insert("doctype".to_owned(), new.to_owned());
    }

    /// The attributes of a nested document (an AsciiDoc table cell) whose parent has these
    /// (`Document#initialize` with a parent): the parent's attributes, locked, but for
    /// `doctype` (article again), `toc`, `toc-position`, `notitle` (set again: the document is
    /// embedded), `showtitle`; the parent's `toc-placement` (else `auto`) and `compat-mode`
    /// set, not locked.
    pub fn nested(&self) -> Attributes {
        let mut out = self.clone();
        let placement = out.values.remove("toc-placement");
        let compat = out.values.remove("compat-mode");
        for name in ["doctype", "toc", "toc-position", "notitle", "showtitle"] {
            out.values.remove(name);
        }
        out.locked = self
            .locked
            .iter()
            .chain(out.values.keys())
            .filter(|n| {
                !matches!(
                    n.as_str(),
                    "doctype"
                        | "toc"
                        | "toc-position"
                        | "notitle"
                        | "showtitle"
                        | "toc-placement"
                        | "compat-mode"
                )
            })
            .cloned()
            .collect();
        out.set_doctype("article");
        // converted embedded, so without its title (`Document#initialize`)
        out.values.insert("notitle".to_owned(), String::new());
        out.values.insert(
            "toc-placement".to_owned(),
            placement.unwrap_or_else(|| "auto".to_owned()),
        );
        if compat.is_some() {
            out.values.insert("compat-mode".to_owned(), String::new());
        }
        out
    }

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
                Some(value) if name == "doctype" => self.set_doctype(value),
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

    /// The parts of the value of the attribute set by `pass:subs[content]`.
    pub fn markup(&self, name: &str) -> Option<&Markup> {
        self.markup.get(&name.to_lowercase())
    }

    /// Records the markup of a value just set (see [`Self::markup`]).
    pub(crate) fn set_markup(&mut self, name: &str, markup: Markup) {
        self.markup.insert(stored_name(name), markup);
    }

    /// The header of the document is over (see [`BackendState`]).
    pub(crate) fn end_header(&mut self) {
        self.backend.body = true;
    }

    pub fn is_set(&self, name: &str) -> bool {
        self.values.contains_key(name)
    }

    /// Whether the API locked the attribute: attribute entries in the document can't change it.
    pub fn is_locked(&self, name: &str) -> bool {
        self.locked.contains(name)
    }

    /// Sets (`Some`) or unsets (`None`) an attribute from an attribute entry in the document,
    /// as [`stored_name`] names it (`showtitle` also sets or unsets `notitle`). Returns false
    /// if the API locked the attribute.
    pub fn set_from_document(&mut self, name: &str, value: Option<&str>) -> bool {
        let name = stored_name(name);
        if self.locked.contains(&name) {
            return false;
        }
        self.markup.remove(&name);
        if name == "showtitle" && !self.locked.contains("notitle") {
            match value {
                Some(_) => self.values.remove("notitle"),
                None => self.values.insert("notitle".to_owned(), String::new()),
            };
        }
        match value {
            Some(value) if name == "doctype" => self.set_doctype(value),
            Some(value) if name == "backend" && !self.backend.body && is_html_backend(value) => {
                let modified = std::mem::take(&mut self.backend.syntax_modified);
                let changes =
                    html_backend(self.get("backend"), self.get("htmlsyntax"), modified, value);
                if let Some((backend, syntax)) = changes {
                    self.values.insert(name, backend);
                    self.values.insert("htmlsyntax".to_owned(), syntax);
                }
            }
            Some(value) => {
                self.backend.syntax_modified |= name == "htmlsyntax";
                self.values.insert(name, value.to_owned());
            }
            None => {
                self.backend.syntax_modified |= name == "htmlsyntax";
                self.values.remove(&name);
            }
        };
        true
    }

    /// What a reference to `name` gives: the attribute (names are case-insensitive), or an
    /// intrinsic one.
    pub fn reference(&self, name: &str) -> Option<&str> {
        let key = name.to_lowercase();
        self.values
            .get(&key)
            .map(String::as_str)
            .or_else(|| INTRINSIC.iter().find(|(n, _)| *n == key).map(|&(_, v)| v))
    }

    /// Resolves an attribute reference in inline text, given what is between its braces
    /// (`Substitutors#sub_attributes`): `None` leaves it as written (a missing attribute,
    /// with `attribute-missing: skip`). `{set:...}` and `{counter:...}` change the attributes.
    /// The result may be [`DROP`] or [`DROP_LINE`].
    pub fn resolve_reference(&mut self, body: &str) -> Option<String> {
        let mut args = body.splitn(3, ':');
        let kind = args.next().unwrap_or("");
        match kind {
            "set" if body.contains(':') => {
                let name = args.next().unwrap_or("");
                let value = args.next().unwrap_or("");
                // `Parser.store_attribute`: `name!` or `!name` unsets
                let unset = match name.strip_suffix('!').or_else(|| name.strip_prefix('!')) {
                    Some(name) => {
                        self.set_from_document(name, None);
                        true
                    }
                    None => {
                        self.set_from_document(name, Some(value));
                        false
                    }
                };
                // an unset (no value) drops the line under `attribute-undefined: drop-line`
                if unset && self.get("attribute-undefined") == Some("drop-line") {
                    Some(DROP_LINE.to_string())
                } else {
                    Some(DROP.to_string())
                }
            }
            "counter" | "counter2" if body.contains(':') => {
                let name = args.next().unwrap_or("");
                let seed = args.next();
                let value = self.counter(name, seed);
                Some(if kind == "counter" {
                    value
                } else {
                    DROP.to_string()
                })
            }
            _ => match self.reference(body) {
                Some(v) => Some(v.to_owned()),
                None => match self.get("attribute-missing") {
                    Some("drop") => Some(DROP.to_string()),
                    Some("drop-line") => Some(DROP_LINE.to_string()),
                    _ => None,
                },
            },
        }
    }

    /// `Document#counter`: the next value of the counter `name` (starting at `seed`, or 1).
    pub fn counter(&mut self, name: &str, seed: Option<&str>) -> String {
        let locked = self.locked.contains(name);
        // a locked attribute counts from its counter, or else from its value
        let current = locked
            .then(|| self.counters.get(name).cloned())
            .flatten()
            .or_else(|| self.values.get(name).filter(|v| !v.is_empty()).cloned());
        let next = match current {
            Some(current) => next_value(&current),
            None => match seed {
                Some(seed) => seed
                    .parse::<i64>()
                    .ok()
                    .filter(|n| n.to_string() == seed)
                    .map_or_else(|| seed.to_owned(), |n| n.to_string()),
                None => "1".to_owned(),
            },
        };
        self.counters.insert(name.to_owned(), next.clone());
        if !locked {
            self.values.insert(name.to_owned(), next.clone());
        }
        next
    }

    /// Replaces attribute references (`{name}`) with the value of the attribute.
    /// A reference to a missing attribute is left as is (`attribute-missing: skip`).
    ///
    /// NOTE: this does not handle `{set:...}`, `{counter:...}`, nor escaped references (the
    /// parser substitutes attribute entry values and attribute lists with them).
    pub fn substitute(&self, text: &str) -> String {
        self.substitute_by(text, &|name| self.reference(name).map(str::to_owned))
    }

    /// [`Self::substitute`], with what each reference gives from `lookup`.
    pub fn substitute_by(&self, text: &str, lookup: &dyn Fn(&str) -> Option<String>) -> String {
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
                match lookup(name) {
                    Some(value) => out.push_str(&value),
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

/// `Helpers.nextval`: an integer plus one, or the successor of a string (`String#succ`).
pub fn next_value(current: &str) -> String {
    if let Ok(n) = current.parse::<i64>()
        && n.to_string() == current
    {
        return (n + 1).to_string();
    }
    succ(current)
}

/// `String#succ`, for the rightmost alphanumeric characters (with carry); a string without
/// any gets its last character incremented.
fn succ(s: &str) -> String {
    let mut chars: Vec<char> = s.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let Some(mut i) = chars.iter().rposition(|c| c.is_ascii_alphanumeric()) else {
        let last = chars.len() - 1;
        chars[last] = char::from_u32(chars[last] as u32 + 1).unwrap_or(chars[last]);
        return chars.into_iter().collect();
    };
    loop {
        let (next, carry) = match chars[i] {
            'z' => ('a', Some('a')),
            'Z' => ('A', Some('A')),
            '9' => ('0', Some('1')),
            c => (char::from_u32(c as u32 + 1).unwrap(), None),
        };
        chars[i] = next;
        let Some(first) = carry else { break };
        match chars[..i].iter().rposition(|c| c.is_ascii_alphanumeric()) {
            Some(j) => i = j,
            None => {
                chars.insert(i, first);
                break;
            }
        }
    }
    chars.into_iter().collect()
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
    fn counters() {
        let mut attrs = Attributes::default();
        assert_eq!(attrs.counter("n", None), "1");
        assert_eq!(attrs.counter("n", None), "2");
        assert_eq!(attrs.counter("l", Some("a")), "a");
        assert_eq!(attrs.counter("l", None), "b");
        assert_eq!(succ("az"), "ba");
        assert_eq!(succ("zz"), "aaa");
        assert_eq!(succ("a9"), "b0");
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

/// The document attributes in effect at each point of a document: those it starts with (the
/// defaults and the API's), then the changes its attribute entries make, in order.
#[derive(Debug, Clone, Default)]
pub struct AttributeTimeline {
    initial: Attributes,
    /// What each attribute entry that took effect sets (`None`: unsets), by its offset.
    changes: Vec<(usize, String, Option<String>)>,
    /// The substitutions of the values set by `pass:subs[content]`, by the offset of their
    /// entry ([`Attributes::markup`]).
    markup: BTreeMap<usize, Markup>,
    /// See [`BackendState`].
    backend: BackendState,
    /// See [`Self::is_xml`].
    xml: bool,
}

impl AttributeTimeline {
    pub fn new(initial: Attributes) -> Self {
        let xml = initial.get("htmlsyntax") == Some("xml")
            || initial
                .get("backend")
                .is_some_and(|b| b.starts_with("xhtml"));
        Self {
            initial,
            changes: Vec::new(),
            markup: BTreeMap::new(),
            backend: BackendState::default(),
            xml,
        }
    }

    /// Whether the HTML converter writes XML syntax (`<br/>`): what `htmlsyntax` said when the
    /// converter was created, by the API or by the last `backend` entry of the header.
    pub fn is_xml(&self) -> bool {
        self.xml
    }

    /// The header of the document is over (see [`BackendState`]).
    pub(crate) fn end_header(&mut self) {
        self.backend.body = true;
    }

    /// Records the substitutions of the value the entry at `offset` sets.
    pub(crate) fn record_markup(&mut self, offset: usize, markup: Markup) {
        self.markup.insert(offset, markup);
    }

    /// Records the change an attribute entry at `offset` makes; entries come in order.
    pub(crate) fn record(&mut self, offset: usize, name: &str, value: Option<&str>) {
        let name = stored_name(name);
        if name == "showtitle" {
            let notitle = value.is_none().then(String::new);
            self.changes.push((offset, "notitle".to_owned(), notitle));
        }
        if name == "doctype"
            && let Some(new) = value
        {
            let current = self.get("doctype", usize::MAX).map(str::to_owned);
            let backend = self.get("backend", usize::MAX).map(str::to_owned);
            let basebackend = self.get("basebackend", usize::MAX).map(str::to_owned);
            for (derived, v) in doctype_changes(
                current.as_deref(),
                backend.as_deref(),
                basebackend.as_deref(),
                new,
            ) {
                self.changes.push((offset, derived, v));
            }
        }
        if name == "htmlsyntax" {
            self.backend.syntax_modified = true;
        }
        if name == "backend"
            && !self.backend.body
            && let Some(new) = value.filter(|v| is_html_backend(v))
        {
            let modified = std::mem::take(&mut self.backend.syntax_modified);
            let changes = html_backend(
                self.get("backend", usize::MAX),
                self.get("htmlsyntax", usize::MAX),
                modified,
                new,
            );
            if let Some((backend, syntax)) = changes {
                self.xml = syntax == "xml";
                self.changes
                    .push((offset, "htmlsyntax".to_owned(), Some(syntax)));
                self.changes.push((offset, name, Some(backend)));
            }
            return;
        }
        self.changes.push((offset, name, value.map(str::to_owned)));
    }

    /// The attributes in effect at `offset`, after the entries before it.
    pub fn at(&self, offset: usize) -> Attributes {
        let mut attributes = self.initial.clone();
        let end = self.changes.partition_point(|(o, _, _)| *o < offset);
        for (offset, name, value) in &self.changes[..end] {
            attributes.markup.remove(name);
            if let Some(markup) = self.markup.get(offset) {
                attributes.markup.insert(name.clone(), markup.clone());
            }
            match value {
                Some(v) => {
                    attributes.values.insert(name.clone(), v.clone());
                }
                None => {
                    attributes.values.remove(name);
                }
            }
        }
        attributes
    }

    /// Whether the API set or unset the attribute (so that the document can't change it).
    pub fn is_locked(&self, name: &str) -> bool {
        self.initial.is_locked(&name.to_lowercase())
    }

    /// The value of the attribute `name` at `offset`, after the entries before it.
    pub fn get(&self, name: &str, offset: usize) -> Option<&str> {
        let name = name.to_lowercase();
        let end = self.changes.partition_point(|(o, _, _)| *o < offset);
        match self.changes[..end]
            .iter()
            .rev()
            .find(|(_, n, _)| *n == name)
        {
            Some((_, _, value)) => value.as_deref(),
            None => self.initial.get(&name),
        }
    }
}
