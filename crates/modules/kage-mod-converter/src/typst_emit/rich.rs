//! Modelo rico do documento (`RichDoc`): Markdown (GFM) -> árvore com formatação inline, listas
//! aninhadas, links, notas de rodapé e callouts, compartilhada pelos emissores Typst e DOCX.
//!
//! # Por que existe, se já há `DocumentIr`
//!
//! O `DocumentIr` (T03) é achatado de propósito: cada parágrafo, item ou célula é uma `String` de
//! texto puro, sem negrito, ênfase, código inline, links, nem notas de rodapé, e listas não se
//! aninham. Serve ao HTML/TXT, mas um PDF/DOCX que perdesse isso não cumpriria a RFC 04 §3.3.3.
//! Como `ir.rs` e `markdown.rs` ficam fora da área da T13, este módulo lê o mesmo Markdown com o
//! `comrak` e guarda o que o `DocumentIr` descarta. **Os metadados (frontmatter) continuam vindo
//! do `DocumentIr`**, via [`markdown::parse`], para não haver duas leituras do YAML.
//!
//! Nada aqui interpreta conteúdo como código: HTML cru (bloco ou inline) vira texto literal,
//! imagens viram o texto alternativo e URLs só passam adiante pelo filtro [`safe_url`].

use std::collections::BTreeMap;

use comrak::nodes::{AlertType, AstNode, ListType, NodeValue, TableAlignment};
use comrak::{parse_document, Arena, Options};

use crate::{markdown, ConvertError};

/// Profundidade máxima de blocos/inlines aninhados. Além disso o nó vira texto puro, o que protege
/// a recursão dos emissores e o limite de profundidade de *show rules* do Typst (64, e cada nível
/// de lista ou citação consome mais de um) contra uma entrada hostil (`>>>>>>…`). Documentos reais
/// aninham poucos níveis.
pub const MAX_DEPTH: usize = 16;

/// Metadados do frontmatter que os emissores usam.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RichMeta {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub author: Option<String>,
    /// Texto do campo `date`, como veio.
    pub date: Option<String>,
}

impl RichMeta {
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

/// Alinhamento de uma coluna de tabela.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColAlign {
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
    /// Identificador usado pelo tema Typst (`kage_callout(kind: ...)`).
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

/// Um item de lista. `checked` é `Some` só em listas de tarefas.
#[derive(Debug, Clone, PartialEq)]
pub struct RichItem {
    pub checked: Option<bool>,
    pub blocks: Vec<RichBlock>,
}

/// Bloco do documento.
#[derive(Debug, Clone, PartialEq)]
pub enum RichBlock {
    Heading {
        level: u8,
        content: Vec<RichInline>,
    },
    Paragraph(Vec<RichInline>),
    List {
        ordered: bool,
        start: usize,
        items: Vec<RichItem>,
    },
    Table {
        aligns: Vec<ColAlign>,
        header: Vec<Vec<RichInline>>,
        rows: Vec<Vec<Vec<RichInline>>>,
    },
    Code {
        lang: Option<String>,
        code: String,
    },
    Quote(Vec<RichBlock>),
    Callout {
        kind: CalloutKind,
        title: String,
        blocks: Vec<RichBlock>,
    },
    Rule,
}

/// Trecho inline.
#[derive(Debug, Clone, PartialEq)]
pub enum RichInline {
    Text(String),
    Strong(Vec<RichInline>),
    Emphasis(Vec<RichInline>),
    Strike(Vec<RichInline>),
    Code(String),
    Link {
        url: String,
        content: Vec<RichInline>,
    },
    SoftBreak,
    HardBreak,
    /// Referência a uma nota de rodapé; o corpo está em [`RichDoc::footnotes`].
    Footnote(String),
}

/// Documento inteiro.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RichDoc {
    pub meta: RichMeta,
    pub blocks: Vec<RichBlock>,
    /// Corpo das notas de rodapé, por nome.
    pub footnotes: BTreeMap<String, Vec<RichBlock>>,
}

