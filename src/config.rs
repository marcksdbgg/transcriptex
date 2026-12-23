//! Configuración persistente: `<config_dir>/config.toml`.
//!
//! Precedencia: flag de la CLI > variable de entorno `TRANSCRIPTEX_*` > config.toml > valor por defecto.
//! Cada clave del archivo equivale a una variable de entorno (`language` → `TRANSCRIPTEX_LANGUAGE`);
//! al iniciar, las claves del archivo se exportan como variables si no estaban ya definidas,
//! y clap las lee en las opciones marcadas con `env`.
use crate::report::{value_error, Outcome, EXIT_OK};
use crate::{out, util};
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// (clave, descripción, comandos que la usan)
pub const KEYS: &[(&str, &str, &str)] = &[
    ("language", "Idioma del audio para Whisper (es, en, …; vacío = autodetectar)", "transcribe, video, tiktok, asr, realtime"),
    ("model", "Modelo Whisper (large-v3-turbo, large-v3-turbo-q5_0, medium, small, … o ruta a .bin)", "transcribe, video, tiktok, asr, realtime"),
    ("device", "auto | cuda | cpu (auto usa la GPU compilada)", "transcribe, video, tiktok, asr, realtime"),
    ("beam_size", "Beam search (1 = rápido)", "transcribe, video, tiktok, asr, realtime"),
    ("cookies", "Archivo cookies.txt para YouTube (vacío = las guardadas con `transcriptex cookies`)", "run, scan, asr, transcribe, video"),
    ("run_output", "Carpeta raíz de `run` y `scan`", "run, scan"),
    ("transcribe_output", "Carpeta de salida de `transcribe` (vacío = junto al archivo / carpeta actual)", "transcribe"),
    ("video_output", "Carpeta raíz de `video`", "video"),
    ("tiktok_output", "Carpeta raíz de `tiktok`", "tiktok"),
    ("max_frames", "Cuadros clave por video", "video, tiktok"),
    ("video_max_comments", "Comentarios máximos por video en `video` (0 = sin comentarios)", "video"),
    ("video_frames", "auto | on | off: cuadros clave en `video` (auto = videos de hasta 15 min)", "video"),
    ("home", "Carpeta de datos (modelos y herramientas)", "todos"),
    ("system_tools", "1 = preferir yt-dlp del PATH", "todos"),
];

pub fn path() -> PathBuf {
    if let Ok(p) = std::env::var("TRANSCRIPTEX_CONFIG") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    util::config_dir().join("config.toml")
}

pub fn env_name(key: &str) -> String {
    format!("TRANSCRIPTEX_{}", key.to_uppercase())
}

/// Lee `clave = valor` (subconjunto de TOML: comentarios `#`, valores entre comillas o sin ellas).
pub fn parse(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let mut v = v.trim().to_string();
        if !(v.starts_with('"') || v.starts_with('\'')) {
            if let Some(pos) = v.find(" #") {
                v.truncate(pos);
            }
            v = v.trim().to_string();
        }
        let v = v.trim_matches('"').trim_matches('\'').to_string();
        map.insert(k.trim().to_lowercase().replace('-', "_"), v);
    }
    map
}

pub fn load() -> BTreeMap<String, String> {
    std::fs::read_to_string(path()).map(|t| parse(&t)).unwrap_or_default()
}

/// Exporta las claves del archivo como variables de entorno (sin pisar las existentes).
pub fn apply_to_env() {
    for (k, v) in load() {
        let name = env_name(&k);
        if std::env::var_os(&name).is_none() {
            std::env::set_var(name, v);
        }
    }
}

/// Cambia una clave en el texto del archivo conservando comentarios y orden:
/// reemplaza `clave = …` o `# clave = …`; si no existe, la agrega al final. `None` la comenta.
pub fn update_text(text: &str, key: &str, value: Option<&str>) -> String {
    let matches = |line: &str| {
        let l = line.trim_start().trim_start_matches('#').trim_start();
        l.split_once('=').map(|(k, _)| k.trim().replace('-', "_") == key).unwrap_or(false)
    };
    let new_line = value.map(|v| format!("{key} = \"{}\"", v.replace('"', "\\\"")));
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut done = false;
    for line in lines.iter_mut() {
        if !done && matches(line) {
            let active = !line.trim_start().starts_with('#');
            match &new_line {
                Some(nl) => *line = nl.clone(),
                None if active => *line = format!("# {}", line.trim_start()),
                None => {}
            }
            done = true;
        } else if done && matches(line) && !line.trim_start().starts_with('#') {
            *line = format!("# {}", line.trim_start()); // duplicados activos
        }
    }
    if !done {
        if let Some(nl) = new_line {
            if text.is_empty() {
                lines.push("# Configuración de transcriptex (ver: transcriptex config keys)".into());
            }
            lines.push(nl);
        }
    }
    lines.join("\n") + "\n"
}

#[allow(dead_code)]
fn render(map: &BTreeMap<String, String>) -> String {
    let mut out = String::from("# Configuración de transcriptex (precedencia: flag > TRANSCRIPTEX_* > este archivo > defecto)\n");
    out.push_str("# Ver claves: transcriptex config keys\n\n");
    for (k, v) in map {
        out.push_str(&format!("{k} = \"{}\"\n", v.replace('"', "\\\"")));
    }
    out
}

#[derive(Debug, clap::Args)]
#[command(about = "Show or edit persistent defaults (config.toml): language, model, device, output folders…",
          after_help = "Examples:
  transcriptex config init                       # crea config.toml con plantilla comentada
  transcriptex config set language es
  transcriptex config set video_output ~/Videos/transcriptex
  transcriptex config show --json                # valores efectivos y de dónde salen
  transcriptex config keys
  transcriptex config path

