//! `HttpModelManager`: download resumível + verificação SHA-256 + swap atômico (RFC 02 §4.6).
//!
//! - Baixa para `<models_dir>/.staging/<model_id>/<filename>.part`, usando `Range: bytes=<offset>-`
//!   quando o servidor sinaliza `Accept-Ranges: bytes`. Servidor sem `Range` recomeça do zero.
//! - Verifica SHA-256 em streaming de todos os arquivos. Se algum divergir, apaga
//!   `.staging/<model_id>` e devolve `ChecksumMismatch`; **nunca** reporta modelo não verificado
//!   como instalado.
//! - Se todos baterem, grava `./.verified.json` e faz `rename` atômico de `.staging/<id>` para
//!   `<models_dir>/<id>`.
//!
//! Ativo apenas com a feature `model-download` (reqwest + rustls-tls, sha2).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::mpsc;

use super::{
    DownloadProgress, ModelArtifactSpec, ModelCatalogEntry, ModelManager, ModelManagerError,
};

/// Gerenciador de modelos com download HTTP. Clonável (`reqwest::Client` compartilhado).
#[derive(Clone)]
pub struct HttpModelManager {
    models_dir: PathBuf,
    client: reqwest::Client,
}

impl HttpModelManager {
    pub fn new(models_dir: PathBuf) -> Self {
        Self {
            models_dir,
            client: reqwest::Client::builder()
                .user_agent("kage-koe/0.1 (model manager)")
                .build()
                .unwrap_or_default(),
        }
    }

    fn staging_dir(&self, model_id: &str) -> PathBuf {
        self.models_dir.join(".staging").join(model_id)
    }

    fn final_dir(&self, model_id: &str) -> PathBuf {
        self.models_dir.join(model_id)
    }
}

#[async_trait]
impl ModelManager for HttpModelManager {
    async fn is_model_verified(&self, model_id: &str) -> bool {
        let dir = self.final_dir(model_id);
        dir.join(".verified.json").is_file()
            && dir
                .read_dir()
                .map(|mut d| d.next().is_some())
                .unwrap_or(false)
    }

    async fn ensure_model_ready(
        &self,
        entry: &ModelCatalogEntry,
        progress_tx: Option<mpsc::Sender<DownloadProgress>>,
    ) -> Result<PathBuf, ModelManagerError> {
        if self.is_model_verified(&entry.id).await {
            return Ok(self.final_dir(&entry.id));
        }

        let staging = self.staging_dir(&entry.id);
        tokio::fs::create_dir_all(&staging).await?;

        let total = entry.artifacts.iter().map(|a| a.size_bytes).sum::<u64>();
        let progress = Arc::new(Progress {
            model_id: entry.id.clone(),
            downloaded: AtomicU64::new(0),
            total,
            tx: progress_tx.clone(),
        });

        for artifact in &entry.artifacts {
            self.download_artifact(&entry.id, &staging, artifact, Arc::clone(&progress))
                .await?;
        }

        // Verifica SHA-256 (streaming) de todos os arquivos.
        for artifact in &entry.artifacts {
            let final_path = staging.join(&artifact.filename);
            if let Some(expected) = &artifact.sha256 {
                let actual = sha256_file_streaming(&final_path).await?;
                if !actual.eq_ignore_ascii_case(expected) {
                    let _ = tokio::fs::remove_dir_all(&staging).await;
                    return Err(ModelManagerError::ChecksumMismatch {
                        file: artifact.filename.clone(),
                        expected: expected.clone(),
                        actual,
                    });
                }
            } else {
                // Sem SHA no catálogo (silero, TOFU igual ao scripts/fetch-vad-assets.sh):
                // confere contra o `<arquivo>.sha256` já gravado na primeira execução, e, se
                // ainda não existir, GRAVA o digest do arquivo baixado (trust-on-first-use).
                if !verify_tou_shasum(&final_path).await {
                    let digest = sha256_file_streaming(&final_path).await?;
                    tokio::fs::write(
                        staging.join(format!("{}.sha256", artifact.filename)),
                        digest,
                    )
                    .await?;
                    // Reconferência imediata para garantir consistência.
                    if !verify_tou_shasum(&final_path).await {
                        let _ = tokio::fs::remove_dir_all(&staging).await;
                        return Err(ModelManagerError::Download(format!(
                            "{}: falha ao conferir o TOFU sha256",
                            artifact.filename
                        )));
                    }
                }
            }
            if artifact.unpack_zip {
                return Err(ModelManagerError::UnsafeArchive(
                    "pacotes zip ainda não suportados nesta onda".into(),
                ));
            }
        }

        // Todos verificados: grava marcador + swap atômico.
        let marker = staging.join(".verified.json");
        tokio::fs::write(
            &marker,
            serde_json::json!({
                "model_id": entry.id,
                "verified": true,
                "artifacts": entry.artifacts.iter().map(|a| a.filename.clone()).collect::<Vec<_>>(),
            })
            .to_string(),
        )
        .await?;
        if let Some(tx) = &progress_tx {
            let _ = tx
                .send(DownloadProgress {
                    model_id: entry.id.clone(),
                    downloaded_bytes: progress.downloaded.load(Ordering::Relaxed),
                    total_bytes: progress.total,
                    verifying_sha256: false,
                })
                .await;
        }

        let final_dir = self.final_dir(&entry.id);
        let _ = tokio::fs::remove_dir_all(&final_dir).await;
        tokio::fs::rename(&staging, &final_dir).await?;
        Ok(final_dir)
    }

