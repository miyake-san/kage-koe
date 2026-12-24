//! Decide se o texto de uma frase tem fala de verdade (T32).
//!
//! A implementação e os testes moraram aqui até a T37; agora ficam em
//! [`kage_core_stt::speech_text`], para o `SequentialRecognizer` poder contar só os finais com fala.
//! Este módulo reexporta [`has_speech`] e mantém `kage_core_cli::speech_text::has_speech` valendo
//! para o `record`, o `transcribe`, o `live` e o `live_probe`.

pub use kage_core_stt::speech_text::has_speech;
