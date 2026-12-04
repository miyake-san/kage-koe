//! Event Bus e contratos de domínio do Anel Interno (`kage-koe` Core).
//!
//! Todos os módulos externos (`mod-summarizer`, `mod-converter`, `mod-scheduler`,
//! `mod-calendar`, `mod-voice-studio`, `mod-dictation`, `mod-mcp`, `app-ui`)
//! comunicam-se com o Core através destes eventos e comandos imutáveis.

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use uuid::Uuid;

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

/// Origem física do áudio para diarização trivial ("Você" vs "Remoto").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioChannelSource {
    LocalMic,
    SystemAudio,
    Mixed,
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
}

/// Barramento Pub/Sub em memória baseado em `tokio::sync::broadcast`.
#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<CoreEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self { tx }
    }

    pub fn publish(&self, event: CoreEvent) -> usize {
        self.tx.send(event).unwrap_or(0)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.tx.subscribe()
    }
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
            CoreEvent::SessionStarted { session_id, mode, .. } => {
                assert_eq!(session_id, id);
                assert_eq!(mode, CaptureMode::MeetingDualTrack);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
