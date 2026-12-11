//! Orquestrador de transcrição em lote de um arquivo (`kage-core transcribe`).
//!
//! Independente de SO e de provedor: recebe o arquivo de áudio (`.wav`/`.flac`), o store, um motor
//! de STT **por injeção** e um detector de VAD por canal. A lógica (_decode → split de canais →
//! reamostragem → VAD → STT → sessão completa_) fica aqui; as peças específicas do macOS (Apple
//! Speech real, `SequentialRecognizer`) vivem em [`super::transcribe`].
//!
//! Convenção de canais (igual ao `record`): estéreo → esquerda `LocalMic` (“Você”), direita
//! `SystemAudio` (“Remoto”). Mono → um único canal, escolhido por `mono_channel` (padrão `SystemAudio`).
//! Qualquer taxa de amostragem funciona: só VAD/STT usam 16 kHz; o áudio salvo mantém a taxa original.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use kage_core_bus::{
    AudioChannelSource, CaptureMode, SessionId, SessionMetadata, TranscriptSegment,
};
use kage_core_storage::{SessionStore, StorageError};
use kage_core_vad::{SpeechSegmenter, VadConfig, VadSpeechChunk, VoiceActivityDetector};
use thiserror::Error;
use uuid::Uuid;

// `StreamResampler` fica em `kage-core-audio/dsp`.
use kage_core_audio::dsp::StreamResampler;

/// Erros da transcrição em lote.
#[derive(Debug, Error)]
pub enum TranscribeError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error("erro de I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("entrada de áudio inválida: {0}")]
    InvalidInput(String),
    #[error("arquivo de áudio vazio (sem amostras): {0}")]
    Empty(String),
    #[error("formato não suportado: {0}")]
    Unsupported(String),
    #[error("tarefa interna abortada: {0}")]
    Join(String),
}

/// Áudio decodificado em PCM interleaved `f32` (canal em `channels`, taxa original).
pub struct DecodedAudio {
    pub sample_rate_hz: u32,
    pub channels: u16,
    /// Interleaved, `frames * channels`.
    pub interleaved: Vec<f32>,
}

/// Um canal já extraído e pronto para o VAD (mono, taxa original).
pub struct ChannelTrack {
    pub source: AudioChannelSource,
    /// Mono na taxa original.
    pub samples: Vec<f32>,
}

/// Evento de transcrição final de uma fala (produzido pelo motor de STT).
#[derive(Debug, Clone)]
pub struct SttEvent {
    pub channel: AudioChannelSource,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub provider: String,
}

/// Motor de STT injetável: recebe cada bloco de fala (16 kHz mono) e devolve, no `finish()`, os
/// eventos finais (na ordem de chegada ao motor). O fake usado nos testes implementa isto; o motor
/// real do macOS monta um `SequentialRecognizer` e drena os eventos ao final.
pub trait SttEngine: Send + Sync {
    fn provider_id(&self) -> &'static str;
    fn submit(&self, chunk: VadSpeechChunk);
    fn finish(&self) -> Vec<SttEvent>;
}

/// Pedido de transcrição em lote.
#[derive(Debug, Clone)]
pub struct TranscribeRequest {
    pub input_path: PathBuf,
    pub title: Option<String>,
    pub tags: Vec<String>,
    pub language: String,
    /// Canal usado quando o áudio é mono (padrão `SystemAudio`, como o enunciado pede).
    pub mono_channel: AudioChannelSource,
    /// `CaptureMode::MeetingDualTrack` para estéreo, `MicOnly` para mono.
    pub started_at: DateTime<Utc>,
}

/// Resultado da transcrição em lote.
#[derive(Debug)]
pub struct TranscribeOutcome {
    pub session_id: SessionId,
    pub session_dir: PathBuf,
    pub segment_count: usize,
    /// `audio.flac` (verificado) quando a conversão final funcionou.
    pub audio_path: Option<PathBuf>,
    pub transcript_txt_path: PathBuf,
    pub transcript_json_path: PathBuf,
}

