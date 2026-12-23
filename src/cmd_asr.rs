//! `asr` — transcribe con Whisper local los videos `no_subtitles` de un canal (port de `asr.py`).
//!
//! Tubería productor/consumidor: N hilos descargan audio (yt-dlp) en una cola acotada mientras
//! el hilo principal transcribe con whisper.cpp. `video_index.csv` se reescribe tras cada video
//! (seguro ante caídas y reanudable).
use crate::cmd_run::{resolve_cookies, COOKIES_HELP};
use crate::fsutil::{self, print_inline, take_chars, META_FOLDER, UNGROUPED_FOLDER};
use crate::index::{self, Row};
use crate::report::{self, Outcome, ReportFlags, EXIT_OK, EXIT_WARNINGS};
use crate::ytdlp::{self, YtOptions};
use crate::{asr, audio, out, tools};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const SOURCE_ASR: &str = "asr";
pub const RATE_LIMIT_MAX_BACKOFF: f64 = 900.0;
const NO_JS_RUNTIME: &str = "No JavaScript runtime (node, deno, or bun) found on PATH. YouTube audio downloads require Node.js (or Deno) since yt-dlp 2025.11. Install Node.js from https://nodejs.org/ and re-run.";

const DESCRIPTION: &str = "Read _meta/video_index.csv, download audio for every video with status='no_subtitles' (or 'failed' with --include-failed), transcribe them locally with Whisper (whisper.cpp), and write .txt files. The CSV is updated incrementally after each video (crash-safe and resumable). Re-running the same command skips completed transcripts automatically. Writes _meta/asr_progress.json during long batches.";

const EPILOG: &str = "Examples:
  transcriptex asr \"output/My Channel\" --device cuda --language es
  transcriptex asr \"output/My Channel\" --download-workers 3   # prefetch while GPU works
  transcriptex asr \"output/My Channel\" --batch-size 16        # accepted for compatibility
  transcriptex asr \"output/My Channel\" --include-failed --cookies cookies.txt

Speed & rate limits:
  - GPU inference (whisper.cpp) + compressed audio (no WAV) = much faster.
  - Public videos download WITHOUT cookies on purpose: account cookies
    make YouTube rate-limit/ban far more aggressively. Use --cookies or
    --include-failed only for private/members content.
  - On rate limit the run backs off, then stops cleanly. Re-run the same
    command later to resume (already-done videos are skipped).

Exit codes:
  0  every targeted video processed successfully
  1  fatal error (no _meta/video_index.csv found)
  2  one or more videos failed, or run stopped/interrupted (progress saved)";

#[derive(Debug, clap::Args)]
#[command(about = "Transcribe 'no_subtitles' videos locally with Whisper (GPU).", long_about = DESCRIPTION, after_help = EPILOG)]
pub struct AsrArgs {
    /// Path to channel output folder (e.g. output/My Channel). Must contain _meta/video_index.csv.
    pub channel_dir: String,
    /// Whisper model name. Available: tiny, base, small, medium, large-v2, large-v3, large-v3-turbo (default: large-v3-turbo). Larger = better quality, slower. Quantized whisper.cpp variants (e.g. large-v3-turbo-q5_0) or a path to a ggml .bin also work.
    #[arg(long, default_value = "large-v3-turbo", env = "TRANSCRIPTEX_MODEL")]
    pub model: String,
    /// Inference device (default: cuda). Falls back to cpu if no GPU backend is available.
    #[arg(long, default_value = "cuda", value_parser = ["auto", "cuda", "cpu"], env = "TRANSCRIPTEX_DEVICE")]
    pub device: String,
    /// Model quantization (default: float16). Accepted for compatibility; whisper.cpp picks the precision from the model file (use a -q5_0/-q8_0 model to save memory).
    #[arg(long, default_value = "float16", value_parser = ["float16", "int8_float16", "int8", "float32"])]
    pub compute_type: String,
    /// Language code for transcription (default: es). Use '' for auto-detect.
    #[arg(long, default_value = "es", env = "TRANSCRIPTEX_LANGUAGE")]
    pub language: String,
    /// Beam search size. 1 (default) is fastest and works great with large-v3-turbo; raise to 5 only if you need max quality.
    #[arg(long, default_value_t = 1, allow_negative_numbers = true, env = "TRANSCRIPTEX_BEAM_SIZE")]
    pub beam_size: i64,
    /// Batched-inference chunk size (default: 16). Accepted for compatibility; whisper.cpp transcribes sequentially.
    #[arg(long, default_value_t = 16, allow_negative_numbers = true)]
    pub batch_size: i64,
    /// Re-transcribe even if a transcript file already exists.
    #[arg(long)]
    pub force: bool,
    /// Max number of videos to process (default: 0 = no limit).
    #[arg(long, default_value_t = 0, allow_negative_numbers = true)]
    pub limit: i64,
    /// Seconds to wait between videos. Small values keep it fast; raise to 5-10 only if you hit rate limits (default: 2).
    #[arg(long, default_value_t = 2.0, allow_negative_numbers = true)]
    pub sleep: f64,
    /// Base backoff (seconds) when YouTube rate-limits the session. Doubles on each retry, then the run aborts cleanly so you can resume later (default: 60).
    #[arg(long, default_value_t = 60.0, allow_negative_numbers = true)]
    pub rate_limit_wait: f64,
    /// Backoff retries before aborting the run on persistent rate limits (default: 3).
    #[arg(long, default_value_t = 3, allow_negative_numbers = true)]
    pub max_rate_limit_waits: i64,
    /// Parallel download threads prefetching audio into a buffer queue while the GPU transcribes (default: 4). Raise to 6 if GPU still has idle gaps; lower to 2 if YouTube rate-limits.
    #[arg(long, default_value_t = 4, allow_negative_numbers = true)]
    pub download_workers: i64,
    /// Retry attempts per video when transcription fails transiently (default: 2).
    #[arg(long, default_value_t = 2, allow_negative_numbers = true)]
    pub retries: i64,
    /// Also retry videos with status 'failed' (not just 'no_subtitles').
    #[arg(long)]
    pub include_failed: bool,
    /// Enable verbose yt-dlp output during audio download.
    #[arg(long)]
    pub verbose: bool,
    #[arg(long, default_value = "", help = COOKIES_HELP, env = "TRANSCRIPTEX_COOKIES")]
    pub cookies: String,
    #[command(flatten)]
    pub report: ReportFlags,
}

