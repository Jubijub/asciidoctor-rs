//! What the rules on the model need of it: the targets of cross references and the cross
//! references, footnotes, callouts and section titles.

use std::collections::HashSet;

use asciidocrs_parser::model::{self, Block, CellContent, Content, Inline, RefVariant};

/// What cross references can point to, and the cross references, gathered from a model.
#[derive(Default)]
pub(super) struct Targets {
    pub ids: HashSet<String>,
    /// Titles and reference texts (`<<Section Title>>` resolves by them).
    pub titles: HashSet<String>,
    /// The fragment of each cross reference inside the document, and where it is.
    pub xrefs: Vec<(String, (usize, usize))>,
    /// The references to footnotes that don't exist, and where they are.
    pub unresolved_footnotes: Vec<(String, (usize, usize))>,
    /// The callouts of verbatim blocks since the last callout list: their number, where.
    pending_callouts: Vec<(usize, (usize, usize))>,
    /// What is wrong with callouts, and where.
    pub callout_problems: Vec<(String, (usize, usize))>,
    /// The titles of the sections, and where they are.
    pub sections: Vec<(String, (usize, usize))>,
}

impl Targets {
    /// `nested`: in an AsciiDoc table cell, whose locations aren't in the source.
    pub fn blocks(&mut self, blocks: &[Block], nested: bool) {
        for block in blocks {
            if block.name == "section"
                && !nested
                && let (Some(title), Some(location)) = (&block.title, block.location)
            {
                self.sections.push((model::plain_text(title), location));
            }
            if let Some(id) = &block.id {
                self.ids.insert(id.clone());
            }
            if let Some(reftext) = &block.reftext {
                self.titles.insert(reftext.clone());
            }
            if let Some(title) = &block.title {
                self.titles.insert(model::plain_text(title));
                self.inlines(title, nested);
            }
            match &block.content {
                Content::Inlines(inlines) => self.inlines(inlines, nested),
                Content::Blocks(blocks) => self.blocks(blocks, nested),
                Content::Items(items) => {
                    if block.variant.as_deref() == Some("callout") && !nested {
                        self.callout_list(items);
                    }
                    for item in items {
                        for term in &item.terms {
                            self.inlines(term, nested);
                        }
                        if let Some(principal) = &item.principal {
                            self.inlines(principal, nested);
                        }
                        self.blocks(&item.blocks, nested);
                    }
                }
                Content::Table(table) => {
                    for cell in table
                        .head
                        .iter()
                        .chain(&table.body)
                        .chain(&table.foot)
                        .flatten()
                    {
                        match &cell.content {
                            CellContent::Text(inlines) | CellContent::Literal(inlines) => {
                                self.inlines(inlines, nested)
                            }
                            CellContent::Paragraphs(paragraphs) => {
                                for p in paragraphs {
                                    self.inlines(p, nested);
                                }
                            }
                            CellContent::Document(doc) => self.blocks(&doc.blocks, true),
                        }
                    }
                }
                Content::Empty => {}
            }
        }
    }

    pub fn inlines(&mut self, inlines: &[Inline], nested: bool) {
        for inline in inlines {
            match inline {
                Inline::Anchor { id, reftext, .. } => {
                    self.ids.insert(id.clone());
                    if let Some(reftext) = reftext {
                        self.titles.insert(reftext.clone());
                    }
                }
                Inline::Ref {
                    variant,
                    inlines,
                    xref,
                    location,
                    ..
                } => {
                    if *variant == RefVariant::Xref
                        && !nested
                        && let (Some(xref), Some(location)) = (xref, location)
                        && xref.path.is_none()
                        && let Some(fragment) = &xref.fragment
                        && !fragment.contains('{')
                    {
                        self.xrefs.push((fragment.clone(), *location));
                    }
                    self.inlines(inlines, nested);
                }
                Inline::Footnote {
                    id: Some(id),
                    unresolved: true,
                    location: Some(location),
                    ..
                } if !nested => self.unresolved_footnotes.push((id.clone(), *location)),
                Inline::Span { inlines, .. }
                | Inline::Pass { inlines, .. }
                | Inline::Footnote { inlines, .. }
                | Inline::IndexTerm { inlines, .. }
                | Inline::Button { inlines } => self.inlines(inlines, nested),
                Inline::Image { alt, .. } => self.inlines(alt, nested),
                Inline::Menu { items, .. } => {
                    for item in items {
                        self.inlines(item, nested);
                    }
                }
                Inline::Callout {
                    number,
                    location: Some(location),
                    ..
                } if !nested => {
                    if let Ok(number) = number.parse() {
                        self.pending_callouts.push((number, *location));
                    }
                }
                _ => {}
            }
        }
    }

    /// A callout list: each item has its callouts (`no callout found for <N>`), and each
    /// callout since the last list has its item.
    fn callout_list(&mut self, items: &[model::ListItem]) {
        for (k, item) in items.iter().enumerate() {
            if !item.metadata.attributes.contains_key("coids")
                && let Some(location) = item.location
            {
                self.callout_problems
                    .push((format!("No callout found for <{}>", k + 1), location));
            }
        }
        for (number, location) in std::mem::take(&mut self.pending_callouts) {
            if number > items.len() {
                self.callout_problems.push((
                    format!("Callout <{number}> has no item in the callout list after it"),
                    location,
                ));
            }
        }
    }

    /// The callouts no callout list follows.
    pub fn finish(&mut self) {
        for (number, location) in std::mem::take(&mut self.pending_callouts) {
            self.callout_problems.push((
                format!("Callout <{number}> has no callout list after it"),
                location,
            ));
        }
    }
}
