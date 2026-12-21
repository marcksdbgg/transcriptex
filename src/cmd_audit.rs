//! `audit` — compara `_meta/video_index.csv` con las transcripciones en disco (port de `audit.py`).
use crate::fsutil::{self, META_FOLDER};
use crate::index::{self, Row};
use crate::out;
use crate::report::{self, Outcome, ReportFlags, EXIT_OK, EXIT_WARNINGS};
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

const DESCRIPTION: &str = "Audit a previously-exported channel output folder. Compares the _meta/video_index.csv against transcript .txt files on disk, reports videos indexed without a transcript, transcript files not in the index (orphans), and duplicate transcript IDs. Optionally renames legacy files named only by VIDEO_ID to 'Title [VIDEO_ID].txt'.";

const EPILOG: &str = "Examples:
  transcriptex audit \"output/My Channel\"
  transcriptex audit \"output/My Channel\" --max-rows 25
  transcriptex audit \"output/My Channel\" --rename-legacy --no-write-files

Exit codes:
  0  index matches the transcripts on disk
  1  fatal error (no _meta/video_index.csv found)
  2  at least one indexed video is missing its transcript";

#[derive(Debug, clap::Args)]
#[command(about = "Compare a channel's index against actual transcript files.", long_about = DESCRIPTION, after_help = EPILOG)]
pub struct AuditArgs {
    /// Path to channel output folder (e.g. output/My Channel). Must contain _meta/video_index.csv.
    pub channel_dir: String,
    /// Max missing rows to print in the console summary (default: 10).
    #[arg(long, default_value_t = 10, allow_negative_numbers = true)]
    pub max_rows: i64,
    /// Do not write audit_report.json / *.csv files into _meta.
    #[arg(long)]
    pub no_write_files: bool,
    /// Rename legacy transcript files named only by VIDEO_ID into 'Title [VIDEO_ID].txt'.
    #[arg(long)]
    pub rename_legacy: bool,
    #[command(flatten)]
    pub report: ReportFlags,
}

pub struct AuditConfig {
    pub channel_dir: PathBuf,
    pub write_files: bool,
    pub max_rows: usize,
    pub rename_legacy: bool,
    pub print_summary: bool,
}

pub fn execute(args: &AuditArgs) -> Result<Outcome> {
    let config = AuditConfig {
        channel_dir: PathBuf::from(&args.channel_dir),
        write_files: !args.no_write_files,
        max_rows: args.max_rows.max(1) as usize,
        rename_legacy: args.rename_legacy,
        print_summary: args.report.print_summary(),
    };
    let report = audit_channel_output(&config)?;
    let missing = report["indexed_without_transcript_count"].as_u64().unwrap_or(0);
    Ok(Outcome::new(report, if missing > 0 { EXIT_WARNINGS } else { EXIT_OK }))
}

/// Contador con orden de primera aparición (como `collections.Counter`).
#[derive(Default)]
pub struct Counter {
    pub keys: Vec<String>,
    pub counts: HashMap<String, u64>,
}

impl Counter {
    pub fn add(&mut self, key: &str) {
        match self.counts.get_mut(key) {
            Some(c) => *c += 1,
            None => {
                self.keys.push(key.to_string());
                self.counts.insert(key.to_string(), 1);
            }
        }
    }
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        for k in &self.keys {
            map.insert(k.clone(), json!(self.counts[k]));
        }
        Value::Object(map)
    }
    /// `most_common(n)`: cuenta descendente, empates en orden de inserción.
    pub fn most_common(&self, n: usize) -> Vec<(String, u64)> {
        let mut items: Vec<(String, u64)> = self.keys.iter().map(|k| (k.clone(), self.counts[k])).collect();
        items.sort_by(|a, b| b.1.cmp(&a.1));
        items.truncate(n);
        items
    }
}

struct Scan {
    files: Vec<PathBuf>,
    id_to_file: Vec<(String, PathBuf)>,
    duplicates: Vec<(String, PathBuf, PathBuf)>,
    unparsed: Vec<PathBuf>,
}

impl Scan {
    fn get(&self, id: &str) -> Option<&PathBuf> {
        self.id_to_file.iter().find(|(k, _)| k == id).map(|(_, p)| p)
    }
}

