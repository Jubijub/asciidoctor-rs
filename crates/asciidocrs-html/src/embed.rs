//! Rich content from a URL: `embed::https://...[]`, a block macro on a line of its own (and,
//! with the `embed-links` attribute, a paragraph that is only a URL).
//!
//! A URL resolves, in turn, to:
//!
//! 1. a player or post that needs no fetching: YouTube and Vimeo (as `video::`), Instagram
//!    (its `embed.js` renders the post, as Hugo's shortcode does);
//! 2. what the embed cache holds for it (`embed-cachedir`, `.embed-cache` in the document's
//!    directory by default; files to commit, so that a build needs no network);
//! 3. the HTML of its oEmbed provider: those known (X, Bluesky, Reddit, TikTok, Spotify,
//!    SoundCloud, CodePen), or the one the page names (`<link rel="alternate"
//!    type="application/json+oembed">`, Mastodon...);
//! 4. a card from the page's Open Graph tags (`og:title`, `og:description`, `og:image`,
//!    `og:site_name`, else the Twitter card tags, the `<title>` and the description);
//! 5. a link, with a warning.
//!
//! Steps 3 and 4 fetch, only with `allow-uri-read` (below the `secure` mode), as Asciidoctor
//! reads remote content; what they find goes to the cache. `embed::url[%card]` skips to the
//! card, `[%link]` to the link; `title=` and `description=` replace those of a card.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

/// The `embed::target[attrs]` of a line, if it is one.
pub fn macro_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    let rest = line.strip_prefix("embed::")?;
    let open = rest.find('[')?;
    let target = &rest[..open];
    let attrs = rest[open + 1..].strip_suffix(']')?;
    (!target.is_empty() && !target.contains(char::is_whitespace))
        .then(|| (target.to_owned(), attrs.to_owned()))
}

/// The URL a line is, if it is only one (`http://` or `https://`, no space).
pub fn bare_url(line: &str) -> Option<String> {
    let line = line.trim();
    ((line.starts_with("https://") || line.starts_with("http://"))
        && !line.contains(char::is_whitespace)
        && line.len() > "https://".len())
    .then(|| line.to_owned())
}

/// The embed of a paragraph, from its source (`location` in the parse's source): the URL
/// and the attribute list, when the paragraph is a single line `embed::url[...]`, or with
/// `links` (the `embed-links` attribute) a single line that is only a URL.
pub fn of_paragraph(source: &str, links: bool) -> Option<(String, String)> {
    let mut lines = source.lines().filter(|l| {
        let l = l.trim();
        !(l.is_empty()
            || l.starts_with("//")
            || (l.starts_with('[') && l.ends_with(']'))
            || (l.starts_with('.') && !l.starts_with("..")))
    });
    let line = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    macro_line(line).or_else(|| {
        links
            .then(|| bare_url(line))
            .flatten()
            .map(|url| (url, String::new()))
    })
}

/// What an embed's attribute list asks for: the kind of embed (`%card`), a plain link
/// (`%link`), and the attributes (`title`, `description`, `width`, `height`, `start`...).
pub fn options(attrs: &str) -> (Want, bool, asciidocrs_parser::attrlist::AttrList) {
    let list = asciidocrs_parser::attrlist::AttrList::parse(attrs);
    let mut opts = list.shorthand().options;
    opts.extend(
        list.get("opts")
            .or(list.get("options"))
            .unwrap_or("")
            .split(',')
            .map(|o| o.trim().to_owned()),
    );
    let has = |o: &str| opts.iter().any(|x| x == o);
    let want = if has("card") { Want::Card } else { Want::Rich };
    (want, has("link"), list)
}

