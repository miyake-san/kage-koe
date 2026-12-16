//! Orquestrador de transcrição em lote de um arquivo (`kage-core transcribe`) e da retranscrição
//! de uma sessão existente (`kage-core transcribe --session <id>`, [`retranscribe_session`]).
//!
//! Independente de SO e de provedor: recebe o arquivo de áudio (`.wav`/`.flac`), o store, um motor
//! de STT **por injeção** e um detector de VAD por canal. A lógica (_decode → split de canais →
//! reamostragem → VAD → STT → sessão completa_) fica aqui; as peças específicas do macOS (Apple
//! Speech real, `SequentialRecognizer`) vivem em [`super::transcribe`].
//!
//! Convenção de canais (igual ao `record`): estéreo → esquerda `LocalMic` (“Você”), direita
//! `SystemAudio` (“Remoto”). Mono → um único canal, escolhido por `mono_channel` (padrão `SystemAudio`).
//! Qualquer taxa de amostragem funciona: só VAD/STT usam 16 kHz; o áudio salvo mantém a taxa original.
//!
//! No estéreo, o [bleed gate](crate::bleed) descarta as falas do mic que são só o alto-falante
//! vazando (o arquivo inteiro está disponível, então cada fala é julgada com o sistema completo).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use kage_core_bus::{
    AudioChannelSource, CaptureMode, SessionId, SessionMetadata, TranscriptSegment,
};
use kage_core_storage::{SessionStatus, SessionStore, StorageError, TranscriptFile};
use kage_core_vad::{SpeechSegmenter, VadConfig, VadSpeechChunk, VoiceActivityDetector};
use thiserror::Error;
use uuid::Uuid;

// `StreamResampler` fica em `kage-core-audio/dsp`.
use kage_core_audio::dsp::StreamResampler;

use crate::bleed::{BleedGate, BleedGateConfig, Verdict};
use crate::recording::ChannelLanguages;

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
    #[error("nenhuma sessão com o id `{0}` (veja os ids com `kage-core sessions --json`)")]
    SessionNotFound(String),
    #[error("o prefixo `{prefix}` serve para mais de uma sessão ({}); use mais caracteres do id", .matches.join(", "))]
    AmbiguousSession {
        prefix: String,
        matches: Vec<String>,
    },
    #[error("a sessão {0} ainda não terminou: {1}")]
    SessionActive(String, String),
    #[error("a sessão {0} não tem áudio para retranscrever (procurei `audio.flac` e `audio.wav` em {1})")]
    NoAudio(String, String),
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

/// Opções além do [`TranscribeRequest`] (idioma do canal remoto e bleed gate).
#[derive(Debug, Clone)]
pub struct TranscribeOptions {
    /// Idioma do canal do sistema ("Remoto"); `None` = o mesmo de `TranscribeRequest::language`,
    /// que vale para o mic ("Você").
    pub language_remote: Option<String>,
    /// Bleed gate das falas do mic (`None` = desligado). Só roda em arquivos estéreo.
    pub bleed_gate: Option<BleedGateConfig>,
}

impl Default for TranscribeOptions {
    fn default() -> Self {
        Self {
            language_remote: None,
            bleed_gate: Some(BleedGateConfig::default()),
        }
    }
}

