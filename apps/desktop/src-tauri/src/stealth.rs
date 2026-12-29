//! A ponte `KageMacStealth` (`native/macos-bridge/include/kage_mac_stealth.h`) vista do Rust.
//!
//! Chamada fora da thread principal, cada função espera por ela. Aqui todas são chamadas **da**
//! principal, onde rodam direto: não há espera nem deadlock possível.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;

use tauri::{AppHandle, Manager, WebviewWindow};

use crate::desktop;
use crate::windows::{ShareState, WindowPort};

pub const MAIN_WINDOW: &str = "main";

const OK: i32 = 0;
const SHARE_NOT_DETECTED: i32 = 1;
const SHARE_LIKELY: i32 = 2;

type ShareCallback = extern "C" fn(user_data: *mut c_void, sharing_likely: bool);

extern "C" {
    fn kage_stealth_protect_window(ns_window: *mut c_void) -> i32;
    fn kage_stealth_hide_all() -> i32;
    fn kage_stealth_hud_create() -> i32;
    fn kage_stealth_share_watcher_start(callback: ShareCallback, user_data: *mut c_void) -> i32;
    fn kage_stealth_share_watcher_stop() -> i32;
    fn kage_stealth_share_state() -> i32;
}

/// O app, para o callback em C. Vive até o processo acabar, então nada precisa ser liberado.
static APP: OnceLock<AppHandle> = OnceLock::new();

extern "C" fn on_share_change(_: *mut c_void, likely: bool) {
    // Um pânico não pode atravessar o C.
    let handled = catch_unwind(AssertUnwindSafe(|| {
        if let Some(app) = APP.get() {
            // O fim do compartilhamento não traz nada de volta.
            if likely {
                desktop::hide_all(app);
            }
            tracing::info!(likely, "compartilhamento de tela mudou");
        }
    }));
    if handled.is_err() && likely {
        let _ = hide_everything();
    }
}

/// Esconde todas as janelas. Não depende de mais nada do app.
pub fn hide_everything() -> Result<(), String> {
    // SAFETY: sem argumentos; pode ser chamada a qualquer momento com o loop do app rodando.
    check("as janelas podem continuar na tela", unsafe {
        kage_stealth_hide_all()
    })
}

/// Cria o painel da legenda, escondido. Quem o preenche e mostra é a T50.
pub fn create_hud() -> Result<(), String> {
    // SAFETY: chamada no `setup`, com o `NSApplication` do Tauri já criado.
    check("o painel da legenda não foi criado", unsafe {
        kage_stealth_hud_create()
    })
}

fn check(what: &str, status: i32) -> Result<(), String> {
    if status == OK {
        Ok(())
    } else {
        Err(format!("{what} (código {status})"))
    }
}

/// As janelas de verdade.
pub struct MacWindows<'a>(pub &'a AppHandle);

impl MacWindows<'_> {
    fn main(&self) -> Result<WebviewWindow, String> {
        self.0
            .get_webview_window(MAIN_WINDOW)
            .ok_or_else(|| "a janela principal não existe".into())
    }
}

impl WindowPort for MacWindows<'_> {
    fn protect(&self) -> Result<(), String> {
        let window = self.main()?.ns_window().map_err(|e| e.to_string())?;
        // SAFETY: a ponte só compara o ponteiro com os das janelas vivas.
        check("a janela não pôde ser protegida", unsafe {
            kage_stealth_protect_window(window)
        })
    }

    fn show_main(&self) -> Result<(), String> {
        let window = self.main()?;
        window
            .unminimize()
            .and_then(|()| window.show())
            .and_then(|()| window.set_focus())
            .map_err(|e| e.to_string())
    }

    fn hide_main(&self) -> Result<(), String> {
        let hidden = self
            .main()
            .and_then(|w| w.hide().map_err(|e| e.to_string()));
        hidden.or_else(|e| {
            tracing::error!(error = %e, "a janela não foi escondida; escondendo tudo");
            hide_everything()
        })
    }

    fn hide_all(&self) -> Result<(), String> {
        hide_everything()
    }

    fn start_watcher(&self) -> Result<(), String> {
        APP.get_or_init(|| self.0.clone());
        // SAFETY: o callback é `extern "C"`, não deixa pânico sair e não usa `user_data`.
        check("o observador de compartilhamento não ligou", unsafe {
            kage_stealth_share_watcher_start(on_share_change, std::ptr::null_mut())
        })
    }

    fn stop_watcher(&self) {
        // SAFETY: sem argumentos; permitido também de dentro do callback.
        unsafe { kage_stealth_share_watcher_stop() };
    }

    fn share_state(&self) -> ShareState {
        // SAFETY: só consulta.
        match unsafe { kage_stealth_share_state() } {
            SHARE_NOT_DETECTED => ShareState::NotDetected,
            SHARE_LIKELY => ShareState::Likely,
            _ => ShareState::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = include_str!("../../../../native/macos-bridge/include/kage_mac_stealth.h");

    #[test]
    fn constants_match_the_header() {
        for (name, value) in [
            ("KAGE_STEALTH_OK", OK),
            ("KAGE_STEALTH_SHARE_NOT_DETECTED", SHARE_NOT_DETECTED),
            ("KAGE_STEALTH_SHARE_LIKELY", SHARE_LIKELY),
        ] {
            assert!(HEADER.contains(&format!("{name} = {value}")), "{name}");
        }
    }
}
