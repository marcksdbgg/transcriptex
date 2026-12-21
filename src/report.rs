//! Contrato de salida común a todos los subcomandos.
//!
//! - `--json`: stdout lleva un único documento JSON; todo lo demás va a stderr.
//! - `--quiet`: sin resumen final (el código de salida no cambia).
//! - Códigos: 0 OK · 1 error fatal · 2 completado con avisos · 130 interrumpido.
use serde_json::{json, Value};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

pub const EXIT_OK: i32 = 0;
pub const EXIT_FATAL: i32 = 1;
pub const EXIT_WARNINGS: i32 = 2;
pub const EXIT_INTERRUPTED: i32 = 130;

static JSON_MODE: AtomicBool = AtomicBool::new(false);
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub fn set_json_mode(on: bool) {
    JSON_MODE.store(on, Ordering::SeqCst);
}
pub fn json_mode() -> bool {
    JSON_MODE.load(Ordering::SeqCst)
}
pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}
pub fn set_interrupted() {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

/// Imprime texto para humanos: stdout normalmente, stderr en modo `--json`.
#[macro_export]
macro_rules! out {
    () => {{ if $crate::report::json_mode() { eprintln!(); } else { println!(); } }};
    ($($arg:tt)*) => {{ if $crate::report::json_mode() { eprintln!($($arg)*); } else { println!($($arg)*); } }};
}

/// Opciones de reporte compartidas (`--quiet`, `--json`).
#[derive(Debug, Clone, Copy, Default, clap::Args)]
pub struct ReportFlags {
    /// Suppress the human-readable summary printed at the end. Diagnostics go to stderr with --json; stdout contains only the JSON report.
    #[arg(long)]
    pub quiet: bool,
    /// Print a machine-readable JSON report to stdout instead of the human-readable summary. Exit codes remain identical. Useful for piping into jq, scripts, or AI agents.
    #[arg(long)]
    pub json: bool,
}

impl ReportFlags {
    pub fn print_summary(&self) -> bool {
        !self.quiet && !self.json
    }
}

/// Resultado de un subcomando.
pub struct Outcome {
    pub report: Value,
    pub exit_code: i32,
}

impl Outcome {
    pub fn new(report: Value, exit_code: i32) -> Self {
        Self { report, exit_code }
    }
}

/// Error con tipo explícito (se reporta como `error_type` en JSON).
#[derive(Debug)]
pub struct CliError {
    pub kind: &'static str,
    pub message: String,
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for CliError {}

pub fn error(kind: &'static str, message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(CliError { kind, message: message.into() })
}

/// `ValueError` (argumentos o datos inválidos).
pub fn value_error(message: impl Into<String>) -> anyhow::Error {
    error("ValueError", message)
}

pub fn interrupted_error() -> anyhow::Error {
    error("KeyboardInterrupt", "")
}

pub fn error_type(err: &anyhow::Error) -> &'static str {
    if let Some(e) = err.downcast_ref::<CliError>() {
        return e.kind;
    }
    if let Some(e) = err.downcast_ref::<std::io::Error>() {
        return match e.kind() {
            std::io::ErrorKind::NotFound => "FileNotFoundError",
            _ => "OSError",
        };
    }
    if err.downcast_ref::<serde_json::Error>().is_some() {
        return "JSONDecodeError";
    }
    if err.downcast_ref::<regex::Error>().is_some() {
        return "error";
    }
    "RuntimeError"
}

pub fn emit_success(command: &str, outcome: &Outcome) {
    if json_mode() {
        let payload = json!({
            "command": command,
            "success": outcome.exit_code == EXIT_OK,
            "exit_code": outcome.exit_code,
            "report": outcome.report,
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
    }
}

pub fn emit_error(command: &str, err: &anyhow::Error, exit_code: i32) {
    if json_mode() {
        let payload = json!({
            "command": command,
            "success": false,
            "exit_code": exit_code,
            "error": if exit_code == EXIT_INTERRUPTED { String::new() } else { format!("{err:#}") },
            "error_type": error_type(err),
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
    }
}
