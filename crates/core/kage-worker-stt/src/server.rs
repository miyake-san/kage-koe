//! Laço do worker: lê quadros, despacha ao motor, responde e encerra por ociosidade.
//!
//! Uma thread dedicada lê o `stdin` e entrega as mensagens por um canal; o laço principal espera no
//! canal com o prazo de ociosidade (`idle_shutdown`). O prazo recomeça a cada mensagem atendida,
//! então a inferência em andamento nunca conta como ociosidade. O worker também sai quando o
//! `stdin` fecha (o processo pai morreu): nunca fica órfão segurando RAM.

use std::io::{Read, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use crate::engine::{AudioChunk, EngineFactory, SttEngine};
use kage_worker_protocol::{read_message, write_message, ErrorKind, Message, ProtocolError};

/// Configuração do laço.
#[derive(Debug, Clone, Copy, Default)]
pub struct ServerConfig {
    /// Encerra depois deste tempo sem receber pedidos. `None` = nunca encerra sozinho.
    pub idle_shutdown: Option<Duration>,
}

/// Por que o laço terminou.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// O cliente mandou `Shutdown`.
    Shutdown,
    /// O `stdin` fechou (cliente morreu ou soltou o pipe).
    InputClosed,
    /// Nenhum pedido dentro de `idle_shutdown`: o processo sai e devolve a RAM/VRAM ao SO.
    IdleTimeout,
}

