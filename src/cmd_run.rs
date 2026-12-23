//! `run` — exporta los subtítulos de todos los videos de un canal de YouTube (port de `transcriber.py`).
use crate::fsutil::{self, META_FOLDER, UNGROUPED_FOLDER};
use crate::index::{self, Row};
use crate::report::{self, Outcome, ReportFlags, EXIT_OK, EXIT_WARNINGS};
use crate::subtitles::{parse_subtitle_bytes, select_subtitle_track};
use crate::urls::{normalize_channel_url, video_url_from_id};
use crate::youtube::{PlaylistRecord, VideoMap, VideoRecord, YouTubeApi, YouTubeClient};
use crate::out;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const DEFAULT_TABS: &[&str] = &["videos", "shorts", "streams"];
pub const PLAYLIST_FETCH_WORKERS: usize = 4;

pub const COOKIES_HELP: &str = "Path to a cookies.txt file (Netscape format) for authenticated indexing/downloading of members-only, age-restricted, or private videos. If not provided, transcriptex will use stored cookies from 'transcriptex cookies'. Empty = no cookies.";

const DESCRIPTION: &str = "Export transcripts from all videos in a YouTube channel, organized by playlists, without using the official YouTube API. Reads the channel's uploads playlist (UU...) for every video and per-playlist endpoints in parallel, then writes one .txt file per video into the matching playlist folder. Videos in multiple playlists are physically copied into each.";

const EPILOG: &str = "Examples:
  transcriptex run \"https://www.youtube.com/@mkbhd\" -o ./output
  transcriptex run \"https://www.youtube.com/@mkbhd\" --lang-priority en,es --retries 3
  transcriptex run \"https://www.youtube.com/@mkbhd\" --cookies cookies.txt
  transcriptex run \"https://www.youtube.com/channel/UCxxxxx\" --force

Exit codes:
  0  every video processed successfully
  1  fatal error
  2  some videos failed (see video_index.csv error column)";

#[derive(Debug, clap::Args)]
#[command(about = "Export subtitles from every video in a YouTube channel.", long_about = DESCRIPTION, after_help = EPILOG)]
pub struct RunArgs {
    /// YouTube channel URL. Accepts @handle (https://www.youtube.com/@mkbhd), /channel/UCxxxxx, or /c/Name or /user/Name forms.
    pub channel_url: String,
    /// Output root directory; the channel folder is created inside it (default: ./output).
    #[arg(short = 'o', long, default_value = "output", env = "TRANSCRIPTEX_RUN_OUTPUT")]
    pub output: String,
    /// Comma-separated ISO 639-1 language preference in priority order (default: es,en). Examples: 'en', 'es,en,fr', 'pt-BR,en'. Manual tracks are tried first, then auto-generated.
    #[arg(long, default_value = "es,en")]
    pub lang_priority: String,
    /// Comma-separated channel tabs to use as a fallback when the uploads playlist is unavailable. Available: videos, shorts, streams, playlists (default: videos,shorts,streams).
    #[arg(long, default_value = "videos,shorts,streams")]
    pub tabs: String,
    /// Retry attempts for metadata/subtitle retrieval (default: 2).
    #[arg(long, default_value_t = 2, allow_negative_numbers = true)]
    pub retries: i64,
    /// Network timeout in seconds (default: 30).
    #[arg(long, default_value_t = 30, allow_negative_numbers = true)]
    pub timeout: i64,
    /// Sleep seconds between videos — useful to avoid rate-limits (default: 0).
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    pub sleep: f64,
    /// Regenerate transcript files even if they already exist on disk.
    #[arg(long)]
    pub force: bool,
    /// Enable yt-dlp verbose output (very chatty).
    #[arg(long)]
    pub verbose: bool,
    #[arg(long, default_value = "", help = COOKIES_HELP, env = "TRANSCRIPTEX_COOKIES")]
    pub cookies: String,
    #[command(flatten)]
    pub report: ReportFlags,
}

