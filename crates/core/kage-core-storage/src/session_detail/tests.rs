//! Testes de `get_session_detail` e `add_bookmark` pelo `SqliteSessionStore`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use kage_core_bus::{
    AudioChannelSource, CaptureMode, SessionId, SessionMetadata, TranscriptSegment,
};
use uuid::Uuid;

use super::*;
use crate::bookmarks::{try_lock, BookmarksFile};
use crate::paths::{RuntimeMode, WorkspacePaths};
use crate::recovery::test_support::truncated_wav;
use crate::{SessionStore, SqliteSessionStore};

fn paths(root: &Path) -> WorkspacePaths {
    WorkspacePaths::from_root(RuntimeMode::Portable, root.to_path_buf())
}

fn store(root: &Path) -> SqliteSessionStore {
    SqliteSessionStore::open(paths(root))
        .unwrap()
        .with_active_part_grace(Duration::ZERO)
}

fn started() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 28, 10, 0, 0).unwrap()
}

fn seg(id: SessionId, start_ms: u64, text: &str) -> TranscriptSegment {
    TranscriptSegment {
        session_id: id,
        start_ms,
        end_ms: start_ms + 1_000,
        channel: AudioChannelSource::LocalMic,
        speaker_id: None,
        text: text.into(),
        is_final: true,
        provider: "test".into(),
        confidence: None,
        language: Some("pt-BR".into()),
    }
}

/// Sessão em gravação, com um segmento no índice.
async fn recording(store: &SqliteSessionStore) -> (SessionId, PathBuf) {
    let id = Uuid::new_v4();
    let meta = SessionMetadata {
        title: Some("Detalhe".into()),
        attendees: vec!["Ana".into()],
        tags: vec!["q4".into()],
        ..SessionMetadata::default()
    };
    let dir = store
        .create_session(id, CaptureMode::MicOnly, started(), &meta)
        .await
        .unwrap();
    store
        .append_segments(&[seg(id, 1_000, "do índice")])
        .await
        .unwrap();
    (id, dir)
}

/// Sessão encerrada, com `audio.flac`.
async fn completed(store: &SqliteSessionStore) -> (SessionId, PathBuf) {
    let (id, dir) = recording(store).await;
    crate::audio_codec::tests::sine_wav(&dir.join("audio.wav"), 16_000, 1, 1_600);
    store
        .finalize_session(id, started() + chrono::Duration::minutes(1))
        .await
        .unwrap();
    (id, dir)
}

fn texts(detail: &SessionDetail) -> Vec<&str> {
    detail.segments.iter().map(|s| s.text.as_str()).collect()
}

fn warned_files(detail: &SessionDetail) -> Vec<&str> {
    detail.warnings.iter().map(|w| w.file.as_str()).collect()
}

fn times(bookmarks: &[Bookmark]) -> Vec<u64> {
    bookmarks.iter().map(|b| b.timestamp_ms).collect()
}

/// Reescreve `metadata.audio.filename`.
fn set_audio_filename(dir: &Path, filename: &str) {
    let path = dir.join(METADATA_FILE);
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    json["audio"]["filename"] = filename.into();
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
}