/// The resolver of a document's embeds, from its attributes: its cache (`embed-cachedir`,
/// relative to `docdir`; empty for none; `.embed-cache` by default), fetching with
/// `allow-uri-read` below the `secure` mode.
pub fn resolver(attr: impl Fn(&str) -> Option<String>) -> Resolver {
    let docdir = PathBuf::from(attr("docdir").unwrap_or_else(|| ".".to_owned()));
    let cache_dir = match attr("embed-cachedir").as_deref() {
        Some("") => None,
        Some(dir) => Some(docdir.join(dir)),
        None => Some(docdir.join(".embed-cache")),
    };
    let secure = attr("safe-mode-level")
        .and_then(|l| l.parse::<u32>().ok())
        .is_some_and(|l| l >= 20);
    let fetch = (attr("allow-uri-read").is_some() && !secure)
        .then(|| Box::new(Http::default()) as Box<dyn Fetch>);
    Resolver { cache_dir, fetch }
}

/// What a URL embeds as.
#[derive(Debug, Clone, PartialEq)]
pub enum Embed {
    /// A video player, as `video::id[youtube]` or `[vimeo]` gives it.
    Video {
        provider: &'static str,
        id: String,
        start: Option<String>,
    },
    /// The HTML of the provider (oEmbed `video` or `rich`, or Instagram's blockquote), and
    /// its author or title (oEmbed's `author_name`, `title`), for a card where HTML can't go.
    Html {
        provider: String,
        html: String,
        author: Option<String>,
    },
    /// An image (oEmbed `photo`).
    Photo {
        url: String,
        title: Option<String>,
        width: Option<String>,
        height: Option<String>,
    },
    /// A preview card from the page's Open Graph tags.
    Card(Card),
    /// A plain link.
    Link,
}

/// What a preview card shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Card {
    pub title: Option<String>,
    pub description: Option<String>,
    pub image: Option<String>,
    pub site: Option<String>,
}

/// How a URL is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    /// The richest embed.
    Rich,
    /// A preview card.
    Card,
}

/// Gets the text at a URL.
pub trait Fetch {
    fn get(&self, url: &str) -> Result<String, String>;
}

/// Over HTTP.
#[cfg(not(target_family = "wasm"))]
mod http {
    use std::time::Duration;

    use super::Fetch;

    /// Fetches over HTTP, with a timeout and a generic user agent.
    pub struct Http {
        agent: ureq::Agent,
    }

    impl Default for Http {
        fn default() -> Self {
            let agent = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(15)))
                .user_agent("Mozilla/5.0 (compatible; asciidocrs embed)")
                .build()
                .into();
            Http { agent }
        }
    }

    impl Fetch for Http {
        fn get(&self, url: &str) -> Result<String, String> {
            let mut response = self
                .agent
                .get(url)
                .header("Accept-Language", "en")
                .call()
                .map_err(|e| e.to_string())?;
            response
                .body_mut()
                .with_config()
                .limit(5 * 1024 * 1024)
                .read_to_string()
                .map_err(|e| e.to_string())
        }
    }
}

/// Not at all.
#[cfg(target_family = "wasm")]
mod http {
    #[derive(Default)]
    pub struct Http;

    impl super::Fetch for Http {
        fn get(&self, _url: &str) -> Result<String, String> {
            Err("no network here".to_owned())
        }
    }
}

pub use http::Http;

/// Resolves URLs to embeds.
pub struct Resolver {
    /// Where the embeds fetched are kept; `None` for no cache.
    pub cache_dir: Option<PathBuf>,
    /// How to fetch; `None` without `allow-uri-read`.
    pub fetch: Option<Box<dyn Fetch>>,
}

impl Resolver {
    /// The embed of `url`, and a warning when it couldn't be resolved.
    pub fn resolve(&self, url: &str, want: Want) -> (Embed, Option<String>) {
        if want == Want::Rich
            && let Some(embed) = static_embed(url)
        {
            return (embed, None);
        }
        let key = cache_key(url, want);
        if let Some(embed) = self.cached(&key) {
            return (embed, None);
        }
        let Some(fetch) = &self.fetch else {
            return (
                Embed::Link,
                Some(format!(
                    "embed of {url} not in the embed cache: set allow-uri-read to fetch it"
                )),
            );
        };
        match self.fetched(fetch.as_ref(), url, want) {
            Ok(embed) => {
                self.store(&key, url, &embed);
                (embed, None)
            }
            Err(e) => (Embed::Link, Some(format!("cannot embed {url}: {e}"))),
        }
    }

