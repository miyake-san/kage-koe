//! Event Bus e contratos de domínio do Anel Interno (`kage-koe` Core).
//!
//! Todos os módulos externos (`mod-summarizer`, `mod-converter`, `mod-scheduler`,
//! `mod-calendar`, `mod-voice-studio`, `mod-dictation`, `mod-mcp`, `app-ui`)
//! comunicam-se com o Core através destes eventos e comandos imutáveis.
//!
//! Contrato consolidado na RFC 07 §2.3: os 5 variantes originais de [`CoreEvent`]
//! mantêm assinatura idêntica; as extensões são estritamente aditivas.

pub mod artifact_store;

pub use artifact_store::{ArtifactHashStore, ArtifactKey, ArtifactRecord, ArtifactStoreError};

use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;
use zeroize::Zeroizing;

/// Identificador único de uma sessão de captura/transcrição.
pub type SessionId = Uuid;

/// Modo de captura solicitado ao Core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureMode {
    /// Captura dual-track (microfone + áudio do sistema) para reuniões.
    MeetingDualTrack,
    /// Captura apenas do microfone (reutilizado por `mod-dictation` e clonagem).
    MicOnly,
}

impl CaptureMode {
    /// Representação textual estável usada no SQLite e em `metadata.json`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MeetingDualTrack => "MeetingDualTrack",
            Self::MicOnly => "MicOnly",
        }
    }
}

/// Origem física do áudio para diarização trivial ("Você" vs "Remoto").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AudioChannelSource {
    LocalMic,
    SystemAudio,
    Mixed,
}

impl AudioChannelSource {
    /// Representação textual estável usada no SQLite.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalMic => "LocalMic",
            Self::SystemAudio => "SystemAudio",
            Self::Mixed => "Mixed",
        }
    }
}

/// Metadados contextuais (ex.: injetados pelo `mod-calendar` ou informados manualmente).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionMetadata {
    pub title: Option<String>,
    pub calendar_event_id: Option<String>,
    pub attendees: Vec<String>,
    pub tags: Vec<String>,
    pub language_hint: Option<String>,
}

/// Dicas estruturadas de palestrantes esperados (derivadas de convite/UI sem vazar tipos de calendário).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerHint {
    pub display_name: String,
    pub email: Option<String>,
    pub is_self: bool,
}

/// Motivo explícito de encerramento de sessão.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    UserRequested,
    SustainedSilenceAutoStop,
    AppShutdown,
}

/// Segmento de transcrição emitido pelo Core.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub session_id: SessionId,
    pub start_ms: u64,
    pub end_ms: u64,
    pub channel: AudioChannelSource,
    pub speaker_id: Option<String>,
    pub text: String,
    pub is_final: bool,
    pub provider: String,
    pub confidence: Option<f32>,
    /// Idioma do segmento como tag BCP-47 (`pt-BR`, `en-US`): o locale com que o canal foi
    /// reconhecido, ou o que o provedor informou. `None` quando ninguém sabe (detecção automática,
    /// `transcript.json` anterior à T29). Ausente no JSON quando `None`, e um JSON sem o campo
    /// continua sendo lido.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// Comandos imutáveis aceitos pelo orquestrador do Core (UI, Hotkeys, CLI ou `kage-mod-calendar`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum CoreCommand {
    StartSession {
        command_id: Uuid,
        session_id: Option<SessionId>,
        mode: CaptureMode,
        persist_to_disk: bool,
        target_process_pids: Vec<u32>,
        metadata: SessionMetadata,
        hotwords: Vec<String>,
        speaker_hints: Vec<SpeakerHint>,
        auto_stop_eligible: bool,
        encrypt_session: Option<bool>,
    },
    StopSession {
        session_id: SessionId,
        reason: StopReason,
    },
    EnrichActiveSession {
        session_id: SessionId,
        metadata: SessionMetadata,
        hotwords: Vec<String>,
        speaker_hints: Vec<SpeakerHint>,
    },
    AddBookmark {
        session_id: SessionId,
        timestamp_ms: u64,
        label: Option<String>,
    },
}

