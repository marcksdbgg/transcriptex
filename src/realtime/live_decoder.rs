//! Reconocimiento en streaming acotado y sensible a pausas (port exacto de `live_decoder.py`).
//!
//! Las vistas previas son provisionales. Solo se confirman los segmentos cerrados por una pausa
//! o por el límite de duración. Los cortes forzados retienen audio y usan los tiempos por palabra
//! para no escribir dos veces el solapamiento.
use super::{LiveConfig, Transcriber};
use crate::asr::TranscribeOptions;
use anyhow::Result;

pub const SAMPLE_RATE: usize = 16_000;
const SR: f64 = SAMPLE_RATE as f64;

#[derive(Debug, Clone, PartialEq)]
pub struct LiveEvent {
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub final_: bool,
}

pub struct LiveDecoder {
    pub config: LiveConfig,
    pub buffer: Vec<f32>,
    /// Tiempo absoluto (s) de `buffer[0]`.
    pub offset: f64,
    pub total_samples: u64,
    pub quiet_seconds: f64,
    pub has_speech: bool,
    pub last_preview_at: f64,
    pub committed_until: f64,
    pub history: String,
    pub last_preview: String,
}

/// Últimos `n` caracteres (equivalente a `s[-n:]` en Python, por puntos de código).
fn tail_chars(s: &str, n: usize) -> &str {
    let count = s.chars().count();
    if count <= n {
        return s;
    }
    let skip = count - n;
    let idx = s.char_indices().nth(skip).map(|(i, _)| i).unwrap_or(s.len());
    &s[idx..]
}

/// whisper.cpp entrega palabras y segmentos ya recortados (faster-whisper los entrega con el
/// espacio inicial): se inserta un espacio solo si ninguna de las dos partes lo trae.
fn push_part(out: &mut String, part: &str) {
    if !out.is_empty()
        && !out.ends_with(char::is_whitespace)
        && !part.starts_with(char::is_whitespace)
        && !part.is_empty()
    {
        out.push(' ');
    }
    out.push_str(part);
}

impl LiveDecoder {
    pub fn new(config: LiveConfig) -> Self {
        Self {
            config,
            buffer: Vec::new(),
            offset: 0.0,
            total_samples: 0,
            quiet_seconds: 0.0,
            has_speech: false,
            last_preview_at: 0.0,
            committed_until: 0.0,
            history: String::new(),
            last_preview: String::new(),
        }
    }

    fn buffer_seconds(&self) -> f64 {
        self.buffer.len() as f64 / SR
    }

    fn decode(&mut self, model: &mut dyn Transcriber, final_: bool, forced: bool) -> Result<Option<LiveEvent>> {
        if !self.has_speech || self.buffer.is_empty() {
            return Ok(None);
        }
        let prompt = tail_chars(&self.history, 300);
        let opts = TranscribeOptions {
            language: Some(self.config.language.clone()).filter(|l| !l.is_empty()),
            beam_size: self.config.beam_size.max(1),
            vad: true,
            translate: false,
            initial_prompt: if prompt.is_empty() { None } else { Some(prompt.to_string()) },
            no_context: true, // condition_on_previous_text=False
            word_timestamps: true,
        };
        let segments = model.transcribe(&self.buffer, &opts)?;
        let end = self.offset + self.buffer_seconds();
        let cutoff = if forced { end - self.config.overlap_duration } else { end };
        let mut parts = String::new();
        let mut first: Option<f64> = None;
        let mut last = self.committed_until;
        for segment in &segments {
            if !segment.words.is_empty() {
                for word in &segment.words {
                    let (start, finish) = (self.offset + word.start, self.offset + word.end);
                    // Umbral a media palabra: tolera deriva de alineación en el borde.
                    let middle = (start + finish) / 2.0;
                    if middle <= self.committed_until + 0.02 || finish > cutoff + 0.02 {
                        continue;
                    }
                    push_part(&mut parts, &word.word);
                    first.get_or_insert(start);
                    last = last.max(finish);
                }
            } else {
                let (start, finish) = (self.offset + segment.start, self.offset + segment.end);
                if finish <= self.committed_until + 0.02 || finish > cutoff + 0.02 {
                    continue;
                }
                push_part(&mut parts, &segment.text);
                first.get_or_insert(start);
                last = last.max(finish);
            }
        }
        let text = parts.trim().to_string();
        if text.is_empty() {
            return Ok(None);
        }
        if final_ {
            self.committed_until = last;
            let joined = format!("{} {}", self.history, text);
            self.history = tail_chars(&joined, 600).to_string();
            self.last_preview.clear();
        } else if text == self.last_preview {
            return Ok(None);
        } else {
            self.last_preview = text.clone();
        }
        Ok(Some(LiveEvent { text, start: first.unwrap_or(0.0).max(0.0), end: last, final_ }))
    }