/// Decodifica `.wav` (PCM 16-bit) ou `.flac` (claxon) para PCM `f32` interleaved.
pub fn decode_audio(path: &Path) -> Result<DecodedAudio, TranscribeError> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "wav" => decode_wav(path),
        "flac" => decode_flac(path),
        other => Err(TranscribeError::Unsupported(format!(
            "extensão `.{other}`; use `.wav` ou `.flac`"
        ))),
    }
}

fn decode_wav(path: &Path) -> Result<DecodedAudio, TranscribeError> {
    use kage_core_storage::audio_codec::read_wav_format;
    let fmt = read_wav_format(path).map_err(|e| TranscribeError::InvalidInput(e.to_string()))?;
    if fmt.bits_per_sample == 0 || fmt.channels == 0 || fmt.frames() == 0 {
        return Err(TranscribeError::Empty(format!("{}", path.display())));
    }
    if fmt.bits_per_sample != 16 {
        return Err(TranscribeError::Unsupported(format!(
            "WAV com {}-bit por amostra; apenas PCM 16-bit é suportado",
            fmt.bits_per_sample
        )));
    }
    let ch = usize::from(fmt.channels);
    let frames = fmt.frames() as usize;
    let mut file = std::fs::File::open(path)?;
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(fmt.data_offset))?;
    let frame_bytes = ch * 2;
    let mut buf = vec![0u8; frames * frame_bytes];
    file.read_exact(&mut buf)?;
    let mut interleaved = Vec::with_capacity(frames * ch);
    for frame in buf.chunks_exact(frame_bytes) {
        for c in 0..ch {
            let i = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]);
            interleaved.push(f32::from(i) / 32768.0);
        }
    }
    Ok(DecodedAudio {
        sample_rate_hz: fmt.sample_rate_hz,
        channels: fmt.channels,
        interleaved,
    })
}

fn decode_flac(path: &Path) -> Result<DecodedAudio, TranscribeError> {
    use std::io::ErrorKind;
    let mut reader = claxon::FlacReader::open(path)
        .map_err(|e| TranscribeError::InvalidInput(format!("FLAC: {e}")))?;
    let info = reader.streaminfo();
    let sr = info.sample_rate;
    let channels = info.channels as u16;
    if channels == 0 {
        return Err(TranscribeError::InvalidInput(format!(
            "{}: FLAC sem canais",
            path.display()
        )));
    }
    // Amostras interleaved `i32` na ordem de canais do arquivo, já na faixa natural da profundidade.
    let depth = info.bits_per_sample.max(1) as i32;
    let denom = 2f32.powi(depth - 1);
    let mut interleaved = Vec::new();
    let mut frames = 0usize;
    for s in reader.samples() {
        let s = s.map_err(|e| {
            TranscribeError::Io(std::io::Error::new(ErrorKind::InvalidData, e.to_string()))
        })?;
        interleaved.push(s as f32 / denom);
        frames += 1;
    }
    if frames == 0 {
        return Err(TranscribeError::Empty(format!("{}", path.display())));
    }
    Ok(DecodedAudio {
        sample_rate_hz: sr,
        channels,
        interleaved,
    })
}

/// Separa o áudio decodificado por canal físico, seguindo a convenção estéreo do `record`.
pub fn split_channels(
    decoded: &DecodedAudio,
    mono_channel: AudioChannelSource,
) -> (CaptureMode, Vec<ChannelTrack>) {
    let ch = usize::from(decoded.channels);
    if ch == 1 {
        return (
            CaptureMode::MicOnly,
            vec![ChannelTrack {
                source: mono_channel,
                samples: decoded.interleaved.clone(),
            }],
        );
    }
    // Estéreo: L = LocalMic, R = SystemAudio.
    let mut mic = Vec::with_capacity(decoded.interleaved.len() / 2);
    let mut sys = Vec::with_capacity(decoded.interleaved.len() / 2);
    for pair in decoded.interleaved.as_chunks::<2>().0 {
        mic.push(pair[0]);
        sys.push(pair[1]);
    }
    (
        CaptureMode::MeetingDualTrack,
        vec![
            ChannelTrack {
                source: AudioChannelSource::LocalMic,
                samples: mic,
            },
            ChannelTrack {
                source: AudioChannelSource::SystemAudio,
                samples: sys,
            },
        ],
    )
}