impl RichDoc {
    /// Lê um Markdown (com frontmatter YAML opcional).
    ///
    /// # Erros
    /// [`ConvertError::Parse`] se o frontmatter não puder ser lido pelo `DocumentIr`.
    pub fn from_markdown(input: &str) -> Result<Self, ConvertError> {
        let ir = markdown::parse(input)?;
        let meta = RichMeta {
            title: ir.title.clone(),
            subtitle: ir.frontmatter_str("subtitle").map(str::to_owned),
            author: author_of(&ir),
            date: ir.frontmatter_str("date").map(str::to_owned),
        };

        let arena = Arena::new();
        let root = parse_document(&arena, input, &rich_options());
        let mut builder = Builder::default();
        let blocks = builder.blocks(root, 0);
        Ok(Self {
            meta,
            blocks,
            footnotes: builder.footnotes,
        })
    }

    /// Título para cabeçalho/rodapé: o do frontmatter, senão o do primeiro `# Título`.
    #[must_use]
    pub fn display_title(&self) -> Option<String> {
        if let Some(t) = &self.meta.title {
            return Some(t.clone());
        }
        self.blocks.iter().find_map(|b| match b {
            RichBlock::Heading { level: 1, content } => {
                let t = plain_text(content);
                (!t.trim().is_empty()).then_some(t)
            }
            _ => None,
        })
    }
}

fn author_of(ir: &crate::ir::DocumentIr) -> Option<String> {
    match ir.frontmatter.get("author")? {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Array(items) => {
            let names: Vec<&str> = items.iter().filter_map(|v| v.as_str()).collect();
            (!names.is_empty()).then(|| names.join(", "))
        }
        _ => None,
    }
}

fn rich_options() -> Options<'static> {
    let mut o = Options::default();
    o.extension.strikethrough = true;
    o.extension.table = true;
    o.extension.tasklist = true;
    o.extension.footnotes = true;
    o.extension.autolink = true;
    o.extension.alerts = true;
    // O frontmatter vira um nó `FrontMatter` (ignorado aqui); os metadados vêm do `DocumentIr`.
    o.extension.front_matter_delimiter = Some("---".to_owned());
    o
}

/// Texto puro de uma sequência de inlines (para `alt` de imagens, títulos etc.).
#[must_use]
pub fn plain_text(inlines: &[RichInline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            RichInline::Text(t) | RichInline::Code(t) => out.push_str(t),
            RichInline::Strong(c)
            | RichInline::Emphasis(c)
            | RichInline::Strike(c)
            | RichInline::Link { content: c, .. } => out.push_str(&plain_text(c)),
            RichInline::SoftBreak | RichInline::HardBreak => out.push(' '),
            RichInline::Footnote(_) => {}
        }
    }
    out
}

/// Só deixa passar URLs `http://`, `https://` e `mailto:` (RFC 04 §3.3.3). Qualquer outro
/// esquema (`javascript:`, `file:`, `data:`), âncora ou caminho relativo vira `None` e o link
/// degrada para texto simples. URLs acima de [`MAX_URL_BYTES`] também degradam: o Typst recusa
/// URLs com mais de 8.000 bytes (`Url::new`) e isso derrubaria o PDF inteiro.
#[must_use]
pub fn safe_url(url: &str) -> Option<&str> {
    let url = url.trim();
    if url.len() > MAX_URL_BYTES {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    let allowed = ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme));
    // Sem caracteres de controle: nada de quebra de linha escondida na URL.
    (allowed && !url.chars().any(char::is_control)).then_some(url)
}

/// Tamanho máximo, em bytes, de uma URL de link (bem abaixo do teto de 8.000 do Typst).
pub const MAX_URL_BYTES: usize = 2_000;

/// Caracteres de formatação invisíveis que não têm lugar em texto de documento: controles bidi
/// (U+202A–202E, U+2066–2069, U+200E/F) e de largura zero (U+200B–200D, U+FEFF). Servem para
/// disfarçar texto ("trojan source"); os emissores os descartam.
#[must_use]
pub fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// Limites de um emissor (PDF ou DOCX): impedem saída ilimitada a partir de uma entrada pequena.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmitLimits {
    /// Máximo de nós (blocos + inlines) visitados.
    pub max_nodes: usize,
    /// Máximo de bytes de texto emitidos.
    pub max_bytes: usize,
}

impl Default for EmitLimits {
    fn default() -> Self {
        Self {
            max_nodes: 2_000_000,
            max_bytes: 64 * 1024 * 1024,
        }
    }
}

