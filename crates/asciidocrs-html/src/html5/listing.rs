//! `convert_listing`: listings and source blocks, and what their syntax highlighter needs in
//! the document.

use asciidocrs_parser::model::{Block, Content, Inline};

use super::{Html5, LF, ruby_to_i};

impl Html5<'_> {
    /// Whether a listing is a source block: `[source]`, fenced code, or a `----` block with
    /// no style when `source-language` is set (`Parser.next_block`).
    pub(super) fn is_source(&self, block: &Block) -> bool {
        match block.style.as_deref() {
            Some("source") => true,
            None => {
                block.metadata.attr("$2").is_some()
                    || (block
                        .delimiter
                        .as_deref()
                        .is_some_and(|d| d.starts_with('-'))
                        && self.default_source_language(block).is_some())
            }
            _ => false,
        }
    }

    pub(super) fn listing(&self, block: &Block) -> String {
        let nowrap = block.metadata.has_option("nowrap") || self.attr(block, "prewrap").is_none();
        let source = self.is_source(block);
        let lang = source.then(|| self.source_language(block)).flatten();
        let highlighted = source
            .then(|| self.doc_attr("source-highlighter"))
            .flatten()
            .and_then(|name| self.syntax_highlighted(block, name, lang, nowrap));
        let pre = highlighted.unwrap_or_else(|| {
            let content = self.block_content(block);
            if source {
                let lang_attr = lang.map_or(String::new(), |l| {
                    format!(" class=\"language-{l}\" data-lang=\"{l}\"")
                });
                format!(
                    "<pre class=\"highlight{}\"><code{lang_attr}>{content}</code></pre>",
                    if nowrap { " nowrap" } else { "" }
                )
            } else {
                format!(
                    "<pre{}>{content}</pre>",
                    if nowrap { " class=\"nowrap\"" } else { "" }
                )
            }
        });
        let role = self.role(block).map_or(String::new(), |r| format!(" {r}"));
        format!(
            "<div{} class=\"listingblock{role}\">\n{}<div class=\"content\">\n{pre}\n</div>\n</div>",
            Self::id_attr(block),
            self.title_div(self.captioned_title(block)),
        )
    }

    /// `source-language`, which in compat mode `language` gives (`save_attributes`).
    fn default_source_language<'a>(&'a self, block: &'a Block) -> Option<&'a str> {
        self.attr(block, "source-language").or_else(|| {
            self.doc_attr("compat-mode")
                .and_then(|_| self.doc_attr("language"))
        })
    }

    /// The `<pre>` of a source block with a syntax highlighter (`SyntaxHighlighter#format`), or
    /// `None` for a highlighter Asciidoctor doesn't know, which leaves the default markup.
    /// `rouge`, `coderay` and `pygments` give the markup of their adapter without highlighting,
    /// as Asciidoctor does without their gem; `shiki` (or `giallo`) highlights with giallo.
    pub(super) fn syntax_highlighted(
        &self,
        block: &Block,
        name: &str,
        lang: Option<&str>,
        nowrap: bool,
    ) -> Option<String> {
        let nowrap_class = if nowrap { " nowrap" } else { "" };
        let data_lang = lang.map_or(String::new(), |l| format!(" data-lang=\"{l}\""));
        let base = |pre_class: &str, content: String| {
            format!(
                "<pre class=\"{pre_class} highlight{nowrap_class}\"><code{data_lang}>{content}</code></pre>"
            )
        };
        Some(match name {
            "highlightjs" | "highlight.js" => {
                let mut class = format!("highlightjs highlight{nowrap_class}");
                if block.metadata.has_option("nohighlight") {
                    class = class.replacen(" highlight", "", 1);
                }
                format!(
                    "<pre class=\"{class}\"><code class=\"language-{} hljs\"{data_lang}>{}</code></pre>",
                    lang.unwrap_or("none"),
                    self.block_content(block)
                )
            }
            "prettify" => {
                let mut class = format!("prettyprint highlight{nowrap_class}");
                if block.metadata.has_option("linenums") {
                    match block.metadata.attr("start") {
                        Some(start) => class.push_str(&format!(" linenums:{start}")),
                        None => class.push_str(" linenums"),
                    }
                }
                format!(
                    "<pre class=\"{class}\"><code{data_lang}>{}</code></pre>",
                    self.block_content(block)
                )
            }
            "html-pipeline" => format!(
                "<pre{}><code>{}</code></pre>",
                lang.map_or(String::new(), |l| format!(" lang=\"{l}\"")),
                self.block_content(block)
            ),
            "rouge" => base("rouge", self.block_content(block)),
            "coderay" => base("CodeRay", self.block_content(block)),
            "pygments" => base("pygments", self.block_content(block)),
            "shiki" | "giallo" => match self.giallo(block, lang) {
                Some((style, content)) => format!(
                    "<pre class=\"shiki highlight{nowrap_class}\" style=\"{style}\"><code{data_lang}>{content}</code></pre>"
                ),
                None => base("shiki", self.block_content(block)),
            },
            _ => return None,
        })
    }

    /// A source block highlighted with giallo (`highlight_source`): its callouts taken out,
    /// the code highlighted, then each line with its number, its highlight and its callouts.
    /// Returns the style of the `<pre>` and the content; `None` for text that isn't plain
    /// (other substitutions than the verbatim ones made nodes in it).
    fn giallo(&self, block: &Block, lang: Option<&str>) -> Option<(String, String)> {
        let Content::Inlines(inlines) = &block.content else {
            return None;
        };
        // the lines, and the callouts at the end of each
        let mut lines: Vec<(String, Vec<&Inline>)> = vec![(String::new(), Vec::new())];
        for inline in inlines {
            match inline {
                Inline::Text {
                    value, raw: false, ..
                } => {
                    for (k, part) in value.split('\n').enumerate() {
                        if k > 0 {
                            lines.push((String::new(), Vec::new()));
                        }
                        lines.last_mut()?.0.push_str(part);
                    }
                }
                Inline::Callout { .. } => lines.last_mut()?.1.push(inline),
                _ => return None,
            }
        }
        if self.highlighter.borrow().is_none() {
            *self.highlighter.borrow_mut() = Some(self.load_highlighter());
        }
        let cell = self.highlighter.borrow();
        let (highlighter, themes) = cell.as_ref()?.as_ref()?;
        let code: Vec<&str> = lines.iter().map(|(l, _)| l.as_str()).collect();
        let highlighted = highlighter.highlight(&code.join("\n"), lang, themes)?;
        self.highlighted.set(true);
        let linenums = block.metadata.has_option("linenums");
        let start = block.metadata.attr("start").map_or(1, ruby_to_i).max(1);
        let to_highlight = block.metadata.attr("highlight").map(|spec| {
            crate::highlight::lines_to_highlight(
                spec,
                lines.len(),
                if linenums { start } else { 1 },
            )
        });
        let width = (start + lines.len() as i64 - 1).to_string().len();
        let mut out = Vec::with_capacity(lines.len());
        for (k, ((_, callouts), tokens)) in lines.iter().zip(&highlighted.lines).enumerate() {
            let number = k as i64 + 1;
            let mut line = String::new();
            let is_highlighted = to_highlight.as_ref().is_some_and(|l| l.contains(&number));
            match (&highlighted.highlight_style, is_highlighted) {
                (Some(style), true) => line.push_str(&format!(
                    "<span class=\"line highlighted\" style=\"{style}\">"
                )),
                (None, true) => line.push_str("<span class=\"line highlighted\">"),
                _ => line.push_str("<span class=\"line\">"),
            }
            if linenums {
                line.push_str(&format!(
                    "<span class=\"linenos\">{:>width$}</span>",
                    start + k as i64
                ));
            }
            line.push_str(tokens);
            for (n, callout) in callouts.iter().enumerate() {
                if n > 0 {
                    line.push(' ');
                }
                self.inline(&mut line, callout);
            }
            line.push_str("</span>");
            out.push(line);
        }
        Some((highlighted.pre_style, out.join(LF)))
    }

    /// Loads giallo with the themes and grammars of the document (`Highlighter::for_document`).
    fn load_highlighter(
        &self,
    ) -> Option<(crate::highlight::Highlighter, crate::highlight::Themes)> {
        let (highlighter, themes, warnings) =
            crate::highlight::Highlighter::for_document(|name| self.doc_attr(name))?;
        for warning in warnings {
            eprintln!("asciidocrs: WARNING: {warning}");
        }
        Some((highlighter, themes))
    }

    /// What the syntax highlighter adds to the `<head>` of a document (`docinfo :head`).
    pub(super) fn highlighter_head(&self, cdn: &str) -> Option<String> {
        match self.doc_attr("source-highlighter")? {
            "highlightjs" | "highlight.js" => {
                let base = self
                    .doc_attr("highlightjsdir")
                    .map_or_else(|| format!("{cdn}/highlight.js/9.18.3"), str::to_owned);
                Some(format!(
                    "<link rel=\"stylesheet\" href=\"{base}/styles/{}.min.css\"{}>",
                    self.doc_attr("highlightjs-theme").unwrap_or("github"),
                    self.slash
                ))
            }
            "prettify" => {
                let base = self
                    .doc_attr("prettifydir")
                    .map_or_else(|| format!("{cdn}/prettify/r298"), str::to_owned);
                let theme = self.doc_attr("prettify-theme").unwrap_or("prettify");
                let href = if theme.starts_with("http://") || theme.starts_with("https://") {
                    theme.to_owned()
                } else {
                    format!("{base}/{theme}.min.css")
                };
                Some(format!(
                    "<link rel=\"stylesheet\" href=\"{href}\"{}>",
                    self.slash
                ))
            }
            "shiki" | "giallo" if self.highlighted.get() => Some(format!(
                "<style>\n{}\n</style>",
                self.highlighter_stylesheet()
            )),
            _ => None,
        }
    }

    /// The rules the code highlighted with giallo needs.
    pub(super) fn highlighter_stylesheet(&self) -> String {
        let dark = self
            .highlighter
            .borrow()
            .as_ref()
            .and_then(|h| h.as_ref())
            .is_some_and(|(_, t)| t.dark.is_some());
        let mut css = crate::highlight::STYLESHEET.to_owned();
        if dark {
            css.push('\n');
            css.push_str(crate::highlight::STYLESHEET_DARK);
        }
        css
    }

    /// What the syntax highlighter adds at the end of the `<body>` (`docinfo :footer`).
    pub(super) fn highlighter_footer(&self, cdn: &str) -> Option<String> {
        match self.doc_attr("source-highlighter")? {
            "highlightjs" | "highlight.js" => {
                let base = self
                    .doc_attr("highlightjsdir")
                    .map_or_else(|| format!("{cdn}/highlight.js/9.18.3"), str::to_owned);
                let languages: String = self
                    .doc_attr("highlightjs-languages")
                    .map(|l| {
                        l.split(',')
                            .map(|lang| {
                                format!(
                                    "<script src=\"{base}/languages/{}.min.js\"></script>\n",
                                    lang.trim_start()
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(format!(
                    "<script src=\"{base}/highlight.min.js\"></script>\n{languages}<script>\nif (!hljs.initHighlighting.called) {{\n  hljs.initHighlighting.called = true\n  ;[].slice.call(document.querySelectorAll('pre.highlight > code[data-lang]')).forEach(function (el) {{ hljs.highlightBlock(el) }})\n}}\n</script>"
                ))
            }
            "prettify" => {
                let base = self
                    .doc_attr("prettifydir")
                    .map_or_else(|| format!("{cdn}/prettify/r298"), str::to_owned);
                Some(format!(
                    "<script src=\"{base}/run_prettify.min.js\"></script>"
                ))
            }
            _ => None,
        }
    }

    /// The language of a source block: `[source,lang]`, the `language` attribute, the info
    /// string of a fenced code block, or the `source-language` attribute.
    pub(super) fn source_language<'a>(&'a self, block: &'a Block) -> Option<&'a str> {
        if let Some(fence) = block
            .delimiter
            .as_deref()
            .and_then(|d| d.strip_prefix("```"))
        {
            let lang = fence.split(',').next().unwrap_or_default().trim();
            if !lang.is_empty() {
                return Some(lang);
            }
        }
        block
            .metadata
            .attr("language")
            .or_else(|| block.metadata.attr("$2"))
            .or_else(|| self.default_source_language(block))
    }
}
