//! Captura con cpal para Windows y macOS (en Linux se usa `parec`, ver `linux.rs`).
//!
//! - Windows: WASAPI loopback. cpal activa el modo loopback al abrir un stream de *entrada* sobre
//!   un dispositivo de *salida*; el micrófono opcional es un stream de entrada independiente.
//! - macOS: solo dispositivos de entrada. CoreAudio no expone el audio del sistema: hace falta un
//!   dispositivo virtual (BlackHole, Loopback, Soundflower) seleccionado con `--source NOMBRE`.
//!
//! Cada fuente corre en su propio hilo (los `Stream` de cpal no son `Send` en todas las
//! plataformas): mezcla a mono, remuestrea a 16 kHz y entrega frames de 0,2 s a la sesión común.
#![cfg_attr(target_os = "linux", allow(dead_code))]

use super::session::{self, CaptureBackend, Frame, SessionPlan, Shared, FRAME_SAMPLES};
use super::{validate_common, RealtimeArgs, Transcriber};
use crate::asr::AsrEngine;
use crate::report::{interrupted, interrupted_error, value_error};
use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Sample, SampleFormat};
use serde_json::{json, Value};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const SAMPLE_RATE: u32 = 16_000;
const LOOPBACK_HINTS: &[&str] = &["blackhole", "loopback", "soundflower", "vb-cable", "cable output"];
const MACOS_SYSTEM_AUDIO_HELP: &str = "macOS cannot capture system audio directly. Install a virtual loopback device \
(e.g. BlackHole), route playback to it, and pass --source NAME (see --list-devices); \
use --source @DEFAULT_SOURCE@ to transcribe the default microphone instead.";

/// Cómo elegir un dispositivo (se resuelve de nuevo en el hilo de captura).
#[derive(Debug, Clone, PartialEq)]
pub enum Selector {
    /// Salida por defecto en loopback (Windows).
    DefaultOutput,
    /// n-ésimo dispositivo de salida en loopback (Windows).
    Output(usize),
    DefaultInput,
    /// n-ésimo dispositivo de entrada.
    Input(usize),
    /// Por nombre: salidas (loopback, solo Windows) y luego entradas.
    Name(String),
    /// Por nombre, solo entradas (micrófono).
    InputName(String),
}

fn loopback_supported() -> bool {
    cfg!(windows)
}

/// Selector del audio del sistema según la plataforma.
pub fn system_selector(args: &RealtimeArgs, input_names: &[String]) -> Result<Selector> {
    if args.device_index >= 0 {
        let i = args.device_index as usize;
        return Ok(if loopback_supported() { Selector::Output(i) } else { Selector::Input(i) });
    }
    match args.source.as_str() {
        "@DEFAULT_MONITOR@" if loopback_supported() => Ok(Selector::DefaultOutput),
        "@DEFAULT_MONITOR@" => {
            // macOS: busca un dispositivo virtual conocido; nunca usa el micrófono en silencio.
            input_names
                .iter()
                .find(|n| LOOPBACK_HINTS.iter().any(|h| n.to_lowercase().contains(h)))
                .map(|n| Selector::InputName(n.clone()))
                .ok_or_else(|| value_error(MACOS_SYSTEM_AUDIO_HELP))
        }
        "@DEFAULT_SOURCE@" => Ok(Selector::DefaultInput),
        name => Ok(Selector::Name(name.to_string())),
    }
}

pub fn microphone_selector(name: &str) -> Selector {
    match name {
        "@DEFAULT_SOURCE@" => Selector::DefaultInput,
        other => Selector::InputName(other.to_string()),
    }
}

/// Coincidencia exacta (sin mayúsculas) y luego por subcadena.
pub fn match_name(names: &[String], wanted: &str) -> Option<usize> {
    let wanted = wanted.to_lowercase();
    names
        .iter()
        .position(|n| n.to_lowercase() == wanted)
        .or_else(|| names.iter().position(|n| n.to_lowercase().contains(&wanted)))
}

