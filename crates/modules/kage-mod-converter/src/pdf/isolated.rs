//! Motor PDF num processo filho encerrável, com timeout e limite de memória (T21; RFC 07,
//! risco #7; ADR-0006).
//!
//! [`render_pdf_isolated`] sobe o worker ([`super::worker::main_stdio`], seja o binário
//! `kage-pdf-worker`, seja o `kage __pdf-worker`), manda um pedido e espera a resposta:
//!
//! - **timeout** ([`PdfWorkerConfig::timeout`], padrão 30 s): estourado, o filho leva `SIGKILL`
//!   (no Windows, `TerminateProcess`), é recolhido com `wait` e o chamador recebe
//!   [`PdfError::Timeout`];
//! - **limite de memória** ([`PdfWorkerConfig::memory_limit_bytes`], padrão 1 GiB):
//!   - **Linux:** `setrlimit(RLIMIT_AS)` no filho, entre o `fork` e o `exec` (limite rígido do
//!     kernel). Uma alocação acima do limite falha; o supervisor trata como
//!     [`PdfError::MemoryLimit`] uma morte por `SIGABRT` (o Rust aborta com `memory allocation
//!     of N bytes failed`) e qualquer pânico, aborto ou erro do worker cuja mensagem fale em
//!     falha de alocação (`memory allocation of`, `capacity overflow`, `out of memory`…). O
//!     filho também recebe `MALLOC_ARENA_MAX=2`, para as arenas da glibc não gastarem espaço de
//!     endereços;
//!   - **macOS** (onde `RLIMIT_AS` não é aplicado pelo kernel): o supervisor mede a memória do
//!     filho a cada [`PdfWorkerConfig::poll_interval`] (padrão 50 ms) com `proc_pid_rusage`
//!     (o maior entre `ri_resident_size`, o RSS, e `ri_phys_footprint`, que inclui a memória
//!     comprimida) e manda `SIGKILL` acima do limite. **O limite não é rígido:** entre duas
//!     medições o worker pode passar do teto pelo que conseguir alocar nesse intervalo (nos
//!     testes, 256 MiB de limite pararam o worker com ~400 MiB medidos);
//!   - **outros sistemas:** sem limite de memória (só o timeout).
//! - **falha, pânico ou morte do worker** viram [`PdfError::WorkerFailed`] ou
//!   [`PdfError::WorkerUnavailable`]; nada disso derruba o chamador.
//!
//! **Um processo por documento.** Cada chamada sobe um worker novo e o encerra no fim: a memória
//! volta inteira ao SO, o interner global de `FileId` do Typst (teto de 65.535 caminhos por
//! processo) recomeça do zero, um pânico não contamina o próximo documento e o limite de memória
//! mede um documento só. O custo é subir o processo e reler as fontes embutidas (~20 ms em
//! `--release`). O worker chama `comemo::evict` depois de cada compilação mesmo assim, para o
//! caso de alguém reaproveitá-lo.
//!
//! Nenhum filho fica órfão: o supervisor sempre mata e recolhe o worker antes de devolver (também
//! num pânico do chamador, pelo `Drop` do guarda), e o próprio worker se encerra se o processo
//! pai desaparecer (vigia do `parent_id()` em todo Unix; no Linux também
//! `prctl(PR_SET_PDEATHSIG, SIGKILL)`, que vale enquanto a thread que chamou
//! [`render_pdf_isolated`] existir, e ela fica bloqueada até o fim da compilação).

