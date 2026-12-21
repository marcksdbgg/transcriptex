//! Herramientas externas gestionadas por transcriptex.
//!
//! transcriptex no depende de paquetes de Python ni de lo que haya instalado el
//! sistema: descarga sus propias copias de yt-dlp (binario oficial autónomo),
//! ffmpeg (compilación estática) y, si no hay Node/Deno/Bun, Deno (lo usa
//! yt-dlp para resolver los desafíos de YouTube). Quedan en
//! `<datos>/tools/` con un `manifest.json` que registra versión, origen y fecha.
//!
//! Variables:
//! - `TRANSCRIPTEX_YTDLP`, `TRANSCRIPTEX_FFMPEG`, `TRANSCRIPTEX_DENO`: ruta explícita.
//! - `TRANSCRIPTEX_SYSTEM_TOOLS=1`: preferir las del PATH.
use crate::{info, net, util};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());
/// yt-dlp se actualiza solo si la copia gestionada tiene más de estos días.
const YTDLP_MAX_AGE_DAYS: i64 = 10;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default)]
    pub tools: BTreeMap<String, ToolRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolRecord {
    pub path: String,
    pub version: String,
    pub source: String,
    pub installed_at: String,
}

pub fn tools_dir() -> PathBuf {
    util::data_dir().join("tools")
}

fn manifest_path() -> PathBuf {
    tools_dir().join("manifest.json")
}

pub fn read_manifest() -> Manifest {
    std::fs::read(manifest_path())
        .ok()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default()
}

fn save_record(name: &str, record: ToolRecord) -> Result<()> {
    let mut manifest = read_manifest();
    manifest.tools.insert(name.to_string(), record);
    util::write_json(&manifest_path(), &manifest)
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn prefer_system() -> bool {
    std::env::var("TRANSCRIPTEX_SYSTEM_TOOLS").map(|v| v == "1").unwrap_or(false)
}

fn version_of(path: &Path, arg: &str) -> String {
    Command::new(path)
        .arg(arg)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").trim().to_string())
        .unwrap_or_default()
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms)?;
    Ok(())
}
#[cfg(not(unix))]
fn make_executable(_: &Path) -> Result<()> {
    Ok(())
}

// ---------------------------------------------------------------------------
// yt-dlp
// ---------------------------------------------------------------------------

fn ytdlp_asset() -> Result<&'static str> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "yt-dlp_linux",
        ("linux", "aarch64") => "yt-dlp_linux_aarch64",
        ("windows", "x86_64") | ("windows", "aarch64") => "yt-dlp.exe",
        ("windows", "x86") => "yt-dlp_x86.exe",
        ("macos", _) => "yt-dlp_macos",
        (os, arch) => bail!("no hay binario oficial de yt-dlp para {os}/{arch}; instala yt-dlp y usa TRANSCRIPTEX_YTDLP"),
    })
}

pub fn ytdlp(quiet: bool) -> Result<PathBuf> {
    if let Ok(path) = std::env::var("TRANSCRIPTEX_YTDLP") {
        return Ok(PathBuf::from(path));
    }
    if prefer_system() {
        if let Ok(path) = which::which("yt-dlp") {
            return Ok(path);
        }
    }
    let _guard = LOCK.lock().unwrap();
    let path = tools_dir().join(exe("yt-dlp"));
    if !path.exists() {
        install_ytdlp(&path, quiet)?;
    } else if let Some(record) = read_manifest().tools.get("yt-dlp") {
        let age = chrono::DateTime::parse_from_rfc3339(&record.installed_at)
            .map(|t| (chrono::Utc::now() - t.with_timezone(&chrono::Utc)).num_days())
            .unwrap_or(999);
        if age > YTDLP_MAX_AGE_DAYS {
            // YouTube/TikTok cambian seguido: una copia vieja es la causa nº1 de fallos.
            if let Err(err) = install_ytdlp(&path, quiet) {
                info!("  [tools] no se pudo actualizar yt-dlp ({err}); se usa la copia actual");
            }
        }
    }
    Ok(path)
}

