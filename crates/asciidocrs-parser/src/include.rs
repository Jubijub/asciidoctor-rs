//! Include directives: resolving them, and the map of where each piece of the expanded text
//! comes from.
//!
//! Asciidoctor replaces an `include::target[]` line with the lines of the target as it reads
//! the document. To keep the tree lossless, the directive line stays in the text (as trivia)
//! and the included lines are inserted right after it, so the text of the tree is the source
//! with the included text spliced in. A [`SourceMap`] records each inserted range, which file
//! it comes from, and at which line; removing those ranges from the text of the tree gives the
//! source back. Asciidoctor also adds lines of its own (an `Unresolved directive` line in
//! place of a missing file, the `:leveloffset:` entries around an include with a
//! `leveloffset`): those are inserted the same way, with no file.
//!
//! The expansion follows `PreprocessorReader#preprocess_include_directive` in the `safe`
//! mode.
//!
//! NOTE: not implemented: include processor extensions, and tab expansion for `indent`.

use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use crate::attributes::Attributes;
use crate::attrlist::AttrList;
use crate::preprocessor::{self, Diagnostic, Severity};

/// A piece of text inserted after an include directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inclusion {
    /// Its range in the expanded text.
    pub range: Range<usize>,
    /// The path of the included file, as Asciidoctor shows it (relative to the base
    /// directory). `None` for the lines Asciidoctor generates.
    pub path: Option<String>,
    /// The path the file was read from, against which its own includes resolve.
    pub file: Option<String>,
    /// The 1-based line number of its first line in the file.
    pub lineno: usize,
    /// Whether its lines are preprocessed (an AsciiDoc file, or generated lines).
    pub asciidoc: bool,
    /// How many includes deep it is (1 for a file the document includes).
    pub depth: usize,
    /// The include depth limit for the directives in it.
    pub max_depth: Option<MaxDepth>,
    /// Whether only some of the lines of the file are included, by their numbers or tags
    /// (`partial-option`).
    pub partial: bool,
}

/// `@maxdepth` of Asciidoctor's reader: how deep includes may go, as an absolute depth
/// (`curr`), the depth the document allows (`abs`), and the relative depth that was asked
/// for (`rel`, for messages). `None` when includes are disabled (`max-include-depth` is 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaxDepth {
    pub abs: usize,
    pub curr: usize,
    pub rel: usize,
}

/// Where the pieces of the expanded text come from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceMap {
    /// Sorted by start; an inclusion nested in another comes after it.
    pub inclusions: Vec<Inclusion>,
    /// The offsets of the include directive lines already processed, and whether each one
    /// was consumed (`true`) or is kept as a text line (`false`).
    pub(crate) handled: Vec<(usize, bool)>,
    /// The include depth limit of the document itself.
    pub(crate) max_depth: Option<MaxDepth>,
    /// Whether this is a nested document (an AsciiDoc table cell), read with a plain `Reader`:
    /// only its first line is preprocessed (the table's reader preprocessed the others).
    pub(crate) nested: bool,
}

/// Follows the lines of an expanded text, in order, through the inclusions of its
/// [`SourceMap`]: the number of each line in its file, and the inclusions it is in.
pub(crate) struct LineTracker<'m> {
    map: &'m SourceMap,
    /// The inclusions the current line is in, innermost last, with the line number to go
    /// back to after each one.
    within: Vec<(usize, usize)>,
    next_inclusion: usize,
    /// The number of the current line in its file (0 before the first line).
    pub lineno: usize,
}

impl<'m> LineTracker<'m> {
    pub fn new(map: &'m SourceMap) -> Self {
        LineTracker {
            map,
            within: Vec::new(),
            next_inclusion: 0,
            lineno: 0,
        }
    }

    /// Moves on to the line that starts at `pos`, and gives its number in its file.
    pub fn advance(&mut self, pos: usize) -> usize {
        let inclusions = &self.map.inclusions;
        while let Some(&(i, saved)) = self.within.last() {
            if inclusions[i].range.end > pos {
                break;
            }
            self.lineno = saved;
            self.within.pop();
        }
        while let Some(inc) = inclusions.get(self.next_inclusion)
            && inc.range.start <= pos
        {
            if inc.range.start == pos && inc.range.end > pos {
                self.within.push((self.next_inclusion, self.lineno));
                self.lineno = inc.lineno - 1;
            }
            self.next_inclusion += 1;
        }
        self.lineno += 1;
        self.lineno
    }