/// Eventos imutáveis publicados pelo Core para consumidores desacoplados.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreEvent {
    SessionStarted {
        session_id: SessionId,
        mode: CaptureMode,
        started_at: DateTime<Utc>,
        metadata: SessionMetadata,
    },
    AudioSilenceWarning {
        session_id: SessionId,
        channel: AudioChannelSource,
        message: String,
    },
    /// A análise (VAD/STT) da sessão foi desligada porque o `AnalysisSink` entrou em pânico
    /// (em `on_audio` ou no `Drop`). A gravação em disco continua até o fim da sessão.
    AudioAnalysisDisabled {
        session_id: SessionId,
        reason: String,
    },
    TranscriptSegmentReady {
        segment: TranscriptSegment,
    },
    SessionCompleted {
        session_id: SessionId,
        completed_at: DateTime<Utc>,
        session_dir: PathBuf,
        audio_path: PathBuf,
        transcript_txt_path: PathBuf,
        transcript_json_path: PathBuf,
    },
    ProviderFailover {
        domain: String,
        from_provider: String,
        to_provider: String,
        reason: String,
    },
    // === Extensões consolidadas (RFCs 01, 02, 04, 05) ===
    AudioDeviceSwitched {
        session_id: SessionId,
        channel: AudioChannelSource,
        device_name: String,
        new_sample_rate_hz: u32,
    },
    AudioActivityHeartbeat {
        session_id: SessionId,
        elapsed_ms: u64,
        mic_speech_active: bool,
        system_speech_active: bool,
        sustained_system_silence_ms: u64,
        system_rms_db: f32,
    },
    BookmarkAdded {
        session_id: SessionId,
        timestamp_ms: u64,
        label: Option<String>,
    },
    NotesUpdated {
        session_id: SessionId,
        notes_path: PathBuf,
        content_sha256: String,
        updated_at: DateTime<Utc>,
    },
    StorageIndexed {
        session_id: SessionId,
        session_dir: PathBuf,
        segment_count: usize,
    },
    ModuleArtifactReady {
        session_id: SessionId,
        module: String,
        artifact_kind: String,
        path: PathBuf,
        content_sha256: String,
    },
    ModelAssetUpdated {
        model_id: String,
        engine: String,
        ready: bool,
    },
    // === Ator de sessão (T44) ===
    /// Legenda da fala em andamento num canal; não é gravada. Substitui a anterior do mesmo canal
    /// e some quando chega o `TranscriptSegmentReady` dele ou a sessão termina. `text` vazio =
    /// apague a legenda: a fala terminou em erro ou sem texto.
    TranscriptPartial {
        session_id: SessionId,
        channel: AudioChannelSource,
        text: String,
    },
    /// Problema que não interrompe a sessão (transcrição desligada, erro do provedor, mic perdido).
    SessionWarning {
        session_id: SessionId,
        message: String,
    },
    /// A sessão parou de gravar e não pôde ser finalizada (não há `SessionCompleted`). O áudio
    /// gravado até ali está em disco e é recuperado por `recover_on_startup`/`doctor`.
    SessionFailed {
        session_id: SessionId,
        reason: String,
    },
    /// Um comando enviado pelo [`CommandBus`], que não tem resposta, foi recusado ou falhou.
    /// Não diz nada sobre a sessão em andamento.
    CommandRejected {
        /// O `command_id` do `StartSession`; os outros comandos não têm.
        command_id: Option<Uuid>,
        session_id: Option<SessionId>,
        reason: String,
    },
}

/// Barramento Pub/Sub em memória baseado em `tokio::sync::broadcast`.
///
/// Entregas são *best-effort* (`RecvError::Lagged` descarta eventos para consumidores lentos).
/// Disparos que não podem ser perdidos usam a fila outbox `pipeline_jobs` em `kage-core-storage`.
#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<CoreEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self { tx }
    }

    /// Publica o evento e retorna quantos assinantes o receberam (0 se não houver nenhum).
    pub fn publish(&self, event: CoreEvent) -> usize {
        self.tx.send(event).unwrap_or(0)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.tx.subscribe()
    }
}

/// Canal tipado MPSC de entrada para envio de comandos ao orquestrador do Core.
#[derive(Clone)]
pub struct CommandBus {
    tx: mpsc::Sender<CoreCommand>,
}

