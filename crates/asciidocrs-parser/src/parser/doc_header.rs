//! The document header (`Parser.parse_document_header`): the title, the author and revision
//! lines, and the attributes they set.

use super::{Meta, Parser};
use crate::header;
use crate::lines::{self, DelimiterKind};
use crate::syntax::SyntaxKind::*;

impl<'s> Parser<'s> {
    /// The document header: `Parser.parse_document_header` and `parse_header_metadata`.
    pub(super) fn header(&mut self) {
        // Blank lines and comments may come first; they stay outside the header.
        loop {
            self.skip_blank_lines();
            match self.peek() {
                Some(l) if lines::is_comment_line(l.text) => {
                    self.comment_line(l);
                }
                Some(l)
                    if lines::delimiter(l.text)
                        .is_some_and(|d| d.kind == DelimiterKind::Comment) =>
                {
                    let d = lines::delimiter(l.text).unwrap();
                    self.delimited(None, l, d, &Meta::default());
                }
                _ => break,
            }
        }
        let Some(start) = self.peek() else { return };
        // Block metadata may come before the document title (`parse_document_header`), unless
        // it gives the title a block title or a style: then it's a level-0 section.
        let (k, meta) = self.scan_metadata();
        let title_line = self
            .line_at(k)
            .filter(|_| !meta.title && meta.style.is_none());
        // `is_next_line_doctitle?`: a section title whose level, offset by `leveloffset`, is 0.
        let offset = self.leveloffset_at(k);
        let atx = title_line.and_then(|l| {
            lines::section_title(l.text).filter(|t| Self::offset_level(t.level, offset) == 0)
        });
        let setext = title_line.is_some()
            && self
                .setext_at(k)
                .is_some_and(|level| Self::offset_level(level, offset) == 0);
        if atx.is_some() || setext {
            let first = title_line.unwrap();
            self.sink.start(HEADER, start.offset);
            self.metadata(k);
            self.sink.start(DOCUMENT_TITLE, first.offset);
            let title = match &atx {
                Some(title) => &first.text[title.title.clone()],
                None => first.text,
            };
            // `doctitle`, unless set already (`parse_document_header`)
            if self.attributes.get("doctitle").is_none() {
                let value = self.attributes.substitute(title);
                self.attributes.set_from_document("doctitle", Some(&value));
            }
            // `[separator=::]` above the title is `title-separator`
            if let Some(separator) = meta.named("separator").map(str::to_owned)
                && self
                    .attributes
                    .set_from_document("title-separator", Some(&separator))
            {
                self.timeline
                    .record(first.offset, "title-separator", Some(&separator));
            }
            match &atx {
                Some(title) => {
                    self.heading_tokens(first, title);
                    self.i += 1;
                }
                None => {
                    self.setext_tokens();
                    // a setext document title implies compat mode (`parse_document_header`)
                    if self.attributes.set_from_document("compat-mode", Some("")) {
                        self.timeline.record(first.offset, "compat-mode", Some(""));
                    }
                }
            }
            self.sink.finish();
            self.sink.eol();
            self.header_entries();
            let mut implicit = Vec::new();
            let mut author_line = Vec::new();
            if self.peek().is_some_and(|l| !l.text.is_empty()) {
                let l = self.peek().unwrap();
                self.sink.start(AUTHOR_LINE, l.offset);
                self.tok(TEXT, l, 0..l.text.len());
                self.sink.finish();
                self.sink.eol();
                self.i += 1;
                let line = header::process_authors(l.text, false, true);
                self.set_header_attributes(&line, l.offset);
                author_line = line;
                // what the author line gave, as the header substitutions leave it
                // (`implicit_author`...): an attribute entry that differs overrides it
                implicit = ["author", "authorinitials", "authors"]
                    .iter()
                    .filter_map(|k| {
                        self.attributes
                            .get(k)
                            .map(|v| ((*k).to_owned(), v.to_owned()))
                    })
                    .collect();
                self.header_entries();
                if self.peek().is_some_and(|l| !l.text.is_empty()) {
                    let l = self.peek().unwrap();
                    self.sink.start(REVISION_LINE, l.offset);
                    self.tok(TEXT, l, 0..l.text.len());
                    self.sink.finish();
                    self.sink.eol();
                    self.i += 1;
                    self.set_header_attributes(&header::revision(l.text), l.offset);
                    self.header_entries();
                }
            }
            self.author_attributes(&implicit, Some(&author_line));
            self.sink.finish();
        } else if lines::attribute_entry(start.text).is_some() {
            // A header without a title: the attribute entries at the top of the document.
            // Asciidoctor skips blank lines between them (`parse_block_metadata_lines`).
            self.sink.start(HEADER, start.offset);
            loop {
                let k = self.next_nonblank(self.i);
                match self.line_at(k) {
                    Some(l) if lines::attribute_entry(l.text).is_some() => {
                        self.i = k;
                        self.attribute_entry(l);
                    }
                    Some(l) if lines::is_comment_line(l.text) => {
                        self.i = k;
                        self.comment_line(l);
                    }
                    _ => break,
                }
            }
            self.author_attributes(&[], None);
            self.sink.finish();
        } else {
            self.author_attributes(&[], None);
        }
    }