    /// The inclusions the current line is in, outermost first.
    pub fn inclusions(&self) -> impl DoubleEndedIterator<Item = &'m Inclusion> + '_ {
        self.within.iter().map(|&(i, _)| &self.map.inclusions[i])
    }
}

impl SourceMap {
    pub(crate) fn handled(&self, offset: usize) -> Option<bool> {
        self.handled
            .binary_search_by_key(&offset, |&(o, _)| o)
            .ok()
            .map(|i| self.handled[i].1)
    }

    /// The included file the text at `offset` comes from (generated text comes from the file
    /// of its directive): `None` for the document itself.
    pub fn path_at(&self, offset: usize) -> Option<&str> {
        self.inclusions
            .iter()
            .rfind(|inc| inc.path.is_some() && inc.range.contains(&offset))
            .and_then(|inc| inc.path.as_deref())
    }

    /// Whether an AsciiDoc file is included as a whole (`catalog[:includes]`), by its path
    /// without its extension: a reference to it is one to this document.
    pub fn includes(&self, path: &str) -> bool {
        self.inclusions.iter().any(|inc| {
            !inc.partial
                && inc.asciidoc
                && inc.path.as_deref().is_some_and(|p| {
                    p.strip_prefix(path)
                        .and_then(|rest| rest.strip_prefix('.'))
                        .is_some_and(|extension| !extension.contains(['.', '/']))
                })
        })
    }

    /// The source text: the expanded text without the inserted ranges.
    pub fn original(&self, expanded: &str) -> String {
        let mut out = String::with_capacity(expanded.len());
        let mut pos = 0;
        for inc in &self.inclusions {
            if inc.range.start >= pos {
                out.push_str(&expanded[pos..inc.range.start]);
                pos = inc.range.end;
            }
        }
        out.push_str(&expanded[pos..]);
        out
    }
}

/// Why a target could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// There is no such file (an optional include is then dropped). Holds the resolved path.
    NotFound(String),
    /// The file could not be read. Holds the resolved path.
    Unreadable(String),
}

/// A loaded include target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// The path it was read from; the includes in it resolve against its directory.
    pub file: String,
    /// The path shown in messages and locations, relative to the base directory.
    pub path: String,
    pub contents: String,
    /// The bytes read, when they aren't UTF-8 (to read them in the include's `encoding`).
    pub bytes: Option<Vec<u8>>,
}

impl Loaded {
    /// What was read at `file`, shown as `path`.
    pub fn new(file: String, path: String, bytes: Vec<u8>) -> Self {
        Loaded {
            file,
            path,
            contents: crate::source::decode_utf16(&bytes)
                .unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned()),
            bytes: std::str::from_utf8(&bytes).is_err().then_some(bytes),
        }
    }
}

/// Reads the targets of include directives.
pub trait Loader {
    /// Loads `target`, relative to `dir` (the directory of the including file).
    fn load(&self, dir: &str, target: &str) -> Result<Loaded, LoadError>;

    /// Loads a URL (only asked for with `allow-uri-read`). The parser has no HTTP client: by
    /// default no URL is readable.
    fn load_uri(&self, uri: &str) -> Result<Loaded, LoadError> {
        Err(LoadError::Unreadable(uri.to_owned()))
    }

    /// The file system loader this is, if it is one (nested documents load with it too).
    fn fs(&self) -> Option<&FsLoader> {
        None
    }
}

/// Loads include targets from the file system.
#[derive(Debug, Clone)]
pub struct FsLoader {
    /// The directory relative paths start from, and that paths are shown relative to
    /// (Asciidoctor's `base_dir`). Absolute.
    pub base_dir: PathBuf,
    /// Whether no file outside `base_dir` can be read (the `safe` mode and above).
    pub jail: bool,
}

