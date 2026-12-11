//! Sandbox do `KageTypstWorld` (T04, critério 1; RFC 07, risco #7).
//!
//! Cada teste compila markup Typst *hostil* e exige um erro claro. Nenhum usa rede: o `World` não
//! tem como alcançá-la, e os testes de pacote provam que a recusa vem dele, antes de qualquer I/O.

use kage_mod_converter::pdf::{render_pdf, render_pdf_with_files, PdfError};

const NO_INPUTS: [(&str, &str); 0] = [];

/// Compila e devolve a mensagem de erro; falha o teste se o PDF foi gerado.
fn compile_error(source: &str) -> String {
    match render_pdf(source, NO_INPUTS) {
        Err(PdfError::Compile(message)) => message,
        Err(other) => panic!("esperado PdfError::Compile, obtido {other:?}"),
        Ok(pdf) => panic!(
            "o documento hostil compilou ({} bytes), o sandbox falhou:\n{source}",
            pdf.len()
        ),
    }
}

#[test]
fn read_of_absolute_system_path_is_denied() {
    let message = compile_error(r#"#read("/etc/passwd")"#);
    assert!(
        message.contains("fora do sandbox") && message.contains("/etc/passwd"),
        "mensagem inesperada: {message}"
    );
}

#[test]
fn read_never_leaks_a_real_file_even_with_its_exact_absolute_path() {
    // Prova positiva de isolamento: o arquivo existe de verdade, com o caminho absoluto exato,
    // e o conteúdo secreto não pode aparecer nem no erro.
    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("segredo.txt");
    std::fs::write(&secret, "TOKEN-SECRETO-123").unwrap();

    let source = format!("#read({:?})", secret.to_string_lossy());
    let message = compile_error(&source);
    assert!(message.contains("fora do sandbox"), "mensagem: {message}");
    assert!(!message.contains("TOKEN-SECRETO-123"));
}

#[test]
fn image_with_absolute_path_is_denied() {
    for path in ["/etc/hosts", "/Users/qualquer/foto.png", "/tmp/x.png"] {
        let message = compile_error(&format!(r#"#image("{path}")"#));
        assert!(
            message.contains("fora do sandbox"),
            "{path}: mensagem inesperada: {message}"
        );
    }
}

#[test]
fn paths_escaping_the_root_with_dotdot_are_denied() {
    for source in [
        r#"#read("../segredo.txt")"#,
        r#"#read("../../etc/passwd")"#,
        r#"#read("dir/../../etc/passwd")"#,
        r##"#image("../foto.png")"##,
        r#"#include "../outro.typ""#,
    ] {
        let message = compile_error(source);
        assert!(
            message.contains("would escape the project root")
                || message.contains("fora do sandbox"),
            "{source}: mensagem inesperada: {message}"
        );
    }
}

#[test]
fn file_url_scheme_is_not_special_and_stays_denied() {
    let message = compile_error(r#"#read("file:///etc/passwd")"#);
    assert!(message.contains("fora do sandbox"), "mensagem: {message}");
}

#[test]
fn preview_package_import_fails_clearly_without_network() {
    for source in [
        r#"#import "@preview/cetz:0.3.0": canvas"#,
        r#"#import "@preview/tablex:0.0.8": *"#,
        r#"#import "@local/meu-pacote:0.1.0": *"#,
    ] {
        let message = compile_error(source);
        assert!(
            message.contains("pacotes são desativados"),
            "{source}: mensagem inesperada: {message}"
        );
    }
}

#[test]
fn explicitly_provided_files_are_the_only_ones_readable() {
    // Controle positivo: o que foi passado explicitamente é legível…
    let files = [
        ("/dados.txt", b"conteudo liberado".to_vec()),
        ("parte.typ", "= Incluído".as_bytes().to_vec()),
    ];
    let pdf = render_pdf_with_files(
        r#"#let t = read("/dados.txt")
#assert(t == "conteudo liberado")
#include "/parte.typ""#,
        NO_INPUTS,
        files.clone(),
    )
    .expect("arquivos liberados devem ser legíveis");
    assert!(pdf.starts_with(b"%PDF-"));

    // …e ao lado deles, qualquer outro caminho continua negado.
    let result = render_pdf_with_files(r#"#read("/outro.txt")"#, NO_INPUTS, files);
    match result {
        Err(PdfError::Compile(message)) => assert!(message.contains("fora do sandbox")),
        other => panic!("esperado erro de sandbox, obtido {other:?}"),
    }
}

#[test]
fn invalid_virtual_files_are_rejected_before_compiling() {
    let escapes = render_pdf_with_files("x", NO_INPUTS, [("../fora.txt", vec![1u8])]);
    assert!(
        matches!(escapes, Err(PdfError::InvalidInput(_))),
        "{escapes:?}"
    );
    let reserved = render_pdf_with_files("x", NO_INPUTS, [("/main.typ", vec![1u8])]);
    assert!(
        matches!(reserved, Err(PdfError::InvalidInput(_))),
        "{reserved:?}"
    );
}
