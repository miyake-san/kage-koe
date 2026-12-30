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
use tokio::sync::Notify;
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

/// Vezes que [`Core::keep_recovering`] insiste numa gravação que parece ativa antes de avisar.
const RECOVERY_ATTEMPTS: u32 = 3;

/// O que apertar "gravar/parar" faz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Press {
    Start,
    Stop(SessionId),
    /// A sessão já está parando.
    Nothing,
}

/// O que já foi pedido e o ator talvez ainda não tenha visto.
#[derive(Debug, Clone, Copy, Default)]
struct Asked {
    /// Sem ele, o segundo aperto rápido leria `Idle` e pediria outra gravação em vez de parar a
    /// primeira.
    start: Option<SessionId>,
    /// A última parada pedida por um aperto.
    stop: Option<SessionId>,
}

fn press(state: &SessionState, asked: Asked) -> Press {
    let active = match state {
        SessionState::Idle => asked.start,
        SessionState::Starting { session_id } | SessionState::Recording { session_id, .. } => {
            Some(*session_id)
        }
        SessionState::Stopping { .. } => return Press::Nothing,
    };
    match active {
        None => Press::Start,
        Some(id) if asked.stop == Some(id) => Press::Nothing,
        Some(id) => Press::Stop(id),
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
    asked: Mutex<Asked>,
    /// Uma sessão pode ter ficado por recuperar: ver [`Core::keep_recovering`].
    recovery: Notify,
    /// Um salvamento por vez: dois simultâneos com o mesmo SHA esperado passariam os dois.
    notes: tokio::sync::Mutex<()>,
}

impl Core {
    /// Abre o armazenamento, recupera o que um crash deixou e só então inicia o ator. Pode demorar.
    ///
    /// Se a recuperação falhar, o app grava assim mesmo: devolve o aviso para o menu. O que parecer
    /// uma gravação ativa fica para o [`Self::keep_recovering`].
    pub async fn open(
        paths: WorkspacePaths,
        bus: EventBus,
        planner: SessionPlanner,
    ) -> Result<(Arc<Self>, Option<String>), CommandError> {
        Self::recover_and_start(Arc::new(SqliteSessionStore::open(paths)?), bus, planner).await
    }

    pub async fn recover_and_start(
        store: Arc<dyn SessionStore>,
        bus: EventBus,
        planner: SessionPlanner,
    ) -> Result<(Arc<Self>, Option<String>), CommandError> {
        let recovery = recover(store.as_ref()).await;
        let core = Self::with_store(store, bus, planner)?;
        if recovery.too_recent > 0 {
            core.request_recovery();
        }
        Ok((core, recovery.problem))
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
            asked: Mutex::default(),
            recovery: Notify::new(),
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
        let mut asked = self.lock_asked();
        match press(&self.handle.state(), *asked) {
            Press::Start => Some(Toggled::Started(
                self.submit_start(&mut asked, StartOptions::default()),
            )),
            Press::Stop(id) => {
                asked.stop = Some(id);
                Some(Toggled::Stopped(self.submit_stop(id)))
            }
            Press::Nothing => None,
        }
    }

    pub fn start(self: &Arc<Self>, options: StartOptions) -> Reply<SessionId> {
        self.submit_start(&mut self.lock_asked(), options)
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

    /// Uma sessão falhou: o [`Self::keep_recovering`] deve tratá-la.
    pub fn request_recovery(&self) {
        self.recovery.notify_one();
    }

    /// Recupera o que ficou para trás a cada [`Self::request_recovery`], até o ator encerrar. Uma
    /// tarefa só: duas recuperações ao mesmo tempo tomariam uma a sessão da outra por "em uso".
    ///
    /// Espera `delay` antes de cada tentativa, porque um `.part` recente é tratado como gravação
    /// ativa. Com uma sessão em andamento, a tentativa espera o fim dela. `tell` recebe o aviso para
    /// o menu, ou `None` se nada ficou para trás.
    pub async fn keep_recovering(&self, delay: Duration, mut tell: impl FnMut(Option<String>)) {
        let mut state = self.handle.watch_state();
        loop {
            self.recovery.notified().await;
            let mut attempt = 1;
            let notice = loop {
                tokio::time::sleep(delay).await;
                let idle = state.wait_for(|state| *state == SessionState::Idle).await;
                // O ator encerrou: o app está saindo.
                if idle.map(drop).is_err() || state.has_changed().is_err() {
                    return;
                }
                let recovery = recover(self.store.as_ref()).await;
                if recovery.too_recent == 0 {
                    break recovery.problem;
                }
                if attempt == RECOVERY_ATTEMPTS {
                    tracing::warn!(
                        parts = recovery.too_recent,
                        "gravações ainda parecem ativas"
                    );
                    break Some(still_active_notice(&recovery));
                }
                attempt += 1;
            };
            tell(notice);
        }
    }

    fn lock_asked(&self) -> std::sync::MutexGuard<'_, Asked> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn submit_start(
        self: &Arc<Self>,
        asked: &mut Asked,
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
        let forget = asked.start.is_none().then(|| {
            asked.start = Some(id);
            ForgetStart(Arc::clone(self))
        });
        let core = Arc::clone(self);
        Box::pin(async move {
            let result = reply.await;
            drop(forget);
            // Com o início ainda sem resposta, o ator não publica `SessionFailed`, e o `.part` pode já
            // ter sido aberto.
            if let Err(SessionError::StartFailed(_) | SessionError::FinalizeFailed(_)) = &result {
                core.request_recovery();
            }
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
        self.0.lock_asked().start = None;
    }
}

fn unexpected() -> CommandError {
    CommandError::new(ErrorCode::Unsupported, "resposta inesperada do ator")
}

fn elapsed_ms(started_at: DateTime<Utc>, now: DateTime<Utc>) -> u64 {
    u64::try_from((now - started_at).num_milliseconds()).unwrap_or(0)
}

/// Como terminou uma recuperação.
#[derive(Debug, Default, PartialEq, Eq)]
struct Recovery {
    /// O que não pôde ser recuperado, para o menu.
    problem: Option<String>,
    /// `.part` escritos há pouco, que o store não toca por parecerem uma gravação ativa. Quase sempre
    /// são de uma queda recente: a gravação de outro processo tem a trava da sessão, e o store a
    /// conta em `sessions_in_use`, que é normal e não entra aqui.
    too_recent: usize,
}

async fn recover(store: &dyn SessionStore) -> Recovery {
    match store.recover_on_startup().await {
        Ok(report) => {
            tracing::info!(
                recovered = report.interrupted_sessions_recovered,
                repaired = report.audio_headers_repaired,
                reindexed = report.orphaned_sessions_reindexed,
                in_use = report.sessions_in_use.len(),
                too_recent = report.skipped_active_parts.len(),
                failed = report.failed_sessions.len(),
                unrecoverable = report.unrecoverable_parts.len(),
                "recuperação concluída"
            );
            for failed in &report.failed_sessions {
                tracing::warn!(error = %hide_paths(&failed.error), "sessão não recuperada");
            }
            Recovery::from(&report)
        }
        Err(e) => {
            let error = CommandError::from(e);
            tracing::error!(code = ?error.code, error = %error.message, "a recuperação falhou");
            Recovery {
                problem: Some(format!(
                    "A recuperação de gravações falhou: {}",
                    error.message
                )),
                too_recent: 0,
            }
        }
    }
}

impl From<&RecoveryReport> for Recovery {
    fn from(report: &RecoveryReport) -> Self {
        let failed = report.failed_sessions.len() + report.unrecoverable_parts.len();
        Self {
            problem: (failed > 0).then(|| {
                format!(
                    "Gravações que não puderam ser recuperadas: {failed} (veja com `kage-core \
                     doctor`)"
                )
            }),
            too_recent: report.skipped_active_parts.len(),
        }
    }
}

fn still_active_notice(recovery: &Recovery) -> String {
    let active = format!(
        "Gravações por recuperar, que ainda parecem ativas: {}",
        recovery.too_recent
    );
    match &recovery.problem {
        Some(problem) => format!("{active}. {problem}"),
        None => active,
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::time::{Instant, SystemTime};

    use kage_core_storage::{FailedSession, RuntimeMode, StorageError};

    use super::*;
    use crate::testing::{self, block_on, Child, Fixture};

    /// Maior que qualquer teste: um `.part` só deixa de parecer ativo quando o teste o envelhece.
    const LONG_GRACE: Duration = Duration::from_secs(60 * 60);
    const SHORT: Duration = Duration::from_millis(10);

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
        let starting = SessionState::Starting { session_id: id };
        let asked = |start, stop| Asked { start, stop };
        let none = Asked::default();
        assert_eq!(press(&SessionState::Idle, none), Press::Start);
        assert_eq!(
            press(&SessionState::Idle, asked(Some(other), None)),
            Press::Stop(other)
        );
        assert_eq!(press(&starting, asked(Some(id), None)), Press::Stop(id));
        assert_eq!(press(&recording, none), Press::Stop(id));
        assert_eq!(
            press(&SessionState::Stopping { session_id: id }, none),
            Press::Nothing
        );
        // A parada já foi pedida, mas o ator ainda não a mostrou no estado.
        for state in [&SessionState::Idle, &starting, &recording] {
            assert_eq!(press(state, asked(Some(id), Some(id))), Press::Nothing);
        }
        // Uma parada antiga não atrapalha a sessão seguinte.
        assert_eq!(press(&recording, asked(None, Some(other))), Press::Stop(id));
        assert_eq!(
            press(&SessionState::Idle, asked(None, Some(other))),
            Press::Start
        );
    }

    #[test]
    fn a_third_quick_press_is_not_mistaken_for_another_stop() {
        let fixture = Fixture::new(testing::mic_planner());
        let core = &fixture.core;
        let start = started(core.toggle());
        let stop = stopped(core.toggle());
        // Não inicia outra (nada é enfileirado), e quem chama fica sabendo.
        assert!(core.toggle().is_none());
        let _ = (block_on(start), block_on(stop));
        block_on(core.stop(block_on(started(core.toggle())).unwrap())).unwrap();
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

    /// Muda a idade do `.part`, como o relógio faria.
    fn set_age(part: &Path, age: Duration) {
        let file = std::fs::File::options().write(true).open(part).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    /// Outro processo grava em `root` e morre com `SIGKILL` no meio. Devolve a sessão e o `.part` dele.
    fn crash_while_recording(root: &Path) -> (SessionId, PathBuf) {
        let mut child = Child::spawn("record", root);
        let id = child.wait_recording();
        child.signal("-KILL");
        assert!(!child.wait().success());
        let store = testing::store(root, LONG_GRACE);
        let dir = block_on(store.get_session_detail(id)).unwrap().session_dir;
        let part = dir.join("audio.wav.part");
        assert!(part.metadata().unwrap().len() > 1_000);
        (id, part)
    }

    fn assert_recovered(core: &Core, id: SessionId) {
        let detail = block_on(core.detail(id)).unwrap();
        assert_eq!(detail.metadata.status, SessionStatus::Recovered);
        assert!(detail.metadata.duration_ms > 0);
        assert!(detail.metadata.audio.unwrap().recovered_from_crash);
        let audio = detail.audio_path.expect("sem áudio");
        assert!(audio.metadata().unwrap().len() > 0);
        assert!(!detail.session_dir.join("audio.wav.part").exists());
    }

    fn assert_still_recording(core: &Core, id: SessionId) {
        let detail = block_on(core.detail(id)).unwrap();
        assert_eq!(detail.metadata.status, SessionStatus::Recording);
        assert_eq!(detail.audio_path, None);
    }

    /// Roda o `keep_recovering` numa thread, como o app; devolve os avisos dele.
    fn recovering(core: &Arc<Core>, delay: Duration) -> mpsc::Receiver<Option<String>> {
        let (tx, told) = mpsc::channel();
        let core = Arc::clone(core);
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(core.keep_recovering(delay, |notice| {
                    let _ = tx.send(notice);
                }));
        });
        told
    }

    fn open(root: &Path, grace: Duration) -> (Arc<Core>, Option<String>) {
        let store = Arc::new(testing::store(root, grace));
        let opened = Core::recover_and_start(store, EventBus::new(256), testing::mic_planner());
        block_on(opened).unwrap()
    }

    #[test]
    fn opening_recovers_interrupted_sessions_before_the_actor_starts() {
        let root = tempfile::tempdir().unwrap();
        let (id, part) = crash_while_recording(root.path());
        set_age(&part, Duration::from_secs(31));
        // O caminho de produção, com a proteção de 30 s do store.
        let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.path().into());
        let opened = Core::open(paths, EventBus::new(8), testing::mic_planner());
        let (core, notice) = block_on(opened).unwrap();
        assert_eq!(notice, None);
        assert_eq!(core.state(), SessionState::Idle);
        assert_recovered(&core, id);
    }

    #[test]
    fn opening_too_soon_after_a_crash_recovers_later_without_reopening() {
        const GRACE: Duration = Duration::from_secs(4);
        let root = tempfile::tempdir().unwrap();
        let (id, part) = crash_while_recording(root.path());
        set_age(&part, Duration::ZERO);
        let crashed = Instant::now();

        let (core, notice) = open(root.path(), GRACE);
        assert_eq!(notice, None, "ainda vai tentar de novo");
        assert_still_recording(&core, id);

        // As duas primeiras tentativas também chegam cedo demais.
        let told = recovering(&core, Duration::from_millis(1_600));
        assert_eq!(told.recv_timeout(testing::LIMIT).unwrap(), None);
        assert!(crashed.elapsed() >= GRACE);
        assert_recovered(&core, id);
    }

    #[test]
    fn a_session_that_still_looks_active_is_reported_until_it_is_recovered() {
        let root = tempfile::tempdir().unwrap();
        let (id, part) = crash_while_recording(root.path());
        let (core, _) = open(root.path(), LONG_GRACE);
        let told = recovering(&core, SHORT);
        let notice = told.recv_timeout(testing::LIMIT).unwrap().unwrap();
        assert!(notice.contains("ainda parecem ativas: 1"), "{notice}");
        assert_still_recording(&core, id);
        // As tentativas têm limite.
        assert!(told.recv_timeout(Duration::from_millis(200)).is_err());

        // Um pedido novo recupera, e o aviso some.
        set_age(&part, LONG_GRACE * 2);
        core.request_recovery();
        assert_eq!(told.recv_timeout(testing::LIMIT).unwrap(), None);
        assert_recovered(&core, id);
    }

    #[test]
    fn recovery_waits_for_the_running_session_without_spending_attempts() {
        let root = tempfile::tempdir().unwrap();
        let (id, part) = crash_while_recording(root.path());
        let (core, _) = open(root.path(), LONG_GRACE);
        let running = block_on(core.start(StartOptions::default())).unwrap();

        let told = recovering(&core, SHORT);
        // Tempo de sobra para gastar as três tentativas, se elas não esperassem.
        assert!(told.recv_timeout(Duration::from_millis(500)).is_err());
        assert_still_recording(&core, id);

        set_age(&part, LONG_GRACE * 2);
        block_on(core.stop(running)).unwrap();
        assert_eq!(told.recv_timeout(testing::LIMIT).unwrap(), None);
        assert_recovered(&core, id);
        let kept = block_on(core.detail(running)).unwrap();
        assert_eq!(kept.metadata.status, SessionStatus::Completed);
    }

    #[test]
    fn a_session_recorded_by_another_process_is_not_a_failure() {
        let root = tempfile::tempdir().unwrap();
        let mut child = Child::spawn("record", root.path());
        let id = child.wait_recording();
        let (core, notice) = open(root.path(), Duration::ZERO);
        assert_eq!(notice, None);
        // Nada foi agendado.
        let told = recovering(&core, SHORT);
        assert!(told.recv_timeout(Duration::from_millis(300)).is_err());
        assert_still_recording(&core, id);
        child.signal("-KILL");
        child.wait();
    }

    /// O mic falha com o `.part` já aberto e sem poder ser fechado. O início ainda não tinha resposta,
    /// então o ator não publica `SessionFailed`.
    #[test]
    fn a_start_that_fails_with_the_audio_file_open_is_recovered_later() {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(testing::store(root.path(), LONG_GRACE));
        let (bus, planner) = (
            EventBus::new(256),
            testing::failing_after_open_planner(root.path()),
        );
        let mut events = bus.subscribe();
        let core = Core::with_store(store, bus, planner).unwrap();
        let error = block_on(started(core.toggle())).unwrap_err();
        assert_eq!(error.code, ErrorCode::StartFailed);
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(
                event,
                kage_core_bus::CoreEvent::SessionFailed { .. }
            ));
        }
        let id = block_on(core.list(10, 0)).unwrap()[0].session_id;
        assert_still_recording(&core, id);

        let dir = block_on(core.detail(id)).unwrap().session_dir;
        std::fs::remove_dir(dir.join("audio.wav")).unwrap();
        set_age(&dir.join("audio.wav.part"), LONG_GRACE * 2);
        let told = recovering(&core, SHORT);
        assert_eq!(told.recv_timeout(testing::LIMIT).unwrap(), None);
        assert_recovered(&core, id);
    }

    #[test]
    fn recovering_ends_with_the_actor() {
        let fixture = Fixture::new(testing::mic_planner());
        let told = recovering(&fixture.core, SHORT);
        block_on(fixture.core.handle().shutdown()).unwrap();
        fixture.core.request_recovery();
        assert!(matches!(
            told.recv_timeout(testing::LIMIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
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
        let in_use = RecoveryReport {
            sessions_in_use: vec!["/x/ao-vivo".into()],
            ..RecoveryReport::default()
        };
        assert_eq!(Recovery::from(&in_use), Recovery::default());
        let report = RecoveryReport {
            unrecoverable_parts: vec!["/x/a.part".into()],
            failed_sessions: vec![FailedSession {
                session_dir: "/x/demissao".into(),
                error: StorageError::Recovery("x".into()).to_string(),
            }],
            ..RecoveryReport::default()
        };
        let notice = Recovery::from(&report).problem.unwrap();
        assert!(
            notice.contains('2') && !notice.contains("demissao"),
            "{notice}"
        );
    }
}