    fn fetched(&self, fetch: &dyn Fetch, url: &str, want: Want) -> Result<Embed, String> {
        if want == Want::Rich
            && let Some(endpoint) = oembed_endpoint(url)
            && let Ok(embed) = oembed(fetch, &endpoint)
        {
            return Ok(embed);
        }
        let page = fetch.get(url)?;
        let head = Head::parse(&page);
        if want == Want::Rich
            && let Some(endpoint) = head.oembed.as_deref()
            && let Ok(embed) = oembed(fetch, &absolute(url, endpoint))
        {
            return Ok(embed);
        }
        let card = head.card(url);
        if card.title.is_none() && card.description.is_none() && card.image.is_none() {
            return Err("the page has no title, description or image".to_owned());
        }
        Ok(Embed::Card(card))
    }

    fn cached(&self, key: &str) -> Option<Embed> {
        let dir = self.cache_dir.as_ref()?;
        let text = std::fs::read_to_string(dir.join(format!("{key}.json"))).ok()?;
        from_json(&serde_json::from_str(&text).ok()?)
    }

    fn store(&self, key: &str, url: &str, embed: &Embed) {
        let Some(dir) = &self.cache_dir else {
            return;
        };
        let mut value = to_json(embed);
        value["url"] = json!(url);
        if std::fs::create_dir_all(dir).is_ok() {
            let text = serde_json::to_string_pretty(&value).unwrap_or_default();
            let _ = std::fs::write(dir.join(format!("{key}.json")), text + "\n");
        }
    }
}

/// The name of a cache file: a hash of the URL and of what is wanted (FNV-1a, 64 bits).
fn cache_key(url: &str, want: Want) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let tail: &[u8] = if want == Want::Card { b"\0card" } else { b"" };
    for b in url.bytes().chain(tail.iter().copied()) {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn to_json(embed: &Embed) -> Value {
    match embed {
        Embed::Html {
            provider,
            html,
            author,
        } => json!({ "type": "html", "provider": provider, "html": html, "author": author }),
        Embed::Photo {
            url,
            title,
            width,
            height,
        } => {
            json!({ "type": "photo", "src": url, "title": title, "width": width, "height": height })
        }
        Embed::Card(card) => json!({
            "type": "card",
            "title": card.title,
            "description": card.description,
            "image": card.image,
            "site": card.site,
        }),
        Embed::Video { .. } | Embed::Link => json!({ "type": "link" }),
    }
}

fn from_json(value: &Value) -> Option<Embed> {
    let text = |key: &str| value[key].as_str().map(str::to_owned);
    Some(match value["type"].as_str()? {
        "html" => Embed::Html {
            provider: text("provider").unwrap_or_default(),
            html: text("html")?,
            author: text("author"),
        },
        "photo" => Embed::Photo {
            url: text("src")?,
            title: text("title"),
            width: text("width"),
            height: text("height"),
        },
        "card" => Embed::Card(Card {
            title: text("title"),
            description: text("description"),
            image: text("image"),
            site: text("site"),
        }),
        _ => return None,
    })
}

/// The host and path of a URL (`www.` left out of the host), and its query.
fn parts(url: &str) -> Option<(String, String, String)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.split('#').next().unwrap_or(rest);
    let (location, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (host, path) = location.split_once('/').unwrap_or((location, ""));
    let host = host.to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    Some((host, format!("/{path}"), query.to_owned()))
}

fn query_param(query: &str, name: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_owned())
}

