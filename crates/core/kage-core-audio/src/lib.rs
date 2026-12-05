//! Captura de áudio OS-level (Zero-Bot) e gravador dual-consumer anti-crash.
//!
//! Backends alvo (ver `docs/rfcs/01-audio-stealth.prompt.md`):
//! - macOS 14.2+: `AudioHardwareCreateProcessTap` (`CATapDescription`) + `AVAudioEngine`
//! - Windows 10/11: WASAPI Loopback + Application Process Loopback por PID
//! - Linux: PipeWire nativo com fallback PulseAudio `.monitor`

#[cfg(all(target_os = "macos", feature = "macos-process-tap"))]
pub mod macos_ffi;

use async_trait::async_trait;
use kage_core_bus::{AudioChannelSource, CaptureMode};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("permissão de captura de áudio negada ou silêncio TCC detectado: {0}")]
    PermissionOrSilence(String),
    #[error("dispositivo de áudio indisponível: {0}")]
    DeviceUnavailable(String),
    #[error("erro de I/O na persistência incremental de áudio: {0}")]
    Io(#[from] std::io::Error),
}

/// Frame PCM normalizado para consumo interno (gravador em disco + VAD/STT).
#[derive(Debug, Clone)]
pub struct AudioFrame {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub source: AudioChannelSource,
    pub timestamp_ms: u64,
    pub samples: Vec<f32>,
}

/// Configuração de captura do pipeline dual-consumer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureConfig {
    pub mode: CaptureMode,
    pub sample_rate_hz: u32,
    pub silence_tcc_watchdog_ms: u64,
    pub target_process_pids: Vec<u32>,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            mode: CaptureMode::MeetingDualTrack,
            sample_rate_hz: 16_000,
            silence_tcc_watchdog_ms: 2_000,
            target_process_pids: Vec::new(),
        }
    }
}

/// Porta abstrata para backends de captura por sistema operacional.
#[async_trait]
pub trait AudioCaptureBackend: Send + Sync {
    fn backend_name(&self) -> &'static str;
    async fn start(&mut self, config: CaptureConfig) -> Result<(), AudioError>;
    async fn stop(&mut self) -> Result<(), AudioError>;
}

/// Detecta silêncio absoluto (ex.: bloqueio TCC silencioso no Core Audio Process Tap).
pub fn is_absolute_silence(samples: &[f32]) -> bool {
    !samples.is_empty() && samples.iter().all(|s| *s == 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_tcc_absolute_silence() {
        assert!(is_absolute_silence(&[0.0; 160]));
        assert!(!is_absolute_silence(&[0.0, 0.001, 0.0]));
    }
}
