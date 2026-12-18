//! Silero VAD v5 via ONNX Runtime (`ort`, carregamento dinâmico).
//!
//! - A `libonnxruntime` é carregada em runtime (`load-dynamic`): no app ela vai assinada em
//!   `Contents/Frameworks/` (Hardened Runtime, RFC 07 §1.2.1); em desenvolvimento, aponte o caminho.
//! - Entradas do modelo v5 (mesmo contrato do `OnnxWrapper` oficial): `input` `[1, 64 + 512]`
//!   (64 amostras de contexto da janela anterior + a janela), `state` `[2, 1, 128]` e `sr` (int64).
//!   Saídas: `output` `[1, 1]` (probabilidade de fala) e `stateN` (novo estado recorrente).
//! - Uma instância por canal: o estado recorrente da sua voz não pode contaminar o da fala remota.

use std::path::Path;
use std::sync::OnceLock;

use ort::session::Session;
use ort::value::Tensor;

use crate::{VadDecision, VadError, VoiceActivityDetector};

const WINDOW: usize = 512;
const CONTEXT: usize = 64;
const STATE_LEN: usize = 2 * 128;
const SAMPLE_RATE: i64 = 16_000;

static ENVIRONMENT: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();

/// Inicializa o ONNX Runtime a partir da dylib informada (uma vez por processo).
pub fn init_runtime(dylib: &Path) -> Result<(), VadError> {
    let env = ENVIRONMENT.get_or_init(|| {
        ort::init_from(dylib)
            .map_err(|e| format!("{}: {e}", dylib.display()))?
            .with_name("kage-core-vad")
            .build()
            .map_err(|e| e.to_string())
    });
    env.as_ref()
        .map(|_| ())
        .map_err(|e| VadError::ModelNotLoaded(e.clone()))
}

fn environment() -> Result<&'static ort::environment::Environment, VadError> {
    match ENVIRONMENT.get() {
        Some(Ok(env)) => Ok(env),
        Some(Err(e)) => Err(VadError::ModelNotLoaded(e.clone())),
        None => Err(VadError::ModelNotLoaded(
            "ONNX Runtime não inicializado (chame init_runtime)".into(),
        )),
    }
}

pub struct SileroOnnxVad {
    session: Session,
    threshold: f32,
    state: Vec<f32>,
    context: Vec<f32>,
    input: Vec<f32>,
}

impl SileroOnnxVad {
    /// Abre o modelo `silero_vad.onnx` (v5). Exige [`init_runtime`] antes.
    pub fn open(model: &Path, threshold: f32) -> Result<Self, VadError> {
        let err = |e: ort::Error| VadError::ModelNotLoaded(format!("{}: {e}", model.display()));
        let session = Session::builder(environment()?)
            .map_err(err)?
            .with_intra_threads(1)
            .map_err(|e| VadError::ModelNotLoaded(e.to_string()))?
            .commit_from_file(model)
            .map_err(err)?;
        Ok(Self {
            session,
            threshold,
            state: vec![0.0; STATE_LEN],
            context: vec![0.0; CONTEXT],
            input: Vec::with_capacity(CONTEXT + WINDOW),
        })
    }
}

impl VoiceActivityDetector for SileroOnnxVad {
    fn process_frame(&mut self, pcm: &[f32]) -> Result<VadDecision, VadError> {
        if pcm.len() != WINDOW {
            return Err(VadError::InvalidFrameLength {
                expected: WINDOW,
                actual: pcm.len(),
            });
        }
        let infer = |e: ort::Error| VadError::Inference(e.to_string());
        self.input.clear();
        self.input.extend_from_slice(&self.context);
        self.input.extend_from_slice(pcm);

        let input =
            Tensor::from_array(([1usize, CONTEXT + WINDOW], self.input.clone())).map_err(infer)?;
        let state = Tensor::from_array(([2usize, 1, 128], self.state.clone())).map_err(infer)?;
        let sr = Tensor::from_array(([1usize], vec![SAMPLE_RATE])).map_err(infer)?;
        let outputs = self
            .session
            .run(ort::inputs!["input" => input, "state" => state, "sr" => sr])
            .map_err(infer)?;

        let (_, prob) = outputs["output"]
            .try_extract_tensor::<f32>()
            .map_err(infer)?;
        let probability = *prob
            .first()
            .ok_or_else(|| VadError::Inference("saída vazia".into()))?;
        let (_, new_state) = outputs["stateN"]
            .try_extract_tensor::<f32>()
            .map_err(infer)?;
        if new_state.len() == STATE_LEN {
            self.state.copy_from_slice(new_state);
        }
        self.context.copy_from_slice(&pcm[WINDOW - CONTEXT..]);
        Ok(VadDecision {
            is_speech: probability >= self.threshold,
            probability,
        })
    }

    fn reset(&mut self) {
        self.state.fill(0.0);
        self.context.fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Precisa do modelo e da dylib (não vão para o git):
    /// `KAGE_SILERO_MODEL=…/silero_vad.onnx ORT_DYLIB_PATH=…/libonnxruntime.dylib \
    ///  cargo test -p kage-core-vad --features silero -- --ignored`
    #[test]
    #[ignore = "exige modelo Silero e libonnxruntime locais"]
    fn silero_detects_speech_like_signal_and_rejects_silence() {
        let model = std::env::var("KAGE_SILERO_MODEL").expect("KAGE_SILERO_MODEL");
        let dylib = std::env::var("ORT_DYLIB_PATH").expect("ORT_DYLIB_PATH");
        init_runtime(Path::new(&dylib)).unwrap();
        let mut vad = SileroOnnxVad::open(Path::new(&model), 0.5).unwrap();

        let silent = vec![0.0f32; WINDOW];
        for _ in 0..20 {
            assert!(vad.process_frame(&silent).unwrap().probability < 0.2);
        }
        assert!(matches!(
            vad.process_frame(&[0.0; 10]),
            Err(VadError::InvalidFrameLength { .. })
        ));
    }
}