    /// Acepta frames de captura (normalmente 0,2 s) y devuelve eventos confirmados/provisionales.
    pub fn feed(&mut self, model: &mut dyn Transcriber, samples: &[f32]) -> Result<Vec<LiveEvent>> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let n = samples.len();
        let duration = n as f64 / SR;
        self.total_samples += n as u64;
        let energy: f64 = samples.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / n as f64;
        let voiced = energy.sqrt() >= self.config.silence_threshold;
        self.buffer.extend_from_slice(samples);
        if voiced {
            self.has_speech = true;
            self.quiet_seconds = 0.0;
        } else {
            self.quiet_seconds += duration;
        }
        let elapsed = self.total_samples as f64 / SR;
        let mut events = Vec::new();
        let pause = self.has_speech && self.quiet_seconds + 1e-6 >= self.config.silence_duration;
        let forced = self.buffer_seconds() + 1e-6 >= self.config.max_segment_duration;
        if pause || forced {
            let event = self.decode(model, true, forced && !pause)?;
            let had_event = event.is_some();
            if let Some(e) = event {
                events.push(e);
            }
            let end = self.offset + self.buffer_seconds();
            let keep = if pause {
                // Pre-roll corto; no arrastrar indefinidamente una locución silenciosa.
                self.has_speech = false;
                self.buffer.len().min((0.2 * SR) as usize)
            } else {
                // En un corte forzado se retiene contexto y las palabras finales sin confirmar.
                let keep_s = (self.config.max_segment_duration - self.config.chunk_duration).min(
                    (self.config.overlap_duration * 2.0).max(end - self.committed_until + self.config.overlap_duration),
                );
                if self.has_speech && had_event {
                    py_int(keep_s * SR)
                } else {
                    py_int(self.config.overlap_duration * SR)
                }
            };
            self.keep_last(keep);
            self.offset = end - self.buffer_seconds();
            self.last_preview_at = elapsed;
        } else if self.config.preview && self.has_speech && elapsed - self.last_preview_at >= self.config.chunk_duration {
            if let Some(e) = self.decode(model, false, false)? {
                events.push(e);
            }
            self.last_preview_at = elapsed;
        } else if !self.has_speech && self.buffer.len() > (0.4 * SR) as usize {
            self.keep_last((0.2 * SR) as usize);
            self.offset = elapsed - self.buffer_seconds();
        }
        Ok(events)
    }

    pub fn flush(&mut self, model: &mut dyn Transcriber) -> Result<Vec<LiveEvent>> {
        let event = self.decode(model, true, false);
        let end = self.offset + self.buffer_seconds();
        self.buffer.clear();
        self.offset = end;
        self.has_speech = false;
        self.quiet_seconds = 0.0;
        Ok(event?.into_iter().collect())
    }

    /// `buffer = buffer[-keep:]` (vacío si `keep == 0`; Python `int()` trunca y un negativo se
    /// comporta como slicing desde el final, aquí se acota a 0).
    fn keep_last(&mut self, keep: usize) {
        if keep == 0 {
            self.buffer.clear();
        } else if keep < self.buffer.len() {
            let start = self.buffer.len() - keep;
            self.buffer.drain(..start);
        }
    }
}

