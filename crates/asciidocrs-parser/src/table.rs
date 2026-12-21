//! Tables: how Asciidoctor splits the lines of a table into cells and rows
//! (`Parser.parse_table`, `Parser.parse_colspecs`, `Parser.parse_cellspec` and
//! `Table::ParserContext` in `lib/asciidoctor/parser.rb` and `table.rb`).
//!
//! The emulation follows Asciidoctor step by step, quirks included (a cell spec needs a space
//! in front of it, the cells of the first row set the column count only at the end of a line,
//! a row with too many cells is dropped). Besides what Asciidoctor computes, it records where
//! each cell is in the source, so the parser can lay the cells out in the syntax tree.

use std::collections::VecDeque;
use std::ops::Range;

/// A line of the table, as the reader gives it: comment lines are left out.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TableLine<'a> {
    /// The offset of the line in the source.
    pub offset: usize,
    /// The line, without its terminator and trailing whitespace.
    pub text: &'a str,
}

impl<'a> TableLine<'a> {
    fn after(self, i: usize) -> Self {
        Self {
            offset: self.offset + i,
            text: &self.text[i..],
        }
    }

    fn before(self, i: usize) -> Self {
        Self {
            offset: self.offset,
            text: &self.text[..i],
        }
    }
}

/// What the block attributes say about the table.
#[derive(Debug, Clone, Default)]
pub(crate) struct TableOptions {
    pub cols: Option<String>,
    pub format: Option<String>,
    pub separator: Option<String>,
    pub header: bool,
    pub noheader: bool,
    pub footer: bool,
    /// The table is in a nested document (an AsciiDoc cell): its cells are separated by `!`
    /// unless it says otherwise (`ParserContext#initialize`).
    pub nested: bool,
}

/// The format of the table data (`format` attribute, or the first character of the
/// delimiter).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Prefix-separated values: `|` (or `!`) in front of each cell, with cell specs.
    Psv,
    /// Comma-separated values (also `tsv`): RFC 4180 quoting.
    Csv,
    /// Delimiter-separated values: `:` between cells, `\:` escapes it.
    Dsv,
}

/// A column spec of the `cols` attribute.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColumnSpec {
    /// `left`, `center` or `right`.
    pub halign: Option<&'static str>,
    /// `top`, `middle` or `bottom`.
    pub valign: Option<&'static str>,
    /// The relative width; -1 for `~` (autowidth).
    pub width: i64,
    /// The style letter (`a`, `l`, `h`, ...), if it is one Asciidoctor knows.
    pub style: Option<char>,
}

/// A cell spec: what is written in front of the separator of a cell (`2+^.^a|`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CellSpec {
    pub colspan: Option<usize>,
    pub rowspan: Option<usize>,
    pub repeat: Option<usize>,
    pub halign: Option<&'static str>,
    pub valign: Option<&'static str>,
    pub style: Option<char>,
}

/// A cell as written: its separator, spec and text. A repeated cell (`3*|x`) gives several
/// cells of the table.
#[derive(Debug, Clone, Default)]
pub struct SourceCell {
    /// Where the cell starts: its spec, its separator, or for the first cell of a table
    /// that doesn't start with a separator, its text.
    pub start: usize,
    /// The cell spec, if any.
    pub spec_range: Option<Range<usize>>,
    /// The separator: in front of the cell for psv, after it for csv and dsv.
    pub separator: Option<Range<usize>>,
    pub spec: CellSpec,
    /// The text of the cell as Asciidoctor hands it to the cell (escaped separators
    /// unescaped, csv quotes removed), before the cell trims it.
    pub text: String,
}

/// A parsed table.
#[derive(Debug, Clone)]
pub struct Table {
    pub format: Format,
    pub columns: Vec<ColumnSpec>,
    /// Whether the `cols` attribute gives the columns.
    pub explicit_columns: bool,
    pub cells: Vec<SourceCell>,
    /// The rows Asciidoctor keeps, each a list of indexes into `cells` (a repeated cell
    /// shows up more than once). Header and footer rows included.
    pub rows: Vec<Vec<usize>>,
    pub colcount: usize,
    /// Whether the first row is a header (the `header` option, or implicitly: a first line
    /// followed by a blank line).
    pub header: bool,
    /// Whether the last row is a footer.
    pub footer: bool,
}

