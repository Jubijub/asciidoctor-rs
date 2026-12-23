//! The first pass over the document, in order, as Asciidoctor's parser goes: the generated
//! ids of the sections and discrete headings, the numbers of the sections, the captions of
//! the titled blocks (`Example 1. `), and the reference text of each id for cross references.

use std::collections::{HashMap, HashSet};

use asciidocrs_parser::model::{self, Block, Content};

use super::xrefstyle::Numbering;
use super::{Html5, RefText, char_ref_len, collect_anchors, leading_anchor};

impl Html5<'_> {
    pub(super) fn prepare(&mut self, doc: &mut model::Document) {
        self.start_body(&doc.blocks);
        let mut state = Prepare {
            ids: HashSet::new(),
            ordinals: vec![1],
            parents: Vec::new(),
            counters: HashMap::new(),
        };
        // the Name section of a man page was parsed first, and has its id
        if let Some(name) = &doc.manpage_name {
            let id = match &name.id {
                Some(id) => Some(id.clone()),
                None => self
                    .attr_at("sectids", self.body_start.get())
                    .is_some()
                    .then(|| {
                        self.generate_id(
                            &self.inlines(&name.title),
                            self.body_start.get(),
                            &state.ids,
                        )
                    }),
            };
            if let Some(id) = id {
                state.ids.insert(id.clone());
                self.manname_id = Some(id);
            }
        }
        for block in &mut doc.blocks {
            self.prepare_block(block, &mut state);
        }
        // the document's id refers to it, by its reference text or title
        if let Some(header) = &doc.header
            && let Some(id) = &header.id
        {
            let text = match &header.reftext {
                Some(reftext) if !reftext.is_empty() => RefText::Written(reftext.clone()),
                _ => RefText::Title(header.title.clone(), None, None),
            };
            self.refs
                .borrow_mut()
                .entry(id.clone())
                .or_insert(Some(text));
        }
        self.doc_header = doc.header.clone();
        self.doc_blocks = doc.blocks.clone();
        // the footnotes of titles converted for their ids are numbered, then the counter
        // starts again as Asciidoctor restores the attributes before converting (so footnotes
        // in headings are numbered out of sequence)
        self.footnote_number.set(0);
    }

    fn prepare_blocks(&self, blocks: &mut [Block], state: &mut Prepare) {
        state.ordinals.push(1);
        for block in blocks {
            self.prepare_block(block, state);
        }
        state.ordinals.pop();
    }

    fn prepare_block(&self, block: &mut Block, state: &mut Prepare) {
        let offset = block.location.map_or(0, |l| l.0);
        let is_heading = matches!(block.name.as_str(), "section" | "heading");
        if block.name == "section"
            && block.style.as_deref() == Some("bibliography")
            && let Content::Blocks(children) = &mut block.content
        {
            for child in children {
                if child.name == "list" && child.variant.as_deref() == Some("unordered") {
                    child.style.get_or_insert_with(|| "bibliography".to_owned());
                }
            }
        }
        if is_heading
            && block.id.is_none()
            && !block.empty_id
            && self.attr_at("sectids", offset).is_some()
        {
            let title = self.title_html(
                block.title.as_deref().unwrap_or_default(),
                self.title_key(block),
            );
            block.id = Some(self.generate_id(&title, offset, &state.ids));
        }
        let is_section = block.name == "section";
        if is_section {
            self.number_section(block, offset, state);
        }
        if let Some(id) = &block.id {
            // a block is referred to by its reference text, or else its title
            let text = match (&block.reftext, &block.title) {
                (Some(reftext), _) if !reftext.is_empty() => Some(reftext.clone()),
                (_, Some(title)) => Some(model::plain_text(title)),
                _ => None,
            };
            if let Some(text) = text {
                self.title_ids
                    .borrow_mut()
                    .entry(text)
                    .or_insert_with(|| id.clone());
            }
            state.ids.insert(id.clone());
        }
        self.assign_caption(block, offset, state);
        if let Some(id) = &block.id {
            let reftext = match (&block.reftext, &block.title) {
                (Some(r), _) if !r.is_empty() => Some(RefText::Written(r.clone())),
                (_, Some(title)) => Some(RefText::Title(
                    title.clone(),
                    self.title_key(block),
                    Numbering::of(block),
                )),
                _ => None,
            };
            self.refs.borrow_mut().entry(id.clone()).or_insert(reftext);
        }
        // the inline anchors of its text
        let mut anchors = Vec::new();
        if let Some(title) = &block.title {
            collect_anchors(title, &mut anchors);
        }
        match &mut block.content {
            Content::Inlines(inlines) => collect_anchors(inlines, &mut anchors),
            Content::Blocks(blocks) if is_section => {
                let level = block.level.unwrap_or(1);
                let parent = state.parents.last().filter(|_| level > 1);
                let numbered = block.metadata.attr("sectnum").is_some();
                let sectnum = match block.metadata.attr("sectnum") {
                    Some(sectnum) => sectnum.to_owned(),
                    None => format!("{}.", parent.map_or("", |p| p.sectnum.as_str())),
                };
                let special = block.metadata.attributes.contains_key("special")
                    || state.parents.last().is_some_and(|p| p.special);
                state.parents.push(ParentSection {
                    sectnum,
                    special,
                    numbered,
                });
                self.prepare_blocks(blocks, state);
                state.parents.pop();
            }
            Content::Blocks(blocks) => self.prepare_blocks(blocks, state),
            Content::Items(items) => {
                for item in items {
                    for term in &item.terms {
                        leading_anchor(term, &mut anchors);
                        collect_anchors(term, &mut anchors);
                    }
                    if let Some(principal) = &item.principal {
                        collect_anchors(principal, &mut anchors);
                    }
                    self.prepare_blocks(&mut item.blocks, state);
                }
            }
            Content::Table(table) => self.prepare_table(table, state, &mut anchors),
            Content::Empty => {}
        }
        for (id, reftext) in anchors {
            state.ids.insert(id.clone());
            self.refs
                .borrow_mut()
                .entry(id)
                .or_insert(reftext.map(RefText::Written));
        }
    }

    /// The caption of a titled block (`Block#assign_caption`): its own, the document's
    /// `caption`, or the label of its kind and the next number.
    fn assign_caption(&self, block: &mut Block, offset: usize, state: &mut Prepare) {
        let caption_kind = match block.name.as_str() {
            "example" if !block.metadata.has_option("collapsible") => Some("example"),
            "image" => Some("figure"),
            "table" => Some("table"),
            "listing" => Some("listing"),
            _ => None,
        };
        if block.title.is_some()
            && let Some(kind) = caption_kind
        {
            if block.caption.is_none() {
                block.caption = match self.attr_at("caption", offset) {
                    Some(caption) => Some(caption.to_owned()),
                    None => self
                        .attr_at(&format!("{kind}-caption"), offset)
                        .map(str::to_owned)
                        .map(|label| {
                            let n = self.counter(state, &format!("{kind}-number"), None, offset);
                            format!("{label} {n}. ")
                        }),
                };
            }
        } else if !matches!(block.name.as_str(), "admonition" | "section") {
            // `caption` is only a label for an admonition, and a section's is its own
            block.caption = None;
        }
    }

    /// The first pass over the cells of a table: the blocks of the AsciiDoc ones, the
    /// anchors of the others.
    fn prepare_table(
        &self,
        table: &mut model::Table,
        state: &mut Prepare,
        anchors: &mut Vec<(String, Option<String>)>,
    ) {
        for row in table
            .head
            .iter_mut()
            .chain(&mut table.body)
            .chain(&mut table.foot)
        {
            for cell in row {
                match &mut cell.content {
                    model::CellContent::Document(doc) => match doc.nested.clone() {
                        // with its own attributes, and its own section numbers
                        Some(nested) => {
                            let inner = self.nested(&nested.0, &doc.blocks);
                            let ordinals = std::mem::replace(&mut state.ordinals, vec![1]);
                            let parents = std::mem::take(&mut state.parents);
                            inner.prepare_blocks(&mut doc.blocks, state);
                            state.ordinals = ordinals;
                            state.parents = parents;
                        }
                        None => self.prepare_blocks(&mut doc.blocks, state),
                    },
                    model::CellContent::Paragraphs(ps) => {
                        for p in ps.iter() {
                            collect_anchors(p, anchors);
                        }
                    }
                    model::CellContent::Text(t) | model::CellContent::Literal(t) => {
                        collect_anchors(t, anchors)
                    }
                }
            }
        }
    }

    /// The kind of a section and its number (`Parser.initialize_section`, `assign_numeral`,
    /// `Section#sectnum`): `sectname` and, if numbered, `sectnum` (`1.2.`, `I.` for a part) in
    /// its attributes; an appendix gets its caption (`Appendix A: `).
    fn number_section(&self, block: &mut Block, offset: usize, state: &mut Prepare) {
        let book = self.doc_attr("doctype") == Some("book");
        let manpage = self.doc_attr("doctype") == Some("manpage");
        let level = block.level.unwrap_or(1);
        let title = block
            .title
            .as_deref()
            .map(model::plain_text)
            .unwrap_or_default();
        let is_level_style =
            |s: &str| s.len() == 5 && s.starts_with("sect") && s.as_bytes()[4].is_ascii_digit();
        let (sectname, special) = match block.style.as_deref() {
            Some("abstract") if book => ("chapter".to_owned(), false),
            Some(s) if is_level_style(s) => ("section".to_owned(), false),
            Some(s) => (s.to_owned(), true),
            None if book => (
                match level {
                    0 => "part",
                    1 => "chapter",
                    _ => "section",
                }
                .to_owned(),
                false,
            ),
            None if manpage && title.eq_ignore_ascii_case("synopsis") => {
                ("synopsis".to_owned(), true)
            }
            None => ("section".to_owned(), false),
        };
        let sectnums = self.attr_at("sectnums", offset);
        // `true`, or for a chapter of a book with `sectnums=all`, numbered as a chapter
        let numbered: Option<bool> = if special {
            if sectname == "appendix" {
                Some(false)
            } else if sectnums == Some("all") {
                Some(book && level == 1)
            } else {
                None
            }
        } else if sectnums.is_some() && level > 0 {
            // in a special section, a section is numbered if its parent is
            match state.parents.last() {
                Some(parent) if parent.special && !parent.numbered => None,
                _ => Some(false),
            }
        } else if book && level == 0 && self.attr_at("partnums", offset).is_some() {
            Some(false)
        } else {
            None
        };
        block
            .metadata
            .attributes
            .insert("sectname".into(), sectname.clone());
        if special {
            block
                .metadata
                .attributes
                .insert("special".into(), String::new());
        }
        let Some(as_chapter) = numbered else {
            return;
        };
        let numeral = if sectname == "appendix" {
            let letter = self.counter(state, "appendix-number", Some("A"), offset);
            block.caption = Some(match self.attr_at("appendix-caption", offset) {
                Some(caption) => format!("{caption} {letter}: "),
                None => format!("{letter}. "),
            });
            letter.to_string()
        } else if sectname == "chapter" || as_chapter {
            self.counter(state, "chapter-number", Some("1"), offset)
        } else {
            let ordinal = state.ordinals.last().copied().unwrap_or(1);
            if let Some(next) = state.ordinals.last_mut() {
                *next += 1;
            }
            if sectname == "part" {
                int_to_roman(ordinal)
            } else {
                ordinal.to_string()
            }
        };
        let parent = match state.parents.last() {
            Some(parent) if level > 1 => parent.sectnum.as_str(),
            _ => "",
        };
        block
            .metadata
            .attributes
            .insert("sectnum".into(), format!("{parent}{numeral}."));
    }

    /// `Document#counter`: the next value of a counter, from the value of its attribute (as
    /// the counter left it, or as an entry set it since), else from `seed` (1 without one).
    fn counter(
        &self,
        state: &mut Prepare,
        name: &str,
        seed: Option<&str>,
        offset: usize,
    ) -> String {
        let attr = self.attr_at(name, offset).map(str::to_owned);
        let current = match state.counters.get(name) {
            Some((value, seen)) if *seen == attr => Some(value.clone()),
            _ => attr.clone().filter(|v| !v.is_empty()),
        };
        let next = match current {
            Some(value) => asciidocrs_parser::attributes::next_value(&value),
            None => seed.unwrap_or("1").to_owned(),
        };
        state.counters.insert(name.to_owned(), (next.clone(), attr));
        next
    }

    /// `Section.generate_id`: the id of a section from its title (as HTML).
    pub(super) fn generate_id(&self, title: &str, offset: usize, ids: &HashSet<String>) -> String {
        let prefix = self.attr_at("idprefix", offset).unwrap_or("_");
        let (sep, sep_chars): (Option<char>, String) = match self.attr_at("idseparator", offset) {
            Some("") => (None, String::new()),
            Some(sep) => {
                let c = sep.chars().next().unwrap_or('_');
                let chars = if c == '-' || c == '.' {
                    " .-".to_owned()
                } else {
                    format!(" {c}.-")
                };
                (Some(c), chars)
            }
            None => (Some('_'), " _.-".to_owned()),
        };
        let mut id = format!("{prefix}{}", strip_invalid_id_chars(&title.to_lowercase()));
        match sep {
            None => id.retain(|c| c != ' '),
            Some(sep) => {
                // `tr_s`: the separator characters become the separator, runs squeezed
                let mut out = String::with_capacity(id.len());
                let mut last_translated = false;
                for c in id.chars() {
                    if sep_chars.contains(c) {
                        if !(last_translated && out.ends_with(sep)) {
                            out.push(sep);
                        }
                        last_translated = true;
                    } else {
                        out.push(c);
                        last_translated = false;
                    }
                }
                id = out;
                if id.ends_with(sep) {
                    id.pop();
                }
                if prefix.is_empty() && id.starts_with(sep) {
                    id.remove(0);
                }
            }
        }
        if ids.contains(&id) {
            let sep = sep.map(String::from).unwrap_or_default();
            let mut n = 2;
            while ids.contains(&format!("{id}{sep}{n}")) {
                n += 1;
            }
            format!("{id}{sep}{n}")
        } else {
            id
        }
    }
}

