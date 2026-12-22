//! A typed view of the syntax tree.
//!
//! Each type wraps a [`SyntaxNode`] of one kind and gives access to its parts. The wrappers
//! are cheap to make and hold no data of their own: the tree stays the single source of
//! truth, so edits to it (by a formatter, say) show through.

use crate::attrlist::{AttrList, Shorthand};
use crate::lines::{self, DelimiterKind};
use crate::syntax::{SyntaxElement, SyntaxKind, SyntaxKind::*, SyntaxNode, SyntaxToken};

/// A typed syntax tree node.
pub trait AstNode: Sized {
    fn can_cast(kind: SyntaxKind) -> bool;
    fn cast(node: SyntaxNode) -> Option<Self>;
    fn syntax(&self) -> &SyntaxNode;
}

macro_rules! ast_node {
    ($(#[$meta:meta])* $name:ident, $kind:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(SyntaxNode);

        impl AstNode for $name {
            fn can_cast(kind: SyntaxKind) -> bool {
                kind == $kind
            }
            fn cast(node: SyntaxNode) -> Option<Self> {
                Self::can_cast(node.kind()).then(|| Self(node))
            }
            fn syntax(&self) -> &SyntaxNode {
                &self.0
            }
        }
    };
}

ast_node!(Document, DOCUMENT);
ast_node!(Header, HEADER);
ast_node!(DocumentTitle, DOCUMENT_TITLE);
ast_node!(AuthorLine, AUTHOR_LINE);
ast_node!(RevisionLine, REVISION_LINE);
ast_node!(AttributeEntry, ATTRIBUTE_ENTRY);
ast_node!(Section, SECTION);
ast_node!(SectionTitle, SECTION_TITLE);
ast_node!(DiscreteHeading, DISCRETE_HEADING);
ast_node!(BlockAttributeLine, BLOCK_ATTRIBUTE_LINE);
ast_node!(BlockAnchor, BLOCK_ANCHOR);
ast_node!(BlockTitle, BLOCK_TITLE);
ast_node!(Paragraph, PARAGRAPH);
ast_node!(LiteralParagraph, LITERAL_PARAGRAPH);
ast_node!(MarkdownQuote, MARKDOWN_QUOTE);
ast_node!(QuotedParagraph, QUOTED_PARAGRAPH);
ast_node!(Attribution, ATTRIBUTION);
ast_node!(DelimitedBlock, DELIMITED_BLOCK);
ast_node!(VerbatimContent, VERBATIM_CONTENT);
ast_node!(List, LIST);
ast_node!(ListItem, LIST_ITEM);
ast_node!(DlistTerm, DLIST_TERM);
ast_node!(ThematicBreak, THEMATIC_BREAK);
ast_node!(PageBreak, PAGE_BREAK);
ast_node!(BlockMacro, BLOCK_MACRO);
ast_node!(Inlines, INLINES);
ast_node!(InlineRoot, INLINE_ROOT);
ast_node!(InlineAttrlist, INLINE_ATTRLIST);

fn child<N: AstNode>(node: &SyntaxNode) -> Option<N> {
    node.children().find_map(N::cast)
}

fn children<N: AstNode>(node: &SyntaxNode) -> impl Iterator<Item = N> {
    node.children().filter_map(N::cast)
}

fn token(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxToken> {
    node.children_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .find(|t| t.kind() == kind)
}

fn tokens(node: &SyntaxNode, kind: SyntaxKind) -> impl Iterator<Item = SyntaxToken> {
    node.children_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(move |t| t.kind() == kind)
}

// ------------------------------------------------------------------------ blocks

/// Any block that can appear in a document body.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Block {
    Section(Section),
    DiscreteHeading(DiscreteHeading),
    Paragraph(Paragraph),
    LiteralParagraph(LiteralParagraph),
    MarkdownQuote(MarkdownQuote),
    QuotedParagraph(QuotedParagraph),
    Delimited(DelimitedBlock),
    List(List),
    ThematicBreak(ThematicBreak),
    PageBreak(PageBreak),
    BlockMacro(BlockMacro),
}

impl AstNode for Block {
    fn can_cast(kind: SyntaxKind) -> bool {
        matches!(
            kind,
            SECTION
                | DISCRETE_HEADING
                | PARAGRAPH
                | LITERAL_PARAGRAPH
                | MARKDOWN_QUOTE
                | QUOTED_PARAGRAPH
                | DELIMITED_BLOCK
                | LIST
                | THEMATIC_BREAK
                | PAGE_BREAK
                | BLOCK_MACRO
        )
    }

    fn cast(node: SyntaxNode) -> Option<Self> {
        Some(match node.kind() {
            SECTION => Block::Section(Section(node)),
            DISCRETE_HEADING => Block::DiscreteHeading(DiscreteHeading(node)),
            PARAGRAPH => Block::Paragraph(Paragraph(node)),
            LITERAL_PARAGRAPH => Block::LiteralParagraph(LiteralParagraph(node)),
            MARKDOWN_QUOTE => Block::MarkdownQuote(MarkdownQuote(node)),
            QUOTED_PARAGRAPH => Block::QuotedParagraph(QuotedParagraph(node)),
            DELIMITED_BLOCK => Block::Delimited(DelimitedBlock(node)),
            LIST => Block::List(List(node)),
            THEMATIC_BREAK => Block::ThematicBreak(ThematicBreak(node)),
            PAGE_BREAK => Block::PageBreak(PageBreak(node)),
            BLOCK_MACRO => Block::BlockMacro(BlockMacro(node)),
            _ => return None,
        })
    }

    fn syntax(&self) -> &SyntaxNode {
        match self {
            Block::Section(n) => n.syntax(),
            Block::DiscreteHeading(n) => n.syntax(),
            Block::Paragraph(n) => n.syntax(),
            Block::LiteralParagraph(n) => n.syntax(),
            Block::MarkdownQuote(n) => n.syntax(),
            Block::QuotedParagraph(n) => n.syntax(),
            Block::Delimited(n) => n.syntax(),
            Block::List(n) => n.syntax(),
            Block::ThematicBreak(n) => n.syntax(),
            Block::PageBreak(n) => n.syntax(),
            Block::BlockMacro(n) => n.syntax(),
        }
    }
}

/// The metadata of a block, resolved from its attribute lines, anchor and title.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockMetadata {
    /// All attribute lists, merged in order.
    pub attributes: AttrList,
    pub shorthand: Shorthand,
    pub title: Option<Inlines>,
    /// The attribute entries among the metadata lines.
    pub attribute_entries: Vec<AttributeEntry>,
}

