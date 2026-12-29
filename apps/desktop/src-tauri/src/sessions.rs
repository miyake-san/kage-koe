//! O Core aberto: o armazenamento e o ator de sessão, com o que os atalhos, o menu e os comandos
//! precisam dos dois. Nada aqui conhece o Tauri.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use chrono::{DateTime, Utc};
use kage_core_bus::{
    CaptureMode, CommandBus, CoreCommand, EventBus, SessionId, SessionMetadata, StopReason,
};
use kage_core_cli::session_actor::{
    self, CommandOutput, SessionError, SessionHandle, SessionPlanner, SessionState,
};
use kage_core_storage::{
    Bookmark, RecoveryReport, SearchHit, SessionDetail, SessionStatus, SessionStore,
    SessionSummary, SqliteSessionStore, WorkspacePaths,
};
use serde::Serialize;
use uuid::Uuid;

use crate::error::{hide_paths, CommandError, ErrorCode};
use crate::input;

type Reply<T> = Pin<Box<dyn Future<Output = Result<T, CommandError>> + Send>>;

/// O que o usuário escolhe ao gravar pela interface. O atalho e o menu usam o padrão.
#[derive(Debug, Clone, Default)]
pub struct StartOptions {
    /// Padrão: mic e áudio do sistema.
    pub mode: Option<CaptureMode>,
    pub title: Option<String>,
}

/// Como uma sessão terminou, para a interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoppedSession {
    pub session_id: SessionId,
    pub status: SessionStatus,
    pub ended_at: DateTime<Utc>,
    pub segment_count: usize,
    pub warnings: Vec<String>,
}

/// O que apertar "gravar/parar" faz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Press {
    Start,
    Stop(SessionId),
    /// A sessão já está parando.
    Nothing,
}

/// `starting` é o início já pedido que o ator talvez ainda não tenha visto: sem ele, o segundo
/// aperto rápido leria `Idle` e pediria outra gravação em vez de parar a primeira.
fn press(state: &SessionState, starting: Option<SessionId>) -> Press {
    match state {
        SessionState::Idle => starting.map_or(Press::Start, Press::Stop),
        SessionState::Starting { session_id } | SessionState::Recording { session_id, .. } => {
            Press::Stop(*session_id)
        }
        SessionState::Stopping { .. } => Press::Nothing,
    }
}

/// O efeito de um aperto, já entregue ao ator; a resposta chega pelo future.
pub enum Toggled {
    Started(Reply<SessionId>),
    Stopped(Reply<StoppedSession>),
}

pub struct Core {
    store: Arc<dyn SessionStore>,
    /// Largar o `CommandBus` ou o `SessionHandle` encerra a gravação: os dois vivem até o app sair.
    _commands: CommandBus,
    handle: SessionHandle,
    /// Segurada ao decidir e entregar o comando, para a ordem no ator ser a dos apertos.
    starting: Mutex<Option<SessionId>>,
    /// Um salvamento por vez: dois simultâneos com o mesmo SHA esperado passariam os dois.
    notes: tokio::sync::Mutex<()>,
}

impl Core {
    /// Abre o armazenamento, recupera o que um crash deixou e só então inicia o ator. Pode demorar.
    ///
    /// Se a recuperação falhar, o app grava assim mesmo: devolve o aviso para o menu.
    pub async fn open(
        paths: WorkspacePaths,
        bus: EventBus,
        planner: SessionPlanner,
    ) -> Result<(Arc<Self>, Option<String>), CommandError> {
        let store: Arc<dyn SessionStore> = Arc::new(SqliteSessionStore::open(paths)?);
        let notice = recover(store.as_ref()).await;
        Ok((Self::with_store(store, bus, planner)?, notice))
    }

