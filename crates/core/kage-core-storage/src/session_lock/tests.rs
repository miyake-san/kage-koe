//! Os testes `*_process*` usam processos de verdade: o binário de teste chama a si mesmo com
//! [`ROLE`] no ambiente, e [`child_process`] faz o papel pedido.

use std::process::{Child, Command};

use chrono::{DateTime, TimeZone, Utc};
use kage_core_bus::{AudioChannelSource, CaptureMode, SessionMetadata, TranscriptSegment};
use uuid::Uuid;

use super::*;
use crate::audio_codec::tests::sine_wav;
use crate::paths::RuntimeMode;
use crate::recovery::test_support::truncated_wav;
use crate::{RecoveryReport, SessionStatus, SessionStore, SqliteSessionStore};

const ROLE: &str = "KAGE_TEST_LOCK_ROLE";
const ROOT: &str = "KAGE_TEST_LOCK_ROOT";
const SESSION: &str = "KAGE_TEST_LOCK_SESSION";
/// Nome dos arquivos de sinal deste filho.
const NAME: &str = "KAGE_TEST_LOCK_NAME";
/// Folga para a máquina carregada.
const LIMIT: Duration = Duration::from_secs(120);
/// Quantas vezes cada processo precisa ser dono.
const CONTENDER_ROUNDS: usize = 1_000;

fn paths(root: &Path) -> WorkspacePaths {
    WorkspacePaths::from_root(RuntimeMode::Portable, root.to_path_buf())
}

/// Store com as configurações de produção (`.part` protegido por 30 s).
fn store(root: &Path) -> SqliteSessionStore {
    SqliteSessionStore::open(paths(root)).unwrap()
}

/// Sem a proteção por data: o que sobra é só a trava.
fn store_without_grace(root: &Path) -> SqliteSessionStore {
    store(root).with_active_part_grace(Duration::ZERO)
}

fn started() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 29, 9, 0, 0).unwrap()
}

fn segment(id: SessionId, text: &str) -> TranscriptSegment {
    TranscriptSegment {
        session_id: id,
        start_ms: 0,
        end_ms: 1_000,
        channel: AudioChannelSource::LocalMic,
        speaker_id: None,
        text: text.into(),
        is_final: true,
        provider: "test".into(),
        confidence: None,
        language: None,
    }
}

async fn create(store: &SqliteSessionStore, id: SessionId) -> PathBuf {
    let meta = SessionMetadata::default();
    let dir = store
        .create_session(id, CaptureMode::MicOnly, started(), &meta)
        .await
        .unwrap();
    store.append_segments(&[segment(id, "fala")]).await.unwrap();
    dir
}

async fn status(store: &SqliteSessionStore, id: SessionId) -> SessionStatus {
    store.get_session_detail(id).await.unwrap().metadata.status
}

