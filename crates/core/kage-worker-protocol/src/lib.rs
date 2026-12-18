//! `kage-worker-protocol`: protocolo IPC binário entre o cliente (`kage-core-stt`, módulo
//! `whisper_worker`) e o worker (`kage-worker-stt`), por `stdin`/`stdout` (RFC 02 §4.1, ADR-0006).
//!
//! Esta crate é uma folha do grafo: depende só de `serde`, `serde_json` e `thiserror`, sem
//! `whisper-rs`, sem `tokio` e sem outra crate `kage-*`. O cliente e o worker dependem dela, e não
//! um do outro, então não há ciclo `kage-core-stt` ↔ `kage-worker-stt` (T26).
//!
//! Zero portas TCP. Cada mensagem é um **quadro**:
//!
//! ```text
//! +----------------+-----------+------------------------+
//! | len: u32 (LE)  | tipo: u8  | payload (len bytes)    |
//! +----------------+-----------+------------------------+
//! ```
//!
//! `len` conta só o payload (não inclui o byte de tipo). O cabeçalho tem [`HEADER_LEN`] = 5 bytes.
//! O tamanho é validado contra [`MAX_PAYLOAD_BYTES`] **antes** de qualquer alocação: um quadro com
//! tamanho absurdo (corrupção ou par malicioso) é recusado sem reservar memória.
//!
//! Payloads:
//! - mensagens de controle (`Init`, `Ready`, `Result`, `Error`) em JSON compacto;
//! - `Transcribe` em binário, sem Base64 (o áudio são milhares de `f32`):
//!   `request_id: u64 LE | sample_rate_hz: u32 LE | lang_len: u8 | lang (UTF-8) | pcm f32 LE…`;
//! - `Shutdown`, `Ping` e `Pong` sem payload.
//!
//! **O `stdout` é exclusivo do protocolo.** Logs e `printf` de bibliotecas C++ vão para `stderr`
//! (o binário redireciona o fd 1 para o fd 2 e fica com uma cópia privada do `stdout` original).

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Tamanho do cabeçalho: `len: u32` + `tipo: u8`.
pub const HEADER_LEN: usize = 5;

/// Teto do payload: 64 MiB (≈ 17 min de PCM `f32` a 16 kHz). Acima disso o quadro é recusado.
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;

/// Bytes fixos antes do idioma e do PCM em `Transcribe` (`request_id` + `sample_rate_hz` + `lang_len`).
const TRANSCRIBE_FIXED_LEN: usize = 8 + 4 + 1;

/// Tipo do quadro (o byte logo após o tamanho).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MessageType {
    Init = 1,
    Ready = 2,
    Transcribe = 3,
    Result = 4,
    Error = 5,
    Shutdown = 6,
    Ping = 7,
    Pong = 8,
}

impl MessageType {
    pub fn from_u8(byte: u8) -> Option<Self> {
        Some(match byte {
            1 => Self::Init,
            2 => Self::Ready,
            3 => Self::Transcribe,
            4 => Self::Result,
            5 => Self::Error,
            6 => Self::Shutdown,
            7 => Self::Ping,
            8 => Self::Pong,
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
    #[error("JSON inválido no payload: {0}")]
    Json(#[from] serde_json::Error),
}

/// Cabeçalho já validado: tipo conhecido e tamanho dentro do teto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub message_type: MessageType,
    pub payload_len: usize,
}

impl FrameHeader {
    /// Interpreta os 5 bytes do cabeçalho. Não aloca: a recusa acontece antes de ler o payload.
    pub fn parse(bytes: [u8; HEADER_LEN]) -> Result<Self, ProtocolError> {
        let len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        if len > MAX_PAYLOAD_BYTES {
            return Err(ProtocolError::FrameTooLarge {
                len,
                max: MAX_PAYLOAD_BYTES,
            });
        }
        let message_type =
            MessageType::from_u8(bytes[4]).ok_or(ProtocolError::UnknownType(bytes[4]))?;
        Ok(Self {
            message_type,
            payload_len: len,
        })
    }
}

/// Parâmetros de `Init`: carrega o modelo e fixa o idioma padrão.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitParams {
    pub model_path: String,
    /// Código ISO-639-1 (`"pt"`, `"en"`). `None` = detecção automática.
    pub language: Option<String>,
}

/// Pedido de transcrição (áudio mono `f32`).
#[derive(Debug, Clone, PartialEq)]
pub struct TranscribeRequest {
    pub request_id: u64,
    pub sample_rate_hz: u32,
    /// Sobrepõe o idioma do `Init` neste pedido (a dica por canal, T16). `None` = usa o do `Init`.
    pub language: Option<String>,
    pub pcm_f32: Vec<f32>,
}

/// Segmento devolvido pelo worker. Os tempos são **relativos ao início do áudio do pedido**;
/// quem sabe a sessão e o canal (o cliente) monta o `TranscriptSegment`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub confidence: Option<f32>,
}

/// Classe da falha informada pelo worker (o cliente a converte em `ProviderFailure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// Vale tentar de novo (falha pontual de inferência).
    Retryable,
    /// Não adianta repetir neste worker (modelo ausente/corrompido, motor não compilado).
    Fatal,
    /// O pedido é que é inválido (formato de áudio, tamanho).
    InvalidRequest,
}