/// `_resolve_cookies`: ruta explícita tal cual, o las cookies guardadas ("" si no hay).
pub fn resolve_cookies(explicit: &str) -> String {
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        return explicit.to_string();
    }
    crate::cmd_cookies::stored_cookies_file()
}

#[derive(Debug, Clone)]
pub struct RunConfig {
    pub channel_url: String,
    pub output_dir: PathBuf,
    pub lang_priority: Vec<String>,
    pub include_tabs: Vec<String>,
    pub retries: u32,
    pub force: bool,
    pub sleep_seconds: f64,
}

pub fn execute(args: &RunArgs) -> Result<Outcome> {
    let tabs = {
        let t = fsutil::normalize_list_arg(&args.tabs);
        if t.is_empty() { DEFAULT_TABS.iter().map(|s| s.to_string()).collect() } else { t }
    };
    let langs = {
        let l = fsutil::normalize_list_arg(&args.lang_priority);
        if l.is_empty() { vec!["es".to_string(), "en".to_string()] } else { l }
    };
    let config = RunConfig {
        channel_url: args.channel_url.clone(),
        output_dir: fsutil::resolve(Path::new(&args.output)),
        lang_priority: langs,
        include_tabs: tabs,
        retries: args.retries.max(0) as u32,
        force: args.force,
        sleep_seconds: args.sleep.max(0.0),
    };
    let client = YouTubeClient::new(args.retries, args.timeout, args.verbose, &resolve_cookies(&args.cookies));
    let report = run_channel(&config, &client)?;
    if args.report.print_summary() {
        print_run_summary(&report);
    }
    let failed = report["failed"].as_u64().unwrap_or(0);
    Ok(Outcome::new(report, if failed > 0 { EXIT_WARNINGS } else { EXIT_OK }))
}

fn print_run_summary(report: &Value) {
    let s = |k: &str| match &report[k] {
        Value::String(v) => v.clone(),
        other => other.to_string(),
    };
    out!();
    out!("Run summary:");
    out!("  Channel: {}", s("channel_title"));
    out!("  Videos indexed: {}", s("total_videos"));
    out!("  OK: {}", s("processed_ok"));
    out!("  Existing: {}", s("already_existing"));
    out!("  No subtitles: {}", s("no_subtitles"));
    out!("  Empty text: {}", s("no_text"));
    out!("  Failed: {}", s("failed"));
    out!("  Output: {}", s("output_dir"));
}

struct TranscriptResult {
    status: &'static str,
    transcript_path: Option<PathBuf>,
    language: String,
    source: String,
    error: String,
}

impl TranscriptResult {
    fn status(status: &'static str, error: &str) -> Self {
        Self { status, transcript_path: None, language: String::new(), source: String::new(), error: error.to_string() }
    }
}

pub fn playlist_folder_name(playlist: &PlaylistRecord) -> String {
    format!("{} [{}]", fsutil::sanitize_name(&playlist.title, 90, "Playlist"), playlist.playlist_id)
}

