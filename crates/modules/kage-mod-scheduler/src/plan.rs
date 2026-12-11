//! Exportação incremental por SHA-256 (RFC 04 §3.4.3).
//!
//! 1. [`plan_incremental`] calcula o SHA-256 de cada artefato candidato e consulta o
//!    [`ArtifactHashStore`] pela chave `(job, sessão, tipo, destino)`: hash igual ao último
//!    exportado = **pula** (zero cópia); novo ou diferente = exporta.
//! 2. [`run_export`] executa o plano contra um [`ExportWriter`] e só grava no store **depois**
//!    que o destino confirmou a escrita — uma falha no meio nunca marca um arquivo como exportado.
//!
//! A geração dos artefatos derivados (PDF/DOCX via `kage-mod-converter`) é responsabilidade de
//! quem monta os candidatos; aqui entram arquivos que já existem em disco.

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use sha2::{Digest, Sha256};

use crate::clock::Clock;
use crate::destination::{hex, ExportWriter};
use crate::error::SchedulerError;
use crate::hash_store::{ArtifactHashStore, ArtifactKey, ArtifactRecord};
use crate::naming::{NamingContext, NamingPattern};
use crate::ExportArtifact;

/// Um artefato de uma sessão que pode ser exportado.
#[derive(Debug, Clone)]
pub struct ExportCandidate {
    pub session_id: String,
    pub title: String,
    pub started_at: DateTime<Utc>,
    pub artifact: ExportArtifact,
    /// Arquivo de origem, já existente em disco.
    pub source: PathBuf,
}

/// Por que um item entrou no plano.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportReason {
    /// Nunca exportado para este destino.
    New,
    /// O hash mudou desde a última exportação.
    Changed,
}

#[derive(Debug, Clone)]
pub struct PlannedExport {
    pub candidate: ExportCandidate,
    pub sha256: String,
    pub reason: ExportReason,
}

#[derive(Debug, Clone)]
pub struct SkippedExport {
    pub candidate: ExportCandidate,
    pub sha256: String,
}

/// Resultado do planejamento: o que exportar e o que pular.
#[derive(Debug, Clone, Default)]
pub struct ExportPlan {
    pub to_export: Vec<PlannedExport>,
    pub skipped: Vec<SkippedExport>,
}

/// SHA-256 (hex) de um arquivo, lido em blocos.
pub fn sha256_file(path: &Path) -> Result<String, SchedulerError> {
    let mut file = File::open(path).map_err(|e| SchedulerError::io(path, e))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| SchedulerError::io(path, e))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn key_for(job_id: &str, destination_fingerprint: &str, c: &ExportCandidate) -> ArtifactKey {
    ArtifactKey {
        job_id: job_id.to_owned(),
        session_id: c.session_id.clone(),
        artifact_kind: c.artifact.kind().to_owned(),
        destination_fingerprint: destination_fingerprint.to_owned(),
    }
}

/// Monta o plano incremental. Não escreve nada.
pub fn plan_incremental(
    job_id: &str,
    destination_fingerprint: &str,
    candidates: Vec<ExportCandidate>,
    store: &dyn ArtifactHashStore,
) -> Result<ExportPlan, SchedulerError> {
    let mut plan = ExportPlan::default();
    for candidate in candidates {
        let sha256 = sha256_file(&candidate.source)?;
        let key = key_for(job_id, destination_fingerprint, &candidate);
        match store.get(&key)? {
            Some(previous) if previous.content_sha256 == sha256 => {
                plan.skipped.push(SkippedExport { candidate, sha256 });
            }
            Some(_) => plan.to_export.push(PlannedExport {
                candidate,
                sha256,
                reason: ExportReason::Changed,
            }),
            None => plan.to_export.push(PlannedExport {
                candidate,
                sha256,
                reason: ExportReason::New,
            }),
        }
    }
    Ok(plan)
}

/// Item exportado com sucesso.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedItem {
    pub session_id: String,
    pub artifact: ExportArtifact,
    pub location: String,
    pub bytes_written: u64,
}

/// Item que falhou; os demais continuam.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedExport {
    pub session_id: String,
    pub artifact: ExportArtifact,
    pub error: String,
}

/// Resumo de uma rodada.
#[derive(Debug, Clone, Default)]
pub struct ExportReport {
    pub exported: Vec<ExportedItem>,
    pub skipped: Vec<SkippedExport>,
    pub failed: Vec<FailedExport>,
}

