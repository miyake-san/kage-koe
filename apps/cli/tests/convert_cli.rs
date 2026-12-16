//! `kage convert` de ponta a ponta: roda o binário `kage` de verdade (T13, critério 6).

use std::path::Path;
use std::process::{Command, Output};

const KAGE: &str = env!("CARGO_BIN_EXE_kage");

const MARKDOWN: &str = "---\ntitle: Ata\ndate: 2026-12-11\n---\n# Ata\n\nTexto com **negrito** e [link](https://kage.example).\n\n| A | B |\n|---|---|\n| 1 | 2 |\n";

const TRANSCRIPT: &str = r#"{"schema_version":1,"segments":[
    {"start_ms":0,"end_ms":1000,"channel":"LocalMic","text":"olá"},
    {"start_ms":1000,"end_ms":2000,"channel":"SystemAudio","text":"oi"}]}"#;

fn kage(args: &[&str]) -> Output {
    // Modo portátil num diretório temporário: o log do `kage` (T19) vai para
    // `<tmp>/_system/logs`, nunca para o `logs_dir` real do SO.
    let data_dir = tempfile::tempdir().unwrap();
    Command::new(KAGE)
        .args(args)
        .env("KAGE_KOE_DATA_DIR", data_dir.path())
        .output()
        .expect("o binário kage deveria executar")
}

