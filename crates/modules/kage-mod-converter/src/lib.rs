//! Conversor universal embutido em Rust puro: Markdown -> PDF (Typst), DOCX (`docx-rs`), HTML, TXT, SRT, VTT.
//!
//! Zero dependência de Pandoc, LaTeX, LibreOffice ou Chromium.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConvertError {
    #[error("erro de parser Markdown: {0}")]
    Parse(String),
    #[error("erro de renderização no formato destino: {0}")]
    Render(String),
    #[error("erro de I/O: {0}")]
    Io(#[from] std::io::Error),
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
    pub markdown_input: String,
    pub target: TargetFormat,
    pub template_name: Option<String>,
    pub output_path: PathBuf,
}

pub trait DocumentConverter: Send + Sync {
    fn convert(&self, request: &ConvertRequest) -> Result<PathBuf, ConvertError>;
}
