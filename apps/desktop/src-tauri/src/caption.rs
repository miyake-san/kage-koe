//! A legenda ao vivo: que texto o HUD mostra, a partir dos eventos do Core e do tempo.
//!
//! [`Caption`] é a regra, sem relógio próprio, Tauri nem AppKit. [`CaptionFeed`] a compartilha entre
//! quem recebe os eventos e quem desenha.
//!
//! O texto da conversa só vive aqui e no painel. Os tipos que o guardam não têm `Debug` fora dos
//! testes, para não irem parar num log.

use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kage_core_bus::{AudioChannelSource, CoreEvent, SessionId};
use kage_core_cli::session_actor::SessionState;
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::menu::one_line;

/// Quanto a fala fica na tela depois da última frase final do canal, se ninguém continuar falando.
const FINAL_HOLD: Duration = Duration::from_secs(8);
/// Quanto um aviso fica na tela. O texto completo continua no menu.
const NOTICE_HOLD: Duration = Duration::from_secs(12);
/// Intervalo mínimo entre dois desenhos.
const DRAW_INTERVAL: Duration = Duration::from_millis(100);
/// Uma frase maior que isto perde o começo, que já não caberia nas duas linhas.
const MAX_CHARS: usize = 600;
/// O começo sai em pedaços deste tamanho: cortar a cada palavra refaria todas as quebras de linha.
const CUT_CHARS: usize = 200;

/// O que o painel mostra. Texto vazio = nada naquele lugar.
#[derive(Clone, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct CaptionView {
    pub you: LaneView,
    pub meeting: LaneView,
    /// No lugar das falas, quando não há nenhuma.
    pub status: &'static str,
    pub notice: String,
}

#[derive(Clone, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct LaneView {
    /// Frases prontas, uma por linha.
    pub settled: String,
    /// A frase em andamento, com reticências no fim.
    pub partial: String,
}

/// A fala de um canal. As frases só entram embaixo e somem todas juntas: o que se está lendo sobe,
/// mas não muda de quebra nem volta.
struct Lane {
    /// As duas últimas: cada uma ocupa ao menos uma das duas linhas.
    finals: Vec<String>,
    partial: String,
    /// Quando as frases prontas somem, se não houver outra em andamento.
    clears_at: Instant,
    /// Desde quando o Core avisa que o canal só entrega zeros.
    silent_since: Option<Instant>,
}

impl Lane {
    fn new(now: Instant) -> Self {
        Self {
            finals: Vec::new(),
            partial: String::new(),
            clears_at: now,
            silent_since: None,
        }
    }

    /// Vazio = a fala em andamento deu em nada (uma tosse). As frases prontas seguem no prazo delas.
    fn set_partial(&mut self, text: String) {
        if !text.is_empty() {
            self.silent_since = None;
        }
        self.partial = text;
    }

    fn add_final(&mut self, text: String, now: Instant) {
        self.partial.clear();
        if text.is_empty() {
            return;
        }
        self.silent_since = None;
        if self.finals.len() == 2 {
            self.finals.remove(0);
        }
        self.finals.push(text);
        self.clears_at = now + FINAL_HOLD;
    }

    fn expired(&self, now: Instant) -> bool {
        self.partial.is_empty() && now >= self.clears_at
    }

    fn view(&self, now: Instant) -> LaneView {
        if self.expired(now) {
            return LaneView::default();
        }
        LaneView {
            settled: self.finals.join("\n"),
            partial: match self.partial.trim_end_matches(['.', '…', ' ']) {
                "" => String::new(),
                text => format!("{text}…"),
            },
        }
    }
}

/// A regra da legenda.
///
/// A sessão vem de dois lugares sem ordem entre si: os eventos, que podem se perder, e o estado do
/// ator, que não se perde mas pode chegar atrasado. Por isso o último estado fica guardado, e a
/// última sessão encerrada também: um estado velho não a traz de volta.
pub struct Caption {
    session: Option<SessionId>,
    ended: Option<SessionId>,
    state: SessionState,
    /// A análise morreu no meio da sessão: não há mais transcrição.
    analysis_off: bool,
    you: Lane,
    meeting: Lane,
    notice: Option<(String, Instant)>,
}

impl Caption {
    pub fn new(now: Instant) -> Self {
        Self {
            session: None,
            ended: None,
            state: SessionState::Idle,
            analysis_off: false,
            you: Lane::new(now),
            meeting: Lane::new(now),
            notice: None,
        }
    }

