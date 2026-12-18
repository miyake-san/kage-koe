//! Diagnóstico da identidade TCC (não pede nenhuma permissão).
//!
//! ```bash
//! cargo run -p kage-core-cli --example tcc_check
//! ```
//! Mostra quem o macOS considera o "processo responsável" antes e depois do relançamento com
//! *disclaim* (`src/tcc.rs`). Esperado: no filho, o responsável é o próprio processo.

#[cfg(target_os = "macos")]
fn responsible_for(pid: libc::pid_t) -> Option<libc::pid_t> {
    type GetResponsible = unsafe extern "C" fn(libc::pid_t) -> libc::pid_t;
    // SAFETY: só resolve e chama uma função de consulta, se existir.
    unsafe {
        let sym = libc::dlsym(
            libc::RTLD_DEFAULT,
            c"responsibility_get_pid_responsible_for_pid".as_ptr(),
        );
        (!sym.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, GetResponsible>(sym)(pid))
    }
}

#[cfg(target_os = "macos")]
fn main() {
    // SAFETY: getpid não tem pré-condições.
    let pid = unsafe { libc::getpid() };
    let disclaimed = std::env::var_os(kage_core_cli::tcc::DISCLAIMED_ENV).is_some();
    println!(
        "{} pid={pid} responsável={:?}",
        if disclaimed { "filho" } else { "pai  " },
        responsible_for(pid)
    );
    if disclaimed {
        let ok = responsible_for(pid) == Some(pid);
        println!(
            "  {} o filho é o próprio responsável no TCC",
            if ok { "✓" } else { "✗" }
        );
        std::process::exit(if ok { 0 } else { 3 });
    }
    match kage_core_cli::tcc::become_responsible_process() {
        kage_core_cli::tcc::Responsibility::ChildExited(code) => {
            println!("pai: filho terminou com código {code}");
            std::process::exit(code);
        }
        other => println!("pai: {other:?}"),
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("Só se aplica ao macOS.");
}