#[derive(Debug, Clone)]
pub struct AsrConfig {
    pub channel_dir: PathBuf,
    pub model: String,
    pub device: String,
    pub compute_type: String,
    pub language: String,
    pub beam_size: usize,
    pub batch_size: usize,
    pub force: bool,
    pub limit: usize,
    pub sleep_seconds: f64,
    pub include_failed: bool,
    pub verbose: bool,
    pub cookies: String,
    pub quiet: bool,
    pub print_summary: bool,
    pub retries: usize,
    pub rate_limit_wait_seconds: f64,
    pub max_rate_limit_waits: usize,
    pub download_workers: usize,
}

impl AsrConfig {
    /// Valores de `AsrConfig` de Python (los de la CLI se pasan siempre explícitos).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(channel_dir: &Path) -> Self {
        Self {
            channel_dir: channel_dir.to_path_buf(),
            model: "large-v3-turbo".into(),
            device: "cuda".into(),
            compute_type: "float16".into(),
            language: "es".into(),
            beam_size: 5,
            batch_size: 8,
            force: false,
            limit: 0,
            sleep_seconds: 2.0,
            include_failed: false,
            verbose: false,
            cookies: String::new(),
            quiet: false,
            print_summary: true,
            retries: 2,
            rate_limit_wait_seconds: 60.0,
            max_rate_limit_waits: 3,
            download_workers: 4,
        }
    }
}

pub fn execute(args: &AsrArgs) -> Result<Outcome> {
    // Cookies solo cuando hacen falta: con cookies de cuenta YouTube limita mucho más rápido.
    let explicit = args.cookies.trim();
    let cookies = if !explicit.is_empty() || args.include_failed { resolve_cookies(explicit) } else { String::new() };
    let config = AsrConfig {
        channel_dir: PathBuf::from(&args.channel_dir),
        model: args.model.clone(),
        device: if args.device == "auto" { "cuda".into() } else { args.device.clone() },
        compute_type: args.compute_type.clone(),
        language: args.language.clone(),
        beam_size: args.beam_size.max(1) as usize,
        batch_size: args.batch_size.max(1) as usize,
        force: args.force,
        limit: args.limit.max(0) as usize,
        sleep_seconds: args.sleep.max(0.0),
        include_failed: args.include_failed,
        verbose: args.verbose,
        cookies,
        quiet: args.report.quiet,
        print_summary: args.report.print_summary(),
        retries: args.retries.max(1) as usize,
        rate_limit_wait_seconds: args.rate_limit_wait.max(10.0),
        max_rate_limit_waits: args.max_rate_limit_waits.max(1) as usize,
        download_workers: args.download_workers.max(1) as usize,
    };
    let mut backend = WhisperBackend::default();
    let report = run_asr(&config, &mut backend, &YtDlpDownloader::default())?;
    let interrupted = report["interrupted"].as_bool().unwrap_or(false);
    let errors = report["errors"].as_u64().unwrap_or(0);
    Ok(Outcome::new(report, if errors > 0 || interrupted { EXIT_WARNINGS } else { EXIT_OK }))
}

// ---------------------------------------------------------------------------
// Backends (inyectables para pruebas)
// ---------------------------------------------------------------------------

/// Motor de transcripción: devuelve `(texto, idioma detectado)`.
pub trait AsrBackend {
    fn load(&mut self, config: &AsrConfig, quiet: bool) -> Result<()>;
    fn transcribe(&mut self, audio: &Path, config: &AsrConfig) -> Result<(String, String)>;
}

/// Descarga el audio de `url` dentro de `tmp` y devuelve la ruta del archivo.
pub trait AudioDownloader: Sync {
    fn download(&self, url: &str, tmp: &Path, config: &AsrConfig) -> Result<PathBuf>;
}

pub fn cuda_available() -> bool {
    asr::gpu_compiled()
}

#[derive(Default)]
pub struct WhisperBackend {
    engine: Option<asr::AsrEngine>,
}

impl AsrBackend for WhisperBackend {
    fn load(&mut self, config: &AsrConfig, quiet: bool) -> Result<()> {
        let mut device = config.device.clone();
        let mut compute = config.compute_type.clone();
        if device == "cuda" && !cuda_available() {
            if !quiet {
                out!("Warning: CUDA not available, falling back to CPU (transcription will be slow)");
            }
            device = "cpu".into();
            compute = "int8".into();
        }
        if !quiet {
            out!("Loading Whisper model '{}' on {device} ({compute})...", config.model);
        }
        let mut engine = asr::AsrEngine::new(&config.model, &device, quiet, config.verbose);
        engine.load()?;
        if !quiet {
            out!("Model loaded (sequential).");
        }
        self.engine = Some(engine);
        Ok(())
    }

