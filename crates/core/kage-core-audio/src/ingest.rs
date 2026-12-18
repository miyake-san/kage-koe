//! `AudioIngestWorker`: o consumidor (não-RT) dos anéis SPSC.
//!
//! Para cada pacote: watchdog TCC → downmix mono → reamostragem para o disco (taxa nativa,
//! 48 kHz) e para a análise (16 kHz mono por canal físico). A cada volta do laço, nesta ordem:
//!
//! 1. **Disco primeiro (anti-perda, AGENTS.md §3):** o áudio de disco de todos os pacotes lidos
//!    vai para o `WavPartRecorder` (`audio.wav.part`): direto no mono; pelo `DualTrackAligner`
//!    (`[mic, sistema]`) no estéreo. O gravador é chamado em **toda** volta do laço, inclusive
//!    nas ociosas (com um bloco vazio), para que o flush em até 1 s e o fsync em até 5 s
//!    aconteçam também quando as trilhas param de entregar pacotes.
//! 2. **Depois a análise:** o áudio de análise fica numa fila por trilha e só **entra no canal
//!    da análise** até a posição (no tempo da própria trilha) que o gravador já recebeu.
//!    - No mono, a regra é estrita: nada entra no canal antes de o bloco ter passado por
//!      `write_interleaved`.
//!    - No estéreo, a trilha que está à frente espera o alinhador. A espera é limitada em
//!      **tempo de áudio**: cerca de `max_track_lead_ms` (500 ms) mais um bloco do reamostrador
//!      quando a outra trilha (por exemplo, o tap do sistema) não entrega pacotes; o alinhador
//!      completa com silêncio a trilha atrasada além disso.
//!    - No fim da sessão, o resto da fila sai depois do `finish()` do gravador.
//!
//! **Análise num thread próprio (RFC 01 §3.3.1, "MPSC VAD bounded"):** o [`AnalysisSink`] roda
//! no thread `kage-audio-analysis`, alimentado por um canal **limitado**. O laço de ingestão só
//! escreve no disco e envia com `try_send`; ele nunca espera o sink. A fila tem dois tetos:
//! [`IngestConfig::analysis_queue_ms`] de áudio por trilha (padrão 5 s) e
//! `ANALYSIS_QUEUE_MAX_BLOCKS` mensagens. Com a fila cheia, descarta-se o bloco **novo de
//! análise** (contado em [`IngestReport::analysis_dropped_ms`]), nunca áudio do disco. O sink
//! enxerga o descarte como um salto no `stream_ms`.
//!
//! **Fim da sessão:** depois do `finish()` do gravador, o resto da análise entra no canal (aqui
//! o envio pode esperar, porque a gravação acabou) e o sink recebe a fila até
//! [`IngestConfig::analysis_drain_timeout`] (padrão 5 s). Passado o prazo, o que sobrou é
//! descartado e contado; se o thread de análise ainda estiver preso no sink, ele é abandonado
//! (fica rodando sozinho até terminar) e o motivo vai em [`IngestReport::analysis_disabled`].
//!
//! **Pânico isolado:** cada chamada ao sink (`on_audio` e o `Drop`) roda sob `catch_unwind`,
//! dentro do thread de análise. Um pânico desliga a análise pelo resto da sessão (o thread de
//! análise descarta a fila e termina sozinho), publica [`CoreEvent::AudioAnalysisDisabled`]
//! (quando há bus) e fica em [`IngestReport::analysis_disabled`]; a gravação segue até o fim.
//! O `Drop` do sink (que pode fazer flush, ou travar) também roda só no thread de análise,
//! nunca no thread de gravação.
//!
//! Limites do `catch_unwind`: ele não segura o que não é um pânico com unwind, e nesses casos o
//! processo inteiro cai (o `.wav.part` fica recuperável pelo `doctor`):
//! - abort, segfault ou erro dentro de código FFI (C/Swift/ONNX) chamado pelo sink;
//! - pânico durante outro pânico (pânico duplo), que aborta;
//! - falta de memória (OOM) e estouro de pilha;
//! - um perfil futuro com `panic = "abort"`, que desliga o unwind.

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kage_core_bus::{AudioChannelSource, CaptureMode, CoreEvent, EventBus, SessionId};

use crate::dsp::{downmix_to_mono, DualTrackAligner, StreamResampler};
use crate::recorder::{RecorderTiming, RecordingSummary, WavPartRecorder};
use crate::ring::{PcmConsumer, PcmPacket};
use crate::watchdog::{silence_message, TccSilenceWatchdog};
use crate::AudioError;

/// Recebe áudio mono na taxa de análise, em ordem, por canal físico.
///
/// O bloco recebido já foi entregue ao gravador em disco. O sink roda num thread próprio
/// (`kage-audio-analysis`): pode ser lento sem atrasar a gravação, mas o que não couber na fila
/// é descartado (salto no `stream_ms`). Um pânico aqui (ou no `Drop`) desliga a análise da
/// sessão, sem parar a gravação.
pub trait AnalysisSink: Send {
    /// `stream_ms` = posição do primeiro sample deste bloco desde o início da trilha.
    fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], stream_ms: u64);
}

/// Sink que descarta o áudio de análise (gravação pura).
pub struct NullAnalysisSink;

impl AnalysisSink for NullAnalysisSink {
    fn on_audio(&mut self, _: AudioChannelSource, _: &[f32], _: u64) {}
}

#[derive(Debug, Clone)]
pub struct IngestConfig {
    pub session_id: SessionId,
    pub session_dir: PathBuf,
    pub mode: CaptureMode,
    /// Taxa do arquivo em disco (cada trilha é reamostrada para ela se necessário).
    pub disk_sample_rate_hz: u32,
    /// Taxa entregue ao [`AnalysisSink`] (VAD/STT).
    pub analysis_sample_rate_hz: u32,
    pub silence_watchdog_ms: u64,
    /// Diferença máxima entre as trilhas no alinhador estéreo; é também o teto da espera extra
    /// da análise da trilha que está à frente.
    pub max_track_lead_ms: u64,
    pub poll_interval: Duration,
    pub recorder_timing: RecorderTiming,
    /// Teto da fila do thread de análise, em ms de áudio **por trilha**. Acima disso, o bloco
    /// novo de análise é descartado (o disco não perde nada).
    pub analysis_queue_ms: u64,
    /// Prazo, contado do fim da gravação, para o sink esvaziar a fila e terminar.
    pub analysis_drain_timeout: Duration,
}

impl IngestConfig {
    pub fn new(session_id: SessionId, session_dir: PathBuf, mode: CaptureMode) -> Self {
        Self {
            session_id,
            session_dir,
            mode,
            disk_sample_rate_hz: 48_000,
            analysis_sample_rate_hz: 16_000,
            silence_watchdog_ms: 2_000,
            max_track_lead_ms: 500,
            poll_interval: Duration::from_millis(5),
            recorder_timing: RecorderTiming::default(),
            analysis_queue_ms: 5_000,
            analysis_drain_timeout: Duration::from_secs(5),
        }
    }
}

/// Anéis de entrada. Em `MeetingDualTrack` com as duas trilhas, o disco fica estéreo `[mic, sistema]`.
#[derive(Default)]
pub struct IngestInputs {
    pub mic: Option<PcmConsumer>,
    pub system: Option<PcmConsumer>,
}

/// Latência extra da análise (relógio de parede, do bloco pronto até o sink começar a recebê-lo):
/// a espera pelo disco mais o tempo na fila do thread de análise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnalysisDelay {
    /// Frames de análise entregues ao sink (somados entre trilhas; sem os descartados).
    pub delivered_frames: u64,
    /// Maior espera de um frame, em µs.
    pub max_hold_us: u64,
    /// Espera média por frame, em µs.
    pub mean_hold_us: u64,
}

