//! Emissor [`DocumentIr`] -> DOCX com `docx-rs` (RFC 04 §3.3.3). Sem rede, sem LibreOffice.
//!
//! O arquivo é um pacote OOXML montado em memória: estilos `Heading1`..`Heading6`, `Code` e
//! `Quote`; listas com numeração real do Word (marcadores e números reiniciáveis, aninhadas até
//! 9 níveis); tarefas como `[x]`/`[ ]`; tabelas com borda `#D1D5DB` e cabeçalho `#F3F4F6` em
//! negrito; hiperlinks clicáveis; notas de rodapé nativas; callouts sombreados; rodapé com título,
//! data e número de página. Imagens viram o texto alternativo ([`image_label`]).
//!
//! O DOCX é XML, não código: não há nada para "escapar" contra execução, mas o texto é
//! higienizado ([`clean`]) porque caracteres de controle quebram o XML, e as URLs de hiperlink
//! só passam pelo filtro [`safe_url`] (`http`, `https`, `mailto`).
//!
//! Diferente do PDF, a saída **não é byte a byte determinística** (o `docx-rs` gera ids de
//! parágrafo aleatórios); o conteúdo é o mesmo para a mesma entrada.

use std::collections::HashSet;
use std::io::Cursor;

use docx_rs::{
    AbstractNumbering, AlignmentType, BorderType, Docx, Footer, Footnote, Hyperlink, HyperlinkType,
    IndentLevel, Level, LevelJc, LevelText, LineSpacing, NumberFormat, Numbering, NumberingId,
    PageNum, Paragraph, ParagraphBorder, ParagraphBorderPosition, Run, RunFonts, Shading,
    SpecialIndentType, Start, Style, StyleType, Table, TableBorder, TableBorderPosition, TableCell,
    TableRow, WidthType,
};

use crate::emit::{is_invisible_format, safe_url, Budget, EmitLimits, TRUNCATION_NOTICE};
use crate::ir::{
    image_label, plain_text, CalloutKind, ColumnAlign, DocumentIr, IrBlock, IrInline, ListItem,
    MAX_DEPTH,
};
use crate::{markdown, ConvertError};

const BODY_FONT: &str = "Calibri";
const MONO_FONT: &str = "Consolas";
const BORDER_GRAY: &str = "D1D5DB";
const HEADER_FILL: &str = "F3F4F6";
const CODE_FILL: &str = "F9FAFB";
/// Largura útil da página A4 com margens padrão, em twips: base da grade das tabelas.
const TABLE_WIDTH: usize = 9000;
/// Níveis de lista que o Word suporta (0 a 8).
const MAX_LIST_LEVEL: usize = 8;

/// Converte Markdown em DOCX (bytes de um ZIP OOXML).
///
/// # Erros
/// - [`ConvertError::Parse`] se o Markdown/frontmatter não puder ser lido;
/// - [`ConvertError::Render`] se o empacotamento do ZIP falhar.
pub fn markdown_to_docx(markdown: &str) -> Result<Vec<u8>, ConvertError> {
    let doc = markdown::parse(markdown)?;
    emit_docx(&doc)
}

/// Emite o DOCX de um [`DocumentIr`].
///
/// # Erros
/// [`ConvertError::Render`] se o empacotamento do ZIP falhar.
pub fn emit_docx(doc: &DocumentIr) -> Result<Vec<u8>, ConvertError> {
    emit_docx_with_limits(doc, EmitLimits::default())
}

/// Como [`emit_docx`], com limites explícitos. Estourado o orçamento, o conteúdo restante é
/// cortado e o documento termina com um aviso em texto, sem pânico nem saída ilimitada.
///
/// # Erros
/// [`ConvertError::Render`] se o empacotamento do ZIP falhar.
pub fn emit_docx_with_limits(
    doc: &DocumentIr,
    limits: EmitLimits,
) -> Result<Vec<u8>, ConvertError> {
    let mut builder = Builder::new(doc, limits);
    let mut parts = builder.front_matter();
    parts.extend(builder.blocks(&doc.blocks, &Ctx::default()));
    if builder.budget.truncated() {
        parts.push(Part::para(
            Paragraph::new().add_run(Run::new().add_text(clean(TRUNCATION_NOTICE)).italic()),
        ));
    }

    let mut docx = base_docx(doc);
    for (abstract_numbering, numbering) in builder.numberings {
        docx = docx
            .add_abstract_numbering(abstract_numbering)
            .add_numbering(numbering);
    }
    for part in parts {
        docx = match part {
            Part::Para(p) => docx.add_paragraph(*p),
            Part::Table(t) => docx.add_table(*t),
        };
    }
    // Word exige um parágrafo depois de uma tabela final.
    docx = docx.add_paragraph(Paragraph::new());

    let mut buffer = Cursor::new(Vec::new());
    docx.build()
        .pack(&mut buffer)
        .map_err(|e| ConvertError::Render(format!("falha ao empacotar o DOCX: {e}")))?;
    Ok(buffer.into_inner())
}

