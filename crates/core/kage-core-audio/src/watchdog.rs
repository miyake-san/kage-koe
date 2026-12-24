//! `TccSilenceWatchdog` (RFC 07, risco #1): avisa quando um canal só entrega zeros absolutos.
//! O alerta é sempre **não-fatal**: a gravação continua (anti-perda) e a UI/CLI orientam o usuário.
//!
//! São dois casos, com textos diferentes ([`silence_message`]):
//! - **Janela inicial** ([`SilenceKind::InitialWindow`]): o Process Tap sem permissão TCC retorna
//!   `noErr` e entrega zeros. Se nenhuma amostra ≠ 0 chegar na janela inicial, o aviso cita a
//!   permissão. Sai no máximo uma vez por sessão e canal.
//! - **Meio da sessão** ([`SilenceKind::MidSession`], T42): o canal já teve som e passou
//!   [`MID_SESSION_SILENCE_MS`] seguidos em zero absoluto. O tap também entrega zeros quando nada
//!   toca (um vídeo pausado), então o texto é neutro. Sai uma vez por sequência de zeros e só
//!   rearma quando o som volta.
//!
//! Baseado em contagem de frames (tempo de áudio), não em relógio de parede: determinístico em
//! teste. Só conta o áudio **recebido**: o silêncio que a ingestão insere em lacunas e no
//! alinhamento das trilhas não passa por aqui. Uma lacuna também não zera a contagem, porque não
//! prova que o som voltou.

/// Zeros absolutos seguidos, depois de já ter havido som, que geram o aviso do meio da sessão.
pub const MID_SESSION_SILENCE_MS: u64 = 10_000;

/// Em que situação o silêncio absoluto apareceu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilenceKind {
    /// Nenhum som desde o início da sessão: possível falta de permissão.
    InitialWindow,
    /// O canal já teve som e zerou.
    MidSession,
}

/// Alerta de silêncio absoluto, emitido uma vez por sequência de zeros.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SilenceAlert {
    pub kind: SilenceKind,
    /// Duração dos zeros recebidos em sequência até o alerta.
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone)]
pub struct TccSilenceWatchdog {
    /// Janela inicial; a do meio da sessão é [`MID_SESSION_SILENCE_MS`].
    window_ms: u64,
    /// Zeros recebidos em sequência (µs).
    elapsed_us: u64,
    heard_signal: bool,
    /// A sequência atual de zeros já gerou o seu alerta.
    fired: bool,
}

impl TccSilenceWatchdog {
    pub fn new(window_ms: u64) -> Self {
        Self {
            window_ms,
            elapsed_us: 0,
            heard_signal: false,
            fired: false,
        }
    }

    /// Alimenta o watchdog com áudio intercalado recebido da captura. Retorna `Some` uma vez por
    /// sequência de zeros absolutos, quando ela completa a janela; qualquer amostra ≠ 0 rearma.
    pub fn feed(
        &mut self,
        samples: &[f32],
        sample_rate_hz: u32,
        channels: u16,
    ) -> Option<SilenceAlert> {
        if samples.iter().any(|s| *s != 0.0) {
            self.heard_signal = true;
            self.fired = false;
            self.elapsed_us = 0;
            return None;
        }
        if self.fired || sample_rate_hz == 0 {
            return None;
        }
        let frames = (samples.len() / usize::from(channels.max(1))) as u64;
        self.elapsed_us += frames * 1_000_000 / u64::from(sample_rate_hz);
        let (kind, window_ms) = if self.heard_signal {
            (SilenceKind::MidSession, MID_SESSION_SILENCE_MS)
        } else {
            (SilenceKind::InitialWindow, self.window_ms)
        };
        if self.elapsed_us >= window_ms * 1000 {
            self.fired = true;
            return Some(SilenceAlert {
                kind,
                elapsed_ms: self.elapsed_us / 1000,
            });
        }
        None
    }

    /// O canal já entregou alguma amostra ≠ 0 nesta sessão.
    pub fn heard_signal(&self) -> bool {
        self.heard_signal
    }
}

