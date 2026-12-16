//! Protocolo entre o chamador e o worker do PDF (`stdin`/`stdout`, sem portas TCP).
//!
//! Mesmo formato de quadro do protocolo do worker de STT (`kage-worker-protocol`, T17/T26):
//!
//! ```text
//! +----------------+-----------+------------------------+
//! | len: u32 (LE)  | tipo: u8  | payload (len bytes)    |
//! +----------------+-----------+------------------------+
//! ```
//!
//! `len` conta só o payload. O tamanho é validado contra [`MAX_FRAME_BYTES`] **antes** de ler o
//! payload, e o payload cresce conforme os bytes chegam (um cabeçalho mentiroso não reserva
//! 256 MiB de uma vez).
//!
//! Payloads:
//! - [`FrameType::Render`] (pedido): `versão: u8` + `n_inputs: u32` + `n × (chave, valor)` +
//!   `fonte` + `n_arquivos: u32` + `n × (caminho, bytes)`. Cada texto ou bloco de bytes é
//!   `len: u32 LE` + conteúdo; textos são UTF-8;
//! - [`FrameType::Pdf`] (resposta): os bytes do PDF, sem envelope;
//! - [`FrameType::Error`] (resposta): `classe: u8` ([`WorkerErrorKind`]) + mensagem UTF-8.
//!
//! O `stdout` do worker é exclusivo do protocolo: o Typst é Rust puro e não escreve no fd 1;
//! pânicos e diagnósticos vão para o `stderr`.

use std::io::{self, Read, Write};

use thiserror::Error;

/// Tamanho do cabeçalho: `len: u32` + `tipo: u8`.
pub const HEADER_LEN: usize = 5;

/// Teto de um quadro (pedido ou resposta): 256 MiB. O emissor Typst já corta o corpo em 64 MiB
/// (`EmitLimits`); a folga cobre arquivos extras e PDFs com imagens.
pub const MAX_FRAME_BYTES: usize = 256 * 1024 * 1024;

/// Versão do payload de [`FrameType::Render`].
pub const PROTOCOL_VERSION: u8 = 1;

/// Teto da mensagem de erro devolvida pelo worker (diagnósticos do Typst podem ser longos).
pub const MAX_ERROR_MESSAGE_BYTES: usize = 64 * 1024;

/// Tipo do quadro (o byte logo após o tamanho).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameType {
    /// Pedido de compilação (chamador → worker).
    Render = 1,
    /// PDF pronto (worker → chamador).
    Pdf = 2,
    /// Falha tipada (worker → chamador).
    Error = 3,
}

impl FrameType {
    /// Interpreta o byte de tipo; `None` para um tipo desconhecido.
    #[must_use]
    pub fn from_u8(byte: u8) -> Option<Self> {
        Some(match byte {
            1 => Self::Render,
            2 => Self::Pdf,
            3 => Self::Error,
            _ => return None,
        })
    }
}

/// Classe da falha informada pelo worker num quadro [`FrameType::Error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WorkerErrorKind {
    /// `PdfError::InvalidInput` (caminho virtual inválido, nome reservado).
    InvalidInput = 1,
    /// `PdfError::Compile` (diagnósticos do Typst).
    Compile = 2,
    /// `PdfError::Export`.
    Export = 3,
    /// Pânico dentro da compilação (o worker responde e encerra).
    Panic = 4,
    /// Pedido malformado (versão, tamanhos, UTF-8).
    BadRequest = 5,
}

impl WorkerErrorKind {
    /// Interpreta o byte de classe; `None` para uma classe desconhecida.
    #[must_use]
    pub fn from_u8(byte: u8) -> Option<Self> {
        Some(match byte {
            1 => Self::InvalidInput,
            2 => Self::Compile,
            3 => Self::Export,
            4 => Self::Panic,
            5 => Self::BadRequest,
            _ => return None,
        })
    }
}

/// Falhas do protocolo (quadro inválido, truncado ou I/O).
#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("erro de I/O no protocolo: {0}")]
    Io(#[from] io::Error),
    #[error("tipo de quadro desconhecido: {0:#04x}")]
    UnknownType(u8),
    #[error("quadro de {len} bytes excede o teto de {max} bytes")]
    FrameTooLarge { len: usize, max: usize },
    #[error("quadro truncado (a conexão fechou no meio de um quadro)")]
    Truncated,
    #[error("payload malformado: {0}")]
    Malformed(String),
}

