//! Embeds in the HTML: those needing no fetching, those from the cache, the fallback link.

use asciidocrs_html::{Options, html5, parse};

fn convert(src: &str, cache: &std::path::Path) -> String {
    let options = Options {
        attributes: vec![(
            "embed-cachedir".to_owned(),
            Some(cache.display().to_string()),
        )],
        ..Options::default()
    };
    html5::convert(&parse(src, &options), false)
}

#[test]
fn embeds() {
    let cache = std::env::temp_dir().join(format!("embed-html-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);
    std::fs::create_dir_all(&cache).unwrap();
    // a player, without fetching: as `video::id[youtube]`
    let html = convert("embed::https://youtu.be/abcDEF12345?t=42[]\n", &cache);
    assert!(html.starts_with("<div class=\"videoblock\">"), "{html}");
    assert!(
        html.contains("youtube.com/embed/abcDEF12345?rel=0&amp;start=42"),
        "{html}"
    );

    // a card, from the cache (as a fetch with allow-uri-read leaves it)
    let url = "https://news.example/story";
    let html = convert(&format!("embed::{url}[]\n"), &cache);
    assert!(
        html.contains(&format!("<a href=\"{url}\" class=\"bare\">")),
        "{html}"
    );
    let key = {
        // the cache key: FNV-1a of the URL
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for b in url.bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{hash:016x}")
    };
    std::fs::write(
        cache.join(format!("{key}.json")),
        r#"{"type":"card","title":"A <story>","description":"What happened.","image":"https://news.example/i.jpg","site":"News"}"#,
    )
    .unwrap();
    let html = convert(
        &format!(".A title\nembed::{url}[]\n\nembed::{url}[%link]\n"),
        &cache,
    );
    assert!(html.contains("<style>"), "{html}");
    assert!(
        html.contains("<div class=\"title\">A title</div>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"embed-card-title\">A &lt;story&gt;</span>"),
        "{html}"
    );
    assert!(
        html.contains("<img class=\"embed-card-image\" src=\"https://news.example/i.jpg\""),
        "{html}"
    );
    // `%link`: a link, whatever the cache holds; the stylesheet once
    assert!(
        html.contains(&format!(
            "<p><a href=\"{url}\" class=\"bare\">{url}</a></p>"
        )),
        "{html}"
    );
    assert_eq!(html.matches("<style>").count(), 1, "{html}");

    // a URL alone in a paragraph, with embed-links; not without it
    let src = format!(":embed-links:\n\n{url}\n");
    assert!(convert(&src, &cache).contains("embed-card"));
    assert!(!convert(&format!("{url}\n"), &cache).contains("embed-card"));
    // an embed among other lines is text
    assert!(!convert(&format!("text\nembed::{url}[]\n"), &cache).contains("embed-card"));
    let _ = std::fs::remove_dir_all(&cache);
}
