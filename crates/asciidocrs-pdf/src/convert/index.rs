//! The index (`IndexCatalog`, `convert_index_section`): the index terms of the document, by
//! category (their first letter), each with the pages it is on, in the `[index]` section, in
//! columns.

use std::collections::BTreeMap;

use super::*;

/// An index term met in the document: its terms (primary, secondary, tertiary), what it refers
/// to, and where its block starts (for its page).
#[derive(Debug, Clone)]
pub(super) struct Occurrence {
    pub names: Vec<String>,
    pub see: Option<String>,
    pub see_also: Vec<String>,
    pub at: usize,
}

/// A term of the index: its pages (in the order of the document), what it refers to, and its
/// subterms.
#[derive(Debug, Default)]
struct Term {
    pages: Vec<usize>,
    see: Option<String>,
    see_also: Vec<String>,
    subterms: BTreeMap<SortKey, (String, Term)>,
}

/// How terms sort (`IndexTermGroup#<=>`): ignoring ASCII case (`casecmp`), then as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SortKey(String);

impl Ord for SortKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let fold = |s: &str| {
            s.bytes()
                .map(|b| b.to_ascii_lowercase())
                .collect::<Vec<u8>>()
        };
        fold(&self.0)
            .cmp(&fold(&other.0))
            .then_with(|| self.0.cmp(&other.0))
    }
}