#[tokio::test]
async fn detail_returns_everything_from_disk_and_round_trips_as_json() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = completed(&store).await;
    store
        .save_manual_notes(id, "versão antiga", None)
        .await
        .unwrap();
    // Editados por fora: vale o disco, não o índice.
    fs::write(dir.join(NOTES_FILE), "# Pauta do Obsidian").unwrap();
    fs::write(dir.join(SUMMARY_FILE), "Resumo editado").unwrap();
    let mut transcript: TranscriptFile =
        serde_json::from_slice(&fs::read(dir.join(TRANSCRIPT_JSON)).unwrap()).unwrap();
    transcript.segments[0].text = "do disco".into();
    fs::write(
        dir.join(TRANSCRIPT_JSON),
        serde_json::to_vec(&transcript).unwrap(),
    )
    .unwrap();
    let bookmark = store
        .add_bookmark(id, 500, Some("decisão".into()))
        .await
        .unwrap();

    let detail = store.get_session_detail(id).await.unwrap();

    assert_eq!(detail.metadata.title, "Detalhe");
    assert_eq!(detail.metadata.status, SessionStatus::Completed);
    assert_eq!(texts(&detail), ["do disco"]);
    assert_eq!(detail.summary.as_deref(), Some("Resumo editado"));
    assert_eq!(detail.bookmarks, [bookmark]);
    assert_eq!(detail.session_dir, dir);
    assert_eq!(detail.audio_path, Some(dir.join("audio.flac")));
    assert_eq!(detail.warnings, []);

    let json = serde_json::to_string(&detail).unwrap();
    let back: SessionDetail = serde_json::from_str(&json).unwrap();
    assert_eq!(serde_json::to_string(&back).unwrap(), json);

    // O SHA devolvido é o que `save_manual_notes` aceita, e deixa de valer depois de uma edição.
    let notes = detail.notes.unwrap();
    assert_eq!(notes.markdown, "# Pauta do Obsidian");
    store
        .save_manual_notes(id, "nova", Some(&notes.sha256))
        .await
        .unwrap();
    assert!(matches!(
        store
            .save_manual_notes(id, "outra", Some(&notes.sha256))
            .await,
        Err(StorageError::Conflict(_))
    ));
}

#[tokio::test]
async fn detail_of_an_unknown_session_is_an_error() {
    let root = tempfile::tempdir().unwrap();
    let ghost = Uuid::new_v4();
    let store = store(root.path());
    assert!(matches!(
        store.get_session_detail(ghost).await,
        Err(StorageError::SessionNotFound(id)) if id == ghost
    ));
    assert!(matches!(
        store.add_bookmark(ghost, 0, None).await,
        Err(StorageError::SessionNotFound(id)) if id == ghost
    ));
}

#[tokio::test]
async fn detail_uses_the_index_while_recording_and_without_transcript_json() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = recording(&store).await;
    fs::write(dir.join("audio.wav.part"), b"RIFF").unwrap();

    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.metadata.status, SessionStatus::Recording);
    assert_eq!(texts(&detail), ["do índice"]);
    assert_eq!(detail.notes, None);
    assert_eq!(detail.summary, None);
    assert_eq!(detail.bookmarks, []);
    assert_eq!(detail.audio_path, None);
    assert_eq!(detail.warnings, [], "arquivo ausente não é problema");

    // Um `transcript.json` durante a gravação não esconde o que já está no índice.
    let stale = TranscriptFile {
        schema_version: 1,
        session_id: id,
        speakers: Default::default(),
        segments: Vec::new(),
    };
    fs::write(
        dir.join(TRANSCRIPT_JSON),
        serde_json::to_vec(&stale).unwrap(),
    )
    .unwrap();
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(texts(&detail), ["do índice"]);

    let (id, dir) = completed(&store).await;
    fs::remove_file(dir.join(TRANSCRIPT_JSON)).unwrap();
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(texts(&detail), ["do índice"]);
    assert_eq!(detail.warnings, []);
}

#[tokio::test]
async fn corrupted_files_become_warnings_and_the_rest_comes_back() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = completed(&store).await;
    fs::write(dir.join(METADATA_FILE), b"{ quebrado").unwrap();
    fs::write(dir.join(TRANSCRIPT_JSON), b"").unwrap();
    fs::write(dir.join(BOOKMARKS_FILE), b"[1, 2").unwrap();
    fs::write(dir.join(NOTES_FILE), b"pauta \xFF fim").unwrap();
    fs::create_dir(dir.join(SUMMARY_FILE)).unwrap();

    let detail = store.get_session_detail(id).await.unwrap();

    // Metadados e segmentos vêm do índice.
    assert_eq!(detail.metadata.session_id, id);
    assert_eq!(detail.metadata.title, "Detalhe");
    assert_eq!(detail.metadata.started_at, started());
    assert_eq!(detail.metadata.capture_mode, CaptureMode::MicOnly);
    assert_eq!(detail.metadata.status, SessionStatus::Completed);
    assert_eq!(detail.metadata.attendees, ["Ana"]);
    assert_eq!(detail.metadata.tags, ["q4"]);
    assert_eq!(texts(&detail), ["do índice"]);
    assert_eq!(detail.audio_path, Some(dir.join("audio.flac")));
    // Notas que não são UTF-8: nem texto com perda, nem um SHA que deixaria salvar por cima.
    assert_eq!(detail.notes, None);
    assert_eq!(detail.summary, None);
    assert_eq!(detail.bookmarks, []);
    assert_eq!(
        warned_files(&detail),
        [
            METADATA_FILE,
            TRANSCRIPT_JSON,
            NOTES_FILE,
            SUMMARY_FILE,
            BOOKMARKS_FILE
        ]
    );
}

