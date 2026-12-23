//! Lowering of the blocks of a document: sections, paragraphs, delimited blocks, lists, tables
//! and block macros, with their metadata as `Parser.next_block` leaves it.

use std::collections::{BTreeMap, HashMap};

use super::{
    Block, Cell, CellContent, Column, Content, Document, Header, Inline, ListItem, Loc, Lowering,
    ManpageName, Metadata, NestedParse, Table, content_range, default_alt, document, end_of,
    inline_context, relocate, start_of, title_anchor, token_of,
};
use crate::ast::{self, AstNode, Block as AstBlock};
use crate::inline::Subs;
use crate::subs::{self, CalloutPiece};
use crate::syntax::{SyntaxElement, SyntaxKind::*, SyntaxToken};

impl Lowering<'_> {
    pub(super) fn document(&self, doc: &ast::Document) -> Document {
        let mut start = None;
        let mut end = None;
        let blocks: Vec<AstBlock> = doc.blocks().collect();
        let header = doc.header();
        // The attribute entries Asciidoctor reads with the header: the header's, and without
        // a document title, those in the metadata lines of the first block (it reads all the
        // metadata lines at the top of the document at once).
        let mut entries: Vec<ast::AttributeEntry> =
            header.iter().flat_map(|h| h.attribute_entries()).collect();
        if header.as_ref().is_none_or(|h| h.title().is_none())
            && let Some(first) = blocks.first()
        {
            entries.extend(first.metadata().attribute_entries);
        }
        let attributes = (header.is_some() || !entries.is_empty())
            .then(|| header_attributes(&entries, &self.entry_values));
        let doctitle = self.doctitle(header.as_ref(), &entries);
        let mut out_header = None;
        if header.as_ref().is_none_or(|h| h.title().is_none())
            && let Some(title) = &doctitle
        {
            // the header is only the title the `doctitle` attribute gives
            out_header = Some(Header {
                title: title.clone(),
                id: None,
                roles: Vec::new(),
                reftext: None,
                authors: Vec::new(),
                location: None,
            });
        }
        if let Some(header) = header {
            if let Some(title) = header.title() {
                let title = match doctitle {
                    Some(doctitle) => doctitle,
                    None => match self.late_title(&header, &title) {
                        Some(title) => title,
                        None => title
                            .inlines()
                            .map(|i| self.title_inlines(&i, true))
                            .unwrap_or_default(),
                    },
                };
                let location = content_range(header.syntax());
                if let Some((s, e)) = location {
                    start = Some(s);
                    end = Some(e);
                }
                // the attribute lines and anchors above the title
                let (mut id, mut roles, mut reftext) = (None, Vec::new(), None);
                for child in header.syntax().children() {
                    match child.kind() {
                        BLOCK_ATTRIBUTE_LINE => {
                            if let Some(list) = token_of(&child, ATTRLIST) {
                                let list =
                                    crate::attrlist::AttrList::parse(&self.token_text(&list));
                                if let Some(r) = list.get("reftext") {
                                    reftext = Some(r.to_owned());
                                }
                                let sh = list.shorthand();
                                id = sh.id.or(id);
                                roles.extend(sh.roles);
                            }
                        }
                        BLOCK_ANCHOR => {
                            if let Some(list) = token_of(&child, ATTRLIST) {
                                let text = list.text();
                                let (anchor, text) = text.split_once(',').unwrap_or((text, ""));
                                id = Some(anchor.to_owned());
                                if !text.trim().is_empty() {
                                    reftext = Some(text.trim().to_owned());
                                }
                            }
                        }
                        DOCUMENT_TITLE => break,
                        _ => {}
                    }
                }
                out_header = Some(Header {
                    title,
                    id: id.filter(|i| !i.is_empty()),
                    roles,
                    reftext,
                    authors: self.authors.clone(),
                    location,
                });
            } else if let Some((s, e)) = content_range(header.syntax()) {
                start = Some(s);
                end = Some(e);
            }
        }
        let set = |name: &str| {
            entries
                .iter()
                .rev()
                .find(|e| e.name() == name)
                .is_some_and(|e| !e.is_unset())
        };
        let mut manpage_name = None;
        let (lowered, range) = if self.manpage && !(set("manname") && set("manpurpose")) {
            let (blocks, range, name) = self.manpage_blocks(&blocks);
            manpage_name = name;
            (blocks, range)
        } else {
            self.blocks(&blocks)
        };
        if let Some((s, e)) = range {
            start = start.or(Some(s));
            end = Some(e);
        }
        Document {
            attributes,
            header: out_header,
            blocks: lowered,
            location: start.zip(end),
            manpage_name,
            nested: None,
        }
    }

    /// Lowers blocks; also returns the source range they cover.
    fn blocks(&self, blocks: &[AstBlock]) -> (Vec<Block>, Option<Loc>) {
        let mut out = Vec::new();
        let mut range: Option<Loc> = None;
        for block in blocks {
            if let Some((value, r)) = self.block(block) {
                out.push(value);
                range = Some(match range {
                    Some((s, _)) => (s, r.1),
                    None => r,
                });
            }
        }
        (out, range)
    }

    /// The blocks of a man page (`Parser.parse_manpage_header`): a first section at level 1
    /// whose first paragraph reads `name - purpose` is the Name section, which goes to the
    /// header (`manname`, `manpurpose`); the blocks after that paragraph stay in the body.
    fn manpage_blocks(
        &self,
        blocks: &[AstBlock],
    ) -> (Vec<Block>, Option<Loc>, Option<ManpageName>) {
        if let Some(AstBlock::Section(name)) = blocks.first()
            && name.level() == 1
        {
            let children: Vec<AstBlock> = name.blocks().collect();
            let text = match children.first() {
                Some(AstBlock::Paragraph(p)) if p.metadata_is_empty() => {
                    Some(p.syntax().text().to_string())
                }
                _ => None,
            };
            if let Some(text) = text
                && let Some((names, purpose)) = name_purpose(&text)
            {
                let meta = blocks[0].metadata();
                let manpage_name = ManpageName {
                    names,
                    purpose,
                    title: name
                        .title()
                        .and_then(|t| t.inlines())
                        .map(|i| self.title_inlines(&i, meta.shorthand.id.is_none()))
                        .unwrap_or_default(),
                    id: meta.shorthand.id.filter(|id| !id.is_empty()),
                };
                let rest: Vec<AstBlock> = children[1..]
                    .iter()
                    .cloned()
                    .chain(blocks[1..].iter().cloned())
                    .collect();
                let (blocks, range) = self.blocks(&rest);
                return (blocks, range, Some(manpage_name));
            }
        }
        let (blocks, range) = self.blocks(blocks);
        (blocks, range, None)
    }

    /// The blocks of a part (a level-0 section of a book), as `Parser.next_section` arranges
    /// them: unless the first block is an open block or styled `partintro`, the blocks before
    /// the first chapter go in a `partintro` open block, which has no source of its own.
    fn part_blocks(&self, children: &[AstBlock]) -> Vec<Block> {
        let lowered: Vec<(&AstBlock, Block, Loc)> = children
            .iter()
            .filter_map(|b| self.block(b).map(|(v, r)| (b, v, r)))
            .collect();
        let intro_len = lowered
            .iter()
            .take_while(|(b, ..)| !matches!(b, AstBlock::Section(_)))
            .count();
        let is_intro = |b: &AstBlock| {
            let style = b.metadata_with(&|t| self.token_text(t)).shorthand.style;
            style.as_deref() == Some("partintro")
                || matches!(b, AstBlock::Delimited(d) if d.delimiter_kind().is_some_and(|k| {
                    k.block_context(style.as_deref()) == "open"
                        && matches!(style.as_deref(), None | Some("open"))
                }))
        };
        if intro_len == 0 || is_intro(lowered[0].0) {
            // an open block there is the introduction (`new_block.style = 'partintro'`)
            return lowered
                .into_iter()
                .enumerate()
                .map(|(k, (_, mut v, _))| {
                    if k == 0
                        && intro_len > 0
                        && v.name == "open"
                        && matches!(v.style.as_deref(), None | Some("open"))
                    {
                        v.style = Some("partintro".into());
                    }
                    v
                })
                .collect();
        }
        let mut lowered = lowered.into_iter();
        let intro: Vec<_> = lowered.by_ref().take(intro_len).collect();
        let (start, end) = (intro[0].2.0, intro[intro.len() - 1].2.1);
        let wrapper = Block {
            name: "open".into(),
            form: Some("paragraph"),
            style: Some("partintro".into()),
            content: Content::Blocks(intro.into_iter().map(|(_, v, _)| v).collect()),
            location: Some((start, end)),
            ..Default::default()
        };
        std::iter::once(wrapper)
            .chain(lowered.map(|(_, v, _)| v))
            .collect()
    }

    /// The source range of a block without its metadata lines.
    fn own_range(&self, block: &AstBlock) -> Option<Loc> {
        let first = block.first_own_element()?;
        let start = match &first {
            SyntaxElement::Node(n) => content_range(n)?.0,
            SyntaxElement::Token(t) => start_of(t),
        };
        let (_, end) = content_range(block.syntax())?;
        Some((start, end))
    }

    fn block(&self, block: &AstBlock) -> Option<(Block, Loc)> {
        let meta = block.metadata_with(&|t| self.token_text(t));
        let range = self.own_range(block)?;
        let mut out = Block {
            style: meta.shorthand.style.clone(),
            location: Some(range),
            ..Default::default()
        };
        self.block_content(block, &meta, range, &mut out)?;
        self.block_metadata(block, &meta, &mut out);
        Some((out, range))
    }

    /// Gives `out` the name, form and content of a block, by its kind; `None` for what is no
    /// block (a comment, a block macro whose target a reference dropped).
    fn block_content(
        &self,
        block: &AstBlock,
        meta: &ast::BlockMetadata,
        range: Loc,
        out: &mut Block,
    ) -> Option<()> {
        let style = &meta.shorthand.style;
        let paragraph_of = |inlines: Vec<Inline>| Block {
            name: "paragraph".into(),
            content: Content::Inlines(inlines),
            location: Some(range),
            ..Default::default()
        };
        match block {
            AstBlock::Section(s) => {
                out.name = "section".into();
                let title = s
                    .title()
                    .and_then(|t| t.inlines())
                    .map(|i| self.title_inlines(&i, meta.shorthand.id.is_none()))
                    .unwrap_or_default();
                out.title = Some(title);
                // The parser applied `leveloffset`, which the tree doesn't record.
                let written = s
                    .title()
                    .and_then(|t| {
                        let offset = usize::from(t.syntax().text_range().start());
                        self.section_levels.get(&offset).copied()
                    })
                    .unwrap_or_else(|| s.level());
                let level = crate::lines::effective_section_level(written, style.as_deref());
                out.level = Some(level);
                let children: Vec<AstBlock> = s.blocks().collect();
                let mut blocks = if self.book && level == 0 {
                    self.part_blocks(&children)
                } else {
                    self.blocks(&children).0
                };
                // A block title doesn't apply to a section: Asciidoctor keeps it for the first
                // block in the section (`Parser.next_section`).
                if let Some(title) = &meta.title {
                    pass_title(&mut blocks, &self.inlines(&title.inlines()));
                }
                out.content = Content::Blocks(blocks);
            }
            AstBlock::DiscreteHeading(h) => {
                out.name = "heading".into();
                let title = h
                    .inlines()
                    .map(|i| self.title_inlines(&i, meta.shorthand.id.is_none()))
                    .unwrap_or_default();
                out.title = Some(title);
                // the level the parser gave it, `leveloffset` applied, by its first line
                let first_line = h
                    .syntax()
                    .children_with_tokens()
                    .find(|e| matches!(e.kind(), HEADING_MARKER | INLINES))
                    .map(|e| usize::from(e.text_range().start()));
                let level = first_line.and_then(|o| self.section_levels.get(&o).copied());
                out.level = Some(level.unwrap_or_else(|| h.level()));
            }
            AstBlock::Paragraph(p) => {
                if style.as_deref() == Some("comment") {
                    // a comment paragraph is dropped, as a comment block is
                    return None;
                }
                let inlines = match (p.verbatim(), p.inlines()) {
                    // `[source]`, `[listing]` and `[literal]` have the verbatim substitutions,
                    // `[pass]` none
                    (Some(v), _) => {
                        let context = match style.as_deref() {
                            Some("pass") => "pass",
                            _ => "listing",
                        };
                        let subs = text_subs(meta, Subs::for_context(context));
                        self.verbatim(&v, false, subs)
                    }
                    (None, Some(i)) => {
                        self.subbed_inlines(&i.inlines(), text_subs(meta, Subs::NORMAL))
                    }
                    (None, None) => Vec::new(),
                };
                let admonition = p.admonition_label().or_else(|| {
                    style
                        .clone()
                        .filter(|s| crate::lines::ADMONITION_STYLES.contains(&s.as_str()))
                });
                if let Some(variant) = admonition {
                    out.name = "admonition".into();
                    out.form = Some("paragraph");
                    out.variant = Some(variant.to_lowercase());
                    out.content = Content::Blocks(vec![paragraph_of(inlines)]);
                    out.simple = true;
                } else if let Some(name @ ("quote" | "sidebar" | "example" | "open")) =
                    style.as_deref().map(|s| {
                        if matches!(s, "abstract" | "partintro") {
                            "open"
                        } else {
                            s
                        }
                    })
                {
                    // A paragraph styled as a parent block: its text is a paragraph in it
                    // (SDR-003; Asciidoctor gives such a block simple content).
                    out.name = name.into();
                    out.form = Some("paragraph");
                    out.content = Content::Blocks(vec![paragraph_of(inlines)]);
                    // a partintro paragraph keeps its paragraph in Asciidoctor
                    out.simple = style.as_deref() != Some("partintro");
                } else {
                    let name = match style.as_deref() {
                        Some("source" | "listing") => "listing",
                        // stem, latexmath and asciimath aren't paragraph styles
                        Some(s @ ("literal" | "pass" | "verse")) => s,
                        _ => "paragraph",
                    };
                    out.name = name.into();
                    if name != "paragraph" {
                        out.form = Some("paragraph");
                    }
                    out.content = Content::Inlines(inlines);
                }
            }
            AstBlock::MarkdownQuote(q) => {
                out.name = "quote".into();
                out.form = Some("paragraph");
                let children: Vec<AstBlock> = q.blocks().collect();
                out.content = Content::Blocks(self.blocks(&children).0);
            }
            AstBlock::QuotedParagraph(q) => {
                out.name = "quote".into();
                out.form = Some("paragraph");
                let mut para = Block {
                    name: "paragraph".into(),
                    content: Content::Inlines(Vec::new()),
                    ..Default::default()
                };
                if let Some(inlines) = q.inlines() {
                    para.content = Content::Inlines(self.inlines(&inlines.inlines()));
                    para.location = content_range(inlines.syntax());
                }
                out.content = Content::Blocks(vec![para]);
                out.simple = true;
            }
            AstBlock::LiteralParagraph(p) => {
                out.name = "literal".into();
                out.form = Some("indented");
                let inlines = p
                    .content()
                    .map(|v| self.verbatim(&v, true, text_subs(meta, Subs::VERBATIM)))
                    .unwrap_or_default();
                out.content = Content::Inlines(inlines);
            }
            AstBlock::Delimited(d) => {
                let kind = d.delimiter_kind()?;
                let context = kind.block_context(style.as_deref());
                if context == "comment" {
                    return None;
                }
                let delimiter = d
                    .delimiter()
                    .map(|t| t.text().to_owned())
                    .unwrap_or_default();
                let admonition = style.clone().filter(|_| context == "admonition");
                let name = match context {
                    "source" | "fenced_code" => "listing",
                    "latexmath" | "asciimath" => "stem",
                    "abstract" | "partintro" => "open",
                    context => context,
                };
                out.name = name.into();
                out.form = Some("delimited");
                if context == "fenced_code" {
                    out.style = Some("source".into());
                }
                out.delimiter = Some(delimiter);
                if let Some(variant) = admonition {
                    out.variant = Some(variant.to_lowercase());
                }
                match d.verbatim() {
                    _ if name == "table" => {}
                    Some(v) => {
                        let subs = text_subs(meta, Subs::for_context(context));
                        out.content = Content::Inlines(self.verbatim(&v, false, subs));
                    }
                    None if kind.is_verbatim()
                        || matches!(name, "listing" | "literal" | "pass" | "stem" | "verse") =>
                    {
                        out.content = Content::Inlines(Vec::new());
                    }
                    None => {
                        let children: Vec<AstBlock> = d.blocks().collect();
                        out.content = Content::Blocks(self.blocks(&children).0);
                    }
                }
            }
            AstBlock::List(l) => {
                let variant = l.variant()?;
                let items: Vec<ListItem> = l
                    .items()
                    .enumerate()
                    .map(|(k, item)| self.list_item(&item, variant, k + 1))
                    .collect();
                if variant == ast::ListVariant::Callout {
                    self.callouts.borrow_mut().next_list();
                }
                out.marker = items.first().map(|i| i.marker.clone());
                if variant == ast::ListVariant::Description {
                    out.name = "dlist".into();
                } else {
                    out.name = "list".into();
                    let variant = match variant {
                        ast::ListVariant::Unordered => "unordered",
                        ast::ListVariant::Ordered => "ordered",
                        _ => "callout",
                    };
                    out.variant = Some(variant.into());
                }
                out.content = Content::Items(items);
            }
            AstBlock::ThematicBreak(_) | AstBlock::PageBreak(_) => {
                out.name = "break".into();
                let variant = if matches!(block, AstBlock::PageBreak(_)) {
                    "page"
                } else {
                    "thematic"
                };
                out.variant = Some(variant.into());
            }
            AstBlock::BlockMacro(m) => {
                out.name = m.name();
                out.form = Some("macro");
                out.target = m.target_with(&|t| self.token_text(t));
                // a target a reference dropped the line of: no block (`Parser.next_block`)
                if out
                    .target
                    .as_deref()
                    .is_some_and(|t| t.contains(crate::attributes::DROP_LINE))
                {
                    return None;
                }
            }
        }
        Some(())
    }

    /// Gives `out` its id, title, reference text and attributes as `Parser.next_block` leaves
    /// them, and the content of a table (which needs its attributes).
    fn block_metadata(&self, block: &AstBlock, meta: &ast::BlockMetadata, out: &mut Block) {
        let style = &meta.shorthand.style;
        // an empty id is none; a section or heading without one takes that of an inline
        // anchor ending its title
        let title_anchor = match block {
            AstBlock::Section(s) => s.title().and_then(|t| t.inlines()),
            AstBlock::DiscreteHeading(h) => h.inlines(),
            _ => None,
        }
        .and_then(|i| title_anchor(&i))
        .unzip();
        out.empty_id = meta.shorthand.id.as_deref() == Some("");
        out.id = meta
            .shorthand
            .id
            .clone()
            .filter(|id| !id.is_empty())
            .or(title_anchor.0);
        if !matches!(block, AstBlock::Section(_) | AstBlock::DiscreteHeading(_)) {
            if let Some(title) = &meta.title {
                out.title = Some(self.inlines(&title.inlines()));
            } else if let Some(title) = meta.attributes.get("title") {
                // a `title` attribute is the block's title too (`attributes['title']`)
                out.title = Some(self.text_inlines(title));
            }
        }
        let (positional_names, macro_attrs): (&[&str], _) = match block {
            AstBlock::BlockMacro(m) => {
                let names: &[&str] = match m.name().as_str() {
                    "image" => &["alt", "width", "height"],
                    "video" => &["poster", "width", "height"],
                    _ => &[],
                };
                let text = |t: &SyntaxToken| self.token_text(t);
                (
                    names,
                    Some((m.attributes_with(&text), m.target_with(&text))),
                )
            }
            // a quote or verse, whether its style is written or comes from its delimiter
            // (`Parser.next_block` rekeys them by context)
            _ if matches!(style.as_deref(), Some("quote" | "verse"))
                || matches!(out.name.as_str(), "quote" | "verse") =>
            {
                (&["attribution", "citetitle"], None)
            }
            _ => (&[], None),
        };
        let mut metadata = self.metadata(meta, positional_names, macro_attrs);
        out.caption = meta.attributes.get("caption").map(str::to_owned);
        out.reftext = meta
            .attributes
            .get("reftext")
            .map(str::to_owned)
            .or_else(|| {
                block
                    .syntax()
                    .children()
                    .filter(|n| n.kind() == BLOCK_ANCHOR)
                    .filter_map(|n| token_of(&n, ATTRLIST))
                    // with its attribute references substituted
                    .filter_map(|t| {
                        let text = self.token_text(&t);
                        text.split_once(',').map(|(_, r)| r.trim().to_owned())
                    })
                    .last()
            })
            .or(title_anchor.1.flatten());
        let first_line = match block {
            AstBlock::Delimited(d) => d.delimiter().map(|t| t.text_range().start()),
            AstBlock::Paragraph(p) => p.verbatim().map(|v| v.syntax().text_range().start()),
            _ => None,
        };
        if let Some(source) =
            first_line.and_then(|offset| self.source_attributes?.get(&usize::from(offset)))
        {
            if let Some(indent) = &source.indent {
                metadata.attributes.insert("indent".into(), indent.clone());
            }
            if source.linenums {
                metadata.options.push("linenums".into());
            }
        }
        if let AstBlock::BlockMacro(m) = block
            && m.name() == "image"
            && let Some(name) = token_of(m.syntax(), MACRO_NAME)
            && let Some(dir) = self
                .imagesdir
                .and_then(|d| d.get(&usize::from(name.text_range().start())))
        {
            // the `imagesdir` where it is, unless it has its own (`next_block`)
            metadata
                .attributes
                .entry("imagesdir".into())
                .or_insert_with(|| dir.clone());
        }
        if let AstBlock::BlockMacro(m) = block
            && m.name() == "image"
            && !metadata.attributes.contains_key("alt")
        {
            // the style of the attribute line, or the file name (`next_block`)
            match &meta.shorthand.style {
                Some(style) => {
                    metadata.attributes.insert("alt".into(), style.clone());
                }
                None => {
                    let target = m.target_with(&|t| self.token_text(t));
                    let alt = default_alt(&target.unwrap_or_default());
                    metadata.attributes.insert("alt".into(), alt.clone());
                    metadata.attributes.insert("default-alt".into(), alt);
                }
            }
        }
        if let AstBlock::Delimited(d) = block
            && let Some(delimiter) = d.delimiter()
            && let Some(table) = self
                .tables
                .and_then(|t| t.get(&usize::from(delimiter.text_range().start())))
        {
            metadata = table_metadata(table, delimiter.text(), metadata);
            out.content = Content::Table(self.table(
                table,
                &metadata,
                usize::from(delimiter.text_range().start()),
            ));
        }
        // `caption`, as `Parser.next_block` leaves it: an admonition takes it as its label;
        // a titled table or image takes it as its caption, after the block got its
        // attributes (the others get theirs first, so keep it); a collapsible example
        // has none
        let titled = meta.title.is_some();
        let is_image = matches!(block, AstBlock::BlockMacro(m) if m.name() == "image");
        if out.name == "admonition" || (titled && (out.name == "table" || is_image)) {
            metadata.attributes.remove("caption");
        }
        if out.name == "example" && metadata.has_option("collapsible") {
            metadata.attributes.insert("caption".into(), String::new());
        }
        if let AstBlock::List(l) = block
            && l.variant() == Some(ast::ListVariant::Ordered)
        {
            // `start`: the integer an attribute line sets unless it is 1 (`parse_list`), else
            // from the marker of the first item (`resolve_ordered_list_start`)
            let start = metadata
                .attributes
                .remove("start")
                .map(|start| crate::table::ruby_to_i(&start).to_string())
                .filter(|start| start != "1")
                .or_else(|| {
                    let marker = l.items().next().and_then(|i| i.marker())?;
                    let start = ordered_list_start(marker.text());
                    (start != 1).then(|| start.to_string())
                });
            if let Some(start) = start {
                metadata.attributes.insert("start".into(), start);
            }
        }
        if let AstBlock::List(l) = block
            && l.items().any(|item| item.checkbox().is_some())
            && !metadata.has_option("checklist")
        {
            // `checklist-option`, set by the items before the block attributes are merged in
            metadata.options.insert(0, "checklist".into());
        }
        let attribution = match block {
            AstBlock::MarkdownQuote(q) => q.attribution(),
            AstBlock::QuotedParagraph(q) => q.attribution(),
            _ => None,
        };
        if let Some(attribution) = attribution {
            let (who, title) = attribution.parts();
            // the line gets the normal substitutions, then is split (`block.apply_subs`)
            if let Some(inlines) = attribution.inlines() {
                let (who, title) = split_attribution(self.inlines(&inlines.inlines()));
                metadata.substituted.insert("attribution".into(), who);
                if let Some(title) = title {
                    metadata.substituted.insert("citetitle".into(), title);
                }
            }
            metadata.attributes.insert("attribution".into(), who);
            if let Some(title) = title {
                metadata.attributes.insert("citetitle".into(), title);
            }
        }
        out.metadata = metadata;
    }

    /// The columns and cells of a table (`Table#create_columns`, `Table::Cell#initialize`,
    /// `partition_header_footer`).
    fn table(&self, table: &crate::table::Table, metadata: &Metadata, offset: usize) -> Table {
        // the cells are substituted in order, a counter in one stepping it for the next
        // (Asciidoctor converts them in order); what they do to the attributes stays in the
        // table
        let mut attributes = self
            .attributes
            .map_or_else(crate::Attributes::with_defaults, |a| a.at(offset));
        // without `cols`, the columns are those of the first row, alike
        let implicit;
        let specs = if table.columns.is_empty() {
            implicit = vec![
                crate::table::ColumnSpec {
                    width: 1,
                    ..Default::default()
                };
                table.colcount
            ];
            &implicit
        } else {
            &table.columns
        };
        let mut columns: Vec<Column> = specs
            .iter()
            .map(|c| Column {
                halign: c.halign.unwrap_or("left"),
                valign: c.valign.unwrap_or("top"),
                style: c.style,
                pcwidth: String::new(),
                autowidth: c.width < 0,
            })
            .collect();
        assign_column_widths(&mut columns, specs, table.explicit_columns);
        let header_option = metadata.has_option("header") || table.header;
        let footer_option = metadata.has_option("footer") || table.footer;
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        for (r, row) in table.rows.iter().enumerate() {
            let in_header = r == 0 && header_option;
            let mut cells = Vec::new();
            let mut col = 0;
            for &index in row {
                let source = &table.cells[index];
                let column = columns.get(col % columns.len().max(1));
                col += source.spec.colspan.unwrap_or(1);
                let style = if in_header {
                    None
                } else {
                    source.spec.style.or(column.and_then(|c| c.style))
                };
                let content = self.cell_content(
                    &source.text,
                    style,
                    in_header,
                    &mut attributes,
                    source.start,
                );
                cells.push(Cell {
                    style,
                    halign: source
                        .spec
                        .halign
                        .unwrap_or(column.map_or("left", |c| c.halign)),
                    valign: source
                        .spec
                        .valign
                        .unwrap_or(column.map_or("top", |c| c.valign)),
                    colspan: source.spec.colspan,
                    rowspan: source.spec.rowspan,
                    content,
                    bgcolor: attributes.get("cellbgcolor").map(str::to_owned),
                });
            }
            rows.push(cells);
        }
        let mut out = Table {
            columns,
            ..Default::default()
        };
        let mut body = rows.into_iter();
        if header_option && let Some(head) = body.next() {
            out.head.push(head);
        }
        out.body = body.collect();
        if footer_option && let Some(foot) = out.body.pop() {
            out.foot.push(foot);
        }
        out
    }

    /// The content of a cell of `style`, from its text at `offset`.
    fn cell_content(
        &self,
        text: &str,
        style: Option<char>,
        in_header: bool,
        attributes: &mut crate::Attributes,
        offset: usize,
    ) -> CellContent {
        let mut inlines = |text: &str, subs: Subs| -> Vec<Inline> {
            if text.is_empty() {
                return Vec::new();
            }
            let context = crate::inline::Context {
                subs,
                ..inline_context(attributes)
            };
            let parse = crate::parser::parse_inline_on(text, context, attributes);
            self.parsed_inlines(&parse, (offset, offset + text.len()))
        };
        match style {
            Some('a') => {
                // a leading line break is dropped, with the lines after it; otherwise the
                // leading blanks
                let text = text.trim_end();
                let text = if text.starts_with('\n') {
                    text.trim_start_matches('\n')
                } else {
                    text.trim_start()
                };
                let parse = crate::parser::parse_nested_document(
                    text,
                    attributes.nested(),
                    self.includes.as_ref(),
                );
                let mut doc = document(&parse);
                doc.nested = Some(NestedParse(std::sync::Arc::new(parse)));
                CellContent::Document(Box::new(doc))
            }
            Some('l') => {
                let text = text.trim_end().trim_start_matches('\n');
                CellContent::Literal(vec![Inline::Text {
                    value: text.to_owned(),
                    raw: false,
                    location: Some((offset, offset + text.len())),
                }])
            }
            _ if in_header || style == Some('v') => {
                CellContent::Text(inlines(text.trim(), Subs::NORMAL))
            }
            _ => {
                let text = text.trim();
                let paragraphs = split_blank_lines(text)
                    .into_iter()
                    .map(|p| inlines(p, Subs::NORMAL))
                    .filter(|p| !p.is_empty() || !text.is_empty())
                    .collect();
                CellContent::Paragraphs(paragraphs)
            }
        }
    }

    /// The metadata of a block, as Asciidoctor reports it: positional attributes as `$n`
    /// (`$1` being the style alone, without the shorthand), positional attributes named by the
    /// kind of block (`positional_names`, from `$2` on for a styled block, or from the
    /// attribute list of a block macro), and named attributes other than the internal ones.
    fn metadata(
        &self,
        meta: &ast::BlockMetadata,
        positional_names: &[&str],
        macro_attrs: Option<(crate::attrlist::AttrList, Option<String>)>,
    ) -> Metadata {
        const INTERNAL: [&str; 9] = [
            "style", "id", "role", "title", "reftext", "options", "opts", "subs", "name",
        ];
        let mut attributes = BTreeMap::new();
        let named_from = |attributes: &mut BTreeMap<String, String>,
                          list: &crate::attrlist::AttrList,
                          first: usize,
                          positional_names: &[&str]| {
            for (n, value) in list.positional.iter().enumerate() {
                let Some(value) = value else { continue };
                if n == 0 && first == 1 {
                    // the style slot: the style alone, if any
                    if let Some(style) = &meta.shorthand.style {
                        attributes.insert("$1".into(), style.clone());
                    }
                    continue;
                }
                attributes.insert(format!("${}", n + 1), value.clone());
                if let Some(name) = n.checked_sub(first).and_then(|i| positional_names.get(i)) {
                    attributes.insert((*name).to_owned(), value.clone());
                }
            }
            for (name, value) in &list.named {
                if !INTERNAL.contains(&name.as_str()) {
                    attributes.insert(name.clone(), value.clone());
                }
            }
        };
        match &macro_attrs {
            Some((list, target)) => {
                // the attributes of the attribute lines, then those of the macro
                named_from(&mut attributes, &meta.attributes, 1, &[]);
                named_from(&mut attributes, list, 0, positional_names);
                if let Some(target) = target {
                    attributes.insert("target".into(), target.clone());
                }
            }
            None => named_from(&mut attributes, &meta.attributes, 1, positional_names),
        }
        let sh = &meta.shorthand;
        let (mut roles, mut options) = (sh.roles.clone(), sh.options.clone());
        if let Some((list, _)) = &macro_attrs {
            // the attributes of a block macro go in with those of its attribute lines: a
            // `role` replaces the roles, options add up
            if let Some(role) = list.get("role") {
                roles = role.split_whitespace().map(str::to_owned).collect();
            }
            for option in list.named_options() {
                if !options.contains(&option) {
                    options.push(option);
                }
            }
        }
        // the single-quoted values, substituted, under each name they have
        let mut substituted = BTreeMap::new();
        let mut quoted = |list: &crate::attrlist::AttrList, first: usize, names: &[&str]| {
            for key in &list.single_quoted {
                let Some(value) = attributes.get(key) else {
                    continue;
                };
                let text = self.text_inlines(value);
                if let Some(n) = key.strip_prefix('$').and_then(|n| n.parse::<usize>().ok())
                    && let Some(name) = (n - 1).checked_sub(first).and_then(|i| names.get(i))
                {
                    substituted.insert((*name).to_owned(), text.clone());
                }
                substituted.insert(key.clone(), text);
            }
        };
        match &macro_attrs {
            Some((list, _)) => {
                quoted(&meta.attributes, 1, &[]);
                quoted(list, 0, positional_names);
            }
            None => quoted(&meta.attributes, 1, positional_names),
        }
        Metadata {
            attributes,
            options,
            roles,
            substituted,
        }
    }

    /// A value parsed as inline markup with the normal substitutions, with the attributes of
    /// the document (at its end: the values are short and rarely refer to attributes).
    fn text_inlines(&self, value: &str) -> Vec<Inline> {
        let attributes = self
            .attributes
            .map_or_else(crate::Attributes::with_defaults, |a| a.at(usize::MAX));
        let context = inline_context(&attributes);
        let parse = crate::parser::parse_inline_with(value, context, attributes);
        let Some(root) = ast::InlineRoot::cast(parse.syntax()) else {
            return Vec::new();
        };
        let lx = Lowering::of_inlines(&parse, self.book, self.manpage, self.refs.clone());
        let mut values = lx.inlines(&root.inlines());
        relocate(&mut values, None);
        values
    }

    /// Lowers the `ordinal`-th item of a list.
    fn list_item(
        &self,
        item: &ast::ListItem,
        variant: ast::ListVariant,
        ordinal: usize,
    ) -> ListItem {
        let mut out = ListItem::default();
        let marker = item
            .marker()
            .map(|m| m.text().to_owned())
            .unwrap_or_default();
        if variant == ast::ListVariant::Description {
            out.description = true;
            out.marker = marker;
            out.terms = item
                .terms()
                .map(|t| {
                    t.inlines()
                        .map(|i| self.inlines(&i.inlines()))
                        .unwrap_or_default()
                })
                .collect();
            out.principal = item.principal().map(|p| self.inlines(&p.inlines()));
        } else {
            // Asciidoctor reports the sibling trait of the marker (`1.` for any arabic number,
            // `<1>` for any callout), not the marker as written.
            out.marker = crate::lines::marker_trait(&marker).to_owned();
            out.principal = Some(
                item.principal()
                    .map(|p| self.inlines(&p.inlines()))
                    .unwrap_or_default(),
            );
        }
        let children: Vec<AstBlock> = item.blocks().collect();
        out.blocks = self.blocks(&children).0;
        // the attributes Asciidoctor gives an item: the ids of its callouts, its checkbox
        if variant == ast::ListVariant::Callout {
            let ids = self.callouts.borrow().ids(ordinal);
            if !ids.is_empty() {
                out.metadata.attributes.insert("coids".into(), ids);
            }
        }
        if let Some(checkbox) = item.checkbox() {
            out.metadata
                .attributes
                .insert("checkbox".into(), String::new());
            if checkbox.text() != "[ ]" {
                out.metadata
                    .attributes
                    .insert("checked".into(), String::new());
            }
        }
        out.location = content_range(item.syntax());
        out
    }

    /// The text of verbatim content: its lines without leading and trailing blank lines
    /// (and, for an indented literal paragraph, without their common indentation), with
    /// the callouts substituted if `callouts` (listing and literal blocks).
    fn verbatim(&self, content: &ast::VerbatimContent, outdent: bool, subs: Subs) -> Vec<Inline> {
        let callouts = subs.callouts;
        let layout = self
            .verbatim_layouts
            .and_then(|l| l.get(&usize::from(content.syntax().text_range().start())));
        let line_comment = layout.and_then(|l| l.line_comment.as_deref());
        if let Some(inlines) = content.inlines() {
            let mut values = self.subbed_inlines(&inlines.inlines(), subs);
            if callouts {
                // NOTE: the callouts are looked for in each piece of text, not in the lines
                let mut found = Vec::new();
                values = split_callouts(values, line_comment, &mut found);
                let mut registry = self.callouts.borrow_mut();
                for number in found {
                    registry.register(&number);
                }
            }
            return values;
        }
        let mut lines = content.lines();
        while lines.first().is_some_and(|l| l.0.trim().is_empty()) {
            lines.remove(0);
        }
        while lines.last().is_some_and(|l| l.0.trim().is_empty()) {
            lines.pop();
        }
        let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
            return Vec::new();
        };
        let (Some(first_token), Some(last_token)) = (first.1.clone(), last.1.clone()) else {
            return Vec::new();
        };
        let mut lines: Vec<String> = lines.iter().map(|l| l.0.clone()).collect();
        if let Some(layout) = layout.filter(|l| l.tabsize > 0) {
            for line in &mut lines {
                *line = expand_tabs(line, layout.tabsize);
            }
        }
        let indent = if outdent {
            Some(0)
        } else {
            layout.and_then(|l| l.indent)
        };
        // the indentation removed from the lines, for the location
        let mut removed = 0;
        if let Some(indent) = indent {
            // `Parser.adjust_indentation!`: the block indent is the smallest indentation,
            // unless a line has none
            let block_indent = lines
                .iter()
                .filter(|l| !l.trim().is_empty())
                .map(|l| l.len() - l.trim_start().len())
                .min()
                .unwrap_or(0);
            let prefix = " ".repeat(indent);
            for line in lines.iter_mut().filter(|l| !l.trim().is_empty()) {
                *line = format!("{prefix}{}", &line[block_indent..]);
            }
            if indent == 0 && layout.is_none_or(|l| l.tabsize == 0) {
                removed = block_indent;
            }
        }
        let value = lines.join("\n");
        let location = Some((start_of(&first_token) + removed, end_of(&last_token)));
        let text = vec![Inline::Text {
            value,
            raw: !subs.specialchars,
            location,
        }];
        if !callouts {
            return text;
        }
        let mut found = Vec::new();
        let values = split_callouts(text, line_comment, &mut found);
        let mut registry = self.callouts.borrow_mut();
        for number in found {
            registry.register(&number);
        }
        values
    }
}

