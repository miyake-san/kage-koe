//! Parser Markdown → `DocumentIr` usando `comrak` (GFM) + frontmatter YAML via `serde_yml`.

use std::collections::BTreeMap;

use comrak::nodes::{AstNode, ListType, NodeValue};
use comrak::{parse_document, Arena, Options};
use serde_json::Value;

use crate::ir::{Block, DocumentIr};

/// Extrai o texto inline de um nó (texto/ênfase/código/quebras/HTML inline).
fn inline_text<'a>(node: &'a AstNode<'a>, out: &mut String) {
    match &node.data.borrow().value {
        NodeValue::Text(t) => out.push_str(t.as_ref()),
        NodeValue::Code(c) => out.push_str(c.literal.as_ref()),
        // HTML inline vira texto literal (escapado nos renderizadores = sanitizado).
        NodeValue::HtmlInline(s) => out.push_str(s),
        NodeValue::SoftBreak | NodeValue::LineBreak => out.push(' '),
        _ => {}
    }
    for child in node.children() {
        inline_text(child, out);
    }
}

fn table_row<'a>(node: &'a AstNode<'a>) -> Vec<String> {
    let mut cells = Vec::new();
    for cell in node.children() {
        if let NodeValue::TableCell = cell.data.borrow().value {
            let mut text = String::new();
            inline_text(cell, &mut text);
            cells.push(text.trim().to_string());
        }
    }
    cells
}

fn collect_tasks<'a>(node: &'a AstNode<'a>, out: &mut Vec<(bool, String)>) {
    if let NodeValue::TaskItem(marker) = node.data.borrow().value {
        let mut text = String::new();
        inline_text(node, &mut text);
        let done = marker.is_some(); // Some('x') => marcado
        out.push((done, text));
    }
    for child in node.children() {
        collect_tasks(child, out);
    }
}

/// Converte um nó de bloco em `Block`.
fn comp_block<'a>(node: &'a AstNode<'a>) -> Option<Block> {
    let value = &node.data.borrow().value;
    match value {
        NodeValue::Heading(h) => {
            let mut text = String::new();
            inline_text(node, &mut text);
            Some(Block::Heading {
                level: h.level,
                text,
            })
        }
        NodeValue::Paragraph => {
            let mut text = String::new();
            inline_text(node, &mut text);
            let text = text.trim().to_string();
            if text.is_empty() {
                None
            } else {
                Some(Block::Paragraph { text })
            }
        }
        NodeValue::CodeBlock(cb) => Some(Block::Code {
            lang: cb
                .info
                .split_whitespace()
                .next()
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty()),
            code: cb.literal.clone(),
        }),
        NodeValue::ThematicBreak => Some(Block::ThematicBreak),
        NodeValue::BlockQuote => {
            let mut text = String::new();
            inline_text(node, &mut text);
            Some(Block::Blockquote { text })
        }
        NodeValue::HtmlBlock(hb) => Some(Block::Paragraph {
            text: hb.literal.clone(),
        }),
        NodeValue::Table(_) => {
            let mut headers = Vec::new();
            let mut rows = Vec::new();
            for child in node.children() {
                match &child.data.borrow().value {
                    NodeValue::TableRow(true) => headers = table_row(child),
                    NodeValue::TableRow(false) => rows.push(table_row(child)),
                    _ => {}
                }
            }
            Some(Block::Table { headers, rows })
        }
        NodeValue::List(list) => {
            let ordered = list.list_type == ListType::Ordered;
            let mut items = Vec::new();
            for child in node.children() {
                if matches!(
                    child.data.borrow().value,
                    NodeValue::Item(_) | NodeValue::TaskItem(_)
                ) {
                    let mut text = String::new();
                    inline_text(child, &mut text);
                    items.push(text);
                }
            }
            if list.is_task_list {
                let mut tasks = Vec::new();
                collect_tasks(node, &mut tasks);
                Some(Block::TaskList { items: tasks })
            } else if ordered {
                Some(Block::OrderedList {
                    items,
                    tight: list.tight,
                })
            } else {
                Some(Block::BulletList {
                    items,
                    tight: list.tight,
                })
            }
        }
        _ => None,
    }
}

/// Parseia Markdown em `DocumentIr`.
pub fn parse(input: &str) -> Result<DocumentIr, crate::ConvertError> {
    let (frontmatter, body) = split_frontmatter(input);
    let arena = Arena::new();
    let options = gfm_options();
    let root = parse_document(&arena, body, &options);

    let mut ir = DocumentIr {
        frontmatter,
        title: None,
        summary: None,
        blocks: Vec::new(),
    };
    ir.title = ir.frontmatter_str("title").map(|s| s.to_string());
    ir.summary = ir
        .frontmatter_str("summary")
        .or_else(|| ir.frontmatter_str("description"))
        .map(|s| s.to_string());

    for child in root.children() {
        if let Some(b) = comp_block(child) {
            ir.blocks.push(b);
        }
    }
    Ok(ir)
}

fn gfm_options() -> Options<'static> {
    let mut o = Options::default();
    o.extension.strikethrough = true;
    o.extension.table = true;
    o.extension.tasklist = true;
    o.extension.footnotes = true;
    o.extension.autolink = true;
    o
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
    (map, &body_rest[bs..])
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

    #[test]
    fn gfm_parses_tables_tasklists_and_frontmatter() {
        let md = "---\ntitle: Relatório\ntags: [a, b]\n---\n# Título\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n- [x] feito\n- [ ] pendente\n\n~~cortado~~\n";
        let ir = parse(md).unwrap();
        assert_eq!(ir.title.as_deref(), Some("Relatório"));
        assert!(ir
            .blocks
            .iter()
            .any(|b| matches!(b, Block::Heading { level: 1, .. })));
        assert!(ir
            .blocks
            .iter()
            .any(|b| matches!(b, Block::Table { headers, .. } if headers.len() == 2)));
        assert!(ir
            .blocks
            .iter()
            .any(|b| matches!(b, Block::TaskList { items } if items.len() == 2)));
    }

    #[test]
    fn no_frontmatter_yields_empty_metadata() {
        let md = "# Sem frontmatter\n\nparágrafo";
        let ir = parse(md).unwrap();
        assert!(ir.title.is_none());
        assert!(ir.frontmatter.is_empty());
        assert!(!ir.blocks.is_empty());
    }
}
