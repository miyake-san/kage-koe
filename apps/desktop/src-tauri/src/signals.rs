//! `SIGTERM`, que o `install-macos.sh` manda para o app se fechar antes da troca. Sem tratá-lo, o
//! processo morreria na hora, no meio da gravação.

use std::io;

use tokio::signal::unix::{signal, SignalKind};

/// Chama `ask` a cada `SIGTERM`, numa thread própria. Ao voltar, o sinal já não mata o processo.
pub fn on_terminate(ask: impl Fn() + Send + 'static) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?;
    let mut terminate = {
        let _inside = runtime.enter();
        signal(SignalKind::terminate())?
    };
    std::thread::Builder::new()
        .name("kage-signals".into())
        .spawn(move || {
            runtime.block_on(async {
                while terminate.recv().await.is_some() {
                    ask();
                }
            });
        })?;
    Ok(())
}
