//! PDF themes: asciidoctor-pdf's YAML theme files, read as its `ThemeLoader`
//! (`lib/asciidoctor/pdf/theme_loader.rb`) reads them.
//!
//! A theme file is a tree of categories (`heading: { h2: { font_size: 20 } }`) that the loader
//! flattens to keys (`heading_h2_font_size`), in the order of the file. A value can refer to the
//! keys before it (`$base_font_size`), hold arithmetic (`$base_font_size * 1.25`,
//! `round(...)`), measurements (`0.5in`, converted to points) and colours (`FFFFFF`,
//! `[0, 0, 0, 100]` for CMYK). `extends` loads other themes first: the bundled ones (`default`,
//! `base`...), or files.
//!
//! The arithmetic works on strings, as in Ruby: an intermediate result is written as Ruby writes
//! a float (`36.0`) and the operations run again until nothing changes.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use saphyr::{LoadableYamlNode, ScalarOwned, YamlOwned};

/// The bundled themes (`data/themes`), by name (`default` for `default-theme.yml`).
const BUNDLED: &[(&str, &str)] = &[
    ("base", include_str!("../data/themes/base-theme.yml")),
    ("default", include_str!("../data/themes/default-theme.yml")),
    (
        "default-for-print",
        include_str!("../data/themes/default-for-print-theme.yml"),
    ),
    (
        "default-for-print-with-fallback-font",
        include_str!("../data/themes/default-for-print-with-fallback-font-theme.yml"),
    ),
    (
        "default-for-print-with-font-fallbacks",
        include_str!("../data/themes/default-for-print-with-font-fallbacks-theme.yml"),
    ),
    (
        "default-sans",
        include_str!("../data/themes/default-sans-theme.yml"),
    ),
    (
        "default-sans-with-font-fallbacks",
        include_str!("../data/themes/default-sans-with-font-fallbacks-theme.yml"),
    ),
    (
        "default-with-fallback-font",
        include_str!("../data/themes/default-with-fallback-font-theme.yml"),
    ),
    (
        "default-with-font-fallbacks",
        include_str!("../data/themes/default-with-font-fallbacks-theme.yml"),
    ),
];

/// Where the bundled fonts are, in font catalog paths (`GEM_FONTS_DIR/notoserif-...ttf`);
/// [`crate::fonts`] serves them from the binary.
pub const FONTS_DIR: &str = "GEM_FONTS_DIR";

/// A colour (`ColorValue`).
#[derive(Debug, Clone, PartialEq)]
pub enum Color {
    /// `RRGGBB`, upper case.
    Hex(String),
    /// Cyan, magenta, yellow and black, from 0 to 100.
    Cmyk([f64; 4]),
    Transparent,
}

/// A value of a theme.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Color(Color),
    Array(Vec<Value>),
    /// The font catalog (family → style → path) and the `admonition_icon_*` keys.
    Map(BTreeMap<String, Value>),
}

impl Value {
    /// The value as Ruby's `to_s` writes it, for a variable expanded in a string.
    fn to_ruby_s(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Bool(b) => b.to_string(),
            Value::Int(n) => n.to_string(),
            Value::Float(f) => ruby_float(*f),
            Value::Str(s) => s.clone(),
            Value::Color(Color::Hex(h)) => h.clone(),
            Value::Color(Color::Transparent) => "transparent".to_owned(),
            Value::Color(Color::Cmyk(c)) => format!(
                "[{}]",
                c.iter()
                    .map(|v| ruby_num(*v))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Value::Array(a) => format!(
                "[{}]",
                a.iter().map(Value::inspect).collect::<Vec<_>>().join(", ")
            ),
            Value::Map(_) => "{}".to_owned(),
        }
    }

    /// Ruby's `inspect`, for the elements of an array.
    fn inspect(&self) -> String {
        match self {
            Value::Null => "nil".to_owned(),
            Value::Str(s) => format!("{s:?}"),
            Value::Color(Color::Hex(h)) => format!("{h:?}"),
            other => other.to_ruby_s(),
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(n) => Some(*n as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The value as JSON, for comparing with Ruby (`scripts/compare-pdf-themes-with-ruby.py`).
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Value::Null => serde_json::Value::Null,
            Value::Bool(b) => json!(b),
            Value::Int(n) => json!(n),
            Value::Float(f) => json!(f),
            Value::Str(s) => json!(s),
            Value::Color(Color::Hex(h)) => json!(h),
            Value::Color(Color::Transparent) => json!("transparent"),
            Value::Color(Color::Cmyk(c)) => {
                json!(c.iter().map(|v| num_json(*v)).collect::<Vec<_>>())
            }
            Value::Array(a) => json!(a.iter().map(Value::to_json).collect::<Vec<_>>()),
            Value::Map(m) => json!(
                m.iter()
                    .map(|(k, v)| (k.clone(), v.to_json()))
                    .collect::<serde_json::Map<_, _>>()
            ),
        }
    }
}

fn num_json(v: f64) -> serde_json::Value {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        serde_json::json!(v as i64)
    } else {
        serde_json::json!(v)
    }
}

