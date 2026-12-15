//! `kage`: CLI composta do Anel Externo (ADR-0004).
//!
//! Compõe os módulos `kage-mod-*`. Neste lote só existe `kage convert`; `summarize`, `schedule`,
//! `run-scheduled-exports` e os demais entram nos próximos. O Core (`kage-core`) é outro binário.
//!
//! O subcomando oculto `__pdf-worker` é o worker do motor PDF (T21): o `kage convert --to pdf`
//! reexecuta o próprio `kage` com ele, então não depende de um segundo binário ao lado.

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

    /// Worker do motor PDF (uso interno): o `kage convert` reexecuta o próprio binário com este
    /// subcomando, para compilar o PDF num processo com timeout e limite de memória.
    #[command(name = convert::PDF_WORKER_SUBCOMMAND, hide = true)]
    PdfWorker,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Convert(args) => convert::run(&args),
        Command::PdfWorker => return kage_mod_converter::pdf::worker::main_stdio(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("kage: erro: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn pdf_worker_subcommand_exists_and_is_hidden() {
        let cli = Cli::command();
        let worker = cli
            .find_subcommand(convert::PDF_WORKER_SUBCOMMAND)
            .expect("subcomando do worker do PDF");
        assert!(worker.is_hide_set(), "o worker não deve aparecer na ajuda");
        Cli::command().debug_assert();
    }
}