use std::ffi::OsString;
use std::io::{BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use super::protocol::{
    decode_error, read_frame, write_frame, Frame, FrameType, ProtocolError, RenderRequest,
    WorkerErrorKind,
};
use super::{render_pdf, PdfError};

/// Timeout padrão de uma compilação isolada.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Limite de memória padrão do worker: 1 GiB.
pub const DEFAULT_MEMORY_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;

/// Intervalo padrão entre duas medições de memória do filho (macOS) e entre duas checagens do
/// prazo.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Quanto o supervisor espera o worker sair sozinho depois de responder.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// Quanto do `stderr` do worker fica guardado para a mensagem de erro (o fim, que é o que
/// interessa num pânico ou aborto).
const STDERR_TAIL_BYTES: usize = 16 * 1024;

/// Textos que indicam falta de memória num pânico, aborto ou erro do worker: o aborto padrão do
/// Rust (`memory allocation of N bytes failed`, que é o que o `RLIMIT_AS` provoca), o pânico de
/// `try_reserve`/`with_capacity` e mensagens comuns de alocadores.
const ALLOC_FAILURE_MARKERS: [&str; 5] = [
    "memory allocation of",
    "capacity overflow",
    "out of memory",
    "failed to allocate",
    "allocation failed",
];

/// Como subir e limitar o worker do PDF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfWorkerConfig {
    /// Executável do worker (`kage-pdf-worker`, ou o próprio `kage`).
    pub program: PathBuf,
    /// Argumentos (para o `kage`: `["__pdf-worker"]`).
    pub args: Vec<OsString>,
    /// Tempo máximo de uma compilação, do `spawn` à resposta.
    pub timeout: Duration,
    /// Teto de memória do worker, em bytes. `None` = sem limite.
    pub memory_limit_bytes: Option<u64>,
    /// Intervalo entre medições de memória (macOS) e checagens do prazo.
    pub poll_interval: Duration,
}

impl PdfWorkerConfig {
    /// Configuração padrão (30 s, 1 GiB, medição a cada 50 ms) para o executável `program`.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            memory_limit_bytes: Some(DEFAULT_MEMORY_LIMIT_BYTES),
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }

    /// Troca os argumentos passados ao worker.
    #[must_use]
    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Troca o timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Troca o limite de memória (`None` = sem limite).
    #[must_use]
    pub fn with_memory_limit(mut self, bytes: Option<u64>) -> Self {
        self.memory_limit_bytes = bytes;
        self
    }

    /// Troca o intervalo de medição (mínimo de 1 ms).
    #[must_use]
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }
}

/// Onde o PDF é compilado.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PdfEngine {
    /// No próprio processo ([`render_pdf`]): sem timeout nem limite de memória. Para testes,
    /// benchmarks e documentos gerados pelo próprio app.
    #[default]
    InProcess,
    /// Num worker encerrável ([`render_pdf_isolated`]).
    Isolated(PdfWorkerConfig),
}

impl PdfEngine {
    /// Compila `source` com os `inputs` no motor escolhido.
    ///
    /// # Erros
    /// Os de [`render_pdf`] e, no modo isolado, os de [`render_pdf_isolated`].
    pub fn render<I, K, V>(&self, source: &str, inputs: I) -> Result<Vec<u8>, PdfError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        match self {
            Self::InProcess => render_pdf(source, inputs),
            Self::Isolated(config) => render_pdf_isolated(source, inputs, config),
        }
    }
}

/// Como [`render_pdf`], mas num processo filho com timeout e limite de memória.
///
/// # Erros
/// - [`PdfError::InvalidInput`], [`PdfError::Compile`] e [`PdfError::Export`], vindos do worker;
/// - [`PdfError::Timeout`] e [`PdfError::MemoryLimit`] quando o worker foi morto;
/// - [`PdfError::WorkerUnavailable`] se o worker não sobe (executável inexistente);
/// - [`PdfError::WorkerFailed`] se ele morre, entra em pânico ou responde fora do protocolo.
pub fn render_pdf_isolated<I, K, V>(
    source: &str,
    inputs: I,
    config: &PdfWorkerConfig,
) -> Result<Vec<u8>, PdfError>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
{
    render_pdf_isolated_with_files(
        source,
        inputs,
        std::iter::empty::<(&str, Vec<u8>)>(),
        config,
    )
}