impl Block {
    /// The block attribute lines, anchors and titles in front of the block.
    pub fn metadata(&self) -> BlockMetadata {
        self.metadata_with(&raw_text)
    }

    /// [`Self::metadata`], with `text` giving the text of the attribute lists.
    pub fn metadata_with(&self, text: TokenText<'_>) -> BlockMetadata {
        let mut meta = BlockMetadata::default();
        let mut options: Vec<String> = Vec::new();
        for element in self.syntax().children_with_tokens() {
            if !is_metadata_element(&element) {
                break;
            }
            let SyntaxElement::Node(child) = element else {
                continue;
            };
            match child.kind() {
                BLOCK_ATTRIBUTE_LINE => {
                    // the lines go into the same attributes, one after the other, as
                    // `parse_block_metadata_line` reads them: a positional value replaces the
                    // one at its index, a named one the one of its name; the shorthand of a
                    // first positional value applies at once (`parse_style_attribute`): its id,
                    // its roles after the current ones, its options, and its style, if it has
                    // one, in place of the current style
                    let list = BlockAttributeLine(child).attributes_with(text);
                    if list.get("title").is_some() {
                        // the last title wins, a line's or an attribute's
                        meta.title = None;
                    }
                    let merged = &mut meta.attributes;
                    let current_style = merged.positional.first().cloned().flatten();
                    options.extend(list.named_options());
                    for (name, value) in list.named.iter().cloned() {
                        merged.named.retain(|(n, _)| *n != name);
                        merged.single_quoted.retain(|k| *k != name);
                        merged.named.push((name, value));
                    }
                    for (n, value) in list.positional.iter().cloned().enumerate() {
                        let Some(value) = value else { continue };
                        if merged.positional.len() <= n {
                            merged.positional.resize(n + 1, None);
                        }
                        merged.positional[n] = Some(value);
                        let key = format!("${}", n + 1);
                        merged.single_quoted.retain(|k| *k != key);
                    }
                    merged
                        .single_quoted
                        .extend(list.single_quoted.iter().cloned());
                    if let Some(Some(first)) = list.positional.first() {
                        let style = if first.contains(' ') {
                            Some(first.clone())
                        } else {
                            let mut sh = Shorthand::default();
                            crate::attrlist::parse_shorthand(first, &mut sh);
                            if let Some(id) = sh.id {
                                merged.named.retain(|(n, _)| n != "id");
                                merged.named.push(("id".to_owned(), id));
                            }
                            if !sh.roles.is_empty() {
                                let role = match merged.get("role").filter(|r| !r.is_empty()) {
                                    Some(existing) => format!("{existing} {}", sh.roles.join(" ")),
                                    None => sh.roles.join(" "),
                                };
                                merged.named.retain(|(n, _)| n != "role");
                                merged.named.push(("role".to_owned(), role));
                            }
                            options.extend(sh.options);
                            sh.style
                        };
                        merged.positional[0] = style.or(current_style);
                    }
                }
                BLOCK_ANCHOR => {
                    if let Some(id) = BlockAnchor(child).id() {
                        meta.attributes.named.retain(|(n, _)| n != "id");
                        meta.attributes.named.push(("id".to_owned(), id));
                    }
                }
                BLOCK_TITLE => {
                    meta.attributes.named.retain(|(n, _)| n != "title");
                    meta.title = BlockTitle(child).inlines();
                }
                ATTRIBUTE_ENTRY => meta.attribute_entries.push(AttributeEntry(child)),
                _ => {}
            }
        }
        let mut unique = Vec::new();
        for option in options {
            if !unique.contains(&option) {
                unique.push(option);
            }
        }
        meta.shorthand = Shorthand {
            style: meta.attributes.positional.first().cloned().flatten(),
            id: meta.attributes.get("id").map(str::to_owned),
            roles: meta
                .attributes
                .get("role")
                .map(|r| r.split_whitespace().map(str::to_owned).collect())
                .unwrap_or_default(),
            options: unique,
        };
        meta
    }