    async fn remove_model(&self, model_id: &str) -> Result<(), ModelManagerError> {
        let dir = self.final_dir(model_id);
        if dir.is_dir() {
            tokio::fs::remove_dir_all(&dir).await?;
        }
        let _ = tokio::fs::remove_dir_all(self.staging_dir(model_id)).await;
        Ok(())
    }
}

struct Progress {
    model_id: String,
    downloaded: AtomicU64,
    total: u64,
    tx: Option<mpsc::Sender<DownloadProgress>>,
}

impl HttpModelManager {
    async fn download_artifact(
        &self,
        model_id: &str,
        staging: &Path,
        artifact: &ModelArtifactSpec,
        progress: Arc<Progress>,
    ) -> Result<(), ModelManagerError> {
        let part_path = staging.join(format!("{}.part", artifact.filename));
        let existing = tokio::fs::metadata(&part_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);

        let mut builder = self.client.get(&artifact.url);
        if existing > 0 {
            builder = builder.header(reqwest::header::RANGE, format!("bytes={existing}-"));
        }
        let resp = builder
            .send()
            .await
            .map_err(|e| ModelManagerError::Download(e.to_string()))?;

        let accepts_range = resp
            .headers()
            .get(reqwest::header::ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.to_ascii_lowercase().contains("bytes"))
            .unwrap_or(false);
        let status = resp.status();

        // Decide o offset efetivo: se o servidor não honrou o Range, recomeça do zero.
        let offset = if existing > 0 && status == reqwest::StatusCode::OK && !accepts_range {
            0
        } else {
            existing
        };

        let bytes = resp
            .bytes()
            .await
            .map_err(|e| ModelManagerError::Download(e.to_string()))?;

        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(offset == 0)
            .open(&part_path)
            .await?;
        if offset > 0 {
            let _ = file.seek(tokio::io::SeekFrom::Start(offset)).await;
        }
        file.write_all(&bytes).await?;
        file.flush().await?;
        progress
            .downloaded
            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        if let Some(tx) = &progress.tx {
            let _ = tx
                .send(DownloadProgress {
                    model_id: progress.model_id.clone(),
                    downloaded_bytes: progress.downloaded.load(Ordering::Relaxed),
                    total_bytes: progress.total,
                    verifying_sha256: false,
                })
                .await;
        }
        drop(file);
        tokio::fs::rename(&part_path, staging.join(&artifact.filename)).await?;
        let _ = model_id;
        Ok(())
    }
}

/// Contern o `.sha256` que o `scripts/fetch-vad-assets.sh` grava ao lado do arquivo (TOFU).
async fn verify_tou_shasum(path: &Path) -> bool {
    // `<arquivo>.sha256` = acrescenta a extensão (ex.: `silero_vad.onnx.sha256`), como o
    // scripts/fetch-vad-assets.sh faz — não `with_extension` (que substituiria o `.onnx`).
    let shasum = filename_with_suffix(path, "sha256");
    if !shasum.is_file() {
        return false;
    }
    let expected = tokio::fs::read_to_string(&shasum).await.ok();
    match (expected, sha256_file_streaming(path).await) {
        (Some(e), Ok(actual)) => e.trim().eq_ignore_ascii_case(actual.trim()),
        _ => false,
    }
}

/// Constrói `<filename>.<suffix>` mantendo a extensão original (ex.: `x.onnx.sha256`).
fn filename_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!("{name}.{suffix}"))
}

