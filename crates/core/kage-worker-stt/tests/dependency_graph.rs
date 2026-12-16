//! Guarda do grafo de crates da T26: o cliente (`kage-core-stt`) depende só do protocolo
//! (`kage-worker-protocol`), nunca do worker; e o protocolo é uma folha (sem `whisper-rs`, `tokio`
//! nem outra crate `kage-*`).
//!
//! Lê os manifestos irmãos (`../kage-core-stt/Cargo.toml` e `../kage-worker-protocol/Cargo.toml`)
//! e lista as dependências de build e de execução (`[dependencies]`, `[build-dependencies]` e
//! `[target.*.dependencies]`); `[dev-dependencies]` fica de fora, porque não entra no grafo de
//! quem consome a crate. A prova transitiva é o `cargo tree -p kage-core-stt` do relatório.

use std::path::PathBuf;

/// Lê o manifesto de uma crate irmã em `crates/core/`.
fn sibling_manifest(crate_dir: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(crate_dir)
        .join("Cargo.toml");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("não consegui ler {}: {e}", path.display()))
}

/// Nomes das dependências normais e de build de um manifesto (sem as de desenvolvimento).
///
/// Cobre as formas `nome = …`, `nome.workspace = true` e as tabelas `[dependencies.nome]` /
/// `[target.'cfg(…)'.dependencies.nome]`.
fn runtime_dependencies(manifest: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_runtime_deps = false;
    for raw in manifest.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            let header = header.trim();
            // `dependencies`, `build-dependencies`, `target.'cfg(unix)'.dependencies` e as
            // tabelas `….dependencies.<nome>`; nunca `dev-dependencies`.
            let is_dev = header.contains("dev-dependencies");
            let table_dep = header
                .rsplit_once("dependencies.")
                .map(|(_, name)| name.trim().to_string());
            match table_dep {
                Some(name) if !is_dev => {
                    names.push(name);
                    in_runtime_deps = false;
                }
                _ => {
                    in_runtime_deps = !is_dev && header.ends_with("dependencies");
                }
            }
            continue;
        }
        if in_runtime_deps {
            if let Some((key, _)) = line.split_once('=') {
                let name = key.trim().split('.').next().unwrap_or("").trim();
                if !name.is_empty() {
                    names.push(name.to_string());
                }
            }
        }
    }
    names
}

#[test]
fn leitor_de_manifesto_separa_dependencias_de_execucao_das_de_teste() {
    let manifest = r#"
[package]
name = "x"

[dependencies]
a = "1"
b.workspace = true # comentário
# c = "1"

[target.'cfg(unix)'.dependencies]
d = "1"

[dependencies.e]
version = "1"

[dev-dependencies]
f = "1"

[build-dependencies]
g = "1"
"#;
    assert_eq!(runtime_dependencies(manifest), ["a", "b", "d", "e", "g"]);
}

#[test]
fn cliente_stt_depende_do_protocolo_e_nao_do_worker() {
    let deps = runtime_dependencies(&sibling_manifest("kage-core-stt"));
    assert!(
        deps.iter().any(|d| d == "kage-worker-protocol"),
        "kage-core-stt deve depender de kage-worker-protocol: {deps:?}"
    );
    for forbidden in ["kage-worker-stt", "whisper-rs"] {
        assert!(
            !deps.iter().any(|d| d == forbidden),
            "kage-core-stt não pode depender de `{forbidden}` (ciclo stt ↔ worker, T26): {deps:?}"
        );
    }
}

#[test]
fn protocolo_e_folha_sem_whisper_tokio_ou_outra_crate_kage() {
    let deps = runtime_dependencies(&sibling_manifest("kage-worker-protocol"));
    assert!(
        !deps.is_empty(),
        "o manifesto do protocolo deveria ter dependências"
    );
    for dep in &deps {
        assert!(
            !dep.starts_with("kage-") && dep != "whisper-rs" && dep != "tokio",
            "kage-worker-protocol não pode depender de `{dep}`: {deps:?}"
        );
    }
}
