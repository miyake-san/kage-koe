//! Leva o índice ao que o disco diz, quando a escrita no disco deu certo e a do índice não.
//!
//! `metadata.json`, `notes.md` e `summary.md` são gravados antes do índice. Se a transação do índice
//! falhar (ou o processo morrer antes dela), sobram uma sessão "gravando" que já terminou, notas e
//! resumos que a busca não acha ou uma sessão reindexada sem os segmentos.
//!
//! **Os segmentos são o contrário:** `append_segments` grava só no índice, e o `transcript.json` só
//! nasce na finalização. O índice pode ter frases que o disco não tem, então o disco só os fornece
//! quando o índice não tem nenhum.
//!
//! [`disk_changes`] é barata e roda para toda sessão, com as linhas de [`load_all`]. Só quando ela
//! acha diferença [`apply`] abre uma transação `IMMEDIATE` e **relê disco e índice** dentro dela.
//! Nos arquivos gravados antes do índice, o que outro processo confirmar depois desta transação é
//! mais novo do que o que foi lido aqui, então nada dele se perde.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use kage_core_bus::{SessionId, TranscriptSegment};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};

use crate::atomic::sha256_hex;
use crate::session_files::SessionFiles;
use crate::session_store::{
    enqueue_summarize_outbox, insert_segments, load_segments, now_rfc3339, plain_transcript_text,
    read_metadata, ts, upsert_session_row, SessionMetadataFile, SessionStatus, TranscriptFile,
    NOTES_FILE, SUMMARY_FILE, TRANSCRIPT_JSON,
};
use crate::StorageError;

/// O que o índice sabe de uma sessão, sem os textos.
pub(crate) struct IndexedSession {
    dir_path: String,
    status: String,
    ended_at: Option<String>,
    duration_ms: i64,
    audio_rel_path: Option<String>,
    audio_sha256: Option<String>,
    notes: IndexedText,
    summary: IndexedText,
    updated_at: String,
    has_segments: bool,
}

/// `notes_md` ou `summary_md`: o que basta para saber se o arquivo mudou.
struct IndexedText {
    sha256: Option<String>,
    bytes: u64,
}

// `octet_length` não carrega o texto.
const SELECT_INDEXED: &str = "SELECT id, dir_path, status, ended_at, duration_ms, audio_rel_path,
        audio_sha256, notes_sha256, summary_sha256, updated_at,
        octet_length(notes_md) AS notes_bytes, octet_length(summary_md) AS summary_bytes,
        EXISTS (SELECT 1 FROM transcript_segments t WHERE t.session_id = sessions.id) AS has_segments
     FROM sessions";

impl IndexedSession {
    fn from_row(r: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            dir_path: r.get("dir_path")?,
            status: r.get("status")?,
            ended_at: r.get("ended_at")?,
            duration_ms: r.get("duration_ms")?,
            audio_rel_path: r.get("audio_rel_path")?,
            audio_sha256: r.get("audio_sha256")?,
            notes: IndexedText {
                sha256: r.get("notes_sha256")?,
                bytes: r.get("notes_bytes")?,
            },
            summary: IndexedText {
                sha256: r.get("summary_sha256")?,
                bytes: r.get("summary_bytes")?,
            },
            updated_at: r.get("updated_at")?,
            has_segments: r.get("has_segments")?,
        })
    }

    /// Os campos que a finalização e o reparo do áudio mudam são os do `metadata.json`?
    fn matches(&self, meta: &SessionMetadataFile) -> bool {
        let audio = meta.audio.as_ref();
        self.status == meta.status.as_str()
            && self.ended_at == meta.ended_at.as_ref().map(ts)
            && self.duration_ms == meta.duration_ms as i64
            && self.audio_rel_path.as_ref() == audio.map(|a| &a.filename)
            && self.audio_sha256.as_ref() == audio.and_then(|a| a.sha256.as_ref())
    }
}

