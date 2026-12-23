//! Tables (`convert_table`): the widths of the columns, the cells, the rows across pages and
//! the borders.

use super::*;

/// The borders of a table: its frame (top, right, bottom, left), its grid (rows, columns) and
/// the line under its header, each a colour (none when transparent) and a width.
struct TableBorders {
    frame: [(Option<Rgb>, f32, LineStyle); 4],
    grid: [(Option<Rgb>, f32, LineStyle); 2],
    head: Option<(Option<Rgb>, f32, LineStyle)>,
    /// Neither a grid nor a frame: only the line under the header.
    none: bool,
}

impl TableBorders {
    /// The borders of a cell starting at row `r` and column `col`, `span` columns wide (top,
    /// right, bottom, left), as prawn-table's settings leave them: the grid, the line under the
    /// header (below its last row and above the first after it), then the frame on the edges
    /// of the table. `None` where nothing is drawn.
    fn cell(
        &self,
        r: usize,
        col: usize,
        span: usize,
        rows: usize,
        cols: usize,
        head_rows: usize,
    ) -> [Option<(Rgb, f32, LineStyle)>; 4] {
        let none = (None, 0.0, LineStyle::Solid);
        let mut sides = if self.none {
            [none; 4]
        } else {
            [self.grid[0], self.grid[1], self.grid[0], self.grid[1]]
        };
        if let Some(head) = self.head
            && head_rows > 0
        {
            if r + 1 == head_rows {
                sides[2] = head;
            }
            if !self.none && r == head_rows && rows > head_rows {
                sides[0] = head;
            }
        }
        if !self.none {
            if r == 0 {
                sides[0] = self.frame[0];
            }
            if col + span >= cols {
                sides[1] = self.frame[1];
            }
            if r + 1 == rows {
                sides[2] = self.frame[2];
            }
            if col == 0 {
                sides[3] = self.frame[3];
            }
        }
        sides.map(|(c, w, style)| c.filter(|_| w > 0.0).map(|c| (c, w, style)))
    }
}

/// A cell of a table laid out in its columns.
struct PlacedCell {
    row: usize,
    /// Where it starts, from the left of the table, and its width.
    x: f32,
    width: f32,
    rowspan: usize,
    body: CellBody,
    valign: &'static str,
    /// `cellbgcolor`.
    bgcolor: Option<Rgb>,
    /// Its first column, and how many it spans.
    col: usize,
    span: usize,
}

/// What a table cell holds, laid out.
enum CellBody {
    /// Its text, the line gap of its font, and how much lower than its content's bottom
    /// it may go when aligned to the middle or bottom.
    Text {
        laid: Laid,
        base_gap: f32,
        slack: f32,
    },
    /// The blocks of an AsciiDoc cell: what they draw from (0, 0), and their height.
    Blocks { ops: Vec<Op>, height: f32 },
}

impl CellBody {
    /// The height the cell's content takes in its row.
    fn height(&self) -> f32 {
        match self {
            // the line gap of the cell's font is in its top padding (`calc_line_metrics`),
            // as well as in Prawn's height of its text (`height + line_gap`)
            CellBody::Text { laid, base_gap, .. } => laid.height() + base_gap,
            CellBody::Blocks { height, .. } => *height,
        }
    }

    /// The height of the content for its vertical alignment: text down to its last
    /// descender.
    fn extent(&self) -> f32 {
        match self {
            CellBody::Text { laid, .. } => laid.lines.split_last().map_or(0.0, |(last, others)| {
                others.iter().map(|l| l.height).sum::<f32>() + last.fit
            }),
            CellBody::Blocks { height, .. } => *height,
        }
    }
}