/// Resultado da transcrição em lote.
#[derive(Debug)]
pub struct TranscribeOutcome {
    pub session_id: SessionId,
    pub session_dir: PathBuf,
    pub segment_count: usize,
    /// Falas do mic descartadas pelo bleed gate (`None` = gate desligado ou arquivo mono).
    pub bleed_discarded: Option<u64>,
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
/// o VAD/STT usa 16 kHz. Usa as [`TranscribeOptions`] padrão (mesmo idioma nos dois canais, bleed
/// gate ligado).
pub async fn transcribe(
    store: Arc<dyn SessionStore>,
    engine: Arc<dyn SttEngine>,
    req: TranscribeRequest,
    vads: Vec<(AudioChannelSource, Box<dyn VoiceActivityDetector>)>,
) -> Result<TranscribeOutcome, TranscribeError> {
    transcribe_with(store, engine, req, TranscribeOptions::default(), vads).await
}

/// Como [`transcribe`], com idioma por canal e bleed gate configuráveis. O motor de STT já deve
/// ter sido montado com o idioma de cada canal (`ChannelLanguages`); aqui o idioma vai para o
/// `language_hint` da sessão e para o `language` de cada segmento (o locale do canal dele).
pub async fn transcribe_with(
    store: Arc<dyn SessionStore>,
    engine: Arc<dyn SttEngine>,
    req: TranscribeRequest,
    options: TranscribeOptions,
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
    let languages = ChannelLanguages::new(req.language.clone(), options.language_remote.clone());
    let sources: Vec<AudioChannelSource> = tracks.iter().map(|t| t.source).collect();
    // Só no estéreo há o canal do sistema para comparar com o mic.
    let mut gate = options
        .bleed_gate
        .filter(|_| mode == CaptureMode::MeetingDualTrack)
        .map(|config| BleedGate::new(config, VadConfig::meeting_default().sample_rate_hz));

    let session_id = Uuid::new_v4();
    let metadata = SessionMetadata {
        title: req.title.clone(),
        tags: req.tags.clone(),
        language_hint: Some(languages.session_hint(&sources)),
        ..SessionMetadata::default()
    };
    let dir = store
        .create_session(session_id, mode, req.started_at, &metadata)
        .await?;

    // Escreve o áudio de entrada como WAV PCM16 no diretório (mesma taxa e canais originais).
    let wav_path = dir.join("audio.wav");
    write_pcm16_wav(&wav_path, &decoded)?;

    let (segments, bleed_discarded) = transcribe_tracks(
        session_id,
        &decoded,
        &tracks,
        &languages,
        gate.as_mut(),
        engine.as_ref(),
        vads,
    )?;

    if !segments.is_empty() {
        store.append_segments(&segments).await?;
    }

    let finalized = store.finalize_session(session_id, Utc::now()).await?;

    Ok(TranscribeOutcome {
        session_id,
        session_dir: dir,
        segment_count: finalized.segment_count,
        bleed_discarded: gate.is_some().then_some(bleed_discarded),
        audio_path: finalized.audio_path,
        transcript_txt_path: finalized.transcript_txt_path,
        transcript_json_path: finalized.transcript_json_path,
    })
}

/// Arquivos de áudio final de uma sessão, na ordem de preferência para retranscrever: o FLAC
/// verificado; o WAV quando a conversão falhou (ou o formato final configurado é WAV).
const SESSION_AUDIO_FILES: [&str; 2] = ["audio.flac", "audio.wav"];

/// Uma sessão encerrada pronta para retranscrever (`kage-core transcribe --session <id>`).
#[derive(Debug, Clone)]
pub struct SessionAudio {
    pub session_id: SessionId,
    pub session_dir: PathBuf,
    /// `audio.flac`, ou `audio.wav` se a conversão para FLAC falhou.
    pub audio_path: PathBuf,
    /// O canal de todos os segmentos do transcript atual, quando é um só (`None` se misturado ou
    /// vazio). Serve de padrão para o `--channel` de um áudio mono: retranscrever um
    /// `record --mic-only` mantém "Você".
    pub previous_channel: Option<AudioChannelSource>,
}

/// Acha a sessão pelo id ou por um prefixo único dele e confere que ela pode ser retranscrita:
/// existe, já terminou (sem `status = recording` e sem `*.part` na pasta) e tem áudio final.
pub async fn find_session_audio(
    store: &dyn SessionStore,
    id_or_prefix: &str,
) -> Result<SessionAudio, TranscribeError> {
    let wanted = id_or_prefix.trim();
    // Até 6 candidatos bastam para dizer "ambíguo" e listar alguns.
    let found = store.find_sessions_by_id_prefix(wanted, 6).await?;
    let session = match found.as_slice() {
        [] => return Err(TranscribeError::SessionNotFound(wanted.to_string())),
        [one] => one,
        many => {
            // Um id completo nunca é ambíguo (é prefixo só de si mesmo); aqui é sempre prefixo.
            return Err(TranscribeError::AmbiguousSession {
                prefix: wanted.to_string(),
                matches: many.iter().map(|s| s.session_id.to_string()).collect(),
            });
        }
    };
    let id = session.session_id.to_string();
    let dir = session.dir_path.clone();
    if session.status == SessionStatus::Recording {
        return Err(TranscribeError::SessionActive(
            id,
            "ela está em gravação (se o processo morreu, rode `kage-core doctor` antes)".into(),
        ));
    }
    if let Some(part) = part_file_in(&dir)? {
        return Err(TranscribeError::SessionActive(
            id,
            format!("há uma gravação em andamento ({})", part.display()),
        ));
    }
    let audio_path = SESSION_AUDIO_FILES
        .iter()
        .map(|name| dir.join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| TranscribeError::NoAudio(id.clone(), dir.display().to_string()))?;
    Ok(SessionAudio {
        session_id: session.session_id,
        previous_channel: previous_channel(&dir),
        session_dir: dir,
        audio_path,
    })
}

/// O primeiro `*.part` da pasta (áudio que outro processo ainda grava).
fn part_file_in(dir: &Path) -> Result<Option<PathBuf>, TranscribeError> {
    let mut parts: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "part"))
        .collect();
    parts.sort();
    Ok(parts.into_iter().next())
}