fn lock_files(root: &Path) -> usize {
    fs::read_dir(paths(root).system_dir.join(LOCKS_DIR)).map_or(0, Iterator::count)
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !done() {
        assert!(Instant::now() < deadline, "não aconteceu: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_file(path: &Path) {
    wait_until(&path.display().to_string(), || path.exists());
}

/// Cria um sinal já com o conteúdo inteiro.
fn signal(path: &Path, content: &str) {
    crate::atomic_write_bytes(path, content.as_bytes()).unwrap();
}

/// Um processo filho, morto (`SIGKILL`) se o teste terminar antes dele.
struct Process(Child);

impl Process {
    fn spawn(role: &str, name: &str, root: &Path, id: SessionId) -> Self {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "session_lock::tests::child_process"])
            .env(ROLE, role)
            .env(NAME, name)
            .env(ROOT, root)
            .env(SESSION, id.to_string())
            .spawn()
            .unwrap();
        Self(child)
    }

    fn sigkill(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }

    fn assert_success(&mut self) {
        assert!(self.0.wait().unwrap().success());
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Corpo dos processos filhos; sozinho, não faz nada.
#[tokio::test]
async fn child_process() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let root = PathBuf::from(std::env::var_os(ROOT).unwrap());
    let id: SessionId = std::env::var(SESSION).unwrap().parse().unwrap();
    let name = std::env::var(NAME).unwrap();
    let (ready, go) = (root.join(format!("{name}.ready")), root.join("go"));
    match role.as_str() {
        // Uma sessão viva sem `.part`: a transcrição final ou o `transcribe` de um arquivo.
        "live" => {
            let store = store(&root);
            let lease = store.hold_session(id).unwrap();
            create(&store, id).await;
            signal(&ready, "");
            wait_file(&go);
            store.finalize_session(id, Utc::now()).await.unwrap();
            drop(lease);
        }
        // Finaliza uma sessão com áudio: a conversão leva alguns segundos.
        "flac" => {
            let store = store(&root);
            let _lease = store.hold_session(id).unwrap();
            let dir = create(&store, id).await;
            sine_wav(&dir.join("audio.wav"), 48_000, 2, 48_000 * 60);
            let done = store.finalize_session(id, Utc::now()).await.unwrap();
            assert_eq!(done.audio_conversion_error, None);
        }
        // Dono com um processo filho próprio, como o worker do Whisper.
        "parent" => {
            let store = store(&root);
            let _lease = store.hold_session(id).unwrap();
            create(&store, id).await;
            let mut worker = Command::new("/bin/sleep").arg("60").spawn().unwrap();
            signal(&ready, &worker.id().to_string());
            worker.wait().unwrap();
        }
        "recover" => {
            let store = store_without_grace(&root);
            signal(&ready, "");
            wait_file(&go);
            let report = store.recover_on_startup().await.unwrap();
            let report = serde_json::to_string(&report).unwrap();
            signal(&root.join(format!("{name}.report")), &report);
        }
        // Disputa a trava; `inside` só pode existir uma vez por dono.
        "contend" => {
            let paths = paths(&root);
            let inside = root.join("inside");
            signal(&ready, "");
            wait_file(&go);
            // A trava não é justa: cada um insiste até a sua cota, por mais que perca a vez.
            let deadline = Instant::now() + LIMIT;
            let mut owned = 0;
            while owned < CONTENDER_ROUNDS {
                let Some(lease) = try_hold(&paths, id).unwrap() else {
                    assert!(Instant::now() < deadline, "{name}: dono só {owned} vezes");
                    std::thread::sleep(Duration::from_micros(20));
                    continue;
                };
                File::create_new(&inside).expect("dois donos ao mesmo tempo");
                fs::remove_file(&inside).unwrap();
                drop(lease);
                owned += 1;
            }
        }
        other => panic!("papel desconhecido: {other}"),
    }
}

// === Dois processos ===

#[tokio::test]
async fn a_live_session_of_another_process_without_part_is_left_alone() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let mut owner = Process::spawn("live", "dono", root.path(), id);
    wait_file(&root.path().join("dono.ready"));

    let store = store_without_grace(root.path());
    let dir = store.get_session_detail(id).await.unwrap().session_dir;
    let temp = dir.join(".metadata.json.tmp.1.abcd1234");
    fs::write(&temp, b"{}").unwrap();
    let before = fs::read(dir.join("metadata.json")).unwrap();

    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.sessions_in_use, std::slice::from_ref(&dir));
    assert_eq!(report.interrupted_sessions_recovered, 0);
    assert_eq!(report.temp_files_cleaned, 0);
    assert_eq!(report.failed_sessions, []);
    assert!(temp.exists());
    assert_eq!(fs::read(dir.join("metadata.json")).unwrap(), before);
    assert_eq!(status(&store, id).await, SessionStatus::Recording);

    signal(&root.path().join("go"), "");
    owner.assert_success();
    assert_eq!(status(&store, id).await, SessionStatus::Completed);
    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.sessions_in_use, Vec::<PathBuf>::new());
    assert_eq!(report.temp_files_cleaned, 1);
    assert_eq!(status(&store, id).await, SessionStatus::Completed);
}

#[tokio::test]
async fn a_flac_conversion_of_another_process_is_not_disturbed() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let mut owner = Process::spawn("flac", "dono", root.path(), id);
    let temp = wait_flac_temp(root.path());

    let store = store_without_grace(root.path());
    let report = store.recover_on_startup().await.unwrap();
    let dir = temp.parent().unwrap();
    assert!(temp.exists(), "o temporário sumiu ou a conversão já acabou");
    assert_eq!(report.sessions_in_use, [dir]);
    assert_eq!(report.temp_files_cleaned, 0);

    // O filho confere que a conversão terminou sem erro.
    owner.assert_success();
    assert_eq!(status(&store, id).await, SessionStatus::Completed);
    assert!(dir.join("audio.flac").exists() && !dir.join("audio.wav").exists());
}

