//! Parser Markdown → [`DocumentIr`] estruturado (RFC 04 §3.3.1): frontmatter YAML via
//! `serde_yml` e corpo GFM via `comrak`, **numa só leitura**. Todos os emissores (Typst, DOCX,
//! HTML, TXT) consomem a árvore produzida aqui; nenhum outro módulo chama o `comrak`.
//!
//! Nada aqui interpreta conteúdo como código: HTML cru (bloco ou inline) vira texto literal,
//! imagens guardam só o destino e o texto alternativo, e URLs seguem como vieram (cada emissor
//! as filtra com [`crate::emit::safe_url`]). A árvore não passa de [`MAX_DEPTH`] níveis.

use std::collections::BTreeMap;

use comrak::nodes::{AlertType, AstNode, ListType, NodeValue, TableAlignment};
use comrak::{parse_document, Arena, Options};
use serde_json::Value;

use crate::ir::{
    plain_text, CalloutKind, ColumnAlign, DocumentIr, DocumentMeta, IrBlock, IrInline, ListItem,
    MAX_DEPTH,
};

/// Parseia Markdown (com frontmatter YAML opcional) em [`DocumentIr`].
///
/// O frontmatter `---\nyaml\n---` inicial é separado e lido pelo `serde_yml` (YAML inválido
/// vira um frontmatter vazio); o restante é lido uma vez pelo `comrak` com as extensões GFM.
///
/// # Erros
/// Hoje nenhum: Markdown não tem erro de sintaxe e YAML inválido é ignorado. O `Result` fica para
/// leitores futuros (por exemplo um frontmatter obrigatório).
pub fn parse(input: &str) -> Result<DocumentIr, crate::ConvertError> {
    let (frontmatter, body) = split_frontmatter(input);
    let meta = meta_of(&frontmatter);

    let arena = Arena::new();
    let root = parse_document(&arena, body, &gfm_options());
    let mut builder = Builder::default();
    let blocks = builder.blocks(root, 0);
    Ok(DocumentIr {
        frontmatter,
        meta,
        blocks,
        footnotes: builder.footnotes,
    })
}

/// Extensões GFM do `comrak` (RFC 04 §3.3.1). O frontmatter já foi separado antes, então o
/// `front_matter_delimiter` fica desligado.
fn gfm_options() -> Options<'static> {
    let mut o = Options::default();
    o.extension.strikethrough = true;
    o.extension.table = true;
    o.extension.tasklist = true;
    o.extension.footnotes = true;
    o.extension.autolink = true;
    o.extension.alerts = true;
    o
}