impl CommandBus {
    pub fn channel(capacity: usize) -> (Self, mpsc::Receiver<CoreCommand>) {
        let (tx, rx) = mpsc::channel(capacity);
        (Self { tx }, rx)
    }

    /// Envia o comando; se o orquestrador já encerrou, devolve o comando dentro do erro.
    pub async fn send(&self, cmd: CoreCommand) -> Result<(), CommandBusClosed> {
        self.tx
            .send(cmd)
            .await
            .map_err(|e| CommandBusClosed(Box::new(e.0)))
    }
}

/// O orquestrador do Core não está mais recebendo comandos; contém o comando não entregue.
#[derive(Debug, Error)]
#[error("barramento de comandos encerrado; comando não entregue")]
pub struct CommandBusClosed(pub Box<CoreCommand>);

// === Porta unificada de segredos (reconcilia SecretStore RFC 05 + SecretVault RFC 06) ===

/// Chave lógica de um segredo; o backend concreto decide onde e como ele é guardado.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SecretKey {
    SttApiKey(String),
    LlmApiKey(String),
    TtsApiKey(String),
    CalendarOAuthRefresh(String),
    ExportDestinationCred(String),
    SqlCipherMasterKeyHex,
    AgeIdentitySecret,
}

impl SecretKey {
    /// Nome de conta estável usado no Keychain / Credential Manager / Secret Service.
    pub fn account_name(&self) -> String {
        match self {
            Self::SttApiKey(p) => format!("stt.{p}.api_key"),
            Self::LlmApiKey(p) => format!("llm.{p}.api_key"),
            Self::TtsApiKey(p) => format!("tts.{p}.api_key"),
            Self::CalendarOAuthRefresh(p) => format!("calendar.{p}.token"),
            Self::ExportDestinationCred(d) => format!("export.{d}.cred"),
            Self::SqlCipherMasterKeyHex => "crypto.sqlcipher.master_key".to_string(),
            Self::AgeIdentitySecret => "crypto.age.identity".to_string(),
        }
    }
}

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("segredo ausente no cofre: {0}")]
    NotFound(String),
    #[error("cofre portátil bloqueado; passphrase necessária")]
    Locked,
    #[error("falha no backend do cofre: {0}")]
    Backend(String),
}

/// Segredo em memória que é zerado no `Drop` e nunca aparece em `Debug`/logs.
#[derive(Clone)]
pub struct RedactedSecret(Zeroizing<String>);

impl RedactedSecret {
    pub fn new(raw: String) -> Self {
        Self(Zeroizing::new(raw))
    }

    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for RedactedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RedactedSecret([REDACTED])")
    }
}

