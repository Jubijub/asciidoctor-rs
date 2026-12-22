//! The attributes Asciidoctor derives from the lines of the document header: the author line
//! (`Parser.process_authors`) and the revision line (`RevisionInfoLineRx`).

use crate::attributes::Attributes;
use crate::lines::is_word_char;

/// An author of the document, from the attributes the header leaves (`Document#authors`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Author {
    /// `author`: the full name.
    pub name: Option<String>,
    pub firstname: Option<String>,
    pub middlename: Option<String>,
    pub lastname: Option<String>,
    /// `authorinitials`.
    pub initials: Option<String>,
    pub email: Option<String>,
}

/// The authors of the document (`Document#authors`): `author`, `firstname`, ... and for the
/// second author on (`authorcount`) `author_2`, `firstname_2`, ...
pub(crate) fn authors(attributes: &Attributes) -> Vec<Author> {
    if attributes.get("author").is_none() {
        return Vec::new();
    }
    let count = attributes
        .get("authorcount")
        .and_then(|c| c.parse::<usize>().ok())
        .unwrap_or(0)
        .max(1);
    (1..=count)
        .map(|idx| {
            let get = |name: &str| {
                let key = if idx == 1 {
                    name.to_owned()
                } else {
                    format!("{name}_{idx}")
                };
                attributes.get(&key).map(str::to_owned)
            };
            Author {
                name: get("author"),
                firstname: get("firstname"),
                middlename: get("middlename"),
                lastname: get("lastname"),
                initials: get("authorinitials"),
                email: get("email"),
            }
        })
        .collect()
}

/// The author attributes of an author line or of an `author`/`authors` attribute value
/// (`Parser.process_authors`), in the order Asciidoctor sets them: `author`, `firstname`,
/// `middlename`, `lastname`, `authorinitials`, `email` (suffixed `_2`, `_3`... from the
/// second author on, the first one's then also copied with `_1`), `authors` and
/// `authorcount`. `names_only` for an attribute value: no email address; `multiple`: authors
/// separated by `;`.
pub(crate) fn process_authors(
    line: &str,
    names_only: bool,
    multiple: bool,
) -> Vec<(String, String)> {
    let entries: Vec<&str> = if multiple && line.contains(';') {
        split_authors(line)
    } else {
        vec![line]
    };
    process_author_entries(&entries, names_only)
}

/// [`process_authors`] with the authors already apart.
fn process_author_entries(entries: &[&str], names_only: bool) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let set = |out: &mut Vec<(String, String)>, key: String, value: String| match out
        .iter_mut()
        .find(|(k, _)| *k == key)
    {
        Some(entry) => entry.1 = value,
        None => out.push((key, value)),
    };
    let mut index = 0;
    let mut authors = String::new();
    for &entry in entries {
        if entry.is_empty() {
            continue;
        }
        index += 1;
        let key = |name: &str| {
            if index == 1 {
                name.to_owned()
            } else {
                format!("{name}_{index}")
            }
        };
        let mut entry = entry.to_owned();
        let mut author: Option<String> = None;
        let segments: Option<Vec<String>> = if names_only {
            if entry.contains('<') {
                author = Some(entry.replace('_', " "));
                entry = strip_tags(&entry);
            }
            let mut segments: Vec<String> = split_whitespace_n(&entry, 3);
            if segments.len() == 3 {
                let last = segments.pop().unwrap_or_default();
                segments.push(squeeze_spaces(&last));
            }
            Some(segments)
        } else {
            author_info(&entry)
        };
        match segments.filter(|s| !s.is_empty()) {
            Some(segments) => {
                let first = segments[0].replace('_', " ");
                let mut name = first.clone();
                let mut initials: String = first.chars().take(1).collect();
                set(&mut out, key("firstname"), first.clone());
                let present = |k: usize| segments.get(k).filter(|s| !s.is_empty());
                if let Some(second) = present(1) {
                    let second = second.replace('_', " ");
                    match present(2) {
                        Some(third) => {
                            let third = third.replace('_', " ");
                            set(&mut out, key("middlename"), second.clone());
                            set(&mut out, key("lastname"), third.clone());
                            name = format!("{first} {second} {third}");
                            initials = [&first, &second, &third]
                                .iter()
                                .filter_map(|n| n.chars().next())
                                .collect();
                        }
                        None => {
                            set(&mut out, key("lastname"), second.clone());
                            name = format!("{first} {second}");
                            initials = [&first, &second]
                                .iter()
                                .filter_map(|n| n.chars().next())
                                .collect();
                        }
                    }
                }
                set(&mut out, key("authorinitials"), initials);
                let author = author.unwrap_or(name);
                set(&mut out, key("author"), author);
                if !names_only && let Some(email) = present(3) {
                    set(&mut out, key("email"), email.clone());
                }
            }
            None => {
                let name = squeeze_spaces(&entry).trim().to_owned();
                set(&mut out, key("author"), name.clone());
                set(&mut out, key("firstname"), name.clone());
                set(
                    &mut out,
                    key("authorinitials"),
                    name.chars().take(1).collect(),
                );
            }
        }
        let this = out
            .iter()
            .find(|(k, _)| *k == key("author"))
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        if index == 1 {
            authors = this;
        } else {
            if index == 2 {
                const KEYS: [&str; 6] = [
                    "author",
                    "authorinitials",
                    "firstname",
                    "middlename",
                    "lastname",
                    "email",
                ];
                for name in KEYS {
                    if let Some(value) = out.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
                    {
                        set(&mut out, format!("{name}_1"), value);
                    }
                }
            }
            authors = format!("{authors}, {this}");
        }
        set(&mut out, "authors".to_owned(), authors.clone());
    }
    out.push(("authorcount".to_owned(), index.to_string()));
    out
}

