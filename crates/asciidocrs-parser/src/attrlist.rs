//! Attribute lists: `[style#id.role%option,positional,name=value]`.
//!
//! Follows `Asciidoctor::AttributeList`: comma-separated values, optionally quoted,
//! named when written `name=value`; the first positional value of a block attribute list
//! may use the shorthand `style#id.role%option`.

/// A parsed attribute list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttrList {
    /// Positional values by position; `None` for an empty one (e.g. `[,x]`) and where a named
    /// value stands before a positional one, since it takes a position too (`[start=4,x]`).
    pub positional: Vec<Option<String>>,
    /// Named values in order.
    pub named: Vec<(String, String)>,
    /// The values written in single quotes, which Asciidoctor gives the normal substitutions
    /// (`single_quoted`): `$n` for a positional one, the name for a named one.
    pub single_quoted: Vec<String>,
}

/// The block style, id, roles and options an attribute list sets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shorthand {
    pub style: Option<String>,
    pub id: Option<String>,
    pub roles: Vec<String>,
    pub options: Vec<String>,
}

impl AttrList {
    pub fn parse(text: &str) -> Self {
        let mut list = AttrList::default();
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        // counts the named values too (`AttributeList#parse`)
        let mut index = 0;
        let skip_blanks = |i: &mut usize| {
            while *i < chars.len() && (chars[*i] == ' ' || chars[*i] == '\t') {
                *i += 1;
            }
        };
        loop {
            skip_blanks(&mut i);
            if i >= chars.len() {
                // A trailing comma leaves no empty value, a lone empty list has none.
                break;
            }
            let (name, value, next, single_quoted) = read_entry(&chars, i);
            match name {
                // `name=None`, unquoted, is ignored (`AttributeList#parse_attribute`)
                Some(_) if value.as_deref() == Some(NONE) => {}
                Some(name) => {
                    if single_quoted && name != "title" && name != "reftext" {
                        list.single_quoted.push(name.clone());
                    }
                    list.named.push((name, value.unwrap_or_default()))
                }
                None => {
                    if single_quoted {
                        list.single_quoted.push(format!("${}", index + 1));
                    }
                    list.positional.resize(index, None);
                    list.positional.push(value)
                }
            }
            index += 1;
            i = next;
            skip_blanks(&mut i);
            // the comma is optional after a quoted value (`SkipRx`): `a="x" b="y"` is two
            if i < chars.len() && chars[i] == ',' {
                i += 1;
            }
        }
        list
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.named
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// The style, id, roles and options, from the shorthand of the first positional value
    /// and from the `id`, `role`, `options`/`opts` named values (`parse_style_attribute`): the
    /// shorthand id wins over the named one, its roles and options come after the named
    /// ones. A first positional value with a space in it is a style, not a shorthand.
    pub fn shorthand(&self) -> Shorthand {
        let mut sh = Shorthand {
            id: self.get("id").map(str::to_owned),
            roles: self
                .get("role")
                .map(|r| r.split_whitespace().map(str::to_owned).collect())
                .unwrap_or_default(),
            options: self.named_options(),
            ..Default::default()
        };
        if let Some(Some(first)) = self.positional.first() {
            if first.contains(' ') {
                sh.style = Some(first.clone());
            } else {
                let mut parsed = Shorthand::default();
                parse_shorthand(first, &mut parsed);
                sh.style = parsed.style;
                if parsed.id.is_some() {
                    sh.id = parsed.id;
                }
                sh.roles.extend(parsed.roles);
                for option in parsed.options {
                    if !sh.options.contains(&option) {
                        sh.options.push(option);
                    }
                }
            }
        }
        sh
    }

    /// The options the `options` and `opts` named values set, in order.
    pub fn named_options(&self) -> Vec<String> {
        let mut options: Vec<String> = Vec::new();
        for (name, value) in &self.named {
            if name != "options" && name != "opts" {
                continue;
            }
            let values: Vec<String> = if value.contains(',') {
                value
                    .replace(' ', "")
                    .split(',')
                    .map(str::to_owned)
                    .collect()
            } else {
                vec![value.clone()]
            };
            for option in values {
                if !option.is_empty() && !options.contains(&option) {
                    options.push(option);
                }
            }
        }
        options
    }
}

pub(crate) fn parse_shorthand(value: &str, sh: &mut Shorthand) {
    let mut kind = 's';
    let mut current = String::new();
    let flush = |kind: char, current: &mut String, sh: &mut Shorthand| {
        let part = std::mem::take(current);
        if part.is_empty() {
            return;
        }
        match kind {
            's' => sh.style = Some(part),
            '#' => sh.id = Some(part),
            '.' => sh.roles.push(part),
            _ => sh.options.push(part),
        }
    };
    for c in value.chars() {
        if matches!(c, '#' | '.' | '%') {
            flush(kind, &mut current, sh);
            kind = c;
        } else {
            current.push(c);
        }
    }
    flush(kind, &mut current, sh);
}

/// Stands for an unquoted `None` value, which drops its attribute.
const NONE: &str = "\u{0}None";

/// Reads one entry at `i`; returns its name (if named), its value, where it ends, and whether
/// the value is single-quoted (closed, and not starting with a quote itself).
fn read_entry(chars: &[char], i: usize) -> (Option<String>, Option<String>, usize, bool) {
    let single = |at: usize, value: &Option<String>| {
        chars.get(at) == Some(&'\'') && value.as_ref().is_some_and(|v| !v.starts_with('\''))
    };
    let (value, mut next) = read_value(chars, i);
    // name=value: the name is the unquoted value up to `=`
    let quoted = matches!(chars.get(i), Some('"' | '\''));
    if !quoted
        && let Some(raw) = &value
        && let Some((name, _)) = raw.split_once('=')
    {
        let name = name.trim_end();
        if !name.is_empty()
            && name
                .chars()
                .all(|c| crate::lines::is_word_char(c) || c == '-')
        {
            let eq = i + chars[i..].iter().position(|&c| c == '=').unwrap();
            let mut j = eq + 1;
            while j < chars.len() && (chars[j] == ' ' || chars[j] == '\t') {
                j += 1;
            }
            let (v, n) = read_value(chars, j);
            next = n;
            let quoted = single(j, &v);
            if !matches!(chars.get(j), Some('"' | '\'')) && v.as_deref() == Some("None") {
                return (Some(name.to_owned()), Some(NONE.to_owned()), next, false);
            }
            return (Some(name.to_owned()), v, next, quoted);
        }
    }
    let quoted = single(i, &value);
    (None, value, next, quoted)
}

/// Reads a value at `i`: quoted (up to the unescaped closing quote) or up to the next comma.
fn read_value(chars: &[char], i: usize) -> (Option<String>, usize) {
    match chars.get(i) {
        Some(&q @ ('"' | '\'')) => {
            let mut value = String::new();
            let mut j = i + 1;
            while j < chars.len() {
                match chars[j] {
                    '\\' if chars.get(j + 1) == Some(&q) => {
                        value.push(q);
                        j += 2;
                    }
                    c if c == q => {
                        return (Some(value), j + 1);
                    }
                    c => {
                        value.push(c);
                        j += 1;
                    }
                }
            }
            // Unclosed quote: the quote is part of the value.
            let raw: String = chars[i..].iter().take_while(|&&c| c != ',').collect();
            let len = raw.chars().count();
            (Some(raw.trim_end().to_owned()), i + len)
        }
        _ => {
            let raw: String = chars[i..].iter().take_while(|&&c| c != ',').collect();
            let len = raw.chars().count();
            let value = raw.trim_end().to_owned();
            ((!value.is_empty()).then_some(value), i + len)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positional_and_named() {
        let l = AttrList::parse("source, ruby,linenums , title=\"A, B\",x=y");
        assert_eq!(
            l.positional,
            [
                Some("source".into()),
                Some("ruby".into()),
                Some("linenums".into())
            ]
        );
        assert_eq!(
            l.named,
            [("title".into(), "A, B".into()), ("x".into(), "y".into())]
        );
    }

    #[test]
    fn single_quoted_values() {
        let list = AttrList::parse("quote,'a *b*',\"c\",x='y',title='t','u");
        assert_eq!(list.single_quoted, ["$2", "x"]);
        let list = AttrList::parse("a=b,'c'");
        assert_eq!(list.single_quoted, ["$2"]);
    }

    #[test]
    fn no_comma_after_a_quoted_value() {
        let l = AttrList::parse(r#"cols="1m,2" options="header""#);
        assert_eq!(l.get("cols"), Some("1m,2"));
        assert_eq!(l.named_options(), ["header"]);
    }

    #[test]
    fn shorthand() {
        let sh = AttrList::parse("quote#id.r1.r2%o1,role=r3").shorthand();
        assert_eq!(sh.style.as_deref(), Some("quote"));
        assert_eq!(sh.id.as_deref(), Some("id"));
        // the named role comes first, as in Asciidoctor
        assert_eq!(sh.roles, ["r3", "r1", "r2"]);
        assert_eq!(sh.options, ["o1"]);
        assert_eq!(AttrList::parse(".role").shorthand().style, None);
        // with a space, the first value is a style, not a shorthand
        let sh = AttrList::parse("A tiger.png").shorthand();
        assert_eq!(sh.style.as_deref(), Some("A tiger.png"));
        assert!(sh.roles.is_empty());
        let sh = AttrList::parse(r#"#a,id=b,options="x, y""#).shorthand();
        assert_eq!(sh.id.as_deref(), Some("a"));
        assert_eq!(sh.options, ["x", "y"]);
    }

    #[test]
    fn empty_values() {
        assert_eq!(AttrList::parse("").positional, Vec::<Option<String>>::new());
        assert_eq!(AttrList::parse(",x").positional, [None, Some("x".into())]);
        // a named value takes a position
        assert_eq!(
            AttrList::parse("a=b,x").positional,
            [None, Some("x".into())]
        );
        assert_eq!(AttrList::parse("x,a=b").positional, [Some("x".into())]);
    }
}
