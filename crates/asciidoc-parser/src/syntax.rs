//! The kinds of the nodes and tokens of the concrete syntax tree, and the rowan glue.
//!
//! The tree is lossless: the text of the root node is the source, byte for byte.
//! Everything the language gives meaning to (markers, delimiters, comments, preprocessor
//! directives, trailing whitespace) is a token of its own, so a formatter can rewrite the
//! layout and a linter can point at any of it.

/// The kind of a node or token of the concrete syntax tree.
#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum SyntaxKind {
    // ---------------------------------------------------------------- tokens
    /// Text with no syntax of its own, never containing a line terminator.
    TEXT = 0,
    /// The line terminator (`\n` or `\r\n`) of a line that takes part in the document.
    NEWLINE,
    /// Insignificant whitespace, e.g. trailing whitespace or the space after a marker.
    WHITESPACE,
    /// A byte order mark at the start of the source.
    BOM,
    /// A preprocessor directive line (`ifdef::...[]`, `endif::[]`, ...), with its line terminator.
    /// A single-line `ifdef::name[text]` keeps `text` as content, so its directive is split
    /// into two of these tokens around it.
    DIRECTIVE,
    /// A line the preprocessor excluded, with its line terminator.
    SKIPPED_LINE,
    /// A line comment (`// ...`), or a line of a comment block. Inside a paragraph it
    /// includes its line terminator, since it is not part of the paragraph text.
    COMMENT,
    /// The `=` (or `#`) marker of a document title, section title or discrete heading.
    HEADING_MARKER,
    /// The underline of a setext (two-line) title.
    HEADING_UNDERLINE,
    /// The marker of a list item (`*`, `-`, `.`, `1.`, ...).
    LIST_MARKER,
    /// A list continuation line (`+`).
    LIST_CONTINUATION,
    /// The opening or closing delimiter line of a delimited block.
    DELIMITER,
    /// `:` around the name of an attribute entry.
    COLON,
    /// `!` that unsets an attribute in an attribute entry.
    BANG,
    /// The name of an attribute entry.
    ATTRIBUTE_NAME,
    /// The value of an attribute entry (one line of it).
    ATTRIBUTE_VALUE,
    /// An attribute reference in inline text: `{name}`.
    ATTRIBUTE_REFERENCE,
    /// A ` \` line continuation at the end of an attribute entry value line.
    LINE_CONTINUATION,
    /// `[`, `]`, `[[` or `]]` around an attribute list or an anchor.
    L_BRACKET,
    R_BRACKET,
    /// The raw text of an attribute list, between its brackets.
    ATTRLIST,
    /// The `.` that starts a block title.
    DOT,
    /// The name and `::` of a block macro (`image::`), or the name and `:` of an inline macro
    /// (`link:`, `mailto:`, `xref:`).
    MACRO_NAME,
    /// The target of a macro, or a piece of it around attribute references. A URL or an
    /// email address is a target with nothing around it.
    MACRO_TARGET,
    /// `<` and `>` around a URL, `<<` and `>>` around a cross reference.
    ANGLE,
    /// The `,` between the target and the text of `<<id,text>>`.
    COMMA,
    /// The label of an admonition paragraph (`NOTE:`).
    ADMONITION_LABEL,
    /// A thematic break (`'''`) or page break (`<<<`) line.
    BREAK_MARKER,
    /// A block metadata line Asciidoctor reads and then drops, line terminator included: an
    /// attribute line or anchor in front of text folded into a list item's principal text.
    DROPPED_METADATA,
    /// The `> ` (or a lone `>`) at the start of a line of a Markdown blockquote, or a `"` around
    /// an air-quoted paragraph.
    QUOTE_MARKER,
    /// The `-- ` in front of the attribution of a Markdown blockquote or air-quoted paragraph.
    ATTRIBUTION_MARKER,
    /// A backslash that escapes inline markup. It is not part of the text.
    BACKSLASH,
    /// The marks of an inline span: `*` / `**`, `_` / `__`, `` ` `` / ``` `` ```, `#` / `##`.
    STRONG_MARK,
    EMPHASIS_MARK,
    CODE_MARK,
    MARK_MARK,
    SUPERSCRIPT_MARK,
    SUBSCRIPT_MARK,
    /// The two-character marks of a curved quote: `"\`` and `\`"`, or `'\`` and `\`'`.
    CURVED_QUOTE_MARK,
    /// The marks of a passthrough: `+`, `++`, `+++`, `$$` (or `` ` `` after `[x-]`).
    PASS_MARK,
    /// The marks around an inline macro that has no name: `((` and `))` (or `(((` and
    /// `)))`) around an index term, `"` around a menu path (`"File > Save"`).
    MACRO_MARK,
    /// The `[ ]`, `[x]` or `[*]` at the start of the text of a checklist item.
    CHECKBOX,
    /// A hard line break: the ` +` at the end of a line of inline text.
    HARD_BREAK,
    /// The spec in front of the separator of a table cell (`2+^a` in `2+^a|`).
    CELL_SPEC,
    /// The separator of a table cell: `|` (or the `separator` attribute) in front of the cell,
    /// or for csv and dsv data the `,` or `:` after it.
    CELL_SEPARATOR,

    // ----------------------------------------------------------------- nodes
    /// The root of a document.
    DOCUMENT,
    /// The root of a run of inline markup parsed on its own.
    INLINE_ROOT,
    /// The document header: title, author and revision lines, attribute entries.
    HEADER,
    DOCUMENT_TITLE,
    AUTHOR_LINE,
    REVISION_LINE,
    /// An attribute entry (`:name: value`), in the header or the body.
    ATTRIBUTE_ENTRY,
    /// A section: its title and everything up to the next section of the same or a higher level.
    SECTION,
    SECTION_TITLE,
    /// A heading that does not start a section (`[discrete]`).
    DISCRETE_HEADING,
    /// The block attribute line, anchor and title lines in front of a block.
    BLOCK_ATTRIBUTE_LINE,
    BLOCK_ANCHOR,
    BLOCK_TITLE,
    PARAGRAPH,
    /// An indented paragraph, shown verbatim.
    LITERAL_PARAGRAPH,
    /// A Markdown blockquote: lines that start with `> `, holding blocks, and an optional
    /// attribution line (`> -- Author, Source`).
    MARKDOWN_QUOTE,
    /// An air-quoted paragraph: `"text"` followed by an attribution line (`-- Author, Source`).
    QUOTED_PARAGRAPH,
    /// The attribution line of a Markdown blockquote or air-quoted paragraph.
    ATTRIBUTION,
    /// A block between two delimiter lines. Its kind follows from the delimiter and the style.
    DELIMITED_BLOCK,
    /// The lines of a verbatim delimited block (listing, literal, pass, comment, ...).
    VERBATIM_CONTENT,
    /// A list: unordered, ordered, callout or description. A description list item holds
    /// one or more `DLIST_TERM`s.
    LIST,
    LIST_ITEM,
    /// A description list term and its marker (`term::`).
    DLIST_TERM,
    THEMATIC_BREAK,
    PAGE_BREAK,
    BLOCK_MACRO,
    /// A run of inline markup: a paragraph's text, a title, a list item's principal text.
    INLINES,
    /// Inline spans. Whether a span is constrained follows from its marks.
    STRONG_SPAN,
    EMPHASIS_SPAN,
    CODE_SPAN,
    MARK_SPAN,
    SUPERSCRIPT_SPAN,
    SUBSCRIPT_SPAN,
    /// `"\`text\`"`: curved double quotes.
    DOUBLE_QUOTED_SPAN,
    /// `'\`text\`'`: curved single quotes.
    SINGLE_QUOTED_SPAN,
    /// The attribute list in front of an inline span (`[.role]*text*`).
    INLINE_ATTRLIST,
    /// A link: a URL, `<url>`, an email address, or a `link:` or `mailto:` macro, with
    /// an optional `[text]` (`L_BRACKET`, `ATTRLIST` and `LINK_TEXT`, `R_BRACKET`).
    LINK,
    /// A cross reference: `<<id>>`, `<<id,text>>` or `xref:id[text]`.
    XREF,
    /// The text of a link or cross reference.
    LINK_TEXT,
    /// An inline anchor: `[[id]]` or `[[id,reftext]]` (`L_BRACKET`, `ATTRLIST`, `R_BRACKET`),
    /// `anchor:id[reftext]`, or in a bibliography list item `[[[id]]]`.
    INLINE_ANCHOR,
    /// A passthrough: `+text+`, `++text++`, `+++text+++`, `$$text$$` (`PASS_MARK`s around
    /// the content, maybe an attribute list before), `pass:subs[text]` or `stem:[text]`
    /// (`MACRO_NAME`, the substitutions as `MACRO_TARGET`, the content in brackets).
    PASS,
    /// The content of a passthrough, with the inline markup its substitutions find.
    PASS_CONTENT,
    /// An inline image or icon: `image:target[alt,width,height]` or `icon:target[size]`. The
    /// alt text of an image, when it is the first positional attribute, is a `LINK_TEXT`.
    INLINE_IMAGE,
    /// An index term: `indexterm:[terms]` or `(((terms)))`, which show nothing, or
    /// `indexterm2:[term]` or `((term))`, which show their term (a `LINK_TEXT`).
    INDEXTERM,
    /// A footnote: `footnote:[text]`, `footnote:id[text]`, `footnote:id[]` (a reference to
    /// the footnote with that id), or the old `footnoteref:[id,text]`.
    FOOTNOTE,
    /// `kbd:[keys]` (only with the `experimental` attribute).
    KBD,
    /// `btn:[label]` (only with the `experimental` attribute).
    BUTTON,
    /// `menu:name[path]` or `"Menu > Item"` (only with the `experimental` attribute).
    MENU,
    /// A cell of a table as written: its spec and separator, then its text, which may run
    /// over several lines. A repeated cell (`3*|x`) is one node; which rows the cells fall
    /// into is in [`crate::table::Table`].
    TABLE_CELL,
}

