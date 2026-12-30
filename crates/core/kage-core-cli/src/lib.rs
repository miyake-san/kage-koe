//! Utilitários compartilhados entre o binário `kage-core` e os exemplos da CLI do Core.

pub mod bleed;
pub mod bundle;
pub mod config;
#[cfg(all(target_os = "macos", any(feature = "macos-live", test)))]
mod library_trust;
#[cfg(all(target_os = "macos", feature = "macos-live"))]
pub mod live;
#[cfg(all(target_os = "macos", feature = "macos-live"))]
pub mod live_session;
pub mod logging;
pub mod recording;
pub mod session_actor;
pub mod speech_text;
pub mod stream_notice;
pub mod tcc;
#[cfg(all(target_os = "macos", feature = "macos-live"))]
pub mod transcribe;
pub mod transcription;
