//! O que o menu da barra mostra. É o único lugar onde o estado aparece: o ícone nunca muda.

use std::collections::BTreeMap;

use chrono::Local;
use kage_core_bus::CoreEvent;
use kage_core_cli::session_actor::SessionState;

use crate::error::hide_paths;
use crate::permissions::{Permission, Permissions};

const MAX_NOTICE_CHARS: usize = 140;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Toggle,
    Bookmark,
    ShowWindow,
    ToggleCaption,
    HideAll,
    RequestSpeech,
    Quit,
}

impl Action {
    pub const ALL: [Self; 7] = [
        Self::Toggle,
        Self::Bookmark,
        Self::ShowWindow,
        Self::ToggleCaption,
        Self::HideAll,
        Self::RequestSpeech,
        Self::Quit,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Toggle => "toggle",
            Self::Bookmark => "bookmark",
            Self::ShowWindow => "show-window",
            Self::ToggleCaption => "toggle-caption",
            Self::HideAll => "hide-all",
            Self::RequestSpeech => "request-speech",
            Self::Quit => "quit",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// Linha só de leitura.
    Info(String),
    Item {
        action: Action,
        text: String,
        enabled: bool,
    },
    Separator,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreView {
    /// Abrindo e recuperando gravações.
    Opening,
    Ready(SessionState),
    Failed(String),
}

/// Os itens a atualizar no lugar, sem trocar o menu: trocá-lo fecha o que estiver aberto. `None` = a
/// estrutura mudou, só trocando.
pub fn changed_items(shown: &[Entry], wanted: &[Entry]) -> Option<Vec<usize>> {
    let same_place = |pair: (&Entry, &Entry)| match pair {
        (Entry::Info(_), Entry::Info(_)) | (Entry::Separator, Entry::Separator) => true,
        (Entry::Item { action: a, .. }, Entry::Item { action: b, .. }) => a == b,
        _ => false,
    };
    if shown.len() != wanted.len() || !shown.iter().zip(wanted).all(same_place) {
        return None;
    }
    let changed = shown.iter().zip(wanted).enumerate();
    Some(
        changed
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i)
            .collect(),
    )
}

/// De onde veio um aviso; um novo da mesma origem substitui o anterior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Notice {
    Log,
    Shortcuts,
    /// A legenda não foi criada ou não pôde aparecer.
    Hud,
    /// As janelas não foram escondidas.
    Hide,
    /// Um `⌘⇧R` que não fez nada.
    IgnoredPress,
    Recovery,
    Session,
    Window,
}

pub struct MenuView {
    pub core: CoreView,
    /// `None` até a primeira consulta.
    pub permissions: Option<Permissions>,
    /// O pedido de fala está aberto, esperando resposta.
    pub asking_speech: bool,
    pub closing: bool,
    pub caption_visible: bool,
    notices: BTreeMap<Notice, String>,
}

/// O texto numa linha só, sem caminhos e com tamanho limitado.
pub fn one_line(text: &str) -> String {
    let text = hide_paths(text).replace(['\n', '\r'], " ");
    match text.char_indices().nth(MAX_NOTICE_CHARS) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text,
    }
}

impl MenuView {
    pub fn new() -> Self {
        Self {
            core: CoreView::Opening,
            permissions: None,
            asking_speech: false,
            closing: false,
            caption_visible: false,
            notices: BTreeMap::new(),
        }
    }

    pub fn notify(&mut self, kind: Notice, text: &str) {
        self.notices.insert(kind, one_line(text));
    }

    pub fn clear(&mut self, kind: Notice) {
        self.notices.remove(&kind);
    }

    /// Mostra o aviso, ou apaga o anterior se não houver.
    pub fn set_notice(&mut self, kind: Notice, text: Option<&str>) {
        match text {
            Some(text) => self.notify(kind, text),
            None => self.clear(kind),
        }
    }

    pub fn set_state(&mut self, state: SessionState) {
        if matches!(state, SessionState::Recording { .. }) {
            self.clear(Notice::IgnoredPress);
        }
        self.core = CoreView::Ready(state);
    }

    /// Um `⌘⇧R` chegou quando não dava para iniciar nem parar. Ele não fica na fila: quem apertou
    /// precisa saber que não está gravando.
    pub fn press_ignored(&mut self, opening: bool) {
        let why = if opening {
            "o app ainda estava abrindo"
        } else {
            "a gravação anterior ainda estava sendo salva"
        };
        self.notify(
            Notice::IgnoredPress,
            &format!("O último ⌘⇧R não iniciou uma gravação: {why}. Aperte de novo"),
        );
    }