/// The `TableCellHorzAlignments` of Asciidoctor.
fn halign(c: char) -> Option<&'static str> {
    match c {
        '<' => Some("left"),
        '>' => Some("right"),
        '^' => Some("center"),
        _ => None,
    }
}

/// The `TableCellVertAlignments` of Asciidoctor.
fn valign(c: char) -> Option<&'static str> {
    match c {
        '<' => Some("top"),
        '>' => Some("bottom"),
        '^' => Some("middle"),
        _ => None,
    }
}

/// Whether `c` is a style of `TableCellStyles`.
fn is_style(c: char) -> bool {
    matches!(c, 'd' | 's' | 'e' | 'm' | 'h' | 'l' | 'v' | 'a')
}

/// Matches the alignment part of `ColumnSpecRx` / `CellSpecStartRx` at the start of `s`:
/// `[<^>](?:\.[<^>]?)?|(?:[<^>]?\.)?[<^>]`. Returns its length.
fn alignment(s: &str) -> usize {
    let b = s.as_bytes();
    let is_a = |i: usize| b.get(i).is_some_and(|c| b"<^>".contains(c));
    if is_a(0) {
        if b.get(1) == Some(&b'.') {
            if is_a(2) { 3 } else { 2 }
        } else {
            1
        }
    } else if b.first() == Some(&b'.') && is_a(1) {
        2
    } else {
        0
    }
}

/// Splits an alignment (`<.^`) into its horizontal and vertical parts.
fn alignments(a: &str) -> (Option<&'static str>, Option<&'static str>) {
    let (h, v) = a.split_once('.').unwrap_or((a, ""));
    (
        h.chars().next().and_then(halign),
        v.chars().next().and_then(valign),
    )
}

/// Matches the body of `CellSpecStartRx` / `CellSpecEndRx` against all of `s`:
/// `(?:(\d+(?:\.\d*)?|(?:\d*\.)?\d+)([*+]))?(alignment)?([a-z])?$`.
fn cell_spec_body(s: &str) -> Option<CellSpec> {
    let b = s.as_bytes();
    let mut spec = CellSpec::default();
    let mut i = 0;
    // the span or repeat factor: digits around an optional dot, at least one digit
    let mut j = 0;
    while j < b.len() && b[j].is_ascii_digit() {
        j += 1;
    }
    if b.get(j) == Some(&b'.') {
        j += 1;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
    }
    if j > 0 && s[..j].bytes().any(|c| c.is_ascii_digit()) && matches!(b.get(j), Some(b'*' | b'+'))
    {
        let (col, row) = s[..j].split_once('.').unwrap_or((&s[..j], ""));
        let col = if col.is_empty() { 1 } else { to_usize(col) };
        let row = if row.is_empty() { 1 } else { to_usize(row) };
        if b[j] == b'+' {
            spec.colspan = (col != 1).then_some(col);
            spec.rowspan = (row != 1).then_some(row);
        } else {
            spec.repeat = (col != 1).then_some(col);
        }
        i = j + 1;
    }
    let a = alignment(&s[i..]);
    if a > 0 {
        (spec.halign, spec.valign) = alignments(&s[i..i + a]);
        i += a;
    }
    if let Some(&c) = b.get(i)
        && c.is_ascii_lowercase()
    {
        if is_style(c as char) {
            spec.style = Some(c as char);
        }
        i += 1;
    }
    (i == b.len()).then_some(spec)
}

/// `String#to_i` of a run of digits, saturating.
fn to_usize(digits: &str) -> usize {
    digits.bytes().fold(0usize, |n, d| {
        n.saturating_mul(10).saturating_add(usize::from(d - b'0'))
    })
}

