//! The rules about meaning (`AD1xx`), on the document as Asciidoctor reads it: the attributes
//! its API sets for a file, its includes expanded. Only what is in the file itself is
//! reported.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use asciidocrs_format::tree::{child_token, child_tokens, item_markers};
use asciidocrs_parser::attrlist::AttrList;
use asciidocrs_parser::include::SourceMap;
use asciidocrs_parser::syntax::{SyntaxElement, SyntaxKind::*};
use asciidocrs_parser::{Parse, SyntaxNode};
use rowan::TextRange;

use crate::{Context, Finding, LineIndex, Settings};

mod targets;

use targets::Targets;

/// Attributes Asciidoctor (or its CLI) sets that the parse may not know of, and the
/// intrinsic ones (`INTRINSIC_ATTRIBUTES`), which a reference gives even when they're not set.
const RUNTIME: &[&str] = &[
    "startsb",
    "endsb",
    "vbar",
    "caret",
    "asterisk",
    "tilde",
    "plus",
    "backslash",
    "backtick",
    "blank",
    "empty",
    "sp",
    "two-colons",
    "two-semicolons",
    "nbsp",
    "deg",
    "zwsp",
    "quot",
    "apos",
    "lsquo",
    "rsquo",
    "ldquo",
    "rdquo",
    "wj",
    "brvbar",
    "pp",
    "cpp",
    "cxx",
    "amp",
    "lt",
    "gt",
    "asciidoctor",
    "asciidoctor-version",
    "backend",
    "basebackend",
    "docdate",
    "docdatetime",
    "docdir",
    "docfile",
    "docfilesuffix",
    "docname",
    "doctime",
    "doctype",
    "docyear",
    "embedded",
    "filetype",
    "htmlsyntax",
    "localdate",
    "localdatetime",
    "localtime",
    "localyear",
    "outdir",
    "outfile",
    "outfilesuffix",
    "safe-mode-level",
    "safe-mode-name",
    "user-home",
];

pub(crate) fn check(
    src: &str,
    path: Option<&Path>,
    settings: &Settings,
    context: &Context,
    found: &mut Vec<Finding>,
) {
    let options = asciidocrs_html::Options {
        standalone: true,
        attributes: settings
            .attributes
            .iter()
            .map(|name| (name.clone(), Some(String::new())))
            .chain(context.attributes.iter().cloned())
            .collect(),
        base_dir: path
            .and_then(Path::parent)
            .map(|dir| std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf())),
        path: path.map(|p| p.display().to_string()),
        safe: asciidocrs_html::SafeMode::Unsafe,
    };
    let parse = asciidocrs_html::parse_with(src, &options, &|target| {
        context.resolve.and_then(|f| f(target))
    });
    let lint = Lint {
        src,
        parse: &parse,
        index: LineIndex::new(src),
    };
    let root = parse.syntax();
    lint.sections(&root, found);
    lint.duplicate_ids(&root, found);
    lint.model_rules(found);
    lint.list_indexes(&root, found);
    lint.dropped_cells(found);
    lint.footnoterefs(&root, found);
    lint.style_shorthands(&root, found);
    lint.empty_sections(&root, found);
    lint.unused_attributes(&root, found);
    lint.empty_links(&root, found);
    lint.experimental_macros(&root, found);
    lint.overlapping_markup(&root, found);
    lint.long_fences(&root, found);
    lint.attribute_references(&root, settings, found);
    lint.unterminated(&root, found);
    lint.preprocessor(found);
    lint.images(&root, found);
}

struct Lint<'a> {
    src: &'a str,
    parse: &'a Parse,
    index: LineIndex<'a>,
}

/// The offset in the document's own source of an offset of the expanded text; `None` for
/// text an include inserted.
fn to_source(map: &SourceMap, offset: usize) -> Option<usize> {
    let mut shift = 0;
    let mut covered = 0;
    for inclusion in &map.inclusions {
        let range = &inclusion.range;
        if range.start < covered || range.is_empty() {
            // nested in an inclusion already counted
            continue;
        }
        if range.contains(&offset) {
            return None;
        }
        if range.end <= offset {
            shift += range.len();
            covered = range.end;
        } else {
            break;
        }
    }
    Some(offset - shift)
}

