//! `convert_document`: the whole HTML document around the content.

use asciidocrs_parser::model;

use super::{Html5, LF, escape};

/// The default stylesheet (`data/stylesheets/asciidoctor-default.css`), as Asciidoctor reads it.
pub(crate) const DEFAULT_STYLESHEET: &str = include_str!("../../data/asciidoctor-default.css");

const WEBFONTS: &str = "Open+Sans:300,300italic,400,400italic,600,600italic%7CNoto+Serif:400,400italic,700,700italic%7CNoto+Sans+Mono:400,700";

pub(super) fn document(html: &Html5, doc: &model::Document) -> String {
    let attr = |name: &str| html.doc_attr(name);
    let slash = html.slash;
    let br = if html.xml { "<br/>" } else { "<br>" };
    let asset_uri_scheme = match attr("asset-uri-scheme").unwrap_or("https") {
        "" => String::new(),
        scheme => format!("{scheme}:"),
    };
    let max_width =
        attr("max-width").map_or(String::new(), |w| format!(" style=\"max-width: {w};\""));
    let mut result = vec!["<!DOCTYPE html>".to_owned()];
    let lang = if attr("nolang").is_some() {
        String::new()
    } else {
        format!(" lang=\"{}\"", attr("lang").unwrap_or("en"))
    };
    let xmlns = if html.xml {
        " xmlns=\"http://www.w3.org/1999/xhtml\""
    } else {
        ""
    };
    result.push(format!("<html{xmlns}{lang}>"));
    result.push(format!(
        "<head>\n<meta charset=\"{}\"{slash}>\n<meta http-equiv=\"X-UA-Compatible\" content=\"IE=edge\"{slash}>\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\"{slash}>",
        attr("encoding").unwrap_or("UTF-8")
    ));
    let reproducible = attr("reproducible").is_some();
    metadata(html, reproducible, &mut result);
    result.push(format!("<title>{}</title>", doctitle(html, doc)));
    stylesheets(html, &asset_uri_scheme, &mut result);
    // filled once the content is converted: whether a block was highlighted
    let highlighter_head_index = result.len();
    result.push(String::new());
    result.extend(docinfo(html, "head"));
    result.push("</head>".to_owned());
    let sectioned = doc.blocks.iter().any(|b| b.name == "section");
    let doctype = attr("doctype").unwrap_or("article");
    let toc_settings = html.toc_settings();
    let toc_auto = sectioned && toc_settings.as_ref().is_some_and(|(p, _, _)| p == "auto");
    let toc_class = toc_settings.as_ref().and_then(|(_, _, c)| c.clone());
    let mut classes = vec![doctype.to_owned()];
    if toc_auto && let Some(toc_class) = &toc_class {
        classes.push(toc_class.clone());
        let position = toc_settings.as_ref().and_then(|(_, p, _)| p.clone());
        classes.push(format!("toc-{}", position.as_deref().unwrap_or("header")));
    }
    // the role of the document (`role` attribute, or the roles above its title)
    match attr("role") {
        Some(role) => classes.extend(role.split_whitespace().map(str::to_owned)),
        None => {
            if let Some(header) = &doc.header {
                classes.extend(header.roles.iter().cloned());
            }
        }
    }
    let body_id = doc
        .header
        .as_ref()
        .and_then(|h| h.id.as_ref())
        .map_or(String::new(), |id| format!(" id=\"{id}\""));
    result.push(format!("<body{body_id} class=\"{}\">", classes.join(" ")));
    result.extend(docinfo(html, "header"));
    let toc = || html.toc_div(doc, toc_class.as_deref().unwrap_or("toc"));
    if attr("noheader").is_none() {
        result.push(format!("<div id=\"header\"{max_width}>"));
        if doctype == "manpage" {
            let title = doc
                .header
                .as_ref()
                .map_or(String::new(), |h| html.inlines(&h.title));
            result.push(format!("<h1>{title} Manual Page</h1>"));
            if toc_auto {
                result.push(toc());
            }
            if let Some(name) = html.manname_section(doc) {
                result.push(name);
            }
        } else if let Some(header) = &doc.header {
            if attr("notitle").is_none() && !header.title.is_empty() {
                result.push(format!("<h1>{}</h1>", html.inlines(&header.title)));
            }
            let details = header_details(html, header, br);
            if !details.is_empty() {
                result.push("<div class=\"details\">".to_owned());
                result.extend(details);
                result.push("</div>".to_owned());
            }
        }
        if toc_auto && doctype != "manpage" {
            result.push(toc());
        }
        result.push("</div>".to_owned());
    }
    result.push(format!(
        "<div id=\"content\"{max_width}>\n{}\n</div>",
        html.content(doc)
    ));
    if let Some(footnotes) = html.footnotes_section() {
        result.push(footnotes.replacen(
            "<div id=\"footnotes\">",
            &format!("<div id=\"footnotes\"{max_width}>"),
            1,
        ));
    }
    if attr("nofooter").is_none() {
        result.push(format!("<div id=\"footer\"{max_width}>"));
        result.push("<div id=\"footer-text\">".to_owned());
        if let Some(revnumber) = attr("revnumber") {
            result.push(format!(
                "{} {revnumber}{br}",
                attr("version-label").unwrap_or_default()
            ));
        }
        if let (Some(label), Some(datetime), false) =
            (attr("last-update-label"), attr("docdatetime"), reproducible)
        {
            result.push(format!("{label} {datetime}"));
        }
        result.push("</div>".to_owned());
        result.push("</div>".to_owned());
    }
    let cdn = format!("{asset_uri_scheme}//cdnjs.cloudflare.com/ajax/libs");
    if let Some(footer) = html.highlighter_footer(&cdn) {
        result.push(footer);
    }
    match html.highlighter_head(&cdn) {
        Some(head) => result[highlighter_head_index] = head,
        None => {
            result.remove(highlighter_head_index);
        }
    }
    // read once the content is converted, with the attribute entries of the body
    if html.parse.attributes.get("stem", usize::MAX).is_some() {
        result.push(mathjax(html, &asset_uri_scheme));
    }
    result.extend(docinfo(html, "footer"));
    result.push("</body>".to_owned());
    result.push("</html>".to_owned());
    result.join(LF)
}

