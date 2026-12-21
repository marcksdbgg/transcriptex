//! Utilidades compartidas: rutas de datos, tiempos, texto y archivos atómicos.
use anyhow::{Context, Result};
use chrono::{DateTime, FixedOffset, TimeZone, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use std::io::Write;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// Carpeta de datos propia (modelos y herramientas descargadas).
/// `TRANSCRIPTEX_HOME` la reemplaza (útil en servidores o instalaciones portátiles).
pub fn data_dir() -> PathBuf {
    if let Ok(home) = std::env::var("TRANSCRIPTEX_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home);
        }
    }
    directories::ProjectDirs::from("com", "nyro", "transcriptex")
        .map(|d| d.data_dir().to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir().join("transcriptex"))
}

pub fn config_dir() -> PathBuf {
    if let Ok(home) = std::env::var("TRANSCRIPTEX_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("config");
        }
    }
    directories::ProjectDirs::from("com", "nyro", "transcriptex")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| data_dir().join("config"))
}

/// Perú no usa horario de verano: UTC-5 fijo.
pub fn lima() -> FixedOffset {
    FixedOffset::west_opt(5 * 3600).unwrap()
}

pub fn epoch_to_lima_iso(epoch: i64) -> String {
    if epoch <= 0 {
        return String::new();
    }
    match lima().timestamp_opt(epoch, 0).single() {
        Some(dt) => dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        None => String::new(),
    }
}

pub fn now_lima_iso() -> String {
    let now: DateTime<Utc> = Utc::now();
    now.with_timezone(&lima()).to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

pub fn now_utc_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// `HH:MM:SS,mmm` (SRT) o `HH:MM:SS.mmm` (VTT).
pub fn format_timestamp(seconds: f64, sep: char) -> String {
    let total_ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let (h, rem) = (total_ms / 3_600_000, total_ms % 3_600_000);
    let (m, rem) = (rem / 60_000, rem % 60_000);
    let (s, ms) = (rem / 1000, rem % 1000);
    format!("{h:02}:{m:02}:{s:02}{sep}{ms:03}")
}

/// `MM:SS.s`
pub fn mmss(seconds: f64) -> String {
    let s = seconds.max(0.0);
    let m = (s / 60.0).floor();
    format!("{:02}:{:04.1}", m as u64, s - m * 60.0)
}

/// Minúsculas sin tildes, para comparar y clasificar texto.
pub fn fold(text: &str) -> String {
    text.nfkd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
}

static WS: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());

pub fn collapse_ws(text: &str) -> String {
    WS.replace_all(text, " ").trim().to_string()
}

/// Escribe primero a un temporal en la misma carpeta y luego reemplaza (nunca deja archivos a medias).
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("no se pudo crear {}", dir.display()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    tmp.flush()?;
    tmp.persist(path).map_err(|e| e.error).with_context(|| format!("no se pudo escribir {}", path.display()))?;
    Ok(())
}

pub fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    write_atomic(path, serde_json::to_string_pretty(value)?.as_bytes())
}

pub fn is_url(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://")
}

pub fn short_hash(value: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(value.as_bytes()))[..12].to_string()
}

/// Imprime diagnósticos en stderr (stdout queda libre para --json).
#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => {{ eprintln!($($arg)*); }};
}
