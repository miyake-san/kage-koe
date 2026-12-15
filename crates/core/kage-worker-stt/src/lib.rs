//! `kage-worker-stt`: worker de STT isolado em processo filho (RFC 02 §4.1, ADR-0006).
//!
//! Modelos locais pesados (Whisper, depois Parakeet) rodam aqui, fora do processo da CLI/UI, para
//! que um *segfault* ou OOM do código C++ não derrube a captura e para que a RAM/VRAM volte ao SO
//! quando o worker encerra (por `Shutdown`, por ociosidade ou por `SIGTERM`).
//!
//! - [`protocol`]: quadros binários por `stdin`/`stdout` (zero portas TCP).
//! - [`engine`]: a trait [`SttEngine`] que o laço usa.
//! - [`fake`]: `FakeEngine` determinístico (testes; não precisa de modelo nem de `cmake`).
//! - `whisper` (feature `whisper`): `WhisperEngine` sobre `whisper-rs`.
//! - [`server`]: o laço do worker, com `idle_shutdown`.
//!
//! O **cliente** (que sobe o processo e implementa `SttProvider`) vive em `kage-core-stt`
//! (`whisper_worker.rs`) e reaproveita o [`protocol`] desta crate.
//!
//! Esta crate não depende de `kage-core-storage`, de Tauri nem de módulos (`kage-mod-*`).

pub mod engine;
pub mod fake;
pub mod protocol;
pub mod server;
#[cfg(feature = "whisper")]
pub mod whisper;

pub use engine::{AudioChunk, EngineError, EngineFactory, SttEngine};
pub use protocol::{
    ErrorKind, FrameHeader, InitParams, Message, MessageType, ProtocolError, TranscribeRequest,
    WorkerSegment, HEADER_LEN, MAX_PAYLOAD_BYTES,
};
pub use server::{serve, ExitReason, ServerConfig};