pub fn run_channel(config: &RunConfig, client: &dyn YouTubeApi) -> Result<Value> {
    let started_at = fsutil::now_utc_iso();
    let base = normalize_channel_url(&config.channel_url)?;
    let info = client.discover_channel(&base)?;
    let channel_dir = config.output_dir.join(fsutil::sanitize_name(&info.title, 120, "Channel"));
    let meta_dir = channel_dir.join(META_FOLDER);
    let ungrouped_dir = channel_dir.join(UNGROUPED_FOLDER);
    std::fs::create_dir_all(&meta_dir)?;
    std::fs::create_dir_all(&ungrouped_dir)?;
    let mut existing = fsutil::discover_transcripts(&channel_dir);

    out!("Channel: {}", info.title);
    out!("Output: {}", channel_dir.display());

    let mut videos = VideoMap::default();
    collect_channel_videos(config, client, &mut videos, &base, &info.title, &info.channel_id);
    let mut membership: HashMap<String, Vec<String>> = HashMap::new();
    let playlists = collect_playlists(client, &mut videos, &mut membership, &base, &info.title, &channel_dir);
    if report::interrupted() {
        return Err(report::interrupted_error());
    }
    if videos.is_empty() {
        return Err(anyhow!("No videos found for this channel URL"));
    }

    let playlist_by_id: HashMap<&str, &PlaylistRecord> = playlists.iter().map(|p| (p.playlist_id.as_str(), p)).collect();
    let playlist_folders: HashMap<String, PathBuf> =
        playlists.iter().map(|p| (p.playlist_id.clone(), channel_dir.join(playlist_folder_name(p)))).collect();
    for folder in playlist_folders.values() {
        std::fs::create_dir_all(folder)?;
    }

    let mut ordered: Vec<String> = videos.order.clone();
    ordered.sort_by_key(|id| crate::youtube::title_sort_key(&videos.map[id].title, id));
    let total = ordered.len();
    out!("Videos indexed: {total}");
    out!("Playlists indexed: {}", playlists.len());

    let mut rows: Vec<Row> = Vec::new();
    let mut counts: HashMap<&'static str, u64> = HashMap::new();
    for (i, video_id) in ordered.iter().enumerate() {
        if report::interrupted() {
            return Err(report::interrupted_error());
        }
        let index = i + 1;
        let video = videos.map.get_mut(video_id).unwrap();
        let memberships: Vec<String> = membership.get(video_id).cloned().unwrap_or_default();
        let assigned_id = memberships.first().cloned().unwrap_or_default();
        let target_dir = playlist_folders.get(&assigned_id).cloned().unwrap_or_else(|| ungrouped_dir.clone());
        let title_for_name = if video.title.is_empty() { video_id.clone() } else { video.title.clone() };
        let transcript_path = target_dir.join(fsutil::build_transcript_filename(video_id, &title_for_name));

        let result = if !config.force && existing.contains_key(video_id) {
            TranscriptResult {
                status: "existing",
                transcript_path: Some(existing[video_id].clone()),
                language: String::new(),
                source: String::new(),
                error: String::new(),
            }
        } else {
            let result = transcribe_video(config, client, video, &transcript_path)?;
            if result.status == "ok" {
                if let Some(path) = &result.transcript_path {
                    existing.insert(video_id.clone(), path.clone());
                    let copies = replicate_transcript(&memberships, &playlist_folders, &ungrouped_dir, path);
                    if copies > 0 {
                        out!("  ↪ replicated transcript to {copies} additional playlist folder(s)");
                    }
                }
            }
            result
        };
        *counts.entry(result.status).or_default() += 1;
        let titles: Vec<&str> =
            memberships.iter().filter_map(|id| playlist_by_id.get(id.as_str()).map(|p| p.title.as_str())).collect();
        let actual_folder = result.transcript_path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or(target_dir);
        let assigned_title = playlist_by_id.get(assigned_id.as_str()).map(|p| p.title.clone()).unwrap_or_default();
        rows.push(Row::from_pairs(&[
            ("video_id", &video.video_id),
            ("title", &video.title),
            ("url", &video.url),
            ("assigned_playlist_id", &assigned_id),
            ("assigned_playlist_title", &assigned_title),
            ("all_playlist_ids", &memberships.join("|")),
            ("all_playlist_titles", &titles.join("|")),
            ("folder", &fsutil::relative_path(&actual_folder, &channel_dir)),
            ("transcript_path", &result.transcript_path.as_ref().map(|p| fsutil::relative_path(p, &channel_dir)).unwrap_or_default()),
            ("status", result.status),
            ("language", &result.language),
            ("source", &result.source),
            ("error", &result.error),
        ]));
        out!("[{index}/{total}] {} -> {}", video.video_id, result.status);
        if config.sleep_seconds > 0.0 {
            std::thread::sleep(std::time::Duration::from_secs_f64(config.sleep_seconds));
        }
    }

    let playlist_rows: Vec<Vec<String>> = playlists
        .iter()
        .map(|p| {
            vec![
                p.playlist_id.clone(),
                p.title.clone(),
                p.url.clone(),
                p.videos.len().to_string(),
                fsutil::relative_path(&playlist_folders[&p.playlist_id], &channel_dir),
            ]
        })
        .collect();
    index::write_csv(&meta_dir.join(index::PLAYLISTS_FILE), index::PLAYLIST_HEADERS, &playlist_rows)?;
    index::write_video_index(&meta_dir.join(index::VIDEO_INDEX_FILE), &rows)?;

    let c = |k: &str| counts.get(k).copied().unwrap_or(0);
    let report = json!({
        "started_at": started_at,
        "finished_at": fsutil::now_utc_iso(),
        "channel_title": info.title,
        "channel_id": info.channel_id,
        "channel_url": base,
        "output_dir": channel_dir.display().to_string(),
        "total_videos": total,
        "playlists": playlists.len(),
        "processed_ok": c("ok"),
        "already_existing": c("existing"),
        "no_subtitles": c("no_subtitles"),
        "no_text": c("no_text"),
        "failed": c("failed"),
    });
    crate::util::write_json(&meta_dir.join("run_report.json"), &report)?;
    Ok(report)
}

