//! Regressão da troca do `RichDoc` pelo `DocumentIr` estruturado (T27, critérios 2 e 5).
//!
//! As fixtures `fixtures/referencia.*` foram geradas pelo código **anterior** à T27 (emissores
//! sobre o `RichDoc`, commit `d30a228`) a partir de `fixtures/referencia.md`, um documento que usa
//! todos os elementos do IR. Depois da troca:
//! - a fonte Typst tem de ser idêntica, caractere a caractere;
//! - o PDF tem de ter os mesmos bytes (comparados por tamanho e hash FNV-1a de 64 bits, para não
//!   versionar o binário);
//! - o XML do DOCX (`document.xml`, `footnotes.xml`, `numbering.xml`, rodapé) tem de ser igual,
//!   ignorando só os ids que o `docx-rs` tira de contadores globais do processo.

use std::io::{Cursor, Read};
use std::path::Path;

use kage_mod_converter::docx::markdown_to_docx;
use kage_mod_converter::markdown;
use kage_mod_converter::typst_emit::{emit_typst, markdown_to_pdf};

const REFERENCE: &str = include_str!("fixtures/referencia.md");
const EXPECTED_TYPST: &str = include_str!("fixtures/referencia.typ");
/// Tamanho e FNV-1a 64 do PDF gerado antes da T27.
const EXPECTED_PDF_LEN: usize = 69_042;
const EXPECTED_PDF_FNV: u64 = 0x1b59_45a4_b1d8_7623;

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[test]
fn reference_document_emits_the_same_typst_source_as_before() {
    let source = emit_typst(&markdown::parse(REFERENCE).unwrap());
    assert_eq!(source, EXPECTED_TYPST);
}

#[test]
fn reference_document_pdf_bytes_are_unchanged() {
    let pdf = markdown_to_pdf(REFERENCE, None).unwrap();
    assert_eq!(
        (pdf.len(), fnv1a(&pdf)),
        (EXPECTED_PDF_LEN, EXPECTED_PDF_FNV),
        "o PDF de referência mudou (tamanho, fnv1a = {:#018x})",
        fnv1a(&pdf)
    );
}

/// Troca o valor de `attr="..."` por um marcador fixo.
fn mask_attr(xml: &str, attr: &str) -> String {
    let needle = format!("{attr}=\"");
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(pos) = rest.find(&needle) {
        let after = &rest[pos + needle.len()..];
        let Some(end) = after.find('"') else { break };
        out.push_str(&rest[..pos]);
        out.push_str(&needle);
        out.push_str("#\"");
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Ids de contadores globais do `docx-rs`: dependem de quantos documentos o processo já gerou.
fn normalize_docx_xml(xml: &str) -> String {
    let mut xml = mask_attr(xml, "w14:paraId");
    xml = mask_attr(&xml, "r:id");
    mask_attr(&xml, "w:id")
}

#[test]
fn reference_document_docx_xml_is_unchanged() {
    let bytes = markdown_to_docx(REFERENCE).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    for (entry, expected) in [
        (
            "word/document.xml",
            include_str!("fixtures/referencia.docx.document.xml"),
        ),
        (
            "word/footnotes.xml",
            include_str!("fixtures/referencia.docx.footnotes.xml"),
        ),
        (
            "word/numbering.xml",
            include_str!("fixtures/referencia.docx.numbering.xml"),
        ),
        (
            "word/footer1.xml",
            include_str!("fixtures/referencia.docx.footer.xml"),
        ),
    ] {
        let mut xml = String::new();
        archive
            .by_name(entry)
            .unwrap()
            .read_to_string(&mut xml)
            .unwrap();
        assert_eq!(
            normalize_docx_xml(&xml),
            normalize_docx_xml(expected),
            "{entry} mudou"
        );
    }
}

#[test]
fn the_normalizer_only_masks_ids() {
    assert_eq!(
        normalize_docx_xml(
            r#"<w:p w14:paraId="0000002a"><w:hyperlink r:id="rIdHyperlink9">x</w:hyperlink><w:footnoteReference w:id="3"/>"#
        ),
        r##"<w:p w14:paraId="#"><w:hyperlink r:id="#">x</w:hyperlink><w:footnoteReference w:id="#"/>"##
    );
}

/// O Markdown só é lido em `markdown.rs`: nenhum outro módulo usa o `comrak` (antes da T27,
/// `typst_emit/rich.rs` lia o mesmo Markdown uma segunda vez).
#[test]
fn only_markdown_rs_parses_markdown() {
    fn walk(dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push((
                    path.display().to_string(),
                    std::fs::read_to_string(&path).unwrap(),
                ));
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    assert!(files.len() > 5, "não achou os fontes em {}", src.display());
    for (path, code) in &files {
        let uses_comrak = code.contains("comrak::") || code.contains("parse_document");
        if path.ends_with("markdown.rs") {
            assert_eq!(code.matches("parse_document(").count(), 1, "{path}");
        } else {
            assert!(!uses_comrak, "{path} não deveria ler Markdown com o comrak");
        }
    }
    assert!(!src.join("typst_emit/rich.rs").exists());
}