/// Como [`render_pdf_isolated`], com arquivos extras no sistema de arquivos virtual (ver
/// [`super::render_pdf_with_files`]).
///
/// # Erros
/// Os mesmos de [`render_pdf_isolated`].
pub fn render_pdf_isolated_with_files<I, K, V, F, P>(
    source: &str,
    inputs: I,
    files: F,
    config: &PdfWorkerConfig,
) -> Result<Vec<u8>, PdfError>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
    F: IntoIterator<Item = (P, Vec<u8>)>,
    P: AsRef<str>,
{
    let request = RenderRequest {
        source: source.to_owned(),
        inputs: inputs
            .into_iter()
            .map(|(k, v)| (k.as_ref().to_owned(), v.as_ref().to_owned()))
            .collect(),
        files: files
            .into_iter()
            .map(|(p, data)| (p.as_ref().to_owned(), data))
            .collect(),
    };
    let payload = request
        .encode()
        .map_err(|e| PdfError::InvalidInput(format!("pedido grande demais para o worker: {e}")))?;
    drop(request);
    run_worker(config, payload)
}

/// O que o laço de supervisão observou.
enum Supervision {
    /// O leitor do `stdout` terminou (com um quadro, com EOF ou com erro de protocolo).
    Reply(Result<Option<Frame>, ProtocolError>),
    TimedOut,
    OverMemory(u64),
}

fn run_worker(config: &PdfWorkerConfig, payload: Vec<u8>) -> Result<Vec<u8>, PdfError> {
    let mut command = Command::new(&config.program);
    command
        .args(&config.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    limits::apply(&mut command, config.memory_limit_bytes);

    let mut child = command.spawn().map_err(|error| {
        PdfError::WorkerUnavailable(format!(
            "não foi possível iniciar o worker do PDF `{}`: {error}",
            config.program.display()
        ))
    })?;
    let pid = child.id();
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    // A partir daqui, qualquer saída (inclusive um pânico) mata e recolhe o filho.
    let mut guard = ChildGuard { child: Some(child) };
    let (Some(mut stdin), Some(stdout), Some(stderr)) = (stdin, stdout, stderr) else {
        return Err(PdfError::WorkerFailed(
            "o worker subiu sem os pipes de stdin/stdout/stderr".into(),
        ));
    };

    let helper_error = |error: std::io::Error| {
        PdfError::WorkerFailed(format!("não foi possível criar a thread auxiliar: {error}"))
    };
    // Escrita em thread própria: um pedido maior que o buffer do pipe não trava a supervisão, e o
    // `stdin` fecha logo depois (o worker sai sozinho quando termina de responder).
    let writer = thread::Builder::new()
        .name("kage-pdf-pedido".into())
        .spawn(move || {
            let _ = write_frame(&mut stdin, FrameType::Render, &payload);
        })
        .map_err(helper_error)?;
    let (reply_tx, reply_rx) = mpsc::channel();
    let reader = thread::Builder::new()
        .name("kage-pdf-resposta".into())
        .spawn(move || {
            let mut stdout = BufReader::new(stdout);
            let _ = reply_tx.send(read_frame(&mut stdout));
        })
        .map_err(helper_error)?;
    let stderr_reader = thread::Builder::new()
        .name("kage-pdf-stderr".into())
        .spawn(move || read_tail(stderr, STDERR_TAIL_BYTES))
        .map_err(helper_error)?;

    let supervision = supervise(&reply_rx, config, pid);
    let status = match supervision {
        Supervision::Reply(_) => guard.reap_with_grace(EXIT_GRACE),
        Supervision::TimedOut | Supervision::OverMemory(_) => guard.kill_and_reap(),
    };
    // O filho já foi recolhido: os pipes fecharam e as três threads terminam.
    let _ = writer.join();
    let _ = reader.join();
    let stderr_tail = stderr_reader.join().unwrap_or_default();

    match supervision {
        Supervision::TimedOut => Err(PdfError::Timeout {
            timeout: config.timeout,
            pid,
        }),
        Supervision::OverMemory(observed) => Err(PdfError::MemoryLimit {
            limit_bytes: config.memory_limit_bytes.unwrap_or_default(),
            observed_bytes: Some(observed),
            pid,
        }),
        Supervision::Reply(reply) => interpret_reply(reply, status, &stderr_tail, config, pid),
    }
}

/// Espera a resposta, conferindo o prazo e (no macOS) a memória a cada `poll_interval`.
fn supervise(
    replies: &mpsc::Receiver<Result<Option<Frame>, ProtocolError>>,
    config: &PdfWorkerConfig,
    pid: u32,
) -> Supervision {
    let deadline = Instant::now() + config.timeout;
    let poll = config.poll_interval.max(Duration::from_millis(1));
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Supervision::TimedOut;
        }
        match replies.recv_timeout(poll.min(deadline - now)) {
            Ok(reply) => return Supervision::Reply(reply),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Supervision::Reply(Err(ProtocolError::Truncated))
            }
        }
        if let Some(limit) = config.memory_limit_bytes {
            if let Some(used) = limits::sample_memory(pid) {
                if used > limit {
                    return Supervision::OverMemory(used);
                }
            }
        }
    }
}

