//! Utilitários compartilhados entre o binário `kage-core` e os exemplos da CLI do Core.

pub mod bleed;
pub mod config;
#[cfg(all(target_os = "macos", feature = "macos-live"))]
pub mod live;
pub mod logging;
pub mod recording;
pub mod speech_text;
pub mod stream_notice;
pub mod tcc;
#[cfg(all(target_os = "macos", feature = "macos-live"))]
pub mod transcribe;
pub mod transcription;