    /// The element where the block proper starts, after its metadata lines (for locations).
    pub fn first_own_element(&self) -> Option<SyntaxElement> {
        self.syntax()
            .children_with_tokens()
            .find(|e| !is_metadata_element(e))
    }
}

/// Whether an element can come before a block proper, in the block's node: its metadata
/// lines, and the comments, attribute entries and blank lines among them.
fn is_metadata_element(element: &SyntaxElement) -> bool {
    match element {
        SyntaxElement::Token(t) => t.kind().is_trivia() || t.kind() == NEWLINE,
        SyntaxElement::Node(n) => match n.kind() {
            BLOCK_ATTRIBUTE_LINE | BLOCK_ANCHOR | BLOCK_TITLE | ATTRIBUTE_ENTRY => true,
            DELIMITED_BLOCK => DelimitedBlock(n.clone()).is_comment(),
            _ => false,
        },
    }
}

impl Document {
    pub fn header(&self) -> Option<Header> {
        child(&self.0)
    }

    pub fn blocks(&self) -> impl Iterator<Item = Block> {
        children(&self.0)
    }
}

impl Header {
    pub fn title(&self) -> Option<DocumentTitle> {
        child(&self.0)
    }

    pub fn author_line(&self) -> Option<AuthorLine> {
        child(&self.0)
    }

    pub fn revision_line(&self) -> Option<RevisionLine> {
        child(&self.0)
    }

    pub fn attribute_entries(&self) -> impl Iterator<Item = AttributeEntry> {
        children(&self.0)
    }
}

impl DocumentTitle {
    pub fn inlines(&self) -> Option<Inlines> {
        child(&self.0)
    }
}

impl AuthorLine {
    pub fn text(&self) -> String {
        self.0.text().to_string().trim_end().to_owned()
    }
}

impl RevisionLine {
    pub fn text(&self) -> String {
        self.0.text().to_string().trim_end().to_owned()
    }
}

impl AttributeEntry {
    pub fn name(&self) -> String {
        token(&self.0, ATTRIBUTE_NAME)
            .map(|t| t.text().to_owned())
            .unwrap_or_default()
    }

    /// Whether the entry unsets the attribute (`:name!:` or `:!name:`).
    pub fn is_unset(&self) -> bool {
        token(&self.0, BANG).is_some()
    }

    /// The value, its continuation lines joined by a space (or a line break where the
    /// continuation is a hard line break, ` + \`), as Asciidoctor does.
    pub fn value(&self) -> String {
        let parts: Vec<String> = tokens(&self.0, ATTRIBUTE_VALUE)
            .map(|t| t.text().to_owned())
            .collect();
        let mut value = String::new();
        for (n, part) in parts.iter().enumerate() {
            if n > 0 {
                if value.ends_with(" +") {
                    value.push('\n');
                } else {
                    value.push(' ');
                }
            }
            value.push_str(part.trim_end());
        }
        value
    }
}

