//! `transcribe` — archivos locales o URLs; subtítulos primero, ASR local de respaldo.
use crate::asr::{AsrEngine, TranscribeOptions};
use crate::report::{value_error, Outcome, ReportFlags, EXIT_FATAL, EXIT_OK, EXIT_WARNINGS};
use crate::subtitles::{parse_subtitle_segments, select_subtitle_track};
use crate::util::{format_timestamp, is_url, write_atomic};
use crate::ytdlp::{self, YtOptions};
use crate::{audio, info, out};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

const EPILOG: &str = "Examples:
  transcriptex transcribe video.mp4
  transcriptex transcribe audio.mp3 --format srt --language es
  transcriptex transcribe \"https://www.youtube.com/watch?v=VIDEO_ID\" --format json --json
  transcriptex transcribe a.mp4 b.mp3 c.wav -o ./transcripts
  transcriptex transcribe \"https://www.youtube.com/watch?v=ID\" --source subtitles

Notes:
  URLs prefer existing subtitles (--source auto); --source subtitles never runs ASR;
  --source asr forces local recognition. Several inputs reuse one loaded model.
  --batch-size and --compute-type are accepted for compatibility (whisper.cpp decodes sequentially).

Exit codes:
  0  every input transcribed
  1  fatal error (single input failed, bad arguments)
  2  several inputs and at least one failed";

#[derive(Debug, clap::Args)]
#[command(about = "Transcribe media files or video URLs (subtitles first, local ASR fallback).", after_help = EPILOG)]
pub struct TranscribeArgs {
    /// One or more local media files or video URLs; reuses one ASR model.
    #[arg(required = true)]
    pub input_path: Vec<String>,
    /// Output directory. Default: same folder as a local input file, or the current directory for a URL.
    #[arg(short, long, default_value = "", env = "TRANSCRIPTEX_TRANSCRIBE_OUTPUT")]
    pub output: String,
    /// Output format: txt = clean plain text; srt / vtt = subtitles; json = segment data.
    #[arg(long, default_value = "txt", value_parser = ["txt", "srt", "vtt", "json"])]
    pub format: String,
    /// Whisper model: tiny, base, small, medium, large-v2, large-v3, large-v3-turbo (or *-q5_0 variants, or a .bin path).
    #[arg(long, default_value = "large-v3-turbo", env = "TRANSCRIPTEX_MODEL")]
    pub model: String,
    /// Inference device (auto uses the compiled GPU backend if available).
    #[arg(long, default_value = "auto", value_parser = ["auto", "cuda", "cpu"], env = "TRANSCRIPTEX_DEVICE")]
    pub device: String,
    /// Accepted for compatibility (whisper.cpp picks the precision from the model file).
    #[arg(long, default_value = "auto")]
    pub compute_type: String,
    /// Language code, e.g. 'es' or 'en' (default: auto-detect).
    #[arg(long, default_value = "", env = "TRANSCRIPTEX_LANGUAGE")]
    pub language: String,
    /// Beam search size (default: 1).
    #[arg(long, default_value_t = 1, env = "TRANSCRIPTEX_BEAM_SIZE")]
    pub beam_size: i64,
    /// Enable verbose output.
    #[arg(long)]
    pub verbose: bool,
    /// Path to a cookies.txt file (Netscape format). Default: stored cookies from 'transcriptex cookies'.
    #[arg(long, default_value = "", env = "TRANSCRIPTEX_COOKIES")]
    pub cookies: String,
    /// URL source: auto prefers existing subtitles, subtitles never runs ASR, asr forces recognition.
    #[arg(long, default_value = "auto", value_parser = ["auto", "subtitles", "asr"])]
    pub source: String,
    /// Subtitle language preferences, comma-separated (default: --language or es,en).
    #[arg(long, default_value = "")]
    pub lang_priority: String,
    /// Accepted for compatibility; must be nonnegative.
    #[arg(long, default_value_t = 0, allow_negative_numbers = true)]
    pub batch_size: i64,
    /// Disable silence filtering (VAD).
    #[arg(long)]
    pub no_vad: bool,
    #[command(flatten)]
    pub report: ReportFlags,
}

pub fn resolve_cookies(explicit: &str) -> String {
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        return explicit.to_string();
    }
    crate::cmd_cookies::stored_cookies_file()
}

/// ID de YouTube de una URL (v=, /shorts/, /embed/, /live/, youtu.be).
pub fn youtube_id(url: &str) -> String {
    let valid = |s: &str| s.len() == 11 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if let Ok(parsed) = url::Url::parse(url) {
        if let Some((_, v)) = parsed.query_pairs().find(|(k, _)| k == "v") {
            if valid(v.trim()) {
                return v.trim().to_string();
            }
        }
        let parts: Vec<&str> = parsed.path().split('/').filter(|p| !p.is_empty()).collect();
        if let Some(last) = parts.last() {
            if valid(last) {
                return last.to_string();
            }
        }
    }
    String::new()
}