fn start(node: &SyntaxNode) -> usize {
    node.text_range().start().into()
}

impl Lint<'_> {
    /// A finding at a range of the expanded text, if it is in the document's own source.
    fn at(
        &self,
        code: &'static str,
        start: usize,
        end: usize,
        message: impl Into<String>,
    ) -> Option<Finding> {
        let map = &self.parse.source_map;
        let start = to_source(map, start)?;
        let end = to_source(map, end).unwrap_or(start).max(start);
        Some(Finding::new(code, start, end.min(self.src.len()), message))
    }

    /// A finding at a node or a token (its range in the expanded text).
    fn at_range(
        &self,
        code: &'static str,
        range: TextRange,
        message: impl Into<String>,
    ) -> Option<Finding> {
        self.at(code, range.start().into(), range.end().into(), message)
    }

    /// Where an offset of the expanded text is, for a message.
    fn place(&self, offset: usize) -> String {
        match to_source(&self.parse.source_map, offset) {
            Some(o) => format!("line {}", self.index.position(o).0),
            None => "an included file".to_owned(),
        }
    }

    /// AD101 and AD102: the levels of sections.
    fn sections(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        let level_of =
            |section: &SyntaxNode| -> Option<(usize, SyntaxNode)> {
                let title = section.children().find(|c| c.kind() == SECTION_TITLE)?;
                let line = title
                    .children_with_tokens()
                    .find(|e| matches!(e.kind(), HEADING_MARKER | INLINES))
                    .map_or(start(&title), |e| e.text_range().start().into());
                let level =
                    self.parse.section_levels.get(&line).copied().or_else(|| {
                        child_token(&title, HEADING_MARKER).map(|m| m.text().len() - 1)
                    })?;
                Some((level, title))
            };
        for section in root.descendants().filter(|n| n.kind() == SECTION) {
            let Some((level, title)) = level_of(&section) else {
                continue;
            };
            let parent = section
                .ancestors()
                .skip(1)
                .find(|n| n.kind() == SECTION)
                .and_then(|p| level_of(&p))
                .map(|(l, _)| l);
            let range = title.text_range();
            if level == 0 && self.parse.doctype != "book" {
                found.extend(self.at_range(
                    "AD102",
                    range,
                    "Level-0 section in a document that isn't a book (doctype `book`)",
                ));
                continue;
            }
            let expected = parent.map_or(1, |p| p + 1);
            if level > expected {
                found.extend(self.at_range(
                    "AD101",
                    range,
                    format!("Section title out of sequence: expected level {expected}, got level {level}"),
                ));
            }
        }
    }

    /// The explicit ids of a tree: block anchors, the `#id` and `id=` of block attribute
    /// lines, inline anchors; with the offsets where they are given.
    fn explicit_ids(&self, root: &SyntaxNode) -> Vec<(String, usize, usize)> {
        let mut ids = Vec::new();
        for node in root.descendants() {
            let attrlist = || child_token(&node, ATTRLIST);
            let id = match node.kind() {
                BLOCK_ANCHOR | INLINE_ANCHOR => match attrlist() {
                    Some(list) => list.text().split(',').next().map(|s| s.trim().to_owned()),
                    // `anchor:id[]`
                    None => child_token(&node, MACRO_TARGET).map(|t| t.text().to_owned()),
                },
                BLOCK_ATTRIBUTE_LINE => attrlist().and_then(|list| {
                    let list = AttrList::parse(list.text());
                    list.get("id").map(str::to_owned).or(list.shorthand().id)
                }),
                _ => None,
            };
            if let Some(id) = id.filter(|id| !id.is_empty() && !id.contains('{')) {
                let range = node.text_range();
                ids.push((id, range.start().into(), range.end().into()));
            }
        }
        ids
    }

    /// AD103: an id given more than once.
    fn duplicate_ids(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        let mut first: HashMap<String, usize> = HashMap::new();
        for (id, s, e) in self.explicit_ids(root) {
            match first.get(&id) {
                Some(&at) => {
                    let place = self.place(at);
                    found.extend(self.at(
                        "AD103",
                        s,
                        e,
                        format!("Id `{id}` is already used ({place})"),
                    ));
                }
                None => {
                    first.insert(id, s);
                }
            }
        }
    }

    /// The rules on the model: AD104 (cross references to ids the document doesn't have),
    /// AD110 (callouts and their lists), AD112 (references to footnotes that don't exist),
    /// AD114 (sections with the same title).
    fn model_rules(&self, found: &mut Vec<Finding>) {
        // with the ids Asciidoctor generates for sections and discrete headings
        let doc = asciidocrs_html::html5::prepare(self.parse);
        let mut targets = Targets::default();
        if let Some(header) = &doc.header {
            targets.inlines(&header.title, false);
            if let Some(id) = &header.id {
                targets.ids.insert(id.clone());
            }
        }
        targets.blocks(&doc.blocks, false);
        targets.finish();
        for (message, (s, e)) in &targets.callout_problems {
            found.extend(self.at("AD110", *s, *e, message.clone()));
        }
        for (id, (s, e)) in &targets.unresolved_footnotes {
            found.extend(self.at(
                "AD112",
                *s,
                *e,
                format!("Reference to the footnote `{id}`, which no footnote defines"),
            ));
        }
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for (title, (s, e)) in &targets.sections {
            match seen.get(title.as_str()) {
                Some(&first) => {
                    let place = self.place(first);
                    found.extend(self.at(
                        "AD114",
                        *s,
                        *e,
                        format!("Another section has the title `{title}` ({place})"),
                    ));
                }
                None => {
                    seen.insert(title, *s);
                }
            }
        }
        for (id, _, _) in self.explicit_ids(&self.parse.syntax()) {
            targets.ids.insert(id);
        }
        for (fragment, location) in &targets.xrefs {
            if targets.ids.contains(fragment) || targets.titles.contains(fragment) {
                continue;
            }
            found.extend(self.at(
                "AD104",
                location.0,
                location.1,
                format!(
                    "Cross reference to `{fragment}`, which no element of the document has as id"
                ),
            ));
        }
    }

    /// AD105: references to attributes that aren't set where they are.
    fn attribute_references(
        &self,
        root: &SyntaxNode,
        settings: &Settings,
        found: &mut Vec<Finding>,
    ) {
        for token in root
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .filter(|t| t.kind() == ATTRIBUTE_REFERENCE)
        {
            let name = token.text().trim_start_matches('{').trim_end_matches('}');
            if name.contains(':') || name.is_empty() {
                // `{counter:name}`, `{set:name:value}`
                continue;
            }
            if token.prev_token().is_some_and(|t| t.kind() == BACKSLASH) {
                continue;
            }
            let offset: usize = token.text_range().start().into();
            let lower = name.to_lowercase();
            if self.parse.attributes.get(name, offset).is_some()
                || settings
                    .attributes
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(name))
                || RUNTIME.contains(&lower.as_str())
            {
                continue;
            }
            found.extend(self.at(
                "AD105",
                offset,
                token.text_range().end().into(),
                format!("Attribute `{name}` isn't set here (Asciidoctor leaves the reference as written)"),
            ));
        }
    }

    /// AD106: delimited blocks without their closing delimiter.
    fn unterminated(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        // where the delimiters get out of step rather than at the end, where it shows; what
        // the style rules say of the blocks after that is about blocks nobody meant
        let places = asciidocrs_format::fences::out_of_step(self.src);
        if let Some(first) = places.iter().map(|p| p.start).min() {
            found.retain(|f| {
                f.start < first || !crate::find_rule(f.code).is_some_and(|r| r.fixable)
            });
        }
        found.extend(
            places
                .iter()
                .map(|p| Finding::new("AD106", p.start, p.end, p.message.clone())),
        );
        for (start, end, message) in unterminated_blocks(root) {
            found.extend(
                self.at("AD106", start, end, message)
                    .filter(|f| places.iter().all(|p| p.last != Some(f.start))),
            );
        }
        // the cells that hold AsciiDoc are documents of their own
        for cell in root.descendants().filter(|n| n.kind() == TABLE_CELL) {
            let mut tokens = child_tokens(&cell);
            if !tokens
                .next()
                .is_some_and(|t| t.kind() == CELL_SPEC && t.text().trim_end().ends_with('a'))
            {
                continue;
            }
            let Some(separator) = tokens.next() else {
                continue;
            };
            let offset: usize = separator.text_range().end().into();
            let base: usize = cell.text_range().start().into();
            let text = cell.text().to_string();
            let text = &text[offset - base..];
            let places = asciidocrs_format::fences::out_of_step(text);
            let cell_root = asciidocrs_parser::parse_document(
                text,
                asciidocrs_parser::Attributes::with_defaults(),
            )
            .syntax();
            for (start, end, message) in unterminated_blocks(&cell_root) {
                if places.iter().all(|p| p.last != Some(start)) {
                    found.extend(self.at("AD106", offset + start, offset + end, message));
                }
            }
            for p in places {
                // the lines the message gives are those of the cell
                let message = format!("{} (lines of the cell)", p.message);
                found.extend(self.at("AD106", offset + p.start, offset + p.end, message));
            }
        }
    }

    /// AD107: what the preprocessor reports on the document itself.
    fn preprocessor(&self, found: &mut Vec<Finding>) {
        // the parser's own `unterminated block` is AD106's
        for d in self
            .parse
            .diagnostics
            .iter()
            .filter(|d| d.path.is_none() && !d.message.starts_with("unterminated block"))
        {
            let start = self.index.line_start(d.line);
            let end = start
                + self.src[start..]
                    .find('\n')
                    .unwrap_or(self.src.len() - start);
            found.push(Finding::new("AD107", start, end, d.message.clone()));
        }
    }

    /// AD108: images without alt text.
    fn images(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        for node in root.descendants() {
            let name = child_token(&node, MACRO_NAME).map(|t| t.text().to_owned());
            let missing = match node.kind() {
                BLOCK_MACRO if name.as_deref() == Some("image::") => child_token(&node, ATTRLIST)
                    .is_none_or(|list| {
                        let list = AttrList::parse(list.text());
                        list.positional
                            .first()
                            .is_none_or(|alt| alt.as_deref().is_none_or(|a| a.trim().is_empty()))
                            && list.get("alt").is_none()
                    }),
                INLINE_IMAGE if name.as_deref() == Some("image:") => {
                    !node.children().any(|c| c.kind() == LINK_TEXT)
                        && !node.text().to_string().contains("alt=")
                }
                _ => false,
            };
            if missing {
                found.extend(self.at_range("AD108", node.text_range(), "Image without alt text"));
            }
        }
    }
}

