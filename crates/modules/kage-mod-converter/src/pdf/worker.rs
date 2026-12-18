//! Lado do worker: lê pedidos de compilação do `stdin` e devolve o PDF (ou o erro) no `stdout`.
//!
//! [`serve`] é a função de biblioteca; [`main_stdio`] é o `main` pronto que o binário
//! `kage-pdf-worker` e o subcomando oculto `kage __pdf-worker` chamam. Quem sobe o processo,
//! aplica os limites e o mata quando estoura é [`super::isolated`].
//!
//! Depois de cada compilação o worker chama `typst::comemo::evict(0)`, então reaproveitar o
//! processo para vários documentos não acumula cache. O chamador padrão
//! ([`super::render_pdf_isolated`]) usa um processo por documento mesmo assim (ver o módulo
//! [`super::isolated`]).

use std::io::{self, Read, Write};
use std::panic::{self, AssertUnwindSafe};
use std::process::ExitCode;

use super::protocol::{
    encode_error, read_frame, write_frame, FrameType, ProtocolError, RenderRequest, WorkerErrorKind,
};
use super::{render_pdf_with_files, PdfError};

/// Código de saída quando o processo pai some (o worker não fica órfão compilando).
pub const EXIT_PARENT_GONE: u8 = 3;

/// Intervalo com que o worker confere se o processo pai ainda existe.
#[cfg(unix)]
const PARENT_POLL: std::time::Duration = std::time::Duration::from_millis(200);

/// Atende pedidos até o fim do `input`. Devolve quantos pedidos foram compilados.
///
/// - Cada pedido [`FrameType::Render`] recebe exatamente uma resposta: [`FrameType::Pdf`] ou
///   [`FrameType::Error`].
/// - Um pânico do Typst vira [`WorkerErrorKind::Panic`] e o worker encerra depois de responder
///   (o estado global do Typst pode ter ficado inconsistente).
/// - Um pedido malformado recebe [`WorkerErrorKind::BadRequest`] e encerra com erro.
///
/// # Erros
/// [`ProtocolError`] para quadro inválido, truncado ou falha de I/O.
pub fn serve<R: Read, W: Write>(mut input: R, mut output: W) -> Result<u64, ProtocolError> {
    let mut served = 0_u64;
    loop {
        let Some(frame) = read_frame(&mut input)? else {
            return Ok(served);
        };
        if frame.frame_type != FrameType::Render {
            let message = format!("quadro inesperado: {:?}", frame.frame_type);
            reply_error(&mut output, WorkerErrorKind::BadRequest, &message)?;
            return Err(ProtocolError::Malformed(message));
        }
        let request = match RenderRequest::decode(&frame.payload) {
            Ok(request) => request,
            Err(error) => {
                reply_error(&mut output, WorkerErrorKind::BadRequest, &error.to_string())?;
                return Err(error);
            }
        };
        drop(frame);

        let RenderRequest {
            source,
            inputs,
            files,
        } = request;
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            render_pdf_with_files(&source, inputs, files)
        }));
        // Processo reaproveitado não acumula o cache de memoização do Typst.
        typst::comemo::evict(0);
        served += 1;

        match outcome {
            Ok(Ok(pdf)) => write_frame(&mut output, FrameType::Pdf, &pdf)?,
            Ok(Err(error)) => {
                let (kind, message) = error_parts(error);
                reply_error(&mut output, kind, &message)?;
            }
            Err(payload) => {
                reply_error(
                    &mut output,
                    WorkerErrorKind::Panic,
                    &panic_message(&*payload),
                )?;
                return Ok(served);
            }
        }
    }
}

/// `main` do worker: [`serve`] sobre `stdin`/`stdout`, com vigia do processo pai.
///
/// Códigos de saída: 0 = fim limpo (`stdin` fechado ou pânico já respondido); 1 = erro de
/// protocolo ou de I/O; [`EXIT_PARENT_GONE`] = o pai morreu no meio de uma compilação.
pub fn main_stdio() -> ExitCode {
    #[cfg(unix)]
    {
        // O vigia compara o pai de agora com o do início. Se o pai já tinha morrido quando o
        // worker subiu, o "pai do início" já é o `init` e o vigia nunca dispararia.
        if parent_already_gone(std::os::unix::process::parent_id()) {
            eprintln!("kage-pdf-worker: o processo pai já terminou; encerrando");
            return ExitCode::from(EXIT_PARENT_GONE);
        }
        spawn_parent_watchdog();
    }

    let stdin = io::stdin().lock();
    let stdout = io::BufWriter::new(io::stdout().lock());
    match serve(stdin, stdout) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("kage-pdf-worker: erro de protocolo: {error}");
            ExitCode::from(1)
        }
    }
}

/// Órfão logo ao subir: reparentado ao `init`/`launchd` (pid 1). No Linux, um *subreaper* pode
/// adotar o órfão com outro pid; esse caso é coberto pelo `PR_SET_PDEATHSIG` + conferência do
/// `getppid()` que o supervisor aplica antes do `exec` (ver `isolated`).
#[cfg(unix)]
fn parent_already_gone(parent_pid: u32) -> bool {
    parent_pid == 1
}

/// Encerra o worker se o processo pai morrer (por exemplo `SIGKILL` no `kage`): sem isso, um
/// documento que trava continuaria rodando órfão. O `stdin` fechado só seria notado entre dois
/// pedidos, e uma compilação travada nunca chega lá.
#[cfg(unix)]
fn spawn_parent_watchdog() {
    let parent = std::os::unix::process::parent_id();
    let spawned = std::thread::Builder::new()
        .name("kage-pdf-vigia-do-pai".into())
        .spawn(move || loop {
            std::thread::sleep(PARENT_POLL);
            if std::os::unix::process::parent_id() != parent {
                eprintln!("kage-pdf-worker: o processo pai terminou; encerrando");
                std::process::exit(i32::from(EXIT_PARENT_GONE));
            }
        });
    if let Err(error) = spawned {
        eprintln!("kage-pdf-worker: sem vigia do processo pai: {error}");
    }
}