/// The `<meta>` elements and the icon of the `<head>`.
fn metadata(html: &Html5, reproducible: bool, result: &mut Vec<String>) {
    let attr = |name: &str| html.doc_attr(name);
    let slash = html.slash;
    if !reproducible {
        result.push(format!(
            "<meta name=\"generator\" content=\"Asciidoctor {}\"{slash}>",
            attr("asciidoctor-version").unwrap_or_default()
        ));
    }
    for name in ["app-name", "description", "keywords"] {
        if let Some(value) = attr(name) {
            let meta = if name == "app-name" {
                "application-name"
            } else {
                name
            };
            result.push(format!(
                "<meta name=\"{meta}\" content=\"{}\"{slash}>",
                escape(value)
            ));
        }
    }
    // `authors`, without its tags (`sub_replacements`, `XmlSanitizeRx`)
    if let Some(authors) = attr("authors") {
        let authors = escape(&asciidocrs_parser::subs::replacements(
            authors,
            asciidocrs_parser::subs::Edge::Text,
            asciidocrs_parser::subs::Edge::Text,
        ));
        result.push(format!(
            "<meta name=\"author\" content=\"{authors}\"{slash}>"
        ));
    }
    if let Some(copyright) = attr("copyright") {
        result.push(format!(
            "<meta name=\"copyright\" content=\"{}\"{slash}>",
            escape(copyright)
        ));
    }
    if let Some(favicon) = attr("favicon") {
        let (href, kind) = if favicon.is_empty() {
            ("favicon.ico".to_owned(), "image/x-icon".to_owned())
        } else {
            let kind = match favicon.rsplit_once('.') {
                Some((_, "ico")) | None => "image/x-icon".to_owned(),
                Some((_, ext)) => format!("image/{ext}"),
            };
            (favicon.to_owned(), kind)
        };
        result.push(format!(
            "<link rel=\"icon\" type=\"{kind}\" href=\"{href}\"{slash}>"
        ));
    }
}

