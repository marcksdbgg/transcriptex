//! Subtítulos: texto plano (para `run`), segmentos con tiempo (para `transcribe`)
//! y selección de pista con prioridad de idiomas.
use anyhow::{bail, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;

static TAG_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"<[^>]+>").unwrap());
// Cabeceras VTT, incluidas las de YouTube ("Kind: captions", "Language: es").
static HEADER_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^(WEBVTT|NOTE|STYLE|REGION)\b|^(Kind|Language):\s*\S+$").unwrap());
static DIGITS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\d+$").unwrap());
static CUE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(\d{1,2}:\d{2}(?::\d{2})?[.,]\d+)\s*-->\s*(\d{1,2}:\d{2}(?::\d{2})?[.,]\d+)").unwrap()
});

pub const SUBTITLE_EXT_PRIORITY: &[&str] = &["vtt", "srv3", "srv2", "srv1", "ttml", "xml", "srt", "json3", "json"];

/// Limpia una línea: quita etiquetas, decodifica entidades HTML y colapsa espacios.
pub fn clean_line(line: &str) -> String {
    let value = line.replace('\u{200b}', " ");
    let value = TAG_RE.replace_all(&value, "");
    let value = html_escape::decode_html_entities(&value);
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Quita vacías y repeticiones consecutivas (subtítulos automáticos "rodantes").
pub fn dedupe_adjacent(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in lines {
        if line.is_empty() || out.last() == Some(&line) {
            continue;
        }
        out.push(line);
    }
    out
}

pub fn parse_vtt_or_srt(text: &str) -> String {
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !HEADER_RE.is_match(l) && !l.contains("-->") && !DIGITS_RE.is_match(l))
        .map(clean_line)
        .filter(|l| !l.is_empty())
        .collect();
    dedupe_adjacent(lines).join("\n")
}

fn json3_events(text: &str) -> Result<Vec<Value>> {
    let value: Value = serde_json::from_str(text)?;
    Ok(value.get("events").and_then(|e| e.as_array()).cloned().unwrap_or_default())
}

fn segs_text(event: &Value) -> Option<String> {
    let segs = event.get("segs")?.as_array()?;
    Some(
        segs.iter()
            .filter_map(|s| s.as_object())
            .map(|s| match s.get("utf8") {
                Some(Value::String(t)) => t.clone(),
                Some(Value::Null) | None => String::new(),
                Some(other) => other.to_string(),
            })
            .collect(),
    )
}

pub fn parse_json3(text: &str) -> Result<String> {
    let mut lines = Vec::new();
    for event in json3_events(text)? {
        let Some(content) = segs_text(&event) else { continue };
        if content.is_empty() {
            continue;
        }
        for line in content.lines() {
            let line = clean_line(line);
            if !line.is_empty() {
                lines.push(line);
            }
        }
    }
    Ok(dedupe_adjacent(lines).join("\n"))
}

fn local_name<'a>(node: &roxmltree::Node<'a, 'a>) -> &'a str {
    node.tag_name().name()
}

fn node_text(node: &roxmltree::Node, sep: &str) -> String {
    node.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect::<Vec<_>>().join(sep)
}

pub fn parse_xml_timedtext(text: &str) -> Result<String> {
    let doc = roxmltree::Document::parse(text)?;
    let lines = doc
        .descendants()
        .filter(|n| n.is_element() && matches!(local_name(n), "p" | "text"))
        .map(|n| clean_line(&node_text(&n, "")))
        .filter(|l| !l.is_empty())
        .collect();
    Ok(dedupe_adjacent(lines).join("\n"))
}

fn decode(data: &[u8]) -> String {
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    String::from_utf8_lossy(data).to_string()
}

