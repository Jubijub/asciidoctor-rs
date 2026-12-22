//! Block structure of the ASG for cases where Asciidoctor (Ruby) behaves in ways that are easy
//! to get wrong. Each expectation was checked against the Ruby TCK adapter
//! (`tck/adapters/asciidoctor-ruby/adapter.rb`), keeping only the block skeleton.

use asciidocrs_parser::{Attributes, asg, parse_document};
use serde_json::{Map, Value, json};

/// The block skeleton of the ASG: names, variants, levels, forms, delimiters, markers and
/// nesting, without inline content and locations.
fn skeleton(src: &str) -> Value {
    fn skel(v: &Value) -> Value {
        let mut out = Map::new();
        for key in ["name", "variant", "level", "form", "delimiter", "marker"] {
            if let Some(x) = v.get(key) {
                out.insert(key.into(), x.clone());
            }
        }
        for key in ["blocks", "items"] {
            if let Some(Value::Array(children)) = v.get(key)
                && !children.is_empty()
            {
                out.insert(
                    key.into(),
                    Value::Array(children.iter().map(skel).collect()),
                );
            }
        }
        Value::Object(out)
    }
    let parse = parse_document(src, Attributes::with_defaults());
    let doc = asg::document(&parse);
    Value::Array(doc["blocks"].as_array().unwrap().iter().map(skel).collect())
}

fn para() -> Value {
    json!({ "name": "paragraph" })
}

fn item(marker: &str) -> Value {
    json!({ "name": "listItem", "marker": marker })
}

#[test]
fn section_title_inside_a_delimited_block_is_text() {
    assert_eq!(
        skeleton("****\n== T\n****"),
        json!([{ "name": "sidebar", "form": "delimited", "delimiter": "****", "blocks": [para()] }])
    );
}

#[test]
fn setext_section_titles() {
    assert_eq!(
        skeleton("para\n----"),
        json!([{ "name": "section", "level": 1 }])
    );
    assert_eq!(
        skeleton("* a\n----\nlisting\n----"),
        json!([{ "name": "section", "level": 1, "blocks": [para(), { "name": "listing", "form": "delimited", "delimiter": "----" }] }])
    );
    // A level-0 setext title at the top is the document title.
    assert_eq!(skeleton("Title\n=====\n\nx"), json!([para()]));
}

#[test]
fn level_zero_sections_keep_their_level_unless_styled() {
    assert_eq!(
        skeleton("para\n\n= Zero\n\nx"),
        json!([para(), { "name": "section", "level": 0, "blocks": [para()] }])
    );
    assert_eq!(
        skeleton("[appendix]\n= App\n\nx"),
        json!([{ "name": "section", "level": 1, "blocks": [para()] }])
    );
}

#[test]
fn nested_block_ends_at_the_closing_delimiter_of_its_parent() {
    assert_eq!(
        skeleton("****\nSide\n----\n****"),
        json!([{ "name": "sidebar", "form": "delimited", "delimiter": "****", "blocks": [
            para(),
            { "name": "listing", "form": "delimited", "delimiter": "----" },
        ] }])
    );
}

#[test]
fn list_nesting_and_separation() {
    assert_eq!(
        skeleton("* a\n\n** b\n\n* c"),
        json!([{ "name": "list", "variant": "unordered", "marker": "*", "items": [
            { "name": "listItem", "marker": "*", "blocks": [
                { "name": "list", "variant": "unordered", "marker": "**", "items": [item("**")] },
            ] },
            item("*"),
        ] }])
    );
    // A comment line right after an item does not end the list; after a blank line it does.
    let one = json!([{ "name": "list", "variant": "unordered", "marker": "*", "items": [item("*"), item("*")] }]);
    assert_eq!(skeleton("* a\n// c\n* b"), one);
    assert_eq!(skeleton("* a\n// c\n\n* b"), one);
    let list =
        json!({ "name": "list", "variant": "unordered", "marker": "*", "items": [item("*")] });
    assert_eq!(skeleton("* a\n\n// c\n\n* b"), json!([list, list]));
}

#[test]
fn literal_paragraph_after_a_blank_line_in_a_list_item_runs_over_list_items() {
    assert_eq!(
        skeleton("* a\n\n  literal\n* b"),
        json!([{ "name": "list", "variant": "unordered", "marker": "*", "items": [
            { "name": "listItem", "marker": "*", "blocks": [{ "name": "literal", "form": "indented" }] },
        ] }])
    );
}

#[test]
fn ordered_and_callout_markers_are_reported_as_their_sibling_trait() {
    assert_eq!(
        skeleton("2. b\n3. c"),
        json!([{ "name": "list", "variant": "ordered", "marker": "1.", "items": [item("1."), item("1.")] }])
    );
    assert_eq!(
        skeleton("----\nx <1>\n----\n<1> one\n<.> two"),
        json!([
            { "name": "listing", "form": "delimited", "delimiter": "----" },
            { "name": "list", "variant": "callout", "marker": "<1>", "items": [item("<1>"), item("<1>")] },
        ])
    );
}

#[test]
fn description_lists() {
    let dli = json!({ "name": "dlistItem", "marker": "::" });
    assert_eq!(
        skeleton("term:: def\nterm2::\nterm3:: d3\n\nt4::\n\ndesc para\n\nt5::\n  literal"),
        json!([{ "name": "dlist", "marker": "::", "items": [dli, dli, dli, dli] }])
    );
    let parse = parse_document("a::\nb:: both\n", Attributes::with_defaults());
    let doc = asg::document(&parse);
    let item = &doc["blocks"][0]["items"][0];
    assert_eq!(item["terms"].as_array().unwrap().len(), 2);
    assert_eq!(item["principal"][0]["value"], "both");
}

#[test]
fn styles_change_the_kind_of_block() {
    assert_eq!(
        skeleton("[source]\n....\nx\n....\n\n[NOTE]\n====\nn\n====\n\n[verse]\n____\nv\n____"),
        json!([
            { "name": "listing", "form": "delimited", "delimiter": "...." },
            { "name": "admonition", "variant": "note", "form": "delimited", "delimiter": "====", "blocks": [para()] },
            { "name": "verse", "form": "delimited", "delimiter": "____" },
        ])
    );
}

#[test]
fn metadata_left_at_the_end_of_a_block_does_not_apply_to_it() {
    assert_eq!(
        skeleton("====\n\n[NOTE]\n====\n\nx"),
        json!([{ "name": "example", "form": "delimited", "delimiter": "====" }, para()])
    );
}

