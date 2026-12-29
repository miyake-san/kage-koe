//! Erros que saem dos comandos: um código estável para a interface e um texto para o usuário, sem
//! caminho absoluto. O mesmo texto vai para o log.

use kage_core_cli::session_actor::SessionError;
use kage_core_storage::StorageError;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// As gravações ainda estão sendo abertas ou recuperadas.
    NotReady,
    /// As gravações não abriram; só reabrindo o app.
    Unavailable,
    /// O app está encerrando.
    Closing,
    Busy,
    NotActive,
    StillStarting,
    Canceled,
    StartFailed,
    FinalizeFailed,
    BookmarkFailed,
    Unsupported,
    InvalidInput,
    NotFound,
    /// O arquivo mudou desde a leitura: releia antes de salvar.
    Conflict,
    CorruptedFile,
    Storage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandError {
    pub code: ErrorCode,
    pub message: String,
}

impl CommandError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidInput, message)
    }
}

impl From<SessionError> for CommandError {
    fn from(error: SessionError) -> Self {
        let code = match &error {
            SessionError::Busy(_) => ErrorCode::Busy,
            SessionError::NotActive(_) => ErrorCode::NotActive,
            SessionError::StillStarting(_) => ErrorCode::StillStarting,
            SessionError::Unsupported(_) => ErrorCode::Unsupported,
            SessionError::StartFailed(_) => ErrorCode::StartFailed,
            SessionError::Canceled => ErrorCode::Canceled,
            SessionError::FinalizeFailed(_) => ErrorCode::FinalizeFailed,
            SessionError::Bookmark(_) => ErrorCode::BookmarkFailed,
            SessionError::Closed => ErrorCode::Closing,
        };
        Self::new(code, hide_paths(&error.to_string()))
    }
}

impl From<StorageError> for CommandError {
    fn from(error: StorageError) -> Self {
        let (code, message) = match &error {
            StorageError::SessionNotFound(_) => {
                (ErrorCode::NotFound, "a sessão não existe".to_string())
            }
            StorageError::Conflict(_) => (
                ErrorCode::Conflict,
                "o arquivo mudou desde a leitura; recarregue antes de salvar".to_string(),
            ),
            StorageError::InvalidPath(_) => (
                ErrorCode::NotFound,
                "a pasta da sessão não existe mais ou está fora do workspace".to_string(),
            ),
            StorageError::CorruptedFile(_) | StorageError::Json(_) => (
                ErrorCode::CorruptedFile,
                "um arquivo da sessão está ilegível".to_string(),
            ),
            StorageError::Io(e) => (
                ErrorCode::Storage,
                format!("falha de leitura ou escrita ({})", e.kind()),
            ),
            StorageError::Database(e) => (
                ErrorCode::Storage,
                format!("falha no índice das sessões: {}", hide_paths(e)),
            ),
            StorageError::Recovery(e) => (
                ErrorCode::Storage,
                format!("falha ao recuperar o áudio: {}", hide_paths(e)),
            ),
        };
        Self::new(code, message)
    }
}

/// Troca cada caminho absoluto por `<caminho>`: eles levam o nome do usuário e o título das sessões.
///
/// Um caminho vai até um delimitador. Um espaço só o termina se não houver outra `/` na palavra
/// seguinte (`Application Support/x`); na dúvida, corta de mais.
pub fn hide_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut previous = ' ';
    while let Some(c) = rest.chars().next() {
        let starts_path = c == '/'
            && !previous.is_alphanumeric()
            && !matches!(previous, '/' | '.' | '~' | '>')
            && rest[1..].starts_with(|n: char| !n.is_whitespace() && n != '/');
        if starts_path {
            out.push_str("<caminho>");
            rest = &rest[path_len(rest)..];
            previous = '>';
        } else {
            out.push(c);
            previous = c;
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

fn path_len(text: &str) -> usize {
    const END: &[char] = &['"', '\'', '`', ';', ',', ':', '(', ')', '<', '\n'];
    let end = text.find(END).unwrap_or(text.len());
    let mut len = 0;
    for word in text[..end].split_inclusive(' ') {
        // A primeira palavra sempre faz parte; as outras, só enquanto continuarem um caminho.
        if len > 0 && !word.contains('/') {
            break;
        }
        len += word.len();
    }
    text[..len].trim_end().len()
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    #[test]
    fn errors_serialize_as_a_stable_code_and_a_message() {
        let id = Uuid::nil();
        let json = serde_json::to_value(CommandError::from(SessionError::Busy(id))).unwrap();
        assert_eq!(json["code"], "busy");
        assert!(json["message"].as_str().unwrap().contains("em andamento"));

        for (error, code) in [
            (SessionError::NotActive(id), ErrorCode::NotActive),
            (SessionError::StillStarting(id), ErrorCode::StillStarting),
            (SessionError::Canceled, ErrorCode::Canceled),
            (SessionError::Closed, ErrorCode::Closing),
        ] {
            assert_eq!(CommandError::from(error).code, code);
        }
        for (error, code) in [
            (StorageError::SessionNotFound(id), ErrorCode::NotFound),
            (StorageError::Conflict("x".into()), ErrorCode::Conflict),
        ] {
            assert_eq!(CommandError::from(error).code, code);
        }
    }

    #[test]
    fn errors_never_carry_an_absolute_path() {
        let path = "/Users/ana/Meetings/recordings/2026/12/2026-12-29_10-00_demissao/notes.md";
        let io = std::io::Error::other(format!("não abriu {path}"));
        let errors: Vec<CommandError> = vec![
            StorageError::Io(io).into(),
            StorageError::Conflict(format!("{path} já existe")).into(),
            StorageError::InvalidPath(path.into()).into(),
            StorageError::CorruptedFile(path.into()).into(),
            StorageError::Database(format!("unable to open database file: {path}")).into(),
            StorageError::Recovery(path.into()).into(),
            SessionError::StartFailed(format!("sem acesso a {path}")).into(),
            SessionError::FinalizeFailed(format!("o áudio está em {path} (depois de 30 s)")).into(),
            SessionError::Bookmark(path.into()).into(),
        ];
        for error in errors {
            let message = &error.message;
            assert!(!message.contains("/Users"), "{message}");
            assert!(!message.contains("demissao"), "{message}");
        }
    }

    #[test]
    fn hiding_paths_keeps_the_rest_of_the_message() {
        for (text, expected) in [
            (
                "o áudio está em /a/b/c.part (depois de 30 s, rode `kage-core doctor`)",
                "o áudio está em <caminho> (depois de 30 s, rode `kage-core doctor`)",
            ),
            (
                "erro em /Users/ana/Library/Application Support/x/config.toml: negado",
                "erro em <caminho>: negado",
            ),
            ("\"/tmp/a b.wav\"", "\"<caminho> b.wav\""),
            ("/só/isto", "<caminho>"),
            ("mic e/ou sistema, 3 / 4", "mic e/ou sistema, 3 / 4"),
            ("microfone negado no TCC", "microfone negado no TCC"),
        ] {
            assert_eq!(hide_paths(text), expected);
        }
    }
}