fn meta_of(frontmatter: &BTreeMap<String, Value>) -> DocumentMeta {
    let text = |key: &str| {
        frontmatter
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    DocumentMeta {
        title: text("title"),
        subtitle: text("subtitle"),
        author: author_of(frontmatter),
        date: text("date"),
        summary: text("summary").or_else(|| text("description")),
    }
}

fn author_of(frontmatter: &BTreeMap<String, Value>) -> Option<String> {
    match frontmatter.get("author")? {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => {
            let names: Vec<&str> = items.iter().filter_map(|v| v.as_str()).collect();
            (!names.is_empty()).then(|| names.join(", "))
        }
        _ => None,
    }
}

/// Monta a árvore a partir da AST do `comrak`, guardando os corpos das notas de rodapé à parte.
#[derive(Default)]
struct Builder {
    footnotes: BTreeMap<String, Vec<IrBlock>>,
}

impl Builder {
    fn blocks<'a>(&mut self, parent: &'a AstNode<'a>, depth: usize) -> Vec<IrBlock> {
        let mut out = Vec::new();
        for child in parent.children() {
            self.block(child, depth, &mut out);
        }
        out
    }

    fn block<'a>(&mut self, node: &'a AstNode<'a>, depth: usize, out: &mut Vec<IrBlock>) {
        if depth > MAX_DEPTH {
            let text = flat_text(node);
            if !text.trim().is_empty() {
                out.push(IrBlock::Paragraph(vec![IrInline::Text(text)]));
            }
            return;
        }
        let value = node.data.borrow().value.clone();
        match value {
            NodeValue::Heading(h) => out.push(IrBlock::Heading {
                level: h.level.clamp(1, 6),
                inlines: self.inlines(node, depth + 1),
            }),
            NodeValue::Paragraph => {
                let content = self.inlines(node, depth + 1);
                if !content.is_empty() {
                    out.push(IrBlock::Paragraph(content));
                }
            }
            NodeValue::CodeBlock(cb) => out.push(IrBlock::CodeBlock {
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
                        content.push(IrInline::HardBreak);
                    }
                    content.push(IrInline::Text(line.to_owned()));
                }
                if !content.is_empty() {
                    out.push(IrBlock::Paragraph(content));
                }
            }
            NodeValue::ThematicBreak => out.push(IrBlock::ThematicBreak),
            NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) => {
                out.push(IrBlock::BlockQuote(self.blocks(node, depth + 1)));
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
                out.push(IrBlock::Callout {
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
                        Some(ListItem {
                            checked,
                            blocks: self.blocks(item, depth + 1),
                        })
                    })
                    .collect();
                out.push(IrBlock::List {
                    ordered: list.list_type == ListType::Ordered,
                    start: list.start.max(1),
                    items,
                });
            }
            NodeValue::Table(table) => {
                let mut headers = Vec::new();
                let mut rows = Vec::new();
                for row in node.children() {
                    let is_header = match row.data.borrow().value {
                        NodeValue::TableRow(h) => h,
                        _ => continue,
                    };
                    let cells: Vec<Vec<IrInline>> =
                        row.children().map(|c| self.inlines(c, depth + 2)).collect();
                    if is_header {
                        headers = cells;
                    } else {
                        rows.push(cells);
                    }
                }
                let columns = headers
                    .len()
                    .max(rows.iter().map(Vec::len).max().unwrap_or(0));
                // Linhas curtas ganham células vazias, para a grade ficar retangular.
                headers.resize_with(columns, Vec::new);
                for row in &mut rows {
                    row.resize_with(columns, Vec::new);
                }
                let mut alignments: Vec<ColumnAlign> = table
                    .alignments
                    .iter()
                    .map(|a| match a {
                        TableAlignment::Center => ColumnAlign::Center,
                        TableAlignment::Right => ColumnAlign::Right,
                        TableAlignment::Left | TableAlignment::None => ColumnAlign::Left,
                    })
                    .collect();
                alignments.resize(columns, ColumnAlign::Left);
                if columns > 0 {
                    out.push(IrBlock::Table {
                        alignments,
                        headers,
                        rows,
                    });
                }
            }
            NodeValue::FootnoteDefinition(def) => {
                let body = self.blocks(node, depth + 1);
                self.footnotes.insert(def.name, body);
            }
            // Os demais nós de bloco não têm equivalente no IR.
            _ => {}
        }
    }

    fn inlines<'a>(&mut self, parent: &'a AstNode<'a>, depth: usize) -> Vec<IrInline> {
        let mut out = Vec::new();
        for child in parent.children() {
            self.inline(child, depth, &mut out);
        }
        out
    }

    fn inline<'a>(&mut self, node: &'a AstNode<'a>, depth: usize, out: &mut Vec<IrInline>) {
        if depth > MAX_DEPTH {
            let text = flat_text(node);
            if !text.is_empty() {
                out.push(IrInline::Text(text));
            }
            return;
        }
        let value = node.data.borrow().value.clone();
        match value {
            NodeValue::Text(t) => out.push(IrInline::Text(t)),
            NodeValue::Code(c) => out.push(IrInline::Code(c.literal)),
            NodeValue::HtmlInline(s) => out.push(IrInline::Text(s)),
            NodeValue::SoftBreak => out.push(IrInline::SoftBreak),
            NodeValue::LineBreak => out.push(IrInline::HardBreak),
            NodeValue::Strong => out.push(IrInline::Strong(self.inlines(node, depth + 1))),
            NodeValue::Emph => out.push(IrInline::Emphasis(self.inlines(node, depth + 1))),
            NodeValue::Strikethrough => {
                out.push(IrInline::Strikethrough(self.inlines(node, depth + 1)));
            }
            NodeValue::Link(link) => out.push(IrInline::Link {
                url: link.url,
                content: self.inlines(node, depth + 1),
            }),
            NodeValue::Image(link) => {
                let alt = plain_text(&self.inlines(node, depth + 1));
                out.push(IrInline::Image { url: link.url, alt });
            }
            NodeValue::FootnoteReference(r) => out.push(IrInline::FootnoteRef(r.name)),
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

/// Separa um frontmatter `---\nyaml\n---` inicial do corpo.
fn split_frontmatter(input: &str) -> (BTreeMap<String, Value>, &str) {
    fn empty(input: &str) -> (BTreeMap<String, Value>, &str) {
        (BTreeMap::new(), input)
    }
    let Some(rest) = input.strip_prefix("---") else {
        return empty(input);
    };
    let first = rest.as_bytes().first();
    if first != Some(&b'\n') && !rest.starts_with("\r\n") {
        return empty(input);
    }
    let body_rest = rest.strip_prefix("\r\n").unwrap_or(&rest[1..]);

    let mut yaml = String::new();
    let mut offset = 0usize;
    let mut body_start = None;
    while offset <= body_rest.len() {
        let line_rest = &body_rest[offset..];
        let nl = line_rest
            .find('\n')
            .map(|p| offset + p)
            .unwrap_or(body_rest.len());
        let line = &body_rest[offset..nl];
        if line.trim_end_matches('\r').trim() == "---" {
            body_start = Some(nl + 1);
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
        if nl >= body_rest.len() {
            break;
        }
        offset = nl + 1;
    }
    let Some(bs) = body_start else {
        return empty(input);
    };

    let map = serde_yml::from_str::<serde_yml::Mapping>(&yaml)
        .map(|m| {
            let mut out = BTreeMap::new();
            for (k, v) in m {
                if let Some(key) = k.as_str() {
                    out.insert(key.to_string(), yaml_value_to_json(&v));
                }
            }
            out
        })
        .unwrap_or_default();
    (map, body_rest.get(bs..).unwrap_or(""))
}

fn yaml_value_to_json(v: &serde_yml::Value) -> Value {
    match v {
        serde_yml::Value::String(s) => Value::String(s.clone()),
        serde_yml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Number(i.into())
            } else {
                serde_json::Number::from_f64(n.as_f64().unwrap_or(0.0))
                    .map(Value::Number)
                    .unwrap_or(Value::Null)
            }
        }
        serde_yml::Value::Bool(b) => Value::Bool(*b),
        serde_yml::Value::Null => Value::Null,
        serde_yml::Value::Sequence(seq) => {
            Value::Array(seq.iter().map(yaml_value_to_json).collect())
        }
        serde_yml::Value::Mapping(map) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map {
                if let Some(key) = k.as_str() {
                    obj.insert(key.to_string(), yaml_value_to_json(v));
                }
            }
            Value::Object(obj)
        }
        serde_yml::Value::Tagged(t) => yaml_value_to_json(&t.value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> IrInline {
        IrInline::Text(s.to_owned())
    }

    #[test]
    fn gfm_parses_tables_tasklists_and_frontmatter() {
        let md = "---\ntitle: Relatório\ntags: [a, b]\n---\n# Título\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n- [x] feito\n- [ ] pendente\n\n~~cortado~~\n";
        let ir = parse(md).unwrap();
        assert_eq!(ir.meta.title.as_deref(), Some("Relatório"));
        assert_eq!(
            ir.frontmatter.get("tags"),
            Some(&serde_json::json!(["a", "b"]))
        );
        assert!(ir
            .blocks
            .iter()
            .any(|b| matches!(b, IrBlock::Heading { level: 1, .. })));
        assert!(ir
            .blocks
            .iter()
            .any(|b| matches!(b, IrBlock::Table { headers, .. } if headers.len() == 2)));
        assert!(ir.blocks.iter().any(|b| matches!(
            b,
            IrBlock::List { items, .. }
                if items.len() == 2
                    && items[0].checked == Some(true)
                    && items[1].checked == Some(false)
        )));
        assert!(ir.blocks.iter().any(|b| matches!(
            b,
            IrBlock::Paragraph(i) if matches!(&i[..], [IrInline::Strikethrough(_)])
        )));
    }

    #[test]
    fn no_frontmatter_yields_empty_metadata() {
        let md = "# Sem frontmatter\n\nparágrafo";
        let ir = parse(md).unwrap();
        assert!(ir.meta.title.is_none());
        assert!(ir.frontmatter.is_empty());
        assert!(!ir.blocks.is_empty());
    }

    #[test]
    fn frontmatter_fields_fill_the_metadata() {
        let md = "---\ntitle: T\nsubtitle: S\nauthor: [Ana, Bruno]\ndate: 2026-12-16\ndescription: D\n---\ncorpo\n";
        let meta = parse(md).unwrap().meta;
        assert_eq!(
            meta,
            DocumentMeta {
                title: Some("T".into()),
                subtitle: Some("S".into()),
                author: Some("Ana, Bruno".into()),
                date: Some("2026-12-16".into()),
                summary: Some("D".into()),
            }
        );
        // O YAML não vaza para o corpo.
        let ir = parse(md).unwrap();
        assert_eq!(ir.blocks, vec![IrBlock::Paragraph(vec![text("corpo")])]);
    }

    #[test]
    fn frontmatter_closing_at_end_of_input_does_not_panic() {
        // Antes da T27, `---` final sem quebra de linha fatiava além do fim da string (pânico).
        let ir = parse("---\ntitle: Só frontmatter\n---").unwrap();
        assert_eq!(ir.meta.title.as_deref(), Some("Só frontmatter"));
        assert!(ir.blocks.is_empty());
    }

    #[test]
    fn keeps_inline_formatting_links_images_and_footnotes() {
        let ir = parse(
            "---\ntitle: T\n---\nTexto **forte** e *ênfase* com `cod`, ~~x~~, [site](https://x.dev) e ![alt *a*](i.png)[^1].\n\n[^1]: Nota.\n",
        )
        .unwrap();
        let IrBlock::Paragraph(inlines) = &ir.blocks[0] else {
            panic!("esperava parágrafo, obtido {:?}", ir.blocks[0]);
        };
        assert!(inlines.contains(&IrInline::Strong(vec![text("forte")])));
        assert!(inlines.contains(&IrInline::Emphasis(vec![text("ênfase")])));
        assert!(inlines.contains(&IrInline::Code("cod".into())));
        assert!(inlines.contains(&IrInline::Strikethrough(vec![text("x")])));
        assert!(inlines.contains(&IrInline::Link {
            url: "https://x.dev".into(),
            content: vec![text("site")],
        }));
        assert!(inlines.contains(&IrInline::Image {
            url: "i.png".into(),
            alt: "alt a".into(),
        }));
        assert!(inlines.contains(&IrInline::FootnoteRef("1".into())));
        assert_eq!(
            ir.footnotes.get("1"),
            Some(&vec![IrBlock::Paragraph(vec![text("Nota.")])])
        );
    }

    #[test]
    fn nested_lists_tasks_and_start_number_are_preserved() {
        let ir = parse("- a\n  - b\n- [x] feito\n- [ ] aberto\n\n7. sete\n8. oito\n").unwrap();
        let IrBlock::List {
            ordered: false,
            items,
            ..
        } = &ir.blocks[0]
        else {
            panic!("esperava lista não ordenada: {:?}", ir.blocks[0]);
        };
        assert_eq!(items.len(), 3);
        assert!(items[0]
            .blocks
            .iter()
            .any(|b| matches!(b, IrBlock::List { .. })));
        assert_eq!(items[0].checked, None);
        assert_eq!(items[1].checked, Some(true));
        assert_eq!(items[2].checked, Some(false));
        assert!(matches!(
            &ir.blocks[1],
            IrBlock::List { ordered: true, start: 7, items } if items.len() == 2
        ));
    }

    #[test]
    fn tables_are_rectangular_and_keep_alignment() {
        let ir = parse("| A | B | C |\n|:-:|--:|---|\n| 1 |\n| 1 | 2 | 3 | 4 |\n").unwrap();
        let IrBlock::Table {
            alignments,
            headers,
            rows,
        } = &ir.blocks[0]
        else {
            panic!("esperava tabela: {:?}", ir.blocks[0]);
        };
        assert_eq!(
            alignments,
            &[ColumnAlign::Center, ColumnAlign::Right, ColumnAlign::Left]
        );
        assert_eq!(headers.len(), 3);
        assert!(rows.iter().all(|r| r.len() == 3));
    }

    #[test]
    fn quotes_callouts_code_rule_and_raw_html_become_blocks() {
        let ir = parse(
            "> citação\n\n> [!TIP]\n> dica\n\n> [!NOTE] Próprio\n> corpo\n\n```rust info\nfn x() {}\n```\n\n---\n\n<div>\ncru\n</div>\n",
        )
        .unwrap();
        assert_eq!(
            ir.blocks,
            vec![
                IrBlock::BlockQuote(vec![IrBlock::Paragraph(vec![text("citação")])]),
                IrBlock::Callout {
                    kind: CalloutKind::Tip,
                    title: "Dica".into(),
                    blocks: vec![IrBlock::Paragraph(vec![text("dica")])],
                },
                IrBlock::Callout {
                    kind: CalloutKind::Note,
                    title: "Próprio".into(),
                    blocks: vec![IrBlock::Paragraph(vec![text("corpo")])],
                },
                IrBlock::CodeBlock {
                    lang: Some("rust".into()),
                    code: "fn x() {}\n".into(),
                },
                IrBlock::ThematicBreak,
                IrBlock::Paragraph(vec![
                    text("<div>"),
                    IrInline::HardBreak,
                    text("cru"),
                    IrInline::HardBreak,
                    text("</div>"),
                ]),
            ]
        );
    }

    #[test]
    fn deeply_nested_quotes_are_cut_at_max_depth() {
        let md = format!("{} fundo\n", ">".repeat(3000));
        let ir = parse(&md).unwrap();
        fn depth(blocks: &[IrBlock]) -> usize {
            blocks
                .iter()
                .map(|b| match b {
                    IrBlock::BlockQuote(inner) => 1 + depth(inner),
                    _ => 1,
                })
                .max()
                .unwrap_or(0)
        }
        assert!(!ir.blocks.is_empty());
        assert!(depth(&ir.blocks) <= MAX_DEPTH + 2, "{}", depth(&ir.blocks));
    }
}
