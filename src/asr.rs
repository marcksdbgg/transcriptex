//! Motor ASR: whisper.cpp vía whisper-rs, con VAD Silero integrado.
//!
//! - Carga perezosa y reutilizable (varios archivos, un solo modelo en memoria).
//! - `device=auto` usa la GPU compilada (CUDA/Vulkan/Metal) y cae a CPU si falla.
//! - `batch_size` se acepta por compatibilidad: whisper.cpp procesa secuencialmente.
use crate::{info, models};
use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperVadParams};

#[derive(Debug, Clone, Serialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// Palabras con tiempo (solo si `word_timestamps`); se omite en JSON si está vacío.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<Word>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Word {
    pub start: f64,
    pub end: f64,
    pub word: String,
    pub probability: f32,
}

#[derive(Debug, Clone)]
pub struct TranscribeOptions {
    pub language: Option<String>,
    pub beam_size: usize,
    pub vad: bool,
    pub translate: bool,
    pub initial_prompt: Option<String>,
    pub no_context: bool,
    /// Tiempos por palabra (tokens de whisper.cpp agrupados en palabras).
    pub word_timestamps: bool,
}

impl Default for TranscribeOptions {
    fn default() -> Self {
        Self { language: None, beam_size: 1, vad: true, translate: false, initial_prompt: None, no_context: false, word_timestamps: false }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TranscribeOutput {
    pub segments: Vec<Segment>,
    pub language: String,
    pub duration: f64,
}

pub fn gpu_compiled() -> bool {
    cfg!(any(feature = "cuda", feature = "vulkan", feature = "metal", feature = "hipblas", target_os = "macos"))
}

pub fn backend_name() -> &'static str {
    if cfg!(feature = "cuda") {
        "cuda"
    } else if cfg!(feature = "vulkan") {
        "vulkan"
    } else if cfg!(any(feature = "metal", target_os = "macos")) {
        "metal"
    } else if cfg!(feature = "hipblas") {
        "hipblas"
    } else {
        "cpu"
    }
}

pub struct AsrEngine {
    pub model_name: String,
    pub requested_device: String,
    pub device: String,
    quiet: bool,
    verbose: bool,
    ctx: Option<WhisperContext>,
    vad_path: Option<String>,
}

impl AsrEngine {
    pub fn new(model: &str, device: &str, quiet: bool, verbose: bool) -> Self {
        Self {
            model_name: models::canonical_model(model),
            requested_device: device.to_string(),
            device: device.to_string(),
            quiet,
            verbose,
            ctx: None,
            vad_path: None,
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.ctx.is_some()
    }

    pub fn load(&mut self) -> Result<()> {
        if self.ctx.is_some() {
            return Ok(());
        }
        if !self.verbose {
            // Silencia los logs internos de whisper.cpp/ggml (sin backend de log instalado).
            whisper_rs::install_logging_hooks();
        }
        let path = models::whisper_model(&self.model_name, self.quiet)?;
        let want_gpu = gpu_compiled() && self.requested_device != "cpu";
        if self.requested_device == "cuda" && !gpu_compiled() {
            info!("  [WARN] Este binario no tiene GPU compilada; se usa CPU.");
        }
        let label = if want_gpu { backend_name() } else { "cpu" };
        if !self.quiet {
            info!("  [ASR] Cargando whisper.cpp ({}) en {label}...", self.model_name);
        }
        let path_str = path.to_string_lossy().to_string();
        let mut params = WhisperContextParameters::default();
        params.use_gpu(want_gpu);
        params.flash_attn(want_gpu);
        let ctx = match WhisperContext::new_with_params(&path_str, params) {
            Ok(ctx) => {
                self.device = label.to_string();
                ctx
            }
            Err(err) if want_gpu => {
                info!("  [WARN] GPU no disponible ({err}); se usa CPU.");
                let mut params = WhisperContextParameters::default();
                params.use_gpu(false);
                self.device = "cpu".into();
                WhisperContext::new_with_params(&path_str, params)
                    .map_err(|e| anyhow!("no se pudo cargar el modelo {}: {e}", path.display()))?
            }
            Err(err) => return Err(anyhow!("no se pudo cargar el modelo {}: {err}", path.display())),
        };
        self.ctx = Some(ctx);
        Ok(())
    }

    fn ensure_vad(&mut self) -> Result<String> {
        if let Some(p) = &self.vad_path {
            return Ok(p.clone());
        }
        let p = models::vad_model(self.quiet)?.to_string_lossy().to_string();
        self.vad_path = Some(p.clone());
        Ok(p)
    }

    /// Transcribe PCM mono 16 kHz.
    pub fn transcribe(&mut self, samples: &[f32], opts: &TranscribeOptions) -> Result<TranscribeOutput> {
        self.load()?;
        let vad_path = if opts.vad && samples.len() > 16_000 { Some(self.ensure_vad()?) } else { None };
        let ctx = self.ctx.as_ref().unwrap();
        let mut state = ctx.create_state().context("whisper: no se pudo crear el estado")?;
        let strategy = if opts.beam_size > 1 {
            SamplingStrategy::BeamSearch { beam_size: opts.beam_size as i32, patience: -1.0 }
        } else {
            SamplingStrategy::Greedy { best_of: 1 }
        };
        let mut params = FullParams::new(strategy);
        let language = opts.language.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| "auto".into());
        params.set_language(Some(&language));
        params.set_translate(opts.translate);
        params.set_n_threads(num_cpus::get_physical().clamp(1, 16) as i32);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_no_context(opts.no_context);
        params.set_suppress_blank(true);
        // Los tiempos por token permiten partir segmentos largos en frases cortas.
        params.set_token_timestamps(true);
        if let Some(prompt) = &opts.initial_prompt {
            params.set_initial_prompt(prompt);
        }
        if let Some(vad) = &vad_path {
            params.set_vad_model_path(Some(vad));
            params.enable_vad(true);
            let mut vp = WhisperVadParams::new();
            vp.set_min_silence_duration(500);
            vp.set_speech_pad(200);
            params.set_vad_params(vp);
        }
        state.full(params, samples).map_err(|e| anyhow!("whisper falló: {e}"))?;
        let lang_id = state.full_lang_id_from_state();
        let detected = whisper_rs::get_lang_str(lang_id).unwrap_or("").to_string();
        let mut segments = Vec::new();
        for seg in state.as_iter() {
            let text = seg.to_str_lossy().map(|t| t.trim().to_string()).unwrap_or_default();
            if text.is_empty() {
                continue;
            }
            let words = collect_words(&seg, ctx);
            let segment = Segment {
                start: seg.start_timestamp() as f64 / 100.0,
                end: seg.end_timestamp() as f64 / 100.0,
                text,
                words,
            };
            for mut part in split_long_segment(segment, MAX_SEGMENT_S) {
                if !opts.word_timestamps {
                    part.words.clear();
                }
                segments.push(part);
            }
        }
        Ok(TranscribeOutput {
            segments,
            language: if language == "auto" { detected } else { language },
            duration: samples.len() as f64 / crate::audio::SAMPLE_RATE as f64,
        })
    }
}

/// Segmentos más largos que esto se parten en frases (subtítulos legibles, tiempos útiles).
pub const MAX_SEGMENT_S: f64 = 10.0;

/// Parte un segmento largo por palabras: corta tras puntuación cuando la parte pasa de
/// ~40 % del máximo, y obligatoriamente al llegar al máximo.
pub fn split_long_segment(segment: Segment, max_s: f64) -> Vec<Segment> {
    if segment.end - segment.start <= max_s || segment.words.len() < 2 {
        return vec![segment];
    }
    let mut parts = Vec::new();
    let mut current: Vec<Word> = Vec::new();
    let flush = |current: &mut Vec<Word>, parts: &mut Vec<Segment>| {
        if current.is_empty() {
            return;
        }
        let text = current.iter().map(|w| w.word.as_str()).collect::<Vec<_>>().join(" ");
        parts.push(Segment { start: current[0].start, end: current.last().unwrap().end, text, words: std::mem::take(current) });
    };
    for word in segment.words.iter().cloned() {
        let ends_sentence = word.word.ends_with(['.', '?', '!', ',', ';', ':']);
        current.push(word);
        let span = current.last().unwrap().end - current[0].start;
        if span >= max_s || (ends_sentence && span >= max_s * 0.4) {
            flush(&mut current, &mut parts);
        }
    }
    flush(&mut current, &mut parts);
    if let Some(first) = parts.first_mut() {
        first.start = first.start.min(segment.start);
    }
    parts
}

/// Agrupa tokens en palabras: un token que empieza con espacio abre palabra nueva.
fn collect_words(seg: &whisper_rs::WhisperSegment<'_>, ctx: &WhisperContext) -> Vec<Word> {
    let eot = ctx.token_eot();
    let mut words: Vec<Word> = Vec::new();
    for i in 0..seg.n_tokens() {
        let Some(token) = seg.get_token(i) else { continue };
        let data = token.token_data();
        if data.id >= eot {
            continue; // tokens especiales y marcas de tiempo
        }
        let Ok(piece) = token.to_str_lossy() else { continue };
        let piece = piece.to_string();
        if piece.is_empty() {
            continue;
        }
        let (start, end) = (data.t0 as f64 / 100.0, data.t1 as f64 / 100.0);
        match words.last_mut() {
            Some(last) if !piece.starts_with(' ') => {
                last.word.push_str(&piece);
                last.end = end.max(last.end);
                last.probability = last.probability.min(data.p);
            }
            _ => words.push(Word { start, end, word: piece, probability: data.p }),
        }
    }
    for w in &mut words {
        w.word = w.word.trim().to_string();
    }
    words.retain(|w| !w.word.is_empty());
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(start: f64, end: f64, word: &str) -> Word {
        Word { start, end, word: word.into(), probability: 1.0 }
    }

    #[test]
    fn splits_long_segments_at_punctuation() {
        let words = vec![w(0.0, 1.0, "Hola"), w(1.0, 4.5, "amigos,"), w(4.6, 8.0, "miren"), w(8.0, 11.0, "esto."), w(11.0, 13.0, "Fin")];
        let seg = Segment { start: 0.0, end: 13.0, text: "Hola amigos, miren esto. Fin".into(), words };
        let parts = split_long_segment(seg, 10.0);
        let texts: Vec<&str> = parts.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, vec!["Hola amigos,", "miren esto.", "Fin"]);
        assert_eq!((parts[1].start, parts[1].end), (4.6, 11.0));
        let short = Segment { start: 0.0, end: 3.0, text: "corto".into(), words: vec![] };
        assert_eq!(split_long_segment(short, 10.0).len(), 1);
    }
}