/// Aviso acrescentado ao documento quando o orçamento estoura.
pub const TRUNCATION_NOTICE: &str =
    "[Documento truncado: o conteúdo excedeu o limite de tamanho do conversor.]";

/// Orçamento em uso. Depois de estourar, todo gasto falha e o emissor para de produzir conteúdo.
#[derive(Debug)]
pub struct Budget {
    limits: EmitLimits,
    nodes: std::cell::Cell<usize>,
    bytes: std::cell::Cell<usize>,
    truncated: std::cell::Cell<bool>,
}

impl Budget {
    #[must_use]
    pub fn new(limits: EmitLimits) -> Self {
        Self {
            limits,
            nodes: std::cell::Cell::new(0),
            bytes: std::cell::Cell::new(0),
            truncated: std::cell::Cell::new(false),
        }
    }

    /// Gasta um nó e `bytes` bytes. `false` = orçamento estourado (o chamador deve parar).
    pub fn spend(&self, bytes: usize) -> bool {
        if self.truncated.get() {
            return false;
        }
        let nodes = self.nodes.get().saturating_add(1);
        let total = self.bytes.get().saturating_add(bytes);
        self.nodes.set(nodes);
        self.bytes.set(total);
        if nodes > self.limits.max_nodes || total > self.limits.max_bytes {
            self.truncated.set(true);
            return false;
        }
        true
    }

    /// `true` se algo foi cortado por falta de orçamento.
    #[must_use]
    pub fn truncated(&self) -> bool {
        self.truncated.get()
    }
}

#[derive(Default)]
struct Builder {
    footnotes: BTreeMap<String, Vec<RichBlock>>,
}

