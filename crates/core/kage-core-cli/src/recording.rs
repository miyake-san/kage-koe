//! Orquestrador de uma sessão de gravação: o coração do `kage-core record`.
//!
//! ```text
//! create_session ─▶ AudioIngestWorker (audio.wav.part, disco primeiro) ◀── backend de captura
//!                        └─▶ SegmentingSink: VAD por canal ─▶ [bleed gate no mic] ─▶ SequentialRecognizer
//!                                                                  └─▶ pump(): append_segments + bus
//! stop(): backend → ingestão (audio.wav) → fila de STT → finalize_session (FLAC + transcript)
//! ```
//!
//! Independente de SO e de provedor: recebe o backend (`MacProcessTapBackend`, mock nos testes),
//! a fila de reconhecimento já montada e um detector de VAD por canal. A transcrição é opcional:
//! sem ela, a sessão grava só o áudio. Falhas do STT ou do índice nunca param a gravação.
//!
//! Em `MeetingDualTrack`, o [bleed gate](crate::bleed) segura cada fala do mic até decidir se ela é
//! voz própria ou só o alto-falante vazando no mic; as descartadas não chegam ao reconhecedor.
//! O áudio em disco não muda: o gate só filtra o que vai para a transcrição.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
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
use kage_core_storage::{FinalizedSession, SessionLease, SessionStore, StorageError};
use kage_core_stt::{SequentialRecognizer, SequentialStats, SttStreamEvent};
use kage_core_vad::{SegmentEvent, SpeechSegmenter, VadConfig, VoiceActivityDetector};
use thiserror::Error;

use crate::bleed::{BleedGateConfig, GateAction, MicBleedFilter};
use crate::speech_text::has_speech;

/// Idioma de cada canal: `mic` é "Você" (`--lang`), `remote` é "Remoto" (`--lang-remote`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelLanguages {
    pub mic: String,
    pub remote: String,
}

impl ChannelLanguages {
    /// `remote = None` usa o idioma do mic nos dois canais.
    pub fn new(mic: impl Into<String>, remote: Option<String>) -> Self {
        let mic = mic.into();
        let remote = remote.unwrap_or_else(|| mic.clone());
        Self { mic, remote }
    }

    /// O mesmo idioma nos dois canais.
    pub fn uniform(lang: impl Into<String>) -> Self {
        Self::new(lang, None)
    }

    /// Locale do reconhecedor de um canal. `Mixed` (importação mono) usa o idioma principal.
    pub fn for_channel(&self, channel: AudioChannelSource) -> &str {
        match channel {
            AudioChannelSource::SystemAudio => &self.remote,
            AudioChannelSource::LocalMic | AudioChannelSource::Mixed => &self.mic,
        }
    }

    /// Idiomas distintos usados por estes canais, na ordem (para checar cada um uma vez só).
    pub fn distinct_for(&self, channels: &[AudioChannelSource]) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for &ch in channels {
            let lang = self.for_channel(ch);
            if !out.contains(&lang) {
                out.push(lang);
            }
        }
        out
    }

    /// `language_hint` da sessão (um só por sessão no `SessionMetadata`): o idioma do primeiro
    /// canal gravado, que é o mic ("Você") no dual-track e o único canal no mono.
    pub fn session_hint(&self, channels: &[AudioChannelSource]) -> String {
        channels
            .first()
            .map_or(self.mic.as_str(), |&ch| self.for_channel(ch))
            .to_string()
    }
}

/// Monta uma sessão de reconhecimento por canal, cada uma com o locale do seu canal.
/// `make(locale, canal)` é o construtor do provedor (Apple Speech no macOS, falso nos testes).
pub fn sessions_by_channel<S, E>(
    languages: &ChannelLanguages,
    channels: &[AudioChannelSource],
    mut make: impl FnMut(&str, AudioChannelSource) -> Result<S, E>,
) -> Result<HashMap<AudioChannelSource, S>, E> {
    channels
        .iter()
        .map(|&ch| make(languages.for_channel(ch), ch).map(|s| (ch, s)))
        .collect()
}

#[derive(Debug, Error)]
pub enum RecordError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Audio(#[from] AudioError),
    #[error("tarefa interna abortada: {0}")]
    Join(String),
    /// A gravação em disco morreu e o `audio.wav.part` ficou aberto. A sessão continua como
    /// `recording` no storage, para o `recover_on_startup` reparar o áudio.
    #[error(
        "a gravação do áudio falhou: {reason}. O que foi gravado até ali está em {}; depois de 30 s, \
         recupere com `kage-core doctor`",
        .part.display()
    )]
    AudioIncomplete { reason: String, part: PathBuf },
}

/// O áudio ainda sendo gravado (ou que não pôde ser fechado) de uma sessão.
pub(crate) fn part_path(session_dir: &Path) -> PathBuf {
    session_dir.join("audio.wav.part")
}

/// Trava a sessão contra a recuperação (chame antes do `create_session`). Se não der, a sessão segue
/// sem a trava: gravar vale mais que a proteção.
pub(crate) fn hold_session(
    store: &dyn SessionStore,
    session_id: SessionId,
) -> Option<SessionLease> {
    store
        .hold_session(session_id)
        .inspect_err(|e| tracing::warn!(%session_id, "sessão sem trava de uso: {e}"))
        .ok()
}