    fn transcribe(&mut self, audio_path: &Path, config: &AsrConfig) -> Result<(String, String)> {
        let engine = self.engine.as_mut().ok_or_else(|| anyhow!("model not loaded"))?;
        let samples = audio::load_16k_mono(audio_path, true)?;
        let language = config.language.trim();
        let opts = asr::TranscribeOptions {
            language: if language.is_empty() { None } else { Some(language.to_string()) },
            beam_size: config.beam_size,
            vad: true,
            ..Default::default()
        };
        let output = engine.transcribe(&samples, &opts)?;
        let text = output
            .segments
            .iter()
            .map(|s| s.text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let detected = if output.language.is_empty() { config.language.clone() } else { output.language };
        Ok((text, detected))
    }
}

#[derive(Default)]
pub struct YtDlpDownloader {
    js_checked: std::sync::OnceLock<bool>,
}

const AUDIO_EXTS: &[&str] = &["m4a", "webm", "opus", "mp3", "ogg", "flac", "wav", "mp4"];

pub fn find_audio_file(tmp: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(tmp).ok()?.filter_map(|e| e.ok()).map(|e| e.path())
        .filter(|p| p.is_file()).collect();
    files.sort();
    for ext in AUDIO_EXTS {
        if let Some(p) = files.iter().find(|p| p.extension().is_some_and(|e| e == *ext)) {
            return Some(p.clone());
        }
    }
    files.into_iter().next()
}

impl AudioDownloader for YtDlpDownloader {
    fn download(&self, url: &str, tmp: &Path, config: &AsrConfig) -> Result<PathBuf> {
        let has_js = *self.js_checked.get_or_init(|| tools::js_runtime(config.quiet).is_some());
        if !has_js {
            return Err(anyhow!(NO_JS_RUNTIME));
        }
        let opts = YtOptions {
            cookies: config.cookies.clone(),
            retries: 2,
            timeout: 30,
            verbose: config.verbose,
            quiet: config.quiet,
            youtube: true,
        };
        let max_retries = 2u32;
        let mut last: Option<anyhow::Error> = None;
        for attempt in 1..=max_retries {
            let result = ytdlp::download(url, &opts, "worstaudio[abr>=24]/bestaudio/best", &tmp.join("audio.%(ext)s"),
                                         &["--fragment-retries", "2"])
                .and_then(|info| {
                    if info.as_object().is_none_or(|o| o.is_empty()) && find_audio_file(tmp).is_none() {
                        return Err(anyhow!("yt-dlp returned empty metadata"));
                    }
                    find_audio_file(tmp).ok_or_else(|| anyhow!("No audio file found in {} after download", tmp.display()))
                });
            match result {
                Ok(path) => return Ok(path),
                Err(exc) => {
                    if report::error_type(&exc) == "KeyboardInterrupt" || ytdlp::is_rate_limit_error(&exc)
                        || ytdlp::is_private_video_error(&exc) || ytdlp::is_permanent_download_error(&exc) {
                        return Err(exc);
                    }
                    if attempt < max_retries {
                        let wait = 2.0 * 2f64.powi(attempt as i32 - 1);
                        if config.verbose {
                            out!("    Download failed (attempt {attempt}/{max_retries}): {exc:#}. Retrying in {wait:.1}s...");
                        }
                        sleep_interruptible(wait);
                    }
                    last = Some(exc);
                }
            }
        }
        Err(last.unwrap_or_else(|| anyhow!("download failed")))
    }
}

// ---------------------------------------------------------------------------
// Utilidades de formato
// ---------------------------------------------------------------------------

pub fn fmt_duration(seconds: f64) -> String {
    if seconds < 60.0 {
        return format!("{seconds:.1}s");
    }
    let total = seconds as u64;
    let (m, s) = (total / 60, total % 60);
    if m < 60 {
        return format!("{m}m {s}s");
    }
    format!("{}h {}m {s}s", m / 60, m % 60)
}

pub fn progress_bar(done: usize, total: usize) -> String {
    const WIDTH: usize = 30;
    if total == 0 {
        return format!("[{}]   0%", "░".repeat(WIDTH));
    }
    let filled = (WIDTH as f64 * done as f64 / total as f64) as usize;
    let pct = done as f64 / total as f64 * 100.0;
    format!("[{}{}] {:>5}", "█".repeat(filled.min(WIDTH)), "░".repeat(WIDTH - filled.min(WIDTH)), format!("{pct:.1}%"))
}

fn sleep_interruptible(seconds: f64) {
    let deadline = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
    while Instant::now() < deadline {
        if report::interrupted() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100).min(deadline.saturating_duration_since(Instant::now())));
    }
}

/// Ajusta `compute_type`/`batch_size` según la VRAM (no modifica el original).
pub fn optimize_for_vram(config: &AsrConfig, name: &str, vram_mb: f64, quiet: bool) -> AsrConfig {
    if !quiet {
        if vram_mb > 0.0 {
            out!("  GPU: {name} ({vram_mb:.0} MB VRAM)");
        } else {
            out!("  GPU: {name}");
        }
    }
    let mut c = config.clone();
    if vram_mb < 6144.0 {
        if c.compute_type == "float16" || c.compute_type == "float32" {
            c.compute_type = "int8".into();
            if !quiet {
                out!("  VRAM < 6GB — switching to int8 for stability");
            }
        }
        c.batch_size = c.batch_size.min(4);
    } else if vram_mb < 8192.0 {
        if c.compute_type == "float32" {
            c.compute_type = "float16".into();
            if !quiet {
                out!("  VRAM ~8GB — switching from float32 to float16");
            }
        }
        c.batch_size = c.batch_size.min(16);
    }
    c
}

/// `nvidia-smi --query-gpu=name,memory.total` → (nombre, MB).
pub fn parse_nvidia_smi(stdout: &str) -> Option<(String, f64)> {
    let line = stdout.lines().next()?;
    let (name, mem) = line.split_once(',')?;
    Some((name.trim().to_string(), mem.trim().parse().ok()?))
}

