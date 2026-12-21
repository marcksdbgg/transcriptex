//! `search` — busca en metadatos y transcripciones de un canal exportado (port de `search.py`).
use crate::fsutil::{self, META_FOLDER};
use crate::index;
use crate::out;
use crate::report::{self, Outcome, ReportFlags, EXIT_OK, EXIT_WARNINGS};
use anyhow::Result;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const DEFAULT_FIELDS: &[&str] = &["title", "playlist", "video_id", "transcript"];
static TOKEN_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\w+").unwrap());

fn token_weight(field: &str) -> i64 {
    match field {
        "video_id" => 50,
        "title" => 14,
        "playlist" => 10,
        "transcript" => 2,
        _ => 1,
    }
}

fn phrase_weight(field: &str) -> i64 {
    match field {
        "video_id" => 200,
        "title" => 80,
        "playlist" => 60,
        "transcript" => 30,
        _ => 20,
    }
}

const DESCRIPTION: &str = "Search across the metadata and text of every transcript in a channel output folder. Results are ranked with phrase/token weights per field (video_id highest, transcript lowest) and can optionally be exported to a folder and/or zipped.";

const EPILOG: &str = "Examples:
  transcriptex search \"output/My Channel\" \"inteligencia artificial\"
  transcriptex search \"output/My Channel\" \"quijote\" --fields title,transcript --match-all
  transcriptex search \"output/My Channel\" \"cervantes\" --export-top 10 --export-dir ./results
  transcriptex search \"output/My Channel\" \"regex.*pattern\" --regex --top 5

Exit codes:
  0  at least one match found
  1  fatal error
  2  zero matches";

#[derive(Debug, clap::Args)]
#[command(about = "Search transcripts by keyword, phrase, regex, or video ID.", long_about = DESCRIPTION, after_help = EPILOG)]
pub struct SearchArgs {
    /// Path to channel output folder (e.g. output/My Channel).
    pub channel_dir: String,
    /// Search query — keyword, phrase, regex (with --regex), or exact video ID.
    pub query: String,
    /// Comma-separated fields to search across. Available: title, playlist, video_id, transcript (default: title,playlist,video_id,transcript).
    #[arg(long, default_value = "title,playlist,video_id,transcript")]
    pub fields: String,
    /// Comma-separated status filter. Available: ok, existing, no_subtitles, no_text, failed. Empty = all statuses.
    #[arg(long, default_value = "")]
    pub status: String,
    /// Maximum results shown on the console (default: 25).
    #[arg(long, default_value_t = 25, allow_negative_numbers = true)]
    pub top: i64,
    /// Require every query token to match (AND logic, default: OR).
    #[arg(long)]
    pub match_all: bool,
    /// Treat the query as a Python regular expression.
    #[arg(long)]
    pub regex: bool,
    /// Case-sensitive matching (default: case-insensitive).
    #[arg(long)]
    pub case_sensitive: bool,
    /// Character length of transcript match snippets (default: 140).
    #[arg(long, default_value_t = 140, allow_negative_numbers = true)]
    pub snippet_len: i64,
    /// Write a CSV of the top results into _meta/.
    #[arg(long)]
    pub save_csv: bool,
    /// Directory to copy matched transcript files into (default: <channel>/_exports/search_<ts>).
    #[arg(long, default_value = "")]
    pub export_dir: String,
    /// Export the top N results (default: 0 = no export).
    #[arg(long, default_value_t = 0, allow_negative_numbers = true)]
    pub export_top: i64,
    /// Export every result shown on the console.
    #[arg(long)]
    pub export_all: bool,
    /// Export by specific video IDs (comma-separated).
    #[arg(long, default_value = "")]
    pub export_ids: String,
    /// Export by result indices shown on the console (comma-separated, 1-based).
    #[arg(long, default_value = "")]
    pub export_indices: String,
    /// Create a ZIP archive of the exported files.
    #[arg(long)]
    pub zip: bool,
    #[command(flatten)]
    pub report: ReportFlags,
}