fn scan_transcript_files(dir: &Path) -> Scan {
    let files = fsutil::transcript_files(dir);
    let mut scan = Scan { files: files.clone(), id_to_file: vec![], duplicates: vec![], unparsed: vec![] };
    let mut seen: HashMap<String, PathBuf> = HashMap::new();
    for path in files {
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let id = fsutil::extract_video_id_from_stem(&stem);
        if id.is_empty() {
            scan.unparsed.push(path);
        } else if let Some(first) = seen.get(&id) {
            scan.duplicates.push((id, first.clone(), path));
        } else {
            seen.insert(id.clone(), path.clone());
            scan.id_to_file.push((id, path));
        }
    }
    scan
}

pub fn suggest_action(status: &str, error: &str) -> &'static str {
    let status = status.trim().to_lowercase();
    let error = error.trim().to_lowercase();
    match status.as_str() {
        "no_subtitles" => "No subtitles available on YouTube. Use ASR fallback if transcript is required.",
        "no_text" => "Subtitle track exists but parsed empty. Retry with --force and latest yt-dlp.",
        "failed" => {
            if ["private", "members-only", "members only", "login"].iter().any(|t| error.contains(t)) {
                "Likely restricted/private video. Retry with cookies/auth."
            } else if ["unavailable", "deleted", "removed", "not available"].iter().any(|t| error.contains(t)) {
                "Video unavailable (deleted or region restricted). Cannot transcribe."
            } else if error.contains("empty video metadata") {
                "Metadata extraction failed. Retry with updated yt-dlp and JS runtime."
            } else {
                "Extraction failure. Retry with --retries, --verbose, and updated yt-dlp."
            }
        }
        _ => "No action needed.",
    }
}

fn rename_legacy_files(scan: &Scan, title_by_id: &HashMap<String, String>) -> Result<usize> {
    let mut renamed = 0;
    for (id, path) in &scan.id_to_file {
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        if stem.trim() != id {
            continue;
        }
        let title = title_by_id.get(id).filter(|t| !t.is_empty()).cloned().unwrap_or_else(|| id.clone());
        let mut target = path.with_file_name(fsutil::build_transcript_filename(id, &title));
        if &target == path {
            continue;
        }
        if target.exists() {
            let stem = target.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let suffix = target.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
            let parent = target.parent().map(Path::to_path_buf).unwrap_or_default();
            let mut n = 2;
            while target.exists() {
                target = parent.join(format!("{stem} ({n}){suffix}"));
                n += 1;
            }
        }
        std::fs::rename(path, &target)?;
        renamed += 1;
    }
    Ok(renamed)
}