fn nvidia_gpu_info() -> Option<(String, f64)> {
    let out = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_nvidia_smi(&String::from_utf8_lossy(&out.stdout))
}

fn auto_optimize_config(config: &AsrConfig, quiet: bool) -> AsrConfig {
    if config.device != "cuda" || !cuda_available() {
        return config.clone();
    }
    match nvidia_gpu_info() {
        Some((name, vram)) => optimize_for_vram(config, &name, vram, quiet),
        None => config.clone(),
    }
}

fn is_known_permanent_failure(row: &Row) -> bool {
    let e = row.get("error").to_lowercase();
    e.contains("private video") || e.contains("has been removed") || (e.contains("copyright") && e.contains("blocked"))
}

// ---------------------------------------------------------------------------
// Tubería
// ---------------------------------------------------------------------------

struct Job {
    index: usize,
    row_idx: usize,
    video_id: String,
    title: String,
    url: String,
}

struct Prepared {
    index: usize,
    row_idx: usize,
    video_id: String,
    title: String,
    url: String,
    audio: Option<PathBuf>,
    _tmp: Option<tempfile::TempDir>,
    error: Option<String>,
    skip: Option<String>,
    /// Corte por límite de YouTube persistente: no se toca la fila.
    rate_limit_abort: bool,
}

struct Shared<'a> {
    config: &'a AsrConfig,
    total: usize,
    console: Mutex<()>,
    rate_limit_lock: Mutex<()>,
    rate_limited: AtomicBool,
    stop: AtomicBool,
}

fn say(shared: &Shared, f: impl FnOnce()) {
    if !shared.config.quiet {
        let _g = shared.console.lock().unwrap();
        f();
    }
}

fn download_prepared(job: Job, shared: &Shared, downloader: &dyn AudioDownloader) -> Prepared {
    let mut prepared = Prepared {
        index: job.index,
        row_idx: job.row_idx,
        video_id: job.video_id.clone(),
        title: job.title.clone(),
        url: job.url.clone(),
        audio: None,
        _tmp: None,
        error: None,
        skip: None,
        rate_limit_abort: false,
    };
    if job.video_id.is_empty() || job.url.is_empty() {
        prepared.skip = Some("Missing video_id or url".into());
        return prepared;
    }
    let total = shared.total;
    let short = if job.title.chars().count() > 45 { format!("{}...", take_chars(&job.title, 45)) } else { job.title.clone() };
    say(shared, || {
        out!("  ▶ [{}/{total}] {short}", job.index);
        out!("    ID: {}", job.video_id);
        print_inline(&format!("    ↓ [{}/{total}] Downloading...", job.index));
    });
    let config = shared.config;
    let mut waits = 0usize;
    loop {
        let tmp = match tempfile::Builder::new().prefix("transcriptex-asr-").tempdir() {
            Ok(t) => t,
            Err(e) => {
                prepared.error = Some(e.to_string());
                return prepared;
            }
        };
        let started = Instant::now();
        match downloader.download(&job.url, tmp.path(), config) {
            Ok(path) => {
                say(shared, || out!(" OK ({})", fmt_duration(started.elapsed().as_secs_f64())));
                prepared.audio = Some(path);
                prepared._tmp = Some(tmp);
                return prepared;
            }
            Err(exc) => {
                drop(tmp);
                if report::interrupted() {
                    prepared.error = Some("Interrupted".into());
                    prepared.rate_limit_abort = true;
                    return prepared;
                }
                if ytdlp::is_rate_limit_error(&exc) {
                    waits += 1;
                    shared.rate_limited.store(true, Ordering::SeqCst);
                    if waits > config.max_rate_limit_waits {
                        // Desviación deliberada: Python reintentaba para siempre; aquí se corta la corrida.
                        shared.stop.store(true, Ordering::SeqCst);
                        say(shared, || {
                            out!(" RATE-LIMITED");
                            out!("    ⏹ YouTube rate limit persisted after {} backoff(s) — stopping cleanly. Re-run later to resume.",
                                 config.max_rate_limit_waits);
                        });
                        prepared.error = Some(format!("{exc:#}"));
                        prepared.rate_limit_abort = true;
                        return prepared;
                    }
                    let exponent = (waits - 1).min(config.max_rate_limit_waits) as i32;
                    let backoff = (config.rate_limit_wait_seconds * 2f64.powi(exponent)).min(RATE_LIMIT_MAX_BACKOFF);
                    say(shared, || {
                        out!(" RATE-LIMITED");
                        out!("    ⏸ YouTube rate limit (retry #{waits}). Backing off {} then retrying...", fmt_duration(backoff));
                    });
                    {
                        let _g = shared.rate_limit_lock.lock().unwrap();
                        sleep_interruptible(backoff);
                    }
                    if shared.stop.load(Ordering::SeqCst) {
                        prepared.error = Some(format!("{exc:#}"));
                        prepared.rate_limit_abort = true;
                        return prepared;
                    }
                    continue;
                }
                say(shared, || out!(" FAILED"));
                prepared.error = Some(format!("{exc:#}"));
                return prepared;
            }
        }
    }
}

struct Counters {
    ok: usize,
    skip: usize,
    err: usize,
    no_speech: usize,
    times: Vec<f64>,
    results: Vec<&'static str>,
}

