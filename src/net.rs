//! HTTP compartido y descargas verificadas (modelos y herramientas).
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

pub const BROWSER_UA: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

pub fn client() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent(concat!("transcriptex/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(60 * 60))
        .build()?)
}

/// Descarga a `dest` pasando por un temporal; si `sha256` viene, la verifica.
pub fn download(url: &str, dest: &Path, label: &str, sha256: Option<&str>, quiet: bool) -> Result<()> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut response = client()?
        .get(url)
        .send()
        .with_context(|| format!("no se pudo descargar {label} ({url})"))?;
    if !response.status().is_success() {
        bail!("descarga de {label} falló: HTTP {} ({url})", response.status());
    }
    let total = response.content_length().unwrap_or(0);
    let bar = if quiet {
        indicatif::ProgressBar::hidden()
    } else {
        let bar = indicatif::ProgressBar::with_draw_target(Some(total), indicatif::ProgressDrawTarget::stderr());
        bar.set_style(
            indicatif::ProgressStyle::with_template("  {msg} [{bar:30}] {bytes}/{total_bytes} {bytes_per_sec}")
                .unwrap()
                .progress_chars("=> "),
        );
        bar.set_message(format!("Descargando {label}"));
        bar
    };
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = response.read(&mut buf)?;
        if n == 0 {
            break;
        }
        tmp.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        bar.inc(n as u64);
    }
    bar.finish_and_clear();
    tmp.flush()?;
    let digest = hex::encode(hasher.finalize());
    if let Some(expected) = sha256 {
        if !digest.eq_ignore_ascii_case(expected.trim()) {
            bail!("verificación SHA-256 de {label} falló (esperado {expected}, obtenido {digest})");
        }
    }
    tmp.persist(dest).map_err(|e| e.error)?;
    Ok(())
}

pub fn get_text(url: &str) -> Result<String> {
    let response = client()?.get(url).send()?;
    if !response.status().is_success() {
        bail!("HTTP {} en {url}", response.status());
    }
    Ok(response.text()?)
}

pub fn get_bytes(url: &str) -> Result<Vec<u8>> {
    let response = client()?.get(url).send()?;
    if !response.status().is_success() {
        bail!("HTTP {} en {url}", response.status());
    }
    Ok(response.bytes()?.to_vec())
}