/// Mensagem do protocolo, nos dois sentidos.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// Cliente → worker: carrega o modelo.
    Init(InitParams),
    /// Worker → cliente: modelo carregado, `engine` é o nome do motor.
    Ready {
        engine: String,
    },
    /// Cliente → worker.
    Transcribe(TranscribeRequest),
    /// Worker → cliente.
    Result {
        request_id: u64,
        segments: Vec<WorkerSegment>,
    },
    /// Worker → cliente. `request_id = None` quando o erro é do `Init` ou do protocolo.
    Error {
        request_id: Option<u64>,
        kind: ErrorKind,
        message: String,
    },
    /// Cliente → worker: encerra com saída limpa.
    Shutdown,
    Ping,
    Pong,
}

#[derive(Serialize, Deserialize)]
struct ReadyBody {
    engine: String,
}

#[derive(Serialize, Deserialize)]
struct ResultBody {
    request_id: u64,
    segments: Vec<WorkerSegment>,
}

#[derive(Serialize, Deserialize)]
struct ErrorBody {
    request_id: Option<u64>,
    kind: ErrorKind,
    message: String,
}

impl Message {
    pub fn message_type(&self) -> MessageType {
        match self {
            Self::Init(_) => MessageType::Init,
            Self::Ready { .. } => MessageType::Ready,
            Self::Transcribe(_) => MessageType::Transcribe,
            Self::Result { .. } => MessageType::Result,
            Self::Error { .. } => MessageType::Error,
            Self::Shutdown => MessageType::Shutdown,
            Self::Ping => MessageType::Ping,
            Self::Pong => MessageType::Pong,
        }
    }

    fn encode_payload(&self) -> Result<Vec<u8>, ProtocolError> {
        Ok(match self {
            Self::Init(params) => serde_json::to_vec(params)?,
            Self::Ready { engine } => serde_json::to_vec(&ReadyBody {
                engine: engine.clone(),
            })?,
            Self::Transcribe(req) => {
                let lang = req.language.as_deref().unwrap_or("").as_bytes();
                let lang_len = u8::try_from(lang.len()).map_err(|_| {
                    ProtocolError::Malformed("idioma com mais de 255 bytes".to_string())
                })?;
                let mut buf = Vec::with_capacity(
                    TRANSCRIBE_FIXED_LEN + lang.len() + req.pcm_f32.len() * size_of::<f32>(),
                );
                buf.extend_from_slice(&req.request_id.to_le_bytes());
                buf.extend_from_slice(&req.sample_rate_hz.to_le_bytes());
                buf.push(lang_len);
                buf.extend_from_slice(lang);
                for sample in &req.pcm_f32 {
                    buf.extend_from_slice(&sample.to_le_bytes());
                }
                buf
            }
            Self::Result {
                request_id,
                segments,
            } => serde_json::to_vec(&ResultBody {
                request_id: *request_id,
                segments: segments.clone(),
            })?,
            Self::Error {
                request_id,
                kind,
                message,
            } => serde_json::to_vec(&ErrorBody {
                request_id: *request_id,
                kind: *kind,
                message: message.clone(),
            })?,
            Self::Shutdown | Self::Ping | Self::Pong => Vec::new(),
        })
    }