impl Section {
    pub fn title(&self) -> Option<SectionTitle> {
        child(&self.0)
    }

    pub fn level(&self) -> usize {
        self.title().map_or(0, |t| t.level())
    }

    pub fn blocks(&self) -> impl Iterator<Item = Block> {
        children(&self.0)
    }
}

impl SectionTitle {
    pub fn level(&self) -> usize {
        heading_level(&self.0)
    }

    pub fn inlines(&self) -> Option<Inlines> {
        child(&self.0)
    }
}

impl DiscreteHeading {
    pub fn level(&self) -> usize {
        heading_level(&self.0)
    }

    pub fn inlines(&self) -> Option<Inlines> {
        child(&self.0)
    }
}

fn heading_level(node: &SyntaxNode) -> usize {
    if let Some(underline) = token(node, HEADING_UNDERLINE) {
        return lines::setext_level(underline.text()).unwrap_or(0);
    }
    token(node, HEADING_MARKER).map_or(0, |t| t.text().len().saturating_sub(1))
}

impl BlockAttributeLine {
    pub fn attributes(&self) -> AttrList {
        self.attributes_with(&raw_text)
    }

    /// The attributes, with `text` giving the text of the attribute list (its attribute
    /// references substituted, as Asciidoctor does before parsing it).
    pub fn attributes_with(&self, text: TokenText<'_>) -> AttrList {
        AttrList::parse(
            &token(&self.0, ATTRLIST)
                .as_ref()
                .map_or(String::new(), text),
        )
    }
}

/// Gives the text of a token as it is to be read: as written ([`raw_text`]), or with its
/// attribute references substituted (`Parse::reference_values`).
pub type TokenText<'a> = &'a dyn Fn(&SyntaxToken) -> String;

/// The text of a token as written.
pub fn raw_text(token: &SyntaxToken) -> String {
    token.text().to_owned()
}

impl BlockAnchor {
    pub fn id(&self) -> Option<String> {
        let inner = token(&self.0, ATTRLIST)?;
        let id = inner.text().split(',').next().unwrap_or("").trim();
        (!id.is_empty()).then(|| id.to_owned())
    }
}

impl BlockTitle {
    pub fn inlines(&self) -> Option<Inlines> {
        child(&self.0)
    }
}

impl Paragraph {
    /// Whether no metadata lines come before the paragraph.
    pub fn metadata_is_empty(&self) -> bool {
        !self
            .0
            .children()
            .any(|n| matches!(n.kind(), BLOCK_ATTRIBUTE_LINE | BLOCK_ANCHOR | BLOCK_TITLE))
    }

    pub fn inlines(&self) -> Option<Inlines> {
        child(&self.0)
    }

    /// The verbatim content, for a paragraph whose style makes it verbatim (`[source]`, ...).
    pub fn verbatim(&self) -> Option<VerbatimContent> {
        child(&self.0)
    }

    /// The admonition label without its colon (`NOTE`), for an admonition paragraph.
    pub fn admonition_label(&self) -> Option<String> {
        token(&self.0, ADMONITION_LABEL).map(|t| t.text().trim_end_matches(':').to_owned())
    }
}

impl MarkdownQuote {
    pub fn blocks(&self) -> impl Iterator<Item = Block> {
        children(&self.0)
    }

    pub fn attribution(&self) -> Option<Attribution> {
        child(&self.0)
    }
}

impl QuotedParagraph {
    /// The text between the quotes.
    pub fn inlines(&self) -> Option<Inlines> {
        child(&self.0)
    }

    pub fn attribution(&self) -> Option<Attribution> {
        child(&self.0)
    }
}

impl Attribution {
    pub fn inlines(&self) -> Option<Inlines> {
        child(&self.0)
    }

    /// The text after `-- `, as written.
    pub fn text(&self) -> String {
        self.inlines()
            .map(|i| i.syntax().text().to_string())
            .unwrap_or_default()
    }

    /// The attribution and the cited title: the text split at its first `, `.
    pub fn parts(&self) -> (String, Option<String>) {
        let text = self.text();
        match text.split_once(", ") {
            Some((who, title)) => (who.to_owned(), Some(title.to_owned())),
            None => (text, None),
        }
    }
}

impl LiteralParagraph {
    pub fn content(&self) -> Option<VerbatimContent> {
        child(&self.0)
    }
}