/// The document attributes header attribute entries set, as `Parser.store_attribute` records
/// them: names sanitized, `numbered` and `hardbreaks` under their current names, `showtitle`
/// also (un)setting `notitle`, a relative `leveloffset` resolved. Attributes derived from the
/// header lines (`doctitle`, `author`, `revnumber`, ...) are left out, as the TCK expects.
fn header_attributes(
    entries: &[ast::AttributeEntry],
    entry_values: &HashMap<usize, Option<String>>,
) -> BTreeMap<String, Option<String>> {
    let mut attributes = BTreeMap::new();
    let mut leveloffset = 0i64;
    for entry in entries {
        let name: String = entry
            .name()
            .chars()
            .filter(|&c| crate::lines::is_word_char(c) || c == '-')
            .collect::<String>()
            .to_lowercase();
        let mut value = (!entry.is_unset()).then(|| entry.value());
        // The value as Asciidoctor stores it, which the parser worked out: special characters
        // escaped and attribute references substituted, or the content of `pass:[...]`.
        if let Some(v) = &mut value
            && let Some(Some(resolved)) =
                entry_values.get(&usize::from(entry.syntax().text_range().start()))
        {
            *v = resolved.clone();
        }
        let name = match name.as_str() {
            "numbered" => "sectnums".to_owned(),
            "hardbreaks" => "hardbreaks-option".to_owned(),
            _ => name,
        };
        if name == "showtitle" {
            let notitle = if value.is_some() {
                None
            } else {
                Some(String::new())
            };
            attributes.insert("notitle".into(), notitle);
        }
        if name == "leveloffset"
            && let Some(v) = &mut value
        {
            let to_i = |s: &str| crate::preprocessor::leading_int(s);
            if let Some(rest) = v.strip_prefix('+') {
                leveloffset += to_i(rest);
            } else if let Some(rest) = v.strip_prefix('-') {
                leveloffset -= to_i(rest);
            } else {
                leveloffset = to_i(v);
            }
            *v = leveloffset.to_string();
        }
        if !is_header_derived(&name) {
            attributes.insert(name, value);
        }
    }
    attributes
}

