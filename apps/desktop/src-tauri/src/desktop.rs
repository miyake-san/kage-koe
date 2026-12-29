//! O estado do app e o que o menu, os atalhos e a saída fazem com ele.
//!
//! As funções que mexem em janelas ou no menu rodam na thread principal. Nenhuma trava daqui fica
//! presa ao chamar o Tauri, o ator ou a ponte Swift.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kage_core_bus::{CoreEvent, EventBus};
use kage_core_cli::live_session::mac_session_planner;
use kage_core_cli::session_actor::SessionState;
use kage_core_storage::WorkspacePaths;
use tauri::{async_runtime, AppHandle, Emitter, Manager};

use crate::error::{hide_paths, CommandError, ErrorCode};
use crate::events::{self, Relayed};
use crate::exit::{shutdown_within, Closed, ExitGate, ExitStep, SHUTDOWN_LIMIT};
use crate::menu::{Action, CoreView, Entry, MenuView, Notice};
use crate::permissions;
use crate::sessions::{Core, Toggled};
use crate::stealth::MacWindows;
use crate::tray;
use crate::windows::{Refusal, WindowGuard};

/// Um `.part` escrito há menos de 30 s é tratado como gravação ativa e não é recuperado.
const RECOVERY_DELAY: Duration = Duration::from_secs(35);
/// Folga da espera na thread principal sobre o prazo do encerramento, para ele terminar primeiro.
const EXIT_SLACK: Duration = Duration::from_secs(5);

/// O Core, conforme a abertura.
enum Slot {
    Opening,
    Ready(Arc<Core>),
    Failed(String),
}

struct MenuState {
    view: MenuView,
    /// O que o menu mostra agora (ou vai mostrar assim que a principal rodar).
    shown: Vec<Entry>,
}

pub struct Desktop {
    core: Mutex<Slot>,
    menu: Mutex<MenuState>,
    gate: ExitGate,
    pub windows: WindowGuard,
}

impl Desktop {
    pub fn new() -> Self {
        let view = MenuView::new();
        Self {
            core: Mutex::new(Slot::Opening),
            menu: Mutex::new(MenuState {
                shown: view.entries(),
                view,
            }),
            gate: ExitGate::new(),
            windows: WindowGuard::default(),
        }
    }

    /// O Core, ou por que ele ainda não pode (ou não pode mais) ser usado.
    pub fn core(&self) -> Result<Arc<Core>, CommandError> {
        if self.gate.is_closing() {
            return Err(CommandError::new(
                ErrorCode::Closing,
                "o app está encerrando",
            ));
        }
        match &*lock(&self.core) {
            Slot::Opening => Err(CommandError::new(
                ErrorCode::NotReady,
                "as gravações ainda estão sendo abertas",
            )),
            Slot::Ready(core) => Ok(Arc::clone(core)),
            Slot::Failed(reason) => Err(CommandError::new(ErrorCode::Unavailable, reason.clone())),
        }
    }

    pub fn entries(&self) -> Vec<Entry> {
        lock(&self.menu).shown.clone()
    }

    /// Aplica a mudança; `true` se o menu ficou diferente.
    fn change(&self, change: impl FnOnce(&mut MenuView)) -> bool {
        let mut menu = lock(&self.menu);
        change(&mut menu.view);
        let entries = menu.view.entries();
        let changed = entries != menu.shown;
        menu.shown = entries;
        changed
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Muda o que o menu mostra. Pode ser chamada de qualquer thread; não espera a principal.
pub fn update(app: &AppHandle, change: impl FnOnce(&mut MenuView)) {
    if !app.state::<Desktop>().change(change) {
        return;
    }
    let main = app.clone();
    let queued = app.run_on_main_thread(move || {
        let entries = main.state::<Desktop>().entries();
        if let Err(e) = tray::update(&main, &entries) {
            tracing::error!(error = %e, "o menu não foi atualizado");
        }
    });
    if let Err(e) = queued {
        tracing::error!(error = %e, "o menu não foi atualizado");
    }
}

pub fn refresh_permissions(app: &AppHandle) {
    let current = permissions::query();
    update(app, |view| view.permissions = Some(current));
}

/// Abre e recupera as gravações fora da thread principal: a barra responde enquanto isso.
pub fn open_core(app: &AppHandle, paths: WorkspacePaths) {
    let opening = app.clone();
    let thread = std::thread::Builder::new()
        .name("kage-startup".into())
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(|| {
                async_runtime::block_on(start_core(&opening, paths))
            }))
            .unwrap_or_else(|_| {
                Err(CommandError::new(
                    ErrorCode::Unavailable,
                    "erro interno ao abrir as gravações",
                ))
            });
            if let Err(e) = result {
                core_failed(&opening, &e.message);
            }
        });
    if let Err(e) = thread {
        core_failed(app, &format!("a abertura não começou ({})", e.kind()));
    }
}