#[allow(clippy::too_many_arguments)]
fn process_prepared(p: Prepared, shared: &Shared, backend: &mut dyn AsrBackend, rows: &mut [Row], channel_dir: &Path,
                    meta_dir: &Path, index_path: &Path, existing: &mut HashMap<String, PathBuf>, c: &mut Counters,
                    started_at: &str) -> Result<()> {
    let config = shared.config;
    let quiet = config.quiet;
    let total = shared.total;
    let index = p.index;
    if let Some(reason) = &p.skip {
        if !quiet {
            out!("  ⚠ [{index}/{total}] Skipping — {reason}");
        }
        c.results.push("skipped");
        c.skip += 1;
        return Ok(());
    }
    let channel = rows[p.row_idx].get("assigned_playlist_title").trim().to_string();
    let folder = rows[p.row_idx].get("folder").trim().to_string();
    let target_dir = if folder.is_empty() { channel_dir.join(UNGROUPED_FOLDER) } else { channel_dir.join(&folder) };
    let transcript_path = target_dir.join(fsutil::build_transcript_filename(&p.video_id, &p.title));

    if let Some(msg) = &p.error {
        if !quiet {
            let phase = if msg.contains("Transcription failed") { "Transcription" } else { "Download" };
            out!("    ✗ {phase} error: {}", take_chars(msg, 120));
        }
        if !p.rate_limit_abort {
            let row = &mut rows[p.row_idx];
            if msg.to_lowercase().contains("private video") {
                row.set("status", "failed");
            }
            row.set("error", take_chars(msg, 500));
            index::write_video_index(index_path, rows)?;
        }
        c.results.push("error");
        c.err += 1;
        return Ok(());
    }
    let audio = p.audio.as_ref().expect("audio path");
    if !quiet {
        print_inline(&format!("    🎙 [{index}/{total}] Transcribing..."));
    }
    let t0 = Instant::now();
    let outcome = transcribe_with_retry(backend, audio, config);
    let (text, language) = match outcome {
        Ok(v) => {
            if !quiet {
                out!(" OK ({})", fmt_duration(t0.elapsed().as_secs_f64()));
            }
            v
        }
        Err(exc) => {
            let msg = format!("{exc:#}");
            if !quiet {
                out!(" FAILED");
                out!("    ✗ Transcription error: {}", take_chars(&msg, 120));
            }
            rows[p.row_idx].set("error", take_chars(&msg, 500));
            index::write_video_index(index_path, rows)?;
            c.results.push("error");
            c.err += 1;
            return Ok(());
        }
    };
    let text = text.trim();
    if text.is_empty() {
        if !quiet {
            out!("    ⏭ No speech detected (music/silent) — marked no_speech");
        }
        c.results.push("no_speech");
        c.no_speech += 1;
        let row = &mut rows[p.row_idx];
        row.set("status", "no_speech");
        row.set("error", "No speech detected (music/silence)");
        index::write_video_index(index_path, rows)?;
        return Ok(());
    }
    let lang_used = if language.is_empty() { config.language.clone() } else { language };
    std::fs::create_dir_all(&target_dir)?;
    fsutil::write_transcript_file(&transcript_path, &p.title, &p.video_id, &p.url, &channel, &lang_used, SOURCE_ASR, text)?;
    {
        let row = &mut rows[p.row_idx];
        row.set("status", "ok");
        row.set("language", lang_used.clone());
        row.set("source", SOURCE_ASR);
        row.set("error", "");
        row.set("transcript_path", fsutil::relative_path(&transcript_path, channel_dir));
    }
    existing.insert(p.video_id.clone(), transcript_path.clone());
    c.results.push("ok");
    c.ok += 1;
    let elapsed = t0.elapsed().as_secs_f64();
    c.times.push(elapsed);
    index::write_video_index(index_path, rows)?;
    let progress = json!({
        "updated_at": fsutil::now_utc_iso(),
        "started_at": started_at,
        "processed_in_run": index,
        "total_in_run": total,
        "ok": c.ok,
        "errors": c.err,
        "skipped": c.skip,
        "last_video_id": p.video_id,
    });
    let _ = crate::util::write_json(&meta_dir.join("asr_progress.json"), &progress);
    if !quiet {
        let avg = c.times.iter().sum::<f64>() / c.times.len() as f64;
        let eta = fmt_duration(avg * total.saturating_sub(index) as f64);
        out!("    ✓ Done in {} | lang={lang_used}", fmt_duration(elapsed));
        out!("    {}  OK:{}  NoSpc:{}  Err:{}  Skip:{}  ETA: {eta}", progress_bar(index, total), c.ok, c.no_speech, c.err, c.skip);
        out!();
    }
    Ok(())
}

fn transcribe_with_retry(backend: &mut dyn AsrBackend, audio: &Path, config: &AsrConfig) -> Result<(String, String)> {
    let max_attempts = config.retries.max(1);
    let mut attempt = 1;
    loop {
        match backend.transcribe(audio, config) {
            Ok(v) => return Ok(v),
            Err(exc) if attempt >= max_attempts || report::interrupted() => return Err(exc),
            Err(_) => {
                sleep_interruptible((2.0 * attempt as f64).min(10.0));
                attempt += 1;
            }
        }
    }
}

fn build_report(config: &AsrConfig, channel_dir: &Path, results: &[&str], started_at: &str) -> Value {
    let count = |s: &str| results.iter().filter(|r| **r == s).count();
    json!({
        "started_at": started_at,
        "finished_at": fsutil::now_utc_iso(),
        "channel_dir": channel_dir.display().to_string(),
        "model": config.model,
        "device": config.device,
        "compute_type": config.compute_type,
        "language": config.language,
        "total_processed": results.len(),
        "ok": count("ok"),
        "skipped": count("skipped"),
        "errors": count("error"),
        "no_speech": count("no_speech"),
    })
}

