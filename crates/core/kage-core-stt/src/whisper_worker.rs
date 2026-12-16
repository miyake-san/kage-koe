//! Cliente do `kage-worker-stt`: sobe o worker Whisper como processo filho e implementa
//! [`SttProvider`] (RFC 02 §4.1, ADR-0006).
//!
//! Ciclo de vida:
//! 1. **Spawn preguiçoso:** nenhum processo existe até o primeiro pedido. O cliente envia `Init`
//!    (carrega o modelo) e espera `Ready`.
//! 2. **Um pedido por vez:** um `Mutex` serializa as chamadas (um modelo, uma inferência).
//! 3. **Ociosidade:** o próprio worker sai depois de `idle_shutdown` sem pedidos e devolve a
//!    RAM/VRAM ao SO. No pedido seguinte o cliente percebe (`try_wait`) e sobe outro. Se o worker
//!    sair no exato instante do envio, o cliente refaz o pedido uma vez num worker novo.
//! 4. **Falhas:** timeout por pedido, morte do processo, quadro corrompido ou resposta fora de ordem
//!    matam o filho (SIGTERM e, passada a tolerância, SIGKILL) e viram [`ProviderFailure`]:
//!    `Transient` para o `ResilientRouter`; worker que não sobe ou modelo que não carrega viram
//!    `Unavailable` (ver [`WorkerError`]).
//! 5. **`Drop`:** o filho nunca fica órfão. O `Drop` manda SIGTERM e uma thread curta escala para
//!    SIGKILL se necessário.
//!
//! O áudio já está em disco antes de chegar aqui (anti-perda); este módulo só transcreve.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use kage_core_bus::TranscriptSegment;
use kage_core_router::ProviderFailure;
use kage_worker_stt::protocol::{
    ErrorKind, FrameHeader, InitParams, Message, ProtocolError, TranscribeRequest, WorkerSegment,
    HEADER_LEN, MAX_PAYLOAD_BYTES,
};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::models::ModelCatalogEntry;
use crate::{SttLocality, SttProvider, SttRequest};

/// Identificador do provedor no roteador e nos `TranscriptSegment`.
pub const WHISPER_WORKER_PROVIDER_ID: &str = "whisper-worker";

/// Motor padrão passado ao binário (`--engine whisper`).
pub const ENGINE_WHISPER: &str = "whisper";

/// Idioma, em ISO-639-1 (ou 639-3 quando não há de duas letras), aceitos pelo Whisper multilíngue.
const WHISPER_LANGUAGES: &[&str] = &[
    "en", "zh", "de", "es", "ru", "ko", "fr", "ja", "pt", "tr", "pl", "ca", "nl", "ar", "sv", "it",
    "id", "hi", "fi", "vi", "he", "uk", "el", "ms", "cs", "ro", "da", "hu", "ta", "no", "th", "ur",
    "hr", "bg", "lt", "la", "mi", "ml", "cy", "sk", "te", "fa", "lv", "bn", "sr", "az", "sl", "kn",
    "et", "mk", "br", "eu", "is", "hy", "ne", "mn", "bs", "kk", "sq", "sw", "gl", "mr", "pa", "si",
    "km", "sn", "yo", "so", "af", "oc", "ka", "be", "tg", "sd", "gu", "am", "yi", "lo", "uz", "fo",
    "ht", "ps", "tk", "nn", "mt", "sa", "lb", "my", "bo", "tl", "mg", "as", "tt", "haw", "ln",
    "ha", "ba", "jw", "su", "yue",
];

/// Sub-etiqueta primária de um locale (`"pt-BR"` → `"pt"`), em minúsculas.
fn primary_language(locale: &str) -> Option<String> {
    let primary = locale.split(['-', '_']).next()?.trim().to_ascii_lowercase();
    (!primary.is_empty()).then_some(primary)
}

/// O idioma de `locale` é um dos que o Whisper conhece (devolve o código para o worker).
fn whisper_language(locale: &str) -> Option<String> {
    primary_language(locale).filter(|code| WHISPER_LANGUAGES.contains(&code.as_str()))
}

/// Falhas ao montar a configuração a partir do catálogo.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum WhisperConfigError {
    #[error("`{0}` não é um modelo whisper (engine diferente de `whisper`)")]
    NotWhisper(String),
    #[error("modelo `{0}` sem SHA-256 no catálogo: pesos sem verificação jamais vão ao worker")]
    MissingSha256(String),
    #[error("modelo `{0}` deve ter exatamente um artefato (o `.bin` ggml)")]
    UnexpectedArtifacts(String),
}

/// Confere que a entrada do catálogo serve para o Whisper: engine `whisper`, um artefato e SHA-256
/// presente (64 dígitos hexadecimais). RFC 02 §4.6: "pesos sem verificação SHA-256 jamais são
/// carregados pelo worker". Diferente do `silero-vad-v5` (TOFU), o Whisper não aceita `sha256 = None`.
pub fn validate_whisper_entry(entry: &ModelCatalogEntry) -> Result<(), WhisperConfigError> {
    if entry.engine != ENGINE_WHISPER {
        return Err(WhisperConfigError::NotWhisper(entry.id.clone()));
    }
    let [artifact] = entry.artifacts.as_slice() else {
        return Err(WhisperConfigError::UnexpectedArtifacts(entry.id.clone()));
    };
    let valid_sha = artifact
        .sha256
        .as_deref()
        .is_some_and(|sha| sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()));
    if !valid_sha {
        return Err(WhisperConfigError::MissingSha256(entry.id.clone()));
    }
    Ok(())
}

