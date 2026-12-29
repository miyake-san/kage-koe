//! `SessionStore`: pastas legíveis (fonte da verdade) + espelho indexado em SQLite FTS5.
//!
//! Ordem invariável *filesystem-first*: o arquivo é gravado atomicamente em disco antes do índice.
//! Se o índice falhar, `recover_on_startup()` reconcilia a partir do `metadata.json`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use kage_core_bus::{
    AudioChannelSource, CaptureMode, SessionId, SessionMetadata, TranscriptSegment,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::atomic::{atomic_write_bytes, sha256_file, TEMP_MARKER};
use crate::audio_codec;
use crate::bookmarks::{self, Bookmark, BOOKMARKS_FILE};
use crate::db::Database;
use crate::paths::{sanitize_slug, WorkspacePaths};
use crate::reconcile;
use crate::recovery::{repair_ogg_in_place, repair_wav_in_place, RepairedAudio};
use crate::session_detail::{self, SessionDetail};
use crate::session_files::SessionFiles;
use crate::session_lock::{self, SessionLease};
use crate::StorageError;

pub const METADATA_SCHEMA_VERSION: u32 = 1;
pub const TRANSCRIPT_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_PRIVACY_PROFILE: &str = "HybridWithLocalFallback";

pub(crate) const METADATA_FILE: &str = "metadata.json";
const TRANSCRIPT_TXT: &str = "transcript.txt";
pub(crate) const TRANSCRIPT_JSON: &str = "transcript.json";
/// Cópia do `transcript.json` trocado pela última [`SessionStore::replace_transcript`].
const TRANSCRIPT_PREV_JSON: &str = "transcript.prev.json";
pub(crate) const NOTES_FILE: &str = "notes.md";
pub(crate) const SUMMARY_FILE: &str = "summary.md";
const WAV_FILE: &str = "audio.wav";
const FLAC_FILE: &str = "audio.flac";
/// Ordem de preferência ao detectar o áudio final de uma sessão (FLAC é o padrão, RFC 07 §6.1.2).
pub(crate) const AUDIO_CANDIDATES: &[(&str, &str)] = &[
    ("audio.flac", "flac"),
    ("audio.wav", "wav"),
    ("audio.opus", "opus"),
];
/// Espera de [`SessionStore::replace_transcript`] por quem está com a sessão. Uma recuperação solta
/// em milissegundos uma sessão já encerrada.
const REPLACE_LOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// Formato final do áudio de uma sessão finalizada.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinalAudioFormat {
    /// Converte `audio.wav` → `audio.flac` (verificado amostra a amostra) e apaga o WAV.
    #[default]
    Flac,
    /// Mantém o `audio.wav` gravado.
    Wav,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Recording,
    Completed,
    Recovered,
    Failed,
}

impl SessionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Completed => "completed",
            Self::Recovered => "recovered",
            Self::Failed => "failed",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "completed" => Self::Completed,
            "recovered" => Self::Recovered,
            "failed" => Self::Failed,
            _ => Self::Recording,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioFileInfo {
    pub filename: String,
    pub format: String,
    #[serde(default)]
    pub sample_rate_hz: Option<u32>,
    #[serde(default)]
    pub channels: Option<u16>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub recovered_from_crash: bool,
}

/// Contrato canônico de `metadata.json` (`schema_version = 1`, RFC 04 §3.1.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMetadataFile {
    pub schema_version: u32,
    pub session_id: SessionId,
    pub slug: String,
    pub title: String,
    pub started_at: DateTime<Utc>,
    #[serde(default)]
    pub ended_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub duration_ms: u64,
    pub capture_mode: CaptureMode,
    #[serde(default)]
    pub audio: Option<AudioFileInfo>,
    #[serde(default)]
    pub calendar_event_id: Option<String>,
    #[serde(default)]
    pub attendees: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub language_hint: Option<String>,
    #[serde(default)]
    pub speakers: BTreeMap<String, String>,
    #[serde(default = "default_privacy_profile")]
    pub privacy_profile: String,
    pub status: SessionStatus,
}

fn default_privacy_profile() -> String {
    DEFAULT_PRIVACY_PROFILE.to_string()
}

/// Conteúdo de `transcript.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptFile {
    pub schema_version: u32,
    pub session_id: SessionId,
    #[serde(default)]
    pub speakers: BTreeMap<String, String>,
    pub segments: Vec<TranscriptSegment>,
}

/// Resultado de `finalize_session`, suficiente para publicar `CoreEvent::SessionCompleted`.
#[derive(Debug, Clone)]
pub struct FinalizedSession {
    pub session_id: SessionId,
    pub session_dir: PathBuf,
    pub audio_path: Option<PathBuf>,
    pub transcript_txt_path: PathBuf,
    pub transcript_json_path: PathBuf,
    pub segment_count: usize,
    pub status: SessionStatus,
    /// Falha não-fatal na conversão para FLAC (o `audio.wav` foi mantido intacto).
    pub audio_conversion_error: Option<String>,
}

/// Resultado de [`SessionStore::replace_transcript`].
#[derive(Debug, Clone)]
pub struct ReplacedTranscript {
    pub session_id: SessionId,
    pub session_dir: PathBuf,
    pub transcript_txt_path: PathBuf,
    pub transcript_json_path: PathBuf,
    /// `transcript.prev.json`, a cópia do `transcript.json` trocado (`None` se não havia um).
    pub previous_transcript_path: Option<PathBuf>,
    /// Segmentos finais gravados (os não finais são ignorados, como em `append_segments`).
    pub segment_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub session_id: SessionId,
    pub title: String,
    pub started_at: DateTime<Utc>,
    pub dir_path: PathBuf,
    /// Relevância BM25 normalizada (maior = melhor).
    pub score: f64,
    pub snippet: String,
    pub matched_start_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session_id: SessionId,
    pub title: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub duration_ms: u64,
    pub capture_mode: String,
    pub status: SessionStatus,
    pub dir_path: PathBuf,
    pub segment_count: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecoveryReport {
    pub temp_files_cleaned: usize,
    pub audio_headers_repaired: usize,
    /// Sessões levadas do disco para o índice: as que faltavam nele e as que estavam desatualizadas
    /// (a escrita no disco deu certo e a do índice falhou).
    pub orphaned_sessions_reindexed: usize,
    pub interrupted_sessions_recovered: usize,
    /// Jobs de fila durável (`router_jobs`/`pipeline_jobs`) encontrados em `running` com o
    /// lease vencido e devolvidos para a fila como `pending` no startup.
    pub stale_jobs_requeued: usize,
    /// `.part` que não puderam ser reparados (deixados intactos para inspeção manual).
    pub unrecoverable_parts: Vec<PathBuf>,
    /// `.part` modificados recentemente: considerados gravação ativa de outro processo e ignorados.
    pub skipped_active_parts: Vec<PathBuf>,
    /// Pastas de sessões em uso (alguém tem o [`SessionLease`]: gravando, transcrevendo, convertendo
    /// ou outra recuperação), deixadas como estavam.
    #[serde(default)]
    pub sessions_in_use: Vec<PathBuf>,
    /// Sessões que não puderam ser recuperadas; as outras foram tratadas mesmo assim. A próxima
    /// recuperação tenta de novo.
    #[serde(default)]
    pub failed_sessions: Vec<FailedSession>,
}

/// Uma sessão que a recuperação não conseguiu tratar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedSession {
    pub session_dir: PathBuf,
    pub error: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct IndexStats {
    pub sessions: u64,
    pub segments: u64,
    pub recording: u64,
}

#[async_trait]
pub trait SessionStore: Send + Sync {
    /// Repara o que um crash ou uma falha do índice deixou para trás. O disco é a fonte da verdade.
    ///
    /// Uma sessão em uso ([`Self::hold_session`]), por este ou por outro processo, não é tocada e
    /// vai para [`RecoveryReport::sessions_in_use`]; a que está sendo tratada fica travada. Uma que
    /// falha, ou cuja trava não pôde ser conferida, vai para [`RecoveryReport::failed_sessions`] e
    /// não impede as outras. `Err` só quando a recuperação inteira é impossível (índice ou
    /// `recordings/` inacessíveis).
    async fn recover_on_startup(&self) -> Result<RecoveryReport, StorageError>;
    /// Marca a sessão como em uso até o [`SessionLease`] (e os clones dele) ser largado, ou o
    /// processo morrer. Nunca espera: [`StorageError::Conflict`] se outro já a tem.
    ///
    /// Quem grava ou transcreve chama **antes** de [`Self::create_session`] e larga depois de
    /// [`Self::finalize_session`] ou ao desistir. Um erro aqui não deve impedir a gravação: sem a
    /// trava, só se perde a proteção contra uma recuperação simultânea. `create_session` não pega a
    /// trava; [`Self::replace_transcript`] pega a própria.
    ///
    /// [`Self::finalize_session`] usa a que este processo já tem. Se o future dela for cancelado no
    /// meio da conversão do áudio, a sessão continua em uso até a conversão acabar, mesmo com o lease
    /// largado; depois disso, a recuperação a fecha.
    fn hold_session(&self, session_id: SessionId) -> Result<SessionLease, StorageError>;
    async fn create_session(
        &self,
        session_id: SessionId,
        mode: CaptureMode,
        started_at: DateTime<Utc>,
        metadata: &SessionMetadata,
    ) -> Result<PathBuf, StorageError>;
    /// Persiste apenas segmentos `is_final`; retorna quantos foram gravados.
    async fn append_segments(&self, segments: &[TranscriptSegment]) -> Result<usize, StorageError>;
    async fn finalize_session(
        &self,
        session_id: SessionId,
        ended_at: DateTime<Utc>,
    ) -> Result<FinalizedSession, StorageError>;
    /// Grava `notes.md` por escrita atômica e devolve o SHA-256 do novo conteúdo.
    ///
    /// `expected_sha256` diz o que o chamador espera encontrar no disco; se não bater, devolve
    /// [`StorageError::Conflict`] e não grava:
    /// - `Some(sha)`: o arquivo existe com esse SHA-256 (o de [`SessionDetail::notes`] ou o
    ///   devolvido pelo último salvamento);
    /// - `Some("")`: **não existe nada** no caminho, nem um link quebrado. É o valor certo para
    ///   quem recebeu `SessionDetail::notes = None`;
    /// - `None`: não verifica e **sobrescreve** o que houver.
    ///
    /// Se a pasta da sessão não existe (ou é um link para fora do workspace), devolve
    /// [`StorageError::InvalidPath`] e não cria nada.
    async fn save_manual_notes(
        &self,
        session_id: SessionId,
        markdown: &str,
        expected_sha256: Option<&str>,
    ) -> Result<String, StorageError>;
    /// Gravador outbox de resumo: `summary.md` atômico em disco, linha em `summaries` e FTS
    /// atualizados numa única transação do índice. Devolve o SHA-256 do arquivo gravado. A pasta
    /// ausente é erro, como em [`SessionStore::save_manual_notes`].
    async fn update_summary(
        &self,
        session_id: SessionId,
        markdown: &str,
        template_id: &str,
    ) -> Result<String, StorageError>;
    async fn search_fts(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, StorageError>;
    async fn list_sessions(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<SessionSummary>, StorageError>;
    /// Sessões cujo id começa por `prefix` (com ou sem hífens, sem diferenciar maiúsculas), da
    /// mais recente para a mais antiga, até `limit`. Um prefixo vazio ou com caracteres fora de
    /// `[0-9a-fA-F-]` não acha nada.
    async fn find_sessions_by_id_prefix(
        &self,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<SessionSummary>, StorageError>;
    /// Troca todo o transcript de uma sessão encerrada (retranscrição).
    ///
    /// Grava `transcript.json`/`transcript.txt` novos (disco primeiro) e troca os segmentos no
    /// índice (linhas, `transcript_fts` e `sessions_fts`) numa única transação. O `transcript.json`
    /// anterior fica em `transcript.prev.json` (só o último). **Atômico:** se qualquer passo
    /// falhar, os três arquivos voltam ao conteúdo anterior e a transação não é confirmada, então o
    /// transcript antigo continua intacto no disco e no índice.
    ///
    /// Limite: a garantia vale para erros devolvidos. Se o **processo morrer** entre a escrita dos
    /// arquivos e o `commit`, cada arquivo fica inteiro (escrita atômica), mas o disco (fonte da
    /// verdade) pode ficar com o `transcript.json` novo, e o índice com o antigo, até a próxima
    /// troca ou reconstrução do índice; o `transcript.prev.json` guarda o antigo.
    ///
    /// Recusa (`StorageError::Conflict`) sessão em gravação (`status = recording` ou um `*.part`
    /// na pasta) e segmentos de outra sessão. Só os segmentos `is_final` são gravados.
    ///
    /// Trava a sessão durante a troca, esperando até 10 s por uma recuperação que esteja com ela;
    /// depois disso, `Conflict`. Não chame com o [`SessionLease`] da mesma sessão na mão.
    async fn replace_transcript(
        &self,
        session_id: SessionId,
        segments: &[TranscriptSegment],
    ) -> Result<ReplacedTranscript, StorageError>;
    /// Metadados, segmentos, notas, resumo, marcadores e áudio de uma sessão.
    ///
    /// O disco é a fonte da verdade. Os segmentos vêm do índice durante a gravação e quando não há
    /// `transcript.json` legível. Arquivo ausente vira `None` ou lista vazia; arquivo ilegível
    /// também, com um aviso em [`SessionDetail::warnings`].
    async fn get_session_detail(
        &self,
        session_id: SessionId,
    ) -> Result<SessionDetail, StorageError>;
    /// Grava um marcador em `bookmarks.json`, durante a gravação ou depois, e o devolve com o
    /// `label` normalizado (sem espaços nas pontas; vazio vira `None`).
    ///
    /// Chamadas simultâneas, inclusive de outros processos, não perdem marcador. Se o
    /// `bookmarks.json` existente estiver ilegível, devolve [`StorageError::CorruptedFile`] e não
    /// mexe nele. Se o chamador desistir da espera, a gravação já iniciada termina mesmo assim.
    /// Não publica evento.
    async fn add_bookmark(
        &self,
        session_id: SessionId,
        timestamp_ms: u64,
        label: Option<String>,
    ) -> Result<Bookmark, StorageError>;
}

/// Pontos de falha injetada de `replace_transcript` (só os testes usam um valor diferente de `None`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplaceStep {
    /// `transcript.prev.json` gravado.
    PrevSaved,
    /// `transcript.json` novo gravado; o `transcript.txt` ainda é o antigo.
    JsonWritten,
    /// Os dois arquivos novos gravados; o índice ainda é o antigo.
    FilesWritten,
    /// Dentro da transação do índice, depois de trocar os segmentos e antes do `commit`.
    IndexWritten,
}

/// Os três arquivos que `replace_transcript` reescreve, com o conteúdo anterior a ela.
struct TranscriptSnapshot {
    files: [(PathBuf, Option<Vec<u8>>); 3],
}

impl TranscriptSnapshot {
    fn read(dir: &Path) -> Result<Self, StorageError> {
        let read = |name: &str| -> Result<(PathBuf, Option<Vec<u8>>), StorageError> {
            let path = dir.join(name);
            match fs::read(&path) {
                Ok(bytes) => Ok((path, Some(bytes))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((path, None)),
                Err(e) => Err(e.into()),
            }
        };
        Ok(Self {
            files: [
                read(TRANSCRIPT_JSON)?,
                read(TRANSCRIPT_TXT)?,
                read(TRANSCRIPT_PREV_JSON)?,
            ],
        })
    }

    fn json(&self) -> Option<&[u8]> {
        self.files[0].1.as_deref()
    }

    /// Devolve os três arquivos ao conteúdo anterior (cada um por escrita atômica; o que não
    /// existia é removido) e devolve `cause`. Se a restauração também falhar, as duas causas vão
    /// numa `StorageError::Recovery`.
    fn restore(&self, cause: StorageError) -> StorageError {
        let mut failures = Vec::new();
        for (path, bytes) in &self.files {
            let result = match bytes {
                Some(bytes) => atomic_write_bytes(path, bytes).map(drop),
                None => match fs::remove_file(path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                    _ => Ok(()),
                },
            };
            if let Err(e) = result {
                failures.push(format!("{}: {e}", path.display()));
            }
        }
        if failures.is_empty() {
            cause
        } else {
            StorageError::Recovery(format!(
                "{cause}; e a restauração do transcript anterior falhou ({})",
                failures.join("; ")
            ))
        }
    }
}

fn in_use(session_id: SessionId) -> StorageError {
    StorageError::Conflict(format!("a sessão {session_id} está em uso"))
}

/// Uma sessão só pode ter o transcript trocado depois de encerrada.
fn ensure_not_recording(dir: &Path, meta: &SessionMetadataFile) -> Result<(), StorageError> {
    if meta.status == SessionStatus::Recording {
        return Err(StorageError::Conflict(format!(
            "a sessão {} ainda está em gravação (status `recording`)",
            meta.session_id
        )));
    }
    if let Some(part) = active_part_file(dir)? {
        return Err(StorageError::Conflict(format!(
            "a sessão {} tem gravação ativa ({})",
            meta.session_id,
            part.display()
        )));
    }
    Ok(())
}

/// O primeiro `*.part` (áudio ainda sendo gravado) da pasta da sessão, se houver.
fn active_part_file(dir: &Path) -> Result<Option<PathBuf>, StorageError> {
    let mut parts: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|ext| ext == "part"))
        .collect();
    parts.sort();
    Ok(parts.into_iter().next())
}

/// Implementação de referência sobre o workspace local + `_system/index.sqlite`.
#[derive(Clone)]
pub struct SqliteSessionStore {
    paths: WorkspacePaths,
    db: Database,
    /// `.part` modificado há menos que isso é tratado como gravação ativa e não é tocado.
    active_part_grace: Duration,
    final_audio_format: FinalAudioFormat,
}

impl SqliteSessionStore {
    pub fn open(paths: WorkspacePaths) -> Result<Self, StorageError> {
        paths.ensure_dirs()?;
        let db = Database::open(&paths.sqlite_path, 3)?;
        Ok(Self {
            paths,
            db,
            active_part_grace: Duration::from_secs(30),
            final_audio_format: FinalAudioFormat::default(),
        })
    }