fn core_failed(app: &AppHandle, reason: &str) {
    let reason = hide_paths(reason);
    tracing::error!(error = %reason, "as gravações não abriram");
    *lock(&app.state::<Desktop>().core) = Slot::Failed(reason.clone());
    update(app, |view| view.core = CoreView::Failed(reason));
}

async fn start_core(app: &AppHandle, paths: WorkspacePaths) -> Result<(), CommandError> {
    let bus = EventBus::new(1024);
    // Antes do ator, para não perder nenhum evento.
    let core_events = bus.subscribe();
    let planner = permissions::transcribe_only_if_authorized(
        mac_session_planner(paths.clone()),
        permissions::speech,
    );
    let (core, notice) = Core::open(paths, bus, planner).await?;
    let state = core.handle().watch_state();
    *lock(&app.state::<Desktop>().core) = Slot::Ready(core);
    if let Some(notice) = notice {
        update(app, |view| view.notify(Notice::Recovery, &notice));
    }

    let to = app.clone();
    async_runtime::spawn(events::relay_events(core_events, move |relayed| {
        forward_event(&to, relayed);
    }));
    let to = app.clone();
    async_runtime::spawn(events::relay_state(state, move |state| {
        forward_state(&to, state);
    }));
    tracing::info!("pronto para gravar");
    Ok(())
}

fn forward_event(app: &AppHandle, relayed: Relayed) {
    match relayed {
        Relayed::Event(event) => {
            emit(app, events::CORE_EVENT, &event);
            update(app, |view| view.on_core_event(&event));
            if matches!(event, CoreEvent::SessionFailed { .. }) {
                recover_failed_session(app);
            }
        }
        Relayed::Lost(lost) => emit(app, events::EVENTS_LOST, &lost),
    }
}

fn forward_state(app: &AppHandle, state: SessionState) {
    emit(app, events::SESSION_STATE, &state);
    // A primeira gravação é que pede o microfone: a resposta muda o que o menu avisa.
    let current = permissions::query();
    update(app, |view| {
        view.core = CoreView::Ready(state);
        view.permissions = Some(current);
    });
}

fn emit(app: &AppHandle, name: &str, payload: &impl serde::Serialize) {
    if let Err(e) = app.emit(name, payload) {
        tracing::warn!(event = name, error = %e, "evento não entregue à interface");
    }
}

fn recover_failed_session(app: &AppHandle) {
    let Ok(core) = app.state::<Desktop>().core() else {
        return;
    };
    let app = app.clone();
    async_runtime::spawn(async move {
        if let Some(notice) = core.recover_later(RECOVERY_DELAY).await {
            update(&app, |view| view.notify(Notice::Recovery, &notice));
        }
    });
}

/// Executa um item do menu ou um atalho. Chamada na thread principal.
pub fn run(app: &AppHandle, action: Action) {
    let desktop = app.state::<Desktop>();
    match action {
        // Primeiro e sem consultar mais nada: é o botão de emergência.
        Action::HideAll => desktop.windows.hide_all(&MacWindows(app)),
        Action::Toggle => toggle(app),
        Action::Bookmark => bookmark(app),
        Action::ShowWindow => show_window(app),
        Action::RequestSpeech => request_speech(app),
        Action::Quit => app.exit(0),
    }
}

fn toggle(app: &AppHandle) {
    let core = match app.state::<Desktop>().core() {
        Ok(core) => core,
        Err(e) => return tracing::warn!(code = ?e.code, "gravar/parar ignorado"),
    };
    let app = app.clone();
    match core.toggle() {
        Some(Toggled::Started(reply)) => {
            async_runtime::spawn(
                async move { report(&app, "a gravação não iniciou", reply.await) },
            );
        }
        Some(Toggled::Stopped(reply)) => {
            async_runtime::spawn(async move {
                report(&app, "a gravação não foi parada", reply.await)
            });
        }
        None => {}
    }
}

fn bookmark(app: &AppHandle) {
    let Ok(core) = app.state::<Desktop>().core() else {
        return;
    };
    if let Some(reply) = core.bookmark_now() {
        let app = app.clone();
        async_runtime::spawn(
            async move { report(&app, "o instante não foi marcado", reply.await) },
        );
    }
}

/// Um pedido do menu ou de um atalho falhou: o menu é o único lugar para dizer.
fn report<T>(app: &AppHandle, what: &str, result: Result<T, CommandError>) {
    let Err(e) = result else { return };
    // Parar durante o início cancela o início; parar o que acabou de terminar não é problema.
    if matches!(
        e.code,
        ErrorCode::Canceled | ErrorCode::NotActive | ErrorCode::Closing
    ) {
        return;
    }
    tracing::error!(code = ?e.code, error = %e.message, "{what}");
    update(app, |view| {
        view.notify(Notice::Session, &format!("{what}: {}", e.message));
    });
}