/// The stylesheets of the `<head>`: the document's (embedded unless `linkcss`), the web fonts
/// of the default one, and the icon font.
fn stylesheets(html: &Html5, asset_uri_scheme: &str, result: &mut Vec<String>) {
    let attr = |name: &str| html.doc_attr(name);
    let slash = html.slash;
    let linkcss = attr("linkcss").is_some();
    match attr("stylesheet") {
        // unset (`stylesheet!`): none, nor the web fonts it uses
        None => {}
        Some("" | "DEFAULT") => {
            if let Some(webfonts) = attr("webfonts") {
                let family = if webfonts.is_empty() {
                    WEBFONTS
                } else {
                    webfonts
                };
                result.push(format!(
                    "<link rel=\"stylesheet\" href=\"{asset_uri_scheme}//fonts.googleapis.com/css?family={family}\"{slash}>"
                ));
            }
            if linkcss {
                let dir = attr("stylesdir").unwrap_or_default();
                result.push(format!(
                    "<link rel=\"stylesheet\" href=\"{}\"{slash}>",
                    super::web_path("asciidoctor.css", dir)
                ));
            } else {
                result.push(format!(
                    "<style>\n{}\n</style>",
                    DEFAULT_STYLESHEET.trim_end()
                ));
            }
        }
        Some(stylesheet) => {
            let dir = attr("stylesdir").unwrap_or_default();
            let path = super::web_path(stylesheet, dir);
            // embedded unless `linkcss`, read from the document's directory
            let read = (!linkcss)
                .then(|| {
                    let docdir = attr("docdir").unwrap_or(".");
                    std::fs::read_to_string(std::path::Path::new(docdir).join(&path)).ok()
                })
                .flatten();
            if linkcss {
                result.push(format!("<link rel=\"stylesheet\" href=\"{path}\"{slash}>"));
            } else {
                // empty when it can't be read, as Asciidoctor (which warns)
                result.push(format!("<style>\n{}\n</style>", read.unwrap_or_default()));
            }
        }
    }
    if attr("icons") == Some("font") {
        let href = match attr("iconfont-remote") {
            Some(_) => attr("iconfont-cdn").map(str::to_owned).unwrap_or_else(|| {
                format!(
                    "{asset_uri_scheme}//cdnjs.cloudflare.com/ajax/libs/font-awesome/4.7.0/css/font-awesome.min.css"
                )
            }),
            None => super::web_path(
                &format!("{}.css", attr("iconfont-name").unwrap_or("font-awesome")),
                attr("stylesdir").unwrap_or_default(),
            ),
        };
        result.push(format!("<link rel=\"stylesheet\" href=\"{href}\"{slash}>"));
    }
}

/// The lines of the details under the title: the authors, their addresses and the revision.
fn header_details(html: &Html5, header: &model::Header, br: &str) -> Vec<String> {
    let attr = |name: &str| html.doc_attr(name);
    let mut details = Vec::new();
    for (k, author) in header.authors.iter().enumerate() {
        let n = if k > 0 {
            (k + 1).to_string()
        } else {
            String::new()
        };
        details.push(format!(
            "<span id=\"author{n}\" class=\"author\">{}</span>{br}",
            escape(author.name.as_deref().unwrap_or_default())
        ));
        if let Some(email) = &author.email {
            // `sub_macros author.email`: an address or a URL becomes a link
            let link = html.inlines(&model::text(email, html.header_attributes()));
            details.push(format!(
                "<span id=\"email{n}\" class=\"email\">{link}</span>{br}"
            ));
        }
    }
    if let Some(revnumber) = attr("revnumber") {
        details.push(format!(
            "<span id=\"revnumber\">{} {revnumber}{}</span>",
            attr("version-label").unwrap_or_default().to_lowercase(),
            if attr("revdate").is_some() { "," } else { "" }
        ));
    }
    if let Some(revdate) = attr("revdate") {
        details.push(format!("<span id=\"revdate\">{revdate}</span>"));
    }
    if let Some(revremark) = attr("revremark") {
        details.push(format!("{br}<span id=\"revremark\">{revremark}</span>"));
    }
    details
}

/// The scripts that load and configure MathJax.
fn mathjax(html: &Html5, asset_uri_scheme: &str) -> String {
    let eqnums = match html.doc_attr("eqnums").unwrap_or("none") {
        "" => "AMS",
        v => v,
    };
    format!(
        r#"<script type="text/x-mathjax-config">
MathJax.Hub.Config({{
  messageStyle: "none",
  tex2jax: {{
    inlineMath: [["\\(", "\\)"]],
    displayMath: [["\\[", "\\]"]],
    ignoreClass: "nostem|nolatexmath"
  }},
  asciimath2jax: {{
    delimiters: [["\\$", "\\$"]],
    ignoreClass: "nostem|noasciimath"
  }},
  TeX: {{ equationNumbers: {{ autoNumber: "{eqnums}" }} }}
}})
MathJax.Hub.Register.StartupHook("AsciiMath Jax Ready", function () {{
  MathJax.InputJax.AsciiMath.postfilterHooks.Add(function (data, node) {{
    if ((node = data.script.parentNode) && (node = node.parentNode) && node.classList.contains("stemblock")) {{
      data.math.root.display = "block"
    }}
    return data
  }})
}})
</script>
<script src="{asset_uri_scheme}//cdnjs.cloudflare.com/ajax/libs/mathjax/2.7.9/MathJax.js?config=TeX-MML-AM_CHTML"></script>"#
    )
}

/// A title without its tags, its spaces squeezed and stripped (`sanitize: true`).
pub(super) fn sanitize(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut in_tag = false;
    for c in title.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            ' ' if !in_tag && out.ends_with(' ') => {}
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.trim_matches(' ').to_owned()
}