impl Builder {
    fn blocks<'a>(&mut self, parent: &'a AstNode<'a>, depth: usize) -> Vec<RichBlock> {
        let mut out = Vec::new();
        for child in parent.children() {
            self.block(child, depth, &mut out);
        }
        out
    }

    fn block<'a>(&mut self, node: &'a AstNode<'a>, depth: usize, out: &mut Vec<RichBlock>) {
        if depth > MAX_DEPTH {
            let text = flat_text(node);
            if !text.trim().is_empty() {
                out.push(RichBlock::Paragraph(vec![RichInline::Text(text)]));
            }
            return;
        }
        let value = node.data.borrow().value.clone();
        match value {
            NodeValue::Heading(h) => out.push(RichBlock::Heading {
                level: h.level.clamp(1, 6),
                content: self.inlines(node, depth + 1),
            }),
            NodeValue::Paragraph => {
                let content = self.inlines(node, depth + 1);
                if !content.is_empty() {
                    out.push(RichBlock::Paragraph(content));
                }
            }
            NodeValue::CodeBlock(cb) => out.push(RichBlock::Code {
                lang: cb
                    .info
                    .split_whitespace()
                    .next()
                    .map(str::to_owned)
                    .filter(|s| !s.is_empty()),
                code: cb.literal,
            }),
            // HTML cru nunca é interpretado: vira texto literal, linha a linha.
            NodeValue::HtmlBlock(hb) => {
                let mut content = Vec::new();
                for (n, line) in hb.literal.trim_end().lines().enumerate() {
                    if n > 0 {
                        content.push(RichInline::HardBreak);
                    }
                    content.push(RichInline::Text(line.to_owned()));
                }
                if !content.is_empty() {
                    out.push(RichBlock::Paragraph(content));
                }
            }
            NodeValue::ThematicBreak => out.push(RichBlock::Rule),
            NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) => {
                out.push(RichBlock::Quote(self.blocks(node, depth + 1)));
            }
            NodeValue::Alert(alert) => {
                let kind = match alert.alert_type {
                    AlertType::Note => CalloutKind::Note,
                    AlertType::Tip => CalloutKind::Tip,
                    AlertType::Important => CalloutKind::Important,
                    AlertType::Warning => CalloutKind::Warning,
                    AlertType::Caution => CalloutKind::Caution,
                };
                let title = alert
                    .title
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| kind.default_title().to_owned());
                out.push(RichBlock::Callout {
                    kind,
                    title,
                    blocks: self.blocks(node, depth + 1),
                });
            }
            NodeValue::List(list) => {
                let items = node
                    .children()
                    .filter_map(|item| {
                        let checked = match item.data.borrow().value {
                            NodeValue::Item(_) => None,
                            NodeValue::TaskItem(mark) => Some(mark.is_some()),
                            _ => return None,
                        };
                        Some(RichItem {
                            checked,
                            blocks: self.blocks(item, depth + 1),
                        })
                    })
                    .collect();
                out.push(RichBlock::List {
                    ordered: list.list_type == ListType::Ordered,
                    start: list.start.max(1),
                    items,
                });
            }
            NodeValue::Table(table) => {
                let mut header = Vec::new();
                let mut rows = Vec::new();
                for row in node.children() {
                    let is_header = match row.data.borrow().value {
                        NodeValue::TableRow(h) => h,
                        _ => continue,
                    };
                    let cells: Vec<Vec<RichInline>> =
                        row.children().map(|c| self.inlines(c, depth + 2)).collect();
                    if is_header {
                        header = cells;
                    } else {
                        rows.push(cells);
                    }
                }
                let columns = header
                    .len()
                    .max(rows.iter().map(Vec::len).max().unwrap_or(0));
                // Linhas curtas ganham células vazias, para a grade ficar retangular.
                header.resize_with(columns, Vec::new);
                for row in &mut rows {
                    row.resize_with(columns, Vec::new);
                }
                let mut aligns: Vec<ColAlign> = table
                    .alignments
                    .iter()
                    .map(|a| match a {
                        TableAlignment::Center => ColAlign::Center,
                        TableAlignment::Right => ColAlign::Right,
                        TableAlignment::Left | TableAlignment::None => ColAlign::Left,
                    })
                    .collect();
                aligns.resize(columns, ColAlign::Left);
                if columns > 0 {
                    out.push(RichBlock::Table {
                        aligns,
                        header,
                        rows,
                    });
                }
            }
            NodeValue::FootnoteDefinition(def) => {
                let body = self.blocks(node, depth + 1);
                self.footnotes.insert(def.name, body);
            }
            // O frontmatter já foi lido pelo `DocumentIr`; os demais nós não têm equivalente.
            _ => {}
        }
    }

    fn inlines<'a>(&mut self, parent: &'a AstNode<'a>, depth: usize) -> Vec<RichInline> {
        let mut out = Vec::new();
        for child in parent.children() {
            self.inline(child, depth, &mut out);
        }
        out
    }

    fn inline<'a>(&mut self, node: &'a AstNode<'a>, depth: usize, out: &mut Vec<RichInline>) {
        if depth > MAX_DEPTH {
            let text = flat_text(node);
            if !text.is_empty() {
                out.push(RichInline::Text(text));
            }
            return;
        }
        let value = node.data.borrow().value.clone();
        match value {
            NodeValue::Text(t) => out.push(RichInline::Text(t)),
            NodeValue::Code(c) => out.push(RichInline::Code(c.literal)),
            NodeValue::HtmlInline(s) => out.push(RichInline::Text(s)),
            NodeValue::SoftBreak => out.push(RichInline::SoftBreak),
            NodeValue::LineBreak => out.push(RichInline::HardBreak),
            NodeValue::Strong => out.push(RichInline::Strong(self.inlines(node, depth + 1))),
            NodeValue::Emph => out.push(RichInline::Emphasis(self.inlines(node, depth + 1))),
            NodeValue::Strikethrough => out.push(RichInline::Strike(self.inlines(node, depth + 1))),
            NodeValue::Link(link) => out.push(RichInline::Link {
                url: link.url,
                content: self.inlines(node, depth + 1),
            }),
            // Sem imagens no PDF/DOCX (o sandbox não lê arquivos): fica o texto alternativo.
            NodeValue::Image(_) => {
                let alt = plain_text(&self.inlines(node, depth + 1));
                let label = if alt.trim().is_empty() {
                    "[imagem]".to_owned()
                } else {
                    format!("[imagem: {}]", alt.trim())
                };
                out.push(RichInline::Text(label));
            }
            NodeValue::FootnoteReference(r) => out.push(RichInline::Footnote(r.name)),
            // Qualquer outro inline: preserva o texto dos filhos.
            _ => {
                for child in node.children() {
                    self.inline(child, depth + 1, out);
                }
            }
        }
    }
}

