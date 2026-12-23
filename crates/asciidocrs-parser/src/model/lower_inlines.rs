//! Lowering of inline markup: text with the replacements applied and attribute references
//! substituted, spans, links and cross references, the other macros, passthroughs.

use std::collections::BTreeMap;

use super::{
    Inline, Loc, Lowering, RefVariant, XrefTarget, content_range, default_alt, end_of,
    inline_context, plain_text, relocate, start_of, title_anchor, token_loc, token_of,
};
use crate::ast::{self, AstNode, Inline as AstInline};
use crate::attributes::{DROP, DROP_LINE};
use crate::include::ASCIIDOC_EXTENSIONS;
use crate::inline::Subs;
use crate::subs::{self, Edge};
use crate::syntax::{SyntaxElement, SyntaxKind::*, SyntaxToken};

impl Lowering<'_> {
    /// Lowers the inlines of a block's text, which got `subs`: the replacements only if they
    /// are in; without the special characters, the text is raw.
    pub(super) fn subbed_inlines(&self, inlines: &[AstInline], subs: Subs) -> Vec<Inline> {
        let mut values = self.inlines_with(inlines, false, subs.replacements);
        if !subs.specialchars {
            mark_raw(&mut values);
        }
        values
    }

    /// Lowers the inlines of a text (a paragraph, a title, ...).
    pub(super) fn inlines(&self, inlines: &[AstInline]) -> Vec<Inline> {
        self.inlines_with(inlines, false, true)
    }

    /// Lowers inlines; `nested` when they are the content of a span, which Asciidoctor
    /// renders between HTML tags. The replacements are applied to the text if `replace` (they
    /// are not in a passthrough without them).
    fn inlines_with(&self, inlines: &[AstInline], nested: bool, replace: bool) -> Vec<Inline> {
        let mut out: Vec<Inline> = Vec::new();
        let edge = |at_edge: bool| {
            if at_edge && !nested {
                Edge::Text
            } else {
                Edge::Tag
            }
        };
        // Text and attribute references make one string, as in Asciidoctor, where the
        // replacements run after the references are substituted.
        let mut run: Option<TextRun> = None;
        for (i, inline) in inlines.iter().enumerate() {
            // An anchor or a hard line break is a node of its own, which stands in the text
            // as a mark; a concealed index term shows nothing.
            let node = match inline {
                AstInline::Macro(m) if m.is_anchor() => {
                    let (id, reftext) = m.anchor_with(&|t| self.resolved_text(t));
                    Some(Inline::Anchor {
                        id,
                        reftext,
                        bibliography: m.is_bibliography_anchor(),
                        location: content_range(m.syntax()),
                    })
                }
                AstInline::Break(token) => Some(Inline::Break {
                    location: Some(token_loc(token)),
                }),
                AstInline::Macro(m) if m.is_concealed_indexterm() => Some(concealed_indexterm(m)),
                _ => None,
            };
            if let Some(node) = node {
                let r = run.get_or_insert_with(|| TextRun::new(replace));
                r.value.push(NODE_MARK);
                r.nodes.push(node);
                continue;
            }
            let piece = match inline {
                AstInline::Text { value, first, last } => {
                    Some((value.clone(), first.clone(), last.clone()))
                }
                AstInline::Reference(token) => {
                    let mut value = self
                        .reference_values
                        .get(&start_of(token))
                        .cloned()
                        .unwrap_or_else(|| token.text().to_owned());
                    // `{lt}`, `{gt}` and `{amp}` give characters HTML has as they are
                    let raw = match (token.text().to_lowercase().as_str(), value.as_str()) {
                        ("{lt}", "<") => Some(subs::RAW_LT),
                        ("{gt}", ">") => Some(subs::RAW_GT),
                        ("{amp}", "&") => Some(subs::RAW_AMP),
                        _ => None,
                    };
                    let unusual = self
                        .reference_markup
                        .get(&start_of(token))
                        .is_some_and(|m| m.after.is_some());
                    if let Some(raw) = raw
                        && !unusual
                    {
                        value = raw.to_string();
                    }
                    let nodes = self
                        .value_markup(token, &value, replace)
                        .or_else(|| replace.then(|| self.value_macros(token, &value))?);
                    if let Some(values) = nodes {
                        if let Some(r) = run.take() {
                            self.push_run(&mut out, r, Edge::Tag);
                        }
                        for value in values {
                            push_text(&mut out, value);
                        }
                        continue;
                    }
                    Some((value, token.clone(), token.clone()))
                }
                AstInline::Macro(m) if m.is_concealed_indexterm() => continue,
                AstInline::Span(_) | AstInline::Macro(_) | AstInline::Break(_) => None,
            };
            if let Some((value, first, last)) = piece {
                if value.is_empty() {
                    continue;
                }
                let r = run.get_or_insert_with(|| TextRun::new(replace));
                r.value.push_str(&value);
                r.first.get_or_insert(first);
                r.last = Some(last);
                // at the start of the text when nothing came before it but references that
                // gave nothing (`{empty}--`): Asciidoctor substitutes them first
                r.before.get_or_insert(edge(i == 0 || out.is_empty()));
                continue;
            }
            if let Some(r) = run.take() {
                self.push_run(&mut out, r, Edge::Tag);
            }
            match inline {
                AstInline::Text { .. } | AstInline::Reference(_) | AstInline::Break(_) => {
                    unreachable!()
                }
                AstInline::Macro(m) if m.is_pass() => out.push(self.passthrough(m)),
                AstInline::Macro(m) if matches!(m.kind(), LINK | XREF) => {
                    out.push(self.inline_macro(m, replace));
                }
                AstInline::Macro(m) => {
                    if let Some(node) = self.text_macro(m, replace) {
                        out.push(node);
                    }
                }
                AstInline::Span(span) => out.push(self.span(span, replace)),
            }
        }
        if let Some(r) = run.take() {
            self.push_run(&mut out, r, edge(true));
        }
        if nested { out } else { drop_lines(out) }
    }

    /// Lowers a span of formatted text.
    fn span(&self, span: &ast::Span, replace: bool) -> Inline {
        let marks: Vec<SyntaxToken> = span
            .syntax()
            .children_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .filter(|t| t.kind().is_span_mark())
            .collect();
        let marks = marks
            .first()
            .zip(marks.last())
            .map(|(f, l)| (token_loc(f), token_loc(l)));
        let attrlist = span.attrlist().map(|a| {
            let text = a.syntax().text().to_string();
            let text = text.strip_prefix('[').unwrap_or(&text);
            text.strip_suffix(']').unwrap_or(text).to_owned()
        });
        Inline::Span {
            variant: span.variant(),
            constrained: span.is_constrained(),
            attrlist,
            inlines: self.inlines_with(&span.inlines(), true, replace),
            marks,
            location: content_range(span.syntax()),
        }
    }

    /// The text of a token, with its attribute references substituted if the parser recorded
    /// that (`Parse::reference_values`).
    pub(super) fn token_text(&self, token: &SyntaxToken) -> String {
        self.reference_values
            .get(&start_of(token))
            .cloned()
            .unwrap_or_else(|| token.text().to_owned())
    }

    /// The text of a token of inline markup with attribute references in it (an attribute
    /// list, the text of an anchor), these replaced by the values the parser gave them.
    fn resolved_text(&self, token: &SyntaxToken) -> String {
        let text = token.text();
        if !text.contains('{') {
            return text.to_owned();
        }
        let mut out = String::new();
        let mut rest = 0;
        for (at, _) in text.match_indices('{') {
            if at >= rest
                && let Some(value) = self.reference_values.get(&(start_of(token) + at))
                && let Some(len) = text[at..].find('}')
            {
                out.push_str(&text[rest..at]);
                out.push_str(value);
                rest = at + len + 1;
            }
        }
        out.push_str(&text[rest..]);
        // those the parser has no value for: an inline text parsed on its own
        match self.attributes {
            Some(timeline) if out.contains('{') => timeline.at(start_of(token)).substitute(&out),
            _ => out,
        }
    }

    /// The target of a macro, attribute references resolved, as the macro sees it.
    fn macro_target(&self, m: &ast::InlineMacro) -> String {
        // the content of a passthrough comes back after the replacements
        let mut passed: Vec<String> = Vec::new();
        let is_pass = m.kind() != PASS
            && m.syntax()
                .children_with_tokens()
                .any(|e| e.kind() == PASS_MARK);
        let raw: String = m
            .target()
            .iter()
            .map(|t| match t.kind() {
                _ if is_pass && ast::InlineMacro::is_passed_through(t) => {
                    passed.push(match t.kind() {
                        NEWLINE => "\n".to_owned(),
                        _ => t.text().to_owned(),
                    });
                    PASSED.to_string()
                }
                ATTRIBUTE_REFERENCE => self
                    .reference_values
                    .get(&start_of(t))
                    .cloned()
                    .unwrap_or_else(|| t.text().to_owned()),
                NEWLINE => "\n".to_owned(),
                _ => t.text().to_owned(),
            })
            .collect::<String>()
            .replace(DROP, "");
        // the replacements run before the macros, over the target too
        let target = subs::unmark(&subs::replacements(&raw, Edge::Tag, Edge::Tag));
        if passed.is_empty() {
            return target;
        }
        let mut passed = passed.into_iter();
        target
            .split_inclusive(PASSED)
            .map(|piece| match piece.strip_suffix(PASSED) {
                Some(piece) => piece.to_owned() + &passed.next().unwrap_or_default(),
                None => piece.to_owned(),
            })
            .collect()
    }

    /// What is between the brackets of a macro, its attribute references replaced by their
    /// values (Asciidoctor substitutes attributes before macros, so a `link={uri}` of an image
    /// is the URI).
    fn bracket_content(&self, m: &ast::InlineMacro) -> Option<String> {
        use rowan::NodeOrToken;
        let elements: Vec<_> = m.syntax().children_with_tokens().collect();
        let open = elements.iter().position(|e| e.kind() == L_BRACKET)?;
        let close = elements.iter().rposition(|e| e.kind() == R_BRACKET)?;
        let mut out = String::new();
        let mut push = |t: &SyntaxToken| {
            if t.kind() == ATTRIBUTE_REFERENCE {
                match self.reference_values.get(&start_of(t)) {
                    Some(v) => out.push_str(v),
                    None => out.push_str(t.text()),
                }
            } else if t.kind() == ATTRLIST {
                // the attribute list is one token: its references substituted here
                out.push_str(&self.resolved_text(t));
            } else {
                out.push_str(t.text());
            }
        };
        for e in &elements[open + 1..close] {
            match e {
                NodeOrToken::Token(t) => push(t),
                NodeOrToken::Node(n) => {
                    for t in n.descendants_with_tokens().filter_map(|e| e.into_token()) {
                        push(&t);
                    }
                }
            }
        }
        Some(out.replace(DROP, ""))
    }

    /// Lowers a link or cross reference to a `ref`, with the target Asciidoctor gives it.
    fn inline_macro(&self, m: &ast::InlineMacro, replace: bool) -> Inline {
        let tokens = m.target();
        let raw = self.macro_target(m);
        let name = m.name();
        let mut name = name.as_ref().map(|t| t.text().to_owned());
        // a macro name from an attribute value is at the start of the target
        let mut raw = raw;
        if name.is_none() {
            let names: &[&str] = if m.is_xref() {
                &["xref:"]
            } else {
                &["link:", "mailto:"]
            };
            if let Some(n) = names.iter().find(|n| raw.starts_with(**n)) {
                raw = raw[n.len()..].to_owned();
                name = Some((*n).to_owned());
            }
        }
        let name = name.as_deref();
        let offset = usize::from(m.syntax().text_range().start());
        let compat = self
            .attributes
            .is_some_and(|a| a.get("compat-mode", offset).is_some());
        let text = m
            .text()
            .map(|t| self.inlines_with(&t.inlines(), true, replace))
            .map(|text| {
                // text taken from an attribute list is read on one line
                // (`extract_attributes_from_text`)
                let content = m.bracket_content().unwrap_or_default();
                let list_char = if name == Some("mailto:") { ',' } else { '=' };
                let whole = m
                    .text()
                    .is_some_and(|t| t.syntax().text() == content.as_str());
                if !compat && content.contains(list_char) && !whole {
                    one_line(text)
                } else {
                    text
                }
            });
        let mut attributes = BTreeMap::new();
        let mut xref = None;
        let (variant, target, inlines) = if m.is_xref() {
            xref = Some(xref_target(&raw, name.is_some()));
            // `xref:` takes attributes from its text when it has an `=`
            // (`extract_attributes_from_text`)
            if name.is_some()
                && !compat
                && let Some(content) = m.bracket_content().filter(|c| c.contains('='))
            {
                let list = crate::attrlist::AttrList::parse(&content);
                for (k, v) in &list.named {
                    attributes.insert(k.clone(), v.clone());
                }
            }
            let mut target = xref_refid(&raw, name.is_some());
            // a fragment that isn't an id but looks like reference text (a space or an
            // uppercase letter) is resolved to the id that has it (`Document#resolve_id`),
            // unless in compat mode
            if !raw.contains('#')
                && !compat
                && !self.refs.ids.contains(&target)
                && (target.contains(' ') || target.to_lowercase() != target)
                && let Some(id) = self.refs.by_reftext.get(&target)
            {
                target = id.clone();
                if let Some(x) = &mut xref {
                    x.fragment = Some(id.clone());
                }
            }
            (RefVariant::Xref, target, text.unwrap_or_default())
        } else {
            let mailto = name == Some("mailto:");
            // an email address is a target with no macro name and no URL scheme
            let email = name.is_none() && !raw.contains("://");
            let mut target = if mailto || email {
                format!("mailto:{raw}")
            } else {
                raw.clone()
            };
            if mailto && let Some(content) = m.bracket_content().filter(|c| c.contains(',')) {
                let list = crate::attrlist::AttrList::parse(&content);
                let at = |k: usize| list.positional.get(k).cloned().flatten();
                if let Some(subject) = at(1) {
                    target.push_str("?subject=");
                    target.push_str(&encode_uri_component(&subject));
                    if let Some(body) = at(2) {
                        target.push_str("&body=");
                        target.push_str(&encode_uri_component(&body));
                    }
                }
            }
            let content = m.bracket_content().unwrap_or_default();
            let mut first = content.clone();
            if !compat && !mailto && content.contains('=') {
                let list = crate::attrlist::AttrList::parse(&content);
                first = list
                    .positional
                    .first()
                    .cloned()
                    .flatten()
                    .unwrap_or_default();
                for (k, v) in &list.named {
                    attributes.insert(k.clone(), v.clone());
                }
            }
            if first.ends_with('^') {
                attributes
                    .entry("window".to_owned())
                    .or_insert_with(|| "_blank".to_owned());
            }
            if text.is_none() && !mailto && !email {
                let role = match attributes.get("role") {
                    Some(role) => format!("bare {role}"),
                    None => "bare".to_owned(),
                };
                attributes.insert("role".to_owned(), role);
            }
            let inlines = text.unwrap_or_else(|| {
                // a bare link: its text is the target (the address of an email), without its
                // URL scheme under `hide-uri-scheme`
                let hidden = (!mailto && !email)
                    .then(|| {
                        self.attributes?.get("hide-uri-scheme", offset)?;
                        Some(without_uri_scheme(&target))
                    })
                    .flatten()
                    .filter(|t| !t.is_empty());
                let value: &str = match hidden {
                    Some(hidden) => hidden,
                    None if mailto || email => &raw,
                    None => &target,
                };
                vec![Inline::Text {
                    value: value.to_owned(),
                    raw: false,
                    location: tokens
                        .first()
                        .zip(tokens.last())
                        .map(|(f, l)| (start_of(f), end_of(l))),
                }]
            });
            (RefVariant::Link, target, inlines)
        };
        Inline::Ref {
            variant,
            target,
            inlines,
            attributes,
            xref,
            location: content_range(m.syntax()),
        }
    }

    /// The value of an attribute reference lowered on its own, if it holds macros. Asciidoctor
    /// substitutes references before it looks for macros, so a value can be a link or a
    /// footnote (`:fn-x: footnote:[text]`). The tree has the reference only; its value gets
    /// the substitutions that come after the references, and the nodes found in it the
    /// location of the reference.
    ///
    /// NOTE: a macro that is partly in a value and partly in the text around it isn't found.
    fn value_macros(&self, token: &SyntaxToken, value: &str) -> Option<Vec<Inline>> {
        // ` +` at the end of a line of a value continued on the next line
        let breaks = value.contains(" +\n");
        if !breaks && !value.contains(['[', ':', '@', '<', '(']) {
            return None;
        }
        let context = crate::inline::Context {
            value: true,
            subs: crate::inline::Subs {
                quotes: false,
                attributes: false,
                ..crate::inline::Subs::NORMAL
            },
            ..Default::default()
        };
        let parse = crate::parser::parse_inline_in(value, context);
        let has_macro = parse
            .syntax()
            .descendants()
            .any(|n| ast::InlineMacro::can_cast(n.kind()));
        if !has_macro && !breaks {
            return None;
        }
        Some(self.parsed_inlines(&parse, token_loc(token)))
    }

    /// The inlines of the value of an attribute set by `pass:subs[content]`, or that has the
    /// value of such an attribute in it: Asciidoctor stores it with these substitutions
    /// applied, and a reference inserts the result, which then gets those after the references
    /// (macros, replacements). `None` when that makes no difference to its text.
    fn value_markup(&self, token: &SyntaxToken, value: &str, replace: bool) -> Option<Vec<Inline>> {
        use crate::inline::{Context, Subs};
        let markup = self.reference_markup.get(&start_of(token))?;
        let parts = &markup.parts;
        if let Some(after) = markup.after {
            return Some(self.unusual_value(token, value, parts, after));
        }
        if parts.last().is_none_or(|(r, _)| r.end > value.len()) {
            return None;
        }
        let is_set = |name: &str| {
            self.attributes
                .is_some_and(|a| a.get(name, start_of(token)).is_some())
        };
        let mut context = Context {
            value: true,
            experimental: is_set("experimental"),
            compat: is_set("compat-mode"),
            subs: Subs {
                quotes: false,
                ..Subs::NORMAL
            },
            ..Default::default()
        };
        let [(range, subs)] = parts.as_slice() else {
            return Some(self.composed_markup(token, value, parts, context, replace));
        };
        if *range != (0..value.len()) {
            return Some(self.composed_markup(token, value, parts, context, replace));
        }
        // the passthroughs are taken out only with the macros (`apply_subs`)
        context.value = !subs.macros;
        context.subs = Subs {
            attributes: false,
            replacements: subs.replacements || replace,
            macros: true,
            ..*subs
        };
        let parse = crate::parser::parse_inline_in(value, context);
        let mut inlines = self.parsed_inlines(&parse, token_loc(token));
        let text_only = inlines.iter().all(|i| matches!(i, Inline::Text { .. }));
        if text_only && (subs.specialchars || !value.contains(['<', '>', '&'])) {
            return None;
        }
        if !subs.specialchars {
            mark_raw(&mut inlines);
        }
        Some(inlines)
    }

    /// The inlines of a value with `parts` set by `pass:subs[content]` in it: the value is
    /// parsed with a reference in place of each of them, so that a macro can go around one.
    fn composed_markup(
        &self,
        token: &SyntaxToken,
        value: &str,
        parts: &crate::inline::Markup,
        context: crate::inline::Context,
        replace: bool,
    ) -> Vec<Inline> {
        let mut attributes = crate::attributes::Attributes::default();
        let mut text = String::new();
        let mut at = 0;
        for (k, (r, subs)) in parts.iter().enumerate() {
            let name = format!("markup-{k}");
            let part = &value[r.clone()];
            attributes.set_from_document(&name, Some(part));
            attributes.set_markup(&name, vec![(0..part.len(), *subs)]);
            text.push_str(&value[at..r.start]);
            text.push_str(&format!("{{{name}}}"));
            at = r.end;
        }
        text.push_str(&value[at..]);
        let parse = crate::parser::parse_inline_with(&text, context, attributes);
        self.parsed_with(&parse, token_loc(token), replace)
    }

    /// The inlines of a value which gets the substitutions `after`, not the usual ones: the
    /// text it is in has its attributes substituted before its quotes or its special
    /// characters (`subs="attributes,quotes"`), or without the replacements or the macros
    /// after them.
    fn unusual_value(
        &self,
        token: &SyntaxToken,
        value: &str,
        parts: &crate::inline::Markup,
        after: crate::inline::Subs,
    ) -> Vec<Inline> {
        let is_set = |name: &str| {
            self.attributes
                .is_some_and(|a| a.get(name, start_of(token)).is_some())
        };
        let context = crate::inline::Context {
            value: true,
            experimental: is_set("experimental"),
            compat: is_set("compat-mode"),
            subs: after,
            ..Default::default()
        };
        // NOTE: a value set by `pass:q[]` keeps its markup, where Asciidoctor shows its HTML
        // tags if the special characters come after
        let parts: crate::inline::Markup = parts
            .iter()
            .filter(|(r, _)| r.end <= value.len())
            .map(|(r, subs)| (r.clone(), subs.and(after)))
            .collect();
        let mut inlines = if parts.is_empty() {
            // character references in raw text stay what they are
            let value = if after.specialchars {
                value.to_owned()
            } else {
                value.replace('&', &subs::RAW_AMP.to_string())
            };
            let parse = crate::parser::parse_inline_in(&value, context);
            self.parsed_with(&parse, token_loc(token), after.replacements)
        } else {
            let context = crate::inline::Context {
                subs: after.after_attributes(),
                ..context
            };
            self.composed_markup(token, value, &parts, context, after.replacements)
        };
        if !after.specialchars {
            mark_raw(&mut inlines);
        } else if !after.replacements {
            // the character references in the value show as such
            for_each_text(&mut inlines, &mut |value, raw| {
                if !*raw && value.contains('&') {
                    *value = value.replace('&', &subs::AMP.to_string());
                }
            });
        }
        inlines
    }

    /// The inlines of a section title or document title; with `anchored` (the block has no
    /// id of its own), without the inline anchor ending it, which gives the id, and the space
    /// before it (`Parser.parse_section_title`).
    pub(super) fn title_inlines(&self, inlines: &ast::Inlines, anchored: bool) -> Vec<Inline> {
        let mut values = self.inlines(&inlines.inlines());
        if anchored && title_anchor(inlines).is_some() {
            // the anchor is gone; the text before it ends with the space
            if matches!(values.last(), Some(Inline::Anchor { .. })) {
                values.pop();
            }
            if let Some(Inline::Text { value, .. }) = values.last_mut() {
                let text = value.strip_suffix(' ').unwrap_or(value).to_owned();
                if text.is_empty() {
                    values.pop();
                } else {
                    *value = text;
                }
            }
        }
        values
    }

    /// The title the `doctitle` attribute gives the document (`Parser.parse_document_header`),
    /// from the attribute entries of its header or, without a document title, of the
    /// metadata lines at its top; `None` when it keeps the title it has, or has none.
    /// An entry above the document title replaces it; one below only when its value
    /// differs from the title (with special characters escaped).
    pub(super) fn doctitle(
        &self,
        header: Option<&ast::Header>,
        entries: &[ast::AttributeEntry],
    ) -> Option<Vec<Inline>> {
        let entry = entries.iter().rev().find(|e| {
            e.name()
                .chars()
                .filter(|&c| crate::lines::is_word_char(c) || c == '-')
                .collect::<String>()
                .eq_ignore_ascii_case("doctitle")
        })?;
        if entry.is_unset() {
            return None;
        }
        let offset = usize::from(entry.syntax().text_range().start());
        let value = match self.entry_values.get(&offset) {
            Some(Some(stored)) => stored.clone(),
            _ => entry.value(),
        };
        if value.is_empty() {
            return None;
        }
        if let Some(title) = header.and_then(|h| h.title())
            && usize::from(title.syntax().text_range().start()) < offset
            && let Some(inlines) = title.inlines()
            && crate::parser::escape_specialchars(&inlines.syntax().text().to_string()) == value
        {
            return None;
        }
        let context = crate::inline::Context {
            subs: crate::inline::Subs::NORMAL,
            ..Default::default()
        };
        let parse = crate::parser::parse_inline_in(&value, context);
        let range = content_range(entry.syntax())?;
        Some(self.parsed_inlines(&parse, range))
    }

    /// The document title when a reference in it is to an attribute the lines below it set
    /// (`= {project-name} Changelog`, then `:project-name: ...`; the author line too):
    /// Asciidoctor substitutes the title once it has read the header (`Section#title`), while
    /// the parser met the title first. `None` when nothing changes.
    pub(super) fn late_title(
        &self,
        header: &ast::Header,
        title: &ast::DocumentTitle,
    ) -> Option<Vec<Inline>> {
        let inlines = title.inlines()?;
        let text = inlines.syntax().text().to_string();
        if !text.contains('{') || title_anchor(&inlines).is_some() {
            return None;
        }
        let timeline = self.attributes?;
        let before = timeline.at(title.syntax().text_range().start().into());
        let after = timeline.at(header.syntax().text_range().end().into());
        if before.substitute(&text) == after.substitute(&text) {
            return None;
        }
        let context = inline_context(&after);
        let parse = crate::parser::parse_inline_with(&text, context, after);
        Some(self.parsed_inlines(&parse, content_range(inlines.syntax())?))
    }

    /// The inlines of `parse` (text parsed as inline markup on its own), at the `location`
    /// of the text they come from.
    pub(super) fn parsed_inlines(&self, parse: &crate::Parse, location: Loc) -> Vec<Inline> {
        self.parsed_with(parse, location, true)
    }

    /// [`Self::parsed_inlines`], with the replacements applied to the text if `replace`.
    fn parsed_with(&self, parse: &crate::Parse, location: Loc, replace: bool) -> Vec<Inline> {
        let Some(root) = ast::InlineRoot::cast(parse.syntax()) else {
            return Vec::new();
        };
        let lx = Lowering::of_inlines(parse, self.book, self.manpage, self.refs.clone());
        lx.footnotes.replace(self.footnotes.take());
        let mut values = lx.inlines_with(&root.inlines(), false, replace);
        self.footnotes.replace(lx.footnotes.take());
        relocate(&mut values, Some(location));
        values
    }

    /// Lowers the macros other than links, cross references, anchors and passthroughs: an
    /// image, a visible index term, a footnote, a keyboard shortcut, a button, a menu.
    fn text_macro(&self, m: &ast::InlineMacro, replace: bool) -> Option<Inline> {
        let inlines = || {
            m.text()
                .map_or_else(Vec::new, |t| self.inlines_with(&t.inlines(), true, replace))
        };
        let location = content_range(m.syntax());
        let plain = |value: String| -> Vec<Inline> {
            if value.is_empty() {
                return Vec::new();
            }
            vec![Inline::Text {
                value,
                raw: false,
                location,
            }]
        };
        Some(match m.kind() {
            // `normalize_text`: the text is on one line
            INDEXTERM => {
                let (see, see_also) = related_terms(m);
                Inline::IndexTerm {
                    inlines: one_line(inlines()),
                    see,
                    see_also,
                }
            }
            BUTTON => Inline::Button {
                inlines: one_line(inlines()),
            },
            FOOTNOTE => {
                let id = self.macro_target(m);
                let footnote =
                    |id: Option<String>, reference, unresolved, inlines| Inline::Footnote {
                        id,
                        reference,
                        unresolved,
                        inlines,
                        location,
                    };
                if id.is_empty() {
                    return Some(footnote(None, false, false, one_line(inlines())));
                }
                if let Some(text) = self.footnotes.borrow().get(&id) {
                    return Some(footnote(Some(id), true, false, text.clone()));
                }
                if m.text().is_none() {
                    // a reference to a footnote that does not exist shows its id
                    let text = plain(id.clone());
                    return Some(footnote(Some(id), true, true, text));
                }
                let text = one_line(inlines());
                self.footnotes.borrow_mut().insert(id.clone(), text.clone());
                footnote(Some(id), false, false, text)
            }
            INLINE_IMAGE => {
                // the attribute list is read on one line (`parse_attributes` with
                // `unescape_input`)
                let target = self.macro_target(m);
                let content = self
                    .bracket_content(m)
                    .unwrap_or_default()
                    .replace('\n', " ");
                // in the text of another macro its bracket is escaped (`btn:[icon:x[\] Go]`)
                let content = content.strip_suffix('\\').unwrap_or(&content);
                let list = crate::attrlist::AttrList::parse(content);
                let icon = m.name().is_some_and(|n| n.text() == "icon:");
                let positional: &[&str] = if icon {
                    &["size"]
                } else {
                    &["alt", "width", "height"]
                };
                let mut attributes = BTreeMap::new();
                for (k, name) in positional.iter().enumerate() {
                    if let Some(Some(v)) = list.positional.get(k) {
                        attributes.insert((*name).to_owned(), v.clone());
                    }
                }
                for (name, value) in &list.named {
                    attributes.insert(name.clone(), value.clone());
                }
                let alt = if m.text().is_some() {
                    one_line(inlines())
                } else {
                    match list.get("alt") {
                        Some(alt) => plain(alt.to_owned()),
                        None => {
                            let alt = default_alt(&target);
                            attributes.insert("default-alt".into(), alt.clone());
                            plain(alt)
                        }
                    }
                };
                Inline::Image {
                    icon,
                    target,
                    attributes,
                    alt,
                    location,
                }
            }
            KBD => Inline::Kbd {
                keys: kbd_keys(&plain_text(&inlines())),
                location,
            },
            MENU => {
                let menu = self.macro_target(m);
                let text = m.text().map(|_| inlines());
                let items = text.as_ref().map(|t| plain_text(t));
                let mut path: Vec<String> = Vec::new();
                let mut parts: Vec<Vec<Inline>> = Vec::new();
                if !menu.is_empty() {
                    // `menu:name[path]`: the path is split on `>`, or else on `,`
                    parts.push(vec![Inline::Text {
                        value: menu.clone(),
                        raw: false,
                        location: None,
                    }]);
                    path.push(menu);
                    if let (Some(items), Some(text)) = (items, text) {
                        match ['>', ','].into_iter().find(|d| items.contains(*d)) {
                            Some(d) => {
                                path.extend(items.split(d).map(|i| i.trim().to_owned()));
                                parts.extend(split_inlines(text, d));
                            }
                            None => {
                                path.push(items.trim_end().to_owned());
                                parts.extend(split_inlines(text, '\0'));
                            }
                        }
                    }
                } else if let (Some(items), Some(text)) = (items, text) {
                    // `"Menu > Item"`
                    path.extend(items.split('>').map(|i| i.trim().to_owned()));
                    parts.extend(split_inlines(text, '>'));
                }
                Inline::Menu {
                    path,
                    items: parts,
                    location,
                }
            }
            _ => return None,
        })
    }

    /// Lowers a passthrough: its content, with the substitutions it gets.
    fn passthrough(&self, m: &ast::InlineMacro) -> Inline {
        let subs = m.pass_subs();
        let mut values = m.text().map_or_else(Vec::new, |t| {
            self.inlines_with(&t.inlines(), false, subs.replacements)
        });
        if !subs.specialchars {
            // the text is as written, character references included
            mark_raw(&mut values);
        } else if !subs.replacements {
            // no replacement restores the character references the special characters
            // substitution escaped: they show as written
            for_each_text(&mut values, &mut |value, raw| {
                if !*raw && value.contains('&') {
                    *value = value.replace('&', &subs::AMP.to_string());
                }
            });
        }
        let name = m.name().map(|n| n.text().to_owned());
        if name.as_deref() == Some("latexmath:") {
            // `$...$` around latexmath is dropped, for AsciiDoc.py
            if let [Inline::Text { value, .. }] = values.as_mut_slice()
                && value.len() >= 2
                && value.starts_with('$')
                && value.ends_with('$')
            {
                *value = value[1..value.len() - 1].to_owned();
            }
        }
        let monospace = m.is_monospace_pass();
        let location = content_range(m.syntax());
        // the attributes of `[role]+text+` go on a span around it, or on the monospace one of
        // `[role x-]+text+`
        let attrlist = m.pass_attrlist();
        let pass = Inline::Pass {
            name,
            monospace: monospace && attrlist.is_none(),
            inlines: values,
            location,
        };
        let Some(attrlist) = attrlist else {
            return pass;
        };
        Inline::Span {
            variant: if monospace {
                ast::SpanVariant::Code
            } else {
                ast::SpanVariant::Mark
            },
            constrained: true,
            attrlist: Some(attrlist),
            inlines: vec![pass],
            marks: None,
            location,
        }
    }

    /// Lowers a run of text: drops the lines that held only references that give nothing
    /// (`{set:...}`), then applies the replacements, then puts back the nodes marked in it.
    fn push_run(&self, out: &mut Vec<Inline>, run: TextRun, after: Edge) {
        let mut value = run.value;
        let before = run.before.unwrap_or(Edge::Tag);
        if value.contains(DROP) {
            // `sub_attributes`: a line left with nothing but dropped references goes away. The
            // first and last lines of the run are whole lines only at the edges of the text.
            let lines: Vec<&str> = value.split('\n').collect();
            let last = lines.len() - 1;
            let kept: Vec<&str> = lines
                .iter()
                .enumerate()
                .filter(|&(k, line)| {
                    let whole =
                        (k > 0 || before == Edge::Text) && (k < last || after == Edge::Text);
                    !(whole && !line.is_empty() && line.chars().all(|c| c == DROP))
                })
                .map(|(_, line)| *line)
                .collect();
            value = kept.join("\n").replace(DROP, "");
        }
        if value.is_empty() {
            return;
        }
        let value = if run.replace {
            subs::replacements(&value, before, after)
        } else {
            value
        };
        let location = run
            .first
            .zip(run.last)
            .map(|(f, l)| (start_of(&f), end_of(&l)));
        let mut nodes = run.nodes.into_iter();
        for (k, piece) in value.split(NODE_MARK).enumerate() {
            if k > 0
                && let Some(node) = nodes.next()
            {
                out.push(node);
            }
            if !piece.is_empty() {
                push_text(
                    out,
                    Inline::Text {
                        value: piece.to_owned(),
                        raw: false,
                        location,
                    },
                );
            }
        }
    }
}