impl DelimitedBlock {
    /// The opening delimiter line.
    pub fn delimiter(&self) -> Option<SyntaxToken> {
        token(&self.0, DELIMITER)
    }

    /// The closing delimiter line, if the block is closed.
    pub fn closing_delimiter(&self) -> Option<SyntaxToken> {
        tokens(&self.0, DELIMITER).nth(1)
    }

    pub fn delimiter_kind(&self) -> Option<DelimiterKind> {
        self.delimiter()
            .and_then(|t| lines::delimiter(t.text()).map(|d| d.kind))
    }

    pub fn is_comment(&self) -> bool {
        self.delimiter_kind() == Some(DelimiterKind::Comment)
    }

    pub fn verbatim(&self) -> Option<VerbatimContent> {
        child(&self.0)
    }

    pub fn blocks(&self) -> impl Iterator<Item = Block> {
        children(&self.0)
    }
}

impl VerbatimContent {
    /// The inline markup of the content, when the block's substitutions make it markup
    /// rather than lines kept as they are (`subs=+quotes`, verse).
    pub fn inlines(&self) -> Option<Inlines> {
        child(&self.0)
    }

    /// The lines of the content, without trailing whitespace.
    pub fn lines(&self) -> Vec<(String, Option<SyntaxToken>)> {
        let mut lines = vec![(String::new(), None)];
        for t in self
            .0
            .children_with_tokens()
            .filter_map(SyntaxElement::into_token)
        {
            match t.kind() {
                TEXT => {
                    let last = lines.last_mut().unwrap();
                    last.0.push_str(t.text());
                    if last.1.is_none() {
                        last.1 = Some(t);
                    }
                }
                NEWLINE => lines.push((String::new(), None)),
                _ => {}
            }
        }
        if lines.len() > 1
            && lines
                .last()
                .is_some_and(|l| l.0.is_empty() && l.1.is_none())
        {
            lines.pop();
        }
        lines
    }
}

/// The kind of a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListVariant {
    Unordered,
    Ordered,
    Callout,
    Description,
}

impl List {
    pub fn items(&self) -> impl Iterator<Item = ListItem> {
        children(&self.0)
    }

    pub fn variant(&self) -> Option<ListVariant> {
        let item = self.items().next()?;
        if item.terms().next().is_some() {
            return Some(ListVariant::Description);
        }
        let marker = item.marker()?;
        Some(match marker.text().chars().next()? {
            '*' | '-' | '\u{2022}' => ListVariant::Unordered,
            '<' => ListVariant::Callout,
            _ => ListVariant::Ordered,
        })
    }
}

impl ListItem {
    /// The marker of the item; for a description list item, that of its first term.
    pub fn marker(&self) -> Option<SyntaxToken> {
        token(&self.0, LIST_MARKER).or_else(|| self.terms().next().and_then(|t| t.marker()))
    }

    /// The checkbox of a checklist item (`[ ]`, `[x]` or `[*]`).
    pub fn checkbox(&self) -> Option<SyntaxToken> {
        token(&self.0, CHECKBOX)
    }

    /// The terms of a description list item.
    pub fn terms(&self) -> impl Iterator<Item = DlistTerm> {
        children(&self.0)
    }

    pub fn principal(&self) -> Option<Inlines> {
        child(&self.0)
    }

    pub fn blocks(&self) -> impl Iterator<Item = Block> {
        children(&self.0)
    }
}

impl DlistTerm {
    pub fn marker(&self) -> Option<SyntaxToken> {
        token(&self.0, LIST_MARKER)
    }

    pub fn inlines(&self) -> Option<Inlines> {
        child(&self.0)
    }
}

impl BlockMacro {
    /// The macro name, without `::`.
    pub fn name(&self) -> String {
        token(&self.0, MACRO_NAME)
            .map(|t| t.text().trim_end_matches(':').to_owned())
            .unwrap_or_default()
    }

    pub fn target(&self) -> Option<String> {
        self.target_with(&raw_text)
    }

    pub fn attributes(&self) -> AttrList {
        self.attributes_with(&raw_text)
    }

    /// The target, with `text` giving the text of its token.
    pub fn target_with(&self, text: TokenText<'_>) -> Option<String> {
        token(&self.0, MACRO_TARGET).as_ref().map(text)
    }