impl FsLoader {
    /// `PathResolver#system_path`: `target` relative to `dir`, kept in `base_dir` in a jail.
    /// A path that would leave the jail is brought back into it, as Asciidoctor does
    /// (`recover`): a `..` that would go above the jail is dropped, and an absolute path
    /// outside of it is taken as relative to it.
    pub fn resolve(&self, dir: &str, target: &str) -> PathBuf {
        let base = normalize(&self.base_dir);
        let jail = self.jail.then_some(&base);
        let target_path = Path::new(target);
        // a path outside of the jail is moved into it
        let jailed = |path: &Path, jail: &Path| {
            jail.join(
                path.components()
                    .filter(|c| matches!(c, Component::Normal(_)))
                    .collect::<PathBuf>(),
            )
        };
        if target_path.is_absolute() {
            let path = normalize(target_path);
            return match jail {
                Some(jail) if !path.starts_with(jail) => jailed(&path, jail),
                _ => path,
            };
        }
        let start = normalize(&base.join(dir));
        let floor = match jail {
            Some(jail) if start.starts_with(jail) => jail.components().count(),
            _ => 0,
        };
        let mut resolved = start.clone();
        for c in target_path.components() {
            match c {
                Component::ParentDir => {
                    if resolved.components().count() > floor.max(1) {
                        resolved.pop();
                    }
                }
                Component::Normal(s) => resolved.push(s),
                _ => {}
            }
        }
        match jail {
            Some(jail) if !resolved.starts_with(jail) => jailed(target_path, jail),
            _ => resolved,
        }
    }
}

impl Loader for FsLoader {
    fn fs(&self) -> Option<&FsLoader> {
        Some(self)
    }

    fn load(&self, dir: &str, target: &str) -> Result<Loaded, LoadError> {
        let path = self.resolve(dir, target);
        let file = path.to_string_lossy().into_owned();
        if !path.is_file() {
            return Err(LoadError::NotFound(file));
        }
        let bytes = std::fs::read(&path).map_err(|_| LoadError::Unreadable(file.clone()))?;
        let base = normalize(&self.base_dir);
        let shown = path
            .strip_prefix(&base)
            .map_or_else(|_| file.clone(), |p| p.to_string_lossy().into_owned());
        Ok(Loaded::new(file, shown, bytes))
    }
}

/// Removes `.` and resolves `..` components, without touching the file system.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// How to process include directives.
pub struct Includes<'a> {
    pub loader: &'a dyn Loader,
    /// The directory the document's includes resolve against.
    pub dir: String,
    /// The name of the document in messages and `Unresolved directive` lines (Asciidoctor
    /// uses `<stdin>` for a document given as a string).
    pub path: String,
}

/// An include directive line the preprocessor stopped at.
#[derive(Debug, Clone)]
pub(crate) struct Pending {
    /// The start of the line, the end of its text, and the end of its line terminator.
    pub line_start: usize,
    pub content_end: usize,
    pub term_end: usize,
    pub target: String,
    pub attrlist: Option<String>,
    pub lineno: usize,
    /// The file the line is in (`None`: the document), as read and as shown.
    pub file: Option<String>,
    pub path: Option<String>,
    pub depth: usize,
    pub max_depth: Option<MaxDepth>,
}

