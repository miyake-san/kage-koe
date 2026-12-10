//! Orquestrador de uma sessão de gravação: o coração do `kage-core record`.
//!
//! ```text
//! create_session ─▶ AudioIngestWorker (audio.wav.part, disco primeiro) ◀── backend de captura
//!                        └─▶ SegmentingSink: VAD por canal ─▶ SequentialRecognizer (uma fala por vez)
//!                                                                  └─▶ pump(): append_segments + bus
//! stop(): backend → ingestão (audio.wav) → fila de STT → finalize_session (FLAC + transcript)
//! ```
//!
//! Independente de SO e de provedor: recebe o backend (`MacProcessTapBackend`, mock nos testes),
//! a fila de reconhecimento já montada e um detector de VAD por canal. A transcrição é opcional:
//! sem ela, a sessão grava só o áudio. Falhas do STT ou do índice nunca param a gravação.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use kage_core_audio::{
    pcm_ring, AnalysisSink, AudioCaptureBackend, AudioError, AudioIngestWorker, BackendEvent,
    BackendEventSink, CaptureConfig, CaptureSinks, IngestConfig, IngestInputs, IngestReport,
    NullAnalysisSink, DEFAULT_RING_PACKETS,
};
use kage_core_bus::{
    AudioChannelSource, CaptureMode, CoreEvent, EventBus, SessionId, SessionMetadata,
    TranscriptSegment,
};
use kage_core_storage::{FinalizedSession, SessionStore, StorageError};
use kage_core_stt::{SequentialRecognizer, SequentialStats, SttStreamEvent};
use kage_core_vad::{SegmentEvent, SpeechSegmenter, VadConfig, VoiceActivityDetector};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RecordError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Audio(#[from] AudioError),
    #[error("tarefa interna abortada: {0}")]
    Join(String),
}

/// Canais físicos gravados (e transcritos) em cada modo.
pub fn channels_for(mode: CaptureMode) -> &'static [AudioChannelSource] {
    match mode {
        CaptureMode::MeetingDualTrack => &[
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        ],
        CaptureMode::MicOnly => &[AudioChannelSource::LocalMic],
    }
}

/// O que gravar.
pub struct RecordingRequest {
    pub session_id: SessionId,
    pub metadata: SessionMetadata,
    /// O modo da sessão é `capture.mode`.
    pub capture: CaptureConfig,
    /// Observador opcional de todos os eventos do backend (diagnóstico). Os que têm evento de
    /// domínio (troca de dispositivo) também vão para o barramento.
    pub backend_events: Option<BackendEventSink>,
}

/// Transcrição ao vivo: fila de reconhecimento + um detector de VAD por canal.
pub struct Transcription {
    pub recognizer: SequentialRecognizer,
    /// Saída da fila (`SequentialRecognizer::spawn(.., output)`).
    pub events: Receiver<SttStreamEvent>,
    pub vad: VadConfig,
    /// Canais sem detector não são segmentados nem transcritos.
    pub detectors: Vec<(AudioChannelSource, Box<dyn VoiceActivityDetector>)>,
}

/// Atividade de fala vista pelo VAD (para a interface; atualizada pela thread de ingestão).
#[derive(Debug, Default)]
pub struct Activity {
    mic_speaking: AtomicBool,
    system_speaking: AtomicBool,
    mic_utterances: AtomicU64,
    system_utterances: AtomicU64,
    vad_errors: AtomicU64,
}

impl Activity {
    fn slots(&self, channel: AudioChannelSource) -> (&AtomicBool, &AtomicU64) {
        if channel == AudioChannelSource::LocalMic {
            (&self.mic_speaking, &self.mic_utterances)
        } else {
            (&self.system_speaking, &self.system_utterances)
        }
    }

    pub fn is_speaking(&self, channel: AudioChannelSource) -> bool {
        self.slots(channel).0.load(Ordering::Relaxed)
    }

    /// Falas detectadas pelo VAD neste canal.
    pub fn utterances(&self, channel: AudioChannelSource) -> u64 {
        self.slots(channel).1.load(Ordering::Relaxed)
    }

    pub fn vad_errors(&self) -> u64 {
        self.vad_errors.load(Ordering::Relaxed)
    }
}

/// Recebe o áudio de análise (16 kHz mono por canal), segmenta e enfileira as falas.
struct SegmentingSink {
    segmenters: Vec<SpeechSegmenter<Box<dyn VoiceActivityDetector>>>,
    recognizer: Arc<SequentialRecognizer>,
    activity: Arc<Activity>,
}

