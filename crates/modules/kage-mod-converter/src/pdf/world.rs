//! `KageTypstWorld`: implementação de `typst::World` 100% em memória, sem acesso a disco, rede
//! nem relógio (RFC 04 §3.3.2; RFC 07, risco #7).
//!
//! Garantias de isolamento (cada uma tem teste em `tests/pdf_sandbox.rs`):
//!
//! - **Sistema de arquivos virtual:** só existem o arquivo principal (`/main.typ`) e os arquivos
//!   passados explicitamente em [`KageTypstWorld::new`]. `World::file`/`World::source` nunca tocam
//!   o disco; um caminho fora desse conjunto (`/etc/passwd`, `/Users/...`) é um erro, não uma
//!   leitura. Não há symlinks a seguir porque não há sistema de arquivos real.
//! - **Sem escape por `..`:** o Typst normaliza o caminho virtual antes de chegar aqui e devolve
//!   `PathError::Escapes` para `..` que sai da raiz; os arquivos extras são validados da mesma forma.
//! - **Sem rede / pacotes:** qualquer `#import "@preview/..."` resolve para uma raiz de pacote, que
//!   este `World` recusa com um erro claro. O crate `typst` em si não baixa nada (o downloader vive
//!   em `typst-kit`, que não é dependência).
//! - **Sem fontes do sistema:** só as fontes embutidas (ver [`super::fonts`]).
//! - **Determinismo:** `World::today` vem do input `date`, nunca do relógio.

use std::collections::{BTreeMap, HashMap};

use typst::diag::{FileError, FileResult, PackageError};
use typst::foundations::{Bytes, Datetime, Dict, Duration, Str, Value};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};

use super::fonts::{self, EmbeddedFonts};
use super::PdfError;

/// Caminho virtual do arquivo principal. Reservado: não pode ser sobrescrito por um arquivo extra.
pub const MAIN_PATH: &str = "/main.typ";

/// Chave do input que fornece a data do documento (`AAAA-MM-DD`). Alimenta `World::today` e a data
/// de criação do PDF, para que a mesma entrada gere sempre os mesmos bytes.
pub const DATE_INPUT: &str = "date";

/// `World` do Typst com sistema de arquivos virtual e fontes embutidas.
pub struct KageTypstWorld {
    library: LazyHash<Library>,
    fonts: &'static EmbeddedFonts,
    main: FileId,
    main_source: Source,
    files: HashMap<VirtualPath, Bytes>,
    today: Option<IsoDate>,
}

impl KageTypstWorld {
    /// Cria um `World` para compilar `source`.
    ///
    /// - `inputs`: vira `sys.inputs` dentro do documento. A chave `date` (`AAAA-MM-DD`) também define
    ///   `datetime.today()` e a data de criação do PDF.
    /// - `files`: `(caminho virtual, conteúdo)` de cada arquivo que o documento pode ler (`#read`,
    ///   `#include`, `#image`). Caminhos são relativos à raiz virtual (`"/dados.json"` ou
    ///   `"dados.json"`); `..` que escapa da raiz é rejeitado aqui, na entrada.
    ///
    /// # Erros
    /// [`PdfError::InvalidInput`] se um caminho de arquivo escapa da raiz ou colide com
    /// [`MAIN_PATH`].
    pub fn new<I, K, V, F, P>(source: &str, inputs: I, files: F) -> Result<Self, PdfError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
        F: IntoIterator<Item = (P, Vec<u8>)>,
        P: AsRef<str>,
    {
        let main_path = virtual_path(MAIN_PATH)?;
        let main = RootedPath::new(VirtualRoot::Project, main_path.clone()).intern();

        let mut vfs = HashMap::new();
        for (path, data) in files {
            let vpath = virtual_path(path.as_ref())?;
            if vpath == main_path {
                return Err(PdfError::InvalidInput(format!(
                    "o caminho {MAIN_PATH} é reservado ao documento principal"
                )));
            }
            vfs.insert(vpath, Bytes::new(data));
        }

        // BTreeMap só para a ordem de inserção ser estável (entrada igual, biblioteca igual).
        let inputs: BTreeMap<String, String> = inputs
            .into_iter()
            .map(|(k, v)| (k.as_ref().to_owned(), v.as_ref().to_owned()))
            .collect();
        let today = inputs.get(DATE_INPUT).and_then(|d| IsoDate::parse(d));
        let dict: Dict = inputs
            .into_iter()
            .map(|(k, v)| (Str::from(k), Value::Str(Str::from(v))))
            .collect();

        Ok(Self {
            library: LazyHash::new(Library::builder().with_inputs(dict).build()),
            fonts: fonts::embedded(),
            main,
            main_source: Source::new(main, source.to_owned()),
            files: vfs,
            today,
        })
    }

    /// Data do documento, vinda do input `date`, se válida.
    pub(crate) fn document_date(&self) -> Option<IsoDate> {
        self.today
    }

