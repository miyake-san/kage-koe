//! Anel SPSC lock-free (`rtrb`) entre o callback de tempo real e o worker de ingestão.
//!
//! Cada elemento é um [`PcmPacket`] de tamanho fixo que carrega o formato em banda
//! (`sample_rate_hz`, `channels`). Assim, uma troca de dispositivo (ex.: AirPods 48 kHz →
//! alto-falante 44,1 kHz) nunca faz o consumidor reinterpretar amostras antigas com o formato novo.
//!
//! `PcmProducer::push_interleaved` é RT-safe: sem alocação, sem lock, sem I/O, sem pânico.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Amostras (intercaladas) por pacote: 1024 = 512 frames estéreo ≈ 10,7 ms a 48 kHz.
pub const PACKET_SAMPLES: usize = 1024;

/// Capacidade padrão por canal: 512 pacotes ≈ 5,4 s de estéreo 48 kHz (~2 MiB).
pub const DEFAULT_RING_PACKETS: usize = 512;

#[derive(Clone, Copy)]
pub struct PcmPacket {
    pub sample_rate_hz: u32,
    pub channels: u16,
    len: u16,
    /// Relógio monotônico do host (ns) do primeiro frame do pacote.
    pub host_time_ns: u64,
    samples: [f32; PACKET_SAMPLES],
}

impl PcmPacket {
    /// Amostras intercaladas válidas (`frames() * channels`).
    pub fn samples(&self) -> &[f32] {
        &self.samples[..usize::from(self.len)]
    }

    pub fn frames(&self) -> usize {
        usize::from(self.len) / usize::from(self.channels.max(1))
    }
}

impl std::fmt::Debug for PcmPacket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PcmPacket")
            .field("sample_rate_hz", &self.sample_rate_hz)
            .field("channels", &self.channels)
            .field("frames", &self.frames())
            .field("host_time_ns", &self.host_time_ns)
            .finish()
    }
}

/// Contadores compartilhados (lidos pelo worker / diagnósticos).
#[derive(Debug, Default)]
pub struct RingStats {
    pub received_frames: AtomicU64,
    /// Frames descartados por backpressure (anel cheio). Nunca bloqueia o thread RT.
    pub dropped_frames: AtomicU64,
}

pub struct PcmProducer {
    inner: rtrb::Producer<PcmPacket>,
    stats: Arc<RingStats>,
}

pub struct PcmConsumer {
    inner: rtrb::Consumer<PcmPacket>,
    stats: Arc<RingStats>,
}

/// Cria um par produtor/consumidor com capacidade para `packets` pacotes.
pub fn pcm_ring(packets: usize) -> (PcmProducer, PcmConsumer) {
    let (p, c) = rtrb::RingBuffer::new(packets.max(1));
    let stats = Arc::new(RingStats::default());
    (
        PcmProducer {
            inner: p,
            stats: Arc::clone(&stats),
        },
        PcmConsumer { inner: c, stats },
    )
}

impl PcmProducer {
    /// Empurra áudio intercalado, dividindo em pacotes. **RT-safe.**
    /// Se o anel encher, o restante é descartado e contabilizado em `dropped_frames`.
    pub fn push_interleaved(
        &mut self,
        sample_rate_hz: u32,
        channels: u16,
        samples: &[f32],
        host_time_ns: u64,
    ) {
        let ch = usize::from(channels.max(1));
        let per_packet = (PACKET_SAMPLES / ch) * ch;
        if per_packet == 0 {
            return;
        }
        let total_frames = (samples.len() / ch) as u64;
        self.stats
            .received_frames
            .fetch_add(total_frames, Ordering::Relaxed);

        let mut frames_done: u64 = 0;
        for chunk in samples.chunks(per_packet) {
            let usable = chunk.len() - chunk.len() % ch;
            if usable == 0 {
                break;
            }
            let chunk_frames = (usable / ch) as u64;
            if self.inner.is_full() {
                self.stats
                    .dropped_frames
                    .fetch_add(total_frames - frames_done, Ordering::Relaxed);
                return;
            }
            let offset_ns = if sample_rate_hz > 0 {
                frames_done * 1_000_000_000 / u64::from(sample_rate_hz)
            } else {
                0
            };
            let mut packet = PcmPacket {
                sample_rate_hz,
                channels: channels.max(1),
                len: usable as u16,
                host_time_ns: host_time_ns.saturating_add(offset_ns),
                samples: [0.0; PACKET_SAMPLES],
            };
            packet.samples[..usable].copy_from_slice(&chunk[..usable]);
            // `is_full` foi checado acima e só este thread produz: o push não falha.
            let _ = self.inner.push(packet);
            frames_done += chunk_frames;
        }
    }

    /// Pacotes livres no anel (usado por produtores não-RT, como o mock, para esperar sem perder).
    pub fn free_packets(&self) -> usize {
        self.inner.slots()
    }

    pub fn stats(&self) -> Arc<RingStats> {
        Arc::clone(&self.stats)
    }
}

impl PcmConsumer {
    pub fn pop(&mut self) -> Option<PcmPacket> {
        self.inner.pop().ok()
    }

    /// `true` quando o produtor foi descartado e não há mais pacotes pendentes.
    pub fn is_finished(&self) -> bool {
        self.inner.is_abandoned() && self.inner.is_empty()
    }

    pub fn stats(&self) -> Arc<RingStats> {
        Arc::clone(&self.stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_large_buffers_and_preserves_format_and_time() {
        let (mut p, mut c) = pcm_ring(16);
        let samples: Vec<f32> = (0..3000).map(|i| i as f32).collect(); // 1500 frames estéreo
        p.push_interleaved(48_000, 2, &samples, 1_000_000);

        let first = c.pop().unwrap();
        assert_eq!(
            (first.sample_rate_hz, first.channels, first.frames()),
            (48_000, 2, 512)
        );
        assert_eq!(first.host_time_ns, 1_000_000);
        let second = c.pop().unwrap();
        assert_eq!(second.samples()[0], 1024.0);
        // 512 frames a 48 kHz = 10_666_666 ns depois.
        assert_eq!(
            second.host_time_ns,
            1_000_000 + 512 * 1_000_000_000 / 48_000
        );
        let third = c.pop().unwrap();
        assert_eq!(third.frames(), 1500 - 1024);
        assert!(c.pop().is_none());
        assert_eq!(p.stats().received_frames.load(Ordering::Relaxed), 1500);
    }

    #[test]
    fn counts_drops_when_full_instead_of_blocking() {
        let (mut p, _c) = pcm_ring(2);
        let mono = vec![0.5f32; PACKET_SAMPLES * 3];
        p.push_interleaved(16_000, 1, &mono, 0);
        let stats = p.stats();
        assert_eq!(
            stats.dropped_frames.load(Ordering::Relaxed),
            PACKET_SAMPLES as u64
        );
        assert_eq!(
            stats.received_frames.load(Ordering::Relaxed),
            3 * PACKET_SAMPLES as u64
        );
    }

    #[test]
    fn ignores_trailing_partial_frame() {
        let (mut p, mut c) = pcm_ring(4);
        p.push_interleaved(48_000, 2, &[0.1, 0.2, 0.3], 0);
        assert_eq!(c.pop().unwrap().samples(), &[0.1, 0.2]);
    }

    #[test]
    fn consumer_detects_finished_producer() {
        let (p, mut c) = pcm_ring(4);
        drop(p);
        assert!(c.pop().is_none());
        assert!(c.is_finished());
    }
}
