//! Backend DOCX (`docx-rs`): pacote OOXML válido e cobertura do IR (T13, critérios 4 e 5).
//!
//! Os testes abrem o `.docx` como ZIP e leem o XML (`word/document.xml`, `word/numbering.xml`,
//! `word/footnotes.xml`, relações e rodapé), sem Word, LibreOffice ou rede.

use std::io::{Cursor, Read};

use kage_mod_converter::docx::markdown_to_docx;
use kage_mod_converter::{ConvertRequest, DocumentConverter, RustDocumentConverter, TargetFormat};

/// Pacote DOCX aberto: nomes das entradas e acesso ao XML de cada uma.
struct Package {
    archive: zip::ZipArchive<Cursor<Vec<u8>>>,
}

impl Package {
    fn from_markdown(markdown: &str) -> Self {
        let bytes = markdown_to_docx(markdown).expect("o DOCX deveria ser gerado");
        Self::open(bytes)
    }

    fn open(bytes: Vec<u8>) -> Self {
        let archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("o DOCX deveria ser um ZIP");
        Self { archive }
    }

    fn names(&self) -> Vec<String> {
        self.archive.file_names().map(str::to_owned).collect()
    }

    fn read(&mut self, name: &str) -> String {
        let mut entry = self
            .archive
            .by_name(name)
            .unwrap_or_else(|e| panic!("entrada `{name}` ausente no DOCX: {e}"));
        let mut xml = String::new();
        entry.read_to_string(&mut xml).unwrap();
        xml
    }

    fn document(&mut self) -> String {
        self.read("word/document.xml")
    }
}