pub fn run_asr(config: &AsrConfig, backend: &mut dyn AsrBackend, downloader: &dyn AudioDownloader) -> Result<Value> {
    let channel_dir = fsutil::resolve(&config.channel_dir);
    let meta_dir = channel_dir.join(META_FOLDER);
    let index_path = meta_dir.join(index::VIDEO_INDEX_FILE);
    if !index_path.exists() {
        return Err(report::error(
            "FileNotFoundError",
            format!("video_index.csv not found in: {}\nRun 'transcriptex run <url>' first.", meta_dir.display()),
        ));
    }
    let mut rows = index::read_rows(&index_path)?;
    let mut existing = fsutil::discover_transcripts(&channel_dir);

    // Reconciliar archivos en disco con el índice (reanudación tras cortes).
    if !config.force {
        let mut synced = 0;
        for row in rows.iter_mut() {
            let id = row.get("video_id").trim().to_string();
            if id.is_empty() || matches!(row.get("status"), "ok" | "existing") {
                continue;
            }
            if let Some(path) = existing.get(&id) {
                row.set("status", "ok");
                row.set("transcript_path", fsutil::relative_path(path, &channel_dir));
                if row.get("source").is_empty() {
                    row.set("source", SOURCE_ASR);
                }
                row.set("error", "");
                synced += 1;
            }
        }
        if synced > 0 {
            index::write_video_index(&index_path, &rows)?;
        }
    }

    let mut targets: HashSet<&str> = HashSet::from(["no_subtitles"]);
    if config.include_failed {
        targets.insert("failed");
    }
    let mut eligible: Vec<usize> = (0..rows.len()).filter(|i| targets.contains(rows[*i].get("status").trim())).collect();
    eligible.sort_by_key(|i| if rows[*i].get("status").trim() == "no_subtitles" { 0 } else { 1 });
    if !config.force {
        eligible.retain(|i| !is_known_permanent_failure(&rows[*i]));
        eligible.retain(|i| !existing.contains_key(rows[*i].get("video_id").trim()));
    }
    if config.limit > 0 {
        eligible.truncate(config.limit);
    }
    let total = eligible.len();
    let quiet = config.quiet;
    let config = auto_optimize_config(config, quiet);
    let line = "=".repeat(65);
    if !quiet {
        out!();
        out!("{line}");
        out!("  ASR Transcription");
        out!("{line}");
        out!("  Videos to process : {total}");
        out!("  Model             : {}", config.model);
        out!("  Device            : {} ({})", config.device, config.compute_type);
        out!("  Language           : {}", config.language);
        out!("  Beam size          : {}", config.beam_size);
        out!("  Download workers   : {}", config.download_workers);
        out!("{line}");
        out!();
    }
    if total == 0 {
        if !quiet {
            out!("Nothing to do — all videos already have transcripts.");
        }
        return Ok(build_report(&config, &channel_dir, &[], &fsutil::now_utc_iso()));
    }

    backend.load(&config, quiet)?;
    let started_at = fsutil::now_utc_iso();
    let wall_start = Instant::now();
    let jobs: Vec<Job> = eligible
        .iter()
        .enumerate()
        .map(|(i, row_idx)| {
            let row = &rows[*row_idx];
            let video_id = row.get("video_id").trim().to_string();
            let title = row.get("title").trim();
            Job {
                index: i + 1,
                row_idx: *row_idx,
                title: if title.is_empty() { video_id.clone() } else { title.to_string() },
                url: row.get("url").trim().to_string(),
                video_id,
            }
        })
        .collect();
    let shared = Shared {
        config: &config,
        total,
        console: Mutex::new(()),
        rate_limit_lock: Mutex::new(()),
        rate_limited: AtomicBool::new(false),
        stop: AtomicBool::new(false),
    };
    let workers = config.download_workers.max(1);
    let stagger = config.sleep_seconds / workers as f64;
    let dispenser = Mutex::new((jobs.into_iter(), Instant::now()));
    let mut counters = Counters { ok: 0, skip: 0, err: 0, no_speech: 0, times: vec![], results: vec![] };
    let mut fatal: Option<anyhow::Error> = None;

    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Prepared>(workers * 3);
        for _ in 0..workers {
            let tx = tx.clone();
            let (shared, dispenser) = (&shared, &dispenser);
            scope.spawn(move || loop {
                if shared.stop.load(Ordering::SeqCst) || report::interrupted() {
                    break;
                }
                let (job, wait) = {
                    let mut guard = dispenser.lock().unwrap();
                    let Some(job) = guard.0.next() else { break };
                    let now = Instant::now();
                    let start_at = guard.1.max(now);
                    guard.1 = start_at + Duration::from_secs_f64(stagger);
                    (job, start_at - now)
                };
                sleep_interruptible(wait.as_secs_f64());
                let prepared = download_prepared(job, shared, downloader);
                if tx.send(prepared).is_err() {
                    break;
                }
            });
        }
        drop(tx);
        for prepared in rx.iter() {
            if report::interrupted() {
                break;
            }
            if let Err(e) = process_prepared(prepared, &shared, backend, &mut rows, &channel_dir, &meta_dir, &index_path,
                                             &mut existing, &mut counters, &started_at) {
                fatal = Some(e);
                shared.stop.store(true, Ordering::SeqCst);
                break;
            }
        }
        drop(rx);
    });

    let interrupted = report::interrupted();
    if interrupted && !quiet {
        out!("\n  Interrupted — saving progress to video_index.csv ...");
    }
    index::write_video_index(&index_path, &rows)?;
    if let Some(e) = fatal {
        return Err(e);
    }
    let mut report = build_report(&config, &channel_dir, &counters.results, &started_at);
    report["interrupted"] = json!(interrupted);
    report["rate_limited"] = json!(shared.rate_limited.load(Ordering::SeqCst));
    if config.print_summary {
        print_summary(&report, wall_start.elapsed().as_secs_f64());
    }
    Ok(report)
}