impl PartialOrd for SortKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// The index terms of blocks, in document order, with the block each is in.
pub(super) fn collect(blocks: &[Block], out: &mut Vec<Occurrence>) {
    for block in blocks {
        let at = block.location.map_or(0, |l| l.0);
        if let Some(title) = &block.title {
            inlines(title, at, out);
        }
        match &block.content {
            Content::Inlines(values) => inlines(values, at, out),
            Content::Blocks(children) => collect(children, out),
            Content::Items(items) => {
                for item in items {
                    for term in &item.terms {
                        inlines(term, at, out);
                    }
                    if let Some(principal) = &item.principal {
                        inlines(principal, at, out);
                    }
                    collect(&item.blocks, out);
                }
            }
            Content::Table(table) => {
                for row in table.head.iter().chain(&table.body).chain(&table.foot) {
                    for cell in row {
                        match &cell.content {
                            CellContent::Text(values) | CellContent::Literal(values) => {
                                inlines(values, at, out)
                            }
                            CellContent::Paragraphs(paragraphs) => {
                                for p in paragraphs {
                                    inlines(p, at, out);
                                }
                            }
                            CellContent::Document(_) => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn inlines(values: &[Inline], at: usize, out: &mut Vec<Occurrence>) {
    for value in values {
        match value {
            Inline::IndexTerm {
                inlines: term,
                see,
                see_also,
            } => {
                out.push(Occurrence {
                    names: vec![model::plain_text(term)],
                    see: see.clone(),
                    see_also: see_also.clone(),
                    at,
                });
                inlines(term, at, out);
            }
            Inline::IndexTerms {
                terms,
                see,
                see_also,
            } => out.push(Occurrence {
                names: terms.iter().take(3).cloned().collect(),
                see: see.clone(),
                see_also: see_also.clone(),
                at,
            }),
            Inline::Span { inlines: v, .. }
            | Inline::Ref { inlines: v, .. }
            | Inline::Pass { inlines: v, .. }
            | Inline::Footnote { inlines: v, .. }
            | Inline::Button { inlines: v } => inlines(v, at, out),
            _ => {}
        }
    }
}

/// The category of a term (`init_category`): its first letter, upper case, else `@`.
fn category(term: &str) -> String {
    match term.chars().next() {
        Some(c) if c.is_alphabetic() => c.to_uppercase().collect(),
        _ => "@".to_owned(),
    }
}

impl Layout<'_> {
    /// `convert_index_section`: the categories of the index, sorted, in
    /// `index_columns` (2) columns `index_column_gap` apart.
    pub(super) fn index_section(&mut self) {
        let mut categories: BTreeMap<String, BTreeMap<SortKey, (String, Term)>> = BTreeMap::new();
        let occurrences = self.index.clone();
        for occurrence in &occurrences {
            let Some(first) = occurrence.names.first().filter(|n| !n.is_empty()) else {
                continue;
            };
            let page = self.block_pages.get(&occurrence.at).copied();
            let category = categories.entry(category(first)).or_default();
            let mut terms = category;
            let last = occurrence.names.len() - 1;
            for (k, name) in occurrence.names.iter().enumerate() {
                let entry = terms
                    .entry(SortKey(name.clone()))
                    .or_insert_with(|| (name.clone(), Term::default()));
                if k == last {
                    if let Some(page) = page {
                        entry.1.pages.push(page);
                    }
                    if let Some(see) = &occurrence.see {
                        entry.1.see.get_or_insert_with(|| see.clone());
                    } else {
                        for also in &occurrence.see_also {
                            if !entry.1.see_also.contains(also) {
                                entry.1.see_also.push(also.clone());
                            }
                        }
                    }
                }
                terms = &mut entry.1.subterms;
            }
        }
        let columns = self
            .theme
            .get("index_columns")
            .and_then(Value::as_f64)
            .map_or(2, |n| n as usize)
            .max(1);
        let gap = self.num("index_column_gap").unwrap_or(12.0);
        let (x, width) = (self.x, self.width);
        if columns > 1 {
            let column_width = (width - gap * (columns - 1) as f32) / columns as f32;
            self.column_flow = Some(ColumnFlow {
                count: columns,
                index: 0,
                top: self.y,
                left: x,
                width: column_width,
                gap,
                bottom: self.y,
            });
            self.width = column_width;
        }
        let sequence = self
            .doc_attr("index-pagenum-sequence-style")
            .map(str::to_owned);
        let base = self.base("base", None);
        let term_spacing = self.num("description_list_term_spacing").unwrap_or(3.0);
        let line = self.lay_out(&Rich::plain("A"), &base, f32::MAX).height();
        for (name, terms) in &categories {
            // `bounds.move_past_bottom` unless the category and two lines fit
            if self.y + term_spacing + 2.0 * line > self.bottom() {
                self.next_column();
            }
            let mut category_base = base.clone();
            category_base.align = Alignment::Left;
            let style = self
                .str("description_list_term_font_style")
                .unwrap_or("normal")
                .to_owned();
            category_base.bold = style.contains("bold");
            category_base.italic = style.contains("italic");
            self.text(&Rich::plain(name), &category_base, 0.0);
            self.space(term_spacing);
            for (term_name, term) in terms.values() {
                self.index_term(term_name, term, sequence.as_deref(), &base);
            }
            let margin = self.prose_margin();
            if self.y + margin > self.bottom() {
                self.next_column();
            } else {
                self.y += margin;
            }
        }
        // below the tallest column
        if let Some(flow) = self.column_flow.take() {
            self.y = self.y.max(flow.bottom);
        }
        (self.x, self.width) = (x, width);
    }

    /// `convert_index_term`: the term, its pages (`, 1, 3`; with
    /// `index-pagenum-sequence-style`: `page` once per page, `range` as ranges), else `(see
    /// ...)`, its lines after the first indented twice the description indent, then its
    /// `(see also ...)` and its subterms indented once.
    fn index_term(&mut self, name: &str, term: &Term, sequence: Option<&str>, base: &Base) {
        let mut rich = Rich::plain(name);
        if let Some(see) = &term.see {
            rich.push(&format!(" (see {see})"), None);
        } else {
            let mut pages = term.pages.clone();
            pages.sort_unstable();
            let mut labels: Vec<String> = match sequence {
                Some("page") | Some("range") => {
                    pages.dedup();
                    pages.iter().map(|&p| self.page_label(p)).collect()
                }
                _ => pages.iter().map(|&p| self.page_label(p)).collect(),
            };
            if sequence == Some("range") {
                labels = consolidate_ranges(&labels);
            }
            for label in labels {
                rich.push(&format!(", {label}"), None);
            }
        }
        let indent = self
            .num("description_list_description_indent")
            .unwrap_or(15.0);
        let mut base = base.clone();
        base.align = Alignment::Left;
        self.hanging_text(&rich, &base, indent * 2.0);
        // indented from wherever the term ends (a column further on)
        self.x += indent;
        self.width -= indent;
        if term.see.is_none() {
            let mut also = term.see_also.clone();
            also.sort_by_key(|a| SortKey(a.clone()));
            for also in also {
                self.hanging_text(
                    &Rich::plain(&format!("(see also {also})")),
                    &base,
                    indent * 2.0,
                );
            }
        }
        for (sub_name, sub) in term.subterms.values() {
            self.index_term(sub_name, sub, sequence, &base);
        }
        self.x -= indent;
        self.width += indent;
    }

    /// Text with a hanging indent (`typeset_text` with `hanging_indent`): its first line the
    /// whole width, the others `hang` in.
    fn hanging_text(&mut self, rich: &Rich, base: &Base, hang: f32) {
        let laid = self.lay_out(rich, base, self.width);
        match laid.line_start(1) {
            Some(end) if laid.lines.len() > 1 => {
                let first = Laid {
                    lines: laid.lines[..1].to_vec(),
                    ..laid.clone()
                };
                self.draw_text(&first, self.x);
                let rest = rich_slice(rich, end..rich.text.len());
                let rest = self.lay_out(&rest, base, self.width - hang);
                self.draw_text(&rest, self.x + hang);
            }
            _ => self.draw_text(&laid, self.x),
        }
    }

    /// The next column of a column flow, or the next page (`move_past_bottom`).
    pub(super) fn next_column(&mut self) {
        self.new_page();
    }
}

/// `consolidate_ranges`: consecutive page numbers as a range (`3-5`).
fn consolidate_ranges(labels: &[String]) -> Vec<String> {
    if labels.len() < 2 {
        return labels.to_vec();
    }
    let mut ranges: Vec<(String, Option<String>)> = Vec::new();
    let mut previous: Option<&String> = None;
    for label in labels {
        let consecutive = previous
            .and_then(|p| p.parse::<i64>().ok())
            .zip(label.parse::<i64>().ok())
            .is_some_and(|(p, n)| p + 1 == n);
        match ranges.last_mut() {
            Some(last) if consecutive => last.1 = Some(label.clone()),
            _ => ranges.push((label.clone(), None)),
        }
        previous = Some(label);
    }
    ranges
        .into_iter()
        .map(|(a, b)| b.map_or(a.clone(), |b| format!("{a}-{b}")))
        .collect()
}

/// Columns the content flows into (`column_box`): the next column at the same top, the first
/// column of the next page after the last.
#[derive(Debug, Clone, Copy)]
pub(super) struct ColumnFlow {
    pub count: usize,
    pub index: usize,
    /// Where the columns start on this page.
    pub top: f32,
    pub left: f32,
    pub width: f32,
    pub gap: f32,
    /// How far down the columns went on this page.
    pub bottom: f32,
}
