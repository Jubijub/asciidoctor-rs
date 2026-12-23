//! Attribute entries (`Parser.process_attribute_entry`): the value one sets, with the
//! substitutions it gets.

use super::emit::restore_entities;
use super::{EntryValue, Parser, escape_specialchars};
use crate::inline;
use crate::lines;
use crate::preprocessor::{self, Line};
use crate::syntax::SyntaxKind::*;

impl<'s> Parser<'s> {
    /// The value an attribute entry sets (`Document#apply_attribute_value_subs`): the content
    /// of `pass:subs[content]` with those substitutions, or otherwise the value with its
    /// attribute references substituted (`apply_header_subs`).
    ///
    /// NOTE: of the substitutions a `pass:` names, only the special characters, the
    /// attribute references and, of the replacements, the restoring of the character
    /// references the special characters escaped are applied (the others give HTML in
    /// Asciidoctor).
    fn attribute_value_subs(&self, value: &str) -> String {
        let Some((spec, content)) = pass_value(value) else {
            return self.attributes.substitute(value);
        };
        if spec.is_empty() {
            return content.to_owned();
        }
        let subs = inline::Subs::resolve_inline(spec);
        let mut content = content.to_owned();
        if subs.specialchars {
            content = escape_specialchars(&content);
        }
        if subs.attributes {
            content = self.attributes.substitute(&content);
        }
        if subs.specialchars && subs.replacements {
            content = restore_entities(&content);
        }
        content
    }

    /// The value of an attribute entry: as the text gets it, and as Asciidoctor stores it
    /// (`apply_header_subs` escapes the special characters before it substitutes the
    /// references; a reference to an attribute an entry set gives what that entry stored).
    /// `{counter:...}` and `{set:...}` take effect once.
    fn entry_value(&mut self, v: &str) -> EntryValue {
        if v.starts_with("pass:") {
            let value = self.attribute_value_subs(v);
            let markup =
                pass_value(v).map(|(spec, _)| (0..value.len(), inline::Subs::resolve_inline(spec)));
            return EntryValue {
                plain: value.clone(),
                stored: value,
                markup: markup.into_iter().collect(),
            };
        }
        self.substitute_references(v)
    }

    /// Substitutes the attribute references in `v` (`sub_attributes`), `{counter:...}` and
    /// `{set:...}` taking effect: the result, and the result with the special characters
    /// escaped first (see [`Self::entry_value`]).
    pub(super) fn substitute_references(&mut self, v: &str) -> EntryValue {
        let chars: Vec<(usize, char)> = v.char_indices().collect();
        let ch = |k: usize| chars.get(k).map(|&(_, c)| c);
        let at = |k: usize| chars.get(k).map_or(v.len(), |&(i, _)| i);
        let (mut plain, mut stored) = (String::new(), String::new());
        let mut markup = inline::Markup::new();
        let mut lit = 0;
        let mut k = 0;
        while k < chars.len() {
            let end = (ch(k) == Some('{'))
                .then(|| inline::reference_end(&ch, k + 1))
                .flatten();
            let Some(end) = end else {
                k += 1;
                continue;
            };
            let text = &v[at(lit)..at(k)];
            plain.push_str(text);
            stored.push_str(&escape_specialchars(text));
            let body = &v[at(k + 1)..at(end - 1)];
            let key = body.to_lowercase();
            let from_entry = self
                .stored_values
                .get(&key)
                .filter(|_| self.attributes.get(&key).is_some())
                .cloned();
            match self.attributes.resolve_reference(body) {
                Some(r) => {
                    let r = r.replace(crate::attributes::DROP, "");
                    if self.attributes.get(&key) == Some(&r)
                        && let Some(parts) = self.attributes.markup(&key)
                    {
                        let at = plain.len();
                        markup.extend(
                            parts
                                .iter()
                                .map(|(r, subs)| (at + r.start..at + r.end, *subs)),
                        );
                    }
                    stored.push_str(from_entry.as_deref().unwrap_or(&r));
                    plain.push_str(&r);
                }
                None => {
                    let raw = &v[at(k)..at(end)];
                    plain.push_str(raw);
                    stored.push_str(&escape_specialchars(raw));
                }
            }
            k = end;
            lit = end;
        }
        let text = &v[at(lit)..];
        plain.push_str(text);
        stored.push_str(&escape_specialchars(text));
        // a reference that drops its line leaves nothing of a value on one line
        // (`sub_attributes`)
        if plain.contains(crate::attributes::DROP_LINE) {
            return EntryValue::default();
        }
        EntryValue {
            plain,
            stored,
            markup,
        }
    }

