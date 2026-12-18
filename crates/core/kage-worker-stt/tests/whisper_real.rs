//! Teste com o Whisper de verdade (`whisper-rs`), só no hardware do mantenedor.
//!
//! `#[ignore]`: exige (1) o binário compilado com `--features whisper` (`brew install cmake`),
//! (2) o modelo `whisper-tiny` baixado por `kage-core models download whisper-tiny` e
//! (3) um WAV de fala (PCM 16-bit, mono, 16 kHz; por exemplo `samples/jfk.wav` do whisper.cpp).
//!
//! Variáveis de ambiente:
//! - `KAGE_WHISPER_MODEL`: caminho do `ggml-tiny.bin` (ou de outro modelo ggml);
//! - `KAGE_WHISPER_WAV`: caminho do WAV de fala;
//! - `KAGE_WHISPER_EXPECT` (opcional): trecho que deve aparecer no texto, sem diferenciar caixa.

#![cfg(unix)]

use std::time::Duration;

use kage_core_bus::AudioChannelSource;
use kage_core_stt::whisper_worker::{WhisperWorkerConfig, WhisperWorkerProvider};
use kage_core_stt::{SttProvider, SttRequest};

/// Lê um WAV PCM 16-bit mono 16 kHz e devolve as amostras em `f32`.
fn read_wav_pcm16_mono_16k(bytes: &[u8]) -> Vec<f32> {
    assert!(
        bytes.len() > 44 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
        "não é um WAV"
    );
    let mut pos = 12;
    let mut format_ok = false;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = pos + 8;
        if id == b"fmt " {
            let tag = u16::from_le_bytes(bytes[body..body + 2].try_into().unwrap());
            let channels = u16::from_le_bytes(bytes[body + 2..body + 4].try_into().unwrap());
            let rate = u32::from_le_bytes(bytes[body + 4..body + 8].try_into().unwrap());
            let bits = u16::from_le_bytes(bytes[body + 14..body + 16].try_into().unwrap());
            assert_eq!(
                (tag, channels, rate, bits),
                (1, 1, 16_000, 16),
                "o WAV precisa ser PCM 16-bit mono 16 kHz"
            );
            format_ok = true;
        } else if id == b"data" {
            assert!(format_ok, "chunk `data` antes de `fmt `");
            let end = (body + size).min(bytes.len());
            return bytes[body..end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| f32::from(i16::from_le_bytes(*b)) / 32_768.0)
                .collect();
        }
        pos = body + size + (size % 2);
    }
    panic!("WAV sem chunk `data`");
}

#[tokio::test]
#[ignore = "exige --features whisper (cmake), o modelo whisper-tiny baixado e um WAV de fala; roda no hardware do mantenedor"]
async fn whisper_real_transcreve_fixture() {
    let model = std::env::var("KAGE_WHISPER_MODEL")
        .expect("defina KAGE_WHISPER_MODEL com o caminho do ggml-tiny.bin");
    let wav = std::env::var("KAGE_WHISPER_WAV")
        .expect("defina KAGE_WHISPER_WAV com um WAV de fala (16 kHz, mono, 16-bit)");
    let pcm = read_wav_pcm16_mono_16k(&std::fs::read(&wav).expect("ler o WAV"));
    assert!(!pcm.is_empty(), "WAV sem amostras");

    let mut config = WhisperWorkerConfig::new(env!("CARGO_BIN_EXE_kage-worker-stt"), model);
    config.language = Some("en".to_string());
    config.idle_shutdown = Some(Duration::from_secs(30));
    let provider = WhisperWorkerProvider::new(config);

    let request = SttRequest {
        session_id: uuid::Uuid::new_v4(),
        channel: AudioChannelSource::LocalMic,
        sample_rate_hz: 16_000,
        pcm_samples: pcm,
        language_hint: None,
        hotwords: vec![],
    };
    let segments = provider.transcribe(&request).await.expect(
        "falhou: o binário foi compilado com `--features whisper` e o modelo é um ggml válido?",
    );
    assert!(!segments.is_empty(), "o Whisper não devolveu segmentos");
    let text = segments
        .iter()
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    println!("texto: {text}");
    assert!(!text.trim().is_empty());
    if let Ok(expected) = std::env::var("KAGE_WHISPER_EXPECT") {
        assert!(
            text.to_lowercase().contains(&expected.to_lowercase()),
            "esperava `{expected}` em `{text}`"
        );
    }
    // Segmentos em ordem e dentro da duração do áudio.
    let audio_ms = request.pcm_samples.len() as u64 * 1_000 / 16_000;
    for pair in segments.windows(2) {
        assert!(pair[0].start_ms <= pair[1].start_ms);
    }
    assert!(segments.iter().all(|s| s.end_ms <= audio_ms + 1_000));
}