/// Porta de cofre de segredos. Implementações concretas (`OsKeyringVault`, `PortableAgeVault`)
/// chegam no Marco 2; o Core depende apenas deste contrato.
#[async_trait]
pub trait SecretVault: Send + Sync {
    async fn get(&self, key: &SecretKey) -> Result<RedactedSecret, VaultError>;
    async fn set(&self, key: &SecretKey, value: &RedactedSecret) -> Result<(), VaultError>;
    async fn delete(&self, key: &SecretKey) -> Result<(), VaultError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn publishes_and_receives_core_events() {
        let bus = EventBus::new(16);
        let mut rx = bus.subscribe();
        let id = Uuid::new_v4();

        bus.publish(CoreEvent::SessionStarted {
            session_id: id,
            mode: CaptureMode::MeetingDualTrack,
            started_at: Utc::now(),
            metadata: SessionMetadata::default(),
        });

        let event = rx.recv().await.expect("event should be received");
        match event {
            CoreEvent::SessionStarted {
                session_id, mode, ..
            } => {
                assert_eq!(session_id, id);
                assert_eq!(mode, CaptureMode::MeetingDualTrack);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn publish_without_subscribers_returns_zero() {
        let bus = EventBus::new(4);
        let delivered = bus.publish(CoreEvent::ModelAssetUpdated {
            model_id: "silero-vad".into(),
            engine: "onnx".into(),
            ready: true,
        });
        assert_eq!(delivered, 0);
    }

    #[tokio::test]
    async fn command_bus_delivers_commands_in_order() {
        let (bus, mut rx) = CommandBus::channel(8);
        let id = Uuid::new_v4();
        bus.send(CoreCommand::AddBookmark {
            session_id: id,
            timestamp_ms: 1_000,
            label: None,
        })
        .await
        .unwrap();
        bus.send(CoreCommand::StopSession {
            session_id: id,
            reason: StopReason::UserRequested,
        })
        .await
        .unwrap();

        assert!(matches!(
            rx.recv().await,
            Some(CoreCommand::AddBookmark {
                timestamp_ms: 1_000,
                ..
            })
        ));
        assert!(matches!(
            rx.recv().await,
            Some(CoreCommand::StopSession {
                reason: StopReason::UserRequested,
                ..
            })
        ));
    }

    #[test]
    fn event_and_command_wire_format_is_tagged_snake_case() {
        let id = Uuid::nil();
        let event = serde_json::to_value(CoreEvent::BookmarkAdded {
            session_id: id,
            timestamp_ms: 42,
            label: Some("decisão".into()),
        })
        .unwrap();
        assert_eq!(event["type"], "bookmark_added");

        let partial = serde_json::to_value(CoreEvent::TranscriptPartial {
            session_id: id,
            channel: AudioChannelSource::LocalMic,
            text: "bom d".into(),
        })
        .unwrap();
        assert_eq!(partial["type"], "transcript_partial");
        assert_eq!(partial["channel"], "LocalMic");

        let cmd = serde_json::to_value(CoreCommand::StopSession {
            session_id: id,
            reason: StopReason::SustainedSilenceAutoStop,
        })
        .unwrap();
        assert_eq!(cmd["command"], "stop_session");
        assert_eq!(cmd["reason"], "sustained_silence_auto_stop");
    }

    fn segment(language: Option<&str>) -> TranscriptSegment {
        TranscriptSegment {
            session_id: Uuid::nil(),
            start_ms: 1_000,
            end_ms: 2_000,
            channel: AudioChannelSource::SystemAudio,
            speaker_id: None,
            text: "good morning".into(),
            is_final: true,
            provider: "echo".into(),
            confidence: Some(0.5),
            language: language.map(str::to_string),
        }
    }

    #[test]
    fn transcript_segment_language_round_trips_as_bcp47_tag() {
        let json = serde_json::to_value(segment(Some("en-US"))).unwrap();
        assert_eq!(json["language"], "en-US");
        let back: TranscriptSegment = serde_json::from_value(json).unwrap();
        assert_eq!(back.language.as_deref(), Some("en-US"));
    }

    #[test]
    fn transcript_segment_without_language_omits_the_field() {
        let json = serde_json::to_value(segment(None)).unwrap();
        assert!(
            json.get("language").is_none(),
            "`None` não aparece no JSON: {json}"
        );
    }

    #[test]
    fn transcript_segment_from_old_json_without_language_still_parses() {
        // Formato gravado antes da T29 (sem o campo `language`).
        let old = r#"{
            "session_id": "00000000-0000-0000-0000-000000000000",
            "start_ms": 4000,
            "end_ms": 6000,
            "channel": "LocalMic",
            "speaker_id": null,
            "text": "Vamos revisar o conversor.",
            "is_final": true,
            "provider": "apple_speech",
            "confidence": 0.9
        }"#;
        let seg: TranscriptSegment = serde_json::from_str(old).unwrap();
        assert_eq!(seg.language, None);
        assert_eq!(seg.channel, AudioChannelSource::LocalMic);
        assert_eq!(seg.text, "Vamos revisar o conversor.");
    }

    #[test]
    fn secret_key_account_names_are_stable() {
        assert_eq!(
            SecretKey::SttApiKey("deepgram".into()).account_name(),
            "stt.deepgram.api_key"
        );
        assert_eq!(
            SecretKey::CalendarOAuthRefresh("google".into()).account_name(),
            "calendar.google.token"
        );
        assert_eq!(
            SecretKey::SqlCipherMasterKeyHex.account_name(),
            "crypto.sqlcipher.master_key"
        );
    }

    #[test]
    fn redacted_secret_never_leaks_in_debug() {
        let secret = RedactedSecret::new("super-secret-value".into());
        let rendered = format!("{secret:?}");
        assert!(!rendered.contains("super-secret-value"));
        assert_eq!(secret.expose(), "super-secret-value");
    }
}
