//! `kage convert <entrada.md|transcript.json> --to <pdf|docx|html|txt|srt|vtt>`.
//!
//! Só lê o arquivo de entrada e grava o de saída: não abre o banco de sessões nem usa rede. A
//! conversão em si é do `kage-mod-converter`; aqui ficam a escolha dos caminhos, as validações
//! e as mensagens de erro.
//!
//! O PDF é compilado num worker isolado (T21): o `kage` reexecuta o próprio binário com o
//! subcomando oculto [`PDF_WORKER_SUBCOMMAND`], com timeout de 30 s e limite de 1 GiB (padrões
//! de `PdfWorkerConfig`). Um documento que trava ou esgota a memória vira erro, não trava o
//! `kage`.

use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use kage_mod_converter::pdf::{PdfEngine, PdfWorkerConfig};
use kage_mod_converter::{
    ConvertError, ConvertRequest, DocumentConverter, RustDocumentConverter, TargetFormat,
};
use thiserror::Error;

/// Subcomando oculto do `kage` que roda o worker do PDF.
pub const PDF_WORKER_SUBCOMMAND: &str = "__pdf-worker";

/// Formato de saída (`--to`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Pdf,
    Docx,
    Html,
    Txt,
    Srt,
    Vtt,
}

impl Format {
    /// Extensão do arquivo de saída.
    fn extension(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Html => "html",
            Self::Txt => "txt",
            Self::Srt => "srt",
            Self::Vtt => "vtt",
        }
    }

    fn target(self) -> TargetFormat {
        match self {
            Self::Pdf => TargetFormat::PdfTypst,
            Self::Docx => TargetFormat::Docx,
            Self::Html => TargetFormat::HtmlStandalone,
            Self::Txt => TargetFormat::PlainText,
            Self::Srt => TargetFormat::Srt,
            Self::Vtt => TargetFormat::Vtt,
        }
    }

    fn is_subtitle(self) -> bool {
        matches!(self, Self::Srt | Self::Vtt)
    }
}

/// Argumentos de `kage convert`.
#[derive(Debug, Args)]
pub struct ConvertArgs {
    /// Arquivo de entrada: Markdown (`.md`) ou `transcript.json` (só para SRT/VTT).
    pub input: PathBuf,

    /// Formato de saída.
    #[arg(long, value_enum)]
    pub to: Format,

    /// Arquivo de saída. Sem ele, usa o nome da entrada com a extensão do formato.
    #[arg(short, long, value_name = "SAÍDA")]
    pub output: Option<PathBuf>,

    /// Tema do PDF (hoje só `executive-clean`, o padrão). Só vale com `--to pdf`.
    #[arg(long, value_name = "NOME")]
    pub template: Option<String>,

    /// Sobrescreve a saída se ela já existir.
    #[arg(long)]
    pub force: bool,
}

/// Erros do comando, com mensagens para o usuário final.
#[derive(Debug, Error)]
pub enum CliError {
    #[error("não foi possível ler `{}`: {source}", path.display())]
    ReadInput {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("`{}` não é um arquivo de texto UTF-8 válido", .0.display())]
    NotUtf8(PathBuf),
    #[error(
        "`{}` é um transcript.json: ele só converte para `--to srt` ou `--to vtt`",
        .0.display()
    )]
    TranscriptNeedsSubtitles(PathBuf),
    #[error(
        "`--to {format}` precisa de um transcript.json (segmentos com tempo), mas `{}` é Markdown",
        input.display()
    )]
    SubtitlesNeedTranscript { format: String, input: PathBuf },
    #[error("`--template` só vale com `--to pdf`")]
    TemplateOnlyForPdf,
    #[error("a saída `{}` já existe; use `--force` para sobrescrever", .0.display())]
    OutputExists(PathBuf),
    #[error("a saída `{}` seria o próprio arquivo de entrada", .0.display())]
    OutputIsInput(PathBuf),
    #[error("a pasta da saída `{}` não existe", .0.display())]
    MissingOutputDir(PathBuf),
    #[error("não foi possível gravar `{}`: {source}", path.display())]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("falha na conversão: {0}")]
    Convert(#[from] ConvertError),
    #[error("não foi possível localizar o executável do `kage` para o worker do PDF: {0}")]
    WorkerPath(std::io::Error),
}

