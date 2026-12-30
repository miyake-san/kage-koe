//! O porteiro da janela principal e do painel da legenda (HUD): decide se eles podem aparecer e
//! quando vigiar o compartilhamento.
//!
//! Tudo aqui roda na thread principal, então mostrar e esconder nunca se cruzam. Os campos são
//! atômicos em vez de uma trava porque o AppKit pode chamar o app de volta no meio de uma chamada.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::caption::CaptionView;

/// Última leitura do observador de compartilhamento.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareState {
    Unknown,
    NotDetected,
    Likely,
}

/// O que o porteiro pede ao sistema. O real está em `stealth.rs`.
pub trait WindowPort {
    /// Protege a janela principal. O HUD já nasce protegido.
    fn protect(&self) -> Result<(), String>;
    fn show_main(&self) -> Result<(), String>;
    fn hide_main(&self) -> Result<(), String>;
    /// Troca o texto do HUD, sem mostrá-lo.
    fn fill_hud(&self, view: &CaptionView) -> Result<(), String>;
    fn show_hud(&self) -> Result<(), String>;
    fn hide_hud(&self) -> Result<(), String>;
    /// Esconde tudo, inclusive o HUD.
    fn hide_all(&self) -> Result<(), String>;
    fn start_watcher(&self) -> Result<(), String>;
    fn stop_watcher(&self);
    fn share_state(&self) -> ShareState;
}

/// Por que a janela ou o HUD não apareceu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Sharing,
    /// Não dá para garantir que é seguro mostrar.
    Failed(String),
}

#[derive(Default)]
pub struct WindowGuard {
    main_visible: AtomicBool,
    hud_visible: AtomicBool,
    watching: AtomicBool,
}

impl WindowGuard {
    /// Mostra a janela, se ela puder ser protegida e não houver compartilhamento provável. O
    /// observador liga **antes**: um compartilhamento que comece no meio também a esconde.
    pub fn show_main(&self, port: &impl WindowPort) -> Result<(), Refusal> {
        port.protect().map_err(Refusal::Failed)?;
        self.show(port, &self.main_visible, || port.show_main())
    }

    /// Mostra a legenda, com as mesmas regras. O texto só chega ao painel depois de o porteiro deixar,
    /// e antes de ele aparecer.
    pub fn show_hud(&self, port: &impl WindowPort, view: &CaptionView) -> Result<(), Refusal> {
        self.show(port, &self.hud_visible, || {
            port.fill_hud(view)?;
            port.show_hud()
        })
    }

    /// Troca o texto, se a legenda ainda estiver na tela: ela pode ter saído entre o pedido de desenho
    /// e agora.
    pub fn redraw_hud(&self, port: &impl WindowPort, view: &CaptionView) -> Result<(), String> {
        if !self.hud_visible() {
            return Ok(());
        }
        port.fill_hud(view)
    }

    /// Pode ser lida de qualquer thread; fora da principal, só como indício.
    pub fn hud_visible(&self) -> bool {
        self.hud_visible.load(Ordering::SeqCst)
    }

    fn show(
        &self,
        port: &impl WindowPort,
        visible: &AtomicBool,
        show: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), Refusal> {
        let result = self
            .check_sharing(port)
            .and_then(|()| show().map_err(Refusal::Failed));
        match result {
            Ok(()) => visible.store(true, Ordering::SeqCst),
            Err(_) => self.stop_if_unused(port),
        }
        result
    }

    fn check_sharing(&self, port: &impl WindowPort) -> Result<(), Refusal> {
        if !self.watching.load(Ordering::SeqCst) {
            port.start_watcher().map_err(Refusal::Failed)?;
            self.watching.store(true, Ordering::SeqCst);
        }
        match port.share_state() {
            ShareState::NotDetected => Ok(()),
            ShareState::Likely => Err(Refusal::Sharing),
            ShareState::Unknown => Err(Refusal::Failed(
                "não foi possível saber se a tela está sendo compartilhada".into(),
            )),
        }
    }

    /// Fechar a janela só a esconde. A legenda, se estiver na tela, fica.
    pub fn close_main(&self, port: &impl WindowPort) -> Result<(), String> {
        self.hide(port, &self.main_visible, port.hide_main())
    }

    /// Esconde só a legenda.
    pub fn hide_hud(&self, port: &impl WindowPort) -> Result<(), String> {
        self.hide(port, &self.hud_visible, port.hide_hud())
    }

    /// Se esconder um só falhou, esconde tudo.
    fn hide(
        &self,
        port: &impl WindowPort,
        visible: &AtomicBool,
        hidden: Result<(), String>,
    ) -> Result<(), String> {
        if let Err(e) = hidden {
            tracing::error!(error = %e, "falha ao esconder; escondendo tudo");
            return self.hide_all(port);
        }
        visible.store(false, Ordering::SeqCst);
        self.stop_if_unused(port);
        Ok(())
    }

    /// O "esconder tudo": esconde primeiro, o resto depois. Se falhar, algo pode continuar na tela,
    /// então tudo segue contado como visível e vigiado.
    pub fn hide_all(&self, port: &impl WindowPort) -> Result<(), String> {
        port.hide_all()?;
        self.main_visible.store(false, Ordering::SeqCst);
        self.hud_visible.store(false, Ordering::SeqCst);
        self.stop_if_unused(port);
        Ok(())
    }

