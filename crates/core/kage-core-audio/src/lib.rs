//! Captura de áudio OS-level (Zero-Bot) e pipeline dual-consumer anti-crash.
//!
//! ```text
//! backend (thread RT) ──rtrb SPSC──▶ AudioIngestWorker ──▶ audio.wav.part (disco, primeiro)
//!   macOS: Process Tap + mic                         └──▶ AnalysisSink 16 kHz mono (VAD/STT)
//!   mock:  sinais sintéticos (testes/CI)
//! ```
//!
//! Backends alvo (`docs/rfcs/01-audio-stealth.md`):
//! - macOS 14.2+: `AudioHardwareCreateProcessTap` + `AVAudioEngine` (feature `macos-process-tap`)
//! - Windows 10/11: WASAPI Loopback + Process Loopback por PID (Marco 3)
//! - Linux: PipeWire com fallback PulseAudio `.monitor` (Marco 3)

pub mod dsp;
pub mod ingest;
#[cfg(all(target_os = "macos", feature = "macos-process-tap"))]
pub mod macos;
#[cfg(all(target_os = "macos", feature = "macos-process-tap"))]
pub mod macos_ffi;
pub mod mock;
pub mod recorder;
pub mod ring;
pub mod watchdog;

use std::sync::Arc;

use kage_core_bus::{AudioChannelSource, CaptureMode, CoreEvent, SessionId};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use ingest::{
    AnalysisSink, AudioIngestWorker, IngestConfig, IngestInputs, IngestReport, NullAnalysisSink,
};
pub use recorder::{RecorderTiming, RecordingSummary, WavPartRecorder};
pub use ring::{pcm_ring, PcmConsumer, PcmPacket, PcmProducer, DEFAULT_RING_PACKETS};
pub use watchdog::TccSilenceWatchdog;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("permissão de captura de áudio negada ou silêncio TCC detectado: {0}")]
    PermissionOrSilence(String),
    #[error("dispositivo de áudio indisponível: {0}")]
    DeviceUnavailable(String),
    #[error("erro de I/O na persistência incremental de áudio: {0}")]
    Io(#[from] std::io::Error),
}

/// Configuração de captura do pipeline dual-consumer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureConfig {
    pub mode: CaptureMode,
    /// Taxa de análise entregue ao VAD/STT.
    pub sample_rate_hz: u32,
    pub silence_tcc_watchdog_ms: u64,
    /// Vazio = tap global (excluindo o próprio processo); senão, mixdown só destes PIDs.
    pub target_process_pids: Vec<u32>,
    #[serde(default)]
    pub mic_device: MicDeviceSelection,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            mode: CaptureMode::MeetingDualTrack,
            sample_rate_hz: 16_000,
            silence_tcc_watchdog_ms: 2_000,
            target_process_pids: Vec::new(),
            mic_device: MicDeviceSelection::default(),
        }
    }
}

/// Qual microfone gravar.
///
/// O padrão é `SystemDefault`: grava a entrada padrão do macOS, fone Bluetooth incluído, e
/// acompanha as trocas durante a sessão. Custo conhecido: abrir o microfone de um fone Bluetooth
/// força o perfil HFP (som mono, "modo chamada"), e o fone se reconfigura por ~2–3 s, que viram
/// silêncio na trilha do mic. `Auto` evita isso usando o mic embutido (o fone segue em A2DP).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MicDeviceSelection {
    /// Padrão do sistema, exceto se for Bluetooth ou virtual: aí, o mic embutido. Não acompanha
    /// trocas durante a sessão.
    Auto,
    /// Segue o padrão do sistema, também durante a sessão. Se o dispositivo falhar, a gravação
    /// continua no anterior ou no embutido, com aviso.
    #[default]
    SystemDefault,
    /// Dispositivo específico pelo UID do CoreAudio.
    Uid(String),
}

impl std::str::FromStr for MicDeviceSelection {
    type Err = std::convert::Infallible;

    /// `auto` | `default` | qualquer outro texto = UID do dispositivo.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "auto" => Self::Auto,
            "default" | "system" => Self::SystemDefault,
            uid => Self::Uid(uid.to_string()),
        })
    }
}

/// Eventos de controle do backend (fora do thread RT).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendEvent {
    DeviceSwitched {
        channel: AudioChannelSource,
        device_name: String,
        sample_rate_hz: u32,
    },
    DeviceDisconnected {
        channel: AudioChannelSource,
        detail: String,
    },
    TargetProcessExited {
        pid: u32,
    },
    /// O backend detectou um stream parado e o reconstruiu sozinho. A lacuna vira silêncio no
    /// arquivo (preenchimento pelo relógio do host na ingestão).
    StreamRestarted {
        channel: AudioChannelSource,
        stalled_ms: u32,
        reason: String,
    },
}