/// Transcreve `req.input_path` numa nova sessão `completed`, com `audio.flac`/`transcript.*` no disco.
///
/// `vads` fornece um detector por canal (`track.source`). O áudio é salvo mantendo a taxa original;
/// o VAD/STT usa 16 kHz.
pub async fn transcribe(
    store: Arc<dyn SessionStore>,
    engine: Arc<dyn SttEngine>,
    req: TranscribeRequest,
    vads: Vec<(AudioChannelSource, Box<dyn VoiceActivityDetector>)>,
) -> Result<TranscribeOutcome, TranscribeError> {
    // Decodifica ANTES de criar a sessão: arquivo inválido/vazio não deixa sessão `recording`.
    let decoded = decode_audio(&req.input_path)?;
    if decoded.interleaved.is_empty() {
        return Err(TranscribeError::Empty(format!(
            "{}",
            req.input_path.display()
        )));
    }
    let (mode, tracks) = split_channels(&decoded, req.mono_channel);

    let session_id = Uuid::new_v4();
    let metadata = SessionMetadata {
        title: req.title.clone(),
        tags: req.tags.clone(),
        language_hint: Some(req.language.clone()),
        ..SessionMetadata::default()
    };
    let dir = store
        .create_session(session_id, mode, req.started_at, &metadata)
        .await?;

    // Escreve o áudio de entrada como WAV PCM16 no diretório (mesma taxa e canais originais).
    let wav_path = dir.join("audio.wav");
    write_pcm16_wav(&wav_path, &decoded)?;

    // Um VAD por canal.
    let vad_config = VadConfig::meeting_default();
    type DetectionTrack = (
        AudioChannelSource,
        SpeechSegmenter<Box<dyn VoiceActivityDetector>>,
        StreamResampler,
    );
    let mut segmenters: Vec<DetectionTrack> = Vec::new();
    for (source, vad) in vads {
        segmenters.push((
            source,
            SpeechSegmenter::new(vad, vad_config, session_id, source),
            StreamResampler::new(decoded.sample_rate_hz, vad_config.sample_rate_hz),
        ));
    }

    // Alinhar os tracks à ordem dos segmenters (por source).
    let mut chunks16 = Vec::new();
    for (i, (source, segmenter, mut resampler)) in segmenters.into_iter().enumerate() {
        let track = tracks
            .iter()
            .find(|t| t.source == source)
            .map(|t| &t.samples)
            .cloned()
            .ok_or_else(|| TranscribeError::InvalidInput(format!("canal {source:?} sem áudio")))?;
        let mut resampled = Vec::new();
        // Leitura em blocos de ~1 s: memória constante para arquivos longos.
        let block = decoded.sample_rate_hz as usize * 4;
        let mut segmenter = segmenter;
        for win in track.chunks(block) {
            resampled.clear();
            resampler.process(win, &mut resampled);
            for chunk in segmenter.push(&resampled).unwrap_or_default() {
                chunks16.push((i, chunk));
            }
        }
        resampled.clear();
        resampler.flush(&mut resampled);
        if let Some(chunk) = segmenter
            .push(&resampled)
            .unwrap_or_default()
            .into_iter()
            .next()
        {
            chunks16.push((i, chunk));
        }
        if let Some(chunk) = segmenter.flush() {
            chunks16.push((i, chunk));
        }
    }

    for (_i, chunk) in chunks16 {
        engine.submit(chunk);
    }

    let events = engine.finish();
    let mut segments: Vec<TranscriptSegment> = events
        .into_iter()
        .filter(|e| !e.text.trim().is_empty())
        .map(|e| TranscriptSegment {
            session_id,
            start_ms: e.start_ms,
            end_ms: e.end_ms,
            channel: e.channel,
            speaker_id: None,
            text: e.text,
            is_final: true,
            provider: e.provider,
            confidence: None,
        })
        .collect();
    // Ordem de tempo da sessão, independente da ordem em que o motor devolveu.
    segments.sort_by_key(|s| (s.start_ms, s.end_ms));

    if !segments.is_empty() {
        store.append_segments(&segments).await?;
    }

    let finalized = store.finalize_session(session_id, Utc::now()).await?;

    Ok(TranscribeOutcome {
        session_id,
        session_dir: dir,
        segment_count: finalized.segment_count,
        audio_path: finalized.audio_path,
        transcript_txt_path: finalized.transcript_txt_path,
        transcript_json_path: finalized.transcript_json_path,
    })
}