    pub fn with_store(
        store: Arc<dyn SessionStore>,
        bus: EventBus,
        planner: SessionPlanner,
    ) -> Result<Arc<Self>, CommandError> {
        let (commands, receiver) = CommandBus::channel(16);
        let handle =
            session_actor::spawn(receiver, Arc::clone(&store), bus, planner).map_err(|e| {
                CommandError::new(
                    ErrorCode::Unavailable,
                    format!("o ator de sessão não iniciou ({})", e.kind()),
                )
            })?;
        Ok(Arc::new(Self {
            store,
            _commands: commands,
            handle,
            starting: Mutex::new(None),
            notes: tokio::sync::Mutex::new(()),
        }))
    }

    pub fn handle(&self) -> &SessionHandle {
        &self.handle
    }

    pub fn state(&self) -> SessionState {
        self.handle.state()
    }

    #[cfg(test)]
    pub fn store(&self) -> &dyn SessionStore {
        self.store.as_ref()
    }

    /// Inicia ou para, conforme o estado. `None` = a sessão já está parando. Nunca bloqueia.
    pub fn toggle(self: &Arc<Self>) -> Option<Toggled> {
        let mut starting = self.lock_starting();
        match press(&self.handle.state(), *starting) {
            Press::Start => Some(Toggled::Started(
                self.submit_start(&mut starting, StartOptions::default()),
            )),
            Press::Stop(id) => Some(Toggled::Stopped(self.submit_stop(id))),
            Press::Nothing => None,
        }
    }

    pub fn start(self: &Arc<Self>, options: StartOptions) -> Reply<SessionId> {
        self.submit_start(&mut self.lock_starting(), options)
    }

    pub fn stop(&self, session_id: SessionId) -> Reply<StoppedSession> {
        self.submit_stop(session_id)
    }

    /// Marca o instante em que é chamado. `None` = não há sessão gravando.
    pub fn bookmark_now(&self) -> Option<Reply<Bookmark>> {
        let SessionState::Recording {
            session_id,
            started_at,
            ..
        } = self.handle.state()
        else {
            return None;
        };
        Some(self.submit_bookmark(session_id, elapsed_ms(started_at, Utc::now()), None))
    }

    /// Marca `timestamp_ms` da sessão em andamento; sem ele, o instante atual.
    pub fn bookmark(
        &self,
        session_id: SessionId,
        timestamp_ms: Option<u64>,
        label: Option<String>,
    ) -> Reply<Bookmark> {
        let elapsed = match self.handle.state() {
            SessionState::Recording { started_at, .. } => elapsed_ms(started_at, Utc::now()),
            // O ator recusa, com o motivo certo.
            _ => 0,
        };
        let at = timestamp_ms.unwrap_or(elapsed).min(elapsed);
        self.submit_bookmark(session_id, at, label)
    }

