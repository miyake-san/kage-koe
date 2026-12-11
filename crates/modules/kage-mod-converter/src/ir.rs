//! `DocumentIr`: representação intermediária (própria) do Markdown, independente do comrak,
//! consumida pelos renderizadores (HTML/TXT). O Typst (T04) também lerá este IR.

use std::collections::BTreeMap;

use serde_json::Value;

/// Blocos de nível de documento.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph {
        text: String,
    },
    BulletList {
        items: Vec<String>,
        tight: bool,
    },
    OrderedList {
        items: Vec<String>,
        tight: bool,
    },
    TaskList {
        items: Vec<(bool, String)>,
    },
    Code {
        lang: Option<String>,
        code: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Blockquote {
        text: String,
    },
    ThematicBreak,
}

/// Documento inteiro: frontmatter (YAML) + título + blocos.
#[derive(Debug, Clone, Default)]
pub struct DocumentIr {
    pub frontmatter: BTreeMap<String, Value>,
    /// Frontmatter `title`, se houver.
    pub title: Option<String>,
    /// Frontmatter `summary`/`description`, se houver.
    pub summary: Option<String>,
    pub blocks: Vec<Block>,
}

impl DocumentIr {
    pub fn frontmatter_str(&self, key: &str) -> Option<&str> {
        self.frontmatter.get(key).and_then(Value::as_str)
    }
}
