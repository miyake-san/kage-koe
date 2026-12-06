//! `AudioIngestWorker`: o consumidor (não-RT) dos anéis SPSC.
//!
//! Para cada pacote: watchdog TCC → downmix mono → dois caminhos independentes:
//! 1. **Disco (primeiro, anti-perda):** taxa nativa da trilha (48 kHz) → `DualTrackAligner`
//!    (`[mic, sistema]`) → `WavPartRecorder` (`audio.wav.part`).
//! 2. **Análise:** 16 kHz mono por canal físico → [`AnalysisSink`] (VAD/STT nas fatias seguintes).
//!
//! Uma falha do sink de análise nunca interrompe a gravação em disco.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use kage_core_bus::{AudioChannelSource, CaptureMode, CoreEvent, EventBus, SessionId};

use crate::dsp::{downmix_to_mono, DualTrackAligner, StreamResampler};
use crate::recorder::{RecorderTiming, RecordingSummary, WavPartRecorder};
use crate::ring::{PcmConsumer, PcmPacket};
use crate::watchdog::{silence_message, TccSilenceWatchdog};
use crate::AudioError;

/// Recebe áudio mono na taxa de análise, em ordem, por canal físico.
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
    analysis_frames: u64,
    mono: Vec<f32>,
    disk_out: Vec<f32>,
    analysis_out: Vec<f32>,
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
            analysis_frames: 0,
            mono: Vec::with_capacity(4096),
            disk_out: Vec::with_capacity(8192),
            analysis_out: Vec::with_capacity(4096),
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

    fn emit_analysis(&mut self, sink: &mut dyn AnalysisSink) {
        if self.analysis_out.is_empty() {
            return;
        }
        let stream_ms = self.analysis_frames * 1000 / u64::from(self.analysis_hz.max(1));
        sink.on_audio(self.channel, &self.analysis_out, stream_ms);
        self.analysis_frames += self.analysis_out.len() as u64;
        self.analysis_out.clear();
    }
}

fn run(
    config: IngestConfig,
    mut tracks: Vec<Track>,
    mut recorder: WavPartRecorder,
    mut sink: Box<dyn AnalysisSink>,
    bus: Option<EventBus>,
    stop: Arc<AtomicBool>,
) -> Result<IngestReport, AudioError> {
    let stereo = tracks.len() == 2;
    let lead_frames =
        (config.max_track_lead_ms * u64::from(config.disk_sample_rate_hz) / 1000) as usize;
    let mut aligner = DualTrackAligner::new(lead_frames);
    let mut frames_out: Vec<f32> = Vec::with_capacity(16_384);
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
                route_disk(stereo, idx, track, &mut aligner, &mut frames_out);
                track.emit_analysis(sink.as_mut());
            }
        }
        if stereo {
            aligner.drain_into(&mut frames_out, false);
        }
        if !frames_out.is_empty() {
            recorder.write_interleaved(&frames_out)?;
            frames_out.clear();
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
        route_disk(stereo, idx, track, &mut aligner, &mut frames_out);
        track.emit_analysis(sink.as_mut());
    }
    if stereo {
        aligner.drain_into(&mut frames_out, true);
    }
    recorder.write_interleaved(&frames_out)?;
    let recording = recorder.finish()?;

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
        padded_frames: aligner.padded_frames(),
        gap_filled_ms: tracks.iter().map(|t| t.gap_filled_ms).sum(),
        silence_alerts: alerts,
    })
}

fn route_disk(
    stereo: bool,
    idx: usize,
    track: &mut Track,
    aligner: &mut DualTrackAligner,
    out: &mut Vec<f32>,
) {
    if track.disk_out.is_empty() {
        return;
    }
    if !stereo {
        out.extend_from_slice(&track.disk_out);
    } else if idx == 0 {
        aligner.push_mic(&track.disk_out);
    } else {
        aligner.push_system(&track.disk_out);
    }
    track.disk_out.clear();
}