impl Layout<'_> {
    pub(super) fn table(&mut self, block: &Block) {
        let Content::Table(table) = &block.content else {
            self.block_title(block);
            return;
        };
        let padding = expand_box(self.theme.get("table_cell_padding"), [3.0; 4]);
        let borders = self.table_borders(block, !table.head.is_empty());
        let pcwidth: f32 = block
            .metadata
            .attr("tablepcwidth")
            .and_then(|w| w.parse().ok())
            .unwrap_or(100.0);
        let total = self.width * pcwidth / 100.0;
        let rows: Vec<(&[model::Cell], bool)> = table
            .head
            .iter()
            .map(|r| (r.as_slice(), true))
            .chain(table.body.iter().map(|r| (r.as_slice(), false)))
            .chain(table.foot.iter().map(|r| (r.as_slice(), false)))
            .collect();
        let widths: Vec<f32> = if block.metadata.has_option("autowidth") {
            // Prawn's column widths from the content, in the width given, else as wide as
            // the content (at most the column's)
            let width = (block.metadata.attr("width").is_some()
                || block.metadata.roles.iter().any(|r| r == "stretch"))
            .then_some(total);
            self.natural_columns(&rows, table.columns.len(), padding[1] + padding[3], width)
        } else {
            table
                .columns
                .iter()
                .map(|c| {
                    total
                        * c.pcwidth
                            .parse::<f32>()
                            .unwrap_or(100.0 / table.columns.len() as f32)
                        / 100.0
                })
                .collect()
        };
        // a table narrower than the column is aligned in it (`align`, a role, `table_align`),
        // its caption as wide as it (`table_caption_max_width: fit-content`)
        let table_width: f32 = widths.iter().sum();
        const ALIGNMENTS: [&str; 3] = ["left", "center", "right"];
        let align = block
            .metadata
            .attr("align")
            .filter(|a| ALIGNMENTS.contains(a))
            .or_else(|| {
                block
                    .metadata
                    .roles
                    .iter()
                    .rev()
                    .find(|r| ALIGNMENTS.contains(&r.as_str()))
                    .map(String::as_str)
            })
            .or(self.str("table_align"))
            .unwrap_or("left");
        let offset = match align {
            "center" => (self.width - table_width) / 2.0,
            "right" => self.width - table_width,
            _ => 0.0,
        }
        .max(0.0);
        let (column_x, column_width) = (self.x, self.width);
        self.x += offset;
        self.width = table_width.min(column_width);
        self.block_title(block);
        self.table_rows(block, table, &rows, &widths, padding, &borders);
        (self.x, self.width) = (column_x, column_width);
    }

    /// The cells of a table laid out in their columns, in the order of the rows.
    fn table_cells(
        &mut self,
        rows: &[(&[model::Cell], bool)],
        widths: &[f32],
        padding: [f32; 4],
    ) -> Vec<PlacedCell> {
        let (places, _) = place_cells(rows, widths.len());
        let mut cells = Vec::new();
        for (r, (row, head)) in rows.iter().enumerate() {
            for (cell, &col) in row.iter().zip(&places[r]) {
                let span = cell.colspan.unwrap_or(1);
                let width: f32 = widths[col.min(widths.len())..(col + span).min(widths.len())]
                    .iter()
                    .sum();
                let x: f32 = widths[..col.min(widths.len())].iter().sum();
                let mut base = self.cell_base(cell, *head);
                base.align = match cell.halign {
                    "center" => Alignment::Center,
                    "right" => Alignment::Right,
                    _ => Alignment::Left,
                };
                let rowspan = cell.rowspan.unwrap_or(1).max(1).min(rows.len() - r);
                let body = match &cell.content {
                    // an AsciiDoc cell: its blocks (`Cell::AsciiDoc`)
                    CellContent::Document(doc) => {
                        let (ops, height) = self.cell_blocks(doc, width - padding[1] - padding[3]);
                        CellBody::Blocks { ops, height }
                    }
                    _ => {
                        let rich = self.cell_rich(cell, &base);
                        // a point wider than the cell's content (prawn-table's `FPTolerance`)
                        let laid = text::lay_out_unnormalized(
                            &mut self.fonts,
                            &mut self.lcx,
                            &rich,
                            &base,
                            width - padding[1] - padding[3] + 1.0,
                        );
                        // the line gap of the cell's font, which asciidoctor-pdf puts above
                        // its text (`padding_top`), where the first line's own (a code span's)
                        // isn't
                        let base_gap = self
                            .lay_out(&Rich::plain("x"), &base, f32::MAX)
                            .lines
                            .first()
                            .map_or(0.0, |l| l.gap);
                        // Prawn's text box is a point taller than the content (`FPTolerance`),
                        // and its text starts without the half leading above it
                        let slack = 1.0 - (base.line_height - 1.0) * base.size / 2.0;
                        CellBody::Text {
                            laid,
                            base_gap,
                            slack,
                        }
                    }
                };
                // `cellbgcolor` as the cell leaves it: a `#hex` colour, or `transparent` for the
                // table's background
                let bgcolor = match cell.bgcolor.as_deref() {
                    Some("transparent") => self.color("table_background_color"),
                    Some(c) if c.starts_with('#') => hex_color(&c[1..]),
                    _ => None,
                };
                let span = cell.colspan.unwrap_or(1).max(1);
                cells.push(PlacedCell {
                    row: r,
                    x,
                    width,
                    rowspan,
                    body,
                    valign: cell.valign,
                    bgcolor,
                    col,
                    span,
                });
            }
        }
        cells
    }

    /// The rows of a table in the current column, its columns that wide.
    #[allow(clippy::too_many_arguments)]
    fn table_rows(
        &mut self,
        block: &Block,
        table: &model::Table,
        rows: &[(&[model::Cell], bool)],
        widths: &[f32],
        padding: [f32; 4],
        borders: &TableBorders,
    ) {
        let stripe = self.color("table_body_stripe_background_color");
        // a cell narrower than a character of its text: Prawn can't fit it (`CannotFit`, while
        // it measures the rows), and asciidoctor-pdf leaves the table out
        if self.cannot_fit(rows, widths, padding[1] + padding[3]) {
            eprintln!(
                "asciidocrs-pdf: ERROR: cannot fit contents of table cell into specified column width"
            );
            return;
        }
        let cells = self.table_cells(rows, widths, padding);
        // the height of each row: that of its highest cell, a cell over several rows counting
        // for an even share in each (`Table#row_heights`)
        let mut heights = vec![0.0f32; rows.len()];
        for cell in &cells {
            let share = (cell.body.height() + padding[0] + padding[2]) / cell.rowspan as f32;
            for height in &mut heights[cell.row..cell.row + cell.rowspan] {
                *height = height.max(share);
            }
        }
        let head_rows = table.head.len();
        let head_height: f32 = heights[..head_rows].iter().sum();
        let mut next = 0;
        let mut r = 0;
        let mut repeat_from = None;
        while r < rows.len() {
            let head = rows[r].1;
            // `fits_on_current_page?`: the row with the whole of the cells that start in it
            // and span the rows below (`height_with_span`)
            let height = cells
                .iter()
                .filter(|c| c.row == r)
                .map(|c| heights[r..r + c.rowspan].iter().sum::<f32>())
                .fold(heights[r], f32::max);
            // the header stays with the first row of the body, and is repeated on each page the
            // table goes on to (Prawn's `header: true`)
            let page = self.pages.cursor;
            if r == 0 && head_rows > 0 {
                self.ensure(head_height + heights.get(head_rows).copied().unwrap_or(0.0));
            } else {
                self.ensure(height);
            }
            let fits = head_height + height <= self.bottom() - self.margin[0];
            if r >= head_rows
                && head_rows > 0
                && self.pages.cursor != page
                && repeat_from.is_none()
                && fits
            {
                // draw the header rows again, then this row
                repeat_from = Some((r, next));
                r = 0;
                next = 0;
                continue;
            }
            let top = self.y;
            // `stripes` (or `table-stripes`): none by default
            let body_row = r.saturating_sub(table.head.len());
            let striped = !head
                && match block
                    .metadata
                    .attr("stripes")
                    .or(self.doc_attr("table-stripes"))
                {
                    Some("all") => true,
                    Some("even") => body_row % 2 == 1,
                    Some("odd") => body_row % 2 == 0,
                    _ => false,
                };
            while next < cells.len() && cells[next].row < r {
                next += 1;
            }
            while next < cells.len() && cells[next].row == r {
                let cell = &cells[next];
                next += 1;
                let h: f32 = heights[r..r + cell.rowspan].iter().sum();
                let fill = cell.bgcolor.or(if striped { stripe } else { None });
                let sides =
                    borders.cell(r, cell.col, cell.span, rows.len(), widths.len(), head_rows);
                self.draw_cell(cell, top, h, fill, sides, padding);
            }
            self.y = top + heights[r];
            r += 1;
            if r == head_rows
                && let Some((resume, resume_next)) = repeat_from.take()
            {
                (r, next) = (resume, resume_next);
            }
        }
        self.margin_bottom(self.block_margin());
    }

    /// A cell of a row at `top`, `h` high over the rows it spans: its background, its borders
    /// and its content.
    fn draw_cell(
        &mut self,
        cell: &PlacedCell,
        top: f32,
        h: f32,
        fill: Option<Rgb>,
        sides: [Option<(Rgb, f32, LineStyle)>; 4],
        padding: [f32; 4],
    ) {
        let (x, width) = (self.x + cell.x, cell.width);
        if fill.is_some() {
            self.pages.push(Op::Rect {
                x,
                y: top,
                w: width,
                h,
                fill,
                stroke: None,
                radius: 0.0,
                dash: None,
            });
        }
        // its borders (`Cell#draw_borders`): the left and right ones half a border
        // beyond the corners
        let (top_w, bottom_w) = (sides[0].map_or(0.0, |s| s.1), sides[2].map_or(0.0, |s| s.1));
        let lines = [
            (x, top, x + width, top),
            (
                x + width,
                top - top_w / 2.0,
                x + width,
                top + h + bottom_w / 2.0,
            ),
            (x, top + h, x + width, top + h),
            (x, top - top_w / 2.0, x, top + h + bottom_w / 2.0),
        ];
        for (side, (x1, y1, x2, y2)) in sides.iter().zip(lines) {
            if let Some((color, width, style)) = side {
                self.pages.push(Op::Line {
                    x1,
                    y1,
                    x2,
                    y2,
                    color: *color,
                    width: *width,
                    dash: style.dash(*width),
                });
            }
        }
        // `valign`: the text, down to its last descender, at the top, middle or bottom
        // of the cell
        let slack = match &cell.body {
            CellBody::Text { slack, .. } => *slack,
            CellBody::Blocks { .. } => 0.0,
        };
        let room = h - padding[0] - padding[2] - cell.body.extent() + slack;
        let shift = match cell.valign {
            "bottom" => room,
            "middle" => room / 2.0,
            _ => 0.0,
        }
        .max(0.0);
        // a cell's text is a Prawn text box (`Cell::Text#draw_content`), without the
        // line gap above its first line
        match &cell.body {
            CellBody::Text { laid, base_gap, .. } => {
                let mut y = top + padding[0] + shift - (laid.box_offset() - base_gap);
                for k in 0..laid.lines.len() {
                    self.pages.draw_line(laid, k, x + padding[3], y);
                    y += laid.lines[k].height;
                }
            }
            CellBody::Blocks { ops, .. } => {
                for op in ops {
                    let op = op
                        .clone()
                        .translated(x + padding[3], top + padding[0] + shift);
                    self.pages.push(op);
                }
            }
        }
    }

    /// The borders of a table (`convert_table`): the frame (`table_border_color`, `_width`,
    /// per side), the grid (`table_grid_color`, `_width`, for rows and columns; else the frame's
    /// top and left), the line under the header (`table_head_border_bottom_color`, `_width`;
    /// else the grid's rows', 2.5 times as wide), as `grid` and `frame` (`table-grid`,
    /// `table-frame`) keep them.
    fn table_borders(&self, block: &Block, has_head: bool) -> TableBorders {
        let sides = |key: &str| -> Vec<Value> {
            match self.theme.get(key) {
                Some(Value::Array(items)) => items.clone(),
                Some(v) => vec![v.clone()],
                None => Vec::new(),
            }
        };
        let rect = |values: Vec<Value>| -> [Option<Value>; 4] {
            let v = |k: usize| values.get(k).cloned();
            match values.len() {
                0 => [None, None, None, None],
                1 => [v(0), v(0), v(0), v(0)],
                2 => [v(0), v(1), v(0), v(1)],
                3 => [v(0), v(1), v(2), v(1)],
                _ => [v(0), v(1), v(2), v(3)],
            }
        };
        let axes = |values: Vec<Value>| -> Option<[Option<Value>; 2]> {
            match values.len() {
                0 => None,
                1 => Some([values.first().cloned(), values.first().cloned()]),
                _ => Some([values.first().cloned(), values.get(1).cloned()]),
            }
        };
        let color = |v: &Option<Value>| match v {
            Some(Value::Color(c)) => to_rgb(c),
            Some(Value::Str(s)) => hex_color(s.trim_start_matches('#')),
            _ => None,
        };
        let width = |v: &Option<Value>| v.as_ref().and_then(Value::as_f64).unwrap_or(0.0) as f32;
        // prawn-table draws solid, dashed and dotted lines only
        let style =
            |v: &Option<Value>| match LineStyle::from_name(v.as_ref().and_then(Value::as_str)) {
                LineStyle::Double => LineStyle::Solid,
                style => style,
            };
        let frame_styles = rect(sides("table_border_style")).map(|s| style(&s));
        let grid_styles = axes(sides("table_grid_style"))
            .map_or([frame_styles[0], frame_styles[3]], |a| a.map(|s| style(&s)));
        let frame_colors = rect(sides("table_border_color")).map(|c| color(&c));
        let mut frame_widths = rect(sides("table_border_width")).map(|w| width(&w));
        let grid_colors = axes(sides("table_grid_color"))
            .map_or([frame_colors[0], frame_colors[3]], |a| a.map(|c| color(&c)));
        let mut grid_widths = axes(sides("table_grid_width"))
            .map_or([frame_widths[0], frame_widths[3]], |a| a.map(|w| width(&w)));
        let head = has_head.then(|| {
            (
                self.color("table_head_border_bottom_color")
                    .or(grid_colors[0]),
                self.num("table_head_border_bottom_width")
                    .unwrap_or(grid_widths[0] * 2.5),
                self.str("table_head_border_bottom_style")
                    .map_or(grid_styles[0], |s| style(&Some(Value::Str(s.to_owned())))),
            )
        });
        let grid = block
            .metadata
            .attr("grid")
            .or(self.doc_attr("table-grid"))
            .unwrap_or("all")
            .to_owned();
        match grid.as_str() {
            "all" => {}
            "cols" => grid_widths[0] = 0.0,
            "rows" => grid_widths[1] = 0.0,
            _ => grid_widths = [0.0, 0.0],
        }
        let frame = block
            .metadata
            .attr("frame")
            .or(self.doc_attr("table-frame"))
            .unwrap_or("all")
            .to_owned();
        match frame.as_str() {
            "all" => {}
            "topbot" | "ends" => (frame_widths[1], frame_widths[3]) = (0.0, 0.0),
            "sides" => (frame_widths[0], frame_widths[2]) = (0.0, 0.0),
            _ => frame_widths = [0.0; 4],
        }
        TableBorders {
            frame: std::array::from_fn(|k| (frame_colors[k], frame_widths[k], frame_styles[k])),
            grid: [
                (grid_colors[0], grid_widths[0], grid_styles[0]),
                (grid_colors[1], grid_widths[1], grid_styles[1]),
            ],
            head,
            none: !matches!(grid.as_str(), "all" | "cols" | "rows")
                && !matches!(frame.as_str(), "all" | "topbot" | "ends" | "sides"),
        }
    }

    /// The widths of the columns of an autowidth table, as Prawn works them out
    /// (`ColumnWidthCalculator`, `Table#column_widths`): each column as wide as its widest
    /// cell unwrapped (rows with a cell over several columns aside), at least as wide as an `M`;
    /// shrunk towards those minimums in proportion when the table is wider than `width` (the
    /// column's width by default), stretched towards the column's when `width` is given and
    /// wider.
    fn natural_columns(
        &mut self,
        rows: &[(&[model::Cell], bool)],
        columns: usize,
        padding: f32,
        width: Option<f32>,
    ) -> Vec<f32> {
        let columns = columns.max(rows.iter().map(|(r, _)| r.len()).max().unwrap_or(0));
        let (mut natural, mut minimum) = (vec![0.0f32; columns], vec![0.0f32; columns]);
        let bounds = self.width;
        let (places, spanned) = place_cells(rows, columns);
        // each cell: (row, column, columns spanned, natural width, minimum width)
        let mut measured = Vec::new();
        for (r, (row, head)) in rows.iter().enumerate() {
            for (cell, &col) in row.iter().zip(&places[r]) {
                if col >= columns {
                    continue;
                }
                let mut base = self.cell_base(cell, *head);
                base.align = Alignment::Left;
                let rich = self.cell_rich(cell, &base);
                let laid = self.lay_out(&rich, &base, f32::MAX);
                // Prawn measures the whole text on one line (`width_of`), its line breaks
                // included, but a hard line break (`<br>`) ends a line it measures apart
                // (`styled_width_of`): the widest such line, at most as wide as the column
                let mut content: f32 = 0.0;
                let mut current: f32 = 0.0;
                for line in &laid.lines {
                    current += line.width();
                    let end = line
                        .runs
                        .iter()
                        .flat_map(|r| r.glyphs.iter())
                        .map(|g| g.range.end)
                        .max()
                        .unwrap_or(0);
                    if laid.text[end..].starts_with('\u{2028}') {
                        content = content.max(current);
                        current = 0.0;
                    }
                }
                let content = content.max(current);
                let m = self.width_of("M", &base);
                let span = cell.colspan.unwrap_or(1).max(1).min(columns - col);
                // an AsciiDoc cell is as wide as it may be, and no narrower than its padding
                // (`Cell::AsciiDoc#natural_content_width`)
                let (natural, min) = match cell.content {
                    CellContent::Document(_) => (bounds, padding),
                    _ => (content.min(bounds) + padding, content.min(m) + padding),
                };
                measured.push((r, col, span, natural, min));
            }
        }
        // a row holding part of a cell over several columns or rows (a span dummy)
        let dummy: Vec<bool> = (0..rows.len())
            .map(|r| {
                spanned[r]
                    || measured
                        .iter()
                        .any(|&(mr, _, span, ..)| mr == r && span > 1)
            })
            .collect();
        // `natural_widths`: the rows without span dummies, then the others, in order
        for &(r, col, _, width, _) in &measured {
            if !dummy[r] {
                natural[col] = natural[col].max(width);
            }
        }
        for &(r, col, span, width, _) in &measured {
            if !dummy[r] {
                continue;
            }
            if span == 1 {
                natural[col] = natural[col].max(width);
            } else if width - natural[col..col + span].iter().sum::<f32>() > 0.0001 {
                for n in &mut natural[col..col + span] {
                    *n = width / span as f32;
                }
            }
        }
        for &(_, col, span, _, min) in &measured {
            if span == 1 {
                minimum[col] = minimum[col].max(min);
            }
        }
        let natural_sum: f32 = natural.iter().sum();
        let min_sum: f32 = minimum.iter().sum();
        let width = width.unwrap_or_else(|| natural_sum.min(bounds));
        if width < natural_sum - 0.0001 && natural_sum > min_sum {
            let f = (width - min_sum) / (natural_sum - min_sum);
            natural
                .iter()
                .zip(&minimum)
                .map(|(nat, min)| min + f * (nat - min))
                .collect()
        } else if width > natural_sum + 0.0001 {
            let max_sum = bounds * columns as f32;
            let f = (width - natural_sum) / (max_sum - natural_sum);
            natural.iter().map(|nat| nat + f * (bounds - nat)).collect()
        } else {
            natural
        }
    }

    /// Whether a cell of the table is narrower than one of the characters of its text.
    fn cannot_fit(
        &mut self,
        rows: &[(&[model::Cell], bool)],
        widths: &[f32],
        padding: f32,
    ) -> bool {
        for (row, head) in rows {
            let mut col = 0;
            for cell in row.iter() {
                let span = cell.colspan.unwrap_or(1);
                let width: f32 = widths[col.min(widths.len())..(col + span).min(widths.len())]
                    .iter()
                    .sum::<f32>()
                    - padding;
                col += span;
                // no character is this wide
                if width >= 40.0 {
                    continue;
                }
                let mut base = self.cell_base(cell, *head);
                base.align = Alignment::Left;
                let rich = self.cell_rich(cell, &base);
                if rich.text.trim().is_empty() {
                    continue;
                }
                // a character a line
                let laid = self.lay_out(&rich, &base, 1.0);
                let widest = laid.lines.iter().map(Line::width).fold(0.0, f32::max);
                if widest > width + 0.01 {
                    return true;
                }
            }
        }
        false
    }

    /// The blocks of an AsciiDoc cell laid out in `width`, from (0, 0) on a page as long as
    /// they need: what they draw, and their height. They start as though not at the top of a
    /// page (`conceal_page_top`), and the last of them has no margin below it.
    fn cell_blocks(&mut self, doc: &model::Document, width: f32) -> (Vec<Op>, f32) {
        let scratch = Pages::new(self.pages.width, 1.0e7);
        let saved_pages = std::mem::replace(&mut self.pages, scratch);
        let saved = (self.x, self.y, self.width, self.next_block, self.item_next);
        // the ids in it would point into the scratch page: not kept
        let dests = self.dests.clone();
        // below the top margin, so as not to be at the top of the page
        let start = self.margin[0] + 1.0;
        (self.x, self.y, self.width) = (0.0, start, width);
        self.blocks_in(&doc.blocks, false, None);
        self.dests = dests;
        let height = self.y - start;
        let ops = std::mem::take(&mut self.pages.pages[0].ops)
            .into_iter()
            .map(|op| op.translated(0.0, -start))
            .collect();
        self.pages = saved_pages;
        (self.x, self.y, self.width, self.next_block, self.item_next) = saved;
        (ops, height)
    }

    /// The font of a cell (`convert_table`): the header's in the header and for `h`, italic for
    /// `e`, bold for `s`, the codespan font for `m`, the code font for `l`.
    fn cell_base(&self, cell: &model::Cell, head: bool) -> Base {
        let mut base = self.base("base", None);
        if head || cell.style == Some('h') {
            base.bold = true;
            return base;
        }
        match cell.style {
            Some('e') => base.italic = true,
            Some('s') => base.bold = true,
            Some('m') => {
                if let Some(family) = self.str("codespan_font_family") {
                    base.family = family.to_owned();
                }
                base.size = self.num("codespan_font_size").unwrap_or(base.size);
            }
            Some('l') => {
                if let Some(family) = self
                    .str("code_font_family")
                    .or(self.str("codespan_font_family"))
                {
                    base.family = family.to_owned();
                }
                base.size = self.num("code_font_size").unwrap_or(base.size);
                // its line metrics are taken in `theme_font :code`
                base.line_height = self.num("code_line_height").unwrap_or(base.line_height);
            }
            _ => {}
        }
        base
    }

    fn cell_rich(&mut self, cell: &model::Cell, base: &Base) -> Rich {
        // a cell of one paragraph is normalized as prose (`inline_format: [normalize: true]`),
        // one of several (a double line feed in its text) isn't (`inline_format: true`)
        let several = match &cell.content {
            CellContent::Paragraphs(paragraphs) => paragraphs.len() > 1,
            CellContent::Document(_) | CellContent::Literal(_) => true,
            CellContent::Text(_) => false,
        };
        let outer = std::mem::replace(&mut self.unnormalized, several);
        let rich = self.cell_rich_in(cell, base);
        self.unnormalized = outer;
        let rich = match cell.content {
            CellContent::Literal(_) => rich,
            _ => self.hyphenate(rich),
        };
        // `guard_indentation` of the cell's text
        expand_tabs(&rich)
    }

    /// The text of a cell (the paragraphs of an AsciiDoc cell, as text).
    fn cell_rich_in(&mut self, cell: &model::Cell, base: &Base) -> Rich {
        let mut rich = Rich::default();
        match &cell.content {
            CellContent::Text(inlines) => {
                let r = self.rich(inlines, base);
                append(&mut rich, &r);
            }
            CellContent::Literal(inlines) => {
                let before = std::mem::replace(&mut self.keep_newlines, true);
                let r = self.rich(inlines, base);
                self.keep_newlines = before;
                append(&mut rich, &r);
            }
            CellContent::Paragraphs(paragraphs) => {
                for (k, p) in paragraphs.iter().enumerate() {
                    if k > 0 {
                        rich.push("\n\n", None);
                    }
                    let r = self.rich(p, base);
                    append(&mut rich, &r);
                }
            }
            CellContent::Document(doc) => {
                for (k, b) in doc.blocks.iter().enumerate() {
                    if k > 0 {
                        rich.push("\n\n", None);
                    }
                    if let Content::Inlines(inlines) = &b.content {
                        let r = self.rich(inlines, base);
                        append(&mut rich, &r);
                    }
                }
            }
        }
        rich
    }
}

/// The column of each cell of the rows of a table, a cell going in the first column that a
/// cell above over several rows doesn't take; and for each row, whether such a cell above
/// reaches into it.
fn place_cells(rows: &[(&[model::Cell], bool)], columns: usize) -> (Vec<Vec<usize>>, Vec<bool>) {
    let mut taken = vec![0usize; columns];
    let mut places = Vec::with_capacity(rows.len());
    let mut spanned = Vec::with_capacity(rows.len());
    for (row, _) in rows {
        spanned.push(taken.iter().any(|&n| n > 0));
        let mut col = 0;
        let mut row_places = Vec::with_capacity(row.len());
        for cell in row.iter() {
            while col < columns && taken[col] > 0 {
                col += 1;
            }
            row_places.push(col);
            let span = cell.colspan.unwrap_or(1).max(1);
            let rowspan = cell.rowspan.unwrap_or(1).max(1);
            for t in taken.iter_mut().skip(col).take(span) {
                *t = rowspan;
            }
            col += span;
        }
        for t in &mut taken {
            *t = t.saturating_sub(1);
        }
        places.push(row_places);
    }
    (places, spanned)
}