/// Um quadro lido do outro lado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub frame_type: FrameType,
    pub payload: Vec<u8>,
}

/// Escreve um quadro e dá `flush`.
///
/// # Erros
/// [`ProtocolError::FrameTooLarge`] se o payload passa de [`MAX_FRAME_BYTES`] (nada é escrito);
/// [`ProtocolError::Io`] se a escrita falha.
pub fn write_frame<W: Write>(
    writer: &mut W,
    frame_type: FrameType,
    payload: &[u8],
) -> Result<(), ProtocolError> {
    let len = checked_len(payload.len())?;
    let mut header = [0_u8; HEADER_LEN];
    header[..4].copy_from_slice(&len.to_le_bytes());
    header[4] = frame_type as u8;
    writer.write_all(&header)?;
    writer.write_all(payload)?;
    writer.flush()?;
    Ok(())
}

/// Lê um quadro. `Ok(None)` = o outro lado fechou a conexão **entre** quadros (fim limpo).
///
/// # Erros
/// Tamanho acima do teto, tipo desconhecido, quadro truncado ou falha de I/O.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Option<Frame>, ProtocolError> {
    let mut header = [0_u8; HEADER_LEN];
    let mut filled = 0;
    while filled < HEADER_LEN {
        match reader.read(&mut header[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => return Err(ProtocolError::Truncated),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge {
            len,
            max: MAX_FRAME_BYTES,
        });
    }
    let frame_type = FrameType::from_u8(header[4]).ok_or(ProtocolError::UnknownType(header[4]))?;
    // `take` + `read_to_end`: o buffer cresce com os bytes que de fato chegam.
    let mut payload = Vec::new();
    reader.take(len as u64).read_to_end(&mut payload)?;
    if payload.len() != len {
        return Err(ProtocolError::Truncated);
    }
    Ok(Some(Frame {
        frame_type,
        payload,
    }))
}

fn checked_len(len: usize) -> Result<u32, ProtocolError> {
    if len > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge {
            len,
            max: MAX_FRAME_BYTES,
        });
    }
    u32::try_from(len).map_err(|_| ProtocolError::FrameTooLarge {
        len,
        max: MAX_FRAME_BYTES,
    })
}

/// Pedido de compilação: fonte Typst + `sys.inputs` + arquivos do sistema de arquivos virtual.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RenderRequest {
    pub source: String,
    pub inputs: Vec<(String, String)>,
    pub files: Vec<(String, Vec<u8>)>,
}

impl RenderRequest {
    /// Serializa o payload de [`FrameType::Render`].
    ///
    /// # Erros
    /// [`ProtocolError::FrameTooLarge`] se o pedido inteiro passa de [`MAX_FRAME_BYTES`].
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let total = 1
            + 4
            + self
                .inputs
                .iter()
                .map(|(k, v)| 8 + k.len() + v.len())
                .sum::<usize>()
            + 4
            + self.source.len()
            + 4
            + self
                .files
                .iter()
                .map(|(p, d)| 8 + p.len() + d.len())
                .sum::<usize>();
        checked_len(total)?;

        let mut out = Vec::with_capacity(total);
        out.push(PROTOCOL_VERSION);
        put_u32(&mut out, self.inputs.len())?;
        for (key, value) in &self.inputs {
            put_bytes(&mut out, key.as_bytes())?;
            put_bytes(&mut out, value.as_bytes())?;
        }
        put_bytes(&mut out, self.source.as_bytes())?;
        put_u32(&mut out, self.files.len())?;
        for (path, data) in &self.files {
            put_bytes(&mut out, path.as_bytes())?;
            put_bytes(&mut out, data)?;
        }
        Ok(out)
    }

    /// Lê o payload de [`FrameType::Render`]. Nenhuma contagem vinda do outro lado reserva
    /// memória antes de os bytes correspondentes existirem no payload.
    ///
    /// # Erros
    /// [`ProtocolError::Malformed`] para versão desconhecida, tamanhos que passam do payload,
    /// UTF-8 inválido ou bytes sobrando.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut cursor = Cursor { rest: payload };
        let version = cursor.u8()?;
        if version != PROTOCOL_VERSION {
            return Err(ProtocolError::Malformed(format!(
                "versão do pedido {version} (esperada {PROTOCOL_VERSION})"
            )));
        }
        let n_inputs = cursor.u32()?;
        let mut inputs = Vec::new();
        for _ in 0..n_inputs {
            let key = cursor.string("chave de input")?;
            let value = cursor.string("valor de input")?;
            inputs.push((key, value));
        }
        let source = cursor.string("fonte Typst")?;
        let n_files = cursor.u32()?;
        let mut files = Vec::new();
        for _ in 0..n_files {
            let path = cursor.string("caminho de arquivo")?;
            let data = cursor.bytes()?.to_vec();
            files.push((path, data));
        }
        if !cursor.rest.is_empty() {
            return Err(ProtocolError::Malformed(format!(
                "{} bytes sobrando no fim do pedido",
                cursor.rest.len()
            )));
        }
        Ok(Self {
            source,
            inputs,
            files,
        })
    }
}

