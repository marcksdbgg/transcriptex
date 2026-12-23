//! `tiktok` — análisis completo de links de TikTok en una carpeta ordenada por video.
//!
//! Por video: `metadata.json`, `transcripcion.(txt|srt|json)`, `frames/` (cuadros clave + OCR +
//! `contact_sheet.jpg`), `frames.json`, `comentarios.(json|md)`, `analisis.json` y `RESUMEN.md`.
//! Comentarios (red), cuadros+OCR (CPU) y transcripción (GPU/CPU) corren en paralelo.
pub mod analysis;
pub mod client;
pub mod keyframes;

use crate::asr::{AsrEngine, TranscribeOptions};
use crate::report::{Outcome, ReportFlags, EXIT_FATAL, EXIT_OK, EXIT_WARNINGS};
use crate::util::{mmss, now_lima_iso, write_atomic, write_json};
use crate::{audio, info, out, ytdlp};
use analysis::*;
use anyhow::{Context, Result};
use client::{TikTokClient, TikTokRef};
use keyframes::{Frame, Ocr};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const EPILOG: &str = "Examples:
  transcriptex tiktok https://www.tiktok.com/@cuenta/video/123 -o ./tiktok
  transcriptex tiktok URL1 URL2 --json
  transcriptex tiktok https://www.tiktok.com/@cuenta --top 5 --scan 40
  transcriptex https://www.tiktok.com/@cuenta/video/123        (atajo)

Salida por video: <output>/@cuenta/AAAA-MM-DD_id/ con RESUMEN.md, analisis.json, metadata.json,
transcripcion.*, frames/ (+ contact_sheet.jpg), frames.json, comentarios.json y comentarios.md.
Sin navegador ni inicio de sesión: página pública, API pública de comentarios y yt-dlp.

Exit codes:
  0  todo OK
  1  error fatal
  2  algún link falló";

#[derive(Debug, Clone, clap::Args)]
#[command(about = "Full TikTok analysis: metadata, transcript, OCR keyframes and threaded comments.", after_help = EPILOG)]
pub struct TiktokArgs {
    /// Links de TikTok: video, foto/carrusel, perfil o link corto.
    #[arg(required = true)]
    pub inputs: Vec<String>,
    /// Carpeta raíz de salida. Se crea @cuenta/AAAA-MM-DD_id/ por video.
    #[arg(short, long, default_value = "output/tiktok", env = "TRANSCRIPTEX_TIKTOK_OUTPUT")]
    pub output: String,
    /// Máximo de cuadros clave por video.
    #[arg(long, default_value_t = 12, env = "TRANSCRIPTEX_MAX_FRAMES")]
    pub max_frames: usize,
    /// Muestras por segundo para buscar cuadros.
    #[arg(long, default_value_t = 2.0)]
    pub sample_fps: f64,
    /// Perfiles: cuántos videos más vistos analizar.
    #[arg(long, default_value_t = 5)]
    pub top: usize,
    /// Perfiles: cuántos videos recientes revisar para elegir los más vistos.
    #[arg(long, default_value_t = 30)]
    pub scan: usize,
    /// Límite de comentarios de primer nivel (0 = todos).
    #[arg(long, default_value_t = 0)]
    pub max_comments: usize,
    /// No bajar las respuestas de los comentarios.
    #[arg(long)]
    pub no_replies: bool,
    /// Omitir comentarios.
    #[arg(long)]
    pub no_comments: bool,
    /// Omitir cuadros clave y OCR.
    #[arg(long)]
    pub no_frames: bool,
    /// Omitir la transcripción.
    #[arg(long)]
    pub no_transcribe: bool,
    /// Guardar el video descargado en la carpeta.
    #[arg(long)]
    pub keep_video: bool,
    /// Idioma del audio (vacío = autodetectar).
    #[arg(long, default_value = "es", env = "TRANSCRIPTEX_LANGUAGE")]
    pub language: String,
    /// Modelo Whisper.
    #[arg(long, default_value = "large-v3-turbo", env = "TRANSCRIPTEX_MODEL")]
    pub model: String,
    /// Dispositivo de inferencia.
    #[arg(long, default_value = "auto", value_parser = ["auto", "cuda", "cpu"], env = "TRANSCRIPTEX_DEVICE")]
    pub device: String,
    /// Beam search.
    #[arg(long, default_value_t = 1, env = "TRANSCRIPTEX_BEAM_SIZE")]
    pub beam_size: usize,
    /// Salida detallada.
    #[arg(long)]
    pub verbose: bool,
    #[command(flatten)]
    pub report: ReportFlags,
}

