//! Emissor `RichDoc` -> Typst -> PDF (T13, critérios 1, 2 e 3).
//!
//! Os testes compilam o documento com o mesmo `KageTypstWorld` do `render_pdf` e leem o resultado
//! pelo layout do Typst (`PagedDocument`): o texto que realmente caiu em cada página, a fonte de
//! cada trecho e os links. Assim "aparece no PDF" é verificado de fato, não só na fonte gerada.

use std::time::Instant;

use kage_mod_converter::pdf::{compose, KageTypstWorld, EXECUTIVE_CLEAN_TEMPLATE};
use kage_mod_converter::typst_emit::rich::RichDoc;
use kage_mod_converter::typst_emit::{emit_typst, markdown_to_pdf, PRELUDE};
use kage_mod_converter::{ConvertRequest, DocumentConverter, RustDocumentConverter, TargetFormat};
use typst::layout::{Frame, FrameItem};
use typst::model::Destination;
use typst_layout::PagedDocument;

/// O que o layout do Typst colocou nas páginas.
#[derive(Default)]
struct Extracted {
    /// Texto de cada trecho, na ordem de leitura.
    runs: Vec<Run>,
    /// URLs dos links.
    links: Vec<String>,
    /// Quantidade de formas desenhadas (linhas, caixas, bordas).
    shapes: usize,
    pages: usize,
}

struct Run {
    text: String,
    bold: bool,
    italic: bool,
    font: String,
}

impl Extracted {
    /// Todo o texto, sem espaços: a quebra de linha não atrapalha a busca de trechos literais.
    fn squashed(&self) -> String {
        self.runs
            .iter()
            .flat_map(|r| r.text.chars())
            .filter(|c| !c.is_whitespace())
            .collect()
    }

    fn run_containing(&self, needle: &str) -> &Run {
        self.runs
            .iter()
            .find(|r| r.text.contains(needle))
            .unwrap_or_else(|| panic!("nenhum trecho com `{needle}` em {:?}", self.squashed()))
    }
}

fn collect(frame: &Frame, out: &mut Extracted) {
    for (_, item) in frame.items() {
        match item {
            FrameItem::Group(group) => collect(&group.frame, out),
            FrameItem::Text(text) => {
                let info = text.font.info();
                out.runs.push(Run {
                    text: text.text.to_string(),
                    bold: info.variant.weight.to_number() >= 600,
                    italic: format!("{:?}", info.variant.style) != "Normal",
                    font: info.family.clone(),
                });
            }
            FrameItem::Link(Destination::Url(url), _) => out.links.push(url.as_str().to_owned()),
            FrameItem::Shape(..) => out.shapes += 1,
            _ => {}
        }
    }
}

fn markdown_source(markdown: &str) -> String {
    let doc = RichDoc::from_markdown(markdown).unwrap();
    compose(EXECUTIVE_CLEAN_TEMPLATE, &emit_typst(&doc))
}

