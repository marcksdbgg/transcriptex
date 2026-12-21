//! Cuadros clave con más información y OCR local (ocrs, Rust puro).
//!
//! 1. ffmpeg muestrea el video a `sample_fps` (PPM por tubería).
//! 2. Candidatos: cambio de imagen respecto del último candidato, o cada `max_gap` s.
//! 3. OCR en paralelo de cada candidato.
//! 4. Puntaje = cantidad de texto + bonos por precios/teléfonos/códigos/RUC + nitidez.
//! 5. Selección codiciosa sin casi duplicados (imagen parecida *y* texto parecido).
use crate::tools;
use crate::util::{collapse_ws, fold, mmss};
use anyhow::{bail, Context, Result};
use image::{GrayImage, RgbImage};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};

pub static PRICE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(
    r"(?i)(?:s/\.?\s?\d[\d.,]*|\$\s?\d[\d.,]*|\d[\d.,]*\s?(?:soles|sol|usd|d[oó]lares)\b|x\s?(?:caja|cajon|cajón|docena|doc|ciento|millar|unidad|und|uni|pieza|pza)s?\b(?:\s?de\s?\d+)?|(?:caja|docena|ciento|paquete|bolsa|cajón|cajon)\s?(?:de|x)\s?\d+)"
).unwrap());
pub static PHONE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?:\+?51[\s-]?)?9\d{2}[\s-]?\d{3}[\s-]?\d{3}\b").unwrap());
pub static CODE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(
    r"(?i)\b(?:c[oó]d(?:igo)?|cod|ref|item|art|mod(?:elo)?|sku)\b\.?\s?[:#-]?\s?[A-Z0-9-]*\d[A-Z0-9-]*\b"
).unwrap());
pub static RUC_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)\bRUC\s?:?\s?(\d{11})\b").unwrap());

#[derive(Debug, Clone, Serialize)]
pub struct OcrLine {
    pub text: String,
    pub confidence: f32,
    #[serde(rename = "box")]
    pub bbox: [i32; 4],
}

pub struct Sample {
    pub t: f64,
    pub image: RgbImage,
    pub thumb: Vec<f32>,
    pub dhash: u64,
    pub sharpness: f64,
    pub brightness: f64,
}

#[derive(Clone)]
pub struct Frame {
    pub t: f64,
    pub jpg: Vec<u8>,
    pub image: RgbImage,
    pub dhash: u64,
    pub sharpness: f64,
    pub reason: String,
    pub ocr_lines: Vec<OcrLine>,
    pub score: f64,
}

impl Frame {
    pub fn text(&self) -> String {
        self.ocr_lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" | ")
    }
}

// ---------------------------------------------------------------------------
// Utilidades puras
// ---------------------------------------------------------------------------

pub fn normalize_text(value: &str) -> String {
    static NON: Lazy<Regex> = Lazy::new(|| Regex::new(r"[^a-z0-9/$]+").unwrap());
    NON.replace_all(&fold(value), " ").trim().to_string()
}

pub fn text_similarity(a: &str, b: &str) -> f64 {
    let (na, nb) = (normalize_text(a).replace(' ', ""), normalize_text(b).replace(' ', ""));
    if na.is_empty() && nb.is_empty() {
        return 1.0;
    }
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    strsim::normalized_levenshtein(&na, &nb)
}

/// Descarta ruido de OCR: exige alguna palabra de 3+ letras/dígitos, o un precio/teléfono.
pub fn is_meaningful(text: &str) -> bool {
    let long_token = text.split(|c: char| !c.is_alphanumeric()).any(|t| t.chars().count() >= 3);
    static DECIMAL: Lazy<Regex> = Lazy::new(|| Regex::new(r"\d+[.,]\d+").unwrap());
    long_token || DECIMAL.is_match(text) || PRICE_RE.is_match(text) || PHONE_RE.is_match(text)
}

pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

pub fn info_score(lines: &[OcrLine]) -> f64 {
    let text = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
    let base: f64 = lines.iter().map(|l| l.text.chars().count().min(60) as f64 * l.confidence as f64).sum();
    let bonus = 40 * PRICE_RE.find_iter(&text).count() + 40 * PHONE_RE.find_iter(&text).count()
        + 25 * CODE_RE.find_iter(&text).count() + 25 * RUC_RE.find_iter(&text).count();
    ((base.min(400.0) + (bonus as f64).min(200.0)) * 100.0).round() / 100.0
}