#[test]
fn block_metadata() {
    let src = "[quote#q.r%o, Author, Cite]\n____\nq\n____";
    let parse = parse_document(src, Attributes::with_defaults());
    let block = &asg::document(&parse)["blocks"][0];
    assert_eq!(block["id"], "q");
    assert_eq!(
        block["metadata"],
        json!({
            "attributes": { "$1": "quote", "$2": "Author", "$3": "Cite", "attribution": "Author", "citetitle": "Cite" },
            "options": ["o"],
            "roles": ["r"],
        })
    );
}

#[test]
fn locations_are_inclusive_and_count_characters() {
    let src = "café *strong*";
    let parse = parse_document(src, Attributes::with_defaults());
    let para = &asg::document(&parse)["blocks"][0];
    assert_eq!(
        para["location"],
        json!([{ "line": 1, "col": 1 }, { "line": 1, "col": 13 }])
    );
    assert_eq!(
        para["inlines"][1]["location"],
        json!([{ "line": 1, "col": 6 }, { "line": 1, "col": 13 }])
    );
}

/// The ASG without locations.
fn full(src: &str) -> Value {
    fn strip(v: &Value) -> Value {
        match v {
            Value::Object(m) => Value::Object(
                m.iter()
                    .filter(|(k, _)| *k != "location")
                    .map(|(k, v)| (k.clone(), strip(v)))
                    .collect(),
            ),
            Value::Array(a) => Value::Array(a.iter().map(strip).collect()),
            v => v.clone(),
        }
    }
    let parse = parse_document(src, Attributes::with_defaults());
    strip(&asg::document(&parse))
}

fn text(value: &str) -> Value {
    json!({ "name": "text", "type": "string", "value": value })
}

#[test]
fn tilde_open_block_only_masquerades_as_abstract_or_partintro() {
    let open = |delimiter: &str| json!([{ "name": "open", "form": "delimited", "delimiter": delimiter, "blocks": [para()] }]);
    assert_eq!(skeleton("[sidebar]\n~~~~\nx\n~~~~"), open("~~~~"));
    assert_eq!(skeleton("[stem]\n--\nx\n--"), open("--"));
    assert_eq!(
        skeleton("[literal]\n```\nx\n```"),
        json!([{ "name": "listing", "form": "delimited", "delimiter": "```" }])
    );
    // only an open block can be a comment by style
    assert_eq!(skeleton("[comment]\n--\nx\n--"), json!([]));
    assert_eq!(
        skeleton("[comment]\n****\nx\n****"),
        json!([{ "name": "sidebar", "form": "delimited", "delimiter": "****", "blocks": [para()] }])
    );
}

#[test]
fn markdown_and_air_quotes() {
    let doc = full("> A *b*\n> > c\n>\n> -- Who, Where");
    let quote = &doc["blocks"][0];
    assert_eq!(quote["name"], "quote");
    assert_eq!(
        quote["metadata"]["attributes"],
        json!({ "attribution": "Who", "citetitle": "Where" })
    );
    // `> > c` continues the paragraph: only one `> ` is stripped
    assert_eq!(quote["blocks"][0]["inlines"][2], text("\n> c"));
    let doc = full("\"Four score\nyears ago.\"\n-- Abraham Lincoln");
    let quote = &doc["blocks"][0];
    assert_eq!(
        quote["blocks"][0]["inlines"],
        json!([text("Four score\nyears ago.")])
    );
    assert_eq!(
        quote["metadata"]["attributes"],
        json!({ "attribution": "Abraham Lincoln" })
    );
}

#[test]
fn list_items_own_the_lines_up_to_a_blank_line() {
    // a block attribute line goes with the nested list after it
    let doc = full(". Five\n. Six\n[loweralpha]\n.. a\n. Seven");
    let six = &doc["blocks"][0]["items"][1];
    assert_eq!(
        six["blocks"][0]["metadata"]["attributes"],
        json!({ "$1": "loweralpha" })
    );
    assert_eq!(doc["blocks"][0]["items"].as_array().unwrap().len(), 3);
    // a dangling anchor doesn't split the list
    assert_eq!(
        skeleton("* a\n[[id]]\n* b"),
        json!([{ "name": "list", "variant": "unordered", "marker": "*", "items": [item("*"), item("*")] }])
    );
    // text after metadata right below the item line is folded into its text
    let doc = full("* a\n[x]\ntext\n* b");
    assert_eq!(
        doc["blocks"][0]["items"][0]["principal"],
        json!([text("a\ntext")])
    );
    assert!(doc["blocks"][0]["items"][0].get("blocks").is_none());
}

#[test]
fn detached_list_continuation_attaches_to_the_top_level_item() {
    assert_eq!(
        skeleton("* parent\n** child\n\n+\nattached"),
        json!([{ "name": "list", "variant": "unordered", "marker": "*", "items": [{
            "name": "listItem", "marker": "*", "blocks": [
                { "name": "list", "variant": "unordered", "marker": "**", "items": [item("**")] },
                para(),
            ],
        }] }])
    );
}

#[test]
fn book_parts() {
    let part = |blocks: Value| json!([{ "name": "section", "level": 0, "blocks": blocks }]);
    let chapter = json!({ "name": "section", "level": 1, "blocks": [para()] });
    // the blocks before the first chapter go in a partintro open block
    assert_eq!(
        skeleton("= Book\n:doctype: book\n\n= Part\n\nintro\n\nmore\n\n== Ch\n\nx"),
        part(json!([{ "name": "open", "form": "paragraph", "blocks": [para(), para()] }, chapter]))
    );
    // unless the first is an open block
    assert_eq!(
        skeleton("= Book\n:doctype: book\n\n= Part\n\n--\nintro\n--\n\n== Ch\n\nx"),
        part(
            json!([{ "name": "open", "form": "delimited", "delimiter": "--", "blocks": [para()] }, chapter])
        )
    );
    // a styled level-0 section is at level 1, but it still ends the part
    assert_eq!(
        skeleton("= Book\n:doctype: book\n\n= P\n\n== C\n\nx\n\n[appendix]\n= App\n\n=== Sub\n\ny"),
        json!([
            { "name": "section", "level": 0, "blocks": [chapter] },
            { "name": "section", "level": 1, "blocks": [{ "name": "section", "level": 2, "blocks": [para()] }] },
        ])
    );
}

#[test]
fn header_metadata_and_attributes() {
    // block metadata before the document title, without a style or title, is the title's
    let doc = full("[#start]\n= Document Title\n:showtitle:\n:numbered:\n\ntext");
    assert_eq!(doc["header"]["title"], json!([text("Document Title")]));
    assert_eq!(
        doc["attributes"],
        json!({ "notitle": null, "showtitle": "", "sectnums": "" })
    );
    // with a block title, it's a section, and the block title goes to its first block
    let doc = full(".Title\n= Not the doctitle\n\ntext");
    assert_eq!(doc["blocks"][0]["name"], "section");
    assert_eq!(
        doc["blocks"][0]["blocks"][0]["title"],
        json!([text("Title")])
    );
    // an author entry gives the authors
    assert_eq!(
        full("= D\n:author: Jo Doe\n\nx")["header"]["authors"][0]["fullname"],
        "Jo Doe"
    );
}

