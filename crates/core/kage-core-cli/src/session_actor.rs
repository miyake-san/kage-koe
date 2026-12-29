//! Ator de sessão: recebe [`CoreCommand`]s e conduz uma gravação por vez. É o que o app usa.
//!
//! ```text
//! CommandBus ──────────────▶ ┌─────────────────┐  stop   ┌───────────────────────────┐
//!   (sem resposta)           │ ator            │ ──────▶ │ thread da sessão          │
//! SessionHandle::execute ──▶ │ (só coordena,   │         │ planner → recording::start│
//!   (com resposta)           │  nunca espera)  │ ◀────── │ pump a cada 100 ms → stop │
//! SessionHandle::state ◀──── └─────────────────┘ Started └───────────────────────────┘
//!                                                 Ended        └─▶ EventBus
//! ```
//!
//! **Threads.** O ator e cada sessão têm thread e runtime tokio próprios. Assim, um início ou fim
//! lento (permissão do macOS, FLAC, últimas frases) não prende o ator nem o runtime de quem chama,
//! e encerrar o runtime do app não derruba a gravação.
//!
//! **A gravação não se perde.** A sessão é finalizada quando alguém manda parar, chama
//! [`SessionHandle::shutdown`], fecha o [`kage_core_bus::CommandBus`] ou larga todos os
//! [`SessionHandle`], e também se o ator morrer: para a thread da sessão, o fim do canal vale como
//! um pedido de parar. Um pedido que chega durante a montagem cancela o início
//! ([`SessionError::Canceled`]), sem abrir o mic nem criar a sessão; com a captura já abrindo, ele é
//! atendido assim que ela abre. O processo, porém, precisa continuar vivo até lá: antes de sair,
//! espere o `shutdown`. Se ele morrer antes, o áudio em disco é recuperado por `recover_on_startup`.
//!
//! **Prazos.** As últimas frases têm [`SessionPlan::stt_drain_timeout`]. `start` e `stop` do backend
//! não têm prazo: se o CoreAudio travar, a sessão fica em `Starting` ou `Stopping`. Por isso o app
//! deve pôr o próprio prazo no `shutdown` ao sair, com folga sobre o das frases (um encerramento que
//! falha é refeito e pode levar mais 10 s); estourado, o áudio já está em disco.
//!
//! **Áudio interrompido.** Se a gravação em disco morrer (disco cheio), a sessão avisa, encerra e
//! termina em `SessionFailed`. Ela continua como `recording` no storage, com o `audio.wav.part`, para
//! o `recover_on_startup` reparar.
//!
//! **Eventos.** Tudo sai pelo [`EventBus`], que nunca espera assinante: um lento perde eventos
//! (`Lagged`), mas não atrasa a gravação. Quem perder eventos relê a sessão no storage; o estado
//! atual está sempre em [`SessionHandle::state`]. O `SessionCompleted` sai um pouco **antes** de o
//! ator ficar livre: para iniciar outra sessão, espere `Idle` em [`SessionHandle::watch_state`] ou a
//! resposta do `StopSession`.

use std::any::Any;
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::Duration;

use chrono::{DateTime, Utc};
use kage_core_audio::{AudioCaptureBackend, BackendEvent, BackendEventSink, CaptureConfig};
use kage_core_bus::{
    AudioChannelSource, CaptureMode, CoreCommand, CoreEvent, EventBus, SessionId, SessionMetadata,
    StopReason,
};
use kage_core_storage::{Bookmark, FinalizedSession, SessionLease, SessionStore};
use kage_core_stt::RecognizerMonitor;
use serde::Serialize;
use thiserror::Error;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;
use uuid::Uuid;

use crate::config::{parse_locale, Overrides};
use crate::recording::{
    self, channels_for, part_path, ActiveRecording, ChannelLanguages, Pumped, RecordError,
    RecordingOutcome, RecordingRequest, Transcription,
};

/// Espera padrão pela montagem da transcrição; depois dela, a sessão grava só o áudio.
pub const DEFAULT_TRANSCRIPTION_TIMEOUT: Duration = Duration::from_secs(10);
/// Prazo padrão das últimas frases, contado do fim da gravação. Cobre o pior caso normal do
/// dual-track: uma fala ao vivo sem resposta (10 s de margem do `SequentialRecognizer`) e a do outro
/// canal, que esperava a vez (até 10 s de fala mais 10 s de margem). Mais que isso é fila atrasada ou
/// provedor travado.
pub const DEFAULT_STT_DRAIN_TIMEOUT: Duration = Duration::from_secs(30);
/// Espera pela saída do reconhecedor da sessão anterior antes de gravar só o áudio. Um saudável sai
/// em milissegundos.
const RECOGNIZER_EXIT_GRACE: Duration = Duration::from_secs(1);
const PUMP_INTERVAL: Duration = Duration::from_millis(100);
/// Espera pelo fechamento do `audio.wav.part` ao salvar uma sessão que falhou. Nos testes há folga:
/// dezenas deles disputando o disco passam dos 10 s.
const RESCUE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 10 });

/// Transcrição montada pelo [`SessionPlan::transcription`].
pub struct PreparedTranscription {
    pub transcription: Transcription,
    pub warnings: Vec<String>,
}

pub type TranscriptionFactory =
    Box<dyn FnOnce() -> Result<PreparedTranscription, String> + Send + 'static>;

/// Com o que gravar uma sessão.
pub struct SessionPlan {
    pub backend: Box<dyn AudioCaptureBackend>,
    /// O ator preenche `mode` e `target_process_pids` com os do comando.
    pub capture: CaptureConfig,
    pub languages: ChannelLanguages,
    /// Monta a transcrição numa thread própria: pode bloquear. Erro, pânico ou demora acima de
    /// `transcription_timeout` gravam só o áudio, com aviso. `None` = só áudio.
    pub transcription: Option<TranscriptionFactory>,
    pub transcription_timeout: Duration,
    /// Prazo das últimas frases ([`DEFAULT_STT_DRAIN_TIMEOUT`]). Estourado, a sessão termina com as
    /// que houver, com aviso; enquanto o reconhecedor não sair, as próximas gravam só o áudio.
    pub stt_drain_timeout: Duration,
    pub warnings: Vec<String>,
}

/// Idioma da sessão pedido em `language_hint` (o do calendário, ADR-0008): vale para os dois canais
/// e vence a configuração. Inválido, é ignorado, com o aviso devolvido.
pub fn language_overrides(hint: Option<&str>) -> (Overrides, Option<String>) {
    let language = hint.and_then(parse_locale);
    let warning = (hint.is_some() && language.is_none()).then(|| {
        "o idioma pedido para a sessão não é BCP-47 (ex.: pt-BR); usando o da configuração"
            .to_string()
    });
    let overrides = Overrides {
        language: language.clone(),
        language_remote: language,
        ..Overrides::default()
    };
    (overrides, warning)
}

/// Monta o [`SessionPlan`] de cada sessão, na thread dela. Deve ser rápido: atrasa o início.
pub type SessionPlanner =
    Arc<dyn Fn(CaptureMode, &SessionMetadata) -> Result<SessionPlan, String> + Send + Sync>;

/// O que o ator está fazendo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum SessionState {
    Idle,
    Starting {
        session_id: SessionId,
    },
    Recording {
        session_id: SessionId,
        started_at: DateTime<Utc>,
        /// `false` = só áudio (o motivo saiu num `SessionWarning`).
        transcribing: bool,
    },
    /// Parando, inclusive quando o pedido chegou durante o início.
    Stopping {
        session_id: SessionId,
    },
}

