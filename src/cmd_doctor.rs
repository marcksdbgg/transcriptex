//! `doctor` (diagnóstico) y `setup` (descargas anticipadas).
use crate::report::{Outcome, ReportFlags, EXIT_OK, EXIT_WARNINGS};
use crate::{asr, models, out, tools};
use anyhow::Result;
use serde_json::json;

#[derive(Debug, clap::Args)]
#[command(about = "Show versions of the binary, managed tools, models and the compiled GPU backend.",
          after_help = "Examples:\n  transcriptex doctor\n  transcriptex doctor --json\n\nExit codes:\n  0  always")]
pub struct DoctorArgs {
    /// Print the report as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, clap::Args)]
#[command(about = "Download yt-dlp, ffmpeg, the Whisper model, VAD and OCR models ahead of time.",
          after_help = "Examples:\n  transcriptex setup\n  transcriptex setup --model small --no-ocr\n  transcriptex setup --update\n\nExit codes:\n  0  everything ready\n  2  some component could not be prepared")]
pub struct SetupArgs {
    /// Whisper model to download (default: auto = large-v3-turbo with GPU, large-v3-turbo-q5_0 on CPU).
    #[arg(long, default_value = "auto")]
    pub model: String,
    /// Skip the OCR models (only needed by `tiktok`).
    #[arg(long)]
    pub no_ocr: bool,
    /// Force a fresh download of yt-dlp (fixes most YouTube/TikTok extraction errors).
    #[arg(long)]
    pub update: bool,
    #[command(flatten)]
    pub report: ReportFlags,
}

pub fn doctor(args: &DoctorArgs) -> Result<Outcome> {
    let report = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "gpu_backend": asr::backend_name(),
        "whisper_cpp": whisper_rs::get_whisper_version(),
        "data_dir": crate::util::data_dir().display().to_string(),
        "tools": tools::status(),
        "models": models::status(),
    });
    if !args.json {
        out!("{}", serde_json::to_string_pretty(&report)?);
    }
    Ok(Outcome::new(report, EXIT_OK))
}

pub fn setup(args: &SetupArgs) -> Result<Outcome> {
    let quiet = args.report.quiet || args.report.json;
    let mut steps = serde_json::Map::new();
    let mut failures = 0;
    let mut record = |name: &str, result: Result<String>| {
        match result {
            Ok(v) => {
                if args.report.print_summary() {
                    out!("  OK   {name}: {v}");
                }
                steps.insert(name.into(), json!({"ok": true, "detail": v}));
            }
            Err(e) => {
                failures += 1;
                if args.report.print_summary() {
                    out!("  FAIL {name}: {e:#}");
                }
                steps.insert(name.into(), json!({"ok": false, "error": format!("{e:#}")}));
            }
        }
    };
    record("yt-dlp", (|| {
        let path = tools::tools_dir().join(if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" });
        if args.update || !path.exists() {
            tools::install_ytdlp(&path, quiet)?;
        }
        Ok(path.display().to_string())
    })());
    record("ffmpeg", tools::ffmpeg(quiet).map(|p| p.display().to_string()));
    record("js-runtime", tools::js_runtime(quiet).ok_or_else(|| anyhow::anyhow!("no disponible")));
    record("whisper-model", models::whisper_model(&args.model, quiet).map(|p| p.display().to_string()));
    record("vad-model", models::vad_model(quiet).map(|p| p.display().to_string()));
    if !args.no_ocr {
        record("ocr-models", models::ocr_models(quiet).map(|(a, _)| a.parent().unwrap().display().to_string()));
    }
    let code = if failures > 0 { EXIT_WARNINGS } else { EXIT_OK };
    Ok(Outcome::new(json!({"steps": steps, "failed": failures, "gpu_backend": asr::backend_name()}), code))
}