impl BackendEvent {
    /// Converte para o evento de domínio correspondente, quando existe um.
    pub fn to_core_event(&self, session_id: SessionId) -> Option<CoreEvent> {
        match self {
            Self::DeviceSwitched {
                channel,
                device_name,
                sample_rate_hz,
            } => Some(CoreEvent::AudioDeviceSwitched {
                session_id,
                channel: *channel,
                device_name: device_name.clone(),
                new_sample_rate_hz: *sample_rate_hz,
            }),
            _ => None,
        }
    }
}

pub type BackendEventSink = Arc<dyn Fn(BackendEvent) + Send + Sync>;

/// Destinos que o backend alimenta. `None` desativa o canal.
#[derive(Default)]
pub struct CaptureSinks {
    pub mic: Option<PcmProducer>,
    pub system: Option<PcmProducer>,
    pub events: Option<BackendEventSink>,
}

/// Porta abstrata para backends de captura por sistema operacional.
///
/// `start` retorna logo após o áudio começar a fluir para os anéis; `stop` garante que nenhum
/// callback roda depois do retorno e descarta os produtores (os consumidores veem o fim do stream).
pub trait AudioCaptureBackend: Send {
    fn backend_name(&self) -> &'static str;
    fn start(&mut self, config: &CaptureConfig, sinks: CaptureSinks) -> Result<(), AudioError>;
    fn stop(&mut self) -> Result<(), AudioError>;
}

