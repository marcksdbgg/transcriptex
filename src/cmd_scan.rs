//! `scan` — cruza el inventario de un canal (URL o carpeta) con las transcripciones en disco
//! y escribe `_meta/channel_status.json` (port de `scan.py`).
use crate::cmd_audit::Counter;
use crate::cmd_run::{resolve_cookies, COOKIES_HELP};
use crate::fsutil::{self, py_repr, META_FOLDER};
use crate::index::{self, Row};
use crate::out;
use crate::report::{self, Outcome, ReportFlags, EXIT_OK, EXIT_WARNINGS};
use crate::urls::normalize_channel_url;
use crate::youtube::{playlist_membership, ChannelInfo, PlaylistRecord, VideoMap, YouTubeApi, YouTubeClient};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

pub const CHANNEL_STATUS_FILE: &str = "channel_status.json";
pub const PAGE_SIZE: usize = 20;

const DESCRIPTION: &str = "Scan a YouTube channel (or a previously-exported channel folder) and report transcript coverage. In URL mode, discovers the channel via the uploads playlist (UU...) and every named playlist, then cross-references with transcript files on disk. In folder mode, reuses the existing _meta/video_index.csv without making any network call. Writes _meta/channel_status.json with a machine-readable snapshot.";

const EPILOG: &str = "Examples:
  transcriptex scan \"https://www.youtube.com/@mkbhd\" --no-interactive -o ./output
  transcriptex scan \"output/My Channel\" --no-interactive
  transcriptex scan \"https://www.youtube.com/@mkbhd\" -o ./output
  transcriptex scan \"https://www.youtube.com/@mkbhd\" --cookies cookies.txt

Modes:
  URL mode   discovers the channel, fetches the uploads playlist (UU...)
             and every named playlist, then cross-references with disk.
  folder     reuses an existing _meta/video_index.csv (no network call).

Exit codes:
  0  every video already has a transcript on disk
  1  fatal error
  2  at least one video is pending (no transcript on disk)";

#[derive(Debug, clap::Args)]
#[command(about = "Cross-reference a channel's videos with transcripts on disk.", long_about = DESCRIPTION, after_help = EPILOG)]
pub struct ScanArgs {
    /// YouTube channel URL or local path to a channel folder.
    pub channel_url_or_dir: String,
    /// Output root directory for URL mode (default: ./output).
    #[arg(short = 'o', long, default_value = "output", env = "TRANSCRIPTEX_RUN_OUTPUT")]
    pub output: String,
    #[arg(long, default_value = "", help = COOKIES_HELP, env = "TRANSCRIPTEX_COOKIES")]
    pub cookies: String,
    /// Print the summary and exit (no terminal menu). Use in CI / non-TTY environments.
    #[arg(long)]
    pub no_interactive: bool,
    /// Number of videos per page in the interactive browser (default: 20).
    #[arg(long, default_value_t = PAGE_SIZE as i64, allow_negative_numbers = true)]
    pub page_size: i64,
    #[command(flatten)]
    pub report: ReportFlags,
}

pub struct ScanConfig {
    pub channel_url_or_dir: String,
    pub output_dir: PathBuf,
    pub no_interactive: bool,
    pub page_size: usize,
    pub print_summary: bool,
}

#[allow(dead_code)] // campos conservados por paridad con ScanEntry de Python
#[derive(Debug, Clone, Default)]
pub struct ScanEntry {
    pub video_id: String,
    pub title: String,
    pub url: String,
    pub status: String,
    pub language: String,
    pub source: String,
    pub assigned_playlist_id: String,
    pub assigned_playlist_title: String,
    pub all_playlist_ids: Vec<String>,
    pub all_playlist_titles: Vec<String>,
    pub has_transcript: bool,
    pub transcript_path: String,
}

pub struct ScanResult {
    pub channel_title: String,
    pub channel_id: String,
    pub channel_url: String,
    pub channel_dir: PathBuf,
    pub total_playlists: usize,
    pub transcribed_count: usize,
    pub pending_count: usize,
    pub status_breakdown: Counter,
    pub source_breakdown: Counter,
    pub playlist_breakdown: Counter,
    pub entries: Vec<ScanEntry>,
    pub generated_at: String,
}

