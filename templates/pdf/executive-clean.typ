// Template Typst base para conversão embutida Markdown -> PDF em Rust puro
#set page(
  paper: "a4",
  margin: (top: 2.2cm, bottom: 2.2cm, left: 2cm, right: 2cm),
  numbering: "1 / 1",
)
#set text(font: "Inter", size: 10.5pt, fill: rgb("#1f2937"))
#set heading(numbering: none)

#show heading.where(level: 1): it => [
  #set text(size: 18pt, weight: "bold", fill: rgb("#111827"))
  #block(below: 0.8em, it)
  #line(length: 100%, stroke: 0.6pt + rgb("#d1d5db"))
]

// O corpo convertido do AST Markdown é injetado abaixo pelo `kage-mod-converter`
