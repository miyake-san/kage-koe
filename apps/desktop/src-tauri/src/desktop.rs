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
use tokio::sync::oneshot;

use crate::caption::CaptionFeed;
use crate::error::{hide_paths, CommandError, ErrorCode};
use crate::events::{self, Relayed};
use crate::exit::{self, Closing, ExitGate, ExitStep, SHUTDOWN_LIMIT};
use crate::last_notes::{LastNotes, Pass, NOTES_LIMIT};
use crate::menu::{Action, CoreView, Entry, MenuView, Notice};
use crate::permissions::{self, Permissions};
use crate::sessions::{Core, Toggled};
use crate::stealth::MacWindows;
use crate::tray;
use crate::windows::{Refusal, WindowGuard, WindowPort};

/// Espera antes de cada recuperação com o app aberto: um `.part` escrito há menos de 30 s é tratado
/// como gravação ativa.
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
    gate: Arc<ExitGate>,
    notes: Arc<LastNotes>,
    pub windows: WindowGuard,
    caption: CaptionFeed,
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
            gate: Arc::new(ExitGate::new()),
            notes: Arc::default(),
            windows: WindowGuard::default(),
            caption: CaptionFeed::new(),
        }
    }

    #[cfg(test)]
    pub fn with_core(core: Arc<Core>) -> Self {
        let desktop = Self::new();
        *lock(&desktop.core) = Slot::Ready(core);
        desktop
    }

    /// Um pedido de saída. `true` = ainda não pode sair. O primeiro chama `close`, que deve encerrar
    /// o Core, se houver um; os outros não cortam a espera. `notes` = até quando a interface ainda
    /// pode salvar as notas; todo o resto já é recusado.
    pub fn hold_exit(&self, notes: Duration, close: impl FnOnce(Closing)) -> bool {
        match self.gate.request() {
            ExitStep::StartClosing => {
                // Com o porteiro fechado, um Core que fique pronto depois daqui não inicia sessões.
                let core = match &*lock(&self.core) {
                    Slot::Ready(core) => Some(Arc::clone(core)),
                    Slot::Opening | Slot::Failed(_) => None,
                };
                // Sem Core não há notas abertas: nada a esperar.
                self.notes
                    .leave(core.as_ref().map_or(Duration::ZERO, |_| notes));
                close(Closing {
                    gate: Arc::clone(&self.gate),
                    notes: Arc::clone(&self.notes),
                    core,
                });
                true
            }
            ExitStep::KeepWaiting => true,
            ExitStep::Leave => false,
        }
    }

    /// O processo termina assim que isto voltar: começa o encerramento, se ninguém começou, e espera
    /// o fim dele. `false` = o prazo estourou antes.
    ///
    /// Não espera notas novas: com a principal parada aqui, os pedidos da interface nem chegam.
    fn wait_exit(&self, limit: Duration, close: impl FnOnce(Closing)) -> bool {
        !self.hold_exit(Duration::ZERO, close) || self.gate.wait(limit)
    }

    /// O Core, ou por que ele ainda não pode (ou não pode mais) ser usado.
    pub fn core(&self) -> Result<Arc<Core>, CommandError> {
        if self.gate.is_closing() {
            return Err(closing());
        }
        self.opened()
    }

    /// O mesmo, para salvar as notas e reler a sessão delas: vale também no começo da saída. Segure o
    /// [`Pass`] até terminar, para o processo não sair no meio.
    pub fn core_for_notes(&self) -> Result<(Arc<Core>, Pass), CommandError> {
        let pass = self.notes.enter().ok_or_else(closing)?;
        Ok((self.opened()?, pass))
    }

    /// A interface respondeu ao [`events::CLOSING`].
    pub fn notes_settled(&self) {
        self.notes.settled();
    }

    fn opened(&self) -> Result<Arc<Core>, CommandError> {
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

    /// O que o Core contou, para a legenda e para o menu. `true` se o menu ficou diferente.
    fn on_relayed(&self, relayed: &Relayed) -> bool {
        match relayed {
            Relayed::Event(event) => {
                self.caption.on_event(event);
                self.change(|view| view.on_core_event(event))
            }
            Relayed::Lost(_) => {
                self.caption.on_lost();
                false
            }
        }
    }

    /// Idem, para o estado da sessão.
    fn on_state(&self, state: SessionState, permissions: Permissions) -> bool {
        self.caption.on_state(state.clone());
        self.change(|view| {
            view.set_state(state);
            view.permissions = Some(permissions);
        })
    }

    /// Mostra a legenda, se o porteiro deixar.
    fn show_caption(&self, port: &impl WindowPort) -> Result<(), Refusal> {
        self.windows.show_hud(port, &self.caption.view())?;
        // Arma o relógio das falas que somem sozinhas.
        self.caption.wake();
        Ok(())
    }

    /// O texto é o deste instante, para o de uma sessão que acabou não chegar ao painel.
    fn draw_caption(&self, port: &impl WindowPort) -> Result<(), String> {
        self.windows.redraw_hud(port, &self.caption.view())
    }
}