/// Whether an attribute is one Asciidoctor derives from the header lines (`HEADER_DERIVED_ATTRS`
/// in the TCK adapters): `doctitle`, `author`, `email_2`, `revnumber`, ...
fn is_header_derived(name: &str) -> bool {
    if matches!(
        name,
        "doctitle" | "authors" | "authorcount" | "revnumber" | "revdate" | "revremark"
    ) {
        return true;
    }
    let base = match name.rsplit_once('_') {
        Some((base, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => base,
        _ => name,
    };
    matches!(
        base,
        "author" | "authorinitials" | "firstname" | "middlename" | "lastname" | "email"
    )
}

/// The names and purpose of a man page's Name section (names split at commas), if its text
/// reads `name - purpose`: `ManpageNamePurposeRx = /^(.*?)[ \t]+-[ \t]+(.+)$/` on its lines
/// (comment lines skipped) stripped at the start and joined by spaces.
fn name_purpose(text: &str) -> Option<(Vec<String>, String)> {
    let joined = text
        .lines()
        .filter(|l| !crate::lines::is_comment_line(l))
        .map(|l| l.trim_start())
        .collect::<Vec<_>>()
        .join(" ");
    // the first ` - `, the blanks around it being any number of spaces or tabs
    let bytes = joined.as_bytes();
    let blank = |b: u8| b == b' ' || b == b'\t';
    let dash = (1..bytes.len()).find(|&i| {
        bytes[i] == b'-' && blank(bytes[i - 1]) && bytes.get(i + 1).is_some_and(|&b| blank(b))
    })?;
    let names = joined[..dash].trim_end_matches([' ', '\t']);
    let purpose = joined[dash + 1..].trim_start_matches([' ', '\t']);
    if purpose.is_empty() {
        return None;
    }
    let names = names
        .split(',')
        .map(|n| n.trim_start().to_owned())
        .collect();
    Some((names, purpose.to_owned()))
}

/// Gives `title` to the first block of `blocks` (through nested sections), unless it has one.
fn pass_title(blocks: &mut [Block], title: &[Inline]) {
    let Some(first) = blocks.first_mut() else {
        return;
    };
    if first.name == "section" {
        if let Content::Blocks(inner) = &mut first.content {
            pass_title(inner, title);
        }
    } else if first.title.is_none() {
        first.title = Some(title.to_vec());
    }
}

/// The metadata of a table: the attributes Asciidoctor gives it (`Table#initialize`,
/// `Parser.parse_table`), then those of its attribute lines, which win.
fn table_metadata(
    table: &crate::table::Table,
    delimiter: &str,
    mut metadata: Metadata,
) -> Metadata {
    let block = std::mem::take(&mut metadata.attributes);
    let mut attributes = BTreeMap::new();
    // `width`, as a percentage from 1 to 100 (0 only when written `0` or `0%`)
    let pcwidth = match block.get("width") {
        Some(width) => {
            let n = crate::table::ruby_to_i(width);
            if (1..=100).contains(&n) || (n == 0 && (width == "0" || width == "0%")) {
                n
            } else {
                100
            }
        }
        None => 100,
    };
    attributes.insert("tablepcwidth".into(), pcwidth.to_string());
    if metadata.has_option("rotate") {
        attributes.insert("orientation".into(), "landscape".into());
    }
    attributes.insert("colcount".into(), table.colcount.to_string());
    attributes.insert("rowcount".into(), table.rows.len().to_string());
    attributes.extend(block);
    // the format the delimiter implies (`Parser.next_block`)
    if !delimiter.starts_with(['|', '!']) && !attributes.contains_key("format") {
        let format = if delimiter.starts_with(',') {
            "csv"
        } else {
            "dsv"
        };
        attributes.insert("format".into(), format.into());
    }
    metadata.attributes = attributes;
    metadata
}

/// The paragraphs of a text, split at blank lines (`BlankLineRx = /\n{2,}/`).
fn split_blank_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("\n\n") {
        out.push(&rest[..i]);
        rest = rest[i..].trim_start_matches('\n');
    }
    out.push(rest);
    out
}

/// `Table#assign_column_widths`: the width of each column in percent, truncated to 4
/// decimals, the last column taking the balance.
fn assign_column_widths(
    columns: &mut [Column],
    specs: &[crate::table::ColumnSpec],
    explicit: bool,
) {
    if columns.is_empty() {
        return;
    }
    let truncate = |x: f64| (x * 10_000.0).floor() / 10_000.0;
    let round = |x: f64| (x * 10_000.0).round() / 10_000.0;
    let width_base: i64 = specs.iter().map(|s| s.width.max(0)).sum();
    let autowidth: Vec<usize> = (0..specs.len()).filter(|&k| specs[k].width < 0).collect();
    let mut widths: Vec<f64> = Vec::with_capacity(columns.len());
    if explicit && (width_base > 0 || !autowidth.is_empty()) {
        let mut base = width_base as f64;
        let mut auto_width = 0.0;
        // NOTE: over 100, Asciidoctor warns and gives the automatic columns no width
        if !autowidth.is_empty() && width_base <= 100 {
            auto_width = truncate((100.0 - width_base as f64) / autowidth.len() as f64);
            base = 100.0;
        }
        for spec in specs {
            let width = if spec.width < 0 {
                auto_width
            } else {
                spec.width as f64
            };
            widths.push(truncate(width * 100.0 / base));
        }
    } else {
        let each = truncate(100.0 / columns.len() as f64);
        widths = vec![each; columns.len()];
    }
    let total: f64 = widths.iter().sum();
    if total != 100.0 {
        let last = widths.len() - 1;
        widths[last] = round(100.0 - total + widths[last]);
    }
    for (column, width) in columns.iter_mut().zip(widths) {
        column.pcwidth = if width.fract() == 0.0 {
            format!("{}", width as i64)
        } else {
            format!("{width}")
        };
    }
}

/// Splits the text of verbatim inlines at their callouts; `found` gets their numbers.
fn split_callouts(
    values: Vec<Inline>,
    line_comment: Option<&str>,
    found: &mut Vec<String>,
) -> Vec<Inline> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        match value {
            Inline::Text {
                value,
                raw,
                location,
            } => {
                // the callouts are registered as `catalog_callouts` finds them, whatever the
                // `line-comment`
                found.extend(subs::callouts_found(&value).1);
                for piece in subs::callout_pieces(&value, line_comment) {
                    out.push(match piece {
                        CalloutPiece::Text(value) => Inline::Text {
                            value,
                            raw,
                            location,
                        },
                        CalloutPiece::Callout { number, guard } => Inline::Callout {
                            number,
                            guard,
                            location,
                        },
                    });
                }
            }
            Inline::Span {
                variant,
                constrained,
                attrlist,
                inlines,
                marks,
                location,
            } => out.push(Inline::Span {
                variant,
                constrained,
                attrlist,
                inlines: split_callouts(inlines, line_comment, found),
                marks,
                location,
            }),
            other => out.push(other),
        }
    }
    out
}

