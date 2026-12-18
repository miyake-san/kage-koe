//! `DocumentIr`: representação intermediária **estruturada** do Markdown (RFC 04 §3.3.1),
//! independente do `comrak` e consumida por todos os emissores (Typst/PDF, DOCX, HTML e TXT).
//!
//! O [`crate::markdown::parse`] lê o Markdown uma única vez e produz esta árvore: blocos
//! ([`IrBlock`]) com listas aninhadas, tabelas, citações e callouts, e trechos inline
//! ([`IrInline`]) com ênfase, negrito, código, links e referências a notas de rodapé.
//!
//! # Limites de entrada hostil
//!
//! A árvore nunca passa de [`MAX_DEPTH`] níveis: além disso o conteúdo vira texto puro já na
//! leitura. Isso protege a recursão de todos os emissores. O orçamento global de nós e bytes
//! de saída ([`crate::emit::EmitLimits`]) é aplicado pelos emissores de PDF e DOCX.

use std::collections::BTreeMap;

use serde_json::Value;

/// Profundidade máxima de blocos/inlines aninhados. Além disso o nó vira texto puro, o que protege
/// a recursão dos emissores e o limite de profundidade de *show rules* do Typst (64, e cada nível
/// de lista ou citação consome mais de um) contra uma entrada hostil (`>>>>>>…`). Documentos reais
/// aninham poucos níveis.
pub const MAX_DEPTH: usize = 16;

/// Metadados do frontmatter YAML que os emissores usam.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentMeta {
    /// Campo `title`.
    pub title: Option<String>,
    /// Campo `subtitle`.
    pub subtitle: Option<String>,
    /// Campo `author` (texto, ou lista de nomes unida por `, `).
    pub author: Option<String>,
    /// Campo `date`, como veio.
    pub date: Option<String>,
    /// Campo `summary` (ou, na falta dele, `description`).
    pub summary: Option<String>,
}

impl DocumentMeta {
    /// Data no formato `AAAA-MM-DD` (os 10 primeiros caracteres do campo `date`, se válidos).
    /// É a única forma de data que o PDF aceita: ele não lê o relógio (determinismo).
    #[must_use]
    pub fn iso_date(&self) -> Option<String> {
        let head: String = self.date.as_deref()?.trim().chars().take(10).collect();
        let b = head.as_bytes();
        let ok = b.len() == 10
            && b[4] == b'-'
            && b[7] == b'-'
            && b.iter()
                .enumerate()
                .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
        ok.then_some(head)
    }
}

/// Alinhamento de uma coluna de tabela (sem alinhamento explícito = esquerda).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnAlign {
    Left,
    Center,
    Right,
}

/// Tipo de callout (alerta GFM `> [!NOTE]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl CalloutKind {
    /// Identificador estável (`note`, `warning`…), usado pelo tema Typst e pelas classes do HTML.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Tip => "tip",
            Self::Important => "important",
            Self::Warning => "warning",
            Self::Caution => "caution",
        }
    }

    /// Título padrão em pt-BR.
    #[must_use]
    pub fn default_title(self) -> &'static str {
        match self {
            Self::Note => "Nota",
            Self::Tip => "Dica",
            Self::Important => "Importante",
            Self::Warning => "Atenção",
            Self::Caution => "Cuidado",
        }
    }
}

/// Um item de lista. `checked` é `Some` só nos itens de tarefa (`- [x]` / `- [ ]`); os blocos
/// podem conter outras listas (aninhamento).
#[derive(Debug, Clone, PartialEq)]
pub struct ListItem {
    pub checked: Option<bool>,
    pub blocks: Vec<IrBlock>,
}

/// Bloco do documento.
#[derive(Debug, Clone, PartialEq)]
pub enum IrBlock {
    /// Título de nível 1 a 6.
    Heading {
        level: u8,
        inlines: Vec<IrInline>,
    },
    Paragraph(Vec<IrInline>),
    /// Lista ordenada (a partir de `start`) ou não ordenada; listas de tarefas são listas cujos
    /// itens têm `checked`.
    List {
        ordered: bool,
        start: usize,
        items: Vec<ListItem>,
    },
    /// Tabela retangular: `headers`, cada linha de `rows` e `alignments` têm o mesmo número de
    /// colunas. Cada célula é uma sequência de inlines.
    Table {
        alignments: Vec<ColumnAlign>,
        headers: Vec<Vec<IrInline>>,
        rows: Vec<Vec<Vec<IrInline>>>,
    },
    /// Bloco de código (cercado ou indentado), com a linguagem da cerca, se houver.
    CodeBlock {
        lang: Option<String>,
        code: String,
    },
    BlockQuote(Vec<IrBlock>),
    /// Alerta GFM; `title` já vem preenchido (o próprio ou o [`CalloutKind::default_title`]).
    Callout {
        kind: CalloutKind,
        title: String,
        blocks: Vec<IrBlock>,
    },
    ThematicBreak,
}