    /// Serializa o quadro inteiro (cabeçalho + payload). Recusa payload acima do teto.
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let payload = self.encode_payload()?;
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(ProtocolError::FrameTooLarge {
                len: payload.len(),
                max: MAX_PAYLOAD_BYTES,
            });
        }
        let len = u32::try_from(payload.len()).map_err(|_| ProtocolError::FrameTooLarge {
            len: payload.len(),
            max: MAX_PAYLOAD_BYTES,
        })?;
        let mut frame = Vec::with_capacity(HEADER_LEN + payload.len());
        frame.extend_from_slice(&len.to_le_bytes());
        frame.push(self.message_type() as u8);
        frame.extend_from_slice(&payload);
        Ok(frame)
    }

    /// Reconstrói a mensagem a partir do tipo e do payload já lido.
    pub fn decode(message_type: MessageType, payload: &[u8]) -> Result<Self, ProtocolError> {
        let no_payload = |msg: Message| {
            if payload.is_empty() {
                Ok(msg)
            } else {
                Err(ProtocolError::Malformed(format!(
                    "{message_type:?} não leva payload, recebeu {} bytes",
                    payload.len()
                )))
            }
        };
        match message_type {
            MessageType::Init => Ok(Self::Init(serde_json::from_slice(payload)?)),
            MessageType::Ready => {
                let body: ReadyBody = serde_json::from_slice(payload)?;
                Ok(Self::Ready {
                    engine: body.engine,
                })
            }
            MessageType::Transcribe => decode_transcribe(payload).map(Self::Transcribe),
            MessageType::Result => {
                let body: ResultBody = serde_json::from_slice(payload)?;
                Ok(Self::Result {
                    request_id: body.request_id,
                    segments: body.segments,
                })
            }
            MessageType::Error => {
                let body: ErrorBody = serde_json::from_slice(payload)?;
                Ok(Self::Error {
                    request_id: body.request_id,
                    kind: body.kind,
                    message: body.message,
                })
            }
            MessageType::Shutdown => no_payload(Self::Shutdown),
            MessageType::Ping => no_payload(Self::Ping),
            MessageType::Pong => no_payload(Self::Pong),
        }
    }
}

fn decode_transcribe(payload: &[u8]) -> Result<TranscribeRequest, ProtocolError> {
    if payload.len() < TRANSCRIBE_FIXED_LEN {
        return Err(ProtocolError::Malformed(format!(
            "Transcribe com {} bytes (mínimo {TRANSCRIBE_FIXED_LEN})",
            payload.len()
        )));
    }
    let request_id = u64::from_le_bytes(payload[0..8].try_into().expect("fatia de 8 bytes"));
    let sample_rate_hz = u32::from_le_bytes(payload[8..12].try_into().expect("fatia de 4 bytes"));
    let lang_len = payload[12] as usize;
    let lang_end = TRANSCRIBE_FIXED_LEN + lang_len;
    let lang_bytes = payload
        .get(TRANSCRIBE_FIXED_LEN..lang_end)
        .ok_or_else(|| ProtocolError::Malformed("idioma além do fim do payload".to_string()))?;
    let language = if lang_bytes.is_empty() {
        None
    } else {
        Some(
            std::str::from_utf8(lang_bytes)
                .map_err(|_| ProtocolError::Malformed("idioma não é UTF-8".to_string()))?
                .to_string(),
        )
    };
    let pcm_bytes = &payload[lang_end..];
    let (samples, remainder) = pcm_bytes.as_chunks::<{ size_of::<f32>() }>();
    if !remainder.is_empty() {
        return Err(ProtocolError::Malformed(format!(
            "PCM com {} bytes não é múltiplo de 4",
            pcm_bytes.len()
        )));
    }
    let pcm_f32 = samples.iter().map(|b| f32::from_le_bytes(*b)).collect();
    Ok(TranscribeRequest {
        request_id,
        sample_rate_hz,
        language,
        pcm_f32,
    })
}