    pub async fn list(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<SessionSummary>, CommandError> {
        Ok(self.store.list_sessions(limit, offset).await?)
    }

    pub async fn detail(&self, session_id: SessionId) -> Result<SessionDetail, CommandError> {
        Ok(self.store.get_session_detail(session_id).await?)
    }

    pub async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, CommandError> {
        Ok(self.store.search_fts(query, limit).await?)
    }

    /// Devolve o SHA-256 novo. `expected_sha256` vazio = não havia notas; nunca grava sem conferir.
    pub async fn save_notes(
        &self,
        session_id: SessionId,
        markdown: &str,
        expected_sha256: &str,
    ) -> Result<String, CommandError> {
        input::notes(markdown)?;
        input::expected_sha256(expected_sha256)?;
        let _one_at_a_time = self.notes.lock().await;
        Ok(self
            .store
            .save_manual_notes(session_id, markdown, Some(expected_sha256))
            .await?)
    }

    /// Recupera a sessão que acabou de falhar. Espera `delay` (o `.part` recente é tratado como
    /// gravação ativa) e o ator ficar livre.
    pub async fn recover_later(&self, delay: Duration) -> Option<String> {
        tokio::time::sleep(delay).await;
        let mut state = self.handle.watch_state();
        // `Err` = o ator encerrou: o app está saindo.
        state
            .wait_for(|state| *state == SessionState::Idle)
            .await
            .ok()?;
        recover(self.store.as_ref()).await
    }

    fn lock_starting(&self) -> std::sync::MutexGuard<'_, Option<SessionId>> {
        self.starting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn submit_start(
        self: &Arc<Self>,
        starting: &mut Option<SessionId>,
        options: StartOptions,
    ) -> Reply<SessionId> {
        let id = Uuid::new_v4();
        let reply = self.submit(CoreCommand::StartSession {
            command_id: Uuid::new_v4(),
            session_id: Some(id),
            mode: options.mode.unwrap_or(CaptureMode::MeetingDualTrack),
            persist_to_disk: true,
            target_process_pids: Vec::new(),
            metadata: SessionMetadata {
                title: options.title,
                ..SessionMetadata::default()
            },
            hotwords: Vec::new(),
            speaker_hints: Vec::new(),
            auto_stop_eligible: false,
            encrypt_session: None,
        });
        // Com outro início pendente, o ator recusa este: o pendente continua sendo o que vale.
        let forget = starting.is_none().then(|| {
            *starting = Some(id);
            ForgetStart(Arc::clone(self))
        });
        Box::pin(async move {
            let result = reply.await;
            drop(forget);
            match result? {
                CommandOutput::Started(id) => Ok(id),
                _ => Err(unexpected()),
            }
        })
    }

    fn submit_stop(&self, session_id: SessionId) -> Reply<StoppedSession> {
        let reply = self.submit(CoreCommand::StopSession {
            session_id,
            reason: StopReason::UserRequested,
        });
        Box::pin(async move {
            match reply.await? {
                CommandOutput::Stopped(outcome) => Ok(StoppedSession {
                    session_id,
                    status: outcome.finalized.status,
                    ended_at: outcome.ended_at,
                    segment_count: outcome.segments_saved,
                    warnings: outcome.warnings.iter().map(|w| hide_paths(w)).collect(),
                }),
                _ => Err(unexpected()),
            }
        })
    }

    fn submit_bookmark(
        &self,
        session_id: SessionId,
        timestamp_ms: u64,
        label: Option<String>,
    ) -> Reply<Bookmark> {
        let reply = self.submit(CoreCommand::AddBookmark {
            session_id,
            timestamp_ms,
            label,
        });
        Box::pin(async move {
            match reply.await? {
                CommandOutput::BookmarkAdded(bookmark) => Ok(bookmark),
                _ => Err(unexpected()),
            }
        })
    }

    /// Entrega o comando **antes** de voltar. O `execute` só envia quando o future é consultado, e
    /// deixar isso para uma tarefa trocaria a ordem de dois apertos seguidos.
    fn submit(
        &self,
        command: CoreCommand,
    ) -> impl Future<Output = Result<CommandOutput, SessionError>> + Send + 'static {
        let handle = self.handle.clone();
        let mut reply = Box::pin(async move { handle.execute(command).await });
        let sent = reply.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        async move {
            match sent {
                Poll::Ready(result) => result,
                Poll::Pending => reply.await,
            }
        }
    }
}

/// Esquece o início pendente quando ele é respondido, ou se quem esperava desistir.
struct ForgetStart(Arc<Core>);

impl Drop for ForgetStart {
    fn drop(&mut self) {
        *self.0.lock_starting() = None;
    }
}

fn unexpected() -> CommandError {
    CommandError::new(ErrorCode::Unsupported, "resposta inesperada do ator")
}

fn elapsed_ms(started_at: DateTime<Utc>, now: DateTime<Utc>) -> u64 {
    u64::try_from((now - started_at).num_milliseconds()).unwrap_or(0)
}