struct Resolved {
    device: cpal::Device,
    name: String,
    /// Stream de entrada sobre un dispositivo de salida (WASAPI loopback).
    loopback: bool,
}

fn device_name(d: &cpal::Device) -> String {
    d.name().unwrap_or_else(|_| "<unknown>".into())
}

fn outputs(host: &cpal::Host) -> Vec<cpal::Device> {
    host.output_devices().map(|it| it.collect()).unwrap_or_default()
}

fn inputs(host: &cpal::Host) -> Vec<cpal::Device> {
    host.input_devices().map(|it| it.collect()).unwrap_or_default()
}

fn resolve(host: &cpal::Host, selector: &Selector) -> Result<Resolved> {
    let pick = |devices: Vec<cpal::Device>, i: usize, kind: &str| -> Result<cpal::Device> {
        let n = devices.len();
        devices.into_iter().nth(i).ok_or_else(|| {
            value_error(format!("Device index {i} out of range (0-{}) for {kind} devices. Use --list-devices.", n as i64 - 1))
        })
    };
    let (device, loopback) = match selector {
        Selector::DefaultOutput => (
            host.default_output_device().ok_or_else(|| anyhow!("No WASAPI Loopback device found. Are you on Windows?"))?,
            true,
        ),
        Selector::Output(i) => (pick(outputs(host), *i, "output")?, true),
        Selector::DefaultInput => {
            (host.default_input_device().ok_or_else(|| anyhow!("No default input device (microphone) found"))?, false)
        }
        Selector::Input(i) => (pick(inputs(host), *i, "input")?, false),
        Selector::Name(name) | Selector::InputName(name) => {
            let mut found = None;
            if loopback_supported() && matches!(selector, Selector::Name(_)) {
                let devices = outputs(host);
                let names: Vec<String> = devices.iter().map(device_name).collect();
                found = match_name(&names, name).map(|i| (devices.into_iter().nth(i).unwrap(), true));
            }
            if found.is_none() {
                let devices = inputs(host);
                let names: Vec<String> = devices.iter().map(device_name).collect();
                found = match_name(&names, name).map(|i| (devices.into_iter().nth(i).unwrap(), false));
            }
            found.ok_or_else(|| value_error(format!("Audio source not found: {name}. Use --list-devices.")))?
        }
    };
    let name = device_name(&device);
    Ok(Resolved { device, name, loopback })
}

pub fn list_devices() -> Result<()> {
    let host = cpal::default_host();
    if loopback_supported() {
        let default = host.default_output_device().map(|d| device_name(&d));
        println!("=== WASAPI Loopback Devices ===\n");
        for (i, d) in outputs(&host).iter().enumerate() {
            print_device(i, d, d.default_output_config().ok(), default.as_deref());
        }
    }
    let default = host.default_input_device().map(|d| device_name(&d));
    println!("=== Input Devices (microphones / virtual loopback) ===\n");
    for (i, d) in inputs(&host).iter().enumerate() {
        print_device(i, d, d.default_input_config().ok(), default.as_deref());
    }
    if cfg!(target_os = "macos") {
        println!("Note: {MACOS_SYSTEM_AUDIO_HELP}");
    }
    Ok(())
}

fn print_device(i: usize, d: &cpal::Device, config: Option<cpal::SupportedStreamConfig>, default: Option<&str>) {
    let name = device_name(d);
    let mark = if Some(name.as_str()) == default { " (default)" } else { "" };
    println!("  {i}: {name}{mark}");
    match config {
        Some(c) => println!("     Channels: {}, Rate: {} Hz\n", c.channels(), c.sample_rate().0),
        None => println!("     (no default configuration)\n"),
    }
}

