//! Binário `kage-pdf-worker`: compila pedidos Typst lidos do `stdin` e devolve o PDF no `stdout`.
//!
//! Quem chama é o supervisor (`kage_mod_converter::pdf::render_pdf_isolated`), não uma pessoa.
//! O `kage` não depende deste binário: ele reexecuta a si mesmo com `kage __pdf-worker`, que
//! chama a mesma função.

use std::process::ExitCode;

fn main() -> ExitCode {
    kage_mod_converter::pdf::worker::main_stdio()
}