#[derive(Debug, Clone)]
pub struct IngestReport {
    pub recording: RecordingSummary,
    pub mic_frames_received: u64,
    pub system_frames_received: u64,
    /// Frames perdidos por backpressure no anel (thread RT nunca bloqueia).
    pub dropped_frames: u64,
    /// Frames de silêncio inseridos para alinhar trilhas com relógios independentes.
    pub padded_frames: u64,
    /// Silêncio inserido (ms, somado entre trilhas) onde um stream parou e voltou.
    pub gap_filled_ms: u64,
    pub silence_alerts: Vec<AudioChannelSource>,
    /// `Some(motivo)` quando o sink entrou em pânico: em `on_audio` (a análise foi desligada no
    /// meio da sessão) **ou só no `Drop` final**, depois do fim da gravação (aí a análise rodou
    /// a sessão inteira, mas o flush final do sink pode ter se perdido). Também quando o thread
    /// de análise não terminou dentro de [`IngestConfig::analysis_drain_timeout`].
    pub analysis_disabled: Option<String>,
    /// Espera extra da análise: regra "disco primeiro" mais a fila do thread de análise.
    pub analysis_delay: AnalysisDelay,
    /// Análise descartada, em ms de áudio somados entre trilhas: fila cheia durante a sessão
    /// (sink lento) ou prazo do fim estourado. Só a análise; o arquivo em disco fica completo.
    pub analysis_dropped_ms: u64,
}

pub struct AudioIngestWorker {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Result<IngestReport, AudioError>>,
}

impl AudioIngestWorker {
    /// Cria `audio.wav.part` imediatamente (antes de qualquer áudio) e inicia os threads de
    /// ingestão e de análise.
    pub fn spawn(
        config: IngestConfig,
        inputs: IngestInputs,
        sink: Box<dyn AnalysisSink>,
        bus: Option<EventBus>,
    ) -> Result<Self, AudioError> {
        let mut tracks: Vec<Track> = Vec::new();
        if let Some(c) = inputs.mic {
            tracks.push(Track::new(AudioChannelSource::LocalMic, c, &config));
        }
        if let Some(c) = inputs.system {
            tracks.push(Track::new(AudioChannelSource::SystemAudio, c, &config));
        }
        if tracks.is_empty() {
            return Err(AudioError::DeviceUnavailable(
                "nenhuma trilha de entrada configurada".into(),
            ));
        }
        let stereo = tracks.len() == 2;
        let recorder = WavPartRecorder::create(
            &config.session_dir,
            config.disk_sample_rate_hz,
            if stereo { 2 } else { 1 },
            config.recorder_timing,
        )?;
        let analysis = Analysis::spawn(sink, &config, tracks.len(), bus.clone())?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("kage-audio-ingest".into())
            .spawn(move || run(config, tracks, recorder, analysis, bus, stop_flag))?;
        Ok(Self { stop, handle })
    }

    /// Sinaliza parada, drena o que restou nos anéis e finaliza `audio.wav`.
    /// Pare o backend de captura **antes**, para que os anéis já estejam completos.
    pub fn stop(self) -> Result<IngestReport, AudioError> {
        self.stop.store(true, Ordering::Release);
        self.handle.join().map_err(|_| {
            AudioError::PermissionOrSilence("thread de ingestão entrou em pânico".into())
        })?
    }
}

struct Track {
    channel: AudioChannelSource,
    consumer: PcmConsumer,
    watchdog: TccSilenceWatchdog,
    to_disk: StreamResampler,
    to_analysis: StreamResampler,
    disk_hz: u32,
    analysis_hz: u32,
    /// Frames de análise já entregues ao sink (base do `stream_ms`).
    analysis_delivered: u64,
    mono: Vec<f32>,
    disk_out: Vec<f32>,
    analysis_out: Vec<f32>,
    /// Análise pronta, esperando o disco alcançá-la.
    analysis_pending: Vec<f32>,
    /// `(primeiro frame, quando ficou pronto)` de cada trecho de `analysis_pending`, em ordem.
    pending_marks: VecDeque<(u64, Instant)>,
    /// Relógio do host (ns) esperado para o próximo pacote; detecta streams que pararam e voltaram.
    next_host_ns: Option<u64>,
    gap_filled_ms: u64,
}

/// Saltos no relógio do host acima disso viram silêncio (jitter normal de callback fica abaixo).
const GAP_FILL_THRESHOLD_NS: u64 = 100_000_000;
/// Saltos absurdos (relógio inválido, suspensão longa) não são preenchidos.
const GAP_FILL_MAX_NS: u64 = 30 * 60 * 1_000_000_000;

impl Track {
    fn new(channel: AudioChannelSource, consumer: PcmConsumer, cfg: &IngestConfig) -> Self {
        Self {
            channel,
            consumer,
            watchdog: TccSilenceWatchdog::new(cfg.silence_watchdog_ms),
            to_disk: StreamResampler::new(cfg.disk_sample_rate_hz, cfg.disk_sample_rate_hz),
            to_analysis: StreamResampler::new(cfg.disk_sample_rate_hz, cfg.analysis_sample_rate_hz),
            disk_hz: cfg.disk_sample_rate_hz,
            analysis_hz: cfg.analysis_sample_rate_hz,
            analysis_delivered: 0,
            mono: Vec::with_capacity(4096),
            disk_out: Vec::with_capacity(8192),
            analysis_out: Vec::with_capacity(4096),
            analysis_pending: Vec::with_capacity(16_384),
            pending_marks: VecDeque::new(),
            next_host_ns: None,
            gap_filled_ms: 0,
        }
    }

    /// Se o stream ficou parado (callbacks pararam e voltaram), insere o silêncio equivalente para
    /// manter a trilha fiel ao relógio de parede (os timestamps da transcrição dependem disso).
    fn fill_gap_before(&mut self, pkt: &PcmPacket) {
        let rate = u64::from(pkt.sample_rate_hz.max(1));
        if let Some(expected) = self.next_host_ns {
            let gap_ns = pkt.host_time_ns.saturating_sub(expected);
            if (GAP_FILL_THRESHOLD_NS..=GAP_FILL_MAX_NS).contains(&gap_ns) {
                let gap_frames = (gap_ns * rate / 1_000_000_000) as usize;
                self.mono.clear();
                self.mono.resize(gap_frames, 0.0);
                self.to_disk.process(&self.mono, &mut self.disk_out);
                self.to_analysis.process(&self.mono, &mut self.analysis_out);
                self.gap_filled_ms += gap_ns / 1_000_000;
            }
        }
        let duration_ns = pkt.frames() as u64 * 1_000_000_000 / rate;
        self.next_host_ns = Some(pkt.host_time_ns.saturating_add(duration_ns));
    }

    /// Processa um pacote; deixa a saída em `disk_out` / `analysis_out`.
    fn process(&mut self, pkt: &PcmPacket) -> Option<u64> {
        let alert = self
            .watchdog
            .feed(pkt.samples(), pkt.sample_rate_hz, pkt.channels)
            .map(|a| a.elapsed_ms);
        if pkt.sample_rate_hz != self.to_disk.from_hz() {
            // Troca de dispositivo/taxa: esvazia os reamostradores antigos e recria com a taxa nova.
            self.to_disk.flush(&mut self.disk_out);
            self.to_analysis.flush(&mut self.analysis_out);
            self.to_disk = StreamResampler::new(pkt.sample_rate_hz, self.disk_hz);
            self.to_analysis = StreamResampler::new(pkt.sample_rate_hz, self.analysis_hz);
        }
        self.fill_gap_before(pkt);
        self.mono.clear();
        downmix_to_mono(pkt.samples(), pkt.channels, &mut self.mono);
        self.to_disk.process(&self.mono, &mut self.disk_out);
        self.to_analysis.process(&self.mono, &mut self.analysis_out);
        alert
    }

    fn flush(&mut self) {
        self.to_disk.flush(&mut self.disk_out);
        self.to_analysis.flush(&mut self.analysis_out);
    }