/// Motor PDF do `kage convert`: o próprio `kage`, reexecutado como worker isolado.
fn pdf_engine() -> Result<PdfEngine, CliError> {
    let exe = std::env::current_exe().map_err(CliError::WorkerPath)?;
    Ok(PdfEngine::Isolated(
        PdfWorkerConfig::new(exe).with_args([PDF_WORKER_SUBCOMMAND]),
    ))
}

/// Tipo da entrada, decidido pela extensão (`.json` = transcrição; o resto é Markdown).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputKind {
    Markdown,
    Transcript,
}

fn input_kind(path: &Path) -> InputKind {
    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if is_json {
        InputKind::Transcript
    } else {
        InputKind::Markdown
    }
}

/// Saída padrão: a entrada com a extensão do formato (`ata.md` -> `ata.pdf`).
fn default_output(input: &Path, format: Format) -> PathBuf {
    input.with_extension(format.extension())
}

/// Valida a combinação entrada/formato/opções antes de tocar em qualquer arquivo.
fn validate(args: &ConvertArgs, kind: InputKind) -> Result<(), CliError> {
    match (kind, args.to.is_subtitle()) {
        (InputKind::Transcript, false) => {
            return Err(CliError::TranscriptNeedsSubtitles(args.input.clone()))
        }
        (InputKind::Markdown, true) => {
            return Err(CliError::SubtitlesNeedTranscript {
                format: args.to.extension().to_owned(),
                input: args.input.clone(),
            })
        }
        _ => {}
    }
    if args.template.is_some() && args.to != Format::Pdf {
        return Err(CliError::TemplateOnlyForPdf);
    }
    Ok(())
}

/// Resolve e valida o caminho de saída (não sobrescreve sem `--force`).
fn resolve_output(args: &ConvertArgs) -> Result<PathBuf, CliError> {
    let output = args
        .output
        .clone()
        .unwrap_or_else(|| default_output(&args.input, args.to));
    if same_file(&output, &args.input) {
        return Err(CliError::OutputIsInput(output));
    }
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        if !parent.is_dir() {
            return Err(CliError::MissingOutputDir(output));
        }
    }
    if output.exists() && !args.force {
        return Err(CliError::OutputExists(output));
    }
    Ok(output)
}

/// `true` se os dois caminhos apontam para o mesmo arquivo existente (ou são iguais).
fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Executa `kage convert`.
pub fn run(args: &ConvertArgs) -> Result<(), CliError> {
    let kind = input_kind(&args.input);
    validate(args, kind)?;
    let output = resolve_output(args)?;

    let bytes = std::fs::read(&args.input).map_err(|source| CliError::ReadInput {
        path: args.input.clone(),
        source,
    })?;
    let text = String::from_utf8(bytes).map_err(|_| CliError::NotUtf8(args.input.clone()))?;

    let request = ConvertRequest {
        markdown_input: if kind == InputKind::Markdown {
            text.clone()
        } else {
            String::new()
        },
        transcript_json: (kind == InputKind::Transcript).then_some(text),
        target: args.to.target(),
        template_name: args.template.clone(),
        output_path: output.clone(),
    };

    // A conversão grava num arquivo de preparo criado com `create_new` na pasta da saída; só
    // depois ele é publicado no nome final. Assim a saída final nunca fica pela metade e a
    // checagem "já existe" é atômica (sem corrida entre `exists()` e a escrita, e sem seguir um
    // symlink pendente que apareça no caminho).
    // Só o PDF passa pelo worker; os outros formatos não usam o motor.
    let converter = RustDocumentConverter.with_pdf_engine(if args.to == Format::Pdf {
        pdf_engine()?
    } else {
        PdfEngine::InProcess
    });

    let staging = Staging::create(&output)?;
    let staged_request = ConvertRequest {
        output_path: staging.path().to_path_buf(),
        ..request
    };
    converter.convert(&staged_request)?;
    staging.publish(&output, args.force)?;
    println!("{}", output.display());
    Ok(())
}

/// Arquivo de preparo ao lado da saída. Se não for publicado, é apagado ao sair de escopo.
struct Staging {
    path: PathBuf,
    armed: bool,
}