fn interpret_reply(
    reply: Result<Option<Frame>, ProtocolError>,
    status: Option<ExitStatus>,
    stderr_tail: &str,
    config: &PdfWorkerConfig,
    pid: u32,
) -> Result<Vec<u8>, PdfError> {
    // Falta de memória sem medição do supervisor: no Linux é o `RLIMIT_AS` que interrompe.
    let memory_error = || {
        config
            .memory_limit_bytes
            .map(|limit_bytes| PdfError::MemoryLimit {
                limit_bytes,
                observed_bytes: None,
                pid,
            })
    };
    let frame = match reply {
        Ok(Some(frame)) => frame,
        // EOF ou quadro truncado: o worker morreu sem responder.
        Ok(None) | Err(ProtocolError::Truncated | ProtocolError::Io(_)) => {
            // No Linux, com `RLIMIT_AS`, o aborto (`SIGABRT`) é a forma normal de a alocação que
            // estoura o limite terminar o worker, mesmo que o `stderr` não diga nada útil.
            let aborted_under_rlimit = cfg!(target_os = "linux") && aborted(status);
            if mentions_allocation_failure(stderr_tail) || aborted_under_rlimit {
                if let Some(error) = memory_error() {
                    return Err(error);
                }
            }
            return Err(PdfError::WorkerFailed(format!(
                "o worker terminou sem responder ({}){}",
                describe_status(status),
                stderr_suffix(stderr_tail)
            )));
        }
        Err(error) => {
            return Err(PdfError::WorkerFailed(format!(
                "resposta inválida do worker: {error}{}",
                stderr_suffix(stderr_tail)
            )))
        }
    };
    match frame.frame_type {
        FrameType::Pdf if frame.payload.starts_with(b"%PDF-") => Ok(frame.payload),
        FrameType::Pdf => Err(PdfError::WorkerFailed(
            "o worker respondeu com bytes que não são um PDF".into(),
        )),
        FrameType::Error => {
            let (kind, message) = decode_error(&frame.payload).map_err(|e| {
                PdfError::WorkerFailed(format!("resposta de erro inválida do worker: {e}"))
            })?;
            // Pânico por falta de memória (em qualquer SO) ou, no Linux, um erro de compilação ou
            // de exportação vindo de um `try_reserve` que o `RLIMIT_AS` fez falhar.
            let may_be_memory = match kind {
                WorkerErrorKind::Panic => true,
                WorkerErrorKind::Compile | WorkerErrorKind::Export => {
                    cfg!(target_os = "linux")
                }
                WorkerErrorKind::InvalidInput | WorkerErrorKind::BadRequest => false,
            };
            if may_be_memory && mentions_allocation_failure(&message) {
                if let Some(error) = memory_error() {
                    return Err(error);
                }
            }
            Err(match kind {
                WorkerErrorKind::InvalidInput => PdfError::InvalidInput(message),
                WorkerErrorKind::Compile => PdfError::Compile(message),
                WorkerErrorKind::Export => PdfError::Export(message),
                WorkerErrorKind::Panic => {
                    PdfError::WorkerFailed(format!("pânico no worker do PDF: {message}"))
                }
                WorkerErrorKind::BadRequest => {
                    PdfError::WorkerFailed(format!("o worker recusou o pedido: {message}"))
                }
            })
        }
        FrameType::Render => Err(PdfError::WorkerFailed(
            "o worker respondeu com um quadro de pedido".into(),
        )),
    }
}