/// Inline markup split at a character of its text (not inside its other nodes), each part
/// without the blanks around it.
fn split_inlines(inlines: Vec<Inline>, delimiter: char) -> Vec<Vec<Inline>> {
    let mut parts: Vec<Vec<Inline>> = vec![Vec::new()];
    for inline in inlines {
        match inline {
            Inline::Text {
                value,
                raw,
                location,
            } if value.contains(delimiter) => {
                for (k, piece) in value.split(delimiter).enumerate() {
                    if k > 0 {
                        parts.push(Vec::new());
                    }
                    if !piece.is_empty() {
                        parts.last_mut().unwrap().push(Inline::Text {
                            value: piece.to_owned(),
                            raw,
                            location,
                        });
                    }
                }
            }
            other => parts.last_mut().unwrap().push(other),
        }
    }
    for part in &mut parts {
        if let Some(Inline::Text { value, .. }) = part.first_mut() {
            *value = value.trim_start().to_owned();
        }
        if let Some(Inline::Text { value, .. }) = part.last_mut() {
            *value = value.trim_end().to_owned();
        }
        part.retain(|i| !matches!(i, Inline::Text { value, .. } if value.is_empty()));
    }
    parts
}

/// Stands in a run of text for an inline node that comes out of it (an anchor, a hard line
/// break): the replacements see the text around it as one.
const NODE_MARK: char = '\u{E001}';

