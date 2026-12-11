//! Nomes parametrizados e sanitizados para arquivos exportados (RFC 04 §3.4.3, RFC 08 §4.3).
//!
//! O padrão aceita tokens entre chaves:
//!
//! | Token | Valor |
//! |---|---|
//! | `{date}` | `YYYY-MM-DD` (data local da sessão) |
//! | `{YYYY}` `{MM}` `{DD}` `{HH}` `{mm}` | partes da data/hora local da sessão |
//! | `{title}` | título da sessão, sanitizado |
//! | `{slug}` | título em minúsculas, só letras/dígitos separados por `-` |
//! | `{session_id}` | identificador da sessão, sanitizado |
//! | `{tipo}` | tipo do artefato (`audio`, `summary_md`…) |
//! | `{ext}` | extensão, sem o ponto |
//!
//! Um `/` literal **no padrão** cria subpastas (`{YYYY}/{MM}/{date}_{title}.{ext}`); um `/` que
//! venha **de um valor** (título, id) nunca separa pastas: é substituído. O resultado é sempre
//! um caminho relativo, sem `..`, seguro para macOS, Windows e Linux ao mesmo tempo.

use std::path::PathBuf;

use chrono::{DateTime, Datelike, Timelike};
use chrono_tz::Tz;

use crate::error::SchedulerError;

/// Tamanho máximo, em bytes, de um componente de caminho (limite comum de 255 com folga).
const MAX_COMPONENT_BYTES: usize = 200;

/// Nomes reservados do Windows (case-insensitive, com ou sem extensão).
const WINDOWS_RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Date,
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Title,
    Slug,
    SessionId,
    Tipo,
    Ext,
}

impl Token {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "date" => Self::Date,
            "YYYY" => Self::Year,
            "MM" => Self::Month,
            "DD" => Self::Day,
            "HH" => Self::Hour,
            "mm" => Self::Minute,
            "title" => Self::Title,
            "slug" => Self::Slug,
            "session_id" => Self::SessionId,
            "tipo" => Self::Tipo,
            "ext" => Self::Ext,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Literal(String),
    Token(Token),
}

/// Dados da sessão/artefato usados para preencher os tokens.
#[derive(Debug, Clone)]
pub struct NamingContext<'a> {
    pub title: &'a str,
    pub session_id: &'a str,
    /// Início da sessão no fuso do usuário (os tokens de data são locais).
    pub started_at: DateTime<Tz>,
    pub artifact_kind: &'a str,
    /// Extensão sem ponto (`md`, `pdf`, `flac`…).
    pub ext: &'a str,
}

/// Padrão de nomes já validado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingPattern {
    raw: String,
    segments: Vec<Segment>,
}

impl NamingPattern {
    /// Padrão padrão da RFC 04 §3.4.3.
    pub const DEFAULT: &'static str = "{YYYY}-{MM}-{DD}_{slug}_{tipo}.{ext}";