/// Texto plano de un archivo de subtítulos, eligiendo el parser por extensión o contenido.
pub fn parse_subtitle_bytes(data: &[u8], ext_hint: &str) -> String {
    let text = decode(data);
    let ext = ext_hint.trim().trim_matches('.').to_lowercase();
    let fallback = |r: Result<String>| r.unwrap_or_else(|_| parse_vtt_or_srt(&text));
    match ext.as_str() {
        "json" | "json3" => fallback(parse_json3(&text)),
        "ttml" | "xml" | "srv1" | "srv2" | "srv3" => fallback(parse_xml_timedtext(&text)),
        "srt" | "vtt" | "sbv" => parse_vtt_or_srt(&text),
        _ => {
            let trimmed = text.trim_start();
            if trimmed.starts_with('{') {
                fallback(parse_json3(&text))
            } else if trimmed.starts_with('<') {
                fallback(parse_xml_timedtext(&text))
            } else {
                parse_vtt_or_srt(&text)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Segmentos con tiempo
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TimedSegment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

pub fn parse_seconds(value: &str) -> f64 {
    let value = value.trim().replace(',', ".");
    if let Some(ms) = value.strip_suffix("ms") {
        return ms.parse::<f64>().unwrap_or(f64::NAN) / 1000.0;
    }
    if let Some(s) = value.strip_suffix('s') {
        return s.parse::<f64>().unwrap_or(f64::NAN);
    }
    value
        .split(':')
        .rev()
        .enumerate()
        .map(|(i, p)| p.parse::<f64>().unwrap_or(f64::NAN) * 60f64.powi(i as i32))
        .sum()
}

fn add(out: &mut Vec<TimedSegment>, start: f64, end: f64, content: &str) {
    let clean = clean_line(content);
    if clean.is_empty() || !start.is_finite() || !end.is_finite() || !(0.0 <= start && start < end) {
        return;
    }
    if let Some(prev) = out.last_mut() {
        if prev.text == clean && start < prev.end {
            prev.end = prev.end.max(end);
            return;
        }
    }
    out.push(TimedSegment { start, end, text: clean });
}

fn attr_f64(node: &roxmltree::Node, name: &str) -> Option<f64> {
    node.attribute(name).and_then(|v| v.trim().parse::<f64>().ok())
}

pub fn parse_subtitle_segments(data: &[u8], ext_hint: &str) -> Result<Vec<TimedSegment>> {
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let text = std::str::from_utf8(data)?;
    let ext = ext_hint.to_lowercase();
    let ext = ext.trim_start_matches('.');
    let trimmed = text.trim_start();
    let mut out = Vec::new();
    if matches!(ext, "json" | "json3") || trimmed.starts_with('{') {
        for event in json3_events(text)? {
            let Some(start_ms) = event.get("tStartMs").and_then(Value::as_f64) else { continue };
            let content = segs_text(&event).unwrap_or_default();
            let start = start_ms / 1000.0;
            let end = start + event.get("dDurationMs").and_then(Value::as_f64).unwrap_or(0.0) / 1000.0;
            add(&mut out, start, end, &content);
        }
    } else if matches!(ext, "xml" | "ttml" | "srv1" | "srv2" | "srv3") || trimmed.starts_with('<') {
        let doc = roxmltree::Document::parse(text)?;
        for node in doc.descendants().filter(|n| n.is_element() && matches!(local_name(n), "p" | "text")) {
            let (start, end) = if let Some(t) = attr_f64(&node, "t") {
                let s = t / 1000.0;
                (s, s + attr_f64(&node, "d").unwrap_or(0.0) / 1000.0)
            } else {
                let s = parse_seconds(node.attribute("begin").or(node.attribute("start")).unwrap_or("0"));
                let e = match node.attribute("end") {
                    Some(e) => parse_seconds(e),
                    None => s + parse_seconds(node.attribute("dur").unwrap_or("0")),
                };
                (s, e)
            };
            add(&mut out, start, end, &node_text(&node, " "));
        }
    } else {
        let lines: Vec<&str> = text.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            if let Some(caps) = CUE_RE.captures(lines[i]) {
                let mut content = Vec::new();
                let mut j = i + 1;
                while j < lines.len() && !lines[j].trim().is_empty() && !CUE_RE.is_match(lines[j]) {
                    content.push(lines[j]);
                    j += 1;
                }
                add(&mut out, parse_seconds(&caps[1]), parse_seconds(&caps[2]), &content.join(" "));
                i = j;
            } else {
                i += 1;
            }
        }
    }
    if out.is_empty() {
        bail!(crate::report::CliError { kind: "ValueError", message: "No usable timed subtitle cues found".into() });
    }
    Ok(dedupe_rolling(out))
}

/// Subtítulos automáticos "rodantes" (YouTube): cada cue repite la línea anterior y agrega
/// una nueva, con cues de 10 ms intermedios. Se conserva solo el texto nuevo de cada cue.
pub fn dedupe_rolling(segments: Vec<TimedSegment>) -> Vec<TimedSegment> {
    let mut out: Vec<TimedSegment> = Vec::new();
    for seg in segments {
        let Some(last) = out.last_mut() else {
            out.push(seg);
            continue;
        };
        if seg.text == last.text || last.text.ends_with(&seg.text) {
            last.end = last.end.max(seg.end);
            continue;
        }
        if let Some(rest) = seg.text.strip_prefix(last.text.as_str()) {
            let rest = rest.trim();
            if rest.is_empty() {
                last.end = last.end.max(seg.end);
                continue;
            }
            // El texto nuevo empieza donde termina el anterior.
            let start = seg.start.max(last.end.min(seg.end));
            out.push(TimedSegment { start, end: seg.end.max(start + 0.01), text: rest.to_string() });
            continue;
        }
        out.push(seg);
    }
    out
}

// ---------------------------------------------------------------------------
// Selección de pista
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleTrack {
    pub language: String,
    pub ext: String,
    pub url: String,
    pub source: String,
}

pub fn infer_subtitle_ext(track: &Value) -> String {
    if let Some(ext) = track.get("ext").and_then(Value::as_str) {
        let ext = ext.trim().to_lowercase();
        if !ext.is_empty() {
            return ext;
        }
    }
    let url = track.get("url").and_then(Value::as_str).unwrap_or("");
    let path = url::Url::parse(url).map(|u| u.path().to_lowercase()).unwrap_or_else(|_| url.to_lowercase());
    for ext in ["vtt", "srt", "ttml", "xml", "json3", "json", "srv3", "srv2", "srv1"] {
        if path.ends_with(&format!(".{ext}")) {
            return ext.to_string();
        }
    }
    "vtt".into()
}

fn collect_tracks(payload: Option<&Value>, source: &str) -> Vec<SubtitleTrack> {
    let mut tracks = Vec::new();
    let Some(map) = payload.and_then(Value::as_object) else { return tracks };
    for (language, formats) in map {
        let Some(formats) = formats.as_array() else { continue };
        for track in formats {
            let url = track.get("url").and_then(Value::as_str).unwrap_or("").trim();
            if url.is_empty() {
                continue;
            }
            tracks.push(SubtitleTrack {
                language: language.clone(),
                ext: infer_subtitle_ext(track),
                url: url.to_string(),
                source: source.to_string(),
            });
        }
    }
    tracks
}

fn rank(track: &SubtitleTrack) -> (usize, String) {
    let idx = SUBTITLE_EXT_PRIORITY.iter().position(|e| *e == track.ext).unwrap_or(SUBTITLE_EXT_PRIORITY.len() + 1);
    (idx, track.language.clone())
}

fn best(tracks: &[&SubtitleTrack]) -> Option<SubtitleTrack> {
    tracks.iter().min_by_key(|t| rank(t)).map(|t| (*t).clone())
}

pub fn language_matches(actual: &str, pref: &str) -> bool {
    let (a, p) = (actual.to_lowercase(), pref.to_lowercase());
    a == p || a.starts_with(&format!("{p}-")) || a.starts_with(&format!("{p}_"))
}

fn pick_by_language(tracks: &[SubtitleTrack], prefs: &[String]) -> Option<SubtitleTrack> {
    for pref in prefs {
        let candidates: Vec<&SubtitleTrack> = tracks.iter().filter(|t| language_matches(&t.language, pref)).collect();
        if !candidates.is_empty() {
            return best(&candidates);
        }
    }
    None
}

pub fn select_subtitle_track(info: &Value, lang_priority: &[String]) -> Option<SubtitleTrack> {
    let manual = collect_tracks(info.get("subtitles"), "manual");
    let auto = collect_tracks(info.get("automatic_captions"), "auto");
    let prefs: Vec<String> = lang_priority.iter().map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect();
    if !prefs.is_empty() {
        if let Some(t) = pick_by_language(&manual, &prefs) {
            return Some(t);
        }
        if let Some(t) = pick_by_language(&auto, &prefs) {
            return Some(t);
        }
    }
    best(&manual.iter().collect::<Vec<_>>()).or_else(|| best(&auto.iter().collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_parsers() {
        assert_eq!(parse_vtt_or_srt("WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHola\n\n00:00:01.000 --> 00:00:02.000\nMundo\n"), "Hola\nMundo");
        let j = r#"{"events":[{"segs":[{"utf8":"Linea 1"}]},{"segs":[{"utf8":"Linea 2"}]}]}"#;
        assert_eq!(parse_json3(j).unwrap(), "Linea 1\nLinea 2");
        assert_eq!(parse_xml_timedtext("<transcript><text start=\"0\">Alpha</text><text>Beta</text></transcript>").unwrap(), "Alpha\nBeta");
        assert_eq!(parse_subtitle_bytes(b"1\n00:00:00,000 --> 00:00:01,000\nHola\n", "srt"), "Hola");
        assert_eq!(parse_vtt_or_srt("A\nA\nB\nB\nC"), "A\nB\nC");
        assert_eq!(parse_vtt_or_srt("WEBVTT\nKind: captions\nLanguage: es\n\n00:00:00.000 --> 00:00:01.000\nHola"), "Hola");
        assert_eq!(clean_line("Tom &amp; <b>Jerry</b>"), "Tom & Jerry");
    }

    #[test]
    fn timed_parsers() {
        let expected = vec![TimedSegment { start: 1.0, end: 3.0, text: "Hola mundo".into() }];
        assert_eq!(parse_subtitle_segments(b"WEBVTT\n\n00:00:01.000 --> 00:00:03.000 align:start\nHola <b>mundo</b>\n", "vtt").unwrap(), expected);
        assert_eq!(parse_subtitle_segments(b"1\n00:00:01,000 --> 00:00:03,000\nHola mundo\n", "srt").unwrap(), expected);
        assert_eq!(parse_subtitle_segments(b"<transcript><text start=\"1\" dur=\"2\">Hola mundo</text></transcript>", "").unwrap(), expected);
        assert!(parse_subtitle_segments(b"WEBVTT\n\n", "vtt").is_err());
        assert_eq!(parse_seconds("1:02:03.5"), 3723.5);
        // YouTube auto: cues rodantes con repetición de la línea anterior.
        let rolling = b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHola amigos\n\n00:00:02.000 --> 00:00:02.010\nHola amigos\n\n00:00:02.010 --> 00:00:04.000\nHola amigos\nhoy cocinamos\n\n00:00:04.000 --> 00:00:04.010\nhoy cocinamos\n\n00:00:04.010 --> 00:00:06.000\nhoy cocinamos\nceviche\n";
        let segs = parse_subtitle_segments(rolling, "vtt").unwrap();
        let texts: Vec<&str> = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, vec!["Hola amigos", "hoy cocinamos", "ceviche"]);
        assert_eq!(parse_seconds("02.5"), 2.5);
    }

    #[test]
    fn track_selection_prefers_manual_in_any_preferred_language() {
        let info = json!({
            "subtitles": {"en": [{"ext": "vtt", "url": "https://x/en.vtt"}]},
            "automatic_captions": {"es": [{"ext": "json3", "url": "https://x/es"}, {"ext": "vtt", "url": "https://x/es.vtt"}]}
        });
        let t = select_subtitle_track(&info, &["es".into(), "en".into()]).unwrap();
        assert_eq!((t.language.as_str(), t.source.as_str()), ("en", "manual"));
        let t = select_subtitle_track(&json!({"automatic_captions": info["automatic_captions"]}), &["es".into()]).unwrap();
        assert_eq!(t.ext, "vtt");
        assert!(language_matches("es-419", "es"));
        assert!(select_subtitle_track(&json!({}), &[]).is_none());
    }
}
