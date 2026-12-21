//! Utilidades de URLs de YouTube (port de `url_utils.py`).
//!
//! Se usa un mini-parser con la semántica de `urllib.parse.urlparse`/`parse_qs` de Python:
//! nunca falla (a diferencia del crate `url`) y conserva las mismas reglas de extracción.
use crate::report::value_error;
use anyhow::Result;

pub const KNOWN_CHANNEL_TABS: &[&str] = &["videos", "shorts", "streams", "playlists", "featured", "about", "community"];

/// `^[A-Za-z0-9_-]{11}$`
pub fn is_video_id(value: &str) -> bool {
    value.len() == 11 && value.bytes().all(is_id_byte)
}

pub fn is_id_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// Partes de una URL al estilo `urlparse` (sin fragmento).
#[derive(Debug, Default, PartialEq)]
pub struct UrlParts {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
}

pub fn urlparse(value: &str) -> UrlParts {
    let mut rest = value;
    let mut parts = UrlParts::default();
    if let Some(i) = rest.find(':') {
        let candidate = &rest[..i];
        if !candidate.is_empty()
            && candidate.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && candidate.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            parts.scheme = candidate.to_ascii_lowercase();
            rest = &rest[i + 1..];
        }
    }
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        parts.netloc = after[..end].to_string();
        rest = &after[end..];
    }
    if let Some(i) = rest.find('#') {
        rest = &rest[..i];
    }
    if let Some(i) = rest.find('?') {
        parts.query = rest[i + 1..].to_string();
        rest = &rest[..i];
    }
    parts.path = rest.to_string();
    parts
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(b) => {
                        out.push(b);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Primer valor no vacío de `key` en la query (como `parse_qs(...)[key][0]`).
pub fn query_first(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => continue,
        };
        if percent_decode(k) == key && !v.is_empty() {
            return Some(percent_decode(v));
        }
    }
    None
}

pub fn normalize_channel_url(raw: &str) -> Result<String> {
    let mut value = raw.trim().to_string();
    if value.is_empty() {
        return Err(value_error("channel_url is required"));
    }
    if !value.contains("://") {
        value = format!("https://{value}");
    }
    let parsed = urlparse(&value);
    if !parsed.netloc.to_lowercase().contains("youtube.com") {
        return Err(value_error("Only youtube.com channel URLs are supported"));
    }
    let segments: Vec<&str> = parsed.path.split('/').filter(|s| !s.is_empty()).collect();
    let Some(first) = segments.first().copied() else {
        return Err(value_error("Invalid channel URL path"));
    };
    let base: Vec<&str> = if first.starts_with('@') {
        vec![first]
    } else if matches!(first, "channel" | "user" | "c") {
        if segments.len() < 2 {
            return Err(value_error("Invalid channel URL path"));
        }
        vec![first, segments[1]]
    } else {
        if KNOWN_CHANNEL_TABS.contains(&first) {
            return Err(value_error("Expected a channel URL, got a tab URL without channel identifier"));
        }
        vec![first]
    };
    Ok(format!("https://www.youtube.com/{}", base.join("/")))
}

pub fn channel_tab_url(base: &str, tab: &str) -> String {
    let tab = tab.trim_matches('/');
    if tab.is_empty() {
        base.to_string()
    } else {
        format!("{base}/{tab}")
    }
}

fn id_from_parts(parts: &[&str]) -> String {
    if parts.len() >= 2 && matches!(parts[parts.len() - 2], "shorts" | "embed" | "live" | "watch") {
        let maybe = parts[parts.len() - 1];
        if is_video_id(maybe) {
            return maybe.to_string();
        }
    }
    match parts.last() {
        Some(last) if is_video_id(last) => last.to_string(),
        _ => String::new(),
    }
}

pub fn extract_video_id(candidate: &str) -> String {
    let value = candidate.trim();
    if value.is_empty() {
        return String::new();
    }
    if is_video_id(value) {
        return value.to_string();
    }
    let parsed = urlparse(value);
    if !parsed.scheme.is_empty() {
        if let Some(v) = query_first(&parsed.query, "v") {
            let v = v.trim();
            if is_video_id(v) {
                return v.to_string();
            }
        }
        let parts: Vec<&str> = parsed.path.split('/').filter(|s| !s.is_empty()).collect();
        return id_from_parts(&parts);
    }
    if value.contains("watch?v=") {
        let parsed = urlparse(&format!("https://www.youtube.com/{}", value.trim_start_matches('/')));
        let v = query_first(&parsed.query, "v").unwrap_or_default();
        return if is_video_id(&v) { v } else { String::new() };
    }
    let parts: Vec<&str> = value.split('/').filter(|s| !s.is_empty()).collect();
    id_from_parts(&parts)
}

