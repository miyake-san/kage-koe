//! `MockAudioBackend`: gera áudio sintético nos anéis SPSC para testar o pipeline inteiro sem
//! hardware nem TCC (CI Linux/Windows incluso).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crate::ring::PcmProducer;
use crate::{AudioCaptureBackend, AudioError, CaptureConfig, CaptureSinks};

#[derive(Debug, Clone)]
pub enum MockSignal {
    Sine {
        freq_hz: f32,
        amplitude: f32,
    },
    /// Zeros absolutos (simula Process Tap bloqueado pelo TCC).
    Silence,
}

impl MockSignal {
    fn sample(&self, frame: u64, rate: u32) -> f32 {
        match self {
            Self::Sine { freq_hz, amplitude } => {
                (2.0 * std::f64::consts::PI * f64::from(*freq_hz) * frame as f64 / f64::from(rate))
                    .sin() as f32
                    * amplitude
            }
            Self::Silence => 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MockTrack {
    pub signal: MockSignal,
    pub sample_rate_hz: u32,
    pub channels: u16,
}

pub struct MockAudioBackend {
    pub mic: Option<MockTrack>,
    pub system: Option<MockTrack>,
    /// Quanto áudio gerar; depois os produtores são descartados (fim de stream).
    pub duration: Duration,
    /// `true`: ritmo de tempo real (10 ms por bloco). `false`: o mais rápido possível, sem perdas.
    pub realtime: bool,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockAudioBackend {
    pub fn new(mic: Option<MockTrack>, system: Option<MockTrack>, duration: Duration) -> Self {
        Self {
            mic,
            system,
            duration,
            realtime: false,
            stop: Arc::new(AtomicBool::new(false)),
            handle: None,
        }
    }

    /// Espera o thread gerador terminar (quando `duration` foi totalmente produzida).
    pub fn wait_finished(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl AudioCaptureBackend for MockAudioBackend {
    fn backend_name(&self) -> &'static str {
        "mock"
    }

    fn start(&mut self, _config: &CaptureConfig, sinks: CaptureSinks) -> Result<(), AudioError> {
        let mut lanes: Vec<(MockTrack, PcmProducer)> = Vec::new();
        if let (Some(t), Some(p)) = (self.mic.clone(), sinks.mic) {
            lanes.push((t, p));
        }
        if let (Some(t), Some(p)) = (self.system.clone(), sinks.system) {
            lanes.push((t, p));
        }
        let duration = self.duration;
        let realtime = self.realtime;
        let stop = Arc::clone(&self.stop);
        self.handle = Some(std::thread::spawn(move || {
            let block = Duration::from_millis(10);
            let blocks = duration.as_millis() / block.as_millis();
            let mut buf = Vec::new();
            for b in 0..blocks as u64 {
                for (track, producer) in lanes.iter_mut() {
                    let frames = u64::from(track.sample_rate_hz) / 100;
                    let ch = usize::from(track.channels.max(1));
                    buf.clear();
                    for f in 0..frames {
                        let s = track.signal.sample(b * frames + f, track.sample_rate_hz);
                        buf.extend(std::iter::repeat_n(s, ch));
                    }
                    let needed = buf.len().div_ceil(crate::ring::PACKET_SAMPLES / ch * ch);
                    while !realtime
                        && producer.free_packets() < needed
                        && !stop.load(Ordering::Acquire)
                    {
                        std::thread::sleep(Duration::from_micros(200));
                    }
                    let host_ns = b * 10_000_000;
                    producer.push_interleaved(track.sample_rate_hz, track.channels, &buf, host_ns);
                }
                if stop.load(Ordering::Acquire) {
                    break;
                }
                if realtime {
                    std::thread::sleep(block);
                }
            }
            // `lanes` é descartado aqui: os consumidores enxergam o fim do stream.
        }));
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioError> {
        self.stop.store(true, Ordering::Release);
        self.wait_finished();
        Ok(())
    }
}