/// Trecho inline.
#[derive(Debug, Clone, PartialEq)]
pub enum IrInline {
    /// Texto literal. HTML cru do Markdown também chega aqui, como texto, nunca como marcação.
    Text(String),
    Strong(Vec<IrInline>),
    Emphasis(Vec<IrInline>),
    Strikethrough(Vec<IrInline>),
    Code(String),
    /// Link com o destino **como veio**: cada emissor filtra o esquema
    /// ([`crate::emit::safe_url`]) e, se recusado, mantém só o conteúdo.
    Link {
        url: String,
        content: Vec<IrInline>,
    },
    /// Imagem: os emissores não embutem nem buscam o arquivo, mostram o texto alternativo
    /// ([`image_label`]).
    Image {
        url: String,
        alt: String,
    },
    SoftBreak,
    HardBreak,
    /// Referência a uma nota de rodapé; o corpo está em [`DocumentIr::footnotes`].
    FootnoteRef(String),
}

/// Documento inteiro.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DocumentIr {
    /// Frontmatter YAML completo, convertido para JSON (chaves de texto apenas).
    pub frontmatter: BTreeMap<String, Value>,
    /// Campos do frontmatter que os emissores usam.
    pub meta: DocumentMeta,
    pub blocks: Vec<IrBlock>,
    /// Corpo das notas de rodapé, por nome.
    pub footnotes: BTreeMap<String, Vec<IrBlock>>,
}

impl DocumentIr {
    /// Valor de texto de uma chave do frontmatter.
    #[must_use]
    pub fn frontmatter_str(&self, key: &str) -> Option<&str> {
        self.frontmatter.get(key).and_then(Value::as_str)
    }

    /// `true` se o corpo abre com um `# Título` (então o título do frontmatter não é repetido).
    #[must_use]
    pub fn body_opens_with_title(&self) -> bool {
        matches!(self.blocks.first(), Some(IrBlock::Heading { level: 1, .. }))
    }

    /// Título para cabeçalho/rodapé: o do frontmatter, senão o do primeiro `# Título`.
    #[must_use]
    pub fn display_title(&self) -> Option<String> {
        if let Some(t) = &self.meta.title {
            return Some(t.clone());
        }
        self.blocks.iter().find_map(|b| match b {
            IrBlock::Heading { level: 1, inlines } => {
                let t = plain_text(inlines);
                (!t.trim().is_empty()).then_some(t)
            }
            _ => None,
        })
    }
}

/// Texto que substitui uma imagem: `[imagem: alt]`, ou `[imagem]` sem texto alternativo.
#[must_use]
pub fn image_label(alt: &str) -> String {
    let alt = alt.trim();
    if alt.is_empty() {
        "[imagem]".to_owned()
    } else {
        format!("[imagem: {alt}]")
    }
}

/// Texto puro de uma sequência de inlines (para títulos, `alt` de imagens, células achatadas).
/// Referências a notas de rodapé não entram.
#[must_use]
pub fn plain_text(inlines: &[IrInline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            IrInline::Text(t) | IrInline::Code(t) => out.push_str(t),
            IrInline::Strong(c)
            | IrInline::Emphasis(c)
            | IrInline::Strikethrough(c)
            | IrInline::Link { content: c, .. } => out.push_str(&plain_text(c)),
            IrInline::Image { alt, .. } => out.push_str(&image_label(alt)),
            IrInline::SoftBreak | IrInline::HardBreak => out.push(' '),
            IrInline::FootnoteRef(_) => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_date_accepts_only_yyyy_mm_dd_prefix() {
        let meta = |d: &str| DocumentMeta {
            date: Some(d.into()),
            ..DocumentMeta::default()
        };
        assert_eq!(meta("2026-12-11").iso_date().as_deref(), Some("2026-12-11"));
        assert_eq!(
            meta("2026-12-11T10:00:00Z").iso_date().as_deref(),
            Some("2026-12-11")
        );
        assert_eq!(meta("11/12/2026").iso_date(), None);
        assert_eq!(meta("ontem").iso_date(), None);
    }

    #[test]
    fn plain_text_flattens_formatting_and_labels_images() {
        let inlines = vec![
            IrInline::Strong(vec![IrInline::Text("a".into())]),
            IrInline::SoftBreak,
            IrInline::Link {
                url: "https://x.dev".into(),
                content: vec![IrInline::Code("b".into())],
            },
            IrInline::FootnoteRef("n".into()),
            IrInline::Image {
                url: "x.png".into(),
                alt: " logo ".into(),
            },
        ];
        assert_eq!(plain_text(&inlines), "a b[imagem: logo]");
        assert_eq!(image_label("  "), "[imagem]");
    }

    #[test]
    fn display_title_prefers_frontmatter_then_first_h1() {
        let mut ir = DocumentIr {
            blocks: vec![IrBlock::Heading {
                level: 1,
                inlines: vec![IrInline::Text("Corpo".into())],
            }],
            ..DocumentIr::default()
        };
        assert!(ir.body_opens_with_title());
        assert_eq!(ir.display_title().as_deref(), Some("Corpo"));
        ir.meta.title = Some("Frontmatter".into());
        assert_eq!(ir.display_title().as_deref(), Some("Frontmatter"));
    }
}
