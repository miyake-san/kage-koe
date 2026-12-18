//! `kage-core models` — gestão de modelos locais (catalogo embutido + download/verify/remove).
//!
//! Usa o `ModelManager` do `kage-core-stt`. O download (e a reverificação SHA-256) exigem compilar
//! a CLI com `--features model-download`; sem a feature, o comando explica como compilar.

use std::path::Path;

use kage_core_storage::WorkspacePaths;
use kage_core_stt::models::{embedded_catalog, ModelManagerError};

pub enum ModelsAction {
    List,
    Download { id: String },
    Verify { id: Option<String> },
    Remove { id: String },
}

fn installed_marker(models_dir: &Path, id: &str) -> bool {
    models_dir.join(id).join(".verified.json").is_file()
}

pub async fn run(
    paths: WorkspacePaths,
    action: ModelsAction,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let models_dir = paths.models_dir.clone();
    match action {
        ModelsAction::List => {
            let catalog = embedded_catalog();
            let mut rows = Vec::new();
            for e in &catalog {
                rows.push(serde_json::json!({
                    "id": e.id,
                    "engine": e.engine,
                    "version": e.version,
                    "installed": installed_marker(&models_dir, &e.id),
                }));
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else {
                println!("{:<20} {:<12} {:<8} Status", "MODELO", "ENGINE", "VER");
                for r in &rows {
                    println!(
                        "{:<20} {:<12} {:<8} {}",
                        r["id"].as_str().unwrap_or(""),
                        r["engine"].as_str().unwrap_or(""),
                        r["version"].as_str().unwrap_or(""),
                        if r["installed"].as_bool().unwrap_or(false) {
                            "instalado"
                        } else {
                            "não instalado"
                        },
                    );
                }
            }
        }
        ModelsAction::Download { id } => {
            download_or_explain(&models_dir, &id, json).await?;
        }
        ModelsAction::Verify { id } => {
            verify_or_explain(&models_dir, id.as_deref(), json).await?;
        }
        ModelsAction::Remove { id } => {
            let dir = models_dir.join(&id);
            if dir.is_dir() {
                std::fs::remove_dir_all(&dir)?;
            }
            let _ = std::fs::remove_dir_all(models_dir.join(".staging").join(&id));
            println!("✓ {id} removido");
        }
    }
    Ok(())
}

/// Catálogo → se descobrir `id`. Baixa com o `HttpModelManager` (feature `model-download`).
async fn download_or_explain(
    models_dir: &Path,
    id: &str,
    _json: bool,
) -> Result<(), ModelManagerError> {
    let Some(entry) = embedded_catalog().into_iter().find(|e| e.id == id) else {
        return Err(ModelManagerError::Download(format!(
            "modelo `{id}` não está no catálogo embutido"
        )));
    };
    download_with_manager(models_dir, &entry).await
}

#[cfg(feature = "model-download")]
async fn download_with_manager(
    models_dir: &Path,
    entry: &kage_core_stt::models::ModelCatalogEntry,
) -> Result<(), ModelManagerError> {
    use kage_core_stt::models::{HttpModelManager, ModelManager};
    let mgr = HttpModelManager::new(models_dir.to_path_buf());
    println!("Baixando {}…", entry.id);
    let dir = mgr.ensure_model_ready(entry, None).await?;
    println!("✓ {} pronto em {}", entry.id, dir.display());
    Ok(())
}

#[cfg(not(feature = "model-download"))]
async fn download_with_manager(
    _: &Path,
    _: &kage_core_stt::models::ModelCatalogEntry,
) -> Result<(), ModelManagerError> {
    Err(ModelManagerError::Download(
        "este kage-core foi compilado sem `model-download`; compile com \
         `cargo build -p kage-core-cli --features model-download`"
            .into(),
    ))
}

async fn verify_or_explain(
    models_dir: &Path,
    id: Option<&str>,
    json: bool,
) -> Result<(), ModelManagerError> {
    let catalog = embedded_catalog();
    let ids: Vec<String> = match id {
        Some(id) => vec![id.to_string()],
        None => catalog.iter().map(|e| e.id.clone()).collect(),
    };
    let mut all_ok = true;
    let mut rows = Vec::new();
    for id in ids {
        let verified = verify_id(models_dir, &id).await.unwrap_or(false);
        rows.push(serde_json::json!({ "id": id, "verified": verified }));
        all_ok &= verified;
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&rows)
                .map_err(|e| ModelManagerError::Download(e.to_string()))?
        );
    } else {
        for r in &rows {
            println!(
                "{} {}",
                if r["verified"].as_bool().unwrap_or(false) {
                    "✓"
                } else {
                    "✗"
                },
                r["id"].as_str().unwrap_or("")
            );
        }
    }
    if !all_ok {
        return Err(ModelManagerError::ChecksumMismatch {
            file: "modelo".into(),
            expected: "".into(),
            actual: "verificação falhou".into(),
        });
    }
    Ok(())
}

#[cfg(feature = "model-download")]
async fn verify_id(models_dir: &Path, id: &str) -> Result<bool, ModelManagerError> {
    use kage_core_stt::models::{HttpModelManager, ModelManager};
    let mgr = HttpModelManager::new(models_dir.to_path_buf());
    Ok(mgr.is_model_verified(id).await)
}

#[cfg(not(feature = "model-download"))]
async fn verify_id(models_dir: &Path, id: &str) -> Result<bool, ModelManagerError> {
    Ok(installed_marker(models_dir, id))
}
