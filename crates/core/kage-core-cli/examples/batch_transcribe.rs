//! Transcrição em lote de uma gravação, canal por canal (base do futuro `kage-core transcribe`).
//!
//! ```bash
//! cargo run -p kage-core-cli --features macos-live --example batch_transcribe -- <audio.wav> [pt-BR]
//! ```
//! - Estéreo (como o gravado pelo Core): esquerda = Você (mic), direita = Remoto (sistema); cada
//!   canal tem seu próprio VAD, e as falas passam pela mesma fila única do Apple Speech.
//! - Mono: tudo é tratado como "Você".
//! - Grava `transcript-batch.txt` ao lado do áudio e mostra as falas por canal.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write as _};
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::time::Instant;

use kage_core_audio::dsp::StreamResampler;
use kage_core_bus::{AudioChannelSource, SessionId};
use kage_core_cli::live::{self, AnyVad};
use kage_core_storage::audio_codec::read_wav_format;
use kage_core_stt::SttStreamEvent;
use kage_core_vad::{SpeechSegmenter, VadConfig};

struct Track {
    channel: AudioChannelSource,
    resampler: StreamResampler,
    segmenter: SpeechSegmenter<AnyVad>,
    mono: Vec<f32>,
    resampled: Vec<f32>,
    utterances: u64,
}

fn main() {
    if kage_core_cli::tcc::ensure_responsible_or_exit()
        == kage_core_cli::tcc::Responsibility::Unavailable
    {
        eprintln!("⚠ Não foi possível tornar o processo o responsável no TCC.");
    }
    let mut args = std::env::args().skip(1);
    let Some(input) = args.next().map(PathBuf::from) else {
        eprintln!("uso: batch_transcribe <audio.wav> [pt-BR]");
        std::process::exit(2);
    };
    let locale = args.next().unwrap_or_else(|| "pt-BR".to_string());
    if let Err(e) = live::ensure_speech_ready(&locale) {
        eprintln!("✗ {e}");
        std::process::exit(1);
    }
    let format = read_wav_format(&input).unwrap_or_else(|e| {
        eprintln!("✗ WAV inválido: {e}");
        std::process::exit(1);
    });
    if format.bits_per_sample != 16 || format.channels == 0 || format.channels > 2 {
        eprintln!("✗ só WAV PCM 16-bit mono ou estéreo (o formato gravado pelo Core)");
        std::process::exit(1);
    }

    let config = VadConfig::meeting_default();
    let session_id = SessionId::nil();
    let channels: Vec<AudioChannelSource> = if format.channels == 2 {
        vec![
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        ]
    } else {
        vec![AudioChannelSource::LocalMic]
    };
    let mut vad_name = "";
    let mut tracks: Vec<Track> = channels
        .iter()
        .map(|&channel| {
            let (vad, name) = live::make_vad(&config);
            vad_name = name;
            Track {
                channel,
                resampler: StreamResampler::new(format.sample_rate_hz, config.sample_rate_hz),
                segmenter: SpeechSegmenter::new(vad, config, session_id, channel),
                mono: Vec::new(),
                resampled: Vec::new(),
                utterances: 0,
            }
        })
        .collect();

    let (tx, rx) = channel::<SttStreamEvent>();
    let recognizer = live::apple_sequential(&locale, &channels, false, tx)
        .unwrap_or_else(|e| panic!("Apple Speech: {e}"));
    let audio_secs = format.frames() as f64 / f64::from(format.sample_rate_hz);
    println!(
        "Transcrevendo em lote {} ({audio_secs:.1}s, {} canal(is), {locale}, VAD: {vad_name})…",
        input.display(),
        format.channels
    );
    let started = Instant::now();

    // Leitura em blocos de ~1 s: memória constante, mesmo para reuniões longas.
    let mut reader = BufReader::new(File::open(&input).expect("falha ao abrir o WAV"));
    reader
        .seek(SeekFrom::Start(format.data_offset))
        .expect("seek");
    let ch = usize::from(format.channels);
    let frame_bytes = ch * 2;
    let mut remaining = format.frames() as usize * frame_bytes;
    let mut buf = vec![0u8; format.sample_rate_hz as usize * frame_bytes];
    while remaining > 0 {
        let n = buf.len().min(remaining);
        reader
            .read_exact(&mut buf[..n])
            .expect("falha ao ler o WAV");
        remaining -= n;
        for (c, track) in tracks.iter_mut().enumerate() {
            track.mono.clear();
            track.mono.extend(
                buf[..n]
                    .chunks_exact(frame_bytes)
                    .map(|f| f32::from(i16::from_le_bytes([f[c * 2], f[c * 2 + 1]])) / 32768.0),
            );
            track.resampled.clear();
            track.resampler.process(&track.mono, &mut track.resampled);
            for chunk in track.segmenter.push(&track.resampled).expect("VAD") {
                track.utterances += 1;
                recognizer.submit(chunk);
            }
        }
    }
    for track in tracks.iter_mut() {
        track.resampled.clear();
        track.resampler.flush(&mut track.resampled);
        let mut chunks = track.segmenter.push(&track.resampled).expect("VAD");
        chunks.extend(track.segmenter.flush());
        for chunk in chunks {
            track.utterances += 1;
            recognizer.submit(chunk);
        }
    }
    println!(
        "VAD: {} falas; reconhecendo uma por vez…",
        tracks.iter().map(|t| t.utterances).sum::<u64>()
    );

    let stats = recognizer.finish();
    let mut finals: Vec<SttStreamEvent> = rx.try_iter().filter(|e| e.is_final).collect();
    let errors: Vec<_> = finals
        .iter()
        .filter(|e| live::is_error(e))
        .map(|e| e.text.clone())
        .collect();
    finals.retain(|e| !live::is_error(e) && !e.text.trim().is_empty());

    let out = input.with_file_name("transcript-batch.txt");
    if let Err(e) = live::write_transcript(&out, &mut finals) {
        eprintln!("⚠ {}: {e}", out.display());
    }
    println!();
    for ev in &finals {
        println!("{}", live::format_line(ev));
    }
    let _ = std::io::stdout().flush();
    let per_channel = |c: AudioChannelSource| finals.iter().filter(|e| e.channel == c).count();
    let utter = |c: AudioChannelSource| {
        tracks
            .iter()
            .find(|t| t.channel == c)
            .map_or(0, |t| t.utterances)
    };
    println!(
        "\n✓ {:.1}s para {audio_secs:.1}s de áudio | Você: {} frases de {} falas · Remoto: {} frases de {} falas",
        started.elapsed().as_secs_f64(),
        per_channel(AudioChannelSource::LocalMic),
        utter(AudioChannelSource::LocalMic),
        per_channel(AudioChannelSource::SystemAudio),
        utter(AudioChannelSource::SystemAudio)
    );
    println!(
        "  reconhecidas {} de {} | sem resultado no prazo: {} | erros: {}",
        stats.finals, stats.submitted, stats.timeouts, stats.provider_errors
    );
    for e in errors.iter().take(3) {
        println!("  ⚠ {e}");
    }
    println!("  transcrição: {}", out.display());
}