/// Roda a recuperação e devolve o aviso para o menu, se algo ficou por recuperar.
async fn recover(store: &dyn SessionStore) -> Option<String> {
    match store.recover_on_startup().await {
        Ok(report) => {
            tracing::info!(
                recovered = report.interrupted_sessions_recovered,
                repaired = report.audio_headers_repaired,
                reindexed = report.orphaned_sessions_reindexed,
                in_use = report.sessions_in_use.len(),
                failed = report.failed_sessions.len(),
                unrecoverable = report.unrecoverable_parts.len(),
                "recuperação concluída"
            );
            for failed in &report.failed_sessions {
                tracing::warn!(error = %hide_paths(&failed.error), "sessão não recuperada");
            }
            recovery_notice(&report)
        }
        Err(e) => {
            let error = CommandError::from(e);
            tracing::error!(code = ?error.code, error = %error.message, "a recuperação falhou");
            Some(format!(
                "A recuperação de gravações falhou: {}",
                error.message
            ))
        }
    }
}

fn recovery_notice(report: &RecoveryReport) -> Option<String> {
    let failed = report.failed_sessions.len() + report.unrecoverable_parts.len();
    (failed > 0).then(|| {
        format!("Gravações que não puderam ser recuperadas: {failed} (veja com `kage-core doctor`)")
    })
}

#[cfg(test)]
mod tests {
    use kage_core_storage::{FailedSession, RuntimeMode, StorageError};

    use super::*;
    use crate::testing::{self, block_on, Fixture};

    fn started(toggled: Option<Toggled>) -> Reply<SessionId> {
        match toggled {
            Some(Toggled::Started(reply)) => reply,
            Some(Toggled::Stopped(_)) => panic!("parou em vez de iniciar"),
            None => panic!("não fez nada"),
        }
    }

    fn stopped(toggled: Option<Toggled>) -> Reply<StoppedSession> {
        match toggled {
            Some(Toggled::Stopped(reply)) => reply,
            Some(Toggled::Started(_)) => panic!("iniciou em vez de parar"),
            None => panic!("não fez nada"),
        }
    }

    #[test]
    fn a_press_follows_the_session_state() {
        let (id, other) = (Uuid::new_v4(), Uuid::new_v4());
        let recording = SessionState::Recording {
            session_id: id,
            started_at: Utc::now(),
            transcribing: true,
        };
        assert_eq!(press(&SessionState::Idle, None), Press::Start);
        assert_eq!(press(&SessionState::Idle, Some(other)), Press::Stop(other));
        assert_eq!(
            press(&SessionState::Starting { session_id: id }, Some(id)),
            Press::Stop(id)
        );
        assert_eq!(press(&recording, None), Press::Stop(id));
        assert_eq!(
            press(&SessionState::Stopping { session_id: id }, None),
            Press::Nothing
        );
    }

    #[test]
    fn toggling_records_and_then_stops() {
        let fixture = Fixture::new(testing::mic_planner());
        let core = &fixture.core;
        let id = block_on(started(core.toggle())).unwrap();
        let outcome = block_on(stopped(core.toggle())).unwrap();
        assert_eq!(outcome.session_id, id);
        assert_eq!(outcome.status, SessionStatus::Completed);
        assert_eq!(core.state(), SessionState::Idle);
        // Livre: o próximo aperto grava outra.
        let next = block_on(started(core.toggle())).unwrap();
        assert_ne!(next, id);
        block_on(core.stop(next)).unwrap();
    }