/// `int(x)` de Python para valores no negativos (trunca hacia cero); negativos → 0.
fn py_int(x: f64) -> usize {
    if x.is_finite() && x > 0.0 {
        x.trunc() as usize
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{Segment, Word};

    /// Transcriptor falso: devuelve siempre un segmento con las palabras dadas.
    struct Fake {
        words: Vec<(f64, f64, &'static str)>,
        calls: usize,
    }

    impl Fake {
        fn new(words: Vec<(f64, f64, &'static str)>) -> Self {
            Self { words, calls: 0 }
        }
    }

    impl Transcriber for Fake {
        fn transcribe(&mut self, _samples: &[f32], opts: &TranscribeOptions) -> Result<Vec<Segment>> {
            assert!(opts.word_timestamps && opts.vad && opts.no_context);
            self.calls += 1;
            if self.words.is_empty() {
                return Ok(Vec::new());
            }
            let words: Vec<Word> = self
                .words
                .iter()
                .map(|&(start, end, word)| Word { start, end, word: word.to_string(), probability: 1.0 })
                .collect();
            Ok(vec![Segment { start: 0.0, end: 0.0, text: String::new(), words }])
        }
    }

    fn config() -> LiveConfig {
        LiveConfig {
            language: "es".into(),
            beam_size: 1,
            chunk_duration: 2.0,
            max_segment_duration: 15.0,
            silence_duration: 0.6,
            silence_threshold: 0.002,
            overlap_duration: 1.0,
            preview: false,
        }
    }

    fn tone(seconds: f64) -> Vec<f32> {
        vec![0.1; (seconds * SR) as usize]
    }

    fn zeros(seconds: f64) -> Vec<f32> {
        vec![0.0; (seconds * SR) as usize]
    }

    #[test]
    fn preview_is_not_committed_and_pause_confirms() {
        let mut model = Fake::new(vec![(0.1, 1.0, " Hola")]);
        let mut d = LiveDecoder::new(LiveConfig { preview: true, chunk_duration: 1.0, ..config() });
        let preview = d.feed(&mut model, &tone(1.0)).unwrap();
        assert!(!preview[0].final_);
        assert_eq!(d.committed_until, 0.0);
        let confirmed = d.feed(&mut model, &zeros(0.6)).unwrap();
        assert!(confirmed[0].final_);
        assert_eq!(confirmed[0].text, "Hola");
        assert!(d.flush(&mut model).unwrap().is_empty());
    }

    #[test]
    fn forced_cut_holds_boundary_word_and_flush_writes_it_once() {
        let mut model = Fake::new(vec![(0.1, 2.0, " Hola"), (4.2, 4.8, " mundo")]);
        let mut d = LiveDecoder::new(LiveConfig { max_segment_duration: 5.0, chunk_duration: 1.0, ..config() });
        let confirmed = d.feed(&mut model, &tone(5.0)).unwrap();
        assert_eq!(confirmed[0].text, "Hola");
        // La ventana siguiente incluye audio previo y la palabra de borde sin confirmar.
        let mut model = Fake::new(vec![(0.0, 1.0, " Hola"), (3.2, 3.8, " mundo")]);
        let tail = d.flush(&mut model).unwrap();
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].text, "mundo");
    }

    #[test]
    fn trimmed_whisper_cpp_words_are_joined_with_spaces() {
        let mut model = Fake::new(vec![(0.0, 0.2, "Hola"), (0.25, 0.4, "mundo")]);
        let mut d = LiveDecoder::new(config());
        d.feed(&mut model, &tone(0.5)).unwrap();
        assert_eq!(d.flush(&mut model).unwrap()[0].text, "Hola mundo");
    }

    #[test]
    fn silence_and_unrecognized_noise_buffers_are_bounded() {
        let mut model = Fake::new(vec![]);
        let mut d = LiveDecoder::new(LiveConfig { max_segment_duration: 5.0, chunk_duration: 1.0, ..config() });
        for _ in 0..300 {
            d.feed(&mut model, &zeros(0.2)).unwrap();
        }
        assert_eq!(model.calls, 0);
        assert!(d.buffer.len() <= (0.4 * SR) as usize);
        for _ in 0..200 {
            d.feed(&mut model, &tone(0.2)).unwrap();
            assert!(d.buffer.len() <= 5 * SAMPLE_RATE);
        }
    }

    #[test]
    fn flush_preserves_partial_utterance_at_stop() {
        let mut model = Fake::new(vec![(0.0, 0.4, " final")]);
        let mut d = LiveDecoder::new(config());
        assert!(d.feed(&mut model, &tone(0.5)).unwrap().is_empty());
        assert_eq!(d.flush(&mut model).unwrap()[0].text, "final");
        assert!(d.flush(&mut model).unwrap().is_empty());
    }

    #[test]
    fn history_tail_is_char_based() {
        assert_eq!(tail_chars("áéíóú", 2), "óú");
        assert_eq!(tail_chars("ab", 5), "ab");
    }
}