#[derive(Debug, Clone, Default)]
pub struct SearchConfig {
    pub channel_dir: PathBuf,
    pub query: String,
    pub fields: Vec<String>,
    pub statuses: Vec<String>,
    pub top: usize,
    pub match_all_tokens: bool,
    pub regex: bool,
    pub case_sensitive: bool,
    pub snippet_len: usize,
    pub save_csv: bool,
    pub export_dir: Option<PathBuf>,
    pub export_top: usize,
    pub export_all: bool,
    pub export_ids: Vec<String>,
    pub export_indices: Vec<usize>,
    pub zip_export: bool,
    pub print_summary: bool,
}

impl SearchConfig {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(channel_dir: &Path, query: &str) -> Self {
        Self {
            channel_dir: channel_dir.to_path_buf(),
            query: query.to_string(),
            top: 25,
            snippet_len: 140,
            ..Default::default()
        }
    }
}

pub fn parse_comma_int_list(value: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for item in fsutil::normalize_list_arg(value) {
        if let Ok(n) = item.parse::<i64>() {
            if n > 0 && !out.contains(&(n as usize)) {
                out.push(n as usize);
            }
        }
    }
    out
}

pub fn execute(args: &SearchArgs) -> Result<Outcome> {
    let config = SearchConfig {
        channel_dir: PathBuf::from(&args.channel_dir),
        query: args.query.clone(),
        fields: fsutil::normalize_list_arg(&args.fields),
        statuses: fsutil::normalize_list_arg(&args.status),
        top: args.top.max(1) as usize,
        match_all_tokens: args.match_all,
        regex: args.regex,
        case_sensitive: args.case_sensitive,
        snippet_len: args.snippet_len.max(60) as usize,
        save_csv: args.save_csv,
        export_dir: if args.export_dir.is_empty() { None } else { Some(fsutil::resolve(Path::new(&args.export_dir))) },
        export_top: args.export_top.max(0) as usize,
        export_all: args.export_all,
        export_ids: fsutil::normalize_list_arg(&args.export_ids),
        export_indices: parse_comma_int_list(&args.export_indices),
        zip_export: args.zip,
        print_summary: args.report.print_summary(),
    };
    let report = search_channel_output(&config)?;
    let total = report["total_matches"].as_u64().unwrap_or(0);
    Ok(Outcome::new(report, if total > 0 { EXIT_OK } else { EXIT_WARNINGS }))
}

/// `str.casefold()` de Python (plegado Unicode completo: `ß` → `ss`).
pub fn casefold(text: &str) -> String {
    caseless::default_case_fold_str(text)
}

enum Matcher {
    Regex(fancy_regex::Regex),
    Plain { tokens: Vec<String>, phrase: String },
}

fn build_matcher(query: &str, regex: bool, case_sensitive: bool) -> Result<Matcher> {
    if regex {
        let pattern = if case_sensitive { query.to_string() } else { format!("(?i){query}") };
        let compiled = fancy_regex::Regex::new(&pattern).map_err(|e| report::error("error", e.to_string()))?;
        return Ok(Matcher::Regex(compiled));
    }
    let source = if case_sensitive { query.to_string() } else { casefold(query) };
    let mut tokens: Vec<String> = Vec::new();
    for m in TOKEN_RE.find_iter(&source) {
        if !tokens.iter().any(|t| t == m.as_str()) {
            tokens.push(m.as_str().to_string());
        }
    }
    let phrase = query.trim();
    Ok(Matcher::Plain { tokens, phrase: if case_sensitive { phrase.to_string() } else { casefold(phrase) } })
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub score: i64,
    pub video_id: String,
    pub title: String,
    pub status: String,
    pub playlist: String,
    pub transcript_path: Option<PathBuf>,
    pub url: String,
    pub snippet: String,
    pub matched_fields: Vec<String>,
    pub match_count: i64,
    pub has_transcript: bool,
}