pub fn select_frames(candidates: &[Frame], max_frames: usize) -> Vec<Frame> {
    if candidates.is_empty() {
        return vec![];
    }
    let mut chosen = vec![candidates[0].clone()];
    let mut rest: Vec<&Frame> = candidates[1..].iter().collect();
    rest.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap().then(a.t.partial_cmp(&b.t).unwrap()));
    for frame in rest {
        if chosen.len() >= max_frames {
            break;
        }
        let duplicate = chosen.iter().any(|kept| {
            let d = hamming(frame.dhash, kept.dhash);
            d <= 6 || (d <= 12 && text_similarity(&frame.text(), &kept.text()) >= 0.8)
        });
        if !duplicate {
            chosen.push(frame.clone());
        }
    }
    chosen.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap());
    chosen
}

#[derive(Debug, Clone, Serialize)]
pub struct ScreenText {
    pub text: String,
    pub first_seen_s: f64,
    pub seen_in: usize,
}

pub fn consolidate_text(frames: &[Frame]) -> Vec<ScreenText> {
    let mut unique: Vec<ScreenText> = Vec::new();
    for frame in frames {
        for line in &frame.ocr_lines {
            let text = line.text.trim();
            if normalize_text(text).chars().count() < 2 {
                continue;
            }
            match unique.iter_mut().find(|u| text_similarity(&u.text, text) >= 0.85) {
                Some(u) => {
                    u.seen_in += 1;
                    if text.chars().count() > u.text.chars().count() && line.confidence >= 0.9 {
                        u.text = text.to_string();
                    }
                }
                None => unique.push(ScreenText { text: text.into(), first_seen_s: (frame.t * 100.0).round() / 100.0, seen_in: 1 }),
            }
        }
    }
    unique
}

/// Precios, teléfonos, códigos y RUC en un texto libre.
pub fn detect_entities(text: &str) -> Value {
    fn uniq<I: Iterator<Item = String>>(items: I) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        items
            .map(|v| collapse_ws(&v).trim_matches(|c: char| " .,:;".contains(c)).to_string())
            .filter(|v| !v.is_empty() && seen.insert(normalize_text(v).replace(' ', "")))
            .collect()
    }
    json!({
        "precios": uniq(PRICE_RE.find_iter(text).map(|m| m.as_str().to_string())),
        "telefonos": uniq(PHONE_RE.find_iter(text).map(|m| m.as_str().replace([' ', '-'], ""))),
        "codigos": uniq(CODE_RE.find_iter(text).map(|m| m.as_str().to_string())),
        "ruc": uniq(RUC_RE.captures_iter(text).map(|c| c[1].to_string())),
    })
}

// ---------------------------------------------------------------------------
// Muestreo con ffmpeg
// ---------------------------------------------------------------------------

fn to_gray(image: &RgbImage) -> GrayImage {
    image::DynamicImage::ImageRgb8(image.clone()).to_luma8()
}

fn thumb_and_hash(gray: &GrayImage) -> (Vec<f32>, u64) {
    use image::imageops::{resize, FilterType};
    let small = resize(gray, 32, 56, FilterType::Triangle);
    let thumb = small.pixels().map(|p| p.0[0] as f32).collect();
    let dh = resize(gray, 9, 8, FilterType::Triangle);
    let mut value = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            value = (value << 1) | (dh.get_pixel(x + 1, y).0[0] > dh.get_pixel(x, y).0[0]) as u64;
        }
    }
    (thumb, value)
}

fn sharpness(gray: &GrayImage) -> f64 {
    use image::imageops::{resize, FilterType};
    let g = if gray.width() > 360 {
        resize(gray, 360, (gray.height() as f64 * 360.0 / gray.width() as f64) as u32, FilterType::Triangle)
    } else {
        gray.clone()
    };
    let (w, h) = g.dimensions();
    if w < 3 || h < 3 {
        return 0.0;
    }
    let mut values = Vec::with_capacity((w * h) as usize);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let c = g.get_pixel(x, y).0[0] as f64;
            let lap = g.get_pixel(x - 1, y).0[0] as f64 + g.get_pixel(x + 1, y).0[0] as f64
                + g.get_pixel(x, y - 1).0[0] as f64 + g.get_pixel(x, y + 1).0[0] as f64 - 4.0 * c;
            values.push(lap);
        }
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / values.len() as f64
}

