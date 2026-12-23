//! `video` — análisis completo de cualquier link de video compatible con yt-dlp
//! (YouTube, Shorts, playlists, Instagram, Facebook, X/Twitter, Vimeo, Twitch VOD, …).
//!
//! Por video crea `<output>/<sitio>/<autor>/<AAAA-MM-DD>_<id>/` con:
//! `metadata.json`, `transcripcion.(txt|srt|vtt|json)`, `texto.txt` (prosa limpia), `miniatura.jpg`,
//! `frames/` + `contact_sheet.jpg` + `frames.json` (OCR), `comentarios.(json|md)`, `RESUMEN.md` y `analisis.json`.
//! Comentarios (red), cuadros+OCR (CPU) y transcripción (GPU/CPU) corren en paralelo.
use crate::asr::{AsrEngine, TranscribeOptions};
use crate::report::{value_error, Outcome, ReportFlags, EXIT_FATAL, EXIT_OK, EXIT_WARNINGS};
use crate::subtitles::{parse_subtitle_segments, select_subtitle_track};
use crate::tiktok::analysis::{build_comment_tree, render_comments_md, summarize_comments, CATEGORIES};
use crate::tiktok::client::{Comment, User};
use crate::tiktok::keyframes::{self, Frame, Ocr};
use crate::util::{collapse_ws, epoch_to_lima_iso, format_timestamp, mmss, now_lima_iso, write_atomic, write_json};
use crate::ytdlp::{self, YtOptions};
use crate::{audio, info, out, tools};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Instant;

const EPILOG: &str = "Examples:
  transcriptex video \"https://www.youtube.com/watch?v=ID\"
  transcriptex video \"https://youtu.be/ID\" \"https://www.youtube.com/shorts/ID\" --json
  transcriptex video \"https://www.youtube.com/playlist?list=PL...\" --limit 10
  transcriptex video URL --source asr --language es          # ignora subtítulos, transcribe localmente
  transcriptex video URL --frames on --max-frames 20 --max-comments 2000
  transcriptex video URL --save-media audio                   # guarda también el audio (o video)
  transcriptex \"https://www.youtube.com/watch?v=ID\"          # atajo: cualquier link de video basta

Salida por video: <output>/<sitio>/<autor>/AAAA-MM-DD_id/ con RESUMEN.md, analisis.json,
metadata.json, transcripcion.(txt|srt|vtt|json), texto.txt, miniatura.jpg, frames/, frames.json,
comentarios.json y comentarios.md. Además <output>/indice.md con todos los videos analizados.
TikTok tiene su comando propio (`tiktok`); canales completos de YouTube, `run`.

Exit codes:
  0  todos los videos analizados
  1  error fatal (o todos fallaron)
  2  alguno falló";

#[derive(Debug, Clone, clap::Args)]
#[command(about = "Full analysis of any video link (YouTube, Shorts, playlists, Instagram, X, Vimeo…): metadata, transcript, OCR keyframes, comments.",
          after_help = EPILOG)]
pub struct VideoArgs {
    /// Links de video o de playlist (cualquier sitio compatible con yt-dlp).
    #[arg(required = true)]
    pub inputs: Vec<String>,
    /// Carpeta raíz de salida. Se crea <sitio>/<autor>/AAAA-MM-DD_id/ por video.
    #[arg(short, long, default_value = "output/videos", env = "TRANSCRIPTEX_VIDEO_OUTPUT")]
    pub output: String,
    /// Fuente de la transcripción: auto (subtítulos si hay, si no ASR), subtitles (nunca ASR), asr (siempre local), none.
    #[arg(long, default_value = "auto", value_parser = ["auto", "subtitles", "asr", "none"])]
    pub source: String,
    /// Idioma del audio / subtítulos preferidos (vacío = autodetectar; subtítulos: es,en).
    #[arg(long, default_value = "", env = "TRANSCRIPTEX_LANGUAGE")]
    pub language: String,
    /// Preferencia de idiomas de subtítulos, separados por coma (default: --language o es,en).
    #[arg(long, default_value = "")]
    pub lang_priority: String,
    /// Cuadros clave con OCR: auto (videos de hasta 15 min), on, off.
    #[arg(long, default_value = "auto", value_parser = ["auto", "on", "off"], env = "TRANSCRIPTEX_VIDEO_FRAMES")]
    pub frames: String,
    /// Máximo de cuadros clave por video.
    #[arg(long, default_value_t = 12, env = "TRANSCRIPTEX_MAX_FRAMES")]
    pub max_frames: usize,
    /// Máximo de comentarios (incluye respuestas); 0 = no bajar comentarios.
    #[arg(long, default_value_t = 500, env = "TRANSCRIPTEX_VIDEO_MAX_COMMENTS")]
    pub max_comments: usize,
    /// Playlists: máximo de videos a analizar (0 = todos).
    #[arg(long, default_value_t = 0)]
    pub limit: usize,
    /// Guardar el medio descargado en la carpeta: none, audio o video.
    #[arg(long, default_value = "none", value_parser = ["none", "audio", "video"])]
    pub save_media: String,
    /// Modelo Whisper.
    #[arg(long, default_value = "large-v3-turbo", env = "TRANSCRIPTEX_MODEL")]
    pub model: String,
    /// Dispositivo de inferencia.
    #[arg(long, default_value = "auto", value_parser = ["auto", "cuda", "cpu"], env = "TRANSCRIPTEX_DEVICE")]
    pub device: String,
    /// Beam search.
    #[arg(long, default_value_t = 1, env = "TRANSCRIPTEX_BEAM_SIZE")]
    pub beam_size: usize,
    /// Desactivar el filtro de silencios (VAD).
    #[arg(long)]
    pub no_vad: bool,
    /// cookies.txt (YouTube con restricción de edad/miembros). Default: las guardadas con `transcriptex cookies`.
    #[arg(long, default_value = "", env = "TRANSCRIPTEX_COOKIES")]
    pub cookies: String,
    /// Salida detallada (incluye logs de yt-dlp).
    #[arg(long)]
    pub verbose: bool,
    #[command(flatten)]
    pub report: ReportFlags,
}