/// `IncludeDirectiveRx = /^(\\)?include::([^\s\[](?:[^\[]*[^\s\[])?)\[(.+)?\]$/`: whether the
/// line is escaped, the target and the attribute list.
pub(crate) fn include_directive(line: &str) -> Option<(bool, &str, Option<&str>)> {
    let (escaped, rest) = match line.strip_prefix('\\') {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let rest = rest.strip_prefix("include::")?;
    let open = rest.find('[')?;
    let target = &rest[..open];
    let attrlist = rest[open + 1..].strip_suffix(']')?;
    if target.is_empty()
        || target.starts_with(char::is_whitespace)
        || target.ends_with(char::is_whitespace)
    {
        return None;
    }
    Some((escaped, target, (!attrlist.is_empty()).then_some(attrlist)))
}

/// What becomes of an include directive line.
enum Action {
    /// The line is dropped.
    Drop,
    /// The line stays, as a text line.
    Keep,
    /// The line is dropped and these pieces take its place.
    Insert(Vec<Piece>),
}

struct Piece {
    text: String,
    /// `Some((file, path))` for the lines of a file.
    source: Option<(String, String)>,
    lineno: usize,
    asciidoc: bool,
    /// The include depth limit in the piece, if it isn't the one of the directive's file.
    max_depth: Option<Option<MaxDepth>>,
    partial: bool,
}

impl Piece {
    fn generated(text: String, lineno: usize) -> Self {
        Piece {
            text,
            source: None,
            lineno,
            asciidoc: true,
            max_depth: None,
            partial: false,
        }
    }
}

/// `ASCIIDOC_EXTENSIONS`: the extensions of the files whose lines are preprocessed.
pub(crate) const ASCIIDOC_EXTENSIONS: [&str; 5] = [".adoc", ".asciidoc", ".asc", ".ad", ".txt"];

fn is_asciidoc(path: &str) -> bool {
    ASCIIDOC_EXTENSIONS.iter().any(|ext| path.ends_with(ext))
}

/// `Helpers.uriish?`: `UriSniffRx = %r(\A\p{Alpha}[\p{Alnum}.+-]+:/{0,2})`.
fn is_uriish(target: &str) -> bool {
    let mut chars = target.char_indices();
    if !chars.next().is_some_and(|(_, c)| c.is_alphabetic()) {
        return false;
    }
    let scheme_end = chars.find(|&(_, c)| !(c.is_alphanumeric() || matches!(c, '.' | '+' | '-')));
    matches!(scheme_end, Some((i, ':')) if i >= 2)
}

/// Expands the include directives of `src`: the expanded text, where each piece comes from,
/// and the diagnostics of the include directives. [`crate::preprocessor::preprocess_expanded`]
/// then gives the lines of the expanded text.
pub fn expand(
    src: &str,
    attributes: &Attributes,
    includes: &Includes,
) -> (String, SourceMap, Vec<Diagnostic>) {
    expand_with(src, attributes, includes, false)
}

/// [`expand`], for a nested document if `nested` (see [`SourceMap::nested`]).
pub(crate) fn expand_with(
    src: &str,
    attributes: &Attributes,
    includes: &Includes,
    nested: bool,
) -> (String, SourceMap, Vec<Diagnostic>) {
    let mut text = src.to_owned();
    // The reader reads `max-include-depth` once, when it's created.
    let abs = attributes
        .get("max-include-depth")
        .map_or(64, preprocessor::leading_int);
    let mut map = SourceMap {
        max_depth: (abs > 0).then_some(MaxDepth {
            abs: abs as usize,
            curr: abs as usize,
            rel: abs as usize,
        }),
        nested,
        ..Default::default()
    };
    let mut diagnostics = Vec::new();
    // Asciidoctor evaluates conditionals and attribute entries as it reads, so each include is
    // processed with the attributes in effect at its line: rerun the preprocessor up to the
    // next include each time.
    // NOTE: this is quadratic in the number of includes.
    loop {
        let (out, pending) = preprocessor::run(&text, attributes.clone(), &map, true);
        let Some(p) = pending else { break };
        let attrs = out.attributes;
        let action = resolve(&p, &attrs, includes, &mut diagnostics);
        apply(&mut text, &mut map, &p, action);
    }
    (text, map, diagnostics)
}

fn resolve(
    p: &Pending,
    attrs: &Attributes,
    includes: &Includes,
    diagnostics: &mut Vec<Diagnostic>,
) -> Action {
    let mut report = |severity, message: String| {
        diagnostics.push(Diagnostic {
            severity,
            line: p.lineno,
            path: p.path.clone(),
            message,
        });
    };
    let attrlist = p.attrlist.as_deref().unwrap_or("");
    let shown = p.path.as_deref().unwrap_or(&includes.path);
    let unresolved = |target: &str| {
        Action::Insert(vec![Piece::generated(
            format!("Unresolved directive in {shown} - include::{target}[{attrlist}]\n"),
            p.lineno,
        )])
    };
    // `parse_attributes attrlist, [], sub_input: true`: the references substituted first
    let parsed = if attrlist.contains('{') {
        AttrList::parse(&attrs.substitute(attrlist))
    } else {
        AttrList::parse(attrlist)
    };
    let has_option = |option: &str| {
        ["opts", "options"]
            .iter()
            .filter_map(|n| parsed.get(n))
            .flat_map(|v| v.split(','))
            .any(|o| o.trim() == option)
    };
    let optional = has_option("optional");
    let target = if p.target.contains('{') {
        attrs.substitute(&p.target)
    } else {
        p.target.clone()
    };
    if target.is_empty() {
        let directive = format!("include::{}[{attrlist}]", p.target);
        return if optional {
            report(
                Severity::Info,
                format!("optional include dropped because resolved target is blank: {directive}"),
            );
            Action::Drop
        } else {
            report(
                Severity::Warning,
                format!("include dropped because resolved target is blank: {directive}"),
            );
            unresolved(&p.target)
        };
    }
    let Some(max_depth) = p.max_depth else {
        // Includes are disabled: the line stays.
        return Action::Keep;
    };
    if p.depth >= max_depth.curr {
        report(
            Severity::Error,
            format!("maximum include depth of {} exceeded", max_depth.rel),
        );
        return Action::Keep;
    }
    let dir = p
        .file
        .as_deref()
        .and_then(|f| Path::new(f).parent())
        .map_or_else(
            || includes.dir.clone(),
            |d| d.to_string_lossy().into_owned(),
        );
    // in a file read from a URL, a target is relative to it
    let uri = if is_uriish(&target) {
        Some(target.clone())
    } else {
        is_uriish(&dir).then(|| format!("{dir}/{target}"))
    };
    if let Some(target) = uri.as_ref().filter(|_| !attrs.is_set("allow-uri-read")) {
        report(
            Severity::Warning,
            format!(
                "cannot include contents of URI: {target} (allow-uri-read attribute not enabled)"
            ),
        );
        let target = if target.contains(' ') {
            format!("pass:c[{target}]")
        } else {
            target.clone()
        };
        let sep = if attrlist.is_empty() { "" } else { "," };
        return Action::Insert(vec![Piece::generated(
            format!("link:{target}[role=include{sep}{attrlist}]\n"),
            p.lineno,
        )]);
    }
    let kind = if uri.is_some() { "uri" } else { "file" };
    let loaded = match &uri {
        Some(uri) => includes.loader.load_uri(uri),
        None => includes.loader.load(&dir, &target),
    };
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(LoadError::NotFound(path)) => {
            return if optional {
                report(
                    Severity::Info,
                    format!("optional include dropped because include file not found: {path}"),
                );
                Action::Drop
            } else {
                report(Severity::Error, format!("include file not found: {path}"));
                unresolved(&target)
            };
        }
        Err(LoadError::Unreadable(path)) => {
            report(
                Severity::Error,
                format!("include {kind} not readable: {path}"),
            );
            return unresolved(&target);
        }
    };
    // the `encoding` of the file, transcoded; one that isn't known is ignored, as in Ruby
    let decoded = parsed.get("encoding").and_then(|encoding| {
        let bytes = loaded.bytes.as_deref();
        crate::source::decode_as(bytes.unwrap_or(loaded.contents.as_bytes()), encoding)
    });
    let full = decoded.as_deref().unwrap_or(&loaded.contents);
    let contents = full.strip_prefix('\u{FEFF}').unwrap_or(full);
    let selected = if let Some(lines) = parsed.get("lines") {
        select_lines(contents, lines).map(|(text, first)| (text, first, true))
    } else if let Some(tags) = parsed
        .get("tag")
        .map(|t| parse_tags(&[t]))
        .or_else(|| parsed.get("tags").map(|t| parse_tags(&split_delimited(t))))
        .flatten()
    {
        select_tags(
            contents,
            tags,
            &format!("{kind}: {}", loaded.path),
            &mut |m| report(Severity::Warning, m),
        )
    } else {
        (!contents.is_empty()).then(|| (contents.to_owned(), 1, false))
    };
    let Some((mut body, mut lineno, partial)) = selected else {
        return Action::Drop;
    };
    if has_option("skip-front-matter") {
        let (rest, skipped) = skip_front_matter(&body);
        lineno += skipped;
        body = rest.to_owned();
        if body.is_empty() {
            return Action::Drop;
        }
    }
    if let Some(indent) = parsed.get("indent") {
        body = reindent(&body, preprocessor::leading_int(indent));
    }
    if !body.ends_with('\n') {
        body.push('\n');
    }
    // `push_include`: the `depth` of an include limits how deep the includes in it may go.
    let depth = p.depth + 1;
    let max_depth = parsed.get("depth").map(|d| {
        let rel = preprocessor::leading_int(d);
        if rel > 0 {
            let curr = depth + rel as usize;
            if curr > max_depth.abs {
                MaxDepth {
                    curr: max_depth.abs,
                    rel: max_depth.abs,
                    ..max_depth
                }
            } else {
                MaxDepth {
                    curr,
                    rel: rel as usize,
                    ..max_depth
                }
            }
        } else {
            MaxDepth {
                curr: depth,
                rel: 0,
                ..max_depth
            }
        }
    });
    let file = Piece {
        text: body,
        asciidoc: is_asciidoc(&loaded.file),
        source: Some((loaded.file, loaded.path)),
        lineno,
        max_depth: max_depth.map(Some),
        partial,
    };
    // `push_include`: an include with a `leveloffset` sets it for the lines of the file, then
    // restores it.
    let Some(leveloffset) = parsed.get("leveloffset") else {
        return Action::Insert(vec![file]);
    };
    let restore = match attrs.get("leveloffset") {
        Some(v) => format!("\n:leveloffset: {v}\n"),
        None => "\n:leveloffset!:\n".to_owned(),
    };
    Action::Insert(vec![
        Piece::generated(format!(":leveloffset: {leveloffset}\n\n"), p.lineno),
        file,
        Piece::generated(restore, p.lineno),
    ])
}