/// Texto de um nó e dos seus descendentes, sem recursão (profundidade ilimitada).
fn flat_text<'a>(node: &'a AstNode<'a>) -> String {
    let mut out = String::new();
    for d in node.descendants() {
        match &d.data.borrow().value {
            NodeValue::Text(t) => out.push_str(t),
            NodeValue::Code(c) => out.push_str(&c.literal),
            NodeValue::CodeBlock(cb) => out.push_str(&cb.literal),
            NodeValue::SoftBreak | NodeValue::LineBreak => out.push(' '),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_inline_formatting_links_and_footnotes() {
        let doc = RichDoc::from_markdown(
            "---\ntitle: T\n---\nTexto **forte** e *ênfase* com `cod` e [site](https://x.dev)[^1].\n\n[^1]: Nota.\n",
        )
        .unwrap();
        assert_eq!(doc.meta.title.as_deref(), Some("T"));
        let RichBlock::Paragraph(inlines) = &doc.blocks[0] else {
            panic!("esperava parágrafo, obtido {:?}", doc.blocks[0]);
        };
        assert!(inlines.iter().any(|i| matches!(i, RichInline::Strong(_))));
        assert!(inlines.iter().any(|i| matches!(i, RichInline::Emphasis(_))));
        assert!(inlines
            .iter()
            .any(|i| matches!(i, RichInline::Code(c) if c == "cod")));
        assert!(inlines
            .iter()
            .any(|i| matches!(i, RichInline::Link { url, .. } if url == "https://x.dev")));
        assert!(inlines
            .iter()
            .any(|i| matches!(i, RichInline::Footnote(n) if n == "1")));
        assert!(doc.footnotes.contains_key("1"));
    }

    #[test]
    fn nested_lists_and_tasks_are_preserved() {
        let doc = RichDoc::from_markdown("- a\n  - b\n- [x] feito\n- [ ] aberto\n").unwrap();
        let RichBlock::List { items, .. } = &doc.blocks[0] else {
            panic!("esperava lista");
        };
        assert_eq!(items.len(), 3);
        assert!(items[0]
            .blocks
            .iter()
            .any(|b| matches!(b, RichBlock::List { .. })));
        assert_eq!(items[1].checked, Some(true));
        assert_eq!(items[2].checked, Some(false));
    }

    #[test]
    fn only_http_https_and_mailto_urls_are_safe() {
        assert_eq!(safe_url("https://a.dev/x"), Some("https://a.dev/x"));
        assert_eq!(safe_url("HTTP://a.dev"), Some("HTTP://a.dev"));
        assert_eq!(safe_url("mailto:a@b.dev"), Some("mailto:a@b.dev"));
        assert_eq!(safe_url("javascript:alert(1)"), None);
        assert_eq!(safe_url("file:///etc/passwd"), None);
        assert_eq!(safe_url("data:text/html,x"), None);
        assert_eq!(safe_url("#ancora"), None);
        assert_eq!(safe_url("../x.md"), None);
    }

    #[test]
    fn urls_longer_than_the_limit_are_not_links() {
        let ok = format!("https://x.dev/{}", "a".repeat(MAX_URL_BYTES - 14));
        assert_eq!(ok.len(), MAX_URL_BYTES);
        assert_eq!(safe_url(&ok), Some(ok.as_str()));
        let long = format!("{ok}a");
        assert_eq!(safe_url(&long), None);
    }

    #[test]
    fn budget_stops_spending_after_the_limit() {
        let budget = Budget::new(EmitLimits {
            max_nodes: 3,
            max_bytes: 100,
        });
        assert!(budget.spend(0) && budget.spend(0) && budget.spend(0));
        assert!(!budget.truncated());
        assert!(!budget.spend(0));
        assert!(budget.truncated());
        // Estourado, todo gasto falha.
        assert!(!budget.spend(0));
        let bytes = Budget::new(EmitLimits {
            max_nodes: 10,
            max_bytes: 5,
        });
        assert!(!bytes.spend(6) && bytes.truncated());
    }

    #[test]
    fn iso_date_accepts_only_yyyy_mm_dd_prefix() {
        let meta = |d: &str| RichMeta {
            date: Some(d.into()),
            ..RichMeta::default()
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
    fn deeply_nested_quotes_do_not_overflow_the_stack() {
        let md = format!("{} fundo\n", ">".repeat(3000));
        let doc = RichDoc::from_markdown(&md).unwrap();
        assert!(!doc.blocks.is_empty());
    }
}