/// `doctitle sanitize: true, use_fallback: true`: the title of the document, or else of its
/// first section, without its tags; or `untitled-label`.
fn doctitle(html: &Html5, doc: &model::Document) -> String {
    // the `title` attribute wins
    if let Some(title) = html.doc_attr("title") {
        return sanitize(title);
    }
    let title = doc
        .header
        .as_ref()
        .map(|h| &h.title)
        .filter(|t| !t.is_empty())
        .or_else(|| {
            doc.blocks
                .iter()
                .find(|b| b.name == "section")
                .and_then(|b| b.title.as_ref())
        });
    match title {
        Some(title) => sanitize(&html.inlines(title)),
        None => html
            .doc_attr("untitled-label")
            .unwrap_or("Untitled")
            .to_owned(),
    }
}

/// `Document#docinfo`: the docinfo files of a location (`head`, `header`, `footer`), below
/// the `secure` mode: the shared one (`docinfo<-location>.html`) and the document's own
/// (`<docname>-docinfo<-location>.html`), as the `docinfo` attribute asks (`shared`,
/// `private`, `shared-<location>`, `private-<location>`; empty for `private`; `docinfo1`,
/// `docinfo2`), from `docinfodir` (else the document's directory), their lines stripped of
/// trailing blanks and their attribute references substituted (`docinfosubs`: only
/// `attributes` is applied, or none).
pub(super) fn docinfo(html: &Html5, location: &str) -> Option<String> {
    let suffix = html.doc_attr("outfilesuffix").unwrap_or(".html");
    docinfo_with_suffix(html, location, suffix)
}

/// The docinfo files of a location, whose names end with `suffix`.
pub(super) fn docinfo_with_suffix(html: &Html5, location: &str, suffix: &str) -> Option<String> {
    let attr = |name: &str| html.doc_attr(name);
    let level: u32 = attr("safe-mode-level")
        .and_then(|l| l.parse().ok())
        .unwrap_or(20);
    if level >= 20 {
        return None;
    }
    let keywords: Vec<String> = match attr("docinfo") {
        Some(v) if !v.is_empty() => v.split(',').map(|k| k.trim().to_owned()).collect(),
        given => {
            if attr("docinfo2").is_some() {
                vec!["private".into(), "shared".into()]
            } else if attr("docinfo1").is_some() {
                vec!["shared".into()]
            } else if given.is_some() {
                vec!["private".into()]
            } else {
                return None;
            }
        }
    };
    let has = |k: &str| keywords.iter().any(|w| w == k);
    let qualifier = if location == "head" {
        String::new()
    } else {
        format!("-{location}")
    };
    let file = format!("docinfo{qualifier}{suffix}");
    let dir = std::path::Path::new(attr("docdir").unwrap_or("."))
        .join(attr("docinfodir").unwrap_or_default());
    // `resolve_docinfo_subs`: the attributes by default
    let subs = attr("docinfosubs");
    let read = |name: &str| -> Option<String> {
        let text = std::fs::read_to_string(dir.join(name)).ok()?;
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
        let text = text
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n");
        Some(match subs {
            None => html.header_attributes().substitute(&text),
            Some(spec) if spec.split(',').map(str::trim).eq(["attributes"]) => {
                html.header_attributes().substitute(&text)
            }
            Some(spec) => with_subs(html, &text, spec),
        })
    };
    let mut content = Vec::new();
    if has("shared") || has(&format!("shared-{location}")) {
        content.extend(read(&file));
    }
    if let Some(docname) = attr("docname").filter(|d| !d.is_empty())
        && (has("private") || has(&format!("private-{location}")))
    {
        content.extend(read(&format!("{docname}-{file}")));
    }
    (!content.is_empty()).then(|| content.join("\n"))
}

/// `text` with the substitutions `spec` names (`apply_subs`): converted as the content of a
/// passthrough block with these `subs`, which gives its content with them applied, in the
/// attributes the header leaves.
fn with_subs(html: &Html5, text: &str, spec: &str) -> String {
    // a delimiter longer than any line of `+` in the text
    let longest = text
        .lines()
        .filter(|l| !l.is_empty() && l.chars().all(|c| c == '+'))
        .map(str::len)
        .max()
        .unwrap_or(0);
    let delimiter = "+".repeat(longest.max(3) + 1);
    let src = format!("[subs=\"{spec}\"]\n{delimiter}\n{text}\n{delimiter}\n");
    let parse = asciidocrs_parser::parse_document(&src, html.header_attributes());
    super::convert(&parse, false)
}