fn reply_error<W: Write>(
    output: &mut W,
    kind: WorkerErrorKind,
    message: &str,
) -> Result<(), ProtocolError> {
    write_frame(output, FrameType::Error, &encode_error(kind, message))
}

/// Classe + mensagem crua (sem o prefixo do `Display`, que o chamador recompõe).
fn error_parts(error: PdfError) -> (WorkerErrorKind, String) {
    match error {
        PdfError::InvalidInput(message) => (WorkerErrorKind::InvalidInput, message),
        PdfError::Compile(message) => (WorkerErrorKind::Compile, message),
        PdfError::Export(message) => (WorkerErrorKind::Export, message),
        // O motor em processo não produz as variantes do supervisor; se um dia produzir, chega
        // ao chamador como falha do worker, com a mensagem inteira.
        other => (WorkerErrorKind::Panic, other.to_string()),
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "pânico sem mensagem".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::super::protocol::decode_error;
    use super::super::{compose, render_pdf, EXECUTIVE_CLEAN_TEMPLATE};
    use super::*;

    fn render_frame(request: &RenderRequest) -> Vec<u8> {
        let mut wire = Vec::new();
        write_frame(&mut wire, FrameType::Render, &request.encode().unwrap()).unwrap();
        wire
    }

    fn replies(output: &[u8]) -> Vec<(FrameType, Vec<u8>)> {
        let mut reader = output;
        let mut out = Vec::new();
        while let Some(frame) = read_frame(&mut reader).unwrap() {
            out.push((frame.frame_type, frame.payload));
        }
        out
    }

    #[test]
    fn serves_several_requests_in_one_process_with_the_same_bytes_as_in_process() {
        let source = compose(EXECUTIVE_CLEAN_TEMPLATE, "= Ata\n\nTexto do corpo.");
        let request = RenderRequest {
            source: source.clone(),
            inputs: vec![("date".into(), "2026-12-15".into())],
            files: Vec::new(),
        };
        let broken = RenderRequest {
            source: "#read(\"/etc/passwd\")".into(),
            ..RenderRequest::default()
        };
        let mut wire = render_frame(&request);
        wire.extend(render_frame(&broken));
        wire.extend(render_frame(&request));

        let mut output = Vec::new();
        assert_eq!(serve(wire.as_slice(), &mut output).unwrap(), 3);

        let expected = render_pdf(&source, [("date", "2026-12-15")]).unwrap();
        let replies = replies(&output);
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0], (FrameType::Pdf, expected.clone()));
        assert_eq!(replies[0].1, replies[2].1, "evict não muda o resultado");
        assert_eq!(replies[1].0, FrameType::Error);
        let (kind, message) = decode_error(&replies[1].1).unwrap();
        assert_eq!(kind, WorkerErrorKind::Compile);
        assert!(message.contains("fora do sandbox"), "{message}");
    }

    #[test]
    fn invalid_virtual_path_comes_back_as_invalid_input() {
        let request = RenderRequest {
            source: "x".into(),
            inputs: Vec::new(),
            files: vec![("../fora.txt".into(), vec![1])],
        };
        let mut output = Vec::new();
        serve(render_frame(&request).as_slice(), &mut output).unwrap();
        let replies = replies(&output);
        let (kind, _) = decode_error(&replies[0].1).unwrap();
        assert_eq!(kind, WorkerErrorKind::InvalidInput);
    }

    #[test]
    fn malformed_request_gets_an_answer_and_ends_the_session() {
        let mut wire = Vec::new();
        write_frame(&mut wire, FrameType::Render, &[99]).unwrap();
        let mut output = Vec::new();
        assert!(serve(wire.as_slice(), &mut output).is_err());
        let replies = replies(&output);
        let (kind, _) = decode_error(&replies[0].1).unwrap();
        assert_eq!(kind, WorkerErrorKind::BadRequest);

        let mut wrong_type = Vec::new();
        write_frame(&mut wrong_type, FrameType::Pdf, b"%PDF-").unwrap();
        let mut output = Vec::new();
        assert!(serve(wrong_type.as_slice(), &mut output).is_err());
        assert_eq!(replies_kind(&output), WorkerErrorKind::BadRequest);
    }

    fn replies_kind(output: &[u8]) -> WorkerErrorKind {
        decode_error(&replies(output)[0].1).unwrap().0
    }

    #[test]
    fn empty_input_is_a_clean_end() {
        let mut output = Vec::new();
        assert_eq!(serve(&[][..], &mut output).unwrap(), 0);
        assert!(output.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn worker_born_orphan_is_detected() {
        assert!(parent_already_gone(1));
        assert!(!parent_already_gone(std::os::unix::process::parent_id()));
    }

    #[test]
    fn panic_payloads_become_readable_messages() {
        let text: Box<dyn std::any::Any + Send> = Box::new("estático");
        assert_eq!(panic_message(&*text), "estático");
        let owned: Box<dyn std::any::Any + Send> = Box::new(String::from("dinâmico"));
        assert_eq!(panic_message(&*owned), "dinâmico");
        let other: Box<dyn std::any::Any + Send> = Box::new(42_u8);
        assert_eq!(panic_message(&*other), "pânico sem mensagem");
    }
}
