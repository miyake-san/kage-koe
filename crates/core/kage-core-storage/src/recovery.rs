//! Reparo de áudio parcial após crash/`SIGKILL` (RFC 04 §3.1.4).
//!
//! - `audio.wav.part`: recalcula os tamanhos `RIFF`/`data` e alinha ao `block_align`.
//! - `audio.opus.part`: mantém apenas as páginas Ogg consecutivas com CRC válido.

use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::StorageError;

/// Informações recuperadas do cabeçalho do áudio reparado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RepairedAudio {
    pub sample_rate_hz: Option<u32>,
    pub channels: Option<u16>,
    pub bytes_kept: u64,
    pub duration_ms: Option<u64>,
}

/// Corrige um WAV truncado in-place. Falha se o cabeçalho `RIFF/WAVE` + `fmt ` + `data` não existir.
pub fn repair_wav_in_place(path: &Path) -> Result<RepairedAudio, StorageError> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let file_len = file.metadata()?.len();
    let invalid = |why: &str| StorageError::Recovery(format!("{}: {why}", path.display()));

    let mut riff = [0u8; 12];
    file.read_exact(&mut riff)
        .map_err(|_| invalid("arquivo menor que o cabeçalho RIFF"))?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(invalid("cabeçalho RIFF/WAVE ausente"));
    }

    let mut pos = 12u64;
    let mut fmt: Option<(u16, u32, u16)> = None; // (channels, sample_rate, block_align)
    loop {
        if pos + 8 > file_len {
            return Err(invalid("chunk `data` não encontrado"));
        }
        file.seek(SeekFrom::Start(pos))?;
        let mut header = [0u8; 8];
        file.read_exact(&mut header)?;
        let id = &header[0..4];
        let size = u32::from_le_bytes(header[4..8].try_into().unwrap()) as u64;

        if id == b"fmt " {
            let mut body = [0u8; 16];
            file.read_exact(&mut body)
                .map_err(|_| invalid("chunk `fmt ` truncado"))?;
            let channels = u16::from_le_bytes([body[2], body[3]]);
            let sample_rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            let block_align = u16::from_le_bytes([body[12], body[13]]);
            fmt = Some((channels, sample_rate, block_align));
        } else if id == b"data" {
            let (channels, sample_rate, block_align) =
                fmt.ok_or_else(|| invalid("chunk `data` antes de `fmt `"))?;
            let data_start = pos + 8;
            let align = u64::from(block_align.max(1));
            let data_len = (file_len.saturating_sub(data_start) / align) * align;
            let total = data_start + data_len;

            file.set_len(total)?;
            file.seek(SeekFrom::Start(4))?;
            file.write_all(&u32::try_from(total - 8).unwrap_or(u32::MAX).to_le_bytes())?;
            file.seek(SeekFrom::Start(pos + 4))?;
            file.write_all(&u32::try_from(data_len).unwrap_or(u32::MAX).to_le_bytes())?;
            file.sync_all()?;
            let frames = data_len / align;
            let duration_ms =
                (sample_rate > 0).then(|| frames.saturating_mul(1000) / u64::from(sample_rate));
            return Ok(RepairedAudio {
                sample_rate_hz: Some(sample_rate),
                channels: Some(channels),
                bytes_kept: total,
                duration_ms,
            });
        }
        // Chunks têm tamanho par (byte de padding quando ímpar).
        pos += 8 + size + (size & 1);
    }
}

/// Trunca um Ogg no fim da última página íntegra. Falha se nem a primeira página for válida.
pub fn repair_ogg_in_place(path: &Path) -> Result<RepairedAudio, StorageError> {
    let valid_len = last_valid_ogg_offset(path)?;
    if valid_len == 0 {
        return Err(StorageError::Recovery(format!(
            "{}: nenhuma página Ogg válida",
            path.display()
        )));
    }
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_len(valid_len)?;
    file.sync_all()?;
    Ok(RepairedAudio {
        bytes_kept: valid_len,
        ..RepairedAudio::default()
    })
}

fn last_valid_ogg_offset(path: &Path) -> Result<u64, StorageError> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut offset = 0u64;
    let mut page = Vec::with_capacity(64 * 1024);

    loop {
        page.clear();
        let mut header = [0u8; 27];
        if reader.read_exact(&mut header).is_err() || &header[0..4] != b"OggS" || header[4] != 0 {
            return Ok(offset);
        }
        let mut lacing = vec![0u8; header[26] as usize];
        if reader.read_exact(&mut lacing).is_err() {
            return Ok(offset);
        }
        let body_len: usize = lacing.iter().map(|&b| b as usize).sum();
        let mut body = vec![0u8; body_len];
        if reader.read_exact(&mut body).is_err() {
            return Ok(offset);
        }

        let expected_crc = u32::from_le_bytes(header[22..26].try_into().unwrap());
        page.extend_from_slice(&header);
        page[22..26].fill(0);
        page.extend_from_slice(&lacing);
        page.extend_from_slice(&body);
        if ogg_crc32(&page) != expected_crc {
            return Ok(offset);
        }
        offset += page.len() as u64;
    }
}