pub fn install_ytdlp(path: &Path, quiet: bool) -> Result<()> {
    let asset = ytdlp_asset()?;
    let base = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";
    let sums = net::get_text(&format!("{base}/SHA2-256SUMS")).context("no se pudo leer SHA2-256SUMS de yt-dlp")?;
    let expected = sums
        .lines()
        .find_map(|l| {
            let mut parts = l.split_whitespace();
            let hash = parts.next()?;
            (parts.next()? == asset).then(|| hash.to_string())
        })
        .context("yt-dlp: el asset no figura en SHA2-256SUMS")?;
    net::download(&format!("{base}/{asset}"), path, "yt-dlp", Some(&expected), quiet)?;
    make_executable(path)?;
    let version = version_of(path, "--version");
    save_record("yt-dlp", ToolRecord {
        path: path.display().to_string(),
        version: version.clone(),
        source: format!("{base}/{asset}"),
        installed_at: util::now_utc_iso(),
    })?;
    if !quiet {
        info!("  [tools] yt-dlp {version} listo");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// JavaScript runtime para yt-dlp (desafíos EJS de YouTube)
// ---------------------------------------------------------------------------

/// Devuelve el valor para `--js-runtimes` (p. ej. `deno:/ruta/deno`) o None si no hace falta.
pub fn js_runtime(quiet: bool) -> Option<String> {
    if let Ok(path) = std::env::var("TRANSCRIPTEX_DENO") {
        return Some(format!("deno:{path}"));
    }
    for name in ["deno", "node", "bun"] {
        if let Ok(path) = which::which(name) {
            return Some(format!("{name}:{}", path.display()));
        }
    }
    let path = tools_dir().join(exe("deno"));
    if path.exists() {
        return Some(format!("deno:{}", path.display()));
    }
    match install_deno(&path, quiet) {
        Ok(()) => Some(format!("deno:{}", path.display())),
        Err(err) => {
            info!("  [tools] sin Deno/Node: algunos videos de YouTube pueden fallar ({err})");
            None
        }
    }
}

fn install_deno(path: &Path, quiet: bool) -> Result<()> {
    let _guard = LOCK.lock().unwrap();
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("windows", _) => "x86_64-pc-windows-msvc",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", _) => "x86_64-apple-darwin",
        (os, arch) => bail!("Deno no disponible para {os}/{arch}"),
    };
    let base = "https://github.com/denoland/deno/releases/latest/download";
    let zip_name = format!("deno-{target}.zip");
    let sha = net::get_text(&format!("{base}/{zip_name}.sha256sum"))
        .ok()
        .and_then(|t| t.split_whitespace().next().map(str::to_string));
    let tmp = tempfile::tempdir()?;
    let archive = tmp.path().join(&zip_name);
    net::download(&format!("{base}/{zip_name}"), &archive, "Deno", sha.as_deref(), quiet)?;
    extract_member(&archive, &exe("deno"), path)?;
    make_executable(path)?;
    save_record("deno", ToolRecord {
        path: path.display().to_string(),
        version: version_of(path, "--version"),
        source: format!("{base}/{zip_name}"),
        installed_at: util::now_utc_iso(),
    })
}

// ---------------------------------------------------------------------------
// ffmpeg / ffprobe
// ---------------------------------------------------------------------------

pub fn ffmpeg(quiet: bool) -> Result<PathBuf> {
    locate_ff("ffmpeg", "TRANSCRIPTEX_FFMPEG", quiet)
}

pub fn ffprobe(quiet: bool) -> Result<PathBuf> {
    locate_ff("ffprobe", "TRANSCRIPTEX_FFPROBE", quiet)
}

fn locate_ff(name: &str, var: &str, quiet: bool) -> Result<PathBuf> {
    if let Ok(path) = std::env::var(var) {
        return Ok(PathBuf::from(path));
    }
    let managed = tools_dir().join(exe(name));
    if managed.exists() {
        return Ok(managed);
    }
    // ffmpeg del sistema suele ser estable y completo: se acepta antes de descargar.
    if let Ok(path) = which::which(name) {
        return Ok(path);
    }
    install_ffmpeg(quiet)?;
    if managed.exists() {
        Ok(managed)
    } else {
        bail!("{name} no quedó instalado")
    }
}

fn ffmpeg_source() -> Result<(&'static str, &'static str)> {
    // (url, tipo de archivo)
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => (
            "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n7.1-latest-linux64-gpl-7.1.tar.xz",
            "tar.xz",
        ),
        ("linux", "aarch64") => (
            "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n7.1-latest-linuxarm64-gpl-7.1.tar.xz",
            "tar.xz",
        ),
        ("windows", _) => (
            "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n7.1-latest-win64-gpl-7.1.zip",
            "zip",
        ),
        ("macos", _) => ("https://evermeet.cx/ffmpeg/getrelease/zip", "zip"),
        (os, arch) => bail!("no hay ffmpeg estático para {os}/{arch}; instala ffmpeg en el PATH"),
    })
}

