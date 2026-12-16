//! Binário `kage-worker-stt`: lê quadros do `stdin`, escreve respostas no `stdout`.
//!
//! Uso (normalmente quem chama é o `WhisperWorkerProvider`, não uma pessoa):
//!
//! ```text
//! kage-worker-stt --engine <whisper|fake> [--idle-shutdown-ms <N>] [--fake-behavior <nome>]
//! ```
//!
//! - `--idle-shutdown-ms`: encerra depois de N ms sem pedidos (0 ou ausente = nunca).
//! - `--fake-behavior`: só com `--engine fake` (testes).
//!
//! Códigos de saída: 0 = saída limpa (`Shutdown`, `stdin` fechado ou ociosidade); 1 = erro de
//! protocolo ou de I/O; 2 = argumentos inválidos.

use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use kage_worker_protocol::InitParams;
use kage_worker_stt::engine::{EngineFactory, SttEngine};
use kage_worker_stt::fake::{FakeBehavior, FakeEngine, MangleResponses};
use kage_worker_stt::server::{serve, ExitReason, ServerConfig};

/// Motor Whisper real: só no binário (a biblioteca do worker não o expõe), atrás da feature
/// `whisper`, desligada por padrão.
#[cfg(feature = "whisper")]
mod whisper;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineKind {
    Whisper,
    Fake,
}

struct Args {
    engine: EngineKind,
    idle_shutdown: Option<Duration>,
    fake_behavior: FakeBehavior,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut engine = None;
    let mut idle_shutdown = None;
    let mut fake_behavior = FakeBehavior::Normal;
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| format!("`{name}` exige um valor"))
        };
        match arg.as_str() {
            "--engine" => {
                engine = Some(match value("--engine")?.as_str() {
                    "whisper" => EngineKind::Whisper,
                    "fake" => EngineKind::Fake,
                    other => return Err(format!("motor desconhecido `{other}` (whisper, fake)")),
                });
            }
            "--idle-shutdown-ms" => {
                let ms: u64 = value("--idle-shutdown-ms")?
                    .parse()
                    .map_err(|_| "`--idle-shutdown-ms` exige um inteiro".to_string())?;
                idle_shutdown = (ms > 0).then(|| Duration::from_millis(ms));
            }
            "--fake-behavior" => {
                fake_behavior = value("--fake-behavior")?.parse()?;
            }
            other => return Err(format!("argumento desconhecido `{other}`")),
        }
    }
    Ok(Args {
        engine: engine.ok_or_else(|| "falta `--engine <whisper|fake>`".to_string())?,
        idle_shutdown,
        fake_behavior,
    })
}

fn engine_factory(kind: EngineKind, fake_behavior: FakeBehavior) -> EngineFactory {
    match kind {
        EngineKind::Fake => Box::new(move |params: &InitParams| {
            FakeEngine::load(params, fake_behavior).map(|e| Box::new(e) as Box<dyn SttEngine>)
        }),
        #[cfg(feature = "whisper")]
        EngineKind::Whisper => Box::new(|params: &InitParams| {
            whisper::WhisperEngine::load(params).map(|e| Box::new(e) as Box<dyn SttEngine>)
        }),
        #[cfg(not(feature = "whisper"))]
        EngineKind::Whisper => Box::new(|_: &InitParams| {
            Err(kage_worker_stt::engine::EngineError::fatal(
                "este kage-worker-stt foi compilado sem a feature `whisper` \
                 (cargo build -p kage-worker-stt --features whisper)",
            ))
        }),
    }
}

/// Entrega o `stdout` original só ao protocolo e aponta o fd 1 para o `stderr`.
///
/// O whisper.cpp e o ggml escrevem no fd 1 com `printf` (o `whisper-rs` avisa: "you will still get
/// things printing to stdout"). Se isso caísse no pipe do protocolo, corromperia os quadros. Com
/// `dup`/`dup2`, qualquer coisa que escreva no fd 1 vai para o `stderr`, e o protocolo usa uma cópia
/// privada do pipe original.
#[cfg(unix)]
fn protocol_output() -> std::io::Result<Box<dyn Write + Send>> {
    use std::fs::File;
    use std::os::fd::FromRawFd;

    // SAFETY: `dup(1)` só lê o fd 1, que o processo recebeu aberto do pai; o resultado é validado.
    let protocol_fd = unsafe { libc::dup(1) };
    if protocol_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: ambos os fds (2 e 1) existem; `dup2` fecha o fd 1 antigo e o aponta para o `stderr`.
    // O pipe original continua vivo em `protocol_fd`.
    if unsafe { libc::dup2(2, 1) } < 0 {
        let error = std::io::Error::last_os_error();
        // SAFETY: `protocol_fd` foi criado acima e ainda não tem dono; fechar evita vazar o fd.
        unsafe { libc::close(protocol_fd) };
        return Err(error);
    }
    // SAFETY: `protocol_fd` é um fd válido e exclusivo (acabou de ser criado por `dup`); o `File`
    // passa a ser o único dono e o fecha no `Drop`.
    Ok(Box::new(unsafe { File::from_raw_fd(protocol_fd) }))
}

#[cfg(not(unix))]
fn protocol_output() -> std::io::Result<Box<dyn Write + Send>> {
    Ok(Box::new(std::io::stdout()))
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("kage-worker-stt: {message}");
            return ExitCode::from(2);
        }
    };

    let output = match protocol_output() {
        Ok(output) => output,
        Err(error) => {
            eprintln!("kage-worker-stt: não consegui isolar o stdout do protocolo: {error}");
            return ExitCode::from(1);
        }
    };
    let output: Box<dyn Write> = if args.fake_behavior == FakeBehavior::CorruptResponse {
        Box::new(MangleResponses::new(output))
    } else {
        output
    };

    let config = ServerConfig {
        idle_shutdown: args.idle_shutdown,
    };
    match serve(
        std::io::stdin(),
        output,
        engine_factory(args.engine, args.fake_behavior),
        config,
    ) {
        Ok(ExitReason::IdleTimeout) => {
            eprintln!("kage-worker-stt: encerrando por ociosidade (devolvendo a memória ao SO)");
            ExitCode::SUCCESS
        }
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("kage-worker-stt: erro de protocolo: {error}");
            ExitCode::from(1)
        }
    }
}
