//! Tudo o que a tela de uma sessão mostra, lido do disco ([`SessionDetail`]).
//!
//! Só a leitura dos arquivos mora aqui; o que vem do índice (segmentos durante a gravação,
//! metadados quando o `metadata.json` está ilegível) é completado pelo `SqliteSessionStore`.

use std::path::{Component, Path, PathBuf};

use kage_core_bus::{SessionId, TranscriptSegment};
use serde::{Deserialize, Serialize};

use crate::atomic::sha256_hex;
use crate::bookmarks::{self, Bookmark, BOOKMARKS_FILE};
use crate::session_files::{is_real_file, SessionFiles};
use crate::session_store::{
    SessionMetadataFile, SessionStatus, TranscriptFile, AUDIO_CANDIDATES, METADATA_FILE,
    NOTES_FILE, SUMMARY_FILE, TRANSCRIPT_JSON,
};
use crate::StorageError;

/// Resultado de [`crate::SessionStore::get_session_detail`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDetail {
    /// `metadata.json`, ou o que o índice sabe quando ele está ausente ou ilegível.
    ///
    /// `metadata.audio.filename` vem do arquivo sem validação: para abrir o áudio, use só
    /// [`SessionDetail::audio_path`].
    pub metadata: SessionMetadataFile,
    pub segments: Vec<TranscriptSegment>,
    /// `None` quando `notes.md` não existe **ou não pôde ser lido**, inclusive por não ser UTF-8
    /// (nesse caso há um aviso com `file = "notes.md"`).
    ///
    /// Para salvar a partir de um `None`, passe `expected_sha256 = Some("")` a
    /// [`crate::SessionStore::save_manual_notes`]: se houver um arquivo ali, ilegível ou criado
    /// depois desta leitura, o resultado é um conflito. `None` não verifica nada e o apagaria.
    pub notes: Option<SessionNotes>,
    /// Conteúdo de `summary.md`; `None` também quando não pôde ser lido (com aviso).
    pub summary: Option<String>,
    /// Em ordem de tempo.
    pub bookmarks: Vec<Bookmark>,
    pub session_dir: PathBuf,
    /// Arquivo regular (nunca um link) diretamente dentro de `session_dir`. `None` durante a
    /// gravação e quando não há áudio final.
    pub audio_path: Option<PathBuf>,
    /// Arquivos da sessão que não puderam ser usados; o resto do detalhe é válido.
    pub warnings: Vec<DetailWarning>,
}

/// `notes.md` e o SHA-256 dos bytes em disco, aceito como `expected_sha256` por
/// [`crate::SessionStore::save_manual_notes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionNotes {
    pub markdown: String,
    pub sha256: String,
}

/// Um arquivo da sessão que não pôde ser usado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetailWarning {
    /// Nome do arquivo na pasta da sessão (`notes.md`, `transcript.json`...). Para o áudio, `audio`.
    pub file: String,
    pub message: String,
}

/// O que o disco respondeu; os campos `None` de `metadata` e `segments` são completados pelo índice.
pub(crate) struct DiskDetail {
    pub metadata: Option<SessionMetadataFile>,
    /// `None` quando não há `transcript.json` utilizável.
    pub segments: Option<Vec<TranscriptSegment>>,
    pub notes: Option<SessionNotes>,
    pub summary: Option<String>,
    pub bookmarks: Vec<Bookmark>,
    pub warnings: Vec<DetailWarning>,
}

/// Lê os arquivos de texto da sessão (bloqueante). Cada um falha sozinho, com um aviso.
pub(crate) fn read_disk(files: &SessionFiles, dir: &Path, session_id: SessionId) -> DiskDetail {
    let mut warnings = Vec::new();

    // `metadata.json` antes de `transcript.json`: o encerramento grava na ordem inversa. Se o
    // status lido já é final, o `transcript.json` lido depois também é o final; na ordem contrária,
    // um transcript velho poderia ser combinado com um status final.
    let metadata =
        read_json(files, dir, METADATA_FILE, &mut warnings).filter(|m: &SessionMetadataFile| {
            same_session(m.session_id, session_id, METADATA_FILE, &mut warnings)
        });
    let segments = read_json(files, dir, TRANSCRIPT_JSON, &mut warnings)
        .filter(|t: &TranscriptFile| {
            same_session(t.session_id, session_id, TRANSCRIPT_JSON, &mut warnings)
        })
        .map(|t| t.segments);
    let notes = read_markdown(files, dir, NOTES_FILE, &mut warnings);
    let summary = read_markdown(files, dir, SUMMARY_FILE, &mut warnings).map(|s| s.markdown);
    let bookmarks = bookmarks::read(files, dir, session_id).unwrap_or_else(|e| {
        warnings.push(warning(BOOKMARKS_FILE, e.to_string()));
        Vec::new()
    });

    DiskDetail {
        metadata,
        segments,
        notes,
        summary,
        bookmarks,
        warnings,
    }
}