/// `Reader#skip_front_matter!`: the text without the front matter (lines between `---` or
/// `+++` lines at the top), and the number of lines skipped.
pub fn skip_front_matter(text: &str) -> (&str, usize) {
    let mut lines = text.split_inclusive('\n');
    let Some(delim) = lines
        .next()
        .map(|l| l.trim_end())
        .filter(|l| *l == "---" || *l == "+++")
    else {
        return (text, 0);
    };
    let mut end = text.split_inclusive('\n').next().unwrap().len();
    for (i, line) in lines.enumerate() {
        end += line.len();
        if line.trim_end() == delim {
            return (&text[end..], i + 2);
        }
    }
    (text, 0)
}

/// `split_delimited_value`: on commas if there is one, else on semicolons. As Ruby's
/// `String#split`, without the empty values at the end.
fn split_delimited(value: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = if value.contains(',') {
        value.split(',').collect()
    } else {
        value.split(';').collect()
    };
    while parts.last() == Some(&"") {
        parts.pop();
    }
    parts
}

/// The tags to select (`true`) or skip, in order, as an ordered map: `None` if there is none.
fn parse_tags(defs: &[&str]) -> Option<Vec<(String, bool)>> {
    let mut tags: Vec<(String, bool)> = Vec::new();
    for def in defs {
        if def.is_empty() || *def == "!" {
            continue;
        }
        let (name, select) = match def.strip_prefix('!') {
            Some(name) => (name, false),
            None => (*def, true),
        };
        match tags.iter_mut().find(|(n, _)| n == name) {
            Some(entry) => entry.1 = select,
            None => tags.push((name.to_owned(), select)),
        }
    }
    (!tags.is_empty()).then_some(tags)
}