/// The embeds that need no fetching: YouTube and Vimeo players, Instagram posts.
fn static_embed(url: &str) -> Option<Embed> {
    let (host, path, query) = parts(url)?;
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let id_ok = |id: &str| {
        !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    // `t=1m30s` or `t=90`, `start=90`: the start in seconds, as `video::` takes it
    let start = query_param(&query, "t")
        .or_else(|| query_param(&query, "start"))
        .and_then(|t| seconds(&t));
    match host.as_str() {
        "youtube.com" | "m.youtube.com" | "youtube-nocookie.com" => {
            let id = match segments.as_slice() {
                ["watch"] => query_param(&query, "v")?,
                ["embed" | "shorts" | "live" | "v", id, ..] => (*id).to_owned(),
                _ => return None,
            };
            id_ok(&id).then_some(Embed::Video {
                provider: "youtube",
                id,
                start,
            })
        }
        "youtu.be" => {
            let id = (*segments.first()?).to_owned();
            id_ok(&id).then_some(Embed::Video {
                provider: "youtube",
                id,
                start,
            })
        }
        "vimeo.com" | "player.vimeo.com" => {
            let id = segments
                .iter()
                .find(|s| s.chars().all(|c| c.is_ascii_digit()))?;
            Some(Embed::Video {
                provider: "vimeo",
                id: (*id).to_owned(),
                start,
            })
        }
        "instagram.com" => match segments.as_slice() {
            ["p" | "reel" | "tv", id, ..] if id_ok(id) => Some(Embed::Html {
                provider: "instagram".to_owned(),
                html: format!(
                    "<blockquote class=\"instagram-media\" data-instgrm-permalink=\"https://www.instagram.com/p/{id}/\" data-instgrm-version=\"14\"><a href=\"https://www.instagram.com/p/{id}/\">View this post on Instagram</a></blockquote>\n<script async src=\"https://www.instagram.com/embed.js\"></script>"
                ),
                author: None,
            }),
            _ => None,
        },
        _ => None,
    }
}

/// `1m30s`, `90s` or `90`, in seconds.
fn seconds(t: &str) -> Option<String> {
    if t.chars().all(|c| c.is_ascii_digit()) {
        return Some(t.to_owned());
    }
    let mut total = 0u64;
    let mut number = String::new();
    for c in t.chars() {
        if c.is_ascii_digit() {
            number.push(c);
        } else {
            let n: u64 = number.parse().ok()?;
            number.clear();
            total += n * match c {
                'h' => 3600,
                'm' => 60,
                's' => 1,
                _ => return None,
            };
        }
    }
    (number.is_empty()).then(|| total.to_string())
}

/// The oEmbed endpoint of a known provider, for a URL.
fn oembed_endpoint(url: &str) -> Option<String> {
    let (host, path, _) = parts(url)?;
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let encoded = encode(url);
    let endpoint = match (host.as_str(), segments.as_slice()) {
        ("x.com" | "twitter.com" | "mobile.twitter.com", [_, "status", ..]) => {
            format!("https://publish.x.com/oembed?url={encoded}&dnt=true")
        }
        ("bsky.app", ["profile", _, "post", _]) => {
            format!("https://embed.bsky.app/oembed?url={encoded}")
        }
        ("reddit.com" | "old.reddit.com", ["r", _, "comments", ..]) => {
            format!("https://www.reddit.com/oembed?url={encoded}")
        }
        ("tiktok.com", [_, "video", _]) => format!("https://www.tiktok.com/oembed?url={encoded}"),
        ("open.spotify.com", [_, ..]) => format!("https://open.spotify.com/oembed?url={encoded}"),
        ("soundcloud.com", [_, ..]) => {
            format!("https://soundcloud.com/oembed?format=json&url={encoded}")
        }
        ("codepen.io", [_, "pen", _]) => {
            format!("https://codepen.io/api/oembed?format=json&url={encoded}")
        }
        _ => return None,
    };
    Some(endpoint)
}

/// A URL component, percent-encoded.
fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The embed an oEmbed endpoint gives.
fn oembed(fetch: &dyn Fetch, endpoint: &str) -> Result<Embed, String> {
    let text = fetch.get(endpoint)?;
    let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let text = |key: &str| match &value[key] {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    let provider = text("provider_name").unwrap_or_default().to_lowercase();
    match value["type"].as_str() {
        Some("video" | "rich") => Ok(Embed::Html {
            provider,
            html: text("html").ok_or("no html in the oEmbed response")?,
            author: text("title").or_else(|| text("author_name")),
        }),
        Some("photo") => Ok(Embed::Photo {
            url: text("url").ok_or("no url in the oEmbed response")?,
            title: text("title"),
            width: text("width"),
            height: text("height"),
        }),
        _ => Err("an oEmbed response neither video, rich nor photo".to_owned()),
    }
}

/// `href` resolved against the page at `base`.
fn absolute(base: &str, href: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_owned();
    }
    let scheme_end = base.find("://").map_or(0, |k| k + 3);
    if let Some(rest) = href.strip_prefix("//") {
        return format!("{}{rest}", &base[..scheme_end]);
    }
    let host_end = base[scheme_end..]
        .find('/')
        .map_or(base.len(), |k| scheme_end + k);
    if href.starts_with('/') {
        return format!("{}{href}", &base[..host_end]);
    }
    let dir_end = base
        .rfind('/')
        .filter(|&k| k >= host_end)
        .unwrap_or(host_end);
    format!("{}/{href}", &base[..dir_end])
}

/// What the `<head>` of a page says about it.
#[derive(Debug, Default)]
struct Head {
    /// `og:*`, `twitter:*`, `description` (meta `property` or `name`, lowercased).
    meta: BTreeMap<String, String>,
    title: Option<String>,
    /// The JSON oEmbed endpoint the page names.
    oembed: Option<String>,
}

impl Head {
    fn parse(page: &str) -> Head {
        // the head is enough, and the tags are all in the first 512 KB of any page
        let mut end = page.len().min(512 * 1024);
        while !page.is_char_boundary(end) {
            end -= 1;
        }
        let page = &page[..end];
        let lower = page.to_ascii_lowercase();
        let end = lower.find("</head>").unwrap_or(page.len());
        let mut head = Head::default();
        let mut at = 0;
        while let Some(k) = lower[at..end].find('<') {
            let start = at + k;
            let Some(close) = lower[start..end].find('>') else {
                break;
            };
            let tag = &page[start + 1..start + close];
            at = start + close + 1;
            let name: String = tag
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();
            match name.as_str() {
                "meta" => {
                    let attrs = attributes(tag);
                    let key = attrs.get("property").or_else(|| attrs.get("name"));
                    if let (Some(key), Some(content)) = (key, attrs.get("content")) {
                        head.meta
                            .entry(key.to_lowercase())
                            .or_insert_with(|| content.trim().to_owned());
                    }
                }
                "link" => {
                    let attrs = attributes(tag);
                    if attrs
                        .get("rel")
                        .is_some_and(|r| r.eq_ignore_ascii_case("alternate"))
                        && attrs
                            .get("type")
                            .is_some_and(|t| t.eq_ignore_ascii_case("application/json+oembed"))
                        && head.oembed.is_none()
                    {
                        head.oembed = attrs.get("href").cloned();
                    }
                }
                "title" if head.title.is_none() => {
                    let text_end = lower[at..end].find("</title>").map_or(at, |k| at + k);
                    let title = decode(page[at..text_end].trim());
                    if !title.is_empty() {
                        head.title = Some(title);
                    }
                }
                _ => {}
            }
        }
        head
    }

    fn card(&self, url: &str) -> Card {
        let get = |keys: &[&str]| {
            keys.iter()
                .find_map(|k| self.meta.get(*k))
                .filter(|v| !v.is_empty())
                .cloned()
        };
        let image = get(&[
            "og:image",
            "og:image:url",
            "twitter:image",
            "twitter:image:src",
        ])
        .map(|i| absolute(url, &i))
        .filter(|i| i.starts_with("https://") || i.starts_with("http://"));
        Card {
            title: get(&["og:title", "twitter:title"]).or_else(|| self.title.clone()),
            description: get(&["og:description", "twitter:description", "description"]),
            image,
            site: get(&["og:site_name"]).or_else(|| parts(url).map(|(host, _, _)| host)),
        }
    }
}

/// The attributes of a tag (`name="value"`, `name='value'`, `name=value`), names lowercased,
/// values with their character references decoded.
fn attributes(tag: &str) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    let chars: Vec<char> = tag.chars().collect();
    let mut i = chars
        .iter()
        .position(|c| c.is_whitespace())
        .unwrap_or(chars.len());
    while i < chars.len() {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == '/') {
            i += 1;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() && chars[i] != '=' && chars[i] != '/' {
            i += 1;
        }
        let name: String = chars[start..i].iter().collect::<String>().to_lowercase();
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < chars.len() && chars[i] == '=' {
            i += 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            if i < chars.len() && (chars[i] == '"' || chars[i] == '\'') {
                let quote = chars[i];
                i += 1;
                let start = i;
                while i < chars.len() && chars[i] != quote {
                    i += 1;
                }
                value = chars[start..i].iter().collect();
                i += 1;
            } else {
                let start = i;
                while i < chars.len() && !chars[i].is_whitespace() {
                    i += 1;
                }
                value = chars[start..i].iter().collect();
            }
        }
        if !name.is_empty() {
            attrs.entry(name).or_insert_with(|| decode(&value));
        }
    }
    attrs
}