    /// `true` se a legenda pode ter mudado.
    pub fn on_event(&mut self, event: &CoreEvent, now: Instant) -> bool {
        let forgot = self.forget_expired(now);
        match event {
            CoreEvent::SessionStarted { session_id, .. } => {
                if self.ended != Some(*session_id) && self.session != Some(*session_id) {
                    self.reset(Some(*session_id), now);
                }
            }
            CoreEvent::SessionCompleted { session_id, .. } => self.end(*session_id, now),
            CoreEvent::SessionFailed { session_id, reason } => {
                // O estado pode já ter voltado a `Idle`: sem outra sessão, o aviso ainda é desta.
                let mine = self.session.is_none() || self.session == Some(*session_id);
                self.end(*session_id, now);
                if mine {
                    self.notify(&format!("A gravação falhou: {reason}"), now);
                }
            }
            CoreEvent::TranscriptPartial {
                session_id,
                channel,
                text,
            } if self.session == Some(*session_id) => {
                self.lane(*channel).set_partial(clean(text));
            }
            CoreEvent::TranscriptSegmentReady { segment }
                if self.session == Some(segment.session_id) =>
            {
                self.lane(segment.channel)
                    .add_final(clean(&segment.text), now);
            }
            CoreEvent::AudioSilenceWarning {
                session_id,
                channel,
                ..
            } if self.session == Some(*session_id) => {
                self.lane(*channel).silent_since = Some(now);
            }
            CoreEvent::SessionWarning {
                session_id,
                message,
            } if self.session == Some(*session_id) => self.notify(message, now),
            CoreEvent::AudioAnalysisDisabled { session_id, .. }
                if self.session == Some(*session_id) =>
            {
                self.analysis_off = true;
                self.notify("A transcrição parou; o áudio continua gravando", now);
            }
            _ => return forgot,
        }
        true
    }

    pub fn on_state(&mut self, state: SessionState, now: Instant) {
        self.state = state;
        self.follow_state(now);
    }

    /// Eventos se perderam. O fim de uma frase pode estar entre eles: a que estava em andamento sai,
    /// e o próximo parcial a traz de volta se ela continuar.
    pub fn on_lost(&mut self, now: Instant) {
        self.you.partial.clear();
        self.meeting.partial.clear();
        self.follow_state(now);
    }

    pub fn view(&self, now: Instant) -> CaptionView {
        let (you, meeting) = (self.you.view(now), self.meeting.view(now));
        let quiet = you == LaneView::default() && meeting == LaneView::default();
        CaptionView {
            status: if quiet { self.status() } else { "" },
            notice: self.notice_text(now),
            you,
            meeting,
        }
    }

    /// O primeiro instante depois de `drawn_at` em que algo some sozinho. Pode já ter passado: é o que
    /// o desenho feito em `drawn_at` ainda mostra.
    pub fn next_change(&self, drawn_at: Instant) -> Option<Instant> {
        let lanes = [&self.you, &self.meeting];
        let finals = lanes
            .iter()
            .filter(|lane| lane.partial.is_empty() && !lane.finals.is_empty())
            .map(|lane| lane.clears_at);
        let silences = lanes
            .iter()
            .filter(|_| self.audio_only())
            .filter_map(|lane| Some(lane.silent_since? + NOTICE_HOLD));
        finals
            .chain(silences)
            .chain(self.notice.as_ref().map(|(_, until)| *until))
            .filter(|at| *at > drawn_at)
            .min()
    }

    fn lane(&mut self, channel: AudioChannelSource) -> &mut Lane {
        match channel {
            AudioChannelSource::LocalMic => &mut self.you,
            AudioChannelSource::SystemAudio | AudioChannelSource::Mixed => &mut self.meeting,
        }
    }

    fn notify(&mut self, text: &str, now: Instant) {
        // Limpo depois de esconder os caminhos, que terminam numa quebra de linha.
        self.notice = Some((plain(&one_line(text)), now + NOTICE_HOLD));
    }

    /// Apaga tudo o que era da sessão anterior.
    fn reset(&mut self, session: Option<SessionId>, now: Instant) {
        self.session = session;
        self.analysis_off = false;
        self.you = Lane::new(now);
        self.meeting = Lane::new(now);
        self.notice = None;
    }

    fn end(&mut self, session_id: SessionId, now: Instant) {
        self.ended = Some(session_id);
        if self.session == Some(session_id) {
            self.reset(None, now);
        }
    }

    fn follow_state(&mut self, now: Instant) {
        let current = state_session(&self.state);
        if current != self.session && (current.is_none() || current != self.ended) {
            self.reset(current, now);
        }
    }

