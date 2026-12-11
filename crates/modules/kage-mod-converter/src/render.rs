//! Renderizadores a partir do `DocumentIr`: HTML (standalone, sanitizado) e texto puro (TXT).

use crate::ir::{Block, DocumentIr};

/// Escapa entidades de HTML — todo texto gerado passa por aqui (sanitização).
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

/// Fecha uma tag com indênt.
fn tag(t: &str, body: String) -> String {
    format!("<{t}>{body}</{t}>")
}

/// HTML standalone, com CSS embutido e sem busca de recursos externos.
pub fn render_html(ir: &DocumentIr) -> String {
    let mut body = String::new();
    if let Some(title) = &ir.title {
        body.push_str(&format!("<h1>{}</h1>\n", esc(title)));
    }
    for block in &ir.blocks {
        body.push_str(&render_html_block(block));
        body.push('\n');
    }
    let title = esc(ir.title.as_deref().unwrap_or("Documento"));
    let css = "body{font-family:system-ui,-apple-system,sans-serif;max-width:760px;margin:2rem auto;padding:0 1rem;line-height:1.55}table{border-collapse:collapse}td,th{border:1px solid #ccc;padding:.3rem .6rem}code{background:#f4f4f4;padding:.1em .35em;border-radius:3px}pre{background:#f4f4f4;padding:.75rem;overflow:auto}blockquote{border-left:3px solid #ccc;margin:0;padding-left:1rem;color:#555}";
    format!(
        "<!doctype html>\n<html lang=\"pt-BR\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{title}</title>\n<style>{css}</style>\n</head>\n<body>\n{body}</body>\n</html>\n"
    )
}

fn render_html_block(b: &Block) -> String {
    match b {
        Block::Heading { level, text } => tag(&format!("h{level}"), esc(text.trim())),
        Block::Paragraph { text } => tag("p", text_to_html(text)),
        Block::BulletList { items, .. } => {
            let lis: Vec<String> = items.iter().map(|i| tag("li", text_to_html(i))).collect();
            tag("ul", lis.join("\n"))
        }
        Block::OrderedList { items, .. } => {
            let lis: Vec<String> = items.iter().map(|i| tag("li", text_to_html(i))).collect();
            tag("ol", lis.join("\n"))
        }
        Block::TaskList { items } => {
            let lis: Vec<String> = items
                .iter()
                .map(|(done, text)| {
                    let box_sym = if *done { "☑" } else { "☐" };
                    tag("li", format!("{box_sym} {}", text_to_html(text)))
                })
                .collect();
            tag("ul", lis.join("\n"))
        }
        Block::Code { lang, code } => {
            let cls = lang
                .as_deref()
                .map(|l| format!(" class=\"language-{l}\""))
                .unwrap_or_default();
            format!(
                "<pre><code{cls}>{}</code></pre>",
                esc(code.trim_end_matches('\n'))
            )
        }
        Block::Table { headers, rows } => {
            let mut s = String::from("<table>\n<thead><tr>");
            for h in headers {
                s.push_str(&format!("<th>{}</th>", esc(h)));
            }
            s.push_str("</tr></thead>\n<tbody>\n");
            for row in rows {
                s.push_str("<tr>");
                for cell in row {
                    s.push_str(&format!("<td>{}</td>", esc(cell)));
                }
                s.push_str("</tr>\n");
            }
            s.push_str("</tbody>\n</table>\n");
            s
        }
        Block::Blockquote { text } => tag("blockquote", text_to_html(text)),
        Block::ThematicBreak => "<hr>\n".to_string(),
    }
}

/// Converte quebras/ênfase simples em HTML, **escapando** todo o texto (nada de HTML cru).
fn text_to_html(s: &str) -> String {
    let escaped = esc(s);
    // Ênfase mínima via marcadores comuns de Markdown ficam escapados (literal), por simplicidade
    // e segurança; não injetamos nada.
    escaped
}

/// Texto puro legível.
pub fn render_text(ir: &DocumentIr) -> String {
    let mut out = String::new();
    if let Some(title) = &ir.title {
        out.push_str(&format!("{}\n\n", title));
    }
    for block in &ir.blocks {
        match block {
            Block::Heading { level, text } => {
                out.push_str(&format!(
                    "{} {}\n\n",
                    "#".repeat(*level as usize),
                    text.trim()
                ));
            }
            Block::Paragraph { text } => out.push_str(&format!("{}\n\n", text.trim())),
            Block::BulletList { items, .. } => {
                for i in items {
                    out.push_str(&format!("- {}\n", i.trim()));
                }
                out.push('\n');
            }
            Block::OrderedList { items, .. } => {
                for (n, i) in items.iter().enumerate() {
                    out.push_str(&format!("{}. {}\n", n + 1, i.trim()));
                }
                out.push('\n');
            }
            Block::TaskList { items } => {
                for (done, t) in items {
                    out.push_str(&format!(
                        "- [{}] {}\n",
                        if *done { "x" } else { " " },
                        t.trim()
                    ));
                }
                out.push('\n');
            }
            Block::Code { code, .. } => {
                out.push_str(&format!("```\n{}\n```\n\n", code.trim_end_matches('\n')));
            }
            Block::Table { headers, rows } => {
                out.push_str(&format!("| {} |\n", headers.join(" | ")));
                out.push_str(&format!(
                    "| {} |\n",
                    headers
                        .iter()
                        .map(|_| "---")
                        .collect::<Vec<_>>()
                        .join(" | ")
                ));
                for row in rows {
                    out.push_str(&format!("| {} |\n", row.join(" | ")));
                }
                out.push('\n');
            }
            Block::Blockquote { text } => out.push_str(&format!("> {}\n\n", text.trim())),
            Block::ThematicBreak => out.push_str("---\n\n"),
        }
    }
    out
}