    pub fn with_active_part_grace(mut self, grace: Duration) -> Self {
        self.active_part_grace = grace;
        self
    }

    pub fn with_final_audio_format(mut self, format: FinalAudioFormat) -> Self {
        self.final_audio_format = format;
        self
    }

    pub fn paths(&self) -> &WorkspacePaths {
        &self.paths
    }

    pub fn database(&self) -> &Database {
        &self.db
    }

    /// Devolve à fila, como `pending`, os jobs de `router_jobs` e `pipeline_jobs` que ficaram em
    /// `running` com o lease vencido (o processo morreu no meio de um job). Retorna quantos
    /// voltaram para `pending`.
    ///
    /// Em `router_jobs`, cada `claim` já contou uma tentativa: um job com lease vencido e sem
    /// tentativas restantes (`attempts >= max_attempts`) vai para `dead_letter`
    /// (`'lease expirado'`, a mesma regra do `SqliteRouterJobQueue::claim_due_jobs`) e não entra na
    /// contagem. Assim `attempts` nunca passa de `max_attempts`, qualquer que seja a ordem entre o
    /// `doctor` e o `claim`.
    ///
    /// É a exceção documentada no contrato da fila (`kage_core_router::queue`): roda no startup e
    /// presume mortos os donos de leases vencidos, sem olhar janela; um dono ainda vivo recebe
    /// `QueueError::LeaseLost` depois disso.
    async fn requeue_stale_jobs(&self) -> Result<usize, StorageError> {
        let now = Utc::now().timestamp_millis();
        self.db
            .write(move |c| {
                let tx = c.transaction()?;
                // `router_jobs` usa `lease_until_ms` + `updated_at_ms`; `pipeline_jobs` usa
                // `locked_until_ms` + `updated_at_ms`. `status` vira `pending` para re-claim.
                tx.execute(
                    "UPDATE router_jobs
                     SET status = 'dead_letter', last_error_msg = 'lease expirado',
                         lease_until_ms = NULL, updated_at_ms = ?1
                     WHERE status = 'in_progress'
                       AND (lease_until_ms IS NULL OR lease_until_ms <= ?1)
                       AND attempts >= max_attempts",
                    params![now],
                )?;
                let router = tx.execute(
                    "UPDATE router_jobs SET status = 'pending', lease_until_ms = NULL, updated_at_ms = ?2
                     WHERE status = 'in_progress'
                       AND (lease_until_ms IS NULL OR lease_until_ms <= ?1)
                       AND attempts < max_attempts",
                    params![now, now],
                )?;
                let pipeline = tx.execute(
                    "UPDATE pipeline_jobs SET status = 'pending', locked_until_ms = NULL, updated_at_ms = ?2
                     WHERE status = 'running' AND locked_until_ms <= ?1",
                    params![now, now],
                )?;
                tx.commit()?;
                Ok(router + pipeline)
            })
            .await
    }

    pub async fn stats(&self) -> Result<IndexStats, StorageError> {
        self.db
            .read(|c| {
                Ok(c.query_row(
                    "SELECT (SELECT COUNT(*) FROM sessions),
                            (SELECT COUNT(*) FROM transcript_segments),
                            (SELECT COUNT(*) FROM sessions WHERE status = 'recording')",
                    [],
                    |r| {
                        Ok(IndexStats {
                            sessions: r.get(0)?,
                            segments: r.get(1)?,
                            recording: r.get(2)?,
                        })
                    },
                )?)
            })
            .await
    }

    async fn session_dir_of(&self, session_id: SessionId) -> Result<PathBuf, StorageError> {
        let rel: Option<String> = self
            .db
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT dir_path FROM sessions WHERE id = ?1",
                    params![session_id.to_string()],
                    |r| r.get(0),
                )
                .optional()?)
            })
            .await?;
        rel.map(|r| self.paths.root_dir.join(r))
            .ok_or(StorageError::SessionNotFound(session_id))
    }

    async fn upsert_index(
        &self,
        meta: SessionMetadataFile,
        dir: PathBuf,
    ) -> Result<(), StorageError> {
        let rel = self
            .paths
            .relative_to_root(&dir)
            .to_string_lossy()
            .into_owned();
        self.db
            .write(move |c| upsert_session_row(c, &meta, &rel))
            .await
    }

    /// Gera `transcript.*`, atualiza `metadata.json` e o índice. Usado por `finalize_session`
    /// e pela recuperação de sessões interrompidas.
    async fn finalize_inner(
        &self,
        session_id: SessionId,
        ended_at: DateTime<Utc>,
        status: SessionStatus,
    ) -> Result<FinalizedSession, StorageError> {
        // O que continua depois de um cancelamento (a conversão e a escrita no índice) leva um clone:
        // até acabar, a sessão está em uso, mesmo que quem chamou já tenha largado a trava.
        let lease = session_lock::hold_or_share(&self.paths, session_id);
        let dir = self.session_dir_of(session_id).await?;
        let mut meta = read_metadata(&dir)?;
        let id_text = session_id.to_string();
        let segments = self.db.read(move |c| load_segments(c, &id_text)).await?;

        let transcript_txt = render_transcript_txt(&meta, &segments);
        let transcript_json = serde_json::to_vec_pretty(&TranscriptFile {
            schema_version: TRANSCRIPT_SCHEMA_VERSION,
            session_id,
            speakers: meta.speakers.clone(),
            segments: segments.clone(),
        })?;

        let txt_path = dir.join(TRANSCRIPT_TXT);
        let json_path = dir.join(TRANSCRIPT_JSON);
        atomic_write_bytes(&txt_path, transcript_txt.as_bytes())?;
        atomic_write_bytes(&json_path, &transcript_json)?;

        // FLAC é CPU-bound (segundos para reuniões longas): fora das threads do runtime async.
        let audio_conversion_error = if self.final_audio_format == FinalAudioFormat::Flac {
            let (conv_dir, lease) = (dir.clone(), lease.clone());
            tokio::task::spawn_blocking(move || {
                let _converting = lease.as_ref().map(SessionLease::converting);
                ensure_flac(&conv_dir)
            })
            .await
            .map_err(|e| StorageError::Database(format!("conversão FLAC abortada: {e}")))?
            .err()
            .map(|e| e.to_string())
        } else {
            None
        };

        let recovered = meta.audio.as_ref().is_some_and(|a| a.recovered_from_crash);
        let audio = detect_audio(&dir, recovered)?;
        let audio_path = audio.as_ref().map(|a| dir.join(&a.filename));
        meta.audio = audio.or(meta.audio.take());
        meta.ended_at = Some(ended_at);
        meta.duration_ms = (ended_at - meta.started_at).num_milliseconds().max(0) as u64;
        meta.status = status;
        write_metadata(&dir, &meta)?;

        let transcript_text = plain_transcript_text(&segments);
        let segment_count = segments.len();
        let rel = self
            .paths
            .relative_to_root(&dir)
            .to_string_lossy()
            .into_owned();
        let meta_for_db = meta.clone();
        let session_id_text = session_id.to_string();
        self.db
            .write(move |c| {
                let _lease = lease;
                // `IMMEDIATE`: numa transação comum, isto falhou na hora com "database is locked"
                // quando outro processo escrevia, sem esperar o `busy_timeout`.
                let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
                upsert_session_row(&tx, &meta_for_db, &rel)?;
                tx.execute(
                    "UPDATE sessions SET transcript_text = ?2 WHERE id = ?1",
                    params![meta_for_db.session_id.to_string(), transcript_text],
                )?;
                // Outbox (RFC 07 §1.2.2, §3.3): agenda o resumo na MESMA transação da
                // finalização, antes de qualquer `SessionCompleted` ser publicado.
                if meta_for_db.status == SessionStatus::Completed {
                    enqueue_summarize_outbox(&tx, &session_id_text)?;
                }
                tx.commit()?;
                Ok(())
            })
            .await?;

        Ok(FinalizedSession {
            session_id,
            session_dir: dir,
            audio_path,
            transcript_txt_path: txt_path,
            transcript_json_path: json_path,
            segment_count,
            status,
            audio_conversion_error,
        })
    }

    /// Recupera uma pasta de sessão. O que já foi feito antes de um erro fica em `report`.
    async fn recover_session(
        &self,
        dir: &Path,
        files: &Arc<SessionFiles>,
        report: &mut RecoveryReport,
    ) -> Result<(), StorageError> {
        let Ok(before_lock) = read_metadata(dir) else {
            // Sem id não há o que travar: pode ser uma sessão sendo criada agora.
            report.temp_files_cleaned += self.clean_temp_files(dir, false)?;
            return Ok(());
        };
        let session_id = before_lock.session_id;
        let Some(_lease) = session_lock::try_hold(&self.paths, session_id).map_err(|e| {
            StorageError::Recovery(format!(
                "não foi possível conferir se a sessão está em uso ({e})"
            ))
        })?
        else {
            report.sessions_in_use.push(dir.to_path_buf());
            return Ok(());
        };
        // O dono anterior pode ter mudado tudo antes de soltar a trava: daqui em diante só vale o
        // que for lido com ela.
        let mut meta = read_metadata(dir)?;
        if meta.session_id != session_id {
            return Err(StorageError::Conflict(format!(
                "{} mudou de sessão durante a recuperação",
                dir.join(METADATA_FILE).display()
            )));
        }

        // Captura antes de limpar/reparar para não perder o mtime real do último flush pré-crash.
        let pre_recovery_activity = last_activity(dir);
        report.temp_files_cleaned += self.clean_temp_files(dir, true)?;

        let mut repaired: Option<RepairedAudio> = None;
        let mut has_active_part = false;
        for (part, final_name, repair) in [
            (
                "audio.wav.part",
                "audio.wav",
                repair_wav_in_place as fn(&Path) -> _,
            ),
            (
                "audio.opus.part",
                "audio.opus",
                repair_ogg_in_place as fn(&Path) -> _,
            ),
        ] {
            let part_path = dir.join(part);
            if !part_path.exists() {
                continue;
            }
            if self.is_recently_modified(&part_path) {
                report.skipped_active_parts.push(part_path);
                has_active_part = true;
                continue;
            }
            match repair(&part_path) {
                Ok(info) => {
                    fs::rename(&part_path, dir.join(final_name))?;
                    report.audio_headers_repaired += 1;
                    repaired = Some(info);
                }
                Err(_) => report.unrecoverable_parts.push(part_path),
            }
        }

        if let Some(info) = repaired {
            if let Some(mut audio) = detect_audio(dir, true)? {
                audio.sample_rate_hz = audio.sample_rate_hz.or(info.sample_rate_hz);
                audio.channels = audio.channels.or(info.channels);
                meta.audio = Some(audio);
                write_metadata(dir, &meta)?;
            }
        }

        let id = session_id.to_string();
        let row = self.db.read(move |c| reconcile::load(c, &id)).await?;
        let rel = self
            .paths
            .relative_to_root(dir)
            .to_string_lossy()
            .into_owned();
        // Uma sessão que outro processo está gravando só entra aqui se faltar no índice.
        if (row.is_none() || !has_active_part)
            && !reconcile::disk_changes(files, dir, &rel, &meta, row.as_ref()).is_empty()
        {
            let changed = self.sync_from_disk(files, dir, &rel).await?;
            report.orphaned_sessions_reindexed += usize::from(changed);
        }

        // Uma cópia da pasta feita durante a gravação tem o mesmo id e continua `recording`: finalizar
        // por ela reescreveria a sessão original, que é a pasta que o índice conhece.
        if meta.status == SessionStatus::Recording
            && !has_active_part
            && self.session_dir_of(meta.session_id).await? == dir
        {
            // O processo que gravava morreu: usa a duração exata do áudio recuperado ou o mtime
            // pré-reparo (nunca o horário em que `doctor` rodou).
            let audio_ms = repaired
                .and_then(|r| r.duration_ms)
                .or_else(|| existing_wav_duration_ms(dir))
                // A finalização parou depois de converter: o WAV já foi apagado.
                .or_else(|| audio_codec::flac_duration_ms(&dir.join(FLAC_FILE)));
            let ended_at = match audio_ms {
                Some(ms) if ms > 0 => {
                    meta.started_at + chrono::Duration::milliseconds(ms.min(i64::MAX as u64) as i64)
                }
                _ => pre_recovery_activity
                    .unwrap_or_else(Utc::now)
                    .max(meta.started_at),
            };
            self.finalize_inner(meta.session_id, ended_at, SessionStatus::Recovered)
                .await?;
            report.interrupted_sessions_recovered += 1;
        }
        Ok(())
    }

    /// Apaga da pasta os temporários de escritas interrompidas. Um que ainda pode estar em uso fica
    /// para a próxima vez:
    /// - marcador: só com a trava dos marcadores;
    /// - áudio: com a trava da sessão (`session_locked`) é órfão, porque só o dono dela converte;
    /// - o resto: notas e resumo são gravados sem a trava, então vale a data.
    fn clean_temp_files(&self, dir: &Path, session_locked: bool) -> Result<usize, StorageError> {
        let bookmarks_guard = bookmarks::try_lock(&self.paths).ok().flatten();
        let bookmarks_temp = format!(".{BOOKMARKS_FILE}{TEMP_MARKER}");
        let flac_temp = format!(".{FLAC_FILE}{TEMP_MARKER}");
        let mut cleaned = 0;
        for entry in fs::read_dir(dir)?.filter_map(Result::ok) {
            let (name, path) = (entry.file_name(), entry.path());
            let name = name.to_string_lossy();
            if !(name.starts_with('.') && name.contains(TEMP_MARKER) && path.is_file()) {
                continue;
            }
            let orphan = if name.starts_with(&bookmarks_temp) {
                bookmarks_guard.is_some()
            } else {
                (session_locked && name.starts_with(&flac_temp))
                    || !self.is_recently_modified(&path)
            };
            if !orphan {
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => cleaned += 1,
                // Quem o criou acabou de renomeá-lo.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(cleaned)
    }

    /// Leva uma pasta ao índice (ver [`reconcile`]). Devolve `false` se não havia o que mudar.
    async fn sync_from_disk(
        &self,
        files: &Arc<SessionFiles>,
        dir: &Path,
        rel_dir: &str,
    ) -> Result<bool, StorageError> {
        let (files, dir, rel) = (Arc::clone(files), dir.to_path_buf(), rel_dir.to_string());
        self.db
            .write(move |c| reconcile::apply(c, &files, &dir, &rel))
            .await
    }

    /// Erro se a pasta da sessão não existe (apagada, disco externo desmontado): sem isto, a
    /// escrita atômica a recriaria só com o arquivo novo.
    fn check_session_dir(&self, dir: &Path) -> Result<(), StorageError> {
        SessionFiles::new(&self.paths)?.check_session_dir(dir)
    }

    fn is_recently_modified(&self, path: &Path) -> bool {
        fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age < self.active_part_grace)
    }

    /// [`SessionStore::replace_transcript`] com um ponto de falha injetada (`None` em produção).
    ///
    /// Ordem: (1) valida e monta os arquivos novos em memória; (2) guarda o conteúdo atual dos
    /// três arquivos; (3) disco primeiro: `transcript.prev.json`, `transcript.json` e
    /// `transcript.txt`, cada um por escrita atômica; (4) índice numa transação (apaga os
    /// segmentos, insere os novos, atualiza `transcript_text`; os gatilhos mantêm os dois FTS).
    /// Falha em (3) ou (4) devolve os arquivos ao conteúdo de (2); em (4) a transação não chega ao
    /// `commit`. O `commit` é o último passo que pode falhar.
    async fn replace_transcript_inner(
        &self,
        session_id: SessionId,
        segments: &[TranscriptSegment],
        fail_at: Option<ReplaceStep>,
    ) -> Result<ReplacedTranscript, StorageError> {
        let dir = self.session_dir_of(session_id).await?;
        // Recusa na hora uma gravação, sem esperar a trava dela.
        ensure_not_recording(&dir, &read_metadata(&dir)?)?;
        let paths = self.paths.clone();
        let held =
            blocking(move || session_lock::hold_within(&paths, session_id, REPLACE_LOCK_TIMEOUT))
                .await;
        let lease = match held {
            Ok(None) => return Err(in_use(session_id)),
            Ok(lease) => lease,
            // Sem trava a recuperação também não mexe na sessão, e recusar perderia a retranscrição.
            Err(_) => None,
        };
        let meta = read_metadata(&dir)?;
        ensure_not_recording(&dir, &meta)?;
        if let Some(other) = segments.iter().find(|s| s.session_id != session_id) {
            return Err(StorageError::Conflict(format!(
                "segmento da sessão {} entregue para trocar o transcript da sessão {session_id}",
                other.session_id
            )));
        }
        let mut finals: Vec<TranscriptSegment> =
            segments.iter().filter(|s| s.is_final).cloned().collect();
        // Ordenação estável por início: a mesma ordem que `load_segments` (start_ms, seq) devolve.
        finals.sort_by_key(|s| s.start_ms);
        let transcript_txt = render_transcript_txt(&meta, &finals);
        let transcript_json = serde_json::to_vec_pretty(&TranscriptFile {
            schema_version: TRANSCRIPT_SCHEMA_VERSION,
            session_id,
            speakers: meta.speakers.clone(),
            segments: finals.clone(),
        })?;

        let snapshot = TranscriptSnapshot::read(&dir)?;
        let (txt_path, json_path, prev_path) = (
            dir.join(TRANSCRIPT_TXT),
            dir.join(TRANSCRIPT_JSON),
            dir.join(TRANSCRIPT_PREV_JSON),
        );
        let injected = |step: ReplaceStep| -> Result<(), StorageError> {
            if fail_at == Some(step) {
                return Err(StorageError::Database(format!(
                    "falha injetada em {step:?}"
                )));
            }
            Ok(())
        };

        // Disco primeiro (fonte da verdade).
        let written = (|| -> Result<(), StorageError> {
            if let Some(old) = snapshot.json() {
                atomic_write_bytes(&prev_path, old)?;
            }
            injected(ReplaceStep::PrevSaved)?;
            atomic_write_bytes(&json_path, &transcript_json)?;
            injected(ReplaceStep::JsonWritten)?;
            atomic_write_bytes(&txt_path, transcript_txt.as_bytes())?;
            injected(ReplaceStep::FilesWritten)
        })();
        if let Err(err) = written {
            return Err(snapshot.restore(err));
        }

        // Índice: tudo ou nada numa transação.
        let segment_count = finals.len();
        let transcript_text = plain_transcript_text(&finals);
        let fail_in_tx = fail_at == Some(ReplaceStep::IndexWritten);
        let id = session_id.to_string();
        let writing = lease.clone();
        let indexed = self
            .db
            .write(move |c| {
                // Esta escrita continua mesmo se quem chamou desistir.
                let _lease = writing;
                // `IMMEDIATE` pelo mesmo motivo que em `finalize_inner`.
                let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
                tx.execute(
                    "DELETE FROM transcript_segments WHERE session_id = ?1",
                    params![id],
                )?;
                insert_segments(&tx, &finals)?;
                tx.execute(
                    "UPDATE sessions SET transcript_text = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, transcript_text, now_rfc3339()],
                )?;
                if fail_in_tx {
                    // Sem `commit`: o `drop` da transação desfaz o DELETE e os INSERTs.
                    return Err(StorageError::Database(format!(
                        "falha injetada em {:?}",
                        ReplaceStep::IndexWritten
                    )));
                }
                tx.commit()?;
                Ok(())
            })
            .await;
        if let Err(err) = indexed {
            return Err(snapshot.restore(err));
        }

        Ok(ReplacedTranscript {
            session_id,
            session_dir: dir,
            transcript_txt_path: txt_path,
            transcript_json_path: json_path,
            previous_transcript_path: snapshot.json().is_some().then_some(prev_path),
            segment_count,
        })
    }
}

