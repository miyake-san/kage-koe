//! Gravador incremental anti-crash (`audio.wav.part` → `audio.wav`), RFC 04 §3.1.4.
//!
//! - PCM 16-bit intercalado (estéreo `[mic, sistema]` em reuniões; mono no `MicOnly`).
//! - A cada `flush_interval` (padrão 1 s): grava o buffer e reescreve os tamanhos do cabeçalho
//!   RIFF/`data`. Um crash perde no máximo ~1 s, e o arquivo continua válido mesmo sem reparo.
//! - A cada `fsync_interval` (padrão 5 s): `sync_data` (o SO pode reordenar escritas antes disso).
//! - `finish()`: flush final + `sync_all` + rename atômico para `audio.wav`.
//!
//! Recuperação de um `.part` órfão: `kage_core_storage::recovery::repair_wav_in_place`.

use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const PART_FILE: &str = "audio.wav.part";
pub const FINAL_FILE: &str = "audio.wav";
const HEADER_LEN: u64 = 44;

#[derive(Debug, Clone, Copy)]
pub struct RecorderTiming {
    pub flush_interval: Duration,
    pub fsync_interval: Duration,
}

impl Default for RecorderTiming {
    fn default() -> Self {
        Self {
            flush_interval: Duration::from_secs(1),
            fsync_interval: Duration::from_secs(5),
        }
    }
}

pub struct WavPartRecorder {
    file: File,
    part_path: PathBuf,
    final_path: PathBuf,
    sample_rate_hz: u32,
    channels: u16,
    buffer: Vec<u8>,
    data_bytes: u64,
    timing: RecorderTiming,
    last_flush: Instant,
    last_fsync: Instant,
}

/// Resultado de [`WavPartRecorder::finish`].
#[derive(Debug, Clone)]
pub struct RecordingSummary {
    pub path: PathBuf,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub frames: u64,
}

impl RecordingSummary {
    pub fn duration_ms(&self) -> u64 {
        if self.sample_rate_hz == 0 {
            0
        } else {
            self.frames * 1000 / u64::from(self.sample_rate_hz)
        }
    }
}

impl WavPartRecorder {
    /// Cria `<session_dir>/audio.wav.part`. Falha se já existir (outra gravação ativa ou não recuperada).
    pub fn create(
        session_dir: &Path,
        sample_rate_hz: u32,
        channels: u16,
        timing: RecorderTiming,
    ) -> std::io::Result<Self> {
        std::fs::create_dir_all(session_dir)?;
        let part_path = session_dir.join(PART_FILE);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part_path)?;
        file.write_all(&wav_header(sample_rate_hz, channels, 0))?;
        file.sync_all()?;
        let now = Instant::now();
        Ok(Self {
            file,
            part_path,
            final_path: session_dir.join(FINAL_FILE),
            sample_rate_hz,
            channels: channels.max(1),
            buffer: Vec::with_capacity(256 * 1024),
            data_bytes: 0,
            timing,
            last_flush: now,
            last_fsync: now,
        })
    }

    pub fn part_path(&self) -> &Path {
        &self.part_path
    }

    pub fn frames_written(&self) -> u64 {
        (self.data_bytes + self.buffer.len() as u64) / (2 * u64::from(self.channels))
    }

    /// Acrescenta frames intercalados em `f32` (convertidos para i16 com clipping).
    pub fn write_interleaved(&mut self, samples: &[f32]) -> std::io::Result<()> {
        self.buffer.reserve(samples.len() * 2);
        for s in samples {
            let v = (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
            self.buffer.extend_from_slice(&v.to_le_bytes());
        }
        self.maybe_flush()
    }

    fn maybe_flush(&mut self) -> std::io::Result<()> {
        if self.last_flush.elapsed() >= self.timing.flush_interval {
            self.flush()?;
        }
        if self.last_fsync.elapsed() >= self.timing.fsync_interval {
            self.file.sync_data()?;
            self.last_fsync = Instant::now();
        }
        Ok(())
    }

    /// Grava o buffer e atualiza o cabeçalho com o tamanho atual.
    pub fn flush(&mut self) -> std::io::Result<()> {
        if !self.buffer.is_empty() {
            self.file
                .seek(SeekFrom::Start(HEADER_LEN + self.data_bytes))?;
            self.file.write_all(&self.buffer)?;
            self.data_bytes += self.buffer.len() as u64;
            self.buffer.clear();
        }
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&wav_header(
            self.sample_rate_hz,
            self.channels,
            self.data_bytes,
        ))?;
        self.last_flush = Instant::now();
        Ok(())
    }

    /// Finaliza o arquivo e renomeia atomicamente para `audio.wav`.
    pub fn finish(mut self) -> std::io::Result<RecordingSummary> {
        self.flush()?;
        self.file.sync_all()?;
        std::fs::rename(&self.part_path, &self.final_path)?;
        #[cfg(unix)]
        if let Some(parent) = self.final_path.parent() {
            File::open(parent)?.sync_all()?;
        }
        Ok(RecordingSummary {
            path: self.final_path.clone(),
            sample_rate_hz: self.sample_rate_hz,
            channels: self.channels,
            frames: self.data_bytes / (2 * u64::from(self.channels)),
        })
    }
}