Precedencia: flag de la CLI > variable TRANSCRIPTEX_<CLAVE> > config.toml > valor por defecto.

Exit codes:
  0  OK
  1  clave inválida o error de escritura")]
pub struct ConfigArgs {
    /// Acción: show, keys, path, init, get, set, unset.
    #[arg(default_value = "show", value_parser = ["show", "keys", "path", "init", "get", "set", "unset"])]
    pub action: String,
    /// Clave (para get/set/unset).
    pub key: Option<String>,
    /// Valor (para set).
    pub value: Option<String>,
    /// Imprimir como JSON.
    #[arg(long)]
    pub json: bool,
}

fn check_key(key: &Option<String>) -> Result<String> {
    let key = key.clone().ok_or_else(|| value_error("falta la clave"))?.to_lowercase().replace('-', "_");
    if !KEYS.iter().any(|(k, _, _)| *k == key) {
        return Err(value_error(format!("clave desconocida '{key}'. Usa: transcriptex config keys")));
    }
    Ok(key)
}

pub fn execute(args: &ConfigArgs) -> Result<Outcome> {
    let file = path();
    let human = !args.json;
    match args.action.as_str() {
        "path" => {
            if human {
                out!("{}", file.display());
            }
            Ok(Outcome::new(json!({"path": file.display().to_string(), "exists": file.exists()}), EXIT_OK))
        }
        "keys" => {
            let keys: Vec<_> = KEYS.iter().map(|(k, d, c)| json!({"key": k, "env": env_name(k), "description": d, "commands": c})).collect();
            if human {
                for (k, d, c) in KEYS {
                    out!("  {k:<20} {:<32} {d}  [{c}]", env_name(k));
                }
            }
            Ok(Outcome::new(json!({"keys": keys}), EXIT_OK))
        }
        "init" => {
            if !file.exists() {
                let mut text = String::from("# Configuración de transcriptex\n# Precedencia: flag de la CLI > variable TRANSCRIPTEX_<CLAVE> > este archivo > valor por defecto.\n# Descomenta y edita lo que necesites.\n\n");
                for (k, d, c) in KEYS {
                    text.push_str(&format!("# {d}  [{c}]\n# {k} = \"\"\n\n"));
                }
                util::write_atomic(&file, text.as_bytes())?;
            }
            if human {
                out!("{}", file.display());
            }
            Ok(Outcome::new(json!({"path": file.display().to_string()}), EXIT_OK))
        }
        "get" => {
            let key = check_key(&args.key)?;
            let value = std::env::var(env_name(&key)).ok();
            if human {
                out!("{}", value.clone().unwrap_or_default());
            }
            Ok(Outcome::new(json!({"key": key, "value": value}), EXIT_OK))
        }
        "set" | "unset" => {
            let key = check_key(&args.key)?;
            let value = if args.action == "set" {
                Some(args.value.clone().ok_or_else(|| value_error("falta el valor"))?)
            } else {
                None
            };
            let current = std::fs::read_to_string(&file).unwrap_or_default();
            util::write_atomic(&file, update_text(&current, &key, value.as_deref()).as_bytes())?;
            let map = load();
            if human {
                out!("{} actualizado: {key}{}", file.display(), map.get(&key).map(|v| format!(" = {v}")).unwrap_or(" (eliminada)".into()));
            }
            Ok(Outcome::new(json!({"path": file.display().to_string(), "key": key, "value": map.get(&key)}), EXIT_OK))
        }
        _ => {
            let file_map = load();
            let rows: Vec<_> = KEYS.iter().map(|(k, _, _)| {
                let env = std::env::var(env_name(k)).ok();
                let source = match (&env, file_map.get(*k)) {
                    (Some(e), Some(f)) if e == f => "config.toml",
                    (Some(_), _) => "entorno",
                    _ => "defecto",
                };
                json!({"key": k, "value": env, "source": source})
            }).collect();
            if human {
                out!("Archivo: {}{}", file.display(), if file.exists() { "" } else { " (no existe; crea uno con `transcriptex config init`)" });
                for r in &rows {
                    out!("  {:<20} {:<30} ({})", r["key"].as_str().unwrap(), r["value"].as_str().unwrap_or("—"), r["source"].as_str().unwrap());
                }
            }
            Ok(Outcome::new(json!({"path": file.display().to_string(), "values": rows}), EXIT_OK))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_toml_subset() {
        let m = parse("# c\nlanguage = \"es\"\nmodel=small # nota\n[sec]\nvideo-output = '/tmp/x y'\n");
        assert_eq!(m["language"], "es");
        assert_eq!(m["model"], "small");
        assert_eq!(m["video_output"], "/tmp/x y");
        assert_eq!(env_name("video_output"), "TRANSCRIPTEX_VIDEO_OUTPUT");
        let rendered = render(&m);
        assert_eq!(parse(&rendered), m);
        let template = "# Idioma\n# language = \"\"\n\n# Modelo\n# model = \"\"\n";
        let set = update_text(template, "language", Some("es"));
        assert!(set.contains("# Idioma\nlanguage = \"es\"\n") && set.contains("# model = \"\""), "{set}");
        let unset = update_text(&set, "language", None);
        assert_eq!(parse(&unset).get("language"), None);
        assert_eq!(parse(&update_text("", "model", Some("small")))["model"], "small");
    }
}