#[async_trait]
impl SessionStore for SqliteSessionStore {
    async fn recover_on_startup(&self) -> Result<RecoveryReport, StorageError> {
        let mut report = RecoveryReport::default();

        let dirs = session_dirs(&self.paths.recordings_dir)?;
        let files = Arc::new(SessionFiles::new(&self.paths)?);
        for dir in dirs {
            // Uma sessão com problema não pode impedir a recuperação das outras.
            if let Err(e) = self.recover_session(&dir, &files, &mut report).await {
                report.failed_sessions.push(FailedSession {
                    session_dir: dir,
                    error: e.to_string(),
                });
            }
        }
        session_lock::sweep(&self.paths, |path| self.is_recently_modified(path));
        // Requeue de jobs `running` com lease vencido (de `router_jobs` e `pipeline_jobs`).
        report.stale_jobs_requeued += self.requeue_stale_jobs().await?;
        Ok(report)
    }

    fn hold_session(&self, session_id: SessionId) -> Result<SessionLease, StorageError> {
        session_lock::try_hold(&self.paths, session_id)?.ok_or_else(|| in_use(session_id))
    }

    async fn create_session(
        &self,
        session_id: SessionId,
        mode: CaptureMode,
        started_at: DateTime<Utc>,
        metadata: &SessionMetadata,
    ) -> Result<PathBuf, StorageError> {
        let title = metadata.title.clone().unwrap_or_default();
        let slug = sanitize_slug(if title.trim().is_empty() {
            "session"
        } else {
            &title
        });
        let dir = self
            .paths
            .allocate_session_dir(started_at, &slug, session_id);
        fs::create_dir_all(&dir)?;

        let meta = SessionMetadataFile {
            schema_version: METADATA_SCHEMA_VERSION,
            session_id,
            slug,
            title,
            started_at,
            ended_at: None,
            duration_ms: 0,
            capture_mode: mode,
            audio: None,
            calendar_event_id: metadata.calendar_event_id.clone(),
            attendees: metadata.attendees.clone(),
            tags: metadata.tags.clone(),
            language_hint: metadata.language_hint.clone(),
            speakers: BTreeMap::new(),
            privacy_profile: DEFAULT_PRIVACY_PROFILE.to_string(),
            status: SessionStatus::Recording,
        };
        write_metadata(&dir, &meta)?;
        self.upsert_index(meta, dir.clone()).await?;
        Ok(dir)
    }

    async fn append_segments(&self, segments: &[TranscriptSegment]) -> Result<usize, StorageError> {
        let finals: Vec<TranscriptSegment> =
            segments.iter().filter(|s| s.is_final).cloned().collect();
        if finals.is_empty() {
            return Ok(0);
        }
        self.db
            .write(move |c| {
                // `IMMEDIATE`: `insert_segments` começa por um SELECT, e numa transação comum passar de
                // leitura para escrita falha na hora se outro processo estiver escrevendo.
                let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let n = insert_segments(&tx, &finals)?;
                tx.commit()?;
                Ok(n)
            })
            .await
    }

    async fn finalize_session(
        &self,
        session_id: SessionId,
        ended_at: DateTime<Utc>,
    ) -> Result<FinalizedSession, StorageError> {
        self.finalize_inner(session_id, ended_at, SessionStatus::Completed)
            .await
    }

    async fn save_manual_notes(
        &self,
        session_id: SessionId,
        markdown: &str,
        expected_sha256: Option<&str>,
    ) -> Result<String, StorageError> {
        let dir = self.session_dir_of(session_id).await?;
        self.check_session_dir(&dir)?;
        let notes_path = dir.join(NOTES_FILE);
        if expected_sha256 == Some("") {
            // `symlink_metadata`: um link quebrado também é algo no caminho.
            match fs::symlink_metadata(&notes_path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
                Ok(_) => {
                    return Err(StorageError::Conflict(format!(
                        "{} já existe; recarregue antes de salvar",
                        notes_path.display()
                    )));
                }
            }
        } else if let Some(expected) = expected_sha256 {
            let current = notes_path
                .exists()
                .then(|| sha256_file(&notes_path))
                .transpose()?;
            if current.as_deref() != Some(expected) {
                return Err(StorageError::Conflict(format!(
                    "{} foi alterado fora do KageKoe (ex.: Obsidian); recarregue antes de salvar",
                    notes_path.display()
                )));
            }
        }
        let sha = atomic_write_bytes(&notes_path, markdown.as_bytes())?;
        let (id, md, sha_db, now) = (
            session_id.to_string(),
            markdown.to_string(),
            sha.clone(),
            now_rfc3339(),
        );
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE sessions SET notes_md = ?2, notes_sha256 = ?3, updated_at = ?4 WHERE id = ?1",
                    params![id, md, sha_db, now],
                )?;
                Ok(())
            })
            .await?;
        Ok(sha)
    }

    async fn update_summary(
        &self,
        session_id: SessionId,
        markdown: &str,
        template_id: &str,
    ) -> Result<String, StorageError> {
        let dir = self.session_dir_of(session_id).await?;
        self.check_session_dir(&dir)?;
        // 1. Disco primeiro (anti-perda): `summary.md` atômico.
        let summary_path = dir.join(SUMMARY_FILE);
        let sha = atomic_write_bytes(&summary_path, markdown.as_bytes())?;

        // 2. Índice: linha em `summaries` + coluna `summary_md` + FTS numa única transação.
        let (id, md, sha_db, now) = (
            session_id.to_string(),
            markdown.to_string(),
            sha.clone(),
            now_rfc3339(),
        );
        let template = template_id.to_string();
        let rel = self
            .paths
            .relative_to_root(&dir)
            .to_string_lossy()
            .into_owned();
        self.db
            .write(move |c| {
                let tx = c.transaction()?;
                // FTS externo lê `summary_md` da tabela de conteúdo: UPDATE dispara o trigger.
                tx.execute(
                    "UPDATE sessions SET summary_md = ?2, summary_sha256 = ?3, updated_at = ?4 WHERE id = ?1",
                    params![id, md, sha_db, now],
                )?;
                // Histórico: sempre marca o anterior como inativo e insere o novo como ativo.
                tx.execute(
                    "UPDATE summaries SET is_active = 0 WHERE session_id = ?1",
                    params![id],
                )?;
                let summary_id = Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO summaries
                        (id, session_id, template_id, output_language, provider_used, privacy_profile,
                         source_hash, file_rel_path, is_active, created_at)
                     VALUES (?1, ?2, ?3, '', '', '', ?4, ?5, 1, ?6)",
                    params![summary_id, id, template, sha_db, rel, now],
                )?;
                tx.commit()?;
                Ok(sha_db)
            })
            .await
    }

    async fn search_fts(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, StorageError> {
        let Some(fts_query) = build_fts_query(query) else {
            return Ok(Vec::new());
        };
        let root = self.paths.root_dir.clone();
        self.db
            .read(move |c| search_sessions(c, &fts_query, limit, &root))
            .await
    }

    async fn list_sessions(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<SessionSummary>, StorageError> {
        let root = self.paths.root_dir.clone();
        self.db
            .read(move |c| {
                query_session_summaries(
                    c,
                    "ORDER BY s.started_at DESC LIMIT ?1 OFFSET ?2",
                    params![limit as i64, offset as i64],
                    &root,
                )
            })
            .await
    }

    async fn find_sessions_by_id_prefix(
        &self,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<SessionSummary>, StorageError> {
        let hex: String = prefix
            .trim()
            .chars()
            .filter(|c| *c != '-')
            .map(|c| c.to_ascii_lowercase())
            .collect();
        // Só dígitos hexadecimais: nada de curingas do `LIKE` (`%`, `_`) vindos do usuário.
        if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Ok(Vec::new());
        }
        let root = self.paths.root_dir.clone();
        self.db
            .read(move |c| {
                query_session_summaries(
                    c,
                    "WHERE replace(s.id, '-', '') LIKE ?1 ORDER BY s.started_at DESC LIMIT ?2",
                    params![format!("{hex}%"), limit as i64],
                    &root,
                )
            })
            .await
    }

    async fn replace_transcript(
        &self,
        session_id: SessionId,
        segments: &[TranscriptSegment],
    ) -> Result<ReplacedTranscript, StorageError> {
        self.replace_transcript_inner(session_id, segments, None)
            .await
    }

    async fn get_session_detail(
        &self,
        session_id: SessionId,
    ) -> Result<SessionDetail, StorageError> {
        let dir = self.session_dir_of(session_id).await?;
        let (paths, disk_dir) = (self.paths.clone(), dir.clone());
        let (files, disk) = blocking(move || {
            let files = SessionFiles::new(&paths)?;
            let disk = session_detail::read_disk(&files, &disk_dir, session_id);
            Ok((files, disk))
        })
        .await?;
        let mut warnings = disk.warnings;
        let id = session_id.to_string();
        let metadata = match disk.metadata {
            Some(metadata) => metadata,
            None => {
                if !warnings.iter().any(|w| w.file == METADATA_FILE) {
                    warnings.push(session_detail::warning(
                        METADATA_FILE,
                        "o arquivo não existe; os dados vieram do índice",
                    ));
                }
                let id = id.clone();
                self.db.read(move |c| load_indexed_metadata(c, &id)).await?
            }
        };
        let segments = match disk.segments {
            Some(segments) if metadata.status != SessionStatus::Recording => segments,
            _ => self.db.read(move |c| load_segments(c, &id)).await?,
        };
        let audio_dir = dir.clone();
        let (metadata, audio_path, warnings) = blocking(move || {
            let audio = session_detail::resolve_audio(&files, &audio_dir, &metadata, &mut warnings);
            Ok((metadata, audio, warnings))
        })
        .await?;

        Ok(SessionDetail {
            metadata,
            segments,
            notes: disk.notes,
            summary: disk.summary,
            bookmarks: disk.bookmarks,
            session_dir: dir,
            audio_path,
            warnings,
        })
    }

    async fn add_bookmark(
        &self,
        session_id: SessionId,
        timestamp_ms: u64,
        label: Option<String>,
    ) -> Result<Bookmark, StorageError> {
        let dir = self.session_dir_of(session_id).await?;
        let paths = self.paths.clone();
        blocking(move || bookmarks::add(&paths, &dir, session_id, timestamp_ms, label)).await
    }
}

/// Roda E/S de disco fora das threads do runtime async.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, StorageError> + Send + 'static,
) -> Result<T, StorageError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| StorageError::Io(std::io::Error::other(e)))?
}

/// `SessionSummary` das linhas de `sessions s` que passam por `tail` (`WHERE`/`ORDER BY`/`LIMIT`).
fn query_session_summaries(
    c: &Connection,
    tail: &str,
    params: impl rusqlite::Params,
    root: &Path,
) -> Result<Vec<SessionSummary>, StorageError> {
    let mut stmt = c.prepare(&format!(
        "SELECT s.id, s.title, s.started_at, s.ended_at, s.duration_ms, s.capture_mode, s.status, s.dir_path,
                (SELECT COUNT(*) FROM transcript_segments t WHERE t.session_id = s.id)
         FROM sessions s {tail}"
    ))?;
    let rows = stmt.query_map(params, |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, i64>(8)?,
        ))
    })?;
    rows.map(|row| {
        let (id, title, started, ended, duration, mode, status, dir, segs) = row?;
        Ok(SessionSummary {
            session_id: parse_uuid(&id)?,
            title,
            started_at: parse_ts(&started)?,
            ended_at: ended.as_deref().map(parse_ts).transpose()?,
            duration_ms: duration.max(0) as u64,
            capture_mode: mode,
            status: SessionStatus::parse(&status),
            dir_path: root.join(dir),
            segment_count: segs.max(0) as u64,
        })
    })
    .collect()
}

// ---------------------------------------------------------------------------
// Helpers de disco
// ---------------------------------------------------------------------------

pub(crate) fn read_metadata(dir: &Path) -> Result<SessionMetadataFile, StorageError> {
    Ok(serde_json::from_slice(&fs::read(dir.join(METADATA_FILE))?)?)
}

fn write_metadata(dir: &Path, meta: &SessionMetadataFile) -> Result<String, StorageError> {
    atomic_write_bytes(&dir.join(METADATA_FILE), &serde_json::to_vec_pretty(meta)?)
}

