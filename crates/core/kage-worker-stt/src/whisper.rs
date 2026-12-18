//! `WhisperEngine`: whisper.cpp via `whisper-rs` (feature `whisper`).
//!
//! Módulo do **binário** `kage-worker-stt` (declarado em `main.rs`), não da biblioteca: nenhum
//! outro pacote alcança o `whisper-rs` por aqui (T26).
//!
//! **Não compilado nesta máquina de desenvolvimento** (sem `cmake`): foi escrito contra o código
//! fonte do `whisper-rs` 0.16.0 e precisa de `cargo build -p kage-worker-stt --features whisper`
//! no Mac do mantenedor (roteiro no relatório da T17).
//!
//! Guardrails anti-alucinação da RFC 02 §4.4: `no_speech_thold = 0.60`, `logprob_thold = -1.0`,
//! `entropy_thold = 2.4`, sem contexto entre chunks, `suppress_blank` e `suppress_nst`.
//! Ainda não usa `hotwords` como `initial_prompt` (o protocolo não os carrega; fica para a T23/T16).

use std::path::Path;

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use kage_worker_protocol::{InitParams, WorkerSegment};
use kage_worker_stt::engine::{AudioChunk, EngineError, SttEngine};

/// Whisper exige PCM mono de 16 kHz.
const WHISPER_SAMPLE_RATE_HZ: u32 = 16_000;

pub struct WhisperEngine {
    context: WhisperContext,
    /// Idioma do `Init`; `None` = detecção automática.
    language: Option<String>,
}

impl WhisperEngine {
    /// Carrega o modelo `ggml-*.bin`. O SHA-256 já deve ter sido verificado pelo `ModelManager`.
    pub fn load(params: &InitParams) -> Result<Self, EngineError> {
        // Silencia os logs do whisper.cpp/ggml (sem backend `log`/`tracing` ativo eles somem).
        // O `stdout` do protocolo está blindado de qualquer jeito (fd 1 redirecionado ao `stderr`).
        whisper_rs::install_logging_hooks();

        let path = Path::new(&params.model_path);
        if !path.is_file() {
            return Err(EngineError::fatal(format!(
                "modelo não encontrado: {}",
                params.model_path
            )));
        }
        let context = WhisperContext::new_with_params(path, WhisperContextParameters::default())
            .map_err(|e| EngineError::fatal(format!("falha ao carregar o modelo whisper: {e}")))?;
        Ok(Self {
            context,
            language: params.language.clone(),
        })
    }
}

impl SttEngine for WhisperEngine {
    fn name(&self) -> &str {
        "whisper"
    }

    fn transcribe(&mut self, audio: AudioChunk<'_>) -> Result<Vec<WorkerSegment>, EngineError> {
        if audio.sample_rate_hz != WHISPER_SAMPLE_RATE_HZ {
            return Err(EngineError::invalid_request(format!(
                "whisper exige {WHISPER_SAMPLE_RATE_HZ} Hz, recebeu {} Hz",
                audio.sample_rate_hz
            )));
        }
        if audio.pcm.is_empty() {
            return Err(EngineError::invalid_request("áudio vazio"));
        }

        let mut state = self
            .context
            .create_state()
            .map_err(|e| EngineError::retryable(format!("falha ao criar o estado: {e}")))?;

        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        let language = audio
            .language
            .or(self.language.as_deref())
            .unwrap_or("auto");
        params.set_language(Some(language));
        params.set_translate(false);
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_no_speech_thold(0.60);
        params.set_logprob_thold(-1.0);
        params.set_entropy_thold(2.4);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        state
            .full(params, audio.pcm)
            .map_err(|e| EngineError::retryable(format!("falha na inferência: {e}")))?;

        let mut segments = Vec::new();
        for segment in state.as_iter() {
            let text = segment
                .to_str_lossy()
                .map_err(|e| EngineError::retryable(format!("texto do segmento inválido: {e}")))?
                .trim()
                .to_string();
            if text.is_empty() {
                continue;
            }
            // Os timestamps do whisper.cpp são em centésimos de segundo.
            segments.push(WorkerSegment {
                start_ms: u64::try_from(segment.start_timestamp()).unwrap_or(0) * 10,
                end_ms: u64::try_from(segment.end_timestamp()).unwrap_or(0) * 10,
                text,
                // O whisper.cpp não dá uma confiança calibrada por segmento.
                confidence: None,
            });
        }
        Ok(segments)
    }
}