/// Estilos, fontes, metadados e rodapé do pacote.
fn base_docx(doc: &DocumentIr) -> Docx {
    let fonts = || {
        RunFonts::new()
            .ascii(BODY_FONT)
            .hi_ansi(BODY_FONT)
            .east_asia(BODY_FONT)
            .cs(BODY_FONT)
    };
    let mono = || {
        RunFonts::new()
            .ascii(MONO_FONT)
            .hi_ansi(MONO_FONT)
            .east_asia(MONO_FONT)
            .cs(MONO_FONT)
    };

    // Metadados determinísticos: a data vem do frontmatter, nunca do relógio.
    let stamp = doc.meta.iso_date().map_or_else(
        || "1970-01-01T00:00:00Z".to_owned(),
        |d| format!("{d}T00:00:00Z"),
    );

    let mut docx = Docx::new()
        .created_at(&stamp)
        .updated_at(&stamp)
        .default_fonts(fonts())
        .default_size(22)
        .default_line_spacing(LineSpacing::new().after(120).line(276));

    // (tamanho em meios-pontos, antes, depois)
    let heading_sizes = [
        (36, 360, 160),
        (30, 300, 120),
        (26, 240, 100),
        (24, 200, 80),
        (22, 160, 60),
        (22, 160, 60),
    ];
    for (n, (size, before, after)) in heading_sizes.iter().enumerate() {
        let id = format!("Heading{}", n + 1);
        docx = docx.add_style(
            Style::new(id, StyleType::Paragraph)
                .name(format!("Heading {}", n + 1))
                .based_on("Normal")
                .next("Normal")
                .size(*size)
                .bold()
                .color("111827")
                .line_spacing(LineSpacing::new().before(*before).after(*after))
                .outline_lvl(n),
        );
    }
    docx = docx
        .add_style(
            Style::new("Code", StyleType::Paragraph)
                .name("Code")
                .based_on("Normal")
                .fonts(mono())
                .size(19)
                .line_spacing(LineSpacing::new().before(0).after(0).line(240)),
        )
        .add_style(
            Style::new("Quote", StyleType::Paragraph)
                .name("Quote")
                .based_on("Normal")
                .italic()
                .color("4B5563"),
        );

    // Rodapé: título · data · página.
    let mut footer_text = Vec::new();
    if let Some(title) = doc.display_title() {
        footer_text.push(title);
    }
    if let Some(date) = doc.meta.date.as_deref().filter(|d| !d.trim().is_empty()) {
        footer_text.push(date.trim().to_owned());
    }
    let mut footer_paragraph = Paragraph::new().align(AlignmentType::Right);
    let prefix = if footer_text.is_empty() {
        "Página ".to_owned()
    } else {
        format!("{} · Página ", footer_text.join(" · "))
    };
    footer_paragraph =
        footer_paragraph.add_run(Run::new().add_text(clean(&prefix)).size(17).color("6B7280"));
    footer_paragraph = footer_paragraph.add_page_num(PageNum::new());
    docx = docx.footer(Footer::new().add_paragraph(footer_paragraph));
    docx
}

