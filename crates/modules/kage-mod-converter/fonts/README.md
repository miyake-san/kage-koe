# Fontes embutidas do motor PDF

Fontes usadas pelo template `executive-clean.typ` e embutidas no binário com `include_bytes!`. Ambas sob **SIL Open Font License 1.1** (a licença completa fica nesta pasta, junto dos arquivos).

| Família | Versão | Arquivos | Licença | Origem |
|---|---|---|---|---|
| Inter | 4.1 | `Inter-Regular.ttf`, `Inter-Medium.ttf`, `Inter-Bold.ttf`, `Inter-Italic.ttf` | `OFL-Inter.txt` (OFL 1.1, © 2016 The Inter Project Authors) | https://github.com/rsms/inter/releases/download/v4.1/Inter-4.1.zip, pasta `extras/ttf/` |
| JetBrains Mono | 2.304 | `JetBrainsMono-Regular.ttf`, `JetBrainsMono-Bold.ttf` | `OFL-JetBrainsMono.txt` (OFL 1.1, © 2020 The JetBrains Mono Project Authors) | https://github.com/JetBrains/JetBrainsMono/releases/download/v2.304/JetBrainsMono-2.304.zip, pasta `fonts/ttf/` |

## Verificação dos zips baixados (2026-12-11)

```text
9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e  Inter-4.1.zip
6f6376c6ed2960ea8a963cd7387ec9d76e3f629125bc33d1fdcd7eb7012f7bbf  JetBrainsMono-2.304.zip
```

Os arquivos foram baixados pelo mantenedor direto das releases oficiais do GitHub e copiados sem modificação.

## Regras

- Não altere os TTFs: a OFL proíbe distribuir versões modificadas usando o nome reservado da fonte.
- Para trocar de versão, atualize esta tabela, os hashes e os arquivos no mesmo commit.