/// Stands for the content of a passthrough in the target of a macro while the replacements
/// run over it.
const PASSED: char = '\u{96}';

/// Consecutive text and attribute references, lowered as one text, with the nodes that come
/// out of it (anchors, hard line breaks) marked in it.
struct TextRun {
    value: String,
    first: Option<SyntaxToken>,
    last: Option<SyntaxToken>,
    before: Option<Edge>,
    /// Whether the replacements apply.
    replace: bool,
    nodes: Vec<Inline>,
}

impl TextRun {
    fn new(replace: bool) -> Self {
        TextRun {
            value: String::new(),
            first: None,
            last: None,
            before: None,
            replace,
            nodes: Vec::new(),
        }
    }
}

/// Marks the text of `values` (and of the nodes in them) raw.
fn mark_raw(values: &mut [Inline]) {
    for_each_text(values, &mut |_, raw| *raw = true);
}

/// `values` with their newlines turned into spaces (`normalize_text`).
fn one_line(mut values: Vec<Inline>) -> Vec<Inline> {
    for_each_text(&mut values, &mut |value, _| {
        if value.contains('\n') {
            *value = value.replace('\n', " ");
        }
    });
    values
}

/// Calls `f` on the text of `values` and of the nodes in them.
fn for_each_text(values: &mut [Inline], f: &mut dyn FnMut(&mut String, &mut bool)) {
    for v in values {
        match v {
            Inline::IndexTerms { .. } => {}
            Inline::Text { value, raw, .. } => f(value, raw),
            Inline::Span { inlines, .. }
            | Inline::Ref { inlines, .. }
            | Inline::Pass { inlines, .. }
            | Inline::Footnote { inlines, .. }
            | Inline::IndexTerm { inlines, .. }
            | Inline::Button { inlines }
            | Inline::Image { alt: inlines, .. } => for_each_text(inlines, f),
            Inline::Kbd { .. }
            | Inline::Menu { .. }
            | Inline::Anchor { .. }
            | Inline::Break { .. }
            | Inline::Callout { .. } => {}
        }
    }
}

