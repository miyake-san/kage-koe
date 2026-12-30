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
use crate::recording::{hold_session, ChannelLanguages};
use crate::speech_text::has_speech;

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
    /// O motor de STT falhou (ver [`SttEngine::failure`]). Na retranscrição, o transcript antigo
    /// fica intacto.
    #[error("falha na transcrição: {0}")]
    Stt(String),
    /// O motor de STT falhou depois que a sessão nova já existia: ela é encerrada sem transcrição
    /// (o áudio fica salvo) e pode ser retranscrita.
    #[error(
        "falha na transcrição: {message}. O áudio ficou salvo na sessão {session_id}, sem \
         transcrição; depois de corrigir, rode `kage-core transcribe --session {session_id}` com as \
         mesmas opções"
    )]
    SttAfterSessionCreated {
        session_id: SessionId,
        message: String,
    },
    /// Configuração do Whisper (modelo, worker, idioma) inválida: nada foi gravado.
    #[error(transparent)]
    Whisper(#[from] whisper::WhisperSetupError),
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
    /// Falha que interrompeu o `finish()` (chamado logo depois dele). `None` = os eventos estão
    /// completos. O Apple Speech descarta as falas com erro e nunca falha aqui; o Whisper
    /// ([`whisper::ProviderBatchStt`]) devolve o erro do worker, e a transcrição para com
    /// [`TranscribeError::Stt`] em vez de gravar um transcript incompleto.
    fn failure(&self) -> Option<String> {
        None
    }
}

/// Um detector de VAD por canal, na ordem dos canais.
pub type ChannelVads = Vec<(AudioChannelSource, Box<dyn VoiceActivityDetector>)>;

/// Um VAD de energia por canal (janela do `meeting_default`). É o VAD do `transcribe` quando a CLI
/// não tem o Silero (`macos-live`).
pub fn energy_vads(sources: &[AudioChannelSource]) -> ChannelVads {
    let window = VadConfig::meeting_default().window_samples;
    sources
        .iter()
        .map(|&s| {
            (
                s,
                Box::new(kage_core_vad::EnergyVad::new(window)) as Box<dyn VoiceActivityDetector>,
            )
        })
        .collect()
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
    // Solta em qualquer saída: um erro daqui em diante deixa a sessão livre para a recuperação.
    let _lease = hold_session(store.as_ref(), session_id);
    let dir = store
        .create_session(session_id, mode, req.started_at, &metadata)
        .await?;

    // Escreve o áudio de entrada como WAV PCM16 no diretório (mesma taxa e canais originais).
    let wav_path = dir.join("audio.wav");
    write_pcm16_wav(&wav_path, &decoded)?;

    let transcribed = transcribe_tracks(
        session_id,
        &decoded,
        &tracks,
        &languages,
        gate.as_mut(),
        engine.as_ref(),
        vads,
    );
    let (segments, bleed_discarded) = match transcribed {
        Ok(done) => done,
        Err(TranscribeError::Stt(message)) => {
            // O motor falhou com a sessão já criada: encerra a sessão sem transcrição (o áudio
            // fica salvo e nada fica em `recording`) para ser retranscrita depois.
            store.finalize_session(session_id, Utc::now()).await?;
            return Err(TranscribeError::SttAfterSessionCreated {
                session_id,
                message,
            });
        }
        Err(other) => return Err(other),
    };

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
            "ela está sendo gravada ou transcrita, ou foi interrompida (neste caso, rode \
             `kage-core doctor` antes; ele não mexe numa sessão em uso)"
                .into(),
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
    if let Some(message) = engine.failure() {
        return Err(TranscribeError::Stt(message));
    }
    let mut segments: Vec<TranscriptSegment> = events
        .into_iter()
        .filter(|e| has_speech(&e.text))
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

// --- Comando `kage-core transcribe` (comum ao Apple Speech e ao Whisper) -------------------------

/// Canais do arquivo, para montar o motor e os VADs antes de transcrever. O canal do mono é o
/// pedido em `--channel` (e com ele o idioma certo). Arquivo sem canais é erro.
pub fn channel_sources(
    input: &Path,
    mono: AudioChannelSource,
) -> Result<Vec<AudioChannelSource>, TranscribeError> {
    let decoded = decode_audio(input)?;
    let (_mode, tracks) = split_channels(&decoded, mono);
    let sources: Vec<AudioChannelSource> = tracks.into_iter().map(|t| t.source).collect();
    if sources.is_empty() {
        return Err(TranscribeError::Empty(format!("{}", input.display())));
    }
    Ok(sources)
}

/// Argumentos de `kage-core transcribe <arquivo>`.
pub struct TranscribeArgs {
    pub input: PathBuf,
    pub title: Option<String>,
    pub tags: Vec<String>,
    /// Idioma do mic ("Você") e do sistema ("Remoto").
    pub languages: ChannelLanguages,
    pub channel: AudioChannelSource,
    /// Bleed gate das falas do mic (`None` = desligado; só roda em arquivo estéreo).
    pub bleed_gate: Option<BleedGateConfig>,
}

/// Argumentos de `kage-core transcribe --session <id>`.
pub struct RetranscribeArgs {
    /// Id da sessão ou um prefixo único dele.
    pub session: String,
    /// Idioma do mic ("Você") e do sistema ("Remoto").
    pub languages: ChannelLanguages,
    /// Canal do áudio mono; `None` = o canal do transcript atual (se for um só), senão `system`.
    pub channel: Option<AudioChannelSource>,
    /// Bleed gate das falas do mic (`None` = desligado; só roda em áudio estéreo).
    pub bleed_gate: Option<BleedGateConfig>,
}

impl RetranscribeArgs {
    /// Canal do áudio mono da sessão: o `--channel`, senão o do transcript atual, senão `system`.
    pub fn mono_channel(&self, target: &SessionAudio) -> AudioChannelSource {
        self.channel
            .or(target.previous_channel)
            .unwrap_or(AudioChannelSource::SystemAudio)
    }
}

/// Motor que transcreveu (vai para a saída da CLI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineInfo {
    /// Id do provedor (`apple-speech`, `whisper-worker`).
    pub provider: String,
    /// Modelo do catálogo (só no Whisper).
    pub model: Option<String>,
}

impl EngineInfo {
    fn json(&self) -> serde_json::Value {
        serde_json::json!({ "provider": self.provider, "model": self.model })
    }

    fn line(&self) -> String {
        match &self.model {
            Some(model) => format!("{} ({model})", self.provider),
            None => self.provider.clone(),
        }
    }
}

/// Transcreve um arquivo numa sessão nova com um motor já montado e imprime o resultado.
pub async fn transcribe_file(
    store: Arc<dyn SessionStore>,
    args: TranscribeArgs,
    engine: Arc<dyn SttEngine>,
    vads: ChannelVads,
    info: &EngineInfo,
    json: bool,
) -> Result<TranscribeOutcome, TranscribeError> {
    let languages = args.languages;
    let req = TranscribeRequest {
        input_path: args.input,
        title: args.title,
        tags: args.tags,
        language: languages.mic.clone(),
        mono_channel: args.channel,
        started_at: Utc::now(),
    };
    let options = TranscribeOptions {
        language_remote: Some(languages.remote.clone()),
        bleed_gate: args.bleed_gate,
    };
    let win = transcribe_with(store, engine, req, options, vads).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "session_id": win.session_id,
                "session_dir": win.session_dir,
                "segment_count": win.segment_count,
                "audio_path": win.audio_path,
                "transcript_txt": win.transcript_txt_path,
                "languages": { "mic": languages.mic, "remote": languages.remote },
                "engine": info.json(),
                "bleed_gate": win.bleed_discarded.map(|n| serde_json::json!({ "discarded": n })),
            }))
            .unwrap_or_default()
        );
    } else {
        println!("✓ Sessão salva em {}", win.session_dir.display());
        println!(
            "  {} segmentos | áudio: {} | transcrição: {}",
            win.segment_count,
            win.audio_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "sem áudio".into()),
            win.transcript_txt_path.display()
        );
        println!("  motor: {}", info.line());
        if let Some(n) = win.bleed_discarded {
            println!("  bleed gate: {n} falas do mic descartadas (eco do alto-falante)");
        }
    }
    Ok(win)
}

