//! `TccSilenceWatchdog` (RFC 07, risco #1): o Process Tap sem permissão TCC retorna `noErr` e
//! entrega frames com zeros absolutos. Se nenhuma amostra ≠ 0 chegar na janela inicial, emite um
//! alerta **não-fatal**: a gravação continua (anti-perda) e a UI/CLI orientam o usuário.
//!
//! Baseado em contagem de frames (tempo de áudio), não em relógio de parede: determinístico em teste.

/// Alerta emitido uma única vez por canal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SilenceAlert {
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone)]
pub struct TccSilenceWatchdog {
    window_ms: u64,
    elapsed_us: u64,
    heard_signal: bool,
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

    /// Alimenta o watchdog com áudio intercalado. Retorna `Some` apenas na primeira vez em que a
    /// janela se completa sem nenhum sinal.
    pub fn feed(
        &mut self,
        samples: &[f32],
        sample_rate_hz: u32,
        channels: u16,
    ) -> Option<SilenceAlert> {
        if self.heard_signal || self.fired || sample_rate_hz == 0 {
            return None;
        }
        if samples.iter().any(|s| *s != 0.0) {
            self.heard_signal = true;
            return None;
        }
        let frames = (samples.len() / usize::from(channels.max(1))) as u64;
        self.elapsed_us += frames * 1_000_000 / u64::from(sample_rate_hz);
        if self.elapsed_us >= self.window_ms * 1000 {
            self.fired = true;
            return Some(SilenceAlert {
                elapsed_ms: self.elapsed_us / 1000,
            });
        }
        None
    }

    pub fn heard_signal(&self) -> bool {
        self.heard_signal
    }
}

/// Mensagem padrão (PT-BR) para `CoreEvent::AudioSilenceWarning`.
pub fn silence_message(channel_is_system: bool, elapsed_ms: u64) -> String {
    if channel_is_system {
        format!(
            "{elapsed_ms} ms de silêncio absoluto no áudio do sistema: verifique a permissão em \
             Ajustes › Privacidade e Segurança › Gravação de Áudio do Sistema (ou se há algo tocando). \
             A gravação continua."
        )
    } else {
        format!(
            "{elapsed_ms} ms de silêncio absoluto no microfone: verifique a permissão de Microfone \
             ou se o dispositivo está mudo. A gravação continua."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fires_once_after_window_of_absolute_silence() {
        let mut w = TccSilenceWatchdog::new(2_000);
        let zeros = vec![0.0f32; 960]; // 10 ms estéreo a 48 kHz
        let mut alerts = 0;
        for _ in 0..400 {
            if let Some(alert) = w.feed(&zeros, 48_000, 2) {
                assert!(alert.elapsed_ms >= 2_000);
                alerts += 1;
            }
        }
        assert_eq!(alerts, 1);
    }

    #[test]
    fn any_signal_disarms_the_watchdog() {
        let mut w = TccSilenceWatchdog::new(2_000);
        let mut buf = vec![0.0f32; 480];
        assert!(w.feed(&buf, 48_000, 1).is_none());
        buf[100] = 1e-6;
        assert!(w.feed(&buf, 48_000, 1).is_none());
        assert!(w.heard_signal());
        for _ in 0..1000 {
            assert!(w.feed(&[0.0; 480], 48_000, 1).is_none());
        }
    }

    #[test]
    fn does_not_fire_before_window() {
        let mut w = TccSilenceWatchdog::new(2_000);
        // 1,99 s de zeros a 16 kHz mono.
        assert!(w.feed(&vec![0.0; 31_840], 16_000, 1).is_none());
        assert!(w.feed(&vec![0.0; 160], 16_000, 1).is_some());
    }
}