/// Configuração do provedor.
#[derive(Debug, Clone)]
pub struct WhisperWorkerConfig {
    /// Caminho do binário `kage-worker-stt`.
    pub worker_binary: PathBuf,
    /// Arquivo `ggml-*.bin` (já baixado e verificado pelo `ModelManager`).
    pub model_path: PathBuf,
    /// Idioma padrão (ISO-639-1). `None` = detecção automática; o `language_hint` de cada
    /// `SttRequest` tem precedência.
    pub language: Option<String>,
    /// O worker sai sozinho depois deste tempo sem pedidos (RFC 02: 90 s). `None` = nunca.
    pub idle_shutdown: Option<Duration>,
    /// Tempo máximo para carregar o modelo (`Init` → `Ready`). O primeiro carregamento com CoreML
    /// compila o encoder e pode levar minutos.
    pub init_timeout: Duration,
    /// Parte fixa do prazo por pedido de transcrição (ver [`WhisperWorkerConfig::request_deadline`]).
    pub request_timeout_base: Duration,
    /// Parte proporcional: segundos de prazo por segundo de áudio (duração real do PCM). Whisper
    /// large em CPU lenta pode ficar perto de 1x; o padrão 2,0 dá folga. `0.0` = prazo fixo.
    pub request_timeout_factor: f64,
    /// Teto do prazo por pedido, qualquer que seja a duração do áudio.
    pub request_timeout_max: Duration,
    /// Espera entre SIGTERM e SIGKILL.
    pub terminate_grace: Duration,
    /// Valor de `--engine` (`"whisper"`; `"fake"` nos testes).
    pub engine: String,
    /// Argumentos extras para o worker (`--fake-behavior …` nos testes).
    pub extra_args: Vec<OsString>,
}

impl WhisperWorkerConfig {
    pub fn new(worker_binary: impl Into<PathBuf>, model_path: impl Into<PathBuf>) -> Self {
        Self {
            worker_binary: worker_binary.into(),
            model_path: model_path.into(),
            language: None,
            idle_shutdown: Some(Duration::from_secs(90)),
            init_timeout: Duration::from_secs(300),
            request_timeout_base: Duration::from_secs(30),
            request_timeout_factor: 2.0,
            request_timeout_max: Duration::from_secs(3_600),
            terminate_grace: Duration::from_secs(2),
            engine: ENGINE_WHISPER.to_string(),
            extra_args: Vec::new(),
        }
    }

    /// Prazo de um pedido: `base + duração_do_áudio × fator`, limitado a `request_timeout_max`.
    /// Estourou: o worker é morto. Fator negativo ou não finito conta como 0.
    pub fn request_deadline(&self, audio: Duration) -> Duration {
        let factor = if self.request_timeout_factor.is_finite() {
            self.request_timeout_factor.max(0.0)
        } else {
            0.0
        };
        let max = self.request_timeout_max;
        // `try_from_secs_f64` evita pânico com valores gigantes; acima do teto vale o teto.
        let scaled = Duration::try_from_secs_f64(audio.as_secs_f64() * factor).unwrap_or(max);
        self.request_timeout_base.saturating_add(scaled).min(max)
    }

    /// Monta a configuração a partir de uma entrada do catálogo (`<models_dir>/<id>/<arquivo>`).
    /// Recusa entradas que não sejam Whisper ou que não tenham SHA-256.
    pub fn from_catalog_entry(
        entry: &ModelCatalogEntry,
        models_dir: &Path,
        worker_binary: impl Into<PathBuf>,
    ) -> Result<Self, WhisperConfigError> {
        validate_whisper_entry(entry)?;
        let artifact = &entry.artifacts[0];
        let model_path = models_dir.join(&entry.id).join(&artifact.filename);
        Ok(Self::new(worker_binary, model_path))
    }
}

/// Falha na conversa com o worker. A conversão para [`ProviderFailure`] (via `From`) separa o que
/// vale repetir do que não vale:
///
/// | Erro | `ProviderFailure` | Razão |
/// |---|---|---|
/// | `Disconnected`, `Timeout`, `Protocol`, `Unexpected`, `Io`, `Reported(Retryable)`, `Spawn` (exceto `NotFound`/`PermissionDenied`) | `Transient` | o roteador repete com *backoff* ou faz failover |
/// | `Reported(Fatal)` (modelo ausente, Metal/OOM no `Init`, quadro inválido) | `Unavailable` com mensagem clara | provedor local indisponível: failover imediato, sem retry no mesmo provedor nesta requisição; no circuito conta como falha comum, sem o bloqueio de 10 min de `Auth` (o modelo pode ser baixado a qualquer momento) |
/// | `Spawn` com `NotFound` ou `PermissionDenied` (binário do worker inexistente ou sem permissão de execução) | `Unavailable` | worker que não sobe (instalação quebrada): repetir não adianta |
/// | `Reported(InvalidRequest)` | `InvalidRequest` | o pedido é que está errado; nenhum outro provedor o aceitaria |
#[derive(Debug, Error)]
pub enum WorkerError {
    #[error("não consegui iniciar o worker `{path}`: {source}")]
    Spawn { path: String, source: io::Error },
    #[error("o worker encerrou a conexão")]
    Disconnected,
    #[error("tempo esgotado ({0:?}) esperando o worker")]
    Timeout(Duration),
    #[error("protocolo do worker inválido: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("resposta inesperada do worker: {0}")]
    Unexpected(String),
    #[error("falha de I/O com o worker: {0}")]
    Io(io::Error),
    #[error("worker recusou o pedido ({kind:?}): {message}")]
    Reported { kind: ErrorKind, message: String },
}

impl WorkerError {
    /// O worker respondeu com um quadro `Error` válido: o processo segue saudável.
    fn is_reported(&self) -> bool {
        matches!(self, Self::Reported { .. })
    }

    /// A conexão caiu (EOF ou pipe quebrado): candidato a respawn transparente.
    fn is_connection_lost(&self) -> bool {
        matches!(self, Self::Disconnected)
    }
}

