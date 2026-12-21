//! Utilidades de archivos compartidas por run/asr/audit/search/scan (port de `fs_utils.py`).
use crate::urls::is_id_byte;
use anyhow::{Context, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

pub const META_FOLDER: &str = "_meta";
pub const UNGROUPED_FOLDER: &str = "Sin_Playlist";

static INVALID_FILENAME_CHARS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"[<>:"/\\|?*\x00-\x1F]"#).unwrap());
static MULTISPACE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());

/// Hora UTC con el formato de Python `isoformat()`: `2026-12-21T10:20:30+00:00`.
pub fn now_utc_iso() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
}

/// Variante para nombres de archivo: `2026-12-21T10-20-30+00-00`.
pub fn now_utc_iso_filename() -> String {
    now_utc_iso().replace(':', "-")
}

fn strip_space_dot(value: &str) -> &str {
    value.trim_matches(|c| c == ' ' || c == '.')
}

pub fn sanitize_name(value: &str, max_len: usize, fallback: &str) -> String {
    let unescaped = html_escape::decode_html_entities(value).to_string();
    let replaced = INVALID_FILENAME_CHARS_RE.replace_all(&unescaped, "_");
    let collapsed = MULTISPACE_RE.replace_all(&replaced, " ");
    let mut cleaned = strip_space_dot(&collapsed).to_string();
    if cleaned.is_empty() {
        cleaned = fallback.to_string();
    }
    if cleaned.chars().count() > max_len {
        let truncated: String = cleaned.chars().take(max_len).collect();
        cleaned = truncated.trim_end_matches([' ', '.']).to_string();
    }
    cleaned
}

/// `Title [VIDEOID].txt`
pub fn build_transcript_filename(video_id: &str, title: &str) -> String {
    const MAX_LEN: usize = 170;
    let suffix = format!(" [{video_id}]");
    let mut safe = sanitize_name(title, MAX_LEN, video_id);
    let allowed = 10.max(MAX_LEN as isize - suffix.chars().count() as isize) as usize;
    if safe.chars().count() > allowed {
        let truncated: String = safe.chars().take(allowed).collect();
        safe = truncated.trim_end_matches([' ', '.']).to_string();
    }
    format!("{safe}{suffix}.txt")
}

/// Divide por comas, recorta, quita vacíos y duplicados (conserva el primero).
pub fn normalize_list_arg(value: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in value.split(',') {
        let item = item.trim();
        if !item.is_empty() && !out.iter().any(|v| v == item) {
            out.push(item.to_string());
        }
    }
    out
}

pub fn extract_video_id_from_stem(stem: &str) -> String {
    let value = stem.trim();
    if value.is_empty() {
        return String::new();
    }
    if crate::urls::is_video_id(value) {
        return value.to_string();
    }
    // `\[([A-Za-z0-9_-]{11})\]$`
    if value.ends_with(']') && value.len() >= 13 {
        let bytes = value.as_bytes();
        let start = bytes.len() - 13;
        if bytes[start] == b'[' && bytes[start + 1..bytes.len() - 1].iter().all(|b| is_id_byte(*b)) {
            return value[start + 1..bytes.len() - 1].to_string();
        }
    }
    // `(?<![A-Za-z0-9_-])([A-Za-z0-9_-]{11})(?![A-Za-z0-9_-])`: la primera racha de exactamente 11.
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if is_id_byte(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_id_byte(bytes[i]) {
                i += 1;
            }
            if i - start == 11 {
                return value[start..i].to_string();
            }
        } else {
            i += 1;
        }
    }
    String::new()
}

/// `str(path.relative_to(base))`, o la ruta absoluta si no está dentro de `base`.
pub fn relative_path(path: &Path, base: &Path) -> String {
    match path.strip_prefix(base) {
        Ok(rel) => rel.display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

/// `Path.resolve()` (no exige que exista).
pub fn resolve(path: &Path) -> PathBuf {
    let expanded = expand_user(path);
    if let Ok(p) = std::fs::canonicalize(&expanded) {
        return p;
    }
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir().unwrap_or_default().join(expanded)
    };
    let mut out = PathBuf::new();
    for comp in absolute.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn expand_user(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if text == "~" || text.starts_with("~/") || text.starts_with("~\\") {
        if let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()) {
            return if text.len() <= 2 { home } else { home.join(&text[2..]) };
        }
    }
    path.to_path_buf()
}

/// Todos los `*.txt` bajo `dir` que no estén dentro de una carpeta `_meta`, en orden determinista
/// (recorrido ordenado por nombre).
pub fn transcript_files(dir: &Path) -> Vec<PathBuf> {
    if !dir.is_dir() {
        return Vec::new();
    }
    walkdir::WalkDir::new(dir)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || e.file_name() != META_FOLDER || !e.file_type().is_dir())
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "txt"))
        .map(|e| e.into_path())
        .collect()
}

/// `{video_id: ruta}` de las transcripciones en disco (gana la primera encontrada).
pub fn discover_transcripts(dir: &Path) -> HashMap<String, PathBuf> {
    let mut map = HashMap::new();
    for path in transcript_files(dir) {
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let id = extract_video_id_from_stem(&stem);
        if !id.is_empty() {
            map.entry(id).or_insert(path);
        }
    }
    map
}