/// A concealed index term (`Substitutors#sub_macros`): `(((terms)))` with a `see` after ` >> `
/// or `see-also` terms after ` &> `, its terms separated by commas (`split_simple_csv`);
/// `indexterm:[terms]`, an attribute list when it has a `=` (its positional attributes the
/// terms, `see`, `see-also` separated by commas).
fn concealed_indexterm(m: &ast::InlineMacro) -> Inline {
    // the text may be on several lines
    let raw: String = m
        .syntax()
        .children_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|t| matches!(t.kind(), ATTRLIST | NEWLINE))
        .map(|t| t.text().to_owned())
        .collect();
    // `normalize_text`: on one line, without the blanks around it, `\]` unescaped
    let text = raw
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" ")
        .replace("\\]", "]");
    let text = text.trim();
    let csv = |s: &str| -> Vec<String> {
        let mut out = Vec::new();
        let mut accum = String::new();
        let mut quoted = false;
        for c in s.chars() {
            match c {
                ',' if !quoted => out.push(std::mem::take(&mut accum).trim().to_owned()),
                '"' if s.contains('"') => quoted = !quoted,
                _ => accum.push(c),
            }
        }
        if !s.is_empty() {
            out.push(accum.trim().to_owned());
        }
        out
    };
    let concealed_marks = m.name().is_none();
    let (mut see, mut see_also) = (None, Vec::new());
    let terms = if concealed_marks {
        let mut terms = text.to_owned();
        if let Some((t, s)) = text.split_once(" >> ") {
            terms = t.to_owned();
            see = Some(s.to_owned());
        } else if text.contains(" &> ") {
            let mut parts = text.split(" &> ");
            terms = parts.next().unwrap_or_default().to_owned();
            see_also = parts.map(str::to_owned).collect();
        }
        csv(&terms)
    } else if text.contains('=') {
        let list = crate::attrlist::AttrList::parse(text);
        let terms: Vec<String> = list
            .positional
            .iter()
            .take(3)
            .map_while(|t| t.clone())
            .collect();
        if terms.is_empty() {
            vec![text.to_owned()]
        } else {
            see = list.get("see").map(str::to_owned);
            if let Some(also) = list.get("see-also") {
                see_also = also.split(',').map(|s| s.trim_start().to_owned()).collect();
            }
            terms
        }
    } else {
        csv(text)
    };
    Inline::IndexTerms {
        terms,
        see,
        see_also,
    }
}