/// Writes a list item value in the style of a marker.
type WriteValue = fn(usize) -> String;

/// The value of an ordered list marker (`3.` 3, `c.` 3, `iii)` 3) and how to write a value
/// in its style; `None` for `.` markers, which have no value, and anything else.
fn ordered_value(marker: &str) -> Option<(usize, WriteValue)> {
    fn roman(n: usize) -> String {
        let mut n = n;
        let mut out = String::new();
        for (value, digits) in [
            (1000, "m"),
            (900, "cm"),
            (500, "d"),
            (400, "cd"),
            (100, "c"),
            (90, "xc"),
            (50, "l"),
            (40, "xl"),
            (10, "x"),
            (9, "ix"),
            (5, "v"),
            (4, "iv"),
            (1, "i"),
        ] {
            while n >= value {
                out.push_str(digits);
                n -= value;
            }
        }
        out
    }
    fn from_roman(s: &str) -> Option<usize> {
        (1..4000).find(|&n| roman(n) == s)
    }
    if let Some(body) = marker.strip_suffix('.') {
        if let Ok(n) = body.parse::<usize>() {
            return Some((n, |n| n.to_string()));
        }
        let mut chars = body.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            if c.is_ascii_lowercase() {
                return Some((c as usize - 'a' as usize + 1, |n| {
                    char::from(b'a' + (n as u8).wrapping_sub(1)).to_string()
                }));
            }
            if c.is_ascii_uppercase() {
                return Some((c as usize - 'A' as usize + 1, |n| {
                    char::from(b'A' + (n as u8).wrapping_sub(1)).to_string()
                }));
            }
        }
        return None;
    }
    let body = marker.strip_suffix(')')?;
    if body.chars().all(|c| "ivxlcdm".contains(c)) {
        return Some((from_roman(body)?, roman));
    }
    if body.chars().all(|c| "IVXLCDM".contains(c)) {
        return Some((from_roman(&body.to_lowercase())?, |n| {
            roman(n).to_uppercase()
        }));
    }
    None
}