/// Texto seguro para XML: caracteres de controle e de formatação invisível (bidi, largura zero)
/// somem, quebras e tabs viram espaço.
fn clean(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
            '\u{FFFE}' | '\u{FFFF}' => None,
            c if is_invisible_format(c) => None,
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

/// Elemento de nível de documento.
enum Part {
    // `Box`: um `Paragraph` do `docx-rs` tem ~2,4 KiB e uma `Table` ~0,6 KiB, o que incha cada
    // `Vec<Part>` e a pilha.
    Para(Box<Paragraph>),
    Table(Box<Table>),
}

impl Part {
    fn para(p: Paragraph) -> Self {
        Self::Para(Box::new(p))
    }
}

/// Contexto de renderização de um bloco.
#[derive(Clone, Default)]
struct Ctx {
    /// Profundidade de citações (recuo e borda).
    quote: usize,
    /// Profundidade de listas (0 = fora de lista).
    list_depth: usize,
    /// Callout em volta: (preenchimento, cor da borda esquerda).
    shade: Option<(&'static str, &'static str)>,
    /// Dentro de nota de rodapé: sem numeração nem tabelas reais.
    in_footnote: bool,
}

/// Formatação inline acumulada.
#[derive(Clone, Copy, Default)]
struct Fmt {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
}

/// Trecho de um parágrafo.
enum Piece {
    Run(Box<Run>),
    Link(Hyperlink),
}

impl Piece {
    fn run(r: Run) -> Self {
        Self::Run(Box::new(r))
    }
}

struct Builder<'a> {
    doc: &'a DocumentIr,
    numberings: Vec<(AbstractNumbering, Numbering)>,
    bullet: Option<usize>,
    next_numbering: usize,
    budget: Budget,
    /// Notas cujo corpo já foi expandido: só a 1ª referência de cada nome o expande.
    seen_footnotes: HashSet<String>,
}

impl<'a> Builder<'a> {
    fn new(doc: &'a DocumentIr, limits: EmitLimits) -> Self {
        Self {
            doc,
            numberings: Vec::new(),
            bullet: None,
            next_numbering: 1,
            budget: Budget::new(limits),
            seen_footnotes: HashSet::new(),
        }
    }

