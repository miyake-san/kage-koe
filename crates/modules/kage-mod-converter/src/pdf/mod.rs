//! Motor PDF isolado do conversor (T04): Typst embutido, em memória, sem rede nem disco.
//!
//! Ponto de entrada: [`render_pdf`]. O `World` ([`KageTypstWorld`]) só enxerga o documento e os
//! arquivos passados explicitamente, as fontes ficam embutidas no binário e a data vem dos inputs,
//! então a mesma entrada gera sempre os mesmos bytes. Falhas de compilação viram [`PdfError`] e
//! não afetam captura nem transcrição (AGENTS.md §2).
//!
//! # Limites conhecidos (o chamador precisa tratá-los; ver RFC 07, risco #7)
//!
//! - O Typst não impõe limite de tempo nem de memória: um documento hostil pode travar ou esgotar
//!   a RAM. Rode `render_pdf` num worker/sidecar encerrável, com timeout.
//! - `plugin(bytes(...))` executa WASM vindo do próprio documento (sem I/O, mas sem limite de
//!   combustível). O emissor `DocumentIr` -> Typst da onda 2 não pode gerar código a partir de
//!   conteúdo de usuário, só texto escapado.
//! - O interner de `FileId` do Typst é global e tem teto de 65.535 caminhos únicos por processo;
//!   esgotá-lo causa pânico até reiniciar o processo.
//! - O cache do `comemo` cresce a cada compilação; processos longos devem chamar
//!   `typst::comemo::evict`.
//!
//! Fora do escopo desta parte: converter `DocumentIr` -> markup Typst (com `escape_typst_text`) e
//! DOCX. [`compose`] só anexa um corpo já em Typst ao tema.

mod fonts;
mod world;

use thiserror::Error;
use typst::diag::SourceDiagnostic;
use typst::foundations::Smart;
use typst_pdf::{PdfOptions, Timestamp};

pub use world::{KageTypstWorld, DATE_INPUT, MAIN_PATH};

/// Tema `executive-clean` completo (RFC 04 §3.5.2-B), embutido no binário.
pub const EXECUTIVE_CLEAN_TEMPLATE: &str = include_str!("templates/executive-clean.typ");

/// Marcador onde o corpo convertido é injetado no tema (RFC 04 §3.3.2).
pub const BODY_MARKER: &str = "// @kage-body";

/// Erros do motor PDF.
#[derive(Debug, Error)]
pub enum PdfError {
    /// Entrada recusada antes de compilar (caminho virtual inválido, nome reservado).
    #[error("entrada inválida para o motor PDF: {0}")]
    InvalidInput(String),
    /// O Typst recusou o documento (sintaxe, arquivo fora do sandbox, pacote, fonte de dados…).
    #[error("falha ao compilar o documento Typst:\n{0}")]
    Compile(String),
    /// O documento compilou, mas a exportação para PDF falhou.
    #[error("falha ao exportar o PDF: {0}")]
    Export(String),
}

/// Compila `source` (markup Typst) em PDF, sem arquivos extras.
///
/// `inputs` vira `sys.inputs`. A chave `date` (`AAAA-MM-DD`) também define `datetime.today()` e a
/// data de criação do PDF; sem ela, o PDF não leva data. Resultado: bytes que começam com `%PDF-`,
/// idênticos para a mesma entrada.
///
/// # Erros
/// [`PdfError::Compile`] com os diagnósticos do Typst (por exemplo `#read("/etc/passwd")` ou
/// `#import "@preview/..."`, ambos recusados pelo sandbox).
pub fn render_pdf<I, K, V>(source: &str, inputs: I) -> Result<Vec<u8>, PdfError>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
{
    render_pdf_with_files(source, inputs, std::iter::empty::<(&str, Vec<u8>)>())
}

/// Como [`render_pdf`], mas libera ao documento exatamente os `files` informados
/// (`(caminho virtual, conteúdo)`), para `#read`, `#include` e `#image`.
pub fn render_pdf_with_files<I, K, V, F, P>(
    source: &str,
    inputs: I,
    files: F,
) -> Result<Vec<u8>, PdfError>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
    F: IntoIterator<Item = (P, Vec<u8>)>,
    P: AsRef<str>,
{
    let world = KageTypstWorld::new(source, inputs, files)?;
    render_with_world(&world)
}

/// Compila e exporta um `World` já montado.
pub fn render_with_world(world: &KageTypstWorld) -> Result<Vec<u8>, PdfError> {
    // O tipo do documento (`PagedDocument`) é inferido de `typst_pdf::pdf` logo abaixo.
    let document = typst::compile(world)
        .output
        .map_err(|diagnostics| PdfError::Compile(format_diagnostics(&diagnostics)))?;

    let options = PdfOptions {
        creator: Smart::Custom(Some("KageKoe".to_owned())),
        // Sem relógio: a data de criação vem do input `date`, ou não existe.
        timestamp: world
            .document_date()
            .and_then(|date| date.to_midnight_utc())
            .map(Timestamp::new_utc),
        ..PdfOptions::default()
    };

    typst_pdf::pdf(&document, &options)
        .map_err(|diagnostics| PdfError::Export(format_diagnostics(&diagnostics)))
}

/// Junta o corpo (já em markup Typst) ao tema: o corpo entra no lugar do marcador `// @kage-body`
/// (linha inteira) ou, se o tema não tiver marcador, ao final.
#[must_use]
pub fn compose(theme: &str, body: &str) -> String {
    match theme.find(BODY_MARKER) {
        Some(start) => {
            let line_end = theme[start..]
                .find('\n')
                .map_or(theme.len(), |offset| start + offset);
            format!("{}{}{}", &theme[..start], body, &theme[line_end..])
        }
        None => format!("{theme}\n{body}"),
    }
}

fn format_diagnostics(diagnostics: &[SourceDiagnostic]) -> String {
    diagnostics
        .iter()
        .map(|d| {
            let mut line = format!("- {}", d.message);
            for hint in &d.hints {
                line.push_str(&format!("\n  dica: {}", hint.v));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_replaces_marker_line_and_keeps_the_rest() {
        let theme = "antes\n// @kage-body — nota\ndepois";
        assert_eq!(compose(theme, "CORPO"), "antes\nCORPO\ndepois");
    }

    #[test]
    fn compose_appends_when_theme_has_no_marker() {
        assert_eq!(compose("tema", "corpo"), "tema\ncorpo");
    }

    #[test]
    fn embedded_theme_has_the_body_marker() {
        assert!(EXECUTIVE_CLEAN_TEMPLATE.contains(BODY_MARKER));
    }
}