fn read_ppm_token(reader: &mut impl BufRead) -> Result<Option<String>> {
    let mut token = String::new();
    loop {
        let mut byte = [0u8; 1];
        if reader.read(&mut byte)? == 0 {
            return Ok(if token.is_empty() { None } else { Some(token) });
        }
        let c = byte[0] as char;
        if c == '#' {
            let mut skip = String::new();
            reader.read_line(&mut skip)?;
            continue;
        }
        if c.is_ascii_whitespace() {
            if !token.is_empty() {
                return Ok(Some(token));
            }
        } else {
            token.push(c);
        }
    }
}

pub fn sample_video(path: &Path, sample_fps: f64, max_side: u32, quiet: bool) -> Result<Vec<Sample>> {
    let ffmpeg = tools::ffmpeg(quiet)?;
    let filter = format!("fps={sample_fps},scale='if(gt(iw,ih),min({max_side},iw),-2)':'if(gt(iw,ih),-2,min({max_side},ih))'");
    let mut child = Command::new(ffmpeg)
        .args(["-nostdin", "-loglevel", "error", "-i"])
        .arg(path)
        .args(["-an", "-vf", &filter, "-f", "image2pipe", "-vcodec", "ppm", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("no se pudo ejecutar ffmpeg")?;
    let mut reader = BufReader::with_capacity(1 << 20, child.stdout.take().unwrap());
    let mut samples = Vec::new();
    let mut index = 0usize;
    while let Some(magic) = read_ppm_token(&mut reader)? {
        if magic != "P6" {
            bail!("ffmpeg devolvió un cuadro no PPM");
        }
        let w: u32 = read_ppm_token(&mut reader)?.context("PPM")?.parse()?;
        let h: u32 = read_ppm_token(&mut reader)?.context("PPM")?.parse()?;
        let _max: u32 = read_ppm_token(&mut reader)?.context("PPM")?.parse()?;
        let mut data = vec![0u8; (w * h * 3) as usize];
        reader.read_exact(&mut data)?;
        let image = RgbImage::from_raw(w, h, data).context("PPM inválido")?;
        let gray = to_gray(&image);
        let (thumb, dhash) = thumb_and_hash(&gray);
        let brightness = gray.pixels().map(|p| p.0[0] as f64).sum::<f64>() / (w * h) as f64;
        samples.push(Sample { t: index as f64 / sample_fps, sharpness: sharpness(&gray), image, thumb, dhash, brightness });
        index += 1;
    }
    let status = child.wait()?;
    if !status.success() && samples.is_empty() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        bail!("ffmpeg no pudo leer el video: {}", err.trim());
    }
    Ok(samples)
}

fn mean_abs_diff(a: &[f32], b: &[f32]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y).abs() as f64).sum::<f64>() / a.len().max(1) as f64
}

fn encode_jpeg(image: &RgbImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode_image(image)?;
    Ok(out)
}

fn frame_from(sample: &Sample, reason: &str) -> Result<Frame> {
    Ok(Frame { t: sample.t, jpg: encode_jpeg(&sample.image)?, image: sample.image.clone(), dhash: sample.dhash,
               sharpness: sample.sharpness, reason: reason.into(), ocr_lines: vec![], score: 0.0 })
}

