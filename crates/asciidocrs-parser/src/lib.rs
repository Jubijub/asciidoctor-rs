//! A lossless AsciiDoc parser.
//!
//! Parsing produces a concrete syntax tree (a [rowan] tree) whose text is the source, byte for
//! byte: comments, trailing whitespace, preprocessor directives and the lines they exclude are
//! all in it. On top of it, [`ast`] gives a typed view, and [`asg`] lowers it to the AsciiDoc
//! Abstract Semantic Graph that the AsciiDoc TCK checks.
//!
//! The behavior follows Asciidoctor (Ruby), the reference implementation; where it departs
//! from it or from the AsciiDoc specification, the code says so in a `NOTE`.
//!
//! ```
//! use asciidocrs_parser::{Attributes, parse_document};
//!
//! let src = "= Title\n\nSome *strong* text.\n";
//! let parse = parse_document(src, Attributes::with_defaults());
//! assert_eq!(parse.syntax().text().to_string(), src);
//! let asg = asciidocrs_parser::asg::document(&parse);
//! assert_eq!(asg["blocks"][0]["inlines"][1]["variant"], "strong");
//! ```

pub mod asg;
pub mod ast;
pub mod attributes;
pub mod attrlist;
mod header;
pub mod include;
mod inline;
pub mod lines;
pub mod model;
mod parser;
pub mod preprocessor;
mod sink;
pub mod source;
mod stack;
pub mod subs;
pub mod syntax;
pub mod table;

pub use attributes::Attributes;
pub use header::Author;
pub use include::{FsLoader, Includes, Loader};
pub use inline::{Overlap, overlaps};
pub use parser::{
    Parse, SourceAttributes, VerbatimLayout, parse_document, parse_document_with_includes,
    parse_inline,
};
pub use preprocessor::{Diagnostic, Severity, preprocess};
pub use stack::with_large_stack;
pub use syntax::{SyntaxKind, SyntaxNode, SyntaxToken};