/// Duración máxima (s) para cuadros clave con `--frames auto`.
const AUTO_FRAMES_MAX_S: f64 = 15.0 * 60.0;
/// Muestras máximas para buscar cuadros (videos largos bajan la frecuencia).
const MAX_SAMPLES: f64 = 600.0;

struct Ctx<'a> {
    args: &'a VideoArgs,
    root: PathBuf,
    yt: YtOptions,
    engine: Mutex<AsrEngine>,
    ocr: Mutex<Option<std::sync::Arc<Ocr>>>,
    quiet: bool,
}

impl Ctx<'_> {
    fn say(&self, msg: &str) {
        if !self.args.report.quiet {
            info!("  [video] {msg}");
        }
    }
    fn ocr(&self) -> Result<std::sync::Arc<Ocr>> {
        let mut guard = self.ocr.lock().unwrap();
        if guard.is_none() {
            *guard = Some(std::sync::Arc::new(Ocr::new(self.quiet)?));
        }
        Ok(guard.as_ref().unwrap().clone())
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn num(v: &Value, k: &str) -> Value {
    v.get(k).filter(|x| x.is_number()).cloned().unwrap_or(Value::Null)
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Nombre de carpeta seguro y corto.
pub fn slug(text: &str, max: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '.' || c == '_' || c == '-' || c == '@' { c } else { '_' })
        .collect();
    let mut out = cleaned.trim_matches('_').to_string();
    while out.contains("__") {
        out = out.replace("__", "_");
    }
    let out: String = out.chars().take(max).collect();
    if out.is_empty() { "desconocido".into() } else { out }
}

pub fn execute(args: &VideoArgs) -> Result<Outcome> {
    if args.max_frames < 1 {
        return Err(value_error("--max-frames must be at least 1"));
    }
    let quiet = args.report.quiet || args.report.json;
    let root = std::path::absolute(&args.output)?;
    let cookies = crate::cmd_transcribe::resolve_cookies(&args.cookies);
    let ctx = Ctx {
        args,
        root: root.clone(),
        yt: YtOptions { cookies, verbose: args.verbose, quiet, retries: 3, ..Default::default() },
        engine: Mutex::new(AsrEngine::new(&args.model, &args.device, quiet && !args.verbose, args.verbose)),
        ocr: Mutex::new(None),
        quiet,
    };
    let mut urls = Vec::new();
    for input in &args.inputs {
        urls.extend(expand_input(&ctx, input)?);
    }
    let mut seen = std::collections::HashSet::new();
    urls.retain(|u| seen.insert(u.clone()));
    let mut results = Vec::new();
    for url in &urls {
        match analyze(&ctx, url) {
            Ok(rep) => results.push(rep),
            Err(err) => {
                info!("  [video] Falló {url}: {err:#}");
                results.push(json!({"success": false, "input_url": url, "error": format!("{err:#}"),
                                    "error_type": crate::report::error_type(&err)}));
            }
        }
        if crate::report::interrupted() {
            return Err(crate::report::interrupted_error());
        }
    }
    let index = write_index(&root)?;
    let ok = results.iter().filter(|r| r["success"] == true).count();
    let failed = results.len() - ok;
    if args.report.print_summary() {
        out!();
        for r in &results {
            if r["success"] == true {
                out!("  OK  {} → {}", r["metadata"]["title"].as_str().unwrap_or(""),
                     Path::new(r["output_dir"].as_str().unwrap_or("")).join("RESUMEN.md").display());
            } else {
                out!("  ERR {}: {}", r["input_url"].as_str().unwrap_or(""), r["error"].as_str().unwrap_or(""));
            }
        }
        if let Some(i) = &index {
            out!("  Índice: {}", i.display());
        }
    }
    let code = if results.is_empty() || failed == results.len() { EXIT_FATAL } else if failed > 0 { EXIT_WARNINGS } else { EXIT_OK };
    Ok(Outcome::new(json!({
        "processed_ok": ok, "failed": failed, "output_dir": root.display().to_string(),
        "index": index.map(|p| p.display().to_string()),
        "results": results.iter().map(compact).collect::<Vec<_>>(),
    }), code))
}

/// Playlists → lista de URLs de video (respeta `--limit`); un video → sí mismo.
fn expand_input(ctx: &Ctx, input: &str) -> Result<Vec<String>> {
    let url = input.trim().to_string();
    if !crate::util::is_url(&url) {
        return Err(value_error(format!("se espera un link http(s): {input} (para archivos locales usa `transcribe`)")));
    }
    let parsed = url::Url::parse(&url).ok();
    let is_playlist = parsed.as_ref().map(|u| {
        u.path().starts_with("/playlist") || (u.query_pairs().any(|(k, _)| k == "list") && !u.query_pairs().any(|(k, _)| k == "v"))
    }).unwrap_or(false);
    if !is_playlist {
        return Ok(vec![url]);
    }
    ctx.say(&format!("playlist: listando {url}"));
    let info = ytdlp::extract_info(&url, &ctx.yt, true, true)?;
    let mut urls: Vec<String> = info.get("entries").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|e| {
            let u = s(e, "url");
            let id = s(e, "id");
            if u.starts_with("http") { Some(u.to_string()) }
            else if !id.is_empty() { Some(format!("https://www.youtube.com/watch?v={id}")) }
            else { None }
        }).collect();
    if ctx.args.limit > 0 {
        urls.truncate(ctx.args.limit);
    }
    ctx.say(&format!("playlist: {} videos", urls.len()));
    Ok(urls)
}

fn fetch_info(ctx: &Ctx, url: &str) -> Result<Value> {
    let mut cmd = ytdlp::base_command(&ctx.yt)?;
    cmd.args(["--skip-download", "-J", "--no-playlist", "--"]).arg(url);
    run_json(cmd)
}