struct Ctx<'a> {
    args: &'a TiktokArgs,
    root: PathBuf,
    client: TikTokClient,
    engine: Mutex<AsrEngine>,
    ocr: Mutex<Option<std::sync::Arc<Ocr>>>,
    quiet: bool,
}

impl Ctx<'_> {
    fn say(&self, msg: &str) {
        if !self.args.report.quiet {
            info!("  [tiktok] {msg}");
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

pub fn execute(args: &TiktokArgs) -> Result<Outcome> {
    if args.max_frames < 1 {
        return Err(crate::report::value_error("--max-frames must be at least 1"));
    }
    let quiet = args.report.quiet || args.report.json;
    let root = std::path::absolute(&args.output)?;
    let ctx = Ctx {
        args,
        root: root.clone(),
        client: TikTokClient::new()?,
        engine: Mutex::new(AsrEngine::new(&args.model, &args.device, quiet && !args.verbose, args.verbose)),
        ocr: Mutex::new(None),
        quiet,
    };
    let mut seen = std::collections::HashSet::new();
    let inputs: Vec<&String> = args.inputs.iter().filter(|i| seen.insert(i.as_str())).collect();
    let (refs, profiles) = expand(&ctx, &inputs)?;
    let mut results = Vec::new();
    for r in &refs {
        match analyze(&ctx, r) {
            Ok(rep) => results.push(rep),
            Err(err) => {
                info!("  [tiktok] Falló {}: {err:#}", r.url);
                results.push(json!({"success": false, "input_url": r.url, "error": format!("{err:#}"),
                                    "error_type": crate::report::error_type(&err)}));
            }
        }
        if crate::report::interrupted() {
            return Err(crate::report::interrupted_error());
        }
    }
    for p in &profiles {
        write_json(&root.join(format!("@{}", p["username"].as_str().unwrap_or(""))).join("perfil.json"), p)?;
    }
    let index = write_index(&root)?;
    let ok = results.iter().filter(|r| r["success"] == true).count();
    let failed = results.len() - ok;
    if args.report.print_summary() {
        out!();
        for r in &results {
            if r["success"] == true {
                out!("  OK  @{} {} → {}", r["metadata"]["author"]["username"].as_str().unwrap_or(""),
                     r["metadata"]["id"].as_str().unwrap_or(""), Path::new(r["output_dir"].as_str().unwrap_or("")).join("RESUMEN.md").display());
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
        "profiles": profiles.iter().map(|p| json!({"username": p["username"], "scanned": p["scanned"], "selected": p["selected"]})).collect::<Vec<_>>(),
        "results": results.iter().map(compact).collect::<Vec<_>>(),
    }), code))
}

fn expand(ctx: &Ctx, inputs: &[&String]) -> Result<(Vec<TikTokRef>, Vec<Value>)> {
    let resolver = |u: &str| ctx.client.resolve(u);
    let mut refs: Vec<TikTokRef> = Vec::new();
    let mut profiles = Vec::new();
    for raw in inputs {
        let r = client::parse_tiktok_url(raw, &resolver)?;
        if r.kind != "profile" {
            refs.push(r);
            continue;
        }
        ctx.say(&format!("perfil @{}: revisando sus últimos {} videos", r.username, ctx.args.scan));
        let videos = client::list_profile_videos(&r.username, ctx.args.scan, ctx.quiet)?;
        let top = client::pick_top_videos(&videos, ctx.args.top);
        for v in &top {
            refs.push(client::parse_tiktok_url(&v.url, &resolver)?);
        }
        profiles.push(json!({"username": r.username, "scanned": videos.len(), "videos": videos,
                             "selected": top.iter().map(|v| v.id.clone()).collect::<Vec<_>>()}));
    }
    let mut seen = std::collections::HashSet::new();
    refs.retain(|r| seen.insert(r.item_id.clone()));
    Ok((refs, profiles))
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn analyze(ctx: &Ctx, r: &TikTokRef) -> Result<Value> {
    let args = ctx.args;
    let started = Instant::now();
    let mut timing = serde_json::Map::new();
    let warnings = Mutex::new(Vec::<String>::new());
    let warn = |w: String| warnings.lock().unwrap().push(w);

    let t = Instant::now();
    let item = match ctx.client.fetch_item(&r.url) {
        Ok(i) => i,
        Err(e) => {
            warn(format!("página del video no disponible: {e:#}"));
            None
        }
    };
    if item.is_none() {
        warn("sin JSON de la página: seguidores, bio y texto oficial en pantalla pueden faltar".into());
    }
    timing.insert("page_s".into(), json!(r2(t.elapsed().as_secs_f64())));
    let item_id = item.as_ref().and_then(|i| i["id"].as_str()).unwrap_or(&r.item_id).to_string();
    let carousel = item.as_ref().and_then(|i| i.pointer("/imagePost/images")).and_then(Value::as_array).map(|a| !a.is_empty()).unwrap_or(false)
        || r.kind == "photo";
    let username = item.as_ref().and_then(|i| i.pointer("/author/uniqueId")).and_then(Value::as_str).unwrap_or(&r.username).to_string();
    let ignore = vec!["TikTok".to_string(), username.clone(), format!("@{username}")];
    let tmp = tempfile::Builder::new().prefix("transcriptex-tiktok-").tempdir()?;

    let mut info = json!({});
    let mut frames: Vec<Frame> = Vec::new();
    let mut frame_stats = json!({});
    let mut segments: Vec<Value> = Vec::new();
    let (mut transcript_source, mut transcript_error) = (String::new(), String::new());
    let mut comments: Option<client::CommentsResult> = None;
    let mut kept_video: Option<PathBuf> = None;

    std::thread::scope(|scope| -> Result<()> {
        let comments_handle = (!args.no_comments).then(|| scope.spawn(|| {
            let t = Instant::now();
            let last = Mutex::new(Instant::now() - Duration::from_secs(10));
            let progress = |m: &str| {
                let mut l = last.lock().unwrap();
                if l.elapsed() > Duration::from_secs(3) {
                    *l = Instant::now();
                    ctx.say(&format!("{item_id}: {m}"));
                }
            };
            let res = client::fetch_comments(&ctx.client, &item_id, args.max_comments, !args.no_replies, ctx.client.delay, &progress);
            (res, t.elapsed().as_secs_f64())
        }));

        if carousel {
            if !args.no_frames {
                let t = Instant::now();
                let urls: Vec<String> = item.as_ref().and_then(|i| i.pointer("/imagePost/images")).and_then(Value::as_array)
                    .into_iter().flatten()
                    .filter_map(|img| img.pointer("/imageURL/urlList/0").and_then(Value::as_str).map(str::to_string)).collect();
                let mut images = Vec::new();
                for (n, u) in urls.iter().enumerate() {
                    match ctx.client.get_bytes(u) {
                        Ok(b) => images.push(b),
                        Err(e) => warn(format!("foto {} no descargada: {e:#}", n + 1)),
                    }
                }
                frames = keyframes::frames_from_images(&images, &*ctx.ocr()?, &ignore);
                frame_stats = json!({"photos": frames.len()});
                timing.insert("frames_s".into(), json!(r2(t.elapsed().as_secs_f64())));
            }
            if !args.no_transcribe {
                warn("carrusel de fotos: solo trae música de fondo, no se transcribe".into());
            }
        } else if !args.no_frames || !args.no_transcribe || args.keep_video {
            let t = Instant::now();
            let opts = ytdlp::YtOptions { youtube: false, quiet: ctx.quiet, verbose: args.verbose, retries: 3, ..Default::default() };
            info = ytdlp::download(&r.url, &opts, "b[vcodec^=h264][height<=1920]/b[vcodec^=avc][height<=1920]/b",
                                   &tmp.path().join("video.%(ext)s"), &[])?;
            let video = std::fs::read_dir(tmp.path())?.flatten().map(|e| e.path())
                .find(|p| p.file_stem().map(|s| s == "video").unwrap_or(false) && !p.extension().map(|e| e == "part").unwrap_or(false))
                .context("yt-dlp no descargó el video")?;
            timing.insert("download_s".into(), json!(r2(t.elapsed().as_secs_f64())));
            ctx.say(&format!("{item_id}: video descargado ({} KB)", video.metadata().map(|m| m.len() / 1024).unwrap_or(0)));
            let frames_handle = (!args.no_frames).then(|| {
                let video = video.clone();
                let ignore = ignore.clone();
                scope.spawn(move || -> Result<(Vec<Frame>, keyframes::KeyframeStats, f64)> {
                    let t = Instant::now();
                    let ocr = ctx.ocr()?;
                    let (f, st) = keyframes::extract_keyframes(&video, args.max_frames, args.sample_fps, &ocr, &ignore, ctx.quiet)?;
                    Ok((f, st, t.elapsed().as_secs_f64()))
                })
            });
            if !args.no_transcribe {
                let t = Instant::now();
                let result = audio::load_16k_mono(&video, ctx.quiet).and_then(|samples| {
                    let opts = TranscribeOptions {
                        language: Some(args.language.clone()).filter(|l| !l.is_empty()),
                        beam_size: args.beam_size.max(1),
                        ..Default::default()
                    };
                    ctx.engine.lock().unwrap().transcribe(&samples, &opts)
                });
                match result {
                    Ok(out) => {
                        segments = out.segments.iter().map(|s| json!({"start": r2(s.start), "end": r2(s.end), "text": s.text})).collect();
                        transcript_source = format!("asr:{}:{}", ctx.engine.lock().unwrap().model_name, out.language);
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
                    Ok((f, st, secs)) => {
                        frames = f;
                        frame_stats = json!({"duration_s": r2(st.duration_s), "samples": st.samples, "candidates": st.candidates,
                                             "selected": st.selected, "sample_fps": args.sample_fps});
                        timing.insert("frames_s".into(), json!(r2(secs)));
                    }
                    Err(e) => warn(format!("cuadros clave fallaron: {e:#}")),
                }
            }
            if args.keep_video {
                kept_video = Some(video);
            }
        }
        if let Some(h) = comments_handle {
            match h.join().unwrap() {
                (Ok(c), secs) => {
                    comments = Some(c);
                    timing.insert("comments_s".into(), json!(r2(secs)));
                }
                (Err(e), _) => warn(format!("comentarios no disponibles: {e:#}")),
            }
        }
        Ok(())
    })?;

    let metadata = build_metadata(r, item.as_ref(), &info);
    let author = metadata["author"]["username"].as_str().unwrap_or("tiktok").replace(|c: char| !(c.is_alphanumeric() || c == '.' || c == '_' || c == '-'), "_");
    let date = metadata["created"].as_str().filter(|d| d.len() >= 10).map(|d| d[..10].to_string()).unwrap_or("sin-fecha".into());
    let dir = ctx.root.join(format!("@{author}")).join(format!("{date}_{}", metadata["id"].as_str().unwrap_or("")));
    std::fs::create_dir_all(&dir)?;
    let mut files = serde_json::Map::new();
    write_json(&dir.join("metadata.json"), &metadata)?;
    files.insert("metadata".into(), json!("metadata.json"));

    let transcript_text = segments.iter().filter_map(|s| s["text"].as_str()).collect::<Vec<_>>().join(" ");
    if !segments.is_empty() {
        write_json(&dir.join("transcripcion.json"), &segments)?;
        let txt: String = segments.iter().map(|s| format!("[{}] {}\n", mmss(s["start"].as_f64().unwrap_or(0.0)), s["text"].as_str().unwrap_or(""))).collect();
        write_atomic(&dir.join("transcripcion.txt"), txt.as_bytes())?;
        let srt: String = segments.iter().enumerate().map(|(i, s)| format!("{}\n{} --> {}\n{}\n\n", i + 1,
            crate::util::format_timestamp(s["start"].as_f64().unwrap_or(0.0), ','), crate::util::format_timestamp(s["end"].as_f64().unwrap_or(0.0), ','),
            s["text"].as_str().unwrap_or(""))).collect();
        write_atomic(&dir.join("transcripcion.srt"), srt.as_bytes())?;
        files.insert("transcript".into(), json!({"txt": "transcripcion.txt", "srt": "transcripcion.srt", "json": "transcripcion.json"}));
    }

    let mut frames_report = json!({"stats": frame_stats, "frames": [], "on_screen_text": []});
    if !frames.is_empty() {
        let fdir = dir.join("frames");
        let _ = std::fs::remove_dir_all(&fdir);
        frames_report["frames"] = json!(keyframes::save_frames(&frames, &fdir)?);
        let title = format!("@{} · {} · {}", author, metadata["id"].as_str().unwrap_or(""), date);
        keyframes::contact_sheet(&frames, &fdir.join("contact_sheet.jpg"), &title)?;
        frames_report["contact_sheet"] = json!("frames/contact_sheet.jpg");
        frames_report["on_screen_text"] = json!(keyframes::consolidate_text(&frames));
        write_json(&dir.join("frames.json"), &frames_report)?;
        files.insert("frames".into(), json!("frames/"));
        files.insert("contact_sheet".into(), json!("frames/contact_sheet.jpg"));
        files.insert("frames_json".into(), json!("frames.json"));
    }

    let mut comments_report = Value::Null;
    if let Some(c) = &comments {
        let tree = build_comment_tree(&c.comments, metadata["author"]["id"].as_str().unwrap_or(""), &author);
        let summary = summarize_comments(&tree, c.total_reported);
        if !c.reply_errors.is_empty() {
            warn(format!("{} hilos de respuestas no se pudieron leer", c.reply_errors.len()));
        }
        comments_report = json!({"summary": summary, "passes": c.passes, "tree": tree, "reply_errors": c.reply_errors});
        write_json(&dir.join("comentarios.json"), &comments_report)?;
        write_atomic(&dir.join("comentarios.md"), render_comments_md(&metadata, &tree).as_bytes())?;
        files.insert("comments".into(), json!("comentarios.json"));
        files.insert("comments_md".into(), json!("comentarios.md"));
    }

    let screen: Vec<String> = frames_report["on_screen_text"].as_array().into_iter().flatten()
        .filter_map(|x| x["text"].as_str().map(str::to_string)).collect();
    let stickers: Vec<String> = metadata["on_screen_text_tiktok"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect();
    let all_text = [metadata["description"].as_str().unwrap_or("").to_string(), stickers.join("\n"), screen.join("\n"), transcript_text.clone()].join("\n");
    let detected = keyframes::detect_entities(&all_text);
    if let Some(v) = kept_video {
        let target = dir.join(format!("video.{}", v.extension().and_then(|e| e.to_str()).unwrap_or("mp4")));
        std::fs::copy(&v, &target)?;
        files.insert("video".into(), json!(target.file_name().unwrap().to_string_lossy()));
    }
    files.insert("summary_md".into(), json!("RESUMEN.md"));
    files.insert("analysis".into(), json!("analisis.json"));
    timing.insert("total_s".into(), json!(r2(started.elapsed().as_secs_f64())));
    let mut report = json!({
        "success": true,
        "analysis_version": 1,
        "tool": format!("transcriptex {}", env!("CARGO_PKG_VERSION")),
        "generated_at": now_lima_iso(),
        "input_url": metadata["url"],
        "output_dir": dir.display().to_string(),
        "files": files,
        "metadata": metadata,
        "transcript": {"source": transcript_source, "error": transcript_error, "segments": segments, "text": transcript_text},
        "frames": frames_report,
        "comments": comments_report,
        "detected": detected,
        "warnings": warnings.into_inner().unwrap(),
        "timing": timing,
    });
    write_atomic(&dir.join("RESUMEN.md"), render_summary_md(&report).as_bytes())?;
    write_json(&dir.join("analisis.json"), &report)?;
    ctx.say(&format!("{item_id}: listo en {:.1} s → {}", started.elapsed().as_secs_f64(), dir.display()));
    report["output_dir"] = json!(dir.display().to_string());
    Ok(report)
}

fn compact(r: &Value) -> Value {
    if r["success"] != true {
        return r.clone();
    }
    let m = &r["metadata"];
    let cs = &r["comments"]["summary"];
    let dir = Path::new(r["output_dir"].as_str().unwrap_or(""));
    json!({
        "success": true, "id": m["id"], "url": m["url"], "author": m["author"]["username"],
        "output_dir": r["output_dir"], "summary_md": dir.join("RESUMEN.md").display().to_string(),
        "analysis_json": dir.join("analisis.json").display().to_string(),
        "stats": m["stats"], "frames": r["frames"]["frames"].as_array().map(|a| a.len()).unwrap_or(0),
        "transcript_segments": r["transcript"]["segments"].as_array().map(|a| a.len()).unwrap_or(0),
        "comments_fetched": cs.get("total_fetched"), "questions_unanswered": cs.get("questions_unanswered_by_creator"),
        "detected": r["detected"], "warnings": r["warnings"], "timing": r["timing"],
    })
}

/// `indice.md` en la carpeta raíz con todos los análisis presentes.
pub fn write_index(root: &Path) -> Result<Option<PathBuf>> {
    let mut rows = Vec::new();
    for entry in walkdir::WalkDir::new(root).min_depth(3).max_depth(3).into_iter().flatten() {
        if entry.file_name() != "analisis.json" {
            continue;
        }
        let Ok(data) = std::fs::read(entry.path()) else { continue };
        let Ok(d) = serde_json::from_slice::<Value>(&data) else { continue };
        let m = &d["metadata"];
        let cs = &d["comments"]["summary"];
        let rel = entry.path().parent().unwrap().strip_prefix(root).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
        let prices: Vec<&str> = d["detected"]["precios"].as_array().into_iter().flatten().filter_map(Value::as_str).take(3).collect();
        let created = m["created"].as_str().unwrap_or("").to_string();
        rows.push((created.clone(), format!("| {} | @{} | [{}]({rel}/RESUMEN.md) | {} | {} | {} | {} |",
            created.get(..10).unwrap_or(""), m["author"]["username"].as_str().unwrap_or(""), m["id"].as_str().unwrap_or(""),
            m["stats"]["views"].as_i64().map(|v| v.to_string()).unwrap_or("—".into()),
            cs["total_fetched"].as_i64().map(|v| v.to_string()).unwrap_or("—".into()),
            cs["questions_unanswered_by_creator"].as_i64().map(|v| v.to_string()).unwrap_or("—".into()),
            if prices.is_empty() { "—".into() } else { prices.join(", ") })));
    }
    if rows.is_empty() {
        return Ok(None);
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    let mut lines = vec!["# Análisis de TikTok".to_string(), String::new(),
                         "| Fecha | Cuenta | Video | Vistas | Comentarios | Sin respuesta | Precios |".into(), "|---|---|---|---|---|---|---|".into()];
    lines.extend(rows.into_iter().map(|(_, r)| r));
    let path = root.join("indice.md");
    write_atomic(&path, (lines.join("\n") + "\n").as_bytes())?;
    Ok(Some(path))
}
