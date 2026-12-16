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
//! 2. **Depois a análise:** o áudio de análise fica numa fila por trilha e só é entregue ao
//!    [`AnalysisSink`] até a posição (no tempo da própria trilha) que o gravador já recebeu.
//!    - No mono, a regra é estrita: nada chega ao sink antes de o bloco ter passado por
//!      `write_interleaved`.
//!    - No estéreo, a trilha que está à frente espera o alinhador. A espera é limitada em
//!      **tempo de áudio**: cerca de `max_track_lead_ms` (500 ms) mais um bloco do reamostrador
//!      quando a outra trilha (por exemplo, o tap do sistema) não entrega pacotes; o alinhador
//!      completa com silêncio a trilha atrasada além disso.
//!    - No fim da sessão, o resto da fila sai depois do `finish()` do gravador.
//!
//! **Pânico isolado:** cada chamada ao sink (`on_audio` e o `Drop`) roda sob `catch_unwind`. Um
//! pânico desliga a análise pelo resto da sessão, publica [`CoreEvent::AudioAnalysisDisabled`]
//! (quando há bus) e fica em [`IngestReport::analysis_disabled`]; a gravação segue até o fim.
//! O sink que entrou em pânico **não** é descartado na hora: o `Drop` dele (que pode fazer flush
//! sobre um estado deixado pela metade, ou travar) só roda depois do `finish()` do gravador.
//!
//! Limites do `catch_unwind`: ele não segura o que não é um pânico com unwind, e nesses casos o
//! processo inteiro cai (o `.wav.part` fica recuperável pelo `doctor`):
//! - abort, segfault ou erro dentro de código FFI (C/Swift/ONNX) chamado pelo sink;
//! - pânico durante outro pânico (pânico duplo), que aborta;
//! - falta de memória (OOM) e estouro de pilha;
//! - um perfil futuro com `panic = "abort"`, que desliga o unwind.
//!
//! **Limite conhecido:** o sink roda no mesmo thread. Um sink lento (sem pânico) não atrasa o
//! bloco já entregue ao gravador, mas atrasa a leitura dos anéis seguintes (que absorvem ~5 s
//! antes de descartar). Por isso o sink não deve bloquear: o STT já é enfileirado fora dele.

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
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
/// O bloco recebido já foi entregue ao gravador em disco. Um pânico aqui (ou no `Drop`) desliga a
/// análise da sessão, sem parar a gravação.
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
        }
    }
}

/// Anéis de entrada. Em `MeetingDualTrack` com as duas trilhas, o disco fica estéreo `[mic, sistema]`.
#[derive(Default)]
pub struct IngestInputs {
    pub mic: Option<PcmConsumer>,
    pub system: Option<PcmConsumer>,
}

/// Quanto a análise esperou pelo disco (relógio de parede, do bloco pronto até chegar ao sink).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnalysisDelay {
    /// Frames de análise entregues ao sink (somados entre trilhas).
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
    /// a sessão inteira, mas o flush final do sink pode ter se perdido).
    pub analysis_disabled: Option<String>,
    /// Espera extra da análise por causa da regra "disco primeiro".
    pub analysis_delay: AnalysisDelay,
}

pub struct AudioIngestWorker {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Result<IngestReport, AudioError>>,
}

impl AudioIngestWorker {
    /// Cria `audio.wav.part` imediatamente (antes de qualquer áudio) e inicia o thread de ingestão.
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

        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("kage-audio-ingest".into())
            .spawn(move || run(config, tracks, recorder, sink, bus, stop_flag))?;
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
        let us = u64::try_from(hold.as_micros()).unwrap_or(u64::MAX);
        self.frames += frames;
        self.weighted_us += u128::from(frames) * u128::from(us);
        self.max_us = self.max_us.max(us);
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

/// O sink de análise, protegido: todo acesso passa por `catch_unwind`.
struct Analysis {
    sink: Option<Box<dyn AnalysisSink>>,
    /// Sink que entrou em pânico: nunca mais é chamado, e o `Drop` dele espera o `close()`
    /// (depois do `finish()` do gravador) para não rodar no meio da gravação.
    poisoned: Option<Box<dyn AnalysisSink>>,
    disabled: Option<String>,
    delay: DelayStats,
    session_id: SessionId,
    bus: Option<EventBus>,
}

impl Analysis {
    fn new(sink: Box<dyn AnalysisSink>, session_id: SessionId, bus: Option<EventBus>) -> Self {
        Self {
            sink: Some(sink),
            poisoned: None,
            disabled: None,
            delay: DelayStats::default(),
            session_id,
            bus,
        }
    }

