//! Exibição dos `StreamRestarted` do áudio do sistema no terminal (T33).
//!
//! Sem nada tocando, o Process Tap global não entrega frames e o watchdog da ponte Swift
//! reconstrói o Aggregate Device com recuo (3 s, 6 s, 12 s, 24 s, depois 30 s). Cada reconstrução
//! chega aqui como um `StreamRestarted { channel: SystemAudio, stalled_ms, .. }`. Este filtro decide
//! só o que **aparece no terminal**; o bus e o `--json` não passam por ele.
//!
//! ## Regra
//!
//! A ponte zera `stalled_ms` a cada reconstrução e também quando vê frames. Logo:
//!
//! - **sem nenhum frame entre duas reconstruções**, `stalled_ms` cobre o intervalo inteiro desde a
//!   anterior: `tempo desde o evento anterior ≤ stalled_ms + IDLE_GAP_TOLERANCE`. É a mesma
//!   sequência ociosa;
//! - **com frames fluindo no meio**, o contador recomeçou quando eles pararam: o tempo desde o
//!   evento anterior passa de `stalled_ms` pelo tempo em que houve áudio. É um stall de verdade.
//!
//! A tolerância cobre o tempo da própria reconstrução (o evento sai no fim dela) e o tique de
//! 500 ms do watchdog. Áudio que fluiu por menos que ela entre duas reconstruções conta como
//! ocioso, o que só afeta a exibição.
//!
//! Na tela: o 1º evento de cada sequência aparece inteiro; o 2º vira uma linha só,
//! [`IDLE_SYSTEM_AUDIO`]; os seguintes não aparecem. Um stall de verdade começa uma sequência nova.
//! Qualquer outro evento do áudio do sistema (troca de taxa, que chega com `stalled_ms = 0`,
//! dispositivo trocado ou desconectado, processo-alvo encerrado) também encerra a sequência.
//! Eventos do microfone passam sempre e não mexem nela.
//!
//! Este módulo faz parte da biblioteca (T37): o `record.rs` e o `examples/live_probe.rs` o usam
//! como `kage_core_cli::stream_notice`, para os dois mostrarem a mesma coisa, e os testes dele
//! rodam sem a feature `macos-live` (no CI Linux).

use std::time::{Duration, Instant};

use kage_core_audio::BackendEvent;
use kage_core_bus::AudioChannelSource;

/// A linha única que substitui as reconstruções seguidas do áudio do sistema ocioso.
pub const IDLE_SYSTEM_AUDIO: &str = "áudio do sistema ocioso: nada tocando";

/// Folga entre `stalled_ms` e o tempo desde o evento anterior para ainda ser a mesma sequência.
pub const IDLE_GAP_TOLERANCE: Duration = Duration::from_millis(2_000);

/// O que mostrar para um evento.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Notice {
    /// O evento inteiro, como antes da T33.
    Show,
    /// A linha [`IDLE_SYSTEM_AUDIO`], uma vez por sequência ociosa.
    Idle,
    /// Nada: a sequência ociosa já foi anunciada.
    Quiet,
}

/// Estado do filtro: a sequência de reconstruções ociosas do áudio do sistema em andamento.
#[derive(Debug, Default)]
pub struct SystemStallNotice {
    /// Quando chegou o último `StreamRestarted` do sistema por falta de frames.
    last_stall: Option<Instant>,
    /// A linha de ocioso já saiu nesta sequência.
    idle_announced: bool,
}

impl SystemStallNotice {
    /// A linha a mostrar para `ev`, recebido em `now`, com o prefixo do chamador
    /// (`[captura]`, `[backend]`). `None` quando o evento não deve aparecer.
    pub fn render(&mut self, ev: &BackendEvent, now: Instant, prefix: &str) -> Option<String> {
        match self.observe(ev, now) {
            Notice::Show => Some(format!("{prefix} {ev:?}")),
            Notice::Idle => Some(format!("{prefix} {IDLE_SYSTEM_AUDIO}")),
            Notice::Quiet => None,
        }
    }