impl Lint<'_> {
    /// AD109 and the index part of AD110: items numbered out of sequence
    /// (`resolve_ordered_list_marker`, `parse_callout_list`).
    fn list_indexes(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        for list in root.descendants().filter(|n| n.kind() == LIST) {
            let markers = item_markers(&list);
            let Some(first) = markers.first() else {
                continue;
            };
            if first.text().starts_with('<') {
                // a callout list: <1>, <2>... or <.> numbered in turn
                let mut auto = 0;
                for (k, m) in markers.iter().enumerate() {
                    let body = m.text().trim_start_matches('<').trim_end_matches('>');
                    let number = if body == "." {
                        auto += 1;
                        auto.to_string()
                    } else {
                        body.to_owned()
                    };
                    if number != (k + 1).to_string() {
                        found.extend(self.at_range(
                            "AD110",
                            m.text_range(),
                            format!("Callout list item index: expected {}, got {number}", k + 1),
                        ));
                    }
                }
                continue;
            }
            let Some((first_value, _)) = ordered_value(first.text()) else {
                continue;
            };
            let start = list
                .children()
                .filter(|c| c.kind() == BLOCK_ATTRIBUTE_LINE)
                .filter_map(|line| child_token(&line, ATTRLIST))
                .find_map(|list| {
                    AttrList::parse(list.text())
                        .get("start")
                        .and_then(|v| v.trim().parse::<usize>().ok())
                });
            let base = start.unwrap_or(first_value);
            for (k, m) in markers.iter().enumerate() {
                if k == 0 && start.is_none() {
                    continue;
                }
                let Some((value, write)) = ordered_value(m.text()) else {
                    continue;
                };
                let expected = base + k;
                if value != expected {
                    let got = m.text().trim_end_matches(['.', ')']);
                    found.extend(self.at_range(
                        "AD109",
                        m.text_range(),
                        format!("List item index: expected {}, got {got}", write(expected)),
                    ));
                }
            }
        }
    }

    /// AD111: the cells of tables Asciidoctor drops (in no row it keeps).
    fn dropped_cells(&self, found: &mut Vec<Finding>) {
        for table in self.parse.tables.values() {
            let kept: HashSet<usize> = table.rows.iter().flatten().copied().collect();
            for (k, cell) in table.cells.iter().enumerate() {
                if !kept.contains(&k) {
                    let end = cell.separator.as_ref().map_or(cell.start + 1, |s| s.end);
                    found.extend(self.at(
                        "AD111",
                        cell.start,
                        end,
                        "Asciidoctor drops this cell: its row has more cells than the table \
                         has columns, or the table ends before the row is complete",
                    ));
                }
            }
        }
    }

    /// AD112: the deprecated `footnoteref` macro (outside `compat-mode`).
    fn footnoterefs(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        for node in root.descendants().filter(|n| n.kind() == FOOTNOTE) {
            let offset = start(&node);
            if node.text().to_string().starts_with("footnoteref:")
                && self.parse.attributes.get("compat-mode", offset).is_none()
            {
                found.extend(self.at(
                    "AD112",
                    offset,
                    offset + "footnoteref:".len(),
                    "`footnoteref` is deprecated: write `footnote:id[text]`, then `footnote:id[]`",
                ));
            }
        }
    }

    /// AD113: empty `#id`, `.role` or `%option`, or several ids, in the first positional
    /// value of a block attribute list (`parse_style_attribute`).
    fn style_shorthands(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        for line in root
            .descendants()
            .filter(|n| n.kind() == BLOCK_ATTRIBUTE_LINE)
        {
            let Some(list) = child_token(&line, ATTRLIST) else {
                continue;
            };
            let first = list.text().split(',').next().unwrap_or("");
            // a quoted value, a named one or one with a space isn't a shorthand
            if first.starts_with(['"', '\'']) || first.contains([' ', '=']) {
                continue;
            }
            let mut ids = 0;
            let mut problem = None;
            let mut current: Option<char> = None;
            let mut value = String::new();
            for c in first.chars().chain(std::iter::once('\0')) {
                if matches!(c, '#' | '.' | '%' | '\0') {
                    if let Some(kind) = current {
                        if value.is_empty() {
                            let name = match kind {
                                '#' => "id",
                                '.' => "role",
                                _ => "option",
                            };
                            problem.get_or_insert(format!(
                                "Empty {name} in the block attribute list (`{first}`)"
                            ));
                        }
                        if kind == '#' {
                            ids += 1;
                        }
                    }
                    current = (c != '\0').then_some(c);
                    value.clear();
                } else {
                    value.push(c);
                }
            }
            if ids > 1 {
                problem.get_or_insert(format!(
                    "Several ids in the block attribute list (`{first}`): Asciidoctor keeps the last"
                ));
            }
            if let Some(message) = problem {
                found.extend(self.at_range("AD113", line.text_range(), message));
            }
        }
    }

    /// AD115: sections with no content before their first subsection (or their end), parts
    /// (level 0) aside.
    fn empty_sections(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        for section in root.descendants().filter(|n| n.kind() == SECTION) {
            let has_content = section.children().any(|c| {
                !matches!(
                    c.kind(),
                    SECTION | SECTION_TITLE | BLOCK_ATTRIBUTE_LINE | BLOCK_ANCHOR | BLOCK_TITLE
                ) && c.kind() != ATTRIBUTE_ENTRY
            });
            if has_content {
                continue;
            }
            if let Some(title) = section.children().find(|c| c.kind() == SECTION_TITLE) {
                // a part (level 0) holds chapters
                let part = child_tokens(&title).any(|t| {
                    (t.kind() == HEADING_MARKER && t.text().len() == 1)
                        || (t.kind() == HEADING_UNDERLINE && t.text().starts_with('='))
                });
                if part {
                    continue;
                }
                found.extend(self.at_range(
                    "AD115",
                    title.text_range(),
                    "Section with no content before its first subsection or its end",
                ));
            }
        }
    }

    /// AD116: attributes the document sets but never refers to (in a reference, a
    /// conditional directive or a `ifeval`), and that Asciidoctor doesn't read.
    fn unused_attributes(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        let mut used: HashSet<String> = HashSet::new();
        for token in root
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
        {
            let text = token.text();
            match token.kind() {
                ATTRIBUTE_REFERENCE => {
                    let body = text.trim_start_matches('{').trim_end_matches('}');
                    // `{counter:name}`, `{set:name:value}` name it after the colon
                    let name = body
                        .split(':')
                        .nth(usize::from(body.contains(':')))
                        .unwrap_or("");
                    used.insert(name.to_lowercase());
                }
                // directives and the text of verbatim blocks, attribute values: any `{name}`
                // or `ifdef::a,b+c[]`
                _ => {
                    for (k, _) in text.match_indices('{') {
                        let rest = &text[k + 1..];
                        if let Some(end) = rest.find('}') {
                            used.insert(rest[..end].to_lowercase());
                        }
                    }
                    if token.kind() == DIRECTIVE
                        && let Some(rest) = text
                            .trim_start()
                            .strip_prefix("ifdef::")
                            .or_else(|| text.trim_start().strip_prefix("ifndef::"))
                            .or_else(|| text.trim_start().strip_prefix("endif::"))
                    {
                        let names = rest.split('[').next().unwrap_or("");
                        for name in names.split([',', '+']) {
                            used.insert(name.trim().to_lowercase());
                        }
                    }
                }
            }
        }
        for entry in root.descendants().filter(|n| n.kind() == ATTRIBUTE_ENTRY) {
            let tokens: Vec<_> = child_tokens(&entry).collect();
            if tokens.iter().any(|t| t.kind() == BANG) {
                continue;
            }
            let Some(name) = tokens.iter().find(|t| t.kind() == ATTRIBUTE_NAME) else {
                continue;
            };
            let lower = name.text().to_lowercase();
            if used.contains(&lower) || crate::builtin::is_builtin(&lower) {
                continue;
            }
            found.extend(self.at_range(
                "AD116",
                entry.text_range(),
                format!("Attribute `{}` is set but never used", name.text()),
            ));
        }
    }

    /// AD117: `link:` and `mailto:` macros with empty text.
    fn empty_links(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        for link in root.descendants().filter(|n| n.kind() == LINK) {
            let Some(name) = child_token(&link, MACRO_NAME) else {
                continue;
            };
            let has_text = link.children().any(|c| c.kind() == LINK_TEXT)
                || child_tokens(&link).any(|t| t.kind() == ATTRLIST && !t.text().trim().is_empty());
            if !has_text {
                found.extend(self.at_range(
                    "AD117",
                    link.text_range(),
                    format!("`{}` link with no text: it shows its target", name.text()),
                ));
            }
        }
    }
}