/// The lines of `contents` that `lines=` selects, and the number of the first one.
fn select_lines(contents: &str, spec: &str) -> Option<(String, usize)> {
    // `None` stands for "to the end" (`Float::INFINITY`), which sorts last.
    let mut wanted: Vec<Option<i64>> = Vec::new();
    for def in split_delimited(spec) {
        match def.split_once("..") {
            Some((from, to)) => {
                let from = preprocessor::leading_int(from);
                let to_n = preprocessor::leading_int(to);
                if to.is_empty() || to_n < 0 {
                    wanted.extend([Some(from), None]);
                } else {
                    wanted.extend((from..=to_n).map(Some));
                }
            }
            None => wanted.push(Some(preprocessor::leading_int(def))),
        }
    }
    wanted.sort_by_key(|w| w.map_or((1, 0), |n| (0, n)));
    wanted.dedup();
    if wanted.is_empty() {
        return Some((contents.to_owned(), 1)).filter(|(c, _)| !c.is_empty());
    }
    let mut out = String::new();
    let mut first = None;
    let mut rest = wanted.as_slice();
    let mut remaining = false;
    for (i, line) in contents.split_inclusive('\n').enumerate() {
        let lineno = i as i64 + 1;
        if remaining || rest.first() == Some(&None) {
            remaining = true;
            first.get_or_insert(lineno as usize);
            out.push_str(line);
            continue;
        }
        if rest.first() == Some(&Some(lineno)) {
            first.get_or_insert(lineno as usize);
            out.push_str(line);
            rest = &rest[1..];
        }
        if rest.is_empty() {
            break;
        }
    }
    first.map(|f| (out, f))
}

/// `TagDirectiveRx = /\b(?:tag|(e)nd)::(\S+?)\[\](?=$|[ \r])/m`: whether it's an end tag, and
/// the name.
fn tag_directive(line: &str) -> Option<(bool, &str)> {
    let line = line.trim_end_matches('\n');
    for (i, _) in line.match_indices("::") {
        let Some(kw) = i.checked_sub(3).map(|s| &line[s..i]) else {
            continue;
        };
        if kw != "tag" && kw != "end" {
            continue;
        }
        let start = i - 3;
        if line[..start]
            .chars()
            .next_back()
            .is_some_and(crate::lines::is_word_char)
        {
            continue;
        }
        let rest = &line[i + 2..];
        // the shortest name followed by `[]` at the end or before a space
        let mut from = 0;
        while let Some(j) = rest[from..].find("[]").map(|j| j + from) {
            let name = &rest[..j];
            let after = &rest[j + 2..];
            if name.contains(char::is_whitespace) {
                break;
            }
            if !name.is_empty() && (after.is_empty() || after.starts_with([' ', '\r'])) {
                return Some((kw == "end", name));
            }
            from = j + 1;
        }
    }
    None
}