/// Payload de [`FrameType::Error`]: classe + mensagem (cortada em [`MAX_ERROR_MESSAGE_BYTES`],
/// sempre numa fronteira de caractere).
#[must_use]
pub fn encode_error(kind: WorkerErrorKind, message: &str) -> Vec<u8> {
    let message = truncate_on_char_boundary(message, MAX_ERROR_MESSAGE_BYTES);
    let mut out = Vec::with_capacity(1 + message.len());
    out.push(kind as u8);
    out.extend_from_slice(message.as_bytes());
    out
}

/// Lê o payload de [`FrameType::Error`]. O teto de [`MAX_ERROR_MESSAGE_BYTES`] vale também deste
/// lado: um worker fora do padrão não faz o chamador carregar (e repassar) uma mensagem enorme.
///
/// # Erros
/// [`ProtocolError::Malformed`] para payload vazio, classe desconhecida ou UTF-8 inválido.
pub fn decode_error(payload: &[u8]) -> Result<(WorkerErrorKind, String), ProtocolError> {
    let (&kind, message) = payload
        .split_first()
        .ok_or_else(|| ProtocolError::Malformed("quadro de erro vazio".into()))?;
    let kind = WorkerErrorKind::from_u8(kind)
        .ok_or_else(|| ProtocolError::Malformed(format!("classe de erro desconhecida: {kind}")))?;
    let message = std::str::from_utf8(message)
        .map_err(|_| ProtocolError::Malformed("mensagem de erro não é UTF-8".into()))?;
    Ok((
        kind,
        truncate_on_char_boundary(message, MAX_ERROR_MESSAGE_BYTES).to_owned(),
    ))
}

