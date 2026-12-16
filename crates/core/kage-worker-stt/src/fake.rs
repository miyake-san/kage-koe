//! `FakeEngine`: motor determinístico para testes (sem modelo real, sem `cmake`).
//!
//! Para cada pedido devolve **um** segmento cobrindo todo o áudio, com texto
//! `fake[<idioma>]: <n> amostras a <sr> Hz`. O `Init` exige que o arquivo do modelo exista (imita o
//! motor real e permite testar a falha fatal de modelo ausente).
//!
//! [`FakeBehavior`] liga comportamentos ruins para os testes de integração do cliente (worker que
//! morre, que trava, que suja o `stdout` ou que responde lixo). Em produção o binário só usa o
//! `FakeEngine` se for chamado com `--engine fake`.

use std::io::{self, Write};
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use crate::engine::{AudioChunk, EngineError, SttEngine};
use kage_worker_protocol::{InitParams, WorkerSegment};

/// Comportamento do `FakeEngine` ao transcrever.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FakeBehavior {
    /// Responde normalmente.
    #[default]
    Normal,
    /// Encerra o processo (código 101) sem responder: simula `SIGSEGV`/OOM do código C++.
    CrashOnTranscribe,
    /// Dorme por tempo indeterminado: simula um worker travado.
    HangOnTranscribe,
    /// Escreve no `stdout` (como o `printf` do whisper.cpp) antes de responder normalmente.
    /// O binário redireciona o fd 1, então o protocolo não pode ser afetado.
    NoisyStdout,
    /// A resposta de `Transcribe` sai com um cabeçalho de quadro corrompido (ver [`MangleResponses`]).
    CorruptResponse,
}

impl FromStr for FakeBehavior {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "normal" => Ok(Self::Normal),
            "crash_on_transcribe" => Ok(Self::CrashOnTranscribe),
            "hang_on_transcribe" => Ok(Self::HangOnTranscribe),
            "noisy_stdout" => Ok(Self::NoisyStdout),
            "corrupt_response" => Ok(Self::CorruptResponse),
            other => Err(format!(
                "comportamento fake desconhecido `{other}` (normal, crash_on_transcribe, \
                 hang_on_transcribe, noisy_stdout, corrupt_response)"
            )),
        }
    }
}

pub struct FakeEngine {
    behavior: FakeBehavior,
    language: Option<String>,
}

impl FakeEngine {
    /// "Carrega" o modelo: só confere que o arquivo existe.
    pub fn load(params: &InitParams, behavior: FakeBehavior) -> Result<Self, EngineError> {
        if !Path::new(&params.model_path).is_file() {
            return Err(EngineError::fatal(format!(
                "modelo não encontrado: {}",
                params.model_path
            )));
        }
        Ok(Self {
            behavior,
            language: params.language.clone(),
        })
    }
}

impl SttEngine for FakeEngine {
    fn name(&self) -> &str {
        "fake"
    }

    fn transcribe(&mut self, audio: AudioChunk<'_>) -> Result<Vec<WorkerSegment>, EngineError> {
        match self.behavior {
            FakeBehavior::CrashOnTranscribe => std::process::exit(101),
            FakeBehavior::HangOnTranscribe => loop {
                std::thread::sleep(Duration::from_secs(3_600));
            },
            FakeBehavior::NoisyStdout => {
                println!("ruído do whisper.cpp no stdout: isto não pode chegar ao protocolo");
            }
            FakeBehavior::Normal | FakeBehavior::CorruptResponse => {}
        }
        let language = audio
            .language
            .or(self.language.as_deref())
            .unwrap_or("auto");
        Ok(vec![WorkerSegment {
            start_ms: 0,
            end_ms: audio.duration_ms(),
            text: format!(
                "fake[{language}]: {} amostras a {} Hz",
                audio.pcm.len(),
                audio.sample_rate_hz
            ),
            confidence: Some(1.0),
        }])
    }
}

/// Envolve a saída do protocolo e, no **segundo** quadro escrito (o `Result`; o primeiro é o
/// `Ready`), troca os bytes por um cabeçalho com tamanho acima do teto. Só para
/// [`FakeBehavior::CorruptResponse`].
pub struct MangleResponses<W: Write> {
    inner: W,
    frames_flushed: usize,
    mangled: bool,
}

impl<W: Write> MangleResponses<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            frames_flushed: 0,
            mangled: false,
        }
    }
}

impl<W: Write> Write for MangleResponses<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.frames_flushed == 1 && !self.mangled {
            self.mangled = true;
            // len = 0xFFFFFFFF (acima do teto), tipo = Result.
            self.inner.write_all(&[0xFF, 0xFF, 0xFF, 0xFF, 4])?;
            return Ok(buf.len());
        }
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.frames_flushed += 1;
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(path: &Path) -> InitParams {
        InitParams {
            model_path: path.to_string_lossy().into_owned(),
            language: Some("pt".to_string()),
        }
    }

    #[test]
    fn resposta_e_deterministica_e_cobre_todo_o_audio() {
        let model = tempfile::NamedTempFile::new().unwrap();
        let mut engine = FakeEngine::load(&params(model.path()), FakeBehavior::Normal).unwrap();
        let audio = AudioChunk {
            sample_rate_hz: 16_000,
            pcm: &vec![0.0; 8_000],
            language: None,
        };
        let a = engine.transcribe(audio).unwrap();
        let b = engine.transcribe(audio).unwrap();
        assert_eq!(a, b);
        assert_eq!(a[0].end_ms, 500);
        assert_eq!(a[0].text, "fake[pt]: 8000 amostras a 16000 Hz");
        let en = engine
            .transcribe(AudioChunk {
                language: Some("en"),
                ..audio
            })
            .unwrap();
        assert!(en[0].text.starts_with("fake[en]"));
    }

    #[test]
    fn modelo_ausente_e_fatal() {
        let err = FakeEngine::load(
            &InitParams {
                model_path: "/nao/existe".to_string(),
                language: None,
            },
            FakeBehavior::Normal,
        )
        .err()
        .expect("deve falhar");
        assert_eq!(err.kind, kage_worker_protocol::ErrorKind::Fatal);
    }

    #[test]
    fn comportamentos_sao_parseados() {
        assert_eq!(
            "crash_on_transcribe".parse::<FakeBehavior>().unwrap(),
            FakeBehavior::CrashOnTranscribe
        );
        assert!("zzz".parse::<FakeBehavior>().is_err());
    }
}