pub fn execute(args: &ScanArgs) -> Result<Outcome> {
    let config = ScanConfig {
        channel_url_or_dir: args.channel_url_or_dir.clone(),
        output_dir: fsutil::resolve(Path::new(&args.output)),
        no_interactive: args.no_interactive,
        page_size: args.page_size.max(1) as usize,
        print_summary: args.report.print_summary(),
    };
    let raw = config.channel_url_or_dir.trim();
    let client = if !raw.is_empty() && looks_like_url(raw) {
        Some(YouTubeClient::new(2, 30, false, &resolve_cookies(&args.cookies)))
    } else {
        None
    };
    let report = scan_channel(&config, client.as_ref().map(|c| c as &dyn YouTubeApi))?;
    let pending = report["pending_count"].as_u64().unwrap_or(0);
    Ok(Outcome::new(report, if pending > 0 { EXIT_WARNINGS } else { EXIT_OK }))
}

pub fn looks_like_url(value: &str) -> bool {
    let value = value.trim();
    if value.starts_with("http://") || value.starts_with("https://") || value.starts_with("www.") || value.contains("://") {
        return true;
    }
    let lower = value.to_lowercase();
    lower.contains("youtube.com") || lower.contains("youtu.be")
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn is_transcribed_status(status: &str) -> bool {
    matches!(status.trim().to_lowercase().as_str(), "ok" | "existing")
}

pub fn scan_channel(config: &ScanConfig, client: Option<&dyn YouTubeApi>) -> Result<Value> {
    let raw = config.channel_url_or_dir.trim();
    if raw.is_empty() {
        return Err(report::value_error("channel_url_or_dir is required"));
    }
    let result = if looks_like_url(raw) {
        let client = client.ok_or_else(|| anyhow::anyhow!("no YouTube client available"))?;
        scan_from_url(config, raw, client)?
    } else {
        scan_from_dir(raw)?
    };
    write_channel_status(&result)?;
    if config.no_interactive {
        if config.print_summary {
            print_summary(&result);
        }
    } else {
        run_interactive_loop(&result, config.page_size.max(1));
    }
    Ok(result_to_json(&result))
}

fn scan_from_url(config: &ScanConfig, raw: &str, client: &dyn YouTubeApi) -> Result<ScanResult> {
    let base = normalize_channel_url(raw)?;
    let info = client.discover_channel(&base)?;
    let folder_source = [info.title.as_str(), info.handle.as_str(), "Channel"].into_iter().find(|s| !s.is_empty()).unwrap();
    let channel_dir = fsutil::resolve(&config.output_dir.join(fsutil::sanitize_name(folder_source, 120, "Channel")));

    let mut videos = VideoMap::default();
    if !info.channel_id.is_empty() {
        for r in client.extract_uploads_playlist_videos(&info.channel_id, &info.title)? {
            videos.upsert(&r);
        }
    }
    let mut playlists: Vec<PlaylistRecord> = client.extract_playlists(&base).unwrap_or_else(|exc| {
        out!("Warning: failed to list playlists: {exc:#}");
        Vec::new()
    });
    for playlist in playlists.iter_mut() {
        if report::interrupted() {
            return Err(report::interrupted_error());
        }
        let records = client.extract_playlist_videos(&playlist.url, &info.title).unwrap_or_else(|exc| {
            out!("Warning: failed to read playlist '{}': {exc:#}", playlist.title);
            Vec::new()
        });
        for r in &records {
            videos.upsert(r);
        }
        playlist.videos = records;
    }
    let transcripts = fsutil::discover_transcripts(&channel_dir);
    let membership = playlist_membership(&playlists);
    let by_id: HashMap<&str, &PlaylistRecord> = playlists.iter().map(|p| (p.playlist_id.as_str(), p)).collect();
    let previous = previous_rows(&channel_dir);
    if !videos.is_empty() {
        persist_scan_index(&channel_dir, &info, &base, &videos, &playlists, &membership, &by_id, &previous)?;
    }

    let mut entries: Vec<ScanEntry> = videos
        .iter()
        .map(|video| {
            let ids = membership.get(&video.video_id).cloned().unwrap_or_default();
            let assigned_id = ids.first().cloned().unwrap_or_default();
            let titles: Vec<String> = ids.iter().filter_map(|id| by_id.get(id.as_str()).map(|p| p.title.clone())).collect();
            let path = transcripts.get(&video.video_id);
            let prev = previous.get(&video.video_id);
            let keep = |k: &str| prev.map(|r| r.get(k).trim().to_string()).unwrap_or_default();
            let prev_status = keep("status").to_lowercase();
            ScanEntry {
                video_id: video.video_id.clone(),
                title: video.title.clone(),
                url: video.url.clone(),
                status: if prev_status.is_empty() { "indexed".into() } else { prev_status },
                language: keep("language"),
                source: keep("source"),
                assigned_playlist_title: by_id.get(assigned_id.as_str()).map(|p| p.title.clone()).unwrap_or_default(),
                assigned_playlist_id: assigned_id,
                all_playlist_ids: ids,
                all_playlist_titles: titles,
                has_transcript: path.is_some(),
                transcript_path: path.map(|p| p.display().to_string()).unwrap_or_default(),
            }
        })
        .collect();
    entries.sort_by_key(|e| crate::youtube::title_sort_key(&e.title, &e.video_id));
    Ok(assemble(&info, &base, channel_dir, entries, playlists.len()))
}

/// Filas previas de `video_index.csv` (para no perder estados de `run`/`asr`).
fn previous_rows(channel_dir: &Path) -> HashMap<String, Row> {
    let path = channel_dir.join(META_FOLDER).join(index::VIDEO_INDEX_FILE);
    let mut map = HashMap::new();
    if let Ok(rows) = index::read_rows_if_exists(&path) {
        for row in rows {
            let id = row.get("video_id").trim().to_string();
            if !id.is_empty() {
                map.entry(id).or_insert(row);
            }
        }
    }
    map
}

#[allow(clippy::too_many_arguments)]
fn persist_scan_index(channel_dir: &Path, info: &ChannelInfo, base: &str, videos: &VideoMap, playlists: &[PlaylistRecord],
                      membership: &HashMap<String, Vec<String>>, by_id: &HashMap<&str, &PlaylistRecord>,
                      previous: &HashMap<String, Row>) -> Result<()> {
    let meta_dir = channel_dir.join(META_FOLDER);
    std::fs::create_dir_all(&meta_dir)?;
    let mut rows: Vec<Row> = Vec::new();
    for video in videos.iter() {
        let ids = membership.get(&video.video_id).cloned().unwrap_or_default();
        let assigned = ids.first().cloned().unwrap_or_default();
        let titles: Vec<&str> = ids.iter().filter_map(|id| by_id.get(id.as_str()).map(|p| p.title.as_str())).collect();
        let mut row = Row::from_pairs(&[
            ("video_id", &video.video_id),
            ("title", &video.title),
            ("url", &video.url),
            ("assigned_playlist_id", &assigned),
            ("assigned_playlist_title", by_id.get(assigned.as_str()).map(|p| p.title.as_str()).unwrap_or("")),
            ("all_playlist_ids", &ids.join("|")),
            ("all_playlist_titles", &titles.join("|")),
            ("folder", ""),
            ("transcript_path", ""),
            ("status", "indexed"),
            ("language", ""),
            ("source", ""),
            ("error", ""),
        ]);
        // Desviación deliberada: se conservan los estados previos de run/asr en vez de pisarlos con "indexed".
        if let Some(prev) = previous.get(&video.video_id) {
            if !prev.get("status").trim().is_empty() {
                for key in ["folder", "transcript_path", "status", "language", "source", "error"] {
                    row.set(key, prev.get(key));
                }
            }
        }
        rows.push(row);
    }
    // Filas previas que ya no aparecen en el canal se mantienen al final.
    let mut prev_extra: Vec<&Row> = previous.iter().filter(|(id, _)| !videos.map.contains_key(*id)).map(|(_, r)| r).collect();
    prev_extra.sort_by_key(|r| r.get("video_id").to_string());
    rows.extend(prev_extra.into_iter().cloned());
    index::write_video_index(&meta_dir.join(index::VIDEO_INDEX_FILE), &rows)?;
    if !playlists.is_empty() {
        let table: Vec<Vec<String>> = playlists
            .iter()
            .map(|p| vec![p.playlist_id.clone(), p.title.clone(), p.url.clone(), p.videos.len().to_string(), String::new()])
            .collect();
        index::write_csv(&meta_dir.join(index::PLAYLISTS_FILE), index::PLAYLIST_HEADERS, &table)?;
    }
    crate::util::write_json(&meta_dir.join("scan_info.json"), &json!({
        "channel_title": info.title,
        "channel_id": info.channel_id,
        "channel_url": base,
        "scanned_at": fsutil::now_utc_iso(),
    }))
}

fn split_pipe(value: &str) -> Vec<String> {
    value.split('|').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

fn scan_from_dir(raw: &str) -> Result<ScanResult> {
    let channel_dir = fsutil::resolve(Path::new(raw));
    if !channel_dir.exists() {
        return Err(report::error("FileNotFoundError", format!("Channel folder not found: {}", channel_dir.display())));
    }
    if !channel_dir.is_dir() {
        return Err(report::error("NotADirectoryError", format!("Not a directory: {}", channel_dir.display())));
    }
    let meta_dir = channel_dir.join(META_FOLDER);
    let index_path = meta_dir.join(index::VIDEO_INDEX_FILE);
    if !index_path.exists() {
        return Err(report::error(
            "FileNotFoundError",
            format!("Missing file: {}. Run 'transcriptex run <url>' first.", index_path.display()),
        ));
    }
    let rows = index::read_rows(&index_path)?;
    let transcripts = fsutil::discover_transcripts(&channel_dir);
    let playlists = index::read_rows_if_exists(&meta_dir.join(index::PLAYLISTS_FILE))?;
    let entries: Vec<ScanEntry> = rows
        .iter()
        .filter(|r| !r.get("video_id").trim().is_empty())
        .map(|r| {
            let id = r.get("video_id").trim().to_string();
            let path = transcripts.get(&id);
            let status = if r.get("status").is_empty() { "unknown" } else { r.get("status") };
            ScanEntry {
                title: r.get("title").trim().into(),
                url: r.get("url").trim().into(),
                status: status.trim().to_lowercase(),
                language: r.get("language").trim().into(),
                source: r.get("source").trim().into(),
                assigned_playlist_id: r.get("assigned_playlist_id").trim().into(),
                assigned_playlist_title: r.get("assigned_playlist_title").trim().into(),
                all_playlist_ids: split_pipe(r.get("all_playlist_ids")),
                all_playlist_titles: split_pipe(r.get("all_playlist_titles")),
                has_transcript: path.is_some(),
                transcript_path: path.map(|p| p.display().to_string()).unwrap_or_default(),
                video_id: id,
            }
        })
        .collect();
    let channel_url = rows
        .first()
        .map(|r| r.get("url"))
        .filter(|u| !u.is_empty())
        .map(|u| u.rsplit_once('/').map(|(a, _)| a.to_string()).unwrap_or_else(|| u.to_string()))
        .unwrap_or_default();
    let title = channel_dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let info = ChannelInfo { base_url: channel_url.clone(), title, channel_id: String::new(), handle: String::new() };
    Ok(assemble(&info, &channel_url, channel_dir, entries, playlists.len()))
}

fn assemble(info: &ChannelInfo, base: &str, channel_dir: PathBuf, entries: Vec<ScanEntry>, total_playlists: usize) -> ScanResult {
    let transcribed = entries.iter().filter(|e| e.has_transcript).count();
    let mut status = Counter::default();
    let mut source = Counter::default();
    let mut playlist = Counter::default();
    for e in &entries {
        status.add(if e.status.is_empty() { "unknown" } else { &e.status });
        source.add(if e.source.is_empty() { "(none)" } else { &e.source });
        playlist.add(if e.assigned_playlist_title.is_empty() { "(ungrouped)" } else { &e.assigned_playlist_title });
    }
    let channel_title = if info.title.is_empty() {
        channel_dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
    } else {
        info.title.clone()
    };
    ScanResult {
        channel_title,
        channel_id: info.channel_id.clone(),
        channel_url: if base.is_empty() { info.base_url.clone() } else { base.to_string() },
        channel_dir,
        total_playlists,
        transcribed_count: transcribed,
        pending_count: entries.len() - transcribed,
        status_breakdown: status,
        source_breakdown: source,
        playlist_breakdown: playlist,
        entries,
        generated_at: fsutil::now_utc_iso(),
    }
}

fn result_to_json(r: &ScanResult) -> Value {
    json!({
        "channel_title": r.channel_title,
        "channel_id": r.channel_id,
        "channel_url": r.channel_url,
        "channel_dir": r.channel_dir.display().to_string(),
        "last_updated": r.generated_at,
        "total_videos": r.entries.len(),
        "total_playlists": r.total_playlists,
        "transcribed_count": r.transcribed_count,
        "pending_count": r.pending_count,
        "status_breakdown": r.status_breakdown.to_json(),
        "source_breakdown": r.source_breakdown.to_json(),
        "playlist_breakdown": r.playlist_breakdown.to_json(),
    })
}

fn write_channel_status(r: &ScanResult) -> Result<PathBuf> {
    let meta_dir = r.channel_dir.join(META_FOLDER);
    std::fs::create_dir_all(&meta_dir)?;
    let path = meta_dir.join(CHANNEL_STATUS_FILE);
    let mut payload = result_to_json(r);
    payload["transcribed_videos"] = json!(r.transcribed_count);
    payload["pending_videos"] = json!(r.pending_count);
    crate::util::write_json(&path, &payload)?;
    Ok(path)
}

fn sorted_counts(c: &Counter) -> Vec<(String, u64)> {
    let mut items: Vec<(String, u64)> = c.keys.iter().map(|k| (k.clone(), c.counts[k])).collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    items
}

fn pad(value: &str, width: usize) -> String {
    let n = value.chars().count();
    if n >= width { value.to_string() } else { format!("{value}{}", " ".repeat(width - n)) }
}

fn print_summary(r: &ScanResult) {
    let line = "=".repeat(70);
    out!();
    out!("{line}");
    out!("  Channel scan summary");
    out!("{line}");
    out!("  Channel         : {}", r.channel_title);
    if !r.channel_id.is_empty() {
        out!("  Channel ID      : {}", r.channel_id);
    }
    if !r.channel_url.is_empty() {
        out!("  Channel URL     : {}", r.channel_url);
    }
    out!("  Channel folder  : {}", r.channel_dir.display());
    out!("  Last updated    : {}", r.generated_at);
    out!("  Total videos    : {}", r.entries.len());
    out!("  Total playlists : {}", r.total_playlists);
    out!("  Transcribed     : {}", r.transcribed_count);
    out!("  Pending         : {}", r.pending_count);
    out!();
    out!("  Status breakdown:");
    for (k, v) in sorted_counts(&r.status_breakdown) {
        out!("    {} {v}", pad(&k, 16));
    }
    out!();
    out!("  Source breakdown:");
    for (k, v) in sorted_counts(&r.source_breakdown) {
        out!("    {} {v}", pad(&k, 16));
    }
    out!();
    out!("  Status JSON     : {}", r.channel_dir.join(META_FOLDER).join(CHANNEL_STATUS_FILE).display());
    out!("{line}");
}

fn run_interactive_loop(r: &ScanResult, page_size: usize) {
    if !std::io::stdin().is_terminal() {
        return;
    }
    let dash = "-".repeat(70);
    let labels = ["View summary statistics", "Browse all videos", "List pending videos", "List transcribed videos",
                  "Search videos by ID or text", "Exit"];
    loop {
        out!();
        out!("{dash}");
        out!("  Channel: {}  ({})", r.channel_title, r.channel_dir.display());
        out!("{dash}");
        for (i, label) in labels.iter().enumerate() {
            out!("  [{}] {label}", i + 1);
        }
        out!("{dash}");
        let Some(choice) = fsutil::read_line("Choose an action: ") else {
            out!();
            return;
        };
        let choice = choice.trim();
        match choice {
            "" => continue,
            "1" => print_summary(r),
            "2" => browse(&r.entries.iter().collect::<Vec<_>>(), page_size),
            "3" => browse(&r.entries.iter().filter(|e| !e.has_transcript).collect::<Vec<_>>(), page_size),
            "4" => browse(&r.entries.iter().filter(|e| e.has_transcript).collect::<Vec<_>>(), page_size),
            "5" => search_entries(r, page_size),
            "6" => {
                out!("Exiting scan.");
                return;
            }
            other => out!("  Unknown option: {}", py_repr(other)),
        }
    }
}

fn shorten(value: &str, max: usize) -> String {
    if value.chars().count() > max {
        format!("{}…", fsutil::take_chars(value, max - 1))
    } else {
        value.to_string()
    }
}

fn browse(entries: &[&ScanEntry], page_size: usize) {
    if entries.is_empty() {
        out!();
        out!("  No videos match this filter.");
        return;
    }
    let total = entries.len();
    let total_pages = total.div_ceil(page_size).max(1);
    let mut page = 0;
    loop {
        let start = page * page_size;
        let end = total.min(start + page_size);
        out!();
        out!("  Videos {}-{end} of {total} (page {}/{total_pages})", start + 1, page + 1);
        out!("  {:>4}  {}  {}  {}  Title", "#", pad("Video ID", 13), pad("Status", 14), pad("Playlist", 32));
        out!("  ----  -------------  --------------  --------------------------------  -----");
        for (offset, e) in entries[start..end].iter().enumerate() {
            let playlist = if e.assigned_playlist_title.is_empty() { "(ungrouped)" } else { &e.assigned_playlist_title };
            out!("  {:>4}  {}  {}  {}  {}", start + offset + 1, pad(&e.video_id, 13), pad(&e.status, 14),
                 pad(&shorten(playlist, 30), 32), shorten(&e.title, 60));
        }
        out!();
        out!("  Controls: [n]ext, [p]rev, [q]uit");
        let Some(cmd) = fsutil::read_line("  > ") else { return };
        let cmd = cmd.trim().to_lowercase();
        match cmd.as_str() {
            "q" | "quit" | "exit" => return,
            "n" | "next" => {
                if page + 1 < total_pages {
                    page += 1;
                }
            }
            "p" | "prev" => page = page.saturating_sub(1),
            "" => {}
            other => out!("  Unknown command: {}", py_repr(other)),
        }
    }
}

fn search_entries(r: &ScanResult, page_size: usize) {
    let Some(query) = fsutil::read_line("Search query (id, title, playlist, status): ") else { return };
    let query = query.trim();
    if query.is_empty() {
        out!("  Empty query — cancelled.");
        return;
    }
    let needle = query.to_lowercase();
    let hit = |s: &str| s.to_lowercase().contains(&needle);
    let matches: Vec<&ScanEntry> = r
        .entries
        .iter()
        .filter(|e| hit(&e.video_id) || hit(&e.title) || hit(&e.assigned_playlist_title) || hit(&e.status)
            || e.all_playlist_titles.iter().any(|t| hit(t)))
        .collect();
    if matches.is_empty() {
        out!("  No matches for {}.", py_repr(query));
        return;
    }
    out!("  {} match(es) for {}:", matches.len(), py_repr(query));
    browse(&matches, page_size);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::youtube::VideoRecord;
    use std::sync::Mutex;

    fn row(id: &str, title: &str, status: &str) -> Row {
        Row::from_pairs(&[("video_id", id), ("title", title), ("status", status), ("url", &format!("https://www.youtube.com/watch?v={id}"))])
    }

    fn dir_config(dir: &Path) -> ScanConfig {
        ScanConfig { channel_url_or_dir: dir.display().to_string(), output_dir: PathBuf::from("output"), no_interactive: true,
                     page_size: PAGE_SIZE, print_summary: false }
    }

    #[test]
    fn input_type_detection() {
        assert!(looks_like_url("https://www.youtube.com/@x"));
        assert!(looks_like_url("www.youtube.com/@x"));
        assert!(looks_like_url("youtube.com/@x"));
        assert!(looks_like_url("ftp://x"));
        assert!(!looks_like_url(r"C:\Users\me\output\My Channel"));
        assert!(!looks_like_url("./output/My Channel"));
        assert!(!looks_like_url("My Channel"));
        assert!(is_transcribed_status(" OK ") && is_transcribed_status("existing") && !is_transcribed_status("failed"));
    }

    #[test]
    fn folder_mode_writes_status_json_and_counts_duplicates_once() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("My Channel");
        std::fs::create_dir_all(root.join("_meta")).unwrap();
        std::fs::create_dir_all(root.join("PL1")).unwrap();
        std::fs::create_dir_all(root.join("PL2")).unwrap();
        index::write_video_index(&root.join("_meta/video_index.csv"),
                                 &[row("abc123XYZ_9", "One", "ok"), row("def123XYZ_9", "Two", "no_subtitles")]).unwrap();
        std::fs::write(root.join("PL1/One [abc123XYZ_9].txt"), "x").unwrap();
        std::fs::write(root.join("PL2/One [abc123XYZ_9].txt"), "x").unwrap();
        let report = scan_channel(&dir_config(&root), None).unwrap();
        assert_eq!(report["total_videos"], 2);
        assert_eq!(report["transcribed_count"], 1);
        assert_eq!(report["pending_count"], 1);
        assert_eq!(report["channel_title"], "My Channel");
        assert_eq!(report["channel_url"], "https://www.youtube.com");
        let status: Value = serde_json::from_str(&std::fs::read_to_string(root.join("_meta/channel_status.json")).unwrap()).unwrap();
        assert_eq!(status["pending_videos"], 1);
        assert!(status["last_updated"].as_str().unwrap().ends_with("+00:00"));
        assert_eq!(status["channel_dir"], fsutil::resolve(&root).display().to_string());
    }

    #[test]
    fn folder_mode_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let err = scan_channel(&dir_config(tmp.path()), None).unwrap_err();
        assert_eq!(report::error_type(&err), "FileNotFoundError");
        let err = scan_channel(&dir_config(&tmp.path().join("nope")), None).unwrap_err();
        assert!(err.to_string().starts_with("Channel folder not found"));
        std::fs::write(tmp.path().join("file"), "").unwrap();
        let err = scan_channel(&dir_config(&tmp.path().join("file")), None).unwrap_err();
        assert_eq!(report::error_type(&err), "NotADirectoryError");
        let mut c = dir_config(tmp.path());
        c.channel_url_or_dir = "  ".into();
        assert_eq!(report::error_type(&scan_channel(&c, None).unwrap_err()), "ValueError");
    }

    struct FakeYt {
        uploads: Vec<VideoRecord>,
        calls: Mutex<Vec<(String, String)>>,
    }
    impl YouTubeApi for FakeYt {
        fn discover_channel(&self, base: &str) -> Result<ChannelInfo> {
            Ok(ChannelInfo { base_url: base.into(), title: "Test Channel".into(), channel_id: "UCtest".into(), handle: "@t".into() })
        }
        fn extract_tab_videos(&self, _: &str, _: &str, _: &str) -> Result<Vec<VideoRecord>> {
            panic!("scan must not use tabs")
        }
        fn extract_playlists(&self, _: &str) -> Result<Vec<PlaylistRecord>> {
            Ok(vec![PlaylistRecord { playlist_id: "PL1".into(), title: "List One".into(), url: "https://pl/PL1".into(), videos: vec![] }])
        }
        fn extract_playlist_videos(&self, url: &str, fallback: &str) -> Result<Vec<VideoRecord>> {
            self.calls.lock().unwrap().push((url.into(), fallback.into()));
            if url.contains("UU") {
                Ok(self.uploads.clone())
            } else {
                Ok(self.uploads.iter().take(1).cloned().collect())
            }
        }
        fn extract_video_info(&self, _: &str) -> Result<Value> { unimplemented!() }
        fn fetch_binary(&self, _: &str) -> Result<Vec<u8>> { unimplemented!() }
    }

    fn vid(id: &str, title: &str) -> VideoRecord {
        VideoRecord { video_id: id.into(), title: title.into(), url: format!("https://www.youtube.com/watch?v={id}"), ..Default::default() }
    }

    fn url_config(out: &Path) -> ScanConfig {
        ScanConfig { channel_url_or_dir: "https://www.youtube.com/@test".into(), output_dir: out.to_path_buf(),
                     no_interactive: true, page_size: PAGE_SIZE, print_summary: false }
    }

    #[test]
    fn url_mode_persists_index_and_detects_transcripts() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeYt { uploads: vec![vid("abc123XYZ_9", "Alpha"), vid("def123XYZ_9", "Beta")], calls: Mutex::new(vec![]) };
        let chan = tmp.path().join("Test Channel");
        std::fs::create_dir_all(chan.join("deep/nested")).unwrap();
        std::fs::create_dir_all(chan.join("_meta")).unwrap();
        std::fs::write(chan.join("deep/nested/Beta [def123XYZ_9].txt"), "x").unwrap();
        std::fs::write(chan.join("_meta/Alpha [abc123XYZ_9].txt"), "x").unwrap();
        let report = scan_channel(&url_config(tmp.path()), Some(&fake)).unwrap();
        assert_eq!(report["total_videos"], 2);
        assert_eq!(report["total_playlists"], 1);
        assert_eq!(report["transcribed_count"], 1);
        assert_eq!(report["channel_id"], "UCtest");
        let calls = fake.calls.lock().unwrap().clone();
        assert_eq!(calls[0], ("https://www.youtube.com/playlist?list=UUtest".to_string(), "Test Channel".to_string()));
        let rows = index::read_rows(&chan.join("_meta/video_index.csv")).unwrap();
        assert_eq!(rows[0].get("status"), "indexed");
        assert_eq!(rows[0].get("assigned_playlist_id"), "PL1");
        assert!(chan.join("_meta/playlists.csv").exists());
        assert!(chan.join("_meta/scan_info.json").exists());
    }

    #[test]
    fn url_mode_empty_uploads_is_not_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = FakeYt { uploads: vec![], calls: Mutex::new(vec![]) };
        let report = scan_channel(&url_config(tmp.path()), Some(&fake)).unwrap();
        assert_eq!(report["total_videos"], 0);
        assert!(!tmp.path().join("Test Channel/_meta/video_index.csv").exists());
        assert!(tmp.path().join("Test Channel/_meta/channel_status.json").exists());
    }

    #[test]
    fn url_mode_merges_previous_statuses() {
        let tmp = tempfile::tempdir().unwrap();
        let chan = tmp.path().join("Test Channel");
        std::fs::create_dir_all(chan.join("_meta")).unwrap();
        let mut prev = row("abc123XYZ_9", "Alpha", "no_subtitles");
        prev.set("error", "No subtitle tracks found");
        index::write_video_index(&chan.join("_meta/video_index.csv"), &[prev, row("gone123XYZ9", "Old", "ok")]).unwrap();
        let fake = FakeYt { uploads: vec![vid("abc123XYZ_9", "Alpha"), vid("def123XYZ_9", "Beta")], calls: Mutex::new(vec![]) };
        let report = scan_channel(&url_config(tmp.path()), Some(&fake)).unwrap();
        assert_eq!(report["status_breakdown"], json!({"no_subtitles": 1, "indexed": 1}));
        let rows = index::read_rows(&chan.join("_meta/video_index.csv")).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].get("status"), "no_subtitles");
        assert_eq!(rows[0].get("error"), "No subtitle tracks found");
        assert_eq!(rows[1].get("status"), "indexed");
        assert_eq!(rows[2].get("video_id"), "gone123XYZ9");
    }
}