fn collect_channel_videos(config: &RunConfig, client: &dyn YouTubeApi, videos: &mut VideoMap, base: &str, fallback: &str,
                          channel_id: &str) {
    let mut uploads_indexed = 0;
    if !channel_id.is_empty() {
        let records = client.extract_uploads_playlist_videos(channel_id, fallback).unwrap_or_else(|exc| {
            out!("Warning: failed to read uploads playlist: {exc:#}");
            Vec::new()
        });
        for r in &records {
            videos.upsert(r);
        }
        uploads_indexed = records.len();
        out!("Uploads playlist (UU...): {uploads_indexed} videos indexed");
    }
    if uploads_indexed > 0 {
        return;
    }
    let before = videos.len();
    let tabs: Vec<String> = if config.include_tabs.is_empty() {
        DEFAULT_TABS.iter().map(|s| s.to_string()).collect()
    } else {
        config.include_tabs.clone()
    };
    for tab in &tabs {
        let tab = tab.trim();
        if tab.is_empty() || report::interrupted() {
            continue;
        }
        match client.extract_tab_videos(base, tab, fallback) {
            Ok(records) => {
                for r in &records {
                    videos.upsert(r);
                }
                out!("Tab '{tab}': {} videos indexed", records.len());
            }
            Err(exc) => out!("Warning: failed to read tab '{tab}': {exc:#}"),
        }
    }
    if videos.len() > before {
        return;
    }
    match client.extract_tab_videos(base, "", fallback) {
        Ok(records) => {
            for r in &records {
                videos.upsert(r);
            }
            out!("Fallback base channel URL: {} videos indexed", records.len());
        }
        Err(exc) => out!("Warning: base channel fallback failed: {exc:#}"),
    }
}