    /// Valida o padrão: tokens desconhecidos, chaves soltas, vazio e caminho absoluto são erro.
    pub fn parse(pattern: &str) -> Result<Self, SchedulerError> {
        let invalid =
            |msg: String| SchedulerError::InvalidNamingPattern(format!("`{pattern}`: {msg}"));
        if pattern.trim().is_empty() {
            return Err(invalid("padrão vazio".into()));
        }
        if pattern.starts_with('/') || pattern.starts_with('\\') {
            return Err(invalid("caminho absoluto não é permitido".into()));
        }

        let mut segments = Vec::new();
        let mut literal = String::new();
        let mut chars = pattern.chars();
        while let Some(c) = chars.next() {
            match c {
                '{' => {
                    let mut name = String::new();
                    loop {
                        match chars.next() {
                            Some('}') => break,
                            Some('{') | None => {
                                return Err(invalid("chave `{` sem o `}` correspondente".into()))
                            }
                            Some(other) => name.push(other),
                        }
                    }
                    let token = Token::from_name(&name)
                        .ok_or_else(|| invalid(format!("token desconhecido `{{{name}}}`")))?;
                    if !literal.is_empty() {
                        segments.push(Segment::Literal(std::mem::take(&mut literal)));
                    }
                    segments.push(Segment::Token(token));
                }
                '}' => return Err(invalid("chave `}` sem o `{` correspondente".into())),
                other => literal.push(other),
            }
        }
        if !literal.is_empty() {
            segments.push(Segment::Literal(literal));
        }

        Ok(Self {
            raw: pattern.to_owned(),
            segments,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Gera o caminho **relativo** do arquivo no destino.
    pub fn render(&self, ctx: &NamingContext<'_>) -> Result<PathBuf, SchedulerError> {
        let mut joined = String::new();
        for segment in &self.segments {
            match segment {
                Segment::Literal(text) => joined.push_str(text),
                // Valor de token nunca pode carregar separador de pasta nem `..`.
                Segment::Token(token) => {
                    joined.push_str(&sanitize_component(&token_value(*token, ctx)))
                }
            }
        }

        let mut path = PathBuf::new();
        for component in joined.split('/').filter(|c| !c.is_empty()) {
            path.push(sanitize_component(component));
        }
        if path.as_os_str().is_empty() {
            return Err(SchedulerError::InvalidNamingPattern(format!(
                "`{}` não gerou nenhum nome de arquivo",
                self.raw
            )));
        }
        Ok(path)
    }
}

fn token_value(token: Token, ctx: &NamingContext<'_>) -> String {
    let t = &ctx.started_at;
    match token {
        Token::Date => format!("{:04}-{:02}-{:02}", t.year(), t.month(), t.day()),
        Token::Year => format!("{:04}", t.year()),
        Token::Month => format!("{:02}", t.month()),
        Token::Day => format!("{:02}", t.day()),
        Token::Hour => format!("{:02}", t.hour()),
        Token::Minute => format!("{:02}", t.minute()),
        Token::Title => ctx.title.to_owned(),
        Token::Slug => slugify(ctx.title),
        Token::SessionId => ctx.session_id.to_owned(),
        Token::Tipo => ctx.artifact_kind.to_owned(),
        Token::Ext => ctx.ext.trim_start_matches('.').to_owned(),
    }
}

/// Minúsculas, só letras/dígitos (Unicode) separados por `-`; vazio vira `sessao`.
pub fn slugify(text: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for c in text.chars() {
        if c.is_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.extend(c.to_lowercase());
        } else {
            pending_dash = true;
        }
    }
    if slug.is_empty() {
        "sessao".to_owned()
    } else {
        slug
    }
}

/// Sanitiza **um** componente de caminho para macOS, Windows e Linux ao mesmo tempo.
///
/// - caracteres de controle e `< > : " / \ | ? *` viram `_`;
/// - `..` nunca sobrevive (travessia de diretório);
/// - sem ponto/espaço no começo (arquivo oculto) nem no fim (o Windows descarta);
/// - nomes reservados do Windows (`CON`, `NUL`, `COM1`…) ganham prefixo `_`;
/// - limite de 200 bytes, preservando uma extensão curta.
pub fn sanitize_component(raw: &str) -> String {
    let mut name: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();

    while name.contains("..") {
        name = name.replace("..", "_");
    }

    let trimmed = name
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let mut name = if trimmed.is_empty() {
        "_".to_owned()
    } else {
        trimmed.to_owned()
    };

    let stem = name.split('.').next().unwrap_or_default();
    if WINDOWS_RESERVED
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(stem))
    {
        name.insert(0, '_');
    }

    truncate_keeping_extension(&name, MAX_COMPONENT_BYTES)
}

fn truncate_keeping_extension(name: &str, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name.to_owned();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if name.len() - i <= 16 && i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let budget = max_bytes.saturating_sub(ext.len());
    let mut end = budget.min(stem.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let cut = stem[..end].trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    format!("{cut}{ext}")
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn ctx<'a>(title: &'a str, session_id: &'a str) -> NamingContext<'a> {
        NamingContext {
            title,
            session_id,
            started_at: chrono_tz::America::Sao_Paulo
                .with_ymd_and_hms(2026, 3, 7, 9, 5, 0)
                .unwrap(),
            artifact_kind: "summary_md",
            ext: "md",
        }
    }

    fn render(pattern: &str, c: &NamingContext<'_>) -> PathBuf {
        NamingPattern::parse(pattern).unwrap().render(c).unwrap()
    }

    #[test]
    fn date_e_title_do_pedido() {
        let nome = render(
            "{date}_{title}.{ext}",
            &ctx("Reunião de Planejamento", "s1"),
        );
        assert_eq!(nome, PathBuf::from("2026-03-07_Reunião de Planejamento.md"));
    }

    #[test]
    fn tokens_da_rfc_04_e_08() {
        let c = ctx("Daily Stand-up!", "abc123");
        assert_eq!(
            render(NamingPattern::DEFAULT, &c),
            PathBuf::from("2026-03-07_daily-stand-up_summary_md.md")
        );
        assert_eq!(
            render("{YYYY}-{MM}-{DD}_{slug}.{ext}", &c),
            PathBuf::from("2026-03-07_daily-stand-up.md")
        );
        assert_eq!(
            render("{HH}h{mm}_{session_id}_{tipo}.{ext}", &c),
            PathBuf::from("09h05_abc123_summary_md.md")
        );
    }

    #[test]
    fn subpastas_vem_so_do_padrao() {
        let nome = render(
            "{YYYY}/{MM}/{date}_{title}.{ext}",
            &ctx("Plano/2026: v1", "s1"),
        );
        assert_eq!(
            nome,
            PathBuf::from("2026")
                .join("03")
                .join("2026-03-07_Plano_2026_ v1.md")
        );
    }

    #[test]
    fn titulo_malicioso_nao_escapa_da_pasta() {
        for titulo in [
            "../../etc/passwd",
            "..\\..\\Windows\\win.ini",
            "/etc/passwd",
            "a/../b",
        ] {
            let nome = render("{title}.{ext}", &ctx(titulo, "s1"));
            assert_eq!(
                nome.components().count(),
                1,
                "um único componente: {nome:?}"
            );
            let texto = nome.to_string_lossy();
            assert!(!texto.contains(".."), "sem `..`: {texto}");
            assert!(
                !texto.contains('/') && !texto.contains('\\'),
                "sem barras: {texto}"
            );
        }
    }

    #[test]
    fn literal_do_padrao_tambem_e_sanitizado() {
        let nome = render("a/../b/{title}.{ext}", &ctx("x", "s1"));
        assert_eq!(nome, PathBuf::from("a").join("_").join("b").join("x.md"));
        let nome = render("pasta\\sub_{title}.{ext}", &ctx("x", "s1"));
        assert_eq!(nome, PathBuf::from("pasta_sub_x.md"));
    }

    #[test]
    fn caracteres_proibidos_no_windows_viram_sublinhado() {
        assert_eq!(sanitize_component(r#"a<b>c:d"e|f?g*h"#), "a_b_c_d_e_f_g_h");
        assert_eq!(
            sanitize_component("tab\there\nnova\0linha"),
            "tab_here_nova_linha"
        );
    }

    #[test]
    fn nomes_reservados_do_windows_ganham_prefixo() {
        assert_eq!(sanitize_component("CON"), "_CON");
        assert_eq!(sanitize_component("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_component("Com1"), "_Com1");
        assert_eq!(sanitize_component("lpt9.md"), "_lpt9.md");
        assert_eq!(sanitize_component("console"), "console");
    }

    #[test]
    fn ponto_e_espaco_nas_pontas_sao_removidos() {
        assert_eq!(sanitize_component("  nome. . "), "nome");
        assert_eq!(sanitize_component(".oculto"), "oculto");
        assert_eq!(sanitize_component("..."), "_");
        assert_eq!(sanitize_component(""), "_");
    }

    #[test]
    fn nome_longo_e_truncado_preservando_extensao_e_utf8() {
        let longo = format!("{}.flac", "ã".repeat(300));
        let saida = sanitize_component(&longo);
        assert!(saida.len() <= MAX_COMPONENT_BYTES, "{} bytes", saida.len());
        assert!(saida.ends_with(".flac"));
        assert!(saida.starts_with('ã'));
    }

    #[test]
    fn slug_remove_pontuacao_e_nunca_fica_vazio() {
        assert_eq!(
            slugify("  Reunião: Q1/Q2 -- Revisão!  "),
            "reunião-q1-q2-revisão"
        );
        assert_eq!(slugify("???"), "sessao");
    }

    #[test]
    fn padroes_invalidos_sao_rejeitados() {
        for ruim in [
            "",
            "   ",
            "{nada}.md",
            "{date",
            "date}",
            "/abs/{date}",
            "\\abs\\{date}",
            "{{date}}",
        ] {
            assert!(
                matches!(
                    NamingPattern::parse(ruim),
                    Err(SchedulerError::InvalidNamingPattern(_))
                ),
                "deveria rejeitar {ruim:?}"
            );
        }
    }

    #[test]
    fn extensao_aceita_ponto_inicial() {
        let mut c = ctx("x", "s1");
        c.ext = ".pdf";
        assert_eq!(render("{title}.{ext}", &c), PathBuf::from("x.pdf"));
    }

    #[test]
    fn valor_de_token_vazio_vira_sublinhado_nunca_nome_vazio() {
        let mut c = ctx("x", "s1");
        c.ext = "";
        let so_ext = NamingPattern::parse("{ext}").unwrap();
        assert_eq!(so_ext.render(&c).unwrap(), PathBuf::from("_"));
        let barras = NamingPattern::parse("x//y").unwrap();
        // Componentes vazios do próprio padrão são descartados.
        assert_eq!(barras.render(&c).unwrap(), PathBuf::from("x").join("y"));
    }
}
