//! Conversão pós-sessão `audio.wav` → `audio.flac` (RFC 07 §6.1.2).
//!
//! - **Streaming:** o WAV é lido e codificado quadro a quadro (memória constante, independente da
//!   duração; 1 h estéreo 48 kHz caberia em ~1,4 GB se fosse carregada inteira).
//! - **Sem perdas e verificado:** depois de gravar o FLAC, ele é decodificado (`claxon`) e
//!   comparado amostra a amostra com o WAV. Só então o chamador pode apagar o WAV.
//! - **Atômico:** o FLAC é escrito num temporário oculto e renomeado; um crash no meio deixa só um
//!   órfão `.audio.flac.tmp.*`, removido por `recover_on_startup`.
//!
//! Suporta o formato que o gravador do Core produz: WAV PCM 16-bit, 1–8 canais.

use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use flacenc::component::{BitRepr, StreamInfo};
use flacenc::error::{SourceError, Verify};
use flacenc::source::{Context, Fill, FrameBuf, Source};

use crate::atomic::temp_path_for;
use crate::StorageError;

/// Formato PCM extraído do cabeçalho WAV.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavFormat {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub data_offset: u64,
    pub data_len: u64,
}

impl WavFormat {
    pub fn frames(&self) -> u64 {
        let block = u64::from(self.channels.max(1)) * u64::from(self.bits_per_sample / 8).max(1);
        self.data_len / block
    }
}

/// Resultado de uma conversão verificada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlacConversion {
    pub frames: u64,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub wav_bytes: u64,
    pub flac_bytes: u64,
}

fn codec_err(context: &str, detail: impl std::fmt::Display) -> StorageError {
    StorageError::Recovery(format!("{context}: {detail}"))
}

/// Lê o cabeçalho de um WAV PCM (chunks `fmt ` e `data`), tolerando chunks extras.
pub fn read_wav_format(path: &Path) -> Result<WavFormat, StorageError> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    let invalid = |why: &str| codec_err(&path.display().to_string(), why);

    let mut riff = [0u8; 12];
    file.read_exact(&mut riff)
        .map_err(|_| invalid("menor que o cabeçalho RIFF"))?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(invalid("cabeçalho RIFF/WAVE ausente"));
    }
    let mut pos = 12u64;
    let mut fmt: Option<(u16, u16, u32, u16)> = None; // (tag, canais, taxa, bits)
    while pos + 8 <= file_len {
        file.seek(SeekFrom::Start(pos))?;
        let mut header = [0u8; 8];
        file.read_exact(&mut header)?;
        let size = u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap()));
        match &header[0..4] {
            b"fmt " => {
                let mut body = [0u8; 16];
                file.read_exact(&mut body)
                    .map_err(|_| invalid("chunk `fmt ` truncado"))?;
                fmt = Some((
                    u16::from_le_bytes([body[0], body[1]]),
                    u16::from_le_bytes([body[2], body[3]]),
                    u32::from_le_bytes(body[4..8].try_into().unwrap()),
                    u16::from_le_bytes([body[14], body[15]]),
                ));
            }
            b"data" => {
                let (tag, channels, rate, bits) =
                    fmt.ok_or_else(|| invalid("`data` antes de `fmt `"))?;
                if tag != 1 {
                    return Err(invalid("só PCM inteiro (format tag 1) é suportado"));
                }
                let data_offset = pos + 8;
                // Tamanho declarado zerado ou maior que o arquivo (gravação interrompida): usa o real.
                let available = file_len - data_offset;
                let data_len = if size == 0 || size > available {
                    available
                } else {
                    size
                };
                return Ok(WavFormat {
                    sample_rate_hz: rate,
                    channels,
                    bits_per_sample: bits,
                    data_offset,
                    data_len,
                });
            }
            _ => {}
        }
        pos += 8 + size + (size & 1);
    }
    Err(invalid("chunk `data` não encontrado"))
}

/// Fonte `flacenc` que lê PCM 16-bit direto do arquivo, em blocos.
struct WavPcm16Source {
    reader: BufReader<File>,
    format: WavFormat,
    remaining_bytes: u64,
    buf: Vec<u8>,
}

impl WavPcm16Source {
    fn open(path: &Path, format: WavFormat) -> Result<Self, StorageError> {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(format.data_offset))?;
        let block = u64::from(format.channels) * 2;
        Ok(Self {
            reader: BufReader::with_capacity(256 * 1024, file),
            format,
            remaining_bytes: format.data_len - format.data_len % block,
            buf: Vec::new(),
        })
    }
}