#[test]
fn paragraph_styles() {
    // a verbatim style wins over a block macro or a list
    assert_eq!(
        skeleton("[source]\nimage::sunset.jpg[]"),
        json!([{ "name": "listing", "form": "paragraph" }])
    );
    assert_eq!(
        skeleton("[listing]\n* a\n// kept\n[x]"),
        json!([{ "name": "listing", "form": "paragraph" }])
    );
    // stem is not a paragraph style; comment paragraphs are dropped
    assert_eq!(skeleton("[stem]\nx^2"), json!([para()]));
    assert_eq!(skeleton("[comment]\nnot shown\n\nshown"), json!([para()]));
    // a paragraph style beats indentation, and [normal] strips it
    assert_eq!(
        skeleton("[quote]\n  q"),
        json!([{ "name": "quote", "form": "paragraph", "blocks": [para()] }])
    );
    assert_eq!(
        full("[normal]\n  a\n   b")["blocks"][0]["inlines"],
        json!([text("a\n b")])
    );
}

#[test]
fn manpage_name_section_goes_to_the_header() {
    assert_eq!(
        skeleton(
            "= eve(1)\n:doctype: manpage\n\n== Name\n\neve - analyzes\n\n== Synopsis\n\n*eve*"
        ),
        json!([{ "name": "section", "level": 1, "blocks": [para()] }])
    );
}

#[test]
fn leveloffset_shifts_section_levels() {
    let sect =
        |level: u64, blocks: Value| json!({ "name": "section", "level": level, "blocks": blocks });
    // a relative value adds to the current offset; the entry applies to the title below it
    assert_eq!(
        skeleton(
            "= Doc\n\n== A\n\n:leveloffset: +1\n\n== B\n\ntext\n\n:leveloffset: -1\n\n== C\n\n:leveloffset!:\n\n=== D"
        ),
        json!([
            sect(1, json!([sect(2, json!([para()]))])),
            sect(1, json!([{ "name": "section", "level": 2 }]))
        ])
    );
    // the document title is the line whose offset level is 0
    let doc = full(":leveloffset: -1\n== Doc\n\n=== A");
    assert_eq!(doc["header"]["title"], json!([text("Doc")]));
    assert_eq!(doc["blocks"][0]["level"], json!(1));
}

mod includes {
    use super::*;
    use asciidocrs_parser::include::{LoadError, Loaded, Loader};
    use asciidocrs_parser::{Includes, Parse, parse_document_with_includes};

    /// Files in memory, by path relative to the root; `dir` is ignored but for nesting.
    struct Files(&'static [(&'static str, &'static str)]);

    impl Loader for Files {
        fn load(&self, dir: &str, target: &str) -> Result<Loaded, LoadError> {
            let path = if dir.is_empty() || dir == "." {
                target.to_owned()
            } else {
                format!("{dir}/{target}")
            };
            self.0
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(p, c)| Loaded {
                    file: (*p).to_owned(),
                    path: (*p).to_owned(),
                    contents: (*c).to_owned(),
                    bytes: None,
                })
                .ok_or(LoadError::NotFound(path))
        }
    }

    const FILES: Files = Files(&[
        ("a.adoc", "== A\n\nfrom a\n\ninclude::sub/b.adoc[]\n"),
        ("sub/b.adoc", "from b\n"),
        ("tags.rb", "pre\n# tag::x[]\nx\n# end::x[]\npost\n"),
        ("self.adoc", "include::self.adoc[]\n"),
    ]);

    fn parse(src: &str) -> Parse {
        let includes = Includes {
            loader: &FILES,
            dir: ".".to_owned(),
            path: "<stdin>".to_owned(),
        };
        let parse = parse_document_with_includes(src, Attributes::with_defaults(), &includes);
        assert_eq!(parse.syntax().text().to_string(), parse.source);
        assert_eq!(parse.source_map.original(&parse.source), src);
        parse
    }

    fn texts(doc: &Value) -> Vec<String> {
        let mut out = Vec::new();
        fn walk(v: &Value, out: &mut Vec<String>) {
            if v["name"] == "text" {
                out.push(v["value"].as_str().unwrap().to_owned());
            }
            if v["header"].is_object() {
                walk(&v["header"], out);
            }
            for key in ["title", "blocks", "inlines", "items", "principal"] {
                if let Some(a) = v[key].as_array() {
                    a.iter().for_each(|c| walk(c, out));
                }
            }
        }
        walk(doc, &mut out);
        out
    }

    /// A document can't allow itself to read URLs.
    #[test]
    fn urls_are_not_read() {
        let parse = parse(":allow-uri-read:\n\ninclude::https://example.org/a.adoc[]\n");
        assert!(
            parse
                .source
                .contains("link:https://example.org/a.adoc[role=include]")
        );
    }

    #[test]
    fn included_lines_are_parsed_in_place() {
        let p = parse("= Doc\n\ninclude::a.adoc[]\n\nafter");
        let doc = asg::document(&p);
        // the section of the included file takes the paragraph after the include
        assert_eq!(
            texts(&doc),
            ["Doc", "A", "from a", "from b", "after"].map(String::from)
        );
        // locations are in the file the lines come from
        let section = &doc["blocks"][0];
        assert_eq!(
            section["location"][0],
            json!({ "line": 1, "col": 1, "file": ["a.adoc"] })
        );
        let b = &section["blocks"][1]["location"][0];
        assert_eq!(
            b,
            &json!({ "line": 1, "col": 1, "file": ["a.adoc", "sub/b.adoc"] })
        );
        assert_eq!(
            section["blocks"][2]["location"][0],
            json!({ "line": 5, "col": 1 })
        );
    }

    #[test]
    fn missing_files() {
        // a missing file leaves a line that says so, which joins the paragraph around it
        let doc = asg::document(&parse("x\ninclude::nope.adoc[]\ny"));
        assert_eq!(
            texts(&doc),
            ["x\nUnresolved directive in <stdin> - include::nope.adoc[]\ny"]
        );
        // unless the include is optional
        let doc = asg::document(&parse("x\ninclude::nope.adoc[opts=optional]\ny"));
        assert_eq!(texts(&doc), ["x\ny"]);
    }

