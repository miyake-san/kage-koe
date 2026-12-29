//! O porteiro da janela principal: decide se ela pode aparecer e quando vigiar o compartilhamento.
//!
//! Tudo aqui roda na thread principal, então mostrar e esconder nunca se cruzam. Os campos são
//! atômicos em vez de uma trava porque o AppKit pode chamar o app de volta no meio de uma chamada.

use std::sync::atomic::{AtomicBool, Ordering};

/// Última leitura do observador de compartilhamento.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareState {
    Unknown,
    NotDetected,
    Likely,
}

/// O que o porteiro pede ao sistema. O real está em `stealth.rs`.
pub trait WindowPort {
    fn protect(&self) -> Result<(), String>;
    fn show_main(&self) -> Result<(), String>;
    fn hide_main(&self) -> Result<(), String>;
    /// Esconde tudo, inclusive o HUD.
    fn hide_all(&self) -> Result<(), String>;
    fn start_watcher(&self) -> Result<(), String>;
    fn stop_watcher(&self);
    fn share_state(&self) -> ShareState;
}

/// Por que a janela não apareceu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Sharing,
    /// Não dá para garantir que é seguro mostrar.
    Failed(String),
}

#[derive(Default)]
pub struct WindowGuard {
    main_visible: AtomicBool,
    watching: AtomicBool,
}

impl WindowGuard {
    /// Mostra a janela, se ela puder ser protegida e não houver compartilhamento provável. O
    /// observador liga **antes**: um compartilhamento que comece no meio também a esconde.
    pub fn show_main(&self, port: &impl WindowPort) -> Result<(), Refusal> {
        let result = self.try_show(port);
        if result.is_err() {
            self.stop_if_unused(port);
        }
        result
    }