/// Text with its character references decoded (the common named ones and numeric ones).
fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(k) = rest.find('&') {
        out.push_str(&rest[..k]);
        rest = &rest[k..];
        let Some(end) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The text of the first paragraph of some HTML (an oEmbed post's), its tags left out.
pub fn first_paragraph_text(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<p")?;
    let open_end = start + lower[start..].find('>')? + 1;
    let end = open_end
        + lower[open_end..]
            .find("</p>")
            .unwrap_or(lower.len() - open_end);
    let mut text = String::new();
    let mut in_tag = false;
    for c in html[open_end..end].chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    let text = decode(text.trim());
    (!text.is_empty()).then_some(text)
}

/// The stylesheet of the cards (in a standalone document's head, else before the first
/// card), which `embed-nocss` leaves out.
pub const CARD_CSS: &str = ".embedblock{margin-bottom:1.25em}\
.embedblock .content>iframe,.embedblock .content>blockquote{max-width:100%}\
.embed-card a.embed-card-link{display:flex;gap:1em;align-items:stretch;max-width:40em;border:1px solid #dddddf;border-radius:6px;overflow:hidden;color:inherit;text-decoration:none;background:#fff}\
.embed-card a.embed-card-link:hover{border-color:#2156a5}\
.embed-card img.embed-card-image{flex:0 0 33%;max-width:33%;object-fit:cover;margin:0}\
.embed-card .embed-card-text{display:flex;flex-direction:column;justify-content:center;gap:.25em;padding:.75em 1em .75em 0;min-width:0}\
.embed-card .embed-card-text:first-child{padding-left:1em}\
.embed-card .embed-card-site{font-size:.8em;color:#5e5e5e;text-transform:uppercase;letter-spacing:.03em}\
.embed-card .embed-card-title{font-weight:bold;color:#2156a5;line-height:1.3}\
.embed-card .embed-card-description{font-size:.9em;color:#333;line-height:1.4;display:-webkit-box;-webkit-line-clamp:3;-webkit-box-orient:vertical;overflow:hidden}";

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// Pages and endpoints by URL, and the URLs asked for.
    struct Fake {
        pages: HashMap<String, String>,
        asked: RefCell<Vec<String>>,
    }

    impl Fetch for Fake {
        fn get(&self, url: &str) -> Result<String, String> {
            self.asked.borrow_mut().push(url.to_owned());
            self.pages.get(url).cloned().ok_or_else(|| "404".to_owned())
        }
    }

    fn fake(pages: &[(&str, &str)]) -> Fake {
        Fake {
            pages: pages
                .iter()
                .map(|(u, p)| ((*u).to_owned(), (*p).to_owned()))
                .collect(),
            asked: RefCell::new(Vec::new()),
        }
    }

    fn resolver(fetch: Option<Fake>, cache: Option<PathBuf>) -> Resolver {
        Resolver {
            cache_dir: cache,
            fetch: fetch.map(|f| Box::new(f) as Box<dyn Fetch>),
        }
    }

    #[test]
    fn lines() {
        assert_eq!(
            macro_line("embed::https://x.com/a/status/1[%card]"),
            Some(("https://x.com/a/status/1".to_owned(), "%card".to_owned()))
        );
        assert_eq!(macro_line("text embed::x[]"), None);
        assert_eq!(
            bare_url("  https://example.org/a?b=c  ").as_deref(),
            Some("https://example.org/a?b=c")
        );
        assert_eq!(bare_url("see https://example.org"), None);
    }

    #[test]
    fn players_need_no_fetching() {
        let r = resolver(None, None);
        for (url, id, start) in [
            (
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=1m30s",
                "dQw4w9WgXcQ",
                Some("90"),
            ),
            ("https://youtu.be/dQw4w9WgXcQ", "dQw4w9WgXcQ", None),
            ("https://youtube.com/shorts/abc_DEF-1", "abc_DEF-1", None),
        ] {
            assert_eq!(
                r.resolve(url, Want::Rich).0,
                Embed::Video {
                    provider: "youtube",
                    id: id.to_owned(),
                    start: start.map(str::to_owned)
                }
            );
        }
        assert!(matches!(
            r.resolve("https://vimeo.com/76979871", Want::Rich).0,
            Embed::Video {
                provider: "vimeo",
                ..
            }
        ));
        assert!(matches!(
            r.resolve("https://www.instagram.com/p/CxyZ123/", Want::Rich)
                .0,
            Embed::Html { .. }
        ));
    }

    #[test]
    fn without_allow_uri_read_a_link() {
        let (embed, warning) = resolver(None, None).resolve("https://example.org/a", Want::Rich);
        assert_eq!(embed, Embed::Link);
        assert!(warning.unwrap().contains("allow-uri-read"));
    }

    #[test]
    fn oembed_then_card_and_the_cache() {
        let dir = std::env::temp_dir().join(format!("embed-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let post = "https://x.com/someone/status/123";
        let endpoint = format!("https://publish.x.com/oembed?url={}&dnt=true", encode(post));
        let article = "https://news.example/a/story";
        let page = r#"<html><head><title>Fallback &amp; title</title>
            <meta property="og:title" content="A &quot;story&quot;">
            <meta name="description" content="What happened.">
            <meta property='og:image' content="/img/s.jpg"><meta property="og:site_name" content="News">
            </head><body><meta property="og:title" content="ignored"></body></html>"#;
        let fetch = fake(&[
            (
                &endpoint,
                r#"{"type":"rich","provider_name":"X","html":"<blockquote>post</blockquote>"}"#,
            ),
            (article, page),
        ]);
        let r = resolver(Some(fetch), Some(dir.clone()));
        assert_eq!(
            r.resolve(post, Want::Rich).0,
            Embed::Html {
                provider: "x".to_owned(),
                html: "<blockquote>post</blockquote>".to_owned(),
                author: None,
            }
        );
        let card = Card {
            title: Some("A \"story\"".to_owned()),
            description: Some("What happened.".to_owned()),
            image: Some("https://news.example/img/s.jpg".to_owned()),
            site: Some("News".to_owned()),
        };
        assert_eq!(r.resolve(article, Want::Rich).0, Embed::Card(card.clone()));
        // from the cache, with no fetching
        let offline = resolver(None, Some(dir.clone()));
        assert_eq!(offline.resolve(article, Want::Rich).0, Embed::Card(card));
        assert!(matches!(
            offline.resolve(post, Want::Rich).0,
            Embed::Html { .. }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovered_oembed() {
        let toot = "https://mastodon.example/@me/1";
        let page = r#"<head><link href="https://mastodon.example/api/oembed?url=x" rel="alternate" type="application/json+oembed"></head>"#;
        let fetch = fake(&[
            (toot, page),
            (
                "https://mastodon.example/api/oembed?url=x",
                r#"{"type":"rich","html":"<iframe></iframe>"}"#,
            ),
        ]);
        assert!(matches!(
            resolver(Some(fetch), None).resolve(toot, Want::Rich).0,
            Embed::Html { .. }
        ));
    }

    #[test]
    fn urls() {
        assert_eq!(
            absolute("https://a.example/b/c", "/d"),
            "https://a.example/d"
        );
        assert_eq!(
            absolute("https://a.example/b/c", "d"),
            "https://a.example/b/d"
        );
        assert_eq!(
            absolute("https://a.example/b/c", "//cdn.example/e"),
            "https://cdn.example/e"
        );
        assert_eq!(seconds("1h2m3s").as_deref(), Some("3723"));
    }
}
