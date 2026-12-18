//! `kage`: CLI composta do Anel Externo (ADR-0004).
//!
//! Compõe os módulos `kage-mod-*`. Neste lote só existe `kage convert`; `summarize`, `schedule`,
//! `run-scheduled-exports` e os demais entram nos próximos. O Core (`kage-core`) é outro binário.
//!
//! O subcomando oculto `__pdf-worker` é o worker do motor PDF (T21): o `kage convert --to pdf`
//! reexecuta o próprio `kage` com ele, então não depende de um segundo binário ao lado.

mod convert;

use std::process::ExitCode;

use clap::{ArgAction, Parser, Subcommand};
use kage_core_cli::logging::{self, CommandLog, LogOptions};

/// CLI do kage-koe (影声): conversão de documentos e automações do Anel Externo.
#[derive(Debug, Parser)]
#[command(name = "kage", version, about, long_about = None)]
struct Cli {
    /// Mostra o log no stderr (`-v` info, `-vv` debug, `-vvv` trace). O arquivo JSON em
    /// `logs_dir` (o do `kage-core status`) é sempre gravado; `RUST_LOG` também liga o stderr.
    #[arg(short, long, global = true, action = ArgAction::Count)]
    verbose: u8,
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
    let (command, result) = match cli.command {
        Command::Convert(args) => {
            // O worker do PDF (abaixo) não abre log: fala o protocolo pelo stdin/stdout e roda com
            // limite de memória; quem registra a conversão é o processo pai.
            logging::init(&log_options(cli.verbose));
            let command = CommandLog::start("convert");
            (command, convert::run(&args))
        }
        Command::PdfWorker => return kage_mod_converter::pdf::worker::main_stdio(),
    };
    match result {
        Ok(()) => {
            command.finish(None);
            ExitCode::SUCCESS
        }
        Err(error) => {
            command.finish(Some(&error));
            eprintln!("kage: erro: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Log em `AppRuntimeDirs.logs_dir`, resolvido como no `kage-core` (`kage.<data>.jsonl`).
fn log_options(verbosity: u8) -> LogOptions {
    LogOptions::new(
        "kage",
        logging::logs_dir_for(&logging::workspace_paths_from_env()),
    )
    .verbosity(verbosity)
    .rust_log(logging::rust_log_from_env())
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

    #[test]
    fn verbose_flag_counts_and_is_global() {
        let cli = Cli::try_parse_from(["kage", "convert", "a.md", "--to", "html"]).unwrap();
        assert_eq!(cli.verbose, 0);
        let cli = Cli::try_parse_from(["kage", "-vv", "convert", "a.md", "--to", "html"]).unwrap();
        assert_eq!(cli.verbose, 2);
        let cli = Cli::try_parse_from(["kage", "convert", "a.md", "--to", "html", "-v"]).unwrap();
        assert_eq!(cli.verbose, 1);
    }

    #[test]
    fn logs_go_to_the_same_logs_dir_as_kage_core() {
        let options = log_options(3);
        assert_eq!(options.app, "kage");
        assert_eq!(options.verbosity, 3);
        assert_eq!(
            options.logs_dir,
            logging::logs_dir_for(&logging::workspace_paths_from_env())
        );
    }
}