#[tokio::test]
async fn missing_metadata_or_whole_folder_falls_back_to_the_index() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = completed(&store).await;
    fs::remove_file(dir.join(METADATA_FILE)).unwrap();
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.metadata.title, "Detalhe");
    assert_eq!(warned_files(&detail), [METADATA_FILE]);

    fs::remove_dir_all(&dir).unwrap();
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(texts(&detail), ["do índice"]);
    assert_eq!(detail.audio_path, None);
    // Marcar não recria a pasta apagada.
    assert!(store.add_bookmark(id, 1, None).await.is_err());
    assert!(!dir.exists());
}

#[tokio::test]
async fn an_empty_expected_sha_only_saves_notes_where_nothing_exists() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = completed(&store).await;
    let path = dir.join(NOTES_FILE);
    let is_conflict = |r: Result<String, StorageError>| matches!(r, Err(StorageError::Conflict(_)));

    // A tela abriu sem notas, e só o primeiro salvamento encontra o caminho vazio.
    assert_eq!(store.get_session_detail(id).await.unwrap().notes, None);
    let sha = store
        .save_manual_notes(id, "primeira", Some(""))
        .await
        .unwrap();
    assert!(is_conflict(
        store.save_manual_notes(id, "segunda", Some("")).await
    ));
    assert_eq!(fs::read(&path).unwrap(), b"primeira");
    store
        .save_manual_notes(id, "segunda", Some(&sha))
        .await
        .unwrap();

    // Notas que não são UTF-8 chegam à tela como `None`: os bytes originais sobrevivem.
    fs::write(&path, b"pauta \xFF fim").unwrap();
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.notes, None);
    assert_eq!(warned_files(&detail), [NOTES_FILE]);
    assert!(is_conflict(
        store.save_manual_notes(id, "por cima", Some("")).await
    ));
    assert_eq!(fs::read(&path).unwrap(), b"pauta \xFF fim");

    // Um arquivo vazio existe; `None` continua sem verificar nada.
    fs::write(&path, b"").unwrap();
    assert!(is_conflict(
        store.save_manual_notes(id, "x", Some("")).await
    ));
    store.save_manual_notes(id, "forçada", None).await.unwrap();
    assert_eq!(fs::read(&path).unwrap(), "forçada".as_bytes());
}

#[cfg(unix)]
#[tokio::test]
async fn broken_symlinks_are_warned_about_and_not_replaced() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = completed(&store).await;
    let names = [METADATA_FILE, TRANSCRIPT_JSON, NOTES_FILE, SUMMARY_FILE];
    for name in names {
        let _ = fs::remove_file(dir.join(name));
        std::os::unix::fs::symlink(root.path().join("nao-existe"), dir.join(name)).unwrap();
    }

    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.notes, None);
    assert_eq!(detail.summary, None);
    assert_eq!(detail.metadata.title, "Detalhe");
    assert_eq!(texts(&detail), ["do índice"]);
    assert_eq!(warned_files(&detail), names);

    assert!(matches!(
        store.save_manual_notes(id, "x", Some("")).await,
        Err(StorageError::Conflict(_))
    ));
    assert!(dir.join(NOTES_FILE).is_symlink());
}