    /// Move `analysis_out` para a fila de espera (ou descarta, com a análise desligada).
    fn stage_analysis(&mut self, enabled: bool, now: Instant) {
        if !enabled {
            self.discard_analysis();
            return;
        }
        if self.analysis_out.is_empty() {
            return;
        }
        self.pending_marks
            .push_back((self.analysis_produced(), now));
        self.analysis_pending.extend_from_slice(&self.analysis_out);
        self.analysis_out.clear();
    }

    fn discard_analysis(&mut self) {
        self.analysis_out.clear();
        self.analysis_pending.clear();
        self.pending_marks.clear();
    }

    /// Frames de análise produzidos até agora (entregues + na fila).
    fn analysis_produced(&self) -> u64 {
        self.analysis_delivered + self.analysis_pending.len() as u64
    }

    /// Até que frame de análise o disco já cobre, dado quantos frames reais desta trilha o
    /// gravador recebeu (as duas posições no tempo da própria trilha).
    fn analysis_covered_by_disk(&self, disk_frames: u64) -> u64 {
        disk_frames * u64::from(self.analysis_hz) / u64::from(self.disk_hz.max(1))
    }

    /// Retira da fila os frames até `target` (já entregues ao sink) e contabiliza a espera.
    fn consume_pending(&mut self, target: u64, now: Instant, delay: &mut DelayStats) {
        let produced = self.analysis_produced();
        let mut pos = self.analysis_delivered;
        while pos < target {
            let Some(&(_, ready_at)) = self.pending_marks.front() else {
                break;
            };
            let end = self.pending_marks.get(1).map_or(produced, |m| m.0);
            let stop = end.min(target);
            delay.record(stop - pos, now.saturating_duration_since(ready_at));
            if stop == end {
                self.pending_marks.pop_front();
            } else if let Some(front) = self.pending_marks.front_mut() {
                front.0 = stop;
            }
            pos = stop;
        }
        let n = (target - self.analysis_delivered) as usize;
        self.analysis_pending.drain(..n);
        self.analysis_delivered = target;
    }
}

/// Caminho do disco. No estéreo, espelha as filas do [`DualTrackAligner`] para saber quantos
/// frames **reais** de cada trilha (sem o silêncio de alinhamento) já foram ao gravador.
struct DiskPath {
    stereo: bool,
    aligner: DualTrackAligner,
    /// Frames intercalados prontos para o `write_interleaved`.
    staged: Vec<f32>,
    /// Por trilha: frames reais empurrados para o caminho do disco.
    pushed: [u64; 2],
    /// Por trilha: frames na fila do alinhador (reais ou silêncio de alinhamento).
    queued: [u64; 2],
    /// Por trilha: frames reais já entregues ao gravador.
    written: [u64; 2],
}

impl DiskPath {
    fn new(stereo: bool, max_lead_frames: usize) -> Self {
        Self {
            stereo,
            aligner: DualTrackAligner::new(max_lead_frames),
            staged: Vec::with_capacity(16_384),
            pushed: [0; 2],
            queued: [0; 2],
            written: [0; 2],
        }
    }

    /// Recebe a saída de disco da trilha `idx` (0 = mic, 1 = sistema no estéreo) e a esvazia.
    fn push(&mut self, idx: usize, disk_out: &mut Vec<f32>) {
        if disk_out.is_empty() {
            return;
        }
        let n = disk_out.len() as u64;
        self.pushed[idx] += n;
        if !self.stereo {
            self.staged.extend_from_slice(disk_out);
        } else {
            self.queued[idx] += n;
            if idx == 0 {
                self.aligner.push_mic(disk_out);
            } else {
                self.aligner.push_system(disk_out);
            }
        }
        disk_out.clear();
    }

    /// No estéreo, tira do alinhador os frames prontos (`finish`: completa a trilha menor).
    fn drain(&mut self, finish: bool) {
        if !self.stereo {
            return;
        }
        // Mesma escolha do `DualTrackAligner::drain_into`: o silêncio vai para a trilha menor.
        let lagging = if self.queued[0] < self.queued[1] {
            0
        } else {
            1
        };
        let padded_before = self.aligner.padded_frames();
        let staged_before = self.staged.len();
        self.aligner.drain_into(&mut self.staged, finish);
        self.queued[lagging] += self.aligner.padded_frames() - padded_before;
        let drained = ((self.staged.len() - staged_before) / 2) as u64;
        for q in &mut self.queued {
            *q = q.saturating_sub(drained);
        }
    }

    /// Entrega ao gravador o que está pronto. Só depois disto a análise pode avançar.
    ///
    /// Chamado em toda volta, mesmo sem frames: o `write_interleaved` vazio não grava amostras,
    /// mas roda os prazos de flush (1 s) e fsync (5 s) do gravador com as trilhas paradas.
    fn write(&mut self, recorder: &mut WavPartRecorder) -> Result<(), AudioError> {
        recorder.write_interleaved(&self.staged)?;
        self.staged.clear();
        // O silêncio de alinhamento sai sempre junto com a fila da trilha menor; então o que
        // ainda está na fila é real, e `pushed − queued` é exato (e nunca otimista).
        for idx in 0..2 {
            self.written[idx] = self.pushed[idx].saturating_sub(self.queued[idx]);
        }
        Ok(())
    }

    fn written(&self, idx: usize) -> u64 {
        self.written[idx]
    }

    fn padded_frames(&self) -> u64 {
        self.aligner.padded_frames()
    }
}

#[derive(Default)]
struct DelayStats {
    frames: u64,
    weighted_us: u128,
    max_us: u64,
}

impl DelayStats {
    fn record(&mut self, frames: u64, hold: Duration) {
        let us = duration_us(hold);
        self.frames += frames;
        self.weighted_us += u128::from(frames) * u128::from(us);
        self.max_us = self.max_us.max(us);
    }

    /// Soma um bloco que chegou ao sink: a espera pelo disco (já medida por frame no laço de
    /// ingestão) mais o tempo que o bloco inteiro passou na fila.
    fn record_block(&mut self, block: &AnalysisBlock, queued: Duration) {
        let frames = block.samples.len() as u64;
        let queued_us = duration_us(queued);
        self.frames += frames;
        self.weighted_us += block.held.weighted_us + u128::from(frames) * u128::from(queued_us);
        self.max_us = self.max_us.max(block.held.max_us.saturating_add(queued_us));
    }

    fn summary(&self) -> AnalysisDelay {
        AnalysisDelay {
            delivered_frames: self.frames,
            max_hold_us: self.max_us,
            mean_hold_us: self
                .weighted_us
                .checked_div(u128::from(self.frames))
                .map_or(0, |m| u64::try_from(m).unwrap_or(u64::MAX)),
        }
    }
}