pub fn execute(args: &TranscribeArgs) -> Result<Outcome> {
    if args.batch_size < 0 {
        return Err(value_error("--batch-size must be nonnegative"));
    }
    let mut seen = HashSet::new();
    let inputs: Vec<&String> = args.input_path.iter().filter(|i| seen.insert(i.as_str())).collect();
    let mut engine = AsrEngine::new(&args.model, &args.device, args.report.quiet && !args.verbose, args.verbose);
    let cookies = resolve_cookies(&args.cookies);
    let mut used: HashSet<(PathBuf, String)> = HashSet::new();
    let mut results = Vec::new();
    for input in &inputs {
        let url = is_url(input);
        let output_dir = if !args.output.is_empty() {
            absolute(Path::new(&args.output))
        } else if url {
            std::env::current_dir()?
        } else {
            absolute(Path::new(input.as_str())).parent().map(Path::to_path_buf).unwrap_or_default()
        };
        let mut stem = String::new();
        if !url {
            stem = Path::new(input.as_str()).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            if used.contains(&(output_dir.clone(), stem.clone())) {
                stem = format!("{stem}-{}", &crate::util::short_hash(&absolute(Path::new(input.as_str())).display().to_string())[..8]);
            }
            used.insert((output_dir.clone(), stem.clone()));
        }
        let result = match transcribe_one(args, input, &output_dir, &stem, &cookies, &mut engine) {
            Ok(v) => v,
            Err(err) => {
                info!("Failed: {input}: {err:#}");
                json!({"success": false, "input": input, "error": format!("{err:#}"),
                       "error_type": crate::report::error_type(&err)})
            }
        };
        results.push(result);
        if crate::report::interrupted() {
            return Err(crate::report::interrupted_error());
        }
    }
    let failures = results.iter().filter(|r| r["success"] != Value::Bool(true)).count();
    if results.len() == 1 {
        let code = if failures > 0 { EXIT_FATAL } else { EXIT_OK };
        Ok(Outcome::new(results.remove(0), code))
    } else {
        let code = if failures > 0 { EXIT_WARNINGS } else { EXIT_OK };
        Ok(Outcome::new(json!({"results": results, "processed_ok": results.len() - failures, "failed": failures}), code))
    }
}

fn absolute(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| std::env::current_dir().unwrap_or_default().join(path))
}

struct Seg {
    start: f64,
    end: f64,
    text: String,
}

fn transcribe_one(args: &TranscribeArgs, input: &str, output_dir: &Path, stem: &str, cookies: &str,
                  engine: &mut AsrEngine) -> Result<Value> {
    let started = Instant::now();
    let url = is_url(input);
    if args.source == "subtitles" && !url {
        return Err(value_error("--source subtitles requires a video URL"));
    }
    if !url && !Path::new(input).is_file() {
        return Ok(json!({"success": false, "error": "File not found", "input": input}));
    }
    std::fs::create_dir_all(output_dir)?;
    let quiet = args.report.quiet;
    let yt = YtOptions {
        cookies: cookies.to_string(),
        verbose: args.verbose,
        quiet: quiet || args.report.json,
        youtube: !crate::tiktok::client::is_tiktok_url(input),
        ..Default::default()
    };
    let mut segments: Option<Vec<Seg>> = None;
    let (mut language, mut source, mut duration) = (String::new(), String::new(), Value::Null);
    let mut subtitle_error = String::new();
    let (mut download_s, mut recognition_s) = (0.0, 0.0);
    if url && args.source != "asr" {
        match try_subtitles(args, input, &yt) {
            Ok((segs, lang, src, dur)) => {
                segments = Some(segs);
                language = lang;
                source = src;
                duration = dur;
            }
            Err(err) => {
                if args.source == "subtitles" {
                    return Err(err);
                }
                subtitle_error = format!("{err:#}");
                if !quiet {
                    info!("  [INFO] Subtitles unavailable ({subtitle_error}); using local ASR.");
                }
            }
        }
    }
    let segments = match segments {
        Some(s) => s,
        None => {
            let tmp = tempfile::Builder::new().prefix("transcriptex-").tempdir()?;
            let audio_path = if url {
                let t = Instant::now();
                ytdlp::download(input, &yt, "bestaudio[ext=m4a]/bestaudio[ext=webm]/bestaudio/best",
                                &tmp.path().join("audio.%(ext)s"), &[])?;
                download_s = t.elapsed().as_secs_f64();
                std::fs::read_dir(tmp.path())?
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| p.file_stem().map(|s| s == "audio").unwrap_or(false)
                        && !p.extension().map(|e| e == "part").unwrap_or(false))
                    .with_context(|| format!("No audio file found in {} after download", tmp.path().display()))?
            } else {
                PathBuf::from(input)
            };
            let t = Instant::now();
            let samples = audio::load_16k_mono(&audio_path, quiet)?;
            let opts = TranscribeOptions {
                language: Some(args.language.clone()).filter(|l| !l.is_empty()),
                beam_size: args.beam_size.max(1) as usize,
                vad: !args.no_vad,
                ..Default::default()
            };
            let result = engine.transcribe(&samples, &opts)?;
            recognition_s = t.elapsed().as_secs_f64();
            language = result.language;
            duration = json!(result.duration);
            source = "asr".into();
            result.segments.into_iter().map(|s| Seg { start: s.start, end: s.end, text: s.text }).collect()
        }
    };
    let base = if !stem.is_empty() {
        stem.to_string()
    } else if !url {
        Path::new(input).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
    } else {
        let id = youtube_id(input);
        format!("transcript_{}", if id.is_empty() { crate::util::short_hash(input) } else { id })
    };
    let out_file = output_dir.join(format!("{base}.{}", args.format));
    write_atomic(&out_file, render(&segments, &args.format).as_bytes())?;
    if args.report.print_summary() {
        out!("  Saved: {} ({source}, {language}, {} segments)", out_file.display(), segments.len());
    }
    Ok(json!({
        "success": true, "input": input, "output_file": out_file.display().to_string(),
        "language": language, "source": source, "segments": segments.len(),
        "duration_seconds": duration, "batch_size": if source == "asr" { 1 } else { 0 },
        "device": if source == "asr" { Value::String(engine.device.clone()) } else { Value::Null },
        "timing": {"download_s": download_s, "recognition_with_load_s": recognition_s,
                   "total_s": started.elapsed().as_secs_f64()},
        "subtitle_fallback_reason": subtitle_error,
    }))
}

