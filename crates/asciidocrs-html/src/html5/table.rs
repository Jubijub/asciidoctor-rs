//! `convert_table`.

use asciidocrs_parser::model::{self, Block, Content};

use super::{Html5, LF};

impl Html5<'_> {
    pub(super) fn table(&self, block: &Block) -> String {
        let Content::Table(table) = &block.content else {
            return String::new();
        };
        let attr = |name: &str, default: &'static str, doc_name: &str| -> String {
            block
                .metadata
                .attr(name)
                .or_else(|| self.attr(block, doc_name))
                .unwrap_or(default)
                .to_owned()
        };
        let mut result = Vec::new();
        let mut frame = attr("frame", "all", "table-frame");
        if frame == "topbot" {
            frame = "ends".to_owned();
        }
        let mut classes = vec![
            "tableblock".to_owned(),
            format!("frame-{frame}"),
            format!("grid-{}", attr("grid", "all", "table-grid")),
        ];
        if let Some(stripes) = block
            .metadata
            .attr("stripes")
            .or_else(|| self.attr(block, "table-stripes"))
        {
            classes.push(format!("stripes-{stripes}"));
        }
        let autowidth = block.metadata.has_option("autowidth");
        let mut width_attribute = String::new();
        if autowidth && block.metadata.attr("width").is_none() {
            classes.push("fit-content".to_owned());
        } else {
            match block.metadata.attr("tablepcwidth") {
                Some("100") | None => classes.push("stretch".to_owned()),
                Some(w) => width_attribute = format!(" width=\"{w}%\""),
            }
        }
        if let Some(float) = block.metadata.attr("float") {
            classes.push(float.to_owned());
        }
        if let Some(role) = self.role(block) {
            classes.push(role);
        }
        result.push(format!(
            "<table{} class=\"{}\"{width_attribute}>",
            Self::id_attr(block),
            classes.join(" ")
        ));
        if let Some(title) = self.captioned_title(block) {
            result.push(format!("<caption class=\"title\">{title}</caption>"));
        }
        let rowcount = table.head.len() + table.body.len() + table.foot.len();
        if rowcount > 0 {
            result.push("<colgroup>".to_owned());
            for column in &table.columns {
                if autowidth || column.autowidth {
                    result.push(format!("<col{}>", self.slash));
                } else {
                    result.push(format!("<col width=\"{}%\"{}>", column.pcwidth, self.slash));
                }
            }
            result.push("</colgroup>".to_owned());
            for (tsec, rows) in [
                ("head", &table.head),
                ("body", &table.body),
                ("foot", &table.foot),
            ] {
                if rows.is_empty() {
                    continue;
                }
                result.push(format!("<t{tsec}>"));
                for row in rows {
                    result.push("<tr>".to_owned());
                    for cell in row {
                        let content = self.cell_content(cell, tsec == "head");
                        let tag = if tsec == "head" || cell.style == Some('h') {
                            "th"
                        } else {
                            "td"
                        };
                        let colspan = cell
                            .colspan
                            .map_or(String::new(), |n| format!(" colspan=\"{n}\""));
                        let rowspan = cell
                            .rowspan
                            .map_or(String::new(), |n| format!(" rowspan=\"{n}\""));
                        let cellbgcolor = cell.bgcolor.as_ref().map_or(String::new(), |c| {
                            format!(" style=\"background-color: {c};\"")
                        });
                        result.push(format!(
                            "<{tag} class=\"tableblock halign-{} valign-{}\"{colspan}{rowspan}{cellbgcolor}>{content}</{tag}>",
                            cell.halign, cell.valign
                        ));
                    }
                    result.push("</tr>".to_owned());
                }
                result.push(format!("</t{tsec}>"));
            }
        }
        result.push("</table>".to_owned());
        result.join(LF)
    }

    /// The content of a cell (`cell.text` in the head, `cell.content` elsewhere).
    fn cell_content(&self, cell: &model::Cell, head: bool) -> String {
        use model::CellContent;
        let quote = |text: String| -> String {
            match cell.style {
                Some('e') => format!("<em>{text}</em>"),
                Some('m') => format!("<code>{text}</code>"),
                Some('s') => format!("<strong>{text}</strong>"),
                _ => text,
            }
        };
        match &cell.content {
            CellContent::Text(text) => {
                let text = self.inlines(text);
                if head {
                    text
                } else if text.is_empty() {
                    String::new()
                } else {
                    format!("<p class=\"tableblock\">{}</p>", quote(text))
                }
            }
            // `@inner_document.convert`: the cell's document, embedded, with its attributes
            CellContent::Document(doc) => {
                let html = match &doc.nested {
                    Some(nested) => self.nested(&nested.0, &doc.blocks).embedded(doc),
                    None => self.blocks(&doc.blocks),
                };
                format!("<div class=\"content\">{html}</div>")
            }
            CellContent::Literal(text) => {
                let text = self.verbatim_inlines(text);
                format!("<div class=\"literal\"><pre>{text}</pre></div>")
            }
            CellContent::Paragraphs(paragraphs) => {
                if head {
                    return paragraphs
                        .iter()
                        .map(|p| self.inlines(p))
                        .collect::<Vec<_>>()
                        .join("\n\n");
                }
                if paragraphs.is_empty() {
                    return String::new();
                }
                let rendered: Vec<String> = paragraphs.iter().map(|p| self.inlines(p)).collect();
                if rendered.len() == 1 && rendered[0].is_empty() {
                    return String::new();
                }
                let paragraphs: Vec<String> = rendered.into_iter().map(quote).collect();
                format!(
                    "<p class=\"tableblock\">{}</p>",
                    paragraphs.join("</p>\n<p class=\"tableblock\">")
                )
            }
        }
    }
}