impl SegmentingSink {
    fn handle(&self, channel: AudioChannelSource, events: Vec<SegmentEvent>) {
        let (speaking, utterances) = self.activity.slots(channel);
        for event in events {
            match event {
                // Ao vivo quando o reconhecedor está livre (parciais enquanto a pessoa fala);
                // senão a fila guarda o áudio até chegar a vez.
                SegmentEvent::Started { start_ms, samples } => {
                    speaking.store(true, Ordering::Relaxed);
                    utterances.fetch_add(1, Ordering::Relaxed);
                    self.recognizer.begin(channel, start_ms, samples);
                }
                SegmentEvent::Continued { samples } => self.recognizer.push(channel, samples),
                SegmentEvent::Ended { chunk } => {
                    speaking.store(false, Ordering::Relaxed);
                    self.recognizer.end(chunk);
                }
            }
        }
    }
}

impl AnalysisSink for SegmentingSink {
    fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], _stream_ms: u64) {
        let Some(segmenter) = self.segmenters.iter_mut().find(|s| s.channel() == channel) else {
            return;
        };
        match segmenter.push_events(samples) {
            Ok(events) => self.handle(channel, events),
            Err(_) => {
                self.activity.vad_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

impl Drop for SegmentingSink {
    /// Fim da ingestão: fecha as falas em andamento e as manda para a fila.
    fn drop(&mut self) {
        let pending: Vec<_> = self
            .segmenters
            .iter_mut()
            .map(|s| (s.channel(), s.flush_events()))
            .collect();
        for (channel, events) in pending {
            self.handle(channel, events);
        }
    }
}

/// Resultado de um [`ActiveRecording::pump`].
#[derive(Debug, Default)]
pub struct Pumped {
    /// Frases finais novas (já gravadas no índice, salvo `storage_error`).
    pub segments: Vec<TranscriptSegment>,
    /// Legendas parciais (hipóteses da fala em andamento), na ordem de chegada; não são gravadas.
    pub partials: Vec<(AudioChannelSource, String)>,
    /// Erros devolvidos pelo provedor (`[erro …]`), por canal.
    pub provider_errors: Vec<(AudioChannelSource, String)>,
    /// Falha ao gravar no índice; os segmentos ficam pendentes e são tentados de novo.
    pub storage_error: Option<String>,
}

/// Como a sessão terminou.
#[derive(Debug)]
pub struct RecordingOutcome {
    pub finalized: FinalizedSession,
    pub ended_at: DateTime<Utc>,
    pub ingest: Option<IngestReport>,
    pub stt: Option<SequentialStats>,
    /// Falas detectadas pelo VAD, por canal (vazio sem transcrição).
    pub utterances: Vec<(AudioChannelSource, u64)>,
    pub segments_saved: usize,
    /// Problemas não fatais no encerramento (backend, ingestão, índice).
    pub warnings: Vec<String>,
}

/// Uma sessão gravando. Encerre com [`ActiveRecording::stop`]; se for descartada sem isso, o
/// `Drop` ainda para a captura e fecha o `audio.wav` (a sessão fica para `kage-core doctor`).
pub struct ActiveRecording {
    pub session_id: SessionId,
    pub session_dir: PathBuf,
    pub started_at: DateTime<Utc>,
    pub mode: CaptureMode,
    store: Arc<dyn SessionStore>,
    bus: EventBus,
    backend: Option<Box<dyn AudioCaptureBackend>>,
    worker: Option<AudioIngestWorker>,
    recognizer: Option<Arc<SequentialRecognizer>>,
    stt_events: Option<Receiver<SttStreamEvent>>,
    activity: Arc<Activity>,
    unsaved: Vec<TranscriptSegment>,
    segments_saved: usize,
}

/// Cria a sessão, liga a gravação (disco primeiro) e depois a captura.
pub async fn start(
    store: Arc<dyn SessionStore>,
    bus: EventBus,
    mut backend: Box<dyn AudioCaptureBackend>,
    request: RecordingRequest,
    transcription: Option<Transcription>,
) -> Result<ActiveRecording, RecordError> {
    let session_id = request.session_id;
    let mode = request.capture.mode;
    let started_at = Utc::now();
    let session_dir = store
        .create_session(session_id, mode, started_at, &request.metadata)
        .await?;

    let activity = Arc::new(Activity::default());
    let (sink, recognizer, stt_events): (Box<dyn AnalysisSink>, _, _) = match transcription {
        Some(t) => {
            let recognizer = Arc::new(t.recognizer);
            let segmenters = t
                .detectors
                .into_iter()
                .map(|(ch, vad)| SpeechSegmenter::new(vad, t.vad, session_id, ch))
                .collect();
            let sink = SegmentingSink {
                segmenters,
                recognizer: Arc::clone(&recognizer),
                activity: Arc::clone(&activity),
            };
            (Box::new(sink), Some(recognizer), Some(t.events))
        }
        None => (Box::new(NullAnalysisSink), None, None),
    };

    let dual = mode == CaptureMode::MeetingDualTrack;
    let (mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
    let (sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
    let mut ingest = IngestConfig::new(session_id, session_dir.clone(), mode);
    ingest.silence_watchdog_ms = request.capture.silence_tcc_watchdog_ms;
    let worker = match AudioIngestWorker::spawn(
        ingest,
        IngestInputs {
            mic: Some(mic_c),
            system: dual.then_some(sys_c),
        },
        sink,
        Some(bus.clone()),
    ) {
        Ok(w) => w,
        Err(e) => {
            // Não deixa a sessão "gravando" no índice.
            let _ = store.finalize_session(session_id, Utc::now()).await;
            return Err(e.into());
        }
    };

    let observer = request.backend_events;
    let bus_for_backend = bus.clone();
    let on_event: BackendEventSink = Arc::new(move |ev: BackendEvent| {
        if let Some(core) = ev.to_core_event(session_id) {
            bus_for_backend.publish(core);
        }
        if let Some(observer) = &observer {
            observer(ev);
        }
    });
    let sinks = CaptureSinks {
        mic: Some(mic_p),
        system: dual.then_some(sys_p),
        events: Some(on_event),
    };
    if let Err(e) = backend.start(&request.capture, sinks) {
        let _ = tokio::task::spawn_blocking(move || {
            let _ = backend.stop();
            worker.stop()
        })
        .await;
        let _ = store.finalize_session(session_id, Utc::now()).await;
        return Err(e.into());
    }

    bus.publish(CoreEvent::SessionStarted {
        session_id,
        mode,
        started_at,
        metadata: request.metadata,
    });
    Ok(ActiveRecording {
        session_id,
        session_dir,
        started_at,
        mode,
        store,
        bus,
        backend: Some(backend),
        worker: Some(worker),
        recognizer,
        stt_events,
        activity,
        unsaved: Vec::new(),
        segments_saved: 0,
    })
}

impl ActiveRecording {
    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    pub fn is_transcribing(&self) -> bool {
        self.stt_events.is_some()
    }

    /// Recolhe as frases finais prontas, grava no índice e publica `TranscriptSegmentReady`.
    /// Chame periodicamente (ex.: a cada 100–200 ms).
    pub async fn pump(&mut self) -> Pumped {
        let mut out = Pumped::default();
        if let Some(rx) = &self.stt_events {
            while let Ok(ev) = rx.try_recv() {
                if !ev.is_final {
                    if !ev.text.trim().is_empty() {
                        out.partials.push((ev.channel, ev.text));
                    }
                    continue;
                }
                if ev.is_error() {
                    out.provider_errors.push((ev.channel, ev.text));
                } else if !ev.text.trim().is_empty() {
                    let segment = ev.to_segment(self.session_id);
                    out.segments.push(segment.clone());
                    self.unsaved.push(segment);
                }
            }
        }
        if !self.unsaved.is_empty() {
            match self.store.append_segments(&self.unsaved).await {
                Ok(n) => {
                    self.segments_saved += n;
                    for segment in self.unsaved.drain(..) {
                        self.bus
                            .publish(CoreEvent::TranscriptSegmentReady { segment });
                    }
                }
                Err(e) => out.storage_error = Some(e.to_string()),
            }
        }
        out
    }

    /// Para a captura, fecha o áudio, espera as últimas frases e finaliza a sessão (FLAC +
    /// `transcript.*`). `on_progress` recebe as frases que chegam durante o encerramento.
    pub async fn stop(
        mut self,
        mut on_progress: impl FnMut(&Pumped),
    ) -> Result<RecordingOutcome, RecordError> {
        let ended_at = Utc::now();
        let mut warnings = Vec::new();

        // 1. Captura e ingestão: o Drop do sink fecha as falas abertas e as enfileira.
        let backend = self.backend.take();
        let worker = self.worker.take();
        let (backend_result, ingest_result) = tokio::task::spawn_blocking(move || {
            let b = backend.map(|mut b| b.stop());
            let w = worker.map(AudioIngestWorker::stop);
            (b, w)
        })
        .await
        .map_err(|e| RecordError::Join(e.to_string()))?;
        if let Some(Err(e)) = backend_result {
            warnings.push(format!("captura: {e}"));
        }
        let ingest = match ingest_result {
            Some(Ok(report)) => Some(report),
            Some(Err(e)) => {
                warnings.push(format!("gravação: {e} (rode `kage-core doctor`)"));
                None
            }
            None => None,
        };

        // 2. Fila de STT: termina as falas pendentes enquanto as frases vão sendo gravadas.
        let stt = match self.recognizer.take() {
            Some(recognizer) => {
                let mut finishing = tokio::task::spawn_blocking(move || {
                    Arc::try_unwrap(recognizer)
                        .map(SequentialRecognizer::finish)
                        .unwrap_or_default()
                });
                let stats = loop {
                    tokio::select! {
                        res = &mut finishing => {
                            break res.map_err(|e| RecordError::Join(e.to_string()))?;
                        }
                        _ = tokio::time::sleep(Duration::from_millis(150)) => {
                            let p = self.pump().await;
                            on_progress(&p);
                        }
                    }
                };
                Some(stats)
            }
            None => None,
        };
        let last = self.pump().await;
        on_progress(&last);
        if let Some(e) = last.storage_error {
            warnings.push(format!(
                "índice: {e}; {} frases não gravadas",
                self.unsaved.len()
            ));
        }

        // 3. Finalização: transcript.*, metadata.json, FLAC verificado e índice.
        let finalized = self
            .store
            .finalize_session(self.session_id, ended_at)
            .await?;
        if let Some(e) = &finalized.audio_conversion_error {
            warnings.push(format!("FLAC: {e} (o WAV foi mantido)"));
        }
        self.bus.publish(CoreEvent::SessionCompleted {
            session_id: self.session_id,
            completed_at: ended_at,
            session_dir: finalized.session_dir.clone(),
            audio_path: finalized.audio_path.clone().unwrap_or_default(),
            transcript_txt_path: finalized.transcript_txt_path.clone(),
            transcript_json_path: finalized.transcript_json_path.clone(),
        });
        let utterances = if stt.is_some() {
            channels_for(self.mode)
                .iter()
                .map(|&c| (c, self.activity.utterances(c)))
                .collect()
        } else {
            Vec::new()
        };
        Ok(RecordingOutcome {
            finalized,
            ended_at,
            ingest,
            stt,
            utterances,
            segments_saved: self.segments_saved,
            warnings,
        })
    }
}

impl Drop for ActiveRecording {
    /// Rede de segurança (erro ou pânico antes do `stop`): nunca deixa a captura rodando nem o
    /// `audio.wav.part` aberto.
    fn drop(&mut self) {
        if let Some(mut backend) = self.backend.take() {
            let _ = backend.stop();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::mpsc::{channel, Sender};
    use std::sync::Mutex;

    use kage_core_audio::mock::{MockAudioBackend, MockSignal, MockTrack};
    use kage_core_router::ProviderFailure;
    use kage_core_storage::{RuntimeMode, SessionStatus, SqliteSessionStore, WorkspacePaths};
    use kage_core_stt::StreamingSttSession;
    use kage_core_vad::EnergyVad;
    use uuid::Uuid;

    use super::*;

    /// Mock que entrega toda a duração antes de parar (o `stop` do mock interrompe a geração).
    struct FiniteMock(MockAudioBackend);

    impl AudioCaptureBackend for FiniteMock {
        fn backend_name(&self) -> &'static str {
            "finite-mock"
        }
        fn start(&mut self, config: &CaptureConfig, sinks: CaptureSinks) -> Result<(), AudioError> {
            self.0.start(config, sinks)
        }
        fn stop(&mut self) -> Result<(), AudioError> {
            self.0.wait_finished();
            self.0.stop()
        }
    }

    struct FailingBackend;

    impl AudioCaptureBackend for FailingBackend {
        fn backend_name(&self) -> &'static str {
            "failing"
        }
        fn start(&mut self, _: &CaptureConfig, _: CaptureSinks) -> Result<(), AudioError> {
            Err(AudioError::PermissionOrSilence("microfone negado".into()))
        }
        fn stop(&mut self) -> Result<(), AudioError> {
            Ok(())
        }
    }

    /// Reconhecedor falso: responde o final na hora, com a duração da fala no texto.
    struct EchoStt {
        channel: AudioChannelSource,
        tx: Sender<SttStreamEvent>,
        current: Option<(u64, u64, usize)>,
        reply_error: bool,
    }

    impl StreamingSttSession for EchoStt {
        fn provider_id(&self) -> &'static str {
            "echo"
        }
        fn begin_utterance(&mut self, id: u64, start_ms: u64) -> Result<(), ProviderFailure> {
            self.current = Some((id, start_ms, 0));
            Ok(())
        }
        fn push_audio(&mut self, samples: &[f32]) -> Result<(), ProviderFailure> {
            if let Some(cur) = self.current.as_mut() {
                cur.2 += samples.len();
            }
            Ok(())
        }
        fn end_utterance(&mut self) -> Result<(), ProviderFailure> {
            let (id, start_ms, n) = self.current.take().expect("fala aberta");
            let text = if self.reply_error {
                "[erro 301: Recognition request was canceled]".to_string()
            } else {
                format!("fala de {} ms", n / 16)
            };
            let _ = self.tx.send(SttStreamEvent {
                channel: self.channel,
                utterance_id: id,
                start_ms,
                end_ms: start_ms + n as u64 / 16,
                text,
                is_final: true,
                confidence: Some(0.9),
                provider: "echo".into(),
            });
            Ok(())
        }
    }

    fn store(root: &std::path::Path) -> Arc<SqliteSessionStore> {
        Arc::new(
            SqliteSessionStore::open(WorkspacePaths::from_root(
                RuntimeMode::Portable,
                root.to_path_buf(),
            ))
            .unwrap(),
        )
    }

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

    fn transcription(mode: CaptureMode, reply_error: bool) -> Transcription {
        let (results_tx, results_rx) = channel();
        let (out_tx, out_rx) = channel();
        let channels = channels_for(mode);
        let sessions: HashMap<_, _> = channels
            .iter()
            .map(|&ch| {
                let stt = EchoStt {
                    channel: ch,
                    tx: results_tx.clone(),
                    current: None,
                    reply_error,
                };
                (ch, stt)
            })
            .collect();
        let vad = VadConfig::meeting_default();
        Transcription {
            recognizer: SequentialRecognizer::spawn(sessions, results_rx, out_tx),
            events: out_rx,
            vad,
            detectors: channels
                .iter()
                .map(|&ch| {
                    let d: Box<dyn VoiceActivityDetector> =
                        Box::new(EnergyVad::new(vad.window_samples));
                    (ch, d)
                })
                .collect(),
        }
    }

    fn request(mode: CaptureMode, title: &str) -> RecordingRequest {
        RecordingRequest {
            session_id: Uuid::new_v4(),
            metadata: SessionMetadata {
                title: Some(title.into()),
                language_hint: Some("pt-BR".into()),
                ..SessionMetadata::default()
            },
            capture: CaptureConfig {
                mode,
                ..CaptureConfig::default()
            },
            backend_events: None,
        }
    }

    #[tokio::test]
    async fn dual_track_session_records_transcribes_and_finalizes() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let bus = EventBus::new(64);
        let mut events = bus.subscribe();
        let backend = FiniteMock(MockAudioBackend::new(
            Some(sine(48_000, 1)),
            Some(sine(44_100, 2)),
            Duration::from_secs(2),
        ));

        let rec = start(
            store.clone(),
            bus.clone(),
            Box::new(backend),
            request(CaptureMode::MeetingDualTrack, "Reunião de teste"),
            Some(transcription(CaptureMode::MeetingDualTrack, false)),
        )
        .await
        .unwrap();
        assert!(
            rec.session_dir.join("audio.wav.part").exists(),
            "disco primeiro"
        );
        let session_id = rec.session_id;

        let progress = Mutex::new(0usize);
        let outcome = rec
            .stop(|p| *progress.lock().unwrap() += p.segments.len())
            .await
            .unwrap();

        // Um tom contínuo vira uma fala por canal, fechada no fim da ingestão.
        assert_eq!(outcome.segments_saved, 2, "{outcome:?}");
        assert_eq!(*progress.lock().unwrap(), 2);
        assert_eq!(outcome.finalized.segment_count, 2);
        let stt = outcome.stt.unwrap();
        assert_eq!((stt.submitted, stt.finals, stt.timeouts), (2, 2, 0));
        assert!(stt.live >= 1, "a primeira fala sai ao vivo: {stt:?}");
        assert_eq!(
            outcome.utterances,
            [
                (AudioChannelSource::LocalMic, 1),
                (AudioChannelSource::SystemAudio, 1)
            ]
        );
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        let ingest = outcome.ingest.unwrap();
        assert_eq!(ingest.recording.channels, 2);
        assert_eq!(ingest.dropped_frames, 0);

        let dir = &outcome.finalized.session_dir;
        assert_eq!(
            outcome.finalized.audio_path.as_deref(),
            Some(dir.join("audio.flac").as_path())
        );
        assert!(!dir.join("audio.wav.part").exists());
        let txt = std::fs::read_to_string(&outcome.finalized.transcript_txt_path).unwrap();
        assert_eq!(txt.matches("fala de").count(), 2, "{txt}");

        let sessions = store.list_sessions(10, 0).await.unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].status, SessionStatus::Completed);
        assert_eq!(sessions[0].segment_count, 2);

        let mut kinds = Vec::new();
        while let Ok(ev) = events.try_recv() {
            kinds.push(match ev {
                CoreEvent::SessionStarted { session_id: id, .. } => {
                    assert_eq!(id, session_id);
                    "started"
                }
                CoreEvent::TranscriptSegmentReady { segment } => {
                    assert_eq!(segment.session_id, session_id);
                    "segment"
                }
                CoreEvent::SessionCompleted { session_id: id, .. } => {
                    assert_eq!(id, session_id);
                    "completed"
                }
                _ => "other",
            });
        }
        assert_eq!(kinds, ["started", "segment", "segment", "completed"]);
    }

    #[tokio::test]
    async fn mic_only_session_without_transcription_keeps_the_audio() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let backend = FiniteMock(MockAudioBackend::new(
            Some(sine(48_000, 1)),
            None,
            Duration::from_secs(1),
        ));
        let rec = start(
            store.clone(),
            EventBus::new(16),
            Box::new(backend),
            request(CaptureMode::MicOnly, "Só áudio"),
            None,
        )
        .await
        .unwrap();
        assert!(!rec.is_transcribing());
        let outcome = rec.stop(|_| {}).await.unwrap();

        assert_eq!(outcome.segments_saved, 0);
        assert!(outcome.stt.is_none());
        let ingest = outcome.ingest.unwrap();
        assert_eq!(ingest.recording.channels, 1);
        assert_eq!(ingest.recording.frames, 48_000);
        assert!(outcome.finalized.audio_path.unwrap().exists());
    }

    #[tokio::test]
    async fn provider_errors_are_reported_but_never_saved_as_speech() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let backend = FiniteMock(MockAudioBackend::new(
            Some(sine(48_000, 1)),
            None,
            Duration::from_secs(1),
        ));
        let rec = start(
            store.clone(),
            EventBus::new(16),
            Box::new(backend),
            request(CaptureMode::MicOnly, "Erros"),
            Some(transcription(CaptureMode::MicOnly, true)),
        )
        .await
        .unwrap();
        let errors = Mutex::new(Vec::new());
        let outcome = rec
            .stop(|p| errors.lock().unwrap().extend(p.provider_errors.clone()))
            .await
            .unwrap();

        // A fala ao vivo falha e é refeita inteira uma vez; as duas tentativas falham.
        assert_eq!(outcome.segments_saved, 0);
        let stt = outcome.stt.unwrap();
        assert_eq!((stt.submitted, stt.live, stt.provider_errors), (2, 1, 2));
        let errors = errors.into_inner().unwrap();
        assert_eq!(errors.len(), 2);
        assert!(errors
            .iter()
            .all(|(ch, text)| *ch == AudioChannelSource::LocalMic && text.contains("301")));
    }

    #[tokio::test]
    async fn capture_failure_closes_the_session_instead_of_leaving_it_recording() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let err = start(
            store.clone(),
            EventBus::new(16),
            Box::new(FailingBackend),
            request(CaptureMode::MeetingDualTrack, "Sem permissão"),
            None,
        )
        .await
        .err()
        .expect("a captura falhou");
        assert!(matches!(err, RecordError::Audio(_)), "{err}");

        let sessions = store.list_sessions(10, 0).await.unwrap();
        assert_eq!(sessions.len(), 1);
        assert_ne!(sessions[0].status, SessionStatus::Recording);
        assert!(!sessions[0].dir_path.join("audio.wav.part").exists());
    }
}
