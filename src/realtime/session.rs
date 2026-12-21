//! Sesión de captura común a todas las plataformas (`run_linux` de Python, pasos 3–15).
//!
//! Cada fuente (sistema / micrófono) entrega frames PCM mono 16 kHz con su marca de tiempo a una
//! cola acotada compartida; el hilo principal los consume con un `LiveDecoder` por fuente (las
//! fuentes nunca se mezclan), escribe solo segmentos confirmados en el TXT y, al detener, genera
//! la versión final con el audio completo de cada fuente.
use super::live_decoder::{LiveDecoder, LiveEvent, SAMPLE_RATE};
use super::{LiveConfig, Transcriber};
use crate::asr::TranscribeOptions;
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const FRAME_SECONDS: f64 = 0.2;
pub const FRAME_SAMPLES: usize = 3200; // int(0.2 * 16000)
const SR: f64 = SAMPLE_RATE as f64;

/// Un bloque de audio de una fuente: `stamp` = segundos desde el inicio de la sesión.
pub struct Frame {
    pub source: usize,
    pub samples: Vec<f32>,
    pub stamp: f64,
}

/// Cola acotada con tamaño consultable (`queue.Queue(maxsize)` de Python).
pub struct FrameQueue {
    inner: Mutex<VecDeque<Frame>>,
    cv: Condvar,
    cap: usize,
}

impl FrameQueue {
    pub fn new(cap: usize) -> Self {
        Self { inner: Mutex::new(VecDeque::new()), cv: Condvar::new(), cap: cap.max(1) }
    }

    /// `put(timeout)`: `Err` si sigue llena al vencer el plazo.
    pub fn push_timeout(&self, frame: Frame, timeout: Duration) -> std::result::Result<(), Frame> {
        let deadline = Instant::now() + timeout;
        let mut q = self.inner.lock().unwrap();
        while q.len() >= self.cap {
            let now = Instant::now();
            if now >= deadline {
                return Err(frame);
            }
            q = self.cv.wait_timeout(q, deadline - now).unwrap().0;
        }
        q.push_back(frame);
        self.cv.notify_all();
        Ok(())
    }