    /// `true` se esqueceu algo, que ainda pode estar na tela.
    fn forget_expired(&mut self, now: Instant) -> bool {
        let mut forgot = false;
        for lane in [&mut self.you, &mut self.meeting] {
            if lane.expired(now) && !lane.finals.is_empty() {
                lane.finals.clear();
                forgot = true;
            }
        }
        forgot
    }

    fn audio_only(&self) -> bool {
        self.analysis_off
            || matches!(&self.state, SessionState::Recording { session_id, transcribing: false, .. }
                if self.session == Some(*session_id))
    }

    fn status(&self) -> &'static str {
        let Some(session) = self.session else {
            return "A legenda aparece aqui quando houver uma gravação";
        };
        match &self.state {
            state if state_session(state) != Some(session) => "Iniciando a gravação…",
            SessionState::Stopping { .. } => "Salvando a gravação…",
            _ if self.audio_only() => "Gravando só o áudio, sem transcrição",
            SessionState::Recording { .. } => "Ouvindo…",
            SessionState::Idle | SessionState::Starting { .. } => "Iniciando a gravação…",
        }
    }

    fn notice_text(&self, now: Instant) -> String {
        if let Some((text, until)) = &self.notice {
            if now < *until {
                return text.clone();
            }
        }
        // Sem transcrição, nenhuma fala viria apagar o aviso: ele sai com o tempo.
        let silent = |lane: &Lane| {
            lane.silent_since
                .is_some_and(|since| !self.audio_only() || now < since + NOTICE_HOLD)
        };
        match (silent(&self.you), silent(&self.meeting)) {
            (false, false) => "",
            (true, false) => "Nenhum som do microfone; a gravação continua",
            (false, true) => "Nenhum som da reunião; a gravação continua",
            (true, true) => "Nenhum som do microfone nem da reunião; a gravação continua",
        }
        .into()
    }
}

fn state_session(state: &SessionState) -> Option<SessionId> {
    match state {
        SessionState::Idle => None,
        SessionState::Starting { session_id }
        | SessionState::Recording { session_id, .. }
        | SessionState::Stopping { session_id } => Some(*session_id),
    }
}

/// Uma linha só, sem caracteres de controle nem marcas que invertem a direção do texto à força.
fn plain(text: &str) -> String {
    let forced_direction = |c: char| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let mut line = String::new();
    for c in text.chars().filter(|c| !forced_direction(*c)) {
        if !c.is_whitespace() && !c.is_control() {
            line.push(c);
        } else if !line.is_empty() && !line.ends_with(' ') {
            line.push(' ');
        }
    }
    line.truncate(line.trim_end().len());
    line
}

/// O texto de uma fala: [`plain`], e só o fim se for grande demais.
fn clean(text: &str) -> String {
    let line = plain(text);
    let extra = line.chars().count().saturating_sub(MAX_CHARS);
    let cut = extra.div_ceil(CUT_CHARS) * CUT_CHARS;
    match line.char_indices().nth(cut) {
        Some((start, _)) if cut > 0 => line[start..].trim_start().to_string(),
        _ => line,
    }
}

/// A legenda, entre quem recebe os eventos e quem desenha. Receber um evento só muda a memória:
/// nunca espera um desenho.
pub struct CaptionFeed {
    caption: Mutex<Caption>,
    changed: Notify,
}

impl CaptionFeed {
    pub fn new() -> Self {
        Self {
            caption: Mutex::new(Caption::new(Instant::now())),
            changed: Notify::new(),
        }
    }

    pub fn on_event(&self, event: &CoreEvent) {
        if self.lock().on_event(event, Instant::now()) {
            self.wake();
        }
    }

    pub fn on_state(&self, state: SessionState) {
        self.lock().on_state(state, Instant::now());
        self.wake();
    }

    pub fn on_lost(&self) {
        self.lock().on_lost(Instant::now());
        self.wake();
    }

    /// Há o que desenhar: o conteúdo mudou ou o painel acabou de aparecer.
    pub fn wake(&self) {
        self.changed.notify_one();
    }

    pub fn view(&self) -> CaptionView {
        self.lock().view(Instant::now())
    }

