//! Renderizadores a partir do [`DocumentIr`]: HTML (standalone, sanitizado) e texto puro (TXT).
//!
//! Os dois seguem a RFC 04 §3.3.3:
//! - **HTML:** todo texto passa por [`esc`] (HTML cru do Markdown aparece escapado, nunca como
//!   marcação); links só com [`safe_url`] (`http`, `https`, `mailto`); imagens viram o texto
//!   alternativo (o documento não busca recursos externos); notas de rodapé numeradas no fim.
//! - **TXT:** sem marcação Markdown de ênfase, com a estrutura legível: títulos com `#`, listas
//!   indentadas, tabelas em colunas alinhadas, citações com `>` e notas numeradas no fim.
//!
//! Em ambos, o título do frontmatter só vira título do corpo quando o corpo não abre com o
//! próprio `# Título` (a mesma regra do PDF e do DOCX). A profundidade da árvore já vem limitada
//! pelo [`crate::ir::MAX_DEPTH`], e o corpo de cada nota sai uma vez só, por mais referências que
//! tenha: a saída cresce linearmente com a entrada.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::emit::safe_url;
use crate::ir::{image_label, plain_text, ColumnAlign, DocumentIr, IrBlock, IrInline, ListItem};

/// Escapa entidades de HTML: todo texto gerado passa por aqui (sanitização).
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Numeração das notas de rodapé, na ordem da primeira referência no corpo.
#[derive(Default)]
struct Footnotes {
    numbers: HashMap<String, usize>,
    order: Vec<String>,
}

impl Footnotes {
    /// Número da nota `name`. Só referências do corpo (fora de notas) numeram notas novas; uma
    /// nota sem corpo nunca ganha número.
    fn number(&mut self, ir: &DocumentIr, name: &str, in_footnote: bool) -> Option<usize> {
        if let Some(n) = self.numbers.get(name) {
            return Some(*n);
        }
        if in_footnote || !ir.footnotes.contains_key(name) {
            return None;
        }
        self.order.push(name.to_owned());
        let n = self.order.len();
        self.numbers.insert(name.to_owned(), n);
        Some(n)
    }
}

const CSS: &str = "body{font-family:system-ui,-apple-system,sans-serif;max-width:760px;margin:2rem auto;padding:0 1rem;line-height:1.55}table{border-collapse:collapse}td,th{border:1px solid #ccc;padding:.3rem .6rem}code{background:#f4f4f4;padding:.1em .35em;border-radius:3px}pre{background:#f4f4f4;padding:.75rem;overflow:auto}blockquote{border-left:3px solid #ccc;margin:0;padding-left:1rem;color:#555}.callout{border-left:3px solid #2563eb;background:#eff6ff;padding:.5rem 1rem;margin:1rem 0}.callout-warning,.callout-caution{border-color:#d97706;background:#fef3c7}.callout-important{border-color:#7c3aed;background:#ede9fe}.footnotes{font-size:.9em;color:#444}@media (prefers-color-scheme:dark){body{background:#111;color:#ddd}code,pre{background:#222}.callout{background:#1e293b}}@media print{table,.callout{break-inside:avoid}}";

/// HTML standalone, com CSS embutido e sem busca de recursos externos.
#[must_use]
pub fn render_html(ir: &DocumentIr) -> String {
    let mut html = Html {
        ir,
        notes: Footnotes::default(),
    };
    let mut body = String::new();
    if let Some(title) = ir.meta.title.as_deref() {
        if !ir.body_opens_with_title() {
            let _ = writeln!(body, "<h1>{}</h1>", esc(title.trim()));
        }
    }
    for block in &ir.blocks {
        body.push_str(&html.block(block, false));
        body.push('\n');
    }
    body.push_str(&html.footnotes());

    let title = esc(ir.display_title().as_deref().unwrap_or("Documento").trim());
    format!(
        "<!doctype html>\n<html lang=\"pt-BR\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{title}</title>\n<style>{CSS}</style>\n</head>\n<body>\n{body}</body>\n</html>\n"
    )
}

struct Html<'a> {
    ir: &'a DocumentIr,
    notes: Footnotes,
}