/// Tudo de que uma rodada precisa, por referência.
pub struct ExportRun<'a> {
    pub job_id: &'a str,
    pub pattern: &'a NamingPattern,
    /// Fuso do usuário, usado nos tokens de data do padrão de nomes.
    pub timezone: Tz,
    pub writer: &'a dyn ExportWriter,
    pub store: &'a dyn ArtifactHashStore,
    pub clock: &'a dyn Clock,
}

fn default_extension(artifact: ExportArtifact) -> &'static str {
    match artifact {
        ExportArtifact::AudioOriginal => "flac",
        ExportArtifact::TranscriptTxt => "txt",
        ExportArtifact::SummaryMarkdown => "md",
        ExportArtifact::SummaryPdf => "pdf",
        ExportArtifact::SummaryDocx => "docx",
        ExportArtifact::BundleZip => "zip",
    }
}

/// Caminho relativo do artefato no destino, segundo o padrão de nomes do job.
fn relative_path(
    run: &ExportRun<'_>,
    candidate: &ExportCandidate,
) -> Result<PathBuf, SchedulerError> {
    let ext = candidate
        .source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_else(|| default_extension(candidate.artifact));
    run.pattern.render(&NamingContext {
        title: &candidate.title,
        session_id: &candidate.session_id,
        started_at: candidate.started_at.with_timezone(&run.timezone),
        artifact_kind: candidate.artifact.kind(),
        ext,
    })
}