/// A loaded theme: its keys, flattened, and the directory its assets are relative to.
#[derive(Debug, Clone, Default)]
pub struct Theme {
    pub values: BTreeMap<String, Value>,
    /// The directory of the theme file (`None` for a bundled theme).
    pub dir: Option<PathBuf>,
}

impl Theme {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.get(key).filter(|v| **v != Value::Null)
    }

    pub fn f64(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(Value::as_f64)
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str)
    }

    pub fn color(&self, key: &str) -> Option<&Color> {
        match self.get(key)? {
            Value::Color(c) => Some(c),
            _ => None,
        }
    }

    /// The theme as JSON (an object of its keys).
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Object(
            self.values
                .iter()
                .map(|(k, v)| (k.clone(), v.to_json()))
                .collect(),
        )
    }

    fn set(&mut self, key: &str, value: Value) {
        self.values.insert(key.to_owned(), value);
    }

    fn set_default(&mut self, key: &str, value: Value) {
        if self.get(key).is_none() {
            self.set(key, value);
        }
    }

    /// `load_theme`: the theme named (`default` if none), or the theme file (a name ending in
    /// `.yml`, relative to `dir`).
    pub fn load(name: Option<&str>, dir: Option<&Path>) -> Result<Theme, String> {
        let source = resolve(name, dir)?;
        if let Source::Bundled("base") = source {
            return load_base();
        }
        let mut loader = Loader {
            loaded: HashSet::new(),
            warnings: Vec::new(),
            error: None,
        };
        let mut theme = Theme::default();
        theme.set("base_font_size", Value::Int(12));
        let mut theme = loader.load_file(&source, theme)?;
        if let Some(error) = loader.error {
            return Err(error);
        }
        if let Source::File(path) = &source {
            theme.set_default("base_text_align", Value::Str("left".into()));
            theme.set_default("base_line_height", Value::Int(1));
            theme.set_default("base_font_color", Value::Color(Color::Hex("000000".into())));
            let codespan = theme
                .get("codespan_font_family")
                .cloned()
                .unwrap_or(Value::Str("Courier".into()));
            theme.set_default("code_font_family", codespan.clone());
            theme.set_default("conum_font_family", codespan);
            if let Some(heading) = theme.get("heading_font_family").cloned() {
                theme.set_default("abstract_title_font_family", heading.clone());
                theme.set_default("sidebar_title_font_family", heading);
            }
            theme.dir = path.parent().map(Path::to_owned);
        }
        Ok(theme)
    }
}

/// Where a theme comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Source {
    Bundled(&'static str),
    File(PathBuf),
}

/// `resolve_theme_file`: a bundled theme by name, or a theme file (`name-theme.yml` in `dir`,
/// or a path ending in `.yml`).
fn resolve(name: Option<&str>, dir: Option<&Path>) -> Result<Source, String> {
    let name = name.unwrap_or("default");
    if name.ends_with(".yml") {
        let path = match dir {
            Some(dir) => dir.join(name),
            None => PathBuf::from(name),
        };
        return Ok(Source::File(path));
    }
    match dir {
        Some(dir) => Ok(Source::File(dir.join(format!("{name}-theme.yml")))),
        None => BUNDLED
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(n, _)| Source::Bundled(n))
            .ok_or_else(|| format!("no such theme: {name}")),
    }
}

/// The base theme, loaded as it is (`load_base_theme`).
fn load_base() -> Result<Theme, String> {
    let yaml = parse_yaml(bundled_text("base"))?;
    let mut theme = Theme::default();
    if let YamlOwned::Mapping(map) = yaml {
        for (k, v) in map {
            if let Some(k) = yaml_str(&k) {
                theme.set(&k, from_yaml(&v));
            }
        }
    }
    Ok(theme)
}

fn bundled_text(name: &str) -> &'static str {
    BUNDLED
        .iter()
        .find(|(n, _)| *n == name)
        .map_or("", |(_, t)| t)
}

struct Loader {
    loaded: HashSet<Source>,
    warnings: Vec<String>,
    /// What makes the theme invalid (the converter then reverts to the default theme).
    error: Option<String>,
}