/// Lê um quadro de um fluxo síncrono. `Ok(None)` = fim limpo do fluxo (EOF entre dois quadros);
/// EOF no meio de um quadro vira [`ProtocolError::Truncated`].
pub fn read_message<R: Read>(reader: &mut R) -> Result<Option<Message>, ProtocolError> {
    let mut header = [0u8; HEADER_LEN];
    // O primeiro byte distingue "fim limpo" de "quadro truncado".
    loop {
        match reader.read(&mut header[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    read_exact_or_truncated(reader, &mut header[1..])?;
    let parsed = FrameHeader::parse(header)?;
    // Não reserva `payload_len` de antemão: um par que anuncie 64 MiB e feche a conexão só custa o
    // que de fato chegou.
    let mut payload = Vec::with_capacity(parsed.payload_len.min(64 * 1024));
    let read = reader
        .by_ref()
        .take(parsed.payload_len as u64)
        .read_to_end(&mut payload)?;
    if read != parsed.payload_len {
        return Err(ProtocolError::Truncated);
    }
    Message::decode(parsed.message_type, &payload).map(Some)
}

fn read_exact_or_truncated<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<(), ProtocolError> {
    reader.read_exact(buf).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            ProtocolError::Truncated
        } else {
            ProtocolError::Io(e)
        }
    })
}