/// Garante `audio.flac` a partir de `audio.wav` e só então apaga o WAV.
/// Idempotente e seguro contra crash em qualquer ponto:
/// - só WAV → converte (temporário + rename) e verifica;
/// - WAV + FLAC (crash entre o rename e a remoção do WAV) → reverifica e apaga o WAV;
/// - FLAC que não confere com o WAV → descarta o FLAC e mantém o WAV (anti-perda).
///
/// Sem a trava da sessão, outra conversão pode apagar o WAV no meio desta. O FLAC dela é então a
/// única cópia do áudio: fica como está, e o trabalho já está feito.
fn ensure_flac(dir: &Path) -> Result<(), StorageError> {
    ensure_flac_with(dir, audio_codec::verify_flac_matches_wav)
}

type VerifyFlac = fn(&Path, &Path, audio_codec::WavFormat) -> Result<(), StorageError>;

/// `verify` confere o FLAC que já existia; só os testes o trocam.
fn ensure_flac_with(dir: &Path, verify: VerifyFlac) -> Result<(), StorageError> {
    let (wav, flac) = (dir.join(WAV_FILE), dir.join(FLAC_FILE));
    if !wav.is_file() {
        return Ok(());
    }
    match replace_wav_with_flac(&wav, &flac, verify) {
        Err(_) if !wav.is_file() && flac.is_file() => Ok(()),
        result => result,
    }
}

fn replace_wav_with_flac(wav: &Path, flac: &Path, verify: VerifyFlac) -> Result<(), StorageError> {
    if flac.is_file() {
        let format = audio_codec::read_wav_format(wav)?;
        match verify(flac, wav, format) {
            Ok(()) => return Ok(fs::remove_file(wav)?),
            // Não conferiu porque o WAV sumiu: não há com o que refazer o FLAC.
            Err(e) if !wav.is_file() => return Err(e),
            Err(_) => fs::remove_file(flac)?,
        }
    }
    audio_codec::convert_wav_to_flac(wav, flac)?;
    Ok(fs::remove_file(wav)?)
}

fn detect_audio(dir: &Path, recovered: bool) -> Result<Option<AudioFileInfo>, StorageError> {
    for (name, format) in AUDIO_CANDIDATES {
        let path = dir.join(name);
        if path.is_file() {
            let (sample_rate_hz, channels) = match *format {
                "wav" => read_wav_format(&path),
                "flac" => audio_codec::read_flac_format(&path)
                    .map_or((None, None), |(rate, ch)| (Some(rate), Some(ch))),
                _ => (None, None),
            };
            return Ok(Some(AudioFileInfo {
                filename: (*name).to_string(),
                format: (*format).to_string(),
                sample_rate_hz,
                channels,
                sha256: Some(sha256_file(&path)?),
                recovered_from_crash: recovered,
            }));
        }
    }
    Ok(None)
}

fn read_wav_format(path: &Path) -> (Option<u32>, Option<u16>) {
    use std::io::Read;
    let mut bytes = [0u8; 36];
    let read_ok = fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok();
    if !read_ok || &bytes[0..4] != b"RIFF" || &bytes[12..16] != b"fmt " {
        return (None, None);
    }
    (
        Some(u32::from_le_bytes(bytes[24..28].try_into().unwrap())),
        Some(u16::from_le_bytes([bytes[22], bytes[23]])),
    )
}

/// Pastas de sessão em `recordings/YYYY/MM/<sessão>/`.
fn session_dirs(recordings: &Path) -> Result<Vec<PathBuf>, StorageError> {
    let mut out = Vec::new();
    let subdirs = |p: &Path| -> std::io::Result<Vec<PathBuf>> {
        if !p.is_dir() {
            return Ok(Vec::new());
        }
        let mut v: Vec<PathBuf> = fs::read_dir(p)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        v.sort();
        Ok(v)
    };
    for year in subdirs(recordings)? {
        for month in subdirs(&year)? {
            out.extend(subdirs(&month)?);
        }
    }
    Ok(out)
}

fn existing_wav_duration_ms(dir: &Path) -> Option<u64> {
    let wav = dir.join("audio.wav");
    if !wav.exists() {
        return None;
    }
    let fmt = crate::audio_codec::read_wav_format(&wav).ok()?;
    (fmt.sample_rate_hz > 0)
        .then(|| fmt.frames().saturating_mul(1000) / u64::from(fmt.sample_rate_hz))
}

/// Momento aproximado do crash: última escrita no áudio (`.part` ou finalizado) ou no `metadata.json`.
fn last_activity(dir: &Path) -> Option<DateTime<Utc>> {
    AUDIO_CANDIDATES
        .iter()
        .map(|(name, _)| dir.join(name))
        .chain(
            ["audio.wav.part", "audio.opus.part"]
                .into_iter()
                .map(|n| dir.join(n)),
        )
        .chain(std::iter::once(dir.join(METADATA_FILE)))
        .filter_map(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
        .max()
        .map(DateTime::<Utc>::from)
}

fn speaker_label(seg: &TranscriptSegment) -> String {
    match (&seg.speaker_id, seg.channel) {
        (Some(id), _) if !id.trim().is_empty() => id.clone(),
        (_, AudioChannelSource::LocalMic) => "Você".to_string(),
        (_, AudioChannelSource::SystemAudio) => "Remoto".to_string(),
        (_, AudioChannelSource::Mixed) => String::new(),
    }
}

fn render_transcript_txt(meta: &SessionMetadataFile, segments: &[TranscriptSegment]) -> String {
    let title = if meta.title.trim().is_empty() {
        "Sessão"
    } else {
        meta.title.as_str()
    };
    let mut out = format!(
        "# {title} ({} UTC)\n\n",
        meta.started_at.format("%Y-%m-%d %H:%M")
    );
    for seg in segments {
        let secs = seg.start_ms / 1000;
        let label = speaker_label(seg);
        let label = meta.speakers.get(&label).cloned().unwrap_or(label);
        let prefix = format!(
            "[{:02}:{:02}:{:02}]",
            secs / 3600,
            (secs % 3600) / 60,
            secs % 60
        );
        if label.is_empty() {
            out.push_str(&format!("{prefix} {}\n", seg.text.trim()));
        } else {
            out.push_str(&format!("{prefix} {label}: {}\n", seg.text.trim()));
        }
    }
    out
}

pub(crate) fn plain_transcript_text(segments: &[TranscriptSegment]) -> String {
    segments
        .iter()
        .map(|s| s.text.trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// Helpers SQL (executados dentro do ator escritor ou do pool leitor)
// ---------------------------------------------------------------------------

pub(crate) fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(crate) fn ts(dt: &DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_ts(s: &str) -> Result<DateTime<Utc>, StorageError> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| StorageError::Database(format!("timestamp inválido `{s}`: {e}")))
}

fn parse_uuid(s: &str) -> Result<SessionId, StorageError> {
    s.parse()
        .map_err(|e| StorageError::Database(format!("UUID inválido `{s}`: {e}")))
}

pub(crate) fn upsert_session_row(
    c: &Connection,
    meta: &SessionMetadataFile,
    rel_dir: &str,
) -> Result<(), StorageError> {
    let now = now_rfc3339();
    let audio_format = meta
        .audio
        .as_ref()
        .map(|a| a.format.as_str())
        .unwrap_or("flac"); // padrão RFC 07 §6.1.2 (a coluna da migração v1 ainda tem DEFAULT 'opus')
    c.execute(
        "INSERT INTO sessions (
            id, slug, dir_path, title, started_at, ended_at, duration_ms, capture_mode, audio_format,
            audio_rel_path, audio_sha256, calendar_event_id, attendees_json, attendees_text, tags_json, tags_text,
            language_hint, privacy_profile, status, metadata_updated_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?20, ?20)
         ON CONFLICT(id) DO UPDATE SET
            slug = excluded.slug, dir_path = excluded.dir_path, title = excluded.title,
            started_at = excluded.started_at, ended_at = excluded.ended_at, duration_ms = excluded.duration_ms,
            capture_mode = excluded.capture_mode, audio_format = excluded.audio_format,
            audio_rel_path = excluded.audio_rel_path, audio_sha256 = excluded.audio_sha256,
            calendar_event_id = excluded.calendar_event_id, attendees_json = excluded.attendees_json,
            attendees_text = excluded.attendees_text, tags_json = excluded.tags_json, tags_text = excluded.tags_text,
            language_hint = excluded.language_hint, privacy_profile = excluded.privacy_profile,
            status = excluded.status, metadata_updated_at = excluded.metadata_updated_at,
            updated_at = excluded.updated_at",
        params![
            meta.session_id.to_string(),
            meta.slug,
            rel_dir,
            meta.title,
            ts(&meta.started_at),
            meta.ended_at.as_ref().map(ts),
            meta.duration_ms as i64,
            meta.capture_mode.as_str(),
            audio_format,
            meta.audio.as_ref().map(|a| a.filename.clone()),
            meta.audio.as_ref().and_then(|a| a.sha256.clone()),
            meta.calendar_event_id,
            serde_json::to_string(&meta.attendees)?,
            meta.attendees.join(" "),
            serde_json::to_string(&meta.tags)?,
            meta.tags.join(" "),
            meta.language_hint,
            meta.privacy_profile,
            meta.status.as_str(),
            now,
        ],
    )?;
    Ok(())
}

/// Outbox: agenda o job `summarize_session` na fila de pós-processamento. Chamada dentro da
/// MESMA transação que finaliza a sessão (`finalize_inner`), garantindo que o agendamento
/// sobrevive até mesmo se o app fechar antes de publicar `SessionCompleted`.
pub(crate) fn enqueue_summarize_outbox(
    c: &Connection,
    session_id: &str,
) -> Result<(), StorageError> {
    let now = Utc::now().timestamp_millis();
    let dedupe_key = format!("summarize:{session_id}");
    let payload = serde_json::json!({ "session_id": session_id });
    c.execute(
        "INSERT INTO pipeline_jobs
            (id, job_kind, session_id, dedupe_key, payload_json, status, priority,
             attempts, max_attempts, next_attempt_at_ms, created_at_ms, updated_at_ms)
         VALUES (?1, 'summarize_session', ?2, ?3, ?4, 'pending', 100, 0, 5, ?5, ?5, ?5)
         ON CONFLICT(dedupe_key) DO NOTHING",
        params![
            Uuid::new_v4().to_string(),
            session_id,
            dedupe_key,
            payload.to_string(),
            now
        ],
    )?;
    Ok(())
}

pub(crate) fn insert_segments(
    c: &Connection,
    segments: &[TranscriptSegment],
) -> Result<usize, StorageError> {
    let mut next_seq = c.prepare_cached(
        "SELECT COALESCE(MAX(seq), -1) + 1 FROM transcript_segments WHERE session_id = ?1",
    )?;
    let mut insert = c.prepare_cached(
        "INSERT INTO transcript_segments
            (session_id, seq, start_ms, end_ms, channel, speaker_id, speaker_label, text, is_final, provider, confidence, language)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?;
    for seg in segments {
        let id = seg.session_id.to_string();
        let seq: i64 = next_seq.query_row(params![id], |r| r.get(0))?;
        insert
            .execute(params![
                id,
                seq,
                seg.start_ms as i64,
                seg.end_ms as i64,
                seg.channel.as_str(),
                seg.speaker_id,
                speaker_label(seg),
                seg.text,
                seg.is_final,
                seg.provider,
                seg.confidence.map(f64::from),
                seg.language,
            ])
            .map_err(|e| match e {
                rusqlite::Error::SqliteFailure(ref f, _)
                    if f.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    StorageError::SessionNotFound(seg.session_id)
                }
                other => other.into(),
            })?;
    }
    Ok(segments.len())
}

/// Os metadados que o índice guarda, para quando o `metadata.json` está ausente ou ilegível. Os
/// nomes em `speakers` só existem no arquivo.
fn load_indexed_metadata(
    c: &Connection,
    session_id: &str,
) -> Result<SessionMetadataFile, StorageError> {
    let id = parse_uuid(session_id)?;
    let mut stmt = c.prepare(
        "SELECT slug, title, started_at, ended_at, duration_ms, capture_mode, audio_rel_path,
                audio_format, audio_sha256, calendar_event_id, attendees_json, tags_json,
                language_hint, privacy_profile, status
         FROM sessions WHERE id = ?1",
    )?;
    let mut rows = stmt.query(params![session_id])?;
    let r = rows.next()?.ok_or(StorageError::SessionNotFound(id))?;
    let status = SessionStatus::parse(&r.get::<_, String>("status")?);
    let audio = match r.get::<_, Option<String>>("audio_rel_path")? {
        Some(filename) => Some(AudioFileInfo {
            filename,
            format: r.get("audio_format")?,
            sample_rate_hz: None,
            channels: None,
            sha256: r.get("audio_sha256")?,
            recovered_from_crash: status == SessionStatus::Recovered,
        }),
        None => None,
    };
    Ok(SessionMetadataFile {
        schema_version: METADATA_SCHEMA_VERSION,
        session_id: id,
        slug: r.get("slug")?,
        title: r.get("title")?,
        started_at: parse_ts(&r.get::<_, String>("started_at")?)?,
        ended_at: r
            .get::<_, Option<String>>("ended_at")?
            .as_deref()
            .map(parse_ts)
            .transpose()?,
        duration_ms: r.get::<_, i64>("duration_ms")?.max(0) as u64,
        capture_mode: match r.get::<_, String>("capture_mode")?.as_str() {
            "MicOnly" => CaptureMode::MicOnly,
            _ => CaptureMode::MeetingDualTrack,
        },
        audio,
        calendar_event_id: r.get("calendar_event_id")?,
        attendees: serde_json::from_str(&r.get::<_, String>("attendees_json")?)?,
        tags: serde_json::from_str(&r.get::<_, String>("tags_json")?)?,
        language_hint: r.get("language_hint")?,
        speakers: BTreeMap::new(),
        privacy_profile: r.get("privacy_profile")?,
        status,
    })
}

pub(crate) fn load_segments(
    c: &Connection,
    session_id: &str,
) -> Result<Vec<TranscriptSegment>, StorageError> {
    let mut stmt = c.prepare(
        "SELECT session_id, start_ms, end_ms, channel, speaker_id, text, is_final, provider, confidence, language
         FROM transcript_segments WHERE session_id = ?1 ORDER BY start_ms, seq",
    )?;
    let rows = stmt.query_map(params![session_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, bool>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, Option<f64>>(8)?,
            r.get::<_, Option<String>>(9)?,
        ))
    })?;
    rows.map(|row| {
        let (id, start, end, channel, speaker_id, text, is_final, provider, confidence, language) =
            row?;
        Ok(TranscriptSegment {
            session_id: parse_uuid(&id)?,
            start_ms: start.max(0) as u64,
            end_ms: end.max(0) as u64,
            channel: match channel.as_str() {
                "LocalMic" => AudioChannelSource::LocalMic,
                "SystemAudio" => AudioChannelSource::SystemAudio,
                _ => AudioChannelSource::Mixed,
            },
            speaker_id,
            text,
            is_final,
            provider,
            confidence: confidence.map(|c| c as f32),
            language,
        })
    })
    .collect()
}

