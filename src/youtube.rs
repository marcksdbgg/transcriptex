//! Cliente de YouTube sobre yt-dlp (port de `youtube_client.py`).
//!
//! `YouTubeApi` abstrae las operaciones de red para poder probar `run`/`scan` sin red.
use crate::urls::{channel_tab_url, extract_playlist_id, extract_video_id, normalize_relative_youtube_url, video_url_from_id};
use crate::ytdlp::{self, YtOptions};
use anyhow::{bail, Result};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use std::time::Duration;

pub const FETCH_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoRecord {
    pub video_id: String,
    pub title: String,
    pub url: String,
    pub channel: String,
    pub channel_id: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlaylistRecord {
    pub playlist_id: String,
    pub title: String,
    pub url: String,
    pub videos: Vec<VideoRecord>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChannelInfo {
    pub base_url: String,
    pub title: String,
    pub channel_id: String,
    pub handle: String,
}

/// Mapa de videos que conserva el orden de inserción (`dict` de Python).
#[derive(Debug, Default)]
pub struct VideoMap {
    pub order: Vec<String>,
    pub map: std::collections::HashMap<String, VideoRecord>,
}

impl VideoMap {
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
    /// Inserta si es nuevo; si ya existe, solo completa los campos vacíos.
    pub fn upsert(&mut self, incoming: &VideoRecord) {
        match self.map.get_mut(&incoming.video_id) {
            None => {
                self.order.push(incoming.video_id.clone());
                self.map.insert(incoming.video_id.clone(), incoming.clone());
            }
            Some(current) => {
                if current.title.is_empty() && !incoming.title.is_empty() {
                    current.title = incoming.title.clone();
                }
                if current.url.is_empty() && !incoming.url.is_empty() {
                    current.url = incoming.url.clone();
                }
                if current.channel.is_empty() && !incoming.channel.is_empty() {
                    current.channel = incoming.channel.clone();
                }
                if current.channel_id.is_empty() && !incoming.channel_id.is_empty() {
                    current.channel_id = incoming.channel_id.clone();
                }
            }
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = &VideoRecord> {
        self.order.iter().map(|id| &self.map[id])
    }
}

/// Pertenencia video → playlists (orden de descubrimiento, sin duplicados).
pub fn playlist_membership(playlists: &[PlaylistRecord]) -> std::collections::HashMap<String, Vec<String>> {
    let mut membership: std::collections::HashMap<String, Vec<String>> = Default::default();
    for playlist in playlists {
        for video in &playlist.videos {
            let ids = membership.entry(video.video_id.clone()).or_default();
            if !ids.contains(&playlist.playlist_id) {
                ids.push(playlist.playlist_id.clone());
            }
        }
    }
    membership
}

/// Clave de orden `(title.lower(), video_id)`.
pub fn title_sort_key(title: &str, video_id: &str) -> (String, String) {
    (title.to_lowercase(), video_id.to_string())
}

/// `UC...` → `UU...` (lista de subidas del canal).
pub fn channel_id_to_uploads_playlist_id(channel_id: &str) -> Result<String> {
    let value = channel_id.trim();
    if value.is_empty() {
        return Err(crate::report::value_error("channel_id is required"));
    }
    if !value.starts_with("UC") || value.chars().count() < 3 {
        return Err(crate::report::value_error(format!(
            "Invalid channel ID (expected to start with 'UC'): {}",
            crate::fsutil::py_repr(value)
        )));
    }
    Ok(format!("UU{}", &value[2..]))
}

/// Operaciones de YouTube usadas por `run` y `scan`.
pub trait YouTubeApi: Sync {
    fn discover_channel(&self, base_url: &str) -> Result<ChannelInfo>;
    fn extract_tab_videos(&self, base_url: &str, tab: &str, fallback_channel: &str) -> Result<Vec<VideoRecord>>;
    fn extract_playlists(&self, base_url: &str) -> Result<Vec<PlaylistRecord>>;
    fn extract_playlist_videos(&self, playlist_url: &str, fallback_channel: &str) -> Result<Vec<VideoRecord>>;
    fn extract_video_info(&self, url: &str) -> Result<Value>;
    fn fetch_binary(&self, url: &str) -> Result<Vec<u8>>;

    fn extract_uploads_playlist_videos(&self, channel_id: &str, fallback_channel: &str) -> Result<Vec<VideoRecord>> {
        let Ok(uploads) = channel_id_to_uploads_playlist_id(channel_id) else {
            return Ok(Vec::new());
        };
        self.extract_playlist_videos(&format!("https://www.youtube.com/playlist?list={uploads}"), fallback_channel)
    }
}

#[derive(Debug, Clone)]
pub struct YouTubeClient {
    pub retries: u32,
    pub timeout: u32,
    pub verbose: bool,
    pub cookies: String,
}

impl YouTubeClient {
    pub fn new(retries: i64, timeout: i64, verbose: bool, cookies: &str) -> Self {
        Self {
            retries: retries.max(0) as u32,
            timeout: timeout.max(5) as u32,
            verbose,
            cookies: cookies.trim().to_string(),
        }
    }

    pub fn options(&self) -> YtOptions {
        YtOptions {
            cookies: self.cookies.clone(),
            retries: self.retries,
            timeout: self.timeout,
            verbose: self.verbose,
            quiet: false,
            youtube: true,
        }
    }

    pub fn extract_info(&self, url: &str, flat: bool, ignore_errors: bool) -> Result<Value> {
        let info = ytdlp::extract_info(url, &self.options(), flat, ignore_errors)?;
        Ok(if info.is_object() { info } else { Value::Object(Default::default()) })
    }
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Info del canal a partir del JSON plano de su URL base.
pub fn channel_info_from(info: &Value, base_url: &str) -> ChannelInfo {
    let mut channel_id = s(info, "channel_id").to_string();
    if channel_id.is_empty() && s(info, "id").starts_with("UC") {
        channel_id = s(info, "id").to_string();
    }
    let mut title = [s(info, "channel"), s(info, "uploader"), s(info, "title")]
        .into_iter()
        .find(|v| !v.is_empty())
        .unwrap_or("")
        .trim()
        .to_string();
    let handle = s(info, "uploader_id").trim().to_string();
    if title.is_empty() && !handle.is_empty() {
        title = handle.trim_start_matches('@').to_string();
    }
    if title.is_empty() {
        let last = base_url.trim_end_matches('/').rsplit('/').next().unwrap_or("").trim_start_matches('@');
        title = if last.is_empty() { "Channel".into() } else { last.to_string() };
    }
    ChannelInfo { base_url: base_url.to_string(), title, channel_id, handle }
}

/// Recorrido BFS de `entries`, expandiendo listas anidadas (pestañas del canal).
pub fn iter_entries(info: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let mut queue: VecDeque<Value> = info.get("entries").and_then(Value::as_array).cloned().unwrap_or_default().into();
    while let Some(item) = queue.pop_front() {
        if !item.is_object() {
            continue;
        }
        match item.get("entries").and_then(Value::as_array) {
            Some(children) if !children.is_empty() => queue.extend(children.iter().cloned()),
            _ => out.push(item),
        }
    }
    out
}

pub fn record_from_entry(entry: &Value, fallback_channel: &str) -> Option<VideoRecord> {
    let mut video_id = extract_video_id(s(entry, "id"));
    if video_id.is_empty() {
        video_id = extract_video_id(s(entry, "url"));
    }
    if video_id.is_empty() {
        video_id = extract_video_id(s(entry, "webpage_url"));
    }
    if video_id.is_empty() {
        return None;
    }
    let mut url = normalize_relative_youtube_url(s(entry, "webpage_url"), &video_id);
    if url.is_empty() {
        url = normalize_relative_youtube_url(s(entry, "url"), &video_id);
    }
    if url.is_empty() {
        url = video_url_from_id(&video_id);
    }
    let channel = [s(entry, "channel"), s(entry, "uploader"), fallback_channel]
        .into_iter()
        .find(|v| !v.is_empty())
        .unwrap_or("")
        .trim()
        .to_string();
    Some(VideoRecord {
        title: s(entry, "title").trim().to_string(),
        url,
        channel,
        channel_id: s(entry, "channel_id").trim().to_string(),
        video_id,
    })
}

pub fn videos_from_entries(info: &Value, fallback_channel: &str) -> Vec<VideoRecord> {
    let mut seen = HashSet::new();
    iter_entries(info)
        .iter()
        .filter_map(|e| record_from_entry(e, fallback_channel))
        .filter(|r| seen.insert(r.video_id.clone()))
        .collect()
}

pub fn playlists_from_entries(info: &Value) -> Vec<PlaylistRecord> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in iter_entries(info) {
        let mut id = extract_playlist_id(s(&entry, "id"));
        if id.is_empty() {
            id = extract_playlist_id(s(&entry, "url"));
        }
        if id.is_empty() {
            id = extract_playlist_id(s(&entry, "webpage_url"));
        }
        if id.is_empty() || seen.contains(&id) || !id.bytes().all(crate::urls::is_id_byte) {
            continue;
        }
        seen.insert(id.clone());
        let title = s(&entry, "title").trim();
        out.push(PlaylistRecord {
            title: if title.is_empty() { id.clone() } else { title.to_string() },
            url: format!("https://www.youtube.com/playlist?list={id}"),
            playlist_id: id,
            videos: Vec::new(),
        });
    }
    out
}

impl YouTubeApi for YouTubeClient {
    fn discover_channel(&self, base_url: &str) -> Result<ChannelInfo> {
        let info = self.extract_info(base_url, true, true)?;
        Ok(channel_info_from(&info, base_url))
    }

    fn extract_tab_videos(&self, base_url: &str, tab: &str, fallback_channel: &str) -> Result<Vec<VideoRecord>> {
        let info = self.extract_info(&channel_tab_url(base_url, tab), true, true)?;
        Ok(videos_from_entries(&info, fallback_channel))
    }

    fn extract_playlists(&self, base_url: &str) -> Result<Vec<PlaylistRecord>> {
        let info = self.extract_info(&format!("{base_url}/playlists"), true, true)?;
        Ok(playlists_from_entries(&info))
    }

    fn extract_playlist_videos(&self, playlist_url: &str, fallback_channel: &str) -> Result<Vec<VideoRecord>> {
        let info = self.extract_info(playlist_url, true, true)?;
        Ok(videos_from_entries(&info, fallback_channel))
    }

    fn extract_video_info(&self, url: &str) -> Result<Value> {
        self.extract_info(url, false, false)
    }

    fn fetch_binary(&self, url: &str) -> Result<Vec<u8>> {
        let client = reqwest::blocking::Client::builder()
            .user_agent(FETCH_USER_AGENT)
            .timeout(Duration::from_secs(self.timeout as u64))
            .build()?;
        let response = client.get(url).send()?;
        let status = response.status();
        if !status.is_success() {
            bail!("HTTP Error {}: {}", status.as_u16(), status.canonical_reason().unwrap_or(""));
        }
        Ok(response.bytes()?.to_vec())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    #[test]
    fn uploads_conversion() {
        assert_eq!(channel_id_to_uploads_playlist_id("UCabc123").unwrap(), "UUabc123");
        assert_eq!(channel_id_to_uploads_playlist_id("  UCabc123  ").unwrap(), "UUabc123");
        assert!(channel_id_to_uploads_playlist_id("").is_err());
        assert!(channel_id_to_uploads_playlist_id("UUabc").is_err());
        assert!(channel_id_to_uploads_playlist_id("UC").is_err());
        assert_eq!(
            channel_id_to_uploads_playlist_id("UUabc").unwrap_err().to_string(),
            "Invalid channel ID (expected to start with 'UC'): 'UUabc'"
        );
    }

    struct Recorder(Mutex<Vec<(String, String)>>);
    impl YouTubeApi for Recorder {
        fn discover_channel(&self, _: &str) -> Result<ChannelInfo> { unimplemented!() }
        fn extract_tab_videos(&self, _: &str, _: &str, _: &str) -> Result<Vec<VideoRecord>> { unimplemented!() }
        fn extract_playlists(&self, _: &str) -> Result<Vec<PlaylistRecord>> { unimplemented!() }
        fn extract_playlist_videos(&self, url: &str, fallback: &str) -> Result<Vec<VideoRecord>> {
            self.0.lock().unwrap().push((url.into(), fallback.into()));
            Ok(vec![])
        }
        fn extract_video_info(&self, _: &str) -> Result<Value> { unimplemented!() }
        fn fetch_binary(&self, _: &str) -> Result<Vec<u8>> { unimplemented!() }
    }

    #[test]
    fn uploads_delegates_to_playlist_and_skips_invalid() {
        let rec = Recorder(Mutex::new(vec![]));
        rec.extract_uploads_playlist_videos("UCxyz", "Chan").unwrap();
        rec.extract_uploads_playlist_videos("", "Chan").unwrap();
        rec.extract_uploads_playlist_videos("UUxyz", "Chan").unwrap();
        rec.extract_uploads_playlist_videos("UC", "Chan").unwrap();
        assert_eq!(*rec.0.lock().unwrap(), vec![("https://www.youtube.com/playlist?list=UUxyz".to_string(), "Chan".to_string())]);
    }

    #[test]
    fn cookies_are_stripped_and_optional() {
        let c = YouTubeClient::new(2, 30, false, "  /tmp/c.txt  ");
        assert_eq!(c.cookies, "/tmp/c.txt");
        assert_eq!(c.options().cookies, "/tmp/c.txt");
        let c = YouTubeClient::new(-3, 1, false, "");
        assert_eq!((c.retries, c.timeout), (0, 5));
        assert!(c.options().cookies.is_empty());
    }

    #[test]
    fn channel_info_and_entries() {
        let info = json!({"id": "UCabc", "uploader_id": "@handle", "entries": [
            {"_type": "playlist", "entries": [
                {"id": "abc123XYZ_9", "title": " Uno ", "url": "https://www.youtube.com/watch?v=abc123XYZ_9"},
                {"id": "abc123XYZ_9", "title": "dup"}
            ]},
            {"_type": "playlist", "entries": [{"url": "/shorts/def123XYZ_9", "title": "Dos", "channel": "C"}]},
            "junk",
            {"id": "not-an-id"}
        ]});
        let ch = channel_info_from(&info, "https://www.youtube.com/@handle");
        assert_eq!(ch.channel_id, "UCabc");
        assert_eq!(ch.title, "handle");
        let vids = videos_from_entries(&info, "Fallback");
        assert_eq!(vids.len(), 2);
        assert_eq!(vids[0].title, "Uno");
        assert_eq!(vids[0].channel, "Fallback");
        assert_eq!(vids[1].url, "https://www.youtube.com/watch?v=def123XYZ_9"); // sin webpage_url → watch URL
        assert_eq!(vids[1].channel, "C");
        let ch = channel_info_from(&json!({}), "https://www.youtube.com/@foo/");
        assert_eq!(ch.title, "foo");
    }

    #[test]
    fn playlists_parsing() {
        let info = json!({"entries": [
            {"id": "PLone", "title": "One"},
            {"url": "https://www.youtube.com/playlist?list=PLtwo", "title": ""},
            {"id": "PLone"},
            {"id": "bad id"}
        ]});
        let pls = playlists_from_entries(&info);
        assert_eq!(pls.len(), 2);
        assert_eq!(pls[1].title, "PLtwo");
        assert_eq!(pls[0].url, "https://www.youtube.com/playlist?list=PLone");
    }
}