    /// Título (do frontmatter, se o corpo não abre com `# Título`) e linha de autoria.
    fn front_matter(&self) -> Vec<Part> {
        let mut parts = Vec::new();
        let body_has_title = self.doc.body_opens_with_title();
        if let Some(title) = self.doc.meta.title.as_deref().filter(|_| !body_has_title) {
            parts.push(Part::para(
                Paragraph::new()
                    .style("Heading1")
                    .keep_next(true)
                    .add_run(Run::new().add_text(clean(title.trim()))),
            ));
        }
        let byline: Vec<String> = [
            self.doc.meta.subtitle.as_deref(),
            self.doc.meta.author.as_deref(),
            self.doc.meta.date.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(|s| clean(s.trim()))
        .filter(|s| !s.is_empty())
        .collect();
        if !byline.is_empty() {
            parts.push(Part::para(
                Paragraph::new().add_run(
                    Run::new()
                        .add_text(byline.join(" · "))
                        .size(19)
                        .color("6B7280"),
                ),
            ));
        }
        parts
    }

    fn blocks(&mut self, blocks: &[IrBlock], ctx: &Ctx) -> Vec<Part> {
        let mut out = Vec::new();
        for block in blocks {
            self.block(block, ctx, &mut out);
        }
        out
    }

    /// Despachante fino: cada tipo de bloco mora num método próprio. A recursão (citações,
    /// callouts, itens de lista) passa por aqui, então o quadro de pilha deste método precisa ser
    /// pequeno (em debug, um `match` grande reserva espaço para todos os braços de uma vez).
    fn block(&mut self, block: &IrBlock, ctx: &Ctx, out: &mut Vec<Part>) {
        if !self.budget.spend(0) {
            return;
        }
        match block {
            IrBlock::Heading { level, inlines } => self.heading(*level, inlines, ctx, out),
            IrBlock::Paragraph(content) => self.paragraph(content, ctx, out),
            IrBlock::List {
                ordered,
                start,
                items,
            } => self.list(*ordered, *start, items, ctx, out),
            IrBlock::Table {
                alignments,
                headers,
                rows,
            } => self.table(alignments, headers, rows, ctx, out),
            IrBlock::CodeBlock { code, .. } => self.code(code, ctx, out),
            IrBlock::BlockQuote(blocks) => self.quote(blocks, ctx, out),
            IrBlock::Callout {
                kind,
                title,
                blocks,
            } => self.callout(*kind, title, blocks, ctx, out),
            IrBlock::ThematicBreak => rule(out),
        }
    }

    #[inline(never)]
    fn heading(&mut self, level: u8, content: &[IrInline], ctx: &Ctx, out: &mut Vec<Part>) {
        let style = format!("Heading{}", level.clamp(1, 6));
        let pieces = self.pieces(content, Fmt::default(), ctx, 0);
        out.push(Part::para(fill(
            Paragraph::new().style(&style).keep_next(true),
            pieces,
        )));
    }

    #[inline(never)]
    fn paragraph(&mut self, content: &[IrInline], ctx: &Ctx, out: &mut Vec<Part>) {
        let pieces = self.pieces(content, Fmt::default(), ctx, 0);
        out.push(Part::para(self.styled(fill(Paragraph::new(), pieces), ctx)));
    }

    #[inline(never)]
    fn code(&self, code: &str, ctx: &Ctx, out: &mut Vec<Part>) {
        let code = code.strip_suffix('\n').unwrap_or(code);
        for line in code.split('\n') {
            let text = clean(&line.replace('\t', "    "));
            let mut p = Paragraph::new()
                .style("Code")
                .add_run(Run::new().add_text(text));
            p.property = p.property.shading(Shading::new().fill(CODE_FILL));
            out.push(Part::para(self.indented(p, ctx)));
        }
    }

    #[inline(never)]
    fn quote(&mut self, blocks: &[IrBlock], ctx: &Ctx, out: &mut Vec<Part>) {
        let inner = Ctx {
            quote: ctx.quote + 1,
            ..ctx.clone()
        };
        for block in blocks {
            self.block(block, &inner, out);
        }
    }

    #[inline(never)]
    fn callout(
        &mut self,
        kind: CalloutKind,
        title: &str,
        blocks: &[IrBlock],
        ctx: &Ctx,
        out: &mut Vec<Part>,
    ) {
        let (fill_color, border, title_color) = callout_palette(kind);
        let inner = Ctx {
            shade: Some((fill_color, border)),
            ..ctx.clone()
        };
        let title_run = Run::new().add_text(clean(title)).bold().color(title_color);
        out.push(Part::para(
            self.styled(Paragraph::new().add_run(title_run), &inner),
        ));
        for block in blocks {
            self.block(block, &inner, out);
        }
    }

    /// Aplica estilo de citação/callout e recuo ao parágrafo.
    fn styled(&self, mut p: Paragraph, ctx: &Ctx) -> Paragraph {
        if ctx.quote > 0 {
            p = p.style("Quote");
        }
        if let Some((fill_color, border)) = ctx.shade {
            p.property = p
                .property
                .shading(Shading::new().fill(fill_color))
                .set_border(
                    ParagraphBorder::new(ParagraphBorderPosition::Left)
                        .val(BorderType::Single)
                        .size(18)
                        .space(6)
                        .color(border),
                );
        } else if ctx.quote > 0 {
            p.property = p.property.set_border(
                ParagraphBorder::new(ParagraphBorderPosition::Left)
                    .val(BorderType::Single)
                    .size(12)
                    .space(8)
                    .color(BORDER_GRAY),
            );
        }
        self.indented(p, ctx)
    }

    /// Recuo à esquerda: citações, callouts e continuação de itens de lista.
    fn indented(&self, p: Paragraph, ctx: &Ctx) -> Paragraph {
        let mut left = 360 * ctx.quote as i32 + if ctx.shade.is_some() { 120 } else { 0 };
        if ctx.list_depth > 0 {
            left += 720 * ctx.list_depth.min(MAX_LIST_LEVEL + 1) as i32;
        }
        if left > 0 {
            p.indent(Some(left), None, None, None)
        } else {
            p
        }
    }

    fn list(
        &mut self,
        ordered: bool,
        start: usize,
        items: &[ListItem],
        ctx: &Ctx,
        out: &mut Vec<Part>,
    ) {
        let level = ctx.list_depth.min(MAX_LIST_LEVEL);
        let numbering_id = if ctx.in_footnote {
            None
        } else if ordered {
            Some(self.ordered_numbering(start, level))
        } else {
            Some(self.bullet_numbering())
        };

        for (n, item) in items.iter().enumerate() {
            let marker = match item.checked {
                Some(true) => "[x] ",
                Some(false) => "[ ] ",
                None => "",
            };
            // Sem numeração real (nota de rodapé): marcador em texto.
            let manual = if numbering_id.is_none() {
                if ordered {
                    format!("{}. ", start + n)
                } else {
                    "• ".to_owned()
                }
            } else {
                String::new()
            };
            let prefix = format!("{manual}{marker}");

            let inner = Ctx {
                list_depth: ctx.list_depth + 1,
                ..ctx.clone()
            };
            let mut blocks = item.blocks.iter();
            // O primeiro parágrafo do item carrega o marcador; os demais, só o recuo.
            let first = match item.blocks.first() {
                Some(IrBlock::Paragraph(content)) => {
                    blocks.next();
                    self.pieces(content, Fmt::default(), ctx, 0)
                }
                _ => Vec::new(),
            };
            let mut p = Paragraph::new();
            if !prefix.is_empty() {
                p = p.add_run(Run::new().add_text(clean(&prefix)));
            }
            p = fill(p, first);
            if let Some(id) = numbering_id {
                p = p.numbering(NumberingId::new(id), IndentLevel::new(level));
            } else {
                p = self.indented(p, &inner);
            }
            if ctx.shade.is_some() || ctx.quote > 0 {
                p = self.shaded_only(p, ctx);
            }
            out.push(Part::para(p));

            let rest: Vec<IrBlock> = blocks.cloned().collect();
            for block in &rest {
                self.block(block, &inner, out);
            }
        }
    }

    /// Só o sombreado/borda de callout ou citação (o recuo vem da numeração).
    fn shaded_only(&self, mut p: Paragraph, ctx: &Ctx) -> Paragraph {
        if let Some((fill_color, _)) = ctx.shade {
            p.property = p.property.shading(Shading::new().fill(fill_color));
        }
        p
    }

    fn bullet_numbering(&mut self) -> usize {
        if let Some(id) = self.bullet {
            return id;
        }
        let id = self.next_id();
        let mut abstract_numbering = AbstractNumbering::new(id);
        for level in 0..=MAX_LIST_LEVEL {
            abstract_numbering = abstract_numbering.add_level(
                Level::new(
                    level,
                    Start::new(1),
                    NumberFormat::new("bullet"),
                    LevelText::new(["•", "◦", "▪"][level % 3]),
                    LevelJc::new("left"),
                )
                .indent(
                    Some(720 * (level as i32 + 1)),
                    Some(SpecialIndentType::Hanging(360)),
                    None,
                    None,
                ),
            );
        }
        self.numberings
            .push((abstract_numbering, Numbering::new(id, id)));
        self.bullet = Some(id);
        id
    }

    /// Cada lista ordenada ganha a sua numeração, para reiniciar (ou começar em `start`).
    fn ordered_numbering(&mut self, start: usize, own_level: usize) -> usize {
        let id = self.next_id();
        let mut abstract_numbering = AbstractNumbering::new(id);
        for level in 0..=MAX_LIST_LEVEL {
            let first = if level == own_level { start } else { 1 };
            abstract_numbering = abstract_numbering.add_level(
                Level::new(
                    level,
                    Start::new(first),
                    NumberFormat::new("decimal"),
                    LevelText::new(format!("%{}.", level + 1)),
                    LevelJc::new("left"),
                )
                .indent(
                    Some(720 * (level as i32 + 1)),
                    Some(SpecialIndentType::Hanging(360)),
                    None,
                    None,
                ),
            );
        }
        self.numberings
            .push((abstract_numbering, Numbering::new(id, id)));
        id
    }

    fn next_id(&mut self) -> usize {
        let id = self.next_numbering;
        self.next_numbering += 1;
        id
    }

    fn table(
        &mut self,
        aligns: &[ColumnAlign],
        header: &[Vec<IrInline>],
        rows: &[Vec<Vec<IrInline>>],
        ctx: &Ctx,
        out: &mut Vec<Part>,
    ) {
        // Em nota de rodapé não há tabela: cada linha vira um parágrafo "a | b | c".
        if ctx.in_footnote {
            for row in std::iter::once(header).chain(rows.iter().map(Vec::as_slice)) {
                let text = row
                    .iter()
                    .map(|cell| clean(&plain_text(cell)))
                    .collect::<Vec<_>>()
                    .join(" | ");
                out.push(Part::para(
                    Paragraph::new().add_run(Run::new().add_text(text)),
                ));
            }
            return;
        }

        let columns = aligns.len().max(1);
        let width = TABLE_WIDTH / columns;
        let mut table_rows = Vec::new();
        for (index, row) in std::iter::once(header)
            .chain(rows.iter().map(Vec::as_slice))
            .enumerate()
        {
            let is_header = index == 0;
            let cells: Vec<TableCell> = (0..columns)
                .map(|c| {
                    let inlines = row.get(c).map_or(&[][..], Vec::as_slice);
                    let fmt = Fmt {
                        bold: is_header,
                        ..Fmt::default()
                    };
                    let pieces = self.pieces(inlines, fmt, ctx, 0);
                    let align = match aligns.get(c).copied().unwrap_or(ColumnAlign::Left) {
                        ColumnAlign::Left => AlignmentType::Left,
                        ColumnAlign::Center => AlignmentType::Center,
                        ColumnAlign::Right => AlignmentType::Right,
                    };
                    let mut cell = TableCell::new()
                        .width(width, WidthType::Dxa)
                        .add_paragraph(fill(Paragraph::new().align(align), pieces));
                    if is_header {
                        cell = cell.shading(Shading::new().fill(HEADER_FILL));
                    }
                    cell
                })
                .collect();
            table_rows.push(TableRow::new(cells));
        }

        let mut table = Table::new(table_rows).set_grid(vec![width; columns]);
        for position in [
            TableBorderPosition::Top,
            TableBorderPosition::Bottom,
            TableBorderPosition::Left,
            TableBorderPosition::Right,
            TableBorderPosition::InsideH,
            TableBorderPosition::InsideV,
        ] {
            table = table.set_border(
                TableBorder::new(position)
                    .color(BORDER_GRAY)
                    .size(4)
                    .border_type(BorderType::Single),
            );
        }
        out.push(Part::Table(Box::new(table)));
        // Separa tabelas vizinhas (o Word as funde se não houver parágrafo entre elas).
        out.push(Part::para(Paragraph::new()));
    }

    /// Converte inlines em trechos de parágrafo.
    fn pieces(&mut self, inlines: &[IrInline], fmt: Fmt, ctx: &Ctx, depth: usize) -> Vec<Piece> {
        let mut out = Vec::new();
        if depth > MAX_DEPTH {
            let text = clean(&plain_text(inlines));
            out.push(Piece::run(run(&text, fmt)));
            return out;
        }
        for inline in inlines {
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
                break;
            }
            match inline {
                IrInline::Text(t) => out.push(Piece::run(run(&clean(t), fmt))),
                IrInline::Image { .. } => out.push(Piece::run(run(&clean(&image), fmt))),
                IrInline::Code(c) => {
                    out.push(Piece::run(run(&clean(c), Fmt { code: true, ..fmt })))
                }
                IrInline::Strong(c) => {
                    out.extend(self.pieces(c, Fmt { bold: true, ..fmt }, ctx, depth + 1))
                }
                IrInline::Emphasis(c) => out.extend(self.pieces(
                    c,
                    Fmt {
                        italic: true,
                        ..fmt
                    },
                    ctx,
                    depth + 1,
                )),
                IrInline::Strikethrough(c) => out.extend(self.pieces(
                    c,
                    Fmt {
                        strike: true,
                        ..fmt
                    },
                    ctx,
                    depth + 1,
                )),
                IrInline::Link { url, content } => match safe_url(url) {
                    Some(url) => {
                        let inner = self.pieces(content, Fmt { link: true, ..fmt }, ctx, depth + 1);
                        let mut link = Hyperlink::new(clean(url), HyperlinkType::External);
                        for piece in inner {
                            if let Piece::Run(r) = piece {
                                link = link.add_run(*r);
                            }
                        }
                        out.push(Piece::Link(link));
                    }
                    None => out.extend(self.pieces(content, fmt, ctx, depth + 1)),
                },
                IrInline::SoftBreak => out.push(Piece::run(run(" ", fmt))),
                IrInline::HardBreak => out.push(Piece::run(
                    run("", fmt).add_break(docx_rs::BreakType::TextWrapping),
                )),
                IrInline::FootnoteRef(name) => {
                    out.push(Piece::run(self.footnote(name, ctx, fmt)));
                }
            }
        }
        out
    }