    #[test]
    fn selection_depth_and_leveloffset() {
        let doc = asg::document(&parse("include::tags.rb[tag=x]"));
        assert_eq!(texts(&doc), ["x"]);
        let doc = asg::document(&parse("include::tags.rb[lines=1;5]"));
        assert_eq!(texts(&doc), ["pre\npost"]);
        // an escaped directive is text
        let doc = asg::document(&parse("\\include::a.adoc[]"));
        assert_eq!(texts(&doc), ["include::a.adoc[]"]);
        // a file that includes itself stops at the maximum depth, where the line stays
        let p = parse("include::self.adoc[]");
        assert_eq!(texts(&asg::document(&p)), ["include::self.adoc[]"]);
        let files = p.source_map.inclusions.iter().filter(|i| i.path.is_some());
        assert_eq!(files.count(), 64);
        // a leveloffset applies to the lines of the file only
        let doc = asg::document(&parse("= D\n\ninclude::a.adoc[leveloffset=+1]\n\n== After"));
        assert_eq!(doc["blocks"][0]["level"], json!(2));
        assert_eq!(doc["blocks"][1]["level"], json!(1));
    }
}

#[test]
fn attribute_references_take_the_value_in_effect_where_they_are() {
    let doc = full(
        ":a: one\n:b: {a} two\n\n{a} {b} {missing} \\{a} {A}\n\n:a: three\n\n{a} {sp}x\n\n{set:s:1}\n{s} {counter:n} {counter:n}",
    );
    let texts: Vec<&Value> = doc["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| &b["inlines"][0]["value"])
        .collect();
    assert_eq!(
        texts,
        [
            &json!("one one two {missing} {a} one"),
            &json!("three  x"),
            &json!("1 1 2"),
        ]
    );
    // the value of an attribute entry has its references substituted
    assert_eq!(doc["attributes"]["b"], json!("one two"));
}

#[test]
fn links_and_cross_references() {
    // (variant, target, text) of each ref, the text being `-` for none
    fn refs(v: &Value, out: &mut Vec<(String, String, String)>) {
        match v {
            Value::Object(o) if o.get("name") == Some(&json!("ref")) => {
                let text: String = o["inlines"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| i["value"].as_str().unwrap_or("*"))
                    .collect();
                out.push((
                    o["variant"].as_str().unwrap().to_owned(),
                    o["target"].as_str().unwrap().to_owned(),
                    if text.is_empty() {
                        "-".to_owned()
                    } else {
                        text
                    },
                ));
            }
            Value::Object(o) => o.values().for_each(|x| refs(x, out)),
            Value::Array(a) => a.iter().for_each(|x| refs(x, out)),
            _ => {}
        }
    }
    let doc = full(
        ":url: https://x.org\n:base: link:\n\n\
         See (https://a.org/x), https://b.org[*B*^] and <https://c.org>.\n\
         link:rel/page.html[Page,role=r] mailto:me@x.io[Me, Hi] you@y.co.uk.\n\
         {url}/p[P] {base}file.html[] \\https://no.org\n\n\
         <<sec>> <<sec,Sec *1*>> xref:doc.adoc#frag[] <<other.adoc#>> xref:#f[F\\]]",
    );
    let mut out = Vec::new();
    refs(&doc, &mut out);
    let expected = [
        ("link", "https://a.org/x", "https://a.org/x"),
        ("link", "https://b.org", "*"),
        ("link", "https://c.org", "https://c.org"),
        ("link", "rel/page.html", "Page"),
        ("link", "mailto:me@x.io?subject=Hi", "Me"),
        ("link", "mailto:you@y.co.uk", "you@y.co.uk"),
        ("link", "https://x.org/p", "P"),
        ("link", "file.html", "file.html"),
        ("xref", "sec", "-"),
        ("xref", "sec", "Sec *"),
        ("xref", "doc#frag", "-"),
        ("xref", "other", "-"),
        ("xref", "f", "F]"),
    ];
    let expected: Vec<(String, String, String)> = expected
        .iter()
        .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
        .collect();
    assert_eq!(out, expected);
}

#[test]
fn inline_anchors_show_nothing_but_bibliography_anchors_their_label() {
    let doc = full(
        "a [[id]]b [[id2,Ref]] c anchor:x[X] \\[[no]]\n\n\
         [bibliography]\n== References\n\n* [[[b1]]] One\n* [[[b2,Two]]] Two\n. [[[c]]] Not",
    );
    assert_eq!(doc["blocks"][0]["inlines"], json!([text("a b  c  [[no]]")]));
    let items = &doc["blocks"][1]["blocks"][0]["items"];
    assert_eq!(items[0]["principal"], json!([text("[b1] One")]));
    assert_eq!(items[1]["principal"], json!([text("[Two] Two")]));
    // the ordered list, nested in the last item, is no bibliography list: `[[c]]` is an anchor
    // inside brackets
    assert_eq!(
        items[1]["blocks"][0]["items"][0]["principal"],
        json!([text("[] Not")])
    );
}

#[test]
fn passthroughs_keep_their_content_from_the_other_substitutions() {
    let doc = full(
        ":v: pass:[a < b]\n\n\
         +*a*+ ++_b_++ +++<i>+++ $${x}$$ pass:[*c*] \\+d+ a--b +e--f+\n\n\
         pass:q[*g*] [x-]+h+ stem:[x < y] {v}",
    );
    assert_eq!(
        doc["blocks"][0]["inlines"],
        json!([text("*a* _b_ <i> {x} *c* +d+ a\u{2014}\u{200b}b e--f")])
    );
    let strong = json!({
        "name": "span", "type": "inline", "variant": "strong", "form": "constrained",
        "inlines": [text("g")],
    });
    let code = json!({
        "name": "span", "type": "inline", "variant": "code", "form": "constrained",
        "inlines": [text("h")],
    });
    assert_eq!(
        doc["blocks"][1]["inlines"],
        json!([strong, text(" "), code, text(" x < y a < b")])
    );
}

#[test]
fn images_index_terms_and_footnotes_show_their_text() {
    let doc = full(
        "image:my_cool-pic.png[] image:x.png[*Alt*,200] icon:circle-o[2x] \
         ((Tigers)) (((Big cats))) indexterm2:[Lions] \\((a) b))\n\n\
         A.footnote:fn[Some\nnote.] B.footnote:fn[] C.footnote:[*x*]\n\n\
         kbd:[Ctrl+T]\n\n\
         :experimental:\n\n\
         kbd:[Ctrl++] btn:[OK] menu:File[Save > As] \"View > Zoom\"",
    );
    let strong = |value: &str| {
        json!({
            "name": "span", "type": "inline", "variant": "strong", "form": "constrained",
            "inlines": [text(value)],
        })
    };
    assert_eq!(
        doc["blocks"][0]["inlines"],
        json!([
            text("my cool pic "),
            strong("Alt"),
            text(" circle o Tigers  Lions ((a) b))"),
        ])
    );
    assert_eq!(
        doc["blocks"][1]["inlines"],
        json!([text("A.Some note. B.Some note. C."), strong("x")])
    );
    assert_eq!(doc["blocks"][2]["inlines"], json!([text("kbd:[Ctrl+T]")]));
    assert_eq!(
        doc["blocks"][3]["inlines"],
        json!([text("Ctrl++ OK File > Save > As View > Zoom")])
    );
}

#[test]
fn macros_in_attribute_values_are_found() {
    let doc = full(":u: https://x.org[Text]\n:fn: footnote:[Note.]\n\nsee {u}{fn} now");
    let link = json!({
        "name": "ref", "type": "inline", "variant": "link", "target": "https://x.org",
        "inlines": [text("Text")],
    });
    assert_eq!(
        doc["blocks"][0]["inlines"],
        json!([text("see "), link, text("Note. now")])
    );
}

#[test]
fn block_attribute_lists_substitute_references_and_merge_like_asciidoctor() {
    let doc = full(
        ":r: big\n:u: http://x\n\n[.{r},role=b]\ntext\n\n\
         [.r]\nimage::{u}/my_cool-pic.png[role=s,opts=inline]\n\n[A tiger]\nimage::x.png[]",
    );
    assert_eq!(doc["blocks"][0]["metadata"]["roles"], json!(["b", "big"]));
    let image = &doc["blocks"][1];
    assert_eq!(image["target"], json!("http://x/my_cool-pic.png"));
    assert_eq!(image["metadata"]["roles"], json!(["s"]));
    assert_eq!(image["metadata"]["options"], json!(["inline"]));
    assert_eq!(image["metadata"]["attributes"]["alt"], json!("my cool pic"));
    assert_eq!(
        image["metadata"]["attributes"]["default-alt"],
        json!("my cool pic")
    );
    assert_eq!(
        doc["blocks"][2]["metadata"]["attributes"]["alt"],
        json!("A tiger")
    );
}

#[test]
fn checklists_and_callout_ids() {
    let doc = full(
        "* [x] done\n* [ ] todo\n* plain\n\n\
         ----\na <1>\nb <2> <1>\n----\n<1> one\n<2> two",
    );
    let list = &doc["blocks"][0];
    assert_eq!(list["metadata"]["options"], json!(["checklist"]));
    assert_eq!(
        list["items"][0]["metadata"]["attributes"],
        json!({"checkbox": "", "checked": ""})
    );
    assert_eq!(list["items"][0]["principal"], json!([text("done")]));
    assert_eq!(
        list["items"][1]["metadata"]["attributes"],
        json!({"checkbox": ""})
    );
    assert!(list["items"][2].get("metadata").is_none());
    let colist = &doc["blocks"][2];
    assert_eq!(
        colist["items"][0]["metadata"]["attributes"]["coids"],
        json!("CO1-1 CO1-3")
    );
    assert_eq!(
        colist["items"][1]["metadata"]["attributes"]["coids"],
        json!("CO1-2")
    );
}

#[test]
fn hard_line_breaks_drop_their_plus() {
    let doc = full("Roses are red, +\nviolets *blue +\nand* x +\nend +\n\n[%hardbreaks]\na +\nb +");
    let strong = json!({
        "name": "span", "type": "inline", "variant": "strong", "form": "constrained",
        "inlines": [text("blue\nand")],
    });
    assert_eq!(
        doc["blocks"][0]["inlines"],
        json!([text("Roses are red,\nviolets "), strong, text(" x\nend")])
    );
    // with the option, the last line keeps its ` +`
    assert_eq!(doc["blocks"][1]["inlines"], json!([text("a\nb +")]));
}

#[test]
fn list_item_lines_lose_their_common_indentation() {
    let principal = |src: &str| full(src)["blocks"][0]["items"][0]["principal"].clone();
    assert_eq!(principal("* a\n  b\n    c"), json!([text("a\nb\n  c")]));
    assert_eq!(
        principal("term::\n  desc\n  more"),
        json!([text("desc\nmore")])
    );
    // only when the first of the lines is indented
    assert_eq!(principal("* x\ny\n  z"), json!([text("x\ny\n  z")]));
}

#[test]
fn header_lines_set_attributes() {
    let doc = full(
        "= The Title\nKismet R. Lee <k@x.org>; B_C Steppenwolf\nv8.3, July 29, 2025: Summer\n\n\
         {doctitle}: {author} {firstname} {middlename} {lastname} {authorinitials} \
         {author_2} {authorcount} {revnumber} {revdate} {revremark}",
    );
    assert_eq!(
        doc["blocks"][0]["inlines"],
        json!([text(
            "The Title: Kismet R. Lee Kismet R. Lee KRL B C Steppenwolf 2 8.3 \
             July 29, 2025 Summer"
        )])
    );
    assert_eq!(doc["header"]["authors"][0]["address"], json!("k@x.org"));
    assert_eq!(
        doc["header"]["authors"][1]["fullname"],
        json!("B C Steppenwolf")
    );
    let doc = full("= T\n:author: Kismet Lee\n\n{firstname} {lastname}");
    assert_eq!(doc["blocks"][0]["inlines"], json!([text("Kismet Lee")]));
    assert_eq!(doc["header"]["authors"][0]["initials"], json!("KL"));
}

#[test]
fn ordered_lists_start_at_their_first_marker() {
    let start = |src: &str| full(src)["blocks"][0]["metadata"]["attributes"]["start"].clone();
    assert_eq!(start("4. a\n5. b"), json!("4"));
    assert_eq!(start("c. a"), json!("3"));
    assert_eq!(start("iv) a"), json!("4"));
    assert_eq!(start("[start=7]\n4. a"), json!("7"));
    assert_eq!(start("1. a"), Value::Null);
}

#[test]
fn tables_count_their_columns_and_rows_like_asciidoctor() {
    let attributes = |src: &str| full(src)["blocks"][0]["metadata"]["attributes"].clone();
    let counts = |src: &str| {
        let a = attributes(src);
        (a["colcount"].clone(), a["rowcount"].clone())
    };
    // the first line sets the columns; a blank line after it makes it the header
    assert_eq!(
        counts("|===\n|A |B\n\n|c |d\n|==="),
        (json!("2"), json!("2"))
    );
    // one cell per line: one column, unless `cols` says otherwise
    assert_eq!(counts("|===\n|a\n|b\n|==="), (json!("1"), json!("2")));
    assert_eq!(
        counts("[cols=2*]\n|===\n|a\n|b\n|c\n|==="),
        (json!("2"), json!("1"))
    );
    // spans and repeats
    assert_eq!(
        counts("|===\n|a 2.2+|b |c\n|d\n|e |f\n|==="),
        (json!("4"), json!("2"))
    );
    assert_eq!(counts("|===\n3*|x |y\n|z\n|==="), (json!("4"), json!("1")));
    // a spec needs a space in front of it
    assert_eq!(counts("|===\n|a|2+|b\n|==="), (json!("3"), json!("1")));
    // csv and dsv
    let csv = attributes(",===\na,\"b,c\"\nd,\"e\nf\"\n,===");
    assert_eq!(
        (&csv["colcount"], &csv["rowcount"], &csv["format"]),
        (&json!("2"), &json!("2"), &json!("csv"))
    );
    assert_eq!(counts(":===\na:b\\:c\n:==="), (json!("2"), json!("1")));
    let a = attributes("[%rotate,width=40%]\n|===\n|a\n|===");
    assert_eq!(
        (&a["tablepcwidth"], &a["orientation"]),
        (&json!("40"), &json!("landscape"))
    );
}

#[test]
fn table_cells_are_in_the_tree() {
    let parse = parse_document("|===\n|a 2+|b\n// c\n|d\n|===", Attributes::with_defaults());
    let cells: Vec<String> = parse
        .syntax()
        .descendants()
        .filter(|n| n.kind() == asciidocrs_parser::SyntaxKind::TABLE_CELL)
        .map(|n| n.text().to_string())
        .collect();
    assert_eq!(cells, ["|a ", "2+|b\n// c\n", "|d\n"]);
}

#[test]
fn captions_follow_asciidoctor() {
    let caption = |src: &str| full(src)["blocks"][0]["metadata"]["attributes"]["caption"].clone();
    // a titled table or image takes it as its caption; other blocks keep the attribute
    assert_eq!(caption(".T\n[caption=\"A \"]\n|===\n|a\n|==="), Value::Null);
    assert_eq!(caption("[caption=\"A \"]\n|===\n|a\n|==="), json!("A "));
    assert_eq!(caption(".T\n[caption=\"A \"]\nimage::a.png[]"), Value::Null);
    assert_eq!(caption(".T\n[caption=\"A \"]\n----\nx\n----"), json!("A "));
    // an admonition takes it as its label
    assert_eq!(
        full("[caption=\"A \"]\nNOTE: x")["blocks"][0]["metadata"],
        Value::Null
    );
    // a collapsible example has none
    assert_eq!(
        caption("[%collapsible,caption=A]\n====\nx\n===="),
        json!("")
    );
}

#[test]
fn compat_mode_has_the_quotes_of_asciidoc_py() {
    let inlines =
        |src: &str| full(&format!(":compat-mode:\n\n{src}"))["blocks"][0]["inlines"].clone();
    let names = |src: &str| -> Vec<String> {
        inlines(src)
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                format!(
                    "{}:{}",
                    i["name"].as_str().unwrap(),
                    i["variant"].as_str().unwrap_or("")
                )
            })
            .collect()
    };
    assert_eq!(names("'em'"), ["span:emphasis"]);
    assert_eq!(names("+mono+"), ["span:code"]);
    assert_eq!(names("++mono++"), ["span:code"]);
    // `text` is a monospace passthrough: no quotes inside
    assert_eq!(inlines("`a *b*`")[0]["inlines"][0]["value"], json!("a *b*"));
    assert_eq!(inlines("``a''")[0]["value"], json!("\u{201c}a\u{201d}"));
    // without compat mode, none of these
    assert_eq!(
        full("'em' +mono+")["blocks"][0]["inlines"][0]["name"],
        json!("text")
    );
}