impl Html<'_> {
    fn blocks(&mut self, blocks: &[IrBlock], in_footnote: bool) -> String {
        blocks
            .iter()
            .map(|b| self.block(b, in_footnote))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn block(&mut self, block: &IrBlock, in_footnote: bool) -> String {
        match block {
            IrBlock::Heading { level, inlines } => {
                let level = (*level).clamp(1, 6);
                format!(
                    "<h{level}>{}</h{level}>",
                    self.inlines(inlines, in_footnote).trim()
                )
            }
            IrBlock::Paragraph(inlines) => format!("<p>{}</p>", self.inlines(inlines, in_footnote)),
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
                let class = lang
                    .as_deref()
                    .map(|l| format!(" class=\"language-{}\"", esc(l)))
                    .unwrap_or_default();
                format!(
                    "<pre><code{class}>{}</code></pre>",
                    esc(code.trim_end_matches('\n'))
                )
            }
            IrBlock::BlockQuote(blocks) => {
                format!(
                    "<blockquote>\n{}\n</blockquote>",
                    self.blocks(blocks, in_footnote)
                )
            }
            IrBlock::Callout {
                kind,
                title,
                blocks,
            } => format!(
                "<div class=\"callout callout-{}\">\n<p><strong>{}</strong></p>\n{}\n</div>",
                kind.id(),
                esc(title),
                self.blocks(blocks, in_footnote)
            ),
            IrBlock::ThematicBreak => "<hr>".to_owned(),
        }
    }

    fn list(
        &mut self,
        ordered: bool,
        start: usize,
        items: &[ListItem],
        in_footnote: bool,
    ) -> String {
        let open = match (ordered, start) {
            (false, _) => "<ul>".to_owned(),
            (true, 1) => "<ol>".to_owned(),
            (true, n) => format!("<ol start=\"{n}\">"),
        };
        let mut out = open;
        for item in items {
            out.push_str("\n<li>");
            match item.checked {
                Some(true) => out.push_str("☑ "),
                Some(false) => out.push_str("☐ "),
                None => {}
            }
            // O primeiro parágrafo do item vai sem `<p>` (lista compacta); o resto, como blocos.
            let mut rest = &item.blocks[..];
            if let Some((IrBlock::Paragraph(inlines), tail)) = item.blocks.split_first() {
                out.push_str(&self.inlines(inlines, in_footnote));
                rest = tail;
            }
            for block in rest {
                out.push('\n');
                out.push_str(&self.block(block, in_footnote));
            }
            out.push_str("</li>");
        }
        out.push_str(if ordered { "\n</ol>" } else { "\n</ul>" });
        out
    }

    fn table(
        &mut self,
        alignments: &[ColumnAlign],
        headers: &[Vec<IrInline>],
        rows: &[Vec<Vec<IrInline>>],
        in_footnote: bool,
    ) -> String {
        let style = |c: usize| match alignments.get(c) {
            Some(ColumnAlign::Center) => " style=\"text-align:center\"",
            Some(ColumnAlign::Right) => " style=\"text-align:right\"",
            _ => "",
        };
        let mut s = String::from("<table>\n<thead><tr>");
        for (c, cell) in headers.iter().enumerate() {
            let _ = write!(
                s,
                "<th{}>{}</th>",
                style(c),
                self.inlines(cell, in_footnote)
            );
        }
        s.push_str("</tr></thead>\n<tbody>\n");
        for row in rows {
            s.push_str("<tr>");
            for (c, cell) in row.iter().enumerate() {
                let _ = write!(
                    s,
                    "<td{}>{}</td>",
                    style(c),
                    self.inlines(cell, in_footnote)
                );
            }
            s.push_str("</tr>\n");
        }
        s.push_str("</tbody>\n</table>");
        s
    }

    fn inlines(&mut self, inlines: &[IrInline], in_footnote: bool) -> String {
        inlines
            .iter()
            .map(|i| self.inline(i, in_footnote))
            .collect()
    }

    fn inline(&mut self, inline: &IrInline, in_footnote: bool) -> String {
        match inline {
            IrInline::Text(t) => esc(t),
            IrInline::Strong(c) => format!("<strong>{}</strong>", self.inlines(c, in_footnote)),
            IrInline::Emphasis(c) => format!("<em>{}</em>", self.inlines(c, in_footnote)),
            IrInline::Strikethrough(c) => format!("<del>{}</del>", self.inlines(c, in_footnote)),
            IrInline::Code(c) => format!("<code>{}</code>", esc(c)),
            IrInline::Link { url, content } => match safe_url(url) {
                Some(url) => format!(
                    "<a href=\"{}\">{}</a>",
                    esc(url),
                    self.inlines(content, in_footnote)
                ),
                // Esquema não permitido: o texto fica, o link não.
                None => self.inlines(content, in_footnote),
            },
            IrInline::Image { alt, .. } => esc(&image_label(alt)),
            IrInline::SoftBreak => " ".to_owned(),
            IrInline::HardBreak => "<br>".to_owned(),
            IrInline::FootnoteRef(name) => match self.notes.number(self.ir, name, in_footnote) {
                Some(n) => format!("<sup class=\"footnote-ref\"><a href=\"#fn-{n}\">{n}</a></sup>"),
                None => esc(&format!("[^{name}]")),
            },
        }
    }

    /// Seção de notas, na ordem da 1ª referência; cada corpo sai uma vez.
    fn footnotes(&mut self) -> String {
        if self.notes.order.is_empty() {
            return String::new();
        }
        let ir = self.ir;
        let mut out = String::from("<section class=\"footnotes\">\n<hr>\n<ol>\n");
        for (index, name) in self.notes.order.clone().iter().enumerate() {
            let body = ir.footnotes.get(name).map_or(&[][..], Vec::as_slice);
            let _ = writeln!(
                out,
                "<li id=\"fn-{}\">{}</li>",
                index + 1,
                self.blocks(body, true)
            );
        }
        out.push_str("</ol>\n</section>\n");
        out
    }
}

