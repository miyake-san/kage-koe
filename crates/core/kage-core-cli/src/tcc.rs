//! Identidade TCC das CLIs no macOS.
//!
//! O TCC atribui cada acesso protegido ao **processo responsável**. Uma CLI aberta num terminal herda
//! o terminal (Terminal, iTerm, Orca…) como responsável, e então o macOS exige as descrições de uso
//! no Info.plist **do terminal**. Microfone costuma estar lá; Reconhecimento de Fala não: o processo
//! morre com `SIGABRT` (namespace TCC) ao pedir a permissão. Diagnóstico real em 2026-12-07:
//! `responsibleProc: "Orca Agents"`, sem `NSSpeechRecognitionUsageDescription`.
//!
//! [`become_responsible_process`] relança o binário com a flag de *disclaim* de responsabilidade
//! (`responsibility_spawnattrs_setdisclaim`, a mesma usada por Chromium e LLDB): o filho passa a ser
//! o próprio responsável, e o TCC lê o `Info.plist` embutido nele (`__TEXT,__info_plist`, ver
//! `build.rs`). Terminal, argumentos, stdio e Ctrl+C continuam iguais para o usuário.
//!
//! Consequência: as permissões passam a pertencer ao binário. Enquanto ele tiver só a assinatura
//! ad-hoc do linker, cada rebuild muda a identidade e o macOS pergunta de novo; a assinatura
//! persistente `KageKoe Local Dev` (ADR-0003) resolve isso.

/// Variável que marca o processo filho já relançado (evita relançar em loop).
pub const DISCLAIMED_ENV: &str = "KAGE_TCC_DISCLAIMED";

/// Resultado de [`become_responsible_process`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Responsibility {
    /// Este processo já é o responsável (filho relançado, ou plataforma sem TCC): siga normalmente.
    Ready,
    /// O filho rodou e terminou com este código: o pai deve sair com ele.
    ChildExited(i32),
    /// Não foi possível relançar (API ausente ou erro de spawn): siga, sabendo que pedir
    /// permissões novas pode encerrar o processo.
    Unavailable,
}

#[cfg(target_os = "macos")]
pub fn become_responsible_process() -> Responsibility {
    use std::ffi::{CString, OsStr};
    use std::os::unix::ffi::OsStrExt;

    if std::env::var_os(DISCLAIMED_ENV).is_some() {
        return Responsibility::Ready;
    }

    type SetDisclaim =
        unsafe extern "C" fn(*mut libc::posix_spawnattr_t, libc::c_int) -> libc::c_int;
    // SAFETY: dlsym com nome C válido; o símbolo, se existir, tem esta assinatura (spawn_private.h).
    let symbol = unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"responsibility_spawnattrs_setdisclaim".as_ptr(),
        )
    };
    if symbol.is_null() {
        return Responsibility::Unavailable;
    }
    // SAFETY: ponteiro de função não-nulo obtido acima.
    let set_disclaim: SetDisclaim = unsafe { std::mem::transmute(symbol) };

    let Ok(exe) = std::env::current_exe() else {
        return Responsibility::Unavailable;
    };
    let to_c = |s: &OsStr| CString::new(s.as_bytes()).ok();
    let Some(exe_c) = to_c(exe.as_os_str()) else {
        return Responsibility::Unavailable;
    };
    let args: Vec<CString> = std::env::args_os().filter_map(|a| to_c(&a)).collect();
    let mut envs: Vec<CString> = std::env::vars_os()
        .filter_map(|(k, v)| {
            let mut kv = k.as_bytes().to_vec();
            kv.push(b'=');
            kv.extend_from_slice(v.as_bytes());
            CString::new(kv).ok()
        })
        .collect();
    envs.push(CString::new(format!("{DISCLAIMED_ENV}=1")).unwrap());
    let mut argv: Vec<*mut libc::c_char> = args.iter().map(|a| a.as_ptr() as *mut _).collect();
    argv.push(std::ptr::null_mut());
    let mut envp: Vec<*mut libc::c_char> = envs.iter().map(|e| e.as_ptr() as *mut _).collect();
    envp.push(std::ptr::null_mut());

    // SAFETY: atributos inicializados/destruídos em par; argv/envp terminados em NULL e vivos
    // durante o spawn.
    unsafe {
        let mut attr: libc::posix_spawnattr_t = std::mem::zeroed();
        if libc::posix_spawnattr_init(&mut attr) != 0 {
            return Responsibility::Unavailable;
        }
        let mut pid: libc::pid_t = 0;
        let ok = set_disclaim(&mut attr, 1) == 0
            && libc::posix_spawn(
                &mut pid,
                exe_c.as_ptr(),
                std::ptr::null(),
                &attr,
                argv.as_ptr(),
                envp.as_ptr(),
            ) == 0;
        libc::posix_spawnattr_destroy(&mut attr);
        if !ok {
            return Responsibility::Unavailable;
        }
        // Ctrl+C chega ao grupo inteiro: o filho trata e encerra com limpeza; o pai só espera.
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
        let mut status: libc::c_int = 0;
        loop {
            let r = libc::waitpid(pid, &mut status, 0);
            if r == pid {
                break;
            }
            if r == -1 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                return Responsibility::ChildExited(1);
            }
        }
        let code = if libc::WIFEXITED(status) {
            libc::WEXITSTATUS(status)
        } else if libc::WIFSIGNALED(status) {
            128 + libc::WTERMSIG(status)
        } else {
            1
        };
        Responsibility::ChildExited(code)
    }
}

#[cfg(not(target_os = "macos"))]
pub fn become_responsible_process() -> Responsibility {
    Responsibility::Ready
}

/// Atalho para o início do `main`: relança se preciso e encerra o pai com o código do filho.
pub fn ensure_responsible_or_exit() -> Responsibility {
    match become_responsible_process() {
        Responsibility::ChildExited(code) => std::process::exit(code),
        other => other,
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn disclaim_api_exists_on_this_macos() {
        // SAFETY: só consulta a existência do símbolo.
        let sym = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"responsibility_spawnattrs_setdisclaim".as_ptr(),
            )
        };
        assert!(
            !sym.is_null(),
            "responsibility_spawnattrs_setdisclaim ausente neste macOS"
        );
    }
}
