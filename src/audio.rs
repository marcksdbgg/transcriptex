//! Decodificación de audio a PCM mono 16 kHz f32 (lo que espera Whisper).
//!
//! Primero Symphonia (Rust puro: AAC/M4A/MP4, MP3, FLAC, WAV, OGG Vorbis, MKV);
//! si el códec no está soportado (p. ej. Opus/WebM), ffmpeg gestionado.
use crate::tools;
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::{Command, Stdio};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const SAMPLE_RATE: u32 = 16_000;

/// Extensiones que Symphonia decodifica de forma fiable. Para contenedores con AAC
/// (MP4/M4A/MOV/WebM/MKV...) se usa ffmpeg: Symphonia no soporta HE-AAC (SBR/PS),
/// muy común en TikTok y YouTube, y lo decodificaría mal sin avisar.
const SYMPHONIA_SAFE: &[&str] = &["wav", "wave", "mp3", "flac", "ogg", "oga"];

pub fn load_16k_mono(path: &Path, quiet: bool) -> Result<Vec<f32>> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if !SYMPHONIA_SAFE.contains(&ext.as_str()) {
        return decode_ffmpeg(path, quiet)
            .with_context(|| format!("no se pudo decodificar el audio de {}", path.display()));
    }
    match decode_symphonia(path) {
        Ok(samples) if !samples.is_empty() => Ok(samples),
        Ok(_) | Err(_) => decode_ffmpeg(path, quiet)
            .with_context(|| format!("no se pudo decodificar el audio de {}", path.display())),
    }
}

fn decode_symphonia(path: &Path) -> Result<Vec<f32>> {
    let file = std::fs::File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe().format(
        &hint, mss, &FormatOptions { enable_gapless: true, ..Default::default() }, &MetadataOptions::default(),
    )?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL && t.codec_params.sample_rate.is_some())
        .context("sin pista de audio")?;
    let track_id = track.id;
    let rate = track.codec_params.sample_rate.unwrap_or(SAMPLE_RATE);
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;
    let mut mono: Vec<f32> = Vec::new();
    let mut buffer: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let buf = buffer.get_or_insert_with(|| SampleBuffer::new(decoded.capacity() as u64, spec));
        if buf.capacity() < decoded.capacity() * channels {
            *buf = SampleBuffer::new(decoded.capacity() as u64, spec);
        }
        buf.copy_interleaved_ref(decoded);
        for frame in buf.samples().chunks(channels) {
            mono.push(frame.iter().sum::<f32>() / channels as f32);
        }
    }
    resample(&mono, rate, SAMPLE_RATE)
}

fn decode_ffmpeg(path: &Path, quiet: bool) -> Result<Vec<f32>> {
    let ffmpeg = tools::ffmpeg(quiet)?;
    let output = Command::new(ffmpeg)
        .args(["-nostdin", "-loglevel", "error", "-i"])
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-f", "f32le", "-"])
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        bail!("ffmpeg: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(output.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// Remuestreo de alta calidad (sinc) con rubato.
pub fn resample(input: &[f32], from: u32, to: u32) -> Result<Vec<f32>> {
    if from == to || input.is_empty() {
        return Ok(input.to_vec());
    }
    use rubato::{FftFixedIn, Resampler};
    let chunk = 4096;
    let mut resampler = FftFixedIn::<f32>::new(from as usize, to as usize, chunk, 2, 1)?;
    let mut out = Vec::with_capacity(input.len() * to as usize / from as usize + chunk);
    let mut pos = 0;
    while pos + chunk <= input.len() {
        let frames = resampler.process(&[&input[pos..pos + chunk]], None)?;
        out.extend_from_slice(&frames[0]);
        pos += chunk;
    }
    if pos < input.len() {
        let frames = resampler.process_partial(Some(&[&input[pos..]]), None)?;
        out.extend_from_slice(&frames[0]);
    }
    // Vaciar la latencia interna del filtro.
    let frames = resampler.process_partial::<&[f32]>(None, None)?;
    out.extend_from_slice(&frames[0]);
    let delay = resampler.output_delay();
    let expected = (input.len() as u64 * to as u64 / from as u64) as usize;
    let end = (delay + expected).min(out.len());
    Ok(out[delay.min(end)..end].to_vec())
}

pub fn write_wav(path: &Path, samples: &[f32], rate: u32) -> Result<()> {
    let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for s in samples {
        writer.write_sample((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)?;
    }
    writer.finalize()?;
    Ok(())
}