impl From<WorkerError> for ProviderFailure {
    fn from(error: WorkerError) -> Self {
        let message = error.to_string();
        match error {
            // O binário do worker não existe ou não pode ser executado (instalação quebrada): o
            // worker não sobe, e repetir não adianta.
            WorkerError::Spawn { source, .. }
                if matches!(
                    source.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                ProviderFailure::Unavailable(format!("worker indisponível: {message}"))
            }
            WorkerError::Reported {
                kind: ErrorKind::Fatal,
                message,
            } => ProviderFailure::Unavailable(format!(
                "modelo Whisper indisponível: {message}; rode `kage-core models download <id>` \
                 e confira a RAM/Metal"
            )),
            WorkerError::Reported {
                kind: ErrorKind::InvalidRequest,
                ..
            } => ProviderFailure::InvalidRequest(message),
            _ => ProviderFailure::Transient(message),
        }
    }
}

/// `--idle-shutdown-ms` do worker: 0 significa "nunca", então um prazo menor que 1 ms (inclusive
/// `Duration::ZERO`) é arredondado para 1 ms em vez de desligar a ociosidade sem querer.
fn idle_shutdown_arg_ms(idle: Duration) -> u64 {
    u64::try_from(idle.as_millis()).unwrap_or(u64::MAX).max(1)
}

/// Erros de pipe quebrado viram `Disconnected` (o worker morreu); o resto é `Io`.
fn map_io(error: io::Error) -> WorkerError {
    match error.kind() {
        io::ErrorKind::BrokenPipe
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::UnexpectedEof => WorkerError::Disconnected,
        _ => WorkerError::Io(error),
    }
}

async fn write_frame(stdin: &mut ChildStdin, message: &Message) -> Result<(), WorkerError> {
    let frame = message.encode()?;
    stdin.write_all(&frame).await.map_err(map_io)?;
    stdin.flush().await.map_err(map_io)
}

async fn read_frame(stdout: &mut BufReader<ChildStdout>) -> Result<Message, WorkerError> {
    let mut header = [0u8; HEADER_LEN];
    // EOF antes de qualquer byte do quadro: o worker morreu ou saiu.
    stdout.read_exact(&mut header).await.map_err(map_io)?;
    // Valida tipo e tamanho ANTES de alocar o payload.
    let parsed = FrameHeader::parse(header)?;
    let mut payload = Vec::with_capacity(parsed.payload_len.min(64 * 1024));
    let read = (&mut *stdout)
        .take(parsed.payload_len as u64)
        .read_to_end(&mut payload)
        .await
        .map_err(map_io)?;
    if read != parsed.payload_len {
        return Err(WorkerError::Protocol(ProtocolError::Truncated));
    }
    Ok(Message::decode(parsed.message_type, &payload)?)
}

/// Processo filho do worker, já inicializado (`Ready`).
struct WorkerProcess {
    /// `Option` para o `Drop` poder mover o `Child` para a thread que garante o encerramento.
    child: Option<Child>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    /// `true` entre o envio de um pedido e a resposta completa. Se a *future* for cancelada nesse
    /// intervalo o fluxo fica fora de sincronia; o próximo pedido descarta o processo.
    in_flight: bool,
    terminate_grace: Duration,
}

impl WorkerProcess {
    async fn spawn(config: &WhisperWorkerConfig) -> Result<Self, WorkerError> {
        let mut command = Command::new(&config.worker_binary);
        command.arg("--engine").arg(&config.engine);
        if let Some(idle) = config.idle_shutdown {
            command
                .arg("--idle-shutdown-ms")
                .arg(idle_shutdown_arg_ms(idle).to_string());
        }
        command
            .args(&config.extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Os logs do worker (e do whisper.cpp) vão para o `stderr` do pai.
            .stderr(Stdio::inherit())
            // Rede de segurança: se o `Drop` não rodar, o runtime ainda mata o filho.
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|source| WorkerError::Spawn {
            path: config.worker_binary.display().to_string(),
            source,
        })?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            terminate_in_background(child, config.terminate_grace);
            return Err(WorkerError::Unexpected(
                "o filho não expôs stdin/stdout".to_string(),
            ));
        };
        let mut process = Self {
            child: Some(child),
            stdin,
            stdout: BufReader::new(stdout),
            in_flight: false,
            terminate_grace: config.terminate_grace,
        };
        // Se o `Init` falhar, `process` sai de escopo e o `Drop` mata o filho.
        process.init(config).await?;
        Ok(process)
    }

    async fn init(&mut self, config: &WhisperWorkerConfig) -> Result<(), WorkerError> {
        let model_path = config
            .model_path
            .to_str()
            .ok_or_else(|| WorkerError::Reported {
                kind: ErrorKind::Fatal,
                message: "o caminho do modelo não é UTF-8".to_string(),
            })?
            .to_string();
        let init = Message::Init(InitParams {
            model_path,
            language: config.language.as_deref().and_then(whisper_language),
        });
        let reply = timeout(
            config.init_timeout,
            round_trip(&mut self.stdin, &mut self.stdout, &init),
        )
        .await
        .map_err(|_| WorkerError::Timeout(config.init_timeout))??;
        match reply {
            Message::Ready { .. } => Ok(()),
            Message::Error { kind, message, .. } => Err(WorkerError::Reported { kind, message }),
            other => Err(WorkerError::Unexpected(format!(
                "esperava Ready, veio {:?}",
                other.message_type()
            ))),
        }
    }

    /// O processo já saiu (idle shutdown, crash ou kill externo)?
    fn has_exited(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => !matches!(child.try_wait(), Ok(None)),
            None => true,
        }
    }

    fn pid(&self) -> Option<u32> {
        self.child.as_ref().and_then(Child::id)
    }

    /// Pede `Shutdown` e espera a saída limpa; o `Drop` escala para SIGTERM/SIGKILL se travar.
    async fn shutdown_gracefully(mut self) {
        let _ = timeout(
            Duration::from_secs(1),
            write_frame(&mut self.stdin, &Message::Shutdown),
        )
        .await;
        if let Some(child) = self.child.as_mut() {
            if timeout(self.terminate_grace, child.wait()).await.is_ok() {
                // Saiu e foi reapado: nada mais a fazer no `Drop`.
                self.child = None;
            }
        }
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            terminate_in_background(child, self.terminate_grace);
        }
    }
}