/// The state of the first pass.
struct Prepare {
    ids: HashSet<String>,
    /// The next ordinal of a numbered section in each enclosing container
    /// (`@next_section_ordinal`), innermost last.
    ordinals: Vec<usize>,
    /// The enclosing sections, innermost last.
    parents: Vec<ParentSection>,
    /// The counters (`Document#counter`: `appendix-number`, `chapter-number`,
    /// `example-number`...): their value, and the value of their attribute then.
    counters: HashMap<String, (String, Option<String>)>,
}

/// What the numbering of a section needs of the section it is in.
struct ParentSection {
    /// Its number as `Section#sectnum` gives it, even when it has none (`.` then, after its
    /// parent's if it has one).
    sectnum: String,
    /// Whether it is special (`[preface]`...), or in one (`Section#initialize`).
    special: bool,
    numbered: bool,
}

/// `InvalidSectionIdCharsRx` removed: tags, character references, and characters other
/// than word characters, spaces, `-` and `.`.
fn strip_invalid_id_chars(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let chars: Vec<char> = title.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '<'
            && let Some(end) = chars[i + 1..].iter().position(|&c| c == '>')
            && end > 0
        {
            i += end + 2;
            continue;
        }
        if c == '&'
            && let Some(len) = char_ref_len(&chars[i..])
        {
            i += len;
            continue;
        }
        if c == ' ' || c == '-' || c == '.' || c == '_' || c.is_alphanumeric() {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// `Helpers.int_to_roman`: `4` is `IV`.
fn int_to_roman(mut n: usize) -> String {
    const NUMERALS: [(usize, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for (value, numeral) in NUMERALS {
        while n >= value {
            out.push_str(numeral);
            n -= value;
        }
    }
    out
}