impl Source for WavPcm16Source {
    fn channels(&self) -> usize {
        usize::from(self.format.channels)
    }

    fn bits_per_sample(&self) -> usize {
        16
    }

    fn sample_rate(&self) -> usize {
        self.format.sample_rate_hz as usize
    }

    fn read_samples<F: Fill>(
        &mut self,
        block_size: usize,
        dest: &mut F,
    ) -> Result<usize, SourceError> {
        let frame_bytes = usize::from(self.format.channels) * 2;
        let want = (block_size * frame_bytes).min(self.remaining_bytes as usize);
        if want == 0 {
            return Ok(0);
        }
        self.buf.resize(want, 0);
        self.reader
            .read_exact(&mut self.buf)
            .map_err(SourceError::from_io_error)?;
        self.remaining_bytes -= want as u64;
        dest.fill_le_bytes(&self.buf, 2)?;
        Ok(want / frame_bytes)
    }

    fn len_hint(&self) -> Option<usize> {
        Some(self.format.frames() as usize)
    }
}

/// Codifica `wav` em `flac` (streaming, atômico) e verifica amostra a amostra.
/// Em qualquer falha o destino não é criado e o WAV permanece intacto.
pub fn convert_wav_to_flac(wav: &Path, flac: &Path) -> Result<FlacConversion, StorageError> {
    let format = read_wav_format(wav)?;
    if format.bits_per_sample != 16 {
        return Err(codec_err(
            &wav.display().to_string(),
            "só WAV PCM 16-bit é convertido para FLAC",
        ));
    }
    if format.channels == 0 || format.channels > 8 || format.sample_rate_hz == 0 {
        return Err(codec_err(
            &wav.display().to_string(),
            "formato de canais/taxa inválido",
        ));
    }
    let tmp = temp_path_for(flac);
    let result = encode_to(&tmp, wav, format).and_then(|flac_bytes| {
        verify_flac_matches_wav(&tmp, wav, format)?;
        Ok(flac_bytes)
    });
    let flac_bytes = match result {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
    };
    std::fs::rename(&tmp, flac)?;
    #[cfg(unix)]
    if let Some(dir) = dir_to_sync(flac) {
        File::open(dir)?.sync_all()?;
    }
    Ok(FlacConversion {
        frames: format.frames(),
        sample_rate_hz: format.sample_rate_hz,
        channels: format.channels,
        wav_bytes: std::fs::metadata(wav)?.len(),
        flac_bytes,
    })
}

/// Diretório a sincronizar depois do `rename` do `arquivo`. Um caminho relativo sem pasta
/// (`audio.flac`) tem pai vazio, e `File::open("")` falha: nesse caso o diretório é o atual.
#[cfg(unix)]
fn dir_to_sync(arquivo: &Path) -> Option<&Path> {
    arquivo.parent().map(|pai| {
        if pai.as_os_str().is_empty() {
            Path::new(".")
        } else {
            pai
        }
    })
}