/// The terms a visible index term refers to: what follows it in `((term >> other))` or
/// `((term &> other &> another))`, `see` and `see-also` in `indexterm2:[term,see=other]`.
fn related_terms(m: &ast::InlineMacro) -> (Option<String>, Vec<String>) {
    let Some(text) = token_of(m.syntax(), ATTRLIST) else {
        return (None, Vec::new());
    };
    let text = text.text();
    if let Some(see) = text.strip_prefix(" >> ") {
        return (Some(see.to_owned()), Vec::new());
    }
    if let Some(also) = text.strip_prefix(" &> ") {
        return (None, also.split(" &> ").map(str::to_owned).collect());
    }
    let list = crate::attrlist::AttrList::parse(text);
    (
        list.get("see").map(str::to_owned),
        list.get("see-also").map_or_else(Vec::new, |also| {
            also.split(',').map(|s| s.trim_start().to_owned()).collect()
        }),
    )
}

/// Appends an inline, merging it into the previous one when both are text of the same kind.
fn push_text(out: &mut Vec<Inline>, value: Inline) {
    if let Inline::Text {
        value: text,
        raw,
        location,
    } = &value
        && let Some(Inline::Text {
            value: prev,
            raw: prev_raw,
            location: prev_location,
        }) = out.last_mut()
        && prev_raw == raw
    {
        prev.push_str(text);
        if let (Some((start, _)), Some((_, end))) = (*prev_location, *location) {
            *prev_location = Some((start, end));
        }
        return;
    }
    out.push(value);
}

