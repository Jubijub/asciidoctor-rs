//! Attribute lists: `[style#id.role%option,positional,name=value]`.
//!
//! Follows `Asciidoctor::AttributeList`: comma-separated values, optionally quoted,
//! named when written `name=value`; the first positional value of a block attribute list
//! may use the shorthand `style#id.role%option`.

/// A parsed attribute list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttrList {
    /// Positional values in order; `None` for an empty one (e.g. `[,x]`).
    pub positional: Vec<Option<String>>,
    /// Named values in order.
    pub named: Vec<(String, String)>,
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
            let (name, value, next) = read_entry(&chars, i);
            match name {
                Some(name) => list.named.push((name, value.unwrap_or_default())),
                None => list.positional.push(value),
            }
            i = next;
            skip_blanks(&mut i);
            if i < chars.len() && chars[i] == ',' {
                i += 1;
            } else {
                break;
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
    /// and from the `id`, `role`, `options`/`opts` named values.
    pub fn shorthand(&self) -> Shorthand {
        let mut sh = Shorthand::default();
        if let Some(Some(first)) = self.positional.first() {
            parse_shorthand(first, &mut sh);
        }
        if let Some(id) = self.get("id") {
            sh.id = Some(id.to_owned());
        }
        if let Some(roles) = self.get("role") {
            sh.roles.extend(roles.split_whitespace().map(str::to_owned));
        }
        if let Some(opts) = self.get("options").or_else(|| self.get("opts")) {
            sh.options.extend(
                opts.split(',')
                    .map(str::trim)
                    .filter(|o| !o.is_empty())
                    .map(str::to_owned),
            );
        }
        sh
    }
}

fn parse_shorthand(value: &str, sh: &mut Shorthand) {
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

/// Reads one entry at `i`; returns its name (if named), its value, and where it ends.
fn read_entry(chars: &[char], i: usize) -> (Option<String>, Option<String>, usize) {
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
            return (Some(name.to_owned()), v, next);
        }
    }
    (None, value, next)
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
    fn shorthand() {
        let sh = AttrList::parse("quote#id.r1.r2%o1,role=r3").shorthand();
        assert_eq!(sh.style.as_deref(), Some("quote"));
        assert_eq!(sh.id.as_deref(), Some("id"));
        assert_eq!(sh.roles, ["r1", "r2", "r3"]);
        assert_eq!(sh.options, ["o1"]);
        assert_eq!(AttrList::parse(".role").shorthand().style, None);
    }

    #[test]
    fn empty_values() {
        assert_eq!(AttrList::parse("").positional, Vec::<Option<String>>::new());
        assert_eq!(AttrList::parse(",x").positional, [None, Some("x".into())]);
    }
}
