//! `convert_ulist`, `convert_olist`, `convert_colist` and `convert_dlist`.

use asciidocrs_parser::model::{Block, Content, ListItem};

use super::{Html5, LF, class_attr};

impl Html5<'_> {
    fn list_title(&self, block: &Block) -> Option<String> {
        self.title(block)
            .map(|t| format!("<div class=\"title\">{t}</div>"))
    }

    pub(super) fn items(block: &Block) -> &[ListItem] {
        match &block.content {
            Content::Items(items) => items,
            _ => &[],
        }
    }

    /// The text of an item.
    pub(super) fn item_text(&self, item: &ListItem) -> String {
        let Some(principal) = &item.principal else {
            return String::new();
        };
        let offset = item.location.map_or(0, |l| l.0);
        let on = self.attr_at("hardbreaks-option", offset).is_some()
            || self.attr_at("hardbreaks", offset).is_some();
        let before = self.hardbreaks.replace(on);
        let out = self.inlines(principal);
        self.hardbreaks.set(before);
        out
    }

    pub(super) fn ulist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        let checklist = block.metadata.has_option("checklist");
        let mut div_classes: Vec<String> = [Some("ulist".to_owned()), block.style.clone()]
            .into_iter()
            .flatten()
            .collect();
        if checklist {
            div_classes.insert(1, "checklist".to_owned());
        }
        if let Some(role) = self.role(block) {
            div_classes.push(role);
        }
        let (checked, unchecked, ul_class) = if checklist {
            let (c, u) = if block.metadata.has_option("interactive") {
                (
                    if self.xml {
                        "<input type=\"checkbox\" data-item-complete=\"1\" checked=\"checked\"/> "
                    } else {
                        "<input type=\"checkbox\" data-item-complete=\"1\" checked> "
                    },
                    if self.xml {
                        "<input type=\"checkbox\" data-item-complete=\"0\"/> "
                    } else {
                        "<input type=\"checkbox\" data-item-complete=\"0\"> "
                    },
                )
            } else if self.attr(block, "icons") == Some("font") {
                (
                    "<i class=\"fa fa-check-square-o\"></i> ",
                    "<i class=\"fa fa-square-o\"></i> ",
                )
            } else {
                ("\u{2713} ", "\u{274f} ")
            };
            (c, u, " class=\"checklist\"".to_owned())
        } else {
            ("", "", class_attr(&block.style))
        };
        result.push(format!(
            "<div{} class=\"{}\">",
            Self::id_attr(block),
            div_classes.join(" ")
        ));
        result.extend(self.list_title(block));
        result.push(format!("<ul{ul_class}>"));
        for item in Self::items(block) {
            result.push("<li>".to_owned());
            let marker = if checklist && item.metadata.attr("checkbox").is_some() {
                if item.metadata.attr("checked").is_some() {
                    checked
                } else {
                    unchecked
                }
            } else {
                ""
            };
            result.push(format!("<p>{marker}{}</p>", self.item_text(item)));
            if !item.blocks.is_empty() {
                result.push(self.blocks(&item.blocks));
            }
            result.push("</li>".to_owned());
        }
        result.push("</ul>".to_owned());
        result.push("</div>".to_owned());
        result.join(LF)
    }

    /// The style of an ordered list: its own, or the one its marker implies.
    pub(super) fn olist_style(block: &Block) -> String {
        if let Some(style) = &block.style {
            return style.clone();
        }
        let marker = block.marker.as_deref().unwrap_or("1.");
        const DEPTH: [&str; 5] = [
            "arabic",
            "loweralpha",
            "lowerroman",
            "upperalpha",
            "upperroman",
        ];
        if marker.chars().all(|c| c == '.') {
            return DEPTH[(marker.len().max(1) - 1) % 5].to_owned();
        }
        let body = marker.trim_end_matches(['.', ')']);
        let first = body.chars().next().unwrap_or('1');
        if marker.ends_with(')') {
            if first.is_ascii_uppercase() {
                "upperroman".to_owned()
            } else {
                "lowerroman".to_owned()
            }
        } else if first.is_ascii_digit() {
            "arabic".to_owned()
        } else if first.is_ascii_uppercase() {
            "upperalpha".to_owned()
        } else {
            "loweralpha".to_owned()
        }
    }

    pub(super) fn olist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        let style = Self::olist_style(block);
        let classes: Vec<String> = [
            Some("olist".to_owned()),
            Some(style.clone()),
            self.role(block),
        ]
        .into_iter()
        .flatten()
        .collect();
        result.push(format!(
            "<div{} class=\"{}\">",
            Self::id_attr(block),
            classes.join(" ")
        ));
        result.extend(self.list_title(block));
        let keyword = match style.as_str() {
            "loweralpha" => Some("a"),
            "lowerroman" => Some("i"),
            "upperalpha" => Some("A"),
            "upperroman" => Some("I"),
            _ => None,
        };
        let type_attr = keyword.map_or(String::new(), |k| format!(" type=\"{k}\""));
        let start = block
            .metadata
            .attr("start")
            .map_or(String::new(), |s| format!(" start=\"{s}\""));
        let reversed = if block.metadata.has_option("reversed") {
            &self.boolean("reversed")
        } else {
            ""
        };
        result.push(format!(
            "<ol class=\"{style}\"{type_attr}{start}{reversed}>"
        ));
        for item in Self::items(block) {
            result.push("<li>".to_owned());
            result.push(format!("<p>{}</p>", self.item_text(item)));
            if !item.blocks.is_empty() {
                result.push(self.blocks(&item.blocks));
            }
            result.push("</li>".to_owned());
        }
        result.push("</ol>".to_owned());
        result.push("</div>".to_owned());
        result.join(LF)
    }

    pub(super) fn colist(&self, block: &Block) -> String {
        let slash = self.slash;
        let mut result = Vec::new();
        let classes: Vec<String> = [
            Some("colist".to_owned()),
            Some(block.style.clone().unwrap_or_else(|| "arabic".to_owned())),
            self.role(block),
        ]
        .into_iter()
        .flatten()
        .collect();
        result.push(format!(
            "<div{} class=\"{}\">",
            Self::id_attr(block),
            classes.join(" ")
        ));
        result.extend(self.list_title(block));
        let icons = self.attr(block, "icons");
        let items = Self::items(block);
        let blocks_of = |item: &ListItem| {
            if item.blocks.is_empty() {
                String::new()
            } else {
                format!("\n{}", self.blocks(&item.blocks))
            }
        };
        if let Some(icons) = icons {
            result.push("<table>".to_owned());
            for (k, item) in items.iter().enumerate() {
                let num = k + 1;
                let label = if icons == "font" {
                    format!("<i class=\"conum\" data-value=\"{num}\"></i><b>{num}</b>")
                } else {
                    format!(
                        "<img src=\"{}\" alt=\"{num}\"{slash}>",
                        self.icon_uri(block, &format!("callouts/{num}"))
                    )
                };
                result.push(format!(
                    "<tr>\n<td>{label}</td>\n<td>{}{}</td>\n</tr>",
                    self.item_text(item),
                    blocks_of(item)
                ));
            }
            result.push("</table>".to_owned());
        } else {
            result.push("<ol>".to_owned());
            for item in items {
                result.push(format!(
                    "<li>\n<p>{}</p>{}\n</li>",
                    self.item_text(item),
                    blocks_of(item)
                ));
            }
            result.push("</ol>".to_owned());
        }
        result.push("</div>".to_owned());
        result.join(LF)
    }

    pub(super) fn dlist(&self, block: &Block) -> String {
        let mut result = Vec::new();
        let style = block.style.as_deref();
        let classes: Vec<String> = match style {
            Some("qanda") => vec![
                Some("qlist".to_owned()),
                Some("qanda".to_owned()),
                self.role(block),
            ],
            Some("horizontal") => vec![Some("hdlist".to_owned()), self.role(block)],
            _ => vec![
                Some("dlist".to_owned()),
                style.map(str::to_owned),
                self.role(block),
            ],
        }
        .into_iter()
        .flatten()
        .collect();
        result.push(format!(
            "<div{} class=\"{}\">",
            Self::id_attr(block),
            classes.join(" ")
        ));
        result.extend(self.list_title(block));
        let items = Self::items(block);
        // `dd.text?`: it has text, even if the substitutions leave nothing of it
        let has_text = |item: &ListItem| item.principal.is_some();
        let dd = |result: &mut Vec<String>, item: &ListItem| {
            if has_text(item) {
                result.push(format!("<p>{}</p>", self.item_text(item)));
            }
            if !item.blocks.is_empty() {
                result.push(self.blocks(&item.blocks));
            }
        };
        match style {
            Some("qanda") => {
                result.push("<ol>".to_owned());
                for item in items {
                    result.push("<li>".to_owned());
                    for term in &item.terms {
                        result.push(format!("<p><em>{}</em></p>", self.inlines(term)));
                    }
                    dd(&mut result, item);
                    result.push("</li>".to_owned());
                }
                result.push("</ol>".to_owned());
            }
            Some("horizontal") => {
                result.push("<table>".to_owned());
                let labelwidth = self.attr(block, "labelwidth");
                let itemwidth = self.attr(block, "itemwidth");
                if labelwidth.is_some() || itemwidth.is_some() {
                    result.push("<colgroup>".to_owned());
                    for width in [labelwidth, itemwidth] {
                        let attr = width.map_or(String::new(), |w| {
                            format!(" width=\"{}%\"", w.strip_suffix('%').unwrap_or(w))
                        });
                        result.push(format!("<col{attr}{}>", self.slash));
                    }
                    result.push("</colgroup>".to_owned());
                }
                let strong = if block.metadata.has_option("strong") {
                    " strong"
                } else {
                    ""
                };
                for item in items {
                    result.push("<tr>".to_owned());
                    result.push(format!("<td class=\"hdlist1{strong}\">"));
                    for (k, term) in item.terms.iter().enumerate() {
                        if k > 0 {
                            result.push(format!("<br{}>", self.slash));
                        }
                        result.push(self.inlines(term));
                    }
                    result.push("</td>".to_owned());
                    result.push("<td class=\"hdlist2\">".to_owned());
                    dd(&mut result, item);
                    result.push("</td>".to_owned());
                    result.push("</tr>".to_owned());
                }
                result.push("</table>".to_owned());
            }
            _ => {
                result.push("<dl>".to_owned());
                let dt_class = if style.is_some() {
                    ""
                } else {
                    " class=\"hdlist1\""
                };
                for item in items {
                    for term in &item.terms {
                        result.push(format!("<dt{dt_class}>{}</dt>", self.inlines(term)));
                    }
                    if !has_text(item) && item.blocks.is_empty() {
                        continue;
                    }
                    result.push("<dd>".to_owned());
                    dd(&mut result, item);
                    result.push("</dd>".to_owned());
                }
                result.push("</dl>".to_owned());
            }
        }
        result.push("</div>".to_owned());
        result.join(LF)
    }
}
