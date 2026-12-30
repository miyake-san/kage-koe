//! Repasse dos eventos do Core para quem está fora dele (a interface e o menu).

use kage_core_bus::CoreEvent;
use kage_core_cli::session_actor::SessionState;
use serde::Serialize;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::watch;

/// Um [`CoreEvent`], como sai do barramento.
pub const CORE_EVENT: &str = "kage://core-event";
/// O [`SessionState`] atual, a cada mudança e quando o Core fica pronto.
pub const SESSION_STATE: &str = "kage://session-state";
/// Eventos se perderam ([`EventsLost`]): releia a sessão e a lista.
pub const EVENTS_LOST: &str = "kage://core-events-lost";

/// O app vai sair: salve já as notas pendentes e responda com `notes_settled`.
pub const CLOSING: &str = "kage://closing";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct EventsLost {
    pub missed: u64,
}

#[derive(Debug, Clone)]
pub enum Relayed {
    Event(CoreEvent),
    Lost(EventsLost),
}

/// Repassa até o barramento fechar. Ficar para trás vira um [`Relayed::Lost`], e o repasse segue.
pub async fn relay_events(
    mut events: broadcast::Receiver<CoreEvent>,
    mut forward: impl FnMut(Relayed),
) {
    loop {
        match events.recv().await {
            Ok(event) => forward(Relayed::Event(event)),
            Err(RecvError::Lagged(missed)) => {
                tracing::warn!(missed, "eventos do Core perdidos no repasse");
                forward(Relayed::Lost(EventsLost { missed }));
            }
            Err(RecvError::Closed) => return,
        }
    }
}

/// Repassa o estado atual e cada mudança, até o ator encerrar. Mudanças muito rápidas se juntam na
/// mais nova.
pub async fn relay_state(
    mut state: watch::Receiver<SessionState>,
    mut forward: impl FnMut(SessionState),
) {
    loop {
        let current = state.borrow_and_update().clone();
        forward(current);
        if state.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use kage_core_bus::EventBus;
    use uuid::Uuid;

    use super::*;
    use crate::testing::block_on;

    fn warning(n: usize) -> CoreEvent {
        CoreEvent::SessionWarning {
            session_id: Uuid::nil(),
            message: n.to_string(),
        }
    }

    #[test]
    fn a_late_subscriber_is_told_to_reload_and_keeps_receiving() {
        let bus = EventBus::new(4);
        let events = bus.subscribe();
        for n in 0..10 {
            bus.publish(warning(n));
        }
        drop(bus);

        let mut seen = Vec::new();
        block_on(relay_events(events, |relayed| {
            seen.push(match relayed {
                Relayed::Event(CoreEvent::SessionWarning { message, .. }) => message,
                Relayed::Lost(lost) => format!("perdidos {}", lost.missed),
                other => panic!("{other:?}"),
            });
        }));
        assert_eq!(seen, ["perdidos 6", "6", "7", "8", "9"]);
    }

    #[test]
    fn the_state_relay_starts_with_the_current_one_and_ends_with_the_actor() {
        let id = Uuid::new_v4();
        let (tx, rx) = watch::channel(SessionState::Idle);
        let mut tx = Some(tx);
        let mut seen = Vec::new();
        block_on(relay_state(rx, |state| {
            if state == SessionState::Idle {
                let next = SessionState::Stopping { session_id: id };
                tx.as_ref().unwrap().send_replace(next);
            } else {
                tx.take();
            }
            seen.push(state);
        }));
        assert_eq!(
            seen,
            [
                SessionState::Idle,
                SessionState::Stopping { session_id: id }
            ]
        );
    }

    #[test]
    fn payloads_have_the_shape_the_interface_expects() {
        let event = serde_json::to_value(warning(1)).unwrap();
        assert_eq!(event["type"], "session_warning");
        let state = serde_json::to_value(SessionState::Stopping {
            session_id: Uuid::nil(),
        })
        .unwrap();
        assert_eq!(state["phase"], "stopping");
        assert_eq!(
            serde_json::to_value(SessionState::Idle).unwrap(),
            serde_json::json!({ "phase": "idle" })
        );
        assert_eq!(
            serde_json::to_value(EventsLost { missed: 3 }).unwrap(),
            serde_json::json!({ "missed": 3 })
        );
    }
}