/// The lines of `contents` that the tags select, the number of the first one, and whether
/// they may be a part of them.
fn select_tags(
    contents: &str,
    mut tags: Vec<(String, bool)>,
    path: &str,
    warn: &mut dyn FnMut(String),
) -> Option<(String, usize, bool)> {
    let take = |tags: &mut Vec<(String, bool)>, name: &str| {
        tags.iter()
            .position(|(n, _)| n == name)
            .map(|i| tags.remove(i).1)
    };
    let get =
        |tags: &[(String, bool)], name: &str| tags.iter().find(|(n, _)| n == name).map(|&(_, s)| s);
    let (mut select, base, wildcard);
    if let Some(s) = take(&mut tags, "**") {
        select = s;
        base = s;
        wildcard = match take(&mut tags, "*") {
            Some(w) => Some(w),
            None if !s && tags.first().is_some_and(|(_, v)| !v) => Some(true),
            None => None,
        };
    } else if tags.iter().any(|(n, _)| n == "*") {
        if tags[0].0 == "*" {
            let w = take(&mut tags, "*").unwrap();
            wildcard = Some(w);
            select = !w;
            base = !w;
        } else {
            select = false;
            base = false;
            wildcard = take(&mut tags, "*");
        }
    } else {
        select = !tags.iter().any(|&(_, v)| v);
        base = select;
        wildcard = None;
    }
    let mut out = String::new();
    let mut first = None;
    let mut stack: Vec<(String, bool, usize)> = Vec::new();
    let mut active: Option<String> = None;
    let mut selected: Vec<String> = Vec::new();
    for (i, line) in contents.split_inclusive('\n').enumerate() {
        let lineno = i + 1;
        let directive = (line.contains("::") && line.contains("[]"))
            .then(|| tag_directive(line))
            .flatten();
        if let Some((end, name)) = directive {
            if end {
                if active.as_deref() == Some(name) {
                    stack.pop();
                    (active, select) = match stack.last() {
                        Some((n, s, _)) => (Some(n.clone()), *s),
                        None => (None, base),
                    };
                } else if get(&tags, name).is_some() {
                    match stack.iter().rposition(|(n, _, _)| n == name) {
                        Some(idx) => {
                            stack.remove(idx);
                            warn(format!(
                                "mismatched end tag (expected '{}' but found '{name}') at line {lineno} of include {path}",
                                active.as_deref().unwrap_or("")
                            ));
                        }
                        None => warn(format!(
                            "unexpected end tag '{name}' at line {lineno} of include {path}"
                        )),
                    }
                }
            } else if let Some(s) = get(&tags, name) {
                select = s;
                if s {
                    selected.push(name.to_owned());
                }
                stack.push((name.to_owned(), s, lineno));
                active = Some(name.to_owned());
            } else if let Some(w) = wildcard {
                select = if active.is_some() && !select {
                    false
                } else {
                    w
                };
                stack.push((name.to_owned(), select, lineno));
                active = Some(name.to_owned());
            }
        } else if select {
            first.get_or_insert(lineno);
            out.push_str(line);
        }
    }
    for (name, _, lineno) in &stack {
        warn(format!(
            "detected unclosed tag '{name}' starting at line {lineno} of include {path}"
        ));
    }
    let missing: Vec<&str> = tags
        .iter()
        .filter(|(n, v)| *v && !selected.contains(n))
        .map(|(n, _)| n.as_str())
        .collect();
    if !missing.is_empty() {
        warn(format!(
            "tag{} '{}' not found in include {path}",
            if missing.len() > 1 { "s" } else { "" },
            missing.join(", ")
        ));
    }
    let whole = base && wildcard != Some(false) && tags.iter().all(|(_, selected)| !selected);
    first.map(|f| (out, f, !whole))
}

/// `Parser.adjust_indentation!`: removes the common indentation of the lines, then indents
/// them by `indent` spaces.
fn reindent(text: &str, indent: i64) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let common = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start_matches([' ', '\t']).len())
        .min()
        .unwrap_or(0);
    let pad = " ".repeat(indent.max(0) as usize);
    lines
        .iter()
        .map(|l| {
            if l.trim().is_empty() {
                l.trim_start_matches([' ', '\t']).to_owned()
            } else {
                format!("{pad}{}", &l[common..])
            }
        })
        .collect()
}

