//! A casca do app: um ícone na barra, três atalhos globais e uma janela que nasce escondida, em
//! volta do ator de sessão de `kage-core-cli`.
//!
//! Este arquivo só liga as peças ao Tauri. As decisões estão nos módulos, sem Tauri e com testes.

#[cfg(not(target_os = "macos"))]
compile_error!("a casca do KageKoe só existe para macOS por enquanto");

mod caption;
mod desktop;
mod error;
mod events;
mod exit;
mod input;
mod ipc;
mod last_notes;
mod menu;
mod navigation;
mod permissions;
mod sessions;
mod shortcuts;
mod signals;
mod stealth;
mod tray;
mod windows;

#[cfg(test)]
mod config_tests;
#[cfg(test)]
mod testing;

use kage_core_cli::logging::{self, LogOptions};
use kage_core_storage::WorkspacePaths;
use tauri::{ActivationPolicy, AppHandle, Manager, RunEvent, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use crate::desktop::Desktop;
use crate::menu::{Action, Notice};
use crate::stealth::MacWindows;
use crate::windows::WindowPort;

fn main() {
    let paths = logging::workspace_paths_from_env();
    let log = LogOptions::new("kage-desktop", logging::logs_dir_for(&paths))
        .rust_log(logging::rust_log_from_env());
    let log_warnings = logging::init(&log).warnings;

    let shortcuts = tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, shortcut, event| {
            if event.state() == ShortcutState::Pressed {
                if let Some(action) = shortcuts::action(shortcut) {
                    desktop::run(app, action);
                }
            }
        })
        .build();

    let mut app = tauri::Builder::default()
        .plugin(shortcuts)
        .plugin(navigation::plugin())
        .manage(Desktop::new())
        .enable_macos_default_menu(false)
        .menu(tray::app_menu)
        .on_menu_event(|app, event| {
            if let Some(action) = Action::from_id(event.id().as_ref()) {
                desktop::run(app, action);
            }
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                desktop::close_window(window.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![
            ipc::start_recording,
            ipc::stop_recording,
            ipc::add_session_bookmark,
            ipc::list_sessions,
            ipc::get_session_detail,
            ipc::search_sessions,
            ipc::save_manual_notes,
            ipc::notes_settled,
            ipc::panic_hide,
            ipc::get_session_state,
            ipc::get_runtime_permissions_status,
        ])
        .setup(move |app| {
            // Um erro devolvido daqui derruba o app: cada falha vira aviso no menu.
            set_up(app.handle(), paths, &log_warnings);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("a configuração do app é inválida");

    // Antes do `run`, para o ícone não piscar no Dock.
    app.set_activation_policy(ActivationPolicy::Accessory);
    app.run(|app, event| match event {
        RunEvent::ExitRequested { api, .. } => {
            if desktop::hold_exit(app) {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => desktop::finish_before_exit(app),
        _ => {}
    });
}

fn set_up(app: &AppHandle, paths: WorkspacePaths, log_warnings: &[String]) {
    // Primeiro os atalhos: o de esconder precisa valer desde já.
    let taken = shortcuts::register_all(|keys| app.global_shortcut().register(keys));
    let terminating = app.clone();
    if let Err(e) = signals::on_terminate(move || desktop::terminate(&terminating)) {
        tracing::error!(error = %e, "um SIGTERM vai matar o app sem fechar a gravação");
    }
    // `show_main` protege de novo e se recusa a mostrar sem proteção; aqui é só o quanto antes.
    if let Err(e) = MacWindows(app).protect() {
        tracing::error!(error = %e, "a janela ainda não está protegida");
    }
    let hud = stealth::create_hud();
    desktop::update(app, |view| {
        if let Some(taken) = taken {
            view.notify(Notice::Shortcuts, &taken);
        }
        if let Err(e) = hud {
            tracing::error!(error = %e, "sem painel de legenda");
            view.notify(Notice::Hud, &e);
        }
        if let Some(warning) = log_warnings.first() {
            view.notify(Notice::Log, warning);
        }
    });
    desktop::refresh_permissions(app);

    if let Err(e) = tray::create(app, &app.state::<Desktop>().entries()) {
        tracing::error!(error = %e, "o ícone da barra não foi criado; os atalhos seguem valendo");
    }
    desktop::start_caption(app);
    desktop::open_core(app, paths);
}