/// Espera a conversão começar e devolve o temporário dela.
fn wait_flac_temp(root: &Path) -> PathBuf {
    let month = paths(root).recordings_dir.join("2026/12");
    let mut found = None;
    wait_until("conversão para FLAC", || {
        found = fs::read_dir(&month)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|session| fs::read_dir(session.path()).ok())
            .flatten()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.to_string_lossy().contains(".audio.flac.tmp."));
        found.is_some()
    });
    found.unwrap()
}

/// Morto no meio da conversão: a recuperação trata a sessão logo depois, com a configuração de
/// produção, e leva embora o FLAC pela metade.
#[tokio::test]
async fn a_process_killed_while_converting_is_recovered_right_away() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let mut owner = Process::spawn("flac", "dono", root.path(), id);
    let temp = wait_flac_temp(root.path());
    owner.sigkill();
    assert!(temp.exists(), "a conversão acabou antes do SIGKILL");
    assert_eq!(lock_files(root.path()), 1, "a trava do morto fica no disco");

    let store = store(root.path());
    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.interrupted_sessions_recovered, 1);
    assert_eq!(report.temp_files_cleaned, 1);
    assert_eq!(report.sessions_in_use, Vec::<PathBuf>::new());
    assert!(!temp.exists());
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.metadata.status, SessionStatus::Recovered);
    assert_eq!(detail.metadata.duration_ms, 60_000);
    assert!(detail.audio_path.unwrap().ends_with("audio.flac"));
    #[cfg(unix)]
    assert_eq!(lock_files(root.path()), 0);
}

/// Com `.part`, um processo morto espera a proteção por data, e só ela.
#[tokio::test]
async fn a_killed_process_with_a_part_waits_only_for_the_age_of_the_part() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let mut owner = Process::spawn("live", "dono", root.path(), id);
    wait_file(&root.path().join("dono.ready"));
    let store = store(root.path());
    let dir = store.get_session_detail(id).await.unwrap().session_dir;
    let part = dir.join("audio.wav.part");
    fs::write(&part, truncated_wav(16_000, 1, 32_000)).unwrap();
    owner.sigkill();

    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.skipped_active_parts, std::slice::from_ref(&part));
    assert_eq!(report.interrupted_sessions_recovered, 0);

    age(&part);
    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.audio_headers_repaired, 1);
    assert_eq!(report.interrupted_sessions_recovered, 1);
}

#[cfg(unix)]
#[tokio::test]
async fn a_child_that_outlives_the_owner_process_does_not_keep_the_lock() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let mut owner = Process::spawn("parent", "dono", root.path(), id);
    let ready = root.path().join("dono.ready");
    wait_file(&ready);
    let worker = fs::read_to_string(&ready).unwrap();
    let kill = |signal: &str| {
        let status = Command::new("/bin/kill").args([signal, &worker]).status();
        status.unwrap().success()
    };
    let store = store(root.path());
    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.sessions_in_use.len(), 1);

    owner.sigkill();
    let report = store.recover_on_startup().await.unwrap();
    let worker_was_alive = kill("-0");
    kill("-9");
    assert!(worker_was_alive, "o teste precisa do filho vivo");
    assert_eq!(report.interrupted_sessions_recovered, 1);
}