pub fn pick_candidates(samples: &[Sample], max_candidates: usize) -> Result<Vec<Frame>> {
    const CHANGE: f64 = 20.0;
    const MAX_GAP: f64 = 6.0;
    const MIN_SPACING: f64 = 1.5;
    const WINDOW: usize = 2;
    let usable: Vec<&Sample> = {
        let bright: Vec<&Sample> = samples.iter().filter(|s| s.brightness > 10.0).collect();
        if bright.is_empty() { samples.iter().collect() } else { bright }
    };
    if usable.is_empty() {
        return Ok(vec![]);
    }
    let best_in = |from: usize| -> usize {
        (from..(from + WINDOW + 1).min(usable.len()))
            .max_by(|a, b| usable[*a].sharpness.partial_cmp(&usable[*b].sharpness).unwrap())
            .unwrap()
    };
    let first = best_in(0);
    let mut candidates = vec![frame_from(usable[first], "inicio")?];
    let mut anchor = first;
    let mut i = first + 1;
    while i < usable.len() {
        let (s, a) = (usable[i], usable[anchor]);
        if s.t - a.t < MIN_SPACING {
            i += 1;
            continue;
        }
        let change = mean_abs_diff(&s.thumb, &a.thumb);
        let reason = if change > CHANGE {
            "cambio de escena"
        } else if s.t - a.t >= MAX_GAP && change > CHANGE / 3.0 {
            "cambio gradual"
        } else if s.t - a.t >= MAX_GAP * 2.0 {
            "intervalo"
        } else {
            i += 1;
            continue;
        };
        let best = best_in(i);
        if candidates.iter().all(|c| hamming(usable[best].dhash, c.dhash) > 4) {
            candidates.push(frame_from(usable[best], reason)?);
        }
        anchor = best;
        i = best + 1;
    }
    if candidates.len() > max_candidates {
        let stride = candidates.len() as f64 / max_candidates as f64;
        candidates = (0..max_candidates).map(|k| candidates[(k as f64 * stride) as usize].clone()).collect();
    }
    Ok(candidates)
}

// ---------------------------------------------------------------------------
// OCR
// ---------------------------------------------------------------------------

pub struct Ocr {
    engine: ocrs::OcrEngine,
}

impl Ocr {
    pub fn new(quiet: bool) -> Result<Self> {
        let (det, rec) = crate::models::ocr_models(quiet)?;
        let engine = ocrs::OcrEngine::new(ocrs::OcrEngineParams {
            detection_model: Some(rten::Model::load_file(det)?),
            recognition_model: Some(rten::Model::load_file(rec)?),
            ..Default::default()
        })?;
        Ok(Self { engine })
    }

    pub fn read(&self, image: &RgbImage, ignore: &[String]) -> Result<Vec<OcrLine>> {
        use ocrs::TextItem;
        let source = ocrs::ImageSource::from_bytes(image.as_raw(), image.dimensions())?;
        let input = self.engine.prepare_input(source)?;
        let words = self.engine.detect_words(&input)?;
        let lines = self.engine.find_text_lines(&input, &words);
        let recognized = self.engine.recognize_text(&input, &lines)?;
        let ignored: Vec<String> = ignore.iter().filter(|s| !s.is_empty()).map(|s| normalize_text(s).replace(' ', "")).collect();
        let mut out = Vec::new();
        for line in recognized.into_iter().flatten() {
            let text = collapse_ws(&line.to_string());
            let key = normalize_text(&text).replace(' ', "");
            if !is_meaningful(&text) || ignored.contains(&key) {
                continue;
            }
            let r = line.bounding_rect();
            out.push(OcrLine { text, confidence: 1.0, bbox: [r.left(), r.top(), r.right(), r.bottom()] });
        }
        out.sort_by_key(|l| (l.bbox[1], l.bbox[0]));
        Ok(out)
    }
}

pub struct KeyframeStats {
    pub duration_s: f64,
    pub samples: usize,
    pub candidates: usize,
    pub selected: usize,
}

pub fn extract_keyframes(video: &Path, max_frames: usize, sample_fps: f64, ocr: &Ocr, ignore: &[String],
                         quiet: bool) -> Result<(Vec<Frame>, KeyframeStats)> {
    use rayon::prelude::*;
    let samples = sample_video(video, sample_fps, 1280, quiet)?;
    let mut candidates = pick_candidates(&samples, (max_frames * 2).max(16))?;
    candidates.par_iter_mut().for_each(|frame| {
        frame.ocr_lines = ocr.read(&frame.image, ignore).unwrap_or_default();
        frame.score = ((info_score(&frame.ocr_lines) + frame.sharpness.min(2000.0) / 100.0) * 100.0).round() / 100.0;
    });
    let chosen = select_frames(&candidates, max_frames);
    let stats = KeyframeStats {
        duration_s: samples.len() as f64 / sample_fps,
        samples: samples.len(),
        candidates: candidates.len(),
        selected: chosen.len(),
    };
    Ok((chosen, stats))
}