impl Lint<'_> {
    /// AD118: `kbd:[...]`, `btn:[...]` and `menu:name[...]` in text where `experimental`
    /// isn't set: Asciidoctor reads them only with it (`sub_macros`), so they stay as text
    /// (outside verbatim content and passthroughs, which they would be part of anyway).
    fn experimental_macros(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        for token in root
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .filter(|t| t.kind() == TEXT)
        {
            if token.parent_ancestors().any(|n| {
                matches!(
                    n.kind(),
                    VERBATIM_CONTENT | PASS | PASS_CONTENT | LITERAL_PARAGRAPH
                )
            }) {
                continue;
            }
            let text = token.text();
            let base: usize = token.text_range().start().into();
            for (k, _) in text.match_indices(':') {
                let before = &text[..k];
                let name = if before.ends_with("kbd") {
                    "kbd"
                } else if before.ends_with("btn") {
                    "btn"
                } else if before.ends_with("menu") {
                    "menu"
                } else {
                    continue;
                };
                let start = k - name.len();
                // a word of its own, not escaped
                let previous = text[..start].chars().next_back();
                if previous.is_some_and(|c| c.is_alphanumeric() || c == '\\' || c == '_') {
                    continue;
                }
                let rest = &text[k + 1..];
                let opens = if name == "menu" {
                    rest.find('[')
                        .is_some_and(|b| b > 0 && !rest[..b].contains(char::is_whitespace))
                } else {
                    rest.starts_with('[')
                };
                if !opens || !rest.contains(']') {
                    continue;
                }
                let offset = base + start;
                if self.parse.attributes.get("experimental", offset).is_some() {
                    continue;
                }
                found.extend(self.at(
                    "AD118",
                    offset,
                    base + k + 1,
                    format!(
                        "`{name}:` needs the `experimental` attribute (`:experimental:` in the \
                         header): without it, Asciidoctor shows the macro as written"
                    ),
                ));
            }
        }
    }
}

