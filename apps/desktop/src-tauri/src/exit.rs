//! A saída segura: o app só termina depois de o ator fechar a gravação, ou de estourar o prazo.
//!
//! ```text
//! menu, Cmd+Q, SIGTERM ─▶ ExitRequested ─▶ segura ─▶ thread: shutdown() ─▶ notas ─▶ finish() ─▶ app.exit(0)
//!                              └─ de novo: continua segurando                          │
//! logout, Apple Event "quit" ─▶ RunEvent::Exit ─▶ a principal espera finish() ◀────────┘
//! ```
//!
//! A gravação fecha primeiro. Enquanto isso a interface salva as notas pendentes, com um prazo próprio
//! contado do pedido de saída: ver [`crate::last_notes`].
//!
//! O segundo caminho existe porque o Tauri 2.13 não implementa `applicationShouldTerminate`: quando
//! o macOS manda o app sair, só dá para segurar o fim bloqueando a principal. Por isso nada do
//! encerramento pode depender dela: `shutdown()` não chama a ponte de janelas nem o menu. A interface
//! depende: nesse caminho só terminam os salvamentos que já tinham sido aceitos.

use std::future::Future;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use kage_core_cli::session_actor::{SessionError, SessionHandle};

use crate::error::CommandError;
use crate::last_notes::LastNotes;
use crate::sessions::Core;

/// Prazo do encerramento da gravação: 30 s para as últimas frases, até 10 s se ele for refeito, e a
/// conversão para FLAC (uns 30 s para 2 h de áudio). Estourado, o áudio em disco é recuperado ao abrir.
pub const SHUTDOWN_LIMIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Running,
    Closing,
    Done,
}

/// O que fazer com um pedido de saída.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStep {
    /// O primeiro pedido: segure a saída e comece o encerramento.
    StartClosing,
    /// Já está encerrando: continue segurando.
    KeepWaiting,
    /// Pode sair.
    Leave,
}

pub struct ExitGate {
    phase: Mutex<Phase>,
    done: Condvar,
}

impl ExitGate {
    pub fn new() -> Self {
        Self {
            phase: Mutex::new(Phase::Running),
            done: Condvar::new(),
        }
    }

    pub fn request(&self) -> ExitStep {
        let mut phase = self.phase.lock().unwrap_or_else(PoisonError::into_inner);
        match *phase {
            Phase::Running => {
                *phase = Phase::Closing;
                ExitStep::StartClosing
            }
            Phase::Closing => ExitStep::KeepWaiting,
            Phase::Done => ExitStep::Leave,
        }
    }

    pub fn is_closing(&self) -> bool {
        *self.phase.lock().unwrap_or_else(PoisonError::into_inner) != Phase::Running
    }

    /// O encerramento acabou, bem ou mal.
    pub fn finish(&self) {
        *self.phase.lock().unwrap_or_else(PoisonError::into_inner) = Phase::Done;
        self.done.notify_all();
    }

