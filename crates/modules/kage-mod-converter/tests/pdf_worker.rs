//! Motor PDF isolado num processo filho (T21): o binário `kage-pdf-worker` de verdade.
//!
//! Nenhum teste deixa processo órfão: `render_pdf_isolated` mata e recolhe o worker antes de
//! devolver (inclusive se o próprio teste entrar em pânico no meio, pelo `Drop` do guarda), e o
//! worker se encerra sozinho se o processo de teste morrer.

use std::time::{Duration, Instant};

use kage_mod_converter::pdf::{
    compose, render_pdf, render_pdf_isolated, render_pdf_isolated_with_files,
    render_pdf_with_files, PdfEngine, PdfError, PdfWorkerConfig, EXECUTIVE_CLEAN_TEMPLATE,
};
use kage_mod_converter::typst_emit::{markdown_to_pdf, markdown_to_pdf_with};
use kage_mod_converter::{ConvertRequest, DocumentConverter, RustDocumentConverter, TargetFormat};

const WORKER: &str = env!("CARGO_BIN_EXE_kage-pdf-worker");

fn worker() -> PdfWorkerConfig {
    PdfWorkerConfig::new(WORKER)
}

/// `true` se ainda existe um processo com esse pid (`kill(pid, 0)` não envia sinal).
#[cfg(unix)]
fn process_exists(pid: u32) -> bool {
    let pid = libc::pid_t::try_from(pid).expect("pid cabe em pid_t");
    // SAFETY: `kill` com sinal 0 só consulta a existência do processo.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

// ---------------------------------------------------------------------------------------------
// Critério 3: documento normal -> `%PDF-`, mesmos bytes que o caminho em processo.
// ---------------------------------------------------------------------------------------------

#[test]
fn normal_document_gives_the_same_bytes_as_in_process() {
    let source = compose(
        EXECUTIVE_CLEAN_TEMPLATE,
        "= Ata da reunião\n\nTexto com *ênfase*, `código` e acentuação: ação, 日本語.",
    );
    let inputs = [("title", "Ata"), ("date", "2026-12-15")];
    let expected = render_pdf(&source, inputs).unwrap();
    let isolated = render_pdf_isolated(&source, inputs, &worker()).unwrap();
    assert!(isolated.starts_with(b"%PDF-"));
    assert_eq!(isolated, expected, "o worker deve gerar os mesmos bytes");
}

#[test]
fn extra_files_reach_the_worker_sandbox() {
    let source = "#read(\"/dados.txt\")";
    let files = || [("/dados.txt", "conteúdo liberado".as_bytes().to_vec())];
    let expected = render_pdf_with_files(source, [("date", "2026-12-15")], files()).unwrap();
    let isolated =
        render_pdf_isolated_with_files(source, [("date", "2026-12-15")], files(), &worker())
            .unwrap();
    assert_eq!(isolated, expected);
}

#[test]
fn compile_and_input_errors_come_back_typed() {
    match render_pdf_isolated(
        "#read(\"/etc/passwd\")",
        [("date", "2026-12-15")],
        &worker(),
    ) {
        Err(PdfError::Compile(message)) => {
            assert!(message.contains("fora do sandbox"), "{message}")
        }
        other => panic!("esperado PdfError::Compile, obtido {other:?}"),
    }
    let escapes = render_pdf_isolated_with_files(
        "x",
        std::iter::empty::<(&str, &str)>(),
        [("../fora.txt", vec![1])],
        &worker(),
    );
    assert!(
        matches!(escapes, Err(PdfError::InvalidInput(_))),
        "{escapes:?}"
    );
}

#[test]
fn markdown_through_the_isolated_engine_matches_in_process() {
    let md = "---\ntitle: Ata\ndate: 2026-12-15\n---\n# Ata\n\n- item **forte**\n\n| A | B |\n|---|---|\n| 1 | 2 |\n";
    let engine = PdfEngine::Isolated(worker());
    assert_eq!(
        markdown_to_pdf_with(md, None, &engine).unwrap(),
        markdown_to_pdf(md, None).unwrap()
    );
}

#[test]
fn configured_converter_writes_the_pdf_through_the_worker() {
    let tmp = tempfile::tempdir().unwrap();
    let converter = RustDocumentConverter.with_pdf_engine(PdfEngine::Isolated(worker()));
    let request = ConvertRequest {
        markdown_input: "# Título\n\ntexto".into(),
        transcript_json: None,
        target: TargetFormat::PdfTypst,
        template_name: None,
        output_path: tmp.path().join("out.pdf"),
    };
    let path = converter.convert(&request).unwrap();
    assert_eq!(
        std::fs::read(path).unwrap(),
        markdown_to_pdf("# Título\n\ntexto", None).unwrap()
    );

    // Uma falha do worker chega ao conversor como erro, sem derrubar o chamador.
    let broken = RustDocumentConverter.with_pdf_engine(PdfEngine::Isolated(PdfWorkerConfig::new(
        "/caminho/que/nao/existe/kage-pdf-worker",
    )));
    assert!(broken.convert(&request).is_err());
}

// ---------------------------------------------------------------------------------------------
// Critério 2/3: timeout -> erro próprio em ~timeout, filho morto e recolhido.
// ---------------------------------------------------------------------------------------------

/// Laço longo: 10^10 iterações vazias (o Typst só limita `while`, não `for`).
const SLOW_DOCUMENT: &str = "#for i in range(100000) { for j in range(100000) { } }";

#[test]
fn slow_document_times_out_and_the_worker_is_killed() {
    let timeout = Duration::from_millis(1500);
    let config = worker().with_timeout(timeout);
    let started = Instant::now();
    let result = render_pdf_isolated(SLOW_DOCUMENT, [("date", "2026-12-15")], &config);
    let elapsed = started.elapsed();

    let pid = match result {
        Err(PdfError::Timeout { timeout: t, pid }) => {
            assert_eq!(t, timeout);
            pid
        }
        other => panic!("esperado PdfError::Timeout, obtido {other:?}"),
    };
    assert!(elapsed >= timeout, "devolveu antes do prazo: {elapsed:?}");
    assert!(
        elapsed < timeout + Duration::from_secs(3),
        "o timeout demorou demais: {elapsed:?}"
    );
    #[cfg(unix)]
    assert!(!process_exists(pid), "o worker {pid} ficou vivo");
    let _ = pid;
}

// ---------------------------------------------------------------------------------------------
// Critério 2/3: documento que aloca muito -> erro de memória.
// ---------------------------------------------------------------------------------------------

/// Cresce dezenas de MiB por iteração (um array de 2 milhões de inteiros), sem fim prático: só o
/// limite o interrompe. (`"x" * N` também serviria, mas a repetição de string do `ecow` é lenta
/// no perfil dev e a memória comprimida de "xxxx…" quase não pesa.)
const MEMORY_HOG: &str =
    "#let parts = ()\n#for i in range(100000) { parts.push(range(2000000)) }\n#parts.len()";

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn memory_hog_is_killed_with_a_memory_error() {
    let limit = 256 * 1024 * 1024;
    // Timeout folgado: quem tem de parar o documento é o limite de memória.
    let config = worker()
        .with_memory_limit(Some(limit))
        .with_timeout(Duration::from_secs(60));
    let started = Instant::now();
    let result = render_pdf_isolated(MEMORY_HOG, [("date", "2026-12-15")], &config);
    match result {
        Err(PdfError::MemoryLimit {
            limit_bytes,
            observed_bytes,
            pid,
        }) => {
            assert_eq!(limit_bytes, limit);
            if let Some(observed) = observed_bytes {
                assert!(observed > limit, "medição {observed} abaixo do limite");
            }
            assert!(!process_exists(pid), "o worker {pid} ficou vivo");
        }
        other => panic!("esperado PdfError::MemoryLimit, obtido {other:?}"),
    }
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "o limite de memória demorou demais: {:?}",
        started.elapsed()
    );
}

