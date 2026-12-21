//! Captura PipeWire/PulseAudio con `parec`/`pactl` (port de `realtime_linux.py`).
//!
//! - Las fuentes se validan antes de abrir `parec`: PipeWire podría enrutar un nombre desconocido
//!   al micrófono por defecto.
//! - `parec` se lanza sin shell, sin fallback/reconexión de nodo y en su propio grupo de procesos
//!   (el Ctrl+C de la terminal no le llega; se termina explícitamente).
//! - La ruta real de captura se verifica cada ≥ 1 s; un `--monitor-stream` que desaparece nunca se
//!   reemplaza por todo el audio del sistema.
use super::session::{self, CaptureBackend, Frame, SessionPlan, Shared, FRAME_SAMPLES};
use super::{validate_common, RealtimeArgs, Transcriber};
use crate::asr::AsrEngine;
use crate::report::{interrupted, interrupted_error, value_error};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const LIST_DEVICES_ARGV: [&str; 4] = ["pactl", "list", "short", "sources"];
const SAMPLE_RATE: u64 = 16_000;

/// Acceso a `pactl` (sustituible en pruebas).
pub trait Pulse: Send + Sync {
    /// `pactl -f json list <kind>` → arreglo JSON.
    fn list(&self, kind: &str) -> Result<Vec<Value>>;
    /// `pactl get-default-sink` / `get-default-source` (sin espacios).
    fn default_of(&self, what: &str) -> Result<String>;
    /// `pactl list short sources` con salida heredada.
    fn list_short_sources(&self) -> Result<()>;
}

pub struct Pactl;

