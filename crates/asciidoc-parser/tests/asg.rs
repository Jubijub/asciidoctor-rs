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
    let doc = asg::document(&parse.syntax(), src);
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
    let doc = asg::document(&parse.syntax(), "a::\nb:: both\n");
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
    let block = &asg::document(&parse.syntax(), src)["blocks"][0];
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
    let para = &asg::document(&parse.syntax(), src)["blocks"][0];
    assert_eq!(
        para["location"],
        json!([{ "line": 1, "col": 1 }, { "line": 1, "col": 13 }])
    );
    assert_eq!(
        para["inlines"][1]["location"],
        json!([{ "line": 1, "col": 6 }, { "line": 1, "col": 13 }])
    );
}
