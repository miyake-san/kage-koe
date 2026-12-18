// Template Typst base para conversão embutida Markdown -> PDF em Rust puro (`kage-mod-converter`)
// Versão completa da RFC 04 §3.5.2-B; o esqueleto em `templates/pdf/executive-clean.typ` (raiz do
// repositório) é o ponto de partida dela. Inputs lidos de `sys.inputs`: `title` e `date`.
#let doc-title = sys.inputs.at("title", default: "Registro de Reunião")
#let doc-date = sys.inputs.at("date", default: "")

#set page(
  paper: "a4",
  margin: (top: 2.4cm, bottom: 2.2cm, left: 2cm, right: 2cm),
  header: context {
    if counter(page).get().first() > 1 [
      #set text(size: 8.5pt, fill: rgb("#6b7280"))
      #grid(
        columns: (1fr, auto),
        [#doc-title],
        [#doc-date],
      )
      #v(0.2em)
      #line(length: 100%, stroke: 0.4pt + rgb("#e5e7eb"))
    ]
  },
  footer: context [
    #line(length: 100%, stroke: 0.4pt + rgb("#e5e7eb"))
    #v(0.3em)
    #set text(size: 8.5pt, fill: rgb("#6b7280"))
    #grid(
      columns: (1fr, auto),
      [Gerado localmente por KageKoe],
      [Página #counter(page).display("1 de 1", both: true)],
    )
  ],
)

#set text(font: "Inter", size: 10.5pt, fill: rgb("#1f2937"), lang: "pt")
#set par(leading: 0.68em, justify: false)
#set heading(numbering: none)

#show heading.where(level: 1): it => [
  #set text(size: 18pt, weight: "bold", fill: rgb("#111827"))
  #block(below: 0.6em, it)
  #line(length: 100%, stroke: 0.8pt + rgb("#d1d5db"))
  #v(0.4em)
]

#show heading.where(level: 2): it => [
  #v(0.6em)
  #set text(size: 13pt, weight: "semibold", fill: rgb("#111827"))
  #block(below: 0.4em, sticky: true, it)
]

#show raw.where(block: true): it => block(
  width: 100%,
  fill: rgb("#f9fafb"),
  stroke: 0.5pt + rgb("#e5e7eb"),
  inset: 9pt,
  radius: 4pt,
  text(font: "JetBrains Mono", size: 9pt, it),
)

#show raw.where(block: false): it => box(
  fill: rgb("#f3f4f6"),
  inset: (x: 3pt, y: 0pt),
  outset: (y: 2pt),
  radius: 2pt,
  text(font: "JetBrains Mono", size: 9.2pt, it),
)

#set table(
  stroke: 0.5pt + rgb("#d1d5db"),
  inset: 7pt,
  fill: (_, y) => if y == 0 { rgb("#f3f4f6") } else if calc.odd(y) { white } else { rgb("#f9fafb") },
)

#let kage_callout(kind: "note", title: "Nota", body) = {
  let palette = if kind == "warning" or kind == "caution" {
    (bg: rgb("#fef3c7"), border: rgb("#d97706"), fg: rgb("#92400e"))
  } else if kind == "important" {
    (bg: rgb("#ede9fe"), border: rgb("#7c3aed"), fg: rgb("#5b21b6"))
  } else {
    (bg: rgb("#eff6ff"), border: rgb("#2563eb"), fg: rgb("#1e40af"))
  }
  block(
    width: 100%,
    fill: palette.bg,
    stroke: (left: 3pt + palette.border),
    inset: 10pt,
    radius: (right: 4pt),
    [
      #text(weight: "bold", fill: palette.fg, title)
      #v(0.25em)
      #body
    ],
  )
}

// @kage-body — O corpo convertido do DocumentIr é injetado abaixo pelo `kage-mod-converter`
