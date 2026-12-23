//! `realtime` — transcripción en vivo de audio del sistema / micrófono.
//!
//! - Linux: PipeWire/PulseAudio vía `parec`/`pactl` (fuentes validadas antes de capturar,
//!   `--monitor-stream` aislado por sink-input, verificación de ruta, nunca se amplía a todo el audio).
//! - Windows: WASAPI loopback con cpal (stream de entrada sobre un dispositivo de salida) + micrófono opcional.
//! - macOS: dispositivos de entrada de cpal; el audio del sistema requiere un dispositivo virtual
//!   (p. ej. BlackHole) elegido con `--source NOMBRE`.
//!
//! En todas las plataformas: TXT en vivo solo con segmentos confirmados, `[Parcial]` solo en consola,
//! `.final.txt` desde la grabación completa al detener (WAV temporales salvo `--record-audio`).
mod cpal_backend;
mod live_decoder;
#[cfg(target_os = "linux")]
mod linux;
mod session;

use crate::asr::{AsrEngine, Segment, TranscribeOptions};
use crate::report::{value_error, Outcome, EXIT_FATAL, EXIT_OK};
use anyhow::Result;

const EPILOG: &str = "Examples:
  transcriptex realtime --output reunion.txt
  transcriptex realtime --model medium --language es --chunk-duration 3.0 --output live.txt
  transcriptex realtime --list-devices
  transcriptex realtime --microphone @DEFAULT_SOURCE@ --output live.txt
  transcriptex realtime --monitor-stream 737 --output meet.txt      (Linux)
  transcriptex realtime --source BlackHole --output live.txt        (macOS)

Notes:
  - Linux: PulseAudio/PipeWire (parec); Windows: WASAPI loopback; macOS: input devices.
  - macOS cannot capture system audio directly: install a virtual loopback device
    (e.g. BlackHole) and select it with --source NAME.
  - Linux requires --output; on Windows/macOS it defaults to ./transcriptex-live-<time>.txt.
  - Partial previews are console-only; the TXT holds confirmed segments.
  - A full-recording transcript (.final.txt) is generated on Ctrl+C unless --no-finalize.
  - Press Ctrl+C to stop (a second Ctrl+C exits immediately).

Exit codes:
  0  capture stopped cleanly
  1  capture or final transcription error";

#[derive(Debug, Clone, clap::Args)]
#[command(about = "Live system/microphone transcription on Linux, Windows or macOS.", after_help = EPILOG)]
pub struct RealtimeArgs {
    /// Whisper model name (default: large-v3-turbo).
    #[arg(long, default_value = "large-v3-turbo", env = "TRANSCRIPTEX_MODEL")]
    pub model: String,
    /// Inference device (default: auto — GPU backend when compiled in).
    #[arg(long, default_value = "auto", value_parser = ["auto", "cuda", "cpu"], env = "TRANSCRIPTEX_DEVICE")]
    pub device: String,
    /// Accepted for compatibility; whisper.cpp picks its own precision.
    #[arg(long, default_value = "auto")]
    pub compute_type: String,
    /// Language code (default: auto-detect).
    #[arg(long, default_value = "", env = "TRANSCRIPTEX_LANGUAGE")]
    pub language: String,
    /// Beam search size (default: 1 — fastest for live use).
    #[arg(long, default_value_t = 1, env = "TRANSCRIPTEX_BEAM_SIZE")]
    pub beam_size: i64,
    /// Partial-preview interval (default: 3.0 s).
    #[arg(long, default_value_t = 3.0)]
    pub chunk_duration: f64,
    /// Windows application loopback by process name (not supported in this build).
    #[arg(long, default_value = "")]
    pub process: String,
    /// List PulseAudio/PipeWire sources on Linux, WASAPI/CoreAudio devices on Windows/macOS.
    #[arg(long)]
    pub list_devices: bool,
    /// Windows/macOS: select the system-audio device by index (see --list-devices).
    #[arg(long, default_value_t = -1, allow_hyphen_values = true)]
    pub device_index: i64,
    /// System-audio source: PulseAudio source name/index (Linux), device name substring (Windows/macOS).
    #[arg(long, default_value = "@DEFAULT_MONITOR@")]
    pub source: String,
    /// Optional microphone source (@DEFAULT_SOURCE@ = default input), captured separately.
    #[arg(long, default_value = "")]
    pub microphone: String,
    /// Linux sink-input index to isolate application audio.
    #[arg(long, default_value_t = -1, allow_hyphen_values = true)]
    pub monitor_stream: i64,
    /// UTF-8 TXT output, appended and flushed continuously (required on Linux).
    #[arg(long, default_value = "")]
    pub output: String,
    /// Maximum speech segment before an overlapping cut (default: 15 s).
    #[arg(long, default_value_t = 15.0)]
    pub max_segment_duration: f64,
    /// Pause needed to confirm a segment (default: 0.6 s).
    #[arg(long, default_value_t = 0.6)]
    pub silence_duration: f64,
    /// RMS threshold for pause detection (default: 0.002).
    #[arg(long, default_value_t = 0.002)]
    pub silence_threshold: f64,
    /// Audio retained across forced cuts (default: 1 s).
    #[arg(long, default_value_t = 1.0)]
    pub overlap_duration: f64,
    /// Only print confirmed segments, reducing GPU work.
    #[arg(long)]
    pub no_preview: bool,
    /// Skip full-recording transcription on stop; temporary audio is not retained.
    #[arg(long)]
    pub no_finalize: bool,
    /// Retain per-source WAV files beside the TXT (otherwise temporary audio is removed).
    #[arg(long)]
    pub record_audio: bool,
    /// Maximum queued audio per source; fail explicitly on overflow (default: 30 s).
    #[arg(long, default_value_t = 30.0)]
    pub queue_seconds: f64,
}

