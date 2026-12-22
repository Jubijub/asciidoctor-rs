//! What asciidoctor-epub3's own specs expect (`../asciidoctor-epub3/spec/*_spec.rb`), over its
//! fixtures when the clone is there, and what this crate does otherwise.

use std::path::{Path, PathBuf};

use asciidocrs_epub::{Epub, Options, convert};

fn options(attributes: &[(&str, &str)]) -> Options {
    let mut options = Options::default();
    options.parse.safe = asciidocrs_html::SafeMode::Unsafe;
    options.parse.attributes = attributes
        .iter()
        .map(|(n, v)| ((*n).to_owned(), Some((*v).to_owned())))
        .collect();
    options
}

fn text(src: &str) -> Epub {
    convert(src, &options(&[])).unwrap()
}

/// A fixture of the clone, or `None` without the clone.
fn fixture_with(name: &str, attributes: &[(&str, &str)]) -> Option<Epub> {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../asciidoctor-epub3/spec/fixtures")
        .join(name);
    if !path.exists() {
        eprintln!("skipped: no {}", path.display());
        return None;
    }
    let path = path.canonicalize().unwrap();
    let mut options = options(attributes);
    options.parse.path = Some(path.to_string_lossy().into_owned());
    options.parse.base_dir = path.parent().map(Path::to_owned);
    Some(convert(&std::fs::read_to_string(&path).unwrap(), &options).unwrap())
}

fn fixture(name: &str) -> Option<Epub> {
    fixture_with(name, &[])
}

fn page<'a>(epub: &'a Epub, name: &str) -> &'a str {
    epub.text(&format!("EPUB/{name}")).unwrap_or_else(|| {
        let names: Vec<_> = epub.files.iter().map(|(n, _)| n).collect();
        panic!("no {name} in {names:?}")
    })
}

#[track_caller]
fn has(text: &str, expected: &str) {
    assert!(text.contains(expected), "no {expected:?} in:\n{text}");
}

/// The addresses of the documents, in reading order.
fn spine(epub: &Epub) -> Vec<String> {
    let opf = page(epub, "package.opf");
    let attribute = |line: &str, name: &str| {
        let rest = line.split_once(&format!(" {name}=\"")).unwrap().1;
        rest.split_once('"').unwrap().0.to_owned()
    };
    let items: Vec<(String, String)> = opf
        .lines()
        .filter(|l| l.contains("<item "))
        .map(|l| (attribute(l, "id"), attribute(l, "href")))
        .collect();
    opf.lines()
        .filter(|l| l.contains("<itemref"))
        .map(|l| {
            let id = attribute(l, "idref");
            items.iter().find(|(i, _)| *i == id).unwrap().1.clone()
        })
        .collect()
}

/// Whether the elements of a document are closed in order.
#[track_caller]
fn well_formed(name: &str, text: &str) {
    let mut open: Vec<&str> = Vec::new();
    let mut rest = text;
    while let Some(k) = rest.find('<') {
        rest = &rest[k..];
        if let Some(r) = rest.strip_prefix("<![CDATA[") {
            rest = r.split_once("]]>").unwrap().1;
            continue;
        }
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = r.split_once("-->").unwrap().1;
            continue;
        }
        let (tag, after) = rest[1..].split_once('>').unwrap();
        rest = after;
        if tag.starts_with(['?', '!']) || tag.ends_with('/') {
            continue;
        }
        match tag.strip_prefix('/') {
            Some(closed) => assert_eq!(open.pop(), Some(closed), "{name}:\n{text}"),
            None => open.push(tag.split_whitespace().next().unwrap()),
        }
    }
    assert!(open.is_empty(), "{name}: {open:?} left open:\n{text}");
}

#[test]
fn documents_with_little_in_them() {
    for src in ["", "= Title\n", "= Title\n\ntoc::[]\n", "text"] {
        let epub = text(src);
        assert_eq!(epub.files[0].0, "mimetype");
        assert_eq!(epub.files[0].1, b"application/epub+zip");
        assert_eq!(spine(&epub).len(), 1, "{src:?}");
    }
    has(
        page(&text("= \"Title\"\n"), "_title.xhtml"),
        "<section class=\"chapter\" title=\"&quot;Title&quot;\"",
    );
}

