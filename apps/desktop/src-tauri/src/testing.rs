//! Peças dos testes: um Core sobre uma pasta temporária e áudio simulado.
//!
//! Uma queda e um `SIGTERM` de verdade só existem em outro processo: o binário de teste chama a si
//! mesmo com [`ROLE`] no ambiente, e [`child_process`] faz o papel pedido.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kage_core_audio::mock::{MockAudioBackend, MockSignal, MockTrack};
use kage_core_audio::{AudioCaptureBackend, AudioError, CaptureConfig, CaptureSinks};
use kage_core_bus::{EventBus, SessionId};
use kage_core_cli::recording::ChannelLanguages;
use kage_core_cli::session_actor::{SessionPlan, SessionPlanner};
use kage_core_storage::{RuntimeMode, SqliteSessionStore, WorkspacePaths};

use crate::desktop::Desktop;
use crate::exit;
use crate::sessions::Core;
use crate::signals;

const ROLE: &str = "KAGE_TEST_DESKTOP_ROLE";
const ROOT: &str = "KAGE_TEST_DESKTOP_ROOT";

/// O que o processo `terminate` salva nas notas depois do sinal.
pub const LAST_NOTE: &str = "a última frase";

/// Folga para a máquina carregada; nenhum teste chega perto disso quando passa.
pub const LIMIT: Duration = Duration::from_secs(120);

pub struct Fixture {
    pub core: Arc<Core>,
    _root: tempfile::TempDir,
}

impl Fixture {
    pub fn new(planner: SessionPlanner) -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path(), Duration::ZERO);
        let core = Core::with_store(Arc::new(store), EventBus::new(256), planner).unwrap();
        Self { core, _root: root }
    }
}

pub fn store(root: &Path, grace: Duration) -> SqliteSessionStore {
    let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.into());
    SqliteSessionStore::open(paths)
        .unwrap()
        .with_active_part_grace(grace)
}

pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !done() {
        assert!(Instant::now() < deadline, "não aconteceu: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// O arquivo de nome `name` na pasta de alguma sessão de `root`.
fn find_in_sessions(root: &Path, name: &str) -> Option<PathBuf> {
    let mut dirs = vec![root.join("recordings")];
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = path.path();
            if path.file_name().is_some_and(|n| n == name) {
                return Some(path);
            }
            if path.is_dir() {
                dirs.push(path);
            }
        }
    }
    None
}

/// Outro processo, morto se o teste terminar antes dele.
pub struct Child {
    process: std::process::Child,
    ready: PathBuf,
}

impl Child {
    pub fn spawn(role: &str, root: &Path) -> Self {
        let process = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "testing::child_process"])
            .env(ROLE, role)
            .env(ROOT, root)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        Self {
            process,
            ready: root.join("ready"),
        }
    }

    /// Espera a gravação dele ter áudio em disco.
    pub fn wait_recording(&mut self) -> SessionId {
        wait_until("o outro processo gravar", || {
            assert!(self.process.try_wait().unwrap().is_none(), "ele saiu");
            self.ready.exists()
        });
        let id = std::fs::read_to_string(&self.ready).unwrap();
        id.parse().unwrap()
    }

    pub fn pid(&self) -> u32 {
        self.process.id()
    }

    pub fn signal(&self, signal: &str) {
        let pid = self.process.id().to_string();
        let sent = Command::new("/bin/kill").args([signal, &pid]).status();
        assert!(sent.unwrap().success());
    }

    pub fn wait(&mut self) -> ExitStatus {
        let mut status = None;
        wait_until("o outro processo sair", || {
            status = self.process.try_wait().unwrap();
            status.is_some()
        });
        status.unwrap()
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Corpo dos outros processos; sozinho, não faz nada.
#[test]
fn child_process() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let root = PathBuf::from(std::env::var_os(ROOT).unwrap());
    let store = Arc::new(store(&root, Duration::ZERO));
    let core = Core::with_store(store, EventBus::new(256), mic_planner()).unwrap();
    let id = block_on(core.start(Default::default())).unwrap();
    wait_until("áudio em disco", || {
        find_in_sessions(&root, "audio.wav.part")
            .and_then(|part| part.metadata().ok())
            .is_some_and(|m| m.len() > 10_000)
    });
    let ready = || {
        kage_core_storage::atomic_write_bytes(&root.join("ready"), id.to_string().as_bytes())
            .unwrap();
    };
    match role.as_str() {
        // Grava até ser morto.
        "record" => {
            ready();
            std::thread::sleep(LIMIT * 2);
        }
        // O caminho de saída do app, com o Tauri trocado por um canal.
        "terminate" => {
            let desktop = Arc::new(Desktop::with_core(core));
            let (left_tx, left) = channel();
            let left_tx = Mutex::new(left_tx);
            signals::on_terminate(move || {
                let left = left_tx.lock().unwrap().clone();
                let interface = Arc::clone(&desktop);
                desktop.hold_exit(LIMIT, |closing| {
                    let answer = move || {
                        std::thread::spawn(move || {
                            let (core, _inside) = interface.core_for_notes().unwrap();
                            block_on(core.save_notes(id, LAST_NOTE, "")).unwrap();
                            interface.notes_settled();
                        });
                    };
                    exit::close(
                        closing,
                        LIMIT,
                        || {},
                        answer,
                        move || {
                            let _ = left.send(());
                        },
                    );
                });
            })
            .unwrap();
            ready();
            left.recv_timeout(LIMIT).expect("não saiu");
        }
        other => panic!("papel desconhecido: {other}"),
    }
}

pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(LIMIT, future)
                .await
                .expect("não terminou no prazo")
        })
}

pub fn plan(backend: impl AudioCaptureBackend + 'static) -> SessionPlan {
    SessionPlan {
        backend: Box::new(backend),
        capture: CaptureConfig::default(),
        languages: ChannelLanguages::uniform("pt-BR"),
        transcription: None,
        transcription_timeout: LIMIT,
        stt_drain_timeout: LIMIT,
        warnings: Vec::new(),
    }
}

/// Um tom no mic e no sistema, em tempo real, até alguém parar.
fn tone() -> MockAudioBackend {
    let track = MockTrack {
        signal: MockSignal::Sine {
            freq_hz: 440.0,
            amplitude: 0.5,
        },
        sample_rate_hz: 48_000,
        channels: 1,
    };
    let mut backend = MockAudioBackend::new(Some(track.clone()), Some(track), LIMIT);
    backend.realtime = true;
    backend
}

pub fn mic_planner() -> SessionPlanner {
    Arc::new(|_, _| Ok(plan(tone())))
}

pub fn failing_planner() -> SessionPlanner {
    Arc::new(|_, _| Err("sem microfone".into()))
}

/// Falha no `start` com o `.part` já aberto, e com um diretório no lugar do `audio.wav`: a ingestão não
/// consegue fechar o arquivo.
pub fn failing_after_open_planner(root: &Path) -> SessionPlanner {
    let root = root.to_path_buf();
    Arc::new(move |_, _| {
        Ok(plan(FailsAfterOpen {
            mic: tone(),
            root: root.clone(),
        }))
    })
}

struct FailsAfterOpen {
    mic: MockAudioBackend,
    root: PathBuf,
}

impl AudioCaptureBackend for FailsAfterOpen {
    fn backend_name(&self) -> &'static str {
        "fails-after-open"
    }
    fn start(&mut self, config: &CaptureConfig, sinks: CaptureSinks) -> Result<(), AudioError> {
        self.mic.start(config, sinks)?;
        let mut part = None;
        wait_until("áudio em disco", || {
            part = find_in_sessions(&self.root, "audio.wav.part");
            part.as_ref()
                .and_then(|part| part.metadata().ok())
                .is_some_and(|m| m.len() > 10_000)
        });
        std::fs::create_dir(part.unwrap().with_file_name("audio.wav")).unwrap();
        Err(AudioError::DeviceUnavailable("o mic sumiu".into()))
    }
    fn stop(&mut self) -> Result<(), AudioError> {
        self.mic.stop()
    }
}

/// Um planner que só responde quando o teste larga o `Sender`: a sessão fica em `Starting`.
pub fn stuck_on_start_planner() -> (Sender<()>, SessionPlanner) {
    let (release, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let planner: SessionPlanner = Arc::new(move |_, _| {
        let _ = wait.lock().unwrap().recv();
        Ok(plan(tone()))
    });
    (release, planner)
}

/// Um backend cujo `stop` só volta quando o teste larga o `Sender`.
pub fn stuck_on_stop_planner() -> (Sender<()>, SessionPlanner) {
    let (release, wait) = channel();
    let wait = Mutex::new(Some(wait));
    let planner: SessionPlanner = Arc::new(move |_, _| {
        let wait = wait.lock().unwrap().take().ok_or("só uma sessão")?;
        Ok(plan(StuckOnStop { mic: tone(), wait }))
    });
    (release, planner)
}

struct StuckOnStop {
    mic: MockAudioBackend,
    wait: Receiver<()>,
}

impl AudioCaptureBackend for StuckOnStop {
    fn backend_name(&self) -> &'static str {
        "stuck"
    }
    fn start(&mut self, config: &CaptureConfig, sinks: CaptureSinks) -> Result<(), AudioError> {
        self.mic.start(config, sinks)
    }
    fn stop(&mut self) -> Result<(), AudioError> {
        let _ = self.wait.recv();
        self.mic.stop()
    }
}