    pub fn pop_timeout(&self, timeout: Duration) -> Option<Frame> {
        let deadline = Instant::now() + timeout;
        let mut q = self.inner.lock().unwrap();
        loop {
            if let Some(frame) = q.pop_front() {
                self.cv.notify_all();
                return Some(frame);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            q = self.cv.wait_timeout(q, deadline - now).unwrap().0;
        }
    }

    pub fn try_pop(&self) -> Option<Frame> {
        let frame = self.inner.lock().unwrap().pop_front();
        if frame.is_some() {
            self.cv.notify_all();
        }
        frame
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().len()
    }
}

/// Estado compartido entre el hilo principal y los lectores de captura.
pub struct Shared {
    pub queue: FrameQueue,
    stop: AtomicBool,
    pub started: Instant,
    last_received: Mutex<Vec<Instant>>,
    errors: Mutex<VecDeque<anyhow::Error>>,
}

impl Shared {
    pub fn new(sources: usize, queue_seconds: f64) -> Self {
        let cap = 5usize.max((queue_seconds / FRAME_SECONDS) as usize * sources);
        let started = Instant::now();
        Self {
            queue: FrameQueue::new(cap),
            stop: AtomicBool::new(false),
            started,
            last_received: Mutex::new(vec![started; sources]),
            errors: Mutex::new(VecDeque::new()),
        }
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Errores de un lector; se ignoran si ya se está deteniendo.
    pub fn report_error(&self, err: anyhow::Error) {
        if !self.stopped() {
            self.errors.lock().unwrap().push_back(err);
        }
    }

    fn take_error(&self) -> Option<anyhow::Error> {
        self.errors.lock().unwrap().pop_front()
    }

    pub fn mark_received(&self, source: usize) {
        if let Some(slot) = self.last_received.lock().unwrap().get_mut(source) {
            *slot = Instant::now();
        }
    }

    /// Segundos desde el inicio de la sesión.
    pub fn elapsed(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// Espera interrumpible por `stop` (`stop.wait(seconds)` de Python).
    pub fn wait(&self, seconds: f64) {
        let deadline = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
        while !self.stopped() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Encola un frame (espera 1 s); llena → error explícito, nunca se descarta audio en silencio.
    pub fn put(&self, frame: Frame) -> Result<()> {
        self.queue.push_timeout(frame, Duration::from_secs(1)).map_err(|_| {
            anyhow!("Audio queue overflow; reduce preview frequency or use a smaller model. Final audio may be incomplete.")
        })
    }
}

/// Backend de captura (parec en Linux, cpal en Windows/macOS).
pub trait CaptureBackend {
    /// Lanza un hilo lector por fuente, en el orden de `labels`.
    fn start(&mut self, shared: &Arc<Shared>) -> Result<Vec<JoinHandle<()>>>;
    /// Tras `request_stop`: detiene procesos/streams aún vivos.
    fn terminate(&self);
}

pub struct SessionPlan {
    pub labels: Vec<String>,
    pub output: PathBuf,
    pub finalize: bool,
    pub record_audio: bool,
    pub live: LiveConfig,
    pub queue_seconds: f64,
}

/// `Path(p).expanduser().resolve()` (el archivo puede no existir todavía).
pub fn resolve_output(raw: &str) -> Result<PathBuf> {
    let mut path = PathBuf::from(raw);
    if raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\") {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
        if let Some(home) = home {
            path = PathBuf::from(home).join(raw.get(2..).unwrap_or(""));
        }
    }
    let path = std::path::absolute(&path).with_context(|| format!("invalid output path: {raw}"))?;
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&parent).with_context(|| format!("could not create {}", parent.display()))?;
    let parent = parent.canonicalize().unwrap_or(parent);
    Ok(match path.file_name() {
        Some(name) => parent.join(name),
        None => path,
    })
}

/// `datetime.isoformat(timespec="seconds")` de una hora local con zona.
pub fn iso_seconds(t: &DateTime<Local>) -> String {
    t.format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

fn stamp_at(wall: &DateTime<Local>, seconds: f64) -> String {
    let micros = (seconds * 1e6).round() as i64;
    iso_seconds(&(*wall + chrono::Duration::microseconds(micros)))
}

/// `output.with_suffix(".final.txt")`; si coincide con la salida, `stem + ".complete.txt"`.
pub fn final_path(output: &Path) -> PathBuf {
    let candidate = output.with_extension("final.txt");
    if candidate == output {
        let stem = output.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        return output.with_file_name(format!("{stem}.complete.txt"));
    }
    candidate
}

type Wav = hound::WavWriter<BufWriter<File>>;

fn wav_spec() -> hound::WavSpec {
    hound::WavSpec { channels: 1, sample_rate: SAMPLE_RATE as u32, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }
}

struct Transcript {
    file: File,
}

impl Transcript {
    fn open(path: &Path) -> Result<Self> {
        let mut opts = OpenOptions::new();
        opts.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(path).with_context(|| format!("could not open {}", path.display()))?;
        Ok(Self { file })
    }

    /// Agrega la línea, fuerza a disco (fsync) y la muestra en consola.
    fn write(&mut self, text: &str) -> Result<()> {
        self.file.write_all(format!("{text}\n").as_bytes())?;
        self.file.flush()?;
        self.file.sync_data()?;
        println!("{text}");
        Ok(())
    }
}

struct Sink<'a> {
    labels: &'a [String],
    engine: &'a mut dyn Transcriber,
    decoders: Vec<LiveDecoder>,
    captured: Vec<u64>,
    writers: Vec<Option<Wav>>,
    transcript: Transcript,
    wall_started: DateTime<Local>,
    written: u64,
}

impl Sink<'_> {
    fn emit(&mut self, source: usize, events: Vec<LiveEvent>) -> Result<()> {
        for event in events {
            let label = &self.labels[source];
            if event.final_ {
                let stamp = stamp_at(&self.wall_started, event.start);
                self.transcript.write(&format!("[{stamp}] [{label}] {}", event.text))?;
                self.written += 1;
            } else {
                println!("[Parcial] [{label}] {}", event.text);
            }
        }
        Ok(())
    }