/// Lee las playlists del canal y sus videos (hasta 4 en paralelo).
fn collect_playlists(client: &dyn YouTubeApi, videos: &mut VideoMap, membership: &mut HashMap<String, Vec<String>>,
                     base: &str, fallback: &str, channel_dir: &Path) -> Vec<PlaylistRecord> {
    let mut playlists = match client.extract_playlists(base) {
        Ok(p) => p,
        Err(exc) => {
            out!("Warning: failed to list playlists: {exc:#}");
            return Vec::new();
        }
    };
    if playlists.is_empty() {
        return playlists;
    }
    let results = fetch_playlists_parallel(client, &playlists, fallback, PLAYLIST_FETCH_WORKERS, |p, exc| {
        out!("Warning: failed to read playlist '{}': {exc:#}", p.playlist_id);
    });
    for (playlist, records) in playlists.iter_mut().zip(results) {
        for r in &records {
            videos.upsert(r);
            let ids = membership.entry(r.video_id.clone()).or_default();
            if !ids.contains(&playlist.playlist_id) {
                ids.push(playlist.playlist_id.clone());
            }
        }
        let folder = channel_dir.join(playlist_folder_name(playlist));
        out!("Playlist '{}': {} videos -> {}", playlist.title, records.len(),
             folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        playlist.videos = records;
    }
    playlists
}

/// Descarga los videos de cada playlist con un pool de `workers` hilos; conserva el orden de entrada.
pub fn fetch_playlists_parallel(client: &dyn YouTubeApi, playlists: &[PlaylistRecord], fallback: &str, workers: usize,
                                on_error: impl Fn(&PlaylistRecord, &anyhow::Error) + Sync) -> Vec<Vec<VideoRecord>> {
    let workers = workers.min(playlists.len()).max(1);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<Option<Vec<VideoRecord>>>> = std::sync::Mutex::new(vec![None; playlists.len()]);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if i >= playlists.len() {
                    break;
                }
                let records = if report::interrupted() {
                    Vec::new()
                } else {
                    client.extract_playlist_videos(&playlists[i].url, fallback).unwrap_or_else(|exc| {
                        on_error(&playlists[i], &exc);
                        Vec::new()
                    })
                };
                results.lock().unwrap()[i] = Some(records);
            });
        }
    });
    results.into_inner().unwrap().into_iter().map(Option::unwrap_or_default).collect()
}

