//! `xrefstyle`: a cross reference that has no text of its own shows the number of its target
//! (`AbstractBlock#xreftext`, `Section#xreftext`), for all the converters.

use asciidocrs_parser::ast::SpanVariant;
use asciidocrs_parser::model::{Block, Inline};

/// What a section or a captioned block is called in a reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Numbering {
    /// The kind of a section, and its number when it has one (`2.1.`).
    Section {
        name: String,
        number: Option<String>,
    },
    /// The caption of a block, `Figure 1. `.
    Caption(String),
}

impl Numbering {
    /// That of a block of a [prepared](super::prepare) document.
    pub fn of(block: &Block) -> Option<Self> {
        if block.name == "section" {
            return Some(Numbering::Section {
                name: block.metadata.attr("sectname")?.to_owned(),
                number: block.metadata.attr("sectnum").map(str::to_owned),
            });
        }
        block
            .caption
            .clone()
            .filter(|c| !c.is_empty() && block.title.is_some())
            .map(Numbering::Caption)
    }

    /// The text of a reference in `style` (`full`, `short`, or else `basic`) to a target with
    /// this title. `attribute` gives the value of a document attribute.
    pub fn text(
        &self,
        style: &str,
        title: Vec<Inline>,
        attribute: impl Fn(&str) -> Option<String>,
    ) -> Vec<Inline> {
        let span = |variant, inlines| Inline::Span {
            variant,
            constrained: true,
            attrlist: None,
            inlines,
            marks: None,
            location: None,
        };
        // as an attribute value is: its special characters are escaped already
        let text = |value: String| Inline::Text {
            value,
            raw: true,
            location: None,
        };
        let (label, emphasis) = match self {
            Numbering::Section { name, number } => (
                number.as_ref().map(|number| {
                    let number = number.trim_end_matches('.');
                    match attribute(&format!("{name}-refsig")) {
                        Some(signifier) => format!("{signifier} {number}"),
                        None => number.to_owned(),
                    }
                }),
                matches!(name.as_str(), "chapter" | "appendix"),
            ),
            Numbering::Caption(caption) => (
                Some(caption.strip_suffix(". ").unwrap_or(caption).to_owned()),
                false,
            ),
        };
        match (style, label) {
            ("short", Some(label)) => vec![text(label)],
            ("full", Some(label)) => {
                let variant = if emphasis {
                    SpanVariant::Emphasis
                } else {
                    SpanVariant::DoubleQuoted
                };
                vec![text(format!("{label}, ")), span(variant, title)]
            }
            _ if emphasis => vec![span(SpanVariant::Emphasis, title)],
            _ => title,
        }
    }
}