/// Escreve um quadro e dá `flush`.
pub fn write_message<W: Write>(writer: &mut W, message: &Message) -> Result<(), ProtocolError> {
    let frame = message.encode()?;
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn round_trip(message: &Message) -> Message {
        let frame = message.encode().expect("encode");
        let mut cursor = Cursor::new(frame);
        let decoded = read_message(&mut cursor).expect("read").expect("um quadro");
        assert!(
            read_message(&mut cursor).expect("eof").is_none(),
            "não deve sobrar nada depois do quadro"
        );
        decoded
    }

    fn sample_messages() -> Vec<Message> {
        vec![
            Message::Init(InitParams {
                model_path: "/tmp/ggml-tiny.bin".to_string(),
                language: Some("pt".to_string()),
            }),
            Message::Init(InitParams {
                model_path: "/tmp/x".to_string(),
                language: None,
            }),
            Message::Ready {
                engine: "fake".to_string(),
            },
            Message::Transcribe(TranscribeRequest {
                request_id: 42,
                sample_rate_hz: 16_000,
                language: Some("pt-BR".to_string()),
                pcm_f32: vec![0.0, 0.5, -0.25, 1.0, f32::MIN_POSITIVE],
            }),
            Message::Transcribe(TranscribeRequest {
                request_id: u64::MAX,
                sample_rate_hz: 48_000,
                language: None,
                pcm_f32: Vec::new(),
            }),
            Message::Result {
                request_id: 7,
                segments: vec![
                    WorkerSegment {
                        start_ms: 0,
                        end_ms: 1_500,
                        text: "olá, ação!".to_string(),
                        confidence: Some(0.9),
                    },
                    WorkerSegment {
                        start_ms: 1_500,
                        end_ms: 2_000,
                        text: "fim".to_string(),
                        confidence: None,
                    },
                ],
            },
            Message::Error {
                request_id: Some(9),
                kind: ErrorKind::Retryable,
                message: "falha".to_string(),
            },
            Message::Error {
                request_id: None,
                kind: ErrorKind::Fatal,
                message: "modelo ausente".to_string(),
            },
            Message::Shutdown,
            Message::Ping,
            Message::Pong,
        ]
    }

    #[test]
    fn ida_e_volta_de_todas_as_mensagens() {
        for message in sample_messages() {
            assert_eq!(round_trip(&message), message, "{message:?}");
        }
    }

    #[test]
    fn varios_quadros_em_sequencia_sao_lidos_em_ordem() {
        let mut bytes = Vec::new();
        for message in sample_messages() {
            write_message(&mut bytes, &message).expect("write");
        }
        let mut cursor = Cursor::new(bytes);
        for expected in sample_messages() {
            assert_eq!(read_message(&mut cursor).unwrap().unwrap(), expected);
        }
        assert!(read_message(&mut cursor).unwrap().is_none());
    }

    #[test]
    fn cabecalho_usa_len_u32_le_e_tipo_u8() {
        let frame = Message::Ping.encode().unwrap();
        assert_eq!(frame, vec![0, 0, 0, 0, MessageType::Ping as u8]);
        let frame = Message::Transcribe(TranscribeRequest {
            request_id: 1,
            sample_rate_hz: 16_000,
            language: None,
            pcm_f32: vec![0.0; 3],
        })
        .encode()
        .unwrap();
        let len = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
        assert_eq!(len, TRANSCRIBE_FIXED_LEN + 3 * 4);
        assert_eq!(frame[4], MessageType::Transcribe as u8);
        assert_eq!(frame.len(), HEADER_LEN + len);
    }

    #[test]
    fn fluxo_vazio_e_fim_limpo() {
        let mut cursor = Cursor::new(Vec::<u8>::new());
        assert!(read_message(&mut cursor).unwrap().is_none());
    }

    #[test]
    fn cabecalho_truncado_e_erro() {
        let mut cursor = Cursor::new(vec![0u8, 0, 0]);
        assert!(matches!(
            read_message(&mut cursor),
            Err(ProtocolError::Truncated)
        ));
    }

    #[test]
    fn payload_truncado_e_erro() {
        let mut frame = Message::Ready {
            engine: "fake".to_string(),
        }
        .encode()
        .unwrap();
        frame.truncate(frame.len() - 2);
        let mut cursor = Cursor::new(frame);
        assert!(matches!(
            read_message(&mut cursor),
            Err(ProtocolError::Truncated)
        ));
    }

    #[test]
    fn tamanho_acima_do_teto_e_recusado_sem_alocar() {
        // Só o cabeçalho (sem nenhum byte de payload): se o leitor tentasse alocar o tamanho
        // anunciado, ou ler o payload, o resultado seria outro erro (Truncated) ou um OOM.
        let len = (MAX_PAYLOAD_BYTES as u32) + 1;
        let mut header = Vec::new();
        header.extend_from_slice(&len.to_le_bytes());
        header.push(MessageType::Transcribe as u8);
        let mut cursor = Cursor::new(header);
        match read_message(&mut cursor) {
            Err(ProtocolError::FrameTooLarge { len: got, max }) => {
                assert_eq!(got, MAX_PAYLOAD_BYTES + 1);
                assert_eq!(max, MAX_PAYLOAD_BYTES);
            }
            other => panic!("esperava FrameTooLarge, veio {other:?}"),
        }
        assert!(matches!(
            FrameHeader::parse([0xFF, 0xFF, 0xFF, 0xFF, 3]),
            Err(ProtocolError::FrameTooLarge { .. })
        ));
    }

    #[test]
    fn tamanho_exatamente_no_teto_passa_no_cabecalho() {
        let len = MAX_PAYLOAD_BYTES as u32;
        let mut bytes = [0u8; HEADER_LEN];
        bytes[..4].copy_from_slice(&len.to_le_bytes());
        bytes[4] = MessageType::Transcribe as u8;
        let parsed = FrameHeader::parse(bytes).unwrap();
        assert_eq!(parsed.payload_len, MAX_PAYLOAD_BYTES);
    }

    #[test]
    fn tipo_desconhecido_e_recusado() {
        for ty in [0u8, 9, 200, 255] {
            let mut cursor = Cursor::new(vec![0, 0, 0, 0, ty]);
            assert!(
                matches!(read_message(&mut cursor), Err(ProtocolError::UnknownType(t)) if t == ty),
                "tipo {ty}"
            );
        }
    }

    #[test]
    fn transcribe_malformado_e_recusado() {
        // Curto demais.
        assert!(matches!(
            Message::decode(MessageType::Transcribe, &[1, 2, 3]),
            Err(ProtocolError::Malformed(_))
        ));
        // lang_len além do payload.
        let mut payload = vec![0u8; TRANSCRIBE_FIXED_LEN];
        payload[12] = 10;
        assert!(matches!(
            Message::decode(MessageType::Transcribe, &payload),
            Err(ProtocolError::Malformed(_))
        ));
        // PCM com bytes sobrando.
        let mut payload = vec![0u8; TRANSCRIBE_FIXED_LEN];
        payload.extend_from_slice(&[0, 0, 0]);
        assert!(matches!(
            Message::decode(MessageType::Transcribe, &payload),
            Err(ProtocolError::Malformed(_))
        ));
    }

    #[test]
    fn controle_com_payload_inesperado_ou_json_invalido_e_recusado() {
        assert!(matches!(
            Message::decode(MessageType::Ping, b"x"),
            Err(ProtocolError::Malformed(_))
        ));
        assert!(matches!(
            Message::decode(MessageType::Result, b"{nao e json"),
            Err(ProtocolError::Json(_))
        ));
    }

    #[test]
    fn idioma_com_mais_de_255_bytes_nao_codifica() {
        let message = Message::Transcribe(TranscribeRequest {
            request_id: 1,
            sample_rate_hz: 16_000,
            language: Some("x".repeat(256)),
            pcm_f32: vec![0.0],
        });
        assert!(matches!(message.encode(), Err(ProtocolError::Malformed(_))));
    }
}