/// The author attributes from `author_1`, `author_2`... attribute entries, as
/// `Parser.parse_header_metadata` gives them; `None` when there are none, or they are the
/// ones of the author line (`implicit`, what [`process_authors`] made of it). An author that
/// only the author line gives keeps its names.
pub(crate) fn indexed_authors(
    attributes: &Attributes,
    implicit: &[(String, String)],
) -> Option<Vec<(String, String)>> {
    let get = |key: &str| {
        implicit
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let mut explicit = false;
    let mut authors: Vec<String> = Vec::new();
    for index in 1.. {
        let key = format!("author_{index}");
        let Some(author) = attributes.get(&key) else {
            break;
        };
        authors.push(if Some(author) == get(&key) {
            ["firstname", "middlename", "lastname"]
                .iter()
                .filter_map(|name| get(&format!("{name}_{index}")))
                .map(|name| name.replace(' ', "_"))
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            explicit = true;
            author.to_owned()
        });
    }
    let entries: Vec<&str> = authors.iter().map(String::as_str).collect();
    explicit.then(|| process_author_entries(&entries, true))
}

/// Splits on `AuthorDelimiterRx` (`;` and a space, or `;` at the end).
fn split_authors(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, _) in line.match_indices(';') {
        if i < start {
            continue;
        }
        if line[i + 1..].is_empty() || line[i + 1..].starts_with(' ') {
            out.push(&line[start..i]);
            start = (i + 2).min(line.len());
        }
    }
    out.push(&line[start..]);
    out
}

/// `AuthorInfoLineRx`: up to three names (`\p{Word}[\p{Word}\-'.]*`) separated by spaces,
/// then maybe `<email>`. The segments: first, middle and last name, email (empty when
/// absent).
fn author_info(entry: &str) -> Option<Vec<String>> {
    let mut names = entry;
    let mut email = String::new();
    if let Some(inner) = entry.strip_suffix('>')
        && let Some(open) = inner.rfind('<')
        && open + 1 < inner.len()
        && !inner[open + 1..].contains('>')
        && inner[..open].ends_with(' ')
    {
        names = inner[..open].trim_end_matches(' ');
        email = inner[open + 1..].to_owned();
    }
    let is_name = |w: &str| {
        let mut chars = w.chars();
        chars.next().is_some_and(is_word_char)
            && chars.all(|c| is_word_char(c) || matches!(c, '-' | '\'' | '.'))
    };
    if names.starts_with(' ') {
        return None;
    }
    let words: Vec<&str> = names.split(' ').filter(|w| !w.is_empty()).collect();
    if words.is_empty() || words.len() > 3 || !words.iter().all(|w| is_name(w)) {
        return None;
    }
    let mut segments: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
    segments.resize(3, String::new());
    segments.push(email);
    Some(segments)
}

/// `split(nil, n)`: at runs of whitespace, leading whitespace ignored, at most `n` parts.
fn split_whitespace_n(s: &str, n: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s.trim_start();
    while !rest.is_empty() {
        if out.len() == n - 1 {
            out.push(rest.to_owned());
            break;
        }
        match rest.find(char::is_whitespace) {
            Some(i) => {
                out.push(rest[..i].to_owned());
                rest = rest[i..].trim_start();
            }
            None => {
                out.push(rest.to_owned());
                break;
            }
        }
    }
    out
}

