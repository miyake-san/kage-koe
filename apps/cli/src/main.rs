//! `kage`: CLI composta do Anel Externo (ADR-0004).
//!
//! Compõe os módulos `kage-mod-*`. Neste lote só existe `kage convert`; `summarize`, `schedule`,
//! `run-scheduled-exports` e os demais entram nos próximos. O Core (`kage-core`) é outro binário.

mod convert;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// CLI do kage-koe (影声): conversão de documentos e automações do Anel Externo.
#[derive(Debug, Parser)]
#[command(name = "kage", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Converte um Markdown (ou um `transcript.json`) em PDF, DOCX, HTML, TXT, SRT ou VTT.
    ///
    /// Roda 100% local, em Rust puro: sem Pandoc, LaTeX, LibreOffice nem Chromium.
    Convert(convert::ConvertArgs),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Convert(args) => convert::run(&args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("kage: erro: {error}");
            ExitCode::FAILURE
        }
    }
}