#[tokio::test]
async fn simultaneous_recoveries_in_several_processes_treat_each_session_once() {
    const SESSIONS: usize = 6;
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let mut ids = Vec::new();
    for _ in 0..SESSIONS {
        let id = Uuid::new_v4();
        let dir = create(&store, id).await;
        sine_wav(&dir.join("audio.wav.part"), 48_000, 1, 48_000);
        ids.push(id);
    }
    let names = ["a", "b", "c", "d"];
    let mut processes = names.map(|n| Process::spawn("recover", n, root.path(), Uuid::nil()));
    for name in names {
        wait_file(&root.path().join(format!("{name}.ready")));
    }
    signal(&root.path().join("go"), "");
    for process in &mut processes {
        process.assert_success();
    }

    let reports = names.map(|name| {
        let bytes = fs::read(root.path().join(format!("{name}.report"))).unwrap();
        serde_json::from_slice::<RecoveryReport>(&bytes).unwrap()
    });
    let total = |count: fn(&RecoveryReport) -> usize| reports.iter().map(count).sum::<usize>();
    assert_eq!(total(|r| r.failed_sessions.len()), 0, "{reports:?}");
    assert_eq!(total(|r| r.audio_headers_repaired), SESSIONS);
    assert_eq!(total(|r| r.interrupted_sessions_recovered), SESSIONS);
    for id in ids {
        let detail = store.get_session_detail(id).await.unwrap();
        assert_eq!(detail.metadata.status, SessionStatus::Recovered);
        assert_eq!(detail.metadata.duration_ms, 1_000);
        assert_eq!(detail.segments.len(), 1);
        assert!(detail.audio_path.unwrap().ends_with("audio.flac"));
    }
    #[cfg(unix)]
    assert_eq!(lock_files(root.path()), 0);
}

/// Apagar o arquivo ao soltar não pode dar dois donos: um com o arquivo antigo, outro com o novo.
#[test]
fn processes_fighting_for_the_lock_never_own_it_together() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let names = ["a", "b", "c", "d"];
    let mut processes = names.map(|n| Process::spawn("contend", n, root.path(), id));
    for name in names {
        wait_file(&root.path().join(format!("{name}.ready")));
    }
    signal(&root.path().join("go"), "");
    for process in &mut processes {
        process.assert_success();
    }
    #[cfg(unix)]
    assert_eq!(lock_files(root.path()), 0);
}

// === No mesmo processo ===

/// Leva a data de `path` para além da proteção de 30 s.
fn age(path: &Path) {
    let old = std::time::SystemTime::now() - Duration::from_secs(120);
    let file = OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(old).unwrap();
}

#[tokio::test]
async fn the_same_store_recovers_the_session_once_every_clone_of_the_lease_is_gone() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let id = Uuid::new_v4();
    let lease = store.hold_session(id).unwrap();
    let dir = create(&store, id).await;
    assert!(matches!(
        store.hold_session(id),
        Err(StorageError::Conflict(_))
    ));

    let clone = lease.clone();
    drop(lease);
    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.sessions_in_use, [dir]);

    drop(clone);
    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.interrupted_sessions_recovered, 1);
    assert_eq!(status(&store, id).await, SessionStatus::Recovered);
}

/// Uma sessão com um minuto de áudio, cuja conversão leva alguns segundos.
async fn create_with_audio(store: &SqliteSessionStore, id: SessionId) -> PathBuf {
    let dir = create(store, id).await;
    sine_wav(&dir.join("audio.wav"), 48_000, 2, 48_000 * 60);
    dir
}

/// Depois de quem finalizava ser cancelado no meio da conversão: ninguém toca na sessão até ela
/// acabar, e então a recuperação a fecha com o áudio inteiro.
async fn assert_in_use_until_converted(root: &Path, id: SessionId, temp: &Path) {
    let dir = temp.parent().unwrap();
    let other = store_without_grace(root);
    let held = other.hold_session(id);
    let report = other.recover_on_startup().await.unwrap();
    assert!(temp.exists(), "o temporário sumiu ou a conversão já acabou");
    assert!(matches!(held, Err(StorageError::Conflict(_))), "{held:?}");
    assert_eq!(report.sessions_in_use, [dir]);
    assert_eq!(report.temp_files_cleaned, 0);

    wait_until("fim da conversão", || other.hold_session(id).is_ok());
    assert!(dir.join("audio.flac").exists() && !dir.join("audio.wav").exists());
    assert_eq!(status(&other, id).await, SessionStatus::Recording);
    let report = other.recover_on_startup().await.unwrap();
    assert_eq!(report.failed_sessions, []);
    assert_eq!(report.temp_files_cleaned, 0);
    assert_eq!(report.interrupted_sessions_recovered, 1);
    let detail = other.get_session_detail(id).await.unwrap();
    assert_eq!(detail.metadata.status, SessionStatus::Recovered);
    assert_eq!(detail.metadata.duration_ms, 60_000);
    assert_eq!(detail.segments.len(), 1);
    assert!(detail.audio_path.unwrap().ends_with("audio.flac"));
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_who_finalizes_keeps_the_session_in_use_until_the_audio_is_converted() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let store = store(root.path());
    let lease = store.hold_session(id).unwrap();
    create_with_audio(&store, id).await;
    // O lease é da tarefa, como o da gravação: some junto com ela.
    let finalizing = tokio::spawn(async move {
        let _lease = lease;
        store.finalize_session(id, Utc::now()).await
    });
    let temp = wait_flac_temp(root.path());
    finalizing.abort();
    assert!(finalizing.await.unwrap_err().is_cancelled());
    assert_in_use_until_converted(root.path(), id, &temp).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_recovery_keeps_the_session_in_use_until_the_audio_is_converted() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let store = store(root.path());
    create_with_audio(&store, id).await;
    let recovering = tokio::spawn(async move { store.recover_on_startup().await });
    let temp = wait_flac_temp(root.path());
    recovering.abort();
    assert!(recovering.await.unwrap_err().is_cancelled());
    assert_in_use_until_converted(root.path(), id, &temp).await;
}