#[tokio::test]
async fn missing_recordings_folder_falls_back_to_the_index() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = completed(&store).await;
    let recordings = root.path().join("recordings");
    fs::rename(&recordings, root.path().join("desmontado")).unwrap();

    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.metadata.title, "Detalhe");
    assert_eq!(texts(&detail), ["do índice"]);
    assert_eq!(detail.audio_path, None);
    assert_eq!(warned_files(&detail), [METADATA_FILE]);
    assert!(store.add_bookmark(id, 1, None).await.is_err());
    assert!(!dir.exists());

    // O mesmo com `recordings` ligada a um disco que não está montado.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.path().join("nao-montado"), &recordings).unwrap();
        let detail = store.get_session_detail(id).await.unwrap();
        assert_eq!(texts(&detail), ["do índice"]);
        assert_eq!(warned_files(&detail), [METADATA_FILE]);
    }
}

#[tokio::test]
async fn files_of_another_session_are_not_mixed_in() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (other, other_dir) = completed(&store).await;
    store.add_bookmark(other, 9, None).await.unwrap();
    let (id, dir) = completed(&store).await;
    for name in [METADATA_FILE, TRANSCRIPT_JSON, BOOKMARKS_FILE] {
        fs::copy(other_dir.join(name), dir.join(name)).unwrap();
    }

    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.metadata.session_id, id);
    assert!(detail.segments.iter().all(|s| s.session_id == id));
    assert_eq!(detail.bookmarks, []);
    assert_eq!(
        warned_files(&detail),
        [METADATA_FILE, TRANSCRIPT_JSON, BOOKMARKS_FILE]
    );
}

#[tokio::test]
async fn hostile_audio_names_never_leave_the_session_folder() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = completed(&store).await;
    let outside = root.path().join("fora.flac");
    fs::write(&outside, b"segredo").unwrap();
    fs::write(dir.parent().unwrap().join("vizinho.flac"), b"x").unwrap();
    fs::create_dir(dir.join("exports")).unwrap();
    fs::write(dir.join("exports/a.flac"), b"x").unwrap();

    for name in [
        "../vizinho.flac",
        outside.to_str().unwrap(),
        "exports/a.flac",
        "exports/../audio.flac",
        "./audio.flac",
        "audio.flac/",
        "..",
        "",
        "metadata.json",
        "audio.wav.part",
    ] {
        set_audio_filename(&dir, name);
        let detail = store.get_session_detail(id).await.unwrap();
        assert_eq!(detail.audio_path, None, "{name:?}");
        assert_eq!(warned_files(&detail), ["audio"], "{name:?}");
    }

    // Nome bom de um arquivo que sumiu (crash depois da conversão): vale o áudio que está na pasta.
    set_audio_filename(&dir, "audio.wav");
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.audio_path, Some(dir.join("audio.flac")));
    assert_eq!(detail.warnings, []);
}

#[cfg(unix)]
#[tokio::test]
async fn symlinks_out_of_the_workspace_are_not_followed() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = completed(&store).await;
    for name in ["audio.flac", TRANSCRIPT_JSON, NOTES_FILE, BOOKMARKS_FILE] {
        let target = outside.path().join(name);
        fs::write(&target, b"segredo").unwrap();
        let _ = fs::remove_file(dir.join(name));
        symlink(&target, dir.join(name)).unwrap();
    }

    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.audio_path, None);
    assert_eq!(detail.notes, None);
    assert_eq!(texts(&detail), ["do índice"]);
    assert_eq!(
        warned_files(&detail),
        [TRANSCRIPT_JSON, NOTES_FILE, BOOKMARKS_FILE, "audio"]
    );
    assert!(store.add_bookmark(id, 1, None).await.is_err());
    assert_eq!(
        fs::read(outside.path().join(BOOKMARKS_FILE)).unwrap(),
        b"segredo"
    );

    // Link para outro arquivo da própria pasta também não é "um arquivo real".
    fs::remove_file(dir.join("audio.flac")).unwrap();
    fs::write(dir.join("real.flac"), b"x").unwrap();
    symlink(dir.join("real.flac"), dir.join("audio.flac")).unwrap();
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.audio_path, None);

    // A pasta inteira trocada por um link para fora.
    let (id, dir) = completed(&store).await;
    let moved = outside.path().join("sessao");
    fs::rename(&dir, &moved).unwrap();
    symlink(&moved, &dir).unwrap();
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.audio_path, None);
    assert!(warned_files(&detail).contains(&"audio"));
    assert!(store.add_bookmark(id, 1, None).await.is_err());
    assert!(!moved.join(BOOKMARKS_FILE).exists());
}