struct Score {
    matched: bool,
    score: i64,
    match_count: i64,
    fields: BTreeSet<String>,
}

fn regex_count(re: &fancy_regex::Regex, text: &str) -> usize {
    re.find_iter(text).filter(|m| m.is_ok()).count()
}

fn score_row(values: &HashMap<&str, &str>, fields: &[String], matcher: &Matcher, match_all: bool, case_sensitive: bool) -> Score {
    let mut s = Score { matched: false, score: 0, match_count: 0, fields: BTreeSet::new() };
    match matcher {
        Matcher::Regex(re) => {
            for field in fields {
                let text = values.get(field.as_str()).copied().unwrap_or("");
                if text.is_empty() {
                    continue;
                }
                let count = regex_count(re, text) as i64;
                if count <= 0 {
                    continue;
                }
                s.fields.insert(field.clone());
                s.match_count += count;
                s.score += phrase_weight(field) * count.min(3);
            }
        }
        Matcher::Plain { tokens, phrase } => {
            let mut found: HashSet<&str> = HashSet::new();
            for field in fields {
                let raw = values.get(field.as_str()).copied().unwrap_or("");
                if raw.is_empty() {
                    continue;
                }
                let text = if case_sensitive { raw.to_string() } else { casefold(raw) };
                if !phrase.is_empty() {
                    let hits = text.matches(phrase.as_str()).count() as i64;
                    if hits > 0 {
                        s.fields.insert(field.clone());
                        s.match_count += hits;
                        s.score += phrase_weight(field) * hits.min(3);
                    }
                }
                let mut token_hits = 0i64;
                for token in tokens {
                    let count = text.matches(token.as_str()).count() as i64;
                    if count > 0 {
                        token_hits += count;
                        found.insert(token.as_str());
                    }
                }
                if token_hits > 0 {
                    s.fields.insert(field.clone());
                    s.match_count += token_hits;
                    s.score += token_weight(field) * token_hits.min(10);
                }
                if field == "video_id" && !phrase.is_empty() && &text == phrase {
                    s.score += 200;
                }
            }
            if match_all && !tokens.is_empty() && tokens.iter().any(|t| !found.contains(t.as_str())) {
                return Score { matched: false, score: 0, match_count: 0, fields: BTreeSet::new() };
            }
            if !tokens.is_empty() && tokens.iter().all(|t| found.contains(t.as_str())) {
                s.score += 20;
            }
        }
    }
    s.matched = !s.fields.is_empty();
    s
}

fn char_index(text: &str, byte: usize) -> usize {
    text[..byte].chars().count()
}

fn build_snippet(text: &str, matcher: &Matcher, snippet_len: usize, case_sensitive: bool) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut index: Option<usize> = None;
    let mut qlen = 0usize;
    match matcher {
        Matcher::Regex(re) => {
            if let Ok(Some(m)) = re.find(text) {
                index = Some(char_index(text, m.start()));
                qlen = m.as_str().chars().count().max(1);
            }
        }
        Matcher::Plain { tokens, phrase } => {
            let probe = if case_sensitive { text.to_string() } else { casefold(text) };
            if !phrase.is_empty() {
                if let Some(b) = probe.find(phrase.as_str()) {
                    index = Some(char_index(&probe, b));
                }
                qlen = phrase.chars().count();
            }
            if index.is_none() {
                for token in tokens {
                    if let Some(b) = probe.find(token.as_str()) {
                        index = Some(char_index(&probe, b));
                        qlen = token.chars().count();
                        break;
                    }
                }
            }
        }
    }
    let index = index.unwrap_or(0);
    let chars: Vec<char> = text.chars().collect();
    let half = 20.max(snippet_len / 2);
    let start = index.saturating_sub(half).min(chars.len());
    let end = chars.len().min(index + qlen + half);
    let slice: String = if start < end { chars[start..end].iter().collect() } else { String::new() };
    let mut snippet = slice.split_whitespace().collect::<Vec<_>>().join(" ");
    if start > 0 {
        snippet = format!("...{snippet}");
    }
    if end < chars.len() {
        snippet.push_str("...");
    }
    snippet
}