fn info_str(info: &Value, key: &str) -> String {
    match info.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn transcribe_video(config: &RunConfig, client: &dyn YouTubeApi, video: &mut VideoRecord, transcript_path: &Path)
                    -> Result<TranscriptResult> {
    let mut last_error = String::new();
    let attempts = (config.retries + 1).max(1);
    for _ in 0..attempts {
        if report::interrupted() {
            return Err(report::interrupted_error());
        }
        let attempt = (|| -> Result<TranscriptResult> {
            let url = if video.url.is_empty() { video_url_from_id(&video.video_id) } else { video.url.clone() };
            let info = client.extract_video_info(&url)?;
            if info.as_object().is_none_or(|o| o.is_empty()) {
                return Err(anyhow!("yt-dlp returned empty video metadata"));
            }
            if video.title.is_empty() {
                video.title = info_str(&info, "title");
            }
            if video.channel.is_empty() {
                let channel = info_str(&info, "channel");
                video.channel = if channel.is_empty() { info_str(&info, "uploader") } else { channel };
            }
            let mut canonical = info_str(&info, "webpage_url");
            if canonical.is_empty() {
                canonical = info_str(&info, "original_url");
            }
            if !canonical.is_empty() {
                video.url = canonical;
            }
            let Some(track) = select_subtitle_track(&info, &config.lang_priority) else {
                return Ok(TranscriptResult::status("no_subtitles", "No subtitle tracks found"));
            };
            let bytes = client.fetch_binary(&track.url)?;
            let text = parse_subtitle_bytes(&bytes, &track.ext).trim().to_string();
            if text.is_empty() {
                return Ok(TranscriptResult {
                    status: "no_text",
                    transcript_path: None,
                    language: track.language,
                    source: track.source,
                    error: "Subtitle track is empty after parsing".into(),
                });
            }
            fsutil::write_transcript_file(transcript_path, &video.title, &video.video_id, &video.url, &video.channel,
                                          &track.language, &track.source, &text)?;
            Ok(TranscriptResult {
                status: "ok",
                transcript_path: Some(transcript_path.to_path_buf()),
                language: track.language,
                source: track.source,
                error: String::new(),
            })
        })();
        match attempt {
            Ok(result) => return Ok(result),
            Err(exc) => {
                if report::error_type(&exc) == "KeyboardInterrupt" {
                    return Err(exc);
                }
                last_error = format!("{exc:#}");
            }
        }
    }
    Ok(TranscriptResult::status("failed", if last_error.is_empty() { "Unknown error" } else { &last_error }))
}

/// Copia física de la transcripción en la carpeta de cada playlist a la que pertenece el video.
pub fn replicate_transcript(memberships: &[String], playlist_folders: &HashMap<String, PathBuf>, ungrouped_dir: &Path,
                            source: &Path) -> usize {
    if memberships.is_empty() || !source.exists() {
        return 0;
    }
    let Some(name) = source.file_name() else { return 0 };
    let mut copies = 0;
    for playlist_id in memberships {
        let dir = playlist_folders.get(playlist_id).cloned().unwrap_or_else(|| ungrouped_dir.to_path_buf());
        let dest = dir.join(name);
        if dest == source {
            continue;
        }
        let result = std::fs::create_dir_all(&dir).map_err(anyhow::Error::from).and_then(|_| fsutil::copy2(source, &dest));
        match result {
            Ok(()) => copies += 1,
            Err(exc) => out!("Warning: failed to replicate transcript to {}: {exc:#}", dest.display()),
        }
    }
    copies
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::youtube::ChannelInfo;
    use std::sync::Mutex;

    #[test]
    fn replicator_copies_into_each_membership() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let folders: HashMap<String, PathBuf> =
            [("PL1".to_string(), root.join("P1")), ("PL2".to_string(), root.join("P2"))].into_iter().collect();
        let ungrouped = root.join("Sin_Playlist");
        std::fs::create_dir_all(&ungrouped).unwrap();
        let src = ungrouped.join("T [abc123XYZ_9].txt");
        std::fs::write(&src, "x").unwrap();
        let ids = vec!["PL1".to_string(), "PL2".to_string()];
        assert_eq!(replicate_transcript(&ids, &folders, &ungrouped, &src), 2);
        assert!(root.join("P1/T [abc123XYZ_9].txt").exists() && root.join("P2/T [abc123XYZ_9].txt").exists());
        // Origen dentro de PL1 → solo 1 copia.
        let src1 = root.join("P1/T [abc123XYZ_9].txt");
        assert_eq!(replicate_transcript(&ids, &folders, &ungrouped, &src1), 1);
        assert_eq!(replicate_transcript(&[], &folders, &ungrouped, &src1), 0);
    }

    pub struct FakeYt {
        pub channel: ChannelInfo,
        pub uploads: Vec<VideoRecord>,
        pub playlists: Vec<PlaylistRecord>,
        pub calls: Mutex<Vec<String>>,
    }

    impl YouTubeApi for FakeYt {
        fn discover_channel(&self, _: &str) -> Result<ChannelInfo> {
            Ok(self.channel.clone())
        }
        fn extract_tab_videos(&self, _: &str, tab: &str, _: &str) -> Result<Vec<VideoRecord>> {
            self.calls.lock().unwrap().push(format!("tab:{tab}"));
            Ok(vec![])
        }
        fn extract_playlists(&self, _: &str) -> Result<Vec<PlaylistRecord>> {
            Ok(self.playlists.iter().map(|p| PlaylistRecord { videos: vec![], ..p.clone() }).collect())
        }
        fn extract_playlist_videos(&self, url: &str, _: &str) -> Result<Vec<VideoRecord>> {
            self.calls.lock().unwrap().push(format!("playlist:{url}"));
            if url.contains("UU") {
                return Ok(self.uploads.clone());
            }
            Ok(self.playlists.iter().find(|p| p.url == url).map(|p| p.videos.clone()).unwrap_or_default())
        }
        fn extract_video_info(&self, url: &str) -> Result<Value> {
            let id = crate::urls::extract_video_id(url);
            if id.starts_with("nosubs") {
                return Ok(json!({"id": id, "title": "x"}));
            }
            if id.starts_with("broken") {
                anyhow::bail!("Video unavailable");
            }
            Ok(json!({"id": id, "webpage_url": url, "channel": "Chan",
                      "subtitles": {"es": [{"ext": "vtt", "url": format!("https://subs/{id}.vtt")}]}}))
        }
        fn fetch_binary(&self, _: &str) -> Result<Vec<u8>> {
            Ok(b"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHola\n".to_vec())
        }
    }

    fn rec(id: &str, title: &str) -> VideoRecord {
        VideoRecord { video_id: id.into(), title: title.into(), url: video_url_from_id(id), ..Default::default() }
    }

    #[test]
    fn run_channel_end_to_end_without_network() {
        let tmp = tempfile::tempdir().unwrap();
        let shared = rec("sharedXYZ_9", "B shared");
        let fake = FakeYt {
            channel: ChannelInfo { title: "Test Channel".into(), channel_id: "UCabc".into(), ..Default::default() },
            uploads: vec![rec("aaaaaaaaaaa", "A one"), shared.clone(), rec("nosubsXYZ_9", "C nosubs"), rec("brokenXYZ_9", "D broken")],
            playlists: vec![
                PlaylistRecord { playlist_id: "PL1".into(), title: "List 1".into(), url: "https://pl/PL1".into(), videos: vec![shared.clone()] },
                PlaylistRecord { playlist_id: "PL2".into(), title: "List 2".into(), url: "https://pl/PL2".into(), videos: vec![shared] },
            ],
            calls: Mutex::new(vec![]),
        };
        let config = RunConfig {
            channel_url: "https://www.youtube.com/@test".into(),
            output_dir: tmp.path().to_path_buf(),
            lang_priority: vec!["es".into(), "en".into()],
            include_tabs: vec![],
            retries: 0,
            force: false,
            sleep_seconds: 0.0,
        };
        let report = run_channel(&config, &fake).unwrap();
        assert_eq!(report["total_videos"], 4);
        assert_eq!(report["processed_ok"], 2);
        assert_eq!(report["no_subtitles"], 1);
        assert_eq!(report["failed"], 1);
        assert_eq!(report["playlists"], 2);
        let dir = tmp.path().join("Test Channel");
        assert!(dir.join("List 1 [PL1]/B shared [sharedXYZ_9].txt").exists());
        assert!(dir.join("List 2 [PL2]/B shared [sharedXYZ_9].txt").exists());
        // En Windows se escribe con CRLF (como Python); se normaliza para comparar.
        let text = std::fs::read_to_string(dir.join("Sin_Playlist/A one [aaaaaaaaaaa].txt")).unwrap().replace("\r\n", "\n");
        assert!(text.starts_with("Title: A one\nVideo ID: aaaaaaaaaaa\nVideo URL: https://www.youtube.com/watch?v=aaaaaaaaaaa\nChannel: Chan\nSubtitle language: es\nSubtitle source: manual\nGenerated at: "));
        assert!(text.ends_with("+00:00\n\n-----\n\nHola\n"));
        let rows = index::read_rows(&dir.join("_meta/video_index.csv")).unwrap();
        assert_eq!(rows.iter().map(|r| r.get("video_id")).collect::<Vec<_>>(),
                   vec!["aaaaaaaaaaa", "sharedXYZ_9", "nosubsXYZ_9", "brokenXYZ_9"]);
        assert_eq!(rows[1].get("all_playlist_ids"), "PL1|PL2");
        assert_eq!(rows[1].get("assigned_playlist_title"), "List 1");
        assert_eq!(rows[3].get("error"), "Video unavailable");
        assert!(dir.join("_meta/run_report.json").exists());
        // Segunda corrida: los existentes no se vuelven a descargar.
        let report = run_channel(&config, &fake).unwrap();
        assert_eq!(report["already_existing"], 2);
        let calls = fake.calls.lock().unwrap();
        assert!(calls.contains(&"playlist:https://www.youtube.com/playlist?list=UUabc".to_string()));
        assert!(!calls.iter().any(|c| c.starts_with("tab:")));
    }
}