pub(crate) fn warning(file: &str, message: impl Into<String>) -> DetailWarning {
    DetailWarning {
        file: file.to_string(),
        message: message.into(),
    }
}

fn read_or_warn(
    files: &SessionFiles,
    dir: &Path,
    name: &str,
    warnings: &mut Vec<DetailWarning>,
) -> Option<Vec<u8>> {
    files.read(&dir.join(name)).unwrap_or_else(|e| {
        warnings.push(warning(name, e.to_string()));
        None
    })
}

fn read_json<T: serde::de::DeserializeOwned>(
    files: &SessionFiles,
    dir: &Path,
    name: &str,
    warnings: &mut Vec<DetailWarning>,
) -> Option<T> {
    let bytes = read_or_warn(files, dir, name, warnings)?;
    match serde_json::from_slice(&bytes) {
        Ok(value) => Some(value),
        Err(e) => {
            warnings.push(warning(name, StorageError::from(e).to_string()));
            None
        }
    }
}

fn read_markdown(
    files: &SessionFiles,
    dir: &Path,
    name: &str,
    warnings: &mut Vec<DetailWarning>,
) -> Option<SessionNotes> {
    let bytes = read_or_warn(files, dir, name, warnings)?;
    let sha256 = sha256_hex(&bytes);
    // Nada de conversão com perda: devolvida junto do SHA dos bytes originais, ela permitiria
    // salvar por cima e destruí-los.
    match String::from_utf8(bytes) {
        Ok(markdown) => Some(SessionNotes { markdown, sha256 }),
        Err(_) => {
            warnings.push(warning(name, "o arquivo não é UTF-8 válido"));
            None
        }
    }
}

fn same_session(
    found: SessionId,
    expected: SessionId,
    name: &str,
    warnings: &mut Vec<DetailWarning>,
) -> bool {
    if found != expected {
        warnings.push(warning(
            name,
            format!("o arquivo pertence à sessão {found}"),
        ));
    }
    found == expected
}

/// Caminho do áudio final. O nome em `metadata.json` só vale se for um nome simples com extensão
/// de áudio; um nome inválido ou um link simbólico dá `None` com aviso. Sem nome, ou se o arquivo
/// citado não existe mais, vale o áudio final que estiver na pasta.
pub(crate) fn resolve_audio(
    files: &SessionFiles,
    dir: &Path,
    meta: &SessionMetadataFile,
    warnings: &mut Vec<DetailWarning>,
) -> Option<PathBuf> {
    // Durante a gravação o áudio é um `.part` e, no encerramento, um WAV prestes a ser apagado.
    if meta.status == SessionStatus::Recording || !dir.is_dir() {
        return None;
    }
    if let Err(e) = files.check_session_dir(dir) {
        warnings.push(warning("audio", e.to_string()));
        return None;
    }
    let named = meta.audio.as_ref().map(|a| a.filename.as_str());
    if let Some(name) = named.filter(|n| !is_plain_audio_name(n)) {
        warnings.push(warning(
            "audio",
            format!("nome de áudio inválido em {METADATA_FILE}: {name:?}"),
        ));
        return None;
    }
    let candidates = AUDIO_CANDIDATES.iter().map(|(name, _)| *name);
    for name in named.into_iter().chain(candidates) {
        let path = dir.join(name);
        if is_real_file(&path) {
            return Some(path);
        }
        if path.symlink_metadata().is_ok() {
            warnings.push(warning(
                "audio",
                format!("{name} não é um arquivo regular da pasta da sessão"),
            ));
            return None;
        }
    }
    None
}

/// Um único componente normal (sem `..`, `/` ou prefixo de disco) com extensão de áudio conhecida.
fn is_plain_audio_name(name: &str) -> bool {
    let path = Path::new(name);
    let mut components = path.components();
    let single = matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(only)), None) if only == path.as_os_str()
    );
    single
        && path
            .extension()
            .is_some_and(|ext| AUDIO_CANDIDATES.iter().any(|(_, format)| ext == *format))
}

#[cfg(test)]
mod tests;