fn fetch_comments(ctx: &Ctx, url: &str, max: usize) -> Result<Value> {
    let mut cmd = ytdlp::base_command(&ctx.yt)?;
    cmd.args(["--skip-download", "-J", "--no-playlist", "--write-comments", "--extractor-args"])
        // total, hilos sin límite, respuestas como máximo la mitad del total y 10 por hilo:
        // así se priorizan comentarios distintos en vez de un solo hilo largo.
        .arg(format!("youtube:max_comments={max},all,{},10;comment_sort=top", (max / 2).max(1)))
        .arg("--").arg(url);
    run_json(cmd)
}

fn run_json(mut cmd: Command) -> Result<Value> {
    let output = cmd.output().context("no se pudo ejecutar yt-dlp")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.trim().is_empty() {
        let err = String::from_utf8_lossy(&output.stderr);
        let line = err.lines().rev().find(|l| l.contains("ERROR")).unwrap_or(err.trim()).trim_start_matches("ERROR: ");
        anyhow::bail!(ytdlp::YtDlpError { message: line.to_string() });
    }
    Ok(serde_json::from_str(stdout.trim())?)
}

/// Comentarios de yt-dlp (`parent` = "root" o id del padre) → árbol de `Comment`.
pub fn comments_from_ytdlp(info: &Value, channel_id: &str) -> Vec<Comment> {
    let list = info.get("comments").and_then(Value::as_array).cloned().unwrap_or_default();
    let to_comment = |c: &Value| {
        let ts = c.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
        let by_uploader = c.get("author_is_uploader").and_then(Value::as_bool).unwrap_or(false);
        Comment {
            cid: s(c, "id").to_string(),
            text: s(c, "text").to_string(),
            create_time: ts,
            date: epoch_to_lima_iso(ts),
            likes: c.get("like_count").and_then(Value::as_i64).unwrap_or(0),
            reply_total: 0,
            user: User {
                uid: if by_uploader && !channel_id.is_empty() { channel_id.to_string() } else { s(c, "author_id").to_string() },
                username: s(c, "author").trim_start_matches('@').to_string(),
                nickname: s(c, "author").to_string(),
            },
            reply_to_reply_id: String::new(),
            liked_by_creator: c.get("is_favorited").and_then(Value::as_bool).unwrap_or(false),
            pinned_by_creator: c.get("is_pinned").and_then(Value::as_bool).unwrap_or(false),
            language: String::new(),
            image: false,
            replies: vec![],
        }
    };
    let mut roots: Vec<Comment> = Vec::new();
    let mut index = std::collections::HashMap::new();
    for c in &list {
        let parent = s(c, "parent");
        if parent.is_empty() || parent == "root" {
            index.insert(s(c, "id").to_string(), roots.len());
            roots.push(to_comment(c));
        }
    }
    for c in &list {
        let parent = s(c, "parent");
        if parent.is_empty() || parent == "root" {
            continue;
        }
        // YouTube usa ids "padre.hijo"; otros sitios, el id del padre directo.
        let root_id = parent.split('.').next().unwrap_or(parent);
        if let Some(&i) = index.get(root_id).or_else(|| index.get(parent)) {
            roots[i].replies.push(to_comment(c));
        }
    }
    for r in &mut roots {
        r.reply_total = r.replies.len() as i64;
    }
    roots
}

pub fn build_metadata(info: &Value, url: &str) -> Value {
    let chapters: Vec<Value> = info.get("chapters").and_then(Value::as_array).into_iter().flatten()
        .map(|c| json!({"start_s": c.get("start_time"), "end_s": c.get("end_time"), "title": s(c, "title"),
                        "timestamp": mmss(c.get("start_time").and_then(Value::as_f64).unwrap_or(0.0))}))
        .collect();
    let subs = |k: &str| -> Vec<String> {
        info.get(k).and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default()
    };
    let ts = info.get("timestamp").and_then(Value::as_i64)
        .or_else(|| info.get("release_timestamp").and_then(Value::as_i64));
    let upload_date = s(info, "upload_date");
    let created = match ts {
        Some(t) => epoch_to_lima_iso(t),
        None if upload_date.len() == 8 => format!("{}-{}-{}", &upload_date[..4], &upload_date[4..6], &upload_date[6..]),
        None => String::new(),
    };
    let description = s(info, "description").to_string();
    json!({
        "id": s(info, "id"),
        "title": s(info, "title"),
        "url": if s(info, "webpage_url").is_empty() { url } else { s(info, "webpage_url") },
        "site": s(info, "extractor_key"),
        "created": created,
        "upload_date": upload_date,
        "duration_s": num(info, "duration"),
        "language": s(info, "language"),
        "live_status": s(info, "live_status"),
        "availability": s(info, "availability"),
        "age_limit": num(info, "age_limit"),
        "stats": {
            "views": num(info, "view_count"),
            "likes": num(info, "like_count"),
            "comments": num(info, "comment_count"),
            "reposts": num(info, "repost_count"),
        },
        "author": {
            "name": if s(info, "channel").is_empty() { s(info, "uploader") } else { s(info, "channel") },
            "uploader": s(info, "uploader"),
            "uploader_id": s(info, "uploader_id"),
            "channel_id": s(info, "channel_id"),
            "url": if s(info, "channel_url").is_empty() { s(info, "uploader_url") } else { s(info, "channel_url") },
            "followers": num(info, "channel_follower_count"),
            "verified": info.get("channel_is_verified"),
        },
        "description": description,
        "description_contacts": crate::tiktok::analysis::detect_contacts(&description),
        "tags": info.get("tags").cloned().unwrap_or(json!([])),
        "categories": info.get("categories").cloned().unwrap_or(json!([])),
        "chapters": chapters,
        "thumbnail": s(info, "thumbnail"),
        "subtitles_manual": subs("subtitles"),
        "subtitles_auto_count": subs("automatic_captions").len(),
        "music": {"track": s(info, "track"), "artist": s(info, "artist")},
    })
}