#[test]
fn header_attribute_values_are_stored_escaped() {
    let attributes =
        full("= T\n:a: x<y\n:b: {a} {amp}\n:c: pass:[x<y]\n\n{a}")["attributes"].clone();
    assert_eq!(attributes["a"], json!("x&lt;y"));
    assert_eq!(attributes["b"], json!("x&lt;y &"));
    assert_eq!(attributes["c"], json!("x<y"));
}

#[test]
fn block_images_get_the_imagesdir_where_they_are() {
    let doc = full(
        ":imagesdir: img\n\nimage::a.png[]\n\nimage::b.png[imagesdir=x]\n\n:imagesdir!:\n\nimage::c.png[]",
    );
    let dir = |k: usize| doc["blocks"][k]["metadata"]["attributes"]["imagesdir"].clone();
    assert_eq!(
        (dir(0), dir(1), dir(2)),
        (json!("img"), json!("x"), Value::Null)
    );
}

#[test]
fn counters_in_attribute_entries_and_lists_count_once() {
    let doc = full(
        ":n: {counter:n}\n== S{n}\n\n:n: {counter:n}\n== S{n}\n\n.T\n[caption=\"Ex {counter:x:A}: \"]\n====\na\n====\n\n.U\n[caption=\"Ex {counter:x:A}: \"]\n====\nb\n====",
    );
    let title = |k: usize| doc["blocks"][k]["title"][0]["value"].clone();
    assert_eq!((title(0), title(1)), (json!("S1"), json!("S2")));
    let blocks = doc["blocks"][1]["blocks"].clone();
    let caption = |k: usize| blocks[k]["metadata"]["attributes"]["caption"].clone();
    assert_eq!((caption(0), caption(1)), (json!("Ex A: "), json!("Ex B: ")));
}