    #[test]
    fn two_quick_presses_never_open_two_sessions_nor_lose_the_stop() {
        let fixture = Fixture::new(testing::mic_planner());
        let core = &fixture.core;
        for _ in 0..20 {
            // Sem esperar nada entre os dois: o ator pode nem ter visto o primeiro.
            let start = started(core.toggle());
            let stop = stopped(core.toggle());
            let start = block_on(start);
            let stop = block_on(stop);
            match (start, stop) {
                // A captura chegou a abrir e foi parada.
                (Ok(id), Ok(outcome)) => assert_eq!(id, outcome.session_id),
                // Cancelada antes de abrir o mic.
                (Err(a), Err(b)) => {
                    assert_eq!((a.code, b.code), (ErrorCode::Canceled, ErrorCode::Canceled));
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(core.state(), SessionState::Idle);
        }
        let sessions = block_on(core.list(50, 0)).unwrap();
        assert!(
            sessions
                .iter()
                .all(|s| s.status != SessionStatus::Recording),
            "sobrou uma sessão gravando"
        );
    }

    #[test]
    fn giving_up_on_a_start_does_not_break_the_next_press() {
        let fixture = Fixture::new(testing::failing_planner());
        let core = &fixture.core;
        drop(core.toggle());
        block_on(
            core.handle()
                .watch_state()
                .wait_for(|s| *s == SessionState::Idle),
        )
        .unwrap();
        let error = block_on(started(core.toggle())).unwrap_err();
        assert!(matches!(
            error.code,
            ErrorCode::StartFailed | ErrorCode::Busy
        ));
    }

    #[test]
    fn a_failed_start_leaves_room_for_another() {
        let fixture = Fixture::new(testing::failing_planner());
        for _ in 0..3 {
            let error = block_on(started(fixture.core.toggle())).unwrap_err();
            assert_eq!(error.code, ErrorCode::StartFailed);
            assert!(error.message.contains("sem microfone"), "{}", error.message);
        }
    }

    #[test]
    fn starting_twice_from_the_interface_is_refused() {
        let fixture = Fixture::new(testing::mic_planner());
        let core = &fixture.core;
        let first = core.start(StartOptions {
            mode: Some(CaptureMode::MicOnly),
            title: Some("Daily".into()),
        });
        let second = core.start(StartOptions::default());
        let id = block_on(first).unwrap();
        assert_eq!(block_on(second).unwrap_err().code, ErrorCode::Busy);
        // O segundo pedido não atrapalha parar o primeiro.
        assert_eq!(block_on(stopped(core.toggle())).unwrap().session_id, id);
        assert_eq!(block_on(core.detail(id)).unwrap().metadata.title, "Daily");
        assert_eq!(
            block_on(core.stop(id)).unwrap_err().code,
            ErrorCode::NotActive
        );
    }

    #[test]
    fn bookmarks_only_exist_while_recording() {
        let fixture = Fixture::new(testing::mic_planner());
        let core = &fixture.core;
        assert!(core.bookmark_now().is_none(), "sem sessão, não faz nada");

        let id = block_on(core.start(StartOptions::default())).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        let now = block_on(core.bookmark_now().expect("gravando")).unwrap();
        assert!(now.timestamp_ms >= 100, "{}", now.timestamp_ms);
        // Um instante no futuro vira o atual.
        let late = block_on(core.bookmark(id, Some(u64::MAX), Some("decisão".into()))).unwrap();
        assert!(late.timestamp_ms < 60 * 60 * 1000);
        assert_eq!(late.label.as_deref(), Some("decisão"));
        block_on(core.stop(id)).unwrap();

        assert!(core.bookmark_now().is_none());
        assert_eq!(
            block_on(core.bookmark(id, None, None)).unwrap_err().code,
            ErrorCode::NotActive
        );
        assert_eq!(block_on(core.detail(id)).unwrap().bookmarks.len(), 2);
    }

    #[test]
    fn elapsed_time_never_goes_negative() {
        let now = Utc::now();
        assert_eq!(elapsed_ms(now - chrono::Duration::seconds(3), now), 3_000);
        assert_eq!(elapsed_ms(now + chrono::Duration::seconds(3), now), 0);
    }

    #[test]
    fn notes_are_never_overwritten_without_checking() {
        let fixture = Fixture::new(testing::mic_planner());
        let core = &fixture.core;
        let id = block_on(core.start(StartOptions::default())).unwrap();
        block_on(core.stop(id)).unwrap();

        let first = block_on(core.save_notes(id, "um", "")).unwrap();
        let conflict = block_on(core.save_notes(id, "dois", "")).unwrap_err();
        assert_eq!(conflict.code, ErrorCode::Conflict);
        block_on(core.save_notes(id, "três", &first)).unwrap();
        let stale = block_on(core.save_notes(id, "quatro", &first)).unwrap_err();
        assert_eq!(stale.code, ErrorCode::Conflict);
        let notes = block_on(core.detail(id)).unwrap().notes.unwrap();
        assert_eq!(notes.markdown, "três");

        let invalid = block_on(core.save_notes(id, "x", "qualquer")).unwrap_err();
        assert_eq!(invalid.code, ErrorCode::InvalidInput);
        let missing = block_on(core.save_notes(Uuid::new_v4(), "x", "")).unwrap_err();
        assert_eq!(missing.code, ErrorCode::NotFound);
    }

    #[test]
    fn simultaneous_saves_let_only_one_through() {
        let fixture = Fixture::new(testing::mic_planner());
        let core = &fixture.core;
        let id = block_on(core.start(StartOptions::default())).unwrap();
        block_on(core.stop(id)).unwrap();
        let saves: Vec<_> = (0..8)
            .map(|i| {
                let core = Arc::clone(core);
                std::thread::spawn(move || block_on(core.save_notes(id, &i.to_string(), "")))
            })
            .collect();
        let saved = saves
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(Result::is_ok)
            .count();
        assert_eq!(saved, 1);
    }

    #[test]
    fn listing_and_searching_an_empty_workspace_work() {
        let fixture = Fixture::new(testing::mic_planner());
        assert!(block_on(fixture.core.list(10, 0)).unwrap().is_empty());
        assert!(block_on(fixture.core.search("ata", 10)).unwrap().is_empty());
        assert_eq!(
            block_on(fixture.core.detail(Uuid::new_v4()))
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
    }

    /// Uma sessão aberta que ninguém fechou, como um crash deixa.
    fn interrupted_session(store: &dyn SessionStore, id: SessionId) {
        let metadata = SessionMetadata::default();
        block_on(store.create_session(id, CaptureMode::MicOnly, Utc::now(), &metadata)).unwrap();
    }

    #[test]
    fn opening_recovers_interrupted_sessions_before_the_actor_starts() {
        let root = tempfile::tempdir().unwrap();
        let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.path().into());
        let id = Uuid::new_v4();
        {
            let store = SqliteSessionStore::open(paths.clone()).unwrap();
            interrupted_session(&store, id);
        }
        let (core, notice) =
            block_on(Core::open(paths, EventBus::new(8), testing::mic_planner())).unwrap();
        assert_eq!(notice, None);
        assert_eq!(core.state(), SessionState::Idle);
        let detail = block_on(core.detail(id)).unwrap();
        assert_eq!(detail.metadata.status, SessionStatus::Recovered);
    }

    #[test]
    fn a_failed_session_is_recovered_later_without_reopening_the_app() {
        let fixture = Fixture::new(testing::mic_planner());
        let core = &fixture.core;
        let id = Uuid::new_v4();
        interrupted_session(core.store(), id);
        assert_eq!(block_on(core.recover_later(Duration::ZERO)), None);
        let detail = block_on(core.detail(id)).unwrap();
        assert_eq!(detail.metadata.status, SessionStatus::Recovered);
    }

    #[test]
    fn a_workspace_that_does_not_open_is_an_error_not_a_crash() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("ocupado");
        std::fs::write(&file, b"").unwrap();
        let paths = WorkspacePaths::from_root(RuntimeMode::Portable, file.clone());
        let opened = block_on(Core::open(paths, EventBus::new(8), testing::mic_planner()));
        let error = opened.err().expect("não podia abrir");
        assert_eq!(error.code, ErrorCode::Storage);
        assert!(!error.message.contains(file.to_str().unwrap()));
    }

    #[test]
    fn the_recovery_notice_counts_what_was_left_behind() {
        assert_eq!(recovery_notice(&RecoveryReport::default()), None);
        let report = RecoveryReport {
            unrecoverable_parts: vec!["/x/a.part".into()],
            failed_sessions: vec![FailedSession {
                session_dir: "/x/demissao".into(),
                error: StorageError::Recovery("x".into()).to_string(),
            }],
            ..RecoveryReport::default()
        };
        let notice = recovery_notice(&report).unwrap();
        assert!(
            notice.contains('2') && !notice.contains("demissao"),
            "{notice}"
        );
    }
}