    fn try_show(&self, port: &impl WindowPort) -> Result<(), Refusal> {
        port.protect().map_err(Refusal::Failed)?;
        if !self.watching.load(Ordering::SeqCst) {
            port.start_watcher().map_err(Refusal::Failed)?;
            self.watching.store(true, Ordering::SeqCst);
        }
        match port.share_state() {
            ShareState::NotDetected => {}
            ShareState::Likely => return Err(Refusal::Sharing),
            ShareState::Unknown => {
                return Err(Refusal::Failed(
                    "não foi possível saber se a tela está sendo compartilhada".into(),
                ))
            }
        }
        port.show_main().map_err(Refusal::Failed)?;
        self.main_visible.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Fechar a janela só a esconde.
    pub fn close_main(&self, port: &impl WindowPort) -> Result<(), String> {
        port.hide_main()?;
        self.hidden(port);
        Ok(())
    }

    /// O "esconder tudo": esconde primeiro, o resto depois. Se falhar, a janela pode continuar na
    /// tela, então segue contada como visível e vigiada.
    pub fn hide_all(&self, port: &impl WindowPort) -> Result<(), String> {
        port.hide_all()?;
        self.hidden(port);
        Ok(())
    }

    fn hidden(&self, port: &impl WindowPort) {
        self.main_visible.store(false, Ordering::SeqCst);
        self.stop_if_unused(port);
    }

    /// Sem janela visível, não há o que vigiar. (A T50 acrescenta o HUD a esta conta.)
    fn stop_if_unused(&self, port: &impl WindowPort) {
        if !self.main_visible.load(Ordering::SeqCst) && self.watching.swap(false, Ordering::SeqCst)
        {
            port.stop_watcher();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    struct FakePort {
        calls: RefCell<Vec<&'static str>>,
        share: Cell<ShareState>,
        protect_fails: bool,
        watcher_fails: bool,
        show_fails: bool,
        hide_fails: Cell<bool>,
    }

    impl FakePort {
        fn new(share: ShareState) -> Self {
            Self {
                calls: RefCell::default(),
                share: Cell::new(share),
                protect_fails: false,
                watcher_fails: false,
                show_fails: false,
                hide_fails: Cell::new(false),
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.take()
        }

        fn call(&self, name: &'static str, fails: bool) -> Result<(), String> {
            self.calls.borrow_mut().push(name);
            if fails {
                Err(name.into())
            } else {
                Ok(())
            }
        }
    }

    impl WindowPort for FakePort {
        fn protect(&self) -> Result<(), String> {
            self.call("protect", self.protect_fails)
        }
        fn show_main(&self) -> Result<(), String> {
            self.call("show", self.show_fails)
        }
        fn hide_main(&self) -> Result<(), String> {
            self.call("hide_main", self.hide_fails.get())
        }
        fn hide_all(&self) -> Result<(), String> {
            self.call("hide_all", self.hide_fails.get())
        }
        fn start_watcher(&self) -> Result<(), String> {
            self.call("watch", self.watcher_fails)
        }
        fn stop_watcher(&self) {
            self.calls.borrow_mut().push("unwatch");
        }
        fn share_state(&self) -> ShareState {
            self.calls.borrow_mut().push("share");
            self.share.get()
        }
    }

    #[test]
    fn the_window_is_protected_and_watched_before_it_shows() {
        let (guard, port) = (
            WindowGuard::default(),
            FakePort::new(ShareState::NotDetected),
        );
        guard.show_main(&port).unwrap();
        assert_eq!(port.calls(), ["protect", "watch", "share", "show"]);
        // Já visível: o observador não é ligado duas vezes.
        guard.show_main(&port).unwrap();
        assert_eq!(port.calls(), ["protect", "share", "show"]);
    }

    #[test]
    fn it_does_not_show_while_sharing_or_when_unsure() {
        for (share, refusal) in [
            (ShareState::Likely, Some(Refusal::Sharing)),
            (ShareState::Unknown, None),
        ] {
            let (guard, port) = (WindowGuard::default(), FakePort::new(share));
            let result = guard.show_main(&port).unwrap_err();
            if let Some(refusal) = refusal {
                assert_eq!(result, refusal);
            }
            assert_eq!(port.calls(), ["protect", "watch", "share", "unwatch"]);
        }
    }

    #[test]
    fn it_does_not_show_without_protection_or_watcher() {
        let guard = WindowGuard::default();
        let port = FakePort {
            protect_fails: true,
            ..FakePort::new(ShareState::NotDetected)
        };
        assert!(guard.show_main(&port).is_err());
        assert_eq!(port.calls(), ["protect"]);

        let port = FakePort {
            watcher_fails: true,
            ..FakePort::new(ShareState::NotDetected)
        };
        assert!(guard.show_main(&port).is_err());
        assert_eq!(port.calls(), ["protect", "watch"]);

        let port = FakePort {
            show_fails: true,
            ..FakePort::new(ShareState::NotDetected)
        };
        assert!(guard.show_main(&port).is_err());
        assert_eq!(
            port.calls(),
            ["protect", "watch", "share", "show", "unwatch"]
        );
    }

    #[test]
    fn hiding_comes_first_and_turns_the_watcher_off() {
        let (guard, port) = (
            WindowGuard::default(),
            FakePort::new(ShareState::NotDetected),
        );
        // Mesmo sem nada visível, o atalho sempre manda esconder.
        guard.hide_all(&port).unwrap();
        assert_eq!(port.calls(), ["hide_all"]);

        guard.show_main(&port).unwrap();
        port.calls();
        guard.hide_all(&port).unwrap();
        assert_eq!(port.calls(), ["hide_all", "unwatch"]);

        guard.show_main(&port).unwrap();
        port.calls();
        guard.close_main(&port).unwrap();
        assert_eq!(port.calls(), ["hide_main", "unwatch"]);
    }

    #[test]
    fn a_window_that_did_not_hide_stays_watched() {
        let (guard, port) = (
            WindowGuard::default(),
            FakePort::new(ShareState::NotDetected),
        );
        guard.show_main(&port).unwrap();
        port.calls();
        port.hide_fails.set(true);
        assert!(guard.hide_all(&port).is_err());
        assert!(guard.close_main(&port).is_err());
        assert_eq!(port.calls(), ["hide_all", "hide_main"], "sem unwatch");

        port.hide_fails.set(false);
        guard.hide_all(&port).unwrap();
        assert_eq!(port.calls(), ["hide_all", "unwatch"]);
    }
}