/// O canal único dos segmentos do `transcript.json` atual (`None` se não há arquivo, segmento ou
/// se há mais de um canal).
fn previous_channel(dir: &Path) -> Option<AudioChannelSource> {
    let bytes = std::fs::read(dir.join("transcript.json")).ok()?;
    let file: TranscriptFile = serde_json::from_slice(&bytes).ok()?;
    let first = file.segments.first()?.channel;
    file.segments
        .iter()
        .all(|s| s.channel == first)
        .then_some(first)
}

/// Pedido de retranscrição de uma sessão (as mesmas opções do `transcribe` de arquivo, menos
/// título e etiquetas, que já são da sessão).
#[derive(Debug, Clone)]
pub struct RetranscribeRequest {
    /// Idioma do mic ("Você"); o do sistema vem de [`TranscribeOptions::language_remote`].
    pub language: String,
    /// Canal usado quando o áudio da sessão é mono.
    pub mono_channel: AudioChannelSource,
}

/// Resultado da retranscrição.
#[derive(Debug)]
pub struct RetranscribeOutcome {
    pub session_id: SessionId,
    pub session_dir: PathBuf,
    /// O áudio relido (`audio.flac` ou `audio.wav`).
    pub audio_path: PathBuf,
    pub segment_count: usize,
    /// Falas do mic descartadas pelo bleed gate (`None` = gate desligado ou áudio mono).
    pub bleed_discarded: Option<u64>,
    pub transcript_txt_path: PathBuf,
    pub transcript_json_path: PathBuf,
    /// `transcript.prev.json`, com o transcript que foi trocado.
    pub previous_transcript_path: Option<PathBuf>,
}

/// Retranscreve o áudio final de uma sessão encerrada e troca o transcript dela
/// ([`SessionStore::replace_transcript`]: atômico, o anterior fica em `transcript.prev.json`).
///
/// Mesmo pipeline do `transcribe` de arquivo (VAD por canal, bleed gate no estéreo, idioma por
/// canal); o áudio, os metadados e o resumo da sessão não mudam. Se a decodificação ou o STT
/// falharem, o transcript antigo fica intacto.
pub async fn retranscribe_session(
    store: Arc<dyn SessionStore>,
    engine: Arc<dyn SttEngine>,
    target: &SessionAudio,
    req: RetranscribeRequest,
    options: TranscribeOptions,
    vads: Vec<(AudioChannelSource, Box<dyn VoiceActivityDetector>)>,
) -> Result<RetranscribeOutcome, TranscribeError> {
    let decoded = decode_audio(&target.audio_path)?;
    if decoded.interleaved.is_empty() {
        return Err(TranscribeError::Empty(format!(
            "{}",
            target.audio_path.display()
        )));
    }
    let (mode, tracks) = split_channels(&decoded, req.mono_channel);
    let languages = ChannelLanguages::new(req.language, options.language_remote);
    let mut gate = options
        .bleed_gate
        .filter(|_| mode == CaptureMode::MeetingDualTrack)
        .map(|config| BleedGate::new(config, VadConfig::meeting_default().sample_rate_hz));

    let (segments, bleed_discarded) = transcribe_tracks(
        target.session_id,
        &decoded,
        &tracks,
        &languages,
        gate.as_mut(),
        engine.as_ref(),
        vads,
    )?;
    let replaced = store
        .replace_transcript(target.session_id, &segments)
        .await?;

    Ok(RetranscribeOutcome {
        session_id: target.session_id,
        session_dir: replaced.session_dir,
        audio_path: target.audio_path.clone(),
        segment_count: replaced.segment_count,
        bleed_discarded: gate.is_some().then_some(bleed_discarded),
        transcript_txt_path: replaced.transcript_txt_path,
        transcript_json_path: replaced.transcript_json_path,
        previous_transcript_path: replaced.previous_transcript_path,
    })
}