/// `String#to_i`: the integer at the start of `s` (after whitespace, with a sign), else 0.
pub fn ruby_to_i(s: &str) -> i64 {
    let s = s.trim_start();
    let (neg, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let mut n: i64 = 0;
    let mut last_digit = false;
    for c in digits.bytes() {
        if c.is_ascii_digit() {
            n = n.saturating_mul(10).saturating_add(i64::from(c - b'0'));
            last_digit = true;
        } else if c == b'_' && last_digit {
            last_digit = false;
        } else {
            break;
        }
    }
    if neg { -n } else { n }
}

/// `Parser.parse_colspecs`: the column specs of the `cols` attribute.
pub fn parse_colspecs(records: &str) -> Vec<ColumnSpec> {
    let records: String = records.chars().filter(|&c| c != ' ').collect();
    // a single number: that many columns of equal width
    if records.bytes().all(|c| c.is_ascii_digit())
        && !records.is_empty()
        && (records == "0" || !records.starts_with('0'))
    {
        return vec![
            ColumnSpec {
                width: 1,
                ..Default::default()
            };
            to_usize(&records)
        ];
    }
    // nothing (`"".split` is empty in Ruby): no specs, the first row gives the columns
    if records.is_empty() {
        return Vec::new();
    }
    let separator = if records.contains(',') { ',' } else { ';' };
    let mut specs = Vec::new();
    for record in records.split(separator) {
        if record.is_empty() {
            specs.push(ColumnSpec {
                width: 1,
                ..Default::default()
            });
            continue;
        }
        // ColumnSpecRx: ^(?:(\d+)\*)?(alignment)?(\d+%?|~)?([a-z])?$
        let b = record.as_bytes();
        let mut i = 0;
        let mut multiplier = None;
        let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && b.get(digits) == Some(&b'*') {
            multiplier = Some(to_usize(&record[..digits]));
            i = digits + 1;
        }
        let mut spec = ColumnSpec::default();
        let a = alignment(&record[i..]);
        if a > 0 {
            (spec.halign, spec.valign) = alignments(&record[i..i + a]);
            i += a;
        }
        spec.width = 1;
        if b.get(i) == Some(&b'~') {
            spec.width = -1;
            i += 1;
        } else {
            let digits = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
            if digits > 0 {
                spec.width = i64::try_from(to_usize(&record[i..i + digits])).unwrap_or(i64::MAX);
                i += digits;
                if b.get(i) == Some(&b'%') {
                    i += 1;
                }
            }
        }
        if let Some(&c) = b.get(i)
            && c.is_ascii_lowercase()
        {
            if is_style(c as char) {
                spec.style = Some(c as char);
            }
            i += 1;
        }
        if i != b.len() {
            continue;
        }
        match multiplier {
            Some(n) => specs.extend(std::iter::repeat_n(spec, n)),
            None => specs.push(spec),
        }
    }
    specs
}

/// `Parser.parse_cellspec line, :start, delimiter`: the spec in front of the first
/// separator of a line that doesn't start with one. Returns the spec, its range in the line
/// and where the separator is, or `None` when the line continues the open cell.
fn cellspec_start(line: &str, delimiter: &str) -> Option<(CellSpec, Range<usize>, usize)> {
    let at = line.find(delimiter)?;
    let part = &line[..at];
    let body = part.trim_start_matches([' ', '\t']);
    let spec = cell_spec_body(body)?;
    Some((spec, part.len() - body.len()..at, at))
}

/// `Parser.parse_cellspec text` (at the end of the text in front of a separator): the spec,
/// where it starts, and the text without it.
fn cellspec_end(text: &str) -> (CellSpec, Option<usize>, &str) {
    // CellSpecEndRx: the leftmost run of blanks after which the rest is a spec
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if matches!(b[i], b' ' | b'\t') {
            let run_end = i + b[i..]
                .iter()
                .take_while(|c| matches!(c, b' ' | b'\t'))
                .count();
            if let Some(spec) = cell_spec_body(&text[run_end..]) {
                if run_end == b.len() {
                    return (CellSpec::default(), None, text.trim_end());
                }
                return (spec, Some(run_end), &text[..i]);
            }
            i = run_end;
        } else {
            i += 1;
        }
    }
    (CellSpec::default(), None, text)
}