/// Grava PCM interleaved `f32` como WAV PCM 16-bit, mantendo taxa e canais originais.
fn write_pcm16_wav(path: &Path, decoded: &DecodedAudio) -> Result<(), TranscribeError> {
    use std::io::Write;
    let ch = usize::from(decoded.channels);
    let data_bytes = decoded.interleaved.len() * 2;
    let mut out = std::fs::File::create(path)?;
    let sample_rate = decoded.sample_rate_hz;
    let byte_rate = sample_rate * decoded.channels as u32 * 2;
    let block_align = decoded.channels * 2;
    out.write_all(b"RIFF")?;
    out.write_all(&((36 + data_bytes) as u32).to_le_bytes())?;
    out.write_all(b"WAVE")?;
    out.write_all(b"fmt ")?;
    out.write_all(&16u32.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?; // PCM
    out.write_all(&decoded.channels.to_le_bytes())?;
    out.write_all(&sample_rate.to_le_bytes())?;
    out.write_all(&byte_rate.to_le_bytes())?;
    out.write_all(&block_align.to_le_bytes())?;
    out.write_all(&16u16.to_le_bytes())?; // bits
    out.write_all(b"data")?;
    out.write_all(&(data_bytes as u32).to_le_bytes())?;
    for v in &decoded.interleaved {
        let i = (v.clamp(-1.0, 1.0) * 32767.0) as i16;
        out.write_all(&i.to_le_bytes())?;
    }
    let _ = ch;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use kage_core_storage::{RuntimeMode, SqliteSessionStore, WorkspacePaths};
    use kage_core_vad::EnergyVad;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    fn store(root: &std::path::Path) -> SqliteSessionStore {
        SqliteSessionStore::open(WorkspacePaths::from_root(
            RuntimeMode::Portable,
            root.to_path_buf(),
        ))
        .unwrap()
    }

    /// Grava um WAV PCM16 interleaved com as trilhas fornecidas (mesma duração).
    fn write_wav(path: &Path, sample_rate: u32, channels: u16, tracks: &[Vec<f32>]) -> PathBuf {
        use std::io::Write;
        let frames = tracks[0].len();
        let mut data = Vec::with_capacity(frames * usize::from(channels) * 2);
        for i in 0..frames {
            for tr in tracks {
                let v = tr[i];
                data.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
            }
        }
        let mut f = std::fs::File::create(path).unwrap();
        let byte_rate = sample_rate * u32::from(channels) * 2;
        let block = channels * 2;
        f.write_all(b"RIFF").unwrap();
        f.write_all(&((36 + data.len()) as u32).to_le_bytes())
            .unwrap();
        f.write_all(b"WAVE").unwrap();
        f.write_all(b"fmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&channels.to_le_bytes()).unwrap();
        f.write_all(&sample_rate.to_le_bytes()).unwrap();
        f.write_all(&byte_rate.to_le_bytes()).unwrap();
        f.write_all(&block.to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        f.write_all(&data).unwrap();
        path.to_path_buf()
    }

    /// Fala (tom de 220 Hz) em `start..end`, com silêncio-noise determinístico ao redor, no padrão
    /// que o `EnergyVad` do próprio repositório já usa nos testes.
    fn burst(sample_rate: u32, start_sec: f32, end_sec: f32) -> Vec<f32> {
        let n = (sample_rate as f32 * end_sec) as usize;
        let mut s: Vec<f32> = (0..n)
            .map(|i| if i % 2 == 0 { 3e-4 } else { -3e-4 })
            .collect();
        let a = (sample_rate as f32 * start_sec) as usize;
        let b = (sample_rate as f32 * end_sec) as usize;
        for (i, v) in s[a..b].iter_mut().enumerate() {
            let idx = (a + i) as f32;
            *v = 0.5 * (2.0 * std::f32::consts::PI * 220.0 * idx / sample_rate as f32).sin();
        }
        s
    }

    /// Motor falso de STT que memoriza os blocos e os devolve como eventos no `finish`.
    struct FakeCollector {
        chunks: Mutex<Vec<VadSpeechChunk>>,
        n: AtomicUsize,
    }
    impl FakeCollector {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                chunks: Mutex::new(Vec::new()),
                n: AtomicUsize::new(0),
            })
        }
    }
    impl SttEngine for FakeCollector {
        fn provider_id(&self) -> &'static str {
            "fake"
        }
        fn submit(&self, chunk: VadSpeechChunk) {
            self.chunks.lock().unwrap().push(chunk);
        }
        fn finish(&self) -> Vec<SttEvent> {
            let mut out = Vec::new();
            for c in self.chunks.lock().unwrap().iter() {
                let n = self.n.fetch_add(1, Ordering::SeqCst);
                out.push(SttEvent {
                    channel: c.channel,
                    start_ms: c.start_ms,
                    end_ms: c.end_ms,
                    text: format!("síntese-{n}"),
                    provider: "fake".into(),
                });
            }
            out
        }
    }

    fn energy_vads(
        sources: &[AudioChannelSource],
    ) -> Vec<(AudioChannelSource, Box<dyn VoiceActivityDetector>)> {
        // Janela do `meeting_default` (512 amostras a 16 kHz).
        sources
            .iter()
            .map(|&s| {
                (
                    s,
                    Box::new(EnergyVad::new(512)) as Box<dyn VoiceActivityDetector>,
                )
            })
            .collect()
    }

    async fn transcribe_wav(
        root: &std::path::Path,
        stt: Arc<dyn SttEngine>,
        wav: &Path,
        mono_channel: AudioChannelSource,
    ) -> Result<TranscribeOutcome, TranscribeError> {
        let store = std::sync::Arc::new(store(root));
        // Detecta os canais a partir do arquivo para montar os VADs.
        let decoded = decode_audio(wav)?;
        let (_mode, tracks) = split_channels(&decoded, mono_channel);
        let sources: Vec<AudioChannelSource> = tracks.into_iter().map(|t| t.source).collect();
        let store_arc: Arc<dyn SessionStore> = store;
        transcribe(
            store_arc,
            stt,
            TranscribeRequest {
                input_path: wav.to_path_buf(),
                title: Some("Sessão de teste".into()),
                tags: vec!["t01".into()],
                language: "pt-BR".into(),
                mono_channel,
                started_at: Utc::now(),
            },
            energy_vads(&sources),
        )
        .await
    }

    #[tokio::test]
    async fn stereo_produces_segments_from_both_channels_in_time_order() {
        let root = tempfile::tempdir().unwrap();
        // Mesmo comprimento total (3 s): esquerda fala em 0.2..1s; direita em 2..3s.
        let left = burst(48_000, 0.2, 3.0);
        let right = burst(48_000, 2.0, 3.0);
        let wav = write_wav(&root.path().join("a.wav"), 48_000, 2, &[left, right]);
        let collector = FakeCollector::new();
        let out = transcribe_wav(
            root.path(),
            collector.clone(),
            &wav,
            AudioChannelSource::SystemAudio,
        )
        .await
        .unwrap();

        // A sessão está completed e o áudio foi convertido para FLAC verificado.
        assert!(out.audio_path.as_ref().unwrap().ends_with("audio.flac"));
        let meta = std::fs::read_to_string(out.session_dir.join("metadata.json")).unwrap();
        assert!(meta.contains("\"completed\""));

        // O `transcript.txt` tem falas dos dois canais, e o mic vem antes do remoto em tempo.
        let txt = std::fs::read_to_string(&out.transcript_txt_path).unwrap();
        assert!(
            txt.contains("Você:"),
            "esperava fala do mic (LocalMic) em {txt}"
        );
        assert!(
            txt.contains("Remoto:"),
            "esperava fala do sistema (SystemAudio) em {txt}"
        );
        // A linha do mic (esquerda, começa em -0s) deve vir antes da do remoto (fala em 2s).
        let mic_line = txt.find("Você:").unwrap();
        let rem_line = txt.find("Remoto:").unwrap();
        assert!(mic_line < rem_line, "mic antes de remoto na ordem de tempo");
    }

    #[tokio::test]
    async fn mono_uses_selected_channel_and_creates_completed_session() {
        let root = tempfile::tempdir().unwrap();
        let mono = burst(44_100, 0.3, 2.0);
        let wav = write_wav(&root.path().join("m.wav"), 44_100, 1, &[mono]);
        let collector = FakeCollector::new();
        let out = transcribe_wav(
            root.path(),
            collector.clone(),
            &wav,
            AudioChannelSource::LocalMic,
        )
        .await
        .unwrap();
        assert!(out.segment_count >= 1);

        // O texto da sessão é encontrável por `search`.
        let store = store(root.path());
        let hits = store.search_fts("sintese", 10).await.unwrap();
        assert_eq!(hits.len(), 1, "a busca deveria achar a sessão");
        let hits2 = store.search_fts("síntese-0", 10).await.unwrap();
        assert_eq!(hits2.len(), 1);
    }

    #[tokio::test]
    async fn flac_input_is_supported() {
        let root = tempfile::tempdir().unwrap();
        let mono = burst(48_000, 0.2, 1.5);
        let wav = write_wav(&root.path().join("x.wav"), 48_000, 1, &[mono]);
        let flac = root.path().join("x.flac");
        kage_core_storage::audio_codec::convert_wav_to_flac(&wav, &flac).unwrap();
        let collector = FakeCollector::new();
        let out = transcribe_wav(
            root.path(),
            collector.clone(),
            &flac,
            AudioChannelSource::SystemAudio,
        )
        .await
        .unwrap();
        assert!(out.audio_path.as_ref().unwrap().ends_with("audio.flac"));
        assert!(out.segment_count >= 1);
    }

    #[tokio::test]
    async fn invalid_or_empty_input_errors_without_recording_session() {
        let root = tempfile::tempdir().unwrap();
        // Um WAV vazio (0 quadros de dados).
        let empty = root.path().join("empty.wav");
        std::fs::write(&empty, [0u8; 0]).unwrap();
        let collector = FakeCollector::new();
        let res = transcribe_wav(
            root.path(),
            collector.clone(),
            &empty,
            AudioChannelSource::SystemAudio,
        )
        .await;
        assert!(res.is_err(), "arquivo vazio deveria falhar");

        // Nenhuma sessão gravando fica para trás.
        let store = store(root.path());
        let rec = store
            .database()
            .read(|c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM sessions WHERE status = 'recording'",
                    [],
                    |r| r.get::<_, i64>(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(rec, 0, "nenhuma sessão em `recording` após erro de entrada");
    }
}