/// Quem ainda tem a trava refaz a finalização cancelada: ela espera a conversão anterior.
#[tokio::test(flavor = "multi_thread")]
async fn finalizing_again_after_a_cancellation_waits_for_the_first_conversion() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4();
    let store = store(root.path());
    let _lease = store.hold_session(id).unwrap();
    let dir = create_with_audio(&store, id).await;
    let first = tokio::spawn({
        let store = store.clone();
        async move { store.finalize_session(id, Utc::now()).await }
    });
    let temp = wait_flac_temp(root.path());
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());

    let again = tokio::spawn({
        let store = store.clone();
        async move { store.finalize_session(id, Utc::now()).await }
    });
    let mut temps = std::collections::BTreeSet::from([temp]);
    while !again.is_finished() {
        let names = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path());
        temps.extend(names.filter(|p| p.to_string_lossy().contains(".audio.flac.tmp.")));
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let done = again.await.unwrap().unwrap();
    assert_eq!(temps.len(), 1, "duas conversões: {temps:?}");
    assert_eq!(done.audio_conversion_error, None);
    assert_eq!(done.status, SessionStatus::Completed);
    assert!(done.audio_path.unwrap().ends_with("audio.flac"));
}

/// Quem abriu o arquivo antes de o dono apagá-lo consegue travá-lo, mas percebe que não é o atual.
#[cfg(unix)]
#[test]
fn a_waiter_with_the_deleted_file_tries_again_instead_of_becoming_a_second_owner() {
    let root = tempfile::tempdir().unwrap();
    let paths = paths(root.path());
    let id = Uuid::new_v4();
    let path = lock_path(&paths, id);
    let first = try_hold(&paths, id).unwrap().unwrap();
    let late = File::open(&path).unwrap();
    drop(first);
    let _second = try_hold(&paths, id).unwrap().unwrap();

    late.try_lock().expect("o arquivo antigo está livre");
    assert!(!is_current(&late, &path));
}

#[tokio::test]
async fn a_folder_being_created_and_recent_temps_are_kept_and_old_ones_are_cleaned() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let id = Uuid::new_v4();
    let session = create(&store, id).await;
    store.finalize_session(id, Utc::now()).await.unwrap();
    // Sem `metadata.json`: outro processo está entre criar a pasta e escrever nela.
    let creating = session.with_file_name("criando");
    fs::create_dir(&creating).unwrap();
    let temps = [
        creating.join(".metadata.json.tmp.1.abcd1234"),
        creating.join(".audio.flac.tmp.1.abcd1234"),
        session.join(".metadata.json.tmp.1.abcd1234"),
        session.join(".notes.md.tmp.1.abcd1234"),
        session.join(".summary.md.tmp.1.abcd1234"),
    ];
    for temp in &temps {
        fs::write(temp, b"pela metade").unwrap();
    }

    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.temp_files_cleaned, 0);
    assert!(temps.iter().all(|t| t.exists()));
    assert_eq!(report.failed_sessions, []);

    temps.iter().for_each(|t| age(t));
    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.temp_files_cleaned, temps.len());
    assert!(!temps.iter().any(|t| t.exists()));
    assert!(creating.is_dir());
}