/// Resposta a um comando aceito.
#[derive(Debug, Clone)]
pub enum CommandOutput {
    /// A captura começou.
    Started(SessionId),
    /// A sessão foi finalizada.
    Stopped(Arc<RecordingOutcome>),
    BookmarkAdded(Bookmark),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SessionError {
    #[error("já existe uma sessão em andamento ({0})")]
    Busy(SessionId),
    #[error("a sessão {0} não está em andamento")]
    NotActive(SessionId),
    #[error("a sessão {0} ainda está iniciando")]
    StillStarting(SessionId),
    #[error("não suportado: {0}")]
    Unsupported(&'static str),
    #[error("a gravação não começou: {0}")]
    StartFailed(String),
    #[error("a gravação foi cancelada antes de começar")]
    Canceled,
    #[error("a sessão não pôde ser finalizada: {0}")]
    FinalizeFailed(String),
    #[error("o marcador não foi gravado: {0}")]
    Bookmark(String),
    #[error("o ator de sessão foi encerrado")]
    Closed,
}

type CommandResult = Result<CommandOutput, SessionError>;
type Outcome = Result<Arc<RecordingOutcome>, SessionError>;
type ShutdownResult = Result<Option<Arc<RecordingOutcome>>, SessionError>;

enum Request {
    Execute(Box<CoreCommand>, oneshot::Sender<CommandResult>),
    Shutdown(oneshot::Sender<ShutdownResult>),
}

/// Acesso ao ator. Largar todos os clones finaliza a sessão em andamento e encerra o ator.
#[derive(Clone)]
pub struct SessionHandle {
    requests: mpsc::UnboundedSender<Request>,
    state: watch::Receiver<SessionState>,
}

impl SessionHandle {
    /// Executa um comando e espera o resultado: `StartSession` responde quando a captura começou,
    /// `StopSession` quando a sessão foi finalizada. Desistir da espera não cancela o comando.
    pub async fn execute(&self, command: CoreCommand) -> CommandResult {
        let (tx, rx) = oneshot::channel();
        self.requests
            .send(Request::Execute(Box::new(command), tx))
            .map_err(|_| SessionError::Closed)?;
        rx.await.unwrap_or(Err(SessionError::Closed))
    }

    /// Finaliza a sessão em andamento, encerra o ator e devolve como ela terminou (`None` = não
    /// havia sessão). Chame antes de sair do processo. Não depende de um runtime tokio.
    pub async fn shutdown(&self) -> ShutdownResult {
        let (tx, rx) = oneshot::channel();
        self.requests
            .send(Request::Shutdown(tx))
            .map_err(|_| SessionError::Closed)?;
        rx.await.unwrap_or(Err(SessionError::Closed))
    }

    /// Estado atual; nunca espera.
    pub fn state(&self) -> SessionState {
        self.state.borrow().clone()
    }

    /// Para acompanhar as mudanças de estado (`changed().await`).
    pub fn watch_state(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }
}

/// Inicia o ator. `commands` é a ponta de leitura do [`kage_core_bus::CommandBus`]: os comandos
/// que chegam por ela não têm resposta, então as falhas saem como [`CoreEvent::CommandRejected`].
/// Quando o último `CommandBus` é largado, o ator finaliza a sessão e encerra.
pub fn spawn(
    commands: mpsc::Receiver<CoreCommand>,
    store: Arc<dyn SessionStore>,
    bus: EventBus,
    planner: SessionPlanner,
) -> std::io::Result<SessionHandle> {
    let (requests_tx, requests) = mpsc::unbounded_channel();
    let (state_tx, state) = watch::channel(SessionState::Idle);
    let (messages_tx, messages) = mpsc::unbounded_channel();
    let actor = Actor {
        store,
        bus,
        planner,
        state: state_tx,
        messages_tx,
        active: None,
        bookmarks: JoinSet::new(),
        closing: false,
        last_outcome: None,
        shutdown_waiters: Vec::new(),
        last_recognizer: Arc::default(),
    };
    // O runtime nasce na thread: largá-lo aqui, se ela não abrisse, seria um pânico em contexto async.
    let (ready_tx, ready) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("kage-session-actor".into())
        .spawn(move || match new_runtime() {
            Ok(runtime) => {
                let _ = ready_tx.send(Ok(()));
                runtime.block_on(actor.run(requests, commands, messages));
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        })?;
    ready
        .recv()
        .unwrap_or_else(|_| Err(std::io::Error::other("a thread do ator não iniciou")))?;
    Ok(SessionHandle {
        requests: requests_tx,
        state,
    })
}

fn new_runtime() -> std::io::Result<Runtime> {
    Builder::new_current_thread().enable_all().build()
}

/// Para onde vai o resultado de um comando.
enum Reply {
    Caller(oneshot::Sender<CommandResult>),
    /// Veio pelo `CommandBus`: só a falha é publicada.
    Bus {
        command_id: Option<Uuid>,
        session_id: Option<SessionId>,
    },
}

impl Reply {
    fn send(self, result: CommandResult, bus: &EventBus) {
        match self {
            Self::Caller(tx) => {
                let _ = tx.send(result);
            }
            Self::Bus {
                command_id,
                session_id,
            } => {
                if let Err(e) = result {
                    bus.publish(CoreEvent::CommandRejected {
                        command_id,
                        session_id,
                        reason: e.to_string(),
                    });
                }
            }
        }
    }

    fn for_bus(command: &CoreCommand) -> Self {
        let (command_id, session_id) = match command {
            CoreCommand::StartSession {
                command_id,
                session_id,
                ..
            } => (Some(*command_id), *session_id),
            CoreCommand::StopSession { session_id, .. }
            | CoreCommand::EnrichActiveSession { session_id, .. }
            | CoreCommand::AddBookmark { session_id, .. } => (None, Some(*session_id)),
        };
        Self::Bus {
            command_id,
            session_id,
        }
    }
}

/// O que a thread da sessão conta ao ator.
enum Message {
    /// O áudio parou de ir para o disco: a sessão está encerrando sozinha.
    AudioFailed,
    Started {
        started_at: DateTime<Utc>,
        transcribing: bool,
    },
    /// Sempre a última, mesmo depois de um pânico.
    Ended(Outcome),
}

struct ActiveSession {
    id: SessionId,
    /// `true`, ou o fim do canal, manda parar.
    stop: watch::Sender<bool>,
    /// Quem espera o `StartSession`; `None` depois do `Started`.
    start_reply: Option<Reply>,
    stop_replies: Vec<Reply>,
}

struct Actor {
    store: Arc<dyn SessionStore>,
    bus: EventBus,
    planner: SessionPlanner,
    state: watch::Sender<SessionState>,
    messages_tx: mpsc::UnboundedSender<Message>,
    active: Option<ActiveSession>,
    /// Marcadores sendo gravados: podem esperar uma trava, então nunca são aguardados no laço.
    bookmarks: JoinSet<()>,
    closing: bool,
    /// Como terminou a sessão finalizada pelo encerramento.
    last_outcome: Option<Outcome>,
    shutdown_waiters: Vec<oneshot::Sender<ShutdownResult>>,
    last_recognizer: LastRecognizer,
}

/// O reconhecedor da sessão mais recente. O Apple Speech só aceita uma tarefa por processo: um que
/// ficou preso faria a sessão seguinte perder falas (erro 301).
type LastRecognizer = Arc<Mutex<Option<RecognizerMonitor>>>;

impl Actor {
    async fn run(
        mut self,
        mut requests: mpsc::UnboundedReceiver<Request>,
        mut commands: mpsc::Receiver<CoreCommand>,
        mut messages: mpsc::UnboundedReceiver<Message>,
    ) {
        let (mut requests_open, mut commands_open) = (true, true);
        while !(self.closing && self.active.is_none() && self.bookmarks.is_empty()) {
            tokio::select! {
                Some(message) = messages.recv() => self.on_message(message),
                request = requests.recv(), if requests_open => match request {
                    Some(Request::Execute(command, tx)) => {
                        self.on_command(*command, Reply::Caller(tx));
                    }
                    Some(Request::Shutdown(tx)) => {
                        self.shutdown_waiters.push(tx);
                        self.close();
                    }
                    None => {
                        requests_open = false;
                        self.close();
                    }
                },
                command = commands.recv(), if commands_open => match command {
                    Some(command) => {
                        let reply = Reply::for_bus(&command);
                        self.on_command(command, reply);
                    }
                    None => {
                        commands_open = false;
                        self.close();
                    }
                },
                Some(_) = self.bookmarks.join_next() => {}
            }
        }
        let result = self.last_outcome.take().transpose();
        for waiter in self.shutdown_waiters.drain(..) {
            let _ = waiter.send(result.clone());
        }
    }

    /// Não aceita sessões novas e manda parar a que estiver em andamento.
    fn close(&mut self) {
        self.closing = true;
        self.request_stop();
    }

    fn request_stop(&mut self) {
        if let Some(active) = &self.active {
            active.stop.send_replace(true);
            self.state.send_replace(SessionState::Stopping {
                session_id: active.id,
            });
        }
    }

    fn on_command(&mut self, command: CoreCommand, reply: Reply) {
        match command {
            CoreCommand::StartSession { .. } => self.on_start(command, reply),
            CoreCommand::StopSession { session_id, reason } => {
                self.on_stop(session_id, reason, reply);
            }
            CoreCommand::AddBookmark {
                session_id,
                timestamp_ms,
                label,
            } => self.on_bookmark(session_id, timestamp_ms, label, reply),
            CoreCommand::EnrichActiveSession { .. } => reply.send(
                Err(SessionError::Unsupported(
                    "mudar os dados de uma sessão em andamento",
                )),
                &self.bus,
            ),
        }
    }

    fn on_start(&mut self, command: CoreCommand, reply: Reply) {
        match self.start_session(command) {
            Ok(mut active) => {
                self.state.send_replace(SessionState::Starting {
                    session_id: active.id,
                });
                active.start_reply = Some(reply);
                self.active = Some(active);
            }
            Err(e) => reply.send(Err(e), &self.bus),
        }
    }

    /// Valida o comando e cria a thread da sessão.
    fn start_session(&self, command: CoreCommand) -> Result<ActiveSession, SessionError> {
        let CoreCommand::StartSession {
            command_id: _,
            session_id,
            mode,
            persist_to_disk,
            target_process_pids,
            metadata,
            hotwords,
            speaker_hints,
            auto_stop_eligible,
            encrypt_session,
        } = command
        else {
            return Err(SessionError::Unsupported("comando inesperado"));
        };
        if self.closing {
            return Err(SessionError::Closed);
        }
        if let Some(active) = &self.active {
            return Err(SessionError::Busy(active.id));
        }
        // Gravar em disco ou em claro contra o pedido seria pior que não gravar.
        if !persist_to_disk {
            return Err(SessionError::Unsupported("sessão sem gravação em disco"));
        }
        if encrypt_session == Some(true) {
            return Err(SessionError::Unsupported("sessão criptografada"));
        }
        let ignored = [
            (!hotwords.is_empty(), "palavras-chave (hotwords)"),
            (!speaker_hints.is_empty(), "lista de participantes"),
            (auto_stop_eligible, "parada automática por silêncio"),
        ];
        let warnings = ignored
            .into_iter()
            .filter(|(requested, _)| *requested)
            .map(|(_, what)| format!("ainda não suportado, pedido ignorado: {what}"))
            .collect();

        let id = session_id.unwrap_or_else(Uuid::new_v4);
        let (stop, stop_rx) = watch::channel(false);
        let job = SessionJob {
            id,
            mode,
            target_process_pids,
            metadata,
            warnings,
            store: Arc::clone(&self.store),
            bus: self.bus.clone(),
            planner: Arc::clone(&self.planner),
            messages: self.messages_tx.clone(),
            stop: stop_rx,
            last_recognizer: Arc::clone(&self.last_recognizer),
            lease: None,
        };
        std::thread::Builder::new()
            .name("kage-session".into())
            .spawn(move || run_session(job))
            .map_err(|e| SessionError::StartFailed(e.to_string()))?;
        Ok(ActiveSession {
            id,
            stop,
            start_reply: None,
            stop_replies: Vec::new(),
        })
    }

    fn on_stop(&mut self, session_id: SessionId, reason: StopReason, reply: Reply) {
        match self.active.as_mut().filter(|a| a.id == session_id) {
            // Já parando: responde junto com o primeiro pedido.
            Some(active) => {
                tracing::info!(%session_id, ?reason, "parada da sessão pedida");
                active.stop_replies.push(reply);
                self.request_stop();
            }
            None => reply.send(Err(SessionError::NotActive(session_id)), &self.bus),
        }
    }

    fn on_bookmark(
        &mut self,
        session_id: SessionId,
        timestamp_ms: u64,
        label: Option<String>,
        reply: Reply,
    ) {
        let refusal = match self.active.as_ref().filter(|a| a.id == session_id) {
            None => Some(SessionError::NotActive(session_id)),
            // A pasta da sessão ainda pode não existir.
            Some(active) if active.start_reply.is_some() => {
                Some(SessionError::StillStarting(session_id))
            }
            Some(_) => None,
        };
        if let Some(e) = refusal {
            reply.send(Err(e), &self.bus);
            return;
        }
        let (store, bus) = (Arc::clone(&self.store), self.bus.clone());
        self.bookmarks.spawn(async move {
            let result = catch_panic(store.add_bookmark(session_id, timestamp_ms, label))
                .await
                .and_then(|added| added.map_err(|e| e.to_string()))
                .map(|bookmark| {
                    bus.publish(CoreEvent::BookmarkAdded {
                        session_id,
                        timestamp_ms: bookmark.timestamp_ms,
                        label: bookmark.label.clone(),
                    });
                    CommandOutput::BookmarkAdded(bookmark)
                })
                .map_err(SessionError::Bookmark);
            reply.send(result, &bus);
        });
    }

    fn on_message(&mut self, message: Message) {
        match message {
            Message::AudioFailed => self.request_stop(),
            Message::Started {
                started_at,
                transcribing,
            } => {
                let Some(active) = self.active.as_mut() else {
                    return;
                };
                // Com a parada já pedida, o estado continua `Stopping`.
                if !*active.stop.borrow() {
                    self.state.send_replace(SessionState::Recording {
                        session_id: active.id,
                        started_at,
                        transcribing,
                    });
                }
                if let Some(reply) = active.start_reply.take() {
                    reply.send(Ok(CommandOutput::Started(active.id)), &self.bus);
                }
            }
            Message::Ended(outcome) => {
                let Some(active) = self.active.take() else {
                    return;
                };
                // Livre antes de responder: quem recebe a resposta já pode iniciar outra.
                self.state.send_replace(SessionState::Idle);
                let canceled = matches!(outcome, Err(SessionError::Canceled));
                if self.closing && !canceled {
                    self.last_outcome = Some(outcome.clone());
                }
                match (active.start_reply, &outcome) {
                    (Some(reply), Err(e)) => reply.send(Err(e.clone()), &self.bus),
                    (None, Err(e)) => {
                        self.bus.publish(CoreEvent::SessionFailed {
                            session_id: active.id,
                            reason: e.to_string(),
                        });
                    }
                    (_, Ok(_)) => {}
                }
                for reply in active.stop_replies {
                    // Cancelar era o que o `StopSession` queria: no barramento, não é uma falha.
                    if canceled && matches!(reply, Reply::Bus { .. }) {
                        continue;
                    }
                    reply.send(outcome.clone().map(CommandOutput::Stopped), &self.bus);
                }
            }
        }
    }
}

/// Tudo o que a thread de uma sessão precisa.
struct SessionJob {
    id: SessionId,
    mode: CaptureMode,
    target_process_pids: Vec<u32>,
    metadata: SessionMetadata,
    warnings: Vec<String>,
    store: Arc<dyn SessionStore>,
    bus: EventBus,
    planner: SessionPlanner,
    messages: mpsc::UnboundedSender<Message>,
    stop: watch::Receiver<bool>,
    last_recognizer: LastRecognizer,
    /// Além do que a gravação guarda: cobre o [`rescue`], que roda depois de ela ser largada. É
    /// solto antes do [`Message::Ended`], então quem recebe a falha já pode recuperar a sessão.
    lease: Option<SessionLease>,
}

fn run_session(job: SessionJob) {
    let messages = job.messages.clone();
    let runtime = match new_runtime() {
        Ok(runtime) => runtime,
        Err(e) => {
            let error = SessionError::StartFailed(e.to_string());
            let _ = messages.send(Message::Ended(Err(error)));
            return;
        }
    };
    let result = catch_unwind(AssertUnwindSafe(|| runtime.block_on(session(job))))
        .unwrap_or_else(|p| Err(SessionError::FinalizeFailed(panic_text(p.as_ref()))));
    let _ = messages.send(Message::Ended(result.map(Arc::new)));
    runtime.shutdown_background();
}

async fn session(mut job: SessionJob) -> Result<RecordingOutcome, SessionError> {
    let (mut rec, stt_drain_timeout) = start(&mut job).await?;
    let _ = job.messages.send(Message::Started {
        started_at: rec.started_at,
        transcribing: rec.is_transcribing(),
    });
    let mut relay = Relay {
        bus: job.bus.clone(),
        session_id: job.id,
        last_storage_error: None,
        captions: Vec::new(),
    };
    for warning in std::mem::take(&mut job.warnings) {
        relay.warn(warning);
    }

    let mut tick = tokio::time::interval(PUMP_INTERVAL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut warned_panic = false;
    loop {
        tokio::select! {
            biased;
            () = stop_requested(&mut job.stop) => break,
            _ = tick.tick() => {}
        }
        if let Some(reason) = rec.audio_failure() {
            relay.warn(format!(
                "o áudio parou de ser gravado, encerrando a sessão: {reason}"
            ));
            let _ = job.messages.send(Message::AudioFailed);
            break;
        }
        match catch_panic(rec.pump()).await {
            Ok(pumped) => relay.pumped(&pumped),
            // O áudio não depende daqui, e as frases pendentes são tentadas de novo no próximo tique.
            Err(e) if !warned_panic => {
                warned_panic = true;
                relay.warn(format!(
                    "falha ao gravar as frases ({e}); o áudio continua gravando, e elas serão \
                     tentadas de novo"
                ));
            }
            Err(_) => {}
        }
    }
    finish(&job, rec, relay, stt_drain_timeout).await
}

/// Monta e inicia a gravação; devolve também o prazo das últimas frases. Um pânico aqui também
/// fecha a sessão no storage.
async fn start(job: &mut SessionJob) -> Result<(ActiveRecording, Duration), SessionError> {
    let mut plan = catch_unwind(AssertUnwindSafe(|| (job.planner)(job.mode, &job.metadata)))
        .unwrap_or_else(|p| Err(panic_text(p.as_ref())))
        .map_err(SessionError::StartFailed)?;
    let failed = |e: String| SessionError::StartFailed(e);

    // Reusar um id apontaria o índice para a pasta nova e esconderia a gravação antiga.
    let existing = job
        .store
        .find_sessions_by_id_prefix(&job.id.to_string(), 1)
        .await
        .map_err(|e| failed(e.to_string()))?;
    if !existing.is_empty() {
        return Err(failed(format!("a sessão {} já existe", job.id)));
    }

    job.warnings.append(&mut plan.warnings);
    let transcription = match plan.transcription.take() {
        Some(factory) => {
            let prepared = if previous_recognizer_exited(job).await {
                prepare(factory, plan.transcription_timeout, &mut job.stop).await
            } else {
                Err("o reconhecedor da sessão anterior ainda não terminou".into())
            };
            match prepared {
                Ok(prepared) => {
                    job.warnings.extend(prepared.warnings);
                    *last_recognizer(job) = Some(prepared.transcription.recognizer.monitor());
                    Some(prepared.transcription)
                }
                Err(e) => {
                    job.warnings
                        .push(format!("transcrição desligada, só o áudio é gravado: {e}"));
                    None
                }
            }
        }
        None => None,
    };

    // Nada foi aberto nem criado ainda: o mic não pode ligar depois de alguém mandar parar.
    if *job.stop.borrow() || job.stop.has_changed().is_err() {
        return Err(SessionError::Canceled);
    }

    let mut metadata = job.metadata.clone();
    metadata.language_hint = Some(plan.languages.session_hint(channels_for(job.mode)));
    let request = RecordingRequest {
        session_id: job.id,
        metadata,
        capture: CaptureConfig {
            mode: job.mode,
            target_process_pids: job.target_process_pids.clone(),
            ..plan.capture
        },
        backend_events: Some(backend_warnings(job.bus.clone(), job.id)),
    };
    job.lease = recording::hold_session(job.store.as_ref(), job.id);
    let started = catch_panic(recording::start_held(
        Arc::clone(&job.store),
        job.bus.clone(),
        plan.backend,
        request,
        transcription,
        Some(plan.languages),
        job.lease.clone(),
    ))
    .await;
    match started {
        Ok(Ok(rec)) => Ok((rec, plan.stt_drain_timeout)),
        Ok(Err(e)) => Err(failed(e.to_string())),
        Err(panic) => {
            let _ = rescue(job, Utc::now()).await;
            Err(failed(panic))
        }
    }
}

fn last_recognizer(job: &SessionJob) -> std::sync::MutexGuard<'_, Option<RecognizerMonitor>> {
    job.last_recognizer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// `false` = o reconhecedor da sessão anterior continua preso no provedor.
async fn previous_recognizer_exited(job: &SessionJob) -> bool {
    let Some(monitor) = last_recognizer(job).clone() else {
        return true;
    };
    let deadline = tokio::time::Instant::now() + RECOGNIZER_EXIT_GRACE;
    while monitor.is_running() {
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    true
}

/// Roda a montagem da transcrição numa thread própria. Quem demora demais é largado: a thread
/// termina sozinha e descarta o que montou.
async fn prepare(
    factory: TranscriptionFactory,
    timeout: Duration,
    stop: &mut watch::Receiver<bool>,
) -> Result<PreparedTranscription, String> {
    let (tx, rx) = oneshot::channel();
    std::thread::Builder::new()
        .name("kage-stt-prepare".into())
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(factory))
                .unwrap_or_else(|p| Err(panic_text(p.as_ref())));
            let _ = tx.send(result);
        })
        .map_err(|e| e.to_string())?;
    tokio::select! {
        biased;
        result = rx => result.unwrap_or_else(|_| Err("a montagem foi interrompida".into())),
        () = stop_requested(stop) => Err("a parada foi pedida durante o início".into()),
        () = tokio::time::sleep(timeout) => Err(format!(
            "não ficou pronta em {} s (há um pedido de permissão esperando resposta?)",
            timeout.as_secs_f32()
        )),
    }
}

/// Finaliza a sessão. Se o `stop` falhar, ainda tenta fechá-la com o áudio que está em disco.
async fn finish(
    job: &SessionJob,
    rec: ActiveRecording,
    mut relay: Relay,
    stt_drain_timeout: Duration,
) -> Result<RecordingOutcome, SessionError> {
    let ended_at = Utc::now();
    let mut warnings = Vec::new();
    let stopping = rec.stop_within(Some(stt_drain_timeout), &mut warnings, |p| relay.pumped(p));
    let cause = match catch_panic(stopping).await {
        Ok(Ok(outcome)) => return Ok(outcome),
        // Só o `recover_on_startup` repara o `.part`.
        Ok(Err(e @ RecordError::AudioIncomplete { .. })) => {
            return Err(SessionError::FinalizeFailed(e.to_string()));
        }
        Ok(Err(e)) => e.to_string(),
        Err(panic) => panic,
    };
    let finalized = rescue(job, ended_at)
        .await
        .map_err(|e| SessionError::FinalizeFailed(format!("{cause}; {e}")))?;
    let warning = format!("o encerramento falhou e foi refeito: {cause}");
    relay.warn(warning.clone());
    warnings.push(warning);
    job.bus.publish(CoreEvent::SessionCompleted {
        session_id: job.id,
        completed_at: ended_at,
        session_dir: finalized.session_dir.clone(),
        audio_path: finalized.audio_path.clone().unwrap_or_default(),
        transcript_txt_path: finalized.transcript_txt_path.clone(),
        transcript_json_path: finalized.transcript_json_path.clone(),
    });
    Ok(RecordingOutcome {
        segments_saved: finalized.segment_count,
        finalized,
        ended_at,
        ingest: None,
        stt: None,
        utterances: Vec::new(),
        bleed_discarded: None,
        warnings,
    })
}

/// Finaliza no storage uma sessão cujo caminho normal falhou. Com o `audio.wav.part` ainda aberto,
/// não mexe nela: finalizada assim, o `recover_on_startup` não a trataria mais como interrompida.
async fn rescue(job: &SessionJob, ended_at: DateTime<Utc>) -> Result<FinalizedSession, String> {
    let summary = job
        .store
        .find_sessions_by_id_prefix(&job.id.to_string(), 1)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .next()
        .ok_or("a sessão não chegou a ser criada")?;
    let part = part_path(&summary.dir_path);
    let deadline = tokio::time::Instant::now() + RESCUE_TIMEOUT;
    while part.exists() {
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "o áudio está em {} (depois de 30 s, rode `kage-core doctor`)",
                part.display()
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    job.store
        .finalize_session(job.id, ended_at)
        .await
        .map_err(|e| {
            format!(
                "{e}; a sessão está em {} (rode `kage-core doctor`)",
                summary.dir_path.display()
            )
        })
}

/// Publica no barramento o que a gravação só devolve pelo `pump`.
struct Relay {
    bus: EventBus,
    session_id: SessionId,
    /// O índice é tentado a cada `pump`: o mesmo erro sai uma vez só.
    last_storage_error: Option<String>,
    /// Canais com uma legenda na tela.
    captions: Vec<AudioChannelSource>,
}

impl Relay {
    fn warn(&self, message: String) {
        warn(&self.bus, self.session_id, message);
    }

    fn pumped(&mut self, pumped: &Pumped) {
        for channel in [
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        ] {
            // Só a legenda mais nova; e nenhuma se a frase final já saiu, ou ela ficaria na tela.
            let finished = pumped.segments.iter().any(|s| s.channel == channel);
            let last = pumped.partials.iter().rev().find(|(c, _)| *c == channel);
            let text = if finished {
                self.captions.retain(|c| *c != channel);
                continue;
            } else if pumped.ended_without_text.contains(&channel) {
                // Apaga a legenda, se houver uma.
                if !self.captions.contains(&channel) {
                    continue;
                }
                self.captions.retain(|c| *c != channel);
                String::new()
            } else if let Some((_, text)) = last {
                if !self.captions.contains(&channel) {
                    self.captions.push(channel);
                }
                text.clone()
            } else {
                continue;
            };
            self.bus.publish(CoreEvent::TranscriptPartial {
                session_id: self.session_id,
                channel,
                text,
            });
        }
        for (channel, error) in &pumped.provider_errors {
            self.warn(format!("transcrição ({}): {error}", channel.as_str()));
        }
        if pumped.storage_error != self.last_storage_error {
            if let Some(e) = &pumped.storage_error {
                self.warn(format!("índice: {e} (as frases serão gravadas de novo)"));
            }
            self.last_storage_error = pumped.storage_error.clone();
        }
    }
}

fn warn(bus: &EventBus, session_id: SessionId, message: String) {
    bus.publish(CoreEvent::SessionWarning {
        session_id,
        message,
    });
}

/// Problemas da captura que não têm evento próprio. As reconstruções do stream são rotina (o áudio
/// do sistema ocioso gera várias) e ficam no log.
fn backend_warnings(bus: EventBus, session_id: SessionId) -> BackendEventSink {
    Arc::new(move |event| match event {
        BackendEvent::DeviceDisconnected { channel, detail } => {
            let what = if channel == AudioChannelSource::LocalMic {
                "microfone"
            } else {
                "áudio do sistema"
            };
            warn(&bus, session_id, format!("{what}: {detail}"));
        }
        BackendEvent::TargetProcessExited { pid } => {
            warn(
                &bus,
                session_id,
                format!("o processo gravado ({pid}) foi encerrado"),
            );
        }
        BackendEvent::StreamRestarted { .. } => {
            tracing::debug!(%session_id, ?event, "stream de captura reconstruído");
        }
        BackendEvent::DeviceSwitched { .. } => {}
    })
}

/// Termina quando a parada é pedida ou o ator deixa de existir.
async fn stop_requested(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|requested| *requested).await;
}

/// Espera `future`, transformando um pânico dele em erro.
async fn catch_panic<F: Future>(future: F) -> Result<F::Output, String> {
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(
        |cx| match catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(cx))) {
            Ok(Poll::Ready(output)) => Poll::Ready(Ok(output)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(p) => Poll::Ready(Err(panic_text(p.as_ref()))),
        },
    )
    .await
}

fn panic_text(payload: &(dyn Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("sem mensagem");
    format!("pânico interno: {text}")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::Mutex;
    use std::time::Instant;

    use kage_core_audio::mock::{MockAudioBackend, MockSignal, MockTrack};
    use kage_core_audio::{AudioError, CaptureSinks};
    use kage_core_bus::{CommandBus, SpeakerHint, TranscriptSegment};
    use kage_core_router::ProviderFailure;
    use kage_core_storage::{
        RecoveryReport, ReplacedTranscript, RuntimeMode, SearchHit, SessionDetail, SessionStatus,
        SessionSummary, SqliteSessionStore, StorageError, WorkspacePaths,
    };
    use kage_core_stt::{SequentialRecognizer, StreamingSttSession, SttStreamEvent};
    use kage_core_vad::{VadConfig, VadSpeechChunk};
    use tokio::sync::broadcast;

    use super::*;

    /// Folga para a máquina carregada; nenhum teste chega perto disso quando passa.
    const LIMIT: Duration = Duration::from_secs(120);

    // === Peças falsas ===

    /// Storage real num diretório temporário, com falhas ligadas pelo teste.
    struct TestStore {
        inner: SqliteSessionStore,
        append_panics: AtomicBool,
        finalize_failures: AtomicU32,
        /// Quem segura esta trava faz os marcadores esperarem.
        bookmark_gate: tokio::sync::Mutex<()>,
    }

    impl TestStore {
        /// Todo teste do ator confere: a sessão está travada ao ser criada e ao ser finalizada,
        /// inclusive quando o encerramento é refeito.
        fn assert_held(&self, session_id: SessionId) {
            assert!(self.is_held(session_id), "sessão sem a trava de uso");
        }

        fn is_held(&self, session_id: SessionId) -> bool {
            matches!(
                self.inner.hold_session(session_id),
                Err(StorageError::Conflict(_))
            )
        }
    }

    #[async_trait::async_trait]
    impl SessionStore for TestStore {
        async fn recover_on_startup(&self) -> Result<RecoveryReport, StorageError> {
            self.inner.recover_on_startup().await
        }
        fn hold_session(&self, session_id: SessionId) -> Result<SessionLease, StorageError> {
            self.inner.hold_session(session_id)
        }
        async fn create_session(
            &self,
            session_id: SessionId,
            mode: CaptureMode,
            started_at: DateTime<Utc>,
            metadata: &SessionMetadata,
        ) -> Result<std::path::PathBuf, StorageError> {
            self.assert_held(session_id);
            self.inner
                .create_session(session_id, mode, started_at, metadata)
                .await
        }
        async fn append_segments(
            &self,
            segments: &[TranscriptSegment],
        ) -> Result<usize, StorageError> {
            assert!(!self.append_panics.load(Ordering::SeqCst), "índice quebrou");
            self.inner.append_segments(segments).await
        }
        async fn finalize_session(
            &self,
            session_id: SessionId,
            ended_at: DateTime<Utc>,
        ) -> Result<FinalizedSession, StorageError> {
            self.assert_held(session_id);
            let left = self.finalize_failures.load(Ordering::SeqCst);
            if left > 0 {
                self.finalize_failures.store(left - 1, Ordering::SeqCst);
                return Err(StorageError::Database("banco ocupado".into()));
            }
            self.inner.finalize_session(session_id, ended_at).await
        }
        async fn save_manual_notes(
            &self,
            session_id: SessionId,
            markdown: &str,
            expected_sha256: Option<&str>,
        ) -> Result<String, StorageError> {
            self.inner
                .save_manual_notes(session_id, markdown, expected_sha256)
                .await
        }
        async fn update_summary(
            &self,
            session_id: SessionId,
            markdown: &str,
            template_id: &str,
        ) -> Result<String, StorageError> {
            self.inner
                .update_summary(session_id, markdown, template_id)
                .await
        }
        async fn search_fts(
            &self,
            query: &str,
            limit: usize,
        ) -> Result<Vec<SearchHit>, StorageError> {
            self.inner.search_fts(query, limit).await
        }
        async fn list_sessions(
            &self,
            limit: usize,
            offset: usize,
        ) -> Result<Vec<SessionSummary>, StorageError> {
            self.inner.list_sessions(limit, offset).await
        }
        async fn find_sessions_by_id_prefix(
            &self,
            prefix: &str,
            limit: usize,
        ) -> Result<Vec<SessionSummary>, StorageError> {
            self.inner.find_sessions_by_id_prefix(prefix, limit).await
        }
        async fn replace_transcript(
            &self,
            session_id: SessionId,
            segments: &[TranscriptSegment],
        ) -> Result<ReplacedTranscript, StorageError> {
            self.inner.replace_transcript(session_id, segments).await
        }
        async fn get_session_detail(
            &self,
            session_id: SessionId,
        ) -> Result<SessionDetail, StorageError> {
            self.inner.get_session_detail(session_id).await
        }
        async fn add_bookmark(
            &self,
            session_id: SessionId,
            timestamp_ms: u64,
            label: Option<String>,
        ) -> Result<Bookmark, StorageError> {
            let _open = self.bookmark_gate.lock().await;
            self.inner
                .add_bookmark(session_id, timestamp_ms, label)
                .await
        }
    }

    /// Um tom no mic em tempo real, até alguém parar.
    fn mic() -> MockAudioBackend {
        let track = MockTrack {
            signal: MockSignal::Sine {
                freq_hz: 440.0,
                amplitude: 0.5,
            },
            sample_rate_hz: 48_000,
            channels: 1,
        };
        let mut backend = MockAudioBackend::new(Some(track), None, Duration::from_secs(120));
        backend.realtime = true;
        backend
    }

    /// Mic que falha, espera ou entra em pânico conforme o teste.
    struct Misbehaving {
        mic: MockAudioBackend,
        on_start: Box<dyn FnMut() -> Result<(), AudioError> + Send>,
        on_stop: Box<dyn FnMut() -> Result<(), AudioError> + Send>,
    }

    impl Misbehaving {
        fn on_start(f: impl FnMut() -> Result<(), AudioError> + Send + 'static) -> Self {
            Self {
                mic: mic(),
                on_start: Box::new(f),
                on_stop: Box::new(|| Ok(())),
            }
        }

        fn on_stop(f: impl FnMut() -> Result<(), AudioError> + Send + 'static) -> Self {
            Self {
                on_stop: Box::new(f),
                ..Self::on_start(|| Ok(()))
            }
        }
    }

    impl AudioCaptureBackend for Misbehaving {
        fn backend_name(&self) -> &'static str {
            "misbehaving"
        }
        fn start(&mut self, config: &CaptureConfig, sinks: CaptureSinks) -> Result<(), AudioError> {
            (self.on_start)()?;
            self.mic.start(config, sinks)
        }
        fn stop(&mut self) -> Result<(), AudioError> {
            self.mic.stop()?;
            (self.on_stop)()
        }
    }

    /// O que o [`Held`] recebeu. O áudio só acaba quando o teste chama `release`.
    #[derive(Default)]
    struct Capture {
        config: Mutex<Option<CaptureConfig>>,
        sinks: Mutex<Option<CaptureSinks>>,
    }

    impl Capture {
        fn release(&self) {
            drop(self.sinks.lock().unwrap().take());
        }
    }

    /// Backend que entrega 10 ms por canal e deixa as pontas do áudio com o teste.
    struct Held {
        capture: Arc<Capture>,
        on_stop: Box<dyn FnMut() + Send>,
    }

    impl Held {
        fn new(on_stop: impl FnMut() + Send + 'static) -> (Arc<Capture>, Self) {
            let capture = Arc::new(Capture::default());
            let backend = Self {
                capture: Arc::clone(&capture),
                on_stop: Box::new(on_stop),
            };
            (capture, backend)
        }
    }

    impl AudioCaptureBackend for Held {
        fn backend_name(&self) -> &'static str {
            "held"
        }
        fn start(
            &mut self,
            config: &CaptureConfig,
            mut sinks: CaptureSinks,
        ) -> Result<(), AudioError> {
            for lane in [&mut sinks.mic, &mut sinks.system].into_iter().flatten() {
                lane.push_interleaved(48_000, 1, &[0.5; 480], 0);
            }
            *self.capture.config.lock().unwrap() = Some(config.clone());
            *self.capture.sinks.lock().unwrap() = Some(sinks);
            Ok(())
        }
        fn stop(&mut self) -> Result<(), AudioError> {
            (self.on_stop)();
            Ok(())
        }
    }