/// O texto (stderr ou mensagem de erro do worker) fala em falha de alocação?
fn mentions_allocation_failure(text: &str) -> bool {
    let lower = text.to_lowercase();
    ALLOC_FAILURE_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

/// O worker terminou por `SIGABRT` (o `abort` do Rust quando uma alocação falha)?
#[cfg(unix)]
fn aborted(status: Option<ExitStatus>) -> bool {
    use std::os::unix::process::ExitStatusExt;
    status.and_then(|s| s.signal()) == Some(libc::SIGABRT)
}

#[cfg(not(unix))]
fn aborted(_status: Option<ExitStatus>) -> bool {
    false
}

fn describe_status(status: Option<ExitStatus>) -> String {
    status.map_or_else(
        || "estado de saída desconhecido".to_owned(),
        |s| s.to_string(),
    )
}

fn stderr_suffix(stderr_tail: &str) -> String {
    let trimmed = stderr_tail.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("; stderr: {trimmed}")
    }
}

/// Lê o `stderr` inteiro, guardando só os últimos `cap` bytes.
fn read_tail(mut stream: impl Read, cap: usize) -> String {
    let mut kept: Vec<u8> = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                kept.extend_from_slice(&buffer[..n]);
                if kept.len() > cap {
                    let excess = kept.len() - cap;
                    kept.drain(..excess);
                }
            }
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