/// The id or path a cross reference refers to, as Asciidoctor computes its `refid`
/// (`sub_macros`): `path#fragment` without the AsciiDoc extension of the path, `fragment`
/// alone for `#fragment`. `macro_form` for `xref:`, which leaves the extension of a path
/// without `#` that is not `.adoc`.
///
/// NOTE: a path to the document itself (or to a file it includes) is not recognized, and
/// a natural cross reference (`<<Section Title>>`) is not resolved to the id of its section.
fn xref_refid(refid: &str, macro_form: bool) -> String {
    let strip_adoc = |path: &str| path.strip_suffix(".adoc").map(str::to_owned);
    match refid.find('#') {
        Some(0) => refid[1..].to_owned(),
        Some(h) => {
            let (path, fragment) = (&refid[..h], &refid[h + 1..]);
            let path = if macro_form {
                strip_adoc(path).unwrap_or_else(|| path.to_owned())
            } else if ASCIIDOC_EXTENSIONS.iter().any(|e| path.ends_with(e)) {
                path[..path.rfind('.').unwrap_or(path.len())].to_owned()
            } else {
                path.to_owned()
            };
            if fragment.is_empty() {
                path
            } else {
                format!("{path}#{fragment}")
            }
        }
        None if macro_form => strip_adoc(refid).unwrap_or_else(|| refid.to_owned()),
        None => refid.to_owned(),
    }
}

