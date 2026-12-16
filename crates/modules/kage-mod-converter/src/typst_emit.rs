//! Emissor [`DocumentIr`] -> markup Typst -> PDF (RFC 04 §3.3.2; RFC 07, risco #7).
//!
//! # Regra de segurança: conteúdo do usuário nunca vira código Typst
//!
//! O Typst executa código embutido (`#read`, `#import`, `#plugin`, `#eval`…). Este emissor só
//! produz código que ele mesmo escreveu (`#strong[`, `#table(`, `#raw(`…) e coloca o conteúdo do
//! documento em apenas dois lugares:
//!
//! 1. **texto em markup**, sempre por [`escape_typst_text`]: todo caractere ASCII de pontuação
//!    recebe uma barra invertida, então `#`, `$`, `*`, `_`, `<`, `@`, `` ` ``, `\`, `[`, `]`, `/`,
//!    `~`, aspas e `-` viram caracteres literais (`\#`, `\$`…), jamais sintaxe;
//! 2. **literais de string** (`"..."`) em argumentos de função (`#raw("...")`, `#link("...")`,
//!    `kage_callout(title: "...")`), sempre por [`escape_typst_string`], que escapa `\`, `"` e
//!    caracteres de controle.
//!
//! Código (inline e em bloco) usa `#raw("...")`, não crases, então nenhuma sequência de crases no
//! conteúdo consegue fechar o literal. URLs passam por [`safe_url`] (só `http`, `https` e
//! `mailto`). Imagens viram o texto alternativo ([`image_label`]): o PDF não embute arquivos.
//!
//! O tema (`executive-clean`) vem de [`crate::pdf`], o corpo gerado aqui entra no marcador
//! `// @kage-body` por [`crate::pdf::compose`] e a compilação roda no `KageTypstWorld` (em
//! memória, sem rede nem disco). O Typst não limita tempo nem memória: [`markdown_to_pdf`]
//! compila no próprio processo (testes, benchmarks, conteúdo do próprio app), e
//! [`markdown_to_pdf_with`] com [`PdfEngine::Isolated`] compila num worker encerrável, com
//! timeout e limite de memória (é o que o `kage convert` usa).

use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt::Write as _;

use crate::emit::{is_invisible_format, safe_url, Budget, EmitLimits, TRUNCATION_NOTICE};
use crate::ir::{image_label, ColumnAlign, DocumentIr, IrBlock, IrInline, ListItem};
use crate::markdown;
use crate::pdf::{compose, PdfEngine, EXECUTIVE_CLEAN_TEMPLATE};
use crate::ConvertError;

/// Nome do único tema PDF embutido.
pub const DEFAULT_THEME: &str = "executive-clean";

