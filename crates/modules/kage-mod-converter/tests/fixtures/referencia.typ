#let kage_quote(body) = block(
  width: 100%,
  inset: (left: 11pt, y: 3pt),
  stroke: (left: 2pt + rgb("#d1d5db")),
  text(fill: rgb("#4b5563"), body),
)

#text(size: 9.5pt, fill: rgb("#6b7280"))[Documento fixo do teste de regressão \(T27\) · Ana\, Bruno · 2026\-12\-16]

#heading(level: 1)[Ata de referência do conversor]

Parágrafo com #strong[negrito]\, #emph[ênfase]\, #strike[riscado]\, #raw("código inline") e um #link("https://kage.example/doc?a=1&b=2")[link seguro]\. Uma quebra suave e uma quebra forte#linebreak()na mesma frase\. Link perigoso\: não clique e e\-mail #link("mailto:a@b.dev")[contato]\.

Autolink\: #link("https://kage.example/auto")[https\:\/\/kage\.example\/auto] e uma imagem \[imagem\: logo do kage\] e outra \[imagem\]\.

#heading(level: 2)[Listas]

#list(
  [alfa],
  [beta com #strong[forte]

#list(
  [aninhado um],
  [aninhado dois

#enum(start: 1,
  [fundo],
)],
)],
  [gama],
)

#enum(start: 3,
  [três],
  [quatro],
)

#list(
  [\[x\] tarefa feita],
  [\[ \] tarefa aberta

#list(
  [sub\-item da tarefa],
)],
)

#heading(level: 2)[Tabela]

#table(
  columns: (auto, auto, auto,),
  align: (left, center, right,),
  table.header([#strong[Responsável]], [#strong[Ação]], [#strong[Prazo]]),
  [Ana], [Revisar #emph[o texto]], [12],
  [Bruno], [Fechar #raw("PR")], [],
  [Carla], [#link("https://kage.example/x")[Ver]], [30],
)

#heading(level: 2)[Citações e callouts]

#kage_quote[
Uma citação com #strong[ênfase]\.

#kage_quote[
Citação aninhada\.
]
]

#kage_callout(kind: "warning", title: "Atenção")[
Prazo na sexta\, com #raw("código")\.
]

#kage_callout(kind: "note", title: "Título próprio")[
Corpo da nota\.
]

#heading(level: 2)[Código]

#raw(block: true, lang: "rust", "fn main() {\n    println!(\"oi #read(\\\"/etc/passwd\\\")\");\n}")

#raw(block: true, "bloco indentado")

#line(length: 100%, stroke: 0.6pt + rgb("#d1d5db"))

Texto com nota#footnote[Corpo da #strong[primeira] nota\.]\, repetida\[\^1\] e outra#footnote[Nota com dois parágrafos\.

Segundo parágrafo da nota\.]\. Referência sem corpo\[\^nada\]\.

\<div class\=\"cru\"\>HTML em bloco#linebreak()segunda linha\<\/div\>

Inline \<span\>cru\<\/span\> e caracteres \#\, \$\, \@\, \<\, \*\, \_ e \\\.
