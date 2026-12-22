//! Attribute values, the order of the substitutions, passthroughs in link targets, authors:
//! the expected HTML is Asciidoctor (Ruby)'s.

use asciidocrs_html::{Options, convert};

/// The text of the paragraphs and listings of `src`.
fn text(src: &str) -> Vec<String> {
    let html = convert(src, &Options::default());
    let mut out = Vec::new();
    let mut rest = html.as_str();
    while let Some((open, close, at)) = [("<p>", "</p>"), ("<pre>", "</pre>")]
        .into_iter()
        .filter_map(|(open, close)| Some((open, close, rest.find(open)?)))
        .min_by_key(|t| t.2)
    {
        let start = at + open.len();
        let end = start + rest[start..].find(close).unwrap();
        out.push(rest[start..end].to_owned());
        rest = &rest[end..];
    }
    out
}

fn line(src: &str) -> String {
    text(src).join("|")
}

#[test]
fn link_target_in_a_passthrough() {
    assert_eq!(
        line("link:++https://example.org/?q=[a b]++[the search]"),
        "<a href=\"https://example.org/?q=[a b]\">the search</a>"
    );
    assert_eq!(
        line("link:pass:[My Documents/a[1\\].pdf][Report]"),
        "<a href=\"My Documents/a[1].pdf\">Report</a>"
    );
    // the replacements don't run in it
    assert_eq!(
        line("link:x++a--b(C)++[]"),
        "<a href=\"xa--b(C)\" class=\"bare\">xa--b(C)</a>"
    );
}

#[test]
fn order_of_the_substitutions() {
    let doc = |subs: &str| {
        line(&format!(
            ":star: *s* <k>\n\n[subs=\"{subs}\"]\n----\n{{gt}}{{star}} *b* <i>\n----"
        ))
    };
    assert_eq!(
        doc("+attributes"),
        "&gt;*s* &lt;k&gt; *b* &lt;i&gt;".replacen("&gt;", ">", 1)
    );
    assert_eq!(
        doc("attributes+"),
        "&gt;*s* &amp;lt;k&amp;gt; *b* &lt;i&gt;"
    );
    assert_eq!(
        doc("specialchars,attributes,quotes"),
        "><strong>s</strong> &lt;k&gt; <strong>b</strong> &lt;i&gt;"
    );
    assert_eq!(
        doc("specialchars,quotes,attributes"),
        ">*s* &lt;k&gt; <strong>b</strong> &lt;i&gt;"
    );
    // without the special characters: the value was escaped when it was set
    assert_eq!(
        doc("attributes,quotes"),
        "><strong>s</strong> &lt;k&gt; <strong>b</strong> <i>"
    );
    assert_eq!(
        line(":s: *s*\n\npass:a,q[{s} *b*] pass:q,a[{s} *b*]"),
        "<strong>s</strong> <strong>b</strong> *s* <strong>b</strong>"
    );
    // a callout is looked for in escaped text
    assert_eq!(
        line("[subs=\"callouts,specialchars\"]\n----\na <1>\n----"),
        "a &lt;1&gt;"
    );
}

#[test]
fn macros_in_text_with_a_macro_in_a_value() {
    assert_eq!(
        line(":u: https://u.org[t]\n\n{u} and http://a.org[z]"),
        "<a href=\"https://u.org\">t</a> and <a href=\"http://a.org\">z</a>"
    );
}

#[test]
fn attribute_values() {
    let doc = ":big: pass:q[_big_]\n:bigfoot: {big}foot\n:link: http://a.org[x {big}] <b>\n";
    assert_eq!(
        line(&format!("{doc}\n{{bigfoot}} {{link}}")),
        "<em>big</em>foot <a href=\"http://a.org\">x <em>big</em></a> &lt;b&gt;"
    );
    assert_eq!(
        line(":address: 1 Main Street + \\\nSpringfield\n\n{address}, USA"),
        "1 Main Street<br>\nSpringfield, USA"
    );
}

#[test]
fn indexed_authors() {
    let authors = |header: &str| {
        line(&format!(
            "= T\n{header}\n\n{{authors}}/{{author}}/{{lastname_2}}/{{authorinitials}}/{{authorcount}}"
        ))
    };
    assert_eq!(
        authors(":author_1: Doc Writer"),
        "Doc Writer/Doc Writer/{lastname_2}/DW/1"
    );
    assert_eq!(
        authors(":author_1: Doc Writer\n:author_2: Ann B. Cee"),
        "Doc Writer, Ann B. Cee/Doc Writer/Cee/DW/2"
    );
    // over an author line
    assert_eq!(
        authors("Joe Bloe; Mary_Sue Brown\n:author_3: Zed Zee"),
        "Joe Bloe, Mary Sue Brown, Zed Zee/Joe Bloe/Brown/JB/3"
    );
}

#[test]
fn html_syntax() {
    let rule = |header: &str| {
        let html = convert(&format!("= T\n{header}\n\n'''"), &Options::default());
        html.trim().to_owned()
    };
    // `htmlsyntax` counts when a `backend` entry follows it
    assert_eq!(rule(":htmlsyntax: xml"), "<hr>");
    assert_eq!(rule(":htmlsyntax: xml\n:backend: html5"), "<hr/>");
    assert_eq!(rule(":backend: xhtml5"), "<hr/>");
}

#[test]
fn passthrough_with_attributes() {
    assert_eq!(
        line("[.path]+a*b*+ and [x-]+c+"),
        "<span class=\"path\">a*b*</span> and <code>c</code>"
    );
}

#[test]
fn start_of_an_ordered_list() {
    let start = |src: &str| {
        let html = convert(src, &Options::default());
        let at = html.find(" start=\"").map(|i| i + 8);
        at.map(|i| html[i..].split('"').next().unwrap().to_owned())
    };
    assert_eq!(start("[start=J]\n. a").as_deref(), Some("0"));
    assert_eq!(start("[start=007]\n. a").as_deref(), Some("7"));
    // 1 is as if it weren't there: the marker gives it
    assert_eq!(start("[start=1]\nc. a").as_deref(), Some("3"));
    assert_eq!(start("[start=1]\n. a"), None);
}

#[test]
fn deep_nesting() {
    // Asciidoctor fails there ("stack level too deep")
    let src: String = (1..=500)
        .map(|n| format!("{} x\n", "*".repeat(n)))
        .collect();
    let html = asciidocrs_parser::with_large_stack(|| convert(&src, &Options::default()));
    assert_eq!(html.matches("<ul>").count(), 500);
}
