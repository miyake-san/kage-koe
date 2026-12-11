//! Conversor universal embutido em Rust puro: Markdown -> HTML/TXT e transcrição -> SRT/VTT.
//!
//! Zero dependência de Pandoc, LaTeX, LibreOffice ou Chromium. PDF/Typst e DOCX ficam para a
//! parte 2 (T04); aqui devolvem um erro tipado "ainda não suportado". O IR próprio (`DocumentIr`)
//! desacopla o parser (comrak) dos renderizadores e será reutilizado pelo emitter Typst (T04).

pub mod ir;
pub mod markdown;
pub mod pdf;
pub mod render;
pub mod subtitles;
pub mod transcript;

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
    #[error("formato ainda não suportado nesta parte 1: {0:?}")]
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

/// Implementação de referência: HTML, TXT, SRT e VTT; PDF/DOCX -> `NotSupported`.
#[derive(Default)]
pub struct RustDocumentConverter;

impl DocumentConverter for RustDocumentConverter {
    fn convert(&self, request: &ConvertRequest) -> Result<PathBuf, ConvertError> {
        let content = match request.target {
            TargetFormat::PdfTypst | TargetFormat::Docx => {
                return Err(ConvertError::NotSupported(request.target))
            }
            TargetFormat::HtmlStandalone => {
                let ir = markdown::parse(&request.markdown_input)?;
                render::render_html(&ir)
            }
            TargetFormat::PlainText => {
                let ir = markdown::parse(&request.markdown_input)?;
                render::render_text(&ir)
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
            }
        };

        let mut file = std::fs::File::create(&request.output_path)?;
        file.write_all(content.as_bytes())?;
        Ok(request.output_path.clone())
    }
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

    #[test]
    fn pdf_and_docx_report_not_supported() {
        let tmp = tempfile::tempdir().unwrap();
        for t in [TargetFormat::PdfTypst, TargetFormat::Docx] {
            let req = ConvertRequest {
                markdown_input: "# x".into(),
                transcript_json: None,
                target: t,
                template_name: None,
                output_path: tmp.path().join("out"),
            };
            match converter().convert(&req) {
                Err(ConvertError::NotSupported(_)) => {}
                other => panic!("esperado NotSupported para {t:?}, obtido {other:?}"),
            }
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