/// Texto puro legível.
#[must_use]
pub fn render_text(ir: &DocumentIr) -> String {
    let mut text = Text {
        ir,
        notes: Footnotes::default(),
    };
    let mut chunks = Vec::new();
    if let Some(title) = ir.meta.title.as_deref() {
        if !ir.body_opens_with_title() {
            chunks.push(title.trim().to_owned());
        }
    }
    for block in &ir.blocks {
        chunks.push(text.block(block, false));
    }
    let notes = text.footnotes();
    if !notes.is_empty() {
        chunks.push(notes);
    }
    let mut out = chunks.join("\n\n");
    out.push('\n');
    out
}

struct Text<'a> {
    ir: &'a DocumentIr,
    notes: Footnotes,
}

/// Prefixa cada linha com `first` (a 1ª) e `rest` (as demais); linhas vazias não ganham espaço
/// sobrando no fim.
fn prefix_lines(text: &str, first: &str, rest: &str) -> String {
    text.lines()
        .enumerate()
        .map(|(n, line)| {
            let p = if n == 0 { first } else { rest };
            if line.is_empty() {
                p.trim_end().to_owned()
            } else {
                format!("{p}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl Text<'_> {
    fn blocks(&mut self, blocks: &[IrBlock], in_footnote: bool, separator: &str) -> String {
        blocks
            .iter()
            .map(|b| self.block(b, in_footnote))
            .collect::<Vec<_>>()
            .join(separator)
    }

    fn block(&mut self, block: &IrBlock, in_footnote: bool) -> String {
        match block {
            IrBlock::Heading { level, inlines } => format!(
                "{} {}",
                "#".repeat(usize::from(*level)),
                self.inlines(inlines, in_footnote).trim()
            ),
            IrBlock::Paragraph(inlines) => self.inlines(inlines, in_footnote).trim().to_owned(),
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
            IrBlock::CodeBlock { code, .. } => {
                format!("```\n{}\n```", code.trim_end_matches('\n'))
            }
            IrBlock::BlockQuote(blocks) => {
                let inner = self.blocks(blocks, in_footnote, "\n\n");
                prefix_lines(&inner, "> ", "> ")
            }
            IrBlock::Callout { title, blocks, .. } => {
                let inner = self.blocks(blocks, in_footnote, "\n\n");
                prefix_lines(&format!("{}:\n{inner}", title.trim()), "> ", "> ")
            }
            IrBlock::ThematicBreak => "---".to_owned(),
        }
    }

    fn list(
        &mut self,
        ordered: bool,
        start: usize,
        items: &[ListItem],
        in_footnote: bool,
    ) -> String {
        let mut lines = Vec::new();
        for (n, item) in items.iter().enumerate() {
            let marker = if ordered {
                format!("{}. ", start.saturating_add(n))
            } else {
                "- ".to_owned()
            };
            let task = match item.checked {
                Some(true) => "[x] ",
                Some(false) => "[ ] ",
                None => "",
            };
            let content = self.blocks(&item.blocks, in_footnote, "\n");
            let indent = " ".repeat(marker.chars().count());
            let first = format!("{marker}{task}");
            if content.is_empty() {
                lines.push(first.trim_end().to_owned());
            } else {
                lines.push(prefix_lines(&content, &first, &indent));
            }
        }
        lines.join("\n")
    }

    fn table(
        &mut self,
        alignments: &[ColumnAlign],
        headers: &[Vec<IrInline>],
        rows: &[Vec<Vec<IrInline>>],
        in_footnote: bool,
    ) -> String {
        let mut cell_text = |cell: &[IrInline]| {
            self.inlines(cell, in_footnote)
                .replace('\n', " ")
                .trim()
                .to_owned()
        };
        let header: Vec<String> = headers.iter().map(|c| cell_text(c)).collect();
        let body: Vec<Vec<String>> = rows
            .iter()
            .map(|r| r.iter().map(|c| cell_text(c)).collect())
            .collect();
        let width = |c: usize| {
            std::iter::once(&header)
                .chain(body.iter())
                .filter_map(|r| r.get(c))
                .map(|s| s.chars().count())
                .max()
                .unwrap_or(0)
                .max(1)
        };
        let widths: Vec<usize> = (0..header.len()).map(width).collect();
        let align = |c: usize| alignments.get(c).copied().unwrap_or(ColumnAlign::Left);
        let line = |cells: &[String]| {
            let padded: Vec<String> = cells
                .iter()
                .enumerate()
                .map(|(c, s)| {
                    let w = widths.get(c).copied().unwrap_or(1);
                    match align(c) {
                        ColumnAlign::Left => format!("{s:<w$}"),
                        ColumnAlign::Center => format!("{s:^w$}"),
                        ColumnAlign::Right => format!("{s:>w$}"),
                    }
                })
                .collect();
            format!("| {} |", padded.join(" | "))
        };
        let separator: Vec<String> = widths
            .iter()
            .enumerate()
            .map(|(c, w)| {
                let w = (*w).max(3);
                match align(c) {
                    ColumnAlign::Left => "-".repeat(w),
                    ColumnAlign::Center => format!(":{}:", "-".repeat(w - 2)),
                    ColumnAlign::Right => format!("{}:", "-".repeat(w - 1)),
                }
            })
            .collect();
        let mut out = vec![line(&header), format!("| {} |", separator.join(" | "))];
        out.extend(body.iter().map(|r| line(r)));
        out.join("\n")
    }

    fn inlines(&mut self, inlines: &[IrInline], in_footnote: bool) -> String {
        inlines
            .iter()
            .map(|i| self.inline(i, in_footnote))
            .collect()
    }

    fn inline(&mut self, inline: &IrInline, in_footnote: bool) -> String {
        match inline {
            IrInline::Text(t) | IrInline::Code(t) => t.clone(),
            IrInline::Strong(c) | IrInline::Emphasis(c) | IrInline::Strikethrough(c) => {
                self.inlines(c, in_footnote)
            }
            IrInline::Link { url, content } => {
                let label = self.inlines(content, in_footnote);
                match safe_url(url) {
                    // O destino aparece entre parênteses, a menos que o rótulo já seja a URL.
                    Some(url) if plain_text(content).trim() != url => format!("{label} ({url})"),
                    _ => label,
                }
            }
            IrInline::Image { alt, .. } => image_label(alt),
            IrInline::SoftBreak => " ".to_owned(),
            IrInline::HardBreak => "\n".to_owned(),
            IrInline::FootnoteRef(name) => match self.notes.number(self.ir, name, in_footnote) {
                Some(n) => format!("[{n}]"),
                None => format!("[^{name}]"),
            },
        }
    }

    /// Notas no fim, na ordem da 1ª referência; cada corpo sai uma vez.
    fn footnotes(&mut self) -> String {
        if self.notes.order.is_empty() {
            return String::new();
        }
        let ir = self.ir;
        let mut out = vec!["---".to_owned()];
        for (index, name) in self.notes.order.clone().iter().enumerate() {
            let body = ir.footnotes.get(name).map_or(&[][..], Vec::as_slice);
            let text = self.blocks(body, true, "\n\n");
            let marker = format!("[{}] ", index + 1);
            let indent = " ".repeat(marker.chars().count());
            out.push(prefix_lines(&text, &marker, &indent));
        }
        out.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::parse;

    fn html(md: &str) -> String {
        render_html(&parse(md).unwrap())
    }

    fn txt(md: &str) -> String {
        render_text(&parse(md).unwrap())
    }

    #[test]
    fn html_renders_inline_formatting_and_only_safe_links() {
        let out = html(
            "**a** *b* ~~c~~ `<d>` [ok](https://x.dev/?a=1&b=\"2\") [mau](javascript:alert(1)) ![logo](https://x.dev/l.png)\n",
        );
        assert!(out.contains("<strong>a</strong> <em>b</em> <del>c</del> <code>&lt;d&gt;</code>"));
        assert!(out.contains("<a href=\"https://x.dev/?a=1&amp;b=&quot;2&quot;\">ok</a>"));
        assert!(!out.contains("javascript"));
        assert!(out.contains(" mau "));
        // A imagem não é buscada: só o texto alternativo.
        assert!(out.contains("[imagem: logo]"));
        assert!(!out.contains("<img"));
    }

    #[test]
    fn html_code_language_cannot_break_out_of_the_attribute() {
        let out = html("```x\"onmouseover=alert(1)\ncode\n```\n");
        assert!(out.contains("class=\"language-x&quot;onmouseover=alert(1)\""));
        assert!(!out.contains("\"onmouseover"));
    }

    #[test]
    fn html_renders_nested_lists_tasks_start_tables_and_callouts() {
        let out = html(
            "- a\n  - b\n- [x] feito\n\n3. três\n\n| A | B |\n|:-:|--:|\n| 1 | 2 |\n\n> [!WARNING]\n> cuidado\n",
        );
        assert!(out.contains("<ul>\n<li>a\n<ul>\n<li>b</li>\n</ul></li>\n<li>☑ feito</li>\n</ul>"));
        assert!(out.contains("<ol start=\"3\">"));
        assert!(out.contains("<th style=\"text-align:center\">A</th>"));
        assert!(out.contains("<td style=\"text-align:right\">2</td>"));
        assert!(out
            .contains("<div class=\"callout callout-warning\">\n<p><strong>Atenção</strong></p>"));
    }

    #[test]
    fn html_footnotes_are_numbered_once_and_listed_at_the_end() {
        let out = html("x[^a] y[^a] z[^b]\n\n[^a]: Nota A.\n[^b]: Nota B.\n");
        assert_eq!(out.matches("href=\"#fn-1\"").count(), 2);
        assert_eq!(out.matches("Nota A.").count(), 1);
        assert!(out.contains("<li id=\"fn-2\"><p>Nota B.</p></li>"));
    }

    #[test]
    fn html_title_from_frontmatter_is_not_repeated() {
        let dup = html("---\ntitle: Ata\n---\n# Ata\n\ntexto\n");
        assert_eq!(dup.matches("<h1>").count(), 1);
        let only_fm = html("---\ntitle: Ata\n---\ntexto\n");
        assert!(only_fm.contains("<h1>Ata</h1>"));
        assert!(only_fm.contains("<title>Ata</title>"));
    }

    #[test]
    fn text_keeps_structure_without_markdown_emphasis() {
        let out = txt(
            "# T\n\n**forte** e [site](https://x.dev) e https://y.dev\n\n- a\n  - b\n- [ ] c\n\n4. d\n\n> citação\n\nnota[^n]\n\n[^n]: corpo\n",
        );
        assert!(out.starts_with("# T\n\nforte e site (https://x.dev) e https://y.dev\n"));
        assert!(out.contains("- a\n  - b\n- [ ] c"));
        assert!(out.contains("4. d"));
        assert!(out.contains("> citação"));
        assert!(out.contains("nota[1]"));
        assert!(out.ends_with("---\n[1] corpo\n"));
    }

    #[test]
    fn text_tables_are_aligned_in_columns() {
        let out = txt("| Nome | N |\n|---|--:|\n| Ana | 10 |\n| Bruno | 200 |\n");
        assert!(out.contains("| Nome  |   N |\n| ----- | --: |\n| Ana   |  10 |\n| Bruno | 200 |"));
    }

    #[test]
    fn deeply_nested_documents_render_without_overflow() {
        let quotes = format!("{} fundo\n", ">".repeat(3000));
        let lists: String = (0..500)
            .map(|l| format!("{}- nível {l}\n", "  ".repeat(l)))
            .collect();
        for md in [quotes, lists] {
            assert!(html(&md).contains("fundo") || html(&md).contains("nível"));
            assert!(!txt(&md).trim().is_empty());
        }
    }
}
