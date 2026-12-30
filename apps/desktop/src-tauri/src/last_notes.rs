//! As notas na saída: o porteiro já recusa tudo, menos salvar o que a interface ainda tem.
//!
//! ```text
//! aberta ──leave(prazo)──▶ aberta até o prazo ──a interface avisou, ou o prazo venceu──▶ fechada
//! ```
//!
//! Fechada, ninguém mais entra; quem já tinha entrado termina. O prazo conta do pedido de saída, e
//! não do fim da gravação: as duas esperas correm ao mesmo tempo.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{timeout_at, Instant};

/// Quanto a saída espera a interface dizer que não falta salvar nada. Bem menos que os 10 s que o
/// `install-macos.sh` dá ao app.
pub const NOTES_LIMIT: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
struct Door {
    /// Até quando se entra; `None` = ninguém pediu para sair.
    until: Option<Instant>,
    /// A interface avisou que não falta mais nada.
    settled: bool,
    shut: bool,
    inside: usize,
}

#[derive(Default)]
pub struct LastNotes(watch::Sender<Door>);

/// Um pedido aceito. O processo não sai enquanto isto existir.
pub struct Pass(Arc<LastNotes>);

impl Drop for Pass {
    fn drop(&mut self) {
        self.0 .0.send_modify(|door| door.inside -= 1);
    }
}

impl LastNotes {
    /// `None` = tarde demais.
    pub fn enter(self: &Arc<Self>) -> Option<Pass> {
        let now = Instant::now();
        let entered = self.0.send_if_modified(|door| {
            let open = !door.shut && door.until.is_none_or(|until| now < until);
            door.inside += usize::from(open);
            open
        });
        entered.then(|| Pass(Arc::clone(self)))
    }

    /// Pediram para sair: daqui a `limit`, ninguém mais entra.
    pub fn leave(&self, limit: Duration) {
        let until = Instant::now() + limit;
        self.0.send_modify(|door| door.until = Some(until));
    }

    /// A interface não tem mais nada por salvar. Antes de um pedido de saída, não quer dizer nada.
    pub fn settled(&self) {
        self.0
            .send_modify(|door| door.settled |= door.until.is_some());
    }

    /// Espera a interface, só até o prazo dela, fecha, e espera quem já entrou. `false` = `limit`
    /// estourou com um salvamento ainda em curso.
    pub async fn finish(&self, limit: Duration) -> bool {
        let give_up = Instant::now() + limit;
        let mut door = self.0.subscribe();
        let until = door.borrow().until.unwrap_or(give_up).min(give_up);
        let _ = timeout_at(until, door.wait_for(|d| d.settled)).await;
        self.0.send_modify(|door| door.shut = true);
        let empty = timeout_at(give_up, door.wait_for(|d| d.inside == 0)).await;
        empty.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::{advance, sleep};

    use super::*;

    const LONG: Duration = Duration::from_secs(120);
    const SECOND: Duration = Duration::from_secs(1);

    fn leaving() -> Arc<LastNotes> {
        let notes = Arc::new(LastNotes::default());
        notes.leave(NOTES_LIMIT);
        notes
    }

    /// Quanto a saída espera, no relógio parado do teste.
    async fn waited(notes: &LastNotes) -> Duration {
        let started = Instant::now();
        assert!(notes.finish(LONG).await);
        started.elapsed()
    }

    #[tokio::test(start_paused = true)]
    async fn saving_is_allowed_until_the_deadline_and_never_after() {
        let notes = Arc::new(LastNotes::default());
        advance(LONG).await;
        assert!(notes.enter().is_some(), "sem pedido de saída");
        notes.leave(NOTES_LIMIT);
        advance(NOTES_LIMIT - Duration::from_millis(1)).await;
        assert!(notes.enter().is_some());
        advance(Duration::from_millis(1)).await;
        assert!(notes.enter().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn an_interface_with_nothing_to_save_does_not_delay_the_exit() {
        let notes = leaving();
        notes.settled();
        assert_eq!(waited(&notes).await, Duration::ZERO);
        assert!(notes.enter().is_none(), "a saída já foi decidida");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stuck_interface_holds_the_exit_only_until_the_deadline() {
        assert_eq!(waited(&leaving()).await, NOTES_LIMIT);

        // O prazo conta do pedido: uma gravação que demorou mais a fechar já o gastou.
        let notes = leaving();
        advance(LONG).await;
        assert_eq!(waited(&notes).await, Duration::ZERO);

        // Um aviso de antes do pedido não vale para ele.
        let notes = Arc::new(LastNotes::default());
        notes.settled();
        notes.leave(NOTES_LIMIT);
        assert_eq!(waited(&notes).await, NOTES_LIMIT);
    }

    #[tokio::test(start_paused = true)]
    async fn an_accepted_save_ends_before_the_exit() {
        for answered in [true, false] {
            let notes = leaving();
            let pass = notes.enter().unwrap();
            if answered {
                notes.settled();
            }
            let saving = async {
                sleep(3 * SECOND).await;
                assert!(notes.enter().is_none(), "depois do prazo");
                sleep(SECOND).await;
                drop(pass);
            };
            let (time, ()) = tokio::join!(waited(&notes), saving);
            assert_eq!(time, 4 * SECOND);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_save_that_never_ends_does_not_hold_the_exit_forever() {
        let notes = leaving();
        let _stuck = notes.enter().unwrap();
        assert!(!notes.finish(5 * SECOND).await);
    }
}