fn encode_to(out_path: &Path, wav: &Path, format: WavFormat) -> Result<u64, StorageError> {
    let ctx = |e: &dyn std::fmt::Display| codec_err("codificação FLAC", e);
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, e)| ctx(&e))?;
    let block_size = config.block_size;
    let mut source = WavPcm16Source::open(wav, format)?;

    let mut info =
        StreamInfo::new(source.sample_rate(), source.channels(), 16).map_err(|e| ctx(&e))?;
    info.set_block_sizes(block_size, block_size)
        .map_err(|e| ctx(&e))?;

    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out_path)?;
    let mut out = BufWriter::with_capacity(256 * 1024, file);
    // "fLaC" + cabeçalho do bloco STREAMINFO (último bloco, 34 bytes) + corpo provisório.
    out.write_all(b"fLaC")?;
    out.write_all(&[0x80, 0x00, 0x00, 0x22])?;
    out.write_all(&[0u8; 34])?;

    let mut buffers = (
        FrameBuf::with_size(source.channels(), block_size).map_err(|e| ctx(&e))?,
        Context::new(16, source.channels()),
    );
    let mut sink = flacenc::bitsink::ByteSink::new();
    let (mut min_frame, mut max_frame) = (usize::MAX, 0usize);
    let mut written: u64 = 8 + 34;
    loop {
        let read = source
            .read_samples(block_size, &mut buffers)
            .map_err(|e| ctx(&e))?;
        if read == 0 {
            break;
        }
        let frame_number = buffers.1.current_frame_number().unwrap_or(0);
        let frame = flacenc::encode_fixed_size_frame(&config, &buffers.0, frame_number, &info)
            .map_err(|e| ctx(&e))?;
        sink.clear();
        frame.write(&mut sink).map_err(|e| ctx(&format!("{e:?}")))?;
        let bytes = sink.as_slice();
        out.write_all(bytes)?;
        written += bytes.len() as u64;
        min_frame = min_frame.min(bytes.len());
        max_frame = max_frame.max(bytes.len());
    }

    let total = buffers.1.total_samples();
    info.set_md5_digest(&buffers.1.md5_digest());
    info.set_total_samples(total);
    if total > 0 {
        info.set_frame_sizes(min_frame, max_frame)
            .map_err(|e| ctx(&e))?;
    }
    sink.clear();
    info.write(&mut sink).map_err(|e| ctx(&format!("{e:?}")))?;
    if sink.as_slice().len() != 34 {
        return Err(ctx(&"STREAMINFO com tamanho inesperado"));
    }
    let mut file = out
        .into_inner()
        .map_err(|e| StorageError::Io(e.into_error()))?;
    file.seek(SeekFrom::Start(8))?;
    file.write_all(sink.as_slice())?;
    file.sync_all()?;
    Ok(written)
}

/// Decodifica o FLAC e compara cada amostra com o WAV de origem.
pub fn verify_flac_matches_wav(
    flac: &Path,
    wav: &Path,
    format: WavFormat,
) -> Result<(), StorageError> {
    let fail = |why: String| codec_err("verificação FLAC", why);
    let mut reader = claxon::FlacReader::open(flac).map_err(|e| fail(e.to_string()))?;
    let info = reader.streaminfo();
    if info.channels != u32::from(format.channels)
        || info.sample_rate != format.sample_rate_hz
        || info.bits_per_sample != 16
    {
        return Err(fail("formato do FLAC difere do WAV".into()));
    }
    if info.samples != Some(format.frames()) {
        return Err(fail(format!(
            "{:?} frames no FLAC, {} no WAV",
            info.samples,
            format.frames()
        )));
    }

    let mut wav_file = File::open(wav)?;
    wav_file.seek(SeekFrom::Start(format.data_offset))?;
    let mut wav_reader = BufReader::with_capacity(256 * 1024, wav_file);
    let mut pair = [0u8; 2];
    let expected = format.frames() * u64::from(format.channels);
    let mut compared: u64 = 0;
    for sample in reader.samples() {
        let decoded = sample.map_err(|e| fail(e.to_string()))?;
        wav_reader
            .read_exact(&mut pair)
            .map_err(|_| fail("WAV terminou antes do FLAC".into()))?;
        let original = i32::from(i16::from_le_bytes(pair));
        if decoded != original {
            return Err(fail(format!(
                "amostra {compared} difere ({decoded} ≠ {original})"
            )));
        }
        compared += 1;
    }
    if compared != expected {
        return Err(fail(format!(
            "{compared} amostras decodificadas, {expected} esperadas"
        )));
    }
    Ok(())
}

/// Formato básico de um FLAC (para `metadata.json`), sem decodificar o áudio.
pub fn read_flac_format(path: &Path) -> Option<(u32, u16)> {
    let reader = claxon::FlacReader::open(path).ok()?;
    let info = reader.streaminfo();
    Some((info.sample_rate, info.channels as u16))
}