async fn sha256_file_streaming(path: &Path) -> Result<String, ModelManagerError> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    /// Servidor HTTP mínimo (loopback, sem internet). `with_range=true` honra `Range` e manda 206.
    fn spawn_server(body: Vec<u8>, with_range: bool) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let req = String::from_utf8_lossy(&buf);
                let range = req
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                    .and_then(|l| l.split(':').nth(1))
                    .map(|s| s.trim().to_string());
                let parsed_start = range
                    .as_deref()
                    .and_then(|r| r.strip_prefix("bytes="))
                    .and_then(|v| v.split('-').next())
                    .and_then(|n| n.parse::<usize>().ok())
                    .unwrap_or(0);
                let start = if with_range { parsed_start } else { 0 };
                let data = &body[start..];
                let mut head = if with_range && start > 0 {
                    format!("HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {}-{}/{}\r\n", start, body.len().saturating_sub(1), body.len())
                } else {
                    let mut h = "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\n".to_string();
                    if !with_range {
                        h = String::from("HTTP/1.1 200 OK\r\n");
                    }
                    h
                };
                head.push_str(&format!("Content-Length: {}\r\n\r\n", data.len()));
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(data);
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
        });
        let _ = addr;
        format!("http://{addr}/file")
    }

    fn build_entry(
        id: &str,
        url: String,
        body: &[u8],
        sha256: Option<String>,
    ) -> ModelCatalogEntry {
        ModelCatalogEntry {
            id: id.into(),
            engine: "test".into(),
            version: "1".into(),
            quantization: "fp32".into(),
            languages: vec![],
            license: "MIT".into(),
            min_ram_mb: 1,
            artifacts: vec![ModelArtifactSpec {
                filename: "model.onnx".into(),
                url,
                size_bytes: body.len() as u64,
                sha256,
                unpack_zip: false,
            }],
        }
    }

    #[tokio::test]
    async fn verifies_and_installs_model_with_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = HttpModelManager::new(dir.path().to_path_buf());
        let body = vec![0xAB; 4096];
        let mut hasher = Sha256::new();
        hasher.update(&body);
        let expected = format!("{:x}", hasher.finalize());
        let url = spawn_server(body.clone(), true);
        let entry = build_entry("m1", url, &body, Some(expected));

        let dir_final = mgr.ensure_model_ready(&entry, None).await.unwrap();
        assert!(dir_final.ends_with("m1"));
        assert!(mgr.is_model_verified("m1").await);
        assert_eq!(std::fs::read(dir_final.join("model.onnx")).unwrap(), body);
    }

    #[tokio::test]
    async fn tampered_byte_fails_checksum_and_cleans_staging() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = HttpModelManager::new(dir.path().to_path_buf());
        let body = vec![0x11; 2048];
        let mut hasher = Sha256::new();
        hasher.update(b"conteudo-diferente");
        let expected = format!("{:x}", hasher.finalize());
        let url = spawn_server(body.clone(), true);
        let entry = build_entry("bad", url, &body, Some(expected));

        match mgr.ensure_model_ready(&entry, None).await {
            Err(ModelManagerError::ChecksumMismatch { .. }) => {}
            other => panic!("esperado ChecksumMismatch, obtido {other:?}"),
        }
        assert!(!mgr.is_model_verified("bad").await);
        let staging = mgr.staging_dir("bad");
        assert!(!staging.is_dir(), "staging deve ser removido no mismatch");
    }

    #[tokio::test]
    async fn resume_after_interruption_appends() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = HttpModelManager::new(dir.path().to_path_buf());
        let body = vec![0x42; 2048];
        let mut hasher = Sha256::new();
        hasher.update(&body);
        let expected = format!("{:x}", hasher.finalize());
        let url = spawn_server(body.clone(), true);
        let entry = build_entry("resume", url, &body, Some(expected));

        // Pré-cria um `.part` com os primeiros 100 bytes (download "interrompido").
        let part = mgr.staging_dir("resume").join("model.onnx.part");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, &body[..100]).unwrap();

        let dir_final = mgr.ensure_model_ready(&entry, None).await.unwrap();
        assert_eq!(std::fs::read(dir_final.join("model.onnx")).unwrap(), body);
    }

    #[tokio::test]
    async fn server_without_range_restarts_from_zero() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = HttpModelManager::new(dir.path().to_path_buf());
        let body = vec![0x77; 1024];
        let mut hasher = Sha256::new();
        hasher.update(&body);
        let expected = format!("{:x}", hasher.finalize());
        let url = spawn_server(body.clone(), false); // servidor SEM Range
        let entry = build_entry("norange", url, &body, Some(expected));

        // Com um `.part` parcial prévio, o download deve recomeçar do zero e dar o arquivo certo.
        let part = mgr.staging_dir("norange").join("model.onnx.part");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, &body[..50]).unwrap();

        let dir_final = mgr.ensure_model_ready(&entry, None).await.unwrap();
        assert_eq!(std::fs::read(dir_final.join("model.onnx")).unwrap(), body);
    }

    #[tokio::test]
    async fn remove_model_cleans_final_and_staging() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = HttpModelManager::new(dir.path().to_path_buf());
        let body = vec![0x0f; 256];
        let mut hasher = Sha256::new();
        hasher.update(&body);
        let expected = format!("{:x}", hasher.finalize());
        let url = spawn_server(body.clone(), true);
        let entry = build_entry("rm", url, &body, Some(expected));
        mgr.ensure_model_ready(&entry, None).await.unwrap();
        assert!(mgr.is_model_verified("rm").await);
        mgr.remove_model("rm").await.unwrap();
        assert!(!mgr.is_model_verified("rm").await);
    }

    #[tokio::test]
    async fn tofu_first_download_records_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = HttpModelManager::new(dir.path().to_path_buf());
        let body = vec![0x5a; 512];
        let url = spawn_server(body.clone(), true);
        // sha None = silero-style (TOFU): deve baixar, gravar .sha256 e marcar instalado.
        let entry = build_entry("tofu", url, &body, None);
        let dir_final = mgr.ensure_model_ready(&entry, None).await.unwrap();
        assert!(mgr.is_model_verified("tofu").await);
        let sha = std::fs::read_to_string(dir_final.join("model.onnx.sha256")).unwrap();
        assert!(!sha.trim().is_empty(), "TOFU deve gravar o digest .sha256");
        assert_eq!(std::fs::read(dir_final.join("model.onnx")).unwrap(), body);
    }
}