fn analyze(ctx: &Ctx, url: &str) -> Result<Value> {
    let args = ctx.args;
    let started = Instant::now();
    let mut timing = serde_json::Map::new();
    let warnings = Mutex::new(Vec::<String>::new());
    let warn = |w: String| warnings.lock().unwrap().push(w);

    let t = Instant::now();
    ctx.say(&format!("metadatos: {url}"));
    let info = fetch_info(ctx, url)?;
    timing.insert("metadata_s".into(), json!(r2(t.elapsed().as_secs_f64())));
    if s(&info, "live_status") == "is_live" {
        return Err(value_error("el video está en vivo; usa `realtime` o espera a que termine la transmisión"));
    }
    let video_url = if s(&info, "webpage_url").is_empty() { url.to_string() } else { s(&info, "webpage_url").to_string() };
    let duration = info.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    let want_frames = match args.frames.as_str() {
        "on" => true,
        "off" => false,
        _ => duration > 0.0 && duration <= AUTO_FRAMES_MAX_S,
    };
    if args.frames == "auto" && duration > AUTO_FRAMES_MAX_S {
        warn(format!("video de {:.0} min: sin cuadros clave (usa --frames on para forzarlos)", duration / 60.0));
    }
    let id = s(&info, "id").to_string();
    let tmp = tempfile::Builder::new().prefix("transcriptex-video-").tempdir()?;

    // Transcripción por subtítulos (rápida) antes de decidir si hace falta descargar audio.
    let mut segments: Vec<Value> = Vec::new();
    let (mut transcript_source, mut transcript_language, mut transcript_error) = (String::new(), String::new(), String::new());
    if args.source == "auto" || args.source == "subtitles" {
        let mut prefs: Vec<String> = args.lang_priority.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
        if prefs.is_empty() {
            prefs = if args.language.is_empty() { vec!["es".into(), "en".into()] } else { vec![args.language.clone()] };
        }
        let t = Instant::now();
        match select_subtitle_track(&info, &prefs) {
            Some(track) => match crate::net::client()?.get(&track.url).send().and_then(|r| r.error_for_status()).and_then(|r| r.bytes()) {
                Ok(data) => match parse_subtitle_segments(&data, &track.ext) {
                    Ok(segs) => {
                        segments = segs.iter().map(|x| json!({"start": r2(x.start), "end": r2(x.end), "text": x.text})).collect();
                        transcript_source = format!("subtitles:{}", track.source);
                        transcript_language = track.language.clone();
                    }
                    Err(e) => transcript_error = format!("subtítulos ilegibles: {e:#}"),
                },
                Err(e) => transcript_error = format!("subtítulos no descargados: {e}"),
            },
            None => transcript_error = "sin subtítulos".into(),
        }
        timing.insert("subtitles_s".into(), json!(r2(t.elapsed().as_secs_f64())));
        if segments.is_empty() && args.source == "subtitles" {
            warn(format!("--source subtitles: {transcript_error}"));
        }
    }
    let need_asr = segments.is_empty() && (args.source == "auto" || args.source == "asr");
    let need_video = want_frames || args.save_media == "video";
    let need_download = need_asr || need_video || args.save_media == "audio";

    let mut frames: Vec<Frame> = Vec::new();
    let mut frame_stats = json!({});
    let mut comments_info: Option<Value> = None;
    let mut media_path: Option<PathBuf> = None;

    std::thread::scope(|scope| -> Result<()> {
        let expected_comments = info.get("comment_count").and_then(Value::as_i64).unwrap_or(0);
        let comments_url = video_url.clone();
        let comments_handle = (args.max_comments > 0).then(|| scope.spawn(move || {
            let t = Instant::now();
            let mut result = fetch_comments(ctx, &comments_url, args.max_comments);
            // YouTube a veces responde sin comentarios (respuesta degradada): un reintento.
            let empty = |r: &Result<Value>| r.as_ref().map(|v| v.get("comments").and_then(Value::as_array).map(|a| a.is_empty()).unwrap_or(true)).unwrap_or(true);
            if expected_comments > 0 && empty(&result) {
                std::thread::sleep(std::time::Duration::from_secs(3));
                result = fetch_comments(ctx, &comments_url, args.max_comments);
            }
            (result, t.elapsed().as_secs_f64())
        }));
        if need_download {
            if need_video {
                tools::ffmpeg(ctx.quiet)?; // yt-dlp necesita ffmpeg para unir video+audio
            }
            let t = Instant::now();
            let format = if need_video {
                "bv*[height<=720][vcodec^=avc1]+ba[ext=m4a]/bv*[height<=720]+ba/b[height<=720]/b"
            } else {
                "bestaudio[ext=m4a]/bestaudio/best"
            };
            let extra: &[&str] = if need_video { &["--merge-output-format", "mp4"] } else { &[] };
            ytdlp::download(&video_url, &ctx.yt, format, &tmp.path().join("media.%(ext)s"), extra)?;
            let media = std::fs::read_dir(tmp.path())?.flatten().map(|e| e.path())
                .find(|p| p.file_stem().map(|x| x == "media").unwrap_or(false)
                    && !p.extension().map(|e| e == "part" || e == "ytdl").unwrap_or(false))
                .context("yt-dlp no descargó el medio")?;
            timing.insert("download_s".into(), json!(r2(t.elapsed().as_secs_f64())));
            ctx.say(&format!("{id}: descargado ({} MB)", media.metadata().map(|m| m.len() / 1_048_576).unwrap_or(0)));
            let frames_handle = want_frames.then(|| {
                let media = media.clone();
                let fps = if duration > 0.0 { (MAX_SAMPLES / duration).min(2.0) } else { 2.0 };
                scope.spawn(move || -> Result<(Vec<Frame>, keyframes::KeyframeStats, f64, f64)> {
                    let t = Instant::now();
                    let ocr = ctx.ocr()?;
                    let (f, st) = keyframes::extract_keyframes(&media, args.max_frames, fps, &ocr, &[], ctx.quiet)?;
                    Ok((f, st, t.elapsed().as_secs_f64(), fps))
                })
            });
            if need_asr {
                let t = Instant::now();
                let result = audio::load_16k_mono(&media, ctx.quiet).and_then(|samples| {
                    let opts = TranscribeOptions {
                        language: Some(args.language.clone()).filter(|l| !l.is_empty()),
                        beam_size: args.beam_size.max(1),
                        vad: !args.no_vad,
                        ..Default::default()
                    };
                    ctx.engine.lock().unwrap().transcribe(&samples, &opts)
                });
                match result {
                    Ok(out) => {
                        segments = out.segments.iter().map(|x| json!({"start": r2(x.start), "end": r2(x.end), "text": x.text})).collect();
                        transcript_source = format!("asr:{}", ctx.engine.lock().unwrap().model_name);
                        transcript_language = out.language;
                        transcript_error.clear();
                    }
                    Err(e) => {
                        transcript_error = format!("{e:#}");
                        warn(format!("transcripción falló: {e:#}"));
                    }
                }
                timing.insert("transcribe_s".into(), json!(r2(t.elapsed().as_secs_f64())));
            }
            if let Some(h) = frames_handle {
                match h.join().unwrap() {
                    Ok((f, st, secs, fps)) => {
                        frames = f;
                        frame_stats = json!({"duration_s": r2(st.duration_s), "samples": st.samples, "candidates": st.candidates,
                                             "selected": st.selected, "sample_fps": r2(fps)});
                        timing.insert("frames_s".into(), json!(r2(secs)));
                    }
                    Err(e) => warn(format!("cuadros clave fallaron: {e:#}")),
                }
            }
            media_path = Some(media);
        }
        if let Some(h) = comments_handle {
            match h.join().unwrap() {
                (Ok(v), secs) => {
                    comments_info = Some(v);
                    timing.insert("comments_s".into(), json!(r2(secs)));
                }
                (Err(e), _) => warn(format!("comentarios no disponibles: {e:#}")),
            }
        }
        Ok(())
    })?;

    let metadata = build_metadata(&info, &video_url);
    let site = slug(&s(&info, "extractor_key").to_lowercase(), 30);
    let author = slug(metadata["author"]["name"].as_str().unwrap_or(""), 60);
    let date = metadata["created"].as_str().filter(|d| d.len() >= 10).map(|d| d[..10].to_string()).unwrap_or("sin-fecha".into());
    let dir = ctx.root.join(&site).join(&author).join(format!("{date}_{}", slug(&id, 40)));
    std::fs::create_dir_all(&dir)?;
    let mut files = serde_json::Map::new();
    write_json(&dir.join("metadata.json"), &metadata)?;
    files.insert("metadata".into(), json!("metadata.json"));

    // Miniatura (mejor esfuerzo).
    if let Some(thumb) = metadata["thumbnail"].as_str().filter(|t| t.starts_with("http")) {
        if let Ok(bytes) = crate::net::get_bytes(thumb) {
            if let Ok(img) = image::load_from_memory(&bytes) {
                let mut buf = Vec::new();
                if image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 90).encode_image(&img.to_rgb8()).is_ok() {
                    std::fs::write(dir.join("miniatura.jpg"), buf)?;
                    files.insert("thumbnail".into(), json!("miniatura.jpg"));
                }
            }
        }
    }

    let transcript_text = segments.iter().filter_map(|x| x["text"].as_str()).collect::<Vec<_>>().join(" ");
    if !segments.is_empty() {
        write_transcripts(&dir, &segments)?;
        files.insert("transcript".into(), json!({"txt": "transcripcion.txt", "srt": "transcripcion.srt", "vtt": "transcripcion.vtt",
                                                 "json": "transcripcion.json", "plain": "texto.txt"}));
    }

    let mut frames_report = json!({"stats": frame_stats, "frames": [], "on_screen_text": []});
    if !frames.is_empty() {
        let fdir = dir.join("frames");
        let _ = std::fs::remove_dir_all(&fdir);
        frames_report["frames"] = json!(keyframes::save_frames(&frames, &fdir)?);
        let title: String = format!("{} · {} · {}", metadata["author"]["name"].as_str().unwrap_or(""), metadata["title"].as_str().unwrap_or(""), date)
            .chars().take(110).collect();
        keyframes::contact_sheet(&frames, &fdir.join("contact_sheet.jpg"), &title)?;
        frames_report["contact_sheet"] = json!("frames/contact_sheet.jpg");
        frames_report["on_screen_text"] = json!(keyframes::consolidate_text(&frames));
        write_json(&dir.join("frames.json"), &frames_report)?;
        files.insert("frames".into(), json!("frames/"));
        files.insert("contact_sheet".into(), json!("frames/contact_sheet.jpg"));
        files.insert("frames_json".into(), json!("frames.json"));
    }

    let mut comments_report = Value::Null;
    if let Some(ci) = &comments_info {
        let channel_id = metadata["author"]["channel_id"].as_str().unwrap_or("");
        let raw = comments_from_ytdlp(ci, channel_id);
        let tree = build_comment_tree(&raw, channel_id, "");
        // Total que muestra el sitio (metadatos), no la cantidad descargada.
        let summary = summarize_comments(&tree, info.get("comment_count").and_then(Value::as_i64));
        comments_report = json!({"summary": summary, "tree": tree, "max_requested": args.max_comments});
        write_json(&dir.join("comentarios.json"), &comments_report)?;
        let md_meta = json!({"author": {"username": metadata["author"]["name"]}, "id": metadata["id"]});
        write_atomic(&dir.join("comentarios.md"), render_comments_md(&md_meta, &tree).as_bytes())?;
        files.insert("comments".into(), json!("comentarios.json"));
        files.insert("comments_md".into(), json!("comentarios.md"));
    }

    let screen: Vec<String> = frames_report["on_screen_text"].as_array().into_iter().flatten()
        .filter_map(|x| x["text"].as_str().map(str::to_string)).collect();
    let all_text = [metadata["title"].as_str().unwrap_or(""), metadata["description"].as_str().unwrap_or(""),
                    &screen.join("\n"), &transcript_text].join("\n");
    let detected = keyframes::detect_entities(&all_text);

    if let Some(media) = &media_path {
        let keep = match args.save_media.as_str() {
            "video" => true,
            "audio" => true,
            _ => false,
        };
        if keep {
            let ext = media.extension().and_then(|e| e.to_str()).unwrap_or("bin");
            let target = dir.join(format!("{}.{ext}", if args.save_media == "video" { "video" } else { "audio" }));
            std::fs::copy(media, &target)?;
            files.insert("media".into(), json!(target.file_name().unwrap().to_string_lossy()));
        }
    }
    files.insert("summary_md".into(), json!("RESUMEN.md"));
    files.insert("analysis".into(), json!("analisis.json"));
    timing.insert("total_s".into(), json!(r2(started.elapsed().as_secs_f64())));
    let report = json!({
        "success": true,
        "analysis_version": 1,
        "tool": format!("transcriptex {}", env!("CARGO_PKG_VERSION")),
        "generated_at": now_lima_iso(),
        "input_url": url,
        "output_dir": dir.display().to_string(),
        "files": files,
        "metadata": metadata,
        "transcript": {"source": transcript_source, "language": transcript_language, "error": transcript_error,
                       "segments": segments, "text": transcript_text},
        "frames": frames_report,
        "comments": comments_report,
        "detected": detected,
        "warnings": warnings.into_inner().unwrap(),
        "timing": timing,
    });
    write_atomic(&dir.join("RESUMEN.md"), render_summary_md(&report).as_bytes())?;
    write_json(&dir.join("analisis.json"), &report)?;
    ctx.say(&format!("{id}: listo en {:.1} s → {}", started.elapsed().as_secs_f64(), dir.display()));
    Ok(report)
}