fn closing() -> CommandError {
    CommandError::new(ErrorCode::Closing, "o app está encerrando")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Muda o que o menu mostra. Pode ser chamada de qualquer thread; não espera a principal.
pub fn update(app: &AppHandle, change: impl FnOnce(&mut MenuView)) {
    if app.state::<Desktop>().change(change) {
        refresh_menu(app);
    }
}

fn refresh_menu(app: &AppHandle) {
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
    *lock(&app.state::<Desktop>().core) = Slot::Ready(Arc::clone(&core));
    if let Some(notice) = notice {
        update(app, |view| view.notify(Notice::Recovery, &notice));
    }

    let to = app.clone();
    async_runtime::spawn(async move {
        let tell = |notice: Option<String>| {
            update(&to, |view| {
                view.set_notice(Notice::Recovery, notice.as_deref())
            });
        };
        core.keep_recovering(RECOVERY_DELAY, tell).await;
    });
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

/// Desenha a legenda enquanto o app viver.
pub fn start_caption(app: &AppHandle) {
    let app = app.clone();
    async_runtime::spawn(async move {
        let desktop = app.state::<Desktop>();
        desktop
            .caption
            .keep_drawn(|| desktop.windows.hud_visible(), || draw_caption(&app))
            .await;
    });
}

/// Desenha na thread principal; termina quando ela terminar.
async fn draw_caption(app: &AppHandle) {
    let (done, drawn) = oneshot::channel::<()>();
    let main = app.clone();
    let queued = app.run_on_main_thread(move || {
        let _done = done;
        if let Err(e) = main.state::<Desktop>().draw_caption(&MacWindows(&main)) {
            tracing::error!(error = %e, "legenda");
        }
    });
    match queued {
        // Um erro é só o `_done` largado.
        Ok(()) => drop(drawn.await),
        Err(e) => tracing::error!(error = %e, "a legenda não foi atualizada"),
    }
}

fn forward_event(app: &AppHandle, relayed: Relayed) {
    if app.state::<Desktop>().on_relayed(&relayed) {
        refresh_menu(app);
    }
    match relayed {
        Relayed::Event(event) => {
            emit(app, events::CORE_EVENT, &event);
            if matches!(event, CoreEvent::SessionFailed { .. }) {
                request_recovery(app);
            }
        }
        Relayed::Lost(lost) => {
            emit(app, events::EVENTS_LOST, &lost);
            // Um `SessionFailed` pode estar entre os perdidos.
            request_recovery(app);
        }
    }
}

fn request_recovery(app: &AppHandle) {
    if let Ok(core) = app.state::<Desktop>().core() {
        core.request_recovery();
    }
}

fn forward_state(app: &AppHandle, state: SessionState) {
    emit(app, events::SESSION_STATE, &state);
    // A primeira gravação é que pede o microfone: a resposta muda o que o menu avisa.
    let current = permissions::query();
    if app.state::<Desktop>().on_state(state, current) {
        refresh_menu(app);
    }
}

fn emit(app: &AppHandle, name: &str, payload: &impl serde::Serialize) {
    if let Err(e) = app.emit(name, payload) {
        tracing::warn!(event = name, error = %e, "evento não entregue à interface");
    }
}

/// Executa um item do menu ou um atalho. Chamada na thread principal.
pub fn run(app: &AppHandle, action: Action) {
    match action {
        Action::HideAll => hide_all(app),
        Action::Toggle => toggle(app),
        Action::Bookmark => bookmark(app),
        Action::ShowWindow => show_window(app),
        Action::ToggleCaption => toggle_caption(app),
        Action::RequestSpeech => request_speech(app),
        Action::Quit => app.exit(0),
    }
}

/// O botão de emergência: esconde primeiro, sem consultar mais nada.
pub fn hide_all(app: &AppHandle) {
    let hidden = app.state::<Desktop>().windows.hide_all(&MacWindows(app));
    tell_hidden(app, hidden);
}

pub fn close_window(app: &AppHandle) {
    let hidden = app.state::<Desktop>().windows.close_main(&MacWindows(app));
    tell_hidden(app, hidden);
}

fn tell_hidden(app: &AppHandle, hidden: Result<(), String>) {
    let failure = hidden.err();
    if let Some(e) = &failure {
        tracing::error!(error = %e, "falha ao esconder");
    }
    let caption_visible = app.state::<Desktop>().windows.hud_visible();
    update(app, |view| {
        view.set_notice(Notice::Hide, failure.as_deref());
        view.caption_visible = caption_visible;
    });
}

fn toggle(app: &AppHandle) {
    let core = match app.state::<Desktop>().core() {
        Ok(core) => core,
        Err(e) => {
            tracing::warn!(code = ?e.code, "gravar/parar ignorado");
            if e.code == ErrorCode::NotReady {
                update(app, |view| view.press_ignored(true));
            }
            return;
        }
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
        None => {
            tracing::warn!("gravar/parar ignorado: a sessão anterior ainda está parando");
            update(&app, |view| view.press_ignored(false));
        }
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

/// O único caminho que mostra a legenda: o item do menu.
fn toggle_caption(app: &AppHandle) {
    let desktop = app.state::<Desktop>();
    if desktop.windows.hud_visible() {
        let hidden = desktop.windows.hide_hud(&MacWindows(app));
        return tell_hidden(app, hidden);
    }
    if desktop.gate.is_closing() {
        return;
    }
    let refusal = desktop.show_caption(&MacWindows(app)).err();
    if let Some(refusal) = &refusal {
        tracing::warn!(?refusal, "a legenda não foi mostrada");
    }
    update(app, |view| {
        view.caption_visible = refusal.is_none();
        match refusal {
            None => view.clear(Notice::Hud),
            Some(Refusal::Sharing) => view.notify(
                Notice::Hud,
                "A legenda não aparece enquanto a tela é compartilhada",
            ),
            Some(Refusal::Failed(reason)) => {
                view.notify(Notice::Hud, &format!("A legenda não apareceu: {reason}"));
            }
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

/// Um `SIGTERM`: a mesma saída do menu. Com uma já em curso, não há o que pedir, e pedir seria um
/// risco: se o loop do Tauri já acabou, `exit` termina o processo na hora.
pub fn terminate(app: &AppHandle) {
    tracing::info!("SIGTERM recebido");
    if !app.state::<Desktop>().gate.is_closing() {
        app.exit(0);
    }
}

/// O Tauri quer sair (`ExitRequested`). `true` = ainda não pode.
pub fn hold_exit(app: &AppHandle) -> bool {
    let desktop = app.state::<Desktop>();
    // Depois de sumir da tela, a interface ainda salva o que faltava das notas.
    desktop.hold_exit(NOTES_LIMIT, |closing| {
        close(app, closing, || emit(app, events::CLOSING, &()));
    })
}

/// O processo vai terminar assim que isto voltar (`RunEvent::Exit`). Se o macOS mandou sair sem
/// passar pelo `ExitRequested`, espera aqui a gravação fechar.
pub fn finish_before_exit(app: &AppHandle) {
    let desktop = app.state::<Desktop>();
    if !desktop.wait_exit(SHUTDOWN_LIMIT + EXIT_SLACK, |closing| {
        close(app, closing, || {});
    }) {
        tracing::error!(
            "o app saiu antes de a gravação fechar; ela é recuperada na próxima abertura"
        );
    }
}

/// Esconde tudo, encerra o Core e, no fim, pede a saída de novo.
fn close(app: &AppHandle, closing: Closing, ask_interface: impl FnOnce()) {
    let hide = || {
        hide_all(app);
        update(app, |view| view.closing = true);
    };
    let leaving = app.clone();
    exit::close(closing, SHUTDOWN_LIMIT, hide, ask_interface, move || {
        leaving.exit(0);
    });
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use chrono::Utc;
    use kage_core_bus::{AudioChannelSource, SessionId};
    use kage_core_storage::{SessionStatus, SessionStore};
    use uuid::Uuid;

    use super::*;
    use crate::events::EventsLost;
    use crate::exit::close_in_background;
    use crate::permissions::Permission;
    use crate::testing::{self, Child, Fixture};
    use crate::windows::tests::FakePort;
    use crate::windows::ShareState;

    #[test]
    fn commands_say_why_the_core_cannot_be_used() {
        let code = |desktop: &Desktop| desktop.core().err().map(|e| e.code);
        let desktop = Desktop::new();
        assert_eq!(code(&desktop), Some(ErrorCode::NotReady));

        *lock(&desktop.core) = Slot::Failed("disco".into());
        assert_eq!(code(&desktop), Some(ErrorCode::Unavailable));

        let fixture = Fixture::new(testing::mic_planner());
        *lock(&desktop.core) = Slot::Ready(Arc::clone(&fixture.core));
        assert_eq!(code(&desktop), None);

        desktop.gate.request();
        assert_eq!(code(&desktop), Some(ErrorCode::Closing));
    }

    /// Pede a saída como o app faz; o canal recebe quando ele poderia sair.
    fn ask_to_leave(desktop: &Desktop) -> (bool, mpsc::Receiver<()>) {
        let (tx, left) = mpsc::channel();
        let held = desktop.hold_exit(Duration::ZERO, |closing| {
            close_in_background(closing, testing::LIMIT, move || {
                let _ = tx.send(());
            });
        });
        (held, left)
    }

    #[test]
    fn leaving_while_opening_does_not_wait_for_the_core() {
        let desktop = Desktop::new();
        let (held, left) = ask_to_leave(&desktop);
        assert!(held);
        left.recv_timeout(testing::LIMIT).unwrap();
        assert!(!ask_to_leave(&desktop).0, "já pode sair");

        // A abertura terminou depois do pedido: nada mais começa a gravar.
        let fixture = Fixture::new(testing::mic_planner());
        *lock(&desktop.core) = Slot::Ready(Arc::clone(&fixture.core));
        assert_eq!(desktop.core().err().unwrap().code, ErrorCode::Closing);
    }

    #[test]
    fn leaving_while_starting_cancels_the_session_before_the_mic_opens() {
        let (release, planner) = testing::stuck_on_start_planner();
        let fixture = Fixture::new(planner);
        let desktop = Desktop::with_core(Arc::clone(&fixture.core));
        let start = fixture.core.start(Default::default());
        testing::wait_until("o início", || {
            matches!(fixture.core.state(), SessionState::Starting { .. })
        });

        let (held, left) = ask_to_leave(&desktop);
        assert!(held);
        // Outro pedido não corta a espera nem começa outro encerramento.
        let (held, again) = ask_to_leave(&desktop);
        assert!(held);
        assert!(again.recv().is_err());
        assert!(left.recv_timeout(Duration::from_millis(100)).is_err());

        testing::wait_until("a parada", || {
            matches!(fixture.core.state(), SessionState::Stopping { .. })
        });
        drop(release);
        left.recv_timeout(testing::LIMIT).unwrap();
        assert_eq!(
            testing::block_on(start).unwrap_err().code,
            ErrorCode::Canceled
        );
        let sessions = testing::block_on(fixture.core.list(10, 0)).unwrap();
        assert!(sessions.is_empty(), "{sessions:?}");
    }

    #[test]
    fn a_system_logout_waits_for_the_recording_to_close() {
        let fixture = Fixture::new(testing::mic_planner());
        let desktop = Desktop::with_core(Arc::clone(&fixture.core));
        let id = testing::block_on(fixture.core.start(Default::default())).unwrap();
        let close = |closing| close_in_background(closing, testing::LIMIT, || {});
        assert!(desktop.wait_exit(testing::LIMIT, close));
        let detail = testing::block_on(fixture.core.detail(id)).unwrap();
        assert_eq!(detail.metadata.status, SessionStatus::Completed);
        // Já encerrado: volta na hora.
        assert!(desktop.wait_exit(Duration::ZERO, |_| panic!("encerraria de novo")));
    }

    #[test]
    fn a_logout_during_a_stuck_exit_gives_up_at_the_limit() {
        let desktop = Desktop::new();
        assert!(desktop.hold_exit(NOTES_LIMIT, |_| {}));
        assert!(!desktop.wait_exit(Duration::from_millis(20), |_| panic!("de novo")));
    }

    /// Um `SIGTERM` de verdade, num processo com o mesmo caminho de saída do app.
    #[test]
    fn sigterm_finalizes_the_recording_before_the_process_ends() {
        let root = tempfile::tempdir().unwrap();
        let mut child = Child::spawn("terminate", root.path());
        let id = child.wait_recording();
        child.signal("-TERM");
        // Insistir não corta a saída em curso. Ele pode já ter saído.
        let pid = child.pid().to_string();
        for _ in 0..3 {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-TERM", &pid])
                .stderr(std::process::Stdio::null())
                .status();
        }
        assert!(child.wait().success(), "morreu pelo sinal");

        let store = testing::store(root.path(), Duration::ZERO);
        let detail = testing::block_on(store.get_session_detail(id)).unwrap();
        assert_eq!(detail.metadata.status, SessionStatus::Completed);
        assert!(detail.audio_path.is_some());
        // A interface de mentira dele só salvou depois do sinal.
        assert_eq!(detail.notes.unwrap().markdown, testing::LAST_NOTE);
    }

    /// Um app com uma sessão terminada, e a sessão.
    fn with_a_session() -> (Fixture, Desktop, SessionId) {
        let fixture = Fixture::new(testing::mic_planner());
        let id = testing::block_on(fixture.core.start(Default::default())).unwrap();
        testing::block_on(fixture.core.stop(id)).unwrap();
        let desktop = Desktop::with_core(Arc::clone(&fixture.core));
        (fixture, desktop, id)
    }

    fn save(desktop: &Desktop, id: SessionId, text: &str, sha: &str) -> Result<String, ErrorCode> {
        let (core, _inside) = desktop.core_for_notes().map_err(|e| e.code)?;
        testing::block_on(core.save_notes(id, text, sha)).map_err(|e| e.code)
    }

    #[test]
    fn only_the_notes_get_through_during_the_exit() {
        let (fixture, desktop, id) = with_a_session();
        let sha = save(&desktop, id, "um", "").unwrap();
        let (tx, left) = mpsc::channel();
        assert!(desktop.hold_exit(testing::LIMIT, |closing| {
            close_in_background(closing, testing::LIMIT, move || {
                let _ = tx.send(());
            });
        }));

        assert_eq!(desktop.core().err().unwrap().code, ErrorCode::Closing);
        let sha = save(&desktop, id, "um dois", &sha).unwrap();
        // O SHA esperado continua valendo: nada de fora é sobrescrito.
        assert_eq!(save(&desktop, id, "três", ""), Err(ErrorCode::Conflict));
        let (core, inside) = desktop.core_for_notes().unwrap();
        assert_eq!(
            testing::block_on(core.detail(id)).unwrap().notes.unwrap(),
            kage_core_storage::SessionNotes {
                markdown: "um dois".into(),
                sha256: sha.clone(),
            }
        );

        // A interface terminou, mas há um pedido aceito em curso. Insistir não corta a espera.
        desktop.notes_settled();
        assert!(desktop.hold_exit(Duration::ZERO, |_| panic!("de novo")));
        assert!(left.recv_timeout(Duration::from_millis(100)).is_err());
        drop(inside);
        left.recv_timeout(testing::LIMIT).unwrap();
        assert_eq!(save(&desktop, id, "tarde", &sha), Err(ErrorCode::Closing));
        assert!(!desktop.hold_exit(NOTES_LIMIT, |_| panic!("de novo")));
        drop(fixture);
    }

    /// A interface trava ao ser chamada e nunca responde: a gravação já está fechando.
    #[test]
    fn the_recording_closes_without_waiting_for_the_interface() {
        let fixture = Fixture::new(testing::mic_planner());
        let desktop = Desktop::with_core(Arc::clone(&fixture.core));
        let id = testing::block_on(fixture.core.start(Default::default())).unwrap();
        let hidden = std::cell::Cell::new(false);
        let (tx, left) = mpsc::channel();
        let held = desktop.hold_exit(testing::LIMIT, |closing| {
            let hide = || {
                // Ninguém começa nada enquanto as janelas somem, e as notas já podem ser salvas.
                assert_eq!(desktop.core().err().unwrap().code, ErrorCode::Closing);
                assert!(desktop.core_for_notes().is_ok());
                assert!(matches!(
                    fixture.core.state(),
                    SessionState::Recording { .. }
                ));
                hidden.set(true);
            };
            let ask_interface = || {
                assert!(hidden.get());
                testing::wait_until("a gravação fechar", || {
                    fixture.core.state() == SessionState::Idle
                });
            };
            exit::close(closing, testing::LIMIT, hide, ask_interface, move || {
                let _ = tx.send(());
            });
        });
        assert!(held);
        let detail = testing::block_on(fixture.core.detail(id)).unwrap();
        assert_eq!(detail.metadata.status, SessionStatus::Completed);
        assert!(
            left.recv_timeout(Duration::from_millis(100)).is_err(),
            "a interface ainda pode salvar"
        );
        desktop.notes_settled();
        left.recv_timeout(testing::LIMIT).unwrap();
    }

    #[test]
    fn a_stuck_interface_does_not_hold_the_exit_beyond_its_limit() {
        let (_fixture, desktop, _) = with_a_session();
        let (tx, left) = mpsc::channel();
        let limit = Duration::from_millis(200);
        let started = std::time::Instant::now();
        desktop.hold_exit(limit, |closing| {
            close_in_background(closing, testing::LIMIT, move || {
                let _ = tx.send(());
            });
        });
        left.recv_timeout(testing::LIMIT).unwrap();
        assert!(started.elapsed() >= limit);
        assert!(started.elapsed() < testing::LIMIT / 2);
    }

    const PERMISSIONS: Permissions = Permissions {
        microphone: Permission::Authorized,
        speech_recognition: Permission::Authorized,
        system_audio: Permission::NotQueryable,
    };

    fn said(session_id: SessionId, text: &str) -> Relayed {
        Relayed::Event(CoreEvent::TranscriptPartial {
            session_id,
            channel: AudioChannelSource::LocalMic,
            text: text.into(),
        })
    }

    /// Um app gravando `session_id`, com a legenda escondida.
    fn recording(session_id: SessionId) -> Desktop {
        let desktop = Desktop::new();
        let state = SessionState::Recording {
            session_id,
            started_at: Utc::now(),
            transcribing: true,
        };
        assert!(desktop.on_state(state, PERMISSIONS), "o menu também muda");
        desktop
    }

    #[test]
    fn the_caption_follows_the_state_the_events_and_their_loss() {
        let id = Uuid::new_v4();
        let desktop = recording(id);
        assert_eq!(desktop.caption.view().status, "Ouvindo…");
        assert!(!desktop.on_relayed(&said(id, "bom dia")));
        assert_eq!(desktop.caption.view().you.partial, "bom dia…");
        desktop.on_relayed(&Relayed::Lost(EventsLost { missed: 1 }));
        assert_eq!(desktop.caption.view().you.partial, "");
        assert!(
            desktop.on_relayed(&Relayed::Event(CoreEvent::SessionWarning {
                session_id: id,
                message: "aviso".into(),
            }))
        );
        assert_eq!(desktop.caption.view().notice, "aviso");
    }

    #[test]
    fn the_caption_is_filled_before_it_shows_and_never_after_it_hides() {
        let id = Uuid::new_v4();
        let desktop = recording(id);
        let port = FakePort::new(ShareState::NotDetected);
        desktop.on_relayed(&said(id, "um"));
        // Escondida, nem um desenho atrasado mexe no painel.
        desktop.draw_caption(&port).unwrap();
        assert!(port.calls().is_empty());

        desktop.show_caption(&port).unwrap();
        assert_eq!(port.calls(), ["watch", "share", "fill", "show_hud"]);
        assert_eq!(port.filled.borrow().you.partial, "um…");
        desktop.on_relayed(&said(id, "um dois"));
        desktop.draw_caption(&port).unwrap();
        assert_eq!(port.filled.borrow().you.partial, "um dois…");

        // "Esconder tudo" entre o pedido de desenho e o desenho.
        desktop.windows.hide_all(&port).unwrap();
        port.calls();
        desktop.on_relayed(&said(id, "segredo"));
        desktop.draw_caption(&port).unwrap();
        assert!(port.calls().is_empty());
        assert_eq!(port.filled.borrow().you.partial, "um dois…");
    }

    #[test]
    fn a_refused_caption_never_gets_the_text() {
        let id = Uuid::new_v4();
        let desktop = recording(id);
        desktop.on_relayed(&said(id, "segredo"));
        let port = FakePort::new(ShareState::Likely);
        assert_eq!(desktop.show_caption(&port), Err(Refusal::Sharing));
        assert_eq!(port.calls(), ["watch", "share", "unwatch"]);
    }

    /// Mostrada no meio do prazo de uma frase, sem mais nenhum evento: o prazo vale.
    #[tokio::test(start_paused = true)]
    async fn showing_the_caption_arms_the_clock() {
        let id = Uuid::new_v4();
        let desktop = recording(id);
        let port = FakePort::new(ShareState::NotDetected);
        let drawing = desktop.caption.keep_drawn(
            || desktop.windows.hud_visible(),
            || {
                desktop.draw_caption(&port).unwrap();
                std::future::ready(())
            },
        );
        let using = async {
            desktop.on_relayed(&said(id, "a"));
            desktop.on_relayed(&Relayed::Event(CoreEvent::SessionWarning {
                session_id: id,
                message: "aviso".into(),
            }));
            tokio::time::sleep(Duration::from_secs(1)).await;
            desktop.show_caption(&port).unwrap();
            assert_eq!(port.filled.borrow().notice, "aviso");
            tokio::time::sleep(Duration::from_secs(60)).await;
        };
        tokio::select! {
            () = drawing => unreachable!(),
            () = using => {}
        }
        assert_eq!(port.filled.borrow().notice, "");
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