/// The inlines of an attribution line, split at the first `, ` of its text: who, and the cited
/// title.
fn split_attribution(mut inlines: Vec<Inline>) -> (Vec<Inline>, Option<Vec<Inline>>) {
    let found = inlines.iter().enumerate().find_map(|(k, i)| match i {
        Inline::Text { value, .. } => value.find(", ").map(|at| (k, at)),
        _ => None,
    });
    let Some((k, at)) = found else {
        return (inlines, None);
    };
    let mut rest = inlines.split_off(k + 1);
    if let Some(Inline::Text {
        value,
        raw,
        location,
    }) = inlines.last_mut()
    {
        let after = value.split_off(at)[2..].to_owned();
        let title = Inline::Text {
            value: after.clone(),
            raw: *raw,
            location: *location,
        };
        if value.is_empty() {
            inlines.pop();
        }
        if !after.is_empty() {
            rest.insert(0, title);
        }
    }
    (inlines, Some(rest))
}

/// The number of the first item of an ordered list, from its marker
/// (`resolve_ordered_list_start`): `4.` is 4, `c.` 3, `iv)` 4; `.` markers start at 1.
fn ordered_list_start(marker: &str) -> i64 {
    let roman = |s: &str| {
        let values: Vec<i64> = s
            .chars()
            .map(|c| match c.to_ascii_uppercase() {
                'I' => 1,
                'V' => 5,
                'X' => 10,
                _ => 0,
            })
            .collect();
        values
            .iter()
            .enumerate()
            .map(|(k, &v)| {
                if values.get(k + 1).is_some_and(|&n| n > v) {
                    -v
                } else {
                    v
                }
            })
            .sum()
    };
    let Some(body) = marker.strip_suffix(['.', ')']) else {
        return 1;
    };
    if marker.starts_with('.') {
        return 1;
    }
    let dot = marker.ends_with('.');
    if dot && !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit()) {
        return body.parse().unwrap_or(1);
    }
    let mut chars = body.chars();
    if dot && let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_lowercase() {
            return c as i64 - 96;
        }
        if c.is_ascii_uppercase() {
            return c as i64 - 64;
        }
    }
    if !dot
        && !body.is_empty()
        && body
            .chars()
            .all(|c| matches!(c, 'i' | 'v' | 'x' | 'I' | 'V' | 'X'))
    {
        return roman(body);
    }
    1
}

/// The substitutions a block's text gets (`commit_subs`): `default`, changed by its `subs`
/// attribute.
fn text_subs(meta: &ast::BlockMetadata, default: Subs) -> Subs {
    meta.attributes
        .get("subs")
        .map_or(default, |spec| Subs::resolve_block(spec, default))
}

/// A line with its tabs expanded to spaces, `tabsize` wide (`Parser.adjust_indentation!`).
fn expand_tabs(line: &str, tabsize: usize) -> String {
    if !line.contains('\t') {
        return line.to_owned();
    }
    let mut result = String::new();
    // the column, in characters, of the next character of the result
    let mut column = 0;
    for c in line.chars() {
        if c == '\t' {
            let spaces = tabsize - column % tabsize;
            result.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        } else {
            result.push(c);
            column += 1;
        }
    }
    result
}
