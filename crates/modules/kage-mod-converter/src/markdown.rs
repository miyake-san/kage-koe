//! Parser Markdown → [`DocumentIr`] estruturado (RFC 04 §3.3.1): frontmatter YAML via
//! `serde-saphyr` e corpo GFM via `comrak`, **numa só leitura**. Todos os emissores (Typst, DOCX,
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
/// O frontmatter `---\nyaml\n---` inicial é separado e lido pelo `serde-saphyr`, com orçamento
/// baixo contra entrada hostil (YAML inválido ou acima dos limites vira um frontmatter vazio); o restante é lido uma vez pelo `comrak` com as extensões GFM.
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

    (parse_yaml_map(&yaml), body_rest.get(bs..).unwrap_or(""))
}

/// Teto do texto YAML do frontmatter, em bytes. Acima disso o frontmatter vira vazio sem nem
/// chegar ao parser (o corpo continua sendo lido). Um frontmatter legítimo tem poucas linhas.
const MAX_FRONTMATTER_BYTES: usize = 256 * 1024;

/// Orçamento do `serde-saphyr` para o frontmatter (T35). Os padrões da crate são largos demais
/// (64 MiB de escalares, 1 milhão de eventos, 50 mil aliases): aqui o teto é bem baixo, porque o
/// frontmatter vem de documento de terceiros. Estourar qualquer limite é erro de parse, e erro de
/// parse vira frontmatter vazio.
///
/// As demais opções mantêm o que o `serde_yml` fazia ao ler valores sem tipo: só `true`/`false`
/// (e variantes de caixa) são booleanos (`y`, `yes`, `on` ficam texto), `1_000` e `0755` ficam
/// texto, `<<` é uma chave comum (sem expansão de *merge*) e `.nan`/`.inf` viram `null`.
fn yaml_options() -> serde_saphyr::Options {
    serde_saphyr::options! {
        strict_booleans: true,
        allow_numeric_underscores: false,
        leading_zero_numbers_as_strings: true,
        merge_keys: serde_saphyr::options::MergeKeyPolicy::AsOrdinary,
        non_finite_float_policy: serde_saphyr::options::NonFiniteFloatPolicy::PassThrough,
        budget: serde_saphyr::budget! {
            max_documents: 1,
            max_depth: 24,
            flow_nesting_limit: 24,
            max_events: 20_000,
            max_nodes: 20_000,
            max_aliases: 200,
            max_anchors: 200,
            max_total_scalar_bytes: 256 * 1024,
            max_recorded_anchor_events: 20_000,
            max_recorded_anchor_bytes: 256 * 1024,
            max_merge_keys: 100,
        },
        alias_limits: serde_saphyr::alias_limits! {
            max_total_replayed_events: 20_000,
            max_replay_stack_depth: 24,
            max_alias_expansions_per_anchor: 100,
        },
    }
}

/// Lê o YAML do frontmatter como mapa raiz. Qualquer falha (sintaxe, raiz que não é mapa, chave
/// duplicada, limite do orçamento estourado) devolve o mapa vazio. Chaves que não são texto são
/// ignoradas, e tags (`!!str`, `!custom`) somem, ficando só o valor.
fn parse_yaml_map(yaml: &str) -> BTreeMap<String, Value> {
    if yaml.len() > MAX_FRONTMATTER_BYTES {
        return BTreeMap::new();
    }
    match serde_saphyr::from_str_with_options::<YamlValue>(yaml, yaml_options()) {
        Ok(YamlValue(Value::Object(obj))) => obj.into_iter().collect(),
        _ => BTreeMap::new(),
    }
}

/// Valor YAML já convertido em JSON na própria desserialização (sem árvore intermediária).
struct YamlValue(Value);

impl<'de> serde::Deserialize<'de> for YamlValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(YamlVisitor)
    }
}

struct YamlVisitor;