pub fn write_transcripts(dir: &Path, segments: &[Value]) -> Result<()> {
    let get = |x: &Value, k: &str| x[k].as_f64().unwrap_or(0.0);
    let text = |x: &Value| x["text"].as_str().unwrap_or("").to_string();
    write_json(&dir.join("transcripcion.json"), &segments)?;
    let txt: String = segments.iter().map(|x| format!("[{}] {}\n", mmss(get(x, "start")), text(x))).collect();
    write_atomic(&dir.join("transcripcion.txt"), txt.as_bytes())?;
    let srt: String = segments.iter().enumerate().map(|(i, x)| format!("{}\n{} --> {}\n{}\n\n", i + 1,
        format_timestamp(get(x, "start"), ','), format_timestamp(get(x, "end"), ','), text(x))).collect();
    write_atomic(&dir.join("transcripcion.srt"), srt.as_bytes())?;
    let vtt: String = std::iter::once("WEBVTT\n\n".to_string()).chain(segments.iter().map(|x| format!("{} --> {}\n{}\n\n",
        format_timestamp(get(x, "start"), '.'), format_timestamp(get(x, "end"), '.'), text(x)))).collect();
    write_atomic(&dir.join("transcripcion.vtt"), vtt.as_bytes())?;
    // Prosa limpia: párrafo nuevo tras pausas de 3 s o más.
    let mut paragraphs: Vec<Vec<String>> = vec![vec![]];
    let mut prev: Option<f64> = None;
    for x in segments {
        if let Some(p) = prev {
            if get(x, "start") - p >= 3.0 {
                paragraphs.push(vec![]);
            }
        }
        paragraphs.last_mut().unwrap().push(text(x));
        prev = Some(get(x, "end"));
    }
    let plain: Vec<String> = paragraphs.iter().filter(|p| !p.is_empty()).map(|p| p.join(" ")).collect();
    write_atomic(&dir.join("texto.txt"), (plain.join("\n\n") + "\n").as_bytes())?;
    Ok(())
}