    /// The attributes, with `text` giving the text of the attribute list.
    pub fn attributes_with(&self, text: TokenText<'_>) -> AttrList {
        AttrList::parse(
            &token(&self.0, ATTRLIST)
                .as_ref()
                .map_or(String::new(), text),
        )
    }
}

// ----------------------------------------------------------------------- inlines

/// An inline element: a run of text, or a span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    /// Consecutive text tokens (and line breaks), with the escaping backslashes and trivia
    /// among them left out of the value.
    Text {
        value: String,
        first: SyntaxToken,
        last: SyntaxToken,
    },
    Span(Span),
    /// An attribute reference (`{name}`).
    Reference(SyntaxToken),
    /// An inline macro: a link, cross reference, anchor, passthrough, image, index term,
    /// footnote, keyboard shortcut, button or menu.
    Macro(InlineMacro),
    /// A hard line break (` +` at the end of a line); the line break follows it.
    Break(SyntaxToken),
}

/// A link (`LINK`), cross reference (`XREF`), inline anchor (`INLINE_ANCHOR`),
/// passthrough (`PASS`), image (`INLINE_IMAGE`), index term (`INDEXTERM`), footnote
/// (`FOOTNOTE`), keyboard shortcut (`KBD`), button (`BUTTON`) or menu (`MENU`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InlineMacro(SyntaxNode);

impl AstNode for InlineMacro {
    fn can_cast(kind: SyntaxKind) -> bool {
        matches!(
            kind,
            LINK | XREF
                | INLINE_ANCHOR
                | PASS
                | INLINE_IMAGE
                | INDEXTERM
                | FOOTNOTE
                | KBD
                | BUTTON
                | MENU
        )
    }
    fn cast(node: SyntaxNode) -> Option<Self> {
        Self::can_cast(node.kind()).then(|| Self(node))
    }
    fn syntax(&self) -> &SyntaxNode {
        &self.0
    }
}

impl InlineMacro {
    pub fn kind(&self) -> SyntaxKind {
        self.0.kind()
    }

    pub fn is_xref(&self) -> bool {
        self.0.kind() == XREF
    }

    pub fn is_anchor(&self) -> bool {
        self.0.kind() == INLINE_ANCHOR
    }

    pub fn is_pass(&self) -> bool {
        self.0.kind() == PASS
    }

    /// For a passthrough: whether its attribute list asks for the old behaviour, a monospace
    /// span (`[x-]+text+`).
    pub fn is_legacy_pass(&self) -> bool {
        self.is_pass()
            && token(&self.0, ATTRLIST)
                .is_some_and(|t| t.text() == "x-" || t.text().ends_with(" x-"))
    }

    /// For a passthrough: whether it is a monospace span: the old behaviour (`[x-]+text+`),
    /// or `` `text` `` (only a passthrough in compat mode, or with `[x-]`).
    pub fn is_monospace_pass(&self) -> bool {
        self.is_legacy_pass()
            || (self.is_pass() && token(&self.0, PASS_MARK).is_some_and(|t| t.text() == "`"))
    }

    /// For a passthrough: the attribute list before its marks (`[role]+text+`), without the
    /// `x-` of the old monospace; `None` when nothing is left.
    pub fn pass_attrlist(&self) -> Option<String> {
        if !self.is_pass() || self.name().is_some() {
            return None;
        }
        let list = token(&self.0, ATTRLIST)?.text().to_owned();
        let list = match list.strip_suffix("x-") {
            Some(rest) if self.is_legacy_pass() => rest.trim_end().to_owned(),
            _ => list,
        };
        (!list.is_empty()).then_some(list)
    }

    /// For a passthrough: the substitutions its content gets (`extract_passthroughs`).
    pub fn pass_subs(&self) -> crate::inline::Subs {
        use crate::inline::Subs;
        let spec = || token(&self.0, MACRO_TARGET).map(|t| Subs::resolve_inline(t.text()));
        if let Some(name) = self.name() {
            return match name.text() {
                "pass:" => spec().unwrap_or(Subs::NONE),
                _ => spec().unwrap_or(Subs::BASIC),
            };
        }
        let mark = token(&self.0, PASS_MARK).map_or(String::new(), |t| t.text().to_owned());
        if self.is_legacy_pass() && matches!(mark.as_str(), "+" | "++") {
            Subs::NORMAL
        } else if mark == "+++" {
            Subs::NONE
        } else {
            Subs::BASIC
        }
    }