/// Escribe texto UTF-8 como `Path.write_text` de Python (en Windows, `\n` → `\r\n`).
pub fn write_text(path: &Path, text: &str) -> Result<()> {
    let data = if cfg!(windows) { text.replace('\n', "\r\n") } else { text.to_string() };
    crate::util::write_atomic(path, data.as_bytes())
}

/// Bloque de cabecera + texto de una transcripción (formato compartido por run y asr).
#[allow(clippy::too_many_arguments)]
pub fn write_transcript_file(path: &Path, title: &str, video_id: &str, url: &str, channel: &str, language: &str,
                             source: &str, text: &str) -> Result<()> {
    let lines = [
        format!("Title: {title}"),
        format!("Video ID: {video_id}"),
        format!("Video URL: {url}"),
        format!("Channel: {channel}"),
        format!("Subtitle language: {language}"),
        format!("Subtitle source: {source}"),
        format!("Generated at: {}", now_utc_iso()),
        String::new(),
        "-----".into(),
        String::new(),
        text.to_string(),
        String::new(),
    ];
    write_text(path, &lines.join("\n"))
}

/// `shutil.copy2`: copia contenido y permisos, y conserva la fecha de modificación.
pub fn copy2(src: &Path, dest: &Path) -> Result<()> {
    std::fs::copy(src, dest).with_context(|| format!("{} -> {}", src.display(), dest.display()))?;
    if let Ok(modified) = std::fs::metadata(src).and_then(|m| m.modified()) {
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(dest) {
            let _ = file.set_modified(modified);
        }
    }
    Ok(())
}

/// Texto para humanos sin salto de línea (stdout, o stderr con `--json`), con flush.
pub fn print_inline(text: &str) {
    if crate::report::json_mode() {
        eprint!("{text}");
        let _ = std::io::stderr().flush();
    } else {
        print!("{text}");
        let _ = std::io::stdout().flush();
    }
}

/// Primeros `n` caracteres (no bytes).
pub fn take_chars(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// `repr()` de Python para una cadena simple (comillas simples salvo que contenga `'`).
pub fn py_repr(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Lee una línea de stdin (sin el salto). `None` en EOF o error.
pub fn read_line(prompt: &str) -> Option<String> {
    print_inline(prompt);
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => {
            if crate::report::interrupted() {
                return None;
            }
            Some(line.trim_end_matches(['\n', '\r']).to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_transcript_filename_contains_id() {
        let name = build_transcript_filename("abc123XYZ_9", "Titulo de prueba");
        assert_eq!(name, "Titulo de prueba [abc123XYZ_9].txt");
        let long = "x".repeat(300);
        let name = build_transcript_filename("abc123XYZ_9", &long);
        assert!(name.ends_with("[abc123XYZ_9].txt"));
        assert_eq!(name.chars().count(), 156 + " [abc123XYZ_9].txt".len());
        assert_eq!(build_transcript_filename("abc123XYZ_9", ""), "abc123XYZ_9 [abc123XYZ_9].txt");
    }

    #[test]
    fn extract_video_id_from_stems() {
        assert_eq!(extract_video_id_from_stem("abc123XYZ_9"), "abc123XYZ_9");
        assert_eq!(extract_video_id_from_stem("Mi video favorito [abc123XYZ_9]"), "abc123XYZ_9");
        assert_eq!(extract_video_id_from_stem("old abc123XYZ_9 file"), "abc123XYZ_9");
        assert_eq!(extract_video_id_from_stem("too-long-token-here"), "");
        assert_eq!(extract_video_id_from_stem("   "), "");
    }

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_name("Tom &amp; Jerry: \"Pilot\"?", 110, "untitled"), "Tom & Jerry_ _Pilot__");
        assert_eq!(sanitize_name("  ..  ", 110, "untitled"), "untitled");
        assert_eq!(sanitize_name("a   b\t\nc.", 110, "x"), "a b__c"); // control chars → "_"
        assert_eq!(sanitize_name("a \u{a0}  b.", 110, "x"), "a b");
        assert_eq!(sanitize_name("abcde. fgh", 6, "x"), "abcde");
        assert_eq!(sanitize_name("It&#39;s", 110, "x"), "It's");
    }

    #[test]
    fn list_args_and_repr() {
        assert_eq!(normalize_list_arg(" es, en,,es ,fr"), vec!["es", "en", "fr"]);
        assert!(normalize_list_arg("").is_empty());
        assert_eq!(py_repr("x"), "'x'");
        assert_eq!(py_repr("it's"), "\"it's\"");
    }

    #[test]
    fn discovery_skips_meta() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("_meta")).unwrap();
        std::fs::create_dir_all(root.join("PL")).unwrap();
        std::fs::write(root.join("_meta/x [abc123XYZ_9].txt"), "").unwrap();
        std::fs::write(root.join("PL/T [abc123XYZ_9].txt"), "").unwrap();
        std::fs::write(root.join("T [zzz123XYZ_9].txt"), "").unwrap();
        std::fs::write(root.join("notes.md"), "").unwrap();
        let map = discover_transcripts(root);
        assert_eq!(map.len(), 2);
        assert_eq!(map["abc123XYZ_9"], root.join("PL/T [abc123XYZ_9].txt"));
        assert_eq!(relative_path(&root.join("PL").join("a.txt"), root), Path::new("PL").join("a.txt").display().to_string());
    }
}