/// Envia um quadro e lê exatamente uma resposta.
async fn round_trip(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    message: &Message,
) -> Result<Message, WorkerError> {
    write_frame(stdin, message).await?;
    read_frame(stdout).await
}

#[cfg(unix)]
fn request_terminate(child: &mut Child) {
    if let Some(pid) = child.id().and_then(|pid| libc::pid_t::try_from(pid).ok()) {
        // SAFETY: `child.id()` só devolve `Some` enquanto o filho não foi reapado, então o pid ainda
        // é do nosso filho (um zumbi segura o pid) e não pode ter sido reaproveitado. `kill` com
        // SIGTERM não toca memória.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
    }
}

#[cfg(not(unix))]
fn request_terminate(child: &mut Child) {
    // Sem SIGTERM fora do Unix: encerra direto.
    let _ = child.start_kill();
}

/// Encerra o filho sem bloquear o chamador: SIGTERM agora; uma thread curta espera até
/// `grace` pela saída e, se o filho ainda estiver vivo, manda SIGKILL e o recolhe (sem zumbis).
fn terminate_in_background(mut child: Child, grace: Duration) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    request_terminate(&mut child);
    let spawned = thread::Builder::new()
        .name("kage-worker-reaper".to_string())
        .spawn(move || reap_blocking(child, grace));
    // Se nem a thread subir, o `kill_on_drop` do `Child` (já movido e descartado) cuida do resto.
    drop(spawned);
}

fn reap_blocking(mut child: Child, grace: Duration) {
    let poll = Duration::from_millis(10);
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(None) => thread::sleep(poll),
            // Saiu (reapado) ou erro ao consultar: nada a fazer.
            _ => return,
        }
    }
    // Ignorou o SIGTERM: SIGKILL e recolhe o zumbi.
    let _ = child.start_kill();
    for _ in 0..500 {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        thread::sleep(poll);
    }
}

/// Provedor de STT local: Whisper num processo filho isolado e encerrável.
pub struct WhisperWorkerProvider {
    config: WhisperWorkerConfig,
    /// `None` = nenhum worker vivo. O `Mutex` serializa os pedidos (um por vez).
    worker: Mutex<Option<WorkerProcess>>,
    next_request_id: AtomicU64,
    /// Pid do último worker iniciado (0 = nenhum). Lido sem o `Mutex`, que fica preso durante um
    /// pedido: permite observar/derrubar o filho de fora (testes e diagnóstico).
    last_pid: AtomicU32,
}

impl WhisperWorkerProvider {
    pub fn new(config: WhisperWorkerConfig) -> Self {
        Self {
            config,
            worker: Mutex::new(None),
            next_request_id: AtomicU64::new(1),
            last_pid: AtomicU32::new(0),
        }
    }

    pub fn config(&self) -> &WhisperWorkerConfig {
        &self.config
    }

    /// Pid do último worker iniciado, mesmo que já tenha saído. Não espera o `Mutex`.
    pub fn last_spawned_pid(&self) -> Option<u32> {
        match self.last_pid.load(Ordering::Relaxed) {
            0 => None,
            pid => Some(pid),
        }
    }

    async fn spawn_worker(&self) -> Result<WorkerProcess, WorkerError> {
        let worker = WorkerProcess::spawn(&self.config).await?;
        self.last_pid
            .store(worker.pid().unwrap_or(0), Ordering::Relaxed);
        Ok(worker)
    }

    /// Há um worker vivo agora? (`Child::try_wait`: `false` depois de uma saída por ociosidade.)
    pub async fn is_worker_running(&self) -> bool {
        let mut slot = self.worker.lock().await;
        slot.as_mut().is_some_and(|worker| !worker.has_exited())
    }

    /// Pid do worker vivo, se houver.
    pub async fn worker_pid(&self) -> Option<u32> {
        let mut slot = self.worker.lock().await;
        let worker = slot.as_mut()?;
        if worker.has_exited() {
            return None;
        }
        worker.pid()
    }

    /// Descarrega o modelo agora (RFC 02 §4.1 `UnloadNow`, p.ex. ao fim de um lote): pede `Shutdown`
    /// e espera a saída; se travar, escala para SIGTERM/SIGKILL. O próximo pedido sobe outro worker.
    pub async fn unload_now(&self) {
        let worker = self.worker.lock().await.take();
        if let Some(worker) = worker {
            worker.shutdown_gracefully().await;
        }
    }

    /// `Ping`/`Pong` num worker vivo. `Ok(false)` = não há worker (nada foi iniciado).
    pub async fn ping(&self) -> Result<bool, WorkerError> {
        let mut slot = self.worker.lock().await;
        let Some(worker) = slot.as_mut() else {
            return Ok(false);
        };
        if worker.has_exited() || worker.in_flight {
            *slot = None;
            return Ok(false);
        }
        let ping_timeout = self.config.request_timeout_base;
        let outcome = timeout(
            ping_timeout,
            round_trip(&mut worker.stdin, &mut worker.stdout, &Message::Ping),
        )
        .await;
        match outcome {
            Ok(Ok(Message::Pong)) => Ok(true),
            Ok(Ok(other)) => {
                *slot = None;
                Err(WorkerError::Unexpected(format!(
                    "esperava Pong, veio {:?}",
                    other.message_type()
                )))
            }
            Ok(Err(error)) => {
                *slot = None;
                Err(error)
            }
            Err(_) => {
                *slot = None;
                Err(WorkerError::Timeout(ping_timeout))
            }
        }
    }

