//! Peças dos testes: um Core sobre uma pasta temporária e áudio simulado.

use std::future::Future;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kage_core_audio::mock::{MockAudioBackend, MockSignal, MockTrack};
use kage_core_audio::{AudioCaptureBackend, AudioError, CaptureConfig, CaptureSinks};
use kage_core_bus::EventBus;
use kage_core_cli::recording::ChannelLanguages;
use kage_core_cli::session_actor::{SessionPlan, SessionPlanner};
use kage_core_storage::{RuntimeMode, SqliteSessionStore, WorkspacePaths};

use crate::sessions::Core;

/// Folga para a máquina carregada; nenhum teste chega perto disso quando passa.
pub const LIMIT: Duration = Duration::from_secs(120);

pub struct Fixture {
    pub core: Arc<Core>,
    _root: tempfile::TempDir,
}

impl Fixture {
    pub fn new(planner: SessionPlanner) -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.path().into());
        let store = SqliteSessionStore::open(paths)
            .unwrap()
            .with_active_part_grace(Duration::ZERO);
        let core = Core::with_store(Arc::new(store), EventBus::new(256), planner).unwrap();
        Self { core, _root: root }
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
