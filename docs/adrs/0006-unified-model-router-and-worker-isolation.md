# ADR-0006: Model Router Unificado (`DurableJobQueue`) e Isolamento de Memória via Workers/Sidecar `uv`

- **Status:** Aceito
- **Data:** 2026-12-05
- **Origem:** [RFC 07 §1.2.2 e §5 (Marcos 1–2)](../rfcs/07-master-blueprint.md), [RFC 02](../rfcs/02-stt-diarization-router.md), [RFC 03](../rfcs/03-voice-studio-voicebox.md)

## Contexto
STT, LLM e TTS têm cadeias de provedores locais e de nuvem com falhas parciais (429/5xx/offline). Sem um roteador comum, cada módulo reimplementaria retry, circuit breaker e política de privacidade. Modelos locais pesados (Whisper, Parakeet, Pyannote, Qwen3-TTS) retêm GBs de RAM/VRAM se rodarem no processo principal, o que é crítico em Macs de 8–16 GB ([AGENTS.md](../../AGENTS.md) §3).

## Decisão
1. **`kage-core-router::ResilientRouter`** compartilhado por STT/LLM/TTS: `CircuitBreaker` com sonda única em `HalfOpen`, retry com backoff e jitter, e emissão de `CoreEvent::ProviderFailover`.
2. **`PrivacyProfile::AirGappedLocalOnly`** é inviolável: o roteador nem constrói provedores de rede nesse perfil.
3. **Fila durável:** trait `DurableJobQueue` em `kage-core-router` (sem `rusqlite`), implementada por `SqliteRouterJobQueue` em `kage-core-storage` sobre `router_jobs`. Jobs offline são reprocessados quando a rede volta ou quando `ModelAssetUpdated` sinaliza que um modelo novo está pronto.
4. **Isolamento de memória:**
   - `kage-worker-stt` é um processo filho com IPC binário via `stdin`/`stdout` (zero portas TCP) e `idle_shutdown` (90 s);
   - o Voice Studio Tier B roda em sidecar Python gerido por `uv` em `AppRuntimeDirs.runtimes_dir`, com token efêmero, no máximo 1 modelo carregado (LRU) e `idle_shutdown` de 15 min;
   - o encerramento é `SIGTERM` seguido de `SIGKILL`.

## Consequências
- **Positivas:** uma única implementação de resiliência; a privacidade é garantida estruturalmente; RAM/VRAM devolvidas ao SO; uma falha de worker não derruba captura nem gravação.
- **Trade-offs:** latência de cold start ao reabrir o worker; o protocolo IPC precisa ser versionado; o runtime `uv` ocupa 1–5 GB fora do workspace.
- **Status de implementação:** previsto para os Marcos 1 (worker STT) e 2 (router + fila).