fn duration_us(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// Teto de mensagens no canal da análise. A fila é limitada de fato pelo tempo de áudio
/// ([`IngestConfig::analysis_queue_ms`]); este teto só segura blocos minúsculos (em tempo real,
/// ~400 blocos/s com as duas trilhas, então 5 s cabem com folga).
const ANALYSIS_QUEUE_MAX_BLOCKS: usize = 4_096;

/// Um bloco de análise a caminho do sink (já entregue ao gravador).
struct AnalysisBlock {
    channel: AudioChannelSource,
    samples: Vec<f32>,
    stream_ms: u64,
    /// Espera pelo disco de cada frame do bloco, até o envio.
    held: DelayStats,
    sent_at: Instant,
}

/// Estado da análise visto pelos dois threads. O laço de ingestão só toca os atômicos durante a
/// gravação; o `Mutex` é do thread de análise (uma trava curta por bloco) e do fechamento.
struct AnalysisShared {
    /// Frames enviados e ainda não tirados da fila pelo thread de análise.
    queued_frames: AtomicU64,
    /// O sink entrou em pânico: o laço para de enviar.
    dead: AtomicBool,
    state: Mutex<AnalysisState>,
    session_id: SessionId,
    bus: Option<EventBus>,
}

#[derive(Default)]
struct AnalysisState {
    disabled: Option<String>,
    delay: DelayStats,
    /// Frames que o thread de análise descartou (prazo do fim estourado).
    dropped_frames: u64,
    /// Fim do prazo para esvaziar a fila (definido no fim da gravação).
    drain_deadline: Option<Instant>,
}

impl AnalysisShared {
    fn state(&self) -> MutexGuard<'_, AnalysisState> {
        // O sink nunca roda com a trava pega, então ela não fica envenenada; se ficar, o estado
        // (contadores) continua utilizável.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Desliga a análise e avisa uma vez. Um segundo motivo só completa o primeiro.
    fn disable(&self, reason: String) {
        let publish = {
            let mut state = self.state();
            match state.disabled.as_mut() {
                Some(first) => {
                    first.push_str("; ");
                    first.push_str(&reason);
                    false
                }
                None => {
                    state.disabled = Some(reason.clone());
                    true
                }
            }
        };
        if publish {
            if let Some(bus) = &self.bus {
                bus.publish(CoreEvent::AudioAnalysisDisabled {
                    session_id: self.session_id,
                    reason,
                });
            }
        }
    }
}

/// Lado da ingestão do thread de análise: envia sem esperar e descarta quando a fila enche.
struct Analysis {
    /// `None` depois do fechamento ou quando o thread de análise já saiu.
    tx: Option<SyncSender<AnalysisBlock>>,
    shared: Arc<AnalysisShared>,
    handle: Option<JoinHandle<()>>,
    /// Nunca recebe nada: fica desconectado quando o thread de análise termina.
    done: Receiver<()>,
    /// Teto da fila em frames de análise (somados entre trilhas).
    budget_frames: u64,
    /// Frames que a ingestão descartou (fila cheia).
    dropped_frames: u64,
    analysis_hz: u32,
    drain_timeout: Duration,
}

/// Resumo da análise para o [`IngestReport`].
struct AnalysisSummary {
    disabled: Option<String>,
    delay: AnalysisDelay,
    dropped_ms: u64,
}

impl Analysis {
    fn spawn(
        sink: Box<dyn AnalysisSink>,
        config: &IngestConfig,
        tracks: usize,
        bus: Option<EventBus>,
    ) -> Result<Self, AudioError> {
        let shared = Arc::new(AnalysisShared {
            queued_frames: AtomicU64::new(0),
            dead: AtomicBool::new(false),
            state: Mutex::new(AnalysisState::default()),
            session_id: config.session_id,
            bus,
        });
        let (tx, rx) = mpsc::sync_channel(ANALYSIS_QUEUE_MAX_BLOCKS);
        let (done_tx, done) = mpsc::channel::<()>();
        let thread_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("kage-audio-analysis".into())
            .spawn(move || analysis_thread(sink, rx, &thread_shared, done_tx))?;
        let per_track = config.analysis_queue_ms * u64::from(config.analysis_sample_rate_hz) / 1000;
        Ok(Self {
            tx: Some(tx),
            shared,
            handle: Some(handle),
            done,
            budget_frames: per_track * tracks as u64,
            dropped_frames: 0,
            analysis_hz: config.analysis_sample_rate_hz,
            drain_timeout: config.analysis_drain_timeout,
        })
    }

    fn enabled(&self) -> bool {
        self.tx.is_some() && !self.shared.dead.load(Ordering::Acquire)
    }

    /// Envia a análise de `track` até onde o disco cobre (`disk_frames` = frames reais da trilha
    /// já no gravador), ou tudo (`None`, quando o disco já terminou).
    ///
    /// Com `wait_until = None` (durante a gravação) o envio nunca espera: fila cheia descarta o
    /// bloco. Com um prazo (fim da sessão, gravação já fechada) espera vaga até ele.
    fn deliver(
        &mut self,
        track: &mut Track,
        disk_frames: Option<u64>,
        wait_until: Option<Instant>,
    ) {
        if !self.enabled() {
            track.discard_analysis();
            return;
        }
        let produced = track.analysis_produced();
        let target = disk_frames.map_or(produced, |d| {
            produced.min(track.analysis_covered_by_disk(d))
        });
        if target <= track.analysis_delivered {
            return;
        }
        let n = (target - track.analysis_delivered) as usize;
        let stream_ms = track.analysis_delivered * 1000 / u64::from(track.analysis_hz.max(1));
        let now = Instant::now();
        let samples = track.analysis_pending[..n].to_vec();
        let mut held = DelayStats::default();
        track.consume_pending(target, now, &mut held);
        self.send(
            AnalysisBlock {
                channel: track.channel,
                samples,
                stream_ms,
                held,
                sent_at: now,
            },
            wait_until,
        );
    }

    fn send(&mut self, mut block: AnalysisBlock, wait_until: Option<Instant>) {
        let n = block.samples.len() as u64;
        loop {
            let Some(tx) = self.tx.as_ref() else {
                return;
            };
            let queued = self.shared.queued_frames.load(Ordering::Acquire);
            // Um bloco maior que o teto inteiro ainda passa com a fila vazia.
            if queued == 0 || queued + n <= self.budget_frames {
                // Conta antes de enviar: o thread de análise desconta ao receber.
                self.shared.queued_frames.fetch_add(n, Ordering::AcqRel);
                match tx.try_send(block) {
                    Ok(()) => return,
                    Err(TrySendError::Full(b)) => {
                        self.shared.queued_frames.fetch_sub(n, Ordering::AcqRel);
                        block = b;
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        // O thread de análise saiu (pânico): análise desligada.
                        self.shared.queued_frames.fetch_sub(n, Ordering::AcqRel);
                        self.tx = None;
                        return;
                    }
                }
            }
            match wait_until {
                Some(deadline) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                _ => {
                    self.dropped_frames += n;
                    return;
                }
            }
        }
    }

    /// Começa o prazo do fim da sessão (gravação já finalizada) e o devolve.
    fn start_drain(&self) -> Instant {
        let deadline = Instant::now() + self.drain_timeout;
        self.shared.state().drain_deadline = Some(deadline);
        deadline
    }

    /// Fecha o canal e espera o thread de análise até `deadline`. Se ele não terminar, fica
    /// abandonado (continua sozinho até sair do sink); o que estava na fila conta como descartado.
    fn close(mut self, deadline: Instant) -> AnalysisSummary {
        drop(self.tx.take());
        let wait = deadline.saturating_duration_since(Instant::now());
        let finished = !matches!(self.done.recv_timeout(wait), Err(RecvTimeoutError::Timeout));
        let mut stranded = 0;
        if finished {
            if let Some(handle) = self.handle.take() {
                if handle.join().is_err() {
                    self.shared
                        .disable("o thread de análise caiu fora do catch_unwind".into());
                }
            }
        } else {
            stranded = self.shared.queued_frames.load(Ordering::Acquire);
            self.shared.disable(format!(
                "a análise não terminou em {} ms depois do fim da gravação (sink lento ou \
                 travado); o thread de análise foi abandonado",
                self.drain_timeout.as_millis()
            ));
        }
        let state = self.shared.state();
        let dropped = self.dropped_frames + state.dropped_frames + stranded;
        AnalysisSummary {
            disabled: state.disabled.clone(),
            delay: state.delay.summary(),
            dropped_ms: dropped * 1000 / u64::from(self.analysis_hz.max(1)),
        }
    }
}

/// O thread de análise: entrega a fila ao sink, sob `catch_unwind`, e descarta o sink no fim.
/// O `Drop` do sink roda sempre aqui, nunca no thread de gravação.
fn analysis_thread(
    sink: Box<dyn AnalysisSink>,
    rx: Receiver<AnalysisBlock>,
    shared: &AnalysisShared,
    done: mpsc::Sender<()>,
) {
    // Descartado ao sair (inclusive por unwind): o `close()` vê o canal desconectado.
    let _done = done;
    let mut sink = sink;
    let mut rx = Some(rx);
    while let Some(block) = rx.as_ref().and_then(|r| r.recv().ok()) {
        let n = block.samples.len() as u64;
        let now = Instant::now();
        {
            let mut state = shared.state();
            shared.queued_frames.fetch_sub(n, Ordering::AcqRel);
            if state.drain_deadline.is_some_and(|d| now >= d) {
                state.dropped_frames += n;
                continue;
            }
            state
                .delay
                .record_block(&block, now.saturating_duration_since(block.sent_at));
        }
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            sink.on_audio(block.channel, &block.samples, block.stream_ms);
        }));
        if let Err(payload) = outcome {
            shared.dead.store(true, Ordering::Release);
            shared.disable(format!(
                "pânico no AnalysisSink::on_audio ({:?}): {}",
                block.channel,
                panic_message(payload.as_ref())
            ));
            // Solta a fila primeiro: a ingestão para de enviar e a memória volta já.
            drop(rx.take());
            break;
        }
    }
    drop(rx);
    if let Some(drop_panic) = guarded_drop(Some(sink)) {
        shared.disable(format!("pânico no Drop do AnalysisSink: {drop_panic}"));
    }
}