fn normalize_fields(fields: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in fields {
        let name = f.trim().to_lowercase();
        if DEFAULT_FIELDS.contains(&name.as_str()) && !out.contains(&name) {
            out.push(name);
        }
    }
    if out.is_empty() {
        DEFAULT_FIELDS.iter().map(|s| s.to_string()).collect()
    } else {
        out
    }
}

pub fn search_channel_output(config: &SearchConfig) -> Result<Value> {
    let channel_dir = fsutil::resolve(&config.channel_dir);
    let meta_dir = channel_dir.join(META_FOLDER);
    let index_path = meta_dir.join(index::VIDEO_INDEX_FILE);
    if !index_path.exists() {
        return Err(report::error("FileNotFoundError", format!("Missing file: {}", index_path.display())));
    }
    let query = config.query.trim().to_string();
    if query.is_empty() {
        return Err(report::value_error("query is required"));
    }
    let fields = normalize_fields(&config.fields);
    let statuses: BTreeSet<String> =
        config.statuses.iter().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
    let rows = index::read_rows(&index_path)?;
    let file_by_id = fsutil::discover_transcripts(&channel_dir);
    let matcher = build_matcher(&query, config.regex, config.case_sensitive)?;
    let mut results: Vec<SearchResult> = Vec::new();

    for row in &rows {
        let status = row.get("status").trim().to_lowercase();
        if !statuses.is_empty() && !statuses.contains(&status) {
            continue;
        }
        let video_id = row.get("video_id").trim();
        let title = row.get("title").trim();
        let playlist = row.get("assigned_playlist_title").trim();
        let url = row.get("url").trim();
        let raw_path = row.get("transcript_path").trim();
        let mut transcript_path: Option<PathBuf> = None;
        if !raw_path.is_empty() {
            let candidate = channel_dir.join(raw_path);
            if candidate.exists() {
                transcript_path = Some(candidate);
            }
        }
        if transcript_path.is_none() && !video_id.is_empty() {
            transcript_path = file_by_id.get(video_id).cloned();
        }
        let has_transcript = transcript_path.as_ref().is_some_and(|p| p.exists());
        let mut transcript_text = String::new();
        if fields.iter().any(|f| f == "transcript") && has_transcript {
            if let Ok(bytes) = std::fs::read(transcript_path.as_ref().unwrap()) {
                transcript_text = String::from_utf8_lossy(&bytes).into_owned();
            }
        }
        let values: HashMap<&str, &str> =
            [("video_id", video_id), ("title", title), ("playlist", playlist), ("transcript", transcript_text.as_str())]
                .into_iter()
                .collect();
        let score = score_row(&values, &fields, &matcher, config.match_all_tokens, config.case_sensitive);
        if !score.matched {
            continue;
        }
        results.push(SearchResult {
            score: score.score,
            video_id: video_id.to_string(),
            title: title.to_string(),
            status,
            playlist: playlist.to_string(),
            transcript_path: if has_transcript { transcript_path } else { None },
            url: url.to_string(),
            snippet: build_snippet(&transcript_text, &matcher, config.snippet_len.max(60), config.case_sensitive),
            matched_fields: score.fields.into_iter().collect(),
            match_count: score.match_count,
            has_transcript,
        });
    }

    results.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(b.has_transcript.cmp(&a.has_transcript))
            .then(a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            .then(a.video_id.cmp(&b.video_id))
    });
    let top_results: Vec<SearchResult> = results.iter().take(config.top.max(1)).cloned().collect();

    let export = export_selected(config, &top_results, &channel_dir)?;
    let mut csv_path = String::new();
    if config.save_csv {
        csv_path = write_results_csv(&meta_dir, &top_results, &channel_dir)?.display().to_string();
    }
    if config.print_summary {
        print_results(&query, &fields, &statuses, results.len(), &top_results, &csv_path, &export);
    }
    Ok(json!({
        "generated_at": fsutil::now_utc_iso(),
        "channel_dir": channel_dir.display().to_string(),
        "query": query,
        "fields": fields,
        "statuses": statuses.into_iter().collect::<Vec<_>>(),
        "total_matches": results.len(),
        "returned_results": top_results.len(),
        "csv_path": csv_path,
        "exported_count": export.exported,
        "export_skipped_count": export.skipped,
        "export_dir": export.dir,
        "zip_path": export.zip,
    }))
}

