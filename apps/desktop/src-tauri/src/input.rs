//! Limites do que a interface pode mandar. A WebView é tratada como não confiável.

use crate::error::CommandError;

pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_LABEL_CHARS: usize = 200;
pub const MAX_QUERY_CHARS: usize = 500;
pub const MAX_NOTES_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_LIST: usize = 200;
pub const DEFAULT_LIST: usize = 50;
pub const MAX_OFFSET: usize = 1_000_000;
pub const MAX_SEARCH: usize = 100;
pub const DEFAULT_SEARCH: usize = 30;

/// Texto de uma linha: sem espaços nas pontas; vazio vira `None`.
pub fn line(
    field: &str,
    value: Option<String>,
    max_chars: usize,
) -> Result<Option<String>, CommandError> {
    let Some(value) = value else { return Ok(None) };
    let value = value.trim();
    if value.chars().count() > max_chars {
        return Err(CommandError::invalid(format!(
            "{field}: no máximo {max_chars} caracteres"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(CommandError::invalid(format!(
            "{field}: não pode ter quebra de linha nem caracteres de controle"
        )));
    }
    Ok((!value.is_empty()).then(|| value.to_string()))
}

pub fn query(value: String) -> Result<String, CommandError> {
    line("busca", Some(value), MAX_QUERY_CHARS)?
        .ok_or_else(|| CommandError::invalid("busca: digite ao menos uma palavra"))
}

pub fn limit(value: Option<usize>, default: usize, max: usize) -> Result<usize, CommandError> {
    let value = value.unwrap_or(default);
    if (1..=max).contains(&value) {
        Ok(value)
    } else {
        Err(CommandError::invalid(format!("limit: de 1 a {max}")))
    }
}

pub fn offset(value: Option<usize>) -> Result<usize, CommandError> {
    let value = value.unwrap_or(0);
    if value <= MAX_OFFSET {
        Ok(value)
    } else {
        Err(CommandError::invalid(format!(
            "offset: no máximo {MAX_OFFSET}"
        )))
    }
}

pub fn notes(markdown: &str) -> Result<(), CommandError> {
    if markdown.len() > MAX_NOTES_BYTES {
        return Err(CommandError::invalid(format!(
            "notas: no máximo {} MiB",
            MAX_NOTES_BYTES / 1024 / 1024
        )));
    }
    Ok(())
}

/// O SHA-256 lido junto das notas, ou vazio para "não havia notas".
pub fn expected_sha256(value: &str) -> Result<(), CommandError> {
    let is_sha = value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if value.is_empty() || is_sha {
        Ok(())
    } else {
        Err(CommandError::invalid(
            "expected_sha256: 64 dígitos hexadecimais minúsculos, ou vazio se não havia notas",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    fn code<T: std::fmt::Debug>(result: Result<T, CommandError>) -> ErrorCode {
        result.unwrap_err().code
    }

    #[test]
    fn lines_are_trimmed_bounded_and_single() {
        let line = |v: &str| line("título", Some(v.into()), 5);
        assert_eq!(line("  ação ").unwrap().as_deref(), Some("ação"));
        assert_eq!(line("   ").unwrap(), None);
        assert_eq!(line("ççççç").unwrap().as_deref(), Some("ççççç"));
        assert_eq!(code(line("123456")), ErrorCode::InvalidInput);
        assert_eq!(code(line("a\nb")), ErrorCode::InvalidInput);
        assert_eq!(super::line("título", None, 5).unwrap(), None);
    }

    #[test]
    fn numbers_are_bounded() {
        assert_eq!(limit(None, DEFAULT_LIST, MAX_LIST).unwrap(), DEFAULT_LIST);
        assert_eq!(limit(Some(200), 50, 200).unwrap(), 200);
        assert_eq!(code(limit(Some(0), 50, 200)), ErrorCode::InvalidInput);
        assert_eq!(code(limit(Some(201), 50, 200)), ErrorCode::InvalidInput);
        assert_eq!(offset(None).unwrap(), 0);
        assert_eq!(code(offset(Some(usize::MAX))), ErrorCode::InvalidInput);
    }

    #[test]
    fn searches_need_some_text() {
        assert_eq!(query(" ata ".into()).unwrap(), "ata");
        assert_eq!(code(query("  ".into())), ErrorCode::InvalidInput);
        assert_eq!(code(query("x".repeat(501))), ErrorCode::InvalidInput);
    }

    #[test]
    fn notes_need_a_size_and_a_checksum_that_make_sense() {
        assert!(notes(&"x".repeat(MAX_NOTES_BYTES)).is_ok());
        assert_eq!(
            code(notes(&"x".repeat(MAX_NOTES_BYTES + 1))),
            ErrorCode::InvalidInput
        );
        assert!(expected_sha256("").is_ok());
        assert!(expected_sha256(&"a1".repeat(32)).is_ok());
        for bad in ["null", " ", &"A1".repeat(32), &"a".repeat(63)] {
            assert_eq!(code(expected_sha256(bad)), ErrorCode::InvalidInput);
        }
    }
}