#[cfg(unix)]
#[tokio::test]
async fn recordings_linked_to_another_disk_keep_working() {
    let root = tempfile::tempdir().unwrap();
    let disk = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(disk.path(), root.path().join("recordings")).unwrap();
    let store = store(root.path());
    let (id, dir) = completed(&store).await;
    store.add_bookmark(id, 1, None).await.unwrap();

    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.audio_path, Some(dir.join("audio.flac")));
    assert_eq!(times(&detail.bookmarks), [1]);
    assert_eq!(detail.warnings, []);
}

#[tokio::test]
async fn bookmarks_are_kept_in_time_order_during_and_after_the_recording() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = recording(&store).await;

    let first = store
        .add_bookmark(id, 5_000, Some("  decisão  ".into()))
        .await
        .unwrap();
    assert_eq!(first.label.as_deref(), Some("decisão"));
    let blank = store
        .add_bookmark(id, 1_000, Some("  ".into()))
        .await
        .unwrap();
    assert_eq!(blank.label, None);
    store
        .finalize_session(id, started() + chrono::Duration::minutes(1))
        .await
        .unwrap();
    let tie = store
        .add_bookmark(id, 5_000, Some("empate".into()))
        .await
        .unwrap();
    let middle = store.add_bookmark(id, 3_000, None).await.unwrap();

    let file: BookmarksFile =
        serde_json::from_slice(&fs::read(dir.join(BOOKMARKS_FILE)).unwrap()).unwrap();
    assert_eq!(file.schema_version, 1);
    assert_eq!(file.session_id, id);
    assert_eq!(file.bookmarks, [blank, middle, first, tie]);
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.bookmarks, file.bookmarks);
}