/// Os primeiros `max` bytes de `text`, recuando até uma fronteira de caractere.
fn truncate_on_char_boundary(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn put_u32(out: &mut Vec<u8>, value: usize) -> Result<(), ProtocolError> {
    out.extend_from_slice(&checked_len(value)?.to_le_bytes());
    Ok(())
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), ProtocolError> {
    put_u32(out, bytes.len())?;
    out.extend_from_slice(bytes);
    Ok(())
}

/// Leitor sequencial de um payload já em memória.
struct Cursor<'a> {
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        if n > self.rest.len() {
            return Err(ProtocolError::Malformed(format!(
                "campo de {n} bytes, mas só restam {} no pedido",
                self.rest.len()
            )));
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<usize, ProtocolError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }

    fn bytes(&mut self) -> Result<&'a [u8], ProtocolError> {
        let len = self.u32()?;
        self.take(len)
    }

    fn string(&mut self, what: &str) -> Result<String, ProtocolError> {
        let bytes = self.bytes()?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| ProtocolError::Malformed(format!("{what} não é UTF-8")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> RenderRequest {
        RenderRequest {
            source: "= Título\n\nolá #sys.inputs.at(\"date\")".into(),
            inputs: vec![
                ("date".into(), "2026-12-15".into()),
                ("title".into(), "Ata".into()),
            ],
            files: vec![("/dados.txt".into(), b"conteudo \x00\xff".to_vec())],
        }
    }

    #[test]
    fn render_request_round_trips() {
        let request = sample();
        let encoded = request.encode().unwrap();
        assert_eq!(RenderRequest::decode(&encoded).unwrap(), request);
    }

    #[test]
    fn frame_round_trips_and_eof_between_frames_is_clean() {
        let mut wire = Vec::new();
        write_frame(&mut wire, FrameType::Pdf, b"%PDF-1.7").unwrap();
        let mut reader = wire.as_slice();
        let frame = read_frame(&mut reader).unwrap().unwrap();
        assert_eq!(frame.frame_type, FrameType::Pdf);
        assert_eq!(frame.payload, b"%PDF-1.7");
        assert!(read_frame(&mut reader).unwrap().is_none());
    }

    #[test]
    fn oversized_header_is_refused_before_reading_the_payload() {
        let len = u32::try_from(MAX_FRAME_BYTES + 1).unwrap();
        let mut wire = len.to_le_bytes().to_vec();
        wire.push(FrameType::Render as u8);
        match read_frame(&mut wire.as_slice()) {
            Err(ProtocolError::FrameTooLarge { len: l, .. }) => assert_eq!(l, MAX_FRAME_BYTES + 1),
            other => panic!("esperado FrameTooLarge, obtido {other:?}"),
        }
    }

    #[test]
    fn truncated_header_or_payload_is_an_error() {
        assert!(matches!(
            read_frame(&mut [1_u8, 0].as_slice()),
            Err(ProtocolError::Truncated)
        ));
        let mut wire = 10_u32.to_le_bytes().to_vec();
        wire.push(FrameType::Pdf as u8);
        wire.extend_from_slice(b"curto");
        assert!(matches!(
            read_frame(&mut wire.as_slice()),
            Err(ProtocolError::Truncated)
        ));
    }

    #[test]
    fn unknown_frame_type_is_an_error() {
        let mut wire = 0_u32.to_le_bytes().to_vec();
        wire.push(0x7f);
        assert!(matches!(
            read_frame(&mut wire.as_slice()),
            Err(ProtocolError::UnknownType(0x7f))
        ));
    }

    #[test]
    fn malformed_requests_are_rejected_without_huge_allocations() {
        // Versão errada.
        assert!(matches!(
            RenderRequest::decode(&[9]),
            Err(ProtocolError::Malformed(_))
        ));
        // Contagem de inputs absurda sem os bytes correspondentes.
        let mut wire = vec![PROTOCOL_VERSION];
        wire.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            RenderRequest::decode(&wire),
            Err(ProtocolError::Malformed(_))
        ));
        // Bytes sobrando.
        let mut ok = sample().encode().unwrap();
        ok.push(0);
        assert!(matches!(
            RenderRequest::decode(&ok),
            Err(ProtocolError::Malformed(_))
        ));
        // Fonte que não é UTF-8.
        let mut bad = vec![PROTOCOL_VERSION];
        bad.extend_from_slice(&0_u32.to_le_bytes());
        bad.extend_from_slice(&1_u32.to_le_bytes());
        bad.push(0xff);
        bad.extend_from_slice(&0_u32.to_le_bytes());
        assert!(matches!(
            RenderRequest::decode(&bad),
            Err(ProtocolError::Malformed(_))
        ));
    }

    #[test]
    fn error_payload_round_trips_and_is_capped_on_a_char_boundary() {
        let payload = encode_error(WorkerErrorKind::Compile, "falhou: ação");
        assert_eq!(
            decode_error(&payload).unwrap(),
            (WorkerErrorKind::Compile, "falhou: ação".to_owned())
        );
        let long = "é".repeat(MAX_ERROR_MESSAGE_BYTES);
        let (_, message) = decode_error(&encode_error(WorkerErrorKind::Panic, &long)).unwrap();
        assert!(message.len() <= MAX_ERROR_MESSAGE_BYTES);
        // Lado do chamador: um worker fora do padrão que mande uma mensagem enorme é cortado.
        let mut oversized = vec![WorkerErrorKind::Panic as u8];
        oversized.extend("ç".repeat(MAX_ERROR_MESSAGE_BYTES).as_bytes());
        let (_, message) = decode_error(&oversized).unwrap();
        assert!(message.len() <= MAX_ERROR_MESSAGE_BYTES && !message.is_empty());
        assert!(message.chars().all(|c| c == 'ç'));
        assert!(decode_error(&[]).is_err());
        assert!(decode_error(&[42, b'x']).is_err());
    }
}