    /// Chama `draw` quando a legenda muda, com o painel visível, e espera cada desenho terminar: há
    /// no máximo um na fila da thread principal, e as mudanças no meio se juntam no seguinte.
    pub async fn keep_drawn<F: Future<Output = ()>>(
        &self,
        visible: impl Fn() -> bool,
        mut draw: impl FnMut() -> F,
    ) {
        // Tomado antes de desenhar: o que vence durante o desenho ou a pausa redesenha em seguida. Não
        // vira laço ocupado, porque cada desenho avança este instante além do que já venceu.
        let mut drawn_at = Instant::now();
        loop {
            let next = match visible() {
                true => self.lock().next_change(drawn_at),
                false => None,
            };
            let changed = self.changed.notified();
            match next {
                Some(at) => drop(tokio::time::timeout_at(at, changed).await),
                None => changed.await,
            }
            if visible() {
                drawn_at = Instant::now();
                draw().await;
                tokio::time::sleep(DRAW_INTERVAL).await;
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Caption> {
        self.caption.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use chrono::Utc;
    use kage_core_bus::{CaptureMode, SessionMetadata, TranscriptSegment};
    use uuid::Uuid;

    use super::*;

    const MIC: AudioChannelSource = AudioChannelSource::LocalMic;
    const SYSTEM: AudioChannelSource = AudioChannelSource::SystemAudio;

    fn started(session_id: SessionId) -> CoreEvent {
        CoreEvent::SessionStarted {
            session_id,
            mode: CaptureMode::MeetingDualTrack,
            started_at: Utc::now(),
            metadata: SessionMetadata::default(),
        }
    }

    fn completed(session_id: SessionId) -> CoreEvent {
        CoreEvent::SessionCompleted {
            session_id,
            completed_at: Utc::now(),
            session_dir: Default::default(),
            audio_path: Default::default(),
            transcript_txt_path: Default::default(),
            transcript_json_path: Default::default(),
        }
    }

    fn failed(session_id: SessionId, reason: &str) -> CoreEvent {
        CoreEvent::SessionFailed {
            session_id,
            reason: reason.into(),
        }
    }

    fn partial(session_id: SessionId, channel: AudioChannelSource, text: &str) -> CoreEvent {
        CoreEvent::TranscriptPartial {
            session_id,
            channel,
            text: text.into(),
        }
    }

    fn phrase(session_id: SessionId, channel: AudioChannelSource, text: &str) -> CoreEvent {
        CoreEvent::TranscriptSegmentReady {
            segment: TranscriptSegment {
                session_id,
                start_ms: 0,
                end_ms: 1,
                channel,
                speaker_id: None,
                text: text.into(),
                is_final: true,
                provider: "teste".into(),
                confidence: None,
                language: None,
            },
        }
    }

    fn silence(session_id: SessionId, channel: AudioChannelSource) -> CoreEvent {
        CoreEvent::AudioSilenceWarning {
            session_id,
            channel,
            message: "texto longo do Core".into(),
        }
    }

    fn warning(session_id: SessionId, message: &str) -> CoreEvent {
        CoreEvent::SessionWarning {
            session_id,
            message: message.into(),
        }
    }

    fn recording(session_id: SessionId, transcribing: bool) -> SessionState {
        SessionState::Recording {
            session_id,
            started_at: Utc::now(),
            transcribing,
        }
    }

    /// Uma legenda com uma sessão gravando, e o relógio na mão do teste.
    struct Fixture {
        caption: Caption,
        id: SessionId,
        now: Instant,
    }

    impl Fixture {
        fn new(transcribing: bool) -> Self {
            let (now, id) = (Instant::now(), Uuid::new_v4());
            let mut caption = Caption::new(now);
            caption.on_event(&started(id), now);
            caption.on_state(recording(id, transcribing), now);
            Self { caption, id, now }
        }

        fn send(&mut self, event: CoreEvent) {
            self.caption.on_event(&event, self.now);
        }

        fn partial(&mut self, channel: AudioChannelSource, text: &str) {
            self.send(partial(self.id, channel, text));
        }

        fn phrase(&mut self, channel: AudioChannelSource, text: &str) {
            self.send(phrase(self.id, channel, text));
        }

        fn state(&mut self, state: SessionState) {
            self.caption.on_state(state, self.now);
        }

        fn view(&self) -> CaptionView {
            self.caption.view(self.now)
        }
    }

    fn lane(settled: &str, partial: &str) -> LaneView {
        LaneView {
            settled: settled.into(),
            partial: partial.into(),
        }
    }

    #[test]
    fn each_channel_shows_its_newest_partial_and_the_final_replaces_it() {
        let mut fx = Fixture::new(true);
        assert_eq!(fx.view().status, "Ouvindo…");
        fx.partial(MIC, "bom");
        fx.partial(MIC, "bom dia.");
        fx.partial(SYSTEM, "olá");
        assert_eq!(fx.view().you, lane("", "bom dia…"));
        assert_eq!(fx.view().meeting, lane("", "olá…"));
        assert_eq!(fx.view().status, "");

        fx.phrase(MIC, "Bom dia a todos.");
        assert_eq!(fx.view().you, lane("Bom dia a todos.", ""));
        assert_eq!(fx.view().meeting, lane("", "olá…"), "o outro canal");
    }

    #[test]
    fn a_final_stays_long_enough_to_read_and_then_leaves() {
        let mut fx = Fixture::new(true);
        fx.phrase(MIC, "Fechado.");
        let gone = fx.now + FINAL_HOLD;
        assert_eq!(fx.caption.next_change(fx.now), Some(gone));
        fx.now = gone - Duration::from_millis(1);
        assert_eq!(fx.view().you.settled, "Fechado.");
        fx.now = gone;
        assert_eq!(fx.view().you, LaneView::default());
        assert_eq!(fx.view().status, "Ouvindo…");
        assert_eq!(fx.caption.next_change(fx.now), None);

        // Uma fala nova não traz a antiga de volta.
        fx.partial(MIC, "e");
        assert_eq!(fx.view().you, lane("", "e…"));
    }

    #[test]
    fn the_next_phrase_goes_below_the_previous_ones() {
        let mut fx = Fixture::new(true);
        fx.phrase(MIC, "Um.");
        fx.now += Duration::from_secs(1);
        fx.partial(MIC, "do");
        assert_eq!(fx.view().you, lane("Um.", "do…"));
        // Com a fala em andamento, nada some no meio da leitura.
        fx.now += FINAL_HOLD;
        assert_eq!(fx.view().you, lane("Um.", "do…"));
        fx.phrase(MIC, "Dois.");
        fx.phrase(MIC, "Três.");
        assert_eq!(fx.view().you, lane("Dois.\nTrês.", ""));
    }

    #[test]
    fn an_empty_partial_clears_only_the_unfinished_phrase_of_its_channel() {
        let mut fx = Fixture::new(true);
        fx.partial(MIC, "hum");
        fx.partial(SYSTEM, "olá");
        fx.partial(MIC, "");
        assert_eq!(fx.view().you, LaneView::default());
        assert_eq!(fx.view().meeting, lane("", "olá…"));

        // Uma tosse depois da frase: ela fica até o prazo dela.
        fx.phrase(MIC, "Fechado.");
        let gone = fx.now + FINAL_HOLD;
        fx.now += Duration::from_secs(1);
        fx.partial(MIC, "a");
        fx.partial(MIC, "");
        assert_eq!(fx.view().you, lane("Fechado.", ""));
        assert_eq!(fx.caption.next_change(fx.now), Some(gone));
        fx.now = gone;
        assert_eq!(fx.view().you, LaneView::default());
    }

    #[test]
    fn only_the_current_session_gets_on_screen() {
        let mut fx = Fixture::new(true);
        let other = Uuid::new_v4();
        fx.send(partial(other, MIC, "de outra"));
        fx.send(phrase(other, MIC, "de outra"));
        fx.send(warning(other, "de outra"));
        fx.send(silence(other, MIC));
        fx.send(completed(other));
        assert_eq!(fx.view().you, LaneView::default());
        assert_eq!(fx.view().notice, "");
        assert_eq!(fx.view().status, "Ouvindo…");

        // A sessão seguinte apaga a anterior, mesmo sem o fim dela.
        fx.phrase(MIC, "segredo");
        fx.send(warning(fx.id, "aviso"));
        fx.send(started(Uuid::new_v4()));
        assert_eq!(fx.view().you, LaneView::default());
        assert_eq!(fx.view().notice, "");
        fx.phrase(MIC, "atrasado");
        assert_eq!(fx.view().you, LaneView::default());
    }

    #[test]
    fn the_end_of_the_session_erases_the_text_from_memory() {
        for by_event in [true, false] {
            let mut fx = Fixture::new(true);
            fx.phrase(MIC, "segredo");
            fx.partial(SYSTEM, "outro");
            fx.send(warning(fx.id, "aviso"));
            if by_event {
                fx.send(completed(fx.id));
            } else {
                fx.state(SessionState::Idle);
            }
            for lane in [&fx.caption.you, &fx.caption.meeting] {
                assert!(lane.finals.is_empty() && lane.partial.is_empty());
            }
            assert!(fx.caption.notice.is_none());
            assert!(fx.view().status.contains("quando houver"));
        }
    }

    #[test]
    fn a_late_state_does_not_bring_an_ended_session_back() {
        let mut fx = Fixture::new(true);
        let (first, second) = (fx.id, Uuid::new_v4());
        fx.send(completed(first));
        fx.state(SessionState::Stopping { session_id: first });
        assert!(fx.view().status.contains("quando houver"));

        // O estado da nova chega antes dos últimos eventos da anterior, inclusive o início dela.
        fx.state(recording(second, true));
        fx.send(started(first));
        fx.send(phrase(first, MIC, "velho"));
        fx.send(completed(first));
        fx.send(started(second));
        fx.send(phrase(second, MIC, "novo"));
        assert_eq!(fx.view().you, lane("novo", ""));

        // Um `Idle` atrasado apaga, e o estado seguinte corrige.
        fx.state(SessionState::Idle);
        fx.state(recording(second, true));
        assert_eq!(fx.view().status, "Ouvindo…");
    }

    #[test]
    fn warnings_have_their_own_short_line_and_expire() {
        let mut fx = Fixture::new(true);
        fx.partial(MIC, "falando");
        let long = "x".repeat(500);
        fx.send(warning(
            fx.id,
            &format!("falhou em /Users/ana/Meetings/a.wav:\n{long}"),
        ));
        let view = fx.view();
        assert_eq!(view.you, lane("", "falando…"));
        assert!(view.notice.starts_with("falhou em <caminho>: xxx"));
        assert!(view.notice.chars().count() < 150, "{}", view.notice);
        fx.send(warning(
            fx.id,
            "mic\u{202E}\u{7}\tcaiu\u{2066} em /Users/ana/x\nde novo",
        ));
        assert_eq!(fx.view().notice, "mic caiu em <caminho> de novo");

        let gone = fx.now + NOTICE_HOLD;
        assert_eq!(fx.caption.next_change(fx.now), Some(gone));
        fx.now = gone;
        assert_eq!(fx.view().notice, "");
        assert_eq!(fx.view().you, lane("", "falando…"));
    }

    #[test]
    fn the_silence_warning_leaves_when_that_channel_speaks() {
        for speak in [partial, phrase] {
            let mut fx = Fixture::new(true);
            fx.send(silence(fx.id, SYSTEM));
            assert!(fx.view().notice.contains("da reunião"));
            fx.send(silence(fx.id, MIC));
            assert!(fx.view().notice.contains("microfone nem da reunião"));
            fx.now += NOTICE_HOLD * 10;
            fx.send(speak(fx.id, SYSTEM, "voltei"));
            assert!(fx.view().notice.contains("do microfone;"));
            // Um aviso passageiro não apaga o de silêncio.
            fx.send(warning(fx.id, "passageiro"));
            assert_eq!(fx.view().notice, "passageiro");
            fx.now += NOTICE_HOLD;
            assert!(fx.view().notice.contains("do microfone;"));
            fx.send(speak(fx.id, MIC, "eu também"));
            assert_eq!(fx.view().notice, "");
        }
    }

    #[test]
    fn an_audio_only_session_says_so() {
        let mut fx = Fixture::new(false);
        assert!(fx.view().status.contains("só o áudio"));
        // Sem falas para apagá-lo, o aviso de silêncio sai sozinho.
        fx.send(silence(fx.id, MIC));
        assert!(!fx.view().notice.is_empty());
        let gone = fx.now + NOTICE_HOLD;
        assert_eq!(fx.caption.next_change(fx.now), Some(gone));
        fx.now = gone;
        assert_eq!(fx.view().notice, "");

        let mut fx = Fixture::new(true);
        fx.phrase(MIC, "última frase");
        fx.send(CoreEvent::AudioAnalysisDisabled {
            session_id: fx.id,
            reason: "pânico em /x/y".into(),
        });
        assert!(fx.view().notice.contains("A transcrição parou"));
        assert_eq!(fx.view().you.settled, "última frase");
        fx.now += NOTICE_HOLD;
        assert!(fx.view().status.contains("só o áudio"));
    }

    #[test]
    fn a_failure_is_shown_whichever_comes_first_the_event_or_the_state() {
        for state_first in [true, false] {
            let mut fx = Fixture::new(true);
            fx.phrase(MIC, "segredo");
            if state_first {
                fx.state(SessionState::Idle);
            }
            fx.send(failed(fx.id, "disco cheio em /Users/ana/x"));
            if !state_first {
                fx.state(SessionState::Idle);
            }
            let view = fx.view();
            assert_eq!(view.notice, "A gravação falhou: disco cheio em <caminho>");
            assert_eq!(view.you, LaneView::default());
        }
        let mut fx = Fixture::new(true);
        fx.send(failed(Uuid::new_v4(), "de outra"));
        assert_eq!(fx.view().notice, "");
        assert_eq!(fx.view().status, "Ouvindo…");
    }

    #[test]
    fn the_status_follows_the_session() {
        let now = Instant::now();
        let id = Uuid::new_v4();
        let mut caption = Caption::new(now);
        for (state, status) in [
            (SessionState::Idle, "quando houver"),
            (SessionState::Starting { session_id: id }, "Iniciando"),
            (recording(id, true), "Ouvindo"),
            (SessionState::Stopping { session_id: id }, "Salvando"),
            (SessionState::Idle, "quando houver"),
        ] {
            caption.on_state(state, now);
            let shown = caption.view(now).status;
            assert!(shown.contains(status), "{shown}");
        }
    }

    #[test]
    fn losing_events_drops_the_phrase_that_may_have_ended() {
        let mut fx = Fixture::new(true);
        fx.phrase(MIC, "pronta");
        fx.partial(SYSTEM, "meio");
        fx.caption.on_lost(fx.now);
        assert_eq!(fx.view().you.settled, "pronta");
        assert_eq!(fx.view().meeting, LaneView::default());
        fx.partial(SYSTEM, "meio da frase");
        assert_eq!(fx.view().meeting, lane("", "meio da frase…"));

        // O fim da sessão estava entre os perdidos, e o `Idle` chegou antes do início dela.
        let mut fx = Fixture::new(true);
        fx.state(SessionState::Idle);
        fx.send(started(fx.id));
        fx.phrase(MIC, "segredo");
        fx.caption.on_lost(fx.now);
        assert_eq!(fx.view().you, LaneView::default());
        assert!(fx.view().status.contains("quando houver"));
    }

    #[test]
    fn hostile_text_becomes_one_bounded_line() {
        assert_eq!(clean(" a\n\tb\u{7}\u{0}c\u{2028}d  "), "a b c d");
        assert_eq!(clean("\u{202E}abc\u{202C}\u{2066}d"), "abcd");
        assert_eq!(clean("\n\u{1b}\u{202E}"), "");
        for kept in ["ação 👩‍👩‍👧 já", "שלום לכולם", "مرحبا"] {
            assert_eq!(clean(kept), kept);
        }
        let huge = clean(&"é".repeat(1_000_000));
        assert!((MAX_CHARS - CUT_CHARS..=MAX_CHARS).contains(&huge.chars().count()));
        // O corte guarda o fim e só anda de vez em quando.
        let words: Vec<String> = (0..400).map(|n| n.to_string()).collect();
        let starts: std::collections::BTreeSet<String> = (300..400)
            .map(|n| {
                let text = clean(&words[..n].join(" "));
                assert!(text.ends_with(&words[n - 1]));
                text.chars().take(10).collect()
            })
            .collect();
        assert!(starts.len() <= 4, "{starts:?}");
    }

    /// Roda o laço de desenho por `time`, com o relógio do tokio parado, e devolve o que foi desenhado.
    async fn draw_for(
        feed: &CaptionFeed,
        visible: &Cell<bool>,
        time: Duration,
        feeding: impl Future<Output = ()>,
    ) -> Vec<CaptionView> {
        let drawn = RefCell::new(Vec::new());
        let drawing = feed.keep_drawn(
            || visible.get(),
            || {
                drawn.borrow_mut().push(feed.view());
                std::future::ready(())
            },
        );
        let _ = tokio::time::timeout(time, async { tokio::join!(drawing, feeding) }).await;
        drawn.into_inner()
    }

    #[tokio::test(start_paused = true)]
    async fn a_burst_becomes_at_most_ten_draws_a_second() {
        let (feed, id) = (CaptionFeed::new(), Uuid::new_v4());
        feed.on_event(&started(id));
        let burst = async {
            for n in 0..1000 {
                feed.on_event(&partial(id, MIC, &n.to_string()));
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let drawn = draw_for(&feed, &Cell::new(true), Duration::from_secs(3), burst).await;
        assert!((5..=12).contains(&drawn.len()), "{}", drawn.len());
        assert_eq!(drawn.last().unwrap().you.partial, "999…", "o mais novo");
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_drawn_while_hidden() {
        let (feed, id) = (CaptionFeed::new(), Uuid::new_v4());
        let visible = Cell::new(false);
        feed.on_event(&started(id));
        let talk = async {
            for _ in 0..50 {
                feed.on_event(&phrase(id, MIC, "oi"));
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let time = Duration::from_secs(60);
        assert!(draw_for(&feed, &visible, time, talk).await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn an_old_phrase_leaves_the_screen_without_a_new_event() {
        let (feed, id) = (CaptionFeed::new(), Uuid::new_v4());
        feed.on_event(&started(id));
        feed.on_event(&phrase(id, MIC, "tchau"));
        let time = FINAL_HOLD * 2;
        let drawn = draw_for(&feed, &Cell::new(true), time, async {}).await;
        assert_eq!(drawn.len(), 2);
        assert_eq!(drawn[0].you.settled, "tchau");
        assert_eq!(drawn[1].you, LaneView::default());
    }

    /// Dois vencimentos dentro da pausa entre desenhos, sem mais nenhum evento.
    #[tokio::test(start_paused = true)]
    async fn phrases_that_expire_together_all_leave_the_screen() {
        for gap in [0, 1, 50, 99, 100, 101] {
            let (feed, id) = (CaptionFeed::new(), Uuid::new_v4());
            feed.on_event(&started(id));
            let talk = async {
                feed.on_event(&phrase(id, MIC, "um"));
                tokio::time::sleep(Duration::from_millis(gap)).await;
                feed.on_event(&phrase(id, SYSTEM, "dois"));
            };
            let drawn = draw_for(&feed, &Cell::new(true), FINAL_HOLD * 3, talk).await;
            let last = drawn.last().unwrap();
            assert_eq!(last.you, LaneView::default(), "{gap} ms");
            assert_eq!(last.meeting, LaneView::default(), "{gap} ms");
            assert!(drawn.len() <= 5, "laço ocupado: {} desenhos", drawn.len());
        }
    }

    /// Um desenho por outro motivo logo antes do vencimento não o faz passar em branco.
    #[tokio::test(start_paused = true)]
    async fn a_draw_just_before_the_deadline_does_not_skip_it() {
        for (is_notice, hold) in [(false, FINAL_HOLD), (true, NOTICE_HOLD)] {
            for before in [1, 50, 99] {
                let (feed, id) = (CaptionFeed::new(), Uuid::new_v4());
                feed.on_event(&started(id));
                let talk = async {
                    feed.on_event(&match is_notice {
                        true => warning(id, "aviso"),
                        false => phrase(id, MIC, "tchau"),
                    });
                    tokio::time::sleep(hold - Duration::from_millis(before)).await;
                    feed.on_event(&partial(id, SYSTEM, "outro assunto"));
                };
                let drawn = draw_for(&feed, &Cell::new(true), hold * 3, talk).await;
                let last = drawn.last().unwrap();
                assert_eq!(last.you, LaneView::default(), "{before} ms");
                assert_eq!(last.notice, "", "{before} ms");
                assert_eq!(last.meeting.partial, "outro assunto…");
                assert!(drawn.len() <= 5, "laço ocupado: {} desenhos", drawn.len());
            }
        }
    }

    /// Um evento sem relação com a legenda esquece a frase vencida antes de ela sair da tela.
    #[tokio::test(start_paused = true)]
    async fn an_unrelated_event_after_the_deadline_does_not_leave_the_phrase_behind() {
        let (feed, id) = (CaptionFeed::new(), Uuid::new_v4());
        feed.on_event(&started(id));
        let talk = async {
            feed.on_event(&phrase(id, MIC, "tchau"));
            tokio::time::sleep(FINAL_HOLD - Duration::from_millis(50)).await;
            feed.on_event(&partial(id, SYSTEM, "outro"));
            tokio::time::sleep(Duration::from_millis(70)).await;
            feed.on_event(&warning(Uuid::new_v4(), "de outra sessão"));
        };
        let drawn = draw_for(&feed, &Cell::new(true), FINAL_HOLD * 3, talk).await;
        assert_eq!(drawn.last().unwrap().you, LaneView::default());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stuck_draw_holds_one_place_and_never_the_events() {
        let (feed, id) = (CaptionFeed::new(), Uuid::new_v4());
        feed.on_event(&started(id));
        let queued = Cell::new(0);
        let drawing = feed.keep_drawn(
            || true,
            || {
                queued.set(queued.get() + 1);
                std::future::pending()
            },
        );
        let feeding = async {
            for n in 0..100 {
                feed.on_event(&partial(id, MIC, &n.to_string()));
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::select! {
            () = drawing => unreachable!(),
            () = feeding => {}
        }
        assert_eq!(queued.get(), 1);
        assert_eq!(feed.view().you.partial, "99…");
    }
}
