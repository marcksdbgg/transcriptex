//! Lectura/escritura de `_meta/video_index.csv`, `playlists.csv` y otros CSV.
//!
//! Formato idéntico a `csv.DictWriter` de Python: coma, comillas mínimas, fin de línea CRLF,
//! UTF-8 sin BOM. Las filas leídas son mapas columna → valor (columnas ausentes = "").
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::Path;

pub const VIDEO_INDEX_FILE: &str = "video_index.csv";
pub const PLAYLISTS_FILE: &str = "playlists.csv";

pub const VIDEO_INDEX_HEADERS: &[&str] = &[
    "video_id", "title", "url", "assigned_playlist_id", "assigned_playlist_title", "all_playlist_ids",
    "all_playlist_titles", "folder", "transcript_path", "status", "language", "source", "error",
];
pub const PLAYLIST_HEADERS: &[&str] = &["playlist_id", "title", "url", "video_count", "folder"];

/// Fila de un CSV leída con cabecera.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row(pub HashMap<String, String>);

impl Row {
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).map(String::as_str).unwrap_or("")
    }
    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.0.insert(key.to_string(), value.into());
    }
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        Row(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }
}

/// Lee un CSV con cabecera (acepta filas cortas o largas; un BOM inicial se ignora).
pub fn read_rows(path: &Path) -> Result<Vec<Row>> {
    let data = std::fs::read(path).with_context(|| format!("no se pudo leer {}", path.display()))?;
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data);
    let mut reader = csv::ReaderBuilder::new().flexible(true).has_headers(true).from_reader(data);
    let headers: Vec<String> = reader.headers()?.iter().map(str::to_string).collect();
    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record.with_context(|| format!("CSV inválido: {}", path.display()))?;
        if record.iter().all(|f| f.is_empty()) && record.len() <= 1 {
            continue;
        }
        let mut row = HashMap::new();
        for (i, header) in headers.iter().enumerate() {
            if let Some(value) = record.get(i) {
                row.entry(header.clone()).or_insert_with(|| value.to_string());
            }
        }
        rows.push(Row(row));
    }
    Ok(rows)
}

pub fn read_rows_if_exists(path: &Path) -> Result<Vec<Row>> {
    if path.exists() {
        read_rows(path)
    } else {
        Ok(Vec::new())
    }
}

/// Serializa filas (ya ordenadas por columna) a CSV con CRLF.
pub fn csv_bytes<S: AsRef<str>>(headers: &[&str], rows: &[Vec<S>]) -> Result<Vec<u8>> {
    let mut writer = csv::WriterBuilder::new().terminator(csv::Terminator::CRLF).from_writer(Vec::new());
    writer.write_record(headers)?;
    for row in rows {
        writer.write_record(row.iter().map(|v| v.as_ref()))?;
    }
    Ok(writer.into_inner().map_err(|e| anyhow::anyhow!("{e}"))?)
}

pub fn write_csv<S: AsRef<str>>(path: &Path, headers: &[&str], rows: &[Vec<S>]) -> Result<()> {
    crate::util::write_atomic(path, &csv_bytes(headers, rows)?)
}

/// Escribe filas-mapa con las columnas dadas (columnas faltantes = "", extras ignoradas).
pub fn write_rows(path: &Path, headers: &[&str], rows: &[Row]) -> Result<()> {
    let table: Vec<Vec<&str>> = rows.iter().map(|r| headers.iter().map(|h| r.get(h)).collect()).collect();
    write_csv(path, headers, &table)
}

pub fn write_video_index(path: &Path, rows: &[Row]) -> Result<()> {
    write_rows(path, VIDEO_INDEX_HEADERS, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_crlf_and_minimal_quoting() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("x.csv");
        let rows = vec![Row::from_pairs(&[("video_id", "abc"), ("title", "Hola, \"mundo\""), ("error", "a\nb")])];
        write_video_index(&path, &rows).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("video_id,title,url,assigned_playlist_id,"));
        assert!(text.contains("\r\nabc,\"Hola, \"\"mundo\"\"\",,"));
        assert!(text.ends_with(",\"a\nb\"\r\n"));
        let back = read_rows(&path).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].get("title"), "Hola, \"mundo\"");
        assert_eq!(back[0].get("error"), "a\nb");
        assert_eq!(back[0].get("missing"), "");
    }

    #[test]
    fn short_rows_and_bom() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("x.csv");
        std::fs::write(&path, "\u{feff}video_id,title,status\r\nabc,T\r\n\r\ndef,U,ok,extra\r\n").unwrap();
        let rows = read_rows(&path).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get("video_id"), "abc");
        assert_eq!(rows[0].get("status"), "");
        assert_eq!(rows[1].get("status"), "ok");
    }
}
