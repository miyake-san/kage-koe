//! `kage __pdf-worker` e o `kage convert --to pdf` pelo worker isolado (T21, critérios 1 e 4).

use std::process::Command;
use std::time::Duration;

use kage_mod_converter::pdf::{
    compose, render_pdf, render_pdf_isolated, PdfError, PdfWorkerConfig, EXECUTIVE_CLEAN_TEMPLATE,
};
use kage_mod_converter::typst_emit::markdown_to_pdf;

const KAGE: &str = env!("CARGO_BIN_EXE_kage");
const WORKER_SUBCOMMAND: &str = "__pdf-worker";

fn kage_worker() -> PdfWorkerConfig {
    PdfWorkerConfig::new(KAGE).with_args([WORKER_SUBCOMMAND])
}

#[test]
fn hidden_subcommand_speaks_the_worker_protocol() {
    let source = compose(EXECUTIVE_CLEAN_TEMPLATE, "= Ata\n\nCorpo do documento.");
    let inputs = [("date", "2026-12-15")];
    let isolated = render_pdf_isolated(&source, inputs, &kage_worker()).unwrap();
    assert_eq!(isolated, render_pdf(&source, inputs).unwrap());
}

#[test]
fn hidden_subcommand_worker_is_killed_on_timeout() {
    let config = kage_worker().with_timeout(Duration::from_millis(1000));
    let slow = "#for i in range(100000) { for j in range(100000) { } }";
    match render_pdf_isolated(slow, [("date", "2026-12-15")], &config) {
        Err(PdfError::Timeout { .. }) => {}
        other => panic!("esperado PdfError::Timeout, obtido {other:?}"),
    }
}

#[test]
fn convert_to_pdf_goes_through_the_worker_and_keeps_the_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let markdown = "---\ntitle: Ata\ndate: 2026-12-15\n---\n# Ata\n\nTexto **forte**.\n";
    let input = tmp.path().join("ata.md");
    let output = tmp.path().join("ata.pdf");
    std::fs::write(&input, markdown).unwrap();

    let result = Command::new(KAGE)
        .args(["convert", input.to_str().unwrap(), "--to", "pdf", "-o"])
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        std::fs::read(&output).unwrap(),
        markdown_to_pdf(markdown, None).unwrap()
    );
}

#[test]
fn worker_subcommand_is_hidden_from_help() {
    let help = Command::new(KAGE).arg("--help").output().unwrap();
    assert!(help.status.success());
    let text = String::from_utf8_lossy(&help.stdout);
    assert!(text.contains("convert"), "{text}");
    assert!(!text.contains(WORKER_SUBCOMMAND), "{text}");
}

#[test]
fn worker_subcommand_with_closed_stdin_exits_cleanly() {
    let result = Command::new(KAGE)
        .arg(WORKER_SUBCOMMAND)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(result.stdout.is_empty());
}