pub fn audit_channel_output(config: &AuditConfig) -> Result<Value> {
    let channel_dir = fsutil::resolve(&config.channel_dir);
    let meta_dir = channel_dir.join(META_FOLDER);
    let index_path = meta_dir.join(index::VIDEO_INDEX_FILE);
    if !index_path.exists() {
        return Err(report::error("FileNotFoundError", format!("Missing file: {}", index_path.display())));
    }
    let rows = index::read_rows(&index_path)?;
    let indexed_ids: HashSet<String> = rows.iter().map(|r| r.get("video_id")).filter(|v| !v.is_empty()).map(str::to_string).collect();
    let mut status_counter = Counter::default();
    for row in &rows {
        status_counter.add(non_empty(row.get("status"), "unknown"));
    }

    let mut scan = scan_transcript_files(&channel_dir);
    let mut renamed = 0;
    if config.rename_legacy {
        let mut title_by_id = HashMap::new();
        for row in &rows {
            title_by_id.insert(row.get("video_id").to_string(), row.get("title").to_string());
        }
        renamed = rename_legacy_files(&scan, &title_by_id)?;
        scan = scan_transcript_files(&channel_dir);
    }

    let transcript_ids: HashSet<String> = scan.id_to_file.iter().map(|(k, _)| k.clone()).collect();
    let ok_expected: HashSet<String> = rows
        .iter()
        .filter(|r| !r.get("video_id").is_empty() && matches!(r.get("status"), "ok" | "existing"))
        .map(|r| r.get("video_id").to_string())
        .collect();
    let without: BTreeSet<&String> = indexed_ids.difference(&transcript_ids).collect();
    let missing_ok: BTreeSet<&String> = ok_expected.difference(&transcript_ids).collect();
    let orphans: BTreeSet<&String> = transcript_ids.difference(&indexed_ids).collect();

    let missing_rows: Vec<&Row> = rows.iter().filter(|r| without.contains(&r.get("video_id").to_string())).collect();
    let mut error_counter = Counter::default();
    let mut status_missing = Counter::default();
    for row in &missing_rows {
        if matches!(row.get("status"), "failed" | "no_subtitles" | "no_text") {
            error_counter.add(non_empty(row.get("error").trim(), "(no error message)"));
        }
        status_missing.add(non_empty(row.get("status"), "unknown"));
    }

    let report = json!({
        "generated_at": fsutil::now_utc_iso(),
        "channel_dir": channel_dir.display().to_string(),
        "total_indexed_videos": indexed_ids.len(),
        "total_rows_video_index": rows.len(),
        "status_counts": status_counter.to_json(),
        "transcript_files_found": scan.files.len(),
        "transcript_ids_found": transcript_ids.len(),
        "indexed_without_transcript_count": without.len(),
        "missing_files_for_ok_count": missing_ok.len(),
        "orphan_transcripts_count": orphans.len(),
        "duplicate_file_ids_count": scan.duplicates.len(),
        "unparsed_transcript_files_count": scan.unparsed.len(),
        "renamed_legacy_files_count": renamed,
        "missing_status_counts": status_missing.to_json(),
        "top_missing_errors": error_counter.most_common(10).into_iter()
            .map(|(error, count)| json!({"error": error, "count": count})).collect::<Vec<_>>(),
    });

    if config.write_files {
        std::fs::create_dir_all(&meta_dir)?;
        crate::util::write_json(&meta_dir.join("audit_report.json"), &report)?;
        let missing_table: Vec<Vec<&str>> = missing_rows
            .iter()
            .map(|r| {
                vec![r.get("video_id"), r.get("title"), r.get("url"), r.get("status"), r.get("error"),
                     r.get("assigned_playlist_title"), r.get("assigned_playlist_id"),
                     suggest_action(r.get("status"), r.get("error"))]
            })
            .collect();
        index::write_csv(&meta_dir.join("missing_transcripts.csv"),
                         &["video_id", "title", "url", "status", "error", "assigned_playlist_title", "assigned_playlist_id", "suggestion"],
                         &missing_table)?;
        let orphan_table: Vec<Vec<String>> = orphans
            .iter()
            .map(|id| vec![id.to_string(), scan.get(id).map(|p| fsutil::relative_path(p, &channel_dir)).unwrap_or_default()])
            .collect();
        index::write_csv(&meta_dir.join("orphan_transcripts.csv"), &["video_id", "transcript_path"], &orphan_table)?;
        let dup_table: Vec<Vec<String>> = scan
            .duplicates
            .iter()
            .map(|(id, first, dup)| vec![id.clone(), fsutil::relative_path(first, &channel_dir), fsutil::relative_path(dup, &channel_dir)])
            .collect();
        index::write_csv(&meta_dir.join("duplicate_transcripts.csv"), &["video_id", "first_path", "duplicate_path"], &dup_table)?;
    }

    if config.print_summary {
        print_summary(&report, &missing_rows, config.max_rows.max(1));
    }
    Ok(report)
}

fn non_empty<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.is_empty() { fallback } else { value }
}