// ---------------------------------------------------------------------------------------------
// Critério 2/3: worker inexistente, morto ou fora do protocolo -> erro claro, chamador intacto.
// ---------------------------------------------------------------------------------------------

#[test]
fn missing_worker_is_a_clear_error() {
    let missing = "/caminho/que/nao/existe/kage-pdf-worker";
    match render_pdf_isolated(
        "= x",
        [("date", "2026-12-15")],
        &PdfWorkerConfig::new(missing),
    ) {
        Err(PdfError::WorkerUnavailable(message)) => {
            assert!(message.contains(missing), "{message}");
        }
        other => panic!("esperado PdfError::WorkerUnavailable, obtido {other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn worker_that_dies_without_answering_is_an_error_with_its_stderr() {
    let config =
        PdfWorkerConfig::new("/bin/sh").with_args(["-c", "echo morri-no-meio >&2; exit 7"]);
    match render_pdf_isolated("= x", [("date", "2026-12-15")], &config) {
        Err(PdfError::WorkerFailed(message)) => {
            assert!(message.contains("morri-no-meio"), "{message}");
            assert!(message.contains('7'), "{message}");
        }
        other => panic!("esperado PdfError::WorkerFailed, obtido {other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn worker_that_answers_garbage_is_a_protocol_error() {
    // "lixo" lido como tamanho (u32 LE) passa de 256 MiB: recusado antes de alocar.
    let config = PdfWorkerConfig::new("/bin/sh").with_args(["-c", "printf lixo-lixo-lixo"]);
    match render_pdf_isolated("= x", [("date", "2026-12-15")], &config) {
        Err(PdfError::WorkerFailed(message)) => {
            assert!(message.contains("resposta inválida"), "{message}");
        }
        other => panic!("esperado PdfError::WorkerFailed, obtido {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------------
// Critério 5: benchmark pelo worker (~5 páginas, meta < 300 ms), só em --release.
// ---------------------------------------------------------------------------------------------

/// O mesmo Markdown de ~5 páginas A4 do benchmark da T13 (`tests/emit_pdf.rs`).
fn five_page_markdown(seed: usize) -> String {
    let mut md =
        format!("---\ntitle: Relatório {seed}\ndate: 2026-12-11\n---\n# Relatório {seed}\n\n");
    for section in 1..=8 {
        md.push_str(&format!("## Seção {section}\n\n"));
        for p in 0..4 {
            md.push_str(&format!(
                "Parágrafo {p} da seção {section} ({seed}): o conversor roda em **Rust puro**, sem Pandoc, \
                 LaTeX nem Chromium, com *fontes embutidas* e `código inline`. Este texto precisa ser longo o \
                 bastante para ocupar algumas linhas e exercitar a quebra de linha, a hifenização e a \
                 paginação do motor de layout em um documento realista de ata de reunião.\n\n"
            ));
        }
        md.push_str("- decisão um\n- decisão dois\n  - detalhe\n\n1. passo\n2. passo\n\n");
        md.push_str("| Responsável | Ação | Prazo |\n|---|---|--:|\n| Ana | Revisar | 12 |\n| Bruno | Fechar | 15 |\n\n");
        md.push_str(
            "> Registro importante da seção.\n\n```rust\nfn secao() { println!(\"ok\"); }\n```\n\n",
        );
    }
    md
}

/// `#[ignore]` porque o tempo só é representativo com `--release`. Rodar:
/// `cargo test -p kage-mod-converter --release --test pdf_worker -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark: só faz sentido em --release (cargo test --release -- --ignored)"]
fn bench_five_page_markdown_through_the_worker_under_300ms() {
    let engine = PdfEngine::Isolated(worker());
    // Cada chamada sobe um worker novo (processo por documento): a 1ª também paga o cache de
    // disco do executável, então fica fora da mediana, mas é registrada.
    let cold = Instant::now();
    let first = markdown_to_pdf_with(&five_page_markdown(0), None, &engine).unwrap();
    let cold = cold.elapsed();
    assert!(first.starts_with(b"%PDF-"));

    let mut samples: Vec<_> = (1..=15)
        .map(|n| {
            let md = five_page_markdown(n);
            let start = Instant::now();
            markdown_to_pdf_with(&md, None, &engine).unwrap();
            start.elapsed()
        })
        .collect();
    samples.sort();
    let median = samples[samples.len() / 2];
    let max = samples[samples.len() - 1];
    let in_process = {
        let start = Instant::now();
        markdown_to_pdf(&five_page_markdown(99), None).unwrap();
        start.elapsed()
    };
    println!(
        "BENCH worker ({} bytes de PDF): primeira={cold:?} mediana={median:?} max={max:?} (15 execuções); em processo (já aquecido)={in_process:?}",
        first.len()
    );
    assert!(
        median.as_millis() < 300,
        "mediana {median:?} excede 300 ms (rode com --release)"
    );
}