/// Dono do processo filho: garante `kill` + `wait` em qualquer saída (inclusive pânico).
struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    /// `SIGKILL` (ou `TerminateProcess`) e recolhe. Enquanto o filho não é recolhido o pid não pode
    /// ser reaproveitado, então o sinal nunca atinge outro processo.
    fn kill_and_reap(&mut self) -> Option<ExitStatus> {
        let mut child = self.child.take()?;
        let _ = child.kill();
        child.wait().ok()
    }

    /// Dá `grace` para o filho sair sozinho; depois disso, [`Self::kill_and_reap`].
    fn reap_with_grace(&mut self, grace: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + grace;
        if let Some(child) = self.child.as_mut() {
            while Instant::now() < deadline {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        self.child = None;
                        return Some(status);
                    }
                    Ok(None) => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        }
        self.kill_and_reap()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

/// Limites aplicados ao filho e medição de memória, por sistema operacional.
mod limits {
    use std::process::Command;

    /// Linux: `RLIMIT_AS` = limite (sem passar do teto rígido atual), `MALLOC_ARENA_MAX=2` e
    /// `PR_SET_PDEATHSIG = SIGKILL` (o kernel mata o worker se o pai morrer), seguido da
    /// conferência de que o pai não morreu entre o `fork` e o `prctl`.
    /// Unix em geral: `RLIMIT_CORE` = 0 (um aborto por falta de memória não grava um core com o
    /// conteúdo do documento).
    #[cfg(unix)]
    pub(super) fn apply(command: &mut Command, memory_limit: Option<u64>) {
        use std::os::unix::process::CommandExt;

        #[cfg(target_os = "linux")]
        let address_space = memory_limit.map(clamp_to_hard_address_space_limit);
        #[cfg(target_os = "linux")]
        if memory_limit.is_some() {
            command.env("MALLOC_ARENA_MAX", "2");
        }
        #[cfg(not(target_os = "linux"))]
        let _ = memory_limit;
        // Pid deste processo, que será o `getppid()` do filho enquanto este processo viver.
        #[cfg(target_os = "linux")]
        let parent_pid = libc::pid_t::try_from(std::process::id()).ok();

        // SAFETY: o fecho roda no filho entre `fork` e `exec`, onde só funções seguras para
        // sinais assíncronos podem ser chamadas. Ele só chama `setrlimit`, `prctl` e `getppid`
        // (async-signal-safe) com structs e valores na pilha, e `io::Error::last_os_error` /
        // `from_raw_os_error` (só leem ou guardam um número, sem alocar); não toca em locks nem
        // no alocador.
        unsafe {
            command.pre_exec(move || {
                let no_core = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::setrlimit(libc::RLIMIT_CORE, &no_core) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                #[cfg(target_os = "linux")]
                {
                    // O `prctl` lê o 2º argumento como `unsigned long`: passa o sinal já nesse
                    // tamanho, não como `int` numa posição variádica.
                    const PARENT_DEATH_SIGNAL: libc::c_ulong = libc::SIGKILL as libc::c_ulong;
                    if libc::prctl(libc::PR_SET_PDEATHSIG, PARENT_DEATH_SIGNAL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // Se o pai morreu antes do `prctl`, o sinal nunca viria: não sobe o worker.
                    if let Some(parent) = parent_pid {
                        if libc::getppid() != parent {
                            return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                        }
                    }
                }
                #[cfg(target_os = "linux")]
                if let Some(limit) = address_space {
                    let rlim = libc::rlimit {
                        rlim_cur: limit,
                        rlim_max: limit,
                    };
                    if libc::setrlimit(libc::RLIMIT_AS, &rlim) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }

    #[cfg(not(unix))]
    pub(super) fn apply(_command: &mut Command, _memory_limit: Option<u64>) {}

    /// Converte o limite para `rlim_t` (32 bits no Linux de 32 bits: satura no máximo, que lá
    /// equivale a "sem limite", acima de todo o espaço de endereços) e não pede mais espaço de
    /// endereços do que o teto rígido herdado permite (isso falharia com `EPERM` no filho).
    #[cfg(target_os = "linux")]
    fn clamp_to_hard_address_space_limit(limit: u64) -> libc::rlim_t {
        let limit = libc::rlim_t::try_from(limit).unwrap_or(libc::rlim_t::MAX);
        let mut current = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `getrlimit` só escreve na struct apontada, que é válida e do tipo certo.
        let ok = unsafe { libc::getrlimit(libc::RLIMIT_AS, &mut current) } == 0;
        if ok && current.rlim_max != libc::RLIM_INFINITY {
            limit.min(current.rlim_max)
        } else {
            limit
        }
    }

    /// Memória do filho em bytes: o maior entre o RSS (`ri_resident_size`) e o
    /// `ri_phys_footprint` (inclui a memória comprimida, que não aparece no RSS).
    #[cfg(target_os = "macos")]
    pub(super) fn sample_memory(pid: u32) -> Option<u64> {
        let pid = libc::c_int::try_from(pid).ok()?;
        let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
        // SAFETY: o buffer tem o tamanho e o alinhamento de `rusage_info_v2`, que é o que o flavor
        // `RUSAGE_INFO_V2` escreve; a API recebe o ponteiro como `*mut rusage_info_t`.
        let rc = unsafe {
            libc::proc_pid_rusage(
                pid,
                libc::RUSAGE_INFO_V2,
                info.as_mut_ptr().cast::<libc::rusage_info_t>(),
            )
        };
        if rc != 0 {
            return None;
        }
        // SAFETY: a struct foi zerada (todos os campos são inteiros, zero é válido) e preenchida
        // pela chamada bem-sucedida acima.
        let info = unsafe { info.assume_init() };
        Some(info.ri_resident_size.max(info.ri_phys_footprint))
    }

    /// Fora do macOS o supervisor não mede: no Linux o limite é do kernel (`RLIMIT_AS`).
    #[cfg(not(target_os = "macos"))]
    pub(super) fn sample_memory(_pid: u32) -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_follow_the_task() {
        let config = PdfWorkerConfig::new("/bin/kage-pdf-worker");
        assert_eq!(config.timeout, Duration::from_secs(30));
        assert_eq!(config.memory_limit_bytes, Some(1024 * 1024 * 1024));
        assert_eq!(config.poll_interval, Duration::from_millis(50));
        assert!(config.args.is_empty());
        let custom = config
            .with_args(["__pdf-worker"])
            .with_timeout(Duration::from_secs(2))
            .with_memory_limit(None)
            .with_poll_interval(Duration::from_millis(10));
        assert_eq!(custom.args, vec![OsString::from("__pdf-worker")]);
        assert_eq!(custom.timeout, Duration::from_secs(2));
        assert_eq!(custom.memory_limit_bytes, None);
        assert_eq!(custom.poll_interval, Duration::from_millis(10));
    }

    #[test]
    fn read_tail_keeps_only_the_end() {
        let data = "a".repeat(10_000) + "FIM";
        let tail = read_tail(data.as_bytes(), 8);
        assert_eq!(tail, "aaaaaFIM");
    }

    #[test]
    fn dead_worker_with_alloc_failure_on_stderr_is_a_memory_error() {
        let config = PdfWorkerConfig::new("x");
        let err = interpret_reply(
            Ok(None),
            None,
            "memory allocation of 16777216 bytes failed\n",
            &config,
            7,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            PdfError::MemoryLimit {
                observed_bytes: None,
                pid: 7,
                ..
            }
        ));
        // Sem limite configurado, a mesma morte é só uma falha do worker.
        let unlimited = config.with_memory_limit(None);
        let err = interpret_reply(
            Ok(None),
            None,
            "memory allocation of 1 bytes failed",
            &unlimited,
            7,
        )
        .unwrap_err();
        assert!(matches!(err, PdfError::WorkerFailed(_)));
    }

    fn error_frame(kind: WorkerErrorKind, message: &str) -> Frame {
        Frame {
            frame_type: FrameType::Error,
            payload: super::super::protocol::encode_error(kind, message),
        }
    }

    #[test]
    fn allocation_panic_reply_is_a_memory_error_only_with_a_limit() {
        let config = PdfWorkerConfig::new("x");
        for message in [
            "capacity overflow",
            "memory allocation of 8 bytes failed",
            "Out Of Memory",
        ] {
            let reply = Ok(Some(error_frame(WorkerErrorKind::Panic, message)));
            assert!(
                matches!(
                    interpret_reply(reply, None, "", &config, 3),
                    Err(PdfError::MemoryLimit { pid: 3, .. })
                ),
                "{message}"
            );
        }
        let other_panic = Ok(Some(error_frame(
            WorkerErrorKind::Panic,
            "index out of bounds",
        )));
        assert!(matches!(
            interpret_reply(other_panic, None, "", &config, 3),
            Err(PdfError::WorkerFailed(_))
        ));
        let unlimited = config.with_memory_limit(None);
        let reply = Ok(Some(error_frame(
            WorkerErrorKind::Panic,
            "capacity overflow",
        )));
        assert!(matches!(
            interpret_reply(reply, None, "", &unlimited, 3),
            Err(PdfError::WorkerFailed(_))
        ));
    }

    #[test]
    fn allocation_compile_error_is_a_memory_error_only_on_linux() {
        let config = PdfWorkerConfig::new("x");
        let reply = Ok(Some(error_frame(
            WorkerErrorKind::Compile,
            "- memory allocation failed",
        )));
        let result = interpret_reply(reply, None, "", &config, 4);
        if cfg!(target_os = "linux") {
            assert!(
                matches!(result, Err(PdfError::MemoryLimit { .. })),
                "{result:?}"
            );
        } else {
            assert!(matches!(result, Err(PdfError::Compile(_))), "{result:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn silent_sigabrt_is_a_memory_error_only_on_linux() {
        use std::os::unix::process::ExitStatusExt;
        // Estado de espera de um processo morto por sinal: o número do sinal nos bits baixos.
        let aborted_status = ExitStatus::from_raw(libc::SIGABRT);
        assert!(aborted(Some(aborted_status)));
        assert!(!aborted(Some(ExitStatus::from_raw(0))));
        assert!(!aborted(None));

        let config = PdfWorkerConfig::new("x");
        let result = interpret_reply(Ok(None), Some(aborted_status), "", &config, 5);
        if cfg!(target_os = "linux") {
            assert!(
                matches!(result, Err(PdfError::MemoryLimit { .. })),
                "{result:?}"
            );
        } else {
            assert!(
                matches!(result, Err(PdfError::WorkerFailed(_))),
                "{result:?}"
            );
        }
    }

    #[test]
    fn non_pdf_payload_is_rejected() {
        let config = PdfWorkerConfig::new("x");
        let frame = Frame {
            frame_type: FrameType::Pdf,
            payload: b"<html>".to_vec(),
        };
        assert!(matches!(
            interpret_reply(Ok(Some(frame)), None, "", &config, 1),
            Err(PdfError::WorkerFailed(_))
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn memory_sample_of_the_current_process_is_plausible() {
        let used = limits::sample_memory(std::process::id()).expect("medição do próprio processo");
        assert!(used > 1024 * 1024, "RSS implausível: {used}");
    }
}