impl<'de> serde::de::Visitor<'de> for YamlVisitor {
    type Value = YamlValue;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("um valor YAML")
    }

    fn visit_bool<E>(self, v: bool) -> Result<YamlValue, E> {
        Ok(YamlValue(Value::Bool(v)))
    }

    fn visit_i64<E>(self, v: i64) -> Result<YamlValue, E> {
        Ok(YamlValue(Value::Number(v.into())))
    }

    fn visit_u64<E>(self, v: u64) -> Result<YamlValue, E> {
        // Acima de `i64::MAX` cai para ponto flutuante, como antes.
        Ok(YamlValue(match i64::try_from(v) {
            Ok(i) => Value::Number(i.into()),
            Err(_) => float_value(v as f64),
        }))
    }

    fn visit_i128<E>(self, v: i128) -> Result<YamlValue, E> {
        Ok(YamlValue(match i64::try_from(v) {
            Ok(i) => Value::Number(i.into()),
            Err(_) => float_value(v as f64),
        }))
    }

    fn visit_u128<E>(self, v: u128) -> Result<YamlValue, E> {
        Ok(YamlValue(match i64::try_from(v) {
            Ok(i) => Value::Number(i.into()),
            Err(_) => float_value(v as f64),
        }))
    }

    fn visit_f64<E>(self, v: f64) -> Result<YamlValue, E> {
        Ok(YamlValue(float_value(v)))
    }

    fn visit_str<E>(self, v: &str) -> Result<YamlValue, E> {
        Ok(YamlValue(Value::String(v.to_owned())))
    }

    fn visit_string<E>(self, v: String) -> Result<YamlValue, E> {
        Ok(YamlValue(Value::String(v)))
    }

    fn visit_unit<E>(self) -> Result<YamlValue, E> {
        Ok(YamlValue(Value::Null))
    }

    fn visit_none<E>(self) -> Result<YamlValue, E> {
        Ok(YamlValue(Value::Null))
    }

    fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<YamlValue, D::Error> {
        d.deserialize_any(YamlVisitor)
    }

    fn visit_newtype_struct<D: serde::Deserializer<'de>>(
        self,
        d: D,
    ) -> Result<YamlValue, D::Error> {
        d.deserialize_any(YamlVisitor)
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<YamlValue, A::Error> {
        let mut items = Vec::new();
        while let Some(YamlValue(v)) = seq.next_element()? {
            items.push(v);
        }
        Ok(YamlValue(Value::Array(items)))
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<YamlValue, A::Error> {
        let mut obj = serde_json::Map::new();
        while let Some(YamlKey(key)) = map.next_key()? {
            // O valor é sempre consumido, mesmo quando a chave é descartada.
            let YamlValue(v) = map.next_value()?;
            if let Some(key) = key {
                obj.insert(key, v);
            }
        }
        Ok(YamlValue(Value::Object(obj)))
    }
}

/// Número JSON de um `f64`; `NaN` e infinitos viram `null` (JSON não os representa).
fn float_value(f: f64) -> Value {
    serde_json::Number::from_f64(f)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

/// Chave de mapa: só texto é aceito; qualquer outra (número, booleano, nulo, lista, mapa) é lida
/// e descartada, e o par inteiro é ignorado.
struct YamlKey(Option<String>);

impl<'de> serde::Deserialize<'de> for YamlKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Uma chave composta (lista/mapa) passa pelo mesmo visitor, que a consome inteira.
        match <YamlValue as serde::Deserialize>::deserialize(d)?.0 {
            Value::String(s) => Ok(YamlKey(Some(s))),
            _ => Ok(YamlKey(None)),
        }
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

    // ---- Frontmatter YAML (T35): comportamento preservado e entrada hostil ----

    /// Frontmatter lido de um bloco YAML, sem o corpo.
    fn fm(yaml: &str) -> BTreeMap<String, Value> {
        parse(&format!("---\n{yaml}\n---\ncorpo\n"))
            .unwrap()
            .frontmatter
    }

    /// Tempo máximo aceito para uma entrada hostil (folga enorme sobre o normal, ~ms).
    const HOSTILE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

    #[test]
    fn frontmatter_scalars_lists_and_nested_maps_convert_to_json() {
        let got = fm(concat!(
            "int: 42\n",
            "neg: -7\n",
            "float: 3.5\n",
            "yes: true\n",
            "no: false\n",
            "nada: null\n",
            "til: ~\n",
            "vazio:\n",
            "texto: olá mundo\n",
            "aspas: \"123\"\n",
            "data: 2026-12-16\n",
            "lista: [1, dois, false]\n",
            "bloco:\n  - a\n  - b\n",
            "mapa:\n  x: 1\n  fundo:\n    y: [z]\n",
        ));
        assert_eq!(got["int"], serde_json::json!(42));
        assert_eq!(got["neg"], serde_json::json!(-7));
        assert_eq!(got["float"], serde_json::json!(3.5));
        assert_eq!(got["yes"], Value::Bool(true));
        assert_eq!(got["no"], Value::Bool(false));
        assert_eq!(got["nada"], Value::Null);
        assert_eq!(got["til"], Value::Null);
        assert_eq!(got["vazio"], Value::Null);
        assert_eq!(got["texto"], serde_json::json!("olá mundo"));
        assert_eq!(got["aspas"], serde_json::json!("123"));
        assert_eq!(got["data"], serde_json::json!("2026-12-16"));
        assert_eq!(got["lista"], serde_json::json!([1, "dois", false]));
        assert_eq!(got["bloco"], serde_json::json!(["a", "b"]));
        assert_eq!(
            got["mapa"],
            serde_json::json!({"x": 1, "fundo": {"y": ["z"]}})
        );
    }

    #[test]
    fn frontmatter_integer_above_i64_becomes_a_float() {
        let got = fm("grande: 18446744073709551615");
        assert_eq!(
            got["grande"],
            serde_json::json!(18_446_744_073_709_551_615_f64)
        );
    }

    #[test]
    fn frontmatter_untyped_scalars_follow_the_core_schema_like_before() {
        // Mesmas leituras do `serde_yml`: só `true`/`false` são booleanos, sem separador `_`,
        // sem octal legado, `<<` é chave comum e não finitos viram `null`.
        let got = fm(concat!(
            "a: y\nb: yes\nc: on\nd: No\ne: True\nf: FALSE\n",
            "g: 1_000\nh: 0755\ni: 0x1F\nj: 0o17\nk: 1e3\n",
            "<<: {x: 1}\n",
            "n1: .nan\nn2: .inf\nn3: -.inf\n",
        ));
        for (k, v) in [("a", "y"), ("b", "yes"), ("c", "on"), ("d", "No")] {
            assert_eq!(got[k], Value::String(v.into()), "{k}");
        }
        assert_eq!(got["e"], Value::Bool(true));
        assert_eq!(got["f"], Value::Bool(false));
        assert_eq!(got["g"], serde_json::json!("1_000"));
        assert_eq!(got["h"], serde_json::json!("0755"));
        assert_eq!(got["i"], serde_json::json!(31));
        assert_eq!(got["j"], serde_json::json!(15));
        assert_eq!(got["k"], serde_json::json!(1000.0));
        assert_eq!(got["<<"], serde_json::json!({"x": 1}));
        assert!(!got.contains_key("x"), "o merge não deve expandir");
        for k in ["n1", "n2", "n3"] {
            assert_eq!(got[k], Value::Null, "{k}");
        }
    }

    #[test]
    fn frontmatter_non_text_keys_are_ignored() {
        let got = fm("1: um\ntrue: sim\n~: nulo\n? [a, b]\n: composta\n? {k: v}\n: mapa\nok: fica\ninterno:\n  2: x\n  bom: y\n");
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got["ok"], serde_json::json!("fica"));
        assert_eq!(got["interno"], serde_json::json!({"bom": "y"}));
    }

    #[test]
    fn frontmatter_tags_become_the_bare_value() {
        let got = fm("a: !!str texto\nb: !custom valor\nc: !custom [1, 2]\nd: !custom {k: v}\ne: !!int 5\nf: !!str 12\n");
        assert_eq!(got["a"], serde_json::json!("texto"));
        assert_eq!(got["b"], serde_json::json!("valor"));
        assert_eq!(got["c"], serde_json::json!([1, 2]));
        assert_eq!(got["d"], serde_json::json!({"k": "v"}));
        assert_eq!(got["e"], serde_json::json!(5));
        assert_eq!(got["f"], serde_json::json!("12"));
    }

    #[test]
    fn invalid_or_non_mapping_frontmatter_yields_empty_frontmatter() {
        for yaml in [
            "titulo: [aberto",
            "a: b: c: d",
            "- só\n- lista",
            "apenas texto",
            "a: b\n\tc: d",
            "titulo: \"sem fechar",
            "a: *sem_ancora",
            "a: 1\na: 2",
        ] {
            let ir = parse(&format!("---\n{yaml}\n---\ncorpo\n")).unwrap();
            assert!(ir.frontmatter.is_empty(), "{yaml:?} → {:?}", ir.frontmatter);
            assert_eq!(ir.blocks, vec![IrBlock::Paragraph(vec![text("corpo")])]);
        }
    }

    #[test]
    fn hostile_frontmatter_deeply_nested_flow_is_empty_and_fast() {
        let started = std::time::Instant::now();
        for depth in [100, 10_000, 100_000] {
            let yaml = format!("k: {}{}", "[".repeat(depth), "]".repeat(depth));
            assert!(fm(&yaml).is_empty(), "profundidade {depth}");
        }
        assert!(
            started.elapsed() < HOSTILE_DEADLINE,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn hostile_frontmatter_deeply_nested_block_is_empty_and_fast() {
        let started = std::time::Instant::now();
        let mut yaml = String::new();
        for i in 0..500 {
            yaml.push_str(&" ".repeat(i));
            yaml.push_str("k:\n");
        }
        assert!(yaml.len() < MAX_FRONTMATTER_BYTES);
        assert!(fm(&yaml).is_empty());
        let seq: String = (0..500).map(|i| format!("{}-\n", " ".repeat(i))).collect();
        assert!(seq.len() < MAX_FRONTMATTER_BYTES);
        assert!(fm(&seq).is_empty());
        assert!(
            started.elapsed() < HOSTILE_DEADLINE,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn hostile_frontmatter_billion_laughs_is_empty_and_fast() {
        let started = std::time::Instant::now();
        let mut yaml = String::from("a0: &a0 [lol, lol, lol, lol, lol, lol, lol, lol, lol]\n");
        for i in 1..=9 {
            let refs = vec![format!("*a{}", i - 1); 9].join(", ");
            yaml.push_str(&format!("a{i}: &a{i} [{refs}]\n"));
        }
        // 9^9 ≈ 387 milhões de folhas se alguém expandisse tudo.
        let ir = parse(&format!("---\n{yaml}---\ncorpo\n")).unwrap();
        assert!(ir.frontmatter.is_empty(), "{} chaves", ir.frontmatter.len());
        assert!(
            started.elapsed() < HOSTILE_DEADLINE,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn hostile_frontmatter_many_aliases_is_empty_and_fast() {
        let started = std::time::Instant::now();
        let mut yaml = String::from("base: &b valor\nlista:\n");
        for _ in 0..20_000 {
            yaml.push_str("  - *b\n");
        }
        assert!(yaml.len() < MAX_FRONTMATTER_BYTES);
        assert!(fm(&yaml).is_empty());
        assert!(
            started.elapsed() < HOSTILE_DEADLINE,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn hostile_frontmatter_multi_mib_scalar_is_empty_and_fast() {
        let started = std::time::Instant::now();
        let big = "x".repeat(8 * 1024 * 1024);
        assert!(fm(&format!("k: {big}")).is_empty());
        assert!(fm(&format!("k: \"{big}\"")).is_empty());
        assert!(fm(&format!("k: |\n  {big}")).is_empty());
        // Um escalar de tamanho razoável continua passando.
        let ok = "y".repeat(10 * 1024);
        assert_eq!(fm(&format!("k: {ok}"))["k"], Value::String(ok));
        assert!(
            started.elapsed() < HOSTILE_DEADLINE,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn hostile_frontmatter_many_small_entries_is_empty_and_fast() {
        let started = std::time::Instant::now();
        // Abaixo do teto de bytes, mas acima do de nós: 20 mil entradas = 40 mil nós.
        let yaml: String = (0..20_000).map(|i| format!("k{i}: 1\n")).collect();
        assert!(yaml.len() < MAX_FRONTMATTER_BYTES);
        assert!(fm(&yaml).is_empty());
        assert!(
            started.elapsed() < HOSTILE_DEADLINE,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn hostile_frontmatter_duplicate_keys_never_panic() {
        let ir = parse("---\na: 1\na: 2\nb: 3\n---\ncorpo\n").unwrap();
        // Vazio (como o parser antigo) ou o último valor: nunca pânico nem mistura.
        assert!(
            ir.frontmatter.is_empty() || ir.frontmatter.get("a") == Some(&serde_json::json!(2)),
            "{:?}",
            ir.frontmatter
        );
        assert_eq!(ir.blocks, vec![IrBlock::Paragraph(vec![text("corpo")])]);
    }

    #[test]
    fn hostile_frontmatter_invalid_bytes_never_panic() {
        // `&str` já é UTF-8 válido: bytes inválidos chegam pela decodificação com perda.
        let raw: &[u8] =
            b"---\ntitle: ok\nbad: \xff\xfe\xc0\xaf\x80\n\x00\x01\x07\x1b[31m: x\n---\ncorpo\n";
        let lossy = String::from_utf8_lossy(raw).into_owned();
        let ir = parse(&lossy).unwrap();
        // Caractere de controle no YAML é erro de parse → frontmatter vazio, corpo intacto.
        assert!(ir.frontmatter.is_empty(), "{:?}", ir.frontmatter);
        assert_eq!(ir.blocks, vec![IrBlock::Paragraph(vec![text("corpo")])]);
        for yaml in [
            "k: \u{0}",
            "k: \u{1b}[2J",
            "k: \u{feff}x",
            "\u{feff}k: v",
            "k: \u{fffd}\u{fffd}",
            "k: \u{202e}texto",
        ] {
            let _ = fm(yaml); // só não pode dar pânico
        }
        assert_eq!(fm("k: \u{fffd}")["k"], serde_json::json!("\u{fffd}"));
    }

    #[test]
    fn oversized_frontmatter_is_dropped_but_the_body_is_kept() {
        let yaml = format!("k: {}\n", "x ".repeat(MAX_FRONTMATTER_BYTES));
        let ir = parse(&format!("---\n{yaml}---\n# Título\n")).unwrap();
        assert!(ir.frontmatter.is_empty());
        assert!(ir
            .blocks
            .iter()
            .any(|b| matches!(b, IrBlock::Heading { level: 1, .. })));
    }
}