/// `Table::ParserContext#buffer_has_unclosed_quotes?`.
fn has_unclosed_quotes(buffer: &str, append: Option<&str>) -> bool {
    let joined;
    let record = match append {
        Some(a) => {
            joined = format!("{buffer}{a}");
            joined.trim()
        }
        None => buffer.trim(),
    };
    if record == "\"" {
        return true;
    }
    if !record.starts_with('"') {
        return false;
    }
    let trailing = record.ends_with('"');
    if (trailing && record.ends_with("\"\"")) || record.starts_with("\"\"") {
        let r = record.replace("\"\"", "");
        r.starts_with('"') && !r.ends_with('"')
    } else {
        !trailing
    }
}

/// Squeezes runs of `"` to one (`String#squeeze '"'`).
fn squeeze_quotes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c == '"' && out.ends_with('"') {
            continue;
        }
        out.push(c);
    }
    out
}

/// The reader over the table lines (`Reader` with `skip_line_comments`).
struct Reader<'a, 'l> {
    lines: &'l [TableLine<'a>],
    i: usize,
}

impl<'a> Reader<'a, '_> {
    fn read_line(&mut self) -> Option<TableLine<'a>> {
        let l = self.lines.get(self.i).copied();
        self.i += 1;
        l
    }

    fn has_more_lines(&self) -> bool {
        self.i < self.lines.len()
    }

    fn peek_line(&self) -> Option<TableLine<'a>> {
        self.lines.get(self.i).copied()
    }

    /// `Reader#skip_blank_lines`: `None` once at the end.
    fn skip_blank_lines(&mut self) -> Option<usize> {
        let mut n = 0;
        loop {
            match self.peek_line() {
                Some(l) if l.text.is_empty() => {
                    self.i += 1;
                    n += 1;
                }
                Some(_) => return Some(n),
                None => return None,
            }
        }
    }
}

/// `Table::ParserContext`, plus where the cells are in the source.
struct Context {
    format: Format,
    /// -1 until the first row sets it.
    colcount: i64,
    columns: usize,
    buffer: String,
    cellspecs: VecDeque<CellSpec>,
    cell_open: bool,
    active_rowspans: VecDeque<usize>,
    column_visits: usize,
    current_row: Vec<usize>,
    linenum: i64,
    rows: Vec<Vec<usize>>,
    /// The cells as written, and those not closed yet (psv), first to close first.
    cells: Vec<SourceCell>,
    pending: VecDeque<usize>,
    /// The cell the buffer belongs to (csv, dsv).
    owner: Option<usize>,
}

impl Context {
    fn new_cell(&mut self, start: usize) -> usize {
        self.cells.push(SourceCell {
            start,
            ..Default::default()
        });
        self.cells.len() - 1
    }

    /// Appends to the buffer `text` found at `offset` (csv, dsv: the first text after a
    /// cell is closed starts a cell).
    fn append(&mut self, text: &str, offset: usize) {
        if self.format != Format::Psv && self.owner.is_none() {
            self.owner = Some(self.new_cell(offset));
        }
        self.text_before_separator(offset);
        self.buffer.push_str(text);
    }

    /// Text at `offset` in front of the first separator of a psv table: a cell of its own in
    /// the source (Asciidoctor gives it the spec of the next cell and complains).
    fn text_before_separator(&mut self, offset: usize) {
        if self.format == Format::Psv && self.cells.is_empty() {
            let k = self.new_cell(offset);
            self.pending.push_back(k);
        }
    }

    /// `push_cellspec` with the cell it starts (psv).
    fn push_cellspec(
        &mut self,
        spec: CellSpec,
        start: usize,
        spec_range: Option<Range<usize>>,
        sep: Range<usize>,
    ) {
        let k = self.new_cell(start);
        self.cells[k].spec_range = spec_range;
        self.cells[k].separator = Some(sep);
        self.cells[k].spec = spec.clone();
        self.pending.push_back(k);
        self.cellspecs.push_back(spec);
    }

    fn close_open_cell(
        &mut self,
        spec: CellSpec,
        start: usize,
        spec_range: Option<Range<usize>>,
        sep: Range<usize>,
    ) {
        self.push_cellspec(spec, start, spec_range, sep);
        if self.cell_open {
            self.close_cell(true, None);
        }
        self.linenum += 1;
    }