/// Applies what becomes of the directive line `p` to the text and its map.
fn apply(text: &mut String, map: &mut SourceMap, p: &Pending, action: Action) {
    let consumed = !matches!(action, Action::Keep);
    let at = map.handled.partition_point(|&(o, _)| o < p.line_start);
    map.handled.insert(at, (p.line_start, consumed));
    let Action::Insert(pieces) = action else {
        return;
    };
    let mut inserted = String::new();
    let mut new = Vec::new();
    let at = p.term_end;
    let depth = p.depth + 1;
    if p.content_end == p.term_end {
        // The directive is the last line and has no line terminator: the inserted lines
        // start on a line of their own.
        inserted.push('\n');
        new.push(Inclusion {
            range: at..at + 1,
            path: None,
            file: None,
            lineno: p.lineno,
            asciidoc: true,
            depth,
            max_depth: p.max_depth,
            partial: false,
        });
    }
    for piece in pieces {
        let start = at + inserted.len();
        inserted.push_str(&piece.text);
        let (file, path) = piece.source.unzip();
        new.push(Inclusion {
            range: start..at + inserted.len(),
            path,
            file,
            lineno: piece.lineno,
            asciidoc: piece.asciidoc,
            depth,
            max_depth: piece.max_depth.unwrap_or(p.max_depth),
            partial: piece.partial,
        });
    }
    let len = inserted.len();
    text.insert_str(at, &inserted);
    for inc in &mut map.inclusions {
        if inc.range.start >= at {
            inc.range.start += len;
            inc.range.end += len;
        } else if inc.range.contains(&p.line_start) {
            inc.range.end += len;
        }
    }
    for h in &mut map.handled {
        if h.0 >= at {
            h.0 += len;
        }
    }
    map.inclusions.extend(new);
    map.inclusions
        .sort_by_key(|i| (i.range.start, std::cmp::Reverse(i.range.end)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn include_directive_line() {
        assert_eq!(
            include_directive("include::a.adoc[]"),
            Some((false, "a.adoc", None))
        );
        assert_eq!(
            include_directive("\\include::a b.adoc[lines=1]"),
            Some((true, "a b.adoc", Some("lines=1")))
        );
        assert_eq!(include_directive("include:: a.adoc[]"), None);
        assert_eq!(include_directive("include::[]"), None);
        assert_eq!(include_directive("include::a[b]c"), None);
    }

    #[test]
    fn line_selection() {
        let c = "a\nb\nc\nd\n";
        assert_eq!(select_lines(c, "2..3"), Some(("b\nc\n".into(), 2)));
        assert_eq!(select_lines(c, "1;3.."), Some(("a\nc\nd\n".into(), 1)));
        assert_eq!(select_lines(c, "4,2"), Some(("b\nd\n".into(), 2)));
        assert_eq!(select_lines(c, "3..-1"), Some(("c\nd\n".into(), 3)));
        assert_eq!(select_lines(c, "9"), None);
    }

    #[test]
    fn tag_selection() {
        let c = "pre\n// tag::a[]\nA\n// tag::b[]\nB\n// end::b[]\n// end::a[]\npost\n";
        let sel = |spec: &[&str]| {
            select_tags(c, parse_tags(spec).unwrap(), "file: f", &mut |_| {}).map(|(t, ..)| t)
        };
        assert_eq!(sel(&["a"]).as_deref(), Some("A\nB\n"));
        assert_eq!(sel(&["b"]).as_deref(), Some("B\n"));
        assert_eq!(sel(&["a", "!b"]).as_deref(), Some("A\n"));
        assert_eq!(sel(&["!a"]).as_deref(), Some("pre\npost\n"));
        assert_eq!(sel(&["**"]).as_deref(), Some("pre\nA\nB\npost\n"));
        assert_eq!(sel(&["*"]).as_deref(), Some("A\nB\n"));
        assert_eq!(sel(&["**", "!b"]).as_deref(), Some("pre\nA\npost\n"));
        assert_eq!(tag_directive("x # tag::n[] y"), Some((false, "n")));
        assert_eq!(tag_directive("xtag::n[]"), None);
    }

    #[test]
    fn uriish() {
        assert!(is_uriish("https://example.org/a.adoc"));
        assert!(!is_uriish("a.adoc"));
        assert!(!is_uriish("c:/a.adoc"));
    }
}