    /// For an index term: whether it shows nothing (`indexterm:[terms]`, `(((terms)))`).
    pub fn is_concealed_indexterm(&self) -> bool {
        self.0.kind() == INDEXTERM
            && (self.name().is_some_and(|n| n.text() == "indexterm:")
                || token(&self.0, MACRO_MARK).is_some_and(|t| t.text() == "((("))
    }

    /// For an anchor: whether it is a bibliography anchor (`[[[id]]]`).
    pub fn is_bibliography_anchor(&self) -> bool {
        self.is_anchor() && token(&self.0, L_BRACKET).is_some_and(|t| t.text() == "[[[")
    }

    /// For an anchor: its id and reference text.
    pub fn anchor(&self) -> (String, Option<String>) {
        self.anchor_with(&raw_text)
    }

    /// [`Self::anchor`], with `text` giving the text of the attribute list.
    pub fn anchor_with(&self, text: TokenText<'_>) -> (String, Option<String>) {
        if let Some(target) = token(&self.0, MACRO_TARGET) {
            // `anchor:id[reftext]`, its escaped brackets unescaped
            let reftext = token(&self.0, ATTRLIST).map(|t| text(&t).replace("\\]", "]"));
            return (target.text().to_owned(), reftext.filter(|r| !r.is_empty()));
        }
        let list = token(&self.0, ATTRLIST)
            .as_ref()
            .map_or(String::new(), text);
        match list.split_once(',') {
            Some((id, reftext)) => (
                id.to_owned(),
                Some(
                    reftext
                        .trim_start_matches(' ')
                        .trim_end_matches(' ')
                        .to_owned(),
                ),
            ),
            None => (list.trim_end_matches(' ').to_owned(), None),
        }
    }

    /// The macro name: `link:`, `mailto:`, `xref:`, `image:`...
    pub fn name(&self) -> Option<SyntaxToken> {
        token(&self.0, MACRO_NAME)
    }

    /// The tokens of the target: `MACRO_TARGET`s and `ATTRIBUTE_REFERENCE`s, and the
    /// `NEWLINE`s of a target over more than one line (trivia left out, and the marks of a
    /// passthrough in it: see [`Self::is_passed_through`]).
    pub fn target(&self) -> Vec<SyntaxToken> {
        let is_target = |t: &SyntaxToken| matches!(t.kind(), MACRO_TARGET | ATTRIBUTE_REFERENCE);
        let tokens: Vec<SyntaxToken> = self
            .0
            .children_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .filter(|t| !t.kind().is_trivia())
            .skip_while(|t| !is_target(t))
            .take_while(|t| is_target(t) || matches!(t.kind(), NEWLINE | PASS_MARK | BACKSLASH))
            .filter(|t| !matches!(t.kind(), PASS_MARK | BACKSLASH))
            .collect();
        let end = tokens.iter().rposition(is_target).map_or(0, |k| k + 1);
        tokens[..end].to_vec()
    }

    /// Whether a token of the target of a macro is in a passthrough
    /// (`link:++https://example.org/?q=[a b]++[text]`): between two `PASS_MARK`s.
    pub fn is_passed_through(token: &SyntaxToken) -> bool {
        std::iter::successors(token.prev_sibling_or_token(), |e| e.prev_sibling_or_token())
            .filter(|e| e.kind() == PASS_MARK)
            .count()
            % 2
            == 1
    }

    /// The text of the link (or of the image's alt, the index term, the footnote...), or the
    /// content of the passthrough, if it has some.
    pub fn text(&self) -> Option<LinkText> {
        child(&self.0)
    }

    /// What is between the brackets of a macro (`link:target[...]`), if it has brackets.
    pub fn bracket_content(&self) -> Option<String> {
        let elements: Vec<SyntaxElement> = self.0.children_with_tokens().collect();
        let open = elements.iter().position(|e| e.kind() == L_BRACKET)?;
        let close = elements.iter().rposition(|e| e.kind() == R_BRACKET)?;
        Some(
            elements[open + 1..close]
                .iter()
                .map(|e| match e {
                    SyntaxElement::Node(n) => n.text().to_string(),
                    SyntaxElement::Token(t) => t.text().to_owned(),
                })
                .collect(),
        )
    }
}

/// The text of a link or cross reference, or the content of a passthrough.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LinkText(SyntaxNode);

impl AstNode for LinkText {
    fn can_cast(kind: SyntaxKind) -> bool {
        matches!(kind, LINK_TEXT | PASS_CONTENT)
    }
    fn cast(node: SyntaxNode) -> Option<Self> {
        Self::can_cast(node.kind()).then(|| Self(node))
    }
    fn syntax(&self) -> &SyntaxNode {
        &self.0
    }
}