    /// Sem a janela nem a legenda na tela, não há o que vigiar.
    fn stop_if_unused(&self, port: &impl WindowPort) {
        let in_use = self.main_visible.load(Ordering::SeqCst) || self.hud_visible();
        if !in_use && self.watching.swap(false, Ordering::SeqCst) {
            port.stop_watcher();
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    pub struct FakePort {
        calls: RefCell<Vec<&'static str>>,
        /// O texto no painel.
        pub filled: RefCell<CaptionView>,
        share: Cell<ShareState>,
        protect_fails: bool,
        watcher_fails: bool,
        show_fails: bool,
        hide_main_fails: bool,
        /// Todas as formas de esconder.
        hide_fails: Cell<bool>,
    }

    impl FakePort {
        pub fn new(share: ShareState) -> Self {
            Self {
                calls: RefCell::default(),
                filled: RefCell::default(),
                share: Cell::new(share),
                protect_fails: false,
                watcher_fails: false,
                show_fails: false,
                hide_main_fails: false,
                hide_fails: Cell::new(false),
            }
        }

        pub fn calls(&self) -> Vec<&'static str> {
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
            self.call("hide_main", self.hide_fails.get() || self.hide_main_fails)
        }
        fn fill_hud(&self, view: &CaptionView) -> Result<(), String> {
            self.filled.replace(view.clone());
            self.call("fill", false)
        }
        fn show_hud(&self) -> Result<(), String> {
            self.call("show_hud", self.show_fails)
        }
        fn hide_hud(&self) -> Result<(), String> {
            self.call("hide_hud", self.hide_fails.get())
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
        assert_eq!(
            port.calls(),
            ["hide_all", "hide_main", "hide_all"],
            "sem unwatch"
        );

        port.hide_fails.set(false);
        guard.hide_all(&port).unwrap();
        assert_eq!(port.calls(), ["hide_all", "unwatch"]);
    }

    #[test]
    fn the_caption_goes_through_the_same_gate() {
        let (guard, port) = (
            WindowGuard::default(),
            FakePort::new(ShareState::NotDetected),
        );
        guard.show_hud(&port, &CaptionView::default()).unwrap();
        assert!(guard.hud_visible());
        assert_eq!(port.calls(), ["watch", "share", "fill", "show_hud"]);

        for share in [ShareState::Likely, ShareState::Unknown] {
            let (guard, port) = (WindowGuard::default(), FakePort::new(share));
            let refusal = guard.show_hud(&port, &CaptionView::default()).unwrap_err();
            assert_eq!(refusal == Refusal::Sharing, share == ShareState::Likely);
            assert!(!guard.hud_visible());
            assert_eq!(port.calls(), ["watch", "share", "unwatch"]);
        }

        let port = FakePort {
            show_fails: true,
            ..FakePort::new(ShareState::NotDetected)
        };
        let guard = WindowGuard::default();
        assert!(guard.show_hud(&port, &CaptionView::default()).is_err());
        assert!(!guard.hud_visible());
        assert_eq!(
            port.calls(),
            ["watch", "share", "fill", "show_hud", "unwatch"]
        );
    }

    #[test]
    fn the_watcher_stays_while_either_one_is_visible() {
        let (guard, port) = (
            WindowGuard::default(),
            FakePort::new(ShareState::NotDetected),
        );
        guard.show_hud(&port, &CaptionView::default()).unwrap();
        guard.show_main(&port).unwrap();
        port.calls();
        guard.close_main(&port).unwrap();
        assert_eq!(port.calls(), ["hide_main"], "a legenda continua na tela");
        // Uma recusa da janela não desliga a vigia da legenda.
        port.share.set(ShareState::Likely);
        guard.show_main(&port).unwrap_err();
        assert_eq!(port.calls(), ["protect", "share"]);
        port.share.set(ShareState::NotDetected);
        guard.hide_hud(&port).unwrap();
        assert_eq!(port.calls(), ["hide_hud", "unwatch"]);

        guard.show_main(&port).unwrap();
        guard.show_hud(&port, &CaptionView::default()).unwrap();
        port.calls();
        guard.hide_hud(&port).unwrap();
        assert_eq!(port.calls(), ["hide_hud"], "a janela continua na tela");
        guard.show_hud(&port, &CaptionView::default()).unwrap();
        port.calls();
        guard.hide_all(&port).unwrap();
        assert!(!guard.hud_visible());
        assert_eq!(port.calls(), ["hide_all", "unwatch"]);
    }

    #[test]
    fn a_caption_that_did_not_hide_stays_counted_and_watched() {
        let (guard, port) = (
            WindowGuard::default(),
            FakePort::new(ShareState::NotDetected),
        );
        guard.show_hud(&port, &CaptionView::default()).unwrap();
        port.calls();
        port.hide_fails.set(true);
        assert!(guard.hide_hud(&port).is_err());
        assert!(guard.hide_all(&port).is_err());
        assert!(guard.hud_visible());
        assert_eq!(port.calls(), ["hide_hud", "hide_all", "hide_all"]);
    }

    /// Se esconder a janela falha e o "esconder tudo" funciona, a legenda também saiu.
    #[test]
    fn the_fallback_accounts_for_everything_it_hid() {
        let port = FakePort {
            hide_main_fails: true,
            ..FakePort::new(ShareState::NotDetected)
        };
        let guard = WindowGuard::default();
        guard.show_hud(&port, &CaptionView::default()).unwrap();
        guard.show_main(&port).unwrap();
        port.calls();
        guard.close_main(&port).unwrap();
        assert!(!guard.hud_visible());
        assert_eq!(port.calls(), ["hide_main", "hide_all", "unwatch"]);
    }
}
