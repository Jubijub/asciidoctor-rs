//! Converts AsciiDoc to PDF, following asciidoctor-pdf (Ruby): its YAML themes, its default
//! fonts and its layout rules, on krilla (PDF) and parley (text layout).
//!
//! See `docs/converters.adoc` for the architecture and the decisions behind it.

pub mod convert;
pub mod fonts;
pub mod icons;
pub mod page;
pub mod text;
pub mod theme;