pub fn install_ffmpeg(quiet: bool) -> Result<()> {
    let _guard = LOCK.lock().unwrap();
    let (url, kind) = ffmpeg_source()?;
    let tmp = tempfile::tempdir()?;
    let archive = tmp.path().join(format!("ffmpeg.{kind}"));
    net::download(url, &archive, "ffmpeg", None, quiet)?;
    let dir = tools_dir();
    extract_member(&archive, &exe("ffmpeg"), &dir.join(exe("ffmpeg")))?;
    make_executable(&dir.join(exe("ffmpeg")))?;
    if std::env::consts::OS == "macos" {
        // evermeet publica ffprobe por separado.
        let probe = tmp.path().join("ffprobe.zip");
        if net::download("https://evermeet.cx/ffmpeg/getrelease/ffprobe/zip", &probe, "ffprobe", None, quiet).is_ok() {
            let _ = extract_member(&probe, "ffprobe", &dir.join("ffprobe"));
        }
    } else {
        let _ = extract_member(&archive, &exe("ffprobe"), &dir.join(exe("ffprobe")));
    }
    let _ = make_executable(&dir.join(exe("ffprobe")));
    save_record("ffmpeg", ToolRecord {
        path: dir.join(exe("ffmpeg")).display().to_string(),
        version: version_of(&dir.join(exe("ffmpeg")), "-version"),
        source: url.to_string(),
        installed_at: util::now_utc_iso(),
    })
}

/// Extrae del archivo (zip o tar.xz) el primer miembro cuyo nombre de archivo sea `member`.
fn extract_member(archive: &Path, member: &str, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest.parent().unwrap())?;
    let name = archive.to_string_lossy().to_string();
    if name.ends_with(".zip") {
        let file = std::fs::File::open(archive)?;
        let mut zip = zip::ZipArchive::new(file)?;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let entry_name = entry.name().replace('\\', "/");
            if entry.is_file() && entry_name.rsplit('/').next() == Some(member) {
                let mut out = tempfile::NamedTempFile::new_in(dest.parent().unwrap())?;
                std::io::copy(&mut entry, &mut out)?;
                out.persist(dest).map_err(|e| e.error)?;
                return Ok(());
            }
        }
    } else {
        let file = std::fs::File::open(archive)?;
        let mut tar = tar::Archive::new(xz2::read::XzDecoder::new(file));
        for entry in tar.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.to_path_buf();
            if entry.header().entry_type().is_file() && path.file_name().map(|n| n == member).unwrap_or(false) {
                let mut out = tempfile::NamedTempFile::new_in(dest.parent().unwrap())?;
                std::io::copy(&mut entry, &mut out)?;
                out.persist(dest).map_err(|e| e.error)?;
                return Ok(());
            }
        }
    }
    bail!("{member} no está dentro de {}", archive.display())
}

/// Estado de todas las herramientas (para `transcriptex doctor`).
pub fn status() -> serde_json::Value {
    let manifest = read_manifest();
    let find = |name: &str| -> serde_json::Value {
        let managed = tools_dir().join(exe(name));
        let system = which::which(name).ok();
        serde_json::json!({
            "managed": managed.exists().then(|| managed.display().to_string()),
            "managed_record": manifest.tools.get(name),
            "system": system.map(|p| p.display().to_string()),
        })
    };
    serde_json::json!({
        "tools_dir": tools_dir().display().to_string(),
        "yt-dlp": find("yt-dlp"),
        "ffmpeg": find("ffmpeg"),
        "ffprobe": find("ffprobe"),
        "deno": find("deno"),
        "node": which::which("node").ok().map(|p| p.display().to_string()),
    })
}
