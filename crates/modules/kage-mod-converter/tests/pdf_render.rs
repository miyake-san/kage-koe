//! `render_pdf`: saída válida, tema `executive-clean` e determinismo (T04, critérios 3 e 4).

use std::time::Instant;

use kage_mod_converter::pdf::{compose, render_pdf, PdfError, EXECUTIVE_CLEAN_TEMPLATE};

const SAMPLE_INPUTS: [(&str, &str); 2] = [("title", "Alinhamento semanal"), ("date", "2026-12-11")];

/// Corpo de exemplo (já em markup Typst) com títulos, tabela, código e callout, longo o bastante
/// para passar de uma página e exercitar o cabeçalho corrente do tema.
fn sample_body() -> String {
    let mut body = String::from(
        r#"= Alinhamento semanal

Reunião com *decisões*, `código inline` e ações.

== Decisões
- Adotar o motor PDF Typst embutido.
- Manter o áudio em disco antes de qualquer STT.

#table(
  columns: (1fr, auto),
  [Responsável], [Ação],
  [Ana], [Revisar a RFC 04],
  [Bruno], [Fechar a T04],
)

#kage_callout(kind: "warning", title: "Atenção")[Prazo na sexta.]

```rust
fn main() { println!("olá, kage"); }
```
"#,
    );
    for n in 1..=60 {
        body.push_str(&format!(
            "\nParágrafo {n}: o conversor roda em Rust puro, sem Pandoc, LaTeX nem Chromium, \
             com as fontes Inter e JetBrains Mono embutidas no binário.\n"
        ));
    }
    body
}

fn executive_clean_document() -> String {
    compose(EXECUTIVE_CLEAN_TEMPLATE, &sample_body())
}

#[test]
fn simple_document_renders_a_pdf() {
    let pdf = render_pdf("= Olá\n\nTexto simples.", [("date", "2026-12-11")]).unwrap();
    assert!(
        pdf.starts_with(b"%PDF-"),
        "cabeçalho: {:?}",
        &pdf[..8.min(pdf.len())]
    );
    assert!(
        pdf.windows(5).rev().take(64).any(|w| w == b"%%EOF"),
        "PDF sem %%EOF perto do fim"
    );
}

#[test]
fn executive_clean_template_compiles_with_sample_data() {
    let pdf = render_pdf(&executive_clean_document(), SAMPLE_INPUTS).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    // Fontes embutidas no PDF (subconjuntos de Inter e JetBrains Mono).
    assert!(
        pdf.len() > 20_000,
        "PDF suspeitamente pequeno: {} bytes",
        pdf.len()
    );
}

#[test]
fn same_input_produces_identical_bytes() {
    let source = executive_clean_document();
    let first = render_pdf(&source, SAMPLE_INPUTS).unwrap();
    let second = render_pdf(&source, SAMPLE_INPUTS).unwrap();
    assert_eq!(first, second, "mesma entrada deve gerar os mesmos bytes");

    // Também entre ordens diferentes de inputs (a ordem não é parte do conteúdo).
    let reordered = render_pdf(&source, [SAMPLE_INPUTS[1], SAMPLE_INPUTS[0]]).unwrap();
    assert_eq!(first, reordered);
}

#[test]
fn date_comes_from_inputs_not_from_the_clock() {
    let source = executive_clean_document();
    let dec = render_pdf(&source, [("title", "T"), ("date", "2026-12-11")]).unwrap();
    let jan = render_pdf(&source, [("title", "T"), ("date", "2026-01-02")]).unwrap();
    assert_ne!(dec, jan, "datas diferentes nos inputs devem mudar o PDF");

    // A data de criação do PDF (XMP/Info) reflete o input, não o dia da execução.
    assert!(
        contains(&dec, b"2026-12-11") || contains(&dec, b"D:20261211"),
        "data do input ausente nos metadados do PDF"
    );
}

#[test]
fn today_is_available_only_when_date_input_is_valid() {
    let ok = render_pdf(
        r#"#assert(datetime.today().display("[year]-[month]-[day]") == "2026-12-11")"#,
        [("date", "2026-12-11")],
    );
    assert!(ok.is_ok(), "{ok:?}");

    let none: [(&str, &str); 0] = [];
    match render_pdf("#datetime.today()", none) {
        Err(PdfError::Compile(_)) => {}
        other => panic!("sem `date`, datetime.today() deve falhar: {other:?}"),
    }
}

#[test]
fn invalid_markup_reports_a_compile_error_instead_of_panicking() {
    match render_pdf("#unknown-function()", [("date", "2026-12-11")]) {
        Err(PdfError::Compile(message)) => assert!(!message.is_empty()),
        other => panic!("esperado PdfError::Compile, obtido {other:?}"),
    }
}

/// Benchmark do critério 4: documento simples em < 100 ms.
///
/// `#[ignore]` porque o tempo só é representativo com `--release` (o Typst em debug é ~10x mais
/// lento). Rodar: `cargo test -p kage-mod-converter --release -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark: só faz sentido em --release (cargo test --release -- --ignored)"]
fn bench_simple_document_under_100ms() {
    // Cada amostra é um documento diferente (texto único), para que a memoização do `comemo` do
    // Typst não transforme a repetição do mesmo documento numa medição irreal.
    let doc = |n: usize| {
        compose(
            EXECUTIVE_CLEAN_TEMPLATE,
            &format!(
                "= Resumo {n}\n\nParágrafo {n} com *negrito* e `código`.\n\n== Ações\n- Um {n}\n- Dois {n}\n"
            ),
        )
    };

    // A primeira chamada paga o parse das fontes (uma vez por processo): fica fora da medição de
    // regime, mas é registrada.
    let cold = Instant::now();
    render_pdf(&doc(0), SAMPLE_INPUTS).unwrap();
    let cold = cold.elapsed();

    typst::comemo::evict(0);
    let mut samples: Vec<_> = (1..=20)
        .map(|n| {
            let source = doc(n);
            let start = Instant::now();
            render_pdf(&source, SAMPLE_INPUTS).unwrap();
            start.elapsed()
        })
        .collect();
    samples.sort();
    let median = samples[samples.len() / 2];
    let max = samples[samples.len() - 1];
    println!(
        "BENCH render_pdf (documento simples, executive-clean): primeira={cold:?} mediana={median:?} max={max:?} (20 execuções)"
    );
    assert!(
        median.as_millis() < 100,
        "mediana {median:?} excede 100 ms (rode com --release)"
    );
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}