/// Converte texto livre em consulta FTS5 segura: cada termo vira `"termo"*` (prefixo, AND implícito).
/// Impede que operadores/aspas digitados pelo usuário gerem erro de sintaxe ou consultas inesperadas.
pub(crate) fn build_fts_query(input: &str) -> Option<String> {
    let terms: Vec<String> = input
        .split_whitespace()
        .map(|t| t.replace('"', ""))
        .filter(|t| t.chars().any(char::is_alphanumeric))
        .map(|t| format!("\"{t}\"*"))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

fn search_sessions(
    c: &Connection,
    fts_query: &str,
    limit: usize,
    root: &Path,
) -> Result<Vec<SearchHit>, StorageError> {
    // Pesos BM25 (RFC 04 §3.1.3): title > notes > summary > transcript > attendees > tags.
    let mut stmt = c.prepare_cached(
        "SELECT s.id, s.title, s.started_at, s.dir_path,
                bm25(sessions_fts, 10.0, 6.0, 4.0, 2.0, 1.5, 1.0) AS rank,
                snippet(sessions_fts, -1, '[', ']', '…', 12)
         FROM sessions_fts JOIN sessions s ON s.rowid = sessions_fts.rowid
         WHERE sessions_fts MATCH ?1
         ORDER BY rank LIMIT ?2",
    )?;
    let mut seg_stmt = c.prepare_cached(
        "SELECT ts.start_ms FROM transcript_fts JOIN transcript_segments ts ON ts.id = transcript_fts.rowid
         WHERE transcript_fts MATCH ?1 AND ts.session_id = ?2
         ORDER BY bm25(transcript_fts) LIMIT 1",
    )?;
    let rows = stmt.query_map(params![fts_query, limit as i64], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, f64>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;
    let mut hits = Vec::new();
    for row in rows {
        let (id, title, started, dir, rank, snippet) = row?;
        let matched_start_ms: Option<i64> = seg_stmt
            .query_row(params![fts_query, id], |r| r.get(0))
            .optional()?;
        hits.push(SearchHit {
            session_id: parse_uuid(&id)?,
            title,
            started_at: parse_ts(&started)?,
            dir_path: root.join(dir),
            score: -rank,
            snippet,
            matched_start_ms: matched_start_ms.map(|v| v.max(0) as u64),
        });
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::RuntimeMode;
    use crate::recovery::test_support::{ogg_page, truncated_wav};
    use chrono::TimeZone;
    use uuid::Uuid;

    fn store(root: &Path) -> SqliteSessionStore {
        SqliteSessionStore::open(WorkspacePaths::from_root(
            RuntimeMode::Portable,
            root.to_path_buf(),
        ))
        .unwrap()
        .with_active_part_grace(Duration::ZERO)
    }

    fn seg(
        id: SessionId,
        start_ms: u64,
        channel: AudioChannelSource,
        text: &str,
        is_final: bool,
    ) -> TranscriptSegment {
        TranscriptSegment {
            session_id: id,
            start_ms,
            end_ms: start_ms + 2_000,
            channel,
            speaker_id: None,
            text: text.into(),
            is_final,
            provider: "test".into(),
            confidence: Some(0.9),
            language: None,
        }
    }

    /// Como [`seg`], com o idioma do segmento.
    fn seg_in(
        id: SessionId,
        start_ms: u64,
        channel: AudioChannelSource,
        text: &str,
        language: Option<&str>,
    ) -> TranscriptSegment {
        TranscriptSegment {
            language: language.map(str::to_string),
            ..seg(id, start_ms, channel, text, true)
        }
    }

    /// Simula a perda do índice: leva `recordings/` para uma raiz nova, sem `_system/`.
    ///
    /// Apagar o `index.sqlite*` no lugar e reabrir logo depois falhou no `open` com "disk I/O
    /// error" em 15 de 6.400 rodadas de um teste de estresse (16 threads). Esperando 300 ms antes
    /// de apagar, 0 de 1.600; com a raiz nova, 0 de 4.800. Causa provável, não provada: a corrida
    /// com o ator escritor do `Database` largado, que fecha a conexão antiga em outro thread.
    fn move_to_root_without_index(old: &Path) -> tempfile::TempDir {
        let new = tempfile::tempdir().unwrap();
        fs::rename(old.join("recordings"), new.path().join("recordings")).unwrap();
        new
    }

    /// Os segmentos de uma sessão como estão no índice.
    async fn indexed_segments(store: &SqliteSessionStore, id: SessionId) -> Vec<TranscriptSegment> {
        let id_text = id.to_string();
        store
            .database()
            .read(move |c| load_segments(c, &id_text))
            .await
            .unwrap()
    }

    fn languages_of(segments: &[TranscriptSegment]) -> Vec<Option<&str>> {
        segments.iter().map(|s| s.language.as_deref()).collect()
    }

    #[tokio::test]
    async fn segment_language_goes_to_index_and_transcript_json_but_not_to_txt() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = Uuid::new_v4();
        let started = Utc.with_ymd_and_hms(2026, 12, 16, 10, 0, 0).unwrap();
        store
            .create_session(id, CaptureMode::MeetingDualTrack, started, &meta("Idiomas"))
            .await
            .unwrap();
        store
            .append_segments(&[
                seg_in(
                    id,
                    1_000,
                    AudioChannelSource::LocalMic,
                    "Bom dia a todos.",
                    Some("pt-BR"),
                ),
                seg_in(
                    id,
                    3_000,
                    AudioChannelSource::SystemAudio,
                    "Good morning.",
                    Some("en-US"),
                ),
                seg_in(
                    id,
                    5_000,
                    AudioChannelSource::SystemAudio,
                    "sem idioma",
                    None,
                ),
            ])
            .await
            .unwrap();

        // Índice: a leitura devolve o idioma gravado.
        let indexed = indexed_segments(&store, id).await;
        assert_eq!(
            languages_of(&indexed),
            vec![Some("pt-BR"), Some("en-US"), None]
        );

        let done = store
            .finalize_session(id, started + chrono::Duration::minutes(1))
            .await
            .unwrap();

        // `transcript.json`: o idioma vai em cada segmento, e o `None` fica de fora.
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&done.transcript_json_path).unwrap()).unwrap();
        let segs = raw["segments"].as_array().unwrap();
        assert_eq!(segs[0]["language"], "pt-BR");
        assert_eq!(segs[1]["language"], "en-US");
        assert!(segs[2].get("language").is_none(), "{}", segs[2]);
        let tjson: TranscriptFile = serde_json::from_value(raw).unwrap();
        assert_eq!(
            languages_of(&tjson.segments),
            vec![Some("pt-BR"), Some("en-US"), None]
        );

        // `transcript.txt` igual ao de antes: o idioma não aparece no texto.
        let txt = std::fs::read_to_string(&done.transcript_txt_path).unwrap();
        assert_eq!(
            txt,
            "# Idiomas (2026-12-16 10:00 UTC)\n\n\
             [00:00:01] Você: Bom dia a todos.\n\
             [00:00:03] Remoto: Good morning.\n\
             [00:00:05] Remoto: sem idioma\n"
        );
        assert!(!txt.contains("pt-BR") && !txt.contains("en-US"));
    }

    #[tokio::test]
    async fn rebuilt_index_keeps_the_segment_language() {
        let root = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let started = Utc.with_ymd_and_hms(2026, 12, 16, 11, 0, 0).unwrap();
        {
            let store = store(root.path());
            store
                .create_session(id, CaptureMode::MeetingDualTrack, started, &meta("Rebuild"))
                .await
                .unwrap();
            store
                .append_segments(&[
                    seg_in(
                        id,
                        1_000,
                        AudioChannelSource::LocalMic,
                        "olá",
                        Some("pt-BR"),
                    ),
                    seg_in(
                        id,
                        2_000,
                        AudioChannelSource::SystemAudio,
                        "hello",
                        Some("en-US"),
                    ),
                ])
                .await
                .unwrap();
            store
                .finalize_session(id, started + chrono::Duration::minutes(1))
                .await
                .unwrap();
        }
        let root = move_to_root_without_index(root.path());

        let store = store(root.path());
        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.orphaned_sessions_reindexed, 1);
        assert_eq!(
            languages_of(&indexed_segments(&store, id).await),
            vec![Some("pt-BR"), Some("en-US")]
        );
    }

    #[tokio::test]
    async fn old_transcript_json_without_language_is_reindexed_with_null_language() {
        let root = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let started = Utc.with_ymd_and_hms(2026, 11, 1, 9, 0, 0).unwrap();
        let dir = {
            let store = store(root.path());
            store
                .create_session(id, CaptureMode::MicOnly, started, &meta("Antiga"))
                .await
                .unwrap();
            store
                .finalize_session(id, started + chrono::Duration::minutes(1))
                .await
                .unwrap()
                .session_dir
        };
        // `transcript.json` escrito antes da T29: segmentos sem o campo `language`.
        let old = format!(
            r#"{{
  "schema_version": 1,
  "session_id": "{id}",
  "speakers": {{}},
  "segments": [
    {{
      "session_id": "{id}",
      "start_ms": 2000,
      "end_ms": 4000,
      "channel": "LocalMic",
      "speaker_id": null,
      "text": "transcrição de antes do idioma",
      "is_final": true,
      "provider": "apple_speech",
      "confidence": null
    }}
  ]
}}"#
        );
        std::fs::write(dir.join("transcript.json"), old).unwrap();
        let root = move_to_root_without_index(root.path());

        let store = store(root.path());
        store.recover_on_startup().await.unwrap();
        let indexed = indexed_segments(&store, id).await;
        assert_eq!(indexed.len(), 1, "o JSON antigo continua sendo lido");
        assert_eq!(indexed[0].text, "transcrição de antes do idioma");
        assert_eq!(indexed[0].language, None);
        assert_eq!(store.search_fts("transcricao", 10).await.unwrap().len(), 1);
    }

    /// Sessão encerrada com um transcript de dois segmentos (`antigos`).
    async fn finalized_session(
        store: &SqliteSessionStore,
        id: SessionId,
        antigos: [&str; 2],
    ) -> PathBuf {
        let started = Utc.with_ymd_and_hms(2026, 12, 16, 15, 0, 0).unwrap();
        store
            .create_session(
                id,
                CaptureMode::MeetingDualTrack,
                started,
                &meta("Retranscrever"),
            )
            .await
            .unwrap();
        store
            .append_segments(&[
                seg(id, 1_000, AudioChannelSource::LocalMic, antigos[0], true),
                seg(id, 4_000, AudioChannelSource::SystemAudio, antigos[1], true),
            ])
            .await
            .unwrap();
        store
            .finalize_session(id, started + chrono::Duration::minutes(5))
            .await
            .unwrap()
            .session_dir
    }

    /// Tudo o que `replace_transcript` pode mudar: os três arquivos e o índice (textos dos
    /// segmentos, `transcript_text` e as linhas dos dois FTS).
    #[derive(Debug, PartialEq)]
    struct TranscriptState {
        json: Option<Vec<u8>>,
        txt: Option<Vec<u8>>,
        prev: Option<Vec<u8>>,
        segments: Vec<String>,
        transcript_text: String,
        transcript_fts_rows: i64,
    }

    async fn transcript_state(
        store: &SqliteSessionStore,
        dir: &Path,
        id: SessionId,
    ) -> TranscriptState {
        let id_text = id.to_string();
        let (transcript_text, transcript_fts_rows) = store
            .database()
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT transcript_text,
                            (SELECT COUNT(*) FROM transcript_fts WHERE session_id = ?1)
                     FROM sessions WHERE id = ?1",
                    params![id_text],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                )?)
            })
            .await
            .unwrap();
        TranscriptState {
            json: fs::read(dir.join(TRANSCRIPT_JSON)).ok(),
            txt: fs::read(dir.join(TRANSCRIPT_TXT)).ok(),
            prev: fs::read(dir.join(TRANSCRIPT_PREV_JSON)).ok(),
            segments: indexed_segments(store, id)
                .await
                .into_iter()
                .map(|s| s.text)
                .collect(),
            transcript_text,
            transcript_fts_rows,
        }
    }

    fn temp_files_in(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(TEMP_MARKER))
            .collect()
    }

    #[tokio::test]
    async fn replace_transcript_swaps_index_files_and_search() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = Uuid::new_v4();
        let dir = finalized_session(
            &store,
            id,
            ["Revisamos o conversor antigo.", "Orçamento aprovado."],
        )
        .await;
        let old_json = fs::read(dir.join(TRANSCRIPT_JSON)).unwrap();
        assert_eq!(store.search_fts("conversor", 10).await.unwrap().len(), 1);

        let novos = [
            seg_in(
                id,
                9_000,
                AudioChannelSource::SystemAudio,
                "Cronograma do trimestre.",
                Some("en-US"),
            ),
            seg_in(
                id,
                2_000,
                AudioChannelSource::LocalMic,
                "Orçamento revisado.",
                Some("pt-BR"),
            ),
            seg(id, 3_000, AudioChannelSource::LocalMic, "parcial", false),
        ];
        let out = store.replace_transcript(id, &novos).await.unwrap();

        assert_eq!(out.segment_count, 2, "o segmento não final fica de fora");
        assert_eq!(out.session_dir, dir);
        assert_eq!(
            out.previous_transcript_path.as_deref(),
            Some(dir.join(TRANSCRIPT_PREV_JSON).as_path())
        );
        assert_eq!(fs::read(dir.join(TRANSCRIPT_PREV_JSON)).unwrap(), old_json);

        // Disco: em ordem de tempo, com o idioma no JSON e sem ele no TXT.
        let txt = fs::read_to_string(&out.transcript_txt_path).unwrap();
        assert_eq!(
            txt,
            "# Retranscrever (2026-12-16 15:00 UTC)\n\n\
             [00:00:02] Você: Orçamento revisado.\n\
             [00:00:09] Remoto: Cronograma do trimestre.\n"
        );
        let tjson: TranscriptFile =
            serde_json::from_slice(&fs::read(&out.transcript_json_path).unwrap()).unwrap();
        assert_eq!(
            languages_of(&tjson.segments),
            vec![Some("pt-BR"), Some("en-US")]
        );

        // Índice: segmentos, contagem e as duas buscas (sessão e segmento).
        let state = transcript_state(&store, &dir, id).await;
        assert_eq!(
            state.segments,
            ["Orçamento revisado.", "Cronograma do trimestre."]
        );
        assert_eq!(state.transcript_fts_rows, 2);
        assert_eq!(
            store.list_sessions(10, 0).await.unwrap()[0].segment_count,
            2
        );
        let hits = store.search_fts("cronograma", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].matched_start_ms, Some(9_000));
        let hits = store.search_fts("orcamento", 10).await.unwrap();
        assert_eq!(hits[0].matched_start_ms, Some(2_000), "o segmento novo");
        assert!(
            store.search_fts("conversor", 10).await.unwrap().is_empty(),
            "termo que só existia no transcript antigo"
        );

        // A sessão continua encerrada, e não sobra temporário.
        assert_eq!(
            read_metadata(&dir).unwrap().status,
            SessionStatus::Completed
        );
        assert!(temp_files_in(&dir).is_empty());
    }

    #[tokio::test]
    async fn replace_transcript_keeps_only_the_last_previous_transcript() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = Uuid::new_v4();
        let dir = finalized_session(&store, id, ["versão um", "ainda um"]).await;

        store
            .replace_transcript(
                id,
                &[seg(
                    id,
                    1_000,
                    AudioChannelSource::LocalMic,
                    "versão dois",
                    true,
                )],
            )
            .await
            .unwrap();
        let second_json = fs::read(dir.join(TRANSCRIPT_JSON)).unwrap();
        store
            .replace_transcript(
                id,
                &[seg(
                    id,
                    1_000,
                    AudioChannelSource::LocalMic,
                    "versão três",
                    true,
                )],
            )
            .await
            .unwrap();

        assert_eq!(
            fs::read(dir.join(TRANSCRIPT_PREV_JSON)).unwrap(),
            second_json
        );
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("transcript"))
            .collect();
        assert_eq!(names.len(), 3, "só um anterior: {names:?}");

        // Transcript vazio também é um transcript (retranscrição sem fala).
        store.replace_transcript(id, &[]).await.unwrap();
        assert!(indexed_segments(&store, id).await.is_empty());
        assert!(store.search_fts("tres", 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn replace_transcript_failure_at_any_step_keeps_the_old_transcript() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = Uuid::new_v4();
        let dir = finalized_session(&store, id, ["pauta antiga", "decisão antiga"]).await;
        // Um `transcript.prev.json` já existente também precisa sobreviver à falha.
        store
            .replace_transcript(
                id,
                &[seg(
                    id,
                    1_000,
                    AudioChannelSource::LocalMic,
                    "vigente atual",
                    true,
                )],
            )
            .await
            .unwrap();
        let before = transcript_state(&store, &dir, id).await;
        assert!(before.prev.is_some());

        for step in [
            ReplaceStep::PrevSaved,
            ReplaceStep::JsonWritten,
            ReplaceStep::FilesWritten,
            ReplaceStep::IndexWritten,
        ] {
            let novos = [seg(
                id,
                7_000,
                AudioChannelSource::SystemAudio,
                "substituto rejeitado",
                true,
            )];
            let err = store
                .replace_transcript_inner(id, &novos, Some(step))
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("falha injetada"),
                "{step:?}: {err}"
            );

            assert_eq!(
                transcript_state(&store, &dir, id).await,
                before,
                "{step:?}: o transcript antigo mudou"
            );
            assert_eq!(store.search_fts("vigente", 10).await.unwrap().len(), 1);
            assert!(store.search_fts("substituto", 10).await.unwrap().is_empty());
            assert!(temp_files_in(&dir).is_empty(), "{step:?}");
        }
    }

    #[tokio::test]
    async fn replace_transcript_refuses_active_unknown_or_foreign_sessions() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());

        let unknown = Uuid::new_v4();
        assert!(matches!(
            store.replace_transcript(unknown, &[]).await,
            Err(StorageError::SessionNotFound(id)) if id == unknown
        ));

        // Ainda gravando (sem `finalize_session`).
        let recording = Uuid::new_v4();
        let started = Utc.with_ymd_and_hms(2026, 12, 16, 16, 0, 0).unwrap();
        store
            .create_session(recording, CaptureMode::MicOnly, started, &meta("Ao vivo"))
            .await
            .unwrap();
        let err = store.replace_transcript(recording, &[]).await.unwrap_err();
        assert!(
            matches!(&err, StorageError::Conflict(m) if m.contains("gravação")),
            "{err}"
        );

        // Encerrada no índice, mas com um `.part` sendo escrito na pasta.
        let id = Uuid::new_v4();
        let dir = finalized_session(&store, id, ["um", "dois"]).await;
        let before = transcript_state(&store, &dir, id).await;
        fs::write(dir.join("audio.wav.part"), b"RIFF").unwrap();
        let err = store.replace_transcript(id, &[]).await.unwrap_err();
        assert!(
            matches!(&err, StorageError::Conflict(m) if m.contains("audio.wav.part")),
            "{err}"
        );
        fs::remove_file(dir.join("audio.wav.part")).unwrap();

        // Segmento de outra sessão.
        let alheio = seg(Uuid::new_v4(), 0, AudioChannelSource::LocalMic, "x", true);
        let err = store.replace_transcript(id, &[alheio]).await.unwrap_err();
        assert!(matches!(err, StorageError::Conflict(_)), "{err}");

        assert_eq!(transcript_state(&store, &dir, id).await, before);
    }

    #[tokio::test]
    async fn finds_sessions_by_id_prefix() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let started = Utc.with_ymd_and_hms(2026, 12, 16, 17, 0, 0).unwrap();
        let a: SessionId = "abcdef01-2345-4678-9abc-000000000001".parse().unwrap();
        let b: SessionId = "abcdef01-2345-4678-9abc-000000000002".parse().unwrap();
        let c: SessionId = "12345678-0000-4000-8000-000000000000".parse().unwrap();
        for (i, id) in [a, b, c].into_iter().enumerate() {
            store
                .create_session(
                    id,
                    CaptureMode::MicOnly,
                    started + chrono::Duration::minutes(i as i64),
                    &meta("Prefixo"),
                )
                .await
                .unwrap();
        }
        let found = |prefix: &'static str| {
            let store = store.clone();
            async move {
                store
                    .find_sessions_by_id_prefix(prefix, 10)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|s| s.session_id)
                    .collect::<Vec<_>>()
            }
        };

        assert_eq!(
            found("abcdef01").await,
            [b, a],
            "ambíguo, mais recente antes"
        );
        assert_eq!(found("ABCDEF01-2345-4678-9abc-0000000000").await, [b, a]);
        assert_eq!(found("abcdef0123454678").await, [b, a], "sem hífens");
        assert_eq!(found("abcdef01-2345-4678-9abc-000000000001").await, [a]);
        assert_eq!(found(" 1234 ").await, [c]);
        assert!(found("ffff").await.is_empty());
        for bad in ["", "-", "%", "abc_", "12345678%", "zz"] {
            assert!(found(bad).await.is_empty(), "{bad:?}");
        }
        let limited = store
            .find_sessions_by_id_prefix("abcdef01", 1)
            .await
            .unwrap();
        assert_eq!(limited.len(), 1);
    }

    fn meta(title: &str) -> SessionMetadata {
        SessionMetadata {
            title: Some(title.into()),
            attendees: vec!["Ana Silva".into()],
            tags: vec!["arquitetura".into()],
            language_hint: Some("pt-BR".into()),
            ..SessionMetadata::default()
        }
    }

    #[tokio::test]
    async fn full_session_lifecycle_writes_disk_contract_and_index() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = Uuid::new_v4();
        let started = Utc.with_ymd_and_hms(2026, 12, 5, 14, 0, 0).unwrap();

        let dir = store
            .create_session(
                id,
                CaptureMode::MeetingDualTrack,
                started,
                &meta("Revisão Arquitetura"),
            )
            .await
            .unwrap();
        assert!(dir.ends_with("recordings/2026/12/2026-12-05_14-00_revis-o-arquitetura"));
        assert_eq!(
            read_metadata(&dir).unwrap().status,
            SessionStatus::Recording
        );

        let written = store
            .append_segments(&[
                seg(
                    id,
                    4_000,
                    AudioChannelSource::LocalMic,
                    "Vamos revisar o conversor Typst.",
                    true,
                ),
                seg(
                    id,
                    9_000,
                    AudioChannelSource::SystemAudio,
                    "parcial que não deve persistir",
                    false,
                ),
                seg(
                    id,
                    12_000,
                    AudioChannelSource::SystemAudio,
                    "Precisamos embarcar as fontes.",
                    true,
                ),
            ])
            .await
            .unwrap();
        assert_eq!(written, 2);

        std::fs::write(dir.join("audio.opus"), ogg_page(0, b"OpusHead")).unwrap();
        let done = store
            .finalize_session(id, started + chrono::Duration::minutes(42))
            .await
            .unwrap();

        assert_eq!(done.segment_count, 2);
        assert_eq!(done.audio_path, Some(dir.join("audio.opus")));
        let txt = std::fs::read_to_string(&done.transcript_txt_path).unwrap();
        assert!(txt.starts_with("# Revisão Arquitetura (2026-12-05 14:00 UTC)"));
        assert!(txt.contains("[00:00:04] Você: Vamos revisar o conversor Typst."));
        assert!(txt.contains("[00:00:12] Remoto: Precisamos embarcar as fontes."));

        let tjson: TranscriptFile =
            serde_json::from_slice(&std::fs::read(&done.transcript_json_path).unwrap()).unwrap();
        assert_eq!(tjson.segments.len(), 2);

        let m = read_metadata(&dir).unwrap();
        assert_eq!(m.status, SessionStatus::Completed);
        assert_eq!(m.duration_ms, 42 * 60 * 1000);
        assert_eq!(m.audio.as_ref().unwrap().format, "opus");
        assert!(m.audio.as_ref().unwrap().sha256.is_some());

        let list = store.list_sessions(10, 0).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].segment_count, 2);
        assert_eq!(list[0].status, SessionStatus::Completed);
    }

    #[tokio::test]
    async fn search_ignores_accents_and_points_to_segment() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let started = Utc.with_ymd_and_hms(2026, 12, 5, 9, 0, 0).unwrap();

        store
            .create_session(
                id,
                CaptureMode::MeetingDualTrack,
                started,
                &meta("Planejamento"),
            )
            .await
            .unwrap();
        store
            .create_session(other, CaptureMode::MicOnly, started, &meta("Outra coisa"))
            .await
            .unwrap();
        store
            .append_segments(&[
                seg(
                    id,
                    1_000,
                    AudioChannelSource::LocalMic,
                    "abertura da reunião",
                    true,
                ),
                seg(
                    id,
                    65_000,
                    AudioChannelSource::SystemAudio,
                    "A decisão sobre a migração foi tomada.",
                    true,
                ),
            ])
            .await
            .unwrap();
        store
            .finalize_session(id, started + chrono::Duration::minutes(5))
            .await
            .unwrap();

        let hits = store.search_fts("decisao migracao", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session_id, id);
        assert_eq!(hits[0].matched_start_ms, Some(65_000));
        assert!(
            hits[0].snippet.contains('['),
            "snippet deve destacar o termo: {}",
            hits[0].snippet
        );

        // Prefixo, título e participantes também são pesquisáveis; sintaxe FTS do usuário é neutralizada.
        assert_eq!(store.search_fts("planej", 10).await.unwrap().len(), 1);
        assert_eq!(store.search_fts("ana", 10).await.unwrap().len(), 2);
        assert!(store
            .search_fts("\"(* OR NEAR", 10)
            .await
            .unwrap()
            .is_empty());
        assert!(store.search_fts("   ", 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn notes_detect_external_edits() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = Uuid::new_v4();
        let dir = store
            .create_session(id, CaptureMode::MicOnly, Utc::now(), &meta("Notas"))
            .await
            .unwrap();

        let sha1 = store
            .save_manual_notes(id, "# Pauta\n- item", None)
            .await
            .unwrap();
        let sha2 = store
            .save_manual_notes(id, "# Pauta\n- item\n- outro", Some(&sha1))
            .await
            .unwrap();

        std::fs::write(dir.join("notes.md"), "editado no Obsidian").unwrap();
        let conflict = store
            .save_manual_notes(id, "sobrescrever", Some(&sha2))
            .await;
        assert!(matches!(conflict, Err(StorageError::Conflict(_))));
        assert_eq!(
            std::fs::read_to_string(dir.join("notes.md")).unwrap(),
            "editado no Obsidian"
        );

        assert_eq!(store.search_fts("pauta", 10).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn segments_for_unknown_session_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let ghost = Uuid::new_v4();
        let result = store
            .append_segments(&[seg(ghost, 0, AudioChannelSource::Mixed, "oi", true)])
            .await;
        assert!(matches!(result, Err(StorageError::SessionNotFound(id)) if id == ghost));
    }

    #[tokio::test]
    async fn recovers_crashed_recording_and_repairs_audio() {
        let root = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let started = Utc.with_ymd_and_hms(2026, 12, 5, 10, 0, 0).unwrap();
        let dir = {
            let store = store(root.path());
            let dir = store
                .create_session(id, CaptureMode::MeetingDualTrack, started, &meta("Crash"))
                .await
                .unwrap();
            store
                .append_segments(&[seg(
                    id,
                    3_000,
                    AudioChannelSource::LocalMic,
                    "antes do crash",
                    true,
                )])
                .await
                .unwrap();
            dir
        };
        // Estado deixado por um SIGKILL: .part com cabeçalho zerado + temporário órfão.
        std::fs::write(dir.join("audio.wav.part"), truncated_wav(16_000, 1, 32_001)).unwrap();
        std::fs::write(dir.join(".metadata.json.tmp.999.abcd1234"), b"lixo").unwrap();

        let store = store(root.path());
        let report = store.recover_on_startup().await.unwrap();

        assert_eq!(report.temp_files_cleaned, 1);
        assert_eq!(report.audio_headers_repaired, 1);
        assert_eq!(report.interrupted_sessions_recovered, 1);
        assert!(report.unrecoverable_parts.is_empty());
        assert!(!dir.join("audio.wav.part").exists());
        // Reparo → audio.wav → conversão verificada para FLAC (o WAV só some depois de conferir).
        assert!(!dir.join("audio.wav").exists());
        assert!(dir.join("audio.flac").exists());

        let m = read_metadata(&dir).unwrap();
        assert_eq!(m.status, SessionStatus::Recovered);
        // `truncated_wav(16_000, 1, 32_001)` tem 32.000 bytes íntegros (= 16.000 frames a 16 kHz
        // = 1.000 ms): não pode usar o horário de `doctor` (dias depois de `started`).
        assert_eq!(m.duration_ms, 1_000);
        let audio = m.audio.unwrap();
        assert!(audio.recovered_from_crash);
        assert_eq!(audio.format, "flac");
        assert_eq!(audio.sample_rate_hz, Some(16_000));
        assert_eq!(audio.channels, Some(1));
        assert!(std::fs::read_to_string(dir.join("transcript.txt"))
            .unwrap()
            .contains("antes do crash"));

        // Idempotente: uma segunda execução não encontra mais nada a fazer.
        let again = store.recover_on_startup().await.unwrap();
        assert_eq!(
            again.audio_headers_repaired
                + again.interrupted_sessions_recovered
                + again.temp_files_cleaned,
            0
        );
    }

    #[tokio::test]
    async fn active_part_files_are_left_untouched() {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(WorkspacePaths::from_root(
            RuntimeMode::Portable,
            root.path().into(),
        ))
        .unwrap()
        .with_active_part_grace(Duration::from_secs(3600));
        let id = Uuid::new_v4();
        let dir = store
            .create_session(id, CaptureMode::MicOnly, Utc::now(), &meta("Ao vivo"))
            .await
            .unwrap();
        std::fs::write(dir.join("audio.wav.part"), truncated_wav(16_000, 1, 100)).unwrap();

        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(
            report.skipped_active_parts,
            vec![dir.join("audio.wav.part")]
        );
        assert_eq!(report.interrupted_sessions_recovered, 0);
        assert_eq!(
            read_metadata(&dir).unwrap().status,
            SessionStatus::Recording
        );
    }

    #[tokio::test]
    async fn rebuilds_index_from_disk_when_database_is_lost() {
        let root = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let started = Utc.with_ymd_and_hms(2026, 11, 30, 16, 45, 0).unwrap();
        {
            let store = store(root.path());
            store
                .create_session(id, CaptureMode::MeetingDualTrack, started, &meta("Retro"))
                .await
                .unwrap();
            store
                .append_segments(&[seg(
                    id,
                    2_000,
                    AudioChannelSource::SystemAudio,
                    "lições aprendidas",
                    true,
                )])
                .await
                .unwrap();
            let done = store
                .finalize_session(id, started + chrono::Duration::minutes(30))
                .await
                .unwrap();
            // Notas editadas no Obsidian e um resumo gerado: devem voltar ao índice reconstruído.
            std::fs::write(
                done.session_dir.join("notes.md"),
                "Pauta: orçamento trimestral",
            )
            .unwrap();
            std::fs::write(
                done.session_dir.join("summary.md"),
                "Decisão: contratar auditoria",
            )
            .unwrap();
        }
        let root = move_to_root_without_index(root.path());

        let store = store(root.path());
        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.orphaned_sessions_reindexed, 1);

        let hits = store.search_fts("licoes", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].matched_start_ms, Some(2_000));
        assert_eq!(store.stats().await.unwrap().segments, 1);
        assert_eq!(
            store.search_fts("orcamento", 10).await.unwrap().len(),
            1,
            "notes.md reindexado"
        );
        assert_eq!(
            store.search_fts("auditoria", 10).await.unwrap().len(),
            1,
            "summary.md reindexado"
        );
    }

    async fn session_with_wav(root: &Path, store: &SqliteSessionStore) -> (SessionId, PathBuf) {
        let id = Uuid::new_v4();
        let dir = store
            .create_session(
                id,
                CaptureMode::MeetingDualTrack,
                Utc::now(),
                &meta("Áudio"),
            )
            .await
            .unwrap();
        assert!(dir.starts_with(root));
        crate::audio_codec::tests::sine_wav(&dir.join("audio.wav"), 48_000, 2, 48_000);
        (id, dir)
    }

    #[tokio::test]
    async fn finalize_converts_wav_to_verified_flac() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, dir) = session_with_wav(root.path(), &store).await;

        let done = store.finalize_session(id, Utc::now()).await.unwrap();

        assert_eq!(done.audio_conversion_error, None);
        assert_eq!(done.audio_path, Some(dir.join("audio.flac")));
        assert!(!dir.join("audio.wav").exists());
        let audio = read_metadata(&dir).unwrap().audio.unwrap();
        assert_eq!(
            (audio.format.as_str(), audio.sample_rate_hz, audio.channels),
            ("flac", Some(48_000), Some(2))
        );
        assert!(audio.sha256.is_some());
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(TEMP_MARKER))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[tokio::test]
    async fn crash_between_flac_rename_and_wav_delete_is_completed_safely() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, dir) = session_with_wav(root.path(), &store).await;
        // Estado de um crash depois do rename do FLAC e antes de apagar o WAV.
        crate::audio_codec::convert_wav_to_flac(&dir.join("audio.wav"), &dir.join("audio.flac"))
            .unwrap();

        store.finalize_session(id, Utc::now()).await.unwrap();
        assert!(!dir.join("audio.wav").exists());
        assert!(dir.join("audio.flac").exists());
    }

    /// Outra conversão apaga o WAV depois de esta ler o formato dele e antes de comparar os dois.
    #[test]
    fn a_flac_is_kept_when_the_wav_disappears_during_its_verification() {
        let root = tempfile::tempdir().unwrap();
        let (wav, flac) = (
            root.path().join("audio.wav"),
            root.path().join("audio.flac"),
        );
        crate::audio_codec::tests::sine_wav(&wav, 16_000, 1, 2_000);
        crate::audio_codec::convert_wav_to_flac(&wav, &flac).unwrap();
        let before = std::fs::read(&flac).unwrap();

        ensure_flac_with(root.path(), |flac, wav, format| {
            std::fs::remove_file(wav).unwrap();
            crate::audio_codec::verify_flac_matches_wav(flac, wav, format)
        })
        .unwrap();
        assert!(!wav.exists());
        assert_eq!(std::fs::read(&flac).unwrap(), before);
    }

    /// Conversões simultâneas da mesma pasta, sem trava nenhuma: o áudio nunca some.
    #[test]
    fn simultaneous_conversions_never_delete_the_last_copy_of_the_audio() {
        let root = tempfile::tempdir().unwrap();
        let wav = root.path().join("original.wav");
        crate::audio_codec::tests::sine_wav(&wav, 16_000, 1, 2_000);
        let flac = root.path().join("original.flac");
        crate::audio_codec::convert_wav_to_flac(&wav, &flac).unwrap();
        for round in 0..300 {
            let dir = root.path().join(format!("{round}"));
            std::fs::create_dir(&dir).unwrap();
            std::fs::copy(&wav, dir.join("audio.wav")).unwrap();
            std::fs::copy(&flac, dir.join("audio.flac")).unwrap();
            let start = std::sync::Barrier::new(4);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        start.wait();
                        ensure_flac(&dir).unwrap();
                    });
                }
            });
            assert!(!dir.join("audio.wav").exists());
            let format = crate::audio_codec::read_wav_format(&wav).unwrap();
            crate::audio_codec::verify_flac_matches_wav(&dir.join("audio.flac"), &wav, format)
                .unwrap();
        }
    }

    #[tokio::test]
    async fn mismatched_flac_is_discarded_and_rebuilt_from_wav() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, dir) = session_with_wav(root.path(), &store).await;
        // Um FLAC de OUTRO áudio ao lado do WAV: nunca pode causar a remoção do WAV correto.
        let other = root.path().join("other.wav");
        crate::audio_codec::tests::sine_wav(&other, 16_000, 1, 4_000);
        crate::audio_codec::convert_wav_to_flac(&other, &dir.join("audio.flac")).unwrap();

        store.finalize_session(id, Utc::now()).await.unwrap();
        let audio = read_metadata(&dir).unwrap().audio.unwrap();
        assert_eq!(
            (audio.sample_rate_hz, audio.channels),
            (Some(48_000), Some(2)),
            "FLAC refeito a partir do WAV certo"
        );
        assert!(!dir.join("audio.wav").exists());
    }

    #[tokio::test]
    async fn wav_final_format_keeps_the_recording_untouched() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path()).with_final_audio_format(FinalAudioFormat::Wav);
        let (id, dir) = session_with_wav(root.path(), &store).await;

        let done = store.finalize_session(id, Utc::now()).await.unwrap();
        assert_eq!(done.audio_path, Some(dir.join("audio.wav")));
        assert!(!dir.join("audio.flac").exists());
    }

    #[tokio::test]
    async fn session_without_audio_is_indexed_as_flac_by_default() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = Uuid::new_v4();
        store
            .create_session(id, CaptureMode::MicOnly, Utc::now(), &meta("Sem áudio"))
            .await
            .unwrap();
        let format: String = store
            .database()
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT audio_format FROM sessions WHERE id = ?1",
                    params![id.to_string()],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(format, "flac");
    }

    #[test]
    fn fts_query_builder_neutralizes_syntax() {
        assert_eq!(
            build_fts_query("revisão arquitetura").unwrap(),
            "\"revisão\"* \"arquitetura\"*"
        );
        assert_eq!(build_fts_query("a\"b OR").unwrap(), "\"ab\"* \"OR\"*");
        assert!(build_fts_query("* ( )").is_none());
    }

    // --- T06: outbox, summaries, re-gradação de jobs e benchmark da busca ---

    #[tokio::test]
    async fn finalize_enqueues_summarize_outbox_on_same_transaction() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = Uuid::new_v4();
        let started = Utc::now();
        store
            .create_session(id, CaptureMode::MeetingDualTrack, started, &meta("Outbox"))
            .await
            .unwrap();
        store
            .append_segments(&[seg(
                id,
                0,
                AudioChannelSource::LocalMic,
                "um termo único outbox",
                true,
            )])
            .await
            .unwrap();
        store
            .finalize_session(id, started + chrono::Duration::seconds(10))
            .await
            .unwrap();

        // Outbox: existe exatamente um job `summarize_session` para esta sessão.
        let db = store.database();
        let rows: i64 = db
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM pipeline_jobs WHERE job_kind = 'summarize_session' AND session_id = ?1",
                    params![id.to_string()],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(rows, 1);
        // Idempotente por dedupe: finalizar de novo não cria um segundo job.
        store
            .finalize_session(id, started + chrono::Duration::seconds(20))
            .await
            .unwrap();
        let rows: i64 = db
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM pipeline_jobs WHERE job_kind = 'summarize_session' AND session_id = ?1",
                    params![id.to_string()],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[tokio::test]
    async fn update_summary_writes_disk_and_indexes_fts() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = Uuid::new_v4();
        let started = Utc::now();
        let dir = store
            .create_session(id, CaptureMode::MeetingDualTrack, started, &meta("Resumo"))
            .await
            .unwrap();
        let sha = store
            .update_summary(
                id,
                "Decisão rural: contratar auditoria fiscal",
                "technical-adr",
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(SUMMARY_FILE)).unwrap(),
            "Decisão rural: contratar auditoria fiscal"
        );
        assert_eq!(sha, sha256_file(&dir.join(SUMMARY_FILE)).unwrap());

        // A busca acha um termo do resumo (FTS reindexado).
        let hits = store.search_fts("auditoria", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        let db = store.database();
        let rows: i64 = db
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM summaries WHERE session_id = ?1 AND is_active = 1",
                    params![id.to_string()],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(rows, 1);

        // Segunda versão: o anterior vira inativo, o novo fica ativo.
        store
            .update_summary(id, "Rascunho novo com outro conteúdo", "one-on-one")
            .await
            .unwrap();
        let hits = store.search_fts("rascunho", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            reads_count(
                db,
                "SELECT COUNT(*) FROM summaries WHERE session_id = ?1 AND is_active = 0",
                &id
            )
            .await,
            1
        );
    }

    #[tokio::test]
    async fn recover_requeues_jobs_with_expired_lease() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let db = store.database();
        // Cria uma sessão para a FK e um job `running` com lease vencido em cada fila.
        let id = Uuid::new_v4();
        let started = Utc::now();
        store
            .create_session(id, CaptureMode::MeetingDualTrack, started, &meta("Requeue"))
            .await
            .unwrap();
        let now = Utc::now().timestamp_millis();
        let (sid, now_ms) = (id.to_string(), now);
        db.write(move |c| {
            c.execute(
                "INSERT INTO pipeline_jobs (id, job_kind, session_id, dedupe_key, payload_json, status,
                    next_attempt_at_ms, locked_until_ms, created_at_ms, updated_at_ms)
                 VALUES (?1, 'stt_reprocess', ?2, 'k1', '{}', 'running', ?3, ?4, ?3, ?3)",
                params![Uuid::new_v4().to_string(), sid, now_ms - 100, now_ms - 50],
            )?;
            c.execute(
                "INSERT INTO router_jobs (id, domain, session_id, idempotency_key, privacy_profile, payload_ref_json,
                    status, next_attempt_at_ms, lease_until_ms, created_at_ms, updated_at_ms)
                 VALUES (?1, 'stt', ?2, 'k2', 'hybrid_with_local_fallback', '{}', 'in_progress', ?3, ?4, ?3, ?3)",
                params![Uuid::new_v4().to_string(), id.to_string(), now_ms - 100, now_ms - 50],
            )?;
            Ok(())
        })
        .await
        .unwrap();

        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.stale_jobs_requeued, 2);
        // Ambos voltaram a `pending` e estão claimáveis.
        let (a, b): (i64, i64) = db
            .read(move |c| {
                Ok((
                    c.query_row(
                        "SELECT COUNT(*) FROM pipeline_jobs WHERE status = 'pending' AND job_kind = 'stt_reprocess'",
                        [],
                        |r| r.get(0),
                    )?,
                    c.query_row(
                        "SELECT COUNT(*) FROM router_jobs WHERE status = 'pending' AND domain = 'stt'",
                        [],
                        |r| r.get(0),
                    )?,
                ))
            })
            .await
            .unwrap();
        assert_eq!(a, 1);
        assert_eq!(b, 1);
    }

    /// T25, critério 4: a sequência `claim_due_jobs` → `requeue_stale_jobs` (via `doctor`) não
    /// pode devolver a `pending` um job sem tentativas restantes, senão `attempts` passaria de
    /// `max_attempts` no `claim` seguinte.
    #[tokio::test]
    async fn requeue_stale_jobs_respeita_o_teto_de_tentativas() {
        use crate::router_jobs::SqliteRouterJobQueue;
        use kage_core_router::{
            DurableJobQueue, PrivacyProfile, RouteDomain, RouterJob, RouterJobStatus,
        };

        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let q = SqliteRouterJobQueue::new(store.database().clone());
        let job = |chave: &str, max_attempts: u32| RouterJob {
            id: Uuid::new_v4(),
            domain: RouteDomain::Stt,
            idempotency_key: chave.into(),
            privacy_profile: PrivacyProfile::AirGappedLocalOnly,
            payload_ref_json: "{}".into(),
            status: RouterJobStatus::Pending,
            attempts: 0,
            max_attempts,
            next_attempt_at_ms: 0,
            lease_until_ms: None,
            last_error: None,
        };
        let esgotado = job("esgotado", 2);
        let com_folga = job("com-folga", 3);
        let (id_esgotado, id_folga) = (esgotado.id, com_folga.id);
        q.enqueue(esgotado).await.unwrap();
        q.enqueue(com_folga).await.unwrap();

        // Duas posses que "morrem" sem concluir; os prazos (1970) já venceram no relógio real
        // que o `requeue_stale_jobs` usa.
        for (agora, prazo, tentativas) in [(0, 1, 1), (1, 2, 2)] {
            let lote = q
                .claim_due_jobs(RouteDomain::Stt, 10, agora, prazo)
                .await
                .unwrap();
            assert_eq!(lote.len(), 2);
            assert!(lote.iter().all(|j| j.attempts == tentativas));
        }

        // O `doctor` roda antes do próximo `claim`: só o job com tentativas restantes volta.
        assert_eq!(store.requeue_stale_jobs().await.unwrap(), 1);
        let morto = q.get(id_esgotado).await.unwrap().unwrap();
        assert_eq!(morto.status, RouterJobStatus::DeadLetter);
        assert_eq!(morto.last_error.as_deref(), Some("lease expirado"));
        assert_eq!(morto.attempts, 2);
        let devolvido = q.get(id_folga).await.unwrap().unwrap();
        assert_eq!(devolvido.status, RouterJobStatus::Pending);
        assert_eq!(devolvido.attempts, 2);

        // O `claim` seguinte entrega só o job com folga, e `attempts` chega ao teto sem passar.
        let lote = q
            .claim_due_jobs(RouteDomain::Stt, 10, 2, i64::MAX)
            .await
            .unwrap();
        assert_eq!(lote.len(), 1);
        assert_eq!(lote[0].id, id_folga);
        assert_eq!(lote[0].attempts, 3);
        assert_eq!(
            q.get(id_esgotado).await.unwrap().unwrap().attempts,
            2,
            "o job morto não volta"
        );
        // Lease vigente (prazo i64::MAX): o `doctor` não mexe nele.
        assert_eq!(store.requeue_stale_jobs().await.unwrap(), 0);
    }

    /// Benchmark do Marco 0 (DoD §5): 1.000 sessões × 50 segmentos. A mediana do `search` em
    /// `--release` deve ser < 1 ms. Rode com `cargo test -p kage-core-storage --release -- --ignored`.
    #[tokio::test]
    #[ignore = "benchmark: roda o cronômetro de 1.000 buscas em --release"]
    async fn benchmark_search_under_1ms_1000x50() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        const SESSIONS: usize = 1_000;
        const SEGMENTS: usize = 50;
        let seq = AtomicU32::new(0);
        for s in 0..SESSIONS {
            let id = Uuid::new_v4();
            let dir = store
                .create_session(
                    id,
                    CaptureMode::MeetingDualTrack,
                    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
                    &meta(format!("Sessão {s}").as_str()),
                )
                .await
                .unwrap();
            let _ = dir;
            let segments: Vec<TranscriptSegment> = (0..SEGMENTS)
                .map(|k| {
                    let n = seq.fetch_add(1, Ordering::Relaxed);
                    seg(
                        id,
                        (k * 1000) as u64,
                        AudioChannelSource::LocalMic,
                        &format!("termo comum número {n} para busca"),
                        true,
                    )
                })
                .collect();
            store.append_segments(&segments).await.unwrap();
        }
        let query = "termo comum número";
        // Aquece e garante que a consulta tem resultado.
        assert!(store.search_fts(query, 10).await.unwrap().is_empty());
        const RUNS: u32 = 1_000;
        let mut times = Vec::with_capacity(RUNS as usize);
        for _ in 0..RUNS {
            let start = std::time::Instant::now();
            let _ = store.search_fts(query, 10).await.unwrap();
            times.push(start.elapsed());
        }
        times.sort();
        let median = times[RUNS as usize / 2];
        println!(
            "[bench] 1.000 sessões × 50 segmentos: mediana = {:?} (< 1 ms esperado)",
            median
        );
        assert!(
            median < std::time::Duration::from_millis(1),
            "mediana da busca {median:?} >= 1 ms"
        );
    }

    // --- Descompasso entre disco e índice: a escrita no disco deu certo e a do índice falhou ---

    const SUMMARIZE_JOBS: &str =
        "SELECT COUNT(*) FROM pipeline_jobs WHERE dedupe_key = 'summarize:' || ?1";

    /// Faz toda escrita `event` (ex.: `INSERT ON pipeline_jobs`) falhar até [`heal_index`].
    async fn break_index(store: &SqliteSessionStore, event: &'static str) {
        store
            .database()
            .write(move |c| {
                Ok(c.execute_batch(&format!(
                    "CREATE TRIGGER quebra BEFORE {event}
                     BEGIN SELECT RAISE(ABORT, 'falha injetada'); END;"
                ))?)
            })
            .await
            .unwrap();
    }

    async fn heal_index(store: &SqliteSessionStore) {
        store
            .database()
            .write(|c| Ok(c.execute_batch("DROP TRIGGER quebra;")?))
            .await
            .unwrap();
    }

    fn day() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 28, 9, 0, 0).unwrap()
    }

    /// Sessão em gravação com um segmento (`texto`) no índice.
    async fn recording_session(store: &SqliteSessionStore, texto: &str) -> (SessionId, PathBuf) {
        let id = Uuid::new_v4();
        let dir = store
            .create_session(id, CaptureMode::MeetingDualTrack, day(), &meta("Presa"))
            .await
            .unwrap();
        store
            .append_segments(&[seg(id, 1_000, AudioChannelSource::LocalMic, texto, true)])
            .await
            .unwrap();
        (id, dir)
    }

    /// Sessão `completed` no disco e `recording` no índice: a transação do `finalize` falhou.
    async fn stuck_session(store: &SqliteSessionStore, texto: &str) -> (SessionId, PathBuf) {
        let (id, dir) = recording_session(store, texto).await;
        break_index(store, "INSERT ON pipeline_jobs").await;
        store
            .finalize_session(id, day() + chrono::Duration::minutes(7))
            .await
            .unwrap_err();
        heal_index(store).await;
        assert_eq!(
            read_metadata(&dir).unwrap().status,
            SessionStatus::Completed
        );
        assert_eq!(summary_of(store, id).await.status, SessionStatus::Recording);
        (id, dir)
    }

    async fn summary_of(store: &SqliteSessionStore, id: SessionId) -> SessionSummary {
        store
            .find_sessions_by_id_prefix(&id.to_string(), 1)
            .await
            .unwrap()
            .remove(0)
    }

    async fn updated_at(store: &SqliteSessionStore, id: SessionId) -> String {
        store
            .database()
            .read(move |c| {
                Ok(c.query_row(
                    "SELECT updated_at FROM sessions WHERE id = ?1",
                    params![id.to_string()],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn recovery_closes_in_the_index_a_session_already_completed_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, dir) = stuck_session(&store, "orçamento aprovado").await;
        // Os segmentos voltam do disco mesmo que o índice os tenha perdido.
        store
            .database()
            .write(|c| Ok(c.execute("DELETE FROM transcript_segments", [])?))
            .await
            .unwrap();
        let on_disk = fs::read(dir.join(METADATA_FILE)).unwrap();

        let report = store.recover_on_startup().await.unwrap();

        assert_eq!(report.orphaned_sessions_reindexed, 1);
        assert_eq!(report.interrupted_sessions_recovered, 0);
        let row = summary_of(&store, id).await;
        assert_eq!(row.status, SessionStatus::Completed);
        assert_eq!(row.ended_at, Some(day() + chrono::Duration::minutes(7)));
        assert_eq!(row.duration_ms, 7 * 60 * 1_000);
        assert_eq!(row.segment_count, 1);
        let hits = store.search_fts("orcamento", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].matched_start_ms, Some(1_000));
        assert_eq!(reads_count(store.database(), SUMMARIZE_JOBS, &id).await, 1);
        assert_eq!(fs::read(dir.join(METADATA_FILE)).unwrap(), on_disk);

        // Idempotente: a segunda recuperação não escreve nada.
        let before = updated_at(&store, id).await;
        let again = store.recover_on_startup().await.unwrap();
        assert_eq!(again.orphaned_sessions_reindexed, 0);
        assert_eq!(updated_at(&store, id).await, before);
        assert_eq!(reads_count(store.database(), SUMMARIZE_JOBS, &id).await, 1);
    }

    #[tokio::test]
    async fn a_recovery_that_failed_in_the_index_is_finished_by_the_next_one() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, dir) = recording_session(&store, "antes do crash").await;
        break_index(&store, "UPDATE OF status ON sessions").await;
        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.failed_sessions.len(), 1);
        heal_index(&store).await;
        assert_eq!(
            read_metadata(&dir).unwrap().status,
            SessionStatus::Recovered
        );

        store.recover_on_startup().await.unwrap();

        assert_eq!(
            summary_of(&store, id).await.status,
            SessionStatus::Recovered
        );
        assert_eq!(store.search_fts("crash", 10).await.unwrap().len(), 1);
        // Como no caminho normal, só sessão `completed` ganha resumo automático.
        assert_eq!(reads_count(store.database(), SUMMARIZE_JOBS, &id).await, 0);
    }

    #[tokio::test]
    async fn a_failed_second_finalize_is_also_reconciled() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, _) = recording_session(&store, "fala").await;
        let end = |min| day() + chrono::Duration::minutes(min);
        store.finalize_session(id, end(1)).await.unwrap();
        break_index(&store, "UPDATE OF status ON sessions").await;
        store.finalize_session(id, end(9)).await.unwrap_err();
        heal_index(&store).await;

        store.recover_on_startup().await.unwrap();
        assert_eq!(summary_of(&store, id).await.ended_at, Some(end(9)));
    }

    #[tokio::test]
    async fn notes_and_summary_that_missed_the_index_become_searchable() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, _) = recording_session(&store, "fala").await;
        store.finalize_session(id, day()).await.unwrap();
        break_index(&store, "UPDATE OF notes_md, summary_md ON sessions").await;
        store
            .save_manual_notes(id, "pauta trimestral", None)
            .await
            .unwrap_err();
        store
            .update_summary(id, "contratar auditoria", "adr")
            .await
            .unwrap_err();
        heal_index(&store).await;

        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.orphaned_sessions_reindexed, 1);
        for term in ["trimestral", "auditoria", "fala"] {
            assert_eq!(store.search_fts(term, 10).await.unwrap().len(), 1, "{term}");
        }
        let again = store.recover_on_startup().await.unwrap();
        assert_eq!(again.orphaned_sessions_reindexed, 0);

        // Uma correção que não muda o tamanho do arquivo também chega.
        break_index(&store, "UPDATE OF notes_md ON sessions").await;
        store
            .save_manual_notes(id, "pauta quinzenal!", None)
            .await
            .unwrap_err();
        heal_index(&store).await;
        store.recover_on_startup().await.unwrap();
        assert_eq!(store.search_fts("quinzenal", 10).await.unwrap().len(), 1);
        assert!(store.search_fts("trimestral", 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_reindex_that_fails_halfway_leaves_nothing_behind_and_is_redone() {
        let root = tempfile::tempdir().unwrap();
        let id = {
            let store = store(root.path());
            let (id, _) = recording_session(&store, "lições aprendidas").await;
            store.finalize_session(id, day()).await.unwrap();
            id
        };
        let root = move_to_root_without_index(root.path());
        let store = store(root.path());
        break_index(&store, "INSERT ON transcript_segments").await;
        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.failed_sessions.len(), 1);
        heal_index(&store).await;

        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.orphaned_sessions_reindexed, 1);
        assert_eq!(store.search_fts("licoes", 10).await.unwrap().len(), 1);
        // Índice reconstruído não pede resumo de sessões antigas.
        assert_eq!(reads_count(store.database(), SUMMARIZE_JOBS, &id).await, 0);

        // Estado deixado por versões antigas, que gravavam a linha antes dos segmentos.
        store
            .database()
            .write(|c| {
                Ok(c.execute_batch(
                    "DELETE FROM transcript_segments; UPDATE sessions SET transcript_text = '';",
                )?)
            })
            .await
            .unwrap();
        store.recover_on_startup().await.unwrap();
        let hits = store.search_fts("licoes", 10).await.unwrap();
        assert_eq!(hits[0].matched_start_ms, Some(1_000));
    }

    #[tokio::test]
    async fn an_existing_summary_is_not_queued_again() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, _) = stuck_session(&store, "fala").await;
        store
            .update_summary(id, "já resumida", "adr")
            .await
            .unwrap();

        store.recover_on_startup().await.unwrap();
        assert_eq!(
            summary_of(&store, id).await.status,
            SessionStatus::Completed
        );
        assert_eq!(reads_count(store.database(), SUMMARIZE_JOBS, &id).await, 0);
    }

    #[tokio::test]
    async fn an_active_recording_is_not_reconciled() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path()).with_active_part_grace(Duration::from_secs(3600));
        // Uma gravando normalmente e outra com o disco adiantado, ambas com o `.part` vivo.
        let (live, live_dir) = recording_session(&store, "ao vivo").await;
        let (ahead, ahead_dir) = stuck_session(&store, "adiantada").await;
        for dir in [&live_dir, &ahead_dir] {
            fs::write(dir.join("audio.wav.part"), b"RIFF").unwrap();
            fs::write(dir.join(NOTES_FILE), "editada por fora").unwrap();
        }
        let before = (
            updated_at(&store, live).await,
            updated_at(&store, ahead).await,
        );

        let report = store.recover_on_startup().await.unwrap();

        assert_eq!(report.skipped_active_parts.len(), 2);
        assert_eq!(report.orphaned_sessions_reindexed, 0);
        for id in [live, ahead] {
            assert_eq!(
                summary_of(&store, id).await.status,
                SessionStatus::Recording
            );
        }
        let after = (
            updated_at(&store, live).await,
            updated_at(&store, ahead).await,
        );
        assert_eq!(after, before);
    }

    #[tokio::test]
    async fn a_copy_of_the_session_folder_does_not_take_over_the_index() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, dir) = recording_session(&store, "original").await;
        store.finalize_session(id, day()).await.unwrap();
        let copy = dir.with_file_name("zz-copia");
        fs::create_dir(&copy).unwrap();
        for name in [METADATA_FILE, TRANSCRIPT_JSON] {
            fs::copy(dir.join(name), copy.join(name)).unwrap();
        }
        fs::write(copy.join(NOTES_FILE), "nota da cópia").unwrap();

        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.orphaned_sessions_reindexed, 0);
        assert_eq!(summary_of(&store, id).await.dir_path, dir);
        assert!(store.search_fts("copia", 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn sessions_that_fail_are_reported_and_do_not_stop_the_others() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        // Três pontos de falha: levar ao índice, renomear o áudio reparado e finalizar.
        let (sync, sync_dir) = stuck_session(&store, "ruim").await;
        let (_, rename_dir) = recording_session(&store, "ruim").await;
        fs::write(
            rename_dir.join("audio.wav.part"),
            truncated_wav(16_000, 1, 3_200),
        )
        .unwrap();
        fs::create_dir(rename_dir.join("audio.wav")).unwrap();
        let (finalize, finalize_dir) = recording_session(&store, "ruim").await;
        let (good, _) = stuck_session(&store, "boa").await;
        let (interrupted, _) = recording_session(&store, "interrompida").await;
        store
            .database()
            .write(move |c| {
                Ok(c.execute_batch(&format!(
                    "CREATE TRIGGER quebra BEFORE UPDATE ON sessions
                     WHEN old.id IN ('{sync}', '{finalize}')
                     BEGIN SELECT RAISE(ABORT, 'falha injetada'); END;
                     INSERT INTO pipeline_jobs (id, job_kind, payload_json, status,
                        next_attempt_at_ms, locked_until_ms, created_at_ms, updated_at_ms)
                     VALUES ('j', 'stt_reprocess', '{{}}', 'running', 0, 1, 0, 0);"
                ))?)
            })
            .await
            .unwrap();

        let report = store.recover_on_startup().await.unwrap();

        let mut failed: Vec<_> = report
            .failed_sessions
            .iter()
            .map(|f| f.session_dir.clone())
            .collect();
        failed.sort();
        let mut expected = [sync_dir, rename_dir, finalize_dir];
        expected.sort();
        assert_eq!(failed, expected);
        assert!(report.failed_sessions.iter().all(|f| !f.error.is_empty()));
        assert_eq!(
            summary_of(&store, good).await.status,
            SessionStatus::Completed
        );
        assert_eq!(
            summary_of(&store, interrupted).await.status,
            SessionStatus::Recovered
        );
        assert_eq!(report.stale_jobs_requeued, 1);
    }

    #[tokio::test]
    async fn a_session_that_failed_to_sync_is_not_finalized_in_the_same_run() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (_, dir) = recording_session(&store, "fala").await;
        fs::write(dir.join(NOTES_FILE), "nota").unwrap();
        break_index(&store, "UPDATE OF notes_md ON sessions").await;

        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.failed_sessions.len(), 1);
        assert_eq!(report.interrupted_sessions_recovered, 0);
        assert_eq!(
            read_metadata(&dir).unwrap().status,
            SessionStatus::Recording
        );

        heal_index(&store).await;
        let report = store.recover_on_startup().await.unwrap();
        assert_eq!(report.failed_sessions, []);
        assert_eq!(report.interrupted_sessions_recovered, 1);
        assert_eq!(store.search_fts("nota", 10).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn segments_only_the_index_has_survive_the_recovery() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, _) = stuck_session(&store, "primeira").await;
        // O processo dono da sessão segue vivo e grava depois do `transcript.json`.
        store
            .append_segments(&[
                seg(id, 2_000, AudioChannelSource::LocalMic, "segunda", true),
                seg(id, 3_000, AudioChannelSource::LocalMic, "terceira", true),
            ])
            .await
            .unwrap();

        store.recover_on_startup().await.unwrap();

        let row = summary_of(&store, id).await;
        assert_eq!(row.status, SessionStatus::Completed);
        assert_eq!(row.segment_count, 3);
        assert_eq!(store.search_fts("terceira", 10).await.unwrap().len(), 1);
    }

    /// `transcript.json` que não traz nada: ausente, ilegível ou sem segmentos.
    fn useless_transcripts(id: SessionId) -> [Option<String>; 3] {
        [
            None,
            Some("{ quebrado".into()),
            Some(format!(
                r#"{{"schema_version": 1, "session_id": "{id}", "segments": []}}"#
            )),
        ]
    }

    fn put_transcript(dir: &Path, content: Option<&str>) {
        let path = dir.join(TRANSCRIPT_JSON);
        match content {
            Some(content) => fs::write(path, content).unwrap(),
            None => fs::remove_file(path).unwrap(),
        }
    }

    #[tokio::test]
    async fn a_useless_transcript_json_neither_erases_segments_nor_loops() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        for case in 0..3 {
            let (id, dir) = stuck_session(&store, "do índice").await;
            put_transcript(&dir, useless_transcripts(id)[case].as_deref());
            store.recover_on_startup().await.unwrap();
            let row = summary_of(&store, id).await;
            assert_eq!(row.status, SessionStatus::Completed, "{case}");
            assert_eq!(row.segment_count, 1, "{case}");

            // Sessão sem fala: não há o que levar, então nenhuma recuperação mexe nela.
            let silent = Uuid::new_v4();
            let dir = store
                .create_session(silent, CaptureMode::MicOnly, day(), &meta("Muda"))
                .await
                .unwrap();
            store.finalize_session(silent, day()).await.unwrap();
            put_transcript(&dir, useless_transcripts(silent)[case].as_deref());
            let report = store.recover_on_startup().await.unwrap();
            assert_eq!(report.orphaned_sessions_reindexed, 0, "{case}");
        }
    }

    #[tokio::test]
    async fn a_transcript_json_of_another_session_is_not_imported() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (other, _) = recording_session(&store, "alheia").await;
        store.finalize_session(other, day()).await.unwrap();
        let id = Uuid::new_v4();
        let dir = store
            .create_session(id, CaptureMode::MicOnly, day(), &meta("Muda"))
            .await
            .unwrap();
        store.finalize_session(id, day()).await.unwrap();

        for (file_id, segment_id) in [(id, other), (other, id), (other, other)] {
            let file = TranscriptFile {
                schema_version: TRANSCRIPT_SCHEMA_VERSION,
                session_id: file_id,
                speakers: BTreeMap::new(),
                segments: vec![seg(segment_id, 0, AudioChannelSource::LocalMic, "x", true)],
            };
            put_transcript(&dir, Some(&serde_json::to_string(&file).unwrap()));
            let report = store.recover_on_startup().await.unwrap();
            assert_eq!(report.failed_sessions, []);
            assert_eq!(summary_of(&store, id).await.segment_count, 0);
            assert_eq!(summary_of(&store, other).await.segment_count, 1);
        }
    }

    #[tokio::test]
    async fn duration_and_audio_that_differ_from_the_disk_are_reconciled() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, dir) = session_with_wav(root.path(), &store).await;
        store.finalize_session(id, Utc::now()).await.unwrap();

        // Um campo por vez: cada um precisa bastar sozinho.
        for (pointer, value) in [
            ("/duration_ms", serde_json::json!(4_321)),
            ("/audio/filename", serde_json::json!("audio.opus")),
            ("/audio/sha256", serde_json::json!("abc")),
        ] {
            let path = dir.join(METADATA_FILE);
            let mut json: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            *json.pointer_mut(pointer).unwrap() = value;
            fs::write(&path, json.to_string()).unwrap();
            let report = store.recover_on_startup().await.unwrap();
            assert_eq!(report.orphaned_sessions_reindexed, 1, "{pointer}");
        }
        let indexed = store
            .database()
            .read(move |c| load_indexed_metadata(c, &id.to_string()))
            .await
            .unwrap();
        assert_eq!(indexed.duration_ms, 4_321);
        let audio = indexed.audio.unwrap();
        assert_eq!(audio.filename, "audio.opus");
        assert_eq!(audio.sha256.as_deref(), Some("abc"));
    }

    #[tokio::test]
    async fn a_copy_made_while_recording_does_not_damage_the_original() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, dir) = recording_session(&store, "original").await;
        let copy = dir.with_file_name("zz-copia");
        fs::create_dir(&copy).unwrap();
        fs::copy(dir.join(METADATA_FILE), copy.join(METADATA_FILE)).unwrap();
        store
            .finalize_session(id, day() + chrono::Duration::minutes(30))
            .await
            .unwrap();
        let on_disk = fs::read(dir.join(METADATA_FILE)).unwrap();

        for _ in 0..2 {
            let report = store.recover_on_startup().await.unwrap();
            assert_eq!(report.interrupted_sessions_recovered, 0);
            assert_eq!(report.failed_sessions, []);
            assert_eq!(fs::read(dir.join(METADATA_FILE)).unwrap(), on_disk);
        }
        assert_eq!(
            summary_of(&store, id).await.status,
            SessionStatus::Completed
        );
    }

    #[tokio::test]
    async fn a_recovered_session_completed_only_on_disk_gets_its_summary_job() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, _) = recording_session(&store, "fala").await;
        store.recover_on_startup().await.unwrap();
        assert_eq!(
            summary_of(&store, id).await.status,
            SessionStatus::Recovered
        );
        break_index(&store, "INSERT ON pipeline_jobs").await;
        store.finalize_session(id, day()).await.unwrap_err();
        heal_index(&store).await;

        store.recover_on_startup().await.unwrap();
        assert_eq!(
            summary_of(&store, id).await.status,
            SessionStatus::Completed
        );
        assert_eq!(reads_count(store.database(), SUMMARIZE_JOBS, &id).await, 1);
    }

    #[tokio::test]
    async fn append_segments_waits_for_another_writer() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (id, _) = recording_session(&store, "um").await;
        let other = crate::db::test_support::hold_write_lock(store.database().path());
        store
            .append_segments(&[seg(id, 2_000, AudioChannelSource::LocalMic, "dois", true)])
            .await
            .unwrap();
        other.join().unwrap();
        assert_eq!(summary_of(&store, id).await.segment_count, 2);
    }

    #[tokio::test]
    async fn saving_notes_or_summary_never_recreates_a_missing_session_folder() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let (deleted, deleted_dir) = recording_session(&store, "apagada").await;
        let (unmounted, _) = recording_session(&store, "desmontada").await;
        let recordings = root.path().join("recordings");

        let assert_refused = |id: SessionId| {
            let store = store.clone();
            async move {
                for expected in [None, Some(""), Some("abc")] {
                    let result = store.save_manual_notes(id, "nota", expected).await;
                    assert!(
                        matches!(result, Err(StorageError::InvalidPath(_))),
                        "{expected:?}: {result:?}"
                    );
                }
                let result = store.update_summary(id, "resumo", "adr").await;
                assert!(
                    matches!(result, Err(StorageError::InvalidPath(_))),
                    "{result:?}"
                );
            }
        };

        fs::remove_dir_all(&deleted_dir).unwrap();
        assert_refused(deleted).await;
        assert!(!deleted_dir.exists());

        fs::rename(&recordings, root.path().join("desmontado")).unwrap();
        assert_refused(unmounted).await;
        assert!(!recordings.exists());
        for term in ["nota", "resumo"] {
            assert!(store.search_fts(term, 10).await.unwrap().is_empty());
        }
    }

    async fn reads_count(db: &Database, sql: &str, session_id: &Uuid) -> i64 {
        let id = session_id.to_string();
        let sql_owned = sql.to_string();
        db.read(move |c| Ok(c.query_row(&sql_owned, params![id], |r| r.get::<_, i64>(0))?))
            .await
            .unwrap()
    }
}