use SyntaxKind::*;

impl SyntaxKind {
    const LAST: SyntaxKind = TABLE_CELL;

    /// Whether this kind is trivia: present in the source, but not part of the content
    /// of the construct it sits in.
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            WHITESPACE | BOM | DIRECTIVE | SKIPPED_LINE | COMMENT | DROPPED_METADATA
        )
    }

    /// Whether this kind is a span node.
    pub fn is_span(self) -> bool {
        matches!(
            self,
            STRONG_SPAN
                | EMPHASIS_SPAN
                | CODE_SPAN
                | MARK_SPAN
                | SUPERSCRIPT_SPAN
                | SUBSCRIPT_SPAN
                | DOUBLE_QUOTED_SPAN
                | SINGLE_QUOTED_SPAN
        )
    }

    /// Whether this kind is a span mark token.
    pub fn is_span_mark(self) -> bool {
        matches!(
            self,
            STRONG_MARK
                | EMPHASIS_MARK
                | CODE_MARK
                | MARK_MARK
                | SUPERSCRIPT_MARK
                | SUBSCRIPT_MARK
                | CURVED_QUOTE_MARK
        )
    }
}

impl From<SyntaxKind> for rowan::SyntaxKind {
    fn from(kind: SyntaxKind) -> Self {
        Self(kind as u16)
    }
}

/// The rowan language of AsciiDoc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AsciiDoc {}

impl rowan::Language for AsciiDoc {
    type Kind = SyntaxKind;

    fn kind_from_raw(raw: rowan::SyntaxKind) -> SyntaxKind {
        assert!(raw.0 <= SyntaxKind::LAST as u16);
        // SAFETY: SyntaxKind is repr(u16), and raw.0 is in range.
        unsafe { std::mem::transmute::<u16, SyntaxKind>(raw.0) }
    }

    fn kind_to_raw(kind: SyntaxKind) -> rowan::SyntaxKind {
        kind.into()
    }
}

pub type SyntaxNode = rowan::SyntaxNode<AsciiDoc>;
pub type SyntaxToken = rowan::SyntaxToken<AsciiDoc>;
pub type SyntaxElement = rowan::SyntaxElement<AsciiDoc>;