pub fn frames_from_images(images: &[Vec<u8>], ocr: &Ocr, ignore: &[String]) -> Vec<Frame> {
    use rayon::prelude::*;
    images
        .par_iter()
        .enumerate()
        .filter_map(|(i, data)| {
            let image = image::load_from_memory(data).ok()?.to_rgb8();
            let (_, dhash) = thumb_and_hash(&to_gray(&image));
            let lines = ocr.read(&image, ignore).unwrap_or_default();
            Some(Frame { t: i as f64, jpg: encode_jpeg(&image).ok()?, score: info_score(&lines), image, dhash,
                         sharpness: 0.0, reason: format!("foto {}", i + 1), ocr_lines: lines })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Salida
// ---------------------------------------------------------------------------

pub fn save_frames(frames: &[Frame], dir: &Path) -> Result<Vec<Value>> {
    std::fs::create_dir_all(dir)?;
    let dir_name = dir.file_name().unwrap().to_string_lossy().to_string();
    let mut saved = Vec::new();
    for (i, f) in frames.iter().enumerate() {
        let name = format!("frame_{:02}_{:07.2}s.jpg", i + 1, f.t);
        std::fs::write(dir.join(&name), &f.jpg)?;
        let text = f.text();
        saved.push(json!({
            "index": i + 1, "time_s": (f.t * 100.0).round() / 100.0, "timestamp": mmss(f.t),
            "file": format!("{dir_name}/{name}"), "reason": f.reason, "score": f.score,
            "ocr_text": text, "ocr_lines": f.ocr_lines, "entities": detect_entities(&text),
        }));
    }
    Ok(saved)
}

static FONT: &[u8] = include_bytes!("../../assets/fonts/DejaVuSans.ttf");

fn draw_text(canvas: &mut RgbImage, x: i32, y: i32, size: f32, color: [u8; 3], text: &str) {
    use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
    let font = FontRef::try_from_slice(FONT).expect("fuente embebida");
    let scaled = font.as_scaled(PxScale::from(size));
    let mut caret = x as f32;
    let baseline = y as f32 + scaled.ascent();
    for ch in text.chars() {
        let id = font.glyph_id(ch);
        let glyph = id.with_scale_and_position(size, ab_glyph::point(caret, baseline));
        caret += scaled.h_advance(id);
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let (px, py) = (bounds.min.x as i32 + gx as i32, bounds.min.y as i32 + gy as i32);
                if px >= 0 && py >= 0 && (px as u32) < canvas.width() && (py as u32) < canvas.height() {
                    let p = canvas.get_pixel_mut(px as u32, py as u32);
                    for c in 0..3 {
                        p.0[c] = (p.0[c] as f32 * (1.0 - cov) + color[c] as f32 * cov) as u8;
                    }
                }
            });
        }
    }
}

fn wrap(text: &str, width: usize, max_lines: usize) -> Vec<String> {
    let mut lines = vec![];
    let mut current = String::new();
    for word in text.split_whitespace() {
        if !current.is_empty() && current.chars().count() + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut current));
            if lines.len() == max_lines {
                return lines;
            }
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() && lines.len() < max_lines {
        lines.push(current);
    }
    lines
}