/// Detecta silêncio absoluto (ex.: bloqueio TCC silencioso no Core Audio Process Tap).
pub fn is_absolute_silence(samples: &[f32]) -> bool {
    !samples.is_empty() && samples.iter().all(|s| *s == 0.0)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use kage_core_bus::EventBus;
    use uuid::Uuid;

    use super::mock::{MockAudioBackend, MockSignal, MockTrack};
    use super::*;

    #[test]
    fn detects_tcc_absolute_silence() {
        assert!(is_absolute_silence(&[0.0; 160]));
        assert!(!is_absolute_silence(&[0.0, 0.001, 0.0]));
    }

    #[derive(Default, Clone)]
    struct CollectSink(Arc<Mutex<Vec<(AudioChannelSource, usize, u64)>>>);

    impl AnalysisSink for CollectSink {
        fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], stream_ms: u64) {
            self.0
                .lock()
                .unwrap()
                .push((channel, samples.len(), stream_ms));
        }
    }

    fn run_mock_session(
        mic: Option<MockTrack>,
        system: Option<MockTrack>,
        secs: u64,
        bus: Option<EventBus>,
    ) -> (tempfile::TempDir, IngestReport, CollectSink) {
        let dir = tempfile::tempdir().unwrap();
        let (mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let has_mic = mic.is_some();
        let has_sys = system.is_some();
        let sink = CollectSink::default();

        let cfg = IngestConfig::new(
            Uuid::new_v4(),
            dir.path().to_path_buf(),
            CaptureMode::MeetingDualTrack,
        );
        let inputs = IngestInputs {
            mic: has_mic.then_some(mic_c),
            system: has_sys.then_some(sys_c),
        };
        let worker = AudioIngestWorker::spawn(cfg, inputs, Box::new(sink.clone()), bus).unwrap();

        let mut backend = MockAudioBackend::new(mic, system, Duration::from_secs(secs));
        let sinks = CaptureSinks {
            mic: has_mic.then_some(mic_p),
            system: has_sys.then_some(sys_p),
            events: None,
        };
        backend.start(&CaptureConfig::default(), sinks).unwrap();
        backend.wait_finished();
        backend.stop().unwrap();
        let report = worker.stop().unwrap();
        (dir, report, sink)
    }

    fn sine(rate: u32, channels: u16) -> MockTrack {
        MockTrack {
            signal: MockSignal::Sine {
                freq_hz: 440.0,
                amplitude: 0.5,
            },
            sample_rate_hz: rate,
            channels,
        }
    }

    #[test]
    fn dual_track_session_records_aligned_stereo_and_feeds_analysis() {
        // Mic 48 kHz mono + sistema 44,1 kHz estéreo (relógios/taxas diferentes, como AirPods vs mic).
        let (dir, report, sink) =
            run_mock_session(Some(sine(48_000, 1)), Some(sine(44_100, 2)), 3, None);

        assert_eq!(report.recording.channels, 2);
        assert_eq!(report.recording.sample_rate_hz, 48_000);
        assert!(
            (report.recording.duration_ms() as i64 - 3_000).abs() <= 60,
            "{:?}",
            report.recording
        );
        assert_eq!(report.dropped_frames, 0);
        assert_eq!(report.mic_frames_received, 3 * 48_000);
        assert_eq!(report.system_frames_received, 3 * 44_100);
        assert!(report.silence_alerts.is_empty());
        assert!(dir.path().join("audio.wav").exists());
        assert!(!dir.path().join("audio.wav.part").exists());

        // Análise: ~3 s a 16 kHz por canal, com timestamps contínuos.
        let calls = sink.0.lock().unwrap();
        for ch in [
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        ] {
            let total: usize = calls.iter().filter(|c| c.0 == ch).map(|c| c.1).sum();
            assert!((total as i64 - 48_000).abs() <= 1_200, "{ch:?}: {total}");
            let last = calls.iter().rfind(|c| c.0 == ch).unwrap();
            assert!(last.2 > 2_800, "stream_ms deve avançar: {last:?}");
        }
    }

    #[test]
    fn silent_system_track_raises_tcc_warning_on_bus_without_stopping_recording() {
        let bus = EventBus::new(16);
        let mut rx = bus.subscribe();
        let silent = MockTrack {
            signal: MockSignal::Silence,
            sample_rate_hz: 48_000,
            channels: 2,
        };
        let (dir, report, _) = run_mock_session(Some(sine(48_000, 1)), Some(silent), 3, Some(bus));

        assert_eq!(report.silence_alerts, vec![AudioChannelSource::SystemAudio]);
        match rx.try_recv().unwrap() {
            CoreEvent::AudioSilenceWarning {
                channel, message, ..
            } => {
                assert_eq!(channel, AudioChannelSource::SystemAudio);
                assert!(message.contains("Gravação de Áudio do Sistema"));
            }
            other => panic!("evento inesperado: {other:?}"),
        }
        assert!(
            report.recording.duration_ms() >= 2_900,
            "gravação continua apesar do alerta"
        );
        assert!(dir.path().join("audio.wav").exists());
    }

    #[test]
    fn stalled_stream_gap_is_filled_with_silence_to_keep_wall_clock_timeline() {
        let dir = tempfile::tempdir().unwrap();
        let (mut p, c) = pcm_ring(DEFAULT_RING_PACKETS);
        let cfg = IngestConfig::new(
            Uuid::new_v4(),
            dir.path().to_path_buf(),
            CaptureMode::MicOnly,
        );
        let worker = AudioIngestWorker::spawn(
            cfg,
            IngestInputs {
                mic: Some(c),
                system: None,
            },
            Box::new(NullAnalysisSink),
            None,
        )
        .unwrap();

        let block = vec![0.3f32; 480]; // 10 ms a 48 kHz
        let push_second = |p: &mut PcmProducer, start_ns: u64| {
            for i in 0..100u64 {
                while p.free_packets() == 0 {
                    std::thread::sleep(Duration::from_micros(200));
                }
                p.push_interleaved(48_000, 1, &block, start_ns + i * 10_000_000);
            }
        };
        push_second(&mut p, 0); // 0–1 s
        push_second(&mut p, 3_000_000_000); // callbacks pararam 2 s e voltaram (3–4 s)
        drop(p);
        let report = worker.stop().unwrap();

        assert!(
            (report.gap_filled_ms as i64 - 2_000).abs() <= 15,
            "{}",
            report.gap_filled_ms
        );
        assert!(
            (report.recording.duration_ms() as i64 - 4_000).abs() <= 15,
            "{:?}",
            report.recording
        );
    }

    #[test]
    fn default_capture_follows_the_system_input_and_other_choices_still_parse() {
        assert_eq!(
            CaptureConfig::default().mic_device,
            MicDeviceSelection::SystemDefault
        );
        // Vale também para uma configuração salva sem o campo (`#[serde(default)]`).
        assert_eq!(
            MicDeviceSelection::default(),
            MicDeviceSelection::SystemDefault
        );

        for (text, expected) in [
            ("default", MicDeviceSelection::SystemDefault),
            ("auto", MicDeviceSelection::Auto),
            (
                "BuiltInMicrophoneDevice",
                MicDeviceSelection::Uid("BuiltInMicrophoneDevice".into()),
            ),
        ] {
            assert_eq!(text.parse(), Ok(expected), "{text}");
        }
    }

    /// Troca de microfone no meio da sessão (T40): MacBook a 48 kHz, fone em HFP a 16 ou 24 kHz
    /// depois de ~2,5 s sem frames, e de volta ao MacBook. A lacuna vira silêncio, e o que é dito
    /// depois dela fica no instante certo do arquivo.
    #[test]
    fn mic_switch_to_a_headset_with_another_rate_keeps_the_timeline() {
        for headset_hz in [16_000u32, 24_000] {
            let dir = tempfile::tempdir().unwrap();
            let (mut p, c) = pcm_ring(DEFAULT_RING_PACKETS);
            let cfg = IngestConfig::new(
                Uuid::new_v4(),
                dir.path().to_path_buf(),
                CaptureMode::MicOnly,
            );
            let inputs = IngestInputs {
                mic: Some(c),
                system: None,
            };
            let worker =
                AudioIngestWorker::spawn(cfg, inputs, Box::new(NullAnalysisSink), None).unwrap();

            // (início ms, fim ms, taxa): lacunas em 1.000–3.500 e 5.000–5.200.
            for (from, to, rate) in [
                (0u64, 1_000u64, 48_000u32),
                (3_500, 5_000, headset_hz),
                (5_200, 6_000, 48_000),
            ] {
                let block = vec![0.3f32; rate as usize / 100];
                for t in (from..to).step_by(10) {
                    while p.free_packets() == 0 {
                        std::thread::sleep(Duration::from_micros(200));
                    }
                    p.push_interleaved(rate, 1, &block, t * 1_000_000);
                }
            }
            drop(p);
            let report = worker.stop().unwrap();

            assert_eq!(report.dropped_frames, 0);
            assert!(
                (report.gap_filled_ms as i64 - 2_700).abs() <= 15,
                "{headset_hz} Hz: {} ms de lacuna",
                report.gap_filled_ms
            );
            let bytes = std::fs::read(dir.path().join("audio.wav")).unwrap();
            let samples: Vec<i16> = bytes[44..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b))
                .collect();
            assert!(
                (samples.len() as i64 / 48 - 6_000).abs() <= 15,
                "{headset_hz} Hz: {} ms",
                samples.len() / 48
            );
            // Janelas a 30 ms das bordas: som onde houve frames, silêncio nas lacunas.
            for (from, to, sound) in [
                (30usize, 970usize, true),
                (1_030, 3_470, false),
                (3_530, 4_970, true),
                (5_030, 5_170, false),
                (5_230, 5_970, true),
            ] {
                let window = &samples[from * 48..to * 48];
                let ok = window
                    .iter()
                    .all(|s| (i32::from(*s) - if sound { 9_830 } else { 0 }).abs() < 600);
                assert!(ok, "{headset_hz} Hz: trecho {from}–{to} ms fora do lugar");
            }
        }
    }

    #[test]
    fn small_callback_jitter_is_not_treated_as_a_gap() {
        let (dir, report, _) = run_mock_session(Some(sine(48_000, 1)), None, 1, None);
        drop(dir);
        assert_eq!(report.gap_filled_ms, 0);
    }

    #[test]
    fn mic_only_session_records_mono() {
        let (_dir, report, _) = run_mock_session(Some(sine(48_000, 1)), None, 1, None);
        assert_eq!(report.recording.channels, 1);
        assert_eq!(report.recording.frames, 48_000);
    }

    #[test]
    fn crashed_recording_is_recoverable_by_storage() {
        let dir = tempfile::tempdir().unwrap();
        let timing = RecorderTiming {
            flush_interval: Duration::ZERO,
            fsync_interval: Duration::from_secs(5),
        };
        let mut rec = WavPartRecorder::create(dir.path(), 48_000, 2, timing).unwrap();
        rec.write_interleaved(&vec![0.2f32; 48_000 * 2 * 10])
            .unwrap(); // 10 s
        drop(rec); // SIGKILL simulado

        let part = dir.path().join(recorder::PART_FILE);
        let info = kage_core_storage::recovery::repair_wav_in_place(&part).unwrap();
        assert_eq!(info.sample_rate_hz, Some(48_000));
        assert_eq!(info.channels, Some(2));
        let recovered_secs = (info.bytes_kept - 44) as f64 / (48_000.0 * 2.0 * 2.0);
        assert!(
            recovered_secs >= 9.0,
            "DoD Marco 0: ≥ 90% recuperado ({recovered_secs:.2}s)"
        );
    }

    #[test]
    fn device_switch_maps_to_core_event() {
        let id = Uuid::new_v4();
        let ev = BackendEvent::DeviceSwitched {
            channel: AudioChannelSource::SystemAudio,
            device_name: "AirPods Pro".into(),
            sample_rate_hz: 48_000,
        };
        assert!(matches!(
            ev.to_core_event(id),
            Some(CoreEvent::AudioDeviceSwitched {
                new_sample_rate_hz: 48_000,
                ..
            })
        ));
        assert!(BackendEvent::TargetProcessExited { pid: 1 }
            .to_core_event(id)
            .is_none());
    }
}
