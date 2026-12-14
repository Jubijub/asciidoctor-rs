//! Block structure of the ASG for cases where Asciidoctor (Ruby) behaves in ways that are easy
//! to get wrong. Each expectation was checked against the Ruby TCK adapter
//! (`tck/adapters/asciidoctor-ruby/adapter.rb`), keeping only the block skeleton.

use asciidoc_parser::{Attributes, asg, parse_document};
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
    let doc = asg::document(&parse, src);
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
    let doc = asg::document(&parse, "a::\nb:: both\n");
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
    let block = &asg::document(&parse, src)["blocks"][0];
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
    let para = &asg::document(&parse, src)["blocks"][0];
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
    strip(&asg::document(&parse, src))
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