/// Texto visível de um XML do Word: o conteúdo dos `<w:t>`, na ordem, sem espaços.
fn visible_text(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(open) = rest.find("<w:t") {
        let after = &rest[open + 4..];
        // `<w:t>` ou `<w:t xml:space="preserve">`; ignora `<w:tbl>`, `<w:tab/>` etc.
        if !(after.starts_with('>') || after.starts_with(' ')) {
            rest = after;
            continue;
        }
        let Some(start) = after.find('>') else { break };
        let body = &after[start + 1..];
        let Some(end) = body.find("</w:t>") else {
            break;
        };
        out.push_str(&body[..end]);
        rest = &body[end + 6..];
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

fn assert_text(xml: &str, expected: &[&str]) {
    let text = visible_text(xml);
    for e in expected {
        let squashed: String = e.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(text.contains(&squashed), "faltou `{e}` em: {text}");
    }
}

// ---------------------------------------------------------------------------------------------
// Critério 4: ZIP válido, `word/document.xml` com o texto, sem rede nem LibreOffice.
// ---------------------------------------------------------------------------------------------

#[test]
fn docx_is_a_valid_zip_with_the_ooxml_parts() {
    let mut pkg = Package::from_markdown("# Olá\n\nTexto simples.");
    let names = pkg.names();
    for required in [
        "[Content_Types].xml",
        "_rels/.rels",
        "word/document.xml",
        "word/styles.xml",
        "word/_rels/document.xml.rels",
    ] {
        assert!(
            names.iter().any(|n| n == required),
            "faltou {required}: {names:?}"
        );
    }
    let doc = pkg.document();
    assert!(doc.starts_with("<?xml"), "document.xml sem prólogo XML");
    assert_text(&doc, &["Olá", "Texto simples."]);
}

#[test]
fn headings_paragraphs_and_frontmatter_appear() {
    let mut pkg = Package::from_markdown(
        "---\ntitle: Ata da reunião\nauthor: Ana\ndate: 2026-12-11\n---\n## Seção\n\nCorpo do texto.\n\n### Subseção\n\nMais texto.\n",
    );
    let doc = pkg.document();
    assert_text(
        &doc,
        &[
            "Ata da reunião",
            "Ana",
            "2026-12-11",
            "Seção",
            "Corpo do texto.",
            "Subseção",
        ],
    );
    // O título do frontmatter e os `##`/`###` usam os estilos de título.
    assert!(doc.contains(r#"w:pStyle w:val="Heading1""#));
    assert!(doc.contains(r#"w:pStyle w:val="Heading2""#));
    assert!(doc.contains(r#"w:pStyle w:val="Heading3""#));
    // Os estilos existem no pacote.
    let styles = pkg.read("word/styles.xml");
    for id in [
        "Heading1", "Heading2", "Heading3", "Heading4", "Code", "Quote",
    ] {
        assert!(
            styles.contains(&format!(r#"w:styleId="{id}""#)),
            "estilo {id} ausente"
        );
    }
}

#[test]
fn emphasis_strong_strike_and_inline_code_are_formatted() {
    let mut pkg = Package::from_markdown(
        "Um *itálico*, um **negrito**, um ~~riscado~~ e um `inline_code`.\n",
    );
    let doc = pkg.document();
    assert_text(&doc, &["itálico", "negrito", "riscado", "inline_code"]);
    assert!(doc.contains("<w:i"), "sem itálico");
    assert!(doc.contains("<w:b"), "sem negrito");
    assert!(doc.contains("<w:strike"), "sem riscado");
    // Código inline: fonte monoespaçada.
    assert!(doc.contains("Consolas"), "sem fonte monoespaçada");
}

#[test]
fn lists_use_real_word_numbering_with_nesting_and_start() {
    let mut pkg = Package::from_markdown(
        "- alfa\n  - aninhado\n- beta\n\n5. cinco\n6. seis\n\n- [x] feito\n- [ ] aberto\n",
    );
    let doc = pkg.document();
    assert_text(
        &doc,
        &[
            "alfa",
            "aninhado",
            "beta",
            "cinco",
            "seis",
            "[x] feito",
            "[ ] aberto",
        ],
    );
    assert!(doc.contains("<w:numPr>"), "itens sem numeração");
    // Aninhamento: há itens no nível 0 e no nível 1.
    assert!(doc.contains(r#"<w:ilvl w:val="0""#) && doc.contains(r#"<w:ilvl w:val="1""#));

    let numbering = pkg.read("word/numbering.xml");
    assert!(
        numbering.contains(r#"w:numFmt w:val="bullet""#),
        "sem marcador"
    );
    assert!(
        numbering.contains(r#"w:numFmt w:val="decimal""#),
        "sem numeração decimal"
    );
    // A lista ordenada começa em 5.
    assert!(
        numbering.contains(r#"<w:start w:val="5""#),
        "a lista ordenada deveria começar em 5: {numbering}"
    );
}

#[test]
fn two_ordered_lists_restart_numbering_independently() {
    let mut pkg = Package::from_markdown("1. a\n2. b\n\ntexto no meio\n\n1. c\n2. d\n");
    let numbering = pkg.read("word/numbering.xml");
    // Uma numeração por lista ordenada: `w:num` distintos, senão a segunda continuaria em 3.
    assert!(numbering.matches("<w:num ").count() >= 2, "{numbering}");
}

#[test]
fn tables_have_borders_header_shading_and_bold_header() {
    let mut pkg =
        Package::from_markdown("| Nome | Valor |\n|:--|--:|\n| Ana | 10 |\n| Bruno | 200 |\n");
    let doc = pkg.document();
    assert_text(&doc, &["Nome", "Valor", "Ana", "10", "Bruno", "200"]);
    assert!(doc.contains("<w:tbl>"), "sem tabela");
    assert!(doc.contains("D1D5DB"), "sem a borda #D1D5DB");
    assert!(doc.contains("F3F4F6"), "sem o fundo #F3F4F6 do cabeçalho");
    assert!(
        doc.contains(r#"<w:jc w:val="right""#),
        "sem alinhamento à direita"
    );
    // O cabeçalho em negrito: o primeiro trecho de texto da primeira célula vem com <w:b/>.
    let header_cell = doc.split("<w:tc>").nth(1).expect("primeira célula");
    assert!(header_cell.contains("<w:b"), "cabeçalho sem negrito");
}

#[test]
fn quotes_code_blocks_callouts_and_rules_appear() {
    let mut pkg = Package::from_markdown(
        "> Uma citação.\n\n```rust\nfn main() {\n    println!(\"oi\");\n}\n```\n\n> [!WARNING]\n> Prazo na sexta.\n\n---\n",
    );
    let doc = pkg.document();
    assert_text(
        &doc,
        &[
            "Uma citação.",
            "fn main() {",
            "println!(\"oi\");",
            "Atenção",
            "Prazo na sexta.",
        ],
    );
    assert!(
        doc.contains(r#"w:pStyle w:val="Quote""#),
        "sem estilo de citação"
    );
    assert!(
        doc.contains(r#"w:pStyle w:val="Code""#),
        "sem estilo de código"
    );
    // Callout de aviso: fundo âmbar do tema.
    assert!(doc.contains("FEF3C7"), "sem o fundo do callout");
    // Linha horizontal: borda de parágrafo.
    assert!(doc.contains("<w:pBdr>"), "sem borda de parágrafo");
}

#[test]
fn hyperlinks_are_clickable_and_only_safe_schemes_survive() {
    let mut pkg = Package::from_markdown(
        "[site](https://kage.example/a?x=1&y=2) [mail](mailto:a@b.dev) [ruim](javascript:alert(1)) [arq](file:///etc/passwd)\n",
    );
    let doc = pkg.document();
    assert_text(&doc, &["site", "mail", "ruim", "arq"]);
    assert_eq!(
        doc.matches("<w:hyperlink").count(),
        2,
        "só http(s) e mailto viram link"
    );
    let rels = pkg.read("word/_rels/document.xml.rels");
    assert!(
        rels.contains("https://kage.example/a?x=1&amp;y=2"),
        "{rels}"
    );
    assert!(rels.contains("mailto:a@b.dev"), "{rels}");
    assert!(
        !rels.contains("javascript:") && !rels.contains("file:"),
        "{rels}"
    );
}

#[test]
fn footnotes_are_native_word_footnotes() {
    let mut pkg = Package::from_markdown("Texto com nota[^1].\n\n[^1]: Corpo da nota de rodapé.\n");
    let doc = pkg.document();
    assert!(
        doc.contains("<w:footnoteReference"),
        "sem referência de nota"
    );
    let footnotes = pkg.read("word/footnotes.xml");
    assert_text(&footnotes, &["Corpo da nota de rodapé."]);
}

#[test]
fn repeated_footnote_references_expand_the_body_only_once() {
    let body = "corpo da nota ".repeat(700); // ~10 KB
    let markdown = format!("Texto {}\n\n[^a]: {}\n", "[^a] ".repeat(5000), body.trim());
    let start = std::time::Instant::now();
    let bytes = markdown_to_docx(&markdown).unwrap();
    assert!(
        bytes.len() < 1_000_000,
        "DOCX inflou: {} bytes",
        bytes.len()
    );
    assert!(
        start.elapsed().as_secs() < 30,
        "demorou {:?}",
        start.elapsed()
    );

    let mut pkg = Package::open(bytes);
    // Uma única nota real (o corpo aparece uma vez em footnotes.xml); as demais são marcas em texto.
    let footnotes = pkg.read("word/footnotes.xml");
    assert_eq!(footnotes.matches(body.trim()).count(), 1);
    let doc = pkg.document();
    assert_eq!(doc.matches("<w:footnoteReference").count(), 1);
    assert!(doc.matches("[^a]").count() >= 4999);
}

#[test]
fn global_budget_truncates_with_a_notice_instead_of_unbounded_output() {
    use kage_mod_converter::docx::emit_docx_with_limits;
    use kage_mod_converter::emit::EmitLimits;
    use kage_mod_converter::markdown;

    let mut markdown = String::new();
    for n in 0..2000 {
        markdown.push_str(&format!("Parágrafo número {n} do documento.\n\n"));
    }
    let doc = markdown::parse(&markdown).unwrap();
    let full = emit_docx_with_limits(&doc, EmitLimits::default()).unwrap();
    let full_xml = Package::open(full.clone()).document();
    assert!(visible_text(&full_xml).contains("Parágrafonúmero1999"));
    assert!(!visible_text(&full_xml).contains("truncado"));

    for limits in [
        EmitLimits {
            max_nodes: 100,
            max_bytes: usize::MAX,
        },
        EmitLimits {
            max_nodes: usize::MAX,
            max_bytes: 2_000,
        },
        EmitLimits {
            max_nodes: 0,
            max_bytes: 0,
        },
    ] {
        let cut = emit_docx_with_limits(&doc, limits).unwrap();
        let xml = Package::open(cut).document();
        assert!(xml.len() < full_xml.len() / 4, "não truncou com {limits:?}");
        assert!(
            visible_text(&xml).contains("truncado"),
            "sem aviso com {limits:?}"
        );
        assert!(!visible_text(&xml).contains("Parágrafonúmero1999"));
        assert_well_formed(&xml);
    }
}

#[test]
fn very_long_urls_degrade_to_text_in_docx() {
    let url = format!("https://x.dev/{}", "a".repeat(9000));
    let mut pkg = Package::from_markdown(&format!("[curto]({url}) e {url} fim\n"));
    let doc = pkg.document();
    assert_eq!(doc.matches("<w:hyperlink").count(), 0);
    assert!(visible_text(&doc).contains(&url));
}

#[test]
fn bidi_and_zero_width_characters_are_stripped_from_the_docx_text() {
    let mut pkg = Package::from_markdown("a\u{202e}b\u{200b}c\u{feff}d\u{2066}e\u{2069}f\n");
    let doc = pkg.document();
    assert!(visible_text(&doc).contains("abcdef"));
    for c in ['\u{202e}', '\u{200b}', '\u{feff}', '\u{2066}', '\u{2069}'] {
        assert!(!doc.contains(c), "{c:?} sobrou no XML");
    }
}

#[test]
fn footer_carries_title_date_and_page_number() {
    let mut pkg = Package::from_markdown("---\ntitle: Ata\ndate: 2026-12-11\n---\nTexto.\n");
    let footer_name = pkg
        .names()
        .into_iter()
        .find(|n| n.starts_with("word/footer"))
        .expect("rodapé ausente");
    let footer = pkg.read(&footer_name);
    assert_text(&footer, &["Ata", "2026-12-11", "Página"]);
    assert!(footer.contains("PAGE"), "sem o campo de número de página");
}

// ---------------------------------------------------------------------------------------------
// Entrada hostil: o conteúdo vira texto XML escapado, nunca marcação nem diretiva.
// ---------------------------------------------------------------------------------------------

#[test]
fn hostile_markdown_is_escaped_text_and_the_xml_stays_well_formed() {
    let md = "# <script>alert(1)</script> & \"aspas\"\n\n#read(\"/etc/passwd\") $x$ <b>cru</b> ]]> <!-- c -->\n\n`<w:t>`\n\nControle: a\u{8}b\u{1}c\n";
    let mut pkg = Package::from_markdown(md);
    let doc = pkg.document();
    assert_text(
        &doc,
        &[
            "<script>alert(1)</script> & \"aspas\"",
            "#read(\"/etc/passwd\") $x$ <b>cru</b> ]]> <!-- c -->",
            "<w:t>",
            "abc",
        ],
    );
    // Nenhuma tag do conteúdo chegou ao XML sem escape.
    assert!(
        !doc.contains("<script>") && !doc.contains("<b>cru"),
        "HTML cru no XML"
    );
    assert!(
        !doc.contains('\u{8}') && !doc.contains('\u{1}'),
        "controle no XML"
    );
    assert!(!doc.contains("root:"), "nada deveria ter lido /etc/passwd");
    assert_well_formed(&doc);
}

/// Verificação mínima de XML bem-formado: tags equilibradas e sem `<` ou `&` soltos no texto.
fn assert_well_formed(xml: &str) {
    let mut stack: Vec<String> = Vec::new();
    let bytes = xml.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let end = xml[i..].find('>').expect("tag sem fechamento") + i;
            let tag = &xml[i + 1..end];
            if tag.starts_with('?') || tag.starts_with('!') || tag.ends_with('/') {
                // prólogo, comentário ou tag vazia
            } else if let Some(name) = tag.strip_prefix('/') {
                assert_eq!(
                    stack.pop().as_deref(),
                    Some(name),
                    "tag fechada fora de ordem"
                );
            } else {
                let name = tag.split_whitespace().next().unwrap();
                stack.push(name.to_owned());
            }
            i = end + 1;
        } else {
            if bytes[i] == b'&' {
                let semi = xml[i..].find(';').expect("`&` solto") + i;
                let entity = &xml[i..=semi];
                assert!(
                    ["&amp;", "&lt;", "&gt;", "&quot;", "&apos;"].contains(&entity)
                        || entity.starts_with("&#"),
                    "entidade inesperada {entity}"
                );
            }
            i += 1;
        }
    }
    assert!(stack.is_empty(), "tags abertas: {stack:?}");
}

#[test]
fn deeply_nested_markdown_does_not_overflow_the_stack() {
    let mut lists = String::new();
    for level in 0..500 {
        lists.push_str(&format!("{}- nível {level}\n", "  ".repeat(level)));
    }
    for md in [
        format!("{} fundo\n", ">".repeat(3000)),
        lists,
        format!("{}fundo\n", "> - 1. ".repeat(200)),
        format!("{}fundo{}\n", "*a **b ".repeat(100), "** *".repeat(100)),
    ] {
        let bytes = markdown_to_docx(&md).unwrap();
        assert!(bytes.starts_with(b"PK"));
    }
}

// ---------------------------------------------------------------------------------------------
// Critério 5: `TargetFormat::Docx` deixa de ser `NotSupported`.
// ---------------------------------------------------------------------------------------------

#[test]
fn converter_writes_a_docx_for_the_docx_target() {
    let tmp = tempfile::tempdir().unwrap();
    let request = ConvertRequest {
        markdown_input: "# Ata\n\n- item\n\n| a | b |\n|---|---|\n| 1 | 2 |\n".into(),
        transcript_json: None,
        target: TargetFormat::Docx,
        template_name: None,
        output_path: tmp.path().join("ata.docx"),
    };
    let path = RustDocumentConverter
        .convert(&request)
        .expect("DOCX deveria converter");
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.starts_with(b"PK\x03\x04"), "não é um ZIP");
    let mut pkg = Package::open(bytes);
    assert_text(&pkg.document(), &["Ata", "item", "a", "b", "1", "2"]);
}