/// Mensagem padrão (PT-BR) para `CoreEvent::AudioSilenceWarning`.
pub fn silence_message(channel_is_system: bool, alert: &SilenceAlert) -> String {
    let elapsed_ms = alert.elapsed_ms;
    let elapsed_s = elapsed_ms / 1000;
    match (alert.kind, channel_is_system) {
        (SilenceKind::InitialWindow, true) => format!(
            "{elapsed_ms} ms de silêncio absoluto no áudio do sistema: verifique a permissão em \
             Ajustes › Privacidade e Segurança › Gravação de Áudio do Sistema (ou se há algo tocando). \
             A gravação continua."
        ),
        (SilenceKind::InitialWindow, false) => format!(
            "{elapsed_ms} ms de silêncio absoluto no microfone: verifique a permissão de Microfone \
             ou se o dispositivo está mudo. A gravação continua."
        ),
        (SilenceKind::MidSession, true) => format!(
            "áudio do sistema em silêncio absoluto há {elapsed_s} s: pode ser só um vídeo pausado \
             ou nada tocando. A gravação continua."
        ),
        (SilenceKind::MidSession, false) => format!(
            "microfone em silêncio absoluto há {elapsed_s} s: veja se ele está mudo ou se o \
             dispositivo foi trocado ou desligado. A gravação continua."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Passa `ms` de áudio constante (mono, 48 kHz) em blocos de 10 ms e junta os alertas.
    fn feed_ms(w: &mut TccSilenceWatchdog, ms: u64, value: f32) -> Vec<SilenceAlert> {
        let block = [value; 480];
        (0..ms / 10)
            .filter_map(|_| w.feed(&block, 48_000, 1))
            .collect()
    }

    fn mid_session_alert() -> SilenceAlert {
        SilenceAlert {
            kind: SilenceKind::MidSession,
            elapsed_ms: MID_SESSION_SILENCE_MS,
        }
    }

    #[test]
    fn fires_once_after_window_of_absolute_silence() {
        let mut w = TccSilenceWatchdog::new(2_000);
        let zeros = vec![0.0f32; 960]; // 10 ms estéreo a 48 kHz
        let mut alerts = 0;
        // 20 s: a janela do meio da sessão não gera um 2º aviso sem ter havido som.
        for _ in 0..2_000 {
            if let Some(alert) = w.feed(&zeros, 48_000, 2) {
                assert!(alert.elapsed_ms >= 2_000);
                assert_eq!(alert.kind, SilenceKind::InitialWindow);
                alerts += 1;
            }
        }
        assert_eq!(alerts, 1);
    }

    #[test]
    fn any_signal_disarms_the_initial_window() {
        let mut w = TccSilenceWatchdog::new(2_000);
        let mut buf = vec![0.0f32; 480];
        assert!(w.feed(&buf, 48_000, 1).is_none());
        buf[100] = 1e-6;
        assert!(w.feed(&buf, 48_000, 1).is_none());
        assert!(w.heard_signal());
        // Bem além da janela inicial, até 10 ms antes da do meio da sessão.
        assert!(feed_ms(&mut w, MID_SESSION_SILENCE_MS - 10, 0.0).is_empty());
    }

    #[test]
    fn does_not_fire_before_window() {
        let mut w = TccSilenceWatchdog::new(2_000);
        // 1,99 s de zeros a 16 kHz mono.
        assert!(w.feed(&vec![0.0; 31_840], 16_000, 1).is_none());
        assert!(w.feed(&vec![0.0; 160], 16_000, 1).is_some());
    }

    #[test]
    fn mid_session_zeros_fire_once_per_run_and_rearm_only_with_sound() {
        let mut w = TccSilenceWatchdog::new(2_000);
        assert!(feed_ms(&mut w, 3_000, 0.2).is_empty());
        assert!(feed_ms(&mut w, MID_SESSION_SILENCE_MS - 10, 0.0).is_empty());
        assert_eq!(feed_ms(&mut w, 10, 0.0), vec![mid_session_alert()]);
        // Um minuto a mais de zeros é a mesma sequência.
        assert!(feed_ms(&mut w, 60_000, 0.0).is_empty());

        // O som volta: a contagem recomeça do zero.
        assert!(feed_ms(&mut w, 10, 0.2).is_empty());
        assert!(feed_ms(&mut w, MID_SESSION_SILENCE_MS - 10, 0.0).is_empty());
        assert_eq!(feed_ms(&mut w, 30_000, 0.0), vec![mid_session_alert()]);
    }

    #[test]
    fn sound_interrupts_the_run_of_zeros() {
        let mut w = TccSilenceWatchdog::new(2_000);
        for _ in 0..5 {
            assert!(feed_ms(&mut w, 10, 0.2).is_empty());
            assert!(feed_ms(&mut w, 9_000, 0.0).is_empty());
        }
    }

    #[test]
    fn non_absolute_silence_never_fires() {
        let mut w = TccSilenceWatchdog::new(2_000);
        assert!(feed_ms(&mut w, 1_000, 0.2).is_empty());
        assert!(feed_ms(&mut w, 60_000, 1e-7).is_empty());
    }

    #[test]
    fn sound_after_the_permission_alert_arms_the_mid_session_alert() {
        let mut w = TccSilenceWatchdog::new(2_000);
        let initial = feed_ms(&mut w, 5_000, 0.0);
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].kind, SilenceKind::InitialWindow);
        assert!(feed_ms(&mut w, 1_000, 0.2).is_empty());
        assert_eq!(feed_ms(&mut w, 12_000, 0.0), vec![mid_session_alert()]);
    }

    #[test]
    fn mid_session_messages_are_neutral_and_initial_ones_keep_the_permission_hint() {
        let mid = mid_session_alert();
        let system = silence_message(true, &mid);
        assert!(system.contains("vídeo pausado"), "{system}");
        let mic = silence_message(false, &mid);
        assert!(mic.contains("mudo") && mic.contains("dispositivo"), "{mic}");
        for text in [&system, &mic] {
            assert!(text.contains("há 10 s"), "{text}");
            assert!(text.contains("A gravação continua."), "{text}");
            for word in ["permissão", "Privacidade", "erro", "falha", "defeito"] {
                assert!(!text.contains(word), "{word:?} em {text:?}");
            }
        }

        let initial = SilenceAlert {
            kind: SilenceKind::InitialWindow,
            elapsed_ms: 2_000,
        };
        assert_eq!(
            silence_message(true, &initial),
            "2000 ms de silêncio absoluto no áudio do sistema: verifique a permissão em Ajustes › \
             Privacidade e Segurança › Gravação de Áudio do Sistema (ou se há algo tocando). A \
             gravação continua."
        );
        assert_eq!(
            silence_message(false, &initial),
            "2000 ms de silêncio absoluto no microfone: verifique a permissão de Microfone ou se o \
             dispositivo está mudo. A gravação continua."
        );
    }
}