fn wav_header(sample_rate_hz: u32, channels: u16, data_bytes: u64) -> [u8; HEADER_LEN as usize] {
    let channels = channels.max(1);
    let block_align = channels * 2;
    let data = u32::try_from(data_bytes).unwrap_or(u32::MAX);
    let mut h = [0u8; HEADER_LEN as usize];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&data.saturating_add(36).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&channels.to_le_bytes());
    h[24..28].copy_from_slice(&sample_rate_hz.to_le_bytes());
    h[28..32].copy_from_slice(&(sample_rate_hz * u32::from(block_align)).to_le_bytes());
    h[32..34].copy_from_slice(&block_align.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn writes_valid_wav_and_renames_on_finish() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec =
            WavPartRecorder::create(dir.path(), 48_000, 2, RecorderTiming::default()).unwrap();
        rec.write_interleaved(&vec![0.25f32; 48_000 * 2]).unwrap(); // 1 s estéreo
        let summary = rec.finish().unwrap();

        assert!(!dir.path().join(PART_FILE).exists());
        let bytes = std::fs::read(&summary.path).unwrap();
        assert_eq!(bytes.len(), 44 + 48_000 * 2 * 2);
        assert_eq!(u32_at(&bytes, 4) as usize, bytes.len() - 8);
        assert_eq!(u32_at(&bytes, 40) as usize, bytes.len() - 44);
        assert_eq!(summary.frames, 48_000);
        assert_eq!(summary.duration_ms(), 1_000);
        assert_eq!(
            i16::from_le_bytes([bytes[44], bytes[45]]),
            (0.25 * 32767.0f32).round() as i16
        );
    }

    #[test]
    fn crash_leaves_part_valid_up_to_last_flush() {
        let dir = tempfile::tempdir().unwrap();
        let timing = RecorderTiming {
            flush_interval: Duration::ZERO,
            fsync_interval: Duration::from_secs(3600),
        };
        let mut rec = WavPartRecorder::create(dir.path(), 16_000, 1, timing).unwrap();
        rec.write_interleaved(&vec![0.1f32; 16_000]).unwrap();
        rec.write_interleaved(&vec![0.1f32; 8_000]).unwrap();
        drop(rec); // simula SIGKILL: sem finish()

        let bytes = std::fs::read(dir.path().join(PART_FILE)).unwrap();
        assert_eq!(bytes.len(), 44 + 24_000 * 2);
        assert_eq!(
            u32_at(&bytes, 40),
            24_000 * 2,
            "cabeçalho já reflete o último flush"
        );
    }

    #[test]
    fn refuses_to_overwrite_existing_part() {
        let dir = tempfile::tempdir().unwrap();
        let _first =
            WavPartRecorder::create(dir.path(), 16_000, 1, RecorderTiming::default()).unwrap();
        assert!(WavPartRecorder::create(dir.path(), 16_000, 1, RecorderTiming::default()).is_err());
    }

    #[test]
    fn clips_out_of_range_samples() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec =
            WavPartRecorder::create(dir.path(), 8_000, 1, RecorderTiming::default()).unwrap();
        rec.write_interleaved(&[2.0, -2.0]).unwrap();
        let bytes = std::fs::read(rec.finish().unwrap().path).unwrap();
        assert_eq!(i16::from_le_bytes([bytes[44], bytes[45]]), i16::MAX);
        assert_eq!(i16::from_le_bytes([bytes[46], bytes[47]]), -i16::MAX);
    }
}
