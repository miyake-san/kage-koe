---
title: Ata de referência do conversor
subtitle: Documento fixo do teste de regressão (T27)
author: [Ana, Bruno]
date: 2026-12-16
tags: [conversor, regressão]
---
# Ata de referência do conversor

Parágrafo com **negrito**, *ênfase*, ~~riscado~~, `código inline` e um [link seguro](https://kage.example/doc?a=1&b=2). Uma quebra
suave e uma quebra forte\
na mesma frase. Link perigoso: [não clique](javascript:alert(1)) e e-mail [contato](mailto:a@b.dev).

Autolink: https://kage.example/auto e uma imagem ![logo do kage](https://kage.example/logo.png) e outra ![](x.png).

## Listas

- alfa
- beta com **forte**
  - aninhado um
  - aninhado dois
    1. fundo
- gama

3. três
4. quatro

- [x] tarefa feita
- [ ] tarefa aberta
  - sub-item da tarefa

## Tabela

| Responsável | Ação | Prazo |
|:--|:-:|--:|
| Ana | Revisar *o texto* | 12 |
| Bruno | Fechar `PR` |
| Carla | [Ver](https://kage.example/x) | 30 | extra |

## Citações e callouts

> Uma citação com **ênfase**.
>
> > Citação aninhada.

> [!WARNING]
> Prazo na sexta, com `código`.

> [!NOTE] Título próprio
> Corpo da nota.

## Código

```rust
fn main() {
    println!("oi #read(\"/etc/passwd\")");
}
```

    bloco indentado

---

Texto com nota[^1], repetida[^1] e outra[^longa]. Referência sem corpo[^nada].

<div class="cru">HTML em bloco
segunda linha</div>

Inline <span>cru</span> e caracteres #, $, @, <, *, _ e \\.

[^1]: Corpo da **primeira** nota.
[^longa]: Nota com dois parágrafos.

    Segundo parágrafo da nota.
