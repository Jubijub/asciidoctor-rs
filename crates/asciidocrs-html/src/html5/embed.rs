//! Embeds (`embed::url[]`, or with `embed-links` a paragraph that is only a URL), as
//! [`crate::embed`] resolves them.

use asciidocrs_parser::model::Block;

use super::{Html5, escape};

impl Html5<'_> {
    /// An embed (`embed::url[]`, or with `embed-links` a paragraph that is only a URL), as
    /// [`crate::embed`] resolves it.
    pub(super) fn embed(&self, block: &Block) -> Option<String> {
        use crate::embed::Embed;
        let (start, end) = block.location?;
        let source = self.parse.source.get(start..end)?;
        let (url, attrs) =
            crate::embed::of_paragraph(source, self.doc_attr("embed-links").is_some())?;
        let (want, link_only, list) = crate::embed::options(&attrs);
        let (embed, warning) = if link_only {
            (Embed::Link, None)
        } else {
            self.embeds
                .borrow_mut()
                .get_or_insert_with(|| {
                    crate::embed::resolver(|name| self.doc_attr(name).map(str::to_owned))
                })
                .resolve(&url, want)
        };
        if let Some(warning) = warning {
            eprintln!("asciidocrs: WARNING: {warning}");
        }
        let href = escape(&url);
        let classes = |kind: &str| {
            let mut classes = format!("embedblock {kind}");
            if let Some(role) = self.role(block) {
                classes.push(' ');
                classes.push_str(&role);
            }
            classes
        };
        let title = self.title_div(self.title(block));
        let open = |kind: &str| {
            format!(
                "<div{} class=\"{}\">\n{title}<div class=\"content\">\n",
                Self::id_attr(block),
                classes(kind)
            )
        };
        Some(match embed {
            Embed::Video {
                provider,
                id,
                start,
            } => {
                let mut video = block.clone();
                video.name = "video".to_owned();
                video.target = Some(id);
                let attributes = &mut video.metadata.attributes;
                attributes.insert("poster".to_owned(), provider.to_owned());
                if let Some(start) = start {
                    attributes.entry("start".to_owned()).or_insert(start);
                }
                for key in ["width", "height", "start", "end"] {
                    if let Some(value) = list.get(key) {
                        attributes.insert(key.to_owned(), value.to_owned());
                    }
                }
                self.video(&video)
            }
            Embed::Html { provider, html, .. } => {
                let kind = format!(
                    "embed-{}",
                    provider.replace(|c: char| !c.is_ascii_alphanumeric(), "-")
                );
                format!("{}{}\n</div>\n</div>", open(&kind), html.trim())
            }
            Embed::Photo {
                url: src,
                title: alt,
                width,
                height,
            } => {
                let size = |name: &str, v: Option<String>| {
                    v.map_or(String::new(), |v| format!(" {name}=\"{}\"", escape(&v)))
                };
                format!(
                    "{}<a class=\"image\" href=\"{href}\"><img src=\"{}\" alt=\"{}\"{}{}{}></a>\n</div>\n</div>",
                    open("embed-photo"),
                    escape(&src),
                    escape(alt.as_deref().unwrap_or("")),
                    size("width", width),
                    size("height", height),
                    self.slash
                )
            }
            Embed::Card(mut card) => {
                if let Some(t) = list.get("title") {
                    card.title = Some(t.to_owned());
                }
                if let Some(d) = list.get("description") {
                    card.description = Some(d.to_owned());
                }
                self.embed_card(&card, &href, &open("embed-card"))
            }
            Embed::Link => format!(
                "<div{} class=\"paragraph\">\n{title}<p><a href=\"{href}\" class=\"bare\">{href}</a></p>\n</div>",
                Self::id_attr(block)
            ),
        })
    }

    /// A preview card, after `open` (the start of its block); the first one of the document
    /// comes with the stylesheet of the cards, unless `embed-nocss` is set.
    fn embed_card(&self, card: &crate::embed::Card, href: &str, open: &str) -> String {
        let mut html = String::new();
        if !self.embed_css.replace(true) && self.doc_attr("embed-nocss").is_none() {
            html.push_str(&format!("<style>{}</style>\n", crate::embed::CARD_CSS));
        }
        html.push_str(open);
        html.push_str(&format!("<a class=\"embed-card-link\" href=\"{href}\">"));
        if let Some(image) = &card.image {
            html.push_str(&format!(
                "<img class=\"embed-card-image\" src=\"{}\" alt=\"\" loading=\"lazy\"{}>",
                escape(image),
                self.slash
            ));
        }
        html.push_str("<span class=\"embed-card-text\">");
        for (class, text) in [
            ("embed-card-site", &card.site),
            ("embed-card-title", &card.title),
            ("embed-card-description", &card.description),
        ] {
            if let Some(text) = text {
                html.push_str(&format!("<span class=\"{class}\">{}</span>", escape(text)));
            }
        }
        html.push_str("</span></a>\n</div>\n</div>");
        html
    }
}