fn path_str(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn converts_markdown_to_pdf() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("ata.md");
    let output = tmp.path().join("ata.pdf");
    std::fs::write(&input, MARKDOWN).unwrap();

    let result = kage(&[
        "convert",
        path_str(&input),
        "--to",
        "pdf",
        "-o",
        path_str(&output),
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    let bytes = std::fs::read(&output).unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    // O caminho gravado vai para a saída padrão.
    assert!(String::from_utf8_lossy(&result.stdout).contains("ata.pdf"));
}

#[test]
fn converts_markdown_to_docx() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("ata.md");
    let output = tmp.path().join("ata.docx");
    std::fs::write(&input, MARKDOWN).unwrap();

    let result = kage(&[
        "convert",
        path_str(&input),
        "--to",
        "docx",
        "-o",
        path_str(&output),
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    let bytes = std::fs::read(&output).unwrap();
    assert!(bytes.starts_with(b"PK\x03\x04"), "um .docx é um ZIP");
}

#[test]
fn converts_markdown_to_html_and_txt() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("ata.md");
    std::fs::write(&input, MARKDOWN).unwrap();

    for (format, expect) in [("html", "<h1>"), ("txt", "# Ata")] {
        let output = tmp.path().join(format!("saida.{format}"));
        let result = kage(&[
            "convert",
            path_str(&input),
            "--to",
            format,
            "-o",
            path_str(&output),
        ]);
        assert!(result.status.success(), "{format}: {}", stderr(&result));
        let content = std::fs::read_to_string(&output).unwrap();
        assert!(content.contains(expect), "{format}: {content}");
    }
}

#[test]
fn converts_transcript_to_srt_and_vtt() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("transcript.json");
    std::fs::write(&input, TRANSCRIPT).unwrap();

    let output = tmp.path().join("legenda.srt");
    let result = kage(&[
        "convert",
        path_str(&input),
        "--to",
        "srt",
        "-o",
        path_str(&output),
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    let srt = std::fs::read_to_string(&output).unwrap();
    assert!(srt.contains("00:00:00,000 --> 00:00:01,000"), "{srt}");

    let output = tmp.path().join("legenda.vtt");
    let result = kage(&[
        "convert",
        path_str(&input),
        "--to",
        "vtt",
        "-o",
        path_str(&output),
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(std::fs::read_to_string(&output)
        .unwrap()
        .starts_with("WEBVTT"));
}

#[test]
fn default_output_name_comes_from_the_input() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("reuniao.md");
    std::fs::write(&input, MARKDOWN).unwrap();

    let result = kage(&["convert", path_str(&input), "--to", "html"]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(tmp.path().join("reuniao.html").is_file());
}

#[test]
fn does_not_overwrite_without_force() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("ata.md");
    let output = tmp.path().join("ata.html");
    std::fs::write(&input, MARKDOWN).unwrap();
    std::fs::write(&output, "ORIGINAL").unwrap();

    let result = kage(&["convert", path_str(&input), "--to", "html"]);
    assert!(!result.status.success(), "deveria recusar sobrescrever");
    assert!(stderr(&result).contains("--force"), "{}", stderr(&result));
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "ORIGINAL");

    let result = kage(&["convert", path_str(&input), "--to", "html", "--force"]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert_ne!(std::fs::read_to_string(&output).unwrap(), "ORIGINAL");
}

/// Nomes na pasta, para provar que nenhum arquivo de preparo sobrou.
fn dir_entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn leaves_no_staging_files_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("ata.md");
    std::fs::write(&input, MARKDOWN).unwrap();

    // Sucesso (sem e com --force) e falha de conversão: só entrada e saída na pasta.
    let result = kage(&["convert", path_str(&input), "--to", "html"]);
    assert!(result.status.success(), "{}", stderr(&result));
    let result = kage(&["convert", path_str(&input), "--to", "html", "--force"]);
    assert!(result.status.success(), "{}", stderr(&result));
    let result = kage(&["convert", path_str(&input), "--to", "html"]);
    assert!(!result.status.success());
    let result = kage(&[
        "convert",
        path_str(&input),
        "--to",
        "pdf",
        "--template",
        "inexistente",
    ]);
    assert!(!result.status.success());
    assert_eq!(dir_entries(tmp.path()), ["ata.html", "ata.md"]);
}

#[cfg(unix)]
#[test]
fn dangling_symlink_at_the_output_path_is_not_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("ata.md");
    std::fs::write(&input, MARKDOWN).unwrap();
    let victim = tmp.path().join("alvo-pendente.txt");
    let output = tmp.path().join("ata.html");
    std::os::unix::fs::symlink(&victim, &output).unwrap();

    // `exists()` diz que não existe (o alvo não existe), mas a saída NÃO pode ser criada através
    // do symlink.
    let result = kage(&["convert", path_str(&input), "--to", "html"]);
    assert!(
        !result.status.success(),
        "deveria recusar o symlink pendente"
    );
    assert!(stderr(&result).contains("--force"), "{}", stderr(&result));
    assert!(!victim.exists(), "o symlink foi seguido e o alvo criado");
    assert!(std::fs::symlink_metadata(&output)
        .unwrap()
        .file_type()
        .is_symlink());
    // Só o symlink e a entrada: nenhum arquivo de preparo sobrou.
    assert_eq!(dir_entries(tmp.path()), ["ata.html", "ata.md"]);

    // Com --force o symlink é substituído por um arquivo regular; o alvo continua intocado.
    let result = kage(&["convert", path_str(&input), "--to", "html", "--force"]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(!victim.exists());
    assert!(std::fs::symlink_metadata(&output)
        .unwrap()
        .file_type()
        .is_file());
}

#[test]
fn never_overwrites_the_input_even_with_force() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("ata.md");
    std::fs::write(&input, MARKDOWN).unwrap();

    let result = kage(&[
        "convert",
        path_str(&input),
        "--to",
        "txt",
        "-o",
        path_str(&input),
        "--force",
    ]);
    assert!(!result.status.success());
    assert_eq!(std::fs::read_to_string(&input).unwrap(), MARKDOWN);
}

#[test]
fn reports_clear_errors_with_nonzero_exit_code() {
    let tmp = tempfile::tempdir().unwrap();
    let md = tmp.path().join("ata.md");
    let json = tmp.path().join("t.json");
    std::fs::write(&md, MARKDOWN).unwrap();
    std::fs::write(&json, TRANSCRIPT).unwrap();
    let missing = tmp.path().join("nao-existe.md");

    let cases: Vec<(Vec<&str>, &str)> = vec![
        (
            vec!["convert", path_str(&missing), "--to", "pdf"],
            "não foi possível ler",
        ),
        (
            vec!["convert", path_str(&md), "--to", "srt"],
            "transcript.json",
        ),
        (vec!["convert", path_str(&json), "--to", "pdf"], "srt"),
        (
            vec!["convert", path_str(&md), "--to", "docx", "--template", "x"],
            "--template",
        ),
        (
            vec![
                "convert",
                path_str(&md),
                "--to",
                "pdf",
                "--template",
                "inexistente",
            ],
            "inexistente",
        ),
        (
            vec![
                "convert",
                path_str(&md),
                "--to",
                "html",
                "-o",
                "/pasta/que/nao/existe/x.html",
            ],
            "não existe",
        ),
    ];
    for (args, expected) in cases {
        let result = kage(&args);
        assert!(!result.status.success(), "{args:?} deveria falhar");
        assert_eq!(result.status.code(), Some(1), "{args:?}");
        let message = stderr(&result);
        assert!(
            message.contains(expected),
            "{args:?}: esperava `{expected}` em `{message}`"
        );
        assert!(message.starts_with("kage: erro:"), "{message}");
    }
}

#[test]
fn usage_errors_exit_with_code_2() {
    // Sem `--to` (obrigatório) e com formato desconhecido.
    let result = kage(&["convert", "x.md"]);
    assert_eq!(result.status.code(), Some(2));
    let result = kage(&["convert", "x.md", "--to", "rtf"]);
    assert_eq!(result.status.code(), Some(2));
}

#[test]
fn invalid_transcript_json_is_a_conversion_error() {
    let tmp = tempfile::tempdir().unwrap();
    let json = tmp.path().join("t.json");
    std::fs::write(&json, "{ isto não é json").unwrap();
    let result = kage(&["convert", path_str(&json), "--to", "srt"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(
        stderr(&result).contains("falha na conversão"),
        "{}",
        stderr(&result)
    );
    // Nada de arquivo de saída pela metade.
    assert!(!tmp.path().join("t.srt").exists());
}

#[test]
fn hostile_markdown_converts_without_reading_the_filesystem() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("hostil.md");
    let output = tmp.path().join("hostil.pdf");
    std::fs::write(
        &input,
        "# #read(\"/etc/passwd\")\n\n#import \"@preview/x:1.0.0\": y\n\n#plugin(\"a.wasm\") $x$\n",
    )
    .unwrap();

    let result = kage(&[
        "convert",
        path_str(&input),
        "--to",
        "pdf",
        "-o",
        path_str(&output),
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert!(std::fs::read(&output).unwrap().starts_with(b"%PDF-"));
}