impl Staging {
    /// Cria (com `create_new`, nunca sobrescreve nem segue symlink) um arquivo vazio único.
    fn create(output: &Path) -> Result<Self, CliError> {
        let dir = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let name = output
            .file_name()
            .map_or_else(|| "saida".into(), |n| n.to_string_lossy().into_owned());
        let pid = std::process::id();
        for attempt in 0..1000 {
            let path = dir.join(format!(".{name}.kage-{pid}-{attempt}.tmp"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(Self { path, armed: true }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(source) => {
                    return Err(CliError::Write {
                        path: output.to_path_buf(),
                        source,
                    })
                }
            }
        }
        Err(CliError::Write {
            path: output.to_path_buf(),
            source: std::io::Error::new(
                ErrorKind::AlreadyExists,
                "não foi possível criar um arquivo de preparo único",
            ),
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }

    /// Publica no nome final. Com `force`, substitui por `rename` (atômico; um symlink no destino
    /// é trocado, não seguido). Sem `force`, só publica se o nome estiver livre: `hard_link`
    /// falha com `AlreadyExists` mesmo diante de um symlink pendente; se o sistema de arquivos
    /// não suporta hard links, cai para `create_new` + cópia.
    fn publish(mut self, output: &Path, force: bool) -> Result<(), CliError> {
        let write_error = |source| CliError::Write {
            path: output.to_path_buf(),
            source,
        };
        if force {
            std::fs::rename(&self.path, output).map_err(write_error)?;
            self.armed = false;
            return Ok(());
        }
        match std::fs::hard_link(&self.path, output) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                return Err(CliError::OutputExists(output.to_path_buf()))
            }
            Err(_) => {
                let mut target = match OpenOptions::new().write(true).create_new(true).open(output)
                {
                    Ok(file) => file,
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                        return Err(CliError::OutputExists(output.to_path_buf()))
                    }
                    Err(e) => return Err(write_error(e)),
                };
                let mut source = std::fs::File::open(&self.path).map_err(write_error)?;
                std::io::copy(&mut source, &mut target).map_err(write_error)?;
            }
        }
        // O nome final já existe; o de preparo (agora redundante) sai pelo `Drop`.
        Ok(())
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(input: &str, to: Format) -> ConvertArgs {
        ConvertArgs {
            input: PathBuf::from(input),
            to,
            output: None,
            template: None,
            force: false,
        }
    }

    #[test]
    fn default_output_swaps_the_extension() {
        assert_eq!(
            default_output(Path::new("pasta/ata.md"), Format::Pdf),
            PathBuf::from("pasta/ata.pdf")
        );
        assert_eq!(
            default_output(Path::new("transcript.json"), Format::Srt),
            PathBuf::from("transcript.srt")
        );
        assert_eq!(
            default_output(Path::new("sem-extensao"), Format::Docx),
            PathBuf::from("sem-extensao.docx")
        );
    }

    #[test]
    fn input_kind_follows_the_extension() {
        assert_eq!(input_kind(Path::new("a.json")), InputKind::Transcript);
        assert_eq!(input_kind(Path::new("a.JSON")), InputKind::Transcript);
        assert_eq!(input_kind(Path::new("a.md")), InputKind::Markdown);
        assert_eq!(input_kind(Path::new("a")), InputKind::Markdown);
    }

    #[test]
    fn validate_rejects_impossible_combinations() {
        assert!(matches!(
            validate(&args("t.json", Format::Pdf), InputKind::Transcript),
            Err(CliError::TranscriptNeedsSubtitles(_))
        ));
        assert!(matches!(
            validate(&args("a.md", Format::Srt), InputKind::Markdown),
            Err(CliError::SubtitlesNeedTranscript { .. })
        ));
        let mut with_template = args("a.md", Format::Docx);
        with_template.template = Some("executive-clean".into());
        assert!(matches!(
            validate(&with_template, InputKind::Markdown),
            Err(CliError::TemplateOnlyForPdf)
        ));
        assert!(validate(&args("t.json", Format::Vtt), InputKind::Transcript).is_ok());
        assert!(validate(&args("a.md", Format::Pdf), InputKind::Markdown).is_ok());
    }

    #[test]
    fn pdf_engine_reexecutes_the_current_binary_as_an_isolated_worker() {
        match pdf_engine().unwrap() {
            PdfEngine::Isolated(config) => {
                assert_eq!(config.program, std::env::current_exe().unwrap());
                assert_eq!(
                    config.args,
                    vec![std::ffi::OsString::from(PDF_WORKER_SUBCOMMAND)]
                );
                let defaults = PdfWorkerConfig::new("x");
                assert_eq!(config.timeout, defaults.timeout);
                assert_eq!(config.memory_limit_bytes, defaults.memory_limit_bytes);
            }
            PdfEngine::InProcess => panic!("o `kage convert` deve usar o worker isolado"),
        }
    }
}