    /// Converte o erro em `ProviderFailure`; para falha fatal do modelo, nomeia o id do catálogo
    /// (a pasta do modelo é `<models_dir>/<id>/`) na dica de reparo.
    fn failure_from(&self, error: WorkerError) -> ProviderFailure {
        let failure = ProviderFailure::from(error);
        let model_id = self
            .config
            .model_path
            .parent()
            .and_then(Path::file_name)
            .map(|id| id.to_string_lossy().into_owned());
        match (failure, model_id) {
            (ProviderFailure::Unavailable(message), Some(id))
                if message.starts_with("modelo Whisper indisponível") =>
            {
                ProviderFailure::Unavailable(message.replace("<id>", &id))
            }
            (failure, _) => failure,
        }
    }

    /// Uma ida e volta de transcrição num worker já inicializado.
    async fn exchange(
        &self,
        worker: &mut WorkerProcess,
        request: &SttRequest,
    ) -> Result<Vec<WorkerSegment>, WorkerError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let message = Message::Transcribe(TranscribeRequest {
            request_id,
            sample_rate_hz: request.sample_rate_hz,
            language: request.language_hint.as_deref().and_then(whisper_language),
            pcm_f32: request.pcm_samples.clone(),
        });
        worker.in_flight = true;
        let deadline = self.config.request_deadline(audio_duration(request));
        let outcome = timeout(
            deadline,
            round_trip(&mut worker.stdin, &mut worker.stdout, &message),
        )
        .await
        .map_err(|_| WorkerError::Timeout(deadline))
        .and_then(|reply| reply);

        let result = match outcome {
            Ok(Message::Result {
                request_id: got,
                segments,
            }) if got == request_id => Ok(segments),
            Ok(Message::Error {
                request_id: got,
                kind,
                message,
            }) if got.is_none() || got == Some(request_id) => {
                Err(WorkerError::Reported { kind, message })
            }
            Ok(other) => Err(WorkerError::Unexpected(format!(
                "esperava Result do pedido {request_id}, veio {other:?}"
            ))),
            Err(error) => Err(error),
        };
        // Fluxo em sincronia: resposta completa (sucesso) ou erro informado pelo próprio worker.
        if result.is_ok() || result.as_ref().err().is_some_and(WorkerError::is_reported) {
            worker.in_flight = false;
        }
        result
    }

    async fn run(&self, request: &SttRequest) -> Result<Vec<WorkerSegment>, WorkerError> {
        let mut slot = self.worker.lock().await;

        // Descarta o worker que saiu (ociosidade/crash) ou ficou fora de sincronia (future
        // cancelada no meio de um pedido).
        if let Some(worker) = slot.as_mut() {
            if worker.in_flight || worker.has_exited() {
                *slot = None;
            }
        }
        let reused = slot.is_some();
        if slot.is_none() {
            *slot = Some(self.spawn_worker().await?);
        }
        let Some(worker) = slot.as_mut() else {
            return Err(WorkerError::Unexpected("worker ausente".to_string()));
        };

        let first = self.exchange(worker, request).await;
        let error = match first {
            Ok(segments) => return Ok(segments),
            // O worker respondeu `Error`: o processo está saudável e continua no slot.
            Err(error) if error.is_reported() => return Err(error),
            Err(error) => error,
        };

        // Falha de infraestrutura: mata o filho (SIGTERM → SIGKILL).
        *slot = None;
        if !(reused && error.is_connection_lost()) {
            return Err(error);
        }
        // O worker reaproveitado morreu entre dois pedidos (por exemplo, saiu por ociosidade no
        // instante do envio). Sobe outro e refaz o pedido uma vez, de forma transparente.
        let mut fresh = self.spawn_worker().await?;
        let retry = self.exchange(&mut fresh, request).await;
        if retry.is_ok() || retry.as_ref().err().is_some_and(WorkerError::is_reported) {
            *slot = Some(fresh);
        }
        retry
    }
}

/// Duração real do áudio do pedido.
fn audio_duration(request: &SttRequest) -> Duration {
    if request.sample_rate_hz == 0 {
        return Duration::ZERO;
    }
    Duration::from_secs_f64(request.pcm_samples.len() as f64 / f64::from(request.sample_rate_hz))
}

/// Recusa o que o worker não conseguiria processar, sem gastar um spawn.
fn validate_request(request: &SttRequest) -> Result<(), ProviderFailure> {
    if request.sample_rate_hz == 0 {
        return Err(ProviderFailure::InvalidRequest(
            "sample_rate_hz = 0".to_string(),
        ));
    }
    if request.pcm_samples.is_empty() {
        return Err(ProviderFailure::InvalidRequest("áudio vazio".to_string()));
    }
    // Reserva espaço para o cabeçalho do `Transcribe` (13 bytes) + idioma (≤ 255).
    let max_samples = (MAX_PAYLOAD_BYTES - 13 - 255) / size_of::<f32>();
    if request.pcm_samples.len() > max_samples {
        return Err(ProviderFailure::InvalidRequest(format!(
            "áudio longo demais para um quadro ({} amostras, máximo {max_samples}); divida em trechos",
            request.pcm_samples.len()
        )));
    }
    Ok(())
}

#[async_trait]
impl SttProvider for WhisperWorkerProvider {
    fn id(&self) -> &'static str {
        WHISPER_WORKER_PROVIDER_ID
    }

    fn locality(&self) -> SttLocality {
        SttLocality::OnDeviceLocalModel
    }

    fn supports_language(&self, locale: &str) -> bool {
        whisper_language(locale).is_some()
    }

    async fn transcribe(
        &self,
        request: &SttRequest,
    ) -> Result<Vec<TranscriptSegment>, ProviderFailure> {
        validate_request(request)?;
        let segments = self
            .run(request)
            .await
            .map_err(|error| self.failure_from(error))?;
        let language = request_language(request, &self.config);
        Ok(to_transcript_segments(request, language, segments))
    }
}