pub fn extract_playlist_id(candidate: &str) -> String {
    let value = candidate.trim();
    if value.is_empty() {
        return String::new();
    }
    if ["PL", "UU", "LL", "RD", "OLAK5uy_"].iter().any(|p| value.starts_with(p)) {
        return value.to_string();
    }
    let parsed = urlparse(value);
    if !parsed.scheme.is_empty() {
        return query_first(&parsed.query, "list").unwrap_or_default().trim().to_string();
    }
    String::new()
}

pub fn video_url_from_id(video_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}")
}

pub fn normalize_relative_youtube_url(candidate: &str, video_id: &str) -> String {
    let value = candidate.trim();
    if value.is_empty() {
        return if video_id.is_empty() { String::new() } else { video_url_from_id(video_id) };
    }
    if value.starts_with("http://") || value.starts_with("https://") {
        return value.to_string();
    }
    if value.starts_with('/') {
        return format!("https://www.youtube.com{value}");
    }
    if video_id.is_empty() {
        value.to_string()
    } else {
        video_url_from_id(video_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_handle_channel() {
        assert_eq!(normalize_channel_url("https://www.youtube.com/@openai/videos").unwrap(), "https://www.youtube.com/@openai");
        assert_eq!(normalize_channel_url("youtube.com/@openai").unwrap(), "https://www.youtube.com/@openai");
    }

    #[test]
    fn normalize_channel_id() {
        assert_eq!(
            normalize_channel_url("https://www.youtube.com/channel/UC1234567890abcdef/videos").unwrap(),
            "https://www.youtube.com/channel/UC1234567890abcdef"
        );
    }

    #[test]
    fn normalize_errors() {
        assert_eq!(normalize_channel_url("  ").unwrap_err().to_string(), "channel_url is required");
        assert_eq!(normalize_channel_url("https://vimeo.com/x").unwrap_err().to_string(), "Only youtube.com channel URLs are supported");
        assert_eq!(normalize_channel_url("https://www.youtube.com/").unwrap_err().to_string(), "Invalid channel URL path");
        assert_eq!(normalize_channel_url("https://www.youtube.com/channel").unwrap_err().to_string(), "Invalid channel URL path");
        assert!(normalize_channel_url("https://www.youtube.com/videos").unwrap_err().to_string().contains("tab URL"));
    }

    #[test]
    fn extract_video_ids() {
        assert_eq!(extract_video_id("https://www.youtube.com/watch?v=abc123XYZ_9"), "abc123XYZ_9");
        assert_eq!(extract_video_id("https://www.youtube.com/shorts/abc123XYZ_9"), "abc123XYZ_9");
        assert_eq!(extract_video_id("/shorts/abc123XYZ_9"), "abc123XYZ_9");
        assert_eq!(extract_video_id("/watch?v=abc123XYZ_9&t=3"), "abc123XYZ_9");
        assert_eq!(extract_video_id("abc123XYZ_9"), "abc123XYZ_9");
        assert_eq!(extract_video_id("https://www.youtube.com/@chan"), "");
        assert_eq!(extract_video_id(""), "");
    }

    #[test]
    fn playlist_ids_and_urls() {
        assert_eq!(extract_playlist_id("PLabc"), "PLabc");
        assert_eq!(extract_playlist_id("https://www.youtube.com/playlist?list=PLx_1"), "PLx_1");
        assert_eq!(extract_playlist_id("https://www.youtube.com/playlist"), "");
        assert_eq!(extract_playlist_id("foo"), "");
        assert_eq!(channel_tab_url("https://www.youtube.com/@a", "/videos/"), "https://www.youtube.com/@a/videos");
        assert_eq!(channel_tab_url("https://www.youtube.com/@a", ""), "https://www.youtube.com/@a");
        assert_eq!(normalize_relative_youtube_url("/shorts/x", ""), "https://www.youtube.com/shorts/x");
        assert_eq!(normalize_relative_youtube_url("", "abc123XYZ_9"), "https://www.youtube.com/watch?v=abc123XYZ_9");
        assert_eq!(normalize_relative_youtube_url("weird", ""), "weird");
    }
}