/// Parámetros que usa `LiveDecoder`.
#[derive(Debug, Clone)]
pub struct LiveConfig {
    pub language: String,
    pub beam_size: usize,
    pub chunk_duration: f64,
    pub max_segment_duration: f64,
    pub silence_duration: f64,
    pub silence_threshold: f64,
    pub overlap_duration: f64,
    pub preview: bool,
}

impl RealtimeArgs {
    pub fn live_config(&self) -> LiveConfig {
        LiveConfig {
            language: self.language.trim().to_string(),
            beam_size: self.beam_size.max(1) as usize,
            chunk_duration: self.chunk_duration,
            max_segment_duration: self.max_segment_duration,
            silence_duration: self.silence_duration,
            silence_threshold: self.silence_threshold,
            overlap_duration: self.overlap_duration,
            preview: !self.no_preview,
        }
    }
    pub fn finalize(&self) -> bool {
        !self.no_finalize
    }
}

/// Lo que la sesión necesita de un modelo (falso en pruebas, whisper.cpp en producción).
pub trait Transcriber {
    fn transcribe(&mut self, samples: &[f32], opts: &TranscribeOptions) -> Result<Vec<Segment>>;
}

impl Transcriber for AsrEngine {
    fn transcribe(&mut self, samples: &[f32], opts: &TranscribeOptions) -> Result<Vec<Segment>> {
        Ok(AsrEngine::transcribe(self, samples, opts)?.segments)
    }
}

/// Validación numérica común (`validate_config` de Python, pasos 3–9).
pub(crate) fn validate_common(args: &RealtimeArgs) -> Result<()> {
    let checks = [
        ("chunk_duration", args.chunk_duration),
        ("max_segment_duration", args.max_segment_duration),
        ("silence_duration", args.silence_duration),
        ("silence_threshold", args.silence_threshold),
        ("overlap_duration", args.overlap_duration),
        ("queue_seconds", args.queue_seconds),
    ];
    for (name, value) in checks {
        if !value.is_finite() || value <= 0.0 {
            return Err(value_error(format!("{name} must be a finite positive number")));
        }
    }
    if args.chunk_duration < 0.5 {
        return Err(value_error("chunk_duration must be at least 0.5 s"));
    }
    if args.max_segment_duration < 3.0f64.max(args.chunk_duration + 1.0) {
        return Err(value_error("max_segment_duration must exceed the preview interval by at least 1 s"));
    }
    if args.max_segment_duration > 30.0 {
        return Err(value_error("max_segment_duration cannot exceed the Whisper context window (30 s)"));
    }
    if args.overlap_duration * 2.0 >= args.max_segment_duration {
        return Err(value_error("overlap_duration must be less than half max_segment_duration"));
    }
    if args.queue_seconds < 1.0 || args.queue_seconds > 300.0 {
        return Err(value_error("queue_seconds must be between 1 and 300"));
    }
    if !args.microphone.is_empty() && args.microphone == args.source {
        return Err(value_error("Microphone and system source must differ (otherwise audio is duplicated)"));
    }
    Ok(())
}

pub fn execute(args: &RealtimeArgs) -> Result<Outcome> {
    let report = run(args)?;
    let ok = report.get("success").and_then(|v| v.as_bool()).unwrap_or(false);
    Ok(Outcome::new(report, if ok { EXIT_OK } else { EXIT_FATAL }))
}

#[cfg(target_os = "linux")]
fn run(args: &RealtimeArgs) -> Result<serde_json::Value> {
    linux::run_linux(args)
}

#[cfg(not(target_os = "linux"))]
fn run(args: &RealtimeArgs) -> Result<serde_json::Value> {
    cpal_backend::run_cpal(args)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Wrap {
        #[command(flatten)]
        args: RealtimeArgs,
    }

    pub fn args(extra: &[&str]) -> RealtimeArgs {
        let argv = std::iter::once("realtime").chain(extra.iter().copied());
        Wrap::try_parse_from(argv).expect("args").args
    }

    #[test]
    fn defaults_match_python_cli() {
        let a = args(&[]);
        assert_eq!(a.model, "large-v3-turbo");
        assert_eq!(a.chunk_duration, 3.0);
        assert_eq!(a.source, "@DEFAULT_MONITOR@");
        assert_eq!(a.monitor_stream, -1);
        assert_eq!(a.queue_seconds, 30.0);
        assert!(a.finalize() && a.live_config().preview);
        assert_eq!(args(&["--beam-size", "0"]).live_config().beam_size, 1);
    }

    #[test]
    fn rejects_reporting_flags() {
        assert!(Wrap::try_parse_from(["realtime", "--json"]).is_err());
        assert!(Wrap::try_parse_from(["realtime", "--quiet"]).is_err());
    }

    #[test]
    fn invalid_settings_fail_before_capture() {
        let cases: &[&[&str]] = &[
            &["--chunk-duration", "NaN"],
            &["--queue-seconds", "0"],
            &["--max-segment-duration", "31"],
            &["--overlap-duration", "10"],
            &["--microphone", "@DEFAULT_MONITOR@"],
        ];
        for case in cases {
            let mut argv = vec!["--output", "live.txt", "--language", "es"];
            argv.extend_from_slice(case);
            let err = validate_common(&args(&argv)).expect_err("must fail");
            assert_eq!(crate::report::error_type(&err), "ValueError", "{case:?}");
        }
        validate_common(&args(&["--output", "live.txt"])).unwrap();
    }
}