/// What a cross reference refers to (`sub_macros`): `path#fragment`, `path#`, `#fragment`,
/// `fragment`, or for `xref:` a path with an extension.
fn xref_target(refid: &str, macro_form: bool) -> XrefTarget {
    let has_extname = |path: &str| {
        path.rsplit('/')
            .next()
            .and_then(|name| name.rfind('.'))
            .is_some_and(|dot| dot > 0)
    };
    let (mut path, mut src2src, mut fragment) = (None, false, None);
    match refid.find('#') {
        Some(h) if h == 0 || refid.as_bytes()[h - 1] != b'&' => {
            if h > 0 {
                let p = &refid[..h];
                if h + 1 < refid.len() {
                    fragment = Some(refid[h + 1..].to_owned());
                }
                if macro_form {
                    if let Some(stem) = p.strip_suffix(".adoc") {
                        path = Some(stem.to_owned());
                        src2src = true;
                    } else {
                        path = Some(p.to_owned());
                        src2src = !has_extname(p);
                    }
                } else if ASCIIDOC_EXTENSIONS.iter().any(|e| p.ends_with(e)) {
                    path = Some(p[..p.rfind('.').unwrap_or(p.len())].to_owned());
                    src2src = true;
                } else {
                    path = Some(p.to_owned());
                    src2src = true;
                }
            } else {
                fragment = Some(refid[1..].to_owned());
            }
        }
        _ if macro_form => {
            if let Some(stem) = refid.strip_suffix(".adoc") {
                path = Some(stem.to_owned());
                src2src = true;
            } else if has_extname(refid) {
                path = Some(refid.to_owned());
            } else {
                fragment = Some(refid.to_owned());
            }
        }
        _ => fragment = Some(refid.to_owned()),
    }
    XrefTarget {
        path,
        src2src,
        fragment,
    }
}