fn validate_cpal(args: &RealtimeArgs) -> Result<()> {
    if !args.process.is_empty() {
        bail!(
            "--process (per-application loopback) is not supported in this build; capture the output device \
             with --source/--device-index instead (see --list-devices)."
        );
    }
    if args.monitor_stream >= 0 {
        return Err(value_error("--monitor-stream is only available on Linux (PipeWire/PulseAudio)."));
    }
    validate_common(args)
}

fn default_output_name() -> String {
    format!("transcriptex-live-{}.txt", chrono::Local::now().format("%Y%m%d-%H%M%S"))
}

pub fn run_cpal(args: &RealtimeArgs) -> Result<Value> {
    if args.list_devices {
        list_devices()?;
        return Ok(json!({"success": true}));
    }
    validate_cpal(args)?;
    let host = cpal::default_host();
    let input_names: Vec<String> = inputs(&host).iter().map(device_name).collect();
    let system = system_selector(args, &input_names)?;
    let mut selectors = vec![system];
    if !args.microphone.is_empty() {
        selectors.push(microphone_selector(&args.microphone));
    }
    // Valida antes de cargar el modelo; nunca se duplica el mismo dispositivo en dos fuentes.
    let resolved: Vec<Resolved> = selectors.iter().map(|s| resolve(&host, s)).collect::<Result<_>>()?;
    if resolved.len() == 2 && resolved[0].name == resolved[1].name && resolved[0].loopback == resolved[1].loopback {
        return Err(value_error("Microphone and system source resolve to the same input"));
    }
    let backend_label = if cfg!(windows) { "WASAPI Loopback" } else { "CoreAudio/cpal" };
    println!("=================================================================");
    println!("  Realtime Transcription ({backend_label})");
    println!("=================================================================");
    println!("  Model             : {}", args.model);
    println!("  Device            : {}", args.device);
    for r in &resolved {
        println!("  Audio             : {}{}", r.name, if r.loopback { " (loopback)" } else { "" });
    }
    println!("=================================================================\n");
    drop(resolved);

    let mut engine = AsrEngine::new(&args.model, &args.device, false, false);
    engine.load()?;
    if interrupted() {
        return Err(interrupted_error());
    }
    let mut labels = vec!["Sistema".to_string()];
    if selectors.len() > 1 {
        labels.push("Micrófono local".into());
    }
    let output = if args.output.is_empty() { default_output_name() } else { args.output.clone() };
    let plan = SessionPlan {
        labels,
        output: session::resolve_output(&output)?,
        finalize: args.finalize(),
        record_audio: args.record_audio,
        live: args.live_config(),
        queue_seconds: args.queue_seconds,
    };
    let mut backend = CpalBackend { selectors };
    session::run_session(plan, &mut backend, &mut engine as &mut dyn Transcriber)
}

struct CpalBackend {
    selectors: Vec<Selector>,
}

impl CaptureBackend for CpalBackend {
    fn start(&mut self, shared: &Arc<Shared>) -> Result<Vec<JoinHandle<()>>> {
        let mut handles = Vec::new();
        for (index, selector) in self.selectors.iter().enumerate() {
            let (shared, selector) = (shared.clone(), selector.clone());
            handles.push(std::thread::Builder::new().name(format!("capture-{index}")).spawn(move || {
                if let Err(err) = pump(&shared, index, &selector) {
                    shared.report_error(err);
                }
            })?);
        }
        Ok(handles)
    }

    /// Los hilos miran `stop` cada 100 ms y sueltan su stream.
    fn terminate(&self) {}
}

fn mono<T>(samples: &[T], channels: usize) -> Vec<f32>
where
    T: Sample,
    f32: cpal::FromSample<T>,
{
    let channels = channels.max(1);
    samples
        .chunks(channels)
        .map(|frame| frame.iter().map(|&x| f32::from_sample(x)).sum::<f32>() / frame.len() as f32)
        .collect()
}