/// Idioma em que o worker transcreveu o pedido, como tag BCP-47 de quem pediu: o `language_hint`
/// do pedido, se o Whisper o conhece; senão o idioma padrão da configuração (o do `Init`); senão
/// `None` (detecção automática: o worker não devolve o idioma detectado).
fn request_language(request: &SttRequest, config: &WhisperWorkerConfig) -> Option<String> {
    [request.language_hint.as_deref(), config.language.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|tag| whisper_language(tag).is_some())
        .map(str::to_string)
}

/// Monta os `TranscriptSegment` do pedido a partir dos segmentos do worker.
fn to_transcript_segments(
    request: &SttRequest,
    language: Option<String>,
    segments: Vec<WorkerSegment>,
) -> Vec<TranscriptSegment> {
    segments
        .into_iter()
        .map(|segment| TranscriptSegment {
            session_id: request.session_id,
            start_ms: segment.start_ms,
            end_ms: segment.end_ms,
            channel: request.channel,
            speaker_id: None,
            text: segment.text,
            is_final: true,
            provider: WHISPER_WORKER_PROVIDER_ID.to_string(),
            confidence: segment.confidence,
            language: language.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{embedded_catalog, ModelArtifactSpec};

    fn whisper_entry(id: &str) -> ModelCatalogEntry {
        embedded_catalog()
            .into_iter()
            .find(|e| e.id == id)
            .unwrap_or_else(|| panic!("`{id}` deveria estar no catálogo"))
    }

    #[test]
    fn catalogo_tem_os_dois_modelos_whisper_com_sha_oficial() {
        let turbo = whisper_entry("whisper-large-v3-turbo-q5_0");
        let tiny = whisper_entry("whisper-tiny");
        for entry in [&turbo, &tiny] {
            assert_eq!(entry.engine, ENGINE_WHISPER);
            assert_eq!(entry.license, "MIT");
            assert!(entry.min_ram_mb > 0);
            assert_eq!(entry.artifacts.len(), 1);
            assert!(!entry.artifacts[0].unpack_zip);
            assert!(entry.artifacts[0]
                .url
                .starts_with("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/"));
            validate_whisper_entry(entry).expect("entrada válida");
        }
        let turbo_art = &turbo.artifacts[0];
        assert_eq!(turbo_art.filename, "ggml-large-v3-turbo-q5_0.bin");
        assert_eq!(turbo_art.size_bytes, 574_041_195);
        assert_eq!(
            turbo_art.sha256.as_deref(),
            Some("394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2")
        );
        let tiny_art = &tiny.artifacts[0];
        assert_eq!(tiny_art.filename, "ggml-tiny.bin");
        assert_eq!(tiny_art.size_bytes, 77_691_713);
        assert_eq!(
            tiny_art.sha256.as_deref(),
            Some("be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21")
        );
    }

    #[test]
    fn entrada_whisper_sem_sha_e_recusada() {
        let mut entry = whisper_entry("whisper-tiny");
        entry.artifacts[0].sha256 = None;
        assert_eq!(
            validate_whisper_entry(&entry),
            Err(WhisperConfigError::MissingSha256(
                "whisper-tiny".to_string()
            ))
        );
        assert!(WhisperWorkerConfig::from_catalog_entry(
            &entry,
            Path::new("/models"),
            "/bin/kage-worker-stt"
        )
        .is_err());

        // SHA com formato inválido também é recusado.
        entry.artifacts[0].sha256 = Some("abc".to_string());
        assert!(matches!(
            validate_whisper_entry(&entry),
            Err(WhisperConfigError::MissingSha256(_))
        ));
    }

    #[test]
    fn entrada_que_nao_e_whisper_ou_sem_artefato_unico_e_recusada() {
        let silero = whisper_entry("silero-vad-v5");
        assert_eq!(
            validate_whisper_entry(&silero),
            Err(WhisperConfigError::NotWhisper("silero-vad-v5".to_string()))
        );
        let mut entry = whisper_entry("whisper-tiny");
        entry.artifacts.push(ModelArtifactSpec {
            filename: "extra.bin".to_string(),
            url: "https://exemplo.invalid/extra.bin".to_string(),
            size_bytes: 1,
            sha256: entry.artifacts[0].sha256.clone(),
            unpack_zip: false,
        });
        assert!(matches!(
            validate_whisper_entry(&entry),
            Err(WhisperConfigError::UnexpectedArtifacts(_))
        ));
    }

    #[test]
    fn config_do_catalogo_aponta_para_models_dir_id_arquivo() {
        let entry = whisper_entry("whisper-tiny");
        let config = WhisperWorkerConfig::from_catalog_entry(
            &entry,
            Path::new("/models"),
            "/opt/kage-worker-stt",
        )
        .unwrap();
        assert_eq!(
            config.model_path,
            PathBuf::from("/models/whisper-tiny/ggml-tiny.bin")
        );
        assert_eq!(config.worker_binary, PathBuf::from("/opt/kage-worker-stt"));
        assert_eq!(config.idle_shutdown, Some(Duration::from_secs(90)));
        assert_eq!(config.engine, ENGINE_WHISPER);
    }

    #[test]
    fn idiomas_sao_normalizados_para_o_codigo_do_whisper() {
        assert_eq!(whisper_language("pt-BR").as_deref(), Some("pt"));
        assert_eq!(whisper_language("EN_us").as_deref(), Some("en"));
        assert_eq!(whisper_language("ja").as_deref(), Some("ja"));
        assert_eq!(whisper_language("xx-YY"), None);
        assert_eq!(whisper_language(""), None);
    }

    #[test]
    fn provedor_declara_id_localidade_e_idiomas() {
        let provider = WhisperWorkerProvider::new(WhisperWorkerConfig::new("/x", "/y"));
        assert_eq!(provider.id(), "whisper-worker");
        assert_eq!(provider.locality(), SttLocality::OnDeviceLocalModel);
        assert!(provider.supports_language("pt-BR"));
        assert!(provider.supports_language("en-US"));
        assert!(!provider.supports_language("tlh"));
    }

    #[test]
    fn falhas_do_worker_viram_provider_failure_tipado() {
        let fail = |e: WorkerError| ProviderFailure::from(e);
        // Retentáveis.
        for error in [
            WorkerError::Disconnected,
            WorkerError::Timeout(Duration::from_secs(1)),
            WorkerError::Protocol(ProtocolError::Truncated),
            WorkerError::Unexpected("x".to_string()),
            WorkerError::Io(io::Error::other("x")),
            WorkerError::Reported {
                kind: ErrorKind::Retryable,
                message: "x".to_string(),
            },
            WorkerError::Spawn {
                path: "/x".to_string(),
                source: io::Error::other("fork falhou"),
            },
        ] {
            assert!(
                matches!(fail(error), ProviderFailure::Transient(_)),
                "deveria ser Transient"
            );
        }
        // Fatal do worker (modelo ausente, Metal/OOM no Init): Unavailable com mensagem clara,
        // nunca Auth (que abriria o circuito por 10 min e diria "credencial inválida").
        let fatal = fail(WorkerError::Reported {
            kind: ErrorKind::Fatal,
            message: "modelo corrompido".to_string(),
        });
        match &fatal {
            ProviderFailure::Unavailable(message) => {
                assert!(message.contains("modelo Whisper indisponível"), "{message}");
                assert!(message.contains("modelo corrompido"), "{message}");
                assert!(message.contains("kage-core models download"), "{message}");
            }
            other => panic!("Fatal deveria virar Unavailable, veio {other:?}"),
        }
        assert!(fatal.should_failover());
        assert!(fatal.excludes_provider_for_request());
        // Binário do worker inexistente ou sem permissão de execução: o worker não sobe, também
        // Unavailable.
        for kind in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
            let missing = fail(WorkerError::Spawn {
                path: "/x".to_string(),
                source: io::Error::from(kind),
            });
            assert!(
                matches!(missing, ProviderFailure::Unavailable(_)),
                "{kind:?}: {missing:?}"
            );
            assert!(missing.should_failover());
            assert!(missing.excludes_provider_for_request());
        }
        // Pedido inválido: sem failover.
        let invalid = fail(WorkerError::Reported {
            kind: ErrorKind::InvalidRequest,
            message: "16 kHz".to_string(),
        });
        assert!(matches!(invalid, ProviderFailure::InvalidRequest(_)));
        assert!(!invalid.should_failover());
    }

    #[test]
    fn dica_de_reparo_nomeia_o_id_do_modelo_do_catalogo() {
        let provider = WhisperWorkerProvider::new(WhisperWorkerConfig::new(
            "/bin/w",
            "/models/whisper-tiny/ggml-tiny.bin",
        ));
        let failure = provider.failure_from(WorkerError::Reported {
            kind: ErrorKind::Fatal,
            message: "modelo não encontrado".to_string(),
        });
        match failure {
            ProviderFailure::Unavailable(message) => {
                assert!(
                    message.contains("kage-core models download whisper-tiny"),
                    "{message}"
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn prazo_do_pedido_cresce_com_a_duracao_do_audio_e_respeita_o_teto() {
        let config = WhisperWorkerConfig::new("/x", "/y");
        assert_eq!(config.request_timeout_base, Duration::from_secs(30));
        assert_eq!(config.request_timeout_factor, 2.0);
        let short = config.request_deadline(Duration::from_secs(5));
        let long = config.request_deadline(Duration::from_secs(600));
        assert_eq!(short, Duration::from_secs(40)); // 30 + 5 × 2
        assert_eq!(long, Duration::from_secs(1_230)); // 30 + 600 × 2
        assert!(long > short);
        // Teto configurável.
        let mut capped = config.clone();
        capped.request_timeout_max = Duration::from_secs(300);
        assert_eq!(
            capped.request_deadline(Duration::from_secs(600)),
            Duration::from_secs(300)
        );
        // Fator 0 = prazo fixo; fator inválido conta como 0; valor gigante não entra em pânico.
        let mut fixed = config.clone();
        fixed.request_timeout_factor = 0.0;
        assert_eq!(
            fixed.request_deadline(Duration::from_secs(600)),
            Duration::from_secs(30)
        );
        for bad in [f64::NAN, f64::INFINITY, -3.0] {
            fixed.request_timeout_factor = bad;
            assert_eq!(
                fixed.request_deadline(Duration::from_secs(600)),
                Duration::from_secs(30),
                "fator {bad}"
            );
        }
        fixed.request_timeout_factor = 1e300;
        assert_eq!(
            fixed.request_deadline(Duration::from_secs(600)),
            fixed.request_timeout_max
        );
    }

    #[test]
    fn duracao_do_audio_vem_do_pcm_e_da_taxa() {
        let request = SttRequest {
            session_id: uuid::Uuid::new_v4(),
            channel: kage_core_bus::AudioChannelSource::LocalMic,
            sample_rate_hz: 16_000,
            pcm_samples: vec![0.0; 32_000],
            language_hint: None,
            hotwords: vec![],
        };
        assert_eq!(audio_duration(&request), Duration::from_secs(2));
    }

    fn pedido_com_idioma(language_hint: Option<&str>) -> SttRequest {
        SttRequest {
            session_id: uuid::Uuid::new_v4(),
            channel: kage_core_bus::AudioChannelSource::SystemAudio,
            sample_rate_hz: 16_000,
            pcm_samples: vec![0.0; 16_000],
            language_hint: language_hint.map(str::to_string),
            hotwords: vec![],
        }
    }

    #[test]
    fn idioma_do_segmento_vem_do_pedido_depois_da_configuracao_senao_none() {
        let mut config = WhisperWorkerConfig::new("/x", "/y");
        // Sem dica nem padrão: detecção automática, idioma desconhecido.
        assert_eq!(request_language(&pedido_com_idioma(None), &config), None);
        // A dica do pedido vale como veio (tag BCP-47 de quem pediu).
        assert_eq!(
            request_language(&pedido_com_idioma(Some("en-US")), &config).as_deref(),
            Some("en-US")
        );
        // Sem dica, o padrão da configuração (o idioma do `Init`).
        config.language = Some("pt".to_string());
        assert_eq!(
            request_language(&pedido_com_idioma(None), &config).as_deref(),
            Some("pt")
        );
        // A dica do pedido tem precedência sobre o padrão, como no worker.
        assert_eq!(
            request_language(&pedido_com_idioma(Some("en-US")), &config).as_deref(),
            Some("en-US")
        );
        // Dica que o Whisper não conhece não vai ao worker: vale o padrão do `Init`.
        assert_eq!(
            request_language(&pedido_com_idioma(Some("tlh")), &config).as_deref(),
            Some("pt")
        );
        // Nem dica nem padrão conhecidos: o worker detecta sozinho, o idioma fica `None`.
        config.language = Some("xx".to_string());
        assert_eq!(
            request_language(&pedido_com_idioma(Some("tlh")), &config),
            None
        );
    }

    #[test]
    fn segmentos_do_worker_viram_transcript_segments_com_o_idioma() {
        let request = pedido_com_idioma(Some("en-US"));
        let worker = vec![
            WorkerSegment {
                start_ms: 0,
                end_ms: 800,
                text: "good".to_string(),
                confidence: Some(0.7),
            },
            WorkerSegment {
                start_ms: 800,
                end_ms: 1_000,
                text: "morning".to_string(),
                confidence: None,
            },
        ];
        let config = WhisperWorkerConfig::new("/x", "/y");
        let segments = to_transcript_segments(
            &request,
            request_language(&request, &config),
            worker.clone(),
        );
        assert_eq!(segments.len(), 2);
        for (segment, from) in segments.iter().zip(&worker) {
            assert_eq!(segment.session_id, request.session_id);
            assert_eq!(segment.channel, request.channel);
            assert_eq!(
                (segment.start_ms, segment.end_ms),
                (from.start_ms, from.end_ms)
            );
            assert_eq!(segment.text, from.text);
            assert_eq!(segment.confidence, from.confidence);
            assert!(segment.is_final);
            assert_eq!(segment.provider, WHISPER_WORKER_PROVIDER_ID);
            assert_eq!(segment.language.as_deref(), Some("en-US"));
        }
        let sem_idioma = to_transcript_segments(&pedido_com_idioma(None), None, worker);
        assert!(sem_idioma.iter().all(|s| s.language.is_none()));
    }

    #[test]
    fn ociosidade_menor_que_1ms_nunca_vira_zero_que_significa_nunca() {
        assert_eq!(idle_shutdown_arg_ms(Duration::ZERO), 1);
        assert_eq!(idle_shutdown_arg_ms(Duration::from_micros(500)), 1);
        assert_eq!(idle_shutdown_arg_ms(Duration::from_millis(1)), 1);
        assert_eq!(idle_shutdown_arg_ms(Duration::from_secs(90)), 90_000);
    }

    #[tokio::test]
    async fn pedido_invalido_e_recusado_sem_subir_o_worker() {
        let provider = WhisperWorkerProvider::new(WhisperWorkerConfig::new(
            "/binario/que/nao/existe",
            "/modelo",
        ));
        let base = SttRequest {
            session_id: uuid::Uuid::new_v4(),
            channel: kage_core_bus::AudioChannelSource::LocalMic,
            sample_rate_hz: 16_000,
            pcm_samples: vec![0.0; 10],
            language_hint: None,
            hotwords: vec![],
        };
        let mut empty = base.clone();
        empty.pcm_samples.clear();
        let mut zero_rate = base.clone();
        zero_rate.sample_rate_hz = 0;
        for request in [empty, zero_rate] {
            let result = provider.transcribe(&request).await;
            assert!(matches!(result, Err(ProviderFailure::InvalidRequest(_))));
        }
        assert!(!provider.is_worker_running().await);

        // Binário inexistente: falha fatal tipada no spawn (nada para matar).
        let result = provider.transcribe(&base).await;
        assert!(
            matches!(result, Err(ProviderFailure::Unavailable(_))),
            "{result:?}"
        );
    }

    /// SIGTERM ignorado: o encerramento tem de escalar para SIGKILL depois da tolerância.
    #[cfg(unix)]
    #[tokio::test]
    async fn terminate_escala_para_sigkill_quando_sigterm_e_ignorado() {
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg("trap '' TERM; echo pronto; while :; do sleep 1; done")
            .stdout(Stdio::piped())
            .stdin(Stdio::null())
            .spawn()
            .expect("sh");
        let pid = libc::pid_t::try_from(child.id().expect("pid")).unwrap();
        // Espera o `trap` estar instalado (o `echo` só roda depois dele).
        let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));
        let mut line = String::new();
        tokio::io::AsyncBufReadExt::read_line(&mut stdout, &mut line)
            .await
            .expect("linha");
        assert_eq!(line.trim(), "pronto");

        let grace = Duration::from_millis(400);
        let started = Instant::now();
        terminate_in_background(child, grace);

        // Some de verdade (kill(pid, 0) = ESRCH quando o filho foi morto E recolhido).
        let mut gone = false;
        for _ in 0..400 {
            // SAFETY: `kill(pid, 0)` não envia sinal; só consulta a existência do processo.
            let alive = unsafe { libc::kill(pid, 0) } == 0;
            if !alive {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(gone, "o processo deveria ter sido encerrado");
        assert!(
            started.elapsed() >= grace,
            "o SIGTERM é ignorado: só o SIGKILL pós-tolerância mata ({:?})",
            started.elapsed()
        );
    }
}