/// Retranscreve uma sessão já validada ([`find_session_audio`]) com um motor já montado e
/// imprime o resultado.
pub async fn transcribe_session(
    store: Arc<dyn SessionStore>,
    args: RetranscribeArgs,
    target: &SessionAudio,
    engine: Arc<dyn SttEngine>,
    vads: ChannelVads,
    info: &EngineInfo,
    json: bool,
) -> Result<RetranscribeOutcome, TranscribeError> {
    let mono = args.mono_channel(target);
    let languages = args.languages;
    let req = RetranscribeRequest {
        language: languages.mic.clone(),
        mono_channel: mono,
    };
    let options = TranscribeOptions {
        language_remote: Some(languages.remote.clone()),
        bleed_gate: args.bleed_gate,
    };
    let out = retranscribe_session(store, engine, target, req, options, vads).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "session_id": out.session_id,
                "session_dir": out.session_dir,
                "segment_count": out.segment_count,
                "audio_path": out.audio_path,
                "transcript_txt": out.transcript_txt_path,
                "previous_transcript": out.previous_transcript_path,
                "languages": { "mic": languages.mic, "remote": languages.remote },
                "engine": info.json(),
                "bleed_gate": out.bleed_discarded.map(|n| serde_json::json!({ "discarded": n })),
            }))
            .unwrap_or_default()
        );
    } else {
        println!("✓ Sessão retranscrita: {}", out.session_dir.display());
        println!(
            "  {} segmentos | áudio: {} | transcrição: {}",
            out.segment_count,
            out.audio_path.display(),
            out.transcript_txt_path.display()
        );
        println!("  motor: {}", info.line());
        if let Some(prev) = &out.previous_transcript_path {
            println!("  transcrição anterior: {}", prev.display());
        }
        if let Some(n) = out.bleed_discarded {
            println!("  bleed gate: {n} falas do mic descartadas (eco do alto-falante)");
        }
    }
    Ok(out)
}

/// `kage-core transcribe --engine whisper`: Whisper no `kage-worker-stt` (processo filho
/// encerrável, ADR-0006), sem nenhuma permissão do macOS.
///
/// - **Modelo:** um id do catálogo (padrão [`DEFAULT_WHISPER_MODEL`]) em
///   `<models_dir>/<id>/<arquivo>`, baixado e verificado (SHA-256, `.verified.json`) pelo
///   `ModelManager` (`kage-core models download <id>`).
/// - **Worker:** `--worker <caminho>`, senão `KAGE_WORKER_STT`, senão o `kage-worker-stt` ao lado do
///   executável. No `KageKoe.app`, só o de `Contents/Helpers`: a opção é recusada, e a variável,
///   ignorada com aviso.
/// - **Antes de gravar qualquer coisa**, o worker sobe e carrega o modelo (um pedido de 1 s de
///   silêncio): worker sem a feature `whisper` ou modelo que não carrega dão erro sem criar sessão.
/// - Cada fala vai ao worker com o idioma do seu canal (`--lang` / `--lang-remote`); o bleed gate
///   e o VAD são os mesmos do Apple Speech ([`transcribe_tracks`]).
pub mod whisper {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
    use std::thread;

    use kage_core_bus::{AudioChannelSource, TranscriptSegment};
    use kage_core_storage::SessionStore;
    use kage_core_stt::models::{catalog_entry, embedded_catalog};
    use kage_core_stt::whisper_worker::ENGINE_WHISPER;
    use kage_core_stt::{
        SttProvider, SttRequest, WhisperConfigError, WhisperWorkerConfig, WhisperWorkerProvider,
    };
    use kage_core_vad::VadSpeechChunk;
    use thiserror::Error;
    use uuid::Uuid;

    use super::{
        channel_sources, find_session_audio, transcribe_file, transcribe_session, ChannelVads,
        EngineInfo, RetranscribeArgs, RetranscribeOutcome, SttEngine, SttEvent, TranscribeArgs,
        TranscribeError, TranscribeOutcome,
    };
    use crate::bundle::Location;
    use crate::recording::ChannelLanguages;

    /// Modelo padrão do `--engine whisper` (o melhor custo × qualidade do catálogo).
    pub const DEFAULT_WHISPER_MODEL: &str = "whisper-large-v3-turbo-q5_0";
    /// Variável de ambiente com o caminho do binário do worker.
    pub const WORKER_ENV: &str = "KAGE_WORKER_STT";
    /// Nome do binário do worker (sem a extensão do SO).
    pub const WORKER_BIN_NAME: &str = "kage-worker-stt";
    /// Como compilar o worker com o motor Whisper (Apple Silicon).
    pub const WORKER_BUILD_HINT: &str =
        "cargo build -p kage-worker-stt --features whisper-metal --release";
    /// Trecho da mensagem do `kage-worker-stt` compilado sem a feature `whisper` (ver o
    /// `engine_factory` em `kage-worker-stt/src/main.rs`).
    const NO_WHISPER_FEATURE_MARKER: &str = "sem a feature `whisper`";
    /// Duração do pedido de aquecimento (silêncio a 16 kHz).
    const PREFLIGHT_SAMPLES: usize = 16_000;