    fn observe(&mut self, ev: &BackendEvent, now: Instant) -> Notice {
        match ev {
            BackendEvent::StreamRestarted {
                channel: AudioChannelSource::SystemAudio,
                stalled_ms,
                ..
            } if *stalled_ms > 0 => {
                let window = Duration::from_millis(u64::from(*stalled_ms)) + IDLE_GAP_TOLERANCE;
                let same_sequence = self
                    .last_stall
                    .is_some_and(|prev| now.saturating_duration_since(prev) <= window);
                self.last_stall = Some(now);
                if !same_sequence {
                    self.idle_announced = false;
                    Notice::Show
                } else if self.idle_announced {
                    Notice::Quiet
                } else {
                    self.idle_announced = true;
                    Notice::Idle
                }
            }
            other => {
                if is_system_event(other) {
                    self.last_stall = None;
                    self.idle_announced = false;
                }
                Notice::Show
            }
        }
    }
}

fn is_system_event(ev: &BackendEvent) -> bool {
    match ev {
        BackendEvent::DeviceSwitched { channel, .. }
        | BackendEvent::DeviceDisconnected { channel, .. }
        | BackendEvent::StreamRestarted { channel, .. } => {
            *channel == AudioChannelSource::SystemAudio
        }
        BackendEvent::TargetProcessExited { .. } => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stall(channel: AudioChannelSource, stalled_ms: u32) -> BackendEvent {
        let reason = if channel == AudioChannelSource::SystemAudio {
            "áudio do sistema sem frames"
        } else {
            "microfone sem frames"
        };
        BackendEvent::StreamRestarted {
            channel,
            stalled_ms,
            reason: reason.into(),
        }
    }

    fn system(stalled_ms: u32) -> BackendEvent {
        stall(AudioChannelSource::SystemAudio, stalled_ms)
    }

    /// Alimenta `(instante em ms desde o início, evento)` e devolve o que cada um mostra.
    fn feed(
        notice: &mut SystemStallNotice,
        base: Instant,
        events: &[(u64, BackendEvent)],
    ) -> Vec<Notice> {
        events
            .iter()
            .map(|(at_ms, ev)| notice.observe(ev, base + Duration::from_millis(*at_ms)))
            .collect()
    }

    #[test]
    fn idle_sequence_with_backoff_shows_first_then_one_idle_line() {
        // Cadência da ponte com o recuo da T33, sem nenhum frame: 3, 6, 12, 24 e 30 s.
        let events = [
            (1_500, system(1_500)),
            (4_600, system(3_000)),
            (10_700, system(6_000)),
            (22_800, system(12_000)),
            (46_900, system(24_000)),
            (77_000, system(30_000)),
            (107_100, system(30_000)),
        ];
        let shown = feed(&mut SystemStallNotice::default(), Instant::now(), &events);
        assert_eq!(
            shown,
            [
                Notice::Show,
                Notice::Idle,
                Notice::Quiet,
                Notice::Quiet,
                Notice::Quiet,
                Notice::Quiet,
                Notice::Quiet,
            ]
        );
    }

    #[test]
    fn cadence_seen_on_hardware_before_the_backoff_is_one_sequence() {
        // 2026-12-18: `stalled_ms` 1500, 3000, 3500 a cada ~3 s, sem nada tocando.
        let events = [
            (1_500, system(1_500)),
            (4_700, system(3_000)),
            (8_300, system(3_500)),
            (11_400, system(3_000)),
        ];
        let shown = feed(&mut SystemStallNotice::default(), Instant::now(), &events);
        assert_eq!(
            shown,
            [Notice::Show, Notice::Idle, Notice::Quiet, Notice::Quiet]
        );
    }

    #[test]
    fn stall_after_frames_flowing_is_shown_and_starts_a_new_sequence() {
        let mut notice = SystemStallNotice::default();
        let base = Instant::now();
        let idle = [
            (1_500, system(1_500)),
            (4_500, system(3_000)),
            (10_500, system(6_000)),
        ];
        assert_eq!(
            feed(&mut notice, base, &idle),
            [Notice::Show, Notice::Idle, Notice::Quiet]
        );
        // Um vídeo toca de 20 s a 40 s e para: o stall seguinte é tratado em 1,5 s pela ponte e
        // chega com `stalled_ms` muito menor que os 31 s desde o evento anterior.
        let after_video = [
            (41_500, system(1_500)),
            (44_500, system(3_000)),
            (50_500, system(6_000)),
        ];
        assert_eq!(
            feed(&mut notice, base, &after_video),
            [Notice::Show, Notice::Idle, Notice::Quiet]
        );
    }

    #[test]
    fn brief_audio_between_restarts_still_counts_as_idle() {
        // Menos áudio que a tolerância entre duas reconstruções: continua a mesma sequência.
        let events = [
            (1_500, system(1_500)),
            (4_500, system(3_000)),
            (12_000, system(6_000)), // 1,5 s de áudio entre 4,5 s e 6 s
        ];
        let shown = feed(&mut SystemStallNotice::default(), Instant::now(), &events);
        assert_eq!(shown, [Notice::Show, Notice::Idle, Notice::Quiet]);
    }

    #[test]
    fn other_system_events_end_the_sequence() {
        let rate_change = BackendEvent::StreamRestarted {
            channel: AudioChannelSource::SystemAudio,
            stalled_ms: 0,
            reason: "taxa do áudio do sistema mudou para 44100 Hz".into(),
        };
        let disconnected = BackendEvent::DeviceDisconnected {
            channel: AudioChannelSource::SystemAudio,
            detail: "áudio do sistema sem frames; reconstrução falhou".into(),
        };
        for breaker in [rate_change, disconnected] {
            let events = [
                (1_500, system(1_500)),
                (4_500, system(3_000)),
                (5_000, breaker),
                (8_000, system(3_000)),
                (14_000, system(6_000)),
            ];
            let shown = feed(&mut SystemStallNotice::default(), Instant::now(), &events);
            assert_eq!(
                shown,
                [
                    Notice::Show,
                    Notice::Idle,
                    Notice::Show,
                    Notice::Show,
                    Notice::Idle,
                ]
            );
        }
    }

    #[test]
    fn mic_events_always_show_and_do_not_touch_the_system_sequence() {
        let mic_switch = BackendEvent::DeviceSwitched {
            channel: AudioChannelSource::LocalMic,
            device_name: "MacBook Pro Microphone".into(),
            sample_rate_hz: 48_000,
        };
        let events = [
            (1_500, system(1_500)),
            (2_000, stall(AudioChannelSource::LocalMic, 1_500)),
            (4_500, system(3_000)),
            (5_000, stall(AudioChannelSource::LocalMic, 3_000)),
            (6_000, mic_switch),
            (10_500, system(6_000)),
        ];
        let shown = feed(&mut SystemStallNotice::default(), Instant::now(), &events);
        assert_eq!(
            shown,
            [
                Notice::Show,
                Notice::Show,
                Notice::Idle,
                Notice::Show,
                Notice::Show,
                Notice::Quiet,
            ]
        );
    }

    #[test]
    fn render_uses_the_caller_prefix() {
        let mut notice = SystemStallNotice::default();
        let base = Instant::now();
        let first = notice.render(
            &system(1_500),
            base + Duration::from_millis(1_500),
            "[captura]",
        );
        assert_eq!(
            first.as_deref(),
            Some(
                "[captura] StreamRestarted { channel: SystemAudio, stalled_ms: 1500, reason: \"áudio do sistema sem frames\" }"
            )
        );
        let second = notice.render(
            &system(3_000),
            base + Duration::from_millis(4_500),
            "[backend]",
        );
        assert_eq!(
            second.as_deref(),
            Some("[backend] áudio do sistema ocioso: nada tocando")
        );
        assert_eq!(
            notice.render(
                &system(6_000),
                base + Duration::from_millis(10_500),
                "[captura]"
            ),
            None
        );
    }
}
