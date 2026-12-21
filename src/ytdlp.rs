//! Envoltura del binario yt-dlp gestionado (sin shell, argumentos en vector).
use crate::{report, tools};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct YtOptions {
    pub cookies: String,
    pub retries: u32,
    pub timeout: u32,
    pub verbose: bool,
    pub quiet: bool,
    /// Necesita runtime JS (YouTube). TikTok no lo necesita.
    pub youtube: bool,
}

impl Default for YtOptions {
    fn default() -> Self {
        Self { cookies: String::new(), retries: 2, timeout: 30, verbose: false, quiet: false, youtube: true }
    }
}

/// Error de yt-dlp con el texto de stderr (los clasificadores de errores lo inspeccionan).
#[derive(Debug)]
pub struct YtDlpError {
    pub message: String,
}
impl std::fmt::Display for YtDlpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for YtDlpError {}

pub fn base_command(opts: &YtOptions) -> Result<Command> {
    let bin = tools::ytdlp(opts.quiet)?;
    let mut cmd = Command::new(bin);
    cmd.stdin(Stdio::null());
    if opts.verbose {
        cmd.arg("--verbose");
    } else {
        cmd.args(["--quiet", "--no-warnings"]);
    }
    cmd.args(["--no-progress", "--extractor-retries"]).arg(opts.retries.to_string());
    cmd.arg("--retries").arg(opts.retries.to_string());
    cmd.arg("--socket-timeout").arg(opts.timeout.max(5).to_string());
    if !opts.cookies.trim().is_empty() {
        cmd.arg("--cookies").arg(opts.cookies.trim());
    }
    if opts.youtube {
        if let Some(runtime) = tools::js_runtime(opts.quiet) {
            cmd.arg("--js-runtimes").arg(runtime);
        }
    }
    let managed_ffmpeg = tools::tools_dir().join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
    if managed_ffmpeg.exists() {
        cmd.arg("--ffmpeg-location").arg(managed_ffmpeg);
    }
    Ok(cmd)
}

fn last_error_line(stderr: &str) -> String {
    stderr
        .lines()
        .rev()
        .find(|l| l.contains("ERROR"))
        .or_else(|| stderr.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or("yt-dlp failed")
        .trim()
        .trim_start_matches("ERROR: ")
        .to_string()
}

/// `yt-dlp --skip-download -J URL` → JSON. Con `ignore_errors`, un fallo devuelve `{}`.
pub fn extract_info(url: &str, opts: &YtOptions, flat: bool, ignore_errors: bool) -> Result<Value> {
    let mut cmd = base_command(opts)?;
    cmd.args(["--skip-download", "-J"]);
    if flat {
        cmd.args(["--flat-playlist", "--lazy-playlist"]);
    }
    if ignore_errors {
        cmd.arg("--ignore-errors");
    }
    cmd.arg("--").arg(url);
    let output = cmd.output().context("no se pudo ejecutar yt-dlp")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if report::interrupted() {
        return Err(report::interrupted_error());
    }
    if stdout.trim().is_empty() {
        if ignore_errors {
            return Ok(Value::Object(Default::default()));
        }
        bail!(YtDlpError { message: last_error_line(&String::from_utf8_lossy(&output.stderr)) });
    }
    let value: Value = serde_json::from_str(stdout.trim()).context("yt-dlp devolvió JSON inválido")?;
    if !output.status.success() && !ignore_errors && value.get("id").is_none() {
        bail!(YtDlpError { message: last_error_line(&String::from_utf8_lossy(&output.stderr)) });
    }
    Ok(value)
}

/// Descarga con `-f format -o template`; devuelve el JSON del video (`--print-json`).
pub fn download(url: &str, opts: &YtOptions, format: &str, out_template: &Path, extra: &[&str]) -> Result<Value> {
    let mut cmd = base_command(opts)?;
    cmd.args(["--no-playlist", "--no-simulate", "-J", "-f", format, "-o"]).arg(out_template);
    cmd.args(extra);
    cmd.arg("--").arg(url);
    let output = cmd.output().context("no se pudo ejecutar yt-dlp")?;
    if report::interrupted() {
        return Err(report::interrupted_error());
    }
    if !output.status.success() {
        bail!(YtDlpError { message: last_error_line(&String::from_utf8_lossy(&output.stderr)) });
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(serde_json::from_str(stdout.trim()).unwrap_or(Value::Object(Default::default())))
}

/// Texto de un error (incluye la cadena de contexto) en minúsculas, para clasificarlo.
pub fn error_text(err: &anyhow::Error) -> String {
    format!("{err:#}").to_lowercase()
}

pub fn is_rate_limit_error(err: &anyhow::Error) -> bool {
    let m = error_text(err);
    m.contains("rate-limited") || m.contains("rate limited") || (m.contains("try again later") && m.contains("rate"))
        || m.contains("this content isn't available, try again later")
}

pub fn is_private_video_error(err: &anyhow::Error) -> bool {
    error_text(err).contains("private video")
}

pub fn is_permanent_download_error(err: &anyhow::Error) -> bool {
    if is_rate_limit_error(err) {
        return false;
    }
    let m = error_text(err);
    const MARKERS: &[&str] = &["private video", "has been removed", "copyright", "blocked in your country",
        "not available", "sign in to confirm your age", "members only", "join this channel"];
    MARKERS.iter().any(|x| m.contains(x)) || (m.contains("video unavailable") && !m.contains("try again later"))
}