fn rel(path: Option<&PathBuf>, base: &Path) -> String {
    path.map(|p| fsutil::relative_path(p, base)).unwrap_or_default()
}

fn write_results_csv(meta_dir: &Path, results: &[SearchResult], channel_dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(meta_dir)?;
    let path = meta_dir.join(format!("search_results_{}.csv", fsutil::now_utc_iso_filename()));
    let rows: Vec<Vec<String>> = results
        .iter()
        .enumerate()
        .map(|(i, r)| {
            vec![(i + 1).to_string(), r.score.to_string(), r.video_id.clone(), r.title.clone(), r.status.clone(),
                 r.playlist.clone(), r.url.clone(), rel(r.transcript_path.as_ref(), channel_dir), r.matched_fields.join("|"),
                 r.match_count.to_string(), r.snippet.clone()]
        })
        .collect();
    index::write_csv(&path, &["rank", "score", "video_id", "title", "status", "playlist", "url", "transcript_path",
                              "matched_fields", "match_count", "snippet"], &rows)?;
    Ok(path)
}

#[derive(Default)]
struct ExportReport {
    exported: usize,
    skipped: usize,
    dir: String,
    zip: String,
}

fn select_for_export<'a>(config: &SearchConfig, results: &'a [SearchResult]) -> Vec<&'a SearchResult> {
    if results.is_empty() {
        return vec![];
    }
    if config.export_all {
        return results.iter().collect();
    }
    if !config.export_ids.is_empty() {
        let ids: HashSet<&str> = config.export_ids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        return results.iter().filter(|r| ids.contains(r.video_id.as_str())).collect();
    }
    if !config.export_indices.is_empty() {
        return config.export_indices.iter().filter_map(|i| i.checked_sub(1).and_then(|i| results.get(i))).collect();
    }
    if config.export_top > 0 {
        return results.iter().take(config.export_top).collect();
    }
    vec![]
}

fn export_selected(config: &SearchConfig, results: &[SearchResult], channel_dir: &Path) -> Result<ExportReport> {
    let selection = select_for_export(config, results);
    if selection.is_empty() {
        return Ok(ExportReport::default());
    }
    let target = match &config.export_dir {
        Some(d) => d.clone(),
        None => channel_dir.join("_exports").join(format!("search_{}", fsutil::now_utc_iso_filename())),
    };
    std::fs::create_dir_all(&target)?;
    let target = fsutil::resolve(&target);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut report = ExportReport::default();
    let mut used: HashSet<String> = HashSet::new();
    for (i, r) in selection.iter().enumerate() {
        let Some(src) = r.transcript_path.as_ref().filter(|p| p.exists()) else {
            report.skipped += 1;
            continue;
        };
        let mut name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if used.contains(&name) {
            name = format!("{}_{name}", r.video_id);
        }
        used.insert(name.clone());
        fsutil::copy2(src, &target.join(&name))?;
        report.exported += 1;
        rows.push(vec![(i + 1).to_string(), r.score.to_string(), r.video_id.clone(), r.title.clone(), r.status.clone(),
                       r.playlist.clone(), fsutil::relative_path(src, channel_dir), name, r.url.clone()]);
    }
    index::write_csv(&target.join("export_manifest.csv"),
                     &["rank", "score", "video_id", "title", "status", "playlist", "source_path", "exported_path", "url"], &rows)?;
    let manifest = json!({
        "query": config.query,
        "generated_at": fsutil::now_utc_iso(),
        "exported_count": report.exported,
        "skipped_count": report.skipped,
        "source_channel_dir": channel_dir.display().to_string(),
    });
    crate::util::write_json(&target.join("export_manifest.json"), &manifest)?;
    if config.zip_export && report.exported > 0 {
        report.zip = zip_folder(&target)?.display().to_string();
    }
    report.dir = target.display().to_string();
    Ok(report)
}

