//! `ModelManager` e o catálogo embutido de modelos (RFC 02 §4.6, §7.2).
//!
//! Tipos e o catálogo vivem aqui, disponíveis sempre. A implementação com download HTTP
//! (`HttpModelManager`) fica em `download.rs`, atrás da feature `model-download` (reqwest+rustls-tls,
//! sha2). O `kage-core-stt` recebe `models_dir` por parâmetro e não depende de `kage-core-storage`.

use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;

/// Um artefato (arquivo) de um modelo no catálogo.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelArtifactSpec {
    pub filename: String,
    pub url: String,
    pub size_bytes: u64,
    /// SHA-256 do arquivo final (após deszip), quando conhecido e verificável.
    pub sha256: Option<String>,
    pub unpack_zip: bool,
}

/// Entrada do catálogo embutido (`models.manifest.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCatalogEntry {
    pub id: String,
    pub engine: String,
    pub version: String,
    pub quantization: String,
    pub languages: Vec<String>,
    pub license: String,
    pub min_ram_mb: u64,
    pub artifacts: Vec<ModelArtifactSpec>,
}

#[derive(Debug, Error)]
pub enum ModelManagerError {
    #[error("erro de I/O ao gerenciar modelo: {0}")]
    Io(#[from] std::io::Error),
    #[error("falha de checksum SHA-256 em {file}: esperado {expected}, obtido {actual}")]
    ChecksumMismatch {
        file: String,
        expected: String,
        actual: String,
    },
    #[error("erro de rede ao baixar modelo: {0}")]
    Download(String),
    #[error("arquivo inválido ou tentativa de path traversal no pacote: {0}")]
    UnsafeArchive(String),
}

/// Progresso de download/verificação (para a CLI mostrar numa linha só).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub model_id: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub verifying_sha256: bool,
}

/// Porta do gerenciador de modelos (RFC 02 §7.2).
#[async_trait]
pub trait ModelManager: Send + Sync {
    /// `true` quando todos os artefatos de `model_id` existem em `<models_dir>/<id>` e um
    /// `.verified.json` foi gravado (ou, no silero via TOFU, o `.sha256` foi conferido).
    async fn is_model_verified(&self, model_id: &str) -> bool;
    async fn ensure_model_ready(
        &self,
        entry: &ModelCatalogEntry,
        progress_tx: Option<mpsc::Sender<DownloadProgress>>,
    ) -> Result<PathBuf, ModelManagerError>;
    async fn remove_model(&self, model_id: &str) -> Result<(), ModelManagerError>;
}

/// Catálogo embutido (RFC 02 §8.3). Apenas modelos com fonte oficial verificável.
///
/// - `silero-vad-v5`: fonte oficial `snakers4/silero-vad` (o SHA-256 é o do
///   `scripts/fetch-vad-assets.sh`, que usa trust-on-first-use gravando `<arquivo>.sha256`; por
///   isso o campo vem `None` aqui e é capturado/verificado na primeira execução).
/// - `whisper-large-v3-turbo-q5_0` e `whisper-tiny` (T17): fonte oficial
///   `ggerganov/whisper.cpp` no Hugging Face (`resolve/main/<arquivo>`). O SHA-256 e o tamanho
///   foram fixados pelo mantenedor em 2026-12-15 a partir dos ponteiros Git LFS do repositório
///   (conferidos com a página `blob`); nenhum binário foi baixado para isso. Diferente do silero,
///   o Whisper **nunca** entra sem SHA-256: `whisper_worker::validate_whisper_entry` recusa.
///   `languages = ["multilingual"]` indica o modelo multilíngue (não os `.en`).
pub fn embedded_catalog() -> Vec<ModelCatalogEntry> {
    vec![
        ModelCatalogEntry {
            id: "silero-vad-v5".to_string(),
            engine: "silero".to_string(),
            version: "5".to_string(),
            quantization: "fp32".to_string(),
            languages: vec![],
            license: "MIT".to_string(),
            min_ram_mb: 200,
            artifacts: vec![ModelArtifactSpec {
                filename: "silero_vad.onnx".to_string(),
                url: "https://github.com/snakers4/silero-vad/raw/master/src/silero_vad/data/silero_vad.onnx"
                    .to_string(),
                // TOFU: SHA e tamanho fixados a partir do scripts/fetch-vad-assets.sh na primeira
                // execução (Content-Length no download; SHA gravado em <file>.sha256).
                sha256: None,
                size_bytes: 0,
                unpack_zip: false,
            }],
        },
        ModelCatalogEntry {
            id: "whisper-large-v3-turbo-q5_0".to_string(),
            engine: "whisper".to_string(),
            version: "large-v3-turbo".to_string(),
            quantization: "q5_0".to_string(),
            languages: vec!["multilingual".to_string()],
            license: "MIT".to_string(),
            // ~574 MB de pesos + buffers/KV cache; a RFC 02 §4.2 estima ~1,5 GB residentes.
            min_ram_mb: 2048,
            artifacts: vec![ModelArtifactSpec {
                filename: "ggml-large-v3-turbo-q5_0.bin".to_string(),
                url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin"
                    .to_string(),
                sha256: Some(
                    "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2".to_string(),
                ),
                size_bytes: 574_041_195,
                unpack_zip: false,
            }],
        },
        ModelCatalogEntry {
            id: "whisper-tiny".to_string(),
            engine: "whisper".to_string(),
            version: "tiny".to_string(),
            quantization: "f16".to_string(),
            languages: vec!["multilingual".to_string()],
            license: "MIT".to_string(),
            // Modelo de testes rápidos (~78 MB de pesos).
            min_ram_mb: 512,
            artifacts: vec![ModelArtifactSpec {
                filename: "ggml-tiny.bin".to_string(),
                url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.bin"
                    .to_string(),
                sha256: Some(
                    "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21".to_string(),
                ),
                size_bytes: 77_691_713,
                unpack_zip: false,
            }],
        },
    ]
}

/// Cataloga por id.
pub fn catalog_entry(id: &str) -> Option<ModelCatalogEntry> {
    embedded_catalog().into_iter().find(|e| e.id == id)
}

// Reexporta a implementação HTTP quando a feature está ativa.
#[cfg(feature = "model-download")]
pub use download::HttpModelManager;

#[cfg(feature = "model-download")]
mod download;
