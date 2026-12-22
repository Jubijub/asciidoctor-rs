//! What the PDF says of itself: its metadata (`build_pdf_info`), its version (`pdf-version`)
//! and the PDF/A level it conforms to (`optimize`).

use krilla::configure::{Archival, PdfVersion};
use krilla::metadata::{DateTime, Metadata};

use super::*;
use crate::page::Output;

impl Layout<'_> {
    pub(super) fn output(&self, title: Option<String>) -> Result<Output, String> {
        let attributes = &self.parse.attributes;
        let attr = |name: &str| self.doc_attr(name).filter(|v| !v.is_empty());
        let mut metadata = Metadata::new();
        if let Some(title) = title {
            metadata = metadata.title(title);
        }
        // `author` set by the API stands for the authors the document names
        let author = match (
            attributes.is_locked("author"),
            attributes.is_locked("authors"),
        ) {
            (true, false) => attr("author"),
            _ => attr("authors").or(attr("author")),
        };
        if let Some(author) = author {
            metadata = metadata.authors(vec![author.to_owned()]);
        }
        if let Some(subject) = attr("subject") {
            metadata = metadata.description(subject.to_owned());
        }
        if let Some(keywords) = attr("keywords") {
            metadata = metadata.keywords(
                keywords
                    .split(',')
                    .map(|k| k.trim().to_owned())
                    .filter(|k| !k.is_empty())
                    .collect(),
            );
        }
        if let Some(creator) = attr("publisher").or(author) {
            metadata = metadata.creator(creator.to_owned());
        }
        if let Some(lang) = attr("lang") {
            metadata = metadata.language(lang.to_owned());
        }
        let reproducible = self.doc_attr("reproducible").is_some();
        metadata = metadata.producer(match attr("producer") {
            Some(producer) => producer.to_owned(),
            None if reproducible => "asciidocrs-pdf".to_owned(),
            None => concat!("asciidocrs-pdf ", env!("CARGO_PKG_VERSION")).to_owned(),
        });
        let archival = match attr("optimize") {
            Some(optimize) => archival(optimize)?,
            None => None,
        };
        // PDF/A wants a date: that of the document when the PDF must be reproducible
        let date = match (reproducible, archival) {
            (false, _) => attr("localdatetime"),
            (true, Some(_)) => attr("docdatetime"),
            (true, None) => None,
        };
        if let Some(date) = date.and_then(date_time) {
            metadata = metadata.creation_date(date);
        }
        let version = match attr("pdf-version") {
            // the oldest krilla writes
            Some("1.3" | "1.4") => Some(PdfVersion::Pdf14),
            Some("1.5") => Some(PdfVersion::Pdf15),
            Some("1.6") => Some(PdfVersion::Pdf16),
            Some("1.7") => Some(PdfVersion::Pdf17),
            Some("2.0") => Some(PdfVersion::Pdf20),
            _ => None,
        };
        Ok(Output {
            metadata,
            version,
            archival,
        })
    }
}

/// The PDF/A level of `optimize`: `PDF/A-2b`, or `quality,PDF/A-2b` (the quality is for
/// Ghostscript, which Ruby runs over its PDF; it does nothing here).
fn archival(optimize: &str) -> Result<Option<Archival>, String> {
    let compliance = optimize
        .split_once(',')
        .map_or(optimize, |(_, compliance)| compliance)
        .trim();
    let Some(level) = compliance.strip_prefix("PDF/A") else {
        if compliance.contains('/') {
            eprintln!("asciidocrs-pdf: WARNING: {compliance} isn't supported (optimize)");
        }
        return Ok(None);
    };
    Ok(Some(
        match level.trim_start_matches('-').to_lowercase().as_str() {
            "" | "2" | "2b" => Archival::A2_B,
            "1" | "1b" => Archival::A1_B,
            "2u" => Archival::A2_U,
            "3" | "3b" => Archival::A3_B,
            "3u" => Archival::A3_U,
            "4" => Archival::A4,
            _ => {
                return Err(format!(
                    "{compliance} isn't supported: PDF/A-1b, -2b, -2u, -3b, -3u or -4 (optimize)"
                ));
            }
        },
    ))
}

/// A date and time as the attributes have them (`2026-12-22 10:00:00 +0100`, `UTC`).
fn date_time(text: &str) -> Option<DateTime> {
    let mut parts = text.split_whitespace();
    let mut date = parts.next()?.split('-');
    let mut time = parts.next().unwrap_or("00:00:00").split(':');
    let zone = parts.next().unwrap_or("UTC");
    let mut out = DateTime::new(date.next()?.parse().ok()?)
        .month(date.next()?.parse().ok()?)
        .day(date.next()?.parse().ok()?)
        .hour(time.next()?.parse().ok()?)
        .minute(time.next()?.parse().ok()?)
        .second(time.next().unwrap_or("0").parse().ok()?);
    let (hours, minutes) = match zone.split_at_checked(3) {
        Some((hours, minutes)) if zone.starts_with(['+', '-']) => (
            hours.parse().ok()?,
            minutes.trim_start_matches(':').parse().unwrap_or(0),
        ),
        _ => (0, 0),
    };
    out = out.utc_offset_hour(hours).utc_offset_minute(minutes);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(archival("PDF/A"), Ok(Some(Archival::A2_B)));
        assert_eq!(archival("screen,PDF/A-1"), Ok(Some(Archival::A1_B)));
        assert_eq!(archival("ebook"), Ok(None));
        assert!(archival("PDF/A-2a").is_err());
    }

    #[test]
    fn dates() {
        assert!(date_time("2026-12-22 10:00:00 +0130").is_some());
        assert!(date_time("2026-12-22 10:00:00 UTC").is_some());
        assert!(date_time("yesterday").is_none());
    }
}