    /// `close_cell`; `separator` is the separator that closes a csv or dsv cell.
    fn close_cell(&mut self, eol: bool, separator: Option<Range<usize>>) {
        let text = std::mem::take(&mut self.buffer);
        let (spec, text, src) = if self.format == Format::Psv {
            let spec = self.cellspecs.pop_front().unwrap_or_default();
            let src = match self.pending.pop_front() {
                Some(k) => k,
                // text in front of the first separator
                None => self.new_cell(self.cells.last().map_or(0, |c| c.start)),
            };
            (spec, text, src)
        } else {
            let mut text = text.trim().to_owned();
            if self.format == Format::Csv && text.contains('"') {
                text = if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
                    squeeze_quotes(text[1..text.len() - 1].trim())
                } else if text == "\"" {
                    String::new()
                } else {
                    squeeze_quotes(&text)
                };
            }
            let src = match self.owner.take() {
                Some(k) => k,
                None => self.new_cell(separator.as_ref().map_or(0, |s| s.start)),
            };
            self.cells[src].separator = separator;
            (CellSpec::default(), text, src)
        };
        self.cells[src].text = text;
        let repeat = spec.repeat.unwrap_or(1);
        for i in 1..=repeat {
            if self.colcount == -1 {
                self.columns += 1;
                if let Some(colspan) = spec.colspan
                    && colspan > 1
                {
                    self.columns += colspan - 1;
                }
            }
            if let Some(rowspan) = spec.rowspan
                && rowspan != 1
            {
                let colspan = spec.colspan.unwrap_or(1);
                for r in 1..rowspan {
                    while self.active_rowspans.len() <= r {
                        self.active_rowspans.push_back(0);
                    }
                    self.active_rowspans[r] += colspan;
                }
            }
            self.column_visits += spec.colspan.unwrap_or(1);
            self.current_row.push(src);
            let status = self.end_of_row();
            if status > -1 && (self.colcount != -1 || self.linenum > 0 || (eol && i == repeat)) {
                self.close_row(status > 0);
            }
        }
        self.cell_open = false;
    }

    fn close_row(&mut self, drop: bool) {
        let row = std::mem::take(&mut self.current_row);
        if !drop {
            self.rows.push(row);
        }
        if self.colcount == -1 {
            self.colcount = i64::try_from(self.column_visits).unwrap_or(i64::MAX);
        }
        self.column_visits = 0;
        self.active_rowspans.pop_front();
        if self.active_rowspans.is_empty() {
            self.active_rowspans.push_back(0);
        }
    }

    fn end_of_row(&self) -> i64 {
        if self.colcount == -1 {
            return 0;
        }
        let visits = self.column_visits + self.active_rowspans[0];
        match i64::try_from(visits)
            .unwrap_or(i64::MAX)
            .cmp(&self.colcount)
        {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }
    }
}