/// O miolo comum ao `transcribe` de arquivo e à retranscrição de sessão: VAD por canal (16 kHz),
/// bleed gate nas falas do mic, STT e segmentos finais em ordem de tempo, cada um com o idioma do
/// seu canal. Devolve os segmentos e quantas falas do mic o gate descartou (0 sem gate).
fn transcribe_tracks(
    session_id: SessionId,
    decoded: &DecodedAudio,
    tracks: &[ChannelTrack],
    languages: &ChannelLanguages,
    mut gate: Option<&mut BleedGate>,
    engine: &dyn SttEngine,
    vads: Vec<(AudioChannelSource, Box<dyn VoiceActivityDetector>)>,
) -> Result<(Vec<TranscriptSegment>, u64), TranscribeError> {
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
        // Posição (amostras a 16 kHz) do próximo bloco: o relógio de stream do bleed gate.
        let mut position: u64 = 0;
        let rate16 = u64::from(vad_config.sample_rate_hz.max(1));
        for win in track.chunks(block) {
            resampled.clear();
            resampler.process(win, &mut resampled);
            if let Some(gate) = gate.as_mut() {
                gate.push(source, &resampled, position * 1000 / rate16);
            }
            position += resampled.len() as u64;
            for chunk in segmenter.push(&resampled).unwrap_or_default() {
                chunks16.push((i, chunk));
            }
        }
        resampled.clear();
        resampler.flush(&mut resampled);
        if let Some(gate) = gate.as_mut() {
            gate.push(source, &resampled, position * 1000 / rate16);
        }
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

    // Com as duas trilhas inteiras no gate, cada fala do mic é julgada com o sistema completo.
    let mut bleed_discarded = 0u64;
    for (_i, chunk) in chunks16 {
        if let Some(gate) = gate
            .as_ref()
            .filter(|_| chunk.channel == AudioChannelSource::LocalMic)
        {
            if gate.verdict(chunk.start_ms, chunk.end_ms, true, true) == Verdict::Bleed {
                bleed_discarded += 1;
                continue;
            }
        }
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
            // O motor foi montado com o locale de cada canal (`--lang` / `--lang-remote`).
            language: Some(languages.for_channel(e.channel).to_string()),
        })
        .collect();
    // Ordem de tempo da sessão, independente da ordem em que o motor devolveu.
    segments.sort_by_key(|s| (s.start_ms, s.end_ms));
    Ok((segments, bleed_discarded))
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
        /// Texto de cada fala: `<prefixo>-<n>`.
        prefix: &'static str,
    }
    impl FakeCollector {
        fn new() -> Arc<Self> {
            Self::with_prefix("síntese")
        }
        fn with_prefix(prefix: &'static str) -> Arc<Self> {
            Arc::new(Self {
                chunks: Mutex::new(Vec::new()),
                n: AtomicUsize::new(0),
                prefix,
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
                    text: format!("{}-{n}", self.prefix),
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

    async fn transcribe_wav_with(
        root: &std::path::Path,
        wav: &Path,
        mono_channel: AudioChannelSource,
        options: TranscribeOptions,
    ) -> TranscribeOutcome {
        let store: Arc<dyn SessionStore> = Arc::new(store(root));
        let decoded = decode_audio(wav).unwrap();
        let (_mode, tracks) = split_channels(&decoded, mono_channel);
        let sources: Vec<AudioChannelSource> = tracks.into_iter().map(|t| t.source).collect();
        transcribe_with(
            store,
            FakeCollector::new(),
            TranscribeRequest {
                input_path: wav.to_path_buf(),
                title: Some("Bleed".into()),
                tags: Vec::new(),
                language: "pt-BR".into(),
                mono_channel,
                started_at: Utc::now(),
            },
            options,
            energy_vads(&sources),
        )
        .await
        .unwrap()
    }

    /// Arquivo estéreo de uma reunião sem fone: o remoto fala em 0,5–2,5 s e o mic só capta o
    /// alto-falante (−24 dB, 20 ms depois).
    fn echo_wav(root: &std::path::Path) -> PathBuf {
        let rate = 48_000;
        let right = burst(rate, 0.5, 2.5);
        let delay = (rate / 50) as usize;
        let left: Vec<f32> = (0..right.len())
            .map(|i| {
                let noise = if i % 2 == 0 { 3e-4 } else { -3e-4 };
                noise
                    + if i >= delay {
                        0.06 * right[i - delay]
                    } else {
                        0.0
                    }
            })
            .collect();
        let mut right = right;
        right.extend(std::iter::repeat_n(3e-4, rate as usize));
        let mut left = left;
        left.extend(std::iter::repeat_n(3e-4, rate as usize));
        write_wav(&root.join("eco.wav"), rate, 2, &[left, right])
    }

    #[tokio::test]
    async fn stereo_bleed_gate_drops_the_speaker_echo_on_the_mic() {
        let root = tempfile::tempdir().unwrap();
        let wav = echo_wav(root.path());
        let out = transcribe_wav_with(
            root.path(),
            &wav,
            AudioChannelSource::SystemAudio,
            TranscribeOptions::default(),
        )
        .await;

        assert_eq!(out.bleed_discarded, Some(1));
        assert_eq!(out.segment_count, 1);
        let txt = std::fs::read_to_string(&out.transcript_txt_path).unwrap();
        assert!(txt.contains("Remoto:") && !txt.contains("Você:"), "{txt}");
    }

    #[tokio::test]
    async fn stereo_without_the_bleed_gate_keeps_the_echo() {
        let root = tempfile::tempdir().unwrap();
        let wav = echo_wav(root.path());
        let options = TranscribeOptions {
            bleed_gate: None,
            ..TranscribeOptions::default()
        };
        let out =
            transcribe_wav_with(root.path(), &wav, AudioChannelSource::SystemAudio, options).await;

        assert_eq!(out.bleed_discarded, None);
        assert_eq!(out.segment_count, 2);
    }

    #[tokio::test]
    async fn session_language_hint_follows_the_channel_language() {
        let root = tempfile::tempdir().unwrap();
        let options = TranscribeOptions {
            language_remote: Some("en-US".into()),
            ..TranscribeOptions::default()
        };
        let hint = |dir: &Path| {
            let meta: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(dir.join("metadata.json")).unwrap())
                    .unwrap();
            meta["language_hint"].as_str().map(str::to_string)
        };

        // Mono como "Remoto": a sessão leva o idioma remoto.
        let mono = write_wav(
            &root.path().join("m.wav"),
            16_000,
            1,
            &[burst(16_000, 0.3, 1.5)],
        );
        let out = transcribe_wav_with(
            root.path(),
            &mono,
            AudioChannelSource::SystemAudio,
            options.clone(),
        )
        .await;
        assert_eq!(hint(&out.session_dir).as_deref(), Some("en-US"));
        assert_eq!(out.bleed_discarded, None, "mono: sem gate");

        // Mono como "Você" e estéreo: o idioma do mic.
        let out = transcribe_wav_with(
            root.path(),
            &mono,
            AudioChannelSource::LocalMic,
            options.clone(),
        )
        .await;
        assert_eq!(hint(&out.session_dir).as_deref(), Some("pt-BR"));
        let wav = echo_wav(root.path());
        let out =
            transcribe_wav_with(root.path(), &wav, AudioChannelSource::SystemAudio, options).await;
        assert_eq!(hint(&out.session_dir).as_deref(), Some("pt-BR"));
    }

    /// (canal, idioma) dos segmentos do `transcript.json`, na ordem do arquivo.
    fn segment_languages(out: &TranscribeOutcome) -> Vec<(AudioChannelSource, Option<String>)> {
        let file: kage_core_storage::TranscriptFile =
            serde_json::from_slice(&std::fs::read(&out.transcript_json_path).unwrap()).unwrap();
        file.segments
            .into_iter()
            .map(|s| (s.channel, s.language))
            .collect()
    }

    #[tokio::test]
    async fn each_segment_carries_the_language_of_its_channel() {
        let root = tempfile::tempdir().unwrap();
        // Você fala em 0,2–1,0 s e o Remoto em 2,0–3,0 s (sem eco: o gate fica desligado).
        let mut left = burst(48_000, 0.2, 1.0);
        left.extend(std::iter::repeat_n(3e-4, 48_000 * 2));
        let right = burst(48_000, 2.0, 3.0);
        let wav = write_wav(&root.path().join("idiomas.wav"), 48_000, 2, &[left, right]);
        let options = TranscribeOptions {
            language_remote: Some("en-US".into()),
            bleed_gate: None,
        };
        let out =
            transcribe_wav_with(root.path(), &wav, AudioChannelSource::SystemAudio, options).await;

        assert_eq!(
            segment_languages(&out),
            [
                (AudioChannelSource::LocalMic, Some("pt-BR".to_string())),
                (AudioChannelSource::SystemAudio, Some("en-US".to_string())),
            ]
        );
        // O `transcript.txt` não mostra o idioma.
        let txt = std::fs::read_to_string(&out.transcript_txt_path).unwrap();
        assert!(!txt.contains("pt-BR") && !txt.contains("en-US"), "{txt}");

        // Mono como "Remoto": o segmento leva o idioma remoto; sem `--lang-remote`, o de `--lang`.
        let mono = write_wav(
            &root.path().join("m.wav"),
            16_000,
            1,
            &[burst(16_000, 0.3, 1.5)],
        );
        let remote_only = TranscribeOptions {
            language_remote: Some("en-US".into()),
            ..TranscribeOptions::default()
        };
        let out = transcribe_wav_with(
            root.path(),
            &mono,
            AudioChannelSource::SystemAudio,
            remote_only,
        )
        .await;
        assert_eq!(
            segment_languages(&out),
            [(AudioChannelSource::SystemAudio, Some("en-US".to_string()))]
        );
        let out = transcribe_wav_with(
            root.path(),
            &mono,
            AudioChannelSource::SystemAudio,
            TranscribeOptions::default(),
        )
        .await;
        assert_eq!(
            segment_languages(&out),
            [(AudioChannelSource::SystemAudio, Some("pt-BR".to_string()))]
        );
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

    // --- Retranscrição (`transcribe --session`) -------------------------------------------

    /// Retranscreve `target` com o motor falso `<prefix>-<n>`, montando os VADs pelos canais do
    /// áudio da sessão (como o `transcribe.rs` faz).
    async fn retranscribe_with(
        store: Arc<dyn SessionStore>,
        target: &SessionAudio,
        prefix: &'static str,
        mono_channel: AudioChannelSource,
        options: TranscribeOptions,
    ) -> Result<RetranscribeOutcome, TranscribeError> {
        let decoded = decode_audio(&target.audio_path)?;
        let (_mode, tracks) = split_channels(&decoded, mono_channel);
        let sources: Vec<AudioChannelSource> = tracks.into_iter().map(|t| t.source).collect();
        retranscribe_session(
            store,
            FakeCollector::with_prefix(prefix),
            target,
            RetranscribeRequest {
                language: "pt-BR".into(),
                mono_channel,
            },
            options,
            energy_vads(&sources),
        )
        .await
    }

    #[tokio::test]
    async fn retranscribe_session_replaces_the_transcript_in_place() {
        let root = tempfile::tempdir().unwrap();
        // Você em 0,2–1,0 s e Remoto em 2,0–3,0 s, transcritos antes pelo motor "síntese".
        let mut left = burst(48_000, 0.2, 1.0);
        left.extend(std::iter::repeat_n(3e-4, 48_000 * 2));
        let right = burst(48_000, 2.0, 3.0);
        let wav = write_wav(&root.path().join("reuniao.wav"), 48_000, 2, &[left, right]);
        let first = transcribe_wav(
            root.path(),
            FakeCollector::new(),
            &wav,
            AudioChannelSource::SystemAudio,
        )
        .await
        .unwrap();
        let meta_before = std::fs::read(first.session_dir.join("metadata.json")).unwrap();
        let json_before = std::fs::read(&first.transcript_json_path).unwrap();

        // Prefixo do id (8 caracteres), como o usuário copiaria do `sessions --json`.
        let store: Arc<dyn SessionStore> = Arc::new(store(root.path()));
        let prefix = first.session_id.to_string()[..8].to_string();
        let target = find_session_audio(store.as_ref(), &prefix).await.unwrap();
        assert_eq!(target.session_id, first.session_id);
        assert!(target.audio_path.ends_with("audio.flac"));
        assert_eq!(target.previous_channel, None, "dois canais no transcript");

        let options = TranscribeOptions {
            language_remote: Some("en-US".into()),
            bleed_gate: None,
        };
        let out = retranscribe_with(
            store.clone(),
            &target,
            "refeito",
            AudioChannelSource::SystemAudio,
            options,
        )
        .await
        .unwrap();

        // Mesma sessão, mesma pasta; nenhuma sessão nova.
        assert_eq!(out.session_id, first.session_id);
        assert_eq!(out.session_dir, first.session_dir);
        assert_eq!(out.segment_count, 2);
        assert_eq!(store.list_sessions(10, 0).await.unwrap().len(), 1);

        // A busca acha o transcript novo e não o antigo.
        let hits = store.search_fts("refeito", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session_id, first.session_id);
        assert!(store.search_fts("sintese", 10).await.unwrap().is_empty());

        // Disco: o anterior em `transcript.prev.json`, o novo com o idioma de cada canal.
        assert_eq!(
            std::fs::read(out.previous_transcript_path.as_ref().unwrap()).unwrap(),
            json_before
        );
        let txt = std::fs::read_to_string(&out.transcript_txt_path).unwrap();
        assert!(txt.contains("Você: refeito-") && txt.contains("Remoto: refeito-"));
        assert!(!txt.contains("síntese"), "{txt}");
        let file: kage_core_storage::TranscriptFile =
            serde_json::from_slice(&std::fs::read(&out.transcript_json_path).unwrap()).unwrap();
        let langs: Vec<_> = file
            .segments
            .iter()
            .map(|s| (s.channel, s.language.as_deref()))
            .collect();
        assert_eq!(
            langs,
            [
                (AudioChannelSource::LocalMic, Some("pt-BR")),
                (AudioChannelSource::SystemAudio, Some("en-US")),
            ]
        );

        // Áudio e metadados da sessão não mudam.
        assert_eq!(
            std::fs::read(first.session_dir.join("metadata.json")).unwrap(),
            meta_before
        );
        assert!(out.audio_path.ends_with("audio.flac"));
    }

    #[tokio::test]
    async fn retranscribe_runs_the_bleed_gate_on_stereo_sessions() {
        let root = tempfile::tempdir().unwrap();
        let wav = echo_wav(root.path());
        let first = transcribe_wav_with(
            root.path(),
            &wav,
            AudioChannelSource::SystemAudio,
            TranscribeOptions {
                bleed_gate: None,
                ..TranscribeOptions::default()
            },
        )
        .await;
        assert_eq!(first.segment_count, 2, "sem gate, o eco virou \"Você\"");

        let store: Arc<dyn SessionStore> = Arc::new(store(root.path()));
        let target = find_session_audio(store.as_ref(), &first.session_id.to_string())
            .await
            .unwrap();
        let out = retranscribe_with(
            store,
            &target,
            "limpo",
            AudioChannelSource::SystemAudio,
            TranscribeOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(out.bleed_discarded, Some(1));
        assert_eq!(out.segment_count, 1);
        let txt = std::fs::read_to_string(&out.transcript_txt_path).unwrap();
        assert!(txt.contains("Remoto:") && !txt.contains("Você:"), "{txt}");
    }

    #[tokio::test]
    async fn retranscribe_falls_back_to_wav_and_keeps_the_mono_channel() {
        let root = tempfile::tempdir().unwrap();
        // Formato final WAV: a sessão fica só com `audio.wav` (o caso "a conversão falhou").
        let wav_store = |root: &Path| -> Arc<dyn SessionStore> {
            Arc::new(store(root).with_final_audio_format(kage_core_storage::FinalAudioFormat::Wav))
        };
        let mono = write_wav(
            &root.path().join("so-mic.wav"),
            16_000,
            1,
            &[burst(16_000, 0.3, 1.5)],
        );
        let first = transcribe_with(
            wav_store(root.path()),
            FakeCollector::new(),
            TranscribeRequest {
                input_path: mono,
                title: Some("Só mic".into()),
                tags: Vec::new(),
                language: "pt-BR".into(),
                mono_channel: AudioChannelSource::LocalMic,
                started_at: Utc::now(),
            },
            TranscribeOptions::default(),
            energy_vads(&[AudioChannelSource::LocalMic]),
        )
        .await
        .unwrap();
        assert!(first.audio_path.as_ref().unwrap().ends_with("audio.wav"));

        let store = wav_store(root.path());
        let target = find_session_audio(store.as_ref(), &first.session_id.to_string())
            .await
            .unwrap();
        assert!(target.audio_path.ends_with("audio.wav"));
        assert_eq!(target.previous_channel, Some(AudioChannelSource::LocalMic));

        let mono_channel = target
            .previous_channel
            .unwrap_or(AudioChannelSource::SystemAudio);
        let out = retranscribe_with(
            store,
            &target,
            "outra",
            mono_channel,
            TranscribeOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(out.bleed_discarded, None, "mono: sem gate");
        let txt = std::fs::read_to_string(&out.transcript_txt_path).unwrap();
        assert!(txt.contains("Você: outra-0"), "{txt}");
    }

    #[tokio::test]
    async fn find_session_audio_rejects_unknown_ambiguous_active_or_silent_sessions() {
        let root = tempfile::tempdir().unwrap();
        let sqlite = store(root.path());
        let store: &dyn SessionStore = &sqlite;

        let err = find_session_audio(store, "0badc0de").await.unwrap_err();
        assert!(matches!(err, TranscribeError::SessionNotFound(_)), "{err}");
        let err = find_session_audio(store, "não-é-id").await.unwrap_err();
        assert!(matches!(err, TranscribeError::SessionNotFound(_)), "{err}");

        // Dois ids com o mesmo começo, ainda gravando.
        let a: SessionId = "abcdef01-2345-4678-9abc-000000000001".parse().unwrap();
        let b: SessionId = "abcdef01-2345-4678-9abc-000000000002".parse().unwrap();
        for id in [a, b] {
            store
                .create_session(
                    id,
                    CaptureMode::MicOnly,
                    Utc::now(),
                    &SessionMetadata::default(),
                )
                .await
                .unwrap();
        }
        let err = find_session_audio(store, "abcdef01").await.unwrap_err();
        assert!(
            matches!(&err, TranscribeError::AmbiguousSession { matches, .. } if matches.len() == 2),
            "{err}"
        );
        assert!(err.to_string().contains(&a.to_string()), "{err}");

        // O id completo desfaz a ambiguidade; a sessão ainda grava.
        let err = find_session_audio(store, &a.to_string()).await.unwrap_err();
        assert!(matches!(err, TranscribeError::SessionActive(..)), "{err}");
        assert!(err.to_string().contains("doctor"), "{err}");

        // Encerrada, mas sem áudio.
        let dir = store
            .finalize_session(a, Utc::now())
            .await
            .unwrap()
            .session_dir;
        let err = find_session_audio(store, &a.to_string()).await.unwrap_err();
        assert!(matches!(err, TranscribeError::NoAudio(..)), "{err}");

        // Encerrada no índice, mas outro processo ainda grava um `.part` na pasta.
        std::fs::write(dir.join("audio.wav"), b"RIFF").unwrap();
        std::fs::write(dir.join("audio.wav.part"), b"RIFF").unwrap();
        let err = find_session_audio(store, &a.to_string()).await.unwrap_err();
        assert!(
            matches!(&err, TranscribeError::SessionActive(_, why) if why.contains("audio.wav.part")),
            "{err}"
        );
    }

    #[tokio::test]
    async fn failed_retranscription_keeps_the_old_transcript() {
        let root = tempfile::tempdir().unwrap();
        let mono = write_wav(
            &root.path().join("m.wav"),
            16_000,
            1,
            &[burst(16_000, 0.3, 1.5)],
        );
        let first = transcribe_wav(
            root.path(),
            FakeCollector::new(),
            &mono,
            AudioChannelSource::SystemAudio,
        )
        .await
        .unwrap();
        let json_before = std::fs::read(&first.transcript_json_path).unwrap();

        // O FLAC da sessão corrompido: a decodificação falha antes de qualquer troca.
        std::fs::write(first.audio_path.as_ref().unwrap(), b"fLaC lixo").unwrap();
        let store: Arc<dyn SessionStore> = Arc::new(store(root.path()));
        let target = find_session_audio(store.as_ref(), &first.session_id.to_string())
            .await
            .unwrap();
        let err = retranscribe_with(
            store.clone(),
            &target,
            "nunca",
            AudioChannelSource::SystemAudio,
            TranscribeOptions::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, TranscribeError::InvalidInput(_)), "{err}");

        assert_eq!(
            std::fs::read(&first.transcript_json_path).unwrap(),
            json_before
        );
        assert!(!first.session_dir.join("transcript.prev.json").exists());
        assert_eq!(store.search_fts("sintese", 10).await.unwrap().len(), 1);
    }
}