    /// Traz para o menu os problemas da gravação, que não têm outro lugar para aparecer com a janela
    /// fechada. Uma sessão nova apaga os da anterior.
    pub fn on_core_event(&mut self, event: &CoreEvent) {
        match event {
            CoreEvent::SessionStarted { .. } => {
                // `IgnoredPress` fica: a sessão que começou pode já estar parando (ver `set_state`).
                self.clear(Notice::Session);
            }
            CoreEvent::SessionWarning { message, .. }
            | CoreEvent::AudioSilenceWarning { message, .. } => {
                self.notify(Notice::Session, message);
            }
            CoreEvent::AudioAnalysisDisabled { .. } => self.notify(
                Notice::Session,
                "A transcrição parou; o áudio continua gravando",
            ),
            CoreEvent::SessionFailed { reason, .. } => {
                self.notify(Notice::Session, &format!("A gravação falhou: {reason}"));
            }
            _ => {}
        }
    }

    pub fn entries(&self) -> Vec<Entry> {
        let mut entries = vec![Entry::Info(self.status())];
        let (toggle, can_toggle) = match &self.core {
            CoreView::Ready(SessionState::Idle) => ("Iniciar gravação", true),
            CoreView::Ready(SessionState::Starting { .. } | SessionState::Recording { .. }) => {
                ("Parar gravação", true)
            }
            CoreView::Ready(SessionState::Stopping { .. }) => ("Parar gravação", false),
            CoreView::Opening | CoreView::Failed(_) => ("Iniciar gravação", false),
        };
        let recording = matches!(self.core, CoreView::Ready(SessionState::Recording { .. }));
        let open = !self.closing;
        // O atalho vai no texto: como acelerador do menu, com ele aberto, a tecla poderia agir duas
        // vezes (pelo menu e pelo atalho global) e parar o que acabou de iniciar.
        for (action, text, enabled) in [
            (Action::Toggle, format!("{toggle}  ⌘⇧R"), can_toggle && open),
            (
                Action::Bookmark,
                "Marcar este instante  ⌘⇧M".into(),
                recording && open,
            ),
        ] {
            entries.push(Entry::Item {
                action,
                text,
                enabled,
            });
        }
        entries.push(Entry::Separator);
        entries.push(item(Action::ShowWindow, "Abrir janela", open));
        let caption = if self.caption_visible {
            "Esconder legenda"
        } else {
            "Mostrar legenda"
        };
        entries.push(item(Action::ToggleCaption, caption, open));
        entries.push(item(Action::HideAll, "Esconder tudo  ⌘⇧H", true));

        let alerts = self.alerts();
        if !alerts.is_empty() {
            entries.push(Entry::Separator);
            entries.extend(alerts);
        }
        entries.push(Entry::Separator);
        entries.push(item(Action::Quit, "Sair do KageKoe", open));
        entries
    }

    fn status(&self) -> String {
        if self.closing {
            return "Encerrando: salvando a gravação…".into();
        }
        match &self.core {
            CoreView::Opening => "Abrindo e recuperando gravações…".into(),
            CoreView::Failed(reason) => format!("Não dá para gravar: {reason}"),
            CoreView::Ready(SessionState::Idle) => "Pronto".into(),
            CoreView::Ready(SessionState::Starting { .. }) => "Iniciando a gravação…".into(),
            CoreView::Ready(SessionState::Recording {
                started_at,
                transcribing,
                ..
            }) => {
                let since = started_at.with_timezone(&Local).format("%H:%M");
                let audio_only = if *transcribing { "" } else { " (só áudio)" };
                format!("Gravando desde {since}{audio_only}")
            }
            CoreView::Ready(SessionState::Stopping { .. }) => "Salvando a gravação…".into(),
        }
    }

    fn alerts(&self) -> Vec<Entry> {
        let mut alerts: Vec<Entry> = self
            .notices
            .values()
            .map(|text| Entry::Info(format!("⚠ {text}")))
            .collect();
        let Some(permissions) = self.permissions else {
            return alerts;
        };
        match permissions.microphone {
            Permission::NotDetermined => alerts.push(Entry::Info(
                "O microfone será pedido na primeira gravação".into(),
            )),
            Permission::Denied | Permission::Restricted => alerts.push(Entry::Info(
                "⚠ Sem microfone: libere em Ajustes › Privacidade e Segurança".into(),
            )),
            Permission::Authorized | Permission::NotQueryable => {}
        }
        match permissions.speech_recognition {
            Permission::NotDetermined => alerts.push(item(
                Action::RequestSpeech,
                "Permitir reconhecimento de fala…",
                !self.asking_speech && !self.closing,
            )),
            Permission::Denied | Permission::Restricted => alerts.push(Entry::Info(
                "⚠ Sem transcrição: libere o Reconhecimento de Fala em Ajustes › Privacidade e \
                 Segurança"
                    .into(),
            )),
            Permission::Authorized | Permission::NotQueryable => {}
        }
        alerts
    }
}

