# ADR-0008: Integração Híbrida de Calendários (EventKit + OAuth PKCE BYO/CalDAV/ICS)

- **Status:** Aceito
- **Data:** 2026-12-05
- **Origem:** [RFC 07 §1.2.2 e §6.1](../rfcs/07-master-blueprint.md), [RFC 05](../rfcs/05-calendar-integrations.md) (questões Q1 e Q2)

## Contexto
Reuniões vêm de várias fontes (macOS Calendar, Google, Outlook/M365, iCloud, feeds `.ics`), muitas vezes duplicadas entre si. Tenants corporativos podem bloquear o consentimento OAuth (`AADSTS90094`). Era preciso decidir também como obter Client IDs OAuth sem embutir segredos no repositório e como definir o idioma do STT por reunião.

## Decisão
1. **Provedores:**
   - `EventKitCalendar` (via `KageMacCalendar`) é o caminho instantâneo no macOS;
   - Google e Outlook usam OAuth PKCE com sync incremental (`syncToken` / Delta Query);
   - iCloud via CalDAV, além de feeds `.ics` somente-leitura.
2. **OAuth BYO Client ID:** o usuário informa seus próprios Client IDs (Google Cloud / Entra ID) via UI ou `config.toml`. **Nenhum Client ID ou segredo é embutido no build ou no repositório.** Tokens de refresh ficam no `SecretVault` (`SecretKey::CalendarOAuthRefresh`). Quando o tenant bloqueia, o fallback é EventKit ou `.ics`.
3. **`language_hint`:** override **manual por calendário** (`calendar_collections`) com **fallback global** de configuração. Não há inferência automática por domínio ou participantes.
4. **Dados:** deduplicação com 3 chaves e cache descartável `calendar_events_cache` (+ tabelas `calendar_*`), tudo via handle de `kage-core-storage` ([ADR-0005](0005-unified-sqlite-single-writer-opt-in-encryption.md)), sem `rusqlite` próprio.
5. **Automação desacoplada:** `MeetingAutomationEngine` age somente via `CoreCommand::StartSession` / `EnrichActiveSession` / `StopSession` e `CoreEvent::AudioActivityHeartbeat`; o Core nunca conhece tipos de calendário.

## Consequências
- **Positivas:** nenhum segredo no repositório; funciona em tenants restritivos via EventKit/ICS; idioma previsível em empresas multinacionais; o Core permanece agnóstico a calendários.
- **Trade-offs:** o setup inicial de OAuth exige que o autor crie apps no Google Cloud / Entra; um calendário sem override configurado usa o idioma global, mesmo que a reunião seja em outro idioma.
- **Status de implementação:** previsto para o Marco 3.