fn to_mono(data: &cpal::Data, channels: usize) -> Vec<f32> {
    match data.sample_format() {
        SampleFormat::F32 => data.as_slice::<f32>().map(|s| mono(s, channels)),
        SampleFormat::F64 => data.as_slice::<f64>().map(|s| mono(s, channels)),
        SampleFormat::I16 => data.as_slice::<i16>().map(|s| mono(s, channels)),
        SampleFormat::U16 => data.as_slice::<u16>().map(|s| mono(s, channels)),
        SampleFormat::I32 => data.as_slice::<i32>().map(|s| mono(s, channels)),
        SampleFormat::U32 => data.as_slice::<u32>().map(|s| mono(s, channels)),
        SampleFormat::I8 => data.as_slice::<i8>().map(|s| mono(s, channels)),
        SampleFormat::U8 => data.as_slice::<u8>().map(|s| mono(s, channels)),
        _ => None,
    }
    .unwrap_or_default()
}

/// Remuestreo lineal en streaming (mismo método que el `np.interp` de la versión Windows en Python).
pub struct LinearResampler {
    step: f64,
    pos: f64,
    prev: Option<f32>,
}

impl LinearResampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to as f64, pos: 0.0, prev: None }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if (self.step - 1.0).abs() < f64::EPSILON {
            out.extend_from_slice(input);
            return;
        }
        let offset = usize::from(self.prev.is_some());
        let len = input.len() + offset;
        let at = |i: usize| if i < offset { self.prev.unwrap_or(0.0) } else { input[i - offset] };
        while self.pos + 1.0 < len as f64 {
            let i = self.pos.floor() as usize;
            let frac = (self.pos - i as f64) as f32;
            let (a, b) = (at(i), at(i + 1));
            out.push(a + (b - a) * frac);
            self.pos += self.step;
        }
        self.pos -= (len - 1) as f64;
        self.prev = input.last().copied();
    }
}