fn run_captured(argv: &[&str], timeout: Duration) -> Result<String> {
    let mut child = Command::new(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not run {}", argv[0]))?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Command '{}' timed out after {} seconds", argv.join(" "), timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    if !status.success() {
        bail!(
            "Command '{}' returned non-zero exit status {}. {}",
            argv.join(" "),
            status.code().unwrap_or(-1),
            String::from_utf8_lossy(&stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&stdout).to_string())
}

impl Pulse for Pactl {
    fn list(&self, kind: &str) -> Result<Vec<Value>> {
        let text = run_captured(&["pactl", "-f", "json", "list", kind], Duration::from_secs(5))?;
        Ok(serde_json::from_str(&text)?)
    }

    fn default_of(&self, what: &str) -> Result<String> {
        let command = format!("get-default-{what}");
        Ok(run_captured(&["pactl", &command], Duration::from_secs(5))?.trim().to_string())
    }

    fn list_short_sources(&self) -> Result<()> {
        let status = Command::new(LIST_DEVICES_ARGV[0])
            .args(&LIST_DEVICES_ARGV[1..])
            .status()
            .context("could not run pactl; install PulseAudio client utilities for PipeWire/PulseAudio")?;
        if !status.success() {
            bail!("Command '{}' returned non-zero exit status {}.", LIST_DEVICES_ARGV.join(" "), status.code().unwrap_or(-1));
        }
        Ok(())
    }
}

/// argv de `parec` (sin shell). `--monitor-stream` solo si `stream >= 0`.
pub fn capture_command(source: &str, stream: i64) -> Vec<String> {
    let mut command: Vec<String> = [
        "parec",
        "--raw",
        "--format=float32le",
        "--rate=16000",
        "--channels=1",
        "--latency-msec=100",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    command.push(format!("--device={source}"));
    command.push("--property=node.dont-fallback=true".into());
    command.push("--property=node.dont-reconnect=true".into());
    if stream >= 0 {
        command.push(format!("--monitor-stream={stream}"));
    }
    command
}

/// `str(value)` de Python para valores JSON.
fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `sink.monitor_source_name or sink.monitor_source`.
fn monitor_of(sink: &Value) -> Option<Value> {
    let name = &sink["monitor_source_name"];
    if truthy(name) {
        return Some(name.clone());
    }
    let source = &sink["monitor_source"];
    if truthy(source) {
        return Some(source.clone());
    }
    None
}

pub fn verify_capture_route(pulse: &dyn Pulse, pid: u32, source_index: &Value, monitor_stream: i64) -> Result<()> {
    let outputs = pulse.list("source-outputs")?;
    let pid = pid.to_string();
    let stream = outputs
        .iter()
        .find(|s| py_str(&s["properties"]["application.process.id"]) == pid)
        .ok_or_else(|| anyhow!("Audio capture stream disappeared; stopping capture"))?;
    let matches = if monitor_stream >= 0 && stream["driver"].as_str() == Some("PipeWire") {
        // PipeWire representa un monitor de sink-input con source PA_INVALID_INDEX;
        // su destino real es el nodo de reproducción seleccionado.
        let props = &stream["properties"];
        py_str(&props["target.object"]) == monitor_stream.to_string()
            && py_str(&props["stream.capture.sink"]).to_lowercase() == "true"
    } else {
        py_str(&stream["source"]) == py_str(source_index)
    };
    if !matches {
        bail!("Audio capture route differs from the selected source; stopping capture");
    }
    Ok(())
}

/// Resuelve alias y rechaza destinos inexistentes antes de capturar → `(sistema, micrófono)`.
pub fn resolve_sources(pulse: &dyn Pulse, args: &RealtimeArgs) -> Result<(String, String)> {
    let sources = pulse.list("sources")?;
    let resolve = |name: &str| -> Result<Value> {
        let name = match name {
            "@DEFAULT_MONITOR@" => {
                let default = pulse.default_of("sink")?;
                let sinks = pulse.list("sinks")?;
                let sink = sinks
                    .iter()
                    .find(|s| s["name"].as_str() == Some(default.as_str()))
                    .ok_or_else(|| value_error("Default sink unavailable"))?;
                monitor_of(sink).map(|v| py_str(&v)).unwrap_or_else(|| "None".into())
            }
            "@DEFAULT_SOURCE@" => pulse.default_of("source")?,
            other => other.to_string(),
        };
        sources
            .iter()
            .find(|s| py_str(&s["name"]) == name || py_str(&s["index"]) == name)
            .cloned()
            .ok_or_else(|| value_error(format!("Audio source not found: {name}. Use --list-devices.")))
    };
    let system = resolve(&args.source)?;
    let microphone = if args.microphone.is_empty() { None } else { Some(resolve(&args.microphone)?) };
    if let Some(mic) = &microphone {
        if mic["index"] == system["index"] {
            return Err(value_error("Microphone and system source resolve to the same input"));
        }
    }
    if args.monitor_stream >= 0 {
        let inputs = pulse.list("sink-inputs")?;
        let stream = inputs
            .iter()
            .find(|s| s["index"].as_i64() == Some(args.monitor_stream))
            .ok_or_else(|| value_error("Meeting stream not found; select its current sink-input index"))?;
        let sinks = pulse.list("sinks")?;
        let monitor = sinks.iter().find(|s| s["index"] == stream["sink"]).and_then(monitor_of);
        let ok = match &monitor {
            Some(m) => *m == system["name"] || *m == system["index"] || *m == Value::String(py_str(&system["index"])),
            None => false,
        };
        if !ok {
            return Err(value_error("Selected source is not the monitor of the meeting stream sink"));
        }
    }
    let name = |v: &Value| py_str(&v["name"]);
    Ok((name(&system), microphone.as_ref().map(name).unwrap_or_default()))
}

/// `validate_config` de Python (orden exacto).
pub fn validate_linux(args: &RealtimeArgs) -> Result<()> {
    if !args.process.is_empty() {
        return Err(value_error("Linux: use --monitor-stream with the Meet sink-input index, not --process."));
    }
    if args.output.is_empty() {
        return Err(value_error("Linux realtime requires --output transcript.txt"));
    }
    validate_common(args)
}

pub fn run_linux(args: &RealtimeArgs) -> Result<Value> {
    run_linux_with(
        args,
        Arc::new(Pactl),
        || which::which("parec").is_ok(),
        || {
            let mut engine = AsrEngine::new(&args.model, &args.device, false, false);
            engine.load()?;
            Ok(Box::new(engine) as Box<dyn Transcriber>)
        },
    )
}

pub fn run_linux_with(
    args: &RealtimeArgs,
    pulse: Arc<dyn Pulse>,
    parec_available: impl FnOnce() -> bool,
    make_engine: impl FnOnce() -> Result<Box<dyn Transcriber>>,
) -> Result<Value> {
    if args.list_devices {
        pulse.list_short_sources()?;
        return Ok(json!({"success": true}));
    }
    validate_linux(args)?;
    if !parec_available() {
        bail!("parec is required; install PulseAudio client utilities for PipeWire/PulseAudio.");
    }
    let (system, microphone) = resolve_sources(&*pulse, args)?;
    let mut engine = make_engine()?;
    if interrupted() {
        return Err(interrupted_error());
    }
    let mut labels = vec![if args.monitor_stream >= 0 { "Meet" } else { "Sistema" }.to_string()];
    let mut sources = vec![(system, args.monitor_stream)];
    if !microphone.is_empty() {
        labels.push("Micrófono local".into());
        sources.push((microphone, -1));
    }
    let plan = SessionPlan {
        labels,
        output: session::resolve_output(&args.output)?,
        finalize: args.finalize(),
        record_audio: args.record_audio,
        live: args.live_config(),
        queue_seconds: args.queue_seconds,
    };
    let mut backend = ParecBackend { pulse, sources, registry: Arc::new(Mutex::new(Vec::new())) };
    session::run_session(plan, &mut backend, engine.as_mut())
}

struct ParecBackend {
    pulse: Arc<dyn Pulse>,
    /// (nombre de fuente, sink-input o -1), en el orden de las etiquetas.
    sources: Vec<(String, i64)>,
    /// PIDs de `parec` vivos (para terminarlos al detener).
    registry: Arc<Mutex<Vec<u32>>>,
}

impl CaptureBackend for ParecBackend {
    fn start(&mut self, shared: &Arc<Shared>) -> Result<Vec<JoinHandle<()>>> {
        let mut handles = Vec::new();
        for (index, (source, stream)) in self.sources.iter().enumerate() {
            let (shared, pulse, registry) = (shared.clone(), self.pulse.clone(), self.registry.clone());
            let (source, stream) = (source.clone(), *stream);
            handles.push(
                std::thread::Builder::new()
                    .name(format!("parec-{index}"))
                    .spawn(move || reader(&shared, index, &source, stream, &*pulse, &registry))?,
            );
        }
        Ok(handles)
    }

    fn terminate(&self) {
        for pid in self.registry.lock().unwrap().iter() {
            sigterm(*pid);
        }
    }
}

fn sigterm(pid: u32) {
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
}

/// Garantiza terminar, esperar y desregistrar `parec` en toda salida del lector.
struct ChildGuard<'a> {
    child: Child,
    pid: u32,
    registry: &'a Mutex<Vec<u32>>,
}

impl ChildGuard<'_> {
    fn wait_timeout(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while self.child.try_wait()?.is_none() {
            if Instant::now() >= deadline {
                bail!("parec did not exit within {} s", timeout.as_secs());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    fn stderr_detail(&mut self) -> String {
        let mut buf = Vec::new();
        if let Some(stderr) = self.child.stderr.take() {
            let _ = stderr.take(4096).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).trim().to_string()
    }
}

impl Drop for ChildGuard<'_> {
    fn drop(&mut self) {
        // Se desregistra antes de cosechar el proceso: el PID no puede reutilizarse mientras es zombi.
        self.registry.lock().unwrap().retain(|p| *p != self.pid);
        if matches!(self.child.try_wait(), Ok(None)) {
            sigterm(self.pid);
            if self.wait_timeout(Duration::from_secs(3)).is_err() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
}

/// `read(n)` bloqueante: llena `buf` salvo EOF; devuelve los bytes leídos.
fn read_full(reader: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

fn reader(shared: &Shared, index: usize, source: &str, stream: i64, pulse: &dyn Pulse, registry: &Mutex<Vec<u32>>) {
    let mut attempts: u32 = 0;
    while !shared.stopped() {
        let step = (|| -> Result<bool> {
            let sources = pulse.list("sources")?;
            let selected = sources
                .iter()
                .find(|s| s["name"].as_str() == Some(source))
                .ok_or_else(|| anyhow!("Audio source disappeared: {source}"))?;
            let source_index = selected["index"].clone();
            let argv = capture_command(source, stream);
            let child = Command::new(&argv[0])
                .args(&argv[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0) // aislado del Ctrl+C de la terminal (start_new_session en Python)
                .spawn()
                .context("could not start parec")?;
            let pid = child.id();
            registry.lock().unwrap().push(pid);
            let mut guard = ChildGuard { child, pid, registry };
            let mut stdout = guard.child.stdout.take().context("parec stdout")?;
            let source_start = shared.elapsed();
            let mut source_samples: u64 = 0;
            let mut last_route_check: Option<Instant> = None;
            let mut buf = vec![0u8; FRAME_SAMPLES * 4];
            while !shared.stopped() {
                let got = read_full(&mut stdout, &mut buf)?;
                if got == 0 {
                    break;
                }
                if got % 4 != 0 {
                    bail!("Incomplete PCM sample from {source}");
                }
                if last_route_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                    verify_capture_route(pulse, pid, &source_index, stream)?;
                    last_route_check = Some(Instant::now());
                }
                shared.mark_received(index);
                let stamp = source_start + source_samples as f64 / SAMPLE_RATE as f64;
                let samples: Vec<f32> =
                    buf[..got].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                source_samples += samples.len() as u64;
                shared.put(Frame { source: index, samples, stamp })?;
            }
            if shared.stopped() {
                return Ok(false);
            }
            guard.wait_timeout(Duration::from_secs(3))?;
            let detail = guard.stderr_detail();
            if stream >= 0 {
                bail!(
                    "Isolated meeting stream ended. Select its new sink-input index and restart; capture will not switch to all system audio. {detail}"
                );
            }
            attempts = if source_samples < 5 * SAMPLE_RATE { attempts + 1 } else { 1 };
            if attempts > 3 {
                bail!("Audio source could not be recovered: {source}. {detail}");
            }
            eprintln!("[WARN] Audio source ended; retrying {source}");
            drop(guard);
            shared.wait(2.0f64.min(0.5 * attempts as f64));
            Ok(true)
        })();
        match step {
            Ok(true) => continue,
            Ok(false) => break,
            Err(err) => {
                shared.report_error(err);
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::realtime::tests::args;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Default)]
    struct FakePulse {
        inventories: Mutex<HashMap<String, Vec<Value>>>,
        default_sink: String,
        listed: AtomicBool,
    }

    impl FakePulse {
        fn with(inv: &[(&str, Value)]) -> Self {
            let map = inv.iter().map(|(k, v)| (k.to_string(), v.as_array().unwrap().clone())).collect();
            Self { inventories: Mutex::new(map), default_sink: "headset".into(), ..Default::default() }
        }
        fn set(&self, kind: &str, value: Value) {
            self.inventories.lock().unwrap().insert(kind.into(), value.as_array().unwrap().clone());
        }
    }

    impl Pulse for FakePulse {
        fn list(&self, kind: &str) -> Result<Vec<Value>> {
            self.inventories.lock().unwrap().get(kind).cloned().ok_or_else(|| anyhow!("unexpected pactl list {kind}"))
        }
        fn default_of(&self, what: &str) -> Result<String> {
            assert_eq!(what, "sink");
            Ok(self.default_sink.clone())
        }
        fn list_short_sources(&self) -> Result<()> {
            self.listed.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    fn sources() -> Value {
        json!([{"index": 1, "name": "headset.monitor"}, {"index": 2, "name": "microphone"}])
    }

    fn base(extra: &[&str]) -> RealtimeArgs {
        let mut argv = vec!["--output", "live.txt", "--language", "es", "--model", "small"];
        if !extra.contains(&"--source") {
            argv.extend(["--source", "headset.monitor"]);
        }
        argv.extend_from_slice(extra);
        args(&argv)
    }

    fn msg(err: anyhow::Error) -> (String, &'static str) {
        let kind = crate::report::error_type(&err);
        (err.to_string(), kind)
    }

    // ---- test_realtime_linux.py ----

    #[test]
    fn meeting_stream_is_isolated_without_shell() {
        let command = capture_command("headset.monitor", 737);
        assert!(command.contains(&"--monitor-stream=737".to_string()));
        assert!(command.contains(&"--device=headset.monitor".to_string()));
        assert!(command.contains(&"--rate=16000".to_string()));
        assert_eq!(command[0], "parec");
        assert!(!capture_command("microphone", -1).iter().any(|a| a.starts_with("--monitor-stream")));
    }

    #[test]
    fn listing_never_initializes_whisper() {
        assert_eq!(LIST_DEVICES_ARGV, ["pactl", "list", "short", "sources"]);
        let pulse = Arc::new(FakePulse::default());
        let a = args(&["--list-devices", "--model", "small"]);
        let report = run_linux_with(&a, pulse.clone(), || panic!("parec check"), || panic!("model loaded")).unwrap();
        assert_eq!(report["success"], true);
        assert!(pulse.listed.load(Ordering::SeqCst));
    }

    #[test]
    fn requires_output_and_rejects_windows_process_option() {
        let pulse: Arc<dyn Pulse> = Arc::new(FakePulse::default());
        let err = run_linux_with(&args(&[]), pulse.clone(), || true, || panic!("model")).unwrap_err();
        assert_eq!(msg(err), ("Linux realtime requires --output transcript.txt".into(), "ValueError"));
        let err = run_linux_with(&args(&["--process", "firefox"]), pulse, || true, || panic!("model")).unwrap_err();
        assert_eq!(crate::report::error_type(&err), "ValueError");
        assert!(err.to_string().contains("--monitor-stream"));
    }

    #[test]
    fn missing_parec_is_reported_before_model() {
        let pulse: Arc<dyn Pulse> = Arc::new(FakePulse::with(&[("sources", sources())]));
        let err = run_linux_with(&base(&[]), pulse, || false, || panic!("model")).unwrap_err();
        assert!(err.to_string().starts_with("parec is required"));
    }

    // ---- test_capture_sources.py ----

    #[test]
    fn unknown_source_fails_before_model_or_capture() {
        let pulse: Arc<dyn Pulse> = Arc::new(FakePulse::with(&[("sources", sources())]));
        let loaded = AtomicBool::new(false);
        let err = run_linux_with(&base(&["--source", "nonexistent"]), pulse, || true, || {
            loaded.store(true, Ordering::SeqCst);
            bail!("model")
        })
        .unwrap_err();
        let (text, kind) = msg(err);
        assert!(text.contains("Audio source not found"), "{text}");
        assert_eq!(kind, "ValueError");
        assert!(!loaded.load(Ordering::SeqCst));
    }

    #[test]
    fn default_monitor_resolves_without_selecting_microphone() {
        let pulse = FakePulse::with(&[
            ("sources", sources()),
            ("sinks", json!([{"index": 3, "name": "headset", "monitor_source": "headset.monitor"}])),
        ]);
        let got = resolve_sources(&pulse, &base(&["--source", "@DEFAULT_MONITOR@"])).unwrap();
        assert_eq!(got, ("headset.monitor".to_string(), String::new()));
    }

    #[test]
    fn monitor_name_alias_supported_on_pulseaudio() {
        let pulse = FakePulse::with(&[
            ("sources", sources()),
            ("sinks", json!([{"index": 3, "name": "headset", "monitor_source_name": "headset.monitor"}])),
        ]);
        let got = resolve_sources(&pulse, &base(&["--source", "@DEFAULT_MONITOR@"])).unwrap();
        assert_eq!(got, ("headset.monitor".to_string(), String::new()));
    }

    #[test]
    fn missing_stream_and_wrong_sink_are_rejected() {
        let pulse = FakePulse::with(&[("sources", sources()), ("sink-inputs", json!([])), ("sinks", json!([]))]);
        let err = resolve_sources(&pulse, &base(&["--monitor-stream", "44"])).unwrap_err();
        assert!(err.to_string().contains("stream not found"));
        pulse.set("sink-inputs", json!([{"index": 44, "sink": 3}]));
        pulse.set("sinks", json!([{"index": 3, "name": "other", "monitor_source": "other.monitor"}]));
        let err = resolve_sources(&pulse, &base(&["--monitor-stream", "44"])).unwrap_err();
        assert!(err.to_string().contains("not the monitor"));
    }

    #[test]
    fn matching_isolated_stream_remains_explicit() {
        let pulse = FakePulse::with(&[
            ("sources", sources()),
            ("sink-inputs", json!([{"index": 44, "sink": 3}])),
            ("sinks", json!([{"index": 3, "name": "headset", "monitor_source": "headset.monitor"}])),
        ]);
        let got = resolve_sources(&pulse, &base(&["--monitor-stream", "44"])).unwrap();
        assert_eq!(got, ("headset.monitor".to_string(), String::new()));
        let command = capture_command("headset.monitor", 44);
        for needle in ["--monitor-stream=44", "--property=node.dont-fallback=true", "--property=node.dont-reconnect=true"] {
            assert!(command.contains(&needle.to_string()), "{needle}");
        }
    }

    #[test]
    fn numeric_alias_cannot_duplicate_second_source() {
        let pulse = FakePulse::with(&[("sources", sources())]);
        let err = resolve_sources(&pulse, &base(&["--microphone", "1"])).unwrap_err();
        assert!(err.to_string().contains("same input"));
    }

    #[test]
    fn microphone_resolves_separately() {
        let pulse = FakePulse::with(&[("sources", sources())]);
        let got = resolve_sources(&pulse, &base(&["--microphone", "2"])).unwrap();
        assert_eq!(got, ("headset.monitor".to_string(), "microphone".to_string()));
    }

    #[test]
    fn routing_guard_rejects_implicit_default_capture() {
        let pulse = FakePulse::with(&[("source-outputs", json!([{"source": 2, "properties": {"application.process.id": "123"}}]))]);
        let err = verify_capture_route(&pulse, 123, &json!(1), -1).unwrap_err();
        assert!(err.to_string().contains("differs"));
        pulse.set("source-outputs", json!([{"source": 1, "properties": {"application.process.id": "123"}}]));
        verify_capture_route(&pulse, 123, &json!(1), -1).unwrap();
        let err = verify_capture_route(&pulse, 999, &json!(1), -1).unwrap_err();
        assert!(err.to_string().contains("disappeared"));
    }

    #[test]
    fn pipewire_isolated_stream_uses_playback_target_not_source_index() {
        let pulse = FakePulse::with(&[(
            "source-outputs",
            json!([{"source": 4294967295u64, "driver": "PipeWire", "properties": {
                "application.process.id": "123", "target.object": "44", "stream.capture.sink": "true"}}]),
        )]);
        verify_capture_route(&pulse, 123, &json!(1), 44).unwrap();
        let err = verify_capture_route(&pulse, 123, &json!(1), 45).unwrap_err();
        assert!(err.to_string().contains("differs"));
    }

    #[test]
    fn python_str_semantics() {
        assert_eq!(py_str(&json!(null)), "None");
        assert_eq!(py_str(&json!(true)).to_lowercase(), "true");
        assert_eq!(py_str(&json!(44)), "44");
    }
}