/// Escapa texto para o modo markup do Typst, deixando-o **literal**.
///
/// Todo caractere ASCII de pontuação ganha uma `\` (no Typst, `\` + qualquer caractere que não
/// seja espaço é um escape). Quebras de linha viram espaço (uma quebra solta poderia, no início
/// de linha, formar um marcador de lista/título); caracteres de controle e de formatação
/// invisível (bidi, largura zero: [`is_invisible_format`]) são descartados.
#[must_use]
pub fn escape_typst_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    for c in text.chars() {
        match c {
            '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}' => out.push(' '),
            c if is_invisible_format(c) => {}
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Escapa o conteúdo de um literal de string do Typst (sem as aspas externas).
#[must_use]
pub fn escape_typst_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Literal de string pronto (`"..."`).
fn string_literal(text: &str) -> String {
    format!("\"{}\"", escape_typst_string(text))
}

/// Auxiliares que o corpo usa além das do tema (o tema só tem `kage_callout`).
pub const PRELUDE: &str = "#let kage_quote(body) = block(\n  width: 100%,\n  inset: (left: 11pt, y: 3pt),\n  stroke: (left: 2pt + rgb(\"#d1d5db\")),\n  text(fill: rgb(\"#4b5563\"), body),\n)\n";

/// Gera o corpo Typst do documento (sem o tema), com os limites padrão ([`EmitLimits`]).
#[must_use]
pub fn emit_typst(doc: &DocumentIr) -> String {
    emit_typst_with_limits(doc, EmitLimits::default())
}

/// Como [`emit_typst`], com limites explícitos. Estourado o orçamento, o conteúdo restante é
/// cortado e o documento termina com um aviso em texto, sem pânico nem saída ilimitada.
#[must_use]
pub fn emit_typst_with_limits(doc: &DocumentIr, limits: EmitLimits) -> String {
    let emitter = Emitter {
        doc,
        budget: Budget::new(limits),
        seen_footnotes: RefCell::new(HashSet::new()),
    };
    let mut out = String::from(PRELUDE);
    out.push('\n');

    // Título do frontmatter, quando o corpo não abre com o próprio `# Título`.
    let body_has_title = doc.body_opens_with_title();
    if let Some(title) = doc.meta.title.as_deref().filter(|_| !body_has_title) {
        let _ = writeln!(
            out,
            "#heading(level: 1)[{}]\n",
            escape_typst_text(title.trim())
        );
    }
    let byline: Vec<&str> = [
        doc.meta.subtitle.as_deref(),
        doc.meta.author.as_deref(),
        doc.meta.date.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .collect();
    if !byline.is_empty() {
        let escaped: Vec<String> = byline.iter().map(|s| escape_typst_text(s)).collect();
        let _ = writeln!(
            out,
            "#text(size: 9.5pt, fill: rgb(\"#6b7280\"))[{}]\n",
            escaped.join(" · ")
        );
    }

    out.push_str(&emitter.blocks(&doc.blocks, false));
    out.push('\n');
    if emitter.budget.truncated() {
        let _ = write!(out, "\n{}\n", escape_typst_text(TRUNCATION_NOTICE));
    }
    out
}

/// Converte Markdown em PDF com o tema pedido (`None` = [`DEFAULT_THEME`]), compilando no próprio
/// processo ([`PdfEngine::InProcess`]).
///
/// # Erros
/// - [`ConvertError::Parse`] se o Markdown/frontmatter não puder ser lido;
/// - [`ConvertError::Render`] para tema desconhecido ou falha do motor Typst.
pub fn markdown_to_pdf(markdown: &str, template: Option<&str>) -> Result<Vec<u8>, ConvertError> {
    markdown_to_pdf_with(markdown, template, &PdfEngine::InProcess)
}

/// Como [`markdown_to_pdf`], compilando no motor escolhido (por exemplo um worker isolado, com
/// timeout e limite de memória: [`PdfEngine::Isolated`]).
///
/// # Erros
/// Os de [`markdown_to_pdf`]; no modo isolado, timeout, memória e falha do worker também chegam
/// como [`ConvertError::Render`].
pub fn markdown_to_pdf_with(
    markdown: &str,
    template: Option<&str>,
    engine: &PdfEngine,
) -> Result<Vec<u8>, ConvertError> {
    let theme = match template {
        None | Some(DEFAULT_THEME) => EXECUTIVE_CLEAN_TEMPLATE,
        Some(other) => {
            return Err(ConvertError::Render(format!(
                "tema PDF desconhecido: `{other}` (disponível: `{DEFAULT_THEME}`)"
            )))
        }
    };
    let doc = markdown::parse(markdown)?;
    let source = compose(theme, &emit_typst(&doc));

    // `title` e `date` chegam ao tema por `sys.inputs` (strings, nunca código). A data só vem do
    // frontmatter: sem ela o PDF não tem data, e a mesma entrada gera sempre os mesmos bytes.
    let mut inputs: Vec<(&str, String)> = Vec::new();
    if let Some(title) = doc.display_title() {
        inputs.push(("title", title));
    }
    if let Some(date) = doc.meta.iso_date() {
        inputs.push(("date", date));
    }
    engine
        .render(&source, inputs)
        .map_err(|e| ConvertError::Render(e.to_string()))
}

struct Emitter<'a> {
    doc: &'a DocumentIr,
    budget: Budget,
    /// Notas de rodapé cujo corpo já foi expandido: só a 1ª referência de cada nome o expande
    /// (senão `[^a]` repetido milhares de vezes multiplicaria o corpo).
    seen_footnotes: RefCell<HashSet<String>>,
}

impl Emitter<'_> {
    /// Blocos separados por linha em branco. `in_footnote` impede notas dentro de notas.
    fn blocks(&self, blocks: &[IrBlock], in_footnote: bool) -> String {
        blocks
            .iter()
            .map(|b| self.block(b, in_footnote))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn block(&self, block: &IrBlock, in_footnote: bool) -> String {
        if !self.budget.spend(0) {
            return String::new();
        }
        match block {
            IrBlock::Heading { level, inlines } => format!(
                "#heading(level: {})[{}]",
                (*level).clamp(1, 6),
                self.inlines(inlines, in_footnote)
            ),
            IrBlock::Paragraph(content) => self.inlines(content, in_footnote),
            IrBlock::List {
                ordered,
                start,
                items,
            } => self.list(*ordered, *start, items, in_footnote),
            IrBlock::Table {
                alignments,
                headers,
                rows,
            } => self.table(alignments, headers, rows, in_footnote),
            IrBlock::CodeBlock { lang, code } => {
                let code = code.strip_suffix('\n').unwrap_or(code);
                match lang.as_deref().filter(|l| !l.is_empty()) {
                    Some(lang) => format!(
                        "#raw(block: true, lang: {}, {})",
                        string_literal(lang),
                        string_literal(code)
                    ),
                    None => format!("#raw(block: true, {})", string_literal(code)),
                }
            }
            IrBlock::BlockQuote(blocks) => {
                format!("#kage_quote[\n{}\n]", self.blocks(blocks, in_footnote))
            }
            IrBlock::Callout {
                kind,
                title,
                blocks,
            } => format!(
                "#kage_callout(kind: {}, title: {})[\n{}\n]",
                string_literal(kind.id()),
                string_literal(title),
                self.blocks(blocks, in_footnote)
            ),
            IrBlock::ThematicBreak => {
                "#line(length: 100%, stroke: 0.6pt + rgb(\"#d1d5db\"))".to_owned()
            }
        }
    }

    fn list(&self, ordered: bool, start: usize, items: &[ListItem], in_footnote: bool) -> String {
        let mut out = String::new();
        if ordered {
            let _ = write!(out, "#enum(start: {start},");
        } else {
            out.push_str("#list(");
        }
        for item in items {
            let marker = match item.checked {
                Some(true) => escape_typst_text("[x] "),
                Some(false) => escape_typst_text("[ ] "),
                None => String::new(),
            };
            let _ = write!(
                out,
                "\n  [{marker}{}],",
                self.blocks(&item.blocks, in_footnote)
            );
        }
        out.push_str("\n)");
        out
    }

    fn table(
        &self,
        alignments: &[ColumnAlign],
        headers: &[Vec<IrInline>],
        rows: &[Vec<Vec<IrInline>>],
        in_footnote: bool,
    ) -> String {
        let columns = alignments.len();
        let repeat = |word: &str| vec![word; columns].join(", ");
        let align = alignments
            .iter()
            .map(|a| match a {
                ColumnAlign::Left => "left",
                ColumnAlign::Center => "center",
                ColumnAlign::Right => "right",
            })
            .collect::<Vec<_>>()
            .join(", ");
        let cell = |cell: &[IrInline]| format!("[{}]", self.inlines(cell, in_footnote));
        // Cabeçalho em negrito (o tema só o sombreia).
        let head_cell =
            |cell: &[IrInline]| format!("[#strong[{}]]", self.inlines(cell, in_footnote));

        let mut out = format!(
            "#table(\n  columns: ({},),\n  align: ({},),\n  table.header({}),",
            repeat("auto"),
            align,
            headers
                .iter()
                .map(|c| head_cell(c))
                .collect::<Vec<_>>()
                .join(", ")
        );
        for row in rows {
            let _ = write!(
                out,
                "\n  {},",
                row.iter().map(|c| cell(c)).collect::<Vec<_>>().join(", ")
            );
        }
        out.push_str("\n)");
        out
    }

    fn inlines(&self, inlines: &[IrInline], in_footnote: bool) -> String {
        inlines
            .iter()
            .map(|i| self.inline(i, in_footnote))
            .collect()
    }

    fn inline(&self, inline: &IrInline, in_footnote: bool) -> String {
        let image = match inline {
            IrInline::Image { alt, .. } => image_label(alt),
            _ => String::new(),
        };
        let bytes = match inline {
            IrInline::Text(t) | IrInline::Code(t) => t.len(),
            IrInline::Image { .. } => image.len(),
            _ => 0,
        };
        if !self.budget.spend(bytes) {
            return String::new();
        }
        match inline {
            IrInline::Text(t) => escape_typst_text(t),
            IrInline::Image { .. } => escape_typst_text(&image),
            IrInline::Strong(c) => format!("#strong[{}]", self.inlines(c, in_footnote)),
            IrInline::Emphasis(c) => format!("#emph[{}]", self.inlines(c, in_footnote)),
            IrInline::Strikethrough(c) => format!("#strike[{}]", self.inlines(c, in_footnote)),
            IrInline::Code(code) => format!("#raw({})", string_literal(code)),
            IrInline::Link { url, content } => match safe_url(url) {
                Some(url) => format!(
                    "#link({})[{}]",
                    string_literal(url),
                    self.inlines(content, in_footnote)
                ),
                // Esquema não permitido: o texto fica, o link não.
                None => self.inlines(content, in_footnote),
            },
            IrInline::SoftBreak => " ".to_owned(),
            IrInline::HardBreak => "#linebreak()".to_owned(),
            IrInline::FootnoteRef(name) => match self.doc.footnotes.get(name) {
                Some(body)
                    if !in_footnote && self.seen_footnotes.borrow_mut().insert(name.clone()) =>
                {
                    format!("#footnote[{}]", self.blocks(body, true).trim())
                }
                // Nota dentro de nota, repetida ou sem corpo: mantém a marca como texto.
                _ => {
                    if self.budget.spend(name.len()) {
                        escape_typst_text(&format!("[^{name}]"))
                    } else {
                        String::new()
                    }
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(md: &str) -> String {
        emit_typst(&markdown::parse(md).unwrap())
    }

    #[test]
    fn escape_text_neutralises_every_typst_markup_character() {
        let hostile = "#read(\"/etc/passwd\") #import \"@preview/x\" #plugin(\"a.wasm\") $x$ *b* _i_ <l> @r `c` \\ [a] // c -- ~ = + 1.";
        let escaped = escape_typst_text(hostile);
        // Cada pontuação ASCII vem precedida de `\`: nenhuma pode iniciar sintaxe.
        let mut chars = escaped.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\\' {
                let next = chars.next().expect("barra sem caractere seguinte");
                assert!(next.is_ascii_punctuation(), "escape inválido: \\{next}");
            } else {
                assert!(!c.is_ascii_punctuation(), "pontuação sem escape: {c:?}");
            }
        }
        assert!(escaped.contains("\\#read\\("));
    }

    #[test]
    fn escape_text_drops_bidi_and_zero_width_characters() {
        let invisible = "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{FEFF}";
        assert_eq!(escape_typst_text(&format!("a{invisible}b")), "ab");
        // Caracteres vizinhos legítimos não são afetados.
        assert_eq!(escape_typst_text("é日😀"), "é日😀");
    }

    #[test]
    fn escape_text_flattens_newlines_and_drops_controls() {
        assert_eq!(escape_typst_text("a\nb\r\nc\u{0}d"), "a b  cd");
    }

    #[test]
    fn escape_string_handles_quotes_backslashes_and_controls() {
        assert_eq!(
            escape_typst_string("a\"b\\c\nd\u{7}"),
            "a\\\"b\\\\c\\nd\\u{7}"
        );
    }

    #[test]
    fn hostile_markdown_never_leaves_executable_typst_in_the_source() {
        let md = "# Título #import\n\n#read(\"/etc/passwd\")\n\n#plugin(\"x.wasm\") e $\\sum$ e `#eval(\"1\")`\n\n- #read(\"x\")\n\n| #a | b |\n|---|---|\n| #import \"z\" | @c |\n\n```\n#read(\"/etc/hosts\")\n```\n\n[#read](javascript:alert(1)) [ok](https://x.dev/#read(\"a\"))\n";
        let src = source(md);
        // Fora de literais de string, `#`/`$` do conteúdo sempre vêm escapados. (A varredura
        // completa de comandos está em `tests/emit_pdf.rs`.)
        assert!(src.contains("\\#read\\(") && src.contains("\\#import"));
        assert!(src.contains("\\$"));
        // O bloco de código e o código inline entram como literais de string.
        assert!(src.contains("#raw(block: true, \"#read(\\\"/etc/hosts\\\")\")"));
        // Link com esquema perigoso perde o destino.
        assert!(!src.contains("javascript:"));
    }

    #[test]
    fn code_with_backticks_cannot_break_out_of_the_raw_literal() {
        let src = source("`````\n```` #read(\"/etc/passwd\") ````\n`````\n");
        assert!(src.contains("#raw(block: true, \"```` #read(\\\"/etc/passwd\\\") ````\")"));
    }

    #[test]
    fn emits_each_element_of_the_ir() {
        let md = "# H1\n\n## H2\n\nTexto **forte**, *ênfase*, ~~riscado~~ e `código`.\n\n1. um\n2. dois\n\n- a\n- b\n\n- [x] feito\n- [ ] aberto\n\n| A | B |\n|:--|--:|\n| 1 | 2 |\n\n> citação\n\n```rust\nfn x() {}\n```\n\n[link](https://x.dev)\n\n---\n\nNota[^n].\n\n[^n]: Rodapé.\n\n> [!WARNING]\n> Cuidado aqui.\n\n![logo](https://x.dev/l.png)\n";
        let src = source(md);
        for needle in [
            "#heading(level: 1)[H1]",
            "#heading(level: 2)[H2]",
            "#strong[forte]",
            "#emph[ênfase]",
            "#strike[riscado]",
            "#raw(\"código\")",
            "#enum(start: 1,",
            "#list(",
            "\\[x\\] feito",
            "\\[ \\] aberto",
            "#table(",
            "align: (left, right,)",
            "table.header([#strong[A]], [#strong[B]]),",
            "#kage_quote[",
            "#raw(block: true, lang: \"rust\", \"fn x() {}\")",
            "#link(\"https://x.dev\")[link]",
            "#line(length: 100%",
            "#footnote[Rodapé\\.]",
            "#kage_callout(kind: \"warning\", title: \"Atenção\")[",
            "\\[imagem\\: logo\\]",
        ] {
            assert!(src.contains(needle), "faltou `{needle}` em:\n{src}");
        }
    }

    #[test]
    fn frontmatter_title_becomes_a_heading_unless_the_body_has_one() {
        let with_fm = source("---\ntitle: Ata\ndate: 2026-12-11\nauthor: Ana\n---\ntexto\n");
        assert!(with_fm.contains("#heading(level: 1)[Ata]"));
        assert!(with_fm.contains("Ana"));
        let dup = source("---\ntitle: Ata\n---\n# Ata\n\ntexto\n");
        assert_eq!(dup.matches("#heading(level: 1)").count(), 1);
    }

    #[test]
    fn nested_footnote_reference_does_not_recurse_forever() {
        let src = source("Texto[^a].\n\n[^a]: Veja[^b].\n[^b]: Veja[^a].\n");
        assert!(src.contains("#footnote["));
    }

    #[test]
    fn unknown_theme_is_a_clear_error() {
        match markdown_to_pdf("# x", Some("inexistente")) {
            Err(ConvertError::Render(msg)) => assert!(msg.contains("inexistente")),
            other => panic!("esperado Render, obtido {other:?}"),
        }
    }
}