fn try_subtitles(args: &TranscribeArgs, url: &str, yt: &YtOptions) -> Result<(Vec<Seg>, String, String, Value)> {
    let info = ytdlp::extract_info(url, yt, false, false)?;
    let mut prefs: Vec<String> = args.lang_priority.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    if prefs.is_empty() {
        prefs = if args.language.is_empty() { vec!["es".into(), "en".into()] } else { vec![args.language.clone()] };
    }
    let track = select_subtitle_track(&info, &prefs).ok_or_else(|| value_error("No subtitle tracks available"))?;
    let data = crate::net::client()?
        .get(&track.url)
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36")
        .send()?
        .error_for_status()?
        .bytes()?;
    let segments = parse_subtitle_segments(&data, &track.ext)?
        .into_iter()
        .map(|s| Seg { start: s.start, end: s.end, text: s.text })
        .collect();
    Ok((segments, track.language, track.source, info.get("duration").cloned().unwrap_or(Value::Null)))
}

fn render(segments: &[Seg], format: &str) -> String {
    match format {
        "srt" => segments
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}\n{} --> {}\n{}\n\n", i + 1, format_timestamp(s.start, ','), format_timestamp(s.end, ','), s.text.trim()))
            .collect(),
        "vtt" => std::iter::once("WEBVTT\n\n".to_string())
            .chain(segments.iter().map(|s| format!("{} --> {}\n{}\n\n", format_timestamp(s.start, '.'), format_timestamp(s.end, '.'), s.text.trim())))
            .collect(),
        "json" => {
            let data: Vec<Value> = segments.iter().map(|s| json!({"start": s.start, "end": s.end, "text": s.text.trim()})).collect();
            serde_json::to_string_pretty(&data).unwrap()
        }
        _ => {
            let mut paragraphs: Vec<Vec<&str>> = vec![vec![]];
            let mut prev_end: Option<f64> = None;
            for s in segments {
                let text = s.text.trim();
                if text.is_empty() {
                    continue;
                }
                if let Some(prev) = prev_end {
                    if s.start - prev >= 3.0 {
                        paragraphs.push(vec![]);
                    }
                }
                paragraphs.last_mut().unwrap().push(text);
                prev_end = Some(s.end);
            }
            let body: Vec<String> = paragraphs.iter().filter(|p| !p.is_empty()).map(|p| p.join(" ")).collect();
            format!("{}\n", body.join("\n\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segs() -> Vec<Seg> {
        vec![Seg { start: 0.0, end: 1.0, text: " Hola ".into() }, Seg { start: 1.2, end: 2.0, text: "mundo".into() },
             Seg { start: 6.0, end: 7.0, text: "otro".into() }]
    }

    #[test]
    fn writers() {
        assert_eq!(render(&segs(), "txt"), "Hola mundo\n\notro\n");
        assert!(render(&segs(), "srt").starts_with("1\n00:00:00,000 --> 00:00:01,000\nHola\n\n2\n"));
        assert!(render(&segs(), "vtt").starts_with("WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHola\n\n"));
        assert!(render(&segs(), "json").contains("\"text\": \"Hola\""));
        assert_eq!(format_timestamp(59.9996, ','), "00:01:00,000");
        assert_eq!(format_timestamp(3599.9996, '.'), "01:00:00.000");
    }

    #[test]
    fn ids() {
        assert_eq!(youtube_id("https://www.youtube.com/watch?v=abc123XYZ_9"), "abc123XYZ_9");
        assert_eq!(youtube_id("https://www.youtube.com/shorts/abc123XYZ_9"), "abc123XYZ_9");
        assert_eq!(youtube_id("https://example.com/x"), "");
    }
}