/// Roda o worker até um dos motivos de [`ExitReason`]. Erro de protocolo irrecuperável (quadro
/// corrompido) ou falha ao escrever a resposta terminam com `Err`.
pub fn serve<R, W>(
    input: R,
    mut output: W,
    mut factory: EngineFactory,
    config: ServerConfig,
) -> Result<ExitReason, ProtocolError>
where
    R: Read + Send + 'static,
    W: Write,
{
    let (tx, rx) = mpsc::channel::<Result<Message, ProtocolError>>();
    // A thread de leitura vive até o `stdin` fechar; se o laço sair antes (ociosidade), o processo
    // termina e leva a thread junto.
    thread::Builder::new()
        .name("kage-worker-stdin".to_string())
        .spawn(move || {
            let mut input = input;
            loop {
                match read_message(&mut input) {
                    Ok(Some(message)) => {
                        if tx.send(Ok(message)).is_err() {
                            return;
                        }
                    }
                    // Fim limpo: ao soltar `tx`, o laço vê `Disconnected`.
                    Ok(None) => return,
                    Err(error) => {
                        let _ = tx.send(Err(error));
                        return;
                    }
                }
            }
        })
        .map_err(ProtocolError::Io)?;

    let mut engine: Option<Box<dyn SttEngine>> = None;
    loop {
        let received = match config.idle_shutdown {
            Some(idle) => rx.recv_timeout(idle),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let message = match received {
            Ok(Ok(message)) => message,
            Ok(Err(error)) => {
                // Quadro corrompido: o fluxo não tem como ressincronizar. Avisa e sai.
                let _ = write_message(
                    &mut output,
                    &Message::Error {
                        request_id: None,
                        kind: ErrorKind::Fatal,
                        message: format!("quadro inválido: {error}"),
                    },
                );
                return Err(error);
            }
            Err(RecvTimeoutError::Timeout) => return Ok(ExitReason::IdleTimeout),
            Err(RecvTimeoutError::Disconnected) => return Ok(ExitReason::InputClosed),
        };

        match message {
            Message::Init(params) => {
                // Libera o modelo anterior antes de carregar o novo (pico de RAM menor).
                engine = None;
                match factory(&params) {
                    Ok(loaded) => {
                        let name = loaded.name().to_string();
                        engine = Some(loaded);
                        write_message(&mut output, &Message::Ready { engine: name })?;
                    }
                    Err(error) => write_message(
                        &mut output,
                        &Message::Error {
                            request_id: None,
                            kind: error.kind,
                            message: error.message,
                        },
                    )?,
                }
            }
            Message::Transcribe(request) => {
                let reply = match engine.as_mut() {
                    None => Message::Error {
                        request_id: Some(request.request_id),
                        kind: ErrorKind::InvalidRequest,
                        message: "worker sem modelo carregado (envie Init antes)".to_string(),
                    },
                    Some(engine) => {
                        let audio = AudioChunk {
                            sample_rate_hz: request.sample_rate_hz,
                            pcm: &request.pcm_f32,
                            language: request.language.as_deref(),
                        };
                        match engine.transcribe(audio) {
                            Ok(segments) => Message::Result {
                                request_id: request.request_id,
                                segments,
                            },
                            Err(error) => Message::Error {
                                request_id: Some(request.request_id),
                                kind: error.kind,
                                message: error.message,
                            },
                        }
                    }
                };
                write_message(&mut output, &reply)?;
            }
            Message::Ping => write_message(&mut output, &Message::Pong)?,
            Message::Shutdown => return Ok(ExitReason::Shutdown),
            Message::Ready { .. }
            | Message::Result { .. }
            | Message::Error { .. }
            | Message::Pong => write_message(
                &mut output,
                &Message::Error {
                    request_id: None,
                    kind: ErrorKind::InvalidRequest,
                    message: "mensagem inesperada para o worker".to_string(),
                },
            )?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::EngineError;
    use crate::fake::{FakeBehavior, FakeEngine};
    use kage_worker_protocol::{InitParams, TranscribeRequest};
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    /// `Write` que acumula bytes num buffer compartilhado.
    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn fake_factory() -> EngineFactory {
        Box::new(|params: &InitParams| {
            FakeEngine::load(params, FakeBehavior::Normal)
                .map(|e| Box::new(e) as Box<dyn SttEngine>)
        })
    }

    fn encode_all(messages: &[Message]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for m in messages {
            write_message(&mut bytes, m).unwrap();
        }
        bytes
    }

    fn decode_all(bytes: Vec<u8>) -> Vec<Message> {
        let mut cursor = Cursor::new(bytes);
        let mut out = Vec::new();
        while let Some(m) = read_message(&mut cursor).unwrap() {
            out.push(m);
        }
        out
    }

    fn model_file() -> tempfile::NamedTempFile {
        tempfile::NamedTempFile::new().unwrap()
    }

    #[test]
    fn init_transcribe_ping_shutdown() {
        let model = model_file();
        let input = encode_all(&[
            Message::Init(InitParams {
                model_path: model.path().to_string_lossy().into_owned(),
                language: Some("pt".to_string()),
            }),
            Message::Ping,
            Message::Transcribe(TranscribeRequest {
                request_id: 5,
                sample_rate_hz: 16_000,
                language: None,
                pcm_f32: vec![0.0; 16_000],
            }),
            Message::Shutdown,
        ]);
        let out = SharedBuf::default();
        let reason = serve(
            Cursor::new(input),
            out.clone(),
            fake_factory(),
            ServerConfig::default(),
        )
        .unwrap();
        assert_eq!(reason, ExitReason::Shutdown);
        let replies = decode_all(out.0.lock().unwrap().clone());
        assert_eq!(replies.len(), 3, "{replies:?}");
        assert!(matches!(&replies[0], Message::Ready { engine } if engine == "fake"));
        assert_eq!(replies[1], Message::Pong);
        match &replies[2] {
            Message::Result {
                request_id,
                segments,
            } => {
                assert_eq!(*request_id, 5);
                assert_eq!(segments.len(), 1);
                assert_eq!(segments[0].end_ms, 1_000);
                assert!(segments[0].text.contains("pt"), "{}", segments[0].text);
            }
            other => panic!("esperava Result, veio {other:?}"),
        }
    }

    #[test]
    fn transcribe_sem_init_devolve_erro_sem_derrubar_o_worker() {
        let input = encode_all(&[
            Message::Transcribe(TranscribeRequest {
                request_id: 1,
                sample_rate_hz: 16_000,
                language: None,
                pcm_f32: vec![0.0; 10],
            }),
            Message::Ping,
        ]);
        let out = SharedBuf::default();
        let reason = serve(
            Cursor::new(input),
            out.clone(),
            fake_factory(),
            ServerConfig::default(),
        )
        .unwrap();
        // Entrada acabou sem Shutdown: o stdin fechou.
        assert_eq!(reason, ExitReason::InputClosed);
        let replies = decode_all(out.0.lock().unwrap().clone());
        assert!(matches!(
            &replies[0],
            Message::Error {
                request_id: Some(1),
                kind: ErrorKind::InvalidRequest,
                ..
            }
        ));
        assert_eq!(replies[1], Message::Pong);
    }

    #[test]
    fn init_com_modelo_inexistente_e_fatal() {
        let input = encode_all(&[Message::Init(InitParams {
            model_path: "/caminho/que/nao/existe.bin".to_string(),
            language: None,
        })]);
        let out = SharedBuf::default();
        serve(
            Cursor::new(input),
            out.clone(),
            fake_factory(),
            ServerConfig::default(),
        )
        .unwrap();
        let replies = decode_all(out.0.lock().unwrap().clone());
        assert!(matches!(
            &replies[0],
            Message::Error {
                request_id: None,
                kind: ErrorKind::Fatal,
                ..
            }
        ));
    }

    #[test]
    fn quadro_corrompido_responde_erro_e_termina_com_err() {
        let out = SharedBuf::default();
        let result = serve(
            Cursor::new(vec![0xFF, 0xFF, 0xFF, 0xFF, 3]),
            out.clone(),
            fake_factory(),
            ServerConfig::default(),
        );
        assert!(matches!(result, Err(ProtocolError::FrameTooLarge { .. })));
        let replies = decode_all(out.0.lock().unwrap().clone());
        assert!(matches!(
            &replies[0],
            Message::Error {
                kind: ErrorKind::Fatal,
                ..
            }
        ));
    }

    /// Leitor que só entrega bytes quando o teste solta (simula o `stdin` aberto e silencioso).
    struct BlockingReader(mpsc::Receiver<Vec<u8>>, Vec<u8>);

    impl Read for BlockingReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.1.is_empty() {
                match self.0.recv() {
                    Ok(chunk) => self.1 = chunk,
                    Err(_) => return Ok(0),
                }
            }
            let n = buf.len().min(self.1.len());
            buf[..n].copy_from_slice(&self.1[..n]);
            self.1.drain(..n);
            Ok(n)
        }
    }

    #[test]
    fn ociosidade_encerra_o_laco() {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let out = SharedBuf::default();
        let started = std::time::Instant::now();
        let reason = serve(
            BlockingReader(rx, Vec::new()),
            out,
            fake_factory(),
            ServerConfig {
                idle_shutdown: Some(Duration::from_millis(150)),
            },
        )
        .unwrap();
        assert_eq!(reason, ExitReason::IdleTimeout);
        assert!(started.elapsed() >= Duration::from_millis(150));
        drop(tx);
    }

    #[test]
    fn engine_error_vira_quadro_error_com_a_classe_certa() {
        struct Falha;
        impl SttEngine for Falha {
            fn name(&self) -> &str {
                "falha"
            }
            fn transcribe(
                &mut self,
                _: AudioChunk<'_>,
            ) -> Result<Vec<kage_worker_protocol::WorkerSegment>, EngineError> {
                Err(EngineError::retryable("inferência falhou"))
            }
        }
        let model = model_file();
        let input = encode_all(&[
            Message::Init(InitParams {
                model_path: model.path().to_string_lossy().into_owned(),
                language: None,
            }),
            Message::Transcribe(TranscribeRequest {
                request_id: 3,
                sample_rate_hz: 16_000,
                language: None,
                pcm_f32: vec![0.0; 4],
            }),
        ]);
        let out = SharedBuf::default();
        serve(
            Cursor::new(input),
            out.clone(),
            Box::new(|_| Ok(Box::new(Falha) as Box<dyn SttEngine>)),
            ServerConfig::default(),
        )
        .unwrap();
        let replies = decode_all(out.0.lock().unwrap().clone());
        assert!(matches!(
            &replies[1],
            Message::Error { request_id: Some(3), kind: ErrorKind::Retryable, message } if message == "inferência falhou"
        ));
    }
}
