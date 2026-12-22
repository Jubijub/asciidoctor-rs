//! The rules of the formatter and the linter, numbered once for both: `AD0xx` for style
//! (what `asciidocrs-format` changes, which `asciidocrs-lint` reports), `AD1xx` for meaning
//! (reported by the linter only). A rule is named by its code or its name, in the
//! configuration (`[format] ignore`, `[lint] select`/`ignore`) and in inline comments.

/// A rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub code: &'static str,
    pub name: &'static str,
    /// Whether the linter runs it when the configuration doesn't select rules.
    pub default: bool,
    /// Whether `asciidocrs-format` fixes what it finds (and can be told not to with
    /// `[format] ignore`).
    pub fixable: bool,
    pub summary: &'static str,
}

const fn rule(
    code: &'static str,
    name: &'static str,
    default: bool,
    fixable: bool,
    summary: &'static str,
) -> Rule {
    Rule {
        code,
        name,
        default,
        fixable,
        summary,
    }
}

/// The rules, by code.
pub const RULES: &[Rule] = &[
    rule(
        "AD001",
        "trailing-whitespace",
        true,
        true,
        "Whitespace at the end of a line (Asciidoctor ignores it)",
    ),
    rule(
        "AD002",
        "multiple-blank-lines",
        true,
        true,
        "More than one blank line in a row between blocks",
    ),
    rule(
        "AD003",
        "blocks-without-blank-line",
        true,
        true,
        "Two blocks with no blank line between them (a callout list under its block aside)",
    ),
    rule(
        "AD004",
        "heading-style",
        true,
        true,
        "A section title that isn't in the `== Title` form (setext, Markdown `#`, a closing \
         marker, several spaces after the marker)",
    ),
    rule(
        "AD005",
        "blank-lines-at-edges",
        true,
        true,
        "Blank lines at the start or the end of the document",
    ),
    rule(
        "AD006",
        "missing-final-newline",
        true,
        true,
        "The document doesn't end with a line terminator",
    ),
    rule(
        "AD007",
        "line-too-long",
        false,
        false,
        "A line of prose longer than the line width (`prose-wrap` lays prose out)",
    ),
    rule(
        "AD009",
        "delimiter-length",
        true,
        true,
        "A block delimiter longer than it needs to be (four characters, more only to keep \
         nested blocks of the same kind apart)",
    ),
    rule(
        "AD010",
        "list-markers",
        true,
        true,
        "List markers not in the canonical form: `*`, `**`... by nesting for unordered lists, \
         `.` for an ordered list numbered 1, 2, 3...",
    ),
    rule(
        "AD011",
        "table-alignment",
        true,
        true,
        "The cells of a table whose rows are on one line each not aligned in columns",
    ),
    rule(
        "AD101",
        "section-level-skip",
        true,
        false,
        "A section more than one level below its parent (Asciidoctor: section title out of \
         sequence)",
    ),
    rule(
        "AD102",
        "level-0-section",
        true,
        false,
        "A level-0 section (`= Title`) in a document that isn't a book",
    ),
    rule(
        "AD103",
        "duplicate-id",
        true,
        false,
        "An id given to more than one element",
    ),
    rule(
        "AD104",
        "unresolved-xref",
        true,
        false,
        "A cross reference to an id the document doesn't have",
    ),
    rule(
        "AD105",
        "undefined-attribute",
        true,
        false,
        "A reference to an attribute that isn't set where it is",
    ),
    rule(
        "AD106",
        "unterminated-block",
        true,
        false,
        "A delimited block without its closing delimiter",
    ),
    rule(
        "AD107",
        "preprocessor",
        true,
        false,
        "An error of the preprocessor (an include that can't be read, an unterminated \
         conditional...)",
    ),
    rule(
        "AD108",
        "image-alt",
        false,
        false,
        "An image without alt text",
    ),
    rule(
        "AD109",
        "list-item-index",
        true,
        false,
        "An ordered list item numbered out of sequence (Asciidoctor: list item index: expected \
         N, got M)",
    ),
    rule(
        "AD110",
        "callouts",
        true,
        false,
        "A callout list item out of sequence or without its callout, or a callout without \
         its item",
    ),
    rule(
        "AD111",
        "dropped-table-cell",
        true,
        false,
        "Table cells Asciidoctor drops: a row with more cells than columns, or an incomplete \
         last row",
    ),
    rule(
        "AD112",
        "footnote",
        true,
        false,
        "A reference to a footnote that doesn't exist, or the deprecated `footnoteref` macro",
    ),
    rule(
        "AD113",
        "style-shorthand",
        true,
        false,
        "An empty `#id` or `.role`, or several ids, in a block attribute list",
    ),
    rule(
        "AD114",
        "duplicate-section-title",
        false,
        false,
        "Two sections with the same title",
    ),
    rule(
        "AD115",
        "empty-section",
        false,
        false,
        "A section with no content before its first subsection or the next section",
    ),
    rule(
        "AD116",
        "unused-attribute",
        false,
        false,
        "An attribute the document sets but never refers to (not one Asciidoctor reads)",
    ),
    rule(
        "AD118",
        "experimental-macro",
        true,
        false,
        "A `kbd:`, `btn:` or `menu:` macro without the `experimental` attribute, which \
         Asciidoctor needs to read it (else it shows as written)",
    ),
    rule(
        "AD119",
        "overlapping-markup",
        true,
        false,
        "Formatting marks that overlap (`*a _b* c_`, a `~` in one code span and the next `~` \
         outside): Asciidoctor writes badly nested HTML",
    ),
    rule(
        "AD120",
        "long-code-fence",
        true,
        false,
        "A Markdown code fence of more than three backticks, which AsciiDoc reads as a \
         paragraph",
    ),
    rule(
        "AD117",
        "empty-link-text",
        false,
        false,
        "A `link:` or `mailto:` macro with empty text, which shows its target",
    ),
];

/// The rule with this code or name.
pub fn find_rule(key: &str) -> Option<&'static Rule> {
    RULES
        .iter()
        .find(|r| r.code.eq_ignore_ascii_case(key) || r.name == key)
}

/// The codes of rules named by codes or names (`ALL` for every rule); an error for an
/// unknown one.
pub fn resolve(keys: &[String]) -> Result<Vec<&'static str>, String> {
    let mut codes = Vec::new();
    for key in keys {
        if key.eq_ignore_ascii_case("all") {
            codes.extend(RULES.iter().map(|r| r.code));
        } else {
            codes.push(
                find_rule(key)
                    .ok_or_else(|| format!("unknown rule: {key}"))?
                    .code,
            );
        }
    }
    Ok(codes)
}
