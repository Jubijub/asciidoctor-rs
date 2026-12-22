//! Reading remote files, for `allow-uri-read`.

use std::time::Duration;

/// A remote file and the media type its server gives.
pub struct Fetched {
    pub bytes: Vec<u8>,
    pub media_type: Option<String>,
}

/// The largest file read (an image).
const LIMIT: u64 = 50 * 1024 * 1024;

/// Reads a file over HTTP (`open-uri`), with a timeout and a generic user agent.
pub fn fetch(url: &str) -> Result<Fetched, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .user_agent("Mozilla/5.0 (compatible; asciidocrs)")
        .build()
        .into();
    let mut response = agent.get(url).call().map_err(|e| e.to_string())?;
    let media_type = response.body().mime_type().map(str::to_owned);
    let bytes = response
        .body_mut()
        .with_config()
        .limit(LIMIT)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    Ok(Fetched { bytes, media_type })
}
