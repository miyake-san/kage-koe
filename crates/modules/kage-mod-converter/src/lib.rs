//! Conversor universal embutido em Rust puro: Markdown -> PDF/DOCX/HTML/TXT e transcrição ->
//! SRT/VTT.
//!
//! Zero dependência de Pandoc, LaTeX, LibreOffice ou Chromium. O Markdown é lido uma única vez
//! ([`markdown::parse`]) num [`ir::DocumentIr`] estruturado (RFC 04 §3.3.1), e todos os emissores
//! o consomem: PDF (motor Typst da T04, via [`typst_emit`]), DOCX ([`docx`]) e HTML/TXT
//! ([`render`]). Os limites contra entrada hostil ficam em [`ir::MAX_DEPTH`] e [`emit`].
//!
//! O PDF pode ser compilado no próprio processo ou num worker encerrável, com timeout e limite de
//! memória ([`pdf::PdfEngine`], [`ConfiguredDocumentConverter`]; T21).

pub mod docx;
pub mod emit;
pub mod ir;
pub mod markdown;
pub mod pdf;
pub mod render;
pub mod subtitles;
pub mod transcript;
pub mod typst_emit;

use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConvertError {
    #[error("erro de parser: {0}")]
    Parse(String),
    #[error("erro de renderização no formato destino: {0}")]
    Render(String),
    #[error("erro de I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("formato ainda não suportado: {0:?}")]
    NotSupported(TargetFormat),
    #[error("dados de chegada ausentes (ex.: `transcript_json` para SRT/VTT): {0}")]
    MissingInput(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetFormat {
    PdfTypst,
    Docx,
    HtmlStandalone,
    PlainText,
    Srt,
    Vtt,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvertRequest {
    /// Markdown de origem (HTML/TXT e base do PDF/DOCX).
    #[serde(default)]
    pub markdown_input: String,
    /// JSON cru do `transcript.json` (para SRT/VTT).
    #[serde(default)]
    pub transcript_json: Option<String>,
    pub target: TargetFormat,
    #[serde(default)]
    pub template_name: Option<String>,
    pub output_path: PathBuf,
}

pub trait DocumentConverter: Send + Sync {
    fn convert(&self, request: &ConvertRequest) -> Result<PathBuf, ConvertError>;
}

/// Implementação de referência: PDF (Typst), DOCX, HTML, TXT, SRT e VTT, com o PDF compilado
/// **no próprio processo** ([`pdf::PdfEngine::InProcess`]: sem timeout nem limite de memória).
///
/// Serve para testes, benchmarks e documentos gerados pelo próprio app. Para Markdown de
/// terceiros, use [`RustDocumentConverter::with_pdf_engine`] com [`pdf::PdfEngine::Isolated`]
/// (é o que o `kage convert` faz).
///
/// `template_name` só vale para PDF (hoje, `executive-clean`); os demais formatos o ignoram.
#[derive(Default)]
pub struct RustDocumentConverter;

impl RustDocumentConverter {
    /// O mesmo conversor, com o PDF compilado no motor escolhido.
    #[must_use]
    pub fn with_pdf_engine(self, pdf_engine: pdf::PdfEngine) -> ConfiguredDocumentConverter {
        ConfiguredDocumentConverter { pdf_engine }
    }
}

impl DocumentConverter for RustDocumentConverter {
    fn convert(&self, request: &ConvertRequest) -> Result<PathBuf, ConvertError> {
        convert_with(request, &pdf::PdfEngine::InProcess)
    }
}

/// [`RustDocumentConverter`] com o motor PDF configurado (por exemplo um worker isolado, com
/// timeout e limite de memória). Os demais formatos não mudam.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfiguredDocumentConverter {
    pdf_engine: pdf::PdfEngine,
}

impl ConfiguredDocumentConverter {
    /// Motor usado pelo braço `PdfTypst`.
    #[must_use]
    pub fn pdf_engine(&self) -> &pdf::PdfEngine {
        &self.pdf_engine
    }
}

impl DocumentConverter for ConfiguredDocumentConverter {
    fn convert(&self, request: &ConvertRequest) -> Result<PathBuf, ConvertError> {
        convert_with(request, &self.pdf_engine)
    }
}

fn convert_with(
    request: &ConvertRequest,
    pdf_engine: &pdf::PdfEngine,
) -> Result<PathBuf, ConvertError> {
    let content: Vec<u8> = match request.target {
        TargetFormat::PdfTypst => typst_emit::markdown_to_pdf_with(
            &request.markdown_input,
            request.template_name.as_deref(),
            pdf_engine,
        )?,
        TargetFormat::Docx => docx::markdown_to_docx(&request.markdown_input)?,
        TargetFormat::HtmlStandalone => {
            let ir = markdown::parse(&request.markdown_input)?;
            render::render_html(&ir).into_bytes()
        }
        TargetFormat::PlainText => {
            let ir = markdown::parse(&request.markdown_input)?;
            render::render_text(&ir).into_bytes()
        }
        TargetFormat::Srt | TargetFormat::Vtt => {
            let json = request
                .transcript_json
                .as_deref()
                .ok_or_else(|| ConvertError::MissingInput("transcript_json".into()))?;
            match request.target {
                TargetFormat::Srt => subtitles::srt(json)?,
                _ => subtitles::vtt(json)?,
            }
            .into_bytes()
        }
    };

    let mut file = std::fs::File::create(&request.output_path)?;
    file.write_all(&content)?;
    Ok(request.output_path.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converter() -> RustDocumentConverter {
        RustDocumentConverter
    }

    #[test]
    fn html_escapes_raw_html_and_script() {
        let tmp = tempfile::tempdir().unwrap();
        let req = ConvertRequest {
            markdown_input: "# Título\n\n<script>alert('x')</script>\n\n<em>cru</em>".into(),
            transcript_json: None,
            target: TargetFormat::HtmlStandalone,
            template_name: None,
            output_path: tmp.path().join("out.html"),
        };
        let out_path = converter().convert(&req).unwrap();
        let html = std::fs::read_to_string(out_path).unwrap();
        // Nenhum script/HTML cru executável sem escape.
        assert!(!html.contains("<script>"));
        assert!(!html.contains("<em>cru</em>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains("&lt;em&gt;"));
        assert!(html.contains("<h1>Título</h1>"));
    }

    #[test]
    fn plain_text_is_readable() {
        let tmp = tempfile::tempdir().unwrap();
        let md = "## Seção\n\n- item um\n- item dois\n\n| A | B |\n|---|---|\n| 1 | 2 |";
        let req = ConvertRequest {
            markdown_input: md.into(),
            transcript_json: None,
            target: TargetFormat::PlainText,
            template_name: None,
            output_path: tmp.path().join("out.txt"),
        };
        let p = converter().convert(&req).unwrap();
        let txt = std::fs::read_to_string(p).unwrap();
        assert!(txt.contains("## Seção"));
        assert!(txt.contains("- item um"));
        assert!(txt.contains("| A | B |"));
    }

    /// Antes da T13 PDF/DOCX devolviam `NotSupported`; agora geram o arquivo.
    #[test]
    fn pdf_and_docx_are_supported() {
        let tmp = tempfile::tempdir().unwrap();
        for (t, magic) in [
            (TargetFormat::PdfTypst, &b"%PDF-"[..]),
            (TargetFormat::Docx, &b"PK\x03\x04"[..]),
        ] {
            let req = ConvertRequest {
                markdown_input: "# x\n\ntexto".into(),
                transcript_json: None,
                target: t,
                template_name: None,
                output_path: tmp.path().join(format!("out.{t:?}")),
            };
            let path = converter()
                .convert(&req)
                .unwrap_or_else(|e| panic!("{t:?} deveria converter: {e}"));
            let bytes = std::fs::read(path).unwrap();
            assert!(bytes.starts_with(magic), "{t:?}: cabeçalho inesperado");
        }
    }

    #[test]
    fn srt_and_vtt_from_transcript_json() {
        let tmp = tempfile::tempdir().unwrap();
        let json = r#"{"schema_version":1,"segments":[
            {"start_ms":0,"end_ms":1000,"channel":"LocalMic","text":"ola"},
            {"start_ms":1000,"end_ms":2000,"channel":"SystemAudio","text":"oi"}]}"#;
        for (t, expect) in [
            (TargetFormat::Srt, "00:00:00,000"),
            (TargetFormat::Vtt, "00:00:00.000"),
        ] {
            let req = ConvertRequest {
                markdown_input: String::new(),
                transcript_json: Some(json.into()),
                target: t,
                template_name: None,
                output_path: tmp.path().join(format!("out.{t:?}")),
            };
            let p = converter().convert(&req).unwrap();
            let s = std::fs::read_to_string(p).unwrap();
            assert!(s.contains(expect));
        }
    }
}