#[test]
fn archive() {
    let epub = text("= Title\n:reproducible:\n\nText");
    let zip = epub.to_zip().unwrap();
    // `mimetype` first, as it is
    assert_eq!(&zip[30..38], b"mimetype");
    assert_eq!(&zip[38..58], b"application/epub+zip");
    assert_eq!(zip, epub.to_zip().unwrap());
    let opf = page(&epub, "package.opf");
    has(opf, "1970-01-01T00:00:00Z");
    assert!(!opf.contains("dc:date"));
}

#[test]
fn extraction_leaves_other_directories_alone() {
    let dir = std::env::temp_dir().join(format!("asciidocrs-epub-{}", std::process::id()));
    let epub = text("= Title\n\nText");
    epub.extract(&dir).unwrap();
    assert!(dir.join("EPUB/package.opf").exists());
    // again: the publication is replaced
    std::fs::write(dir.join("EPUB/old.xhtml"), "").unwrap();
    epub.extract(&dir).unwrap();
    assert!(!dir.join("EPUB/old.xhtml").exists());
    // but not something else
    std::fs::remove_file(dir.join("mimetype")).unwrap();
    assert!(epub.extract(&dir).is_err());
    assert!(dir.join("EPUB/package.opf").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn chapters() {
    if let Some(epub) = fixture("unicode/book.adoc") {
        page(&epub, "test-é.xhtml");
    }
    if let Some(epub) = fixture("reserved/book.adoc") {
        for name in ["nav.xhtml", "nav_.xhtml", "toc.xhtml", "toc_.xhtml"] {
            page(&epub, name);
        }
    }
    if let Some(epub) = fixture("preamble/book.adoc") {
        assert_eq!(spine(&epub).len(), 2);
        assert_eq!(spine(&epub)[0], "_preamble.xhtml");
        has(page(&epub, "_preamble.xhtml"), "I am a preamble");
    }
    if let Some(epub) = fixture("appendix.adoc") {
        assert_eq!(spine(&epub).len(), 2);
        assert_eq!(spine(&epub)[1], "appendix.xhtml");
        has(page(&epub, "appendix.xhtml"), "Appendix A: Appendix");
    }
    if let Some(epub) = fixture("multi-part.adoc") {
        let spine = spine(&epub);
        assert_eq!(spine.len(), 4);
        assert_eq!(spine[2..], ["part-2.xhtml", "chapter-2-1.xhtml"]);
        has(page(&epub, "part-2.xhtml"), "Three");
        has(page(&epub, "chapter-2-1.xhtml"), "Four");
    }
    if let Some(epub) = fixture("deep-include/book.adoc") {
        has(page(&epub, "_chapter.xhtml"), "<p>Hello</p>");
    }
    let epub = text("= Title\n:sectnums:\n:doctype: book\n\n== Chapter\n");
    has(page(&epub, "_chapter.xhtml"), "1. Chapter");
    let epub = text(
        "= Book\n:epub-chapter-level: 2\n:doctype: book\n\ntext0\n\n== Level 1\n\ntext1\n\n=== Level 2\n\ntext2\n\n==== Level 3\n\ntext3\n",
    );
    assert_eq!(spine(&epub).len(), 3);
    text("= Test\n:doctype: book\n\n[[chapter-1]]\n== Chapter 1\n\n== <<chapter-1>> Chapter 2\n");
}

#[test]
fn listings() {
    if let Some(epub) = fixture("listing/book.adoc") {
        has(
            page(&epub, "_chapter.xhtml"),
            "<figcaption>Listing 1. .gitattributes</figcaption>",
        );
    }
    if let Some(epub) = fixture("listing-chapter/book.adoc") {
        has(
            page(&epub, "chapter-b.xhtml"),
            "<figcaption>Listing 2. .gitattributes</figcaption>",
        );
    }
    let epub =
        text("= Article\n:source-highlighter: shiki\n\n[source,ruby]\n----\nclass Foo\n----\n");
    has(
        page(&epub, "_article.xhtml"),
        "<link rel=\"stylesheet\" href=\"shiki.css\"/>",
    );
    page(&epub, "shiki.css");
}

#[test]
fn metadata() {
    if let Some(epub) = fixture("keywords/book.adoc") {
        let opf = page(&epub, "package.opf");
        for keyword in ["a", "b", "c"] {
            has(opf, &format!("<dc:subject>{keyword}</dc:subject>"));
        }
    }
    if let Some(epub) = fixture("author/book-no-author.adoc") {
        let opf = page(&epub, "package.opf");
        assert!(!opf.contains("dc:creator"));
        has(opf, "<dc:publisher>MyProducer</dc:publisher>");
    }
    if let Some(epub) = fixture("author/book-one-author.adoc") {
        let opf = page(&epub, "package.opf");
        assert_eq!(opf.matches("<dc:creator").count(), 1);
        has(opf, ">Author One</dc:creator>");
        has(opf, "<dc:publisher>MyPublisher</dc:publisher>");
    }
    if let Some(epub) = fixture("author/book-multiple-authors.adoc") {
        let opf = page(&epub, "package.opf");
        assert_eq!(opf.matches("<dc:creator").count(), 2);
        has(opf, ">Author Two</dc:creator>");
    }
    let epub = text("= Article\n:series-name: My Series\n:series-volume: 42\n:series-id: bla\n");
    let opf = page(&epub, "package.opf");
    has(
        opf,
        "property=\"belongs-to-collection\" id=\"pub-collection\">My Series<",
    );
    has(opf, "property=\"group-position\">42<");
    has(opf, "property=\"dcterms:identifier\">bla<");
    // dates
    for (written, date) in [
        ("2020-03-01", "2020-03-01"),
        ("March 1, 2020", "2020-03-01"),
        ("2020", "2020"),
    ] {
        let epub = text(&format!("= T\n:revdate: {written}\n\nText"));
        has(
            page(&epub, "package.opf"),
            &format!("<dc:date>{date}</dc:date>"),
        );
    }
    let epub = text("= T\n:revdate: garbage\n\nText");
    has(page(&epub, "package.opf"), "<dc:date>20");
    has(&epub.warnings.join("\n"), "garbage");
    let epub = text("= A & B\n:copyright: X & Y\n\nText");
    has(page(&epub, "package.opf"), ">A &amp; B</dc:title>");
    has(
        page(&epub, "package.opf"),
        "<dc:rights>X &amp; Y</dc:rights>",
    );
}

#[test]
fn front_matter_and_covers() {
    if let Some(epub) = fixture("front-matter/book.adoc") {
        assert_eq!(spine(&epub).len(), 2);
        assert_eq!(spine(&epub)[0], "front-matter.xhtml");
        has(page(&epub, "front-matter.xhtml"), "Matter. Front Matter.");
        has(page(&epub, "package.opf"), "href=\"square.png\"");
    }
    if let Some(epub) = fixture("front-matter-multi/book.adoc") {
        assert_eq!(
            spine(&epub)[..2],
            ["front-matter.1.xhtml", "front-matter.2.xhtml"]
        );
        has(page(&epub, "package.opf"), "href=\"square_blue.png\"");
    }
    for name in ["front-cover", "back-cover"] {
        if let Some(epub) = fixture(&format!("{name}-image/book.adoc")) {
            has(
                page(&epub, &format!("{name}.xhtml")),
                &format!(
                    "<image width=\"1050\" height=\"1600\" xlink:href=\"jacket/{name}.png\"/>"
                ),
            );
            has(
                page(&epub, "package.opf"),
                &format!("href=\"jacket/{name}.png\""),
            );
        }
    }
    let epub = convert("", &options(&[("front-cover-image", "")])).unwrap();
    assert_eq!(epub.warnings.len(), 1);
}

#[test]
fn tables_of_contents() {
    let epub = text("= Title\n:toc:\n\nText");
    assert_eq!(spine(&epub).len(), 2);
    assert_eq!(spine(&epub)[0], "toc.xhtml");
    let sections = "== level 1\n\n=== level 2\n\n==== level 3\n\nText\n";
    let article = format!("= level 0\n:toclevels: 2\n:toc:\n\n{sections}");
    let book =
        format!("= level 0\n:doctype: book\n:toclevels: 2\n:toc:\n\n= level 0\n\n{sections}");
    for src in [article, book] {
        let epub = text(&src);
        let toc = page(&epub, "toc.xhtml");
        for level in ["level 0", "level 1", "level 2"] {
            has(toc, level);
        }
        assert!(!toc.contains("level 3"));
    }
}

#[test]
fn footnotes() {
    if let Some(epub) = fixture("footnote/book.adoc") {
        let note = "<aside id=\"note-1\" epub:type=\"footnote\">\n<p>Clarification about this statement.</p>\n</aside>";
        let a = page(&epub, "chapter-a.xhtml");
        has(
            a,
            "A statement.<sup class=\"noteref\">[<a href=\"#note-1\" epub:type=\"noteref\">1</a>]</sup>",
        );
        has(a, note);
        assert!(!page(&epub, "chapter-b.xhtml").contains(note));
    }
}

#[test]
fn images_sounds_and_videos() {
    if let Some(epub) = fixture("video/book.adoc") {
        has(
            page(&epub, "_chapter.xhtml"),
            "<video src=\"small.webm\" width=\"400\" controls=\"controls\">",
        );
        has(
            page(&epub, "package.opf"),
            "href=\"small.webm\" media-type=\"video/webm\"",
        );
    }
    if let Some(epub) = fixture("audio/book.adoc") {
        has(
            page(&epub, "_chapter.xhtml"),
            "<audio src=\"small.mp3\" controls=\"controls\">",
        );
        has(
            page(&epub, "package.opf"),
            "href=\"small.mp3\" media-type=\"audio/mpeg\"",
        );
    }
    let epub = text("= Article\n\nvideo::http://nonexistent/small.webm[]\n");
    has(
        page(&epub, "_article.xhtml"),
        "<video src=\"http://nonexistent/small.webm\" controls=\"controls\">",
    );
    let opf = page(&epub, "package.opf");
    has(opf, "properties=\"scripted remote-resources\"");
    has(
        opf,
        "href=\"http://nonexistent/small.webm\" media-type=\"video/webm\"",
    );
    if let Some(epub) = fixture("image-dimensions/book.adoc") {
        let chapter = page(&epub, "_chapter.xhtml");
        for image in [
            "alt=\"100x100\" width=\"100\"",
            "alt=\"50x50\" width=\"50\"",
            "alt=\"50x?\" width=\"50\"",
            "alt=\"25%x?\" style=\"width: 25%\"",
            "alt=\"invalid&quot;\" width=\"25em\"",
        ] {
            has(chapter, &format!("<img src=\"square.png\" {image} />"));
        }
    }
    if let Some(epub) = fixture("image-in-table/book.adoc") {
        page(&epub, "_chapter.xhtml");
        assert_eq!(epub.warnings, [""; 0]);
    }
    if let Some(epub) = fixture("svg/book.adoc") {
        has(page(&epub, "package.opf"), "properties=\"scripted svg\"");
    }
    // `inline-image` has a diagram that asciidoctor-diagram makes
    if let Some(epub) = fixture("inline-image/book.adoc") {
        let opf = page(&epub, "package.opf");
        assert_eq!(opf.matches("href=\"imagez/wolpertinger.jpg\"").count(), 1);
        has(opf, "href=\"imagez/square.png\"");
    }
    if let Some(epub) = fixture_with("inline-image/book.adoc", &[("data-uri", "")]) {
        assert!(!page(&epub, "package.opf").contains("data:"));
    }
}

#[test]
fn icons_and_callouts() {
    if let Some(epub) = fixture("icon/book.adoc") {
        has(
            page(&epub, "_chapter.xhtml"),
            ".i-commenting::before { content: \"\\f4ad\"; }",
        );
    }
    if let Some(epub) = fixture("image-callouts/book.adoc") {
        let article = page(&epub, "_article.xhtml");
        has(
            article,
            "<img src=\"./images/icons/callouts/1.png\" class=\"inline conum\"/>",
        );
        has(
            article,
            "<td class=\"conum\"><img class=\"conum\" src=\"./images/icons/callouts/1.png\" alt=\"1\"/></td>",
        );
        has(
            page(&epub, "package.opf"),
            "href=\"images/icons/callouts/1.png\" media-type=\"image/png\"",
        );
    }
    let epub =
        text("= Article\n\n----\nCallout target <.>\n----\n<.> Callout with list\n* List Item 1\n");
    has(page(&epub, "_article.xhtml"), "List Item 1");
    has(
        page(&epub, "_article.xhtml"),
        "<i class=\"conum\" data-value=\"1\">①</i>",
    );
    text(
        "= Test\n:icons: font\n:call-to-action: pass:m,q[icon:hand-o-right[] *Call to Action*]\n\n{call-to-action}\n",
    );
}

#[test]
fn lists_and_tables() {
    let epub = text("= Article\n\n[horizontal]\nCPU:: The brain of the computer.\nRAM:: Memory.\n");
    has(
        page(&epub, "_article.xhtml"),
        "<tr>\n<td class=\"hdlist1\">\n<p>\nCPU\n</p>\n</td>\n<td class=\"hdlist2\">\n<p>The brain of the computer.</p>\n</td>\n</tr>\n",
    );
    let epub = text("= Article\n\n|===\n>| Text\n.>| Text\n|===\n");
    let article = page(&epub, "_article.xhtml");
    has(
        article,
        "<td class=\"halign-right valign-top\"><p class=\"tableblock\">Text</p></td>",
    );
    has(
        article,
        "<td class=\"halign-left valign-bottom\"><p class=\"tableblock\">Text</p></td>",
    );
    let epub = text("= Article\n\n[cols=\"3,1\"]\n|===\n| A | B\n|===\n");
    has(
        page(&epub, "_article.xhtml"),
        "\n<colgroup>\n<col style=\"width: 75%;\" />\n<col style=\"width: 25%;\" />\n</colgroup>\n",
    );
}

#[test]
fn cross_references() {
    for (name, chapter, link) in [
        (
            "doc-xref",
            "_first_chapter",
            "<a id=\"xref--_preamble\" href=\"_preamble.xhtml\" class=\"xref\">Book Title</a>",
        ),
        (
            "inter-chapter-xref",
            "chapter-a",
            "<a id=\"xref--chapter-b\" href=\"chapter-b.xhtml\" class=\"xref\">Chapter B</a>",
        ),
        (
            "inter-chapter-xref-to-subsection",
            "chapter-a",
            "<a id=\"xref--chapter-b--getting-started\" href=\"chapter-b.xhtml#getting-started\" class=\"xref\">Getting Started</a>",
        ),
        (
            "inter-subchapter-xref",
            "chapter-a",
            "<a id=\"xref--chapter-b--anchor\" href=\"chapter-b.xhtml#anchor\" class=\"xref\">label</a>",
        ),
        (
            "inline-anchor-xref",
            "chapter",
            "<a id=\"item1\"></a>foo::bar",
        ),
        (
            "inline-anchor-xref",
            "chapter",
            "<a id=\"xref-item1\" href=\"#item1\" class=\"xref\">[item1]</a>",
        ),
        (
            "bibliography-xref",
            "chapter",
            "<a id=\"item1\"></a>[item1] foo::bar",
        ),
        (
            "bibliography-xref",
            "chapter",
            "<a id=\"xref-item1\" href=\"#item1\" class=\"xref\">[item1]</a>",
        ),
        (
            "bibliography-chapter",
            "chapter",
            "<a id=\"xref--bibliography--pp\" href=\"bibliography.xhtml#pp\" class=\"xref\">[pp]</a>",
        ),
    ] {
        if let Some(epub) = fixture(&format!("{name}/book.adoc")) {
            has(page(&epub, &format!("{chapter}.xhtml")), link);
        }
    }
    let epub = text(
        "= Article\n\n<<_subsection,link text>>\n\n[id=one]\nOne\n\n[id=side]\n****\nA sidebar\n****\n\n== Subsection\n",
    );
    let article = page(&epub, "_article.xhtml");
    has(
        article,
        "<a id=\"xref-_subsection\" href=\"#_subsection\" class=\"xref\">link text</a>",
    );
    has(article, "<p id=\"one\">One</p>");
    has(
        article,
        "<aside id=\"side\" class=\"sidebar\" epub:type=\"sidebar\">",
    );
}

#[test]
fn quotes_and_formulas() {
    if let Some(epub) = fixture("inline-quote/book.adoc") {
        let chapter = page(&epub, "chapter.xhtml");
        for p in [
            "<p><span class=\"inline-quote\">Knowledge kills action; action requires the veils of illusion.</span></p>",
            "<p><strong>enclosed in asterisk characters</strong></p>",
            "<p>enclosed in plus characters</p>",
            "<p>`single grave accent to the left and a single acute accent to the right'</p>",
            "<p>``two grave accents to the left and two acute accents to the right''</p>",
            "<p><mark>hashes around text</mark></p>",
        ] {
            has(chapter, p);
        }
    }
    let epub =
        text("= Article\n\n`text` [.foo]_text_ [#ID.foo]\"`text`\" latexmath:[x] [.foo]#text#\n");
    let article = page(&epub, "_article.xhtml");
    for quoted in [
        "<code class=\"literal\">text</code>",
        "<em class=\"foo\">text</em>",
        "<span id=\"ID\" class=\"foo\">“text”</span>",
        "<code class=\"literal\">x</code>",
        "<span class=\"foo\">text</span>",
    ] {
        has(article, quoted);
    }
    if let Some(epub) = fixture("stem.adoc") {
        // Ruby's elements have the prefix `mml:`
        has(
            page(&epub, "_article.xhtml"),
            "<figcaption>Math</figcaption>\n<div class=\"content\">\n<math xmlns=\"http://www.w3.org/1998/Math/MathML\"><mi>y</mi><mo>=</mo><msup><mi>x</mi><mn>2</mn></msup><msqrt><mn>4</mn></msqrt></math>\n</div>\n</figure>",
        );
        has(page(&epub, "package.opf"), "properties=\"scripted mathml\"");
    }
}

#[test]
fn docinfo() {
    for (file, comment) in [
        ("head", "<!-- Head docinfo -->"),
        ("header", "<!-- Header docinfo -->"),
        ("footer", "<!-- Footer docinfo -->"),
    ] {
        if let Some(epub) = fixture(&format!("docinfo/{file}.adoc")) {
            has(page(&epub, "_article.xhtml"), comment);
        }
    }
}

/// What is left out by Ruby, or invalid.
#[test]
fn nothing_is_lost() {
    // the rest of the preamble after an abstract
    let epub = text("= T\n\n[abstract]\nShort.\n\nMore.\n\n== S\n\nText\n");
    has(page(&epub, "_t.xhtml"), "<p>More.</p>");
    // XML has no `&nbsp;`
    let epub = text("= T\n\na&nbsp;b &amp; c\n");
    has(page(&epub, "_t.xhtml"), ">a&#160;b &amp; c</p>");
    // the footnote of a cell
    let epub = text("= T\n\n|===\na|x footnote:[Note]\n|===\n");
    has(page(&epub, "_t.xhtml"), "<p>Note</p>");
    // images outside of the directory of the document, or with spaces
    let dir = std::env::temp_dir().join(format!("asciidocrs-epub-images-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("doc")).unwrap();
    std::fs::write(dir.join("a.png"), "a").unwrap();
    std::fs::write(dir.join("doc/b c.png"), "b").unwrap();
    let src = "= T\n\nimage::../a.png[]\n\nimage::b c.png[]\n";
    let mut options = options(&[]);
    options.parse.base_dir = Some(dir.join("doc"));
    let epub = convert(src, &options).unwrap();
    assert_eq!(epub.warnings, [""; 0]);
    has(page(&epub, "_t.xhtml"), "<img src=\"media/a.png\"");
    has(page(&epub, "_t.xhtml"), "<img src=\"b%20c.png\"");
    assert_eq!(page(&epub, "media/a.png"), "a");
    assert_eq!(page(&epub, "b c.png"), "b");
    // from the safe mode `safe` on, only the files of the directory
    options.parse.safe = asciidocrs_html::SafeMode::Safe;
    let epub = convert(src, &options).unwrap();
    assert_eq!(epub.warnings.len(), 1);
    assert!(epub.text("EPUB/media/a.png").is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The documents of the clones: every page is well-formed.
#[test]
fn corpus() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut dirs: Vec<PathBuf> = [
        "asciidoctor-epub3",
        "asciidoctor.org/docs",
        "asciidoc-lang",
        "asciidoctor/docs",
    ]
    .iter()
    .map(|d| root.join(d))
    .collect();
    let mut count = 0;
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n != "node_modules") {
                    dirs.push(path);
                }
                continue;
            }
            if path.extension().is_none_or(|e| e != "adoc") {
                continue;
            }
            let Ok(src) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut options = options(&[]);
            options.parse.base_dir = path.parent().map(Path::to_owned);
            options.parse.path = Some(path.to_string_lossy().into_owned());
            let epub = convert(&src, &options).unwrap();
            // passthroughs write what they like
            if !["pass:", "++++", "+++", "subs", "%header%"]
                .iter()
                .any(|w| src.contains(w))
            {
                for (name, content) in &epub.files {
                    // front matter is written by hand
                    if name.contains("front-matter") {
                        continue;
                    }
                    if name.ends_with(".xhtml") || name.ends_with(".opf") || name.ends_with(".ncx")
                    {
                        well_formed(
                            &format!("{}: {name}", path.display()),
                            std::str::from_utf8(content).unwrap(),
                        );
                    }
                }
            }
            count += 1;
        }
    }
    eprintln!("{count} documents");
}

#[test]
fn as_ruby_writes_them() {
    // the preamble of a book is named and headed by its title
    let epub = text(
        "= B\n:doctype: book\n:preface-title: My Pre\n\ntext\n\n== C\n\n[cols=1m]\n|===\n|a\n|===\n",
    );
    let page = epub.text("EPUB/_my_pre.xhtml").unwrap();
    assert!(
        page.contains("<small class=\"subtitle\">My Pre</small>"),
        "{page}"
    );
    // a monospaced cell is as inline code
    let page = epub.text("EPUB/_c.xhtml").unwrap();
    assert!(
        page.contains("<p class=\"tableblock\"><code class=\"literal\">a</code></p>"),
        "{page}"
    );
    // the separator of the title and the subtitle, above the title
    let epub = text("[separator=::]\n= Main:: Sub\n\ncontent\n");
    let page = epub.text("EPUB/_main_sub.xhtml").unwrap();
    assert!(
        page.contains("Main <small class=\"subtitle\">Sub</small>"),
        "{page}"
    );
}

/// What EPUBCheck refuses in Ruby's publications.
#[test]
fn valid_where_ruby_is_not() {
    // a book without chapters has a table of contents
    let epub = text("= Book\n:doctype: book\n\nOnly text.\n");
    has(
        page(&epub, "nav.xhtml"),
        "<ol>\n<li><a href=\"_preamble.xhtml\">Book</a></li>",
    );
    has(page(&epub, "toc.ncx"), "<content src=\"_preamble.xhtml\"/>");
    // a footnote of another chapter is found
    let epub = text(
        "= Book\n:doctype: book\n\n== A\n\nOne.footnote:x[Note.]\n\n== B\n\nTwo.footnote:x[]\n",
    );
    has(page(&epub, "_a.xhtml"), "href=\"#note-1\"");
    has(page(&epub, "_b.xhtml"), "href=\"_a.xhtml#note-1\"");
    // the selector of an icon with its set
    let epub = text("= T\n:icons: font\n\nicon:heart@fas[]\n");
    has(page(&epub, "_t.xhtml"), ".i-heart\\@fas::before");
}