/// Planeja e executa a exportação incremental de `candidates`.
///
/// Falhas por item (origem ilegível, colisão de nome, erro do destino) vão para
/// [`ExportReport::failed`] e não interrompem os outros itens. Só erros do próprio
/// planejamento (hash store, origem ilegível ao calcular o hash) abortam a rodada.
pub fn run_export(
    run: &ExportRun<'_>,
    candidates: Vec<ExportCandidate>,
) -> Result<ExportReport, SchedulerError> {
    let fingerprint = run.writer.fingerprint();
    let plan = plan_incremental(run.job_id, &fingerprint, candidates, run.store)?;

    let mut report = ExportReport {
        skipped: plan.skipped,
        ..ExportReport::default()
    };
    // Os itens pulados já ocupam o nome deles no destino. Sem reservá-los, um item novo com o
    // mesmo nome os sobrescreveria numa rodada e seria sobrescrito de volta na seguinte.
    let mut used_paths: HashSet<PathBuf> = report
        .skipped
        .iter()
        .filter_map(|skipped| relative_path(run, &skipped.candidate).ok())
        .collect();

    for planned in plan.to_export {
        let candidate = &planned.candidate;
        let fail = |report: &mut ExportReport, error: String| {
            report.failed.push(FailedExport {
                session_id: candidate.session_id.clone(),
                artifact: candidate.artifact,
                error,
            });
        };

        let relative = match relative_path(run, candidate) {
            Ok(path) => path,
            Err(e) => {
                fail(&mut report, e.to_string());
                continue;
            }
        };

        // Duas sessões/artefatos com o mesmo nome se sobrescreveriam em silêncio.
        if !used_paths.insert(relative.clone()) {
            fail(
                &mut report,
                format!(
                    "colisão de nome `{}`: inclua {{session_id}} ou {{tipo}} no padrão",
                    relative.display()
                ),
            );
            continue;
        }

        let written = match run.writer.write(&relative, &candidate.source) {
            Ok(written) => written,
            Err(e) => {
                fail(&mut report, e.to_string());
                continue;
            }
        };

        let key = key_for(run.job_id, &fingerprint, candidate);
        let record = ArtifactRecord {
            content_sha256: written.content_sha256.clone(),
            remote_location: written.location.clone(),
            bytes_written: written.bytes_written,
            exported_at: run.clock.now(),
        };
        if let Err(e) = run.store.upsert(key, record) {
            fail(&mut report, e.to_string());
            continue;
        }

        report.exported.push(ExportedItem {
            session_id: candidate.session_id.clone(),
            artifact: candidate.artifact,
            location: written.location,
            bytes_written: written.bytes_written,
        });
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::clock::ManualClock;
    use crate::destination::LocalFolderDestination;
    use crate::hash_store::InMemoryArtifactHashStore;

    struct Cenario {
        dir: tempfile::TempDir,
        store: InMemoryArtifactHashStore,
        clock: ManualClock,
        pattern: NamingPattern,
    }

    impl Cenario {
        fn new(pattern: &str) -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
                store: InMemoryArtifactHashStore::new(),
                clock: ManualClock::new(Utc.with_ymd_and_hms(2026, 3, 7, 12, 0, 0).unwrap()),
                pattern: NamingPattern::parse(pattern).unwrap(),
            }
        }

        fn destino(&self) -> LocalFolderDestination {
            LocalFolderDestination::new(self.dir.path().join("exportado"))
        }

        /// Cria `n` sessões, cada uma com um resumo e uma transcrição.
        fn candidatos(&self, n: usize) -> Vec<ExportCandidate> {
            let origem = self.dir.path().join("origem");
            std::fs::create_dir_all(&origem).unwrap();
            let mut itens = Vec::new();
            for i in 0..n {
                for (artifact, nome) in [
                    (ExportArtifact::SummaryMarkdown, "summary.md"),
                    (ExportArtifact::TranscriptTxt, "transcript.txt"),
                ] {
                    let pasta = origem.join(format!("s{i}"));
                    std::fs::create_dir_all(&pasta).unwrap();
                    let fonte = pasta.join(nome);
                    if !fonte.exists() {
                        std::fs::write(&fonte, format!("conteudo {nome} da sessao {i}")).unwrap();
                    }
                    itens.push(ExportCandidate {
                        session_id: format!("s{i}"),
                        title: format!("Reunião {i}"),
                        started_at: Utc.with_ymd_and_hms(2026, 3, 7, 12, 0, 0).unwrap(),
                        artifact,
                        source: fonte,
                    });
                }
            }
            itens
        }

        fn executar(&self, candidatos: Vec<ExportCandidate>) -> ExportReport {
            let destino = self.destino();
            run_export(
                &ExportRun {
                    job_id: "job-1",
                    pattern: &self.pattern,
                    timezone: chrono_tz::America::Sao_Paulo,
                    writer: &destino,
                    store: &self.store,
                    clock: &self.clock,
                },
                candidatos,
            )
            .unwrap()
        }
    }

    const PADRAO: &str = "{date}_{title}_{tipo}.{ext}";

    #[test]
    fn segunda_execucao_pula_100_por_cento_dos_arquivos_inalterados() {
        let c = Cenario::new(PADRAO);

        let primeira = c.executar(c.candidatos(3));
        assert_eq!(primeira.exported.len(), 6);
        assert_eq!(primeira.skipped.len(), 0);
        assert!(primeira.failed.is_empty(), "{:?}", primeira.failed);
        assert_eq!(c.store.len(), 6);

        // Fotografia do destino para provar que nada foi tocado na segunda rodada.
        let antes = std::fs::metadata(
            c.dir
                .path()
                .join("exportado/2026-03-07_Reunião 0_summary_md.md"),
        )
        .unwrap()
        .modified()
        .unwrap();

        let segunda = c.executar(c.candidatos(3));
        assert_eq!(segunda.exported.len(), 0, "nada deve ser reexportado");
        assert_eq!(segunda.skipped.len(), 6, "100% pulado");
        assert!(segunda.failed.is_empty());

        let depois = std::fs::metadata(
            c.dir
                .path()
                .join("exportado/2026-03-07_Reunião 0_summary_md.md"),
        )
        .unwrap()
        .modified()
        .unwrap();
        assert_eq!(antes, depois);
    }

    #[test]
    fn alterar_um_arquivo_reexporta_so_esse_arquivo() {
        let c = Cenario::new(PADRAO);
        c.executar(c.candidatos(3));

        let alterado = c.dir.path().join("origem/s1/summary.md");
        std::fs::write(&alterado, "resumo revisado").unwrap();

        let rodada = c.executar(c.candidatos(3));
        assert_eq!(rodada.exported.len(), 1);
        assert_eq!(rodada.skipped.len(), 5);
        assert_eq!(rodada.exported[0].session_id, "s1");
        assert_eq!(rodada.exported[0].artifact, ExportArtifact::SummaryMarkdown);
        assert_eq!(
            std::fs::read_to_string(
                c.dir
                    .path()
                    .join("exportado/2026-03-07_Reunião 1_summary_md.md")
            )
            .unwrap(),
            "resumo revisado"
        );

        // E a próxima rodada volta a pular tudo.
        let terceira = c.executar(c.candidatos(3));
        assert_eq!((terceira.exported.len(), terceira.skipped.len()), (0, 6));
    }

    #[test]
    fn plano_distingue_novo_de_alterado_sem_escrever_nada() {
        let c = Cenario::new(PADRAO);
        let candidatos = c.candidatos(1);
        let destino = c.destino();
        let fingerprint = destino.fingerprint();

        let plano = plan_incremental("job-1", &fingerprint, candidatos.clone(), &c.store).unwrap();
        assert_eq!(plano.to_export.len(), 2);
        assert!(plano
            .to_export
            .iter()
            .all(|p| p.reason == ExportReason::New));
        assert!(
            !c.dir.path().join("exportado").exists(),
            "planejar não escreve"
        );

        c.executar(candidatos.clone());
        std::fs::write(&candidatos[0].source, "mudou").unwrap();
        let plano = plan_incremental("job-1", &fingerprint, candidatos, &c.store).unwrap();
        assert_eq!(plano.to_export.len(), 1);
        assert_eq!(plano.to_export[0].reason, ExportReason::Changed);
        assert_eq!(plano.skipped.len(), 1);
    }

    #[test]
    fn destinos_diferentes_nao_compartilham_o_historico() {
        let c = Cenario::new(PADRAO);
        c.executar(c.candidatos(1));

        let outro = LocalFolderDestination::new(c.dir.path().join("outro-destino"));
        let rodada = run_export(
            &ExportRun {
                job_id: "job-1",
                pattern: &c.pattern,
                timezone: chrono_tz::UTC,
                writer: &outro,
                store: &c.store,
                clock: &c.clock,
            },
            c.candidatos(1),
        )
        .unwrap();
        assert_eq!(rodada.exported.len(), 2, "destino novo recebe tudo");
    }

    #[test]
    fn falha_em_um_item_nao_marca_exportado_nem_derruba_os_outros() {
        let c = Cenario::new("{title}.md");
        // Dois tipos de artefato da mesma sessão caem no mesmo nome: colisão.
        let rodada = c.executar(c.candidatos(1));
        assert_eq!(rodada.exported.len(), 1);
        assert_eq!(rodada.failed.len(), 1);
        assert!(rodada.failed[0].error.contains("colisão"));
        assert_eq!(c.store.len(), 1, "só o item gravado vai para o store");

        // Na próxima rodada, o item que colidiu continua pendente (não foi marcado).
        let segunda = c.executar(c.candidatos(1));
        assert_eq!(segunda.skipped.len(), 1);
        assert_eq!(segunda.failed.len(), 1);
    }

    #[test]
    fn tokens_de_data_usam_o_fuso_do_usuario() {
        // 02:30Z de 08/03 ainda é 07/03 23:30 em São Paulo (UTC-3).
        let c = Cenario::new("{date}_{HH}h{mm}_{session_id}_{tipo}.{ext}");
        let mut candidatos = c.candidatos(1);
        for cand in &mut candidatos {
            cand.started_at = Utc.with_ymd_and_hms(2026, 3, 8, 2, 30, 0).unwrap();
        }
        c.executar(candidatos);
        assert!(c
            .dir
            .path()
            .join("exportado/2026-03-07_23h30_s0_summary_md.md")
            .is_file());
    }

    #[test]
    fn origem_ilegivel_aborta_o_planejamento_com_erro_claro() {
        let c = Cenario::new(PADRAO);
        let mut candidatos = c.candidatos(1);
        candidatos[0].source = c.dir.path().join("sumiu.md");
        let destino = c.destino();
        let erro = run_export(
            &ExportRun {
                job_id: "job-1",
                pattern: &c.pattern,
                timezone: chrono_tz::UTC,
                writer: &destino,
                store: &c.store,
                clock: &c.clock,
            },
            candidatos,
        )
        .unwrap_err();
        assert!(matches!(erro, SchedulerError::Io { .. }));
    }

    #[test]
    fn registro_guarda_hash_local_e_horario_do_relogio_injetado() {
        let c = Cenario::new(PADRAO);
        let candidatos = c.candidatos(1);
        let esperado_hash = sha256_file(&candidatos[0].source).unwrap();
        c.executar(candidatos);

        let destino = c.destino();
        let chave = ArtifactKey {
            job_id: "job-1".into(),
            session_id: "s0".into(),
            artifact_kind: "summary_md".into(),
            destination_fingerprint: destino.fingerprint(),
        };
        let registro = c.store.get(&chave).unwrap().unwrap();
        assert_eq!(registro.content_sha256, esperado_hash);
        assert_eq!(registro.exported_at, c.clock.now());
        assert!(registro.bytes_written > 0);
    }
}