pub fn contact_sheet(frames: &[Frame], path: &Path, title: &str) -> Result<()> {
    use image::imageops::{overlay, resize, FilterType};
    if frames.is_empty() {
        return Ok(());
    }
    let columns = if frames.len() <= 6 { 3 } else { 4 };
    let thumb_w = 300u32;
    let ratio = frames.iter().map(|f| f.image.height() as f64 / f.image.width() as f64).fold(0.0, f64::max);
    let thumb_h = (thumb_w as f64 * ratio) as u32;
    let (caption, header, pad) = (74u32, if title.is_empty() { 0 } else { 44 }, 8u32);
    let rows = (frames.len() as u32).div_ceil(columns);
    let mut sheet = RgbImage::from_pixel(columns * (thumb_w + pad) + pad, header + rows * (thumb_h + caption + pad) + pad,
                                         image::Rgb([24, 24, 28]));
    if !title.is_empty() {
        draw_text(&mut sheet, pad as i32, 10, 22.0, [240, 240, 240], &title.chars().take(110).collect::<String>());
    }
    for (n, frame) in frames.iter().enumerate() {
        let (row, col) = (n as u32 / columns, n as u32 % columns);
        let x = pad + col * (thumb_w + pad);
        let y = header + pad + row * (thumb_h + caption + pad);
        let scale = (thumb_w as f64 / frame.image.width() as f64).min(thumb_h as f64 / frame.image.height() as f64);
        let (tw, th) = ((frame.image.width() as f64 * scale) as u32, (frame.image.height() as f64 * scale) as u32);
        let thumb = resize(&frame.image, tw.max(1), th.max(1), FilterType::Triangle);
        overlay(&mut sheet, &thumb, (x + (thumb_w - tw) / 2) as i64, y as i64);
        let cy = (y + thumb_h + 4) as i32;
        draw_text(&mut sheet, x as i32, cy, 17.0, [255, 214, 102], &format!("#{}  {}", n + 1, mmss(frame.t)));
        for (k, line) in wrap(&frame.text().replace(" | ", " · "), 40, 3).iter().enumerate() {
            draw_text(&mut sheet, x as i32, cy + 22 + k as i32 * 16, 13.0, [220, 220, 220], line);
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88).encode_image(&sheet)?;
    std::fs::write(path, out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(t: f64, h: u64, text: &str, score: f64) -> Frame {
        Frame { t, jpg: vec![], image: RgbImage::new(1, 1), dhash: h, sharpness: 0.0, reason: "x".into(),
                ocr_lines: if text.is_empty() { vec![] } else { vec![OcrLine { text: text.into(), confidence: 1.0, bbox: [0; 4] }] },
                score }
    }

    #[test]
    fn selection_drops_near_duplicates() {
        let frames = vec![frame(0.0, 0, "S/25 x caja", 10.0), frame(3.0, 1, "S/25 x caja", 50.0),
                          frame(6.0, (1 << 40) - 1, "Llantas anchas", 40.0), frame(9.0, u64::MAX, "", 1.0)];
        let chosen: Vec<f64> = select_frames(&frames, 3).iter().map(|f| f.t).collect();
        assert_eq!(chosen, vec![0.0, 6.0, 9.0]);
        assert!(text_similarity("S/25 x caja", "s/25xcaja") > 0.9);
    }

    #[test]
    fn entities_and_score() {
        let found = detect_entities("S/25 x caja de 15 · WhatsApp +51 907 775 426 · PRECIO REFERENCIAL · cod: A12 · RUC 20610080589");
        assert!(found["precios"].as_array().unwrap().iter().any(|v| v == "S/25"));
        assert_eq!(found["telefonos"], json!(["+51907775426"]));
        assert_eq!(found["codigos"], json!(["cod: A12"]));
        assert_eq!(found["ruc"], json!(["20610080589"]));
        let rich = info_score(&[OcrLine { text: "S/25 x caja de 15".into(), confidence: 1.0, bbox: [0; 4] }]);
        let poor = info_score(&[OcrLine { text: "hola".into(), confidence: 1.0, bbox: [0; 4] }]);
        assert!(rich > poor);
    }

    #[test]
    fn noise_filter() {
        for noise in ["Ou", "4 C", "pe", "ME", "77", "KY"] {
            assert!(!is_meaningful(noise), "{noise}");
        }
        for ok in ["LUCES", "S/25 x caja", "5 PERSONAJES", "26.90"] {
            assert!(is_meaningful(ok), "{ok}");
        }
    }

    #[test]
    fn consolidates() {
        let a = frame(0.0, 0, "S/25 x caja de 15", 0.0);
        let mut b = frame(4.0, 0, "S/25x caja de15", 0.0);
        b.ocr_lines.push(OcrLine { text: "5 PERSONAJES".into(), confidence: 1.0, bbox: [0; 4] });
        let lines = consolidate_text(&[a, b]);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].seen_in, 2);
    }

    #[test]
    fn contact_sheet_renders() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = frame(1.5, 0, "Precio S/25", 1.0);
        f.image = RgbImage::from_pixel(90, 160, image::Rgb([200, 50, 50]));
        contact_sheet(&[f], &dir.path().join("sheet.jpg"), "título ñ").unwrap();
        assert!(dir.path().join("sheet.jpg").metadata().unwrap().len() > 1000);
    }
}