#[cfg(test)]
mod cli_tests {
    use clap::{Args, Command, FromArgMatches};

    fn cmd<A: Args>(name: &'static str) -> Command {
        A::augment_args(Command::new(name))
    }

    fn parse<A: Args + FromArgMatches>(name: &'static str, argv: &[&str]) -> Result<A, clap::Error> {
        let matches = cmd::<A>(name).try_get_matches_from(std::iter::once(name).chain(argv.iter().copied()))?;
        A::from_arg_matches(&matches)
    }

    #[test]
    fn help_texts_contain_examples_and_exit_codes() {
        let helps = [
            cmd::<crate::cmd_run::RunArgs>("run").render_long_help().to_string(),
            cmd::<crate::cmd_audit::AuditArgs>("audit").render_long_help().to_string(),
            cmd::<crate::cmd_search::SearchArgs>("search").render_long_help().to_string(),
            cmd::<crate::cmd_asr::AsrArgs>("asr").render_long_help().to_string(),
            cmd::<super::ScanArgs>("scan").render_long_help().to_string(),
            cmd::<crate::cmd_cookies::CookiesArgs>("cookies").render_long_help().to_string(),
        ];
        let helps: Vec<String> = helps.iter().map(|h| h.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
        for help in &helps {
            assert!(help.contains("Examples:") && help.contains("Exit codes:"), "{help}");
        }
        for needle in ["title, playlist, video_id, transcript", "ok, existing, no_subtitles, no_text, failed"] {
            assert!(helps[2].contains(needle));
        }
        assert!(helps[0].contains("videos, shorts, streams, playlists"));
        assert!(helps[3].contains("tiny, base, small, medium, large-v2, large-v3, large-v3-turbo"));
    }

    #[test]
    fn reporting_flags_and_cookies_rejects_json() {
        let r: crate::cmd_run::RunArgs = parse("run", &["https://www.youtube.com/@x", "--quiet", "--json", "--retries", "-1"]).unwrap();
        assert!(r.report.quiet && r.report.json && r.retries == -1);
        assert_eq!((r.output.as_str(), r.lang_priority.as_str(), r.tabs.as_str(), r.timeout, r.sleep), ("output", "es,en", "videos,shorts,streams", 30, 0.0));
        let a: crate::cmd_audit::AuditArgs = parse("audit", &["dir", "--json"]).unwrap();
        assert!(a.report.json && a.max_rows == 10);
        let s: crate::cmd_search::SearchArgs = parse("search", &["dir", "q", "--quiet"]).unwrap();
        assert!(s.report.quiet && s.top == 25 && s.snippet_len == 140);
        let sc: super::ScanArgs = parse("scan", &["dir", "--no-interactive", "--page-size", "5"]).unwrap();
        assert!(sc.no_interactive && sc.page_size == 5 && sc.output == "output");
        assert_eq!(parse::<super::ScanArgs>("scan", &["dir"]).unwrap().page_size, 20);
        let err = parse::<crate::cmd_cookies::CookiesArgs>("cookies", &["--json"]).map(|_| ()).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        let c: crate::cmd_cookies::CookiesArgs = parse("cookies", &["--status", "--remove"]).unwrap();
        assert!(c.status && c.remove);
    }

    #[test]
    fn asr_defaults_and_custom_args() {
        let a: crate::cmd_asr::AsrArgs = parse("asr", &["dir"]).unwrap();
        assert_eq!((a.model.as_str(), a.device.as_str(), a.compute_type.as_str(), a.language.as_str()),
                   ("large-v3-turbo", "cuda", "float16", "es"));
        assert_eq!((a.beam_size, a.batch_size, a.limit, a.sleep, a.rate_limit_wait, a.max_rate_limit_waits, a.download_workers, a.retries),
                   (1, 16, 0, 2.0, 60.0, 3, 4, 2));
        assert!(!a.force && !a.include_failed && a.cookies.is_empty());
        let a: crate::cmd_asr::AsrArgs = parse("asr", &["dir", "--model", "small", "--device", "cpu", "--compute-type", "int8",
            "--language", "", "--beam-size", "5", "--limit", "3", "--include-failed", "--download-workers", "2"]).unwrap();
        assert_eq!((a.model.as_str(), a.device.as_str(), a.compute_type.as_str(), a.language.as_str(), a.beam_size, a.limit, a.download_workers),
                   ("small", "cpu", "int8", "", 5, 3, 2));
        assert!(a.include_failed);
        assert!(parse::<crate::cmd_asr::AsrArgs>("asr", &["dir", "--device", "tpu"]).is_err());
    }
}