/// The range of the opening delimiter of each block without a closing one, and what to say.
fn unterminated_blocks(root: &SyntaxNode) -> Vec<(usize, usize, String)> {
    let mut found = Vec::new();
    for node in root.descendants().filter(|n| n.kind() == DELIMITED_BLOCK) {
        let delimiters: Vec<_> = child_tokens(&node)
            .filter(|t| t.kind() == DELIMITER)
            .collect();
        let [open] = &delimiters[..] else { continue };
        let text = open.text().trim_end();
        let kind = match text.chars().next() {
            Some('-') if text == "--" => "open",
            Some('-') => "listing",
            Some('.') => "literal",
            Some('=') => "example",
            Some('*') => "sidebar",
            Some('_') => "quote",
            Some('+') => "passthrough",
            Some('/') => "comment",
            Some('`') => "fenced code",
            Some('|' | ',' | ':' | '!') => "table",
            _ => "delimited",
        };
        let range = open.text_range();
        found.push((
            range.start().into(),
            range.end().into(),
            format!("Unterminated {kind} block: no closing `{text}`"),
        ));
    }
    found
}

impl Lint<'_> {
    /// AD119: spans that overlap in Asciidoctor's output ([`asciidocrs_parser::overlaps`]), in
    /// inline text and in the cells of tables.
    fn overlapping_markup(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        for node in root.descendants().filter(|n| n.kind() == INLINES) {
            if self.parse.without_quotes.contains(&start(&node)) {
                continue;
            }
            // the text without what isn't part of it, and where each piece of it is
            let mut text = String::new();
            let mut pieces = Vec::new();
            for token in node
                .descendants_with_tokens()
                .filter_map(SyntaxElement::into_token)
                .filter(|t| {
                    !matches!(
                        t.kind(),
                        COMMENT | DROPPED_METADATA | DIRECTIVE | SKIPPED_LINE
                    )
                })
            {
                pieces.push((text.len(), usize::from(token.text_range().start())));
                text.push_str(token.text());
            }
            let at = |offset: usize| {
                let k = pieces.partition_point(|(o, _)| *o <= offset) - 1;
                pieces[k].1 + offset - pieces[k].0
            };
            self.overlaps_in(&text, &at, found);
        }
        for table in self.parse.tables.values() {
            for row in &table.rows {
                let mut column = 0;
                for &k in row {
                    let cell = &table.cells[k];
                    let style = cell
                        .spec
                        .style
                        .or_else(|| table.columns.get(column).and_then(|c| c.style));
                    column += cell.spec.colspan.unwrap_or(1);
                    if matches!(style, Some('a' | 'l')) {
                        continue;
                    }
                    let source = &self.parse.source[cell.start..];
                    let place = source.find(cell.text.as_str());
                    self.overlaps_in(
                        &cell.text,
                        &|offset| cell.start + place.map_or(0, |p| p + offset),
                        found,
                    );
                }
            }
        }
    }

    fn overlaps_in(&self, text: &str, at: &dyn Fn(usize) -> usize, found: &mut Vec<Finding>) {
        if text.is_empty() {
            return;
        }
        let compat = self.parse.attributes.get("compat-mode", at(0)).is_some();
        // one report for the pairs of marks that go together
        let mut reported = HashSet::new();
        for overlap in asciidocrs_parser::overlaps(text, compat) {
            let (open, close) = &overlap.later;
            let line = text[..open.start].rfind('\n').map_or(0, |n| n + 1);
            let again =
                reported.contains(&open.start) || reported.contains(&overlap.earlier.0.start);
            reported.extend([open.start, overlap.earlier.0.start]);
            // AD120
            if again || text[line..].starts_with("````") {
                continue;
            }
            let quoted = |mark: &str| match mark.contains('`') {
                true => format!("`` {mark} ``"),
                false => format!("`{mark}`"),
            };
            let (these, other) = (
                quoted(&text[open.clone()]),
                quoted(&text[overlap.earlier.0.clone()]),
            );
            found.extend(self.at(
                "AD119",
                at(open.start),
                at(close.end - 1) + 1,
                format!(
                    "Overlapping markup: the text between these two {these} and the one between \
                     two {other} overlap, and Asciidoctor writes badly nested HTML. Put a mark \
                     meant as text in a passthrough (`+...+`), or close each pair inside the \
                     other"
                ),
            ));
        }
    }

    /// AD120: a line of four backticks or more, with a language or nothing after them, in
    /// text: a fence in Markdown, but AsciiDoc only knows the one of three.
    fn long_fences(&self, root: &SyntaxNode, found: &mut Vec<Finding>) {
        let mut open: Option<usize> = None;
        for node in root.descendants().filter(|n| n.kind() == INLINES) {
            if node.ancestors().any(|n| n.kind() == VERBATIM_CONTENT) {
                continue;
            }
            let mut offset = start(&node);
            let text = node.text().to_string();
            for line in text.split_inclusive('\n') {
                let content = line.trim_end();
                let marks = content.len() - content.trim_start_matches('`').len();
                let language = &content[marks..];
                let fence = marks > 3
                    && language
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "+-_#.,".contains(c));
                if fence {
                    if language.is_empty() && open.is_some_and(|n| marks >= n) {
                        open = None;
                    } else if open.is_none() {
                        open = Some(marks);
                        found.extend(self.at(
                            "AD120",
                            offset,
                            offset + content.len(),
                            "Not a code block: a fence has exactly three backticks in AsciiDoc. \
                             Use three, or a listing block (`[source,language]` and `----`)",
                        ));
                    }
                }
                offset += line.len();
            }
        }
    }
}