fn show_window(app: &AppHandle) {
    let desktop = app.state::<Desktop>();
    if desktop.gate.is_closing() {
        return;
    }
    let refusal = desktop.windows.show_main(&MacWindows(app)).err();
    if let Some(refusal) = &refusal {
        tracing::warn!(?refusal, "a janela não foi mostrada");
    }
    update(app, |view| match refusal {
        None => view.clear(Notice::Window),
        Some(Refusal::Sharing) => view.notify(
            Notice::Window,
            "A janela não abre enquanto a tela é compartilhada",
        ),
        Some(Refusal::Failed(reason)) => {
            view.notify(Notice::Window, &format!("A janela não abriu: {reason}"));
        }
    });
}

fn request_speech(app: &AppHandle) {
    update(app, |view| view.asking_speech = true);
    let asking = app.clone();
    let thread = std::thread::Builder::new()
        .name("kage-speech-prompt".into())
        .spawn(move || {
            let answer = permissions::request_speech();
            tracing::info!(?answer, "pedido de reconhecimento de fala respondido");
            let current = permissions::query();
            update(&asking, |view| {
                view.asking_speech = false;
                view.permissions = Some(current);
            });
        });
    if let Err(e) = thread {
        tracing::error!(error = %e, "o pedido de fala não foi aberto");
        update(app, |view| view.asking_speech = false);
    }
}

/// O Tauri quer sair (`ExitRequested`). `true` = ainda não pode.
pub fn hold_exit(app: &AppHandle) -> bool {
    match app.state::<Desktop>().gate.request() {
        ExitStep::StartClosing => {
            close(app);
            true
        }
        ExitStep::KeepWaiting => true,
        ExitStep::Leave => false,
    }
}

/// O processo vai terminar assim que isto voltar (`RunEvent::Exit`). Se o macOS mandou sair sem
/// passar pelo `ExitRequested`, espera aqui a gravação fechar.
pub fn finish_before_exit(app: &AppHandle) {
    let desktop = app.state::<Desktop>();
    match desktop.gate.request() {
        ExitStep::StartClosing => close(app),
        ExitStep::KeepWaiting => {}
        ExitStep::Leave => return,
    }
    if !desktop.gate.wait(SHUTDOWN_LIMIT + EXIT_SLACK) {
        tracing::error!(
            "o app saiu antes de a gravação fechar; ela é recuperada na próxima abertura"
        );
    }
}

/// Encerra o ator numa thread e, no fim, pede a saída de novo.
fn close(app: &AppHandle) {
    let desktop = app.state::<Desktop>();
    desktop.windows.hide_all(&MacWindows(app));
    update(app, |view| view.closing = true);

    let core = match &*lock(&desktop.core) {
        Slot::Ready(core) => Some(Arc::clone(core)),
        // Ainda abrindo: nada foi gravado, e a recuperação recomeça na próxima abertura.
        Slot::Opening | Slot::Failed(_) => None,
    };
    let closing = app.clone();
    let thread = std::thread::Builder::new()
        .name("kage-exit".into())
        .spawn(move || {
            let closed = catch_unwind(AssertUnwindSafe(|| {
                core.map(|core| shutdown_within(core.handle(), SHUTDOWN_LIMIT))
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
            closing.state::<Desktop>().gate.finish();
            closing.exit(0);
        });
    if let Err(e) = thread {
        tracing::error!(error = %e, "sem thread para encerrar; a gravação é recuperada depois");
        desktop.gate.finish();
        app.exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_say_why_the_core_cannot_be_used() {
        let code = |desktop: &Desktop| desktop.core().err().map(|e| e.code);
        let desktop = Desktop::new();
        assert_eq!(code(&desktop), Some(ErrorCode::NotReady));

        *lock(&desktop.core) = Slot::Failed("disco".into());
        assert_eq!(code(&desktop), Some(ErrorCode::Unavailable));

        let fixture = crate::testing::Fixture::new(crate::testing::mic_planner());
        *lock(&desktop.core) = Slot::Ready(Arc::clone(&fixture.core));
        assert_eq!(code(&desktop), None);

        desktop.gate.request();
        assert_eq!(code(&desktop), Some(ErrorCode::Closing));
    }

    #[test]
    fn the_menu_is_only_rebuilt_when_it_changes() {
        let desktop = Desktop::new();
        assert!(!desktop.change(|view| view.core = CoreView::Opening));
        assert!(desktop.change(|view| view.core = CoreView::Ready(SessionState::Idle)));
        assert!(!desktop.change(|view| view.core = CoreView::Ready(SessionState::Idle)));
        assert!(desktop.entries().contains(&Entry::Info("Pronto".into())));
    }
}