#[tokio::test]
async fn when_the_lock_cannot_be_checked_the_session_is_reported_and_not_touched() {
    let root = tempfile::tempdir().unwrap();
    let store = store_without_grace(root.path());
    let id = Uuid::new_v4();
    let dir = create(&store, id).await;
    // Um arquivo no lugar da pasta das travas: nenhuma pode ser criada.
    let locks = paths(root.path()).system_dir.join(LOCKS_DIR);
    fs::write(&locks, b"").unwrap();
    assert!(store.hold_session(id).is_err());

    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.failed_sessions.len(), 1);
    assert_eq!(report.failed_sessions[0].session_dir, dir);
    assert!(report.failed_sessions[0].error.contains("em uso"));
    assert_eq!(status(&store, id).await, SessionStatus::Recording);

    // A retranscrição de uma sessão encerrada não se perde por isso.
    store.finalize_session(id, Utc::now()).await.unwrap();
    let new = [segment(id, "nova")];
    store.replace_transcript(id, &new).await.unwrap();

    fs::remove_file(&locks).unwrap();
    let report = store.recover_on_startup().await.unwrap();
    assert_eq!(report.failed_sessions, []);
}

#[tokio::test]
async fn a_retranscription_waits_for_the_recovery_that_has_the_session() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let id = Uuid::new_v4();
    create(&store, id).await;
    store.finalize_session(id, Utc::now()).await.unwrap();

    let recovering = store.hold_session(id).unwrap();
    let replacing = tokio::spawn({
        let store = store.clone();
        async move { store.replace_transcript(id, &[segment(id, "nova")]).await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!replacing.is_finished());
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.segments[0].text, "fala");

    drop(recovering);
    replacing.await.unwrap().unwrap();
    let detail = store.get_session_detail(id).await.unwrap();
    assert_eq!(detail.segments[0].text, "nova");
}

#[test]
fn waiting_for_a_lock_that_is_never_released_gives_up() {
    let root = tempfile::tempdir().unwrap();
    let paths = paths(root.path());
    let id = Uuid::new_v4();
    let _held = try_hold(&paths, id).unwrap().unwrap();
    let waited = hold_within(&paths, id, Duration::from_millis(50)).unwrap();
    assert!(waited.is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn lock_files_do_not_pile_up() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    for _ in 0..5 {
        let id = Uuid::new_v4();
        let _lease = store.hold_session(id).unwrap();
        create(&store, id).await;
        store.finalize_session(id, Utc::now()).await.unwrap();
    }
    assert_eq!(lock_files(root.path()), 0);

    // Donos mortos antes de criar a pasta: só os antigos são apagados. A de quem está vivo fica.
    let locks = paths(root.path()).system_dir.join(LOCKS_DIR);
    let old = locks.join(format!("{}.lock", Uuid::new_v4()));
    let recent = locks.join(format!("{}.lock", Uuid::new_v4()));
    fs::write(&old, b"").unwrap();
    fs::write(&recent, b"").unwrap();
    let alive = Uuid::new_v4();
    let _lease = store.hold_session(alive).unwrap();
    age(&old);
    age(&lock_path(&paths(root.path()), alive));

    store.recover_on_startup().await.unwrap();
    assert!(!old.exists());
    assert!(recent.exists());
    assert!(lock_path(&paths(root.path()), alive).exists());
}

#[test]
fn a_report_without_the_new_field_is_still_read() {
    let mut json = serde_json::to_value(RecoveryReport::default()).unwrap();
    json.as_object_mut().unwrap().remove("sessions_in_use");
    let report: RecoveryReport = serde_json::from_value(json).unwrap();
    assert!(report.sessions_in_use.is_empty());
}

/// Custo da trava na recuperação. Rode com `--release -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "medição: cria 1.000 sessões"]
async fn measure_a_recovery_of_1000_finished_sessions() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    for _ in 0..1_000 {
        let id = Uuid::new_v4();
        create(&store, id).await;
        store.finalize_session(id, Utc::now()).await.unwrap();
    }
    store.recover_on_startup().await.unwrap();
    let began = Instant::now();
    store.recover_on_startup().await.unwrap();
    println!("[medição] 1.000 sessões: {:?}", began.elapsed());
    let began = Instant::now();
    for _ in 0..1_000 {
        drop(store.hold_session(Uuid::new_v4()).unwrap());
    }
    println!("[medição] 1.000 travas: {:?}", began.elapsed());
}
