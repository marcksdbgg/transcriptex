//! Modelos descargables: Whisper (ggml), VAD Silero y OCR (ocrs).
use crate::{net, util};
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

pub const DEFAULT_MODEL: &str = "large-v3-turbo";
pub const KNOWN_MODELS: &[&str] = &[
    "tiny", "tiny.en", "base", "base.en", "small", "small.en", "medium", "medium.en",
    "large-v1", "large-v2", "large-v3", "large-v3-turbo",
    "tiny-q5_1", "base-q5_1", "small-q5_1", "medium-q5_0", "large-v2-q5_0", "large-v3-q5_0",
    "large-v3-turbo-q5_0", "large-v3-turbo-q8_0",
];

pub fn models_dir() -> PathBuf {
    util::data_dir().join("models")
}

/// Normaliza nombres de faster-whisper/OpenAI a los de whisper.cpp.
pub fn canonical_model(name: &str) -> String {
    let name = name.trim().trim_start_matches("openai/whisper-").trim_start_matches("Systran/faster-whisper-");
    match name {
        "" | "auto" => resolve_auto_model().to_string(),
        "large" => "large-v3".into(),
        "turbo" => "large-v3-turbo".into(),
        other => other.into(),
    }
}

/// Con GPU compilada, el modelo completo; sin GPU, el cuantizado q5_0 (≈3× más liviano, casi igual de preciso).
pub fn resolve_auto_model() -> &'static str {
    if crate::asr::gpu_compiled() {
        DEFAULT_MODEL
    } else {
        "large-v3-turbo-q5_0"
    }
}

/// Ruta local del modelo; lo descarga una vez si falta. Acepta también una ruta a un `.bin`.
pub fn whisper_model(name: &str, quiet: bool) -> Result<PathBuf> {
    let candidate = Path::new(name);
    if name.ends_with(".bin") && candidate.exists() {
        return Ok(candidate.to_path_buf());
    }
    let name = canonical_model(name);
    if !KNOWN_MODELS.contains(&name.as_str()) {
        bail!("modelo desconocido '{name}'. Disponibles: {}", KNOWN_MODELS.join(", "));
    }
    let path = models_dir().join(format!("ggml-{name}.bin"));
    if !path.exists() {
        let url = format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-{name}.bin");
        net::download(&url, &path, &format!("modelo Whisper {name}"), None, quiet)?;
    }
    Ok(path)
}

pub fn vad_model(quiet: bool) -> Result<PathBuf> {
    let path = models_dir().join("ggml-silero-v5.1.2.bin");
    if !path.exists() {
        net::download(
            "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v5.1.2.bin",
            &path, "modelo VAD Silero", None, quiet,
        )?;
    }
    Ok(path)
}

pub fn ocr_models(quiet: bool) -> Result<(PathBuf, PathBuf)> {
    let dir = models_dir().join("ocrs");
    let detection = dir.join("text-detection.onnx");
    let recognition = dir.join("text-recognition.onnx");
    let base = "https://ocrs-models.s3-accelerate.amazonaws.com";
    if !detection.exists() {
        net::download(&format!("{base}/text-detection.onnx"), &detection, "modelo OCR (detección)", None, quiet)?;
    }
    if !recognition.exists() {
        net::download(&format!("{base}/text-recognition.onnx"), &recognition, "modelo OCR (reconocimiento)", None, quiet)?;
    }
    Ok((detection, recognition))
}

pub fn status() -> serde_json::Value {
    let mut present = vec![];
    if let Ok(entries) = std::fs::read_dir(models_dir()) {
        for entry in entries.flatten() {
            let meta = entry.metadata().ok();
            present.push(serde_json::json!({
                "file": entry.file_name().to_string_lossy(),
                "mb": meta.map(|m| m.len() / 1_048_576),
            }));
        }
    }
    serde_json::json!({"models_dir": models_dir().display().to_string(), "present": present,
                       "default": resolve_auto_model()})
}