fn item(action: Action, text: &str, enabled: bool) -> Entry {
    Entry::Item {
        action,
        text: text.into(),
        enabled,
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use kage_core_bus::{AudioChannelSource, CaptureMode, SessionMetadata};
    use uuid::Uuid;

    use super::*;

    fn view(core: CoreView) -> MenuView {
        MenuView {
            core,
            ..MenuView::new()
        }
    }

    fn recording(transcribing: bool) -> CoreView {
        CoreView::Ready(SessionState::Recording {
            session_id: Uuid::nil(),
            started_at: Utc::now(),
            transcribing,
        })
    }

    fn enabled(view: &MenuView, wanted: Action) -> Option<bool> {
        view.entries().into_iter().find_map(|entry| match entry {
            Entry::Item {
                action, enabled, ..
            } if action == wanted => Some(enabled),
            _ => None,
        })
    }

    fn text(view: &MenuView) -> String {
        view.entries()
            .into_iter()
            .map(|entry| match entry {
                Entry::Info(text) | Entry::Item { text, .. } => text + "\n",
                Entry::Separator => "\n".into(),
            })
            .collect()
    }

    fn permissions(microphone: Permission, speech_recognition: Permission) -> Permissions {
        Permissions {
            microphone,
            speech_recognition,
            system_audio: Permission::NotQueryable,
        }
    }

    #[test]
    fn every_action_is_found_by_its_id() {
        for action in Action::ALL {
            assert_eq!(Action::from_id(action.id()), Some(action));
        }
        assert_eq!(Action::from_id("outro"), None);
    }

    #[test]
    fn the_menu_follows_the_session() {
        let id = Uuid::nil();
        for (core, status, toggle, bookmark) in [
            (CoreView::Opening, "recuperando", false, false),
            (CoreView::Failed("disco".into()), "disco", false, false),
            (CoreView::Ready(SessionState::Idle), "Iniciar", true, false),
            (
                CoreView::Ready(SessionState::Starting { session_id: id }),
                "Parar",
                true,
                false,
            ),
            (recording(true), "Gravando desde", true, true),
            (recording(false), "(só áudio)", true, true),
            (
                CoreView::Ready(SessionState::Stopping { session_id: id }),
                "Salvando",
                false,
                false,
            ),
        ] {
            let view = view(core);
            assert!(text(&view).contains(status), "{}", text(&view));
            assert_eq!(enabled(&view, Action::Toggle), Some(toggle), "{status}");
            assert_eq!(enabled(&view, Action::Bookmark), Some(bookmark), "{status}");
            assert_eq!(enabled(&view, Action::HideAll), Some(true));
            assert_eq!(enabled(&view, Action::Quit), Some(true));
        }
    }

    #[test]
    fn the_caption_item_says_what_it_will_do_and_changes_in_place() {
        let mut view = view(recording(true));
        let hidden = view.entries();
        assert!(text(&view).contains("Mostrar legenda"));
        assert_eq!(enabled(&view, Action::ToggleCaption), Some(true));
        view.caption_visible = true;
        assert!(text(&view).contains("Esconder legenda"));
        let changed = changed_items(&hidden, &view.entries()).expect("trocaria o menu");
        assert_eq!(changed.len(), 1);
        view.closing = true;
        assert_eq!(enabled(&view, Action::ToggleCaption), Some(false));
    }

    #[test]
    fn closing_only_leaves_hiding_available() {
        let mut view = view(recording(true));
        view.closing = true;
        assert!(text(&view).contains("Encerrando"));
        for action in [Action::Toggle, Action::Bookmark, Action::Quit] {
            assert_eq!(enabled(&view, action), Some(false));
        }
        assert_eq!(enabled(&view, Action::HideAll), Some(true));
    }

    #[test]
    fn missing_permissions_show_up_and_granted_ones_do_not() {
        let mut view = view(CoreView::Ready(SessionState::Idle));
        view.permissions = Some(permissions(
            Permission::NotDetermined,
            Permission::NotDetermined,
        ));
        assert!(text(&view).contains("microfone será pedido"));
        assert_eq!(enabled(&view, Action::RequestSpeech), Some(true));
        view.asking_speech = true;
        assert_eq!(enabled(&view, Action::RequestSpeech), Some(false));

        view.permissions = Some(permissions(Permission::Denied, Permission::Denied));
        assert!(text(&view).contains("Sem microfone"));
        assert!(text(&view).contains("Sem transcrição"));
        assert_eq!(enabled(&view, Action::RequestSpeech), None);

        view.permissions = Some(permissions(Permission::Authorized, Permission::Authorized));
        assert!(!text(&view).contains('⚠'));
    }

    #[test]
    fn session_problems_reach_the_menu_until_the_next_session() {
        let session_id = Uuid::nil();
        let mut view = view(CoreView::Ready(SessionState::Idle));
        view.on_core_event(&CoreEvent::SessionFailed {
            session_id,
            reason: "disco cheio em /Users/ana/Meetings/x/audio.wav.part".into(),
        });
        let shown = text(&view);
        assert!(shown.contains("disco cheio"), "{shown}");
        assert!(!shown.contains("/Users"), "{shown}");

        view.on_core_event(&CoreEvent::AudioSilenceWarning {
            session_id,
            channel: AudioChannelSource::SystemAudio,
            message: "x".repeat(500),
        });
        assert!(text(&view).contains(&format!("{}…", "x".repeat(MAX_NOTICE_CHARS))));

        view.on_core_event(&CoreEvent::SessionStarted {
            session_id,
            mode: CaptureMode::MicOnly,
            started_at: Utc::now(),
            metadata: SessionMetadata::default(),
        });
        assert!(!text(&view).contains('⚠'));
    }

    #[test]
    fn an_ignored_press_is_reported_until_a_recording_starts() {
        for (opening, why) in [(true, "abrindo"), (false, "sendo salva")] {
            let mut view = view(CoreView::Opening);
            view.press_ignored(opening);
            assert!(text(&view).contains("não iniciou uma gravação"));
            assert!(text(&view).contains(why), "{}", text(&view));
            for state in [
                SessionState::Idle,
                SessionState::Starting {
                    session_id: Uuid::nil(),
                },
            ] {
                view.set_state(state);
                assert!(text(&view).contains("não iniciou"));
            }
            // Só o evento não basta: a sessão pode ter começado já com a parada pedida.
            view.on_core_event(&CoreEvent::SessionStarted {
                session_id: Uuid::nil(),
                mode: CaptureMode::MicOnly,
                started_at: Utc::now(),
                metadata: SessionMetadata::default(),
            });
            assert!(text(&view).contains("não iniciou"));
            let CoreView::Ready(state) = recording(true) else {
                unreachable!()
            };
            view.set_state(state);
            assert!(!text(&view).contains("não iniciou"));
        }
    }

    #[test]
    fn state_changes_update_the_open_menu_in_place() {
        let id = Uuid::nil();
        let mut view = view(CoreView::Opening);
        let mut shown = view.entries();
        let CoreView::Ready(recording) = recording(true) else {
            unreachable!()
        };
        for state in [
            SessionState::Idle,
            SessionState::Starting { session_id: id },
            recording,
            SessionState::Stopping { session_id: id },
            SessionState::Idle,
        ] {
            view.set_state(state);
            let wanted = view.entries();
            let changed = changed_items(&shown, &wanted).expect("trocaria o menu");
            assert!(changed.contains(&0), "a linha de estado");
            for i in changed {
                shown[i] = wanted[i].clone();
            }
            assert_eq!(shown, wanted);
        }
        view.closing = true;
        assert!(changed_items(&shown, &view.entries()).is_some());

        // Um aviso novo muda a estrutura; trocar o texto dele, não.
        view.closing = false;
        view.notify(Notice::Session, "um");
        let with_notice = view.entries();
        assert_eq!(changed_items(&shown, &with_notice), None);
        view.notify(Notice::Session, "dois");
        assert_eq!(
            changed_items(&with_notice, &view.entries()).map(|c| c.len()),
            Some(1)
        );
        assert_eq!(changed_items(&shown, &shown), Some(vec![]));
        let mut swapped = shown.clone();
        swapped.swap(1, 2);
        assert_eq!(changed_items(&shown, &swapped), None);
    }

    #[test]
    fn transcripts_never_reach_the_menu() {
        let mut view = view(recording(true));
        let before = view.entries();
        view.on_core_event(&CoreEvent::TranscriptPartial {
            session_id: Uuid::nil(),
            channel: AudioChannelSource::LocalMic,
            text: "segredo".into(),
        });
        assert_eq!(view.entries(), before);
    }

    #[test]
    fn notices_from_different_places_live_together() {
        let mut view = view(CoreView::Ready(SessionState::Idle));
        view.notify(Notice::Shortcuts, "⌘⇧R ocupado");
        view.notify(Notice::Recovery, "2 gravações");
        assert!(text(&view).contains("ocupado") && text(&view).contains("2 gravações"));
        view.set_notice(Notice::Recovery, Some("3 gravações"));
        assert!(text(&view).contains("3 gravações"));
        view.set_notice(Notice::Recovery, None);
        assert!(text(&view).contains("ocupado") && !text(&view).contains("gravações\n"));
    }
}