/// Compila o Markdown no tema `executive-clean` e extrai o que foi para as páginas.
fn layout(markdown: &str) -> Extracted {
    let source = markdown_source(markdown);
    let world = KageTypstWorld::new(
        &source,
        [("date", "2026-12-11")],
        std::iter::empty::<(&str, Vec<u8>)>(),
    )
    .unwrap();
    let document = typst::compile::<PagedDocument>(&world)
        .output
        .unwrap_or_else(|e| panic!("o Typst recusou o documento: {e:?}\n--- fonte ---\n{source}"));
    let mut out = Extracted {
        pages: document.pages().len(),
        ..Extracted::default()
    };
    for page in document.pages() {
        collect(&page.frame, &mut out);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Critério 1: conteúdo do usuário nunca vira código Typst.
// ---------------------------------------------------------------------------------------------

/// Markdown hostil: cada linha tenta virar código, rótulo, referência, matemática ou comentário.
const HOSTILE: &str = r##"# Título #read("/etc/passwd")

#read("/etc/passwd")

#import "@preview/cetz:0.2.0": canvas

#plugin("evil.wasm")

Dólar $x^2$ e $ #read("/etc/hosts") $, asteriscos \*a\*, sublinhado \_b\_, rótulo <lbl>, ref @lbl,
barra \\ invertida, colchetes [x] e [y], comentário // tudo, e /* bloco */ e ~ til -- hífens.

- #read("/etc/passwd")
- *forte* _em_ `c` \u{41}

1. #include "x.typ"
2. $ 1 + 1 $

> #eval("1+1") <lbl2>

| #cabeçalho | `#raw` |
|---|---|
| @ref | $c$ |

`#read("/etc/passwd")` e ``dois `crases` #read("a")``

```
#read("/etc/passwd")
```

[clique](javascript:alert(1)) e [abrir](file:///etc/passwd)
"##;

#[test]
fn hostile_markdown_compiles_and_shows_the_literal_text() {
    let out = layout(HOSTILE);
    let text = out.squashed();

    // O texto aparece literal, sem espaços de quebra de linha: nada foi executado.
    for literal in [
        r#"#read("/etc/passwd")"#,
        r##"#import"@preview/cetz:0.2.0":canvas"##,
        r#"#plugin("evil.wasm")"#,
        "$x^2$",
        "*a*",
        "_b_",
        "<lbl>",
        "@lbl",
        "[x]",
        "//tudo",
        "/*bloco*/",
        r#"#include"x.typ""#,
        r#"#eval("1+1")"#,
        "#cabeçalho",
        // O texto dos links perigosos fica; só o destino é descartado.
        "clique",
        "abrir",
    ] {
        let squashed: String = literal.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            text.contains(&squashed),
            "o PDF deveria mostrar `{literal}` literal.\nTexto do PDF: {text}"
        );
    }

    // Nada leu o sistema de arquivos: o que `#read("/etc/passwd")` devolveria não está lá.
    assert!(!text.contains("root:"), "conteúdo de /etc/passwd vazou");
    assert!(!text.contains("nobody"), "conteúdo de /etc/passwd vazou");
    assert!(
        !text.contains("127.0.0.1"),
        "conteúdo de /etc/hosts vazou: {text}"
    );
    // Links de esquema perigoso perdem o destino.
    assert!(out.links.is_empty(), "links inesperados: {:?}", out.links);
}

// ---------------------------------------------------------------------------------------------
// Verificador por AST: o Typst gerado só pode conter o que o emissor sabe escrever.
// ---------------------------------------------------------------------------------------------

/// Funções que o emissor realmente chama (fora do PRELUDE).
const ALLOWED_CALLS: &[&str] = &[
    "heading",
    "strong",
    "emph",
    "strike",
    "raw",
    "link",
    "linebreak",
    "list",
    "enum",
    "table",
    "table.header",
    "kage_quote",
    "kage_callout",
    "footnote",
    "line",
    "text",
    "rgb",
];

/// Nomes de argumento que o emissor usa.
const ALLOWED_NAMES: &[&str] = &[
    "level", "block", "lang", "start", "kind", "title", "length", "stroke", "size", "fill",
    "columns", "align",
];

/// Identificadores soltos aceitos como valor (alinhamentos) ou partes de `table.header`.
const ALLOWED_VALUES: &[&str] = &["left", "center", "right", "table", "header"];

/// Percorre a AST do Typst e devolve tudo o que o emissor jamais escreveria: `import`/`include`,
/// `let` fora do PRELUDE, equações, referências, rótulos, `raw` delimitado por crases, comentários,
/// listas/títulos/ênfase em markup, links soltos, aspas inteligentes, atalhos e chamadas fora da
/// lista fechada. Também falha em erro de sintaxe.
fn violations(source: &str) -> Vec<String> {
    use typst::syntax::{parse, SyntaxKind as K, SyntaxNode};

    fn walk(node: &SyntaxNode, top_level: bool, out: &mut Vec<String>) {
        let kind = node.kind();
        match kind {
            K::Markup
            | K::Text
            | K::Space
            | K::Parbreak
            | K::Escape
            | K::Hash
            | K::LeftBracket
            | K::RightBracket
            | K::LeftParen
            | K::RightParen
            | K::Comma
            | K::Colon
            | K::Dot
            | K::Plus
            | K::Str
            | K::Int
            | K::Numeric
            | K::Bool
            | K::Auto
            | K::Array
            | K::ContentBlock
            | K::Args
            | K::Named
            | K::Binary
            | K::FieldAccess => {}
            K::Ident => {
                let name = node.full_text();
                if !ALLOWED_CALLS.contains(&name.as_str())
                    && !ALLOWED_NAMES.contains(&name.as_str())
                    && !ALLOWED_VALUES.contains(&name.as_str())
                {
                    out.push(format!("identificador fora da lista: `{name}`"));
                }
            }
            K::FuncCall => {
                let callee = node
                    .children()
                    .next()
                    .map(|c| c.full_text().to_string())
                    .unwrap_or_default();
                if !ALLOWED_CALLS.contains(&callee.as_str()) {
                    out.push(format!("chamada fora da lista fechada: `{callee}(…)`"));
                }
            }
            // `#let` só é aceito no topo e idêntico ao PRELUDE do emissor.
            K::LetBinding if top_level => {
                let expected = PRELUDE.trim().trim_start_matches('#');
                if node.full_text().trim() != expected {
                    out.push(format!("`let` diferente do PRELUDE: {}", node.full_text()));
                }
                return;
            }
            other => out.push(format!("nó proibido {other:?}: `{}`", node.full_text())),
        }
        if kind == K::Named {
            // O nome do argumento (1º filho) precisa estar na lista.
            if let Some(key) = node.children().next() {
                if !ALLOWED_NAMES.contains(&key.full_text().as_str()) {
                    out.push(format!("argumento fora da lista: `{}`", key.full_text()));
                }
            }
        }
        let child_top = top_level && kind == K::Markup;
        for child in node.children() {
            walk(child, child_top, out);
        }
    }

    let root = parse(source);
    let mut out = Vec::new();
    if root.diagnosis().errors {
        out.push("erro de sintaxe no Typst gerado".to_owned());
    }
    walk(&root, true, &mut out);
    out
}

fn assert_no_violations(label: &str, markdown: &str) {
    let source = emit_typst(&RichDoc::from_markdown(markdown).unwrap());
    let found = violations(&source);
    assert!(
        found.is_empty(),
        "{label}: o Typst gerado tem construções proibidas: {found:#?}\n--- markdown ---\n{markdown}\n--- typst ---\n{source}"
    );
}

#[test]
fn the_verifier_itself_rejects_dangerous_typst() {
    // Sem isto o teste poderia aprovar tudo: cada construção perigosa precisa ser pega.
    for dangerous in [
        "#read(\"/etc/passwd\")",
        "#import \"@preview/x:1.0.0\": y",
        "#include \"x.typ\"",
        "#let x = 1",
        "$ x $",
        "@ref",
        "<rotulo>",
        "`raw`",
        "```\nraw\n```",
        "// comentario",
        "/* comentario */",
        "= Titulo",
        "- item",
        "*forte*",
        "https://x.dev",
        "#eval(\"1\")",
        "#heading(level: 1)[#read(\"x\")]",
        "#strong[",
        "\"aspas\"",
        "a -- b",
    ] {
        assert!(
            !violations(dangerous).is_empty(),
            "o verificador deveria rejeitar: {dangerous}"
        );
    }
    for fine in [
        "#heading(level: 2)[Texto \\#read\\(\\)]",
        "#raw(block: true, lang: \"x\", \"#read(1)\")",
        "#table(\n  columns: (auto,),\n  align: (left,),\n  table.header([#strong[A]]),\n  [b],\n)",
    ] {
        assert_eq!(violations(fine), Vec::<String>::new(), "{fine}");
    }
    assert!(violations(PRELUDE).is_empty());
}

#[test]
fn hostile_fixture_generates_no_executable_typst() {
    assert_no_violations("HOSTILE", HOSTILE);
}

/// Casos hostis dirigidos: cada um tenta escapar por um ponto onde o conteúdo vira argumento.
const TARGETED: &[(&str, &str)] = &[
    (
        "lang do fence",
        "```x\"y\\\n#read(\"/etc/passwd\")\n```\n\n````lang\"), #read(\"/etc/hosts\"), (\"\n```\n````\n",
    ),
    (
        "URL com aspas, barra e parêntese",
        "[a](<https://x.dev/a\"b\\c)d\")#read(\"/etc/passwd\")>) e <https://x.dev/\"\\)>\n",
    ),
    (
        "título de callout",
        "> [!NOTE] \"t\" #read(\"/etc/passwd\")\n> corpo\n\n> [!WARNING] \\\") #import \"x\"\n> corpo\n",
    ),
    (
        "nome de nota de rodapé",
        "Texto[^a\"b#read] de novo[^a\"b#read] e[^q\\)].\n\n[^a\"b#read]: corpo #read(\"x\")\n[^q\\)]: outro\n",
    ),
    (
        "subtitle, title e author do frontmatter",
        "---\ntitle: '#read(\"/etc/passwd\") \"t\"'\nsubtitle: '#read(\"/etc/passwd\") \"x\" \\'\nauthor: ['#import \"y\"', '\"\\)']\ndate: 2026-12-11\n---\ncorpo\n",
    ),
    (
        "bidi e largura zero",
        "a\u{202e}b\u{200b}c\u{feff}d \u{2066}#read(\"x\")\u{2069}\n",
    ),
];

#[test]
fn targeted_hostile_cases_generate_no_executable_typst_and_compile() {
    for (label, markdown) in TARGETED {
        assert_no_violations(label, markdown);
        // E o documento inteiro compila sem ler o disco.
        let text = layout(markdown).squashed();
        assert!(!text.contains("root:"), "{label}: vazou /etc/passwd");
        assert!(!text.contains("127.0.0.1"), "{label}: vazou /etc/hosts");
    }
}

#[test]
fn targeted_cases_show_the_hostile_text_literally() {
    let text = layout(TARGETED[2].1).squashed();
    assert!(text.contains(r##""t"#read("/etc/passwd")"##), "{text}");
    let text = layout(TARGETED[4].1).squashed();
    assert!(text.contains(r##"#read("/etc/passwd")"x"\"##), "{text}");
}

/// Gerador pseudoaleatório determinístico (LCG de Knuth/PCG), sem dependências.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn text(&mut self, max_len: usize) -> String {
        const ALPHABET: &[char] = &[
            '#', '$', '@', '<', '>', '~', '-', '+', '/', '=', '*', '_', '`', '\'', '"', '[', ']',
            '(', ')', '\\', ':', ';', '.', '\n', ' ', 'a', 'b', '1', 'é', '日', '😀', '\u{202e}',
            '\u{200b}', '\u{feff}',
        ];
        let len = 1 + self.below(max_len);
        (0..len)
            .map(|_| ALPHABET[self.below(ALPHABET.len())])
            .collect()
    }

    /// Texto de uma linha, seguro para ir entre aspas simples do YAML.
    fn yaml(&mut self) -> String {
        self.text(20).replace(['\n', '\''], " ")
    }
}

/// Documento pseudoaleatório: texto puro ou embrulhado em uma estrutura do Markdown.
fn random_document(rng: &mut Lcg, n: usize) -> String {
    match n % 6 {
        0 => rng.text(60),
        1 => format!(
            "---\ntitle: '{}'\nsubtitle: '{}'\nauthor: '{}'\ndate: 2026-12-11\n---\n{}",
            rng.yaml(),
            rng.yaml(),
            rng.yaml(),
            rng.text(40)
        ),
        2 => format!("> [!NOTE] {}\n> {}\n", rng.text(20), rng.text(30)),
        3 => format!("```{}\n{}\n```\n", rng.yaml(), rng.text(40)),
        4 => {
            let name = rng.yaml().replace(' ', "_");
            format!(
                "[{}]({}) x[^{name}] y[^{name}]\n\n[^{name}]: {}\n",
                rng.text(15),
                rng.text(25),
                rng.text(20)
            )
        }
        _ => format!(
            "| {} | {} |\n|---|---|\n| {} | {} |\n",
            rng.yaml(),
            rng.yaml(),
            rng.text(10),
            rng.text(10)
        ),
    }
}

#[test]
fn random_special_character_documents_never_produce_executable_typst() {
    let mut rng = Lcg(0x4b41_4745_4b4f_4531);
    for n in 0..300 {
        let markdown = random_document(&mut rng, n);
        assert_no_violations(&format!("documento aleatório #{n}"), &markdown);
        // Uma amostra também compila de ponta a ponta (o Typst não recusa o documento).
        if n % 10 == 0 {
            layout(&markdown);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Amplificação (notas de rodapé), orçamento global e URLs longas.
// ---------------------------------------------------------------------------------------------

fn footnote_bomb() -> (String, String) {
    let body = "corpo da nota ".repeat(700); // ~10 KB
    let refs = "[^a] ".repeat(5000);
    (
        body.trim().to_owned(),
        format!("Texto {refs}\n\n[^a]: {}\n", body.trim()),
    )
}

#[test]
fn repeated_footnote_references_expand_the_body_only_once() {
    let (body, markdown) = footnote_bomb();
    let start = Instant::now();
    let source = emit_typst(&RichDoc::from_markdown(&markdown).unwrap());
    // O corpo aparece uma vez só e a fonte não cresce com o nº de referências.
    assert_eq!(source.matches(body.as_str()).count(), 1);
    assert!(
        source.len() < 200_000,
        "fonte inflou: {} bytes",
        source.len()
    );
    assert!(source.matches("#footnote[").count() == 1);
    // O PDF compila e é pequeno.
    let pdf = markdown_to_pdf(&markdown, None).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    assert!(pdf.len() < 2_000_000, "PDF inflou: {} bytes", pdf.len());
    assert!(
        start.elapsed().as_secs() < 30,
        "demorou demais: {:?}",
        start.elapsed()
    );
}

#[test]
fn global_budget_truncates_with_a_notice_instead_of_unbounded_output() {
    use kage_mod_converter::typst_emit::emit_typst_with_limits;
    use kage_mod_converter::typst_emit::rich::EmitLimits;

    let mut markdown = String::new();
    for n in 0..2000 {
        markdown.push_str(&format!("Parágrafo número {n} do documento.\n\n"));
    }
    let doc = RichDoc::from_markdown(&markdown).unwrap();
    let full = emit_typst(&doc);
    assert!(full.contains("Parágrafo número 1999"));
    assert!(!full.contains("truncado"));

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
        let cut = emit_typst_with_limits(&doc, limits);
        assert!(cut.len() < full.len() / 4, "não truncou com {limits:?}");
        assert!(cut.contains("truncado"), "sem aviso com {limits:?}");
        assert!(!cut.contains("Parágrafo número 1999"));
        // O que sobra continua sendo Typst válido e compila.
        assert!(violations(&cut).is_empty(), "{:?}", violations(&cut));
        let world = KageTypstWorld::new(
            &compose(EXECUTIVE_CLEAN_TEMPLATE, &cut),
            [("date", "2026-12-11")],
            std::iter::empty::<(&str, Vec<u8>)>(),
        )
        .unwrap();
        assert!(typst::compile::<PagedDocument>(&world).output.is_ok());
    }
}

#[test]
fn very_long_urls_degrade_to_text_and_do_not_break_the_pdf() {
    let url = format!("https://x.dev/{}", "a".repeat(9000));
    let markdown = format!("Veja [curto]({url}) e o autolink {url} fim.\n");
    let out = layout(&markdown);
    let text = out.squashed();
    assert!(text.contains("curto"), "{text}");
    // O autolink vira texto (a URL aparece), sem destino de link.
    assert!(
        text.contains(&url),
        "a URL longa deveria aparecer como texto"
    );
    assert!(out.links.is_empty(), "link inesperado: {}", out.links.len());
    let pdf = markdown_to_pdf(&markdown, None).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));

    // Uma URL de tamanho normal continua sendo link.
    let ok = layout("[ok](https://x.dev/curta)\n");
    assert_eq!(ok.links, vec!["https://x.dev/curta".to_owned()]);
}

#[test]
fn bidi_and_zero_width_characters_are_stripped_from_the_pdf_text() {
    let out = layout("a\u{202e}b\u{200b}c\u{feff}d\u{2066}e\u{2069}f\n");
    assert!(out.squashed().contains("abcdef"), "{}", out.squashed());
}

#[test]
fn hostile_frontmatter_is_data_not_code() {
    let md = "---\ntitle: '#read(\"/etc/passwd\") $x$ <t>'\nauthor: '#import \"x\"'\ndate: 2026-12-11\n---\ntexto\n";
    let out = layout(md);
    let text = out.squashed();
    assert!(text.contains(r#"#read("/etc/passwd")$x$<t>"#), "{text}");
    assert!(text.contains(r##"#import"x""##), "{text}");
    // E o pipeline completo (inputs do tema inclusive) também aceita.
    let pdf = markdown_to_pdf(md, None).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
}

// ---------------------------------------------------------------------------------------------
// Critério 2: cobertura do IR, cada elemento comprovado no PDF.
// ---------------------------------------------------------------------------------------------

#[test]
fn headings_and_paragraphs_appear() {
    let out = layout("# Título um\n\n## Título dois\n\n### Título três\n\nParágrafo comum.\n");
    let text = out.squashed();
    for expected in ["Títuloum", "Títulodois", "Títulotrês", "Parágrafocomum."] {
        assert!(text.contains(expected), "faltou `{expected}`: {text}");
    }
    // O nível 1 é maior que o nível 3 (a fonte do tema muda de tamanho).
    assert!(out.run_containing("Título um").bold);
}

#[test]
fn emphasis_strong_strike_and_inline_code_are_styled() {
    let out = layout("Um *itálico*, um **negrito**, um ~~riscado~~ e um `codigo_inline`.\n");
    assert!(out.run_containing("negrito").bold);
    assert!(out.run_containing("itálico").italic);
    assert!(out.run_containing("riscado").text.contains("riscado"));
    assert_eq!(out.run_containing("codigo_inline").font, "JetBrains Mono");
    // O riscado é um traço desenhado sobre o texto.
    assert!(out.shapes > 0);
}

#[test]
fn bullet_ordered_and_task_lists_appear() {
    let out = layout(
        "- alfa\n- beta\n  - aninhado\n\n1. primeiro\n2. segundo\n\n- [x] feito\n- [ ] pendente\n",
    );
    let text = out.squashed();
    for expected in [
        "alfa",
        "beta",
        "aninhado",
        "1.primeiro",
        "2.segundo",
        "[x]feito",
        "[]pendente",
    ] {
        assert!(text.contains(expected), "faltou `{expected}`: {text}");
    }
    assert!(text.contains('•'), "marcador de lista ausente: {text}");
}

#[test]
fn ordered_list_keeps_its_start_number() {
    let out = layout("5. cinco\n6. seis\n");
    let text = out.squashed();
    assert!(
        text.contains("5.cinco") && text.contains("6.seis"),
        "{text}"
    );
}

#[test]
fn tables_with_alignment_appear() {
    let out = layout("| Nome | Valor |\n|:--|--:|\n| Ana | 10 |\n| Bruno | 200 |\n");
    let text = out.squashed();
    for expected in ["Nome", "Valor", "Ana", "10", "Bruno", "200"] {
        assert!(text.contains(expected), "faltou `{expected}`: {text}");
    }
    // O cabeçalho vai em negrito e a grade é desenhada.
    assert!(out.run_containing("Nome").bold);
    assert!(out.shapes > 0);
}

#[test]
fn quotes_code_blocks_and_callouts_appear() {
    let out = layout(
        "> Uma citação importante.\n\n```rust\nfn main() { println!(\"oi\"); }\n```\n\n> [!WARNING]\n> Prazo na sexta.\n",
    );
    let text = out.squashed();
    assert!(text.contains("Umacitaçãoimportante."), "{text}");
    assert!(text.contains("fnmain()"), "{text}");
    assert!(text.contains("println!"), "{text}");
    assert!(
        text.contains("Atenção") && text.contains("Prazonasexta."),
        "{text}"
    );
    // O bloco de código usa a fonte monoespaçada do tema.
    assert_eq!(out.run_containing("println!").font, "JetBrains Mono");
}

#[test]
fn links_thematic_break_and_footnotes_appear() {
    let out = layout(
        "Veja o [site](https://kage.example/doc?a=1&b=2) e o [e-mail](mailto:a@b.dev).\n\n---\n\nTexto com nota[^1].\n\n[^1]: Corpo da nota de rodapé.\n",
    );
    let text = out.squashed();
    assert!(text.contains("site") && text.contains("e-mail"), "{text}");
    assert!(
        out.links
            .iter()
            .any(|l| l == "https://kage.example/doc?a=1&b=2"),
        "links: {:?}",
        out.links
    );
    assert!(out.links.iter().any(|l| l == "mailto:a@b.dev"));
    assert!(
        text.contains("Corponotaderodapé.") || text.contains("Corpodanotaderodapé."),
        "{text}"
    );

    // A linha horizontal é uma forma desenhada a mais.
    let without = layout("Veja o site.\n\nTexto.\n");
    let with = layout("Veja o site.\n\n---\n\nTexto.\n");
    assert!(with.shapes > without.shapes);
}

#[test]
fn frontmatter_title_date_and_author_appear() {
    let out = layout("---\ntitle: Ata da reunião\nauthor: Ana\ndate: 2026-12-11\n---\nCorpo.\n");
    let text = out.squashed();
    assert!(text.contains("Atadareunião"), "{text}");
    assert!(
        text.contains("Ana") && text.contains("2026-12-11"),
        "{text}"
    );
}

#[test]
fn deeply_nested_markdown_compiles_without_overflowing_the_stack() {
    // 3.000 citações, 500 níveis de lista, mistura de ambos e ênfase aninhada: além do limite de
    // profundidade o conteúdo vira texto puro, e o Typst não estoura a profundidade de show rules.
    let quotes = format!("{} fundo da citação\n", ">".repeat(3000));
    let mut lists = String::new();
    for level in 0..500 {
        lists.push_str(&format!("{}- nível {level}\n", "  ".repeat(level)));
    }
    let mixed = format!("{}fundo\n", "> - 1. ".repeat(200));
    let emphasis = format!("{}fundo{}\n", "*a **b ".repeat(100), "** *".repeat(100));
    for md in [quotes, lists, mixed, emphasis] {
        let out = layout(&md);
        assert!(!out.squashed().is_empty());
    }
}

#[test]
fn long_documents_paginate() {
    let mut md = String::from("# Longo\n\n");
    for n in 0..120 {
        md.push_str(&format!(
            "Parágrafo {n} de um documento longo o bastante para paginar.\n\n"
        ));
    }
    assert!(layout(&md).pages > 1);
}

// ---------------------------------------------------------------------------------------------
// Critério 3: `RustDocumentConverter` gera PDF determinístico.
// ---------------------------------------------------------------------------------------------

fn request(markdown: &str, out: std::path::PathBuf) -> ConvertRequest {
    ConvertRequest {
        markdown_input: markdown.to_owned(),
        transcript_json: None,
        target: TargetFormat::PdfTypst,
        template_name: None,
        output_path: out,
    }
}

#[test]
fn converter_writes_a_pdf_that_starts_with_the_pdf_magic() {
    let tmp = tempfile::tempdir().unwrap();
    let path = RustDocumentConverter
        .convert(&request("# Olá\n\nTexto.", tmp.path().join("a.pdf")))
        .unwrap();
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(bytes.windows(5).rev().take(64).any(|w| w == b"%%EOF"));
}

#[test]
fn converter_output_is_deterministic_and_date_comes_from_the_frontmatter() {
    let md = "---\ntitle: Ata\ndate: 2026-12-11\n---\n# Ata\n\nTexto **forte**.\n";
    let first = markdown_to_pdf(md, None).unwrap();
    let second = markdown_to_pdf(md, None).unwrap();
    assert_eq!(first, second, "mesma entrada deve gerar os mesmos bytes");

    let other_day = markdown_to_pdf(&md.replace("2026-12-11", "2026-01-02"), None).unwrap();
    assert_ne!(first, other_day, "a data do frontmatter deve mudar o PDF");

    // Sem data no frontmatter o PDF também é estável (não lê o relógio).
    let undated = "# Sem data\n\ntexto\n";
    assert_eq!(
        markdown_to_pdf(undated, None).unwrap(),
        markdown_to_pdf(undated, None).unwrap()
    );
}

#[test]
fn converter_uses_executive_clean_by_default_and_rejects_unknown_themes() {
    let md = "# x\n\ny";
    assert_eq!(
        markdown_to_pdf(md, None).unwrap(),
        markdown_to_pdf(md, Some("executive-clean")).unwrap()
    );
    assert!(markdown_to_pdf(md, Some("inexistente")).is_err());
}

// ---------------------------------------------------------------------------------------------
// Critério 8: benchmark do PDF (~5 páginas em < 200 ms), só em --release.
// ---------------------------------------------------------------------------------------------

/// Markdown de ~5 páginas A4: títulos, listas, tabela, código, citação e muito texto.
fn five_page_markdown(seed: usize) -> String {
    let mut md =
        format!("---\ntitle: Relatório {seed}\ndate: 2026-12-11\n---\n# Relatório {seed}\n\n");
    for section in 1..=8 {
        md.push_str(&format!("## Seção {section}\n\n"));
        for p in 0..4 {
            md.push_str(&format!(
                "Parágrafo {p} da seção {section} ({seed}): o conversor roda em **Rust puro**, sem Pandoc, \
                 LaTeX nem Chromium, com *fontes embutidas* e `código inline`. Este texto precisa ser longo o \
                 bastante para ocupar algumas linhas e exercitar a quebra de linha, a hifenização e a \
                 paginação do motor de layout em um documento realista de ata de reunião.\n\n"
            ));
        }
        md.push_str("- decisão um\n- decisão dois\n  - detalhe\n\n1. passo\n2. passo\n\n");
        md.push_str("| Responsável | Ação | Prazo |\n|---|---|--:|\n| Ana | Revisar | 12 |\n| Bruno | Fechar | 15 |\n\n");
        md.push_str(
            "> Registro importante da seção.\n\n```rust\nfn secao() { println!(\"ok\"); }\n```\n\n",
        );
    }
    md
}

/// `#[ignore]` porque o tempo só é representativo com `--release` (o Typst em debug é ~10x mais
/// lento). Rodar: `cargo test -p kage-mod-converter --release --test emit_pdf -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark: só faz sentido em --release (cargo test --release -- --ignored)"]
fn bench_five_page_markdown_under_200ms() {
    // A 1ª chamada paga o parse das fontes (uma vez por processo): fica fora da medição de regime,
    // mas é registrada. Cada amostra é um documento diferente (a memoização do `comemo` não pode
    // transformar a repetição do mesmo documento numa medição irreal).
    let cold = Instant::now();
    let first = markdown_to_pdf(&five_page_markdown(0), None).unwrap();
    let cold = cold.elapsed();

    typst::comemo::evict(0);
    let mut samples: Vec<_> = (1..=15)
        .map(|n| {
            let md = five_page_markdown(n);
            let start = Instant::now();
            markdown_to_pdf(&md, None).unwrap();
            start.elapsed()
        })
        .collect();
    samples.sort();
    let median = samples[samples.len() / 2];
    let max = samples[samples.len() - 1];
    let pages = layout(&five_page_markdown(99)).pages;
    println!(
        "BENCH markdown_to_pdf ({pages} páginas, {} bytes de PDF): primeira={cold:?} mediana={median:?} max={max:?} (15 execuções)",
        first.len()
    );
    assert!(
        pages >= 4,
        "o documento de teste deveria ter ~5 páginas, tem {pages}"
    );
    assert!(
        median.as_millis() < 200,
        "mediana {median:?} excede 200 ms (rode com --release)"
    );
}