/// CRC-32 do Ogg: polinômio 0x04C11DB7, valor inicial 0, sem reflexão e sem XOR final.
pub(crate) fn ogg_crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut r = (i as u32) << 24;
            for _ in 0..8 {
                r = if r & 0x8000_0000 != 0 {
                    (r << 1) ^ 0x04C1_1DB7
                } else {
                    r << 1
                };
            }
            *slot = r;
        }
        t
    });
    data.iter().fold(0u32, |crc, &b| {
        (crc << 8) ^ table[((crc >> 24) as u8 ^ b) as usize]
    })
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::ogg_crc32;

    /// WAV PCM 16-bit com cabeçalho cujos tamanhos ainda estão zerados (como em um crash).
    pub fn truncated_wav(sample_rate: u32, channels: u16, pcm_bytes: usize) -> Vec<u8> {
        let block_align = channels * 2;
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&channels.to_le_bytes());
        v.extend_from_slice(&sample_rate.to_le_bytes());
        v.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        v.extend_from_slice(&block_align.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend((0..pcm_bytes).map(|i| (i % 251) as u8));
        v
    }

    /// Uma página Ogg válida (CRC correto) com o corpo informado (< 255 bytes).
    pub fn ogg_page(seq: u32, body: &[u8]) -> Vec<u8> {
        assert!(body.len() < 255);
        let mut p = Vec::new();
        p.extend_from_slice(b"OggS");
        p.push(0);
        p.push(if seq == 0 { 0x02 } else { 0x00 });
        p.extend_from_slice(&(u64::from(seq) * 960).to_le_bytes());
        p.extend_from_slice(&0x4B41_4745u32.to_le_bytes());
        p.extend_from_slice(&seq.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.push(1);
        p.push(body.len() as u8);
        p.extend_from_slice(body);
        let crc = ogg_crc32(&p);
        p[22..26].copy_from_slice(&crc.to_le_bytes());
        p
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    #[test]
    fn repairs_wav_sizes_and_drops_partial_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav.part");
        // 1001 bytes de PCM estéreo 16-bit (block_align = 4) → último frame parcial descartado.
        std::fs::write(&path, truncated_wav(48_000, 2, 1001)).unwrap();

        let info = repair_wav_in_place(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();

        assert_eq!(info.sample_rate_hz, Some(48_000));
        assert_eq!(info.channels, Some(2));
        assert_eq!(bytes.len(), 44 + 1000);
        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            (44 + 1000 - 8) as u32
        );
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 1000);
    }

    #[test]
    fn rejects_wav_without_riff_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav.part");
        std::fs::write(&path, b"garbage-not-a-wav-file-at-all").unwrap();
        assert!(matches!(
            repair_wav_in_place(&path),
            Err(StorageError::Recovery(_))
        ));
    }

    #[test]
    fn truncates_ogg_after_last_valid_page() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.opus.part");
        let p0 = ogg_page(0, b"OpusHead-fake");
        let p1 = ogg_page(1, &[7u8; 120]);
        let p2 = ogg_page(2, &[9u8; 200]);
        let mut data = [p0.clone(), p1.clone()].concat();
        data.extend_from_slice(&p2[..p2.len() - 50]); // página final cortada no meio pelo crash
        std::fs::write(&path, &data).unwrap();

        let info = repair_ogg_in_place(&path).unwrap();
        assert_eq!(info.bytes_kept as usize, p0.len() + p1.len());
        assert_eq!(std::fs::read(&path).unwrap(), [p0, p1].concat());
    }

    #[test]
    fn stops_at_page_with_corrupted_crc() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.opus.part");
        let p0 = ogg_page(0, b"head");
        let mut p1 = ogg_page(1, b"payload");
        let last = p1.len() - 1;
        p1[last] ^= 0xFF;
        std::fs::write(&path, [p0.clone(), p1].concat()).unwrap();

        assert_eq!(
            repair_ogg_in_place(&path).unwrap().bytes_kept as usize,
            p0.len()
        );
    }

    #[test]
    fn ogg_crc_matches_reference_vector() {
        // Vetor de referência do CRC-32/MPEG-2 sem XOR final e init 0 ("CRC-32/OGG"): "123456789".
        assert_eq!(ogg_crc32(b"123456789"), 0x89A1_897F);
    }
}