impl LinkText {
    pub fn inlines(&self) -> Vec<Inline> {
        collect_inlines(&self.0)
    }
}

/// An inline span (strong, emphasis, code, mark).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Span(SyntaxNode);

impl AstNode for Span {
    fn can_cast(kind: SyntaxKind) -> bool {
        kind.is_span()
    }
    fn cast(node: SyntaxNode) -> Option<Self> {
        Self::can_cast(node.kind()).then(|| Self(node))
    }
    fn syntax(&self) -> &SyntaxNode {
        &self.0
    }
}

/// The variant of a span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanVariant {
    Strong,
    Emphasis,
    Code,
    Mark,
    Superscript,
    Subscript,
    /// Curved double quotes.
    DoubleQuoted,
    /// Curved single quotes.
    SingleQuoted,
}

impl SpanVariant {
    pub fn as_str(self) -> &'static str {
        match self {
            SpanVariant::Strong => "strong",
            SpanVariant::Emphasis => "emphasis",
            SpanVariant::Code => "code",
            SpanVariant::Mark => "mark",
            SpanVariant::Superscript => "superscript",
            SpanVariant::Subscript => "subscript",
            SpanVariant::DoubleQuoted => "double",
            SpanVariant::SingleQuoted => "single",
        }
    }
}

impl Span {
    pub fn variant(&self) -> SpanVariant {
        match self.0.kind() {
            STRONG_SPAN => SpanVariant::Strong,
            EMPHASIS_SPAN => SpanVariant::Emphasis,
            CODE_SPAN => SpanVariant::Code,
            SUPERSCRIPT_SPAN => SpanVariant::Superscript,
            SUBSCRIPT_SPAN => SpanVariant::Subscript,
            DOUBLE_QUOTED_SPAN => SpanVariant::DoubleQuoted,
            SINGLE_QUOTED_SPAN => SpanVariant::SingleQuoted,
            _ => SpanVariant::Mark,
        }
    }

    /// Whether the span is constrained (single marks) rather than unconstrained (double).
    /// Curved quotes are constrained, superscript and subscript unconstrained, whatever their
    /// marks.
    pub fn is_constrained(&self) -> bool {
        match self.variant() {
            SpanVariant::DoubleQuoted | SpanVariant::SingleQuoted => true,
            SpanVariant::Superscript | SpanVariant::Subscript => false,
            _ => self
                .0
                .children_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .find(|t| t.kind().is_span_mark())
                .is_some_and(|t| t.text().chars().count() == 1),
        }
    }

    pub fn attrlist(&self) -> Option<InlineAttrlist> {
        child(&self.0)
    }

    /// The content of the span.
    pub fn inlines(&self) -> Vec<Inline> {
        collect_inlines(&self.0)
    }
}

impl Inlines {
    pub fn inlines(&self) -> Vec<Inline> {
        collect_inlines(&self.0)
    }
}

impl InlineRoot {
    pub fn inlines(&self) -> Vec<Inline> {
        child::<Inlines>(&self.0)
            .map(|i| i.inlines())
            .unwrap_or_default()
    }
}

fn collect_inlines(node: &SyntaxNode) -> Vec<Inline> {
    let mut out = Vec::new();
    for element in node.children_with_tokens() {
        match element {
            SyntaxElement::Node(n) => {
                if let Some(span) = Span::cast(n.clone()) {
                    out.push(Inline::Span(span));
                } else if let Some(m) = InlineMacro::cast(n) {
                    out.push(Inline::Macro(m));
                }
            }
            SyntaxElement::Token(t) if t.kind() == ATTRIBUTE_REFERENCE => {
                out.push(Inline::Reference(t));
            }
            SyntaxElement::Token(t) if t.kind() == HARD_BREAK => out.push(Inline::Break(t)),
            SyntaxElement::Token(t) => {
                let text = match t.kind() {
                    TEXT => t.text().to_owned(),
                    NEWLINE => "\n".to_owned(),
                    // markup (span marks), escapes and trivia are not text
                    _ => continue,
                };
                match out.last_mut() {
                    Some(Inline::Text { value, last, .. }) => {
                        value.push_str(&text);
                        *last = t;
                    }
                    _ => out.push(Inline::Text {
                        value: text,
                        first: t.clone(),
                        last: t,
                    }),
                }
            }
        }
    }
    out
}