fn print_summary(report: &Value, elapsed: f64) {
    let s = |k: &str| match &report[k] {
        Value::String(v) => v.clone(),
        Value::Null => "0".into(),
        other => other.to_string(),
    };
    let line = "=".repeat(65);
    let label = if report["interrupted"].as_bool() == Some(true) { "ASR Interrupted (progress saved)" } else { "ASR Complete" };
    out!();
    out!("{line}");
    out!("  {label} in {}", fmt_duration(elapsed));
    out!("{line}");
    out!("  Model      : {} ({}, {})", s("model"), s("device"), s("compute_type"));
    out!("  Language   : {}", s("language"));
    out!("  Processed  : {}", s("total_processed"));
    out!("  ✓ OK       : {}", s("ok"));
    out!("  ⏭ Skipped  : {}", s("skipped"));
    out!("  ♪ No speech : {}", s("no_speech"));
    out!("  ✗ Errors   : {}", s("errors"));
    if report["rate_limited"].as_bool() == Some(true) {
        out!("  ⚠ Hit YouTube rate limits during the run (auto-retried).");
    }
    out!("{line}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct FakeBackend {
        loads: usize,
        calls: usize,
        text: String,
    }
    impl AsrBackend for FakeBackend {
        fn load(&mut self, _: &AsrConfig, _: bool) -> Result<()> {
            self.loads += 1;
            Ok(())
        }
        fn transcribe(&mut self, _: &Path, _: &AsrConfig) -> Result<(String, String)> {
            self.calls += 1;
            Ok((self.text.clone(), "es".into()))
        }
    }
    fn backend(text: &str) -> FakeBackend {
        FakeBackend { loads: 0, calls: 0, text: text.into() }
    }

    struct FakeDownloader {
        calls: AtomicUsize,
        fail: Option<String>,
    }
    impl AudioDownloader for FakeDownloader {
        fn download(&self, _: &str, tmp: &Path, _: &AsrConfig) -> Result<PathBuf> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(msg) = &self.fail {
                anyhow::bail!("{msg}");
            }
            let p = tmp.join("audio.m4a");
            std::fs::write(&p, b"fake").unwrap();
            Ok(p)
        }
    }
    fn downloader(fail: Option<&str>) -> FakeDownloader {
        FakeDownloader { calls: AtomicUsize::new(0), fail: fail.map(str::to_string) }
    }

    fn make_row(id: &str, title: &str, status: &str) -> Row {
        Row::from_pairs(&[
            ("video_id", id),
            ("title", title),
            ("url", &format!("https://youtube.com/watch?v={id}")),
            ("folder", "Sin_Playlist"),
            ("status", status),
            ("error", if status == "no_subtitles" { "No subtitle tracks found" } else { "" }),
        ])
    }

    fn setup(rows: &[Row]) -> (tempfile::TempDir, AsrConfig) {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("_meta")).unwrap();
        std::fs::create_dir_all(tmp.path().join("Sin_Playlist")).unwrap();
        index::write_video_index(&tmp.path().join("_meta/video_index.csv"), rows).unwrap();
        let mut config = AsrConfig::new(tmp.path());
        config.device = "cpu".into();
        config.compute_type = "int8".into();
        config.sleep_seconds = 0.0;
        config.download_workers = 1;
        config.quiet = true;
        config.print_summary = false;
        (tmp, config)
    }

    fn read(tmp: &tempfile::TempDir) -> Vec<Row> {
        index::read_rows(&tmp.path().join("_meta/video_index.csv")).unwrap()
    }

    fn txt_count(dir: &Path) -> usize {
        fsutil::transcript_files(dir).len()
    }

    #[test]
    fn writes_transcript_header() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("x.txt");
        fsutil::write_transcript_file(&p, "Mi Video", "abc123XYZ_9", "https://youtube.com/watch?v=abc123XYZ_9", "Canal", "es", SOURCE_ASR, "Hola").unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(&lines[..6], &["Title: Mi Video", "Video ID: abc123XYZ_9", "Video URL: https://youtube.com/watch?v=abc123XYZ_9",
                                  "Channel: Canal", "Subtitle language: es", "Subtitle source: asr"]);
        assert!(lines[6].starts_with("Generated at: "));
        assert_eq!(&lines[7..], &["", "-----", "", "Hola"]);
    }

    #[test]
    fn writes_transcript_and_updates_index() {
        let (tmp, config) = setup(&[make_row("abc123XYZ_9", "Video Uno", "no_subtitles")]);
        let mut b = backend("Texto transcrito de prueba.");
        let d = downloader(None);
        let report = run_asr(&config, &mut b, &d).unwrap();
        assert_eq!(report["ok"], 1);
        assert_eq!(report["interrupted"], false);
        assert_eq!(txt_count(tmp.path()), 1);
        let rows = read(&tmp);
        assert_eq!((rows[0].get("status"), rows[0].get("source"), rows[0].get("language")), ("ok", "asr", "es"));
        assert_eq!(rows[0].get("error"), "");
        assert!(!rows[0].get("transcript_path").is_empty());
        assert!(tmp.path().join("_meta/asr_progress.json").exists());
    }

    #[test]
    fn skips_existing_transcript_without_force() {
        let (tmp, config) = setup(&[make_row("abc123XYZ_9", "Video Uno", "no_subtitles")]);
        std::fs::write(tmp.path().join("Sin_Playlist/Video Uno [abc123XYZ_9].txt"), "old").unwrap();
        let mut b = backend("x");
        let d = downloader(None);
        let report = run_asr(&config, &mut b, &d).unwrap();
        assert_eq!(report["total_processed"], 0);
        assert!(report.get("interrupted").is_none());
        assert_eq!((b.loads, d.calls.load(Ordering::SeqCst)), (0, 0));
        let rows = read(&tmp);
        assert_eq!(rows[0].get("status"), "ok");
        assert!(!rows[0].get("transcript_path").is_empty());
    }

    #[test]
    fn force_overwrites_existing() {
        let (tmp, mut config) = setup(&[make_row("abc123XYZ_9", "Video Uno", "no_subtitles")]);
        let path = tmp.path().join("Sin_Playlist/Video Uno [abc123XYZ_9].txt");
        std::fs::write(&path, "old").unwrap();
        config.force = true;
        let mut b = backend("nuevo texto");
        let d = downloader(None);
        run_asr(&config, &mut b, &d).unwrap();
        assert_eq!(d.calls.load(Ordering::SeqCst), 1);
        assert!(std::fs::read_to_string(&path).unwrap().contains("nuevo texto"));
    }

    #[test]
    fn skips_non_eligible_and_respects_limit_and_include_failed() {
        let (_tmp, config) = setup(&[make_row("aaaaaaaaaaa", "A", "ok"), make_row("bbbbbbbbbbb", "B", "existing"),
                                     make_row("ccccccccccc", "C", "no_subtitles")]);
        let report = run_asr(&config, &mut backend("t"), &downloader(None)).unwrap();
        assert_eq!(report["total_processed"], 1);

        let rows: Vec<Row> = ["a", "b", "c", "d", "e"].iter().map(|c| make_row(&c.repeat(11), c, "no_subtitles")).collect();
        let (_tmp, mut config) = setup(&rows);
        config.limit = 2;
        assert_eq!(run_asr(&config, &mut backend("t"), &downloader(None)).unwrap()["total_processed"], 2);

        let (_tmp, mut config) = setup(&[make_row("aaaaaaaaaaa", "A", "no_subtitles"), make_row("bbbbbbbbbbb", "B", "failed")]);
        config.include_failed = true;
        assert_eq!(run_asr(&config, &mut backend("t"), &downloader(None)).unwrap()["total_processed"], 2);
    }

    #[test]
    fn download_error_recorded() {
        let (tmp, config) = setup(&[make_row("abc123XYZ_9", "Video Uno", "no_subtitles")]);
        let report = run_asr(&config, &mut backend("t"), &downloader(Some("ERROR: Private video. Sign in"))).unwrap();
        assert_eq!((report["errors"].as_u64(), report["ok"].as_u64()), (Some(1), Some(0)));
        assert_eq!(txt_count(tmp.path()), 0);
        let rows = read(&tmp);
        assert_eq!(rows[0].get("status"), "failed");
        assert!(rows[0].get("error").contains("Private video"));
    }

    #[test]
    fn empty_transcript_marked_no_speech() {
        let (tmp, config) = setup(&[make_row("abc123XYZ_9", "Video Uno", "no_subtitles")]);
        let report = run_asr(&config, &mut backend("   "), &downloader(None)).unwrap();
        assert_eq!(report["no_speech"], 1);
        assert_eq!(read(&tmp)[0].get("status"), "no_speech");
        let d = downloader(None);
        run_asr(&config, &mut backend("x"), &d).unwrap();
        assert_eq!(d.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn persistent_rate_limit_stops_run() {
        let rows: Vec<Row> = ["a", "b", "c"].iter().map(|c| make_row(&c.repeat(11), c, "no_subtitles")).collect();
        let (tmp, mut config) = setup(&rows);
        config.rate_limit_wait_seconds = 0.0;
        config.max_rate_limit_waits = 1;
        let d = downloader(Some("ERROR: This content isn't available, try again later"));
        let report = run_asr(&config, &mut backend("t"), &d).unwrap();
        assert_eq!(report["rate_limited"], true);
        assert_eq!(report["errors"], 1);
        assert_eq!(d.calls.load(Ordering::SeqCst), 2);
        assert_eq!(read(&tmp)[0].get("error"), "No subtitle tracks found");
    }

    #[test]
    fn missing_index_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let err = run_asr(&AsrConfig::new(tmp.path()), &mut backend("t"), &downloader(None)).unwrap_err();
        assert_eq!(report::error_type(&err), "FileNotFoundError");
        assert!(err.to_string().contains("video_index.csv not found in:"));
    }

    #[test]
    fn vram_optimization_and_helpers() {
        let mut config = AsrConfig::new(Path::new("."));
        config.compute_type = "float16".into();
        config.batch_size = 16;
        let tuned = optimize_for_vram(&config, "GPU", 4096.0, true);
        assert_eq!((tuned.compute_type.as_str(), tuned.batch_size), ("int8", 4));
        assert_eq!(config.batch_size, 16);
        config.compute_type = "float32".into();
        config.batch_size = 32;
        let tuned = optimize_for_vram(&config, "GPU", 7000.0, true);
        assert_eq!((tuned.compute_type.as_str(), tuned.batch_size), ("float16", 16));
        let tuned = optimize_for_vram(&config, "GPU", 12000.0, true);
        assert_eq!((tuned.compute_type.as_str(), tuned.batch_size), ("float32", 32));
        assert_eq!(parse_nvidia_smi("NVIDIA RTX 4060, 8188\n"), Some(("NVIDIA RTX 4060".into(), 8188.0)));
        assert_eq!(fmt_duration(5.3), "5.3s");
        assert_eq!(fmt_duration(125.0), "2m 5s");
        assert_eq!(fmt_duration(3725.0), "1h 2m 5s");
        assert_eq!(progress_bar(0, 0), format!("[{}]   0%", "░".repeat(30)));
        assert!(progress_bar(9, 20).ends_with("] 45.0%"));
        assert!(progress_bar(1, 20).ends_with("]  5.0%"));
        assert!(progress_bar(1, 1).ends_with("] 100.0%"));
    }
}