/// `squeeze ' '`: runs of spaces as one.
fn squeeze_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c == ' ' && out.ends_with(' ') {
            continue;
        }
        out.push(c);
    }
    out
}

/// `XmlSanitizeRx`: the text without its tags.
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        match rest[open + 1..].find('>') {
            Some(close) if close > 0 => {
                out.push_str(&rest[..open]);
                rest = &rest[open + 1 + close + 1..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = &rest[open + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The attributes of a revision line (`RevisionInfoLineRx`): `revnumber`, `revdate`,
/// `revremark`, from `v1.0, 2025-07-29: remark`.
///
/// ```text
/// ^(?:[^\d{]*(.*?),)? *(?!:)(.*?)(?: *(?!^),?: *(.*))?$
/// ```
pub(crate) fn revision(line: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    // the prefix of characters that are neither digits nor `{`
    let prefix = line
        .char_indices()
        .find(|&(_, c)| c.is_ascii_digit() || c == '{')
        .map_or(line.len(), |(i, _)| i);
    let comma = line[prefix..]
        .find(',')
        .map(|c| (prefix, prefix + c))
        .or_else(|| line[..prefix].rfind(',').map(|c| (c, c)));
    let (number, rest) = match comma {
        Some((start, c)) => (Some(&line[start..c]), &line[c + 1..]),
        None => (None, line),
    };
    let rest = rest.trim_start_matches(' ');
    let (component, remark) = match rest.find(':') {
        Some(colon) => {
            let before = rest[..colon].trim_end_matches(' ');
            let before = before
                .strip_suffix(',')
                .unwrap_or(before)
                .trim_end_matches(' ');
            let after = rest[colon + 1..].trim_start_matches(' ');
            (before, Some(after))
        }
        None => (rest, None),
    };
    if let Some(number) = number {
        out.push(("revnumber".to_owned(), number.trim_end().to_owned()));
    }
    let component = component.trim();
    if !component.is_empty() {
        match component.strip_prefix('v') {
            Some(version) if number.is_none() => {
                out.push(("revnumber".to_owned(), version.to_owned()));
            }
            _ => out.push(("revdate".to_owned(), component.to_owned())),
        }
    }
    if let Some(remark) = remark {
        out.push(("revremark".to_owned(), remark.trim_end().to_owned()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
        attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn author_lines() {
        let a = process_authors("Kismet R. Lee <kismet@asciidoctor.org>", false, true);
        assert_eq!(get(&a, "firstname"), Some("Kismet"));
        assert_eq!(get(&a, "middlename"), Some("R."));
        assert_eq!(get(&a, "lastname"), Some("Lee"));
        assert_eq!(get(&a, "authorinitials"), Some("KRL"));
        assert_eq!(get(&a, "author"), Some("Kismet R. Lee"));
        assert_eq!(get(&a, "email"), Some("kismet@asciidoctor.org"));
        let a = process_authors("Doc Writer <doc@example.org>; Bob_Ross", false, true);
        assert_eq!(get(&a, "authors"), Some("Doc Writer, Bob Ross"));
        assert_eq!(get(&a, "lastname_1"), Some("Writer"));
        assert_eq!(get(&a, "firstname_2"), Some("Bob Ross"));
        assert_eq!(get(&a, "authorcount"), Some("2"));
        let a = process_authors("Mary Ann van der Berg", false, true);
        assert_eq!(get(&a, "firstname"), Some("Mary Ann van der Berg"));
        let a = process_authors("Kismet Lee", true, false);
        assert_eq!(get(&a, "lastname"), Some("Lee"));
    }

    #[test]
    fn revision_lines() {
        let r = revision("v8.3, July 29, 2025: Summertime!");
        assert_eq!(get(&r, "revnumber"), Some("8.3"));
        assert_eq!(get(&r, "revdate"), Some("July 29, 2025"));
        assert_eq!(get(&r, "revremark"), Some("Summertime!"));
        let r = revision("v1.0");
        assert_eq!(get(&r, "revnumber"), Some("1.0"));
        assert_eq!(get(&r, "revdate"), None);
        let r = revision("2025-01-01");
        assert_eq!(get(&r, "revdate"), Some("2025-01-01"));
    }
}