    /// De onde veio o caminho do worker.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WorkerOrigin {
        /// `--worker <caminho>`.
        Flag,
        /// `KAGE_WORKER_STT`.
        Env,
        /// Ao lado do executável.
        NextToExe,
        /// O do `KageKoe.app`.
        Bundle,
    }

    /// Falhas ao preparar o Whisper. Todas acontecem antes de qualquer sessão ser criada.
    #[derive(Debug, Error)]
    pub enum WhisperSetupError {
        #[error(
            "o modelo `{id}` não está no catálogo; modelos Whisper: {available} (veja `kage-core \
             models list`)"
        )]
        UnknownModel { id: String, available: String },
        #[error("{0} (veja `kage-core models list`)")]
        InvalidModel(#[from] WhisperConfigError),
        #[error(
            "o modelo Whisper `{id}` não está instalado (procurei {}); baixe com `kage-core models \
             download {id}` (CLI compilada com `--features model-download`)",
            .path.display()
        )]
        ModelMissing { id: String, path: PathBuf },
        #[error(
            "o modelo Whisper `{id}` em {} não passou pela verificação SHA-256 (falta \
             `.verified.json`); baixe de novo com `kage-core models download {id}`",
            .dir.display()
        )]
        ModelUnverified { id: String, dir: PathBuf },
        #[error("{}", worker_not_found(*.origin, .path))]
        WorkerNotFound { path: PathBuf, origin: WorkerOrigin },
        #[error(
            "`--worker` não vale no kage-core do KageKoe.app, que só usa o `{WORKER_BIN_NAME}` do \
             próprio app; tire a opção ou use um kage-core compilado à parte"
        )]
        WorkerOptionInBundle,
        #[error(
            "não achei o `{WORKER_BIN_NAME}` do KageKoe.app (`Contents/Helpers`); instale o app de \
             novo"
        )]
        BundledWorkerMissing,
        #[error(
            "o `kage-worker-stt` em {} foi compilado sem o motor Whisper (feature `whisper`); \
             compile com `{}` e rode o kage-core de `target/release`, ou aponte `{}` para \
             `target/release/kage-worker-stt`",
            .path.display(), WORKER_BUILD_HINT, WORKER_ENV
        )]
        WorkerWithoutWhisper { path: PathBuf },
        #[error("o worker Whisper ({}) não ficou pronto: {message}", .path.display())]
        WorkerFailed { path: PathBuf, message: String },
        #[error("o Whisper não conhece o idioma `{0}` (use um código como pt-BR, en-US ou ja-JP)")]
        UnsupportedLanguage(String),
        #[error("não consegui iniciar o thread do worker Whisper: {0}")]
        Thread(String),
    }

    fn worker_not_found(origin: WorkerOrigin, path: &Path) -> String {
        let path = path.display();
        match origin {
            WorkerOrigin::Flag => format!(
                "o worker passado em `--worker` não existe ou não é um arquivo: {path}; compile-o \
                 com `{WORKER_BUILD_HINT}`"
            ),
            WorkerOrigin::Env => format!(
                "`{WORKER_ENV}` aponta para {path}, que não existe ou não é um arquivo; compile o \
                 worker com `{WORKER_BUILD_HINT}`"
            ),
            WorkerOrigin::NextToExe => format!(
                "não achei o `{WORKER_BIN_NAME}` em {path}; compile-o com `{WORKER_BUILD_HINT}` e \
                 deixe-o ao lado do kage-core (`target/release`), ou aponte `{WORKER_ENV}` (ou \
                 `--worker`) para ele"
            ),
            WorkerOrigin::Bundle => WhisperSetupError::BundledWorkerMissing.to_string(),
        }
    }

    /// Ids dos modelos Whisper do catálogo embutido.
    pub fn whisper_model_ids() -> Vec<String> {
        embedded_catalog()
            .into_iter()
            .filter(|e| e.engine == ENGINE_WHISPER)
            .map(|e| e.id)
            .collect()
    }

    /// Caminho do binário do worker: `flag`, senão `env` (se não vazio), senão ao lado do
    /// `current_exe`, seguindo links. O caminho escolhido precisa ser um arquivo. Num bundle, só o
    /// dele ([`ignored_worker_env`] avisa da variável).
    pub fn locate_worker(
        location: &Location,
        flag: Option<&Path>,
        env: Option<&OsStr>,
        current_exe: Option<&Path>,
    ) -> Result<(PathBuf, WorkerOrigin), WhisperSetupError> {
        let name = format!("{WORKER_BIN_NAME}{}", std::env::consts::EXE_SUFFIX);
        if *location != Location::Outside {
            if flag.is_some() {
                return Err(WhisperSetupError::WorkerOptionInBundle);
            }
            return location
                .helper(&name)
                .map(|path| (path, WorkerOrigin::Bundle))
                .ok_or(WhisperSetupError::BundledWorkerMissing);
        }
        let (path, origin) = if let Some(flag) = flag {
            (flag.to_path_buf(), WorkerOrigin::Flag)
        } else if let Some(env) = env.filter(|value| !value.is_empty()) {
            (PathBuf::from(env), WorkerOrigin::Env)
        } else {
            let path = current_exe.map_or_else(
                || PathBuf::from(&name),
                |exe| {
                    let exe = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
                    exe.with_file_name(&name)
                },
            );
            (path, WorkerOrigin::NextToExe)
        };
        if path.is_file() {
            Ok((path, origin))
        } else {
            Err(WhisperSetupError::WorkerNotFound { path, origin })
        }
    }

    /// O aviso de que `KAGE_WORKER_STT` está definida e não vale: num bundle, só o worker dele.
    pub fn ignored_worker_env(location: &Location, env: Option<&OsStr>) -> Option<String> {
        let ignored = *location != Location::Outside && env.is_some_and(|value| !value.is_empty());
        ignored.then(|| {
            format!("no KageKoe.app só vale o worker do próprio app; ignorado: {WORKER_ENV}")
        })
    }

    /// Arquivo `ggml-*.bin` do modelo `id` em `<models_dir>/<id>/`, já baixado e verificado pelo
    /// `ModelManager` (o `.verified.json` só existe depois do SHA-256 conferido).
    pub fn locate_model(models_dir: &Path, id: &str) -> Result<PathBuf, WhisperSetupError> {
        let entry = catalog_entry(id).ok_or_else(|| WhisperSetupError::UnknownModel {
            id: id.to_string(),
            available: whisper_model_ids().join(", "),
        })?;
        // Recusa o que não for Whisper com SHA-256 (o mesmo filtro do provedor).
        let config = WhisperWorkerConfig::from_catalog_entry(&entry, models_dir, PathBuf::new())?;
        if !config.model_path.is_file() {
            return Err(WhisperSetupError::ModelMissing {
                id: entry.id,
                path: config.model_path,
            });
        }
        let dir = models_dir.join(&entry.id);
        if !dir.join(".verified.json").is_file() {
            return Err(WhisperSetupError::ModelUnverified { id: entry.id, dir });
        }
        Ok(config.model_path)
    }

    /// O Whisper conhece o idioma de cada canal usado.
    pub fn check_languages(
        languages: &ChannelLanguages,
        sources: &[AudioChannelSource],
    ) -> Result<(), WhisperSetupError> {
        // Só a tabela de idiomas do provedor; nenhum processo sobe.
        let probe = WhisperWorkerProvider::new(WhisperWorkerConfig::new("", ""));
        match languages
            .distinct_for(sources)
            .into_iter()
            .find(|lang| !probe.supports_language(lang))
        {
            Some(lang) => Err(WhisperSetupError::UnsupportedLanguage(lang.to_string())),
            None => Ok(()),
        }
    }

    /// Modelo e worker localizados.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct WhisperSetup {
        pub model_id: String,
        pub model_path: PathBuf,
        pub worker: PathBuf,
        pub worker_origin: WorkerOrigin,
    }

    impl WhisperSetup {
        /// Localiza com o ambiente real (`KAGE_WORKER_STT`, `current_exe()`).
        pub fn resolve(
            models_dir: &Path,
            model: Option<&str>,
            worker: Option<&Path>,
        ) -> Result<Self, WhisperSetupError> {
            let env = std::env::var_os(WORKER_ENV);
            let exe = std::env::current_exe().ok();
            let location = Location::current();
            if let Some(warning) = ignored_worker_env(&location, env.as_deref()) {
                eprintln!("⚠ {warning}");
            }
            Self::resolve_with(
                &location,
                models_dir,
                model,
                worker,
                env.as_deref(),
                exe.as_deref(),
            )
        }

        /// Como [`WhisperSetup::resolve`], com o ambiente injetado (testes).
        pub fn resolve_with(
            location: &Location,
            models_dir: &Path,
            model: Option<&str>,
            worker: Option<&Path>,
            env: Option<&OsStr>,
            current_exe: Option<&Path>,
        ) -> Result<Self, WhisperSetupError> {
            let model_id = model.unwrap_or(DEFAULT_WHISPER_MODEL).trim().to_string();
            let model_path = locate_model(models_dir, &model_id)?;
            let (worker, worker_origin) = locate_worker(location, worker, env, current_exe)?;
            Ok(Self {
                model_id,
                model_path,
                worker,
                worker_origin,
            })
        }

        /// Configuração do provedor (padrões do `WhisperWorkerConfig`: ociosidade de 90 s, prazo
        /// por pedido proporcional à duração do áudio). O idioma vai em cada pedido.
        pub fn worker_config(&self) -> WhisperWorkerConfig {
            WhisperWorkerConfig::new(&self.worker, &self.model_path)
        }

        pub fn engine_info(&self) -> EngineInfo {
            EngineInfo {
                provider: kage_core_stt::whisper_worker::WHISPER_WORKER_PROVIDER_ID.to_string(),
                model: Some(self.model_id.clone()),
            }
        }
    }

    /// Traduz a falha do aquecimento: worker sem a feature `whisper` ganha a mensagem de como
    /// compilá-lo; o resto vira [`WhisperSetupError::WorkerFailed`].
    pub fn preflight_error(worker: &Path, message: String) -> WhisperSetupError {
        if message.contains(NO_WHISPER_FEATURE_MARKER) {
            WhisperSetupError::WorkerWithoutWhisper {
                path: worker.to_path_buf(),
            }
        } else {
            WhisperSetupError::WorkerFailed {
                path: worker.to_path_buf(),
                message,
            }
        }
    }

    /// Um pedido ao thread do provedor.
    struct Job {
        request: SttRequest,
        reply: mpsc::Sender<Result<Vec<TranscriptSegment>, String>>,
    }

    /// Thread dono do runtime e do provedor.
    struct Runner {
        jobs: mpsc::Sender<Job>,
        thread: thread::JoinHandle<()>,
    }

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// [`SttEngine`] em lote sobre um [`SttProvider`] assíncrono (o `WhisperWorkerProvider`).
    ///
    /// O provedor vive num thread próprio com um runtime `tokio` de thread única: os pipes do
    /// worker ficam presos ao runtime que os criou, e o `SttEngine` é síncrono (o `finish()` roda
    /// dentro do runtime da CLI, onde não dá para bloquear outro runtime). O `submit` só guarda as
    /// falas; o `finish()` manda uma por vez, cada uma com o idioma do seu canal, e para na
    /// primeira falha ([`SttEngine::failure`]). No fim, o provedor é descartado dentro do runtime
    /// e o worker é encerrado (SIGTERM e, se preciso, SIGKILL).
    pub struct ProviderBatchStt {
        provider_id: &'static str,
        languages: ChannelLanguages,
        pending: Mutex<Vec<VadSpeechChunk>>,
        runner: Mutex<Option<Runner>>,
        failure: Mutex<Option<String>>,
    }

    impl ProviderBatchStt {
        pub fn new(
            provider: Arc<dyn SttProvider>,
            languages: ChannelLanguages,
        ) -> std::io::Result<Self> {
            let provider_id = provider.id();
            let (jobs, inbox) = mpsc::channel::<Job>();
            let thread = thread::Builder::new()
                .name("kage-stt-provider".to_string())
                .spawn(move || serve(provider, inbox))?;
            Ok(Self {
                provider_id,
                languages,
                pending: Mutex::new(Vec::new()),
                runner: Mutex::new(Some(Runner { jobs, thread })),
                failure: Mutex::new(None),
            })
        }

        /// Um pedido, esperando a resposta.
        fn call(&self, request: SttRequest) -> Result<Vec<TranscriptSegment>, String> {
            let (reply, answer) = mpsc::channel();
            {
                let runner = lock(&self.runner);
                let Some(runner) = runner.as_ref() else {
                    return Err("o motor já foi encerrado".to_string());
                };
                runner
                    .jobs
                    .send(Job { request, reply })
                    .map_err(|_| "o thread do provedor terminou".to_string())?;
            }
            answer
                .recv()
                .unwrap_or_else(|_| Err("o thread do provedor terminou sem responder".to_string()))
        }

        /// Aquece o provedor com 1 s de silêncio no idioma de `channel`: no Whisper, sobe o
        /// worker e carrega o modelo. A resposta é descartada; só a falha importa.
        pub fn preflight(&self, channel: AudioChannelSource) -> Result<(), String> {
            self.call(SttRequest {
                session_id: Uuid::nil(),
                channel,
                sample_rate_hz: 16_000,
                pcm_samples: vec![0.0; PREFLIGHT_SAMPLES],
                language_hint: Some(self.languages.for_channel(channel).to_string()),
                hotwords: Vec::new(),
            })
            .map(drop)
        }

        /// Fecha o canal e espera o thread descartar o provedor (encerra o worker).
        fn close(&self) {
            if let Some(Runner { jobs, thread }) = lock(&self.runner).take() {
                drop(jobs);
                let _ = thread.join();
            }
        }
    }

    impl Drop for ProviderBatchStt {
        fn drop(&mut self) {
            // Sem `join`: o `Drop` pode rodar dentro do runtime da CLI. Fechar o canal basta
            // para o thread descartar o provedor e encerrar o worker.
            if let Some(runner) = lock(&self.runner).take() {
                drop(runner.jobs);
            }
        }
    }

    /// Laço do thread: um pedido por vez no runtime próprio; ao fechar o canal, descarta o
    /// provedor dentro do runtime (os pipes do worker pertencem a ele).
    fn serve(provider: Arc<dyn SttProvider>, inbox: mpsc::Receiver<Job>) {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                for job in inbox {
                    let _ = job
                        .reply
                        .send(Err(format!("não consegui criar o runtime: {error}")));
                }
                return;
            }
        };
        for job in inbox {
            let result = runtime
                .block_on(provider.transcribe(&job.request))
                .map_err(|failure| failure.to_string());
            let _ = job.reply.send(result);
        }
        let _guard = runtime.enter();
        drop(provider);
    }

    /// Segmento do provedor (tempo relativo à fala) → evento na linha do tempo da sessão.
    fn to_event(chunk_start_ms: u64, chunk_end_ms: u64, segment: TranscriptSegment) -> SttEvent {
        let start_ms = chunk_start_ms
            .saturating_add(segment.start_ms)
            .min(chunk_end_ms);
        let end_ms = chunk_start_ms
            .saturating_add(segment.end_ms)
            .clamp(start_ms, chunk_end_ms.max(start_ms));
        SttEvent {
            channel: segment.channel,
            start_ms,
            end_ms,
            text: segment.text.trim().to_string(),
            provider: segment.provider,
        }
    }

    impl SttEngine for ProviderBatchStt {
        fn provider_id(&self) -> &'static str {
            self.provider_id
        }

        fn submit(&self, chunk: VadSpeechChunk) {
            lock(&self.pending).push(chunk);
        }

        fn finish(&self) -> Vec<SttEvent> {
            let chunks = std::mem::take(&mut *lock(&self.pending));
            let mut events = Vec::new();
            for chunk in chunks {
                let (start_ms, end_ms, channel) = (chunk.start_ms, chunk.end_ms, chunk.channel);
                let request = SttRequest {
                    session_id: chunk.session_id,
                    channel,
                    sample_rate_hz: chunk.sample_rate_hz,
                    pcm_samples: chunk.samples_16khz_mono,
                    language_hint: Some(self.languages.for_channel(channel).to_string()),
                    hotwords: Vec::new(),
                };
                match self.call(request) {
                    Ok(segments) => events.extend(
                        segments
                            .into_iter()
                            .map(|segment| to_event(start_ms, end_ms, segment)),
                    ),
                    Err(message) => {
                        *lock(&self.failure) = Some(format!(
                            "fala de {start_ms}–{end_ms} ms ({channel:?}): {message}"
                        ));
                        break;
                    }
                }
            }
            self.close();
            events
        }

        fn failure(&self) -> Option<String> {
            lock(&self.failure).clone()
        }
    }

    /// Opções do `--engine whisper` vindas da CLI.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct WhisperOptions {
        /// `models_dir` do workspace (o mesmo do `kage-core models`).
        pub models_dir: PathBuf,
        /// `--model <id>`; `None` = [`DEFAULT_WHISPER_MODEL`].
        pub model: Option<String>,
        /// `--worker <caminho>`.
        pub worker: Option<PathBuf>,
    }

    /// Monta o motor com uma configuração pronta e o aquece. `worker` só serve às mensagens.
    pub fn start_engine_with(
        config: WhisperWorkerConfig,
        languages: &ChannelLanguages,
        first_channel: AudioChannelSource,
    ) -> Result<Arc<ProviderBatchStt>, WhisperSetupError> {
        let worker = config.worker_binary.clone();
        let provider = Arc::new(WhisperWorkerProvider::new(config));
        let engine = ProviderBatchStt::new(provider, languages.clone())
            .map_err(|error| WhisperSetupError::Thread(error.to_string()))?;
        engine
            .preflight(first_channel)
            .map_err(|message| preflight_error(&worker, message))?;
        Ok(Arc::new(engine))
    }

    /// Confere idiomas, localiza modelo e worker e aquece o motor. Nada é gravado aqui.
    pub fn start_engine(
        options: &WhisperOptions,
        languages: &ChannelLanguages,
        sources: &[AudioChannelSource],
    ) -> Result<(Arc<ProviderBatchStt>, WhisperSetup), WhisperSetupError> {
        check_languages(languages, sources)?;
        let setup = WhisperSetup::resolve(
            &options.models_dir,
            options.model.as_deref(),
            options.worker.as_deref(),
        )?;
        let first = sources
            .first()
            .copied()
            .unwrap_or(AudioChannelSource::SystemAudio);
        let engine = start_engine_with(setup.worker_config(), languages, first)?;
        Ok((engine, setup))
    }

    /// `kage-core transcribe <arquivo> --engine whisper`.
    pub async fn run_file(
        store: Arc<dyn SessionStore>,
        args: TranscribeArgs,
        options: &WhisperOptions,
        make_vads: fn(&[AudioChannelSource]) -> ChannelVads,
        json: bool,
    ) -> Result<TranscribeOutcome, TranscribeError> {
        let sources = channel_sources(&args.input, args.channel)?;
        let (engine, setup) = start_engine(options, &args.languages, &sources)?;
        let vads = make_vads(&sources);
        transcribe_file(store, args, engine, vads, &setup.engine_info(), json).await
    }

    /// `kage-core transcribe --session <id> --engine whisper`.
    pub async fn run_session(
        store: Arc<dyn SessionStore>,
        args: RetranscribeArgs,
        options: &WhisperOptions,
        make_vads: fn(&[AudioChannelSource]) -> ChannelVads,
        json: bool,
    ) -> Result<RetranscribeOutcome, TranscribeError> {
        // Valida a sessão antes de subir o worker: erro claro e rápido.
        let target = find_session_audio(store.as_ref(), &args.session).await?;
        let sources = channel_sources(&target.audio_path, args.mono_channel(&target))?;
        let (engine, setup) = start_engine(options, &args.languages, &sources)?;
        let vads = make_vads(&sources);
        transcribe_session(
            store,
            args,
            &target,
            engine,
            vads,
            &setup.engine_info(),
            json,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kage_core_storage::{RuntimeMode, SqliteSessionStore, WorkspacePaths};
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

    /// Motor falso que responde um texto fixo por canal (T32: o mic devolve `"."`).
    struct FixedText {
        chunks: Mutex<Vec<VadSpeechChunk>>,
        mic: &'static str,
        system: &'static str,
    }
    impl SttEngine for FixedText {
        fn provider_id(&self) -> &'static str {
            "fake"
        }
        fn submit(&self, chunk: VadSpeechChunk) {
            self.chunks.lock().unwrap().push(chunk);
        }
        fn finish(&self) -> Vec<SttEvent> {
            self.chunks
                .lock()
                .unwrap()
                .iter()
                .map(|c| SttEvent {
                    channel: c.channel,
                    start_ms: c.start_ms,
                    end_ms: c.end_ms,
                    text: match c.channel {
                        AudioChannelSource::SystemAudio => self.system,
                        _ => self.mic,
                    }
                    .to_string(),
                    provider: "fake".into(),
                })
                .collect()
        }
    }

    /// T32: um final só com pontuação ou marcador (`"."`, `[BLANK_AUDIO]`) não vira segmento.
    #[tokio::test]
    async fn finals_without_speech_never_reach_the_transcript() {
        for (mic, system, kept) in [
            (".", "Ok.", "Ok."),
            ("[BLANK_AUDIO]", "はい", "はい"),
            ("(música)", "12", "12"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let left = burst(48_000, 0.2, 3.0);
            let right = burst(48_000, 2.0, 3.0);
            let wav = write_wav(&root.path().join("a.wav"), 48_000, 2, &[left, right]);
            let engine = Arc::new(FixedText {
                chunks: Mutex::new(Vec::new()),
                mic,
                system,
            });
            let out = transcribe_wav(
                root.path(),
                engine.clone(),
                &wav,
                AudioChannelSource::SystemAudio,
            )
            .await
            .unwrap();

            // O motor recebeu as duas falas; só a do sistema tem fala.
            assert_eq!(engine.chunks.lock().unwrap().len(), 2);
            assert_eq!(out.segment_count, 1, "{mic:?}");
            let txt = std::fs::read_to_string(&out.transcript_txt_path).unwrap();
            assert!(!txt.contains("Você:"), "{mic:?} entrou no txt: {txt}");
            assert!(txt.contains(&format!("Remoto: {kept}")), "{txt}");
            let file: TranscriptFile =
                serde_json::from_slice(&std::fs::read(&out.transcript_json_path).unwrap()).unwrap();
            let texts: Vec<_> = file.segments.iter().map(|s| s.text.as_str()).collect();
            assert_eq!(texts, [kept]);
        }
    }

    /// Motor falso que, durante a transcrição, confere se a sessão está travada.
    struct ChecksLock {
        inner: Arc<FakeCollector>,
        other: SqliteSessionStore,
        in_use: Mutex<Option<bool>>,
    }
    impl SttEngine for ChecksLock {
        fn provider_id(&self) -> &'static str {
            "fake"
        }
        fn submit(&self, chunk: VadSpeechChunk) {
            let in_use = self.other.hold_session(chunk.session_id).is_err();
            *self.in_use.lock().unwrap() = Some(in_use);
            self.inner.submit(chunk);
        }
        fn finish(&self) -> Vec<SttEvent> {
            self.inner.finish()
        }
    }

    #[tokio::test]
    async fn the_session_is_in_use_while_a_file_is_transcribed() {
        let root = tempfile::tempdir().unwrap();
        let samples = burst(16_000, 0.3, 1.5);
        let wav = write_wav(&root.path().join("m.wav"), 16_000, 1, &[samples]);
        let engine = Arc::new(ChecksLock {
            inner: FakeCollector::new(),
            other: store(root.path()),
            in_use: Mutex::new(None),
        });
        let mono = AudioChannelSource::SystemAudio;
        let out = transcribe_wav(root.path(), engine.clone(), &wav, mono)
            .await
            .unwrap();
        assert_eq!(*engine.in_use.lock().unwrap(), Some(true));
        assert!(engine.other.hold_session(out.session_id).is_ok());
    }

    #[tokio::test]
    async fn an_error_halfway_leaves_the_session_free_for_the_same_store_to_recover() {
        let root = tempfile::tempdir().unwrap();
        let samples = burst(16_000, 0.3, 1.5);
        let wav = write_wav(&root.path().join("m.wav"), 16_000, 1, &[samples]);
        let store = Arc::new(store(root.path()));
        let request = TranscribeRequest {
            input_path: wav,
            title: None,
            tags: Vec::new(),
            language: "pt-BR".into(),
            mono_channel: AudioChannelSource::SystemAudio,
            started_at: Utc::now(),
        };
        // Um VAD de um canal que o arquivo não tem: falha com a sessão já criada.
        let vads = energy_vads(&[AudioChannelSource::LocalMic]);
        let failed = transcribe(store.clone(), FakeCollector::new(), request, vads).await;
        assert!(matches!(failed, Err(TranscribeError::InvalidInput(_))));
        let sessions = store.list_sessions(10, 0).await.unwrap();
        assert_eq!(sessions[0].status, SessionStatus::Recording);

        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.interrupted_sessions_recovered, 1);
        let sessions = store.list_sessions(10, 0).await.unwrap();
        assert_eq!(sessions[0].status, SessionStatus::Recovered);
        assert_eq!(sessions[0].duration_ms, 1_500);
    }

    #[test]
    fn energy_vads_use_the_meeting_window() {
        // Janela do `meeting_default` (512 amostras a 16 kHz), a mesma dos testes de VAD.
        assert_eq!(VadConfig::meeting_default().window_samples, 512);
        let vads = energy_vads(&[
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        ]);
        let sources: Vec<_> = vads.iter().map(|(s, _)| *s).collect();
        assert_eq!(
            sources,
            [
                AudioChannelSource::LocalMic,
                AudioChannelSource::SystemAudio
            ]
        );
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

    // --- `--engine whisper` -----------------------------------------------------------------

    mod whisper_engine {
        use super::*;
        use crate::bundle::Location;
        use crate::transcription::whisper::*;
        use kage_core_router::ProviderFailure;
        use kage_core_stt::{SttLocality, SttProvider, SttRequest};
        use std::ffi::OsStr;

        /// O que o provedor recebeu: canal, idioma pedido e número de amostras.
        type Seen = (AudioChannelSource, Option<String>, usize);

        /// `SttProvider` falso no lugar do `WhisperWorkerProvider`: um segmento por fala, com o
        /// texto `<idioma>#<n>` (com espaços em volta) começando 100 ms depois do início da fala e
        /// terminando 5 s depois do fim dela (para testar o corte); falha a partir do pedido
        /// `fail_from`.
        struct FakeProvider {
            seen: Mutex<Vec<Seen>>,
            fail: Option<(usize, ProviderFailure)>,
        }

        impl FakeProvider {
            fn ok() -> Arc<Self> {
                Arc::new(Self {
                    seen: Mutex::new(Vec::new()),
                    fail: None,
                })
            }

            fn failing_from(n: usize, failure: ProviderFailure) -> Arc<Self> {
                Arc::new(Self {
                    seen: Mutex::new(Vec::new()),
                    fail: Some((n, failure)),
                })
            }

            fn seen(&self) -> Vec<Seen> {
                self.seen.lock().unwrap().clone()
            }
        }

        #[async_trait::async_trait]
        impl SttProvider for FakeProvider {
            fn id(&self) -> &'static str {
                "whisper-worker"
            }
            fn locality(&self) -> SttLocality {
                SttLocality::OnDeviceLocalModel
            }
            fn supports_language(&self, _: &str) -> bool {
                true
            }
            async fn transcribe(
                &self,
                request: &SttRequest,
            ) -> Result<Vec<TranscriptSegment>, ProviderFailure> {
                let n = {
                    let mut seen = self.seen.lock().unwrap();
                    seen.push((
                        request.channel,
                        request.language_hint.clone(),
                        request.pcm_samples.len(),
                    ));
                    seen.len() - 1
                };
                if let Some((from, failure)) = &self.fail {
                    if n >= *from {
                        return Err(failure.clone());
                    }
                }
                let duration_ms =
                    request.pcm_samples.len() as u64 * 1000 / u64::from(request.sample_rate_hz);
                let language = request.language_hint.clone();
                Ok(vec![TranscriptSegment {
                    session_id: request.session_id,
                    start_ms: 100,
                    end_ms: duration_ms + 5_000,
                    channel: request.channel,
                    speaker_id: None,
                    text: format!(" {}#{n} ", language.as_deref().unwrap_or("auto")),
                    is_final: true,
                    provider: "whisper-worker".to_string(),
                    confidence: Some(0.9),
                    language,
                }])
            }
        }

        fn engine(provider: Arc<FakeProvider>, mic: &str, remote: &str) -> Arc<ProviderBatchStt> {
            let languages = ChannelLanguages::new(mic, Some(remote.to_string()));
            Arc::new(ProviderBatchStt::new(provider, languages).unwrap())
        }

        /// Você fala em 0,2–1,0 s e o Remoto em 2,0–3,0 s (sem eco).
        fn two_speakers_wav(root: &Path) -> PathBuf {
            let mut left = burst(48_000, 0.2, 1.0);
            left.extend(std::iter::repeat_n(3e-4, 48_000 * 2));
            let right = burst(48_000, 2.0, 3.0);
            write_wav(&root.join("dois.wav"), 48_000, 2, &[left, right])
        }

        fn request(wav: &Path) -> TranscribeRequest {
            TranscribeRequest {
                input_path: wav.to_path_buf(),
                title: Some("Whisper".into()),
                tags: Vec::new(),
                language: "pt-BR".into(),
                mono_channel: AudioChannelSource::SystemAudio,
                started_at: Utc::now(),
            }
        }

        fn segments_of(path: &Path) -> Vec<TranscriptSegment> {
            let file: kage_core_storage::TranscriptFile =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            file.segments
        }

        #[tokio::test]
        async fn each_channel_goes_to_the_provider_in_its_language_and_segments_keep_the_timeline()
        {
            let root = tempfile::tempdir().unwrap();
            let wav = two_speakers_wav(root.path());
            let provider = FakeProvider::ok();
            let store: Arc<dyn SessionStore> = Arc::new(store(root.path()));
            let options = TranscribeOptions {
                language_remote: Some("en-US".into()),
                bleed_gate: None,
            };
            let out = transcribe_with(
                store,
                engine(provider.clone(), "pt-BR", "en-US"),
                request(&wav),
                options,
                energy_vads(&[
                    AudioChannelSource::LocalMic,
                    AudioChannelSource::SystemAudio,
                ]),
            )
            .await
            .unwrap();

            // Uma fala por canal, cada uma com o idioma do canal, em 16 kHz.
            let seen = provider.seen();
            let asked: Vec<_> = seen.iter().map(|(c, l, _)| (*c, l.as_deref())).collect();
            assert_eq!(
                asked,
                [
                    (AudioChannelSource::LocalMic, Some("pt-BR")),
                    (AudioChannelSource::SystemAudio, Some("en-US")),
                ]
            );
            assert!(seen.iter().all(|(_, _, n)| *n > 0));

            // Segmentos: provider e idioma do Whisper, texto aparado, tempo na linha da sessão
            // (início da fala + 100 ms) e o fim cortado no fim da fala.
            assert_eq!(out.segment_count, 2);
            let segments = segments_of(&out.transcript_json_path);
            assert_eq!(segments[0].channel, AudioChannelSource::LocalMic);
            assert_eq!(segments[0].text, "pt-BR#0");
            assert_eq!(segments[0].language.as_deref(), Some("pt-BR"));
            assert_eq!(segments[1].channel, AudioChannelSource::SystemAudio);
            assert_eq!(segments[1].text, "en-US#1");
            assert_eq!(segments[1].language.as_deref(), Some("en-US"));
            for segment in &segments {
                assert_eq!(segment.provider, "whisper-worker");
                assert!(segment.start_ms < segment.end_ms, "{segment:?}");
                assert!(
                    segment.end_ms <= 3_500,
                    "cortado no fim da fala: {segment:?}"
                );
            }
            // O Remoto fala em 2 s (o VAD começa a fala com algumas centenas de ms de pré-roll).
            let remote = &segments[1];
            assert!(
                (1_500..2_100).contains(&remote.start_ms),
                "o Remoto fala em 2 s: {remote:?}"
            );
            assert!(segments[0].end_ms < remote.start_ms, "{segments:?}");
        }

        #[tokio::test]
        async fn the_bleed_gate_still_drops_the_echo_before_the_provider() {
            let root = tempfile::tempdir().unwrap();
            let wav = echo_wav(root.path());
            let provider = FakeProvider::ok();
            let store: Arc<dyn SessionStore> = Arc::new(store(root.path()));
            let out = transcribe_with(
                store,
                engine(provider.clone(), "pt-BR", "pt-BR"),
                request(&wav),
                TranscribeOptions::default(),
                energy_vads(&[
                    AudioChannelSource::LocalMic,
                    AudioChannelSource::SystemAudio,
                ]),
            )
            .await
            .unwrap();
            assert_eq!(out.bleed_discarded, Some(1));
            assert_eq!(out.segment_count, 1);
            let channels: Vec<_> = provider.seen().iter().map(|(c, _, _)| *c).collect();
            assert_eq!(
                channels,
                [AudioChannelSource::SystemAudio],
                "o eco nem chega ao worker"
            );
        }

        #[tokio::test]
        async fn a_provider_failure_closes_the_new_session_without_a_transcript() {
            let root = tempfile::tempdir().unwrap();
            let wav = two_speakers_wav(root.path());
            // A primeira fala passa; a segunda falha: nada de transcript pela metade.
            let provider =
                FakeProvider::failing_from(1, ProviderFailure::Unavailable("modelo sumiu".into()));
            let store: Arc<dyn SessionStore> = Arc::new(store(root.path()));
            let err = transcribe_with(
                store.clone(),
                engine(provider.clone(), "pt-BR", "en-US"),
                request(&wav),
                TranscribeOptions {
                    bleed_gate: None,
                    ..TranscribeOptions::default()
                },
                energy_vads(&[
                    AudioChannelSource::LocalMic,
                    AudioChannelSource::SystemAudio,
                ]),
            )
            .await
            .unwrap_err();
            let TranscribeError::SttAfterSessionCreated {
                session_id,
                message,
            } = &err
            else {
                panic!("esperava SttAfterSessionCreated, veio {err}");
            };
            assert!(message.contains("modelo sumiu"), "{message}");
            assert!(
                err.to_string()
                    .contains(&format!("kage-core transcribe --session {session_id}")),
                "{err}"
            );
            assert_eq!(provider.seen().len(), 2);

            // A sessão foi encerrada sem segmentos (nada em `recording`) e o áudio ficou salvo.
            let sessions = store.list_sessions(10, 0).await.unwrap();
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].session_id, *session_id);
            assert_eq!(
                sessions[0].status,
                kage_core_storage::SessionStatus::Completed
            );
            assert_eq!(sessions[0].segment_count, 0);
            let target = find_session_audio(store.as_ref(), &session_id.to_string())
                .await
                .unwrap();
            assert!(target.audio_path.is_file(), "o áudio pode ser retranscrito");
        }

        #[tokio::test]
        async fn a_provider_failure_keeps_the_old_transcript_on_retranscription() {
            let root = tempfile::tempdir().unwrap();
            let wav = two_speakers_wav(root.path());
            let first = transcribe_wav(
                root.path(),
                FakeCollector::new(),
                &wav,
                AudioChannelSource::SystemAudio,
            )
            .await
            .unwrap();
            let json_before = std::fs::read(&first.transcript_json_path).unwrap();

            let store: Arc<dyn SessionStore> = Arc::new(store(root.path()));
            let target = find_session_audio(store.as_ref(), &first.session_id.to_string())
                .await
                .unwrap();
            let provider =
                FakeProvider::failing_from(0, ProviderFailure::Transient("worker caiu".into()));
            let err = retranscribe_session(
                store.clone(),
                engine(provider, "pt-BR", "pt-BR"),
                &target,
                RetranscribeRequest {
                    language: "pt-BR".into(),
                    mono_channel: AudioChannelSource::SystemAudio,
                },
                TranscribeOptions::default(),
                energy_vads(&[
                    AudioChannelSource::LocalMic,
                    AudioChannelSource::SystemAudio,
                ]),
            )
            .await
            .unwrap_err();
            assert!(
                matches!(&err, TranscribeError::Stt(m) if m.contains("worker caiu")),
                "{err}"
            );
            assert_eq!(
                std::fs::read(&first.transcript_json_path).unwrap(),
                json_before
            );
            assert!(!first.session_dir.join("transcript.prev.json").exists());
            assert_eq!(store.search_fts("sintese", 10).await.unwrap().len(), 1);
        }

        #[test]
        fn preflight_sends_a_second_of_silence_in_the_channel_language() {
            let provider = FakeProvider::ok();
            let stt = engine(provider.clone(), "pt-BR", "ja-JP");
            stt.preflight(AudioChannelSource::SystemAudio).unwrap();
            assert_eq!(
                provider.seen(),
                [(
                    AudioChannelSource::SystemAudio,
                    Some("ja-JP".into()),
                    16_000
                )]
            );

            let failing = FakeProvider::failing_from(
                0,
                ProviderFailure::Unavailable("sem a feature `whisper`".into()),
            );
            let err = engine(failing, "pt-BR", "pt-BR")
                .preflight(AudioChannelSource::LocalMic)
                .unwrap_err();
            assert!(err.contains("sem a feature `whisper`"), "{err}");
        }

        #[test]
        fn finish_releases_the_provider_and_its_worker() {
            let provider = FakeProvider::ok();
            let stt = engine(provider.clone(), "pt-BR", "pt-BR");
            assert_eq!(
                Arc::strong_count(&provider),
                2,
                "o thread segura o provedor"
            );
            assert!(stt.finish().is_empty());
            assert!(stt.failure().is_none());
            // O thread terminou e descartou o provedor (no Whisper, isso encerra o worker).
            assert_eq!(Arc::strong_count(&provider), 1);
            assert_eq!(stt.provider_id(), "whisper-worker");

            // Descartar o motor sem `finish()` também solta o provedor.
            let provider = FakeProvider::ok();
            drop(engine(provider.clone(), "pt-BR", "pt-BR"));
            for _ in 0..200 {
                if Arc::strong_count(&provider) == 1 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(Arc::strong_count(&provider), 1);
        }

        #[test]
        fn preflight_errors_name_how_to_build_the_worker() {
            let worker = Path::new("/opt/kage/kage-worker-stt");
            let err = preflight_error(
                worker,
                "provedor local indisponível: modelo Whisper indisponível: este kage-worker-stt \
                 foi compilado sem a feature `whisper` (cargo build -p kage-worker-stt --features \
                 whisper)"
                    .into(),
            );
            assert!(matches!(
                err,
                WhisperSetupError::WorkerWithoutWhisper { .. }
            ));
            let text = err.to_string();
            assert!(text.contains(WORKER_BUILD_HINT), "{text}");
            assert!(
                text.contains(WORKER_ENV) && text.contains("/opt/kage"),
                "{text}"
            );

            let err = preflight_error(worker, "modelo corrompido".into());
            assert!(
                matches!(&err, WhisperSetupError::WorkerFailed { message, .. } if message == "modelo corrompido"),
                "{err}"
            );
        }

        fn touch(path: &Path) -> PathBuf {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
            path.to_path_buf()
        }

        fn worker_name() -> String {
            format!("{WORKER_BIN_NAME}{}", std::env::consts::EXE_SUFFIX)
        }

        #[test]
        fn the_worker_comes_from_the_flag_then_the_env_then_next_to_the_exe() {
            let root = tempfile::tempdir().unwrap();
            let flag = touch(&root.path().join("flag/kage-worker-stt"));
            let env = touch(&root.path().join("env/kage-worker-stt"));
            let exe = root.path().join("bin/kage-core");
            let sibling = touch(&root.path().join("bin").join(worker_name()));

            let env_os = env.as_os_str();
            assert_eq!(
                locate_worker(&Location::Outside, Some(&flag), Some(env_os), Some(&exe)).unwrap(),
                (flag.clone(), WorkerOrigin::Flag)
            );
            assert_eq!(
                locate_worker(&Location::Outside, None, Some(env_os), Some(&exe)).unwrap(),
                (env.clone(), WorkerOrigin::Env)
            );
            // Variável vazia conta como ausente.
            assert_eq!(
                locate_worker(&Location::Outside, None, Some(OsStr::new("")), Some(&exe)).unwrap(),
                (sibling.clone(), WorkerOrigin::NextToExe)
            );
            assert_eq!(
                locate_worker(&Location::Outside, None, None, Some(&exe)).unwrap(),
                (sibling, WorkerOrigin::NextToExe)
            );
        }

        /// Nada troca o worker do bundle: a variável é ignorada com aviso, e a opção, recusada.
        #[cfg(unix)]
        #[test]
        fn the_bundle_uses_only_its_own_worker() {
            let root = tempfile::tempdir().unwrap();
            let contents = crate::bundle::tests::fake_bundle(root.path());
            let own = contents.join("Helpers/kage-worker-stt");
            let other = touch(&root.path().join("outro/kage-worker-stt"));
            let env = Some(other.as_os_str());
            // O instalador põe um link em `/usr/local/bin`.
            let link = root.path().join("kage-core");
            let exe = contents.join("MacOS/kage-core");
            std::os::unix::fs::symlink(&exe, &link).unwrap();
            for exe in [&exe, &link] {
                let location = Location::of(Some(exe), false);
                for env in [None, env] {
                    assert_eq!(
                        locate_worker(&location, None, env, Some(exe)).unwrap(),
                        (own.clone(), WorkerOrigin::Bundle)
                    );
                }
                let err = locate_worker(&location, Some(&other), None, Some(exe)).unwrap_err();
                assert!(matches!(err, WhisperSetupError::WorkerOptionInBundle));
                assert!(err.to_string().contains("`--worker` não vale"), "{err}");

                let warning = ignored_worker_env(&location, env).unwrap();
                assert!(warning.contains(WORKER_ENV), "{warning}");
                assert_eq!(ignored_worker_env(&location, None), None);
                assert_eq!(ignored_worker_env(&location, Some(OsStr::new(""))), None);
            }
            assert_eq!(ignored_worker_env(&Location::Outside, env), None);

            // Sem o do bundle, ou sem saber onde está, nenhum: nem o da variável.
            std::fs::remove_file(own).unwrap();
            for location in [Location::Inside(Some(contents)), Location::Inside(None)] {
                let err = locate_worker(&location, None, env, Some(&exe)).unwrap_err();
                assert!(
                    matches!(err, WhisperSetupError::BundledWorkerMissing),
                    "{err}"
                );
            }
        }

        /// Fora do bundle, um link para o executável leva ao worker ao lado do arquivo de verdade.
        #[cfg(unix)]
        #[test]
        fn the_worker_next_to_the_exe_is_found_through_a_link() {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().canonicalize().unwrap();
            let exe = touch(&dir.join("release/kage-core"));
            let sibling = touch(&dir.join("release/kage-worker-stt"));
            let link = dir.join("kage-core");
            std::os::unix::fs::symlink(&exe, &link).unwrap();
            assert_eq!(
                locate_worker(&Location::Outside, None, None, Some(&link)).unwrap(),
                (sibling, WorkerOrigin::NextToExe)
            );
        }

        #[test]
        fn a_missing_worker_says_where_it_looked_and_how_to_build_it() {
            let root = tempfile::tempdir().unwrap();
            let nowhere = root.path().join("nao/existe");
            let exe = root.path().join("bin/kage-core");

            let err =
                locate_worker(&Location::Outside, Some(&nowhere), None, Some(&exe)).unwrap_err();
            let text = err.to_string();
            assert!(matches!(
                err,
                WhisperSetupError::WorkerNotFound {
                    origin: WorkerOrigin::Flag,
                    ..
                }
            ));
            assert!(
                text.contains("--worker") && text.contains("nao/existe"),
                "{text}"
            );
            assert!(text.contains(WORKER_BUILD_HINT), "{text}");

            let err = locate_worker(
                &Location::Outside,
                None,
                Some(nowhere.as_os_str()),
                Some(&exe),
            )
            .unwrap_err();
            let text = err.to_string();
            assert!(
                text.contains(WORKER_ENV) && text.contains(WORKER_BUILD_HINT),
                "{text}"
            );

            // Uma pasta no lugar do binário também não serve.
            std::fs::create_dir_all(root.path().join("bin").join(worker_name())).unwrap();
            let err = locate_worker(&Location::Outside, None, None, Some(&exe)).unwrap_err();
            let text = err.to_string();
            assert!(
                matches!(
                    err,
                    WhisperSetupError::WorkerNotFound {
                        origin: WorkerOrigin::NextToExe,
                        ..
                    }
                ),
                "{text}"
            );
            assert!(text.contains("ao lado do kage-core"), "{text}");
            assert!(
                text.contains(WORKER_ENV) && text.contains(WORKER_BUILD_HINT),
                "{text}"
            );
        }

        /// `<models>/whisper-tiny/ggml-tiny.bin`, com ou sem o `.verified.json` do `ModelManager`.
        fn install_tiny(models: &Path, verified: bool) -> PathBuf {
            let model = touch(&models.join("whisper-tiny/ggml-tiny.bin"));
            if verified {
                touch(&models.join("whisper-tiny/.verified.json"));
            }
            model
        }

        #[test]
        fn the_model_comes_from_the_model_manager_directory() {
            let root = tempfile::tempdir().unwrap();
            let models = root.path().join("models");

            // Não instalado: o erro cita o download.
            let err = locate_model(&models, "whisper-tiny").unwrap_err();
            assert!(
                matches!(err, WhisperSetupError::ModelMissing { .. }),
                "{err}"
            );
            assert!(
                err.to_string()
                    .contains("kage-core models download whisper-tiny"),
                "{err}"
            );

            // Arquivo sem a verificação SHA-256 do `ModelManager`: recusado.
            let model = install_tiny(&models, false);
            let err = locate_model(&models, "whisper-tiny").unwrap_err();
            assert!(
                matches!(err, WhisperSetupError::ModelUnverified { .. }),
                "{err}"
            );
            assert!(err.to_string().contains("models download whisper-tiny"));

            install_tiny(&models, true);
            assert_eq!(locate_model(&models, "whisper-tiny").unwrap(), model);

            // Fora do catálogo ou que não é Whisper.
            let err = locate_model(&models, "whisper-gigante").unwrap_err();
            let text = err.to_string();
            assert!(matches!(err, WhisperSetupError::UnknownModel { .. }));
            assert!(
                text.contains("whisper-tiny") && text.contains(DEFAULT_WHISPER_MODEL),
                "{text}"
            );
            let err = locate_model(&models, "silero-vad-v5").unwrap_err();
            assert!(matches!(err, WhisperSetupError::InvalidModel(_)), "{err}");
        }

        #[test]
        fn setup_defaults_to_the_turbo_model_and_builds_the_worker_config() {
            let root = tempfile::tempdir().unwrap();
            let models = root.path().join("models");
            let worker = touch(&root.path().join("kage-worker-stt"));

            let err = WhisperSetup::resolve_with(
                &Location::Outside,
                &models,
                None,
                Some(&worker),
                None,
                None,
            )
            .unwrap_err();
            assert!(
                err.to_string().contains(&format!(
                    "kage-core models download {DEFAULT_WHISPER_MODEL}"
                )),
                "{err}"
            );

            let model = install_tiny(&models, true);
            let setup = WhisperSetup::resolve_with(
                &Location::Outside,
                &models,
                Some("whisper-tiny"),
                Some(&worker),
                None,
                None,
            )
            .unwrap();
            assert_eq!(setup.model_id, "whisper-tiny");
            assert_eq!(setup.worker_origin, WorkerOrigin::Flag);
            let config = setup.worker_config();
            assert_eq!(config.worker_binary, worker);
            assert_eq!(config.model_path, model);
            assert_eq!(config.engine, "whisper");
            assert_eq!(
                setup.engine_info(),
                EngineInfo {
                    provider: "whisper-worker".into(),
                    model: Some("whisper-tiny".into()),
                }
            );
        }

        #[test]
        fn only_the_languages_of_the_used_channels_must_be_known_to_whisper() {
            let both = [
                AudioChannelSource::LocalMic,
                AudioChannelSource::SystemAudio,
            ];
            let ok = ChannelLanguages::new("pt-BR", Some("en-US".into()));
            check_languages(&ok, &both).unwrap();
            let klingon = ChannelLanguages::new("pt-BR", Some("tlh".into()));
            let err = check_languages(&klingon, &both).unwrap_err();
            assert!(matches!(&err, WhisperSetupError::UnsupportedLanguage(l) if l == "tlh"));
            // Mono "Você": o idioma remoto não é usado.
            check_languages(&klingon, &[AudioChannelSource::LocalMic]).unwrap();
        }

        fn file_args(input: PathBuf) -> TranscribeArgs {
            TranscribeArgs {
                input,
                title: None,
                tags: Vec::new(),
                languages: ChannelLanguages::uniform("pt-BR"),
                channel: AudioChannelSource::SystemAudio,
                bleed_gate: None,
            }
        }

        #[tokio::test]
        async fn setup_errors_stop_before_any_session_is_created() {
            let root = tempfile::tempdir().unwrap();
            let wav = two_speakers_wav(root.path());
            let models = root.path().join("models");
            let store: Arc<dyn SessionStore> = Arc::new(store(root.path()));

            // Modelo ausente.
            let options = WhisperOptions {
                models_dir: models.clone(),
                model: Some("whisper-tiny".into()),
                worker: Some(root.path().join("kage-worker-stt")),
            };
            let err = run_file(
                store.clone(),
                file_args(wav.clone()),
                &options,
                energy_vads,
                false,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(
                    err,
                    TranscribeError::Whisper(WhisperSetupError::ModelMissing { .. })
                ),
                "{err}"
            );

            // Worker ausente; no build do bundle, a própria opção é recusada.
            install_tiny(&models, true);
            let err = run_file(
                store.clone(),
                file_args(wav.clone()),
                &options,
                energy_vads,
                false,
            )
            .await
            .unwrap_err();
            let expected = match &err {
                TranscribeError::Whisper(WhisperSetupError::WorkerNotFound { .. }) => {
                    !cfg!(feature = "bundle")
                }
                TranscribeError::Whisper(WhisperSetupError::WorkerOptionInBundle) => {
                    cfg!(feature = "bundle")
                }
                _ => false,
            };
            assert!(expected, "{err}");

            // Idioma que o Whisper não conhece.
            let mut args = file_args(wav);
            args.languages = ChannelLanguages::uniform("tlh");
            let err = run_file(store.clone(), args, &options, energy_vads, false)
                .await
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    TranscribeError::Whisper(WhisperSetupError::UnsupportedLanguage(_))
                ),
                "{err}"
            );

            assert!(store.list_sessions(10, 0).await.unwrap().is_empty());

            // Na retranscrição, a sessão é validada antes de qualquer coisa do Whisper.
            let session = RetranscribeArgs {
                session: "0badc0de".into(),
                languages: ChannelLanguages::uniform("pt-BR"),
                channel: None,
                bleed_gate: None,
            };
            let err = run_session(store, session, &options, energy_vads, false)
                .await
                .unwrap_err();
            assert!(matches!(err, TranscribeError::SessionNotFound(_)), "{err}");
        }

        // --- Com o binário `kage-worker-stt` de verdade (motor `fake`) ---------------------

        /// O `kage-worker-stt` compilado: `KAGE_TEST_WORKER_STT`, senão o primeiro
        /// `kage-worker-stt` numa pasta acima do executável do teste (o `build.rs` desta crate
        /// põe o teste em `target/<perfil>/build/…/out/`; o worker fica em `target/<perfil>/`).
        fn built_worker() -> PathBuf {
            if let Some(path) = std::env::var_os("KAGE_TEST_WORKER_STT") {
                return PathBuf::from(path);
            }
            let exe = std::env::current_exe().unwrap();
            exe.ancestors()
                .skip(1)
                .map(|dir| dir.join(worker_name()))
                .find(|candidate| candidate.is_file())
                .unwrap_or_else(|| PathBuf::from(worker_name()))
        }

        fn real_setup(root: &Path) -> WhisperSetup {
            let models = root.join("models");
            install_tiny(&models, true);
            let worker = built_worker();
            assert!(
                worker.is_file(),
                "compile antes: cargo build -p kage-worker-stt ({})",
                worker.display()
            );
            WhisperSetup::resolve_with(
                &Location::Outside,
                &models,
                Some("whisper-tiny"),
                Some(&worker),
                None,
                None,
            )
            .unwrap()
        }

        #[tokio::test]
        #[ignore = "precisa do binário kage-worker-stt já compilado (cargo build -p \
                    kage-worker-stt); caminho em KAGE_TEST_WORKER_STT ou no target do teste"]
        async fn the_real_worker_with_the_fake_engine_transcribes_a_file_and_a_session() {
            let root = tempfile::tempdir().unwrap();
            let setup = real_setup(root.path());
            let wav = two_speakers_wav(root.path());
            let store: Arc<dyn SessionStore> = Arc::new(store(root.path()));
            let both = [
                AudioChannelSource::LocalMic,
                AudioChannelSource::SystemAudio,
            ];

            let start = |mic: &str, remote: &str| {
                let mut config = setup.worker_config();
                config.engine = "fake".into();
                let languages = ChannelLanguages::new(mic, Some(remote.to_string()));
                start_engine_with(config, &languages, AudioChannelSource::LocalMic).unwrap()
            };

            // Arquivo: cada canal no seu idioma (o `FakeEngine` escreve o código do Whisper).
            let out = transcribe_with(
                store.clone(),
                start("pt-BR", "en-US"),
                request(&wav),
                TranscribeOptions {
                    language_remote: Some("en-US".into()),
                    bleed_gate: None,
                },
                energy_vads(&both),
            )
            .await
            .unwrap();
            let segments = segments_of(&out.transcript_json_path);
            assert_eq!(segments.len(), 2, "{segments:?}");
            assert!(segments[0].text.starts_with("fake[pt]"), "{segments:?}");
            assert_eq!(segments[0].language.as_deref(), Some("pt-BR"));
            assert!(segments[1].text.starts_with("fake[en]"), "{segments:?}");
            assert_eq!(segments[1].language.as_deref(), Some("en-US"));
            assert!(segments.iter().all(|s| s.provider == "whisper-worker"));

            // Sessão: retranscreve com outro idioma remoto.
            let target = find_session_audio(store.as_ref(), &out.session_id.to_string())
                .await
                .unwrap();
            let again = retranscribe_session(
                store,
                start("pt-BR", "ja-JP"),
                &target,
                RetranscribeRequest {
                    language: "pt-BR".into(),
                    mono_channel: AudioChannelSource::SystemAudio,
                },
                TranscribeOptions {
                    language_remote: Some("ja-JP".into()),
                    bleed_gate: None,
                },
                energy_vads(&both),
            )
            .await
            .unwrap();
            let segments = segments_of(&again.transcript_json_path);
            assert!(segments[1].text.starts_with("fake[ja]"), "{segments:?}");
            assert_eq!(segments[1].language.as_deref(), Some("ja-JP"));
        }

        #[test]
        #[ignore = "precisa do binário kage-worker-stt compilado SEM a feature `whisper` (cargo \
                    build -p kage-worker-stt); caminho em KAGE_TEST_WORKER_STT ou no target do \
                    teste"]
        fn a_worker_without_the_whisper_feature_fails_the_preflight_with_the_build_command() {
            let root = tempfile::tempdir().unwrap();
            let setup = real_setup(root.path());
            let languages = ChannelLanguages::uniform("pt-BR");
            let err = start_engine_with(
                setup.worker_config(),
                &languages,
                AudioChannelSource::LocalMic,
            )
            .err()
            .expect("o worker sem a feature não carrega o Whisper");
            assert!(
                matches!(err, WhisperSetupError::WorkerWithoutWhisper { .. }),
                "{err}"
            );
            assert!(err.to_string().contains(WORKER_BUILD_HINT), "{err}");
        }
    }
}