impl Loader {
    /// `load_file`: the themes it extends, then its own keys.
    fn load_file(&mut self, source: &Source, mut theme: Theme) -> Result<Theme, String> {
        let text = match source {
            Source::Bundled(name) => bundled_text(name).to_owned(),
            Source::File(path) => {
                let text = std::fs::read_to_string(path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                // a theme of the user may write `#FFF`, which YAML would read as a comment
                text.split_inclusive('\n').map(quote_hex_color).collect()
            }
        };
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let yaml = parse_yaml(&text)?;
        self.loaded.insert(source.clone());
        let mut entries: Vec<(String, YamlOwned)> = match yaml {
            YamlOwned::Mapping(map) => map
                .into_iter()
                .filter_map(|(k, v)| yaml_str(&k).map(|k| (k, v)))
                .collect(),
            _ => return Ok(theme),
        };
        if let Some(pos) = entries.iter().position(|(k, _)| k == "extends") {
            let (_, extends) = entries.remove(pos);
            let extends: Vec<String> = match &extends {
                YamlOwned::Sequence(items) => items.iter().filter_map(yaml_str).collect(),
                other => yaml_str(other).into_iter().collect(),
            };
            for extend in extends {
                let (extend, force) = match extend.strip_suffix(" !important") {
                    Some(e) => (e.to_owned(), true),
                    None => (extend, false),
                };
                if extend == "base" {
                    let key = Source::Bundled("base");
                    if self.loaded.insert(key) || force {
                        // `theme_data.to_h.merge load_base_theme.to_h`
                        theme.values.extend(load_base()?.values);
                    }
                    continue;
                }
                let next = if let Some(Source::Bundled(name)) = BUNDLED
                    .iter()
                    .find(|(n, _)| *n == extend)
                    .map(|(n, _)| Source::Bundled(n))
                {
                    Source::Bundled(name)
                } else {
                    let base = match source {
                        Source::File(path) if extend.starts_with("./") => {
                            path.parent().map(Path::to_owned)
                        }
                        Source::File(path) => path.parent().map(Path::to_owned),
                        Source::Bundled(_) => None,
                    };
                    resolve(Some(&extend), base.as_deref())?
                };
                if !self.loaded.contains(&next) || force {
                    theme = self.load_file(&next, theme)?;
                }
            }
        }
        for (key, value) in entries {
            self.process_entry(&key, &value, &mut theme, true);
        }
        Ok(theme)
    }

    /// `process_entry`: a key and its value, flattened into the theme.
    fn process_entry(&mut self, key: &str, val: &YamlOwned, data: &mut Theme, normalize: bool) {
        let mut key = if normalize && key.contains('-') {
            key.replace('-', "_")
        } else {
            key.to_owned()
        };
        if key == "font" {
            if let YamlOwned::Mapping(map) = val {
                for (subkey, subval) in map {
                    if let Some(subkey) = yaml_str(subkey)
                        && (subkey == "catalog" || subkey == "fallbacks")
                    {
                        self.process_entry(&format!("font_{subkey}"), subval, data, false);
                    }
                }
            }
            return;
        }
        if key == "font_catalog" {
            let value = match val {
                YamlOwned::Mapping(map) => {
                    let merge = map
                        .iter()
                        .any(|(k, _)| yaml_str(k).as_deref() == Some("merge"));
                    let mut catalog = match (merge, data.get("font_catalog")) {
                        (true, Some(Value::Map(existing))) => existing.clone(),
                        _ => BTreeMap::new(),
                    };
                    for (name, styles) in map {
                        let Some(name) = yaml_str(name) else { continue };
                        if name == "merge" {
                            continue;
                        }
                        let styles: Vec<(String, String)> = match styles {
                            YamlOwned::Mapping(m) => m
                                .iter()
                                .filter_map(|(s, p)| match p {
                                    YamlOwned::Value(ScalarOwned::String(p)) => {
                                        Some((yaml_str(s)?, p.clone()))
                                    }
                                    _ => {
                                        // Ruby fails on a path that isn't a string
                                        self.error.get_or_insert_with(|| {
                                            format!(
                                                "font catalog: the path of {name} is not a string"
                                            )
                                        });
                                        None
                                    }
                                })
                                .collect(),
                            other => match yaml_str(other) {
                                Some(path) => vec![("*".to_owned(), path)],
                                None => continue,
                            },
                        };
                        let mut accum = BTreeMap::new();
                        for (style, path) in styles {
                            let path = self.expand_vars(&path, data).to_ruby_s();
                            match style.as_str() {
                                "*" => {
                                    for s in ["normal", "bold", "italic", "bold_italic"] {
                                        accum.insert(s.to_owned(), Value::Str(path.clone()));
                                    }
                                }
                                "regular" => {
                                    accum.insert("normal".to_owned(), Value::Str(path));
                                }
                                other => {
                                    accum.insert(other.to_owned(), Value::Str(path));
                                }
                            }
                        }
                        catalog.insert(name, Value::Map(accum));
                    }
                    Value::Map(catalog)
                }
                _ => Value::Null,
            };
            data.set(&key, value);
            return;
        }
        if key == "font_fallbacks" {
            let value = match val {
                YamlOwned::Sequence(items) => Value::Array(
                    items
                        .iter()
                        .map(|i| self.expand_vars(&from_yaml(i).to_ruby_s(), data))
                        .collect(),
                ),
                _ => Value::Array(Vec::new()),
            };
            data.set(&key, value);
            return;
        }
        if key.starts_with("admonition_icon_") {
            if let YamlOwned::Mapping(map) = val {
                let mut accum = BTreeMap::new();
                for (k2, v2) in map {
                    let Some(k2) = yaml_str(k2) else { continue };
                    let k2 = k2.replace('-', "_");
                    let v = from_yaml(v2);
                    let v = if k2.ends_with("_color") {
                        to_color(self.evaluate(&v, data, false))
                    } else {
                        self.evaluate(&v, data, true)
                    };
                    accum.insert(k2, v);
                }
                data.set(&key, Value::Map(accum));
            } else if !matches!(val, YamlOwned::Value(ScalarOwned::Null)) {
                // `{}.tap { ... } if val`: a value that isn't a mapping gives an empty one
                data.set(&key, Value::Map(BTreeMap::new()));
            }
            return;
        }
        if let YamlOwned::Mapping(map) = val {
            if let Some(rekey) = deprecated_category(&key) {
                self.warnings.push(format!(
                    "the {} theme category is deprecated; use the {} category instead",
                    key.replace('_', "-"),
                    rekey.replace('_', "-")
                ));
                key = rekey.to_owned();
            }
            for (subkey, subval) in map {
                let Some(subkey) = yaml_str(subkey) else {
                    continue;
                };
                let subkey = if key == "role" || !subkey.contains('-') {
                    subkey
                } else {
                    subkey.replace('-', "_")
                };
                self.process_entry(&format!("{key}_{subkey}"), subval, data, false);
            }
            return;
        }
        let value = from_yaml(val);
        let rekey = deprecated_key(&key).or_else(|| {
            (key.starts_with("role_") && key.ends_with("_align")).then(|| {
                let stem = key
                    .strip_suffix("_text_align")
                    .or_else(|| key.strip_suffix("_align"))
                    .unwrap_or(&key);
                format!("{stem}_text_align")
            })
        });
        if let Some(rekey) = rekey {
            let v = self.evaluate(&value, data, false);
            data.set(&rekey, v);
        } else if matches!(
            key.as_str(),
            "example_padding" | "quote_padding" | "sidebar_padding" | "verse_padding"
        ) {
            let mut v = self.evaluate(&value, data, true);
            // themes made before the converter had smart margins
            if let Value::Array(items) = &mut v
                && items.len() > 2
                && ruby_to_f_value(&items[0]) >= 0.0
                && ruby_to_f_value(&items[2]) <= 0.0
            {
                items[2] = items[0].clone();
            }
            data.set(&key, v);
        } else if key.ends_with("_color") {
            let array = matches!(value, Value::Array(_));
            let several = if key == "table_border_color" {
                array
            } else {
                key == "table_grid_color" && matches!(&value, Value::Array(a) if a.len() == 2)
            };
            let v = match (several, &value) {
                (true, Value::Array(items)) => Value::Array(
                    items
                        .iter()
                        .map(|i| to_color(self.evaluate(i, data, false)))
                        .collect(),
                ),
                _ => to_color(self.evaluate(&value, data, false)),
            };
            data.set(&key, v);
        } else if key.ends_with("_content") || key == "kbd_separator" {
            let key = if key == "kbd_separator" {
                self.warnings.push(
                    "the kbd-separator theme key is deprecated; use the kbd-separator-content key instead"
                        .to_owned(),
                );
                "kbd_separator_content".to_owned()
            } else {
                key
            };
            let v = Value::Str(self.expand_vars(&value.to_ruby_s(), data).to_ruby_s());
            data.set(&key, v);
        } else {
            let v = self.evaluate(&value, data, true);
            data.set(&key, v);
        }
    }

    /// `evaluate`: variables expanded, and the arithmetic done unless `math` is off.
    fn evaluate(&mut self, expr: &Value, vars: &Theme, math: bool) -> Value {
        match expr {
            Value::Str(s) => {
                let expanded = self.expand_vars(s, vars);
                if math {
                    evaluate_math(expanded)
                } else {
                    expanded
                }
            }
            Value::Array(items) => {
                Value::Array(items.iter().map(|i| self.evaluate(i, vars, math)).collect())
            }
            other => other.clone(),
        }
    }

    /// `expand_vars`: `$name` replaced by the value of the key before it; a lone variable (or
    /// its negation) gives the value itself.
    fn expand_vars(&mut self, expr: &str, vars: &Theme) -> Value {
        let Some(idx) = expr.find('$') else {
            return Value::Str(expr.to_owned());
        };
        if idx == 0
            && let Some(name) = lone_variable(expr)
        {
            return self.resolve_var(vars, expr, name);
        }
        if idx == 1
            && expr.starts_with('-')
            && let Some(name) = lone_variable(&expr[1..])
        {
            return match self.resolve_var(vars, &expr[1..], name) {
                Value::Int(n) => Value::Int(-n),
                Value::Float(f) => Value::Float(-f),
                other => Value::Str(format!("-{}", other.to_ruby_s())),
            };
        }
        let mut out = String::new();
        let mut rest = expr;
        while let Some(i) = rest.find('$') {
            out.push_str(&rest[..i]);
            let after = &rest[i + 1..];
            let len = after
                .find(|c: char| {
                    !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
                })
                .unwrap_or(after.len());
            if len == 0 {
                out.push('$');
                rest = after;
                continue;
            }
            let name = &after[..len];
            out.push_str(
                &self
                    .resolve_var(vars, &rest[i..i + 1 + len], name)
                    .to_ruby_s(),
            );
            rest = &after[len..];
        }
        out.push_str(rest);
        Value::Str(out)
    }

    /// `resolve_var`: the value of a key (the deprecated names too), or the reference as written.
    fn resolve_var(&mut self, vars: &Theme, reference: &str, name: &str) -> Value {
        let name = name.replace('-', "_");
        if let Some(v) = vars.values.get(&name) {
            return v.clone();
        }
        for (old, new) in DEPRECATED_CATEGORIES {
            if let Some(rest) = name.strip_prefix(&format!("{old}_"))
                && let Some(v) = vars.values.get(&format!("{new}_{rest}"))
            {
                return v.clone();
            }
        }
        if let Some(new) = deprecated_key(&name)
            && let Some(v) = vars.values.get(&new)
        {
            return v.clone();
        }
        self.warnings.push(format!(
            "unknown variable reference in PDF theme: {reference}"
        ));
        Value::Str(reference.to_owned())
    }
}

/// `LoneVariableRx`: `$name` and nothing else.
fn lone_variable(expr: &str) -> Option<&str> {
    let name = expr.strip_prefix('$')?;
    (!name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'))
    .then_some(name)
}

const DEPRECATED_CATEGORIES: [(&str, &str); 4] = [
    ("blockquote", "quote"),
    ("key", "kbd"),
    ("literal", "codespan"),
    ("outline_list", "list"),
];

fn deprecated_category(key: &str) -> Option<&'static str> {
    DEPRECATED_CATEGORIES
        .iter()
        .find(|(old, _)| *old == key)
        .map(|(_, new)| *new)
}

/// `DeprecatedKeys`: `table_caption_side`, and the `*_align` keys now `*_text_align`.
fn deprecated_key(key: &str) -> Option<String> {
    if key == "table_caption_side" {
        return Some("table_caption_end".to_owned());
    }
    const PREFIXES: [&str; 14] = [
        "base",
        "heading",
        "heading_h1",
        "heading_h2",
        "heading_h3",
        "heading_h4",
        "heading_h5",
        "heading_h6",
        "title_page",
        "abstract",
        "abstract_title",
        "admonition_label",
        "sidebar_title",
        "toc_title",
    ];
    let prefix = key.strip_suffix("_align")?;
    PREFIXES
        .contains(&prefix)
        .then(|| format!("{prefix}_text_align"))
}

/// `evaluate_math`: measurements to points, then `*`, `/`, `^`, then `+`, `-`, then
/// `round(...)`, `floor(...)`, `ceil(...)`; a number if anything changed, else the text.
fn evaluate_math(expr: Value) -> Value {
    let Value::Str(original) = expr else {
        return expr;
    };
    let mut expr = resolve_measurement_values(&original);
    // `em` or `rem` after a number: set aside, and put back after the result
    let mut units = None;
    if expr.contains("em ")
        && let Some((start, len)) = relative_units(&expr)
    {
        units = Some(expr[start..start + len].to_owned());
        expr = format!("{}{}", &expr[..start], &expr[start + len..]);
    }
    while expr.contains(['*', '/', '^']) {
        let result = apply_ops(&expr, &['*', '/', '^']);
        if result == expr {
            break;
        }
        expr = result;
    }
    while expr.contains(['+', '-']) {
        let result = apply_ops(&expr, &['+', '-']);
        if result == expr {
            break;
        }
        expr = result;
    }
    let mut number: Option<Value> = None;
    if expr.ends_with(')') {
        for func in ["round", "floor", "ceil"] {
            if let Some(inner) = expr
                .strip_prefix(func)
                .and_then(|r| r.strip_prefix('('))
                .and_then(|r| r.strip_suffix(')'))
            {
                let v = ruby_to_f(inner);
                let r = match func {
                    "round" => ruby_round(v),
                    "floor" => v.floor(),
                    _ => v.ceil(),
                };
                number = Some(Value::Int(r as i64));
                break;
            }
        }
    }
    if number.is_none() && expr == original {
        return Value::Str(original);
    }
    let value = number.unwrap_or_else(|| {
        let (i, f) = (ruby_to_i(&expr), ruby_to_f(&expr));
        if i as f64 == f {
            Value::Int(i)
        } else {
            Value::Float(f)
        }
    });
    match units {
        Some(units) => Value::Str(format!("{}{units}", value.to_ruby_s())),
        None => value,
    }
}

/// `RelativeUnitsRx = /(?<=\d)(r?em)(?= )/`: where the first `em` or `rem` after a digit and
/// before a space is.
fn relative_units(expr: &str) -> Option<(usize, usize)> {
    let bytes = expr.as_bytes();
    for i in 1..bytes.len() {
        if !bytes[i - 1].is_ascii_digit() {
            continue;
        }
        for unit in ["rem", "em"] {
            if expr[i..].starts_with(unit) && bytes.get(i + unit.len()) == Some(&b' ') {
                return Some((i, unit.len()));
            }
        }
    }
    None
}

/// A number as the regexes of the loader match it (`-?\d+(?:\.\d+)?`) at `i`; its end.
fn number_at(s: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    if s.get(j) == Some(&b'-') {
        j += 1;
    }
    let digits = s[j..].iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    j += digits;
    if s.get(j) == Some(&b'.') {
        let frac = s[j + 1..].iter().take_while(|b| b.is_ascii_digit()).count();
        if frac > 0 {
            j += 1 + frac;
        }
    }
    Some(j)
}

/// One pass of `MultiplyDivideOpRx` or `AddSubtractOpRx` (`a op b`, with spaces around `op`),
/// each match replaced by its result as Ruby writes a float.
fn apply_ops(expr: &str, ops: &[char]) -> String {
    let s = expr.as_bytes();
    let mut out = String::with_capacity(expr.len());
    let mut i = 0;
    while i < s.len() {
        let matched = (|| {
            let a_end = number_at(s, i)?;
            let mut j = a_end;
            let spaces = s[j..].iter().take_while(|&&b| b == b' ').count();
            if spaces == 0 {
                return None;
            }
            j += spaces;
            let op = *s.get(j)? as char;
            if !ops.contains(&op) {
                return None;
            }
            j += 1;
            let spaces = s[j..].iter().take_while(|&&b| b == b' ').count();
            if spaces == 0 {
                return None;
            }
            j += spaces;
            let b_start = j;
            let b_end = number_at(s, j)?;
            let a: f64 = expr[i..a_end].parse().ok()?;
            let b: f64 = expr[b_start..b_end].parse().ok()?;
            let r = match op {
                '*' => a * b,
                '/' => a / b,
                '^' => a.powf(b),
                '+' => a + b,
                _ => a - b,
            };
            Some((b_end, r))
        })();
        match matched {
            Some((end, r)) => {
                out.push_str(&ruby_float(r));
                i = end;
            }
            None => {
                let c = expr[i..].chars().next().unwrap_or(' ');
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    out
}

/// `resolve_measurement_values`: each measurement (`0.5in`, after the start, a space or `(` and
/// before the end, a space or `)`) in points.
fn resolve_measurement_values(s: &str) -> String {
    const UNITS: [&str; 6] = ["in", "mm", "cm", "pt", "px", "pc"];
    let hint = s
        .as_bytes()
        .windows(3)
        .any(|w| w[0].is_ascii_digit() && UNITS.iter().any(|u| u.as_bytes() == &w[1..3]));
    if !hint {
        return s.to_owned();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        let at_start = i == 0 || matches!(b[i - 1], b' ' | b'(');
        let matched = at_start
            .then(|| {
                let end = number_at(b, i)?;
                let unit = UNITS.iter().find(|u| s[end..].starts_with(*u))?;
                let after = end + 2;
                if !(after == b.len() || matches!(b[after], b' ' | b')')) {
                    return None;
                }
                let n: f64 = s[i..end].parse().ok()?;
                Some((after, to_pt(n, unit)))
            })
            .flatten();
        match matched {
            Some((end, pt)) => {
                out.push_str(&ruby_float(pt));
                i = end;
            }
            None => {
                let c = s[i..].chars().next().unwrap_or(' ');
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    out
}

/// `to_pt`: a measurement in points.
pub fn to_pt(n: f64, unit: &str) -> f64 {
    match unit {
        "in" => n * 72.0,
        "mm" => n * (72.0 / 25.4),
        "cm" => n * (720.0 / 25.4),
        "px" => n * 0.75,
        "pc" => n * 12.0,
        _ => n,
    }
}

/// `to_color`: a colour from a hex string (`f00`, `FF0000`), an integer, `[r, g, b]`,
/// `[c, m, y, k]` or `transparent`.
fn to_color(value: Value) -> Value {
    let hex = |s: &str| -> Value {
        let resolved = match s.len() {
            6 => s.to_owned(),
            3 => s.chars().flat_map(|c| [c, c]).collect(),
            _ => {
                let cut: String = s.chars().take(6).collect();
                format!("{cut:0>6}")
            }
        };
        Value::Color(Color::Hex(resolved.to_uppercase()))
    };
    match value {
        Value::Color(_) => value,
        Value::Null => Value::Null,
        Value::Array(items) if items.len() == 4 => {
            let mut cmyk = [0.0; 4];
            for (k, item) in items.iter().enumerate() {
                cmyk[k] = match item {
                    Value::Int(n) => {
                        let n = *n as f64;
                        if n > 1.0 { n } else { n * 100.0 }
                    }
                    Value::Float(f) => {
                        if *f > 1.0 {
                            *f
                        } else {
                            f * 100.0
                        }
                    }
                    other => ruby_to_f(other.to_ruby_s().trim_end_matches('%')),
                };
            }
            if cmyk == [0.0; 4] {
                Value::Color(Color::Hex("FFFFFF".into()))
            } else if cmyk == [100.0; 4] {
                Value::Color(Color::Hex("000000".into()))
            } else {
                Value::Color(Color::Cmyk(cmyk))
            }
        }
        Value::Array(items) if items.len() == 3 => Value::Color(Color::Hex(
            items
                .iter()
                .map(|v| format!("{:02X}", v.as_f64().unwrap_or(0.0) as i64))
                .collect(),
        )),
        Value::Array(items) => hex(&items.iter().map(Value::to_ruby_s).collect::<String>()),
        Value::Str(s) if s == "transparent" => Value::Color(Color::Transparent),
        Value::Str(s) if s.len() == 6 => Value::Color(Color::Hex(s.to_uppercase())),
        Value::Str(s) => hex(&s),
        other => {
            let s = other.to_ruby_s();
            if s.len() == 6 {
                Value::Color(Color::Hex(s.to_uppercase()))
            } else {
                hex(&s)
            }
        }
    }
}

/// `HexColorEntryRx`: a line `key: #ABC` or `some_color: ABC123` gets its hex colour quoted
/// (without the `#`), so YAML reads it as a string and not a comment or a number.
fn quote_hex_color(line: &str) -> String {
    let (body, eol) = match line.strip_suffix('\n') {
        Some(b) => (b, "\n"),
        None => (line, ""),
    };
    let Some(colon) = body.find(": ") else {
        return line.to_owned();
    };
    let key = &body[..colon];
    let indent = key.len() - key.trim_start_matches(' ').len();
    let name = &key[indent..];
    if name.is_empty() || name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return line.to_owned();
    }
    let rest = body[colon + 1..].trim_start_matches(' ');
    if rest == "null" {
        return line.to_owned();
    }
    let (quote, rest) = match rest.chars().next() {
        Some(q @ ('"' | '\'')) => (Some(q), &rest[1..]),
        _ => (None, rest),
    };
    let (hash, rest) = match rest.strip_prefix('#') {
        Some(r) => (true, r),
        None => (false, rest),
    };
    let digits = rest.chars().take_while(char::is_ascii_hexdigit).count();
    if !(3..=6).contains(&digits) {
        return line.to_owned();
    }
    let value = &rest[..digits];
    let mut tail = &rest[digits..];
    if let Some(q) = quote {
        match tail.strip_prefix(q) {
            Some(t) => tail = t,
            None => return line.to_owned(),
        }
    }
    let tail = tail.trim_start_matches(' ');
    if !(tail.is_empty() || tail.starts_with('#')) {
        return line.to_owned();
    }
    let value = if hash || name.ends_with("color") {
        format!("'{value}'")
    } else {
        value.to_owned()
    };
    format!("{key}: {value}{eol}")
}

fn parse_yaml(text: &str) -> Result<YamlOwned, String> {
    let docs = YamlOwned::load_from_str(text).map_err(|e| e.to_string())?;
    Ok(docs.into_iter().next().unwrap_or(YamlOwned::BadValue))
}

/// A YAML key or scalar as a string.
fn yaml_str(y: &YamlOwned) -> Option<String> {
    match y {
        YamlOwned::Value(ScalarOwned::String(s)) => Some(s.clone()),
        YamlOwned::Value(ScalarOwned::Integer(n)) => Some(n.to_string()),
        YamlOwned::Value(ScalarOwned::FloatingPoint(f)) => Some(ruby_float(f.0)),
        YamlOwned::Value(ScalarOwned::Boolean(b)) => Some(b.to_string()),
        YamlOwned::Representation(s, _, _) => Some(s.clone()),
        _ => None,
    }
}

/// A YAML value as a theme value (before evaluation).
fn from_yaml(y: &YamlOwned) -> Value {
    match y {
        YamlOwned::Value(ScalarOwned::Null) => Value::Null,
        YamlOwned::Value(ScalarOwned::Boolean(b)) => Value::Bool(*b),
        YamlOwned::Value(ScalarOwned::Integer(n)) => Value::Int(*n),
        YamlOwned::Value(ScalarOwned::FloatingPoint(f)) => Value::Float(f.0),
        YamlOwned::Value(ScalarOwned::String(s)) => Value::Str(s.clone()),
        YamlOwned::Representation(s, _, _) => Value::Str(s.clone()),
        YamlOwned::Sequence(items) => Value::Array(items.iter().map(from_yaml).collect()),
        YamlOwned::Mapping(map) => Value::Map(
            map.iter()
                .filter_map(|(k, v)| Some((yaml_str(k)?, from_yaml(v))))
                .collect(),
        ),
        YamlOwned::Tagged(_, inner) => from_yaml(inner),
        _ => Value::Null,
    }
}

/// A float as Ruby's `Float#to_s` writes it: `36.0`, `0.5`, `1.0e-05`, `1.0e+16`.
pub fn ruby_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".to_owned();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let abs = f.abs();
    if abs != 0.0 && !(1e-4..1e16).contains(&abs) {
        let s = format!("{f:e}");
        let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let mantissa = if mantissa.contains('.') {
            mantissa.to_owned()
        } else {
            format!("{mantissa}.0")
        };
        let exp: i32 = exp.parse().unwrap_or(0);
        return format!(
            "{mantissa}e{}{:02}",
            if exp < 0 { '-' } else { '+' },
            exp.abs()
        );
    }
    let s = format!("{f}");
    if s.contains('.') { s } else { format!("{s}.0") }
}

/// A number as Ruby writes it: `36` for an integral value, else as a float.
fn ruby_num(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        ruby_float(v)
    }
}

/// `String#to_i`: the leading integer, 0 if none.
fn ruby_to_i(s: &str) -> i64 {
    let s = s.trim_start();
    let b = s.as_bytes();
    let mut end = usize::from(matches!(b.first(), Some(b'-' | b'+')));
    end += b[end..].iter().take_while(|c| c.is_ascii_digit()).count();
    s[..end].parse().unwrap_or(0)
}

/// `String#to_f`: the leading float, 0.0 if none.
fn ruby_to_f(s: &str) -> f64 {
    let s = s.trim_start();
    let b = s.as_bytes();
    let mut end = usize::from(matches!(b.first(), Some(b'-' | b'+')));
    let int = b[end..].iter().take_while(|c| c.is_ascii_digit()).count();
    end += int;
    if b.get(end) == Some(&b'.') {
        let frac = b[end + 1..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if frac > 0 {
            end += 1 + frac;
        }
    }
    if int > 0 && matches!(b.get(end), Some(b'e' | b'E')) {
        let mut k = end + 1;
        k += usize::from(matches!(b.get(k), Some(b'-' | b'+')));
        let exp = b[k..].iter().take_while(|c| c.is_ascii_digit()).count();
        if exp > 0 {
            end = k + exp;
        }
    }
    s[..end].parse().unwrap_or(0.0)
}

fn ruby_to_f_value(v: &Value) -> f64 {
    match v {
        Value::Int(n) => *n as f64,
        Value::Float(f) => *f,
        other => ruby_to_f(&other.to_ruby_s()),
    }
}

/// `Float#round`: half away from zero.
fn ruby_round(v: f64) -> f64 {
    v.round()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme() {
        let t = Theme::load(None, None).unwrap();
        assert_eq!(t.f64("base_font_size"), Some(10.5));
        // $base_line_height_length / 10.5
        assert_eq!(t.f64("base_line_height"), Some(12.0 / 10.5));
        // round($base_font_size * 1.25)
        assert_eq!(t.get("base_font_size_large"), Some(&Value::Int(13)));
        // 0.5in
        assert_eq!(
            t.get("page_margin"),
            Some(&Value::Array(vec![
                Value::Int(36),
                Value::Float(0.67 * 72.0),
                Value::Float(0.67 * 72.0),
                Value::Float(0.67 * 72.0)
            ]))
        );
        assert_eq!(
            t.color("base_font_color"),
            Some(&Color::Hex("333333".into()))
        );
        assert_eq!(t.str("role_big_font_size"), Some("1.2em"));
        let Some(Value::Map(catalog)) = t.get("font_catalog") else {
            panic!("no font catalog")
        };
        assert!(catalog.contains_key("Noto Serif"));
    }

    #[test]
    fn math() {
        let e = |s: &str| evaluate_math(Value::Str(s.to_owned()));
        assert_eq!(e("12 * 2"), Value::Int(24));
        assert_eq!(e("1 + 2 * 3"), Value::Int(7));
        assert_eq!(e("round(10.5 * 1.25)"), Value::Int(13));
        assert_eq!(e("0.5in"), Value::Int(36));
        assert_eq!(e("1.5em * 2"), Value::Str("3em".to_owned()));
        assert_eq!(e("solid"), Value::Str("solid".to_owned()));
    }

    #[test]
    fn colors() {
        assert_eq!(
            to_color(Value::Str("f00".into())),
            Value::Color(Color::Hex("FF0000".into()))
        );
        assert_eq!(
            to_color(Value::Int(0)),
            Value::Color(Color::Hex("000000".into()))
        );
        assert_eq!(
            to_color(Value::Array(vec![
                Value::Int(255),
                Value::Int(0),
                Value::Int(16)
            ])),
            Value::Color(Color::Hex("FF0010".into()))
        );
        assert_eq!(
            quote_hex_color("  font_color: #FFF\n"),
            "  font_color: 'FFF'\n"
        );
        assert_eq!(
            quote_hex_color("font_color: 333333 # grey\n"),
            "font_color: '333333'\n"
        );
        assert_eq!(quote_hex_color("line_height: 1.2\n"), "line_height: 1.2\n");
    }

    #[test]
    fn ruby_floats() {
        assert_eq!(ruby_float(36.0), "36.0");
        assert_eq!(ruby_float(0.5), "0.5");
        assert_eq!(ruby_float(1e-5), "1.0e-05");
    }
}
