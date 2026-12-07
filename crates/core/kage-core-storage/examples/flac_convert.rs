//! Converte um WAV PCM16 em FLAC verificado e mede o tempo (mesma rotina do `finalize_session`).
//!
//! ```bash
//! cargo run --release -p kage-core-storage --example flac_convert -- <entrada.wav> [saida.flac]
//! ```
//! O WAV de entrada nunca é alterado. Sem `saida.flac`, grava ao lado com extensão `.flac`.

use std::path::PathBuf;
use std::time::Instant;

use kage_core_storage::audio_codec::{convert_wav_to_flac, read_wav_format};

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(input) = args.next().map(PathBuf::from) else {
        eprintln!("uso: flac_convert <entrada.wav> [saida.flac]");
        std::process::exit(2);
    };
    let output = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| input.with_extension("flac"));
    if output.exists() {
        eprintln!("{} já existe; escolha outro destino", output.display());
        std::process::exit(2);
    }

    let format = match read_wav_format(&input) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("WAV inválido: {e}");
            std::process::exit(1);
        }
    };
    let audio_secs = format.frames() as f64 / f64::from(format.sample_rate_hz.max(1));
    let started = Instant::now();
    match convert_wav_to_flac(&input, &output) {
        Ok(conv) => {
            let secs = started.elapsed().as_secs_f64();
            println!(
                "✓ {} ({:.1}s de áudio, {} Hz x{})",
                output.display(),
                audio_secs,
                conv.sample_rate_hz,
                conv.channels
            );
            println!(
                "  codificação + verificação: {secs:.2}s ({:.0}x tempo real) | WAV {:.1} MB → FLAC {:.1} MB ({:.0}%)",
                audio_secs / secs.max(1e-9),
                conv.wav_bytes as f64 / 1e6,
                conv.flac_bytes as f64 / 1e6,
                100.0 * conv.flac_bytes as f64 / conv.wav_bytes.max(1) as f64
            );
            println!(
                "  estimativa para 1 h de reunião: {:.0}s",
                3600.0 * secs / audio_secs.max(1e-9)
            );
        }
        Err(e) => {
            eprintln!("✗ conversão falhou (WAV intacto): {e}");
            std::process::exit(1);
        }
    }
}