fn print_summary(report: &Value, missing_rows: &[&Row], max_rows: usize) {
    let s = |k: &str| match &report[k] {
        Value::String(v) => v.clone(),
        other => other.to_string(),
    };
    out!();
    out!("Audit summary:");
    out!("  Channel dir: {}", s("channel_dir"));
    out!("  Indexed videos: {}", s("total_indexed_videos"));
    out!("  Transcript files found: {}", s("transcript_files_found"));
    out!("  Transcript IDs found: {}", s("transcript_ids_found"));
    out!("  Indexed without transcript: {}", s("indexed_without_transcript_count"));
    out!("  Missing files for status ok/existing: {}", s("missing_files_for_ok_count"));
    out!("  Orphan transcripts: {}", s("orphan_transcripts_count"));
    out!("  Duplicate transcript IDs: {}", s("duplicate_file_ids_count"));
    out!("  Renamed legacy files: {}", s("renamed_legacy_files_count"));
    if let Some(map) = report["missing_status_counts"].as_object() {
        if !map.is_empty() {
            out!("  Missing by status:");
            for (k, v) in map {
                out!("    - {k}: {v}");
            }
        }
    }
    if missing_rows.is_empty() {
        return;
    }
    out!();
    out!("Top {} missing videos:", max_rows.min(missing_rows.len()));
    for row in missing_rows.iter().take(max_rows) {
        out!("  - {} | {} | {}", row.get("video_id"), row.get("status"), row.get("title"));
        out!("    suggestion: {}", suggest_action(row.get("status"), row.get("error")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(rows: &[(&str, &str, &str)]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let meta = tmp.path().join("_meta");
        std::fs::create_dir_all(&meta).unwrap();
        let rows: Vec<Row> = rows
            .iter()
            .map(|(id, title, status)| Row::from_pairs(&[("video_id", id), ("title", title), ("status", status)]))
            .collect();
        index::write_video_index(&meta.join("video_index.csv"), &rows).unwrap();
        tmp
    }

    fn config(dir: &Path, write: bool, rename: bool) -> AuditConfig {
        AuditConfig { channel_dir: dir.to_path_buf(), write_files: write, max_rows: 10, rename_legacy: rename, print_summary: false }
    }

    #[test]
    fn audit_counts() {
        let tmp = setup(&[("abc123XYZ_9", "One", "ok"), ("def123XYZ_9", "Two", "no_subtitles")]);
        let pl = tmp.path().join("PL");
        std::fs::create_dir_all(&pl).unwrap();
        std::fs::write(pl.join("One [abc123XYZ_9].txt"), "x").unwrap();
        std::fs::write(pl.join("Orphan [zzz123XYZ_9].txt"), "x").unwrap();
        let report = audit_channel_output(&config(tmp.path(), true, false)).unwrap();
        assert_eq!(report["total_indexed_videos"], 2);
        assert_eq!(report["transcript_ids_found"], 2);
        assert_eq!(report["indexed_without_transcript_count"], 1);
        assert_eq!(report["orphan_transcripts_count"], 1);
        assert_eq!(report["status_counts"], json!({"ok": 1, "no_subtitles": 1}));
        assert_eq!(report["top_missing_errors"], json!([{"error": "(no error message)", "count": 1}]));
        let missing = std::fs::read_to_string(tmp.path().join("_meta/missing_transcripts.csv")).unwrap();
        assert!(missing.contains("def123XYZ_9,Two,,no_subtitles,,,,No subtitles available on YouTube."));
        let orphan = std::fs::read_to_string(tmp.path().join("_meta/orphan_transcripts.csv")).unwrap();
        assert!(orphan.contains("zzz123XYZ_9,"));
        assert!(tmp.path().join("_meta/audit_report.json").exists());
    }

    #[test]
    fn audit_renames_legacy_files() {
        let tmp = setup(&[("abc123XYZ_9", "Mi Titulo", "ok")]);
        std::fs::write(tmp.path().join("abc123XYZ_9.txt"), "x").unwrap();
        let report = audit_channel_output(&config(tmp.path(), false, true)).unwrap();
        assert_eq!(report["renamed_legacy_files_count"], 1);
        assert!(tmp.path().join("Mi Titulo [abc123XYZ_9].txt").exists());
        assert!(!tmp.path().join("abc123XYZ_9.txt").exists());
        assert!(!tmp.path().join("_meta/audit_report.json").exists());
    }

    #[test]
    fn missing_index_is_file_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let err = audit_channel_output(&config(tmp.path(), false, false)).unwrap_err();
        assert_eq!(report::error_type(&err), "FileNotFoundError");
        assert!(err.to_string().starts_with("Missing file: "));
    }

    #[test]
    fn suggestions() {
        assert!(suggest_action("FAILED", "Private video").starts_with("Likely restricted"));
        assert!(suggest_action("failed", "Video unavailable").starts_with("Video unavailable"));
        assert!(suggest_action("failed", "yt-dlp returned empty video metadata").starts_with("Metadata"));
        assert!(suggest_action("failed", "boom").starts_with("Extraction failure"));
        assert_eq!(suggest_action("ok", ""), "No action needed.");
    }
}