/// Duración legible: `MM:SS` o `H:MM:SS`.
pub fn fmt_duration(seconds: f64) -> String {
    let t = seconds.max(0.0).round() as u64;
    let (h, m, sec) = (t / 3600, (t % 3600) / 60, t % 60);
    if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m:02}:{sec:02}") }
}

fn fmt_int(v: &Value) -> String {
    match v.as_i64() {
        Some(n) => {
            let digits = n.to_string();
            let mut out = String::new();
            for (k, ch) in digits.chars().enumerate() {
                if k > 0 && (digits.len() - k) % 3 == 0 {
                    out.push(' ');
                }
                out.push(ch);
            }
            out
        }
        None => "—".into(),
    }
}

pub fn render_summary_md(report: &Value) -> String {
    let m = &report["metadata"];
    let a = &m["author"];
    let st = &m["stats"];
    let q = |t: &str| collapse_ws(t);
    let mut out = vec![
        format!("# {}", m["title"].as_str().unwrap_or("")), String::new(),
        format!("<{}>  ", m["url"].as_str().unwrap_or("")),
        format!("Sitio: **{}** · Publicado: **{}** · Duración: **{}**", m["site"].as_str().unwrap_or(""),
                m["created"].as_str().map(|d| d.chars().take(16).collect::<String>().replace('T', " ")).filter(|d| !d.is_empty()).unwrap_or("—".into()),
                m["duration_s"].as_f64().map(fmt_duration).unwrap_or("—".into())),
        String::new(), "## Números".into(), String::new(),
        "| Vistas | Likes | Comentarios | Seguidores del canal |".into(), "|---|---|---|---|".into(),
        format!("| {} | {} | {} | {} |", fmt_int(&st["views"]), fmt_int(&st["likes"]), fmt_int(&st["comments"]), fmt_int(&a["followers"])),
        String::new(), "## Autor".into(), String::new(),
        format!("- **{}** {}", a["name"].as_str().unwrap_or(""), a["url"].as_str().map(|u| format!("<{u}>")).unwrap_or_default()),
    ];
    let desc = m["description"].as_str().unwrap_or("");
    out.extend([String::new(), "## Descripción".into(), String::new(),
                if desc.is_empty() { "—".into() } else { desc.lines().map(str::trim_end).collect::<Vec<_>>().join("  \n") }, String::new()]);
    let tags: Vec<&str> = m["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).take(30).collect();
    if !tags.is_empty() {
        out.extend([format!("Etiquetas: {}", tags.join(", ")), String::new()]);
    }
    if let Some(ch) = m["chapters"].as_array().filter(|c| !c.is_empty()) {
        out.extend(["## Capítulos".into(), String::new()]);
        out.extend(ch.iter().map(|c| format!("- `{}` {}", c["timestamp"].as_str().unwrap_or(""), c["title"].as_str().unwrap_or(""))));
        out.push(String::new());
    }
    let det = &report["detected"];
    let labels = [("precios", "Precios"), ("telefonos", "Teléfonos"), ("codigos", "Códigos"), ("ruc", "RUC")];
    if labels.iter().any(|(k, _)| det[*k].as_array().map(|x| !x.is_empty()).unwrap_or(false)) {
        out.extend(["## Datos detectados (título + descripción + pantalla + audio)".into(), String::new()]);
        for (k, label) in labels {
            let vals: Vec<&str> = det[k].as_array().into_iter().flatten().filter_map(Value::as_str).take(15).collect();
            if !vals.is_empty() {
                out.push(format!("- **{label}:** {}", vals.join(", ")));
            }
        }
        out.push(String::new());
    }
    let frames = &report["frames"];
    if let Some(list) = frames["frames"].as_array().filter(|l| !l.is_empty()) {
        out.extend(["## Cuadros clave".into(), String::new(), "![Hoja de contacto](frames/contact_sheet.jpg)".into(), String::new(),
                    "| # | Segundo | Texto en pantalla (OCR) | Archivo |".into(), "|---|---|---|---|".into()]);
        for f in list {
            let text: String = q(f["ocr_text"].as_str().unwrap_or("")).replace('|', "/").chars().take(160).collect();
            out.push(format!("| {} | {} | {} | [ver]({}) |", f["index"], f["timestamp"].as_str().unwrap_or(""),
                             if text.is_empty() { "—".into() } else { text }, f["file"].as_str().unwrap_or("")));
        }
        out.push(String::new());
    }
    let t = &report["transcript"];
    out.extend([format!("## Transcripción ({})", if t["source"].as_str().unwrap_or("").is_empty() { "—" } else { t["source"].as_str().unwrap() }), String::new()]);
    match t["segments"].as_array().filter(|x| !x.is_empty()) {
        Some(segs) => {
            out.push("Archivos: `transcripcion.txt` (con tiempos), `texto.txt` (prosa), `.srt`, `.vtt`, `.json`.".into());
            out.push(String::new());
            out.extend(segs.iter().take(400).map(|x| format!("- `[{}]` {}", mmss(x["start"].as_f64().unwrap_or(0.0)), x["text"].as_str().unwrap_or(""))));
            if segs.len() > 400 {
                out.push(format!("- … ({} segmentos más en transcripcion.txt)", segs.len() - 400));
            }
        }
        None => out.push(format!("_Sin transcripción_{}", t["error"].as_str().filter(|e| !e.is_empty()).map(|e| format!(": {e}")).unwrap_or_default())),
    }
    out.push(String::new());
    if let Some(cs) = report["comments"].get("summary") {
        let i = |k: &str| cs[k].as_i64().unwrap_or(0);
        out.extend(["## Comentarios".into(), String::new(),
            format!("- Obtenidos: **{}** ({} de primer nivel + {} respuestas) · el sitio reporta {} · límite pedido {}",
                    i("total_fetched"), i("top_level"), i("replies_fetched"), fmt_int(&cs["total_reported_by_tiktok"]), report["comments"]["max_requested"]),
            format!("- Preguntas de primer nivel: **{}** · respondidas por el autor: {} · **sin respuesta: {}**",
                    i("questions_top_level"), i("questions_answered_by_creator"), i("questions_unanswered_by_creator")),
            String::new(), "| Categoría | Todos los niveles | Primer nivel |".into(), "|---|---|---|".into()]);
        for (k, label) in CATEGORIES {
            out.push(format!("| {label} | {} | {} |", cs["categories_all_messages"][k], cs["categories_top_level"][k]));
        }
        out.push(String::new());
        for (title, key) in [("Comentarios con más likes", "top_liked"), ("Preguntas sin respuesta del autor", "unanswered_questions")] {
            if let Some(list) = cs[key].as_array().filter(|l| !l.is_empty()) {
                out.extend([format!("### {title}"), String::new()]);
                out.extend(list.iter().take(10).map(|c| format!("- {} ({} ♥): {}", c["user"].as_str().unwrap_or(""), c["likes"], q(c["text"].as_str().unwrap_or("")))));
                out.push(String::new());
            }
        }
        out.extend(["Árbol completo: [comentarios.md](comentarios.md) · datos: `comentarios.json`".into(), String::new()]);
    }
    if let Some(w) = report["warnings"].as_array().filter(|w| !w.is_empty()) {
        out.extend(["## Avisos".into(), String::new()]);
        out.extend(w.iter().filter_map(Value::as_str).map(|x| format!("- {x}")));
        out.push(String::new());
    }
    out.extend(["---".into(), format!("Generado por {} video · {}", report["tool"].as_str().unwrap_or("transcriptex"),
                                       report["generated_at"].as_str().unwrap_or("")), String::new()]);
    out.join("\n")
}

fn compact(r: &Value) -> Value {
    if r["success"] != true {
        return r.clone();
    }
    let m = &r["metadata"];
    let dir = Path::new(r["output_dir"].as_str().unwrap_or(""));
    json!({
        "success": true, "id": m["id"], "title": m["title"], "url": m["url"], "site": m["site"], "author": m["author"]["name"],
        "output_dir": r["output_dir"], "summary_md": dir.join("RESUMEN.md").display().to_string(),
        "analysis_json": dir.join("analisis.json").display().to_string(),
        "transcript_txt": r["files"]["transcript"]["txt"].as_str().map(|f| dir.join(f).display().to_string()),
        "plain_text": r["files"]["transcript"]["plain"].as_str().map(|f| dir.join(f).display().to_string()),
        "transcript_source": r["transcript"]["source"], "transcript_segments": r["transcript"]["segments"].as_array().map(|a| a.len()).unwrap_or(0),
        "duration_s": m["duration_s"], "stats": m["stats"],
        "frames": r["frames"]["frames"].as_array().map(|a| a.len()).unwrap_or(0),
        "comments_fetched": r["comments"]["summary"].get("total_fetched"),
        "detected": r["detected"], "warnings": r["warnings"], "timing": r["timing"],
    })
}

/// `indice.md` con todos los videos analizados bajo la raíz.
pub fn write_index(root: &Path) -> Result<Option<PathBuf>> {
    let mut rows = Vec::new();
    for entry in walkdir::WalkDir::new(root).min_depth(4).max_depth(4).into_iter().flatten() {
        if entry.file_name() != "analisis.json" {
            continue;
        }
        let Ok(data) = std::fs::read(entry.path()) else { continue };
        let Ok(d) = serde_json::from_slice::<Value>(&data) else { continue };
        let m = &d["metadata"];
        let rel = entry.path().parent().unwrap().strip_prefix(root).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
        let created = m["created"].as_str().unwrap_or("").to_string();
        let title: String = m["title"].as_str().unwrap_or("").replace('|', "/").chars().take(80).collect();
        rows.push((created.clone(), format!("| {} | {} | {} | [{}]({rel}/RESUMEN.md) | {} | {} |",
            created.get(..10).unwrap_or(""), m["site"].as_str().unwrap_or(""), m["author"]["name"].as_str().unwrap_or("").replace('|', "/"),
            title, m["duration_s"].as_f64().map(fmt_duration).unwrap_or("—".into()), fmt_int(&m["stats"]["views"]))));
    }
    if rows.is_empty() {
        return Ok(None);
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    let mut lines = vec!["# Videos analizados".to_string(), String::new(),
                         "| Fecha | Sitio | Autor | Video | Duración | Vistas |".into(), "|---|---|---|---|---|---|".into()];
    lines.extend(rows.into_iter().map(|(_, r)| r));
    let path = root.join("indice.md");
    write_atomic(&path, (lines.join("\n") + "\n").as_bytes())?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(fmt_duration(69.0), "01:09");
        assert_eq!(fmt_duration(2895.0), "48:15");
        assert_eq!(fmt_duration(3723.4), "1:02:03");
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Canal Ñandú / Oficial!!", 60), "Canal_Ñandú_Oficial");
        assert_eq!(slug("", 10), "desconocido");
        assert_eq!(slug("abcdef", 3), "abc");
    }

    #[test]
    fn youtube_comment_tree() {
        let info = json!({"comments": [
            {"id": "A", "parent": "root", "text": "¿precio?", "author": "@ana", "author_id": "u1", "timestamp": 100, "like_count": 3},
            {"id": "A.r1", "parent": "A", "text": "S/25", "author": "@canal", "author_id": "UC1", "author_is_uploader": true, "timestamp": 200},
            {"id": "B", "parent": "root", "text": "genial", "author": "@leo", "author_id": "u2", "timestamp": 50, "is_pinned": true}
        ]});
        let roots = comments_from_ytdlp(&info, "UC1");
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].replies.len(), 1);
        assert_eq!(roots[0].user.username, "ana");
        let tree = build_comment_tree(&roots, "UC1", "");
        assert_eq!(tree[0]["cid"], "B");
        assert_eq!(tree[1]["creator_replied"], true);
        assert_eq!(tree[0]["pinned_by_creator"], true);
    }

    #[test]
    fn metadata_and_outputs() {
        let info = json!({"id": "abc123XYZ_9", "title": "Demo", "webpage_url": "https://www.youtube.com/watch?v=abc123XYZ_9",
                          "extractor_key": "Youtube", "timestamp": 1796951964, "duration": 125, "view_count": 1000,
                          "channel": "Canal", "channel_follower_count": 5000, "description": "WhatsApp 987 654 321",
                          "chapters": [{"start_time": 0.0, "end_time": 60.0, "title": "Intro"}],
                          "subtitles": {"es": [{"url": "x"}]}, "tags": ["a", "b"]});
        let m = build_metadata(&info, "u");
        assert_eq!(m["created"], "2026-12-10T20:19:24-05:00");
        assert_eq!(m["author"]["followers"], 5000);
        assert_eq!(m["chapters"][0]["timestamp"], "00:00.0");
        assert_eq!(m["subtitles_manual"], json!(["es"]));
        assert_eq!(m["description_contacts"]["phones"], json!(["987654321"]));
        let dir = tempfile::tempdir().unwrap();
        let segs = vec![json!({"start": 0.0, "end": 1.0, "text": "Hola"}), json!({"start": 5.0, "end": 6.0, "text": "Chau"})];
        write_transcripts(dir.path(), &segs).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("texto.txt")).unwrap(), "Hola\n\nChau\n");
        assert!(std::fs::read_to_string(dir.path().join("transcripcion.vtt")).unwrap().starts_with("WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHola"));
        let report = json!({"metadata": m, "transcript": {"source": "subtitles:manual", "segments": segs}, "frames": {}, "comments": null,
                            "detected": {"telefonos": ["987654321"]}, "warnings": [], "tool": "transcriptex", "generated_at": "x"});
        let md = render_summary_md(&report);
        assert!(md.contains("# Demo") && md.contains("Capítulos") && md.contains("987654321") && md.contains("5 000"), "{md}");
    }
}
