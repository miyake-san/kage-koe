//! `kage-worker-stt`: worker de STT isolado em processo filho (RFC 02 §4.1, ADR-0006).
//!
//! Modelos locais pesados (Whisper, depois Parakeet) rodam aqui, fora do processo da CLI/UI, para
//! que um *segfault* ou OOM do código C++ não derrube a captura e para que a RAM/VRAM volte ao SO
//! quando o worker encerra (por `Shutdown`, por ociosidade ou por `SIGTERM`).
//!
//! Esta biblioteca serve ao binário `kage-worker-stt` e aos testes deste pacote:
//! - [`engine`]: a trait [`SttEngine`] que o laço usa.
//! - [`fake`]: `FakeEngine` determinístico (testes; não precisa de modelo nem de `cmake`).
//! - [`server`]: o laço do worker, com `idle_shutdown`.
//!
//! O protocolo IPC (quadros binários por `stdin`/`stdout`, zero portas TCP) mora na crate
//! `kage-worker-protocol`. O motor Whisper real (`WhisperEngine`, feature `whisper`) é módulo do
//! **binário** (`src/whisper.rs`), não desta biblioteca.
//!
//! O **cliente** (que sobe o processo e implementa `SttProvider`) vive em `kage-core-stt`
//! (`whisper_worker.rs`) e depende só de `kage-worker-protocol`, nunca deste pacote (T26).
//!
//! Esta crate não depende de `kage-core-storage`, de Tauri nem de módulos (`kage-mod-*`).

pub mod engine;
pub mod fake;
pub mod server;

pub use engine::{AudioChunk, EngineError, EngineFactory, SttEngine};
pub use server::{serve, ExitReason, ServerConfig};