/// Todas as sessões do índice, por id: uma consulta só para a recuperação inteira.
pub(crate) fn load_all(c: &Connection) -> Result<HashMap<String, IndexedSession>, StorageError> {
    let mut stmt = c.prepare(SELECT_INDEXED)?;
    let rows = stmt.query_map([], |r| Ok((r.get("id")?, IndexedSession::from_row(r)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// O que falta levar do disco para o índice.
#[derive(Default)]
pub(crate) struct DiskChanges {
    metadata: bool,
    segments: Option<Vec<TranscriptSegment>>,
    /// Texto e SHA-256 dos bytes de `notes.md`.
    notes: Option<(String, String)>,
    /// O mesmo, de `summary.md`.
    summary: Option<(String, String)>,
}

impl DiskChanges {
    pub(crate) fn is_empty(&self) -> bool {
        !self.metadata && self.segments.is_none() && self.notes.is_none() && self.summary.is_none()
    }
}

/// Compara a pasta com a linha do índice (`None`: a sessão não está nele). Arquivo ausente ou
/// ilegível não conta como mudança: o índice fica com o que tem.
pub(crate) fn disk_changes(
    files: &SessionFiles,
    dir: &Path,
    rel_dir: &str,
    meta: &SessionMetadataFile,
    indexed: Option<&IndexedSession>,
) -> DiskChanges {
    // Uma cópia da pasta (Finder, sincronizador) tem o mesmo id: vale a pasta que o índice conhece.
    if indexed.is_some_and(|row| row.dir_path != rel_dir) {
        return DiskChanges::default();
    }
    let has_segments = indexed.is_some_and(|row| row.has_segments);
    let is_closed = meta.status != SessionStatus::Recording;
    let metadata = indexed.is_none_or(|row| is_closed && !row.matches(meta));
    let segments = ((indexed.is_none() || is_closed) && !has_segments)
        .then(|| read_transcript(files, dir, meta.session_id))
        .flatten();
    DiskChanges {
        metadata,
        segments,
        notes: changed_markdown(
            files,
            &dir.join(NOTES_FILE),
            indexed.map(|r| (&r.notes, r.updated_at.as_str())),
        ),
        summary: changed_markdown(
            files,
            &dir.join(SUMMARY_FILE),
            indexed.map(|r| (&r.summary, r.updated_at.as_str())),
        ),
    }
}

/// Texto e SHA-256 de `notes.md` ou `summary.md`, se forem diferentes dos do índice.
fn changed_markdown(
    files: &SessionFiles,
    path: &Path,
    indexed: Option<(&IndexedText, &str)>,
) -> Option<(String, String)> {
    let info = fs::symlink_metadata(path).ok()?;
    if let Some((text, updated_at)) = indexed {
        // Ler o arquivo de toda sessão a cada recuperação custaria caro. O salvamento normal grava
        // o arquivo antes de `updated_at` e com o mesmo tamanho, e aí não há o que ler.
        //
        // Limite: um texto diferente, com o **mesmo tamanho** e data anterior a `updated_at`, passa
        // despercebido. Acontece se outra escrita da sessão no índice veio depois da que falhou, ou
        // se um backup ou sincronizador restaurou o arquivo com a data antiga. Só a busca fica
        // desatualizada (o detalhe da sessão lê o disco), até o próximo salvamento.
        let modified = info.modified().ok().map(|t| ts(&t.into()));
        if info.is_file()
            && info.len() == text.bytes
            && modified.is_some_and(|m| m.as_str() < updated_at)
        {
            return None;
        }
    }
    let bytes = files.read(path).ok().flatten()?;
    let sha = sha256_hex(&bytes);
    let same = indexed.is_some_and(|(text, _)| text.sha256.as_ref() == Some(&sha));
    (!same).then(|| (String::from_utf8_lossy(&bytes).into_owned(), sha))
}

/// Segmentos do `transcript.json`, se ele for legível e todo desta sessão. Sem nenhum segmento é
/// `None`: não há o que levar, e uma sessão sem fala seria reindexada a cada recuperação.
fn read_transcript(
    files: &SessionFiles,
    dir: &Path,
    session_id: SessionId,
) -> Option<Vec<TranscriptSegment>> {
    let bytes = files.read(&dir.join(TRANSCRIPT_JSON)).ok().flatten()?;
    let file: TranscriptFile = serde_json::from_slice(&bytes).ok()?;
    let same_session =
        file.session_id == session_id && file.segments.iter().all(|s| s.session_id == session_id);
    (same_session && !file.segments.is_empty()).then_some(file.segments)
}

/// Leva a pasta `dir` para o índice numa única transação. Devolve `false` se, relendo tudo dentro
/// dela, não havia o que mudar.
pub(crate) fn apply(
    c: &mut Connection,
    files: &SessionFiles,
    dir: &Path,
    rel_dir: &str,
) -> Result<bool, StorageError> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let meta = read_metadata(dir)?;
    let id = meta.session_id.to_string();
    let indexed = tx
        .query_row(
            &format!("{SELECT_INDEXED} WHERE id = ?1"),
            params![id],
            IndexedSession::from_row,
        )
        .optional()?;
    let changes = disk_changes(files, dir, rel_dir, &meta, indexed.as_ref());
    if changes.is_empty() {
        return Ok(false);
    }

    if changes.metadata {
        upsert_session_row(&tx, &meta, rel_dir)?;
    }
    if let Some(segments) = &changes.segments {
        insert_segments(&tx, segments)?;
    }
    if changes.metadata || changes.segments.is_some() {
        // Dos segmentos do índice: os que já estavam lá ou os que acabaram de chegar.
        tx.execute(
            "UPDATE sessions SET transcript_text = ?2 WHERE id = ?1",
            params![id, plain_transcript_text(&load_segments(&tx, &id)?)],
        )?;
    }
    if let Some((markdown, sha)) = &changes.notes {
        tx.execute(
            "UPDATE sessions SET notes_md = ?2, notes_sha256 = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, markdown, sha, now_rfc3339()],
        )?;
    }
    if let Some((markdown, sha)) = &changes.summary {
        tx.execute(
            "UPDATE sessions SET summary_md = ?2, summary_sha256 = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, markdown, sha, now_rfc3339()],
        )?;
    }

    // O job que a transação da finalização não chegou a gravar. Fora dele ficam o índice
    // reconstruído (pediria de novo o resumo de todas as sessões antigas) e a sessão que já tem um
    // `summary.md`, que o job sobrescreveria.
    let missed_finalize =
        indexed.is_some_and(|row| row.status != SessionStatus::Completed.as_str());
    if missed_finalize
        && meta.status == SessionStatus::Completed
        && fs::symlink_metadata(dir.join(SUMMARY_FILE)).is_err()
    {
        enqueue_summarize_outbox(&tx, &id)?;
    }
    tx.commit()?;
    Ok(true)
}