#[test]
fn block_subs_change_what_the_text_gets() {
    let first = |src: &str| full(src)["blocks"][0]["inlines"][0].clone();
    // a listing with quotes: markup, the blank lines around it dropped
    assert_eq!(
        first("[subs=+quotes]\n----\n\n*b* x\n----")["variant"],
        json!("strong")
    );
    // verse has the normal substitutions
    assert_eq!(
        first("[verse]\n____\n*b*\n____")["variant"],
        json!("strong")
    );
    // none: the text as written, character references as HTML shows them
    assert_eq!(first("[subs=none]\n*b* &amp;")["value"], json!("*b* &"));
    // no replacements
    assert_eq!(
        first("[subs=\"-replacements\"]\na -- b")["value"],
        json!("a -- b")
    );
    // a passthrough block with attributes
    assert_eq!(
        first("[subs=attributes]\n++++\n{lt}\n++++")["value"],
        json!("<")
    );
}

#[test]
fn a_link_in_an_attribute_value_does_not_end_a_footnote() {
    let doc = full(":l: https://x.y[text]\n\nA{empty}footnote:[see {l} here].");
    let inlines = doc["blocks"][0]["inlines"].as_array().unwrap().clone();
    assert!(
        inlines
            .iter()
            .all(|i| !i["value"].as_str().unwrap_or("").contains("footnote:"))
    );
}

