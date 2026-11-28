use reqwest::header::{
    HeaderMap, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE,
    ETAG, LAST_MODIFIED,
};
use url::Url;

#[derive(Debug, Clone)]
pub struct ResourceMetadata {
    pub final_url: String,
    pub content_length: Option<u64>,
    pub accepts_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub suggested_filename: Option<String>,
    pub content_type: Option<String>,
}

pub fn parse_metadata(final_url: &str, headers: &HeaderMap, status_code: u16) -> ResourceMetadata {
    let content_length = parse_total_size(headers);
    let accepts_ranges = status_code == 206
        || headers
            .get(ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.eq_ignore_ascii_case("bytes"))
            .unwrap_or(false)
        || headers.contains_key(CONTENT_RANGE);

    let etag = header_str(headers, ETAG.as_str());
    let last_modified = header_str(headers, LAST_MODIFIED.as_str());
    let content_type = header_str(headers, CONTENT_TYPE.as_str());
    let suggested_filename = headers
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(extract_filename_from_disposition)
        .or_else(|| extract_filename_from_url(final_url));

    ResourceMetadata {
        final_url: final_url.to_string(),
        content_length,
        accepts_ranges,
        etag,
        last_modified,
        suggested_filename,
        content_type,
    }
}

fn parse_total_size(headers: &HeaderMap) -> Option<u64> {
    if let Some(cr) = headers.get(CONTENT_RANGE).and_then(|v| v.to_str().ok()) {
        if let Some((_, total_str)) = cr.rsplit_once('/') {
            if let Ok(total) = total_str.trim().parse::<u64>() {
                return Some(total);
            }
        }
    }
    headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn header_str(headers: &HeaderMap, key: &str) -> Option<String> {
    headers
        .get(key)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

pub fn extract_filename_from_disposition(disposition: &str) -> Option<String> {
    for part in disposition.split(';') {
        let trimmed = part.trim();
        if let Some(utf8_val) = trimmed.strip_prefix("filename*=UTF-8''") {
            let clean = sanitize_filename(utf8_val);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
        if let Some(val) = trimmed.strip_prefix("filename=") {
            let unquoted = val.trim_matches('"').trim_matches('\'');
            let clean = sanitize_filename(unquoted);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

pub fn extract_filename_from_url(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url).ok()?;
    let seg = parsed.path_segments()?.next_back()?;
    let clean = sanitize_filename(seg);
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

pub fn sanitize_filename(raw: &str) -> String {
    raw.chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect::<String>()
        .trim()
        .to_string()
}