    /// Bloqueia até o [`Self::finish`]; `false` se o prazo estourou antes.
    pub fn wait(&self, limit: Duration) -> bool {
        let phase = self.phase.lock().unwrap_or_else(PoisonError::into_inner);
        let (phase, _) = self
            .done
            .wait_timeout_while(phase, limit, |phase| *phase != Phase::Done)
            .unwrap_or_else(PoisonError::into_inner);
        *phase == Phase::Done
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Closed {
    /// Não havia sessão, ou ela foi finalizada.
    Clean,
    Failed(SessionError),
    TimedOut,
}

/// Num runtime próprio, para não depender das threads do Tauri. Bloqueia.
fn run<T>(future: impl Future<Output = T>) -> io::Result<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    Ok(runtime.block_on(future))
}

/// Encerra o ator, esperando no máximo `limit`. Bloqueia: chame fora da thread principal.
pub fn shutdown_within(handle: &SessionHandle, limit: Duration) -> Closed {
    match run(async { tokio::time::timeout(limit, handle.shutdown()).await }) {
        Ok(Ok(Ok(_)) | Ok(Err(SessionError::Closed))) => Closed::Clean,
        Ok(Ok(Err(e))) => Closed::Failed(e),
        Ok(Err(_)) => Closed::TimedOut,
        Err(e) => Closed::Failed(SessionError::FinalizeFailed(e.to_string())),
    }
}

/// O que o primeiro pedido de saída precisa encerrar.
pub struct Closing {
    pub gate: Arc<ExitGate>,
    pub notes: Arc<LastNotes>,
    /// `None` = ainda abrindo, ou não abriu.
    pub core: Option<Arc<Core>>,
}

/// A ordem da saída: some da tela, começa a fechar a gravação e só então chama a interface. Nada do
/// que ela faça, ou deixe de fazer, chega à gravação.
pub fn close(
    closing: Closing,
    limit: Duration,
    hide: impl FnOnce(),
    ask_interface: impl FnOnce(),
    leave: impl Fn() + Send + Sync + 'static,
) {
    hide();
    close_in_background(closing, limit, leave);
    ask_interface();
}

/// Encerra o Core numa thread, espera as notas, marca o fim no porteiro e chama `leave`, mesmo que
/// algo falhe. Sem Core, só marca: nada foi gravado, e uma recuperação interrompida recomeça na
/// próxima abertura.
pub fn close_in_background(
    closing: Closing,
    limit: Duration,
    leave: impl Fn() + Send + Sync + 'static,
) {
    let Closing { gate, notes, core } = closing;
    let started = Instant::now();
    let leave = Arc::new(leave);
    let (closing, leave_later) = (Arc::clone(&gate), Arc::clone(&leave));
    let thread = std::thread::Builder::new()
        .name("kage-exit".into())
        .spawn(move || {
            let closed = catch_unwind(AssertUnwindSafe(|| {
                core.map(|core| shutdown_within(core.handle(), limit))
            }));
            match closed {
                Ok(None | Some(Closed::Clean)) => tracing::info!("encerramento concluído"),
                Ok(Some(Closed::Failed(e))) => {
                    let e = CommandError::from(e);
                    tracing::error!(code = ?e.code, error = %e.message, "a gravação não fechou bem");
                }
                Ok(Some(Closed::TimedOut)) => {
                    tracing::error!("o encerramento estourou o prazo; a gravação é recuperada depois");
                }
                Err(_) => tracing::error!("pânico no encerramento"),
            }
            // O prazo das notas corre desde o pedido de saída: quase sempre já venceu, ou a interface
            // já respondeu, quando a gravação acaba de fechar.
            let left = limit.saturating_sub(started.elapsed());
            let saved = catch_unwind(AssertUnwindSafe(|| run(notes.finish(left))));
            if !matches!(saved, Ok(Ok(true))) {
                tracing::error!("o app saiu com um salvamento de notas em curso");
            }
            closing.finish();
            leave_later();
        });
    if let Err(e) = thread {
        tracing::error!(error = %e, "sem thread para encerrar; a gravação é recuperada depois");
        gate.finish();
        leave();
    }
}

#[cfg(test)]
mod tests {
    use kage_core_cli::session_actor::{SessionState, DEFAULT_STT_DRAIN_TIMEOUT};
    use kage_core_storage::SessionStatus;

    use super::*;
    use crate::testing::{self, Fixture};

    #[test]
    fn the_first_request_closes_and_the_others_keep_waiting_until_it_ends() {
        let gate = ExitGate::new();
        assert!(!gate.is_closing());
        assert_eq!(gate.request(), ExitStep::StartClosing);
        assert!(gate.is_closing());
        assert_eq!(gate.request(), ExitStep::KeepWaiting);
        assert_eq!(gate.request(), ExitStep::KeepWaiting);
        gate.finish();
        assert_eq!(gate.request(), ExitStep::Leave);
    }

    #[test]
    fn waiting_ends_with_finish_or_with_the_limit() {
        let gate = Arc::new(ExitGate::new());
        gate.request();
        assert!(!gate.wait(Duration::from_millis(20)));

        let closing = Arc::clone(&gate);
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            closing.finish();
        });
        assert!(gate.wait(testing::LIMIT));
        thread.join().unwrap();
    }

    #[test]
    fn the_limit_leaves_room_for_the_actor() {
        assert!(SHUTDOWN_LIMIT > DEFAULT_STT_DRAIN_TIMEOUT + Duration::from_secs(10));
    }

    #[test]
    fn leaving_while_recording_finalizes_the_session() {
        let fixture = Fixture::new(testing::mic_planner());
        let id = testing::block_on(fixture.core.start(Default::default())).unwrap();
        assert!(matches!(
            fixture.core.state(),
            SessionState::Recording { .. }
        ));

        let closed = shutdown_within(fixture.core.handle(), testing::LIMIT);

        assert_eq!(closed, Closed::Clean);
        let detail = testing::block_on(fixture.core.store().get_session_detail(id)).unwrap();
        assert_eq!(detail.metadata.status, SessionStatus::Completed);
        assert!(detail.audio_path.is_some());
        // Um segundo encerramento não trava nem falha.
        assert_eq!(
            shutdown_within(fixture.core.handle(), testing::LIMIT),
            Closed::Clean
        );
    }

    #[test]
    fn a_stuck_backend_does_not_hold_the_exit_forever() {
        let (release, planner) = testing::stuck_on_stop_planner();
        let fixture = Fixture::new(planner);
        testing::block_on(fixture.core.start(Default::default())).unwrap();

        let started = Instant::now();
        let closed = shutdown_within(fixture.core.handle(), Duration::from_millis(200));

        assert_eq!(closed, Closed::TimedOut);
        assert!(started.elapsed() < testing::LIMIT);
        drop(release);
    }
}