#[test]
fn attribute_values_continue_over_lines() {
    let attributes =
        full("= T\n:a: one \\\n  two \\\n three\n:b: x + \\\ny\n:c: z +\n\n")["attributes"].clone();
    assert_eq!(attributes["a"], json!("one two three"));
    assert_eq!(attributes["b"], json!("x +\ny"));
    assert_eq!(attributes["c"], json!("z"));
}

#[test]
fn verbatim_blocks_take_indent_and_tabsize() {
    let doc = full(
        "[source,indent=2]\n----\n    a\n      b\n----\n\n:tabsize: 4\n\n....\n\tx\ty\n....\n\n[indent=0]\n  kept\n",
    );
    assert_eq!(doc["blocks"][0]["inlines"][0]["value"], json!("  a\n    b"));
    assert_eq!(doc["blocks"][1]["inlines"][0]["value"], json!("    x   y"));
    // an indented literal paragraph only loses its common indentation
    assert_eq!(doc["blocks"][2]["inlines"][0]["value"], json!("kept"));
}

#[test]
fn source_blocks_get_attributes_from_the_document() {
    let doc = full(
        ":source-language: ruby\n:source-indent: 0\n:source-linenums-option:\n\n----\n  x\n----\n\n[listing]\n----\n  y\n----\n\n```rb,linenums\nz\n```\n",
    );
    let first = &doc["blocks"][0];
    assert_eq!(first["inlines"][0]["value"], json!("x"));
    assert_eq!(first["metadata"]["attributes"]["indent"], json!("0"));
    assert_eq!(first["metadata"]["options"], json!(["linenums"]));
    // `[listing]` makes it a listing, not a source block
    assert_eq!(doc["blocks"][1]["inlines"][0]["value"], json!("  y"));
    assert!(
        doc["blocks"][1]
            .get("metadata")
            .is_none_or(|m| m["options"] == json!([]))
    );
    assert_eq!(doc["blocks"][2]["metadata"]["options"], json!(["linenums"]));
}

#[test]
fn callouts_follow_the_line_comment_of_their_block() {
    let doc = full(
        "[line-comment=%]\n----\na % <1>\nb // <2>\n----\n<1> x\n<2> y\n\n:line-comment: ;\n\n----\nc ; <1>\n----\n",
    );
    assert_eq!(
        doc["blocks"][0]["inlines"][0]["value"],
        json!("a <1>\nb // <2>")
    );
    // the document attribute doesn't count
    assert_eq!(doc["blocks"][2]["inlines"][0]["value"], json!("c ; <1>"));
}

#[test]
fn the_doctitle_attribute_gives_the_document_title() {
    let doc = full(":doctitle: The *Title*\n\ntext");
    assert_eq!(doc["header"]["title"][0]["value"], json!("The "));
    assert_eq!(doc["header"]["title"][1]["variant"], json!("strong"));
    let doc = full("= Real\n:doctitle: Over\n\ntext");
    assert_eq!(
        doc["header"]["title"],
        json!([{"name": "text", "type": "string", "value": "Over"}])
    );
    let doc = full("= Real\n:doctitle!:\n\ntext");
    assert_eq!(
        doc["header"]["title"],
        json!([{"name": "text", "type": "string", "value": "Real"}])
    );
}

#[test]
fn hide_uri_scheme_drops_the_scheme_of_bare_links_where_it_is_set() {
    let doc = full("https://a.org\n\n:hide-uri-scheme:\n\nhttps://b.org and link:irc://c.org[]\n");
    assert_eq!(
        doc["blocks"][0]["inlines"][0]["inlines"][0]["value"],
        json!("https://a.org")
    );
    assert_eq!(
        doc["blocks"][1]["inlines"][0]["inlines"][0]["value"],
        json!("b.org")
    );
    assert_eq!(
        doc["blocks"][1]["inlines"][2]["inlines"][0]["value"],
        json!("c.org")
    );
}

#[test]
fn cross_references_by_title_or_reftext_resolve_to_the_id() {
    let doc =
        full("[#inst]\n== Install\n\n<<Install>> <<Ref C>> <<Missing One>>\n\n[[c,Ref C]]\n== X\n");
    let inlines = &doc["blocks"][0]["blocks"][0]["inlines"];
    assert_eq!(inlines[0]["target"], json!("inst"));
    assert_eq!(inlines[2]["target"], json!("c"));
    assert_eq!(inlines[4]["target"], json!("Missing One"));
}

#[test]
fn a_setext_document_title_implies_compat_mode() {
    let doc = full("Title\n=====\n\n'emphasis'\n");
    assert_eq!(doc["blocks"][0]["inlines"][0]["variant"], json!("emphasis"));
}

#[test]
fn an_anchor_ending_a_section_title_gives_its_id() {
    let doc = full("== Install [[installation]]\n\n[#z]\n== C [[c]]\n\n[id=]\n== E\n");
    let install = &doc["blocks"][0];
    assert_eq!(install["id"], json!("installation"));
    assert_eq!(install["title"][0]["value"], json!("Install"));
    // the block's own id wins, and the anchor stays in the title
    assert_eq!(doc["blocks"][1]["id"], json!("z"));
    assert_eq!(doc["blocks"][1]["title"][0]["value"], json!("C "));
    assert!(doc["blocks"][2].get("id").is_none());
}

#[test]
fn text_read_from_an_attribute_list_is_on_one_line() {
    let doc = full("https://e.com[Foo\nBar,role=x] https://e.com[Foo\nBar] image:t.png[A\nB]");
    let inlines = &doc["blocks"][0]["inlines"];
    assert_eq!(inlines[0]["inlines"][0]["value"], json!("Foo Bar"));
    assert_eq!(inlines[2]["inlines"][0]["value"], json!("Foo\nBar"));
    // the alt text of the image joins the space before it
    assert_eq!(inlines[3]["value"], json!(" A B"));
}

#[test]
fn references_that_drop_their_line() {
    let doc = full(
        "Line 1\nLine 2: {set:a!}gone\nLine 3\n\n:attribute-missing: drop-line\n\nA\nB {nope} *x*\nC\n",
    );
    assert_eq!(
        doc["blocks"][0]["inlines"][0]["value"],
        json!("Line 1\nLine 3")
    );
    assert_eq!(doc["blocks"][1]["inlines"][0]["value"], json!("A\nC"));
}

#[test]
fn a_counter_on_a_locked_attribute_counts_from_its_value() {
    let doc = full("{counter:max-include-depth:128} is one more than {max-include-depth}");
    assert_eq!(
        doc["blocks"][0]["inlines"][0]["value"],
        json!("65 is one more than 64")
    );
}

#[test]
fn attribute_lines_see_the_entries_above_them() {
    let doc = full("----\nx\n----\n:m: +quotes\n\n[subs=\"{m}\"]\n----\n*b*\n----\n");
    assert_eq!(doc["blocks"][1]["inlines"][0]["variant"], json!("strong"));
}