    fn enabled(&self) -> bool {
        self.sink.is_some()
    }

    /// Entrega a análise de `track` até onde o disco cobre (`disk_frames` = frames reais da
    /// trilha já no gravador), ou tudo (`None`, quando o disco já terminou).
    fn deliver(&mut self, track: &mut Track, disk_frames: Option<u64>) {
        let Some(sink) = self.sink.as_mut() else {
            track.discard_analysis();
            return;
        };
        let produced = track.analysis_produced();
        let target = disk_frames.map_or(produced, |d| {
            produced.min(track.analysis_covered_by_disk(d))
        });
        if target <= track.analysis_delivered {
            return;
        }
        let n = (target - track.analysis_delivered) as usize;
        let channel = track.channel;
        let stream_ms = track.analysis_delivered * 1000 / u64::from(track.analysis_hz.max(1));
        let now = Instant::now();
        let block = &track.analysis_pending[..n];
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            sink.on_audio(channel, block, stream_ms);
        }));
        track.consume_pending(target, now, &mut self.delay);
        if let Err(payload) = outcome {
            track.discard_analysis();
            self.disable(format!(
                "pânico no AnalysisSink::on_audio ({channel:?}): {}",
                panic_message(payload.as_ref())
            ));
        }
    }

    /// Desliga a análise pelo resto da sessão e avisa. O sink sai do caminho, mas o `Drop` dele
    /// fica para o `close()`: aqui ainda estamos no meio da gravação.
    fn disable(&mut self, reason: String) {
        self.poisoned = self.sink.take();
        self.mark_disabled(reason);
    }

    /// Fim da sessão, já com o gravador finalizado: descarta o sink (que pode fazer o flush
    /// final no `Drop`) e devolve o resumo da análise.
    fn close(mut self) -> (Option<String>, AnalysisDelay) {
        if let Some(drop_panic) = guarded_drop(self.sink.take()) {
            self.mark_disabled(format!("pânico no Drop do AnalysisSink: {drop_panic}"));
        }
        if let Some(drop_panic) = guarded_drop(self.poisoned.take()) {
            // A análise já foi desligada (e avisada); só completa o motivo do relatório.
            if let Some(reason) = self.disabled.as_mut() {
                reason.push_str("; o Drop do sink também entrou em pânico: ");
                reason.push_str(&drop_panic);
            }
        }
        (self.disabled.take(), self.delay.summary())
    }

    fn mark_disabled(&mut self, reason: String) {
        if let Some(bus) = &self.bus {
            bus.publish(CoreEvent::AudioAnalysisDisabled {
                session_id: self.session_id,
                reason: reason.clone(),
            });
        }
        self.disabled = Some(reason);
    }
}

impl Drop for Analysis {
    /// Rede de segurança para as saídas por erro de I/O: o `Drop` do sink nunca derruba o thread.
    fn drop(&mut self) {
        let _ = guarded_drop(self.sink.take());
        let _ = guarded_drop(self.poisoned.take());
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
    sink: Box<dyn AnalysisSink>,
    bus: Option<EventBus>,
    stop: Arc<AtomicBool>,
) -> Result<IngestReport, AudioError> {
    let stereo = tracks.len() == 2;
    let lead_frames =
        (config.max_track_lead_ms * u64::from(config.disk_sample_rate_hz) / 1000) as usize;
    let mut disk = DiskPath::new(stereo, lead_frames);
    let mut analysis = Analysis::new(sink, config.session_id, bus.clone());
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
        // 2. Análise só até onde o disco já cobre.
        for (idx, track) in tracks.iter_mut().enumerate() {
            analysis.deliver(track, Some(disk.written(idx)));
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
    // O arquivo está completo: o resto da análise sai inteiro, e o sink é descartado por último.
    for track in tracks.iter_mut() {
        analysis.deliver(track, None);
    }
    let (analysis_disabled, analysis_delay) = analysis.close();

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
        analysis_disabled,
        analysis_delay,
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
            // O teto de verdade é em tempo de áudio (max_track_lead_ms = 500 ms); este é relógio
            // de parede, então leva margem para CI lento.
            assert!(
                d.max_hold_us <= 750_000,
                "acima de max_track_lead_ms + margem: {d:?}"
            );
        }
    }

    #[test]
    fn poisoned_sink_drop_runs_only_after_the_recording_is_finished() {
        // Anel pequeno (64 pacotes ≈ 0,64 s): se o Drop do sink (que dorme 2 s) rodasse no meio
        // da sessão, o laço pararia de drenar e o anel descartaria áudio.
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
}