    /// Sessão de STT que nunca é usada: os testes escrevem direto na saída da fila.
    struct NoStt;

    impl StreamingSttSession for NoStt {
        fn provider_id(&self) -> &'static str {
            "none"
        }
        fn begin_utterance(&mut self, _: u64, _: u64) -> Result<(), ProviderFailure> {
            Ok(())
        }
        fn push_audio(&mut self, _: &[f32]) -> Result<(), ProviderFailure> {
            Ok(())
        }
        fn end_utterance(&mut self) -> Result<(), ProviderFailure> {
            Ok(())
        }
    }

    /// Sessão de STT cujo encerramento só termina quando o teste larga o `Sender`.
    struct StuckStt(Receiver<()>);

    impl Drop for StuckStt {
        fn drop(&mut self) {
            let _ = self.0.recv();
        }
    }

    impl StreamingSttSession for StuckStt {
        fn provider_id(&self) -> &'static str {
            "stuck"
        }
        fn begin_utterance(&mut self, _: u64, _: u64) -> Result<(), ProviderFailure> {
            Ok(())
        }
        fn push_audio(&mut self, _: &[f32]) -> Result<(), ProviderFailure> {
            Ok(())
        }
        fn end_utterance(&mut self) -> Result<(), ProviderFailure> {
            Ok(())
        }
    }

    /// Transcrição cujos eventos saem do `Sender` devolvido.
    fn transcription() -> (Sender<SttStreamEvent>, TranscriptionFactory) {
        transcription_with(HashMap::<_, NoStt>::new(), 0)
    }

    /// Como [`transcription`], com estas sessões e `backlog` falas já na fila do mic.
    fn transcription_with<S: StreamingSttSession + 'static>(
        sessions: HashMap<AudioChannelSource, S>,
        backlog: u64,
    ) -> (Sender<SttStreamEvent>, TranscriptionFactory) {
        let (tx, events) = channel();
        // Vivo até o fim do processo: o provedor não fechou, só não responde.
        let (results_tx, results) = channel();
        std::mem::forget(results_tx);
        let factory: TranscriptionFactory = Box::new(move || {
            let (output, _) = channel();
            let recognizer = SequentialRecognizer::spawn(sessions, results, output);
            for i in 0..backlog {
                recognizer.submit(VadSpeechChunk {
                    session_id: Uuid::nil(),
                    channel: AudioChannelSource::LocalMic,
                    start_ms: i * 200,
                    end_ms: i * 200 + 100,
                    sample_rate_hz: 16_000,
                    samples_16khz_mono: vec![0.1; 1_600],
                    max_speech_probability: 0.9,
                });
            }
            Ok(PreparedTranscription {
                transcription: Transcription {
                    recognizer,
                    events,
                    vad: VadConfig::meeting_default(),
                    detectors: Vec::new(),
                    bleed_gate: None,
                },
                warnings: vec!["aviso da montagem".into()],
            })
        });
        (tx, factory)
    }

    fn phrase(text: &str, is_final: bool) -> SttStreamEvent {
        SttStreamEvent {
            channel: AudioChannelSource::LocalMic,
            utterance_id: 0,
            start_ms: 0,
            end_ms: 500,
            text: text.into(),
            is_final,
            confidence: None,
            provider: "fake".into(),
        }
    }

    fn plan(
        backend: impl AudioCaptureBackend + 'static,
        transcription: Option<TranscriptionFactory>,
    ) -> SessionPlan {
        SessionPlan {
            backend: Box::new(backend),
            capture: CaptureConfig::default(),
            languages: ChannelLanguages::uniform("pt-BR"),
            transcription,
            transcription_timeout: LIMIT,
            stt_drain_timeout: LIMIT,
            warnings: Vec::new(),
        }
    }

    /// Usa cada plano uma vez, na ordem; depois, só o mic.
    fn plans(list: Vec<SessionPlan>) -> SessionPlanner {
        let list = Mutex::new(std::collections::VecDeque::from(list));
        Arc::new(move |_, _| {
            let next = list.lock().unwrap().pop_front();
            Ok(next.unwrap_or_else(|| plan(mic(), None)))
        })
    }

    struct Fixture {
        store: Arc<TestStore>,
        events: broadcast::Receiver<CoreEvent>,
        commands: Option<CommandBus>,
        handle: Option<SessionHandle>,
        _root: tempfile::TempDir,
    }

    impl Fixture {
        fn new(planner: SessionPlanner) -> Self {
            Self::with_bus(planner, EventBus::new(1024))
        }

        fn with_bus(planner: SessionPlanner, bus: EventBus) -> Self {
            let root = tempfile::tempdir().unwrap();
            let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.path().into());
            let store = Arc::new(TestStore {
                inner: SqliteSessionStore::open(paths)
                    .unwrap()
                    .with_active_part_grace(Duration::ZERO),
                append_panics: AtomicBool::new(false),
                finalize_failures: AtomicU32::new(0),
                bookmark_gate: tokio::sync::Mutex::new(()),
            });
            let events = bus.subscribe();
            let (commands, rx) = CommandBus::channel(8);
            let handle = spawn(rx, store.clone(), bus, planner).unwrap();
            Self {
                store,
                events,
                commands: Some(commands),
                handle: Some(handle),
                _root: root,
            }
        }

        fn handle(&self) -> SessionHandle {
            self.handle.clone().unwrap()
        }

        async fn start(&self) -> SessionId {
            match execute(&self.handle(), start_command()).await.unwrap() {
                CommandOutput::Started(id) => id,
                other => panic!("{other:?}"),
            }
        }

        /// Espera um evento que `pick` aceite.
        async fn event<T>(&mut self, mut pick: impl FnMut(&CoreEvent) -> Option<T>) -> T {
            tokio::time::timeout(LIMIT, async {
                loop {
                    let event = self.events.recv().await.expect("barramento aberto");
                    if let Some(found) = pick(&event) {
                        return found;
                    }
                }
            })
            .await
            .expect("o evento não chegou")
        }

        /// Todos os eventos até o primeiro que `last` aceite, inclusive.
        async fn events_until(&mut self, last: impl Fn(&CoreEvent) -> bool) -> Vec<CoreEvent> {
            let mut seen = Vec::new();
            self.event(|e| {
                seen.push(e.clone());
                last(e).then_some(())
            })
            .await;
            seen
        }

        async fn partial(&mut self) -> String {
            self.event(|e| match e {
                CoreEvent::TranscriptPartial { text, .. } => Some(text.clone()),
                _ => None,
            })
            .await
        }

        async fn session_dir(&self, id: SessionId) -> std::path::PathBuf {
            let detail = self.store.get_session_detail(id).await.unwrap();
            detail.session_dir
        }

        async fn warning(&mut self, part: &str) -> String {
            self.event(|e| match e {
                CoreEvent::SessionWarning { message, .. } if message.contains(part) => {
                    Some(message.clone())
                }
                _ => None,
            })
            .await
        }

        async fn completed(&mut self) -> SessionId {
            self.event(|e| match e {
                CoreEvent::SessionCompleted { session_id, .. } => Some(*session_id),
                _ => None,
            })
            .await
        }

        /// A sessão terminou no índice, com o FLAC no disco e nada por recuperar.
        async fn assert_saved(&self, id: SessionId) {
            let detail = self.store.get_session_detail(id).await.unwrap();
            assert_eq!(detail.metadata.status, SessionStatus::Completed);
            let audio = detail.audio_path.expect("áudio salvo");
            assert!(audio.ends_with("audio.flac"), "{}", audio.display());
            assert!(std::fs::metadata(&audio).unwrap().len() > 0);
            assert!(!detail.session_dir.join("audio.wav.part").exists());
        }
    }

    async fn execute(handle: &SessionHandle, command: CoreCommand) -> CommandResult {
        tokio::time::timeout(LIMIT, handle.execute(command))
            .await
            .expect("o ator travou")
    }

    fn start_command() -> CoreCommand {
        start_with(|_, _| {})
    }

    /// `StartSession` só com o mic; `change` mexe em (`persist_to_disk`, `encrypt_session`).
    fn start_with(change: impl FnOnce(&mut bool, &mut Option<bool>)) -> CoreCommand {
        let (mut persist_to_disk, mut encrypt_session) = (true, None);
        change(&mut persist_to_disk, &mut encrypt_session);
        CoreCommand::StartSession {
            command_id: Uuid::new_v4(),
            session_id: None,
            mode: CaptureMode::MicOnly,
            persist_to_disk,
            target_process_pids: Vec::new(),
            metadata: SessionMetadata {
                title: Some("Ator".into()),
                ..SessionMetadata::default()
            },
            hotwords: Vec::new(),
            speaker_hints: Vec::new(),
            auto_stop_eligible: false,
            encrypt_session,
        }
    }

    fn stop(session_id: SessionId) -> CoreCommand {
        CoreCommand::StopSession {
            session_id,
            reason: StopReason::UserRequested,
        }
    }

    fn bookmark(session_id: SessionId) -> CoreCommand {
        CoreCommand::AddBookmark {
            session_id,
            timestamp_ms: 1_500,
            label: Some("  decisão ".into()),
        }
    }

    async fn stopped(handle: &SessionHandle, id: SessionId) -> Arc<RecordingOutcome> {
        match execute(handle, stop(id)).await.unwrap() {
            CommandOutput::Stopped(outcome) => outcome,
            other => panic!("{other:?}"),
        }
    }

    async fn wait_state(handle: &SessionHandle, wanted: impl FnMut(&SessionState) -> bool) {
        let mut state = handle.watch_state();
        tokio::time::timeout(LIMIT, state.wait_for(wanted))
            .await
            .expect("o estado não chegou")
            .unwrap();
    }

    /// Backend que avisa quando o `start` foi chamado e só segue quando o teste deixa.
    fn gated_start() -> (Receiver<()>, Sender<()>, Misbehaving) {
        let (entered_tx, entered) = channel();
        let (open, gate) = channel::<()>();
        let backend = Misbehaving::on_start(move || {
            let _ = entered_tx.send(());
            let _ = gate.recv();
            Ok(())
        });
        (entered, open, backend)
    }

    // === Testes ===

    #[tokio::test]
    async fn full_cycle_reports_state_events_and_the_final_result() {
        let (stt, factory) = transcription();
        let mut fx = Fixture::new(plans(vec![plan(mic(), Some(factory))]));
        let handle = fx.handle();
        assert_eq!(handle.state(), SessionState::Idle);

        let id = fx.start().await;
        assert!(matches!(
            handle.state(),
            SessionState::Recording { session_id, transcribing: true, .. } if session_id == id
        ));
        fx.warning("aviso da montagem").await;

        stt.send(phrase("bom d", false)).unwrap();
        assert_eq!(fx.partial().await, "bom d");
        stt.send(phrase("bom dia", true)).unwrap();
        let segment = fx
            .event(|e| match e {
                CoreEvent::TranscriptSegmentReady { segment } => Some(segment.clone()),
                _ => None,
            })
            .await;
        assert_eq!(segment.text, "bom dia");
        assert_eq!(segment.language.as_deref(), Some("pt-BR"));

        let outcome = stopped(&handle, id).await;
        assert_eq!(outcome.segments_saved, 1);
        assert!(outcome.ingest.as_ref().unwrap().recording.frames > 0);
        assert_eq!(handle.state(), SessionState::Idle);
        assert_eq!(fx.completed().await, id);
        fx.assert_saved(id).await;

        // Pronto para a próxima.
        let second = fx.start().await;
        assert_ne!(second, id);
        stopped(&handle, second).await;
    }

    #[tokio::test]
    async fn a_second_start_or_another_id_never_touches_the_active_session() {
        let fx = Fixture::new(plans(vec![]));
        let handle = fx.handle();
        let id = fx.start().await;

        let again = execute(&handle, start_command()).await;
        assert_eq!(again.unwrap_err(), SessionError::Busy(id));
        let other = Uuid::new_v4();
        for command in [stop(other), bookmark(other)] {
            let refused = execute(&handle, command).await;
            assert_eq!(refused.unwrap_err(), SessionError::NotActive(other));
        }

        assert!(matches!(handle.state(), SessionState::Recording { .. }));
        stopped(&handle, id).await;
        fx.assert_saved(id).await;
        assert_eq!(fx.store.list_sessions(10, 0).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn stopping_twice_gives_both_callers_the_same_result() {
        let fx = Fixture::new(plans(vec![]));
        let handle = fx.handle();
        let id = fx.start().await;

        let (a, b) = tokio::join!(stopped(&handle, id), stopped(&handle, id));
        assert!(Arc::ptr_eq(&a, &b));
        let late = execute(&handle, stop(id)).await;
        assert_eq!(late.unwrap_err(), SessionError::NotActive(id));
    }

    #[tokio::test]
    async fn a_failed_start_leaves_the_actor_ready_for_another() {
        let denied =
            Misbehaving::on_start(|| Err(AudioError::PermissionOrSilence("mic negado".into())));
        let broken = Misbehaving::on_start(|| panic!("ponte quebrada"));
        let fx = Fixture::new(plans(vec![plan(denied, None), plan(broken, None)]));
        let handle = fx.handle();

        for cause in ["mic negado", "ponte quebrada"] {
            let error = execute(&handle, start_command()).await.unwrap_err();
            assert!(
                matches!(&error, SessionError::StartFailed(e) if e.contains(cause)),
                "{error}"
            );
            assert_eq!(handle.state(), SessionState::Idle);
        }
        // Nenhuma das duas ficou "gravando" no índice, nem depois do pânico.
        for session in fx.store.list_sessions(10, 0).await.unwrap() {
            assert_ne!(session.status, SessionStatus::Recording);
            assert!(!session.dir_path.join("audio.wav.part").exists());
        }

        let id = fx.start().await;
        stopped(&handle, id).await;
        fx.assert_saved(id).await;
    }

    #[tokio::test]
    async fn a_planner_error_or_panic_is_a_failed_start() {
        for panics in [false, true] {
            let planner: SessionPlanner = Arc::new(move |_, _| {
                assert!(!panics, "planner quebrado");
                Err("planner quebrado".into())
            });
            let fx = Fixture::new(planner);
            let error = execute(&fx.handle(), start_command()).await.unwrap_err();
            assert!(error.to_string().contains("planner quebrado"), "{error}");
            assert_eq!(fx.handle().state(), SessionState::Idle);
        }
    }

    #[tokio::test]
    async fn closing_the_command_bus_while_recording_saves_the_session() {
        let mut fx = Fixture::new(plans(vec![]));
        let id = fx.start().await;
        fx.commands = None;
        assert_eq!(fx.completed().await, id);
        fx.assert_saved(id).await;
        // O ator encerrou.
        tokio::time::timeout(LIMIT, fx.handle().requests.closed())
            .await
            .unwrap();
        let after = execute(&fx.handle(), start_command()).await;
        assert_eq!(after.unwrap_err(), SessionError::Closed);
    }

    #[tokio::test]
    async fn dropping_every_handle_while_recording_saves_the_session() {
        let mut fx = Fixture::new(plans(vec![]));
        let id = fx.start().await;
        fx.handle = None;
        assert_eq!(fx.completed().await, id);
        fx.assert_saved(id).await;
    }

    #[tokio::test]
    async fn shutdown_saves_the_session_and_says_how_it_ended() {
        let fx = Fixture::new(plans(vec![]));
        let handle = fx.handle();
        let id = fx.start().await;

        let outcome = handle.shutdown().await.unwrap().expect("havia uma sessão");
        assert_eq!(outcome.finalized.session_id, id);
        fx.assert_saved(id).await;
        let after = execute(&handle, start_command()).await;
        assert_eq!(after.unwrap_err(), SessionError::Closed);

        let idle = Fixture::new(plans(vec![]));
        assert!(idle.handle().shutdown().await.unwrap().is_none());
    }

    /// O app encerra o runtime dele antes de o ator terminar.
    #[test]
    fn the_session_outlives_the_runtime_of_the_caller() {
        let app = tokio::runtime::Runtime::new().unwrap();
        let (fx, id) = app.block_on(async {
            let fx = Fixture::new(plans(vec![]));
            let id = fx.start().await;
            (fx, id)
        });
        app.shutdown_background();

        let other = new_runtime().unwrap();
        other.block_on(async {
            assert!(matches!(
                fx.handle().state(),
                SessionState::Recording { .. }
            ));
            stopped(&fx.handle(), id).await;
            fx.assert_saved(id).await;
        });
    }

    #[tokio::test]
    async fn a_stop_during_the_start_is_kept_and_the_state_stays_available() {
        let (entered, open, mut backend) = gated_start();
        let (let_stop, gate) = channel::<()>();
        backend.on_stop = Box::new(move || {
            let _ = gate.recv();
            Ok(())
        });
        let fx = Fixture::new(plans(vec![plan(backend, None)]));
        let handle = fx.handle();
        let starting = tokio::spawn({
            let handle = handle.clone();
            async move { execute(&handle, start_command()).await }
        });
        tokio::task::spawn_blocking(move || entered.recv_timeout(LIMIT).unwrap())
            .await
            .unwrap();
        let SessionState::Starting { session_id: id } = handle.state() else {
            panic!("{:?}", handle.state());
        };
        let early = execute(&handle, bookmark(id)).await;
        assert_eq!(early.unwrap_err(), SessionError::StillStarting(id));

        let stopping = tokio::spawn({
            let handle = handle.clone();
            async move { stopped(&handle, id).await }
        });
        wait_state(&handle, |s| *s == SessionState::Stopping { session_id: id }).await;
        open.send(()).unwrap();

        assert!(matches!(
            starting.await.unwrap(),
            Ok(CommandOutput::Started(started)) if started == id
        ));
        // O `Started` atrasado não desfaz o `Stopping`.
        assert_eq!(handle.state(), SessionState::Stopping { session_id: id });
        drop(let_stop);
        assert_eq!(stopping.await.unwrap().finalized.session_id, id);
        assert_eq!(handle.state(), SessionState::Idle);
    }

    #[tokio::test]
    async fn dropping_everything_during_the_start_still_closes_the_session() {
        let (entered, open, backend) = gated_start();
        let mut fx = Fixture::new(plans(vec![plan(backend, None)]));
        let handle = fx.handle();
        let starting = tokio::spawn(async move { handle.execute(start_command()).await });
        tokio::task::spawn_blocking(move || entered.recv_timeout(LIMIT).unwrap())
            .await
            .unwrap();
        // Quem esperava o início desistiu, e o ator foi largado.
        starting.abort();
        fx.handle = None;
        fx.commands = None;
        open.send(()).unwrap();
        fx.completed().await;
        let sessions = fx.store.list_sessions(10, 0).await.unwrap();
        assert_eq!(sessions[0].status, SessionStatus::Completed);
    }

    #[tokio::test]
    async fn a_bookmark_is_saved_and_published() {
        let mut fx = Fixture::new(plans(vec![]));
        let handle = fx.handle();
        let id = fx.start().await;

        let CommandOutput::BookmarkAdded(added) = execute(&handle, bookmark(id)).await.unwrap()
        else {
            panic!("esperava o marcador");
        };
        assert_eq!(added.label.as_deref(), Some("decisão"));
        let published = fx
            .event(|e| match e {
                CoreEvent::BookmarkAdded {
                    session_id,
                    timestamp_ms,
                    label,
                } => Some((*session_id, *timestamp_ms, label.clone())),
                _ => None,
            })
            .await;
        assert_eq!(published, (id, 1_500, Some("decisão".into())));
        stopped(&handle, id).await;
        let detail = fx.store.get_session_detail(id).await.unwrap();
        assert_eq!(detail.bookmarks, [added]);
    }

    #[tokio::test]
    async fn a_bookmark_waiting_for_the_lock_does_not_delay_the_stop() {
        let fx = Fixture::new(plans(vec![]));
        let handle = fx.handle();
        let id = fx.start().await;
        let lock = fx.store.bookmark_gate.lock().await;

        let waiting = tokio::spawn({
            let handle = handle.clone();
            async move { execute(&handle, bookmark(id)).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        stopped(&handle, id).await;
        assert!(!waiting.is_finished(), "o marcador ainda espera a trava");

        // O encerramento espera o marcador.
        let closing = tokio::spawn({
            let handle = handle.clone();
            async move { handle.shutdown().await }
        });
        drop(lock);
        assert!(waiting.await.unwrap().is_ok());
        assert!(closing.await.unwrap().is_ok());
        let detail = fx.store.get_session_detail(id).await.unwrap();
        assert_eq!(detail.bookmarks.len(), 1);
    }

    #[tokio::test]
    async fn a_broken_or_slow_transcription_still_records_the_audio() {
        let failing: TranscriptionFactory = Box::new(|| Err("sem permissão".into()));
        let panicking: TranscriptionFactory = Box::new(|| panic!("modelo quebrado"));
        // Um pedido de permissão que ninguém responde.
        let (_never, forever) = channel::<()>();
        let hanging: TranscriptionFactory = Box::new(move || {
            let _ = forever.recv();
            Err("tarde demais".into())
        });
        let mut slow = plan(mic(), Some(hanging));
        slow.transcription_timeout = Duration::from_millis(100);
        let mut fx = Fixture::new(plans(vec![
            plan(mic(), Some(failing)),
            plan(mic(), Some(panicking)),
            slow,
        ]));
        let handle = fx.handle();

        for cause in ["sem permissão", "modelo quebrado", "não ficou pronta"] {
            let id = fx.start().await;
            assert!(matches!(
                handle.state(),
                SessionState::Recording {
                    transcribing: false,
                    ..
                }
            ));
            let warning = fx.warning(cause).await;
            assert!(warning.contains("só o áudio"), "{warning}");
            // Ao menos um bloco no disco.
            tokio::time::sleep(Duration::from_millis(100)).await;
            stopped(&handle, id).await;
            fx.assert_saved(id).await;
        }
    }

    #[tokio::test]
    async fn a_stop_while_preparing_cancels_without_opening_the_capture() {
        let (_never, forever) = channel::<()>();
        let hanging: TranscriptionFactory = Box::new(move || {
            let _ = forever.recv();
            Err("tarde demais".into())
        });
        let opened = Arc::new(AtomicBool::new(false));
        let backend = Misbehaving::on_start({
            let opened = Arc::clone(&opened);
            move || {
                opened.store(true, Ordering::SeqCst);
                Ok(())
            }
        });
        let mut slow = plan(backend, Some(hanging));
        slow.transcription_timeout = Duration::from_secs(3_600);
        let fx = Fixture::new(plans(vec![slow]));
        let handle = fx.handle();
        let starting = tokio::spawn({
            let handle = handle.clone();
            async move { execute(&handle, start_command()).await }
        });
        wait_state(&handle, |s| matches!(s, SessionState::Starting { .. })).await;
        let ended = tokio::time::timeout(LIMIT, handle.shutdown())
            .await
            .expect("o encerramento ficou preso na transcrição");
        assert!(ended.unwrap().is_none());
        assert_eq!(starting.await.unwrap().unwrap_err(), SessionError::Canceled);
        assert!(!opened.load(Ordering::SeqCst), "o mic foi aberto");
        assert!(fx.store.list_sessions(10, 0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_panic_while_saving_phrases_does_not_stop_the_recording() {
        let (stt, factory) = transcription();
        let mut fx = Fixture::new(plans(vec![plan(mic(), Some(factory))]));
        let handle = fx.handle();
        let id = fx.start().await;
        fx.store.append_panics.store(true, Ordering::SeqCst);
        stt.send(phrase("primeira", true)).unwrap();
        fx.warning("o áudio continua gravando").await;
        assert!(matches!(handle.state(), SessionState::Recording { .. }));

        // Vários tiques depois, o aviso continua sendo um só.
        tokio::time::sleep(PUMP_INTERVAL * 5).await;
        while let Ok(event) = fx.events.try_recv() {
            assert!(
                !matches!(event, CoreEvent::SessionWarning { .. }),
                "{event:?}"
            );
        }

        // O índice voltou: a frase que tinha ficado para trás sai ainda durante a gravação.
        fx.store.append_panics.store(false, Ordering::SeqCst);
        stt.send(phrase("segunda", true)).unwrap();
        for text in ["primeira", "segunda"] {
            let saved = fx
                .event(|e| match e {
                    CoreEvent::TranscriptSegmentReady { segment } => Some(segment.text.clone()),
                    _ => None,
                })
                .await;
            assert_eq!(saved, text);
        }
        assert!(matches!(handle.state(), SessionState::Recording { .. }));
        let outcome = stopped(&handle, id).await;
        assert_eq!(outcome.segments_saved, 2);
        fx.assert_saved(id).await;
    }

    #[tokio::test]
    async fn a_failed_ending_is_retried_with_the_audio_on_disk() {
        // 1ª sessão: o índice falha uma vez. 2ª: pânico ao parar o backend. 3ª: pânico no `pump`.
        let panics_on_stop = Misbehaving::on_stop(|| panic!("o backend quebrou ao parar"));
        let (stt, factory) = transcription();
        let mut fx = Fixture::new(plans(vec![
            plan(mic(), None),
            plan(panics_on_stop, None),
            plan(mic(), Some(factory)),
        ]));
        let handle = fx.handle();
        for round in 0..3 {
            let id = fx.start().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            match round {
                0 => fx.store.finalize_failures.store(1, Ordering::SeqCst),
                2 => {
                    fx.store.append_panics.store(true, Ordering::SeqCst);
                    stt.send(phrase("perdida", true)).unwrap();
                }
                _ => {}
            }
            let outcome = stopped(&handle, id).await;
            assert!(outcome.warnings[0].contains("foi refeito"), "{outcome:?}");
            assert_eq!(fx.completed().await, id);
            fx.assert_saved(id).await;
        }
    }

    #[tokio::test]
    async fn an_ending_that_cannot_be_saved_is_reported_and_left_for_recovery() {
        let mut fx = Fixture::new(plans(vec![]));
        let handle = fx.handle();
        let id = fx.start().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        fx.store.finalize_failures.store(u32::MAX, Ordering::SeqCst);

        let error = execute(&handle, stop(id)).await.unwrap_err();
        assert!(matches!(error, SessionError::FinalizeFailed(_)), "{error}");
        let failed = fx
            .event(|e| match e {
                CoreEvent::SessionFailed { session_id, .. } => Some(*session_id),
                _ => None,
            })
            .await;
        assert_eq!(failed, id);
        assert_eq!(handle.state(), SessionState::Idle);

        // O próximo início do app recupera.
        let report = fx.store.recover_on_startup().await.unwrap();
        assert_eq!(report.interrupted_sessions_recovered, 1);
        let detail = fx.store.get_session_detail(id).await.unwrap();
        assert!(detail.audio_path.is_some());
    }

    /// O app continua aberto: a recuperação no mesmo processo não toca na sessão em andamento, e a
    /// trava não sobra depois de nenhum fim (normal, início negado, pânico, ator largado).
    #[tokio::test]
    async fn the_session_is_in_use_until_it_ends_and_never_after() {
        let denied =
            Misbehaving::on_start(|| Err(AudioError::PermissionOrSilence("mic negado".into())));
        let broken = Misbehaving::on_start(|| panic!("ponte quebrada"));
        let mut fx = Fixture::new(plans(vec![
            plan(mic(), None),
            plan(denied, None),
            plan(broken, None),
        ]));
        let handle = fx.handle();
        let id = fx.start().await;
        let dir = fx.session_dir(id).await;
        // A proteção por data está desligada no `Fixture`: só a trava segura a recuperação.
        let report = fx.store.recover_on_startup().await.unwrap();
        assert_eq!(report.sessions_in_use, [dir]);
        assert_eq!(report.audio_headers_repaired, 0);
        stopped(&handle, id).await;
        fx.assert_saved(id).await;

        for _ in 0..2 {
            execute(&handle, start_command()).await.unwrap_err();
        }
        fx.completed().await;
        let last = fx.start().await;
        drop(handle);
        fx.handle = None;
        assert_eq!(fx.completed().await, last);
        fx.commands = None;

        let sessions = fx.store.list_sessions(10, 0).await.unwrap();
        assert_eq!(sessions.len(), 4);
        for session in sessions {
            // O `SessionCompleted` sai um pouco antes de a thread da sessão terminar.
            let deadline = Instant::now() + LIMIT;
            while fx.store.is_held(session.session_id) {
                assert!(Instant::now() < deadline, "a trava ficou presa");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }

    #[tokio::test]
    async fn a_subscriber_that_never_reads_does_not_hold_the_recording() {
        let (stt, factory) = transcription();
        let fx = Fixture::with_bus(plans(vec![plan(mic(), Some(factory))]), EventBus::new(2));
        let handle = fx.handle();
        let id = fx.start().await;
        for i in 0..200 {
            stt.send(phrase(&format!("frase {i}"), true)).unwrap();
        }
        let began = Instant::now();
        let outcome = stopped(&handle, id).await;
        assert!(began.elapsed() < LIMIT);
        assert_eq!(outcome.segments_saved, 200);
        // `fx.events` nunca foi lido.
        assert!(fx.events.len() > 2);
    }

    #[tokio::test]
    async fn unsupported_fields_are_refused_or_warned_never_ignored() {
        let mut fx = Fixture::new(plans(vec![]));
        let handle = fx.handle();
        for command in [
            start_with(|persist, _| *persist = false),
            start_with(|_, encrypt| *encrypt = Some(true)),
            CoreCommand::EnrichActiveSession {
                session_id: Uuid::new_v4(),
                metadata: SessionMetadata::default(),
                hotwords: Vec::new(),
                speaker_hints: Vec::new(),
            },
        ] {
            let error = execute(&handle, command).await.unwrap_err();
            assert!(matches!(error, SessionError::Unsupported(_)), "{error}");
        }
        assert!(fx.store.list_sessions(10, 0).await.unwrap().is_empty());

        let mut command = start_command();
        if let CoreCommand::StartSession {
            hotwords,
            speaker_hints,
            auto_stop_eligible,
            ..
        } = &mut command
        {
            hotwords.push("KageKoe".into());
            speaker_hints.push(SpeakerHint {
                display_name: "Ana".into(),
                email: None,
                is_self: false,
            });
            *auto_stop_eligible = true;
        }
        execute(&handle, command).await.unwrap();
        for ignored in ["hotwords", "participantes", "parada automática"] {
            fx.warning(ignored).await;
        }
    }

    #[tokio::test]
    async fn commands_from_the_bus_work_and_their_failures_are_published() {
        let mut fx = Fixture::new(plans(vec![]));
        let commands = fx.commands.clone().unwrap();
        let rejected = |e: &CoreEvent| match e {
            CoreEvent::CommandRejected {
                command_id,
                session_id,
                reason,
            } => Some((*command_id, *session_id, reason.clone())),
            _ => None,
        };

        commands.send(start_command()).await.unwrap();
        let id = fx
            .event(|e| match e {
                CoreEvent::SessionStarted { session_id, .. } => Some(*session_id),
                _ => None,
            })
            .await;

        let second = start_command();
        let CoreCommand::StartSession { command_id, .. } = &second else {
            unreachable!()
        };
        let command_id = *command_id;
        commands.send(second).await.unwrap();
        let (command, _, reason) = fx.event(rejected).await;
        assert_eq!(command, Some(command_id));
        assert!(reason.contains(&id.to_string()), "{reason}");

        let other = Uuid::new_v4();
        commands.send(stop(other)).await.unwrap();
        assert_eq!(fx.event(rejected).await.1, Some(other));

        commands.send(stop(id)).await.unwrap();
        assert_eq!(fx.completed().await, id);
        fx.assert_saved(id).await;
    }

    #[test]
    fn a_lost_microphone_becomes_a_session_warning() {
        let bus = EventBus::new(4);
        let mut events = bus.subscribe();
        let id = Uuid::new_v4();
        let sink = backend_warnings(bus, id);
        // Rotina: só no log.
        sink(BackendEvent::StreamRestarted {
            channel: AudioChannelSource::SystemAudio,
            stalled_ms: 1_500,
            reason: "sem frames".into(),
        });
        sink(BackendEvent::DeviceDisconnected {
            channel: AudioChannelSource::LocalMic,
            detail: "a gravação segue com o embutido".into(),
        });
        assert!(matches!(
            events.try_recv(),
            Ok(CoreEvent::SessionWarning { session_id, message })
                if session_id == id && message.starts_with("microfone: ")
        ));
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn reusing_the_id_of_a_saved_session_is_refused() {
        let fx = Fixture::new(plans(vec![]));
        let handle = fx.handle();
        let id = fx.start().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        stopped(&handle, id).await;

        let mut again = start_command();
        if let CoreCommand::StartSession { session_id, .. } = &mut again {
            *session_id = Some(id);
        }
        let error = execute(&handle, again).await.unwrap_err();
        assert!(error.to_string().contains("já existe"), "{error}");
        fx.assert_saved(id).await;
    }

    /// Roda um passo que bloqueia fora do runtime do teste.
    async fn wait_for(signal: Receiver<()>) {
        tokio::task::spawn_blocking(move || signal.recv_timeout(LIMIT).unwrap())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_dead_recording_ends_the_session_and_is_left_for_recovery() {
        // A ingestão morre no meio da gravação ou só ao fechar o arquivo.
        for dies_while_recording in [true, false] {
            let (capture, backend) = Held::new(|| {});
            let mut fx = Fixture::new(plans(vec![plan(backend, None)]));
            let handle = fx.handle();
            let id = fx.start().await;
            let dir = fx.session_dir(id).await;
            // Um diretório no lugar do `audio.wav`: a ingestão não consegue fechar o arquivo.
            std::fs::create_dir(dir.join("audio.wav")).unwrap();

            if dies_while_recording {
                // Ninguém manda parar: a sessão percebe sozinha.
                capture.release();
            } else {
                let error = execute(&handle, stop(id)).await.unwrap_err();
                assert!(
                    matches!(&error, SessionError::FinalizeFailed(e) if e.contains("audio.wav.part")),
                    "{error}"
                );
            }
            let events = fx
                .events_until(|e| matches!(e, CoreEvent::SessionFailed { .. }))
                .await;
            let warned = events.iter().any(|e| {
                matches!(e, CoreEvent::SessionWarning { message, .. }
                    if message.contains("o áudio parou de ser gravado"))
            });
            assert_eq!(warned, dies_while_recording, "{events:?}");
            wait_state(&handle, |s| *s == SessionState::Idle).await;
            while let Ok(event) = fx.events.try_recv() {
                assert!(!matches!(event, CoreEvent::SessionCompleted { .. }));
            }
            assert!(!events
                .iter()
                .any(|e| matches!(e, CoreEvent::SessionCompleted { .. })));

            let detail = fx.store.get_session_detail(id).await.unwrap();
            assert_eq!(detail.metadata.status, SessionStatus::Recording);
            assert!(dir.join("audio.wav.part").exists());

            // O ator segue livre, e o próximo início do app recupera o áudio.
            std::fs::remove_dir(dir.join("audio.wav")).unwrap();
            let report = fx.store.recover_on_startup().await.unwrap();
            assert_eq!(report.audio_headers_repaired, 1);
            let detail = fx.store.get_session_detail(id).await.unwrap();
            assert!(detail.audio_path.is_some());
            let next = fx.start().await;
            stopped(&handle, next).await;
        }
    }

    #[tokio::test]
    async fn a_stuck_recognizer_ends_by_the_deadline_and_the_next_session_is_audio_only() {
        let (release, gate) = channel();
        let stuck = HashMap::from([(AudioChannelSource::LocalMic, StuckStt(gate))]);
        let (stt, factory) = transcription_with(stuck, 0);
        let mut first = plan(mic(), Some(factory));
        first.stt_drain_timeout = Duration::from_millis(200);
        let mut fx = Fixture::new(plans(vec![
            first,
            plan(mic(), Some(transcription().1)),
            plan(mic(), Some(transcription().1)),
        ]));
        let handle = fx.handle();
        let id = fx.start().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        stt.send(phrase("dita antes", true)).unwrap();

        let outcome = stopped(&handle, id).await;
        assert_eq!(outcome.segments_saved, 1);
        assert!(outcome.stt.is_none());
        assert_eq!(handle.state(), SessionState::Idle);
        let events = fx
            .events_until(|e| matches!(e, CoreEvent::SessionCompleted { .. }))
            .await;
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CoreEvent::SessionWarning { message, .. }
                    if message.contains("a transcrição não terminou"))),
            "{events:?}"
        );
        fx.assert_saved(id).await;

        let transcribing = |state: SessionState| match state {
            SessionState::Recording { transcribing, .. } => transcribing,
            other => panic!("{other:?}"),
        };
        let second = fx.start().await;
        assert!(!transcribing(handle.state()));
        fx.warning("sessão anterior").await;
        stopped(&handle, second).await;

        // O reconhecedor saiu: a transcrição volta.
        drop(release);
        let third = fx.start().await;
        assert!(transcribing(handle.state()));
        stopped(&handle, third).await;
    }

    /// Um provedor saudável, mas com a fila atrasada, desiste dela e fica livre para a próxima.
    #[tokio::test]
    async fn a_backlog_is_dropped_at_the_deadline() {
        let silent = HashMap::from([(AudioChannelSource::LocalMic, NoStt)]);
        let (_stt, factory) = transcription_with(silent, 50);
        let mut late = plan(mic(), Some(factory));
        late.stt_drain_timeout = Duration::from_millis(200);
        let mut fx = Fixture::new(plans(vec![late, plan(mic(), Some(transcription().1))]));
        let handle = fx.handle();
        let id = fx.start().await;
        stopped(&handle, id).await;
        fx.warning("a transcrição não terminou").await;

        let next = fx.start().await;
        assert!(matches!(
            handle.state(),
            SessionState::Recording {
                transcribing: true,
                ..
            }
        ));
        stopped(&handle, next).await;
    }

    /// O fim refeito não esconde que faltam frases.
    #[tokio::test]
    async fn a_redone_ending_keeps_the_warnings_of_the_first_try() {
        let silent = HashMap::from([(AudioChannelSource::LocalMic, NoStt)]);
        let (_stt, factory) = transcription_with(silent, 50);
        let mut late = plan(mic(), Some(factory));
        late.stt_drain_timeout = Duration::from_millis(200);
        let mut fx = Fixture::new(plans(vec![late]));
        let id = fx.start().await;
        fx.store.finalize_failures.store(1, Ordering::SeqCst);

        let outcome = stopped(&fx.handle(), id).await;
        let events = fx
            .events_until(|e| matches!(e, CoreEvent::SessionCompleted { .. }))
            .await;
        let published: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CoreEvent::SessionWarning { message, .. } => Some(message.as_str()),
                _ => None,
            })
            .collect();
        for part in ["a transcrição não terminou", "foi refeito"] {
            let times = |all: &[&str]| all.iter().filter(|w| w.contains(part)).count();
            let returned: Vec<_> = outcome.warnings.iter().map(String::as_str).collect();
            assert_eq!(times(&returned), 1, "{returned:?}");
            assert_eq!(times(&published), 1, "{published:?}");
        }
        fx.assert_saved(id).await;
    }

    #[tokio::test]
    async fn the_rescue_waits_for_the_audio_and_keeps_the_original_end() {
        let (entered_tx, entered) = channel();
        let (capture, backend) = Held::new(move || {
            let _ = entered_tx.send(());
            panic!("o backend quebrou ao parar");
        });
        let fx = Fixture::new(plans(vec![plan(backend, None)]));
        let handle = fx.handle();
        let id = fx.start().await;
        let stopping = tokio::spawn({
            let handle = handle.clone();
            async move { stopped(&handle, id).await }
        });
        wait_for(entered).await;
        // O `.part` continua aberto por mais um tempo.
        tokio::time::sleep(Duration::from_millis(400)).await;
        let released_at = Utc::now();
        capture.release();

        let outcome = stopping.await.unwrap();
        assert!(outcome.warnings[0].contains("foi refeito"), "{outcome:?}");
        fx.assert_saved(id).await;
        assert!(outcome.ended_at < released_at);
        let detail = fx.store.get_session_detail(id).await.unwrap();
        assert!(detail.metadata.ended_at.unwrap() < released_at);
    }

    #[tokio::test]
    async fn the_command_decides_the_mode_and_the_processes() {
        for wanted in [CaptureMode::MicOnly, CaptureMode::MeetingDualTrack] {
            let (capture, backend) = Held::new(|| {});
            let mut prepared = plan(backend, None);
            prepared.languages = ChannelLanguages {
                mic: "en-US".into(),
                remote: "ja-JP".into(),
            };
            let prepared = Mutex::new(Some(prepared));
            let asked = Arc::new(Mutex::new(None));
            let planner: SessionPlanner = Arc::new({
                let asked = Arc::clone(&asked);
                move |mode, _| {
                    *asked.lock().unwrap() = Some(mode);
                    Ok(prepared.lock().unwrap().take().unwrap())
                }
            });
            let fx = Fixture::new(planner);
            let mut command = start_command();
            if let CoreCommand::StartSession {
                mode,
                target_process_pids,
                ..
            } = &mut command
            {
                *mode = wanted;
                target_process_pids.push(4_242);
            }
            let CommandOutput::Started(id) = execute(&fx.handle(), command).await.unwrap() else {
                panic!("esperava o início");
            };

            assert_eq!(*asked.lock().unwrap(), Some(wanted));
            let config = capture.config.lock().unwrap().clone().unwrap();
            assert_eq!(config.mode, wanted);
            assert_eq!(config.target_process_pids, [4_242]);
            let dual = wanted == CaptureMode::MeetingDualTrack;
            assert_eq!(
                capture
                    .sinks
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .system
                    .is_some(),
                dual
            );
            stopped(&fx.handle(), id).await;
            let detail = fx.store.get_session_detail(id).await.unwrap();
            assert_eq!(detail.metadata.capture_mode, wanted);
            assert_eq!(detail.metadata.language_hint.as_deref(), Some("en-US"));
        }
    }

    #[tokio::test]
    async fn a_closing_actor_refuses_new_sessions_and_reports_a_failed_ending() {
        let (let_stop, gate) = channel::<()>();
        let backend = Misbehaving::on_stop(move || {
            let _ = gate.recv();
            Ok(())
        });
        let fx = Fixture::new(plans(vec![plan(backend, None)]));
        let handle = fx.handle();
        fx.start().await;
        fx.store.finalize_failures.store(u32::MAX, Ordering::SeqCst);
        let closing = tokio::spawn({
            let handle = handle.clone();
            async move { handle.shutdown().await }
        });
        wait_state(&handle, |s| matches!(s, SessionState::Stopping { .. })).await;
        let refused = execute(&handle, start_command()).await;
        assert_eq!(refused.unwrap_err(), SessionError::Closed);

        drop(let_stop);
        let error = closing.await.unwrap().unwrap_err();
        assert!(matches!(error, SessionError::FinalizeFailed(_)), "{error}");
    }

    #[tokio::test]
    async fn warnings_from_the_ending_come_before_the_completed_event() {
        let backend = Misbehaving::on_stop(|| {
            Err(AudioError::PermissionOrSilence(
                "o dispositivo sumiu".into(),
            ))
        });
        let mut fx = Fixture::new(plans(vec![plan(backend, None)]));
        let id = fx.start().await;
        stopped(&fx.handle(), id).await;
        let events = fx
            .events_until(|e| matches!(e, CoreEvent::SessionCompleted { .. }))
            .await;
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CoreEvent::SessionWarning { message, .. }
                    if message.contains("o dispositivo sumiu"))),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn a_phrase_that_ends_without_text_clears_its_caption() {
        let (stt, factory) = transcription();
        let mut fx = Fixture::new(plans(vec![plan(mic(), Some(factory))]));
        let id = fx.start().await;
        fx.warning("aviso da montagem").await;

        // Sem legenda na tela, só o aviso.
        stt.send(phrase("[erro 301: ocupado]", true)).unwrap();
        let events = fx
            .events_until(|e| matches!(e, CoreEvent::SessionWarning { .. }))
            .await;
        assert!(
            matches!(events.last(), Some(CoreEvent::SessionWarning { message, .. })
                if message.contains("[erro 301: ocupado]")),
            "{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CoreEvent::TranscriptPartial { .. })),
            "{events:?}"
        );

        for ending in ["[erro 1110: sem fala]", ""] {
            stt.send(phrase("bom d", false)).unwrap();
            assert_eq!(fx.partial().await, "bom d");
            stt.send(phrase(ending, true)).unwrap();
            assert_eq!(fx.partial().await, "", "{ending}");
        }
        stopped(&fx.handle(), id).await;
    }

    #[test]
    fn the_session_language_wins_on_both_channels() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("config.toml");
        let content = "[recording]\nlanguage = \"en-US\"\nlanguage_remote = \"ja-JP\"\n";
        std::fs::write(&file, content).unwrap();
        let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.path().into());
        let configured = ChannelLanguages {
            mic: "en-US".into(),
            remote: "ja-JP".into(),
        };
        for (hint, expected, warns) in [
            (Some(" fr-FR "), ChannelLanguages::uniform("fr-FR"), false),
            (Some("português do Brasil"), configured.clone(), true),
            (None, configured, false),
        ] {
            let (overrides, warning) = language_overrides(hint);
            let config =
                crate::config::load_with(&paths, Some(file.clone()), &|_| None, &overrides);
            assert_eq!(config.languages(), expected, "{hint:?}");
            assert_eq!(warning.is_some(), warns, "{hint:?}");
            // O aviso não repete o valor recebido.
            assert!(!warning.unwrap_or_default().contains("português"));
        }
    }
}