/// Descarta o sink sob `catch_unwind`; devolve a mensagem do pânico, se houve.
fn guarded_drop(sink: Option<Box<dyn AnalysisSink>>) -> Option<String> {
    let sink = sink?;
    catch_unwind(AssertUnwindSafe(move || drop(sink)))
        .err()
        .map(|payload| panic_message(payload.as_ref()))
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "pânico sem mensagem".into()
    }
}

fn run(
    config: IngestConfig,
    mut tracks: Vec<Track>,
    mut recorder: WavPartRecorder,
    mut analysis: Analysis,
    bus: Option<EventBus>,
    stop: Arc<AtomicBool>,
) -> Result<IngestReport, AudioError> {
    let stereo = tracks.len() == 2;
    let lead_frames =
        (config.max_track_lead_ms * u64::from(config.disk_sample_rate_hz) / 1000) as usize;
    let mut disk = DiskPath::new(stereo, lead_frames);
    let mut alerts = Vec::new();

    loop {
        let stopping = stop.load(Ordering::Acquire);
        let mut got_any = false;

        for (idx, track) in tracks.iter_mut().enumerate() {
            while let Some(pkt) = track.consumer.pop() {
                got_any = true;
                if let Some(elapsed_ms) = track.process(&pkt) {
                    alerts.push(track.channel);
                    if let Some(bus) = &bus {
                        bus.publish(CoreEvent::AudioSilenceWarning {
                            session_id: config.session_id,
                            channel: track.channel,
                            message: silence_message(
                                track.channel == AudioChannelSource::SystemAudio,
                                elapsed_ms,
                            ),
                        });
                    }
                }
                disk.push(idx, &mut track.disk_out);
                track.stage_analysis(analysis.enabled(), Instant::now());
            }
        }
        // 1. Disco primeiro.
        disk.drain(false);
        disk.write(&mut recorder)?;
        // 2. Análise só até onde o disco já cobre; o envio nunca espera o sink.
        for (idx, track) in tracks.iter_mut().enumerate() {
            analysis.deliver(track, Some(disk.written(idx)), None);
        }

        let drained = tracks.iter().all(|t| t.consumer.is_finished());
        if (stopping && !got_any) || drained {
            break;
        }
        if !got_any {
            std::thread::sleep(config.poll_interval);
        }
    }

    for (idx, track) in tracks.iter_mut().enumerate() {
        track.flush();
        disk.push(idx, &mut track.disk_out);
        track.stage_analysis(analysis.enabled(), Instant::now());
    }
    disk.drain(true);
    disk.write(&mut recorder)?;
    let recording = recorder.finish()?;
    // O arquivo está completo: o resto da análise vai para a fila (aqui o envio pode esperar
    // vaga) e o sink a esvazia até o prazo; depois ele é descartado no próprio thread.
    let deadline = analysis.start_drain();
    for track in tracks.iter_mut() {
        analysis.deliver(track, None, Some(deadline));
    }
    let summary = analysis.close(deadline);

    let received = |ch: AudioChannelSource| {
        tracks
            .iter()
            .filter(|t| t.channel == ch)
            .map(|t| t.consumer.stats().received_frames.load(Ordering::Relaxed))
            .sum()
    };
    Ok(IngestReport {
        recording,
        mic_frames_received: received(AudioChannelSource::LocalMic),
        system_frames_received: received(AudioChannelSource::SystemAudio),
        dropped_frames: tracks
            .iter()
            .map(|t| t.consumer.stats().dropped_frames.load(Ordering::Relaxed))
            .sum(),
        padded_frames: disk.padded_frames(),
        gap_filled_ms: tracks.iter().map(|t| t.gap_filled_ms).sum(),
        silence_alerts: alerts,
        analysis_disabled: summary.disabled,
        analysis_delay: summary.delay,
        analysis_dropped_ms: summary.dropped_ms,
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    use uuid::Uuid;

    use super::*;
    use crate::mock::{MockAudioBackend, MockSignal, MockTrack};
    use crate::recorder::{FINAL_FILE, PART_FILE};
    use crate::ring::{pcm_ring, PcmProducer, DEFAULT_RING_PACKETS};
    use crate::{AudioCaptureBackend, CaptureConfig, CaptureSinks};

    const DISK_HZ: u64 = 48_000;
    const ANALYSIS_HZ: u64 = 16_000;

    fn sine(rate: u32, channels: u16) -> MockTrack {
        MockTrack {
            signal: MockSignal::Sine {
                freq_hz: 440.0,
                amplitude: 0.5,
            },
            sample_rate_hz: rate,
            channels,
        }
    }

    /// Flush a cada escrita: o tamanho do `.part` mostra exatamente o que o gravador já recebeu.
    fn config(dir: &Path, mode: CaptureMode) -> IngestConfig {
        let mut cfg = IngestConfig::new(Uuid::new_v4(), dir.to_path_buf(), mode);
        cfg.recorder_timing = RecorderTiming {
            flush_interval: Duration::ZERO,
            fsync_interval: Duration::from_secs(3600),
        };
        cfg
    }

    fn run_session(
        dir: &Path,
        mic: Option<MockTrack>,
        system: Option<MockTrack>,
        secs: u64,
        realtime: bool,
        sink: Box<dyn AnalysisSink>,
        bus: Option<EventBus>,
    ) -> IngestReport {
        let (mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (has_mic, has_sys) = (mic.is_some(), system.is_some());
        let mode = if has_mic && has_sys {
            CaptureMode::MeetingDualTrack
        } else {
            CaptureMode::MicOnly
        };
        let inputs = IngestInputs {
            mic: has_mic.then_some(mic_c),
            system: has_sys.then_some(sys_c),
        };
        let worker = AudioIngestWorker::spawn(config(dir, mode), inputs, sink, bus).unwrap();
        let mut backend = MockAudioBackend::new(mic, system, Duration::from_secs(secs));
        backend.realtime = realtime;
        let sinks = CaptureSinks {
            mic: has_mic.then_some(mic_p),
            system: has_sys.then_some(sys_p),
            events: None,
        };
        backend.start(&CaptureConfig::default(), sinks).unwrap();
        backend.wait_finished();
        backend.stop().unwrap();
        worker.stop().unwrap()
    }

    /// Uma entrega ao sink: frames de análise do canal até o fim do bloco e frames que o
    /// gravador já tinha recebido naquele instante (lidos do próprio arquivo em disco).
    #[derive(Debug, Clone, Copy)]
    struct Probe {
        channel: AudioChannelSource,
        analysis_end: u64,
        disk_frames: u64,
    }

    struct DiskProbeSink {
        dir: PathBuf,
        disk_channels: u64,
        delivered: [u64; 2],
        log: Arc<Mutex<Vec<Probe>>>,
    }

    impl DiskProbeSink {
        fn boxed(
            dir: &Path,
            disk_channels: u64,
        ) -> (Box<dyn AnalysisSink>, Arc<Mutex<Vec<Probe>>>) {
            let log = Arc::new(Mutex::new(Vec::new()));
            let sink = Self {
                dir: dir.to_path_buf(),
                disk_channels,
                delivered: [0; 2],
                log: Arc::clone(&log),
            };
            (Box::new(sink), log)
        }
    }

    fn frames_on_disk(dir: &Path, channels: u64) -> u64 {
        let len = std::fs::metadata(dir.join(PART_FILE))
            .or_else(|_| std::fs::metadata(dir.join(FINAL_FILE)))
            .map(|m| m.len())
            .unwrap_or(0);
        len.saturating_sub(44) / (2 * channels)
    }

    fn slot(channel: AudioChannelSource) -> usize {
        usize::from(channel == AudioChannelSource::SystemAudio)
    }

    impl AnalysisSink for DiskProbeSink {
        fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], _stream_ms: u64) {
            let i = slot(channel);
            self.delivered[i] += samples.len() as u64;
            self.log.lock().unwrap().push(Probe {
                channel,
                analysis_end: self.delivered[i],
                disk_frames: frames_on_disk(&self.dir, self.disk_channels),
            });
        }
    }

    fn assert_disk_before_analysis(log: &[Probe]) {
        assert!(!log.is_empty(), "o sink precisa ter recebido áudio");
        for p in log {
            assert!(
                p.analysis_end * DISK_HZ <= p.disk_frames * ANALYSIS_HZ,
                "análise à frente do disco: {p:?}"
            );
        }
    }

    fn delivered(log: &[Probe], channel: AudioChannelSource) -> u64 {
        log.iter()
            .filter(|p| p.channel == channel)
            .map(|p| p.analysis_end)
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn mono_analysis_never_runs_ahead_of_the_recorder() {
        // 48 kHz (passthrough no disco) e 44,1 kHz (o disco sai em blocos do reamostrador).
        for rate in [48_000, 44_100] {
            let dir = tempfile::tempdir().unwrap();
            let (sink, log) = DiskProbeSink::boxed(dir.path(), 1);
            let report = run_session(dir.path(), Some(sine(rate, 1)), None, 2, false, sink, None);
            let log = log.lock().unwrap();

            assert_disk_before_analysis(&log);
            let total = delivered(&log, AudioChannelSource::LocalMic);
            assert!((total as i64 - 32_000).abs() <= 1_200, "{rate} Hz: {total}");
            assert_eq!(report.analysis_disabled, None);
            assert_eq!(report.analysis_delay.delivered_frames, total);
        }
    }

    #[test]
    fn stereo_analysis_never_runs_ahead_of_the_recorder() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, log) = DiskProbeSink::boxed(dir.path(), 2);
        let report = run_session(
            dir.path(),
            Some(sine(48_000, 1)),
            Some(sine(44_100, 2)),
            3,
            false,
            sink,
            None,
        );
        let log = log.lock().unwrap();

        assert_disk_before_analysis(&log);
        for ch in [
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        ] {
            let total = delivered(&log, ch);
            assert!((total as i64 - 48_000).abs() <= 1_200, "{ch:?}: {total}");
        }
        assert_eq!(report.recording.channels, 2);
    }

    #[test]
    fn stalled_system_track_holds_mic_analysis_at_most_max_track_lead() {
        let dir = tempfile::tempdir().unwrap();
        let (mut mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (mut sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (sink, log) = DiskProbeSink::boxed(dir.path(), 2);
        let worker = AudioIngestWorker::spawn(
            config(dir.path(), CaptureMode::MeetingDualTrack),
            IngestInputs {
                mic: Some(mic_c),
                system: Some(sys_c),
            },
            sink,
            None,
        )
        .unwrap();

        let block = vec![0.3f32; 480]; // 10 ms a 48 kHz
        let push = |p: &mut PcmProducer, i: u64| {
            while p.free_packets() == 0 {
                std::thread::sleep(Duration::from_micros(200));
            }
            p.push_interleaved(48_000, 1, &block, i * 10_000_000);
        };
        for i in 0..200u64 {
            push(&mut mic_p, i); // mic: 2 s
            if i < 50 {
                push(&mut sys_p, i); // sistema: 0,5 s e para (produtor vivo, sem pacotes)
            }
        }

        // Com o sistema parado, o mic só espera `max_track_lead_ms` (500 ms) além do disco.
        let need = (2_000 - 500 - 50) * ANALYSIS_HZ / 1_000;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut mic = 0;
        while Instant::now() < deadline {
            mic = delivered(&log.lock().unwrap(), AudioChannelSource::LocalMic);
            if mic >= need {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            mic >= need,
            "análise do mic presa atrás do sistema: {mic} < {need}"
        );

        drop(mic_p);
        drop(sys_p);
        let report = worker.stop().unwrap();
        assert_disk_before_analysis(&log.lock().unwrap());
        assert_eq!(report.recording.frames, 96_000);
    }

    #[test]
    fn disk_path_counts_real_frames_per_track_around_alignment_padding() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec =
            WavPartRecorder::create(dir.path(), 48_000, 2, RecorderTiming::default()).unwrap();
        let mut disk = DiskPath::new(true, 50);

        disk.push(0, &mut vec![0.1; 100]);
        disk.push(1, &mut vec![0.2; 30]);
        disk.drain(false); // sistema 70 atrás: 20 de silêncio, 50 frames saem
        disk.write(&mut rec).unwrap();
        assert_eq!((disk.written(0), disk.written(1)), (50, 30));

        disk.push(1, &mut vec![0.2; 60]);
        disk.drain(false);
        disk.write(&mut rec).unwrap();
        assert_eq!((disk.written(0), disk.written(1)), (100, 80));

        disk.drain(true);
        disk.write(&mut rec).unwrap();
        assert_eq!((disk.written(0), disk.written(1)), (100, 90));
        assert_eq!(disk.padded_frames(), 30);
        assert_eq!(
            rec.frames_written(),
            110,
            "100 do mic + 10 de silêncio no fim"
        );
    }

    struct PanicSink {
        calls: Arc<AtomicUsize>,
        panic_on_call: Option<usize>,
        panic_on_drop: bool,
        /// Simula um `Drop` que trava (flush sobre estado quebrado, lock, envio bloqueante).
        drop_sleep: Duration,
    }

    impl PanicSink {
        fn boxed(
            panic_on_call: Option<usize>,
            panic_on_drop: bool,
        ) -> (Box<dyn AnalysisSink>, Arc<AtomicUsize>) {
            Self::boxed_with_sleep(panic_on_call, panic_on_drop, Duration::ZERO)
        }

        fn boxed_with_sleep(
            panic_on_call: Option<usize>,
            panic_on_drop: bool,
            drop_sleep: Duration,
        ) -> (Box<dyn AnalysisSink>, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            let sink = Self {
                calls: Arc::clone(&calls),
                panic_on_call,
                panic_on_drop,
                drop_sleep,
            };
            (Box::new(sink), calls)
        }
    }

    impl AnalysisSink for PanicSink {
        fn on_audio(&mut self, _: AudioChannelSource, _: &[f32], _: u64) {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.panic_on_call == Some(n) {
                panic!("sink de teste quebrou no bloco {n}");
            }
        }
    }

    impl Drop for PanicSink {
        fn drop(&mut self) {
            std::thread::sleep(self.drop_sleep);
            if self.panic_on_drop && !std::thread::panicking() {
                panic!("sink de teste quebrou no Drop");
            }
        }
    }

    fn panicking_session(
        panic_on_call: Option<usize>,
        panic_on_drop: bool,
    ) -> (tempfile::TempDir, IngestReport, usize, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let bus = EventBus::new(64);
        let mut rx = bus.subscribe();
        let (sink, calls) = PanicSink::boxed(panic_on_call, panic_on_drop);
        // Tempo real: o sink recebe muitos blocos pequenos (o pânico cai no meio da sessão).
        let report = run_session(
            dir.path(),
            Some(sine(48_000, 1)),
            Some(sine(48_000, 2)),
            2,
            true,
            sink,
            Some(bus),
        );
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let CoreEvent::AudioAnalysisDisabled { reason, .. } = event {
                events.push(reason);
            }
        }
        (dir, report, calls.load(Ordering::SeqCst), events)
    }

    fn assert_recording_complete(dir: &Path, report: &IngestReport) {
        assert_eq!(report.mic_frames_received, 96_000);
        assert_eq!(
            report.recording.frames, 96_000,
            "o WAV tem todas as amostras"
        );
        assert_eq!(report.dropped_frames, 0);
        assert!(dir.join(FINAL_FILE).exists());
        assert!(!dir.join(PART_FILE).exists());
        assert_eq!(
            std::fs::metadata(dir.join(FINAL_FILE)).unwrap().len(),
            44 + 96_000 * 2 * 2
        );
    }

    #[test]
    fn sink_panic_disables_analysis_and_recording_runs_to_the_end() {
        let (dir, report, calls, events) = panicking_session(Some(5), false);

        assert_recording_complete(dir.path(), &report);
        assert_eq!(calls, 5, "o sink não é mais chamado depois do pânico");
        let reason = report.analysis_disabled.expect("análise desligada");
        assert!(reason.contains("on_audio"), "{reason}");
        assert!(reason.contains("quebrou no bloco 5"), "{reason}");
        assert_eq!(events, vec![reason]);
    }

    #[test]
    fn sink_drop_panic_does_not_bring_down_ingestion() {
        let (dir, report, calls, events) = panicking_session(None, true);

        assert_recording_complete(dir.path(), &report);
        assert!(calls > 5);
        let reason = report.analysis_disabled.expect("pânico do Drop informado");
        assert!(reason.contains("Drop"), "{reason}");
        assert_eq!(events, vec![reason]);
    }

    #[test]
    fn sink_panicking_in_call_and_in_drop_reports_both() {
        let (dir, report, calls, events) = panicking_session(Some(3), true);

        assert_recording_complete(dir.path(), &report);
        assert_eq!(calls, 3);
        let reason = report.analysis_disabled.expect("análise desligada");
        assert!(reason.contains("quebrou no bloco 3"), "{reason}");
        assert!(reason.contains("quebrou no Drop"), "{reason}");
        assert_eq!(events.len(), 1);
    }

    /// Critério 3 da T24: latência extra da análise com as duas trilhas fluindo em tempo real.
    /// `cargo test -p kage-core-audio analysis_delay -- --nocapture` mostra os números.
    #[test]
    fn analysis_delay_in_normal_dual_track_operation_is_small() {
        for (label, system_rate) in [("sistema 48 kHz", 48_000), ("sistema 44,1 kHz", 44_100)] {
            let dir = tempfile::tempdir().unwrap();
            let report = run_session(
                dir.path(),
                Some(sine(48_000, 1)),
                Some(sine(system_rate, 2)),
                2,
                true,
                Box::new(NullAnalysisSink),
                None,
            );
            let d = report.analysis_delay;
            println!(
                "latência extra da análise ({label}): média {} µs, máx {} µs, {} frames",
                d.mean_hold_us, d.max_hold_us, d.delivered_frames
            );
            assert!(d.delivered_frames >= 60_000, "{d:?}");
            assert_eq!(
                report.analysis_dropped_ms, 0,
                "sink rápido não perde análise"
            );
            // Meta da T28: média < 20 ms (disco + fila). O teto aqui tem margem para CI lento.
            assert!(d.mean_hold_us <= 100_000, "média alta demais: {d:?}");
            // O teto de verdade é em tempo de áudio (max_track_lead_ms = 500 ms); este é relógio
            // de parede, então leva margem para CI lento.
            assert!(
                d.max_hold_us <= 750_000,
                "acima de max_track_lead_ms + margem: {d:?}"
            );
        }
    }

    #[test]
    fn poisoned_sink_drop_never_stalls_the_recording() {
        // Anel pequeno (64 pacotes ≈ 0,64 s): se o Drop do sink (que dorme 2 s) rodasse no thread
        // de gravação, o laço pararia de drenar e o anel descartaria áudio. Ele roda no thread
        // de análise, logo depois do pânico.
        let dir = tempfile::tempdir().unwrap();
        let (mic_p, mic_c) = pcm_ring(64);
        let (sink, calls) = PanicSink::boxed_with_sleep(Some(5), false, Duration::from_secs(2));
        let worker = AudioIngestWorker::spawn(
            config(dir.path(), CaptureMode::MicOnly),
            IngestInputs {
                mic: Some(mic_c),
                system: None,
            },
            sink,
            None,
        )
        .unwrap();
        let mut backend =
            MockAudioBackend::new(Some(sine(48_000, 1)), None, Duration::from_secs(2));
        backend.realtime = true;
        let sinks = CaptureSinks {
            mic: Some(mic_p),
            system: None,
            events: None,
        };
        backend.start(&CaptureConfig::default(), sinks).unwrap();
        backend.wait_finished();
        backend.stop().unwrap();
        let report = worker.stop().unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 5);
        assert_eq!(
            report.dropped_frames, 0,
            "o Drop travado não pode parar o laço"
        );
        assert_eq!(report.mic_frames_received, 96_000);
        assert_eq!(report.recording.frames, 96_000);
        let reason = report.analysis_disabled.expect("análise desligada");
        assert!(reason.contains("quebrou no bloco 5"), "{reason}");
    }

    #[test]
    fn idle_loop_still_flushes_what_the_recorder_buffered() {
        let dir = tempfile::tempdir().unwrap();
        let (mut p, c) = pcm_ring(DEFAULT_RING_PACKETS);
        let mut cfg = IngestConfig::new(
            Uuid::new_v4(),
            dir.path().to_path_buf(),
            CaptureMode::MicOnly,
        );
        cfg.recorder_timing = RecorderTiming {
            flush_interval: Duration::from_millis(200),
            fsync_interval: Duration::from_secs(3600),
        };
        let worker = AudioIngestWorker::spawn(
            cfg,
            IngestInputs {
                mic: Some(c),
                system: None,
            },
            Box::new(NullAnalysisSink),
            None,
        )
        .unwrap();

        // 100 ms logo depois de criar o `.part` (antes do 1º prazo de flush): fica no buffer.
        for i in 0..10u64 {
            p.push_interleaved(48_000, 1, &[0.3; 480], i * 10_000_000);
        }
        // Mic parado (produtor vivo, sem pacotes): o prazo de flush vale mesmo assim.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut on_disk = 0;
        while Instant::now() < deadline {
            on_disk = frames_on_disk(dir.path(), 1);
            if on_disk >= 4_800 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(on_disk, 4_800, "o buffer ficou em RAM com o mic parado");

        drop(p);
        let report = worker.stop().unwrap();
        assert_eq!(report.recording.frames, 4_800);
    }

    // ---- T28: análise num thread próprio -------------------------------------------------

    #[derive(Default)]
    struct SlowLog {
        frames: AtomicU64,
        /// Threads em que o sink rodou (`on_audio` e `Drop`), sem repetição.
        threads: Mutex<Vec<String>>,
        dropped: AtomicBool,
    }

    impl SlowLog {
        fn note_thread(&self) {
            let name = std::thread::current().name().unwrap_or("?").to_string();
            let mut threads = self.threads.lock().unwrap();
            if !threads.contains(&name) {
                threads.push(name);
            }
        }
    }

    /// Sink que leva `factor`× o tempo real de cada bloco (a 16 kHz); o `Drop` dorme `drop_sleep`.
    struct SlowSink {
        factor: u32,
        drop_sleep: Duration,
        log: Arc<SlowLog>,
    }

    impl SlowSink {
        fn boxed(factor: u32, drop_sleep: Duration) -> (Box<dyn AnalysisSink>, Arc<SlowLog>) {
            let log = Arc::new(SlowLog::default());
            let sink = Self {
                factor,
                drop_sleep,
                log: Arc::clone(&log),
            };
            (Box::new(sink), log)
        }
    }

    impl AnalysisSink for SlowSink {
        fn on_audio(&mut self, _: AudioChannelSource, samples: &[f32], _: u64) {
            self.log.note_thread();
            self.log
                .frames
                .fetch_add(samples.len() as u64, Ordering::SeqCst);
            let block = Duration::from_micros(samples.len() as u64 * 1_000_000 / ANALYSIS_HZ);
            std::thread::sleep(block * self.factor);
        }
    }

    impl Drop for SlowSink {
        fn drop(&mut self) {
            std::thread::sleep(self.drop_sleep);
            self.log.note_thread();
            self.log.dropped.store(true, Ordering::SeqCst);
        }
    }

    /// Sessão em tempo real (mic 48 kHz; no dual-track, sistema 48 kHz estéreo) com anéis de
    /// `ring_packets`. Devolve também quanto o `stop()` levou.
    fn timed_session(
        ring_packets: usize,
        dual: bool,
        secs: u64,
        drain_timeout: Duration,
        sink: Box<dyn AnalysisSink>,
        bus: Option<EventBus>,
    ) -> (tempfile::TempDir, IngestReport, Duration) {
        let dir = tempfile::tempdir().unwrap();
        let (mic_p, mic_c) = pcm_ring(ring_packets);
        let (sys_p, sys_c) = pcm_ring(ring_packets);
        let mode = if dual {
            CaptureMode::MeetingDualTrack
        } else {
            CaptureMode::MicOnly
        };
        let mut cfg = config(dir.path(), mode);
        cfg.analysis_drain_timeout = drain_timeout;
        let inputs = IngestInputs {
            mic: Some(mic_c),
            system: dual.then_some(sys_c),
        };
        let worker = AudioIngestWorker::spawn(cfg, inputs, sink, bus).unwrap();
        let mut backend = MockAudioBackend::new(
            Some(sine(48_000, 1)),
            dual.then(|| sine(48_000, 2)),
            Duration::from_secs(secs),
        );
        backend.realtime = true;
        let sinks = CaptureSinks {
            mic: Some(mic_p),
            system: dual.then_some(sys_p),
            events: None,
        };
        backend.start(&CaptureConfig::default(), sinks).unwrap();
        backend.wait_finished();
        backend.stop().unwrap();
        let t = Instant::now();
        let report = worker.stop().unwrap();
        (dir, report, t.elapsed())
    }

    fn delivered_ms(report: &IngestReport) -> u64 {
        report.analysis_delay.delivered_frames * 1000 / ANALYSIS_HZ
    }

    fn assert_wav_complete(dir: &Path, report: &IngestReport, frames: u64, channels: u64) {
        assert_eq!(report.dropped_frames, 0, "o anel não pode descartar áudio");
        assert_eq!(report.mic_frames_received, frames);
        assert_eq!(
            report.recording.frames, frames,
            "o WAV tem todas as amostras"
        );
        assert_eq!(
            std::fs::metadata(dir.join(FINAL_FILE)).unwrap().len(),
            44 + frames * 2 * channels
        );
    }

    /// Critério 2 da T28: sink 10× mais lento que o tempo real, anéis pequenos (64 pacotes ≈
    /// 0,64 s). Com o sink no thread de ingestão, os anéis transbordariam em menos de 1 s.
    #[test]
    fn slow_sink_never_delays_the_recording() {
        let (sink, log) = SlowSink::boxed(10, Duration::ZERO);
        let (dir, report, stop_took) =
            timed_session(64, true, 3, Duration::from_millis(500), sink, None);

        assert_wav_complete(dir.path(), &report, 144_000, 2);
        assert!(
            report.analysis_dropped_ms > 0,
            "um sink 10× lento precisa perder análise: {report:?}"
        );
        // Nada some sem conta: entregue + descartado = o que as duas trilhas produziram (2 × 3 s).
        let accounted = delivered_ms(&report) + report.analysis_dropped_ms;
        assert!(
            (accounted as i64 - 6_000).abs() <= 150,
            "entregue {} ms + descartado {} ms",
            delivered_ms(&report),
            report.analysis_dropped_ms
        );
        assert!(log.frames.load(Ordering::SeqCst) <= report.analysis_delay.delivered_frames);
        // Prazo do fim (0,5 s) + margem para CI lento.
        assert!(
            stop_took < Duration::from_secs(3),
            "stop() levou {stop_took:?}"
        );
    }

    /// Critérios 3 e 4 da T28: no fim, o sink recebe toda a fila (dentro do prazo), e tanto o
    /// `on_audio` quanto o `Drop` rodam no thread de análise.
    #[test]
    fn end_of_session_drains_the_queue_into_the_sink_on_the_analysis_thread() {
        // 3× o tempo real: em 1 s de gravação sobra ~0,7 s de fila, que leva ~2 s para esvaziar.
        let (sink, log) = SlowSink::boxed(3, Duration::from_millis(100));
        let (dir, report, _) = timed_session(
            DEFAULT_RING_PACKETS,
            false,
            1,
            Duration::from_secs(20),
            sink,
            None,
        );

        assert_wav_complete(dir.path(), &report, 48_000, 1);
        assert_eq!(report.analysis_dropped_ms, 0, "{report:?}");
        assert_eq!(report.analysis_disabled, None);
        let sunk = log.frames.load(Ordering::SeqCst);
        assert_eq!(sunk, report.analysis_delay.delivered_frames);
        assert!((sunk as i64 - 16_000).abs() <= 1_200, "{sunk}");
        assert!(
            log.dropped.load(Ordering::SeqCst),
            "o Drop do sink roda antes de o stop() voltar"
        );
        assert_eq!(
            *log.threads.lock().unwrap(),
            vec!["kage-audio-analysis".to_string()]
        );
    }

    /// Critério 4 da T28: passado o prazo, o resto da fila é descartado e contado.
    #[test]
    fn end_of_session_deadline_discards_and_counts_the_rest() {
        let (sink, _log) = SlowSink::boxed(10, Duration::ZERO);
        let (dir, report, stop_took) = timed_session(
            DEFAULT_RING_PACKETS,
            false,
            1,
            Duration::from_millis(300),
            sink,
            None,
        );

        assert_wav_complete(dir.path(), &report, 48_000, 1);
        assert!(report.analysis_dropped_ms > 0, "{report:?}");
        let accounted = delivered_ms(&report) + report.analysis_dropped_ms;
        assert!((accounted as i64 - 1_000).abs() <= 100, "{report:?}");
        assert!(
            stop_took < Duration::from_secs(3),
            "stop() levou {stop_took:?}"
        );
    }

    /// Critério 4 da T28: um sink travado (aqui, no `Drop`) não segura o fim da sessão além do
    /// prazo; o thread de análise é abandonado e o motivo sai no relatório e no bus.
    #[test]
    fn stuck_sink_is_abandoned_after_the_drain_deadline() {
        let bus = EventBus::new(16);
        let mut rx = bus.subscribe();
        let (sink, log) = SlowSink::boxed(0, Duration::from_secs(4));
        let (dir, report, stop_took) = timed_session(
            DEFAULT_RING_PACKETS,
            false,
            1,
            Duration::from_millis(300),
            sink,
            Some(bus),
        );

        assert_wav_complete(dir.path(), &report, 48_000, 1);
        assert!(
            stop_took < Duration::from_millis(2_500),
            "stop() levou {stop_took:?}"
        );
        assert!(
            !log.dropped.load(Ordering::SeqCst),
            "o Drop ainda está preso"
        );
        let reason = report.analysis_disabled.expect("prazo estourado informado");
        assert!(reason.contains("abandonado"), "{reason}");
        match rx.try_recv() {
            Ok(CoreEvent::AudioAnalysisDisabled { reason: r, .. }) => assert_eq!(r, reason),
            other => panic!("evento esperado, veio {other:?}"),
        }
    }

    #[test]
    fn panicking_sink_runs_on_the_analysis_thread_and_frees_the_queue() {
        let (dir, report, calls, events) = panicking_session(Some(2), false);

        assert_recording_complete(dir.path(), &report);
        assert_eq!(calls, 2);
        assert_eq!(events.len(), 1);
        // Depois do pânico a análise está desligada: nada é contado como descartado.
        assert_eq!(report.analysis_dropped_ms, 0);
    }
}