/// Tira do estado "gravando" uma sessão que não chegou a começar; com o `.part` por reparar, isso
/// fica para o `recover_on_startup`.
async fn close_unstarted(store: &dyn SessionStore, session_id: SessionId, session_dir: &Path) {
    if !part_path(session_dir).exists() {
        let _ = store.finalize_session(session_id, Utc::now()).await;
    }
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
    /// Bleed gate do mic (`None` = desligado). Só roda em `MeetingDualTrack`.
    pub bleed_gate: Option<BleedGateConfig>,
}

/// Atividade de fala vista pelo VAD (para a interface; atualizada pela thread de ingestão).
#[derive(Debug, Default)]
pub struct Activity {
    mic_speaking: AtomicBool,
    system_speaking: AtomicBool,
    mic_utterances: AtomicU64,
    system_utterances: AtomicU64,
    vad_errors: AtomicU64,
    bleed_discarded: AtomicU64,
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

    /// Falas do mic descartadas pelo bleed gate até agora.
    pub fn bleed_discarded(&self) -> u64 {
        self.bleed_discarded.load(Ordering::Relaxed)
    }
}

/// Recebe o áudio de análise (16 kHz mono por canal), segmenta e enfileira as falas.
struct SegmentingSink {
    segmenters: Vec<SpeechSegmenter<Box<dyn VoiceActivityDetector>>>,
    recognizer: Arc<SequentialRecognizer>,
    activity: Arc<Activity>,
    /// Bleed gate das falas do mic (só no dual-track).
    bleed: Option<MicBleedFilter>,
}

impl SegmentingSink {
    fn handle(&mut self, channel: AudioChannelSource, events: Vec<SegmentEvent>) {
        let (speaking, utterances) = self.activity.slots(channel);
        for event in &events {
            match event {
                SegmentEvent::Started { .. } => {
                    speaking.store(true, Ordering::Relaxed);
                    utterances.fetch_add(1, Ordering::Relaxed);
                }
                SegmentEvent::Continued { .. } => {}
                SegmentEvent::Ended { .. } => speaking.store(false, Ordering::Relaxed),
            }
        }
        if channel == AudioChannelSource::LocalMic {
            if let Some(gate) = self.bleed.as_mut() {
                let actions = gate.on_mic_events(events);
                self.apply(actions);
                return;
            }
        }
        for event in events {
            match event {
                // Ao vivo quando o reconhecedor está livre (parciais enquanto a pessoa fala);
                // senão a fila guarda o áudio até chegar a vez.
                SegmentEvent::Started { start_ms, samples } => {
                    self.recognizer.begin(channel, start_ms, samples);
                }
                SegmentEvent::Continued { samples } => self.recognizer.push(channel, samples),
                SegmentEvent::Ended { chunk } => self.recognizer.end(chunk),
            }
        }
    }