    /// Nota de rodapé nativa; dentro de outra nota (ou sem corpo) fica a marca em texto.
    fn footnote(&mut self, name: &str, ctx: &Ctx, fmt: Fmt) -> Run {
        // Só a 1ª referência de cada nome expande o corpo (senão `[^a]` repetido multiplica-o).
        let body = self
            .doc
            .footnotes
            .get(name)
            .filter(|_| !ctx.in_footnote && self.seen_footnotes.insert(name.to_owned()));
        let Some(body) = body else {
            return run(&clean(&format!("[^{name}]")), fmt);
        };
        let inner = Ctx {
            in_footnote: true,
            ..Ctx::default()
        };
        let body = body.clone();
        let mut footnote = Footnote::new();
        let mut any = false;
        for part in self.blocks(&body, &inner) {
            if let Part::Para(p) = part {
                footnote.add_content(*p);
                any = true;
            }
        }
        if !any {
            // O `docx-rs` imprime um aviso em stderr para nota vazia: sempre há um parágrafo.
            footnote.add_content(Paragraph::new().add_run(Run::new().add_text(" ")));
        }
        Run::new().add_footnote_reference(footnote)
    }
}

/// Linha horizontal: parágrafo vazio com borda inferior.
#[inline(never)]
fn rule(out: &mut Vec<Part>) {
    let mut p = Paragraph::new().add_run(Run::new());
    p.property = p.property.set_border(
        ParagraphBorder::new(ParagraphBorderPosition::Bottom)
            .val(BorderType::Single)
            .size(6)
            .space(1)
            .color(BORDER_GRAY),
    );
    out.push(Part::para(p));
}