/// Duração pelo cabeçalho do FLAC, sem decodificar o áudio.
pub(crate) fn flac_duration_ms(path: &Path) -> Option<u64> {
    let info = claxon::FlacReader::open(path).ok()?.streaminfo();
    let rate = u64::from(info.sample_rate);
    info.samples?.saturating_mul(1000).checked_div(rate)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::recovery::test_support::truncated_wav;

    /// WAV PCM16 válido (cabeçalho com tamanhos corretos) com um seno + ruído determinístico.
    pub(crate) fn sine_wav(path: &Path, rate: u32, channels: u16, frames: usize) {
        let mut pcm = Vec::with_capacity(frames * usize::from(channels) * 2);
        let mut lcg: u32 = 12345;
        for i in 0..frames {
            for c in 0..channels {
                lcg = lcg.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let noise = ((lcg >> 16) as i32 % 64) - 32;
                let s = ((i as f64 * (440.0 + 110.0 * f64::from(c)) * 2.0 * std::f64::consts::PI
                    / f64::from(rate))
                .sin()
                    * 12_000.0) as i32
                    + noise;
                pcm.extend_from_slice(&(s as i16).to_le_bytes());
            }
        }
        let mut wav = truncated_wav(rate, channels, 0);
        let data_len = pcm.len() as u32;
        wav[4..8].copy_from_slice(&(36 + data_len).to_le_bytes());
        wav[40..44].copy_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(&pcm);
        std::fs::write(path, wav).unwrap();
    }

    #[test]
    fn converts_stereo_wav_losslessly_and_smaller() {
        let dir = tempfile::tempdir().unwrap();
        let (wav, flac) = (dir.path().join("audio.wav"), dir.path().join("audio.flac"));
        // 1,5 s estéreo 48 kHz: força vários quadros + um quadro final parcial.
        sine_wav(&wav, 48_000, 2, 72_000 + 123);

        let report = convert_wav_to_flac(&wav, &flac).unwrap();
        assert_eq!(report.frames, 72_123);
        assert_eq!((report.sample_rate_hz, report.channels), (48_000, 2));
        assert!(report.flac_bytes < report.wav_bytes, "{report:?}");
        assert_eq!(read_flac_format(&flac), Some((48_000, 2)));
        // Verificação independente (o conversor já verificou internamente).
        verify_flac_matches_wav(&flac, &wav, read_wav_format(&wav).unwrap()).unwrap();
        assert!(wav.exists(), "apagar o WAV é decisão do chamador");
    }

    #[cfg(unix)]
    #[test]
    fn syncs_the_current_directory_when_the_destination_has_no_parent() {
        assert_eq!(dir_to_sync(Path::new("audio.flac")), Some(Path::new(".")));
        assert_eq!(
            dir_to_sync(Path::new("sessao/audio.flac")),
            Some(Path::new("sessao"))
        );
        assert_eq!(dir_to_sync(Path::new("/")), None);
        // O diretório devolvido para um caminho relativo simples precisa abrir de verdade.
        File::open(dir_to_sync(Path::new("audio.flac")).unwrap())
            .unwrap()
            .sync_all()
            .unwrap();
    }

    #[test]
    fn converts_mono_and_crash_shaped_wav_with_zeroed_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let (wav, flac) = (dir.path().join("audio.wav"), dir.path().join("audio.flac"));
        // Cabeçalho com tamanhos zerados (como um `.part` antes do reparo): usa o tamanho real.
        std::fs::write(&wav, truncated_wav(16_000, 1, 32_000)).unwrap();
        let report = convert_wav_to_flac(&wav, &flac).unwrap();
        assert_eq!(report.frames, 16_000);
    }

    #[test]
    fn verification_detects_a_mismatched_flac() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, flac) = (
            dir.path().join("a.wav"),
            dir.path().join("b.wav"),
            dir.path().join("a.flac"),
        );
        sine_wav(&a, 16_000, 1, 8_000);
        sine_wav(&b, 16_000, 1, 8_000);
        // Altera uma amostra de `b`: mesmo tamanho, conteúdo diferente.
        let mut bytes = std::fs::read(&b).unwrap();
        bytes[44 + 1000] ^= 0x40;
        std::fs::write(&b, bytes).unwrap();

        convert_wav_to_flac(&a, &flac).unwrap();
        let err = verify_flac_matches_wav(&flac, &b, read_wav_format(&b).unwrap()).unwrap_err();
        assert!(err.to_string().contains("difere"), "{err}");
    }

    #[test]
    fn rejects_non_pcm16_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let (wav, flac) = (dir.path().join("audio.wav"), dir.path().join("audio.flac"));
        let mut bytes = truncated_wav(48_000, 2, 400);
        bytes[34..36].copy_from_slice(&24u16.to_le_bytes()); // 24-bit declarado
        std::fs::write(&wav, bytes).unwrap();

        assert!(convert_wav_to_flac(&wav, &flac).is_err());
        assert!(!flac.exists());
        let leftovers = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .count();
        assert_eq!(leftovers, 1, "só o WAV original deve restar");
    }
}