    /// Resolve um `FileId` para um arquivo do VFS, recusando pacotes e arquivos não fornecidos.
    fn lookup(&self, id: FileId) -> FileResult<&Bytes> {
        match id.root() {
            VirtualRoot::Project => {}
            VirtualRoot::Package(spec) => {
                return Err(FileError::Package(PackageError::Other(Some(
                    format!("pacotes são desativados (conversor offline, sem rede): {spec}").into(),
                ))));
            }
        }
        let vpath = id.vpath();
        self.files.get(vpath).ok_or_else(|| {
            FileError::Other(Some(
                format!(
                    "arquivo fora do sandbox: {} não foi fornecido ao sistema de arquivos virtual",
                    vpath.get_with_slash()
                )
                .into(),
            ))
        })
    }
}

impl World for KageTypstWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &self.fonts.book
    }

    fn main(&self) -> FileId {
        self.main
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main {
            return Ok(self.main_source.clone());
        }
        let bytes = self.lookup(id)?;
        let text = std::str::from_utf8(bytes).map_err(|_| FileError::InvalidUtf8)?;
        Ok(Source::new(id, text.to_owned()))
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.main {
            return Ok(Bytes::from_string(self.main_source.text().to_owned()));
        }
        self.lookup(id).cloned()
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.fonts.get(index).cloned()
    }

    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> {
        // Determinismo: nunca o relógio. Sem input `date` válido, `datetime.today()` falha no
        // documento (erro de compilação explícito), em vez de produzir um PDF que muda por dia.
        self.today.and_then(IsoDate::to_datetime)
    }
}

/// Converte um caminho textual em caminho virtual, rejeitando `..` que escapa da raiz.
fn virtual_path(path: &str) -> Result<VirtualPath, PdfError> {
    VirtualPath::new(path)
        .map_err(|e| PdfError::InvalidInput(format!("caminho virtual inválido {path:?}: {e}")))
}

/// Data civil `AAAA-MM-DD`, o único formato aceito no input `date`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IsoDate {
    pub(crate) year: i32,
    pub(crate) month: u8,
    pub(crate) day: u8,
}

impl IsoDate {
    /// Lê `AAAA-MM-DD` (ignora sufixo a partir do 11º caractere, como `T10:00:00Z`).
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let head = text.trim().get(..10)?;
        let mut parts = head.split('-');
        let year: i32 = parts.next()?.parse().ok()?;
        let month: u8 = parts.next()?.parse().ok()?;
        let day: u8 = parts.next()?.parse().ok()?;
        if parts.next().is_some() || head.len() != 10 {
            return None;
        }
        // Valida pelo próprio Typst (mês 1..=12, dia existente no mês).
        Datetime::from_ymd(year, month, day)?;
        Some(Self { year, month, day })
    }

    pub(crate) fn to_datetime(self) -> Option<Datetime> {
        Datetime::from_ymd(self.year, self.month, self.day)
    }

    /// Meia-noite UTC desse dia, para a data de criação do PDF.
    pub(crate) fn to_midnight_utc(self) -> Option<Datetime> {
        Datetime::from_ymd_hms(self.year, self.month, self.day, 0, 0, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_date_parses_valid_and_rejects_invalid() {
        assert_eq!(
            IsoDate::parse("2026-12-11"),
            Some(IsoDate {
                year: 2026,
                month: 12,
                day: 11
            })
        );
        assert_eq!(
            IsoDate::parse(" 2026-01-02T10:00:00Z "),
            Some(IsoDate {
                year: 2026,
                month: 1,
                day: 2
            })
        );
        for bad in [
            "",
            "11/12/2026",
            "2026-13-01",
            "2026-02-30",
            "2026-1-1",
            "abc",
        ] {
            assert_eq!(IsoDate::parse(bad), None, "{bad:?} deveria ser rejeitada");
        }
    }

    #[test]
    fn rejects_escaping_and_reserved_virtual_paths() {
        let no_inputs: [(&str, &str); 0] = [];
        let escapes = KageTypstWorld::new("x", no_inputs, [("../fora.txt", vec![1])]);
        assert!(matches!(escapes, Err(PdfError::InvalidInput(_))));
        let reserved = KageTypstWorld::new("x", no_inputs, [(MAIN_PATH, vec![1])]);
        assert!(matches!(reserved, Err(PdfError::InvalidInput(_))));
    }

    #[test]
    fn today_comes_from_input_not_clock() {
        let world = KageTypstWorld::new(
            "x",
            [("date", "2026-12-11")],
            std::iter::empty::<(&str, Vec<u8>)>(),
        )
        .unwrap();
        assert_eq!(world.today(None), Datetime::from_ymd(2026, 12, 11));
        let sem_data = KageTypstWorld::new(
            "x",
            std::iter::empty::<(&str, &str)>(),
            std::iter::empty::<(&str, Vec<u8>)>(),
        )
        .unwrap();
        assert_eq!(sem_data.today(None), None);
    }
}