#[tokio::test]
async fn unreadable_bookmarks_file_is_an_error_and_is_never_overwritten() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = completed(&store).await;
    let path = dir.join(BOOKMARKS_FILE);
    let future =
        format!(r#"{{"schema_version": 2, "session_id": "{id}", "bookmarks": [], "extra": 1}}"#);
    let truncated = format!(r#"{{"schema_version": 1, "session_id": "{id}", "bookm"#);

    for content in ["", "null", "{}", truncated.as_str(), future.as_str()] {
        fs::write(&path, content).unwrap();
        let err = store.add_bookmark(id, 1, None).await.unwrap_err();
        assert!(
            matches!(&err, StorageError::CorruptedFile(m) if m.contains(BOOKMARKS_FILE)),
            "{content:?}: {err}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
        let detail = store.get_session_detail(id).await.unwrap();
        assert_eq!(warned_files(&detail), [BOOKMARKS_FILE], "{content:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_calls_do_not_lose_bookmarks() {
    let root = tempfile::tempdir().unwrap();
    let first = store(root.path());
    let (id, _) = recording(&first).await;
    // Dois stores independentes sobre o mesmo workspace: só a trava de arquivo os une.
    let stores = [first.clone(), store(root.path())];

    let tasks: Vec<_> = (0..40u64)
        .map(|i| {
            let store = stores[(i % 2) as usize].clone();
            tokio::spawn(async move { store.add_bookmark(id, i, None).await.unwrap() })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }

    let detail = first.get_session_detail(id).await.unwrap();
    assert_eq!(times(&detail.bookmarks), (0..40).collect::<Vec<_>>());
}

const CHILD_ROOT: &str = "KAGE_TEST_BOOKMARK_ROOT";
const CHILD_SESSION: &str = "KAGE_TEST_BOOKMARK_SESSION";
const CHILD_BASE: &str = "KAGE_TEST_BOOKMARK_BASE";
const PER_CHILD: u64 = 10;

/// Corpo dos processos filhos de `concurrent_processes_do_not_lose_bookmarks`; sozinho, não faz nada.
#[tokio::test]
async fn bookmark_child_process() {
    let Ok(root) = std::env::var(CHILD_ROOT) else {
        return;
    };
    let id: SessionId = std::env::var(CHILD_SESSION).unwrap().parse().unwrap();
    let base: u64 = std::env::var(CHILD_BASE).unwrap().parse().unwrap();
    let store = store(Path::new(&root));
    for i in 0..PER_CHILD {
        store.add_bookmark(id, base + i, None).await.unwrap();
    }
}

#[tokio::test]
async fn concurrent_processes_do_not_lose_bookmarks() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, _) = recording(&store).await;

    let children: Vec<_> = (0..4u64)
        .map(|n| {
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "session_detail::tests::bookmark_child_process"])
                .env(CHILD_ROOT, root.path())
                .env(CHILD_SESSION, id.to_string())
                .env(CHILD_BASE, (n * PER_CHILD).to_string())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }

    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(
        times(&detail.bookmarks),
        (0..4 * PER_CHILD).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn finalize_and_replace_transcript_preserve_bookmarks() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = recording(&store).await;
    store
        .add_bookmark(id, 700, Some("antes do fim".into()))
        .await
        .unwrap();
    let saved = fs::read(dir.join(BOOKMARKS_FILE)).unwrap();

    store
        .finalize_session(id, started() + chrono::Duration::minutes(1))
        .await
        .unwrap();
    assert_eq!(fs::read(dir.join(BOOKMARKS_FILE)).unwrap(), saved);

    store
        .replace_transcript(id, &[seg(id, 0, "retranscrito")])
        .await
        .unwrap();
    assert_eq!(fs::read(dir.join(BOOKMARKS_FILE)).unwrap(), saved);
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(texts(&detail), ["retranscrito"]);
    assert_eq!(times(&detail.bookmarks), [700]);
}

#[tokio::test]
async fn crash_recovery_preserves_bookmarks_even_without_the_index() {
    let root = tempfile::tempdir().unwrap();
    let new_root = tempfile::tempdir().unwrap();
    let (id, rel, saved) = {
        let store = store(root.path());
        let (id, dir) = recording(&store).await;
        store.add_bookmark(id, 700, None).await.unwrap();
        // Estado de um SIGKILL: áudio parcial e um marcador que não chegou ao `rename`.
        fs::write(dir.join("audio.wav.part"), truncated_wav(16_000, 1, 32_000)).unwrap();
        fs::write(dir.join(".bookmarks.json.tmp.999.abcd1234"), b"lixo").unwrap();
        let rel = dir.strip_prefix(root.path()).unwrap().to_path_buf();
        (id, rel, fs::read(dir.join(BOOKMARKS_FILE)).unwrap())
    };
    // Índice perdido: a sessão é reindexada a partir da pasta.
    fs::rename(
        root.path().join("recordings"),
        new_root.path().join("recordings"),
    )
    .unwrap();

    let store = store(new_root.path());
    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.orphaned_sessions_reindexed, 1);
    assert_eq!(report.interrupted_sessions_recovered, 1);
    assert_eq!(report.temp_files_cleaned, 1);

    let dir = new_root.path().join(rel);
    assert_eq!(fs::read(dir.join(BOOKMARKS_FILE)).unwrap(), saved);
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.metadata.status, SessionStatus::Recovered);
    assert_eq!(times(&detail.bookmarks), [700]);
    assert_eq!(detail.audio_path, Some(dir.join("audio.flac")));
}

#[tokio::test]
async fn recovery_leaves_corrupted_bookmarks_and_in_flight_writes_alone() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (id, dir) = recording(&store).await;
    fs::write(dir.join(BOOKMARKS_FILE), b"quebrado").unwrap();
    let in_flight = dir.join(".bookmarks.json.tmp.1.abcd1234");
    fs::write(&in_flight, b"{}").unwrap();

    // Outro processo com a trava está entre criar o temporário e renomeá-lo.
    let guard = try_lock(&paths(root.path())).unwrap().unwrap();
    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.interrupted_sessions_recovered, 1);
    assert_eq!(report.temp_files_cleaned, 0);
    assert!(in_flight.exists());

    drop(guard);
    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.temp_files_cleaned, 1);
    assert!(!in_flight.exists());
    assert_eq!(fs::read(dir.join(BOOKMARKS_FILE)).unwrap(), b"quebrado");
    assert_eq!(
        warned_files(&store.get_session_detail(id).await.unwrap()),
        [BOOKMARKS_FILE]
    );
}
