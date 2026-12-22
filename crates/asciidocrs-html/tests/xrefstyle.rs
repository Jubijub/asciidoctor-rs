//! `xrefstyle`, and the document title with attributes set below it; the expected HTML is
//! Asciidoctor (Ruby)'s.

use asciidocrs_html::{Options, convert};

const TARGETS: &str = "[#two]\n== Two\n\n[#sub]\n=== Sub\n\n.Fig\n[#fig]\nimage::a.png[]\n\n\
    .List\n[#list]\n* a\n\n[appendix#app]\n== App\n";

/// The references of a book with this `xrefstyle`.
fn references(style: &str, sectnums: &str) -> String {
    let src = format!(
        "= Doc\n:doctype: book\n{sectnums}{style}\n== One\n\n\
         <<two>>|<<sub>>|<<fig>>|<<list>>|<<app>>|xref:two[xrefstyle=short]|<<two,text>>\n\n{TARGETS}"
    );
    let html = convert(&src, &Options::default());
    let start = html.find("<p><a").unwrap() + 3;
    let line = &html[start..start + html[start..].find("</p>").unwrap()];
    line.split('|')
        .map(|a| a[a.find('>').unwrap() + 1..].trim_end_matches("</a>"))
        .collect::<Vec<_>>()
        .join("|")
}

#[test]
fn xrefstyle() {
    let numbered = ":sectnums:\n";
    assert_eq!(
        references(":xrefstyle: full\n", numbered),
        "Chapter 2, <em>Two</em>|Section 2.1, “Sub”|Figure 1, “Fig”|List|\
         Appendix A, <em>App</em>|Chapter 2|text"
    );
    assert_eq!(
        references(":xrefstyle: short\n", numbered),
        "Chapter 2|Section 2.1|Figure 1|List|Appendix A|Chapter 2|text"
    );
    assert_eq!(
        references(":xrefstyle: basic\n", numbered),
        "<em>Two</em>|Sub|Fig|List|<em>App</em>|Chapter 2|text"
    );
    // without it, the titles
    assert_eq!(
        references("", numbered),
        "Two|Sub|Fig|List|App|Chapter 2|text"
    );
    // without numbers, the basic style
    assert_eq!(
        references(":xrefstyle: full\n", ""),
        "<em>Two</em>|“Sub”|Figure 1, “Fig”|List|Appendix A, <em>App</em>|<em>Two</em>|text"
            .replace("“Sub”", "Sub")
    );
}

#[test]
fn title_with_attributes_set_below_it() {
    let options = Options {
        standalone: true,
        ..Options::default()
    };
    let html = convert(
        "= {p} {q} Doc {author}\nAnn Bee\n:p: Foo\n:p: Bar\n\ntext\n\n:p: Baz\n\n{p}\n",
        &options,
    );
    assert!(html.contains("<h1>Bar {q} Doc Ann Bee</h1>"), "{html}");
    assert!(html.contains("<title>Bar {q} Doc Ann Bee</title>"));
}

#[test]
fn macro_with_an_escaped_bracket_in_a_button() {
    let src = ":experimental:\n:icons: font\n\nbtn:[icon:x[\\] Go]\n";
    let html = convert(src, &Options::default());
    assert!(html.contains("<i class=\"fa fa-x\"></i>"), "{html}");
}