/// `CGI.escapeURIComponent`: everything but `A-Za-z0-9-._~` percent-encoded.
fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The keys of `kbd:[keys]`: split on the first `,` or `+` after the first character, a
/// trailing delimiter being part of the last key (`Ctrl++`).
fn kbd_keys(keys: &str) -> Vec<String> {
    let keys = keys.trim();
    let delim = keys
        .char_indices()
        .skip(1)
        .find(|&(_, c)| c == ',' || c == '+')
        .map(|(_, c)| c);
    match delim {
        Some(d) if keys.chars().count() > 1 => {
            if let Some(rest) = keys.strip_suffix(d) {
                let mut parts: Vec<String> = rest.split(d).map(|k| k.trim().to_owned()).collect();
                if let Some(last) = parts.last_mut() {
                    last.push(d);
                }
                parts
            } else {
                keys.split(d).map(|k| k.trim().to_owned()).collect()
            }
        }
        _ => vec![keys.to_owned()],
    }
}

/// `target` without what `UriSniffRx` matches at its start: its URL scheme, with its colon
/// and up to two slashes.
fn without_uri_scheme(target: &str) -> &str {
    for scheme in ["https://", "http://", "file://", "data:"] {
        if let Some(rest) = target.strip_prefix(scheme) {
            return rest;
        }
    }
    let mut chars = target.char_indices();
    if !chars.next().is_some_and(|(_, c)| c.is_alphabetic()) {
        return target;
    }
    let Some(colon) = target.find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '+' | '-')))
    else {
        return target;
    };
    if colon < 2 || target.as_bytes()[colon] != b':' {
        return target;
    }
    let rest = &target[colon + 1..];
    let slashes = rest.len() - rest.trim_start_matches('/').len();
    &rest[slashes.min(2)..]
}

/// Whether an inline holds [`DROP_LINE`].
fn holds_drop_line(value: &Inline) -> bool {
    let any = |inlines: &[Inline]| inlines.iter().any(holds_drop_line);
    let has = |s: &str| s.contains(DROP_LINE);
    match value {
        Inline::Text { value, .. } => has(value),
        Inline::IndexTerms { .. } => false,
        Inline::Span {
            inlines, attrlist, ..
        } => any(inlines) || attrlist.as_deref().is_some_and(has),
        Inline::Ref {
            target, inlines, ..
        } => has(target) || any(inlines),
        Inline::Pass { inlines, .. }
        | Inline::Footnote { inlines, .. }
        | Inline::IndexTerm { inlines, .. }
        | Inline::Button { inlines } => any(inlines),
        Inline::Image {
            target,
            alt,
            attributes,
            ..
        } => has(target) || any(alt) || attributes.values().any(|v| has(v)),
        Inline::Kbd { keys: v, .. } | Inline::Menu { path: v, .. } => v.iter().any(|s| has(s)),
        Inline::Anchor { id, reftext, .. } => has(id) || reftext.as_deref().is_some_and(has),
        Inline::Break { .. } => false,
        Inline::Callout { number, guard, .. } => has(number) || has(guard),
    }
}

/// `values` without the lines that hold [`DROP_LINE`] (a reference that drops its line,
/// `sub_attributes`), with their line breaks.
fn drop_lines(values: Vec<Inline>) -> Vec<Inline> {
    if !values.iter().any(holds_drop_line) {
        return values;
    }
    let mut lines: Vec<Vec<Inline>> = vec![Vec::new()];
    for value in values {
        let Inline::Text {
            value: text,
            raw,
            location,
        } = &value
        else {
            lines.last_mut().unwrap().push(value);
            continue;
        };
        for (k, part) in text.split('\n').enumerate() {
            if k > 0 {
                lines.push(Vec::new());
            }
            if !part.is_empty() {
                lines.last_mut().unwrap().push(Inline::Text {
                    value: part.to_owned(),
                    raw: *raw,
                    location: *location,
                });
            }
        }
    }
    let mut out: Vec<Inline> = Vec::new();
    let mut first = true;
    for line in lines.into_iter().filter(|l| !l.iter().any(holds_drop_line)) {
        if !first {
            match out.last_mut() {
                Some(Inline::Text { value, .. }) => value.push('\n'),
                _ => out.push(Inline::Text {
                    value: "\n".into(),
                    raw: false,
                    location: None,
                }),
            }
        }
        first = false;
        for value in line {
            match (out.last_mut(), &value) {
                (Some(Inline::Text { value: last, .. }), Inline::Text { value: text, .. }) => {
                    last.push_str(text)
                }
                _ => out.push(value),
            }
        }
    }
    out
}