/// Adiciona os trechos a um parágrafo.
fn fill(mut p: Paragraph, pieces: Vec<Piece>) -> Paragraph {
    for piece in pieces {
        p = match piece {
            Piece::Run(r) => p.add_run(*r),
            Piece::Link(l) => p.add_hyperlink(l),
        };
    }
    p
}

/// Um `Run` com a formatação acumulada.
fn run(text: &str, fmt: Fmt) -> Run {
    let mut r = Run::new();
    if !text.is_empty() {
        r = r.add_text(text);
    }
    if fmt.bold {
        r = r.bold();
    }
    if fmt.italic {
        r = r.italic();
    }
    if fmt.strike {
        r = r.strike();
    }
    if fmt.code {
        r = r
            .fonts(
                RunFonts::new()
                    .ascii(MONO_FONT)
                    .hi_ansi(MONO_FONT)
                    .east_asia(MONO_FONT)
                    .cs(MONO_FONT),
            )
            .size(19)
            .shading(Shading::new().fill(HEADER_FILL));
    }
    if fmt.link {
        r = r.color("2563EB").underline("single");
    }
    r
}

/// (preenchimento, borda, título) de cada callout, a mesma paleta do tema PDF.
fn callout_palette(kind: CalloutKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        CalloutKind::Warning | CalloutKind::Caution => ("FEF3C7", "D97706", "92400E"),
        CalloutKind::Important => ("EDE9FE", "7C3AED", "5B21B6"),
        CalloutKind::Note | CalloutKind::Tip => ("EFF6FF", "2563EB", "1E40AF"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_drops_controls_and_flattens_whitespace() {
        assert_eq!(clean("a\tb\nc\u{0}d\u{FFFF}e"), "a b cde");
    }

    #[test]
    fn clean_drops_bidi_and_zero_width_characters() {
        let invisible = "\u{202A}\u{202E}\u{2066}\u{2069}\u{200B}\u{200F}\u{FEFF}";
        assert_eq!(clean(&format!("a{invisible}b")), "ab");
        assert_eq!(clean("é日😀"), "é日😀");
    }

    #[test]
    fn empty_document_still_packs_a_zip() {
        let bytes = markdown_to_docx("").unwrap();
        assert!(bytes.starts_with(b"PK"));
    }
}