    /// Sets the attributes derived from a header line, those not set already, with their
    /// attribute references substituted (`apply_header_subs`).
    /// They are recorded in the timeline at `offset`, the line they come from.
    fn set_header_attributes(&mut self, derived: &[(String, String)], offset: usize) {
        for (name, value) in derived {
            if name == "authorcount" {
                if value != "0" && self.attributes.set_from_document(name, Some(value)) {
                    self.timeline.record(offset, name, Some(value));
                }
                continue;
            }
            if self.attributes.get(name).is_none() {
                let value = self.attributes.substitute(value);
                if self.attributes.set_from_document(name, Some(&value)) {
                    self.timeline.record(offset, name, Some(&value));
                }
            }
        }
    }

    /// The author attributes from an `author` or `authors` attribute entry that differs from
    /// the author line (`implicit`), or from `author_1`, `author_2`... entries that differ from
    /// what the author line says (`author_line`; `None` without a document title, where
    /// these entries do nothing), as `parse_header_metadata` gives them.
    fn author_attributes(
        &mut self,
        implicit: &[(String, String)],
        author_line: Option<&[(String, String)]>,
    ) {
        let get = |name: &str| {
            implicit
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        let author = self.attributes.get("author").map(str::to_owned);
        let authors = self.attributes.get("authors").map(str::to_owned);
        let mut derived = match (author, authors) {
            (Some(author), _) if Some(author.as_str()) != get("author") => {
                let mut derived = header::process_authors(&author, true, false);
                if self.attributes.get("authorinitials") != get("authorinitials") {
                    derived.retain(|(k, _)| k != "authorinitials");
                }
                derived
            }
            (_, Some(authors)) if Some(authors.as_str()) != get("authors") => {
                header::process_authors(&authors, true, true)
            }
            _ => match author_line.and_then(|line| header::indexed_authors(&self.attributes, line))
            {
                Some(derived) => derived,
                None => {
                    if self.attributes.get("authorcount").is_none() {
                        self.attributes.set_from_document("authorcount", Some("0"));
                    }
                    return;
                }
            },
        };
        if derived.iter().any(|(k, v)| k == "authorcount" && v == "0") {
            return;
        }
        if self.attributes.get("email").is_none()
            && let Some(email) = derived
                .iter()
                .find(|(k, _)| k == "email_1")
                .map(|(_, v)| v.clone())
                .or_else(|| self.attributes.get("email_1").map(str::to_owned))
        {
            derived.push(("email".to_owned(), email));
        }
        // recorded where the header ends, after its lines and entries
        let offset = self
            .line_at(self.i.saturating_sub(1))
            .map_or(0, |l| l.offset);
        for (name, value) in derived {
            if self.attributes.set_from_document(&name, Some(&value)) {
                self.timeline.record(offset, &name, Some(&value));
            }
        }
    }

    /// Attribute entries and comments, up to the first other line (`process_attribute_entries`).
    fn header_entries(&mut self) {
        while let Some(l) = self.peek() {
            if lines::attribute_entry(l.text).is_some() {
                self.attribute_entry(l);
            } else if lines::is_comment_line(l.text) {
                self.comment_line(l);
            } else if let Some(d) =
                lines::delimiter(l.text).filter(|d| d.kind == DelimiterKind::Comment)
            {
                self.delimited(None, l, d, &Meta::default());
            } else {
                break;
            }
        }
    }
}