    /// An attribute entry, with any value continuation lines.
    pub(super) fn attribute_entry(&mut self, l: Line<'s>) {
        let e = lines::attribute_entry(l.text).expect("attribute entry");
        let joined = self.entry_value_text(self.i).0;
        let value = match (&e.bang, &e.value) {
            (Some(_), _) => None,
            (None, _) => Some(joined.as_str()),
        };
        let name = &l.text[e.name.clone()];
        let (value, stored, markup) = match value.map(|v| self.entry_value(v)) {
            Some(v) => (Some(v.plain), Some(v.stored), v.markup),
            None => (None, None, Vec::new()),
        };
        // `Parser.store_attribute`: a `leveloffset` of `+n` or `-n` is relative.
        let value = match value {
            Some(v) if name == "leveloffset" && v.starts_with(['+', '-']) => {
                Some((self.leveloffset() + preprocessor::leading_int(&v)).to_string())
            }
            v => v,
        };
        let set = self.attributes.set_from_document(name, value.as_deref());
        let stored = match (&value, stored) {
            // a relative `leveloffset`, resolved
            (Some(v), Some(_)) if name == "leveloffset" => Some(v.clone()),
            (_, stored) => stored,
        };
        if set {
            self.timeline.record(l.offset, name, value.as_deref());
            if !markup.is_empty() {
                self.attributes.set_markup(name, markup.clone());
                self.timeline.record_markup(l.offset, markup);
            }
            match &stored {
                Some(v) => self.stored_values.insert(name.to_lowercase(), v.clone()),
                None => self.stored_values.remove(&name.to_lowercase()),
            };
        }
        self.entry_values.insert(l.offset, stored);
        self.sink.start(ATTRIBUTE_ENTRY, l.offset);
        self.tok(COLON, l, 0..1);
        if let Some(b) = e.bang.clone().filter(|b| b.start < e.name.start) {
            self.tok(BANG, l, b);
        }
        self.tok(ATTRIBUTE_NAME, l, e.name.clone());
        if let Some(b) = e.bang.clone().filter(|b| b.start > e.name.start) {
            self.tok(BANG, l, b);
        }
        let colon =
            e.name.end + usize::from(e.bang.as_ref().is_some_and(|b| b.start > e.name.start));
        self.tok(COLON, l, colon..colon + 1);
        self.i += 1;
        if let Some(value) = e.value {
            self.tok(WHITESPACE, l, colon + 1..value.start);
            let mut line = l;
            let mut range = value;
            let mut con = None;
            loop {
                let text = &line.text[range.clone()];
                match lines::value_continuation(text, con) {
                    Some(cont) => {
                        con = text.chars().last();
                        let cont = range.start + cont.start..range.start + cont.end;
                        self.tok(ATTRIBUTE_VALUE, line, range.start..cont.start);
                        self.tok(LINE_CONTINUATION, line, cont);
                        match self.peek() {
                            Some(next) if !next.text.is_empty() => {
                                self.sink.eol();
                                let indent = next.text.len() - next.text.trim_start().len();
                                self.tok(WHITESPACE, next, 0..indent);
                                line = next;
                                range = indent..next.text.len();
                                self.i += 1;
                            }
                            _ => break,
                        }
                    }
                    None => {
                        self.tok(ATTRIBUTE_VALUE, line, range);
                        break;
                    }
                }
            }
        }
        self.sink.finish();
        self.sink.eol();
    }
}

/// The substitutions and content of an attribute value `pass:subs[content]`
/// (`AttributeEntryPassMacroRx`).
fn pass_value(value: &str) -> Option<(&str, &str)> {
    let rest = value.strip_prefix("pass:")?;
    let open = rest.find('[')?;
    let spec = &rest[..open];
    let valid = spec.is_empty()
        || (spec.starts_with(|c: char| c.is_ascii_lowercase())
            && spec
                .split(',')
                .all(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase() || c == '-')));
    (valid && rest.ends_with(']')).then(|| (spec, &rest[open + 1..rest.len() - 1]))
}
