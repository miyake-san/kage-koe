//! Voice Activity Detection (VAD) do Anel Interno.
//!
//! Filtra silêncio e ruído antes do STT para eliminar alucinações do Whisper e economizar chamadas
//! em provedores pagos. Contrato: RFC 01 §3.5.3; presets: RFC 07 §1.2.3 (que tem precedência).
//!
//! - [`VoiceActivityDetector`]: porta por janela de 512 amostras a 16 kHz (32 ms).
//! - [`EnergyVad`]: detector por energia com piso de ruído adaptativo, 100% Rust, sem modelo
//!   (fallback, testes e CI).
//! - `SileroOnnxVad` (feature `silero`): Silero VAD v5 via ONNX Runtime.
//! - [`SpeechSegmenter`]: pré-roll + fala mínima + hangover de silêncio + corte por duração máxima,
//!   independente do detector concreto. Um segmentador (e um detector) por canal físico.

#[cfg(feature = "silero")]
pub mod silero;

use std::collections::VecDeque;

use kage_core_bus::{AudioChannelSource, SessionId};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum VadError {
    #[error("modelo VAD não carregado: {0}")]
    ModelNotLoaded(String),
    #[error("taxa de amostragem não suportada: {0} Hz")]
    UnsupportedSampleRate(u32),
    #[error("tamanho de janela inválido: esperado {expected}, recebido {actual}")]
    InvalidFrameLength { expected: usize, actual: usize },
    #[error("falha de inferência ONNX: {0}")]
    Inference(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VadDecision {
    pub is_speech: bool,
    pub probability: f32,
}

/// Porta abstrata para motores de VAD. Recebe exatamente [`VadConfig::window_samples`] amostras.
pub trait VoiceActivityDetector: Send {
    fn process_frame(&mut self, pcm_16khz_mono: &[f32]) -> Result<VadDecision, VadError>;
    fn reset(&mut self);
}

/// Permite escolher o detector em runtime (`SpeechSegmenter<Box<dyn VoiceActivityDetector>>`).
impl<D: VoiceActivityDetector + ?Sized> VoiceActivityDetector for Box<D> {
    fn process_frame(&mut self, pcm_16khz_mono: &[f32]) -> Result<VadDecision, VadError> {
        (**self).process_frame(pcm_16khz_mono)
    }
    fn reset(&mut self) {
        (**self).reset()
    }
}

/// Parâmetros do VAD e do segmentador.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VadConfig {
    pub sample_rate_hz: u32,
    pub window_samples: usize,
    pub speech_threshold: f32,
    pub pre_roll_ms: u32,
    pub min_speech_ms: u32,
    pub min_silence_ms: u32,
    pub max_segment_ms: u32,
}

/// Nome usado nas RFCs; mantido como alias.
pub type SileroVadConfig = VadConfig;

impl VadConfig {
    /// Reuniões: tolera pausas de respiração (RFC 07 §1.2.3).
    ///
    /// `max_segment_ms` de 10 s (era 25 s, decisão de 2026-12-10): a transcrição ao vivo só sai no
    /// fim de cada segmento, e fala contínua (alguém explicando, um vídeo) demorava até ~25 s para
    /// aparecer. O corte não perde áudio; no pior caso parte uma frase longa em duas.
    pub fn meeting_default() -> Self {
        Self {
            sample_rate_hz: 16_000,
            window_samples: 512,
            speech_threshold: 0.50,
            pre_roll_ms: 300,
            min_speech_ms: 250,
            min_silence_ms: 700,
            max_segment_ms: 10_000,
        }
    }

    /// Ditado: fecha o segmento mais cedo para colar o texto rápido (RFC 07 §1.2.3).
    pub fn dictation_default() -> Self {
        Self {
            pre_roll_ms: 250,
            min_speech_ms: 200,
            min_silence_ms: 550,
            max_segment_ms: 20_000,
            ..Self::meeting_default()
        }
    }

    pub fn window_ms(&self) -> f64 {
        self.window_samples as f64 * 1000.0 / f64::from(self.sample_rate_hz.max(1))
    }

    fn ms_to_windows(&self, ms: u32) -> usize {
        (f64::from(ms) / self.window_ms()).ceil() as usize
    }
}

impl Default for VadConfig {
    fn default() -> Self {
        Self::meeting_default()
    }
}

/// Bloco de fala contínuo, sem o silêncio ao redor, pronto para o STT.
#[derive(Debug, Clone)]
pub struct VadSpeechChunk {
    pub session_id: SessionId,
    pub channel: AudioChannelSource,
    /// Posição na trilha da sessão (inclui o pré-roll).
    pub start_ms: u64,
    pub end_ms: u64,
    pub sample_rate_hz: u32,
    pub samples_16khz_mono: Vec<f32>,
    pub max_speech_probability: f32,
}

// ---------------------------------------------------------------------------
// EnergyVad
// ---------------------------------------------------------------------------

/// Amostras (a 16 kHz) do histórico usado para decidir se o som é estacionário: 2 s, o bastante
/// para conter várias sílabas (a fala oscila a ~3–5 Hz).
const STATIONARITY_SAMPLES: usize = 32_000;

/// Dispersão máxima (P90 − P10 dos níveis por janela, em dB) de um som estacionário. Nos sinais
/// sintéticos dos testes, ventilador grave: até ~3 dB; fala com sílabas de ±5 dB: 9 dB ou mais.
const STATIONARY_SPREAD_DB: f32 = 6.0;

/// VAD por energia (RMS em dBFS) relativo a um piso de ruído que se adapta devagar.
///
/// O piso desce com qualquer janela mais baixa, mas **só sobe quando o som é estacionário** (nível
/// quase constante por 2 s). Assim a fala contínua, cujo nível oscila a cada sílaba, não é
/// aprendida como ruído, e um ventilador é. Com som que oscila, um piso alto demais (aprendido de um
/// som estacionário forte) volta a descer aos poucos.
///
/// Limites: o que oscila como fala (música, teclado, vozes ao fundo) conta como fala enquanto
/// durar, e um som de nível constante deixa de contar. Não substitui o Silero em ambientes
/// ruidosos, mas funciona sem modelo e é determinístico.
#[derive(Debug, Clone)]
pub struct EnergyVad {
    window_samples: usize,
    /// Energia acima do piso de ruído (dB) que corresponde a probabilidade 0,5.
    margin_db: f32,
    /// Abaixo disso nunca é fala (silêncio digital / ruído de fundo muito baixo).
    absolute_floor_db: f32,
    noise_floor_db: f32,
    /// Níveis (dB) das janelas mais recentes, até `history_windows`.
    history: VecDeque<f32>,
    history_windows: usize,
    /// Rascunho reutilizado para os percentis (evita alocar a cada janela).
    scratch: Vec<f32>,
}

impl EnergyVad {
    const INITIAL_NOISE_FLOOR_DB: f32 = -60.0;

    pub fn new(window_samples: usize) -> Self {
        Self {
            window_samples,
            margin_db: 12.0,
            absolute_floor_db: -55.0,
            noise_floor_db: Self::INITIAL_NOISE_FLOOR_DB,
            history: VecDeque::new(),
            history_windows: (STATIONARITY_SAMPLES / window_samples.max(1)).max(1),
            scratch: Vec::new(),
        }
    }

    /// Registra o nível da janela e devolve (P10, P90) dos últimos 2 s, ou `None` enquanto o
    /// histórico não está completo.
    fn observe_level(&mut self, db: f32) -> Option<(f32, f32)> {
        self.history.push_back(db);
        if self.history.len() > self.history_windows {
            self.history.pop_front();
        }
        if self.history.len() < self.history_windows {
            return None;
        }
        self.scratch.clear();
        self.scratch.extend(&self.history);
        self.scratch.sort_unstable_by(f32::total_cmp);
        let last = self.scratch.len() - 1;
        Some((self.scratch[last / 10], self.scratch[last * 9 / 10]))
    }

    fn update_noise_floor(&mut self, db: f32) {
        let levels = self.observe_level(db);
        if db < self.noise_floor_db {
            // Silêncio real: desce rápido.
            self.noise_floor_db += 0.2 * (db - self.noise_floor_db);
        } else if let Some((p10, p90)) = levels {
            if p90 - p10 <= STATIONARY_SPREAD_DB {
                // Ruído estacionário: sobe devagar.
                self.noise_floor_db += 0.005 * (db - self.noise_floor_db);
            } else {
                // Fala (ou algo que oscila como ela): o piso não sobe. Se um som estacionário
                // anterior o deixou perto demais do nível atual, volta aos poucos, até o limiar
                // ficar `margin_db` abaixo dos picos.
                let ceiling = p90 - 2.0 * self.margin_db;
                self.noise_floor_db += 0.02 * (ceiling - self.noise_floor_db).min(0.0);
            }
        }
        // Abaixo disto o piso não muda a decisão, só atrasaria a adaptação ao próximo ruído
        // (silêncio digital mede -120 dB).
        self.noise_floor_db = self
            .noise_floor_db
            .max(self.absolute_floor_db - self.margin_db);
    }

    fn rms_db(samples: &[f32]) -> f32 {
        let mean_sq = samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32;
        10.0 * mean_sq.max(1e-12).log10()
    }
}

impl VoiceActivityDetector for EnergyVad {
    fn process_frame(&mut self, pcm: &[f32]) -> Result<VadDecision, VadError> {
        if pcm.len() != self.window_samples {
            return Err(VadError::InvalidFrameLength {
                expected: self.window_samples,
                actual: pcm.len(),
            });
        }
        let db = Self::rms_db(pcm);
        self.update_noise_floor(db);
        let above = db - self.noise_floor_db;
        let probability = if db < self.absolute_floor_db {
            0.0
        } else {
            1.0 / (1.0 + (-(above - self.margin_db) / 3.0).exp())
        };
        Ok(VadDecision {
            is_speech: probability >= 0.5,
            probability,
        })
    }

    fn reset(&mut self) {
        self.noise_floor_db = Self::INITIAL_NOISE_FLOOR_DB;
        self.history.clear();
    }
}

// ---------------------------------------------------------------------------
// SpeechSegmenter
// ---------------------------------------------------------------------------

/// Eventos de fala em tempo real, para STT em streaming (uma tarefa de reconhecimento por fala).
#[derive(Debug, Clone)]
pub enum SegmentEvent {
    /// Fala confirmada (passou de `min_speech_ms`): traz o pré-roll e o áudio já acumulado.
    Started { start_ms: u64, samples: Vec<f32> },
    /// Mais áudio da fala em andamento (inclui o silêncio do hangover).
    Continued { samples: Vec<f32> },
    /// Fala encerrada; o `chunk` traz o áudio completo, com a cauda de silêncio aparada.
    Ended { chunk: VadSpeechChunk },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegState {
    Idle,
    /// Fala detectada, mas ainda sem `min_speech_ms` acumulado.
    Candidate,
    InSpeech,
}

/// Máquina de estados de pré-roll/hangover sobre qualquer [`VoiceActivityDetector`].
///
/// Aceita blocos de qualquer tamanho (enquadra internamente em janelas) e marca o tempo pelo
/// contador de amostras, que é contínuo porque a ingestão preenche lacunas com silêncio.
pub struct SpeechSegmenter<D: VoiceActivityDetector> {
    detector: D,
    config: VadConfig,
    session_id: SessionId,
    channel: AudioChannelSource,
    /// Amostras ainda não enquadradas.
    pending: Vec<f32>,
    /// Janelas recentes fora de fala (pré-roll).
    pre_roll: VecDeque<Vec<f32>>,
    pre_roll_windows: usize,
    state: SegState,
    current: Vec<f32>,
    current_start_sample: u64,
    speech_windows: usize,
    silence_windows: usize,
    max_probability: f32,
    /// Amostras já enquadradas desde o início da trilha.
    clock_samples: u64,
    events: Vec<SegmentEvent>,
}

impl<D: VoiceActivityDetector> SpeechSegmenter<D> {
    pub fn new(
        detector: D,
        config: VadConfig,
        session_id: SessionId,
        channel: AudioChannelSource,
    ) -> Self {
        Self {
            detector,
            pre_roll_windows: config.ms_to_windows(config.pre_roll_ms),
            config,
            session_id,
            channel,
            pending: Vec::new(),
            pre_roll: VecDeque::new(),
            state: SegState::Idle,
            current: Vec::new(),
            current_start_sample: 0,
            speech_windows: 0,
            silence_windows: 0,
            max_probability: 0.0,
            clock_samples: 0,
            events: Vec::new(),
        }
    }

    pub fn config(&self) -> &VadConfig {
        &self.config
    }

    pub fn channel(&self) -> AudioChannelSource {
        self.channel
    }

    /// Alimenta áudio mono a 16 kHz; devolve os segmentos de fala que se fecharam.
    pub fn push(&mut self, samples: &[f32]) -> Result<Vec<VadSpeechChunk>, VadError> {
        Ok(Self::only_chunks(self.push_events(samples)?))
    }

    /// Como [`Self::push`], mas devolve todos os eventos (início, continuação e fim de fala).
    pub fn push_events(&mut self, samples: &[f32]) -> Result<Vec<SegmentEvent>, VadError> {
        let w = self.config.window_samples;
        self.pending.extend_from_slice(samples);
        let mut offset = 0;
        while self.pending.len() - offset >= w {
            let window: Vec<f32> = self.pending[offset..offset + w].to_vec();
            offset += w;
            if let Some(chunk) = self.push_window(window)? {
                self.events.push(SegmentEvent::Ended { chunk });
            }
        }
        self.pending.drain(..offset);
        Ok(std::mem::take(&mut self.events))
    }

    fn only_chunks(events: Vec<SegmentEvent>) -> Vec<VadSpeechChunk> {
        events
            .into_iter()
            .filter_map(|e| match e {
                SegmentEvent::Ended { chunk } => Some(chunk),
                _ => None,
            })
            .collect()
    }

    fn emit_started(&mut self) {
        let rate = u64::from(self.config.sample_rate_hz.max(1));
        self.events.push(SegmentEvent::Started {
            start_ms: self.current_start_sample * 1000 / rate,
            samples: self.current.clone(),
        });
    }

    fn push_window(&mut self, window: Vec<f32>) -> Result<Option<VadSpeechChunk>, VadError> {
        let decision = self.detector.process_frame(&window)?;
        let speech = decision.probability >= self.config.speech_threshold;
        let window_start = self.clock_samples;
        self.clock_samples += window.len() as u64;
        let min_speech = self.config.ms_to_windows(self.config.min_speech_ms);
        let min_silence = self.config.ms_to_windows(self.config.min_silence_ms);
        let max_samples =
            u64::from(self.config.max_segment_ms) * u64::from(self.config.sample_rate_hz) / 1000;

        match self.state {
            SegState::Idle => {
                if speech {
                    self.start_segment(window_start, window, decision.probability);
                    if min_speech <= 1 {
                        self.state = SegState::InSpeech;
                        self.emit_started();
                    } else {
                        self.state = SegState::Candidate;
                    }
                } else {
                    self.remember_pre_roll(window);
                }
                Ok(None)
            }
            SegState::Candidate => {
                if speech {
                    self.extend(window, decision.probability, true);
                    if self.speech_windows >= min_speech {
                        self.state = SegState::InSpeech;
                        self.emit_started();
                    }
                    Ok(None)
                } else {
                    // Clique/tosse curta: descarta, mas devolve o áudio ao pré-roll.
                    let discarded = std::mem::take(&mut self.current);
                    self.reset_segment();
                    for chunk in discarded.chunks(self.config.window_samples) {
                        self.remember_pre_roll(chunk.to_vec());
                    }
                    self.remember_pre_roll(window);
                    Ok(None)
                }
            }
            SegState::InSpeech => {
                self.events.push(SegmentEvent::Continued {
                    samples: window.clone(),
                });
                self.extend(window, decision.probability, speech);
                if self.silence_windows >= min_silence {
                    return Ok(self.close_segment(true));
                }
                if self.current.len() as u64 >= max_samples {
                    // Monólogo longo: corta e continua em um novo segmento, sem perder áudio.
                    let chunk = self.close_segment(false);
                    if let Some(chunk) = chunk {
                        self.events.push(SegmentEvent::Ended { chunk });
                    }
                    self.state = SegState::InSpeech;
                    self.current_start_sample = self.clock_samples;
                    self.emit_started();
                    return Ok(None);
                }
                Ok(None)
            }
        }
    }

    fn remember_pre_roll(&mut self, window: Vec<f32>) {
        if self.pre_roll_windows == 0 {
            return;
        }
        self.pre_roll.push_back(window);
        while self.pre_roll.len() > self.pre_roll_windows {
            self.pre_roll.pop_front();
        }
    }

    fn start_segment(&mut self, window_start: u64, window: Vec<f32>, probability: f32) {
        let pre: usize = self.pre_roll.iter().map(Vec::len).sum();
        self.current_start_sample = window_start - pre as u64;
        self.current.clear();
        for w in self.pre_roll.drain(..) {
            self.current.extend_from_slice(&w);
        }
        self.current.extend_from_slice(&window);
        self.speech_windows = 1;
        self.silence_windows = 0;
        self.max_probability = probability;
    }

    fn extend(&mut self, window: Vec<f32>, probability: f32, speech: bool) {
        self.current.extend_from_slice(&window);
        self.max_probability = self.max_probability.max(probability);
        if speech {
            self.speech_windows += 1;
            self.silence_windows = 0;
        } else {
            self.silence_windows += 1;
        }
    }

    fn reset_segment(&mut self) {
        self.state = SegState::Idle;
        self.current.clear();
        self.speech_windows = 0;
        self.silence_windows = 0;
        self.max_probability = 0.0;
    }

    /// Fecha o segmento atual. Com `trim_trailing_silence`, remove o hangover do fim, exceto
    /// um pedaço curto (igual ao pré-roll) para não cortar a última sílaba.
    fn close_segment(&mut self, trim_trailing_silence: bool) -> Option<VadSpeechChunk> {
        let w = self.config.window_samples;
        let mut samples = std::mem::take(&mut self.current);
        if trim_trailing_silence {
            let keep_tail = self.pre_roll_windows.min(self.silence_windows);
            let trim = (self.silence_windows - keep_tail) * w;
            samples.truncate(samples.len().saturating_sub(trim));
        }
        let chunk = self.make_chunk(samples);
        self.reset_segment();
        chunk
    }

    fn make_chunk(&self, samples: Vec<f32>) -> Option<VadSpeechChunk> {
        if samples.is_empty() {
            return None;
        }
        let rate = u64::from(self.config.sample_rate_hz);
        let start_ms = self.current_start_sample * 1000 / rate;
        let end_ms = (self.current_start_sample + samples.len() as u64) * 1000 / rate;
        Some(VadSpeechChunk {
            session_id: self.session_id,
            channel: self.channel,
            start_ms,
            end_ms,
            sample_rate_hz: self.config.sample_rate_hz,
            samples_16khz_mono: samples,
            max_speech_probability: self.max_probability,
        })
    }

    /// Como [`Self::flush`], mas como evento (`Ended`) para quem consome [`Self::push_events`].
    pub fn flush_events(&mut self) -> Vec<SegmentEvent> {
        self.flush()
            .map(|chunk| SegmentEvent::Ended { chunk })
            .into_iter()
            .collect()
    }

    /// Encerra a trilha: devolve a fala em andamento (se já confirmada) e reinicia o estado.
    pub fn flush(&mut self) -> Option<VadSpeechChunk> {
        let chunk = match self.state {
            SegState::InSpeech => self.close_segment(true),
            _ => {
                self.reset_segment();
                None
            }
        };
        self.pending.clear();
        self.pre_roll.clear();
        self.detector.reset();
        chunk
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    const RATE: usize = 16_000;

    fn tone(ms: usize, amplitude: f32) -> Vec<f32> {
        (0..RATE * ms / 1000)
            .map(|i| {
                (i as f32 * 2.0 * std::f32::consts::PI * 220.0 / RATE as f32).sin() * amplitude
            })
            .collect()
    }

    fn silence(ms: usize) -> Vec<f32> {
        // Ruído de fundo baixo e determinístico (~-70 dBFS), como num ambiente silencioso real.
        (0..RATE * ms / 1000)
            .map(|i| if i % 2 == 0 { 3e-4 } else { -3e-4 })
            .collect()
    }

    fn segmenter(config: VadConfig) -> SpeechSegmenter<EnergyVad> {
        SpeechSegmenter::new(
            EnergyVad::new(512),
            config,
            Uuid::nil(),
            AudioChannelSource::LocalMic,
        )
    }

    fn run(seg: &mut SpeechSegmenter<EnergyVad>, parts: &[Vec<f32>]) -> Vec<VadSpeechChunk> {
        let mut out = Vec::new();
        for p in parts {
            // Blocos de tamanho irregular, como os entregues pela ingestão.
            for block in p.chunks(733) {
                out.extend(seg.push(block).unwrap());
            }
        }
        out.extend(seg.flush());
        out
    }

    #[test]
    fn presets_follow_rfc_07() {
        let m = VadConfig::meeting_default();
        assert_eq!(
            (
                m.pre_roll_ms,
                m.min_speech_ms,
                m.min_silence_ms,
                m.max_segment_ms
            ),
            (300, 250, 700, 10_000)
        );
        let d = VadConfig::dictation_default();
        assert_eq!(
            (
                d.pre_roll_ms,
                d.min_speech_ms,
                d.min_silence_ms,
                d.max_segment_ms
            ),
            (250, 200, 550, 20_000)
        );
        assert_eq!(m.window_ms(), 32.0);
    }

    #[test]
    fn energy_vad_separates_speech_from_background() {
        let mut vad = EnergyVad::new(512);
        for w in silence(1_000).chunks(512).filter(|c| c.len() == 512) {
            assert!(!vad.process_frame(w).unwrap().is_speech);
        }
        let loud = tone(32, 0.3);
        assert!(vad.process_frame(&loud).unwrap().is_speech);
        assert!(matches!(
            vad.process_frame(&[0.0; 100]),
            Err(VadError::InvalidFrameLength { .. })
        ));
    }

    #[test]
    fn emits_one_segment_per_utterance_with_pre_roll_and_trimmed_tail() {
        let mut seg = segmenter(VadConfig::meeting_default());
        let chunks = run(
            &mut seg,
            &[
                silence(1_000),
                tone(1_500, 0.3),
                silence(1_500),
                tone(800, 0.3),
                silence(1_500),
            ],
        );

        assert_eq!(
            chunks.len(),
            2,
            "{:?}",
            chunks
                .iter()
                .map(|c| (c.start_ms, c.end_ms))
                .collect::<Vec<_>>()
        );
        let first = &chunks[0];
        // Fala começa em 1000 ms; o pré-roll (~300 ms) recua o início.
        assert!(
            (650..=1_000).contains(&first.start_ms),
            "start {}",
            first.start_ms
        );
        // Termina logo depois da fala (2500 ms) + cauda curta, não depois do hangover inteiro.
        assert!(
            (2_500..=2_900).contains(&first.end_ms),
            "end {}",
            first.end_ms
        );
        assert_eq!(
            first.samples_16khz_mono.len() as u64,
            (first.end_ms - first.start_ms) * 16
        );
        assert!(first.max_speech_probability > 0.9);

        let second = &chunks[1];
        assert!(
            (3_650..=4_000).contains(&second.start_ms),
            "start {}",
            second.start_ms
        );
    }

    #[test]
    fn short_clicks_are_discarded() {
        let mut seg = segmenter(VadConfig::meeting_default());
        // 96 ms de "clique" (< 250 ms de fala mínima).
        let chunks = run(&mut seg, &[silence(1_000), tone(96, 0.5), silence(1_500)]);
        assert!(chunks.is_empty());
    }

    #[test]
    fn short_pauses_stay_inside_the_segment() {
        let mut seg = segmenter(VadConfig::meeting_default());
        // Pausa de 400 ms (< 700 ms de hangover) entre duas frases.
        let chunks = run(
            &mut seg,
            &[
                silence(500),
                tone(1_000, 0.3),
                silence(400),
                tone(1_000, 0.3),
                silence(1_500),
            ],
        );
        assert_eq!(chunks.len(), 1);
    }

    #[test]
    fn long_monologue_is_split_at_max_segment_without_losing_audio() {
        let config = VadConfig {
            max_segment_ms: 2_000,
            ..VadConfig::meeting_default()
        };
        let mut seg = segmenter(config);
        let chunks = run(&mut seg, &[silence(500), tone(5_000, 0.3), silence(1_500)]);
        assert!(chunks.len() >= 3, "{}", chunks.len());
        // Segmentos consecutivos do mesmo monólogo são contíguos (sem buraco no meio).
        for pair in chunks.windows(2) {
            assert_eq!(pair[0].end_ms, pair[1].start_ms);
        }
        let total: usize = chunks.iter().map(|c| c.samples_16khz_mono.len()).sum();
        assert!(total >= RATE * 5, "toda a fala preservada: {total}");
    }

    fn events_of(seg: &mut SpeechSegmenter<EnergyVad>, parts: &[Vec<f32>]) -> Vec<SegmentEvent> {
        let mut out = Vec::new();
        for p in parts {
            for block in p.chunks(733) {
                out.extend(seg.push_events(block).unwrap());
            }
        }
        out.extend(seg.flush_events());
        out
    }

    #[test]
    fn events_stream_one_utterance_live() {
        let mut seg = segmenter(VadConfig::meeting_default());
        let events = events_of(
            &mut seg,
            &[silence(1_000), tone(1_500, 0.3), silence(1_500)],
        );

        let kinds: Vec<char> = events
            .iter()
            .map(|e| match e {
                SegmentEvent::Started { .. } => 'S',
                SegmentEvent::Continued { .. } => 'c',
                SegmentEvent::Ended { .. } => 'E',
            })
            .collect();
        let pattern: String = kinds.iter().collect();
        assert!(
            pattern.starts_with('S') && pattern.ends_with('E'),
            "{pattern}"
        );
        assert_eq!(kinds.iter().filter(|k| **k == 'S').count(), 1);
        assert_eq!(kinds.iter().filter(|k| **k == 'E').count(), 1);

        let SegmentEvent::Started { start_ms, samples } = &events[0] else {
            unreachable!()
        };
        assert!(
            (650..=1_000).contains(start_ms),
            "pré-roll no início: {start_ms}"
        );
        assert!(
            samples.len() >= 512 * 8,
            "pré-roll + janelas de confirmação já vêm no Started"
        );

        let streamed: usize = events
            .iter()
            .map(|e| match e {
                SegmentEvent::Started { samples, .. } | SegmentEvent::Continued { samples } => {
                    samples.len()
                }
                SegmentEvent::Ended { .. } => 0,
            })
            .sum();
        let SegmentEvent::Ended { chunk } = events.last().unwrap() else {
            unreachable!()
        };
        assert_eq!(chunk.start_ms, *start_ms);
        assert!(
            streamed >= chunk.samples_16khz_mono.len(),
            "o streaming cobre todo o áudio do segmento"
        );
    }

    #[test]
    fn events_split_long_monologue_into_back_to_back_utterances() {
        let config = VadConfig {
            max_segment_ms: 2_000,
            ..VadConfig::meeting_default()
        };
        let mut seg = segmenter(config);
        let events = events_of(&mut seg, &[silence(500), tone(5_000, 0.3), silence(1_500)]);
        let starts = events
            .iter()
            .filter(|e| matches!(e, SegmentEvent::Started { .. }))
            .count();
        let ends = events
            .iter()
            .filter(|e| matches!(e, SegmentEvent::Ended { .. }))
            .count();
        assert_eq!(starts, ends, "toda fala aberta é fechada");
        assert!(starts >= 3);
        // Nunca dois Started seguidos sem um Ended entre eles.
        let mut open = false;
        for e in &events {
            match e {
                SegmentEvent::Started { .. } => {
                    assert!(!open);
                    open = true;
                }
                SegmentEvent::Ended { .. } => {
                    assert!(open);
                    open = false;
                }
                SegmentEvent::Continued { .. } => assert!(open),
            }
        }
    }

    #[test]
    fn flush_returns_speech_in_progress() {
        let mut seg = segmenter(VadConfig::meeting_default());
        let mut chunks = Vec::new();
        for b in [silence(500), tone(1_000, 0.3)] {
            chunks.extend(seg.push(&b).unwrap());
        }
        assert!(chunks.is_empty());
        let last = seg.flush().expect("fala em andamento ao encerrar");
        assert!(last.end_ms >= 1_400);
        assert!(seg.flush().is_none());
    }

    // --- EnergyVad com som contínuo (T41) ---

    /// Ruído branco determinístico (xorshift) em -1..1.
    struct Noise(u32);

    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
        }
    }

    /// Ruído branco cujo RMS (dBFS) segue `level_db(t em segundos)`.
    fn noise_with_level(ms: usize, seed: u32, level_db: impl Fn(f32) -> f32) -> Vec<f32> {
        let mut noise = Noise(seed);
        (0..RATE * ms / 1000)
            .map(|i| {
                let rms = 10f32.powf(level_db(i as f32 / RATE as f32) / 20.0);
                // RMS do ruído uniforme em -1..1 é 1/sqrt(3).
                noise.next() * 3f32.sqrt() * rms
            })
            .collect()
    }

    /// Ventilador: ruído estacionário grave (passa-baixas de um polo, ~200 Hz), cujo nível por
    /// janela oscila mais que o do ruído branco.
    fn fan(ms: usize, level_db: f32) -> Vec<f32> {
        let mut noise = Noise(0x1234_5678);
        let mut y = 0.0f32;
        let mut out: Vec<f32> = (0..RATE * ms / 1000)
            .map(|_| {
                y += 0.075 * (noise.next() - y);
                y
            })
            .collect();
        let gain = 10f32.powf((level_db - EnergyVad::rms_db(&out)) / 20.0);
        out.iter_mut().for_each(|s| *s *= gain);
        out
    }

    /// Fala contínua em torno de `mean_db`: sílabas a 4 Hz (±`syllable_db`) sobre uma variação
    /// lenta de ±3 dB. Sem pausas.
    fn continuous_speech(ms: usize, mean_db: f32, syllable_db: f32) -> Vec<f32> {
        use std::f32::consts::TAU;
        noise_with_level(ms, 0x9E37_79B9, |t| {
            mean_db + syllable_db * (TAU * 4.0 * t).sin() + 3.0 * (TAU * 0.3 * t).sin()
        })
    }

    fn mix(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(x, y)| x + y).collect()
    }

    /// Fração de janelas com fala em cada bloco de `block_ms`.
    fn speech_ratio(vad: &mut EnergyVad, samples: &[f32], block_ms: usize) -> Vec<f32> {
        let decisions: Vec<bool> = samples
            .as_chunks::<512>()
            .0
            .iter()
            .map(|w| vad.process_frame(w).unwrap().is_speech)
            .collect();
        decisions
            .chunks_exact(block_ms / 32)
            .map(|b| b.iter().filter(|s| **s).count() as f32 / b.len() as f32)
            .collect()
    }

    #[test]
    fn continuous_speech_stays_detected_for_a_minute() {
        // 3 dB: fala quase plana (AGC forte); 8 dB: vales perto de -39 dB.
        for syllable_db in [3.0, 5.0, 8.0] {
            let speech = continuous_speech(60_000, -28.0, syllable_db);
            let quietest = speech
                .as_chunks::<512>()
                .0
                .iter()
                .map(|w| EnergyVad::rms_db(w))
                .fold(f32::INFINITY, f32::min);
            assert!(quietest > -43.0, "sem pausas: {quietest}");

            let ratios = speech_ratio(&mut EnergyVad::new(512), &speech, 5_000);
            assert!(
                ratios.iter().all(|r| *r >= 0.9),
                "±{syllable_db} dB: {ratios:?}"
            );
        }
    }

    #[test]
    fn continuous_speech_is_fully_covered_by_segments() {
        let mut seg = segmenter(VadConfig::meeting_default());
        let chunks = run(
            &mut seg,
            &[silence(1_000), continuous_speech(60_000, -28.0, 3.0)],
        );
        let covered: u64 = chunks.iter().map(|c| c.end_ms - c.start_ms).sum();
        assert!(covered >= 59_500, "coberto: {covered} ms");
    }

    #[test]
    fn continuous_speech_recovers_after_a_loud_stationary_sound() {
        // O piso aprende o som estacionário no nível da fala; a fala o traz de volta em até
        // 8 s, sem precisar de pausa.
        for syllable_db in [3.0, 8.0] {
            let mut seg = segmenter(VadConfig::meeting_default());
            for block in fan(30_000, -28.0).chunks(733) {
                seg.push(block).unwrap();
            }
            let chunks = run(&mut seg, &[continuous_speech(30_000, -28.0, syllable_db)]);
            let covered: u64 = chunks
                .iter()
                .map(|c| c.end_ms - c.start_ms.max(30_000).min(c.end_ms))
                .sum();
            assert!(covered >= 22_000, "±{syllable_db} dB: {covered} ms");
        }
    }

    #[test]
    fn stationary_noise_stops_being_speech_and_speech_above_it_is_detected() {
        let white = noise_with_level(30_000, 7, |_| -45.0);
        for noise in [white, fan(30_000, -45.0)] {
            // Do zero e depois de silêncio digital, que não pode afundar o piso.
            for lead_in_ms in [0, 10_000] {
                let mut vad = EnergyVad::new(512);
                speech_ratio(&mut vad, &vec![0.0; 16 * lead_in_ms], 5_000);

                let ratios = speech_ratio(&mut vad, &noise, 1_000);
                assert!(ratios[0] > 0.5, "antes de adaptar: {ratios:?}");
                assert!(
                    ratios[10..].iter().all(|r| *r <= 0.05),
                    "depois de adaptar: {ratios:?}"
                );

                // Fala com média 15 dB acima do ruído, por 20 s, sobre o próprio ruído.
                let speech = mix(&continuous_speech(20_000, -30.0, 3.0), &noise);
                let ratios = speech_ratio(&mut vad, &speech, 5_000);
                assert!(ratios.iter().all(|r| *r >= 0.9), "fala: {ratios:?}");

                // A fala não desfaz a adaptação ao ruído.
                let ratios = speech_ratio(&mut vad, &noise, 1_000);
                assert!(ratios.iter().all(|r| *r <= 0.05), "ruído: {ratios:?}");
            }
        }
    }

    #[test]
    fn digital_silence_is_never_speech_and_speech_after_it_is_detected_fast() {
        let mut vad = EnergyVad::new(512);
        speech_ratio(&mut vad, &continuous_speech(10_000, -28.0, 5.0), 5_000);
        for _ in 0..3 {
            let ratios = speech_ratio(&mut vad, &vec![0.0; RATE * 10], 1_000);
            assert!(ratios.iter().all(|r| *r == 0.0), "{ratios:?}");

            let onset = continuous_speech(2_000, -28.0, 5.0)
                .as_chunks::<512>()
                .0
                .iter()
                .position(|w| vad.process_frame(w).unwrap().is_speech)
                .expect("fala detectada");
            assert!((onset + 1) * 32 <= 200, "janela {onset}");
        }
    }
}