    fn consume(&mut self, frame: Frame) -> Result<()> {
        let Frame { source, samples, stamp } = frame;
        if samples.iter().any(|x| !x.is_finite()) {
            bail!("Non-finite PCM samples from {}", self.labels[source]);
        }
        let expected = self.captured[source] as f64 / SR;
        // Conserva el tiempo perdido en una reconexión; nunca concatena audio a través de un hueco.
        let gap = ((stamp - expected) * SR).round_ties_even().max(0.0) as u64;
        if gap > (0.1 * SR) as u64 {
            let events = self.decoders[source].flush(self.engine)?;
            self.emit(source, events)?;
            let decoder = &mut self.decoders[source];
            decoder.total_samples += gap;
            decoder.offset += gap as f64 / SR;
            if let Some(writer) = self.writers[source].as_mut() {
                for _ in 0..gap {
                    writer.write_sample(0i16)?;
                }
            }
            self.captured[source] += gap;
        }
        if let Some(writer) = self.writers[source].as_mut() {
            for &x in &samples {
                writer.write_sample((x.clamp(-1.0, 1.0) * 32767.0) as i16)?;
            }
        }
        self.captured[source] += samples.len() as u64;
        let events = self.decoders[source].feed(self.engine, &samples)?;
        self.emit(source, events)
    }
}

fn load_wav(path: &Path) -> Result<Vec<f32>> {
    let mut reader = hound::WavReader::open(path)?;
    reader.samples::<i16>().map(|s| Ok(s? as f32 / 32768.0)).collect()
}

/// Ejecuta la sesión completa y devuelve el reporte (`success`, `output`, `final_output`, ...).
pub fn run_session(plan: SessionPlan, backend: &mut dyn CaptureBackend, engine: &mut dyn Transcriber) -> Result<Value> {
    let n = plan.labels.len();
    let output = plan.output.clone();
    let shared = Arc::new(Shared::new(n, plan.queue_seconds));
    let wall_started = Local::now();
    let transcript = Transcript::open(&output)?;
    let temporary = tempfile::Builder::new().prefix("transcriptex-live-").tempdir()?;
    let parent = output.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let stem = output.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();

    let mut recordings: Vec<Option<PathBuf>> = vec![None; n];
    let mut writers: Vec<Option<Wav>> = Vec::with_capacity(n);
    for (index, slot) in recordings.iter_mut().enumerate() {
        if !(plan.finalize || plan.record_audio) {
            writers.push(None);
            continue;
        }
        let path = if plan.record_audio {
            let file = tempfile::Builder::new()
                .prefix(&format!("{stem}-source{index}-"))
                .suffix(".wav")
                .tempfile_in(&parent)?;
            file.keep().map_err(|e| e.error)?.1
        } else {
            temporary.path().join(format!("{index}.wav"))
        };
        writers.push(Some(hound::WavWriter::create(&path, wav_spec())?));
        *slot = Some(path);
    }
    let has_recordings = recordings.iter().any(Option::is_some);

    let mut sink = Sink {
        labels: &plan.labels,
        engine,
        decoders: (0..n).map(|_| LiveDecoder::new(plan.live.clone())).collect(),
        captured: vec![0; n],
        writers,
        transcript,
        wall_started,
        written: 0,
    };
    let finalize_label = if plan.finalize { "True" } else { "False" };
    sink.transcript.write(&format!("\n# Transcripción automática iniciada {}", iso_seconds(&wall_started)))?;
    sink.transcript.write(&format!(
        "# Fuentes: {}. Etiquetas de fuente, no identificación de hablantes.",
        plan.labels.join(", ")
    ))?;
    sink.transcript.write(&format!(
        "# Texto [Parcial] solo en consola; TXT contiene segmentos confirmados. Versión final: {finalize_label}"
    ))?;

    let mut capture_error: Option<String> = None;
    let mut backlog_warnings = 0u64;
    let mut readers: Vec<JoinHandle<()>> = Vec::new();

    let loop_result: Result<()> = (|| {
        readers = backend.start(&shared)?;
        println!("[OK] Capturando. TXT: {} | Ctrl+C para detener.", output.display());
        let mut last_warning: Option<Instant> = None;
        loop {
            if crate::report::interrupted() {
                eprintln!("[INFO] Deteniendo captura y confirmando audio pendiente...");
                return Ok(());
            }
            if let Some(err) = shared.take_error() {
                return Err(err);
            }
            let stalled: Vec<&str> = {
                let received = shared.last_received.lock().unwrap();
                received
                    .iter()
                    .enumerate()
                    .filter(|(_, at)| at.elapsed().as_secs_f64() > 5.0)
                    .map(|(i, _)| plan.labels[i].as_str())
                    .collect()
            };
            if !stalled.is_empty() {
                bail!("No PCM audio received for 5 s from: {}", stalled.join(", "));
            }
            let Some(frame) = shared.queue.pop_timeout(Duration::from_secs_f64(FRAME_SECONDS)) else {
                continue;
            };
            sink.consume(frame)?;
            let pending = shared.queue.len();
            if pending as f64 * FRAME_SECONDS / n as f64 > 6.0
                && last_warning.is_none_or(|t| t.elapsed().as_secs_f64() > 5.0)
            {
                last_warning = Some(Instant::now());
                backlog_warnings += 1;
                eprintln!("[WARN] Transcripción retrasada; bloques pendientes: {pending}");
            }
        }
    })();
    if let Err(err) = loop_result {
        let message = format!("{err:#}");
        let _ = sink.transcript.write(&format!("# ERROR de captura: {message}"));
        capture_error = Some(message);
    }

    // Detener: procesos/streams, lectores, drenar la cola, confirmar lo pendiente, cerrar WAV.
    shared.request_stop();
    backend.terminate();
    for reader in readers {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !reader.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if reader.is_finished() {
            let _ = reader.join();
        }
    }
    let drain: Result<()> = (|| {
        while let Some(frame) = shared.queue.try_pop() {
            sink.consume(frame)?;
        }
        for source in 0..n {
            let events = sink.decoders[source].flush(sink.engine)?;
            sink.emit(source, events)?;
        }
        Ok(())
    })();
    if let Err(err) = drain {
        let message = format!("{err:#}");
        let _ = sink.transcript.write(&format!("# ERROR de captura: {message}"));
        capture_error.get_or_insert(message);
    }
    for writer in sink.writers.iter_mut() {
        if let Some(w) = writer.take() {
            if let Err(err) = w.finalize() {
                capture_error.get_or_insert(format!("could not close recording: {err}"));
            }
        }
    }

    let mut final_file: Option<PathBuf> = None;
    if plan.finalize && has_recordings {
        eprintln!("[INFO] Generando transcripción final con el audio completo...");
        let result: Result<PathBuf> = (|| {
            let mut events: Vec<(f64, usize, String)> = Vec::new();
            let opts = TranscribeOptions {
                language: Some(plan.live.language.clone()).filter(|l| !l.is_empty()),
                beam_size: plan.live.beam_size.max(1),
                vad: true,
                ..TranscribeOptions::default()
            };
            for (source, path) in recordings.iter().enumerate() {
                let Some(path) = path else { continue };
                if sink.captured[source] == 0 {
                    continue;
                }
                let audio = load_wav(path)?;
                for segment in sink.engine.transcribe(&audio, &opts)? {
                    let text = segment.text.trim();
                    if !text.is_empty() {
                        events.push((segment.start, source, text.to_string()));
                    }
                }
            }
            events.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            let target = final_path(&output);
            let mut body = String::from("# Transcripción final; etiquetas de fuente, no identificación de hablantes.\n");
            if let Some(err) = &capture_error {
                body.push_str(&format!("# Grabación incompleta por error: {err}\n"));
            }
            for (start, source, text) in &events {
                body.push_str(&format!("[{}] [{}] {}\n", stamp_at(&wall_started, *start), plan.labels[*source], text));
            }
            let mut tmp = tempfile::Builder::new().prefix(&format!(".{stem}-")).suffix(".tmp").tempfile_in(&parent)?;
            tmp.write_all(body.as_bytes())?;
            tmp.flush()?;
            tmp.persist(&target).map_err(|e| e.error)?;
            Ok(target)
        })();
        match result {
            Ok(target) => {
                let _ = sink.transcript.write(&format!("# Versión final guardada: {}", target.display()));
                final_file = Some(target);
            }
            Err(err) => {
                let message = format!("{err:#}");
                capture_error.get_or_insert(format!("Final transcription failed: {message}"));
                let _ = sink.transcript.write(&format!("# ERROR de versión final: {message}"));
            }
        }
    }
    let _ = sink.transcript.write("# Captura detenida. El último frame de audio puede quedar incompleto.");
    drop(temporary); // borra los WAV temporales (los de --record-audio viven junto al TXT)

    let kept: Vec<String> = if plan.record_audio {
        recordings.iter().flatten().map(|p| p.display().to_string()).collect()
    } else {
        Vec::new()
    };
    Ok(json!({
        "success": capture_error.is_none(),
        "output": output.display().to_string(),
        "final_output": final_file.map(|p| p.display().to_string()),
        "error": capture_error,
        "confirmed_segments": sink.written,
        "backlog_warnings": backlog_warnings,
        "recordings": kept,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{Segment, Word};

    /// Modelo falso: cada llamada devuelve una palabra "uno", "dos", ... sobre todo el buffer.
    struct Counter(usize);
    impl Transcriber for Counter {
        fn transcribe(&mut self, samples: &[f32], _opts: &TranscribeOptions) -> Result<Vec<Segment>> {
            self.0 += 1;
            let end = samples.len() as f64 / SR;
            Ok(vec![Segment {
                start: 0.0,
                end,
                text: format!("t{}", self.0),
                words: vec![Word { start: 0.0, end: end.min(0.5), word: format!("w{}", self.0), probability: 1.0 }],
            }])
        }
    }

    /// Backend falso: entrega frames predefinidos y luego simula Ctrl+C con un error de captura.
    struct Scripted {
        frames: Vec<(usize, Vec<f32>, f64)>,
    }
    impl CaptureBackend for Scripted {
        fn start(&mut self, shared: &Arc<Shared>) -> Result<Vec<JoinHandle<()>>> {
            let frames = std::mem::take(&mut self.frames);
            let shared = shared.clone();
            Ok(vec![std::thread::spawn(move || {
                for (source, samples, stamp) in frames {
                    shared.mark_received(source);
                    shared.put(Frame { source, samples, stamp }).unwrap();
                }
                std::thread::sleep(Duration::from_millis(300));
                shared.report_error(anyhow!("fin del guion"));
            })])
        }
        fn terminate(&self) {}
    }

    #[test]
    fn final_path_matches_with_suffix() {
        assert_eq!(final_path(Path::new("/x/live.txt")), PathBuf::from("/x/live.final.txt"));
        assert_eq!(final_path(Path::new("/x/live")), PathBuf::from("/x/live.final.txt"));
        assert_eq!(final_path(Path::new("/x/a.b.txt")), PathBuf::from("/x/a.b.final.txt"));
    }

    #[test]
    fn queue_is_bounded_and_reports_overflow() {
        let q = FrameQueue::new(1);
        assert!(q.push_timeout(Frame { source: 0, samples: vec![], stamp: 0.0 }, Duration::ZERO).is_ok());
        assert!(q.push_timeout(Frame { source: 0, samples: vec![], stamp: 0.0 }, Duration::from_millis(10)).is_err());
        assert_eq!(q.len(), 1);
        assert!(q.try_pop().is_some());
        assert!(q.pop_timeout(Duration::from_millis(10)).is_none());
    }

    #[test]
    fn session_keeps_sources_separate_pads_gaps_and_finalizes() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("live.txt");
        let tone = vec![0.1f32; FRAME_SAMPLES];
        let quiet = vec![0.0f32; FRAME_SAMPLES];
        let mut frames = Vec::new();
        // Fuente 0: 0,4 s de voz, 0,6 s de silencio (confirma), hueco de 1 s, 0,2 s de voz.
        let mut t = 0.0;
        for chunk in [&tone, &tone, &quiet, &quiet, &quiet] {
            frames.push((0, chunk.clone(), t));
            t += FRAME_SECONDS;
        }
        frames.push((0, tone.clone(), t + 1.0));
        // Fuente 1: solo silencio (nunca llama al modelo).
        frames.push((1, quiet.clone(), 0.0));
        let plan = SessionPlan {
            labels: vec!["Sistema".into(), "Micrófono local".into()],
            output: output.clone(),
            finalize: true,
            record_audio: true,
            live: LiveConfig {
                language: "es".into(),
                beam_size: 1,
                chunk_duration: 3.0,
                max_segment_duration: 15.0,
                silence_duration: 0.6,
                silence_threshold: 0.002,
                overlap_duration: 1.0,
                preview: false,
            },
            queue_seconds: 30.0,
        };
        let mut model = Counter(0);
        let report = run_session(plan, &mut Scripted { frames }, &mut model).unwrap();
        assert_eq!(report["success"], false); // el guion termina con un error de captura
        assert_eq!(report["error"], "fin del guion");
        // pausa → w1; hueco → flush de la voz nueva al final → w2; final: 1 llamada por fuente con audio.
        assert_eq!(report["confirmed_segments"], 2);
        let text = std::fs::read_to_string(&output).unwrap();
        assert!(text.starts_with("\n# Transcripción automática iniciada "));
        assert!(text.contains("# Fuentes: Sistema, Micrófono local. Etiquetas de fuente"));
        assert!(text.contains("] [Sistema] w1\n"));
        assert!(text.contains("] [Sistema] w2\n"));
        assert!(!text.contains("[Micrófono local] w"));
        assert!(text.contains("# ERROR de captura: fin del guion"));
        assert!(text.trim_end().ends_with("# Captura detenida. El último frame de audio puede quedar incompleto."));
        let final_text = std::fs::read_to_string(dir.path().join("live.final.txt")).unwrap();
        assert!(final_text.starts_with("# Transcripción final; etiquetas de fuente"));
        assert!(final_text.contains("# Grabación incompleta por error: fin del guion"));
        assert!(final_text.contains("] [Sistema] t"));
        assert!(final_text.contains("] [Micrófono local] t"));
        // WAV conservados: fuente 0 incluye 1 s de ceros por el hueco de reconexión.
        let recordings = report["recordings"].as_array().unwrap();
        assert_eq!(recordings.len(), 2);
        let wav0 = load_wav(Path::new(recordings[0].as_str().unwrap())).unwrap();
        assert_eq!(wav0.len(), 6 * FRAME_SAMPLES + SAMPLE_RATE);
        assert!(recordings[0].as_str().unwrap().contains("live-source0-"));
    }
}