/// `Parser.parse_table`: splits `lines` (the lines between the delimiters, comment lines
/// left out) into cells and rows. `delimiter` is the opening delimiter line.
pub(crate) fn parse(lines: &[TableLine], delimiter: &str, options: &TableOptions) -> Table {
    // the format: the attribute, else the delimiter (`Parser.next_block`)
    let format_attr = options.format.clone().or_else(|| {
        (!delimiter.starts_with(['|', '!'])).then(|| {
            if delimiter.starts_with(',') {
                "csv"
            } else {
                "dsv"
            }
            .to_owned()
        })
    });
    // `ParserContext#initialize`: `!` in a nested document, whatever the delimiter
    let (format, xsv) = match format_attr.as_deref() {
        Some("csv") => (Format::Csv, ","),
        Some("tsv") => (Format::Csv, "\t"),
        Some("dsv") => (Format::Dsv, ":"),
        _ => (Format::Psv, if options.nested { "!" } else { "|" }),
    };
    let delimiter = match options.separator.as_deref() {
        None | Some("") => xsv.to_owned(),
        Some("\\t") => "\t".to_owned(),
        Some(sep) => sep.to_owned(),
    };
    let mut columns = Vec::new();
    let mut explicit_columns = false;
    if let Some(cols) = &options.cols {
        let specs = parse_colspecs(cols);
        if !specs.is_empty() {
            columns = specs;
            explicit_columns = true;
        }
    }
    let mut reader = Reader { lines, i: 0 };
    let skipped = reader.skip_blank_lines().unwrap_or(0);
    let mut header = false;
    let mut implicit_header = false;
    if options.header {
        header = true;
    } else if skipped == 0 && !options.noheader {
        header = true;
        implicit_header = true;
    }
    let mut ctx = Context {
        format,
        colcount: if columns.is_empty() {
            -1
        } else {
            i64::try_from(columns.len()).unwrap_or(i64::MAX)
        },
        columns: 0,
        buffer: String::new(),
        cellspecs: VecDeque::new(),
        cell_open: false,
        active_rowspans: VecDeque::from([0]),
        column_visits: 0,
        current_row: Vec::new(),
        linenum: -1,
        rows: Vec::new(),
        cells: Vec::new(),
        pending: VecDeque::new(),
        owner: None,
    };
    let delim = delimiter.as_str();
    let mut loop_idx: i64 = -1;
    let mut boundary: Option<i64> = None;
    while let Some(read) = reader.read_line() {
        loop_idx += 1;
        let beyond_first = loop_idx > 0;
        let mut line = Some(read);
        if beyond_first && read.text.is_empty() {
            line = None;
            if let Some(b) = &mut boundary {
                *b += 1;
            }
        } else if format == Format::Psv {
            if read.text.starts_with(delim) {
                // `line.slice 1, line.length`: one character, whatever the separator
                let n = read.text.chars().next().map_or(0, char::len_utf8);
                line = Some(read.after(n));
                ctx.close_open_cell(
                    CellSpec::default(),
                    read.offset,
                    None,
                    read.offset..read.offset + n,
                );
                boundary = None;
            } else if let Some((spec, range, at)) = cellspec_start(read.text, delim) {
                let o = read.offset;
                let spec_range = (!range.is_empty()).then(|| o + range.start..o + range.end);
                ctx.close_open_cell(spec, o, spec_range, o + at..o + at + delim.len());
                line = Some(read.after(at + delim.len()));
                boundary = None;
            } else if boundary.is_some_and(|b| b == loop_idx) {
                header = false;
                implicit_header = false;
                boundary = None;
            }
        }
        if !beyond_first && implicit_header {
            if reader.has_more_lines() && reader.peek_line().is_some_and(|l| l.text.is_empty()) {
                boundary = Some(1);
            } else {
                header = false;
                implicit_header = false;
            }
        }
        loop {
            match line.and_then(|l| l.text.find(delim).map(|at| (l, at))) {
                Some((l, at)) => {
                    let pre = l.before(at);
                    let post = l.after(at + delim.len());
                    let sep = l.offset + at..l.offset + at + delim.len();
                    match format {
                        Format::Csv => {
                            if has_unclosed_quotes(&ctx.buffer, Some(pre.text)) {
                                ctx.append(pre.text, pre.offset);
                                ctx.buffer.push_str(delim);
                                if post.text.is_empty() {
                                    break;
                                }
                                line = Some(post);
                                continue;
                            }
                            ctx.append(pre.text, pre.offset);
                        }
                        Format::Dsv | Format::Psv if pre.text.ends_with('\\') => {
                            ctx.append(&pre.text[..pre.text.len() - 1], pre.offset);
                            ctx.buffer.push_str(delim);
                            if post.text.is_empty() {
                                ctx.buffer.push('\n');
                                ctx.cell_open = true;
                                break;
                            }
                            line = Some(post);
                            continue;
                        }
                        Format::Dsv => ctx.append(pre.text, pre.offset),
                        Format::Psv => {
                            ctx.text_before_separator(pre.offset);
                            let (spec, spec_at, text) = cellspec_end(pre.text);
                            let start = spec_at.map_or(sep.start, |s| pre.offset + s);
                            let spec_range = spec_at.map(|s| pre.offset + s..sep.start);
                            ctx.push_cellspec(spec, start, spec_range, sep.clone());
                            ctx.buffer.push_str(text);
                        }
                    }
                    line = (!post.text.is_empty()).then_some(post);
                    let closing = (format != Format::Psv).then_some(sep);
                    ctx.close_cell(false, closing);
                }
                None => {
                    match line {
                        Some(l) => {
                            let text = format!("{}\n", l.text);
                            ctx.append(&text, l.offset);
                        }
                        None => ctx.append("\n", read.offset + read.text.len()),
                    }
                    match format {
                        Format::Csv => {
                            if has_unclosed_quotes(&ctx.buffer, None) {
                                if boundary.is_some() && loop_idx == 0 {
                                    header = false;
                                    implicit_header = false;
                                    boundary = None;
                                }
                                ctx.cell_open = true;
                            } else {
                                ctx.close_cell(true, None);
                            }
                        }
                        Format::Dsv => ctx.close_cell(true, None),
                        Format::Psv => ctx.cell_open = true,
                    }
                    break;
                }
            }
        }
        if ctx.cell_open {
            if !reader.has_more_lines() {
                ctx.close_cell(true, None);
            }
        } else if reader.skip_blank_lines().is_none() {
            break;
        }
    }
    let colcount = if explicit_columns {
        columns.len()
    } else {
        ctx.columns
    };
    if implicit_header {
        header = true;
    }
    let rows = ctx.rows;
    let header = header && !rows.is_empty();
    let footer = options.footer && rows.len() > usize::from(header);
    Table {
        format,
        columns,
        explicit_columns,
        cells: ctx.cells,
        rows,
        colcount,
        header,
        footer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(src: &str, options: &TableOptions) -> Table {
        let mut offset = 0;
        let lines: Vec<TableLine> = src
            .split('\n')
            .map(|text| {
                let l = TableLine { offset, text };
                offset += text.len() + 1;
                l
            })
            .collect();
        parse(&lines, "|===", options)
    }

    #[test]
    fn rows_and_columns() {
        let t = table("|A |B\n\n|c |d", &TableOptions::default());
        assert_eq!((t.colcount, t.rows.len(), t.header), (2, 2, true));
        let t = table("|a 2.2+|b |c\n|d\n|e |f", &TableOptions::default());
        assert_eq!((t.colcount, t.rows.len()), (4, 2));
        let t = table("|a\n|b\n|c", &TableOptions::default());
        assert_eq!((t.colcount, t.rows.len()), (1, 3));
        let cols = TableOptions {
            cols: Some("2*".into()),
            header: true,
            ..Default::default()
        };
        let t = table("|a\n|b\n|c", &cols);
        assert_eq!((t.colcount, t.rows.len(), t.header), (2, 1, true));
    }

    #[test]
    fn cell_specs() {
        assert_eq!(
            cellspec_end("text 2.3+^.>a"),
            (
                CellSpec {
                    colspan: Some(2),
                    rowspan: Some(3),
                    halign: Some("center"),
                    valign: Some("bottom"),
                    style: Some('a'),
                    ..Default::default()
                },
                Some(5),
                "text"
            )
        );
        assert_eq!(cellspec_end("a "), (CellSpec::default(), None, "a"));
        assert_eq!(cellspec_end("2+"), (CellSpec::default(), None, "2+"));
        assert_eq!(cellspec_end("a b c").2, "a b");
        assert_eq!(parse_colspecs("1,2;3").len(), 1);
        assert_eq!(parse_colspecs("3").len(), 3);
        assert_eq!(parse_colspecs("2*,<.^1a").len(), 3);
        assert_eq!(parse_colspecs("x,y").len(), 2);
        assert_eq!(parse_colspecs("x1,y1").len(), 0);
    }

    #[test]
    fn csv() {
        let options = TableOptions {
            format: Some("csv".into()),
            ..Default::default()
        };
        let t = table("a,\"b,c\"\nd,\"e\nf\"", &options);
        assert_eq!((t.colcount, t.rows.len()), (2, 2));
        assert_eq!(t.cells[1].text, "b,c");
        assert_eq!(t.cells[3].text, "e\nf");
    }
}
