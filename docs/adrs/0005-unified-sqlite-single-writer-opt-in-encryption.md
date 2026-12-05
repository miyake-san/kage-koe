# ADR-0005: Schema SQLite Unificado, Ator Escritor Único e Criptografia Opt-In (`confidential_only`)

- **Status:** Aceito
- **Data:** 2026-12-05
- **Origem:** [RFC 07 §1.2.2, §1.2.3, §3 e §6.1](../rfcs/07-master-blueprint.md), [RFC 04](../rfcs/04-storage-templates-converter-scheduler.md), [RFC 06](../rfcs/06-build-packaging-security.md)

## Contexto
As RFCs 02, 04 e 05 propuseram tabelas e drivers SQLite sobrepostos (`router_jobs` vs `durable_jobs`, `schema_migrations` vs `calendar_schema_migrations`, `rusqlite` direto em `kage-mod-calendar`). Várias conexões escrevendo no mesmo arquivo a partir da GUI e da CLI geram `SQLITE_BUSY`, e misturar as features `bundled` e `sqlcipher` de `libsqlite3-sys` não compila. Também era preciso decidir se as sessões ficam legíveis em disco por padrão.

## Decisão
1. **Um único banco** `_system/index.sqlite`, de propriedade de `kage-core-storage`, que é o **único crate com dependência direta de `rusqlite`** (verificado por `just verify-boundaries`).
2. **Concorrência:** um ator escritor dedicado (`std::thread` + `mpsc`/`oneshot`) mais um pool de leitores `SQLITE_OPEN_READ_ONLY`, em WAL com `busy_timeout = 5000`. Módulos externos recebem o handle `Database` injetado.
3. **Migrações:** tabela única `schema_migrations(component, version, …)`; cada componente (`core_storage`, `mod_calendar`, `mod_voice_studio`, …) versiona as suas via `Database::apply_migrations`.
4. **Filas separadas:** `router_jobs` (retentativas do Model Router) e `pipeline_jobs` (outbox pós-sessão).
5. **Filesystem-first:** a pasta da sessão é a fonte da verdade; o índice é reconstruível a partir de `metadata.json` + `transcript.json` (`recover_on_startup`).
6. **`WorkspacePaths` vs `AppRuntimeDirs`:** dados humanos em `~/Meetings`; config/logs/runtimes/locks/cache nos diretórios do SO, ou encapsulados em `_system/` no modo portátil.
7. **Criptografia padrão `confidential_only`:** sessões normais ficam em claro (compatíveis com Obsidian/Finder, protegidas por FileVault/BitLocker). Sessões marcadas como confidenciais são gravadas em streaming `age` (`.age`), e o SQLCipher fica atrás da feature `encrypted-db`. Ambos são opt-in e chegam no Marco 4.

## Consequências
- **Positivas:** zero contenção de escrita entre processos do mesmo app; índice descartável e reconstruível; a busca FTS5 fica disponível para todos os módulos sem drivers paralelos; UX legível por padrão.
- **Trade-offs:** módulos externos não fazem SQL "livre" fora do ator; sessões não confidenciais dependem da criptografia de disco do SO; a busca FTS5 em sessões cifradas fica limitada a metadados enquanto o SQLCipher estiver desligado.
- **Status de implementação:** itens 1, 2, 3, 5 e 6 implementados em 2026-12-05 (Marco 0, fatia 1). Desvio do DDL de `sessions_fts` documentado na RFC 07 §6.1.1.