fn zip_folder(folder: &Path) -> Result<PathBuf> {
    let zip_path = folder.with_extension("zip");
    let file = std::fs::File::create(&zip_path)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for entry in walkdir::WalkDir::new(folder).sort_by_file_name().into_iter().filter_map(|e| e.ok()) {
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry.path().strip_prefix(folder)?;
        let name = rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join("/");
        zip.start_file(name, options)?;
        zip.write_all(&std::fs::read(entry.path())?)?;
    }
    zip.finish()?;
    Ok(zip_path)
}

fn print_results(query: &str, fields: &[String], statuses: &BTreeSet<String>, total: usize, top: &[SearchResult],
                 csv_path: &str, export: &ExportReport) {
    out!();
    out!("Search summary:");
    out!("  Query: {query}");
    out!("  Fields: {}", fields.join(","));
    if statuses.is_empty() {
        out!("  Status filter: (all)");
    } else {
        out!("  Status filter: {}", statuses.iter().cloned().collect::<Vec<_>>().join(","));
    }
    out!("  Total matches: {total}");
    out!("  Returned results: {}", top.len());
    if !csv_path.is_empty() {
        out!("  CSV: {csv_path}");
    }
    if !top.is_empty() {
        out!();
        out!("Results:");
        for (i, r) in top.iter().enumerate() {
            out!("  {}. [{}] {} | {} | {}", i + 1, r.score, r.video_id, r.status, r.title);
            out!("     playlist: {}", if r.playlist.is_empty() { "(none)" } else { &r.playlist });
            out!("     transcript: {}", if r.has_transcript { "yes" } else { "no" });
            if let Some(p) = &r.transcript_path {
                out!("     path: {}", p.display());
            }
            if !r.snippet.is_empty() {
                out!("     snippet: {}", r.snippet);
            }
        }
    }
    if export.exported > 0 || export.skipped > 0 {
        out!();
        out!("Export summary:");
        out!("  Exported: {}", export.exported);
        out!("  Skipped (without transcript): {}", export.skipped);
        out!("  Export dir: {}", export.dir);
        if !export.zip.is_empty() {
            out!("  Zip: {}", export.zip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Row;

    fn setup() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("_meta")).unwrap();
        std::fs::create_dir_all(root.join("PL")).unwrap();
        let rows = vec![
            Row::from_pairs(&[("video_id", "abc123XYZ_9"), ("title", "Historia de la filosofía"), ("status", "ok"),
                              ("assigned_playlist_title", "Filosofía"), ("transcript_path", "PL/Historia [abc123XYZ_9].txt")]),
            Row::from_pairs(&[("video_id", "def123XYZ_9"), ("title", "Don Quijote capítulo 1"), ("status", "existing")]),
            Row::from_pairs(&[("video_id", "ghi123XYZ_9"), ("title", "Sin texto"), ("status", "no_subtitles")]),
        ];
        index::write_video_index(&root.join("_meta/video_index.csv"), &rows).unwrap();
        std::fs::write(root.join("PL/Historia [abc123XYZ_9].txt"),
                       "Title: Historia\n\n-----\n\nSócrates y Platón hablan de la filosofía griega antigua.\n").unwrap();
        std::fs::write(root.join("Quijote [def123XYZ_9].txt"),
                       "En un lugar de la Mancha vivía un hidalgo caballero andante.\n").unwrap();
        tmp
    }

    #[test]
    fn title_phrase_match() {
        let tmp = setup();
        let report = search_channel_output(&SearchConfig::new(tmp.path(), "don quijote")).unwrap();
        assert_eq!(report["total_matches"], 1);
        assert_eq!(report["statuses"], json!([]));
        assert_eq!(report["fields"], json!(["title", "playlist", "video_id", "transcript"]));
    }

    #[test]
    fn match_all_tokens_with_status_filter() {
        let tmp = setup();
        let mut config = SearchConfig::new(tmp.path(), "hidalgo mancha");
        config.match_all_tokens = true;
        config.statuses = vec!["existing".into()];
        let report = search_channel_output(&config).unwrap();
        assert_eq!(report["total_matches"], 1);
        config.query = "hidalgo platón".into();
        assert_eq!(search_channel_output(&config).unwrap()["total_matches"], 0);
        config.statuses = vec!["ok".into()];
        config.query = "hidalgo".into();
        assert_eq!(search_channel_output(&config).unwrap()["total_matches"], 0);
    }

    #[test]
    fn export_top_creates_files_and_manifests() {
        let tmp = setup();
        let mut config = SearchConfig::new(tmp.path(), "filosofía");
        config.export_top = 1;
        config.zip_export = true;
        config.save_csv = true;
        let report = search_channel_output(&config).unwrap();
        assert_eq!(report["exported_count"], 1);
        let dir = PathBuf::from(report["export_dir"].as_str().unwrap());
        assert!(dir.starts_with(fsutil::resolve(tmp.path()).join("_exports")));
        assert!(dir.join("Historia [abc123XYZ_9].txt").exists());
        assert!(dir.join("export_manifest.csv").exists());
        assert!(dir.join("export_manifest.json").exists());
        assert!(Path::new(report["zip_path"].as_str().unwrap()).exists());
        assert!(Path::new(report["csv_path"].as_str().unwrap()).exists());
    }

    #[test]
    fn accent_token_and_casefold() {
        let tmp = setup();
        let report = search_channel_output(&SearchConfig::new(tmp.path(), "FILOSOFÍA")).unwrap();
        assert_eq!(report["total_matches"], 1);
        assert_eq!(casefold("Straße"), "strasse");
    }

    #[test]
    fn regex_and_errors() {
        let tmp = setup();
        let mut config = SearchConfig::new(tmp.path(), r"cap[ií]tulo\s+\d");
        config.regex = true;
        assert_eq!(search_channel_output(&config).unwrap()["total_matches"], 1);
        config.query = "(".into();
        let err = search_channel_output(&config).unwrap_err();
        assert_eq!(report::error_type(&err), "error");
        let err = search_channel_output(&SearchConfig::new(tmp.path(), "  ")).unwrap_err();
        assert_eq!(report::error_type(&err), "ValueError");
        let missing = tempfile::tempdir().unwrap();
        let err = search_channel_output(&SearchConfig::new(missing.path(), "x")).unwrap_err();
        assert_eq!(report::error_type(&err), "FileNotFoundError");
    }

    #[test]
    fn snippet_and_int_list() {
        let m = build_matcher("lugar", false, false).unwrap();
        let text = format!("{}En un lugar de la Mancha{}", "x ".repeat(100), " y".repeat(100));
        let snip = build_snippet(&text, &m, 60, false);
        assert!(snip.starts_with("...") && snip.ends_with("...") && snip.contains("lugar"));
        assert_eq!(parse_comma_int_list("3, x, 0, -1, 3, 1"), vec![3, 1]);
    }
}