fn pump(shared: &Shared, index: usize, selector: &Selector) -> Result<()> {
    let host = cpal::default_host();
    let Resolved { device, name, loopback } = resolve(&host, selector)?;
    let supported = if loopback { device.default_output_config() } else { device.default_input_config() }
        .with_context(|| format!("no usable configuration for {name}"))?;
    let channels = supported.channels() as usize;
    let rate = supported.sample_rate().0;
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let (etx, erx) = mpsc::channel::<String>();
    let stream = device
        .build_input_stream_raw(
            &supported.config(),
            supported.sample_format(),
            move |data: &cpal::Data, _: &cpal::InputCallbackInfo| {
                let _ = tx.send(to_mono(data, channels));
            },
            move |err| {
                let _ = etx.send(err.to_string());
            },
            None,
        )
        .with_context(|| format!("could not open audio stream on {name}"))?;
    stream.play().with_context(|| format!("could not start audio stream on {name}"))?;
    println!("  [OK] Using audio device: {name}");

    let mut resampler = LinearResampler::new(rate, SAMPLE_RATE);
    let mut pending: Vec<f32> = Vec::new();
    let source_start = shared.elapsed();
    let mut produced: u64 = 0;
    let mut last_data = Instant::now();
    let send = |pending: &mut Vec<f32>, produced: &mut u64, all: bool| -> Result<()> {
        while pending.len() >= FRAME_SAMPLES || (all && !pending.is_empty()) {
            let take = pending.len().min(FRAME_SAMPLES);
            let samples: Vec<f32> = pending.drain(..take).collect();
            let stamp = source_start + *produced as f64 / SAMPLE_RATE as f64;
            *produced += samples.len() as u64;
            shared.mark_received(index);
            shared.put(Frame { source: index, samples, stamp })?;
        }
        Ok(())
    };
    while !shared.stopped() {
        if let Ok(err) = erx.try_recv() {
            bail!("Audio device error ({name}): {err}");
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                last_data = Instant::now();
                resampler.process(&chunk, &mut pending);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // WASAPI loopback no entrega paquetes mientras nada suena: se rellena con silencio
                // según el reloj para mantener tiempos correctos y que las pausas confirmen texto.
                if last_data.elapsed() >= Duration::from_millis(200) {
                    let expected = ((shared.elapsed() - source_start) * SAMPLE_RATE as f64) as u64;
                    let have = produced + pending.len() as u64;
                    if expected > have + (0.3 * SAMPLE_RATE as f64) as u64 {
                        pending.resize(pending.len() + (expected - have) as usize, 0.0);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("Audio stream closed: {name}"),
        }
        send(&mut pending, &mut produced, false)?;
    }
    drop(stream);
    while let Ok(chunk) = rx.try_recv() {
        resampler.process(&chunk, &mut pending);
    }
    send(&mut pending, &mut produced, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::realtime::tests::args;

    #[test]
    fn resampler_keeps_rate_and_continuity_across_chunks() {
        let input: Vec<f32> = (0..48_000).map(|i| i as f32).collect();
        let mut r = LinearResampler::new(48_000, 16_000);
        let mut out = Vec::new();
        for chunk in input.chunks(441) {
            r.process(chunk, &mut out);
        }
        assert!((out.len() as i64 - 16_000).abs() <= 1, "{}", out.len());
        for (k, v) in out.iter().enumerate() {
            assert!((v - (k as f32 * 3.0)).abs() < 1e-3, "{k}: {v}");
        }
        let mut same = LinearResampler::new(16_000, 16_000);
        let mut o = Vec::new();
        same.process(&[0.5, 0.25], &mut o);
        assert_eq!(o, vec![0.5, 0.25]);
    }

    #[test]
    fn downmix_averages_channels() {
        assert_eq!(mono(&[1.0f32, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        let m = mono(&[i16::MAX, i16::MAX], 2);
        assert!((m[0] - 1.0).abs() < 1e-3);
    }

    #[test]
    fn names_match_exact_then_substring() {
        let names = vec!["MacBook Microphone".to_string(), "BlackHole 2ch".to_string(), "BlackHole".to_string()];
        assert_eq!(match_name(&names, "blackhole"), Some(2));
        assert_eq!(match_name(&names, "2ch"), Some(1));
        assert_eq!(match_name(&names, "zoom"), None);
    }

    #[test]
    fn selectors_follow_platform_rules() {
        let names = vec!["MacBook Microphone".to_string(), "BlackHole 2ch".to_string()];
        assert_eq!(microphone_selector("@DEFAULT_SOURCE@"), Selector::DefaultInput);
        assert_eq!(system_selector(&args(&["--source", "@DEFAULT_SOURCE@"]), &names).unwrap(), Selector::DefaultInput);
        assert_eq!(system_selector(&args(&["--source", "Speakers"]), &names).unwrap(), Selector::Name("Speakers".into()));
        let default = system_selector(&args(&[]), &names).unwrap();
        let indexed = system_selector(&args(&["--device-index", "1"]), &names).unwrap();
        if cfg!(windows) {
            assert_eq!(default, Selector::DefaultOutput);
            assert_eq!(indexed, Selector::Output(1));
        } else {
            // Sin loopback nativo: elige el dispositivo virtual, nunca el micrófono por omisión.
            assert_eq!(default, Selector::InputName("BlackHole 2ch".into()));
            assert_eq!(indexed, Selector::Input(1));
            let err = system_selector(&args(&[]), &names[..1]).unwrap_err();
            assert!(err.to_string().contains("BlackHole"));
        }
    }

    #[test]
    fn non_linux_rejects_linux_only_and_process_options() {
        assert!(validate_cpal(&args(&["--monitor-stream", "4"])).is_err());
        assert!(validate_cpal(&args(&["--process", "zoom.exe"])).is_err());
        validate_cpal(&args(&[])).unwrap();
    }
}