    /// Aplica as decisões do bleed gate às falas do mic.
    fn apply(&self, actions: Vec<GateAction>) {
        let mic = AudioChannelSource::LocalMic;
        for action in actions {
            match action {
                GateAction::Begin { start_ms, samples } => {
                    self.recognizer.begin(mic, start_ms, samples);
                }
                GateAction::Push(samples) => self.recognizer.push(mic, samples),
                GateAction::End(chunk) => self.recognizer.end(chunk),
                GateAction::Submit(chunk) => self.recognizer.submit(chunk),
                GateAction::Discard(_) => {
                    self.activity
                        .bleed_discarded
                        .fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

impl AnalysisSink for SegmentingSink {
    fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], stream_ms: u64) {
        // Energia primeiro: com ela o gate pode liberar falas do mic que esperavam o sistema.
        if let Some(gate) = self.bleed.as_mut() {
            let actions = gate.push_audio(channel, samples, stream_ms);
            self.apply(actions);
        }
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
        if let Some(gate) = self.bleed.as_mut() {
            let actions = gate.finish();
            self.apply(actions);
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
    /// Canais cuja última fala terminou sem texto (erro do provedor ou final sem fala): a legenda
    /// parcial dela, se estiver na tela, não será substituída por uma frase.
    pub ended_without_text: Vec<AudioChannelSource>,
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
    /// `None` sem transcrição, ou quando o prazo do [`ActiveRecording::stop_within`] estourou.
    pub stt: Option<SequentialStats>,
    /// Falas detectadas pelo VAD, por canal (vazio sem transcrição).
    pub utterances: Vec<(AudioChannelSource, u64)>,
    /// Falas do mic descartadas pelo bleed gate (`None` = gate desligado ou fora do dual-track).
    pub bleed_discarded: Option<u64>,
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
    bleed_gate: bool,
    /// Idioma de cada canal, gravado em cada segmento (`None` = segmentos sem idioma).
    languages: Option<ChannelLanguages>,
    unsaved: Vec<TranscriptSegment>,
    segments_saved: usize,
    /// Solto por último: o `Drop` fecha o áudio antes de os campos serem largados.
    _lease: Option<SessionLease>,
}

/// Cria a sessão, liga a gravação (disco primeiro) e depois a captura.
///
/// Os segmentos saem sem idioma (`language = None`); para gravar o locale de cada canal, use
/// [`start_with_languages`].
pub async fn start(
    store: Arc<dyn SessionStore>,
    bus: EventBus,
    backend: Box<dyn AudioCaptureBackend>,
    request: RecordingRequest,
    transcription: Option<Transcription>,
) -> Result<ActiveRecording, RecordError> {
    let lease = hold_session(store.as_ref(), request.session_id);
    start_held(store, bus, backend, request, transcription, None, lease).await
}

/// Como [`start`], e cada segmento leva o idioma do seu canal (`languages.for_channel`): o
/// `--lang` nas falas de "Você" e o `--lang-remote` nas de "Remoto". Passe os mesmos
/// `languages` com que as sessões do reconhecedor foram montadas ([`sessions_by_channel`]).
pub async fn start_with_languages(
    store: Arc<dyn SessionStore>,
    bus: EventBus,
    backend: Box<dyn AudioCaptureBackend>,
    request: RecordingRequest,
    transcription: Option<Transcription>,
    languages: ChannelLanguages,
) -> Result<ActiveRecording, RecordError> {
    let lease = hold_session(store.as_ref(), request.session_id);
    start_held(
        store,
        bus,
        backend,
        request,
        transcription,
        Some(languages),
        lease,
    )
    .await
}

/// Como [`start_with_languages`], para quem já pegou a trava da sessão ([`hold_session`]) e guarda um
/// clone dela para além da gravação.
pub(crate) async fn start_held(
    store: Arc<dyn SessionStore>,
    bus: EventBus,
    mut backend: Box<dyn AudioCaptureBackend>,
    request: RecordingRequest,
    transcription: Option<Transcription>,
    languages: Option<ChannelLanguages>,
    lease: Option<SessionLease>,
) -> Result<ActiveRecording, RecordError> {
    let session_id = request.session_id;
    let mode = request.capture.mode;
    let started_at = Utc::now();
    let session_dir = store
        .create_session(session_id, mode, started_at, &request.metadata)
        .await?;

    let activity = Arc::new(Activity::default());
    let dual = mode == CaptureMode::MeetingDualTrack;
    let mut bleed_gate = false;
    let (sink, recognizer, stt_events): (Box<dyn AnalysisSink>, _, _) = match transcription {
        Some(t) => {
            let recognizer = Arc::new(t.recognizer);
            let segmenters = t
                .detectors
                .into_iter()
                .map(|(ch, vad)| SpeechSegmenter::new(vad, t.vad, session_id, ch))
                .collect();
            // Sem o canal do sistema não há com o que comparar: no mic-only o gate não roda.
            let bleed = t
                .bleed_gate
                .filter(|_| dual)
                .map(|config| MicBleedFilter::new(config, t.vad.sample_rate_hz));
            bleed_gate = bleed.is_some();
            let sink = SegmentingSink {
                segmenters,
                recognizer: Arc::clone(&recognizer),
                activity: Arc::clone(&activity),
                bleed,
            };
            (Box::new(sink), Some(recognizer), Some(t.events))
        }
        None => (Box::new(NullAnalysisSink), None, None),
    };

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
            close_unstarted(store.as_ref(), session_id, &session_dir).await;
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
        close_unstarted(store.as_ref(), session_id, &session_dir).await;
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
        bleed_gate,
        languages,
        unsaved: Vec::new(),
        segments_saved: 0,
        _lease: lease,
    })
}

impl ActiveRecording {
    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    /// O bleed gate está filtrando as falas do mic nesta sessão.
    pub fn is_bleed_gated(&self) -> bool {
        self.bleed_gate
    }

    pub fn is_transcribing(&self) -> bool {
        self.stt_events.is_some()
    }

    /// Por que o áudio parou de ir para o disco (disco cheio, pânico), se parou. Consulte junto com
    /// o [`Self::pump`]: a partir daí nada mais é gravado, e a sessão deve ser encerrada.
    pub fn audio_failure(&self) -> Option<&str> {
        self.worker.as_ref().and_then(AudioIngestWorker::failure)
    }

    /// Recolhe as frases finais prontas, grava no índice e publica `TranscriptSegmentReady`.
    /// Chame periodicamente (ex.: a cada 100–200 ms).
    pub async fn pump(&mut self) -> Pumped {
        let mut out = Pumped::default();
        if let Some(rx) = &self.stt_events {
            while let Ok(ev) = rx.try_recv() {
                if !ev.is_final {
                    if has_speech(&ev.text) {
                        out.ended_without_text.retain(|c| *c != ev.channel);
                        out.partials.push((ev.channel, ev.text));
                    }
                    continue;
                }
                if ev.is_error() || !has_speech(&ev.text) {
                    out.ended_without_text.push(ev.channel);
                }
                if ev.is_error() {
                    out.provider_errors.push((ev.channel, ev.text));
                } else if has_speech(&ev.text) {
                    let language = self.languages.as_ref().map(|l| l.for_channel(ev.channel));
                    let segment = ev.to_segment_in(self.session_id, language);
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
    ///
    /// Os avisos do resultado também saem como `SessionWarning`, antes do `SessionCompleted`.
    /// Se o áudio não pôde ser fechado, devolve [`RecordError::AudioIncomplete`] e não finaliza.
    pub async fn stop(
        self,
        on_progress: impl FnMut(&Pumped),
    ) -> Result<RecordingOutcome, RecordError> {
        self.stop_within(None, &mut Vec::new(), on_progress).await
    }

    /// Como [`Self::stop`], com um prazo total para as últimas frases, contado depois de o áudio
    /// estar fechado. Estourado, a sessão termina com as que houver, e o reconhecedor é abandonado
    /// (acompanhe-o com `SequentialRecognizer::monitor`). A parada do backend não tem prazo.
    ///
    /// `warnings` recebe os avisos conforme aparecem: sobrevivem a um erro ou pânico no meio.
    pub async fn stop_within(
        mut self,
        stt_timeout: Option<Duration>,
        warnings: &mut Vec<String>,
        mut on_progress: impl FnMut(&Pumped),
    ) -> Result<RecordingOutcome, RecordError> {
        let ended_at = Utc::now();
        let mut audio_error = None;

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
            self.warn(warnings, format!("captura: {e}"));
        }
        let ingest = match ingest_result {
            Some(Ok(report)) => Some(report),
            Some(Err(e)) => {
                audio_error = Some(e.to_string());
                None
            }
            None => None,
        };

        // 2. Fila de STT: termina as falas pendentes enquanto as frases vão sendo gravadas.
        let transcribed = self.recognizer.is_some();
        let stt = match self.recognizer.take() {
            Some(recognizer) => {
                let monitor = recognizer.monitor();
                let deadline = stt_timeout.map(|t| tokio::time::Instant::now() + t);
                let mut finishing = tokio::task::spawn_blocking(move || {
                    // Falha se a análise abandonada pela ingestão ainda o segura.
                    Arc::try_unwrap(recognizer)
                        .ok()
                        .map(SequentialRecognizer::finish)
                });
                let drained = loop {
                    tokio::select! {
                        res = &mut finishing => {
                            match res.map_err(|e| RecordError::Join(e.to_string()))? {
                                Some(stats) => break Ok(stats),
                                None => break Err("a análise do áudio não terminou".to_string()),
                            }
                        }
                        _ = tokio::time::sleep(Duration::from_millis(150)) => {
                            let p = self.pump().await;
                            on_progress(&p);
                        }
                    }
                    if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                        break Err(format!(
                            "a transcrição não terminou em {} s depois do fim da gravação",
                            stt_timeout.unwrap_or_default().as_secs_f32()
                        ));
                    }
                };
                match drained {
                    Ok(stats) => Some(stats),
                    Err(reason) => {
                        monitor.abandon();
                        self.warn(
                            warnings,
                            format!(
                                "{reason}; as últimas frases podem faltar (para refazê-las a partir \
                                 do áudio: `kage-core transcribe --session {}`)",
                                self.session_id
                            ),
                        );
                        None
                    }
                }
            }
            None => None,
        };
        let last = self.pump().await;
        on_progress(&last);
        if let Some(e) = last.storage_error {
            self.warn(
                warnings,
                format!("índice: {e}; {} frases não gravadas", self.unsaved.len()),
            );
        }

        // As frases já estão no índice: a recuperação do áudio as reaproveita.
        if let Some(reason) = audio_error {
            let part = part_path(&self.session_dir);
            if part.exists() {
                return Err(RecordError::AudioIncomplete { reason, part });
            }
            self.warn(
                warnings,
                format!("gravação: {reason} (rode `kage-core doctor`)"),
            );
        }

        // 3. Finalização: transcript.*, metadata.json, FLAC verificado e índice.
        let finalized = self
            .store
            .finalize_session(self.session_id, ended_at)
            .await?;
        if let Some(e) = &finalized.audio_conversion_error {
            self.warn(warnings, format!("FLAC: {e} (o WAV foi mantido)"));
        }
        self.bus.publish(CoreEvent::SessionCompleted {
            session_id: self.session_id,
            completed_at: ended_at,
            session_dir: finalized.session_dir.clone(),
            audio_path: finalized.audio_path.clone().unwrap_or_default(),
            transcript_txt_path: finalized.transcript_txt_path.clone(),
            transcript_json_path: finalized.transcript_json_path.clone(),
        });
        let utterances = if transcribed {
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
            bleed_discarded: self.bleed_gate.then(|| self.activity.bleed_discarded()),
            segments_saved: self.segments_saved,
            warnings: warnings.clone(),
        })
    }

    fn warn(&self, warnings: &mut Vec<String>, message: String) {
        self.bus.publish(CoreEvent::SessionWarning {
            session_id: self.session_id,
            message: message.clone(),
        });
        warnings.push(message);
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

    /// O que o reconhecedor falso responde no fim de cada fala.
    #[derive(Clone, Copy)]
    enum Reply {
        /// `[locale] fala de N ms`.
        Echo,
        /// Um erro do provedor (`[erro 301: …]`).
        Error,
        /// No mic, uma legenda parcial e depois o final com este texto; nos outros canais, `Echo`.
        Mic(&'static str),
    }

    /// Reconhecedor falso: responde o final na hora, com o locale e a duração da fala no texto.
    struct EchoStt {
        channel: AudioChannelSource,
        locale: String,
        tx: Sender<SttStreamEvent>,
        current: Option<(u64, u64, usize)>,
        reply: Reply,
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
            let event = |text: String, is_final: bool| SttStreamEvent {
                channel: self.channel,
                utterance_id: id,
                start_ms,
                end_ms: start_ms + n as u64 / 16,
                text,
                is_final,
                confidence: Some(0.9),
                provider: "echo".into(),
            };
            let text = match self.reply {
                Reply::Error => "[erro 301: Recognition request was canceled]".to_string(),
                Reply::Mic(text) if self.channel == AudioChannelSource::LocalMic => {
                    let _ = self.tx.send(event(text.to_string(), false));
                    text.to_string()
                }
                Reply::Echo | Reply::Mic(_) => format!("[{}] fala de {} ms", self.locale, n / 16),
            };
            let _ = self.tx.send(event(text, true));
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
        tone(rate, channels, 0.5)
    }

    fn tone(rate: u32, channels: u16, amplitude: f32) -> MockTrack {
        MockTrack {
            signal: MockSignal::Sine {
                freq_hz: 440.0,
                amplitude,
            },
            sample_rate_hz: rate,
            channels,
        }
    }

    fn transcription(mode: CaptureMode, reply: Reply) -> Transcription {
        transcription_with(
            mode,
            reply,
            &ChannelLanguages::uniform("pt-BR"),
            Some(BleedGateConfig::default()),
        )
    }

    fn transcription_with(
        mode: CaptureMode,
        reply: Reply,
        languages: &ChannelLanguages,
        bleed_gate: Option<BleedGateConfig>,
    ) -> Transcription {
        let (results_tx, results_rx) = channel();
        let (out_tx, out_rx) = channel();
        let channels = channels_for(mode);
        let sessions = sessions_by_channel(languages, channels, |locale, ch| {
            Ok::<_, ProviderFailure>(EchoStt {
                channel: ch,
                locale: locale.to_string(),
                tx: results_tx.clone(),
                current: None,
                reply,
            })
        })
        .unwrap();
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
            bleed_gate,
        }
    }

    /// Grava 2 s com o mic e o sistema nas amplitudes dadas e devolve o resultado e o transcript.
    async fn record_tones(
        mic_amplitude: f32,
        system_amplitude: Option<f32>,
        languages: &ChannelLanguages,
        bleed_gate: Option<BleedGateConfig>,
    ) -> (RecordingOutcome, String) {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let mode = if system_amplitude.is_some() {
            CaptureMode::MeetingDualTrack
        } else {
            CaptureMode::MicOnly
        };
        let backend = FiniteMock(MockAudioBackend::new(
            Some(tone(48_000, 1, mic_amplitude)),
            system_amplitude.map(|a| tone(48_000, 2, a)),
            Duration::from_secs(2),
        ));
        let rec = start_with_languages(
            store,
            EventBus::new(64),
            Box::new(backend),
            request(mode, "Bleed"),
            Some(transcription_with(mode, Reply::Echo, languages, bleed_gate)),
            languages.clone(),
        )
        .await
        .unwrap();
        let outcome = rec.stop(|_| {}).await.unwrap();
        let txt = std::fs::read_to_string(&outcome.finalized.transcript_txt_path).unwrap();
        (outcome, txt)
    }

    #[tokio::test]
    async fn bleed_gate_drops_the_speaker_echo_on_the_mic_and_keeps_the_remote() {
        // Sem fone: o mic só capta o alto-falante, 20 dB abaixo do sistema (razão 0,1 < 0,25).
        let (outcome, txt) = record_tones(
            0.05,
            Some(0.5),
            &ChannelLanguages::uniform("pt-BR"),
            Some(BleedGateConfig::default()),
        )
        .await;

        assert_eq!(outcome.bleed_discarded, Some(1), "{outcome:?}");
        assert_eq!(outcome.segments_saved, 1, "{txt}");
        assert!(txt.contains("Remoto:") && !txt.contains("Você:"), "{txt}");
        // O VAD viu as duas falas; só a do sistema foi ao reconhecedor.
        assert_eq!(
            outcome.utterances,
            [
                (AudioChannelSource::LocalMic, 1),
                (AudioChannelSource::SystemAudio, 1)
            ]
        );
        assert_eq!(outcome.stt.unwrap().submitted, 1);
        // O áudio em disco não muda: as duas trilhas inteiras.
        assert_eq!(outcome.ingest.unwrap().recording.channels, 2);
    }

    #[tokio::test]
    async fn without_the_bleed_gate_the_echo_becomes_a_you_segment() {
        let (outcome, txt) =
            record_tones(0.05, Some(0.5), &ChannelLanguages::uniform("pt-BR"), None).await;

        assert_eq!(outcome.bleed_discarded, None);
        assert_eq!(outcome.segments_saved, 2, "{txt}");
        assert!(txt.contains("Você:") && txt.contains("Remoto:"), "{txt}");
    }

    #[tokio::test]
    async fn loud_mic_with_the_system_active_passes_the_bleed_gate() {
        // Fala simultânea real: o mic no mesmo nível do sistema.
        let (outcome, txt) = record_tones(
            0.5,
            Some(0.5),
            &ChannelLanguages::uniform("pt-BR"),
            Some(BleedGateConfig::default()),
        )
        .await;

        assert_eq!(outcome.bleed_discarded, Some(0));
        assert_eq!(outcome.segments_saved, 2, "{txt}");
        assert!(txt.contains("Você:"), "{txt}");
    }

    #[tokio::test]
    async fn mic_only_never_runs_the_bleed_gate() {
        let (outcome, txt) = record_tones(
            0.05,
            None,
            &ChannelLanguages::uniform("pt-BR"),
            Some(BleedGateConfig::default()),
        )
        .await;

        assert_eq!(outcome.bleed_discarded, None);
        assert_eq!(outcome.segments_saved, 1, "{txt}");
        assert!(txt.contains("Você:"), "{txt}");
    }

    #[tokio::test]
    async fn each_channel_is_recognized_in_its_own_language() {
        let languages = ChannelLanguages::new("pt-BR", Some("en-US".into()));
        let (outcome, txt) = record_tones(0.5, Some(0.5), &languages, None).await;

        assert_eq!(outcome.segments_saved, 2, "{txt}");
        let line = |label: &str| {
            txt.lines()
                .find(|l| l.contains(label))
                .unwrap_or_else(|| panic!("sem {label} em {txt}"))
                .to_string()
        };
        assert!(line("Você:").contains("[pt-BR]"), "{txt}");
        assert!(line("Remoto:").contains("[en-US]"), "{txt}");
    }

    /// (canal, idioma) dos segmentos de um `transcript.json`.
    fn segment_languages(outcome: &RecordingOutcome) -> Vec<(AudioChannelSource, Option<String>)> {
        let file: kage_core_storage::TranscriptFile = serde_json::from_slice(
            &std::fs::read(&outcome.finalized.transcript_json_path).unwrap(),
        )
        .unwrap();
        let mut out: Vec<_> = file
            .segments
            .into_iter()
            .map(|s| (s.channel, s.language))
            .collect();
        out.sort_by_key(|(ch, _)| *ch == AudioChannelSource::SystemAudio);
        out
    }

    /// "Você" com `--lang pt-BR` e "Remoto" com `--lang-remote en-US`: o idioma de cada canal vai
    /// no segmento publicado no barramento e no gravado (índice → `transcript.json`).
    #[tokio::test]
    async fn each_segment_carries_the_language_of_its_channel() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let bus = EventBus::new(64);
        let mut events = bus.subscribe();
        let languages = ChannelLanguages::new("pt-BR", Some("en-US".into()));
        let mode = CaptureMode::MeetingDualTrack;
        let backend = FiniteMock(MockAudioBackend::new(
            Some(sine(48_000, 1)),
            Some(sine(48_000, 2)),
            Duration::from_secs(2),
        ));
        let rec = start_with_languages(
            store.clone(),
            bus.clone(),
            Box::new(backend),
            request(mode, "Idiomas"),
            Some(transcription_with(mode, Reply::Echo, &languages, None)),
            languages,
        )
        .await
        .unwrap();
        let outcome = rec.stop(|_| {}).await.unwrap();
        assert_eq!(outcome.segments_saved, 2);

        let mut on_bus = Vec::new();
        while let Ok(ev) = events.try_recv() {
            if let CoreEvent::TranscriptSegmentReady { segment } = ev {
                on_bus.push((segment.channel, segment.language));
            }
        }
        on_bus.sort_by_key(|(ch, _)| *ch == AudioChannelSource::SystemAudio);
        assert_eq!(on_bus, segment_languages(&outcome));
        assert_eq!(
            on_bus,
            [
                (AudioChannelSource::LocalMic, Some("pt-BR".to_string())),
                (AudioChannelSource::SystemAudio, Some("en-US".to_string())),
            ]
        );
    }

    #[tokio::test]
    async fn start_without_languages_leaves_segments_without_language() {
        let root = tempfile::tempdir().unwrap();
        let backend = FiniteMock(MockAudioBackend::new(
            Some(sine(48_000, 1)),
            None,
            Duration::from_secs(1),
        ));
        let rec = start(
            store(root.path()),
            EventBus::new(16),
            Box::new(backend),
            request(CaptureMode::MicOnly, "Sem idioma"),
            Some(transcription(CaptureMode::MicOnly, Reply::Echo)),
        )
        .await
        .unwrap();
        let outcome = rec.stop(|_| {}).await.unwrap();
        assert_eq!(outcome.segments_saved, 1);
        assert_eq!(
            segment_languages(&outcome),
            [(AudioChannelSource::LocalMic, None)]
        );
    }

    #[test]
    fn channel_languages_pick_the_locale_per_channel() {
        let same = ChannelLanguages::new("pt-BR", None);
        assert_eq!(same.for_channel(AudioChannelSource::SystemAudio), "pt-BR");
        assert_eq!(
            same.distinct_for(channels_for(CaptureMode::MeetingDualTrack)),
            ["pt-BR"]
        );

        let split = ChannelLanguages::new("pt-BR", Some("en-US".into()));
        assert_eq!(split.for_channel(AudioChannelSource::LocalMic), "pt-BR");
        assert_eq!(split.for_channel(AudioChannelSource::SystemAudio), "en-US");
        assert_eq!(split.for_channel(AudioChannelSource::Mixed), "pt-BR");
        assert_eq!(
            split.distinct_for(channels_for(CaptureMode::MeetingDualTrack)),
            ["pt-BR", "en-US"]
        );
        assert_eq!(
            split.distinct_for(channels_for(CaptureMode::MicOnly)),
            ["pt-BR"]
        );
        // Um `language_hint` por sessão: o do primeiro canal gravado.
        assert_eq!(
            split.session_hint(channels_for(CaptureMode::MeetingDualTrack)),
            "pt-BR"
        );
        assert_eq!(
            split.session_hint(&[AudioChannelSource::SystemAudio]),
            "en-US"
        );

        let mut asked = Vec::new();
        let sessions = sessions_by_channel(
            &split,
            channels_for(CaptureMode::MeetingDualTrack),
            |locale, ch| {
                asked.push((ch, locale.to_string()));
                Ok::<_, ()>(locale.to_string())
            },
        )
        .unwrap();
        assert_eq!(sessions[&AudioChannelSource::LocalMic], "pt-BR");
        assert_eq!(sessions[&AudioChannelSource::SystemAudio], "en-US");
        assert_eq!(asked.len(), 2);
        // O primeiro erro do construtor interrompe a montagem.
        let failed = sessions_by_channel(&split, &[AudioChannelSource::LocalMic], |_, _| {
            Err::<(), _>("sem modelo")
        });
        assert_eq!(failed, Err("sem modelo"));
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
            Some(transcription(CaptureMode::MeetingDualTrack, Reply::Echo)),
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
            Some(transcription(CaptureMode::MicOnly, Reply::Error)),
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

    /// T32 (hardware 2026-12-18): o reconhecedor fechou uma fala do mic com o final `"."`. Ele não
    /// vira legenda, frase, evento nem linha do `transcript.*`; a fala do sistema segue normal.
    #[tokio::test]
    async fn a_punctuation_only_final_is_not_a_phrase() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let bus = EventBus::new(64);
        let mut events = bus.subscribe();
        let mode = CaptureMode::MeetingDualTrack;
        let backend = FiniteMock(MockAudioBackend::new(
            Some(sine(48_000, 1)),
            Some(sine(48_000, 2)),
            Duration::from_secs(2),
        ));
        let rec = start(
            store.clone(),
            bus.clone(),
            Box::new(backend),
            request(mode, "Ponto"),
            Some(transcription_with(
                mode,
                Reply::Mic("."),
                &ChannelLanguages::uniform("pt-BR"),
                None,
            )),
        )
        .await
        .unwrap();
        let shown = Mutex::new((Vec::new(), Vec::new()));
        let outcome = rec
            .stop(|p| {
                let mut shown = shown.lock().unwrap();
                shown.0.extend(p.partials.iter().map(|(_, t)| t.clone()));
                shown.1.extend(p.segments.iter().map(|s| s.text.clone()));
            })
            .await
            .unwrap();

        // O reconhecedor entregou os dois finais, mas só o do sistema tem fala: o `"."` não conta
        // em `SequentialStats::finals` (T37) e a CLI também só aceitou o do sistema.
        assert_eq!(outcome.stt.unwrap().finals, 1);
        assert_eq!(outcome.segments_saved, 1, "{outcome:?}");
        assert_eq!(outcome.finalized.segment_count, 1);
        let (partials, phrases) = shown.into_inner().unwrap();
        assert!(partials.is_empty(), "legenda ao vivo: {partials:?}");
        assert_eq!(phrases.len(), 1, "{phrases:?}");
        assert!(phrases[0].contains("fala de"), "{phrases:?}");

        let txt = std::fs::read_to_string(&outcome.finalized.transcript_txt_path).unwrap();
        assert!(txt.contains("Remoto:") && !txt.contains("Você:"), "{txt}");
        assert_eq!(
            segment_languages(&outcome),
            [(AudioChannelSource::SystemAudio, None)]
        );
        let mut on_bus = 0;
        while let Ok(ev) = events.try_recv() {
            if let CoreEvent::TranscriptSegmentReady { segment } = ev {
                assert_eq!(segment.channel, AudioChannelSource::SystemAudio);
                on_bus += 1;
            }
        }
        assert_eq!(on_bus, 1);
    }

    /// VAD preso: a análise nunca termina e segura o reconhecedor.
    struct StuckVad(std::sync::mpsc::Receiver<()>);

    impl VoiceActivityDetector for StuckVad {
        fn process_frame(
            &mut self,
            pcm: &[f32],
        ) -> Result<kage_core_vad::VadDecision, kage_core_vad::VadError> {
            let _ = self.0.recv();
            EnergyVad::new(pcm.len()).process_frame(pcm)
        }
        fn reset(&mut self) {}
    }

    #[tokio::test]
    async fn a_stuck_analysis_abandons_the_recognizer() {
        let root = tempfile::tempdir().unwrap();
        let mode = CaptureMode::MicOnly;
        let backend = FiniteMock(MockAudioBackend::new(
            Some(sine(48_000, 1)),
            None,
            Duration::from_secs(1),
        ));
        let (release, gate) = channel();
        let mut stuck = transcription(mode, Reply::Echo);
        stuck.detectors = vec![(AudioChannelSource::LocalMic, Box::new(StuckVad(gate)))];
        let monitor = stuck.recognizer.monitor();
        let rec = start(
            store(root.path()),
            EventBus::new(16),
            Box::new(backend),
            request(mode, "Análise presa"),
            Some(stuck),
        )
        .await
        .unwrap();
        let outcome = rec.stop(|_| {}).await.unwrap();

        assert!(outcome.stt.is_none());
        assert!(
            outcome.warnings[0].contains("a análise do áudio não terminou"),
            "{:?}",
            outcome.warnings
        );
        assert!(outcome.finalized.audio_path.is_some());
        // Livre para a próxima sessão, mesmo com a análise ainda presa.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while monitor.is_running() {
            assert!(std::time::Instant::now() < deadline, "continua vivo");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        drop(release);
    }

    #[tokio::test]
    async fn an_unstarted_session_with_audio_to_repair_is_left_for_recovery() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = Uuid::new_v4();
        let mode = CaptureMode::MicOnly;
        let metadata = SessionMetadata::default();
        let dir = store
            .create_session(id, mode, Utc::now(), &metadata)
            .await
            .unwrap();
        std::fs::write(part_path(&dir), b"RIFF").unwrap();
        close_unstarted(store.as_ref(), id, &dir).await;
        let status = |sessions: Vec<kage_core_storage::SessionSummary>| sessions[0].status;
        assert_eq!(
            status(store.list_sessions(1, 0).await.unwrap()),
            SessionStatus::Recording
        );

        std::fs::remove_file(part_path(&dir)).unwrap();
        close_unstarted(store.as_ref(), id, &dir).await;
        assert_ne!(
            status(store.list_sessions(1, 0).await.unwrap()),
            SessionStatus::Recording
        );
    }

    fn one_second_of_mic() -> Box<FiniteMock> {
        Box::new(FiniteMock(MockAudioBackend::new(
            Some(sine(48_000, 1)),
            None,
            Duration::from_secs(1),
        )))
    }

    #[tokio::test]
    async fn the_session_stays_in_use_after_the_part_is_closed_and_is_free_at_the_end() {
        let root = tempfile::tempdir().unwrap();
        // Outro store sobre o mesmo workspace, como o de outro processo.
        let other = store(root.path());
        let mode = CaptureMode::MicOnly;
        let rec = start(
            store(root.path()),
            EventBus::new(16),
            one_second_of_mic(),
            request(mode, "Em uso"),
            Some(transcription(mode, Reply::Echo)),
        )
        .await
        .unwrap();
        let (id, part) = (rec.session_id, part_path(&rec.session_dir));
        assert!(other.hold_session(id).is_err());

        let checked = Mutex::new(0);
        rec.stop(|_| {
            // Últimas frases: o `.part` já virou `audio.wav`, e a proteção por data não existe mais.
            assert!(!part.exists());
            assert!(other.hold_session(id).is_err());
            *checked.lock().unwrap() += 1;
        })
        .await
        .unwrap();
        assert!(*checked.lock().unwrap() > 0);
        assert!(other.hold_session(id).is_ok());
    }

    #[tokio::test]
    async fn a_recording_dropped_or_never_started_is_recovered_by_the_same_store() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let mode = CaptureMode::MicOnly;
        let failing = request(mode, "Sem permissão");
        let failed_id = failing.session_id;
        let bus = EventBus::new(16);
        let failed = start(
            store.clone(),
            bus.clone(),
            Box::new(FailingBackend),
            failing,
            None,
        );
        assert!(failed.await.is_err());
        assert!(store.hold_session(failed_id).is_ok());

        let dropped = request(mode, "Largada");
        let id = dropped.session_id;
        let rec = start(store.clone(), bus, one_second_of_mic(), dropped, None)
            .await
            .unwrap();
        drop(rec);
        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.interrupted_sessions_recovered, 1);
        let detail = store.get_session_detail(id).await.unwrap();
        assert_eq!(detail.metadata.status, SessionStatus::Recovered);
        assert!(detail.audio_path.is_some());
    }

    #[tokio::test]
    async fn a_lock_that_cannot_be_created_does_not_stop_the_recording() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        // Um arquivo no lugar da pasta das travas.
        std::fs::write(root.path().join("_system/session-locks"), b"").unwrap();
        let request = request(CaptureMode::MicOnly, "Sem trava");
        assert!(store.hold_session(request.session_id).is_err());
        let rec = start(
            store.clone(),
            EventBus::new(16),
            one_second_of_mic(),
            request,
            None,
        )
        .await
        .unwrap();
        let outcome = rec.stop(|_| {}).await.unwrap();
        assert_eq!(outcome.finalized.status, SessionStatus::Completed);
        assert_eq!(outcome.ingest.unwrap().recording.frames, 48_000);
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