#[test]
fn a_list_continuation_ends_a_paragraph_outside_lists_too() {
    // `read_paragraph_lines` breaks at `+`, which is then a paragraph of its own
    assert_eq!(skeleton("normal text\n+\n"), json!([para(), para()]));
}

#[test]
fn directives_in_comments_are_not_processed() {
    // a comment block or paragraph is read with `skip_processing`
    assert_eq!(
        skeleton(".title\n////\nifdef::asciidoctor[////]\n////\nshown\n"),
        json!([para()])
    );
    assert_eq!(
        skeleton("[comment]\nfirst\nifdef::asciidoctor[////]\n\nshown\n"),
        json!([para()])
    );
}

#[test]
fn conditionals_as_asciidoctor_reads_them() {
    // text in an endif closes nothing
    assert_eq!(skeleton("ifdef::x[]\na\nendif::x[t]\nb\n"), json!([]));
    // a malformed directive while skipping opens nothing
    assert_eq!(
        skeleton("ifdef::x[]\na\nifdef::[]\nb\nendif::[]\nc\n"),
        json!([para()])
    );
    // a missing attribute is dropped from an ifeval expression
    assert_eq!(
        skeleton("ifeval::['{foo}' == '']\na\nendif::[]\n"),
        json!([para()])
    );
    assert_eq!(skeleton("ifeval::[{foo} == 0]\na\nendif::[]\n"), json!([]));
    // a comparison Ruby can't make skips the content
    assert_eq!(skeleton("ifeval::[2.1 > true]\na\nendif::[]\n"), json!([]));
}

#[test]
fn discrete_headings() {
    // setext, with a directive between the title and its underline
    assert_eq!(
        skeleton("[discrete]\nTitle\nifdef::asciidoctor[]\n-----\nendif::[]\n"),
        json!([{ "name": "heading", "level": 1 }])
    );
    // leveloffset applies
    assert_eq!(
        skeleton(":leveloffset: 1\n\n[float]\n= Title\n"),
        json!([{ "name": "heading", "level": 1 }])
    );
}

#[test]
fn a_block_macro_whose_target_drops_its_line_is_dropped() {
    assert_eq!(
        skeleton(":attribute-missing: drop-line\n\nimage::{bogus}[]\n"),
        json!([])
    );
    assert_eq!(
        skeleton(":attribute-missing: drop-line\n\nimage::{empty}[]\n"),
        json!([{ "name": "image", "form": "macro" }])
    );
}

// `Parser.read_lines_for_list_item`, as Ruby's test suite exercises it

#[test]
fn a_dangling_continuation_before_a_sibling_item_goes() {
    let expected: Value = serde_json::from_str(r#"[{"name": "list", "variant": "unordered", "marker": "*", "items": [{"name": "listItem", "marker": "*", "blocks": [{"name": "paragraph"}]}, {"name": "listItem", "marker": "*"}]}]"#).unwrap();
    assert_eq!(skeleton("* one\n+\npara\n+\n* two\n"), expected);
}

#[test]
fn a_comment_line_then_a_continuation_stays_in_the_item() {
    let expected: Value = serde_json::from_str(r#"[{"name": "list", "variant": "unordered", "marker": "-", "items": [{"name": "listItem", "marker": "-", "blocks": [{"name": "paragraph"}]}, {"name": "listItem", "marker": "-"}]}]"#).unwrap();
    assert_eq!(skeleton("- one\n// comment\n+\npara\n\n- two\n"), expected);
}

#[test]
fn a_callout_list_after_a_blank_line_is_no_nested_list() {
    let expected: Value = serde_json::from_str(r#"[{"name": "list", "variant": "unordered", "marker": "*", "items": [{"name": "listItem", "marker": "*"}]}, {"name": "list", "variant": "callout", "marker": "<1>", "items": [{"name": "listItem", "marker": "<1>"}]}]"#).unwrap();
    assert_eq!(skeleton("* foo\n  bar <1>\n\n<1> callout\n"), expected);
}

#[test]
fn a_term_without_text_takes_a_block_macro_line_as_text() {
    let expected: Value = serde_json::from_str(
        r#"[{"name": "dlist", "marker": "::", "items": [{"name": "dlistItem", "marker": "::"}]}]"#,
    )
    .unwrap();
    assert_eq!(skeleton("term::\nimage::x.png[]\n"), expected);
}

#[test]
fn a_term_without_text_takes_a_title_line_as_text() {
    let expected: Value = serde_json::from_str(
        r#"[{"name": "dlist", "marker": "::", "items": [{"name": "dlistItem", "marker": "::"}]}]"#,
    )
    .unwrap();
    assert_eq!(skeleton("term::\n.Title\ntext\n"), expected);
}

#[test]
fn a_paragraph_after_a_continuation_runs_over_list_lines() {
    let expected: Value = serde_json::from_str(r#"[{"name": "list", "variant": "unordered", "marker": "*", "items": [{"name": "listItem", "marker": "*", "blocks": [{"name": "paragraph"}]}]}]"#).unwrap();
    assert_eq!(skeleton("* a\n+\npara\n** b\n"), expected);
}

#[test]
fn a_placeholder_continuation_attaches_in_the_nested_list() {
    let expected: Value = serde_json::from_str(r#"[{"name": "dlist", "marker": "::", "items": [{"name": "dlistItem", "marker": "::", "blocks": [{"name": "list", "variant": "unordered", "marker": "*", "items": [{"name": "listItem", "marker": "*", "blocks": [{"name": "listing", "form": "delimited", "delimiter": "----"}]}, {"name": "listItem", "marker": "*"}]}]}]}]"#).unwrap();
    assert_eq!(
        skeleton("B::\n\n* a\n+\n[source]\n----\ncode\n----\n* b\n"),
        expected
    );
}

#[test]
fn a_dangling_continuation_before_a_sibling_term_goes() {
    let expected: Value = serde_json::from_str(r#"[{"name": "dlist", "marker": "::", "items": [{"name": "dlistItem", "marker": "::", "blocks": [{"name": "paragraph"}]}, {"name": "dlistItem", "marker": "::"}]}]"#).unwrap();
    assert_eq!(
        skeleton("term1:: def1\n+\nmore\n+\nterm2:: def2\n"),
        expected
    );
}

#[test]
fn a_comment_line_between_a_term_and_its_text() {
    let expected: Value = serde_json::from_str(r#"[{"name": "section", "level": 1, "blocks": [{"name": "dlist", "marker": "::", "items": [{"name": "dlistItem", "marker": "::"}]}]}]"#).unwrap();
    assert_eq!(skeleton("== S\n\nterm1::\n// comment\ndef1\n"), expected);
}
