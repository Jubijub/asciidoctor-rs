//! The inline nodes (`convert_inline_*`): the text, the spans, the links and cross
//! references, the footnotes and the macros.

use asciidocrs_parser::ast::SpanVariant;
use asciidocrs_parser::model::{self, Inline, RefVariant};

use super::{
    Html5, RefText, TITLE_MARK, class_attr, drop_anchors, escape, escape_attr, escape_into,
    escape_text_into, inline_link_constraint_attrs, quoted_text_attributes,
};

impl Html5<'_> {
    pub(super) fn inlines(&self, inlines: &[Inline]) -> String {
        let mut out = String::new();
        for inline in inlines {
            self.inline(&mut out, inline);
        }
        out
    }

    pub(super) fn inline(&self, out: &mut String, inline: &Inline) {
        let slash = self.slash;
        if self.docbook && !matches!(inline, Inline::Text { .. }) {
            out.push_str(&self.db_inline(inline));
            return;
        }
        if self.epub.is_some() && !matches!(inline, Inline::Text { .. }) {
            out.push_str(&self.ep_inline(inline));
            return;
        }
        match inline {
            // a concealed index term shows nothing
            Inline::IndexTerms { .. } => {}
            Inline::Text { value, raw, .. } => {
                if *raw {
                    out.push_str(&asciidocrs_parser::subs::unmark(value));
                } else if self.unescaped.get() {
                    out.push_str(value);
                } else if self.hardbreaks.get() && value.contains('\n') {
                    for (k, line) in value.split('\n').enumerate() {
                        if k > 0 {
                            let br = self.line_break();
                            if !out.ends_with(br) {
                                out.push_str(br);
                            }
                            out.push('\n');
                        }
                        escape_text_into(out, line);
                    }
                } else if self.verbatim.get() {
                    escape_into(out, value);
                } else {
                    escape_text_into(out, value);
                }
            }
            Inline::Span {
                variant,
                attrlist,
                inlines,
                ..
            } => {
                let text = self.inlines(inlines);
                let (open, close, tag) = match variant {
                    SpanVariant::Strong => ("<strong>", "</strong>", true),
                    SpanVariant::Emphasis => ("<em>", "</em>", true),
                    SpanVariant::Code => ("<code>", "</code>", true),
                    SpanVariant::Mark if attrlist.is_some() => ("", "", false),
                    SpanVariant::Mark => ("<mark>", "</mark>", true),
                    SpanVariant::Superscript => ("<sup>", "</sup>", true),
                    SpanVariant::Subscript => ("<sub>", "</sub>", true),
                    SpanVariant::DoubleQuoted => ("\u{201c}", "\u{201d}", false),
                    SpanVariant::SingleQuoted => ("\u{2018}", "\u{2019}", false),
                };
                let (id, role) = attrlist
                    .as_deref()
                    .map(quoted_text_attributes)
                    .unwrap_or_default();
                let class = class_attr(&role);
                match (id, tag) {
                    (Some(id), true) => out.push_str(&format!(
                        "{} id=\"{id}\"{class}>{text}{close}",
                        &open[..open.len() - 1]
                    )),
                    (Some(id), false) => out.push_str(&format!(
                        "<span id=\"{id}\"{class}>{open}{text}{close}</span>"
                    )),
                    (None, true) if role.is_some() => {
                        out.push_str(&format!("{}{class}>{text}{close}", &open[..open.len() - 1]))
                    }
                    (None, false) if role.is_some() => {
                        out.push_str(&format!("<span{class}>{open}{text}{close}</span>"))
                    }
                    _ => out.push_str(&format!("{open}{text}{close}")),
                }
            }
            Inline::Ref {
                variant: RefVariant::Link,
                target,
                inlines,
                attributes,
                ..
            } => {
                let get = |k: &str| attributes.get(k);
                let mut attrs = String::new();
                if let Some(id) = get("id") {
                    attrs.push_str(&format!(" id=\"{id}\""));
                }
                if let Some(role) = get("role") {
                    attrs.push_str(&format!(" class=\"{role}\""));
                }
                if let Some(title) = get("title") {
                    attrs.push_str(&format!(" title=\"{title}\""));
                }
                attrs.push_str(&inline_link_constraint_attrs(attributes));
                out.push_str(&format!(
                    "<a href=\"{}\"{attrs}>{}</a>",
                    escape_attr(target),
                    self.inlines(inlines)
                ));
            }
            Inline::Ref {
                variant: RefVariant::Xref,
                target,
                inlines,
                xref,
                attributes,
                location,
            } => {
                let style = self.xrefstyle(attributes, *location);
                out.push_str(&self.xref(target, xref.as_ref(), inlines, attributes, style));
            }
            Inline::Pass {
                name,
                monospace,
                inlines,
                location,
            } => {
                let text = self.inlines(inlines);
                let offset = location.map_or(0, |l| l.0);
                let (open, close) = match name.as_deref() {
                    Some("latexmath:") => ("\\(", "\\)"),
                    Some("asciimath:") => ("\\$", "\\$"),
                    Some("stem:") => match self.attr_at("stem", offset) {
                        Some("latexmath" | "latex" | "tex") => ("\\(", "\\)"),
                        _ => ("\\$", "\\$"),
                    },
                    _ if *monospace => ("<code>", "</code>"),
                    _ => ("", ""),
                };
                out.push_str(&format!("{open}{text}{close}"));
            }
            Inline::Footnote {
                id,
                reference,
                unresolved,
                inlines,
                location,
            } => {
                // a footnote converted again (a title in the outline and in its section)
                // keeps its number, as Asciidoctor converts a title once
                if let Some(loc) = location
                    && let Some(html) = self.converted_footnotes.borrow().get(loc)
                {
                    out.push_str(html);
                    return;
                }
                let html = self.footnote(id.as_deref(), *reference, *unresolved, inlines);
                if let Some(loc) = location {
                    self.converted_footnotes
                        .borrow_mut()
                        .insert(*loc, html.clone());
                }
                out.push_str(&html);
            }
            Inline::Image {
                icon,
                target,
                attributes,
                alt,
                ..
            } => out.push_str(&self.inline_image(*icon, target, attributes, alt)),
            Inline::IndexTerm { inlines, .. } => out.push_str(&self.inlines(inlines)),
            Inline::Kbd { keys, .. } => {
                let keys: Vec<String> = keys.iter().map(|k| escape(k)).collect();
                if keys.len() == 1 {
                    out.push_str(&format!("<kbd>{}</kbd>", keys[0]));
                } else {
                    out.push_str(&format!(
                        "<span class=\"keyseq\"><kbd>{}</kbd></span>",
                        keys.join("</kbd>+<kbd>")
                    ));
                }
            }
            Inline::Button { inlines } => out.push_str(&format!(
                "<b class=\"button\">{}</b>",
                self.inlines(inlines)
            )),
            Inline::Menu { items, .. } => out.push_str(&self.menu(items)),
            Inline::Anchor {
                id,
                reftext,
                bibliography,
                ..
            } => {
                out.push_str(&format!("<a id=\"{id}\"></a>"));
                if *bibliography {
                    out.push('[');
                    escape_into(out, reftext.as_ref().unwrap_or(id));
                    out.push(']');
                }
            }
            Inline::Break { .. } => out.push_str(self.line_break()),
            Inline::Callout { number, guard, .. } => {
                let icons = self.doc_attr("icons");
                match icons {
                    Some("font") => out.push_str(&format!(
                        "<i class=\"conum\" data-value=\"{number}\"></i><b>({number})</b>"
                    )),
                    Some(_) => {
                        let dir = self.doc_attr("iconsdir").unwrap_or("./images/icons");
                        let ext = self.doc_attr("icontype").unwrap_or("png");
                        out.push_str(&format!(
                            "<img src=\"{dir}/callouts/{number}.{ext}\" alt=\"{number}\"{slash}>"
                        ))
                    }
                    None if guard == "<!--" => {
                        out.push_str(&format!("&lt;!--<b class=\"conum\">({number})</b>--&gt;"))
                    }
                    None => {
                        escape_into(out, guard);
                        out.push_str(&format!("<b class=\"conum\">({number})</b>"));
                    }
                }
            }
        }
    }

    /// A hard line break.
    pub(super) fn line_break(&self) -> &'static str {
        match (self.docbook, self.xml) {
            (true, _) => "<?asciidoc-br?>",
            (_, true) => "<br/>",
            _ => "<br>",
        }
    }

    /// Whether a document, by its path without extension, is this one, or included in it.
    pub(super) fn is_this_document(&self, path: &str) -> bool {
        self.doc_attr("docname") == Some(path) || self.included.includes(path)
    }

    /// The address of a reference to another document at `path`, and that of its file.
    pub(super) fn xref_file(&self, xref: &model::XrefTarget, path: &str) -> (String, String) {
        let suffix = if xref.src2src {
            self.doc_attr("relfilesuffix")
                .or(self.doc_attr("outfilesuffix"))
                .unwrap_or(".html")
        } else {
            ""
        };
        let file = format!(
            "{}{path}{suffix}",
            self.doc_attr("relfileprefix").unwrap_or_default()
        );
        let href = match &xref.fragment {
            Some(f) => format!("{file}#{f}"),
            None => file.clone(),
        };
        (href, file)
    }

    /// The id a fragment names: itself, or that of the section or block with this title
    /// (`Document#resolve_id`).
    pub(super) fn resolve_fragment(&self, fragment: String) -> String {
        if !self.refs.borrow().contains_key(&fragment)
            && (fragment.contains(' ') || fragment.to_lowercase() != fragment)
            && let Some(id) = self.title_ids.borrow().get(&fragment).cloned()
        {
            id
        } else {
            fragment
        }
    }

    /// A cross reference: its text, or that of its target (`xreftext`), or `[id]`.
    fn xref(
        &self,
        target: &str,
        xref: Option<&model::XrefTarget>,
        inlines: &[Inline],
        attributes: &std::collections::BTreeMap<String, String>,
        style: Option<&str>,
    ) -> String {
        let class = attributes
            .get("role")
            .map_or(String::new(), |r| format!(" class=\"{r}\""));
        let mut fragment = target.to_owned();
        if let Some(x) = xref
            && let Some(path) = &x.path
        {
            if x.src2src && self.is_this_document(path) {
                fragment = x.fragment.clone().unwrap_or_default();
            } else {
                let (href, file) = self.xref_file(x, path);
                let text = if inlines.is_empty() {
                    file
                } else {
                    self.inlines(inlines)
                };
                let constraints = inline_link_constraint_attrs(attributes);
                return format!("<a href=\"{href}\"{class}{constraints}>{text}</a>");
            }
        }
        let fragment = self.resolve_fragment(fragment);
        let fragment = fragment.as_str();
        if fragment.is_empty() {
            // the document itself: its reference text or title (`Document#xreftext`)
            let text = if inlines.is_empty() {
                self.document_xreftext()
                    .unwrap_or_else(|| "[^top]".to_owned())
            } else {
                self.inlines(inlines)
            };
            return format!("<a href=\"#\"{class}>{text}</a>");
        }
        let text = if !inlines.is_empty() {
            self.inlines(inlines)
        } else {
            let reftext = self.refs.borrow().get(fragment).cloned();
            match reftext {
                Some(Some(reftext)) if !self.resolving_xref.get() => {
                    self.resolving_xref.set(true);
                    let text = self.reference_text(reftext, style);
                    self.resolving_xref.set(false);
                    if text.contains("<a") {
                        drop_anchors(&text)
                    } else {
                        text
                    }
                }
                _ => format!("[{fragment}]"),
            }
        };
        format!("<a href=\"#{fragment}\"{class}>{text}</a>")
    }

    /// `xrefstyle`: the attribute of a cross reference, else the document's.
    pub(super) fn xrefstyle<'a>(
        &'a self,
        attributes: &'a std::collections::BTreeMap<String, String>,
        location: Option<model::Loc>,
    ) -> Option<&'a str> {
        attributes
            .get("xrefstyle")
            .map(String::as_str)
            .or_else(|| self.attr_at("xrefstyle", location?.0))
    }

    /// `xreftext`: what a reference with no text of its own shows.
    pub(super) fn reference_text(&self, reftext: RefText, style: Option<&str>) -> String {
        match reftext {
            RefText::Written(text) => escape(&text),
            RefText::Title(title, key, numbering) => {
                let title = self.title_html(&title, key);
                let (Some(style), Some(numbering)) = (style, numbering) else {
                    return title;
                };
                let mark = Inline::Text {
                    value: TITLE_MARK.to_owned(),
                    raw: true,
                    location: None,
                };
                let label = numbering.text(style, vec![mark], |name| {
                    self.doc_attr(name).map(str::to_owned)
                });
                self.inlines(&label).replace(TITLE_MARK, &title)
            }
        }
    }

    /// `Document#xreftext`: its reference text, else its title.
    pub(super) fn document_xreftext(&self) -> Option<String> {
        let header = self.doc_header.as_ref()?;
        match &header.reftext {
            Some(reftext) if !reftext.is_empty() => Some(escape(reftext)),
            _ => (!header.title.is_empty()).then(|| self.inlines(&header.title)),
        }
    }

    fn footnote(
        &self,
        id: Option<&str>,
        reference: bool,
        unresolved: bool,
        inlines: &[Inline],
    ) -> String {
        if unresolved {
            return format!(
                "<sup class=\"footnoteref red\" title=\"Unresolved footnote reference.\">[{}]</sup>",
                escape(id.unwrap_or_default())
            );
        }
        if reference
            && let Some(index) = id.and_then(|id| self.footnote_ids.borrow().get(id).copied())
        {
            return format!(
                "<sup class=\"footnoteref\">[<a class=\"footnote\" href=\"#_footnotedef_{index}\" title=\"View footnote.\">{index}</a>]</sup>"
            );
        }
        let text = self.inlines(inlines);
        let index = self.footnote_number.get() + 1;
        self.footnote_number.set(index);
        self.footnotes
            .borrow_mut()
            .push((index, id.map(str::to_owned), text));
        if let Some(id) = id {
            self.footnote_ids.borrow_mut().insert(id.to_owned(), index);
        }
        let id_attr = id.map_or(String::new(), |id| format!(" id=\"_footnote_{id}\""));
        format!(
            "<sup class=\"footnote\"{id_attr}>[<a id=\"_footnoteref_{index}\" class=\"footnote\" href=\"#_footnotedef_{index}\" title=\"View footnote.\">{index}</a>]</sup>"
        )
    }

    fn menu(&self, items: &[Vec<Inline>]) -> String {
        let caret = if self.doc_attr("icons") == Some("font") {
            "&#160;<i class=\"fa fa-angle-right caret\"></i> "
        } else {
            "&#160;<b class=\"caret\">\u{203a}</b> "
        };
        // each item converted (it may hold a macro, an icon)
        let path: Vec<String> = items.iter().map(|i| self.inlines(i)).collect();
        match path.as_slice() {
            [] => String::new(),
            [menu] => format!("<b class=\"menuref\">{menu}</b>"),
            [menu, item] => format!(
                "<span class=\"menuseq\"><b class=\"menu\">{menu}</b>{caret}<b class=\"menuitem\">{item}</b></span>"
            ),
            [menu, submenus @ .., item] => format!(
                "<span class=\"menuseq\"><b class=\"menu\">{menu}</b>{caret}<b class=\"submenu\">{}</b>{caret}<b class=\"menuitem\">{item}</b></span>",
                submenus.join(&format!("</b>{caret}<b class=\"submenu\">"))
            ),
        }
    }
}
