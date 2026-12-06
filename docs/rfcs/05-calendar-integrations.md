# RFC 05 — Integração de Calendários (EventKit, Google, Outlook, iCloud, iCal) e Automação

> [!IMPORTANT]
> **Precedência (2026-12-06):** em qualquer divergência, prevalecem a [RFC 07 — Master Blueprint](07-master-blueprint.md) (decisões §1.2, §6.1, §6.1.2 e desvios §6.1.1) e os ADRs [0004](../adrs/0004-cli-split-and-swiftpm-partitioning.md)–[0008](../adrs/0008-hybrid-calendar-integration.md). Os achados desta RFC e a errata pendente estão em [`validation-and-improvements.md`](validation-and-improvements.md). Pelo ADR-0005 e ADR-0008: sem `rusqlite`/`SecretStore` próprios (usar `Database` e `SecretVault` do Core), BYO Client ID e `language_hint` por calendário, sem inferência automática.

- **Status:** Draft
- **Data:** 2026-12-04
- **Crates / Componentes:** `kage-mod-calendar`, `native/macos-bridge` (`KageMacCalendar`), `kage-core-bus` (contrato de eventos e comandos), `kage-core-stt` / `kage-core-diarization` (consumo indireto via Core), `apps/desktop`
- **ADRs Relacionados:** [ADR-0001](../adrs/0001-rust-tauri-hexagonal-core.md), [ADR-0002](../adrs/0002-macos-core-audio-tap-and-stealth.md), [ADR-0003](../adrs/0003-self-signed-local-codesign-tcc.md)
- **Documento Mestre:** [Relatório Mestre de Arquitetura](../architecture/00-master-architecture-report.md)
- **Especificação de Origem:** [05-calendar-integrations.prompt.md](./05-calendar-integrations.prompt.md)

---

## 1. Contexto, Drivers de Decisão e Fronteira Hexagonal

O `kage-koe` precisa transformar gravações de áudio brutas em atas contextualizadas e automatizar o ciclo de captura sem introduzir bots nas reuniões. Para isso, o módulo `kage-mod-calendar` deve ler agendas de múltiplas fontes heterogêneas — **macOS EventKit**, **Google Calendar API v3**, **Microsoft Outlook / Graph API**, **iCloud CalDAV** e **feeds/arquivos iCal (`.ics` / `webcal://`)** — normalizar eventos, extrair URLs de conferência e participantes, detectar o início/término de chamadas e enriquecer o pipeline de transcrição e diarização do Core.

### 1.1 Restrições e Drivers de Decisão

| Driver | Requisito Técnico Concreto | Impacto no Desenho |
| :--- | :--- | :--- |
| **Fronteira Hexagonal (ADR-0001)** | Nenhuma crate em `crates/core/*` pode depender de `kage-mod-calendar`, `EventKit` ou clientes HTTP de agenda; `cargo test -p 'kage-core-*'` deve compilar e passar isoladamente. | Toda comunicação com o Core ocorre via contratos genéricos em `kage-core-bus`; a ponte Swift `KageMacCalendar` é linkada apenas por `kage-mod-calendar`. |
| **Prioridade macOS + Portabilidade** | Experiência instantânea no macOS 14.2+ aproveitando contas já configuradas no sistema, sem sacrificar Windows 10/11 e Linux. | EventKit no macOS como integrador rápido + conectores multiplataforma em Rust puro (`Google`, `Outlook`, `CalDAV`, `.ics`). |
| **Stealth e Uso Pessoal (ADR-0002 / ADR-0003)** | App roda como `LSUIElement = true` / `ActivationPolicy::Accessory` com certificado self-signed `KageKoe Local Dev`. | Notificações e prompts de gravação não podem vazar em compartilhamento de tela; fluxos TCC e OAuth devem lidar com foco de janela accessory. |
| **Local-First e Resiliência Offline** | Reuniões devem ser detectadas e pré-preenchidas mesmo sem conexão de rede no momento do início. | Cache local persistido no SQLite unificado (`_system/index.sqlite`), com expansão antecipada de `RRULE` em janela deslizante. |
| **Princípio do Menor Privilégio** | O módulo nunca cria, edita, aceita ou cancela convites na agenda do usuário. | Escopos estritamente `readonly` (OAuth) e ausência de `NSCalendarsWriteOnlyAccessUsageDescription`; apenas `NSCalendarsFullAccessUsageDescription` para leitura no macOS 14+. |
| **Modo Instalado + Portátil** | Suporte simultâneo a instalação em `/Applications/KageKoe.app` e execução portátil via `KAGE_KOE_DATA_DIR` / `portable.mode`. | Cofre nativo via `keyring` no modo instalado e cofre local criptografado (`secrets.enc`) como fallback no modo portátil ou Linux headless. |

### 1.2 Fronteira Hexagonal e Isolamento da Ponte Nativa Swift

No estado atual do repositório, [`native/macos-bridge/Package.swift`](../../native/macos-bridge/Package.swift) declara um único produto estático `KageMacBridge` agrupando áudio (`ProcessTapCapture.swift`), fala (`AppleSpeechEngine.swift`), janela (`StealthWindow.swift`) e calendário (`EventKitCalendar.swift`). Se o Core linkasse esse pacote monolítico, `kage-core-audio` ou `kage-core-cli` herdariam símbolos e framework `EventKit`, violando o isolamento do Anel Interno.

**Regra de particionamento obrigatório:** dividir [`native/macos-bridge/Package.swift`](../../native/macos-bridge/Package.swift) em alvos estáticos independentes (`KageMacAudio`, `KageMacSpeech`, `KageMacStealth`, **`KageMacCalendar`**). Apenas `kage-mod-calendar` (via seu `build.rs` sob `#[cfg(target_os = "macos")]`) compila e linka `KageMacCalendar` + `-framework EventKit`.

```swift
// Evolucao planejada para native/macos-bridge/Package.swift (alvos isolados por anel)
products: [
    .library(name: "KageMacAudio", type: .static, targets: ["KageMacAudio"]),
    .library(name: "KageMacSpeech", type: .static, targets: ["KageMacSpeech"]),
    .library(name: "KageMacStealth", type: .static, targets: ["KageMacStealth"]),
    .library(name: "KageMacCalendar", type: .static, targets: ["KageMacCalendar"]),
]
```

```mermaid
flowchart TD
    subgraph CoreRing ["ANEL INTERNO - Core Reutilizavel (Sem dep. de Calendario ou EventKit)"]
        BUS["kage-core-bus (CoreEvent, CoreCommand, SessionMetadata, SpeakerHint)"]
        AUDIO["kage-core-audio (Process Tap, WASAPI, PipeWire)"]
        VAD["kage-core-vad (Silero ONNX)"]
        STT["kage-core-stt (SttRequest.hotwords)"]
        DIAR["kage-core-diarization (VoiceprintStore)"]
        STOR["kage-core-storage (recordings/metadata.json e SQLite base)"]

        AUDIO --> VAD --> STT --> STOR
        AUDIO --> DIAR --> STOR
        STOR --> BUS
        AUDIO -->|"AudioActivityHeartbeat"| BUS
    end

    subgraph CalRing ["ANEL EXTERNO - kage-mod-calendar (Isolado)"]
        PROV["CalendarProvider Trait + Registry"]
        EK["EventKitProvider (Rust FFI safe wrapper)"]
        SWIFT["KageMacCalendar (Swift static lib em native/macos-bridge)"]
        GOG["GoogleCalendarProvider (OAuth PKCE + syncToken)"]
        OUT["OutlookGraphProvider (OAuth PKCE + Delta Query)"]
        CLD["ICloudCalDavProvider (WebDAV XML + App Password)"]
        ICS["ICalFeedProvider (.ics / webcal:// + ETag + Watcher)"]

        NORM["Normalizer (RRULE, chrono-tz, URL Extractor, Dedup)"]
        VAULT["SecretStore (keyring + PortableVault XChaCha20)"]
        CACHE["CalendarCacheStore (Tabelas calendar_* em _system/index.sqlite)"]
        AUTO["MeetingAutomationEngine (State Machine + Call Probe + Glossary)"]

        EK --> SWIFT
        PROV --> EK
        PROV --> GOG
        PROV --> OUT
        PROV --> CLD
        PROV --> ICS
        PROV --> NORM
        GOG --> VAULT
        OUT --> VAULT
        CLD --> VAULT
        ICS --> VAULT
        NORM --> CACHE
        CACHE --> AUTO
    end

    BUS -->|"CoreEvent (SessionStarted, AudioActivityHeartbeat)"| AUTO
    AUTO -->|"CoreCommand (StartSession, EnrichActiveSession, StopSession)"| BUS
    BUS --> AUDIO
    BUS --> STT
    BUS --> DIAR
```

**Garantia de isolamento:** Se `kage-mod-calendar` sofrer pânico recuperável, falha de rede, erro de XML/JSON ou revogação de token OAuth, o erro fica contido no Anel Externo; o Core continua gravando, transcrevendo e persistindo em disco sem degradação.

---

## 2. Comparação de Alternativas Arquiteturais

Antes de fixar o modelo híbrido, avaliamos o status quo do repositório e três arquiteturas candidatas.

### 2.1 Alternativas Avaliadas

1. **Status Quo (Stub Atual):**
   - `crates/modules/kage-mod-calendar/src/lib.rs` define apenas `CalendarError`, `CalendarSourceKind`, `CalendarEvent` simplificado (`attendees: Vec<String>`) e `CalendarProvider::list_events`. `EventKitCalendar.swift` está vazio. Não há persistência, auth, `RRULE`, deduplicação nem automação.
2. **Alternativa A — EventKit-Exclusivo no macOS + `.ics` Apenas no Windows/Linux:**
   - No macOS, lê apenas o `EKEventStore` local; no Windows e Linux, obriga o usuário a publicar links secretos `.ics` de Google/Outlook/iCloud.
   - **Problema:** Feeds `.ics` públicos/privados frequentemente omitem e-mails de participantes, não refletem mudanças em tempo real (latência de cache dos servidores de 15–60 min), sofrem bloqueio em tenants corporativos que desativam publicação anônima de URLs `.ics` e expõem a agenda por URL *bearer* sem OAuth.
3. **Alternativa B — Conectores OAuth/CalDAV Diretos Sem EventKit:**
   - Implementa apenas Google API, Microsoft Graph, iCloud CalDAV e `.ics` em Rust puro, ignorando o `EKEventStore` do macOS.
   - **Problema:** Exige que o usuário no macOS configure múltiplos fluxos OAuth, gere *App-Specific Password* do iCloud e enfrente bloqueios de *Admin Consent* no Microsoft Entra ID mesmo quando a conta corporativa já está autenticada e sincronizada nativamente no Apple Calendar / Exchange do macOS.
4. **Alternativa C — Modelo Híbrido em Camadas com Deduplicação Canônica (Recomendada):**
   - No macOS, `MacOsEventKit` atua como integrador universal imediato (zero OAuth para contas já presentes no sistema + eventos reativos via `EKEventStoreChangedNotification`).
   - Em paralelo (e como caminho principal no Windows/Linux ou para contas não conectadas ao Apple Calendar), provê conectores nativos diretos (`GoogleOAuth`, `OutlookGraph`, `ICloudCalDav`, `ICalFeed`).
   - Uma camada determinística de normalização + deduplicação (`ical_uid` + âncora temporal / URL de reunião) unifica eventos repetidos entre fontes sobrepostas e mescla os metadados mais ricos.

### 2.2 Matriz Comparativa

| Critério | Status Quo | Alt A (EventKit + .ics) | Alt B (Direto sem EventKit) | Alt C (Híbrido - Recomendada) |
| :--- | :--- | :--- | :--- | :--- |
| **Arquitetura e Acoplamento** | Stub mínimo em `kage-mod-calendar`. | Simples, mas assimétrica entre SOs. | Uniforme em Rust, ignora camada nativa macOS. | Trait única `CalendarProvider` + `Dedup` transparente no módulo externo. |
| **UX de Auth e Consentimento Corp.** | N/A | Excelente no macOS; ruim em M365 corporativo no Win/Linux. | Alta fricção no macOS; bloqueada se tenant M365 exigir *Admin Consent*. | Zero fricção no macOS (EventKit contorna *Admin Consent* via conta Exchange do SO); OAuth PKCE / `.ics` cobrem Win/Linux. |
| **Riqueza de Metadados (Participantes/URL)** | N/A | `.ics` corporativo frequentemente omite e-mails e links Teams. | Máxima (`conferenceData`, `onlineMeeting.joinUrl`, lista completa). | Máxima com *merge* não-destrutivo entre fontes. |
| **Latência e Sync** | N/A | Reativa no macOS; lenta (15-60 min) em feeds `.ics`. | Sync incremental rápido (`syncToken` / `deltaLink`), porém depende de polling. | Reatividade instantânea no macOS (`EKEventStoreChanged`) + sync incremental por cursor nos demais. |
| **Custo e Quotas** | Zero | Zero | Requer client OAuth Google/Entra (gratuito para uso pessoal, sujeito a quotas). | Custo $0; EventKit não consome quota cloud alguma no macOS. |
| **Segurança** | N/A | URLs `.ics` secretas são *bearer tokens* sem expiração. | Tokens OAuth com PKCE + scopes `readonly` no `keyring`. | Scopes `readonly` + `keyring` + `PortableVault` XChaCha20 + TCC dedicado. |
| **Portabilidade (macOS/Win/Linux)** | N/A | Degradada em Windows e Linux. | 100% uniforme, pior UX no macOS. | Excelente no macOS e completa em Windows/Linux. |
| **Migração, Rollback e Teardown** | N/A | Baixo esforço, difícil evoluir depois para Delta/OAuth. | Fácil adicionar conectores, exige recriar bridge macOS depois. | Modular por provedor (`feature flags` / toggle por fonte); desabilitar qualquer provedor não afeta os demais. |
| **Ownership** | `kage-mod-calendar` | `kage-mod-calendar` | `kage-mod-calendar` | `kage-mod-calendar` + `KageMacCalendar` (`native/macos-bridge`). |

**Decisão Proposta:** Adotar a **Alternativa C (Modelo Híbrido em Camadas com Deduplicação Canônica)**.

---

## 3. Especificação Técnica — Trait `CalendarProvider`, Modelo Normalizado, `RRULE`, IANA, URLs e Deduplicação

### 3.1 Compatibilidade e Extensão de `kage-mod-calendar/src/lib.rs`

Os tipos já definidos em [`crates/modules/kage-mod-calendar/src/lib.rs`](../../crates/modules/kage-mod-calendar/src/lib.rs) são preservados e estendidos sem romper a semântica original:

```rust
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::broadcast;

#[derive(Debug, Error)]
pub enum CalendarError {
    #[error("autenticação/permissão de calendário necessária: {0}")]
    Auth(String),
    #[error("permissão de sistema negada (TCC/SO): {0}")]
    PermissionDenied(String),
    #[error("consentimento corporativo exigido pelo tenant (admin consent): {0}")]
    TenantConsentRequired(String),
    #[error("falha na sincronização do calendário: {0}")]
    Sync(String),
    #[error("cursor incremental expirado (full resync necessário): {0}")]
    CursorExpired(String),
    #[error("limite de requisições atingido; tentar após {retry_after_secs}s")]
    RateLimited { retry_after_secs: u64 },
    #[error("erro de rede/HTTP ({status:?}): {message}")]
    Network { status: Option<u16>, message: String },
    #[error("erro ao interpretar payload iCalendar/XML/JSON: {0}")]
    Parse(String),
    #[error("fuso horário inválido ou não mapeado: {0}")]
    Timezone(String),
    #[error("erro na ponte nativa macOS EventKit: {0}")]
    NativeBridge(String),
    #[error("erro no cofre de credenciais: {0}")]
    SecretStore(String),
    #[error("erro no cache SQLite de calendário: {0}")]
    Storage(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CalendarSourceKind {
    MacOsEventKit,
    GoogleOAuth,
    OutlookGraph,
    ICloudCalDav,
    ICalFeed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventStatus {
    Confirmed,
    Tentative,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResponseStatus {
    Accepted,
    Tentative,
    Declined,
    NeedsAction,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttendeeRole {
    Organizer,
    Required,
    Optional,
    Resource,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attendee {
    pub name: Option<String>,
    pub email: Option<String>,
    pub role: AttendeeRole,
    pub response_status: ResponseStatus,
    pub is_self: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MeetingPlatform {
    Zoom,
    GoogleMeet,
    MicrosoftTeams,
    Webex,
    SlackHuddle,
    Whereby,
    Around,
    CustomConference,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeetingLink {
    pub url: String,
    pub platform: MeetingPlatform,
    pub confidence: u8, // 100 = campo estruturado; 80 = match exato em location/notes
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub id: String,
    pub source: CalendarSourceKind,
    pub source_id: String,
    pub calendar_id: String,
    pub calendar_name: String,
    pub external_id: String,
    pub ical_uid: Option<String>,
    pub master_event_id: Option<String>,
    pub recurrence_id: Option<DateTime<Utc>>,
    pub title: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub original_timezone: Option<String>,
    pub is_all_day: bool,
    pub status: EventStatus,
    pub my_response_status: ResponseStatus,
    pub organizer: Option<Attendee>,
    pub attendees: Vec<Attendee>,
    pub meeting_url: Option<String>,
    pub meeting_platform: Option<MeetingPlatform>,
    pub extracted_links: Vec<MeetingLink>,
    pub location: Option<String>,
    pub notes: Option<String>,
    pub etag: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
    pub dedup_fingerprint: String,
}

impl CalendarEvent {
    /// Projeção compatível com `kage_core_bus::SessionMetadata.attendees`.
    pub fn attendee_display_names(&self) -> Vec<String> {
        self.attendees
            .iter()
            .filter(|a| !a.is_self && a.response_status != ResponseStatus::Declined)
            .filter_map(|a| a.name.clone().or_else(|| a.email.clone()))
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarDescriptor {
    pub source_id: String,
    pub calendar_id: String,
    pub name: String,
    pub account_label: Option<String>,
    pub color_hex: Option<String>,
    pub is_primary: bool,
    pub is_selected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub supports_incremental_cursor: bool,
    pub supports_push_notifications: bool,
    pub expands_recurrences_server_side: bool,
    pub requires_oauth: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncRequest {
    pub calendar_id: String,
    pub window_from: DateTime<Utc>,
    pub window_to: DateTime<Utc>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncMode {
    Full,
    Incremental,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawCalendarEvent {
    pub external_id: String,
    pub ical_uid: Option<String>,
    pub master_external_id: Option<String>,
    pub recurrence_id_raw: Option<String>,
    pub title: String,
    pub start_raw: String,
    pub end_raw: String,
    pub timezone_raw: Option<String>,
    pub is_all_day: bool,
    pub status: EventStatus,
    pub my_response_status: ResponseStatus,
    pub organizer: Option<Attendee>,
    pub attendees: Vec<Attendee>,
    pub structured_conference_urls: Vec<String>,
    pub location: Option<String>,
    pub description_raw: Option<String>,
    pub rrule_lines: Vec<String>,
    pub exdate_raw: Vec<String>,
    pub rdate_raw: Vec<String>,
    pub etag: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
    pub already_expanded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncDelta {
    pub mode: SyncMode,
    pub upserted_raw: Vec<RawCalendarEvent>,
    pub deleted_external_ids: Vec<String>,
    pub next_cursor: Option<String>,
    pub ctag: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarChangeSignal {
    pub source_id: String,
    pub affected_calendar_ids: Vec<String>,
}

#[async_trait]
pub trait CalendarProvider: Send + Sync {
    fn source_id(&self) -> &str;
    fn kind(&self) -> CalendarSourceKind;
    fn capabilities(&self) -> ProviderCapabilities;

    async fn list_calendars(&self) -> Result<Vec<CalendarDescriptor>, CalendarError>;

    async fn sync_events(&self, req: SyncRequest) -> Result<SyncDelta, CalendarError>;

    /// Consulta direta normalizada sobre uma janela específica (compatível com o stub inicial).
    async fn list_events(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<CalendarEvent>, CalendarError>;

    fn subscribe_changes(&self) -> Option<broadcast::Receiver<CalendarChangeSignal>> {
        None
    }
}
```

### 3.2 Expansão Determinística de Recorrências (`RRULE`, `RDATE`, `EXDATE`, `RECURRENCE-ID`)

O tratamento de recorrências difere conforme o provedor:
- **EventKit** (`predicateForEvents`) e **Microsoft Graph** (`/me/calendarView/delta`) retornam instâncias já expandidas pelo motor nativo/servidor dentro da janela consultada.
- **Google Calendar API v3** possui uma restrição crítica de protocolo: o parâmetro `singleEvents=true` (que expande ocorrências no servidor) é **mutuamente exclusivo** com `syncToken`. Para manter sincronização incremental eficiente sem rebaixar toda a agenda a cada ciclo, o conector Google sincroniza eventos mestres (`RRULE`) + exceções (`recurringEventId` + `originalStartTime`), delegando a expansão à engine local.
- **iCloud CalDAV** e **iCal (`.ics`)** sempre entregam blocos `VEVENT` RFC 5545 com `RRULE`, `RDATE`, `EXDATE` e exceções marcadas por `RECURRENCE-ID`.

**Algoritmo de Expansão Local (`RecurrenceExpander` usando crate `rrule` + `chrono-tz`):**
1. **Janela de Materialização:** `[now - 7d, now + 30d]` (ajustável via config), evitando expansão infinita de séries sem `COUNT` ou `UNTIL`.
2. **Ancoragem em Fuso Local (DST-Safe):**
   - Converter `DTSTART` para `DateTime<chrono_tz::Tz>` usando o `TZID` normalizado *antes* de alimentar `rrule::RRuleSet`.
   - Exemplo crítico: uma reunião `"09:00 America/New_York"` com `RRULE:FREQ=WEEKLY` permanece às `09:00` locais após transição de horário de verão (mudando de `14:00Z` para `13:00Z`), o que falharia se a expansão fosse feita em UTC puro.
3. **Resolução de Exceções e Cancelamentos:**
   - Indexar todas as instâncias geradas pelo mestre por `(master_uid, recurrence_anchor_utc)`.
   - Aplicar `EXDATE` removendo instâncias correspondentes (comparando tanto instante UTC exato quanto data local quando `VALUE=DATE`).
   - Aplicar `RDATE` adicionando instâncias extras sem duplicar.
   - Para cada evento exceção (`RECURRENCE-ID` ou `recurringEventId` + `originalStartTime` do Google):
     - Se `STATUS:CANCELLED` (ou `status == "cancelled"` no Google), suprimir a instância da janela.
     - Caso contrário, substituir título, horário (`starts_at`/`ends_at`), participantes e URL de reunião da ocorrência específica, mantendo `master_event_id` preenchido.
4. **Limite Defensivo (Anti-DoS em `.ics` malformados):**
   - Limitar iteração máxima por série a `2_048` ocorrências dentro da janela e validar `DTEND >= DTSTART` (tratando eventos sem `DTEND`/`DURATION` como duração padrão de `0` minutos para marcadores ou `30` minutos apenas se explicitamente configurável; por padrão `ends_at = starts_at` quando ausente para não alongar janela de automação artificialmente).

### 3.3 Normalização de Fusos Horários (IANA `chrono-tz` + Windows TZID)

Feeds `.ics` produzidos pelo Microsoft Exchange/Outlook e respostas antigas frequentemente emitem identificadores de fuso proprietários do Windows (ex.: `TZID="E. South America Standard Time"` ou `TZID="Pacific Standard Time"`) em vez de identificadores IANA (`America/Sao_Paulo`, `America/Los_Angeles`).

**Pipeline `TimezoneNormalizer`:**
1. Remover aspas e prefixos espúrios (`/` inicial em `/America/Sao_Paulo`, aliases legados como `US/Eastern`).
2. Tentar lookup direto em `chrono_tz::Tz::from_str(tzid)`.
3. Se falhar, consultar mapa estático **Windows TZID -> IANA** gerado em compile-time a partir da tabela CLDR `windowsZones.xml` (cobrindo >130 fusos Windows padrão, ex.: `"E. South America Standard Time" => "America/Sao_Paulo"`, `"GMT Standard Time" => "Europe/London"`, `"Tokyo Standard Time" => "Asia/Tokyo"`).
4. Se existir bloco `VTIMEZONE` no mesmo arquivo `.ics` com `TZOFFSETFROM`/`TZOFFSETTO` mas nome desconhecido, extrair o offset fixo/regra como último recurso antes de cair para `Tz::UTC` com aviso em log estruturado.
5. **Resolução de Horário Ambíguo/Inexistente na Transição DST:**
   - `LocalResult::Single(dt)` -> `dt.with_timezone(&Utc)`
   - `LocalResult::Ambiguous(early, _late)` -> escolher `early.with_timezone(&Utc)` determinístico
   - `LocalResult::None` (horário inexistente no pulo de relógio) -> avançar até o próximo instante válido do fuso (comportamento compatível com `EKEvent` e RFC 5545).
6. **Eventos All-Day (`VALUE=DATE`):** marcar `is_all_day = true`, calcular início/fim à `00:00:00` do fuso local configurado pelo usuário e **nunca** disparar automação de gravação para eventos `is_all_day == true`.

### 3.4 Extrator Determinístico de URLs de Reunião (`MeetingLinkExtractor`)

Muitos convites corporativos encapsulam URLs em HTML, links de rastreamento (*Microsoft Safe Links* `safelinks.protection.outlook.com/?url=...`, *Google Redirect* `google.com/url?q=...`) ou adicionam senhas de acesso.

**Pipeline de extração em ordem determinística:**
1. **Desencapsulamento e Sanitização:**
   - Converter HTML em texto preservando `href` de tags `<a>`.
   - Desembrulhar wrappers conhecidos (`safelinks.protection.outlook.com` parâmetro `url=`, `google.com/url` parâmetro `q=`, `urldefense.proofpoint.com`).
   - Rejeitar qualquer esquema diferente de `https://` (ex.: `javascript:`, `file:`, `data:` — `zoommtg://` e `msteams://` podem ser convertidos em `https://` equivalente apenas para identificação da plataforma, nunca executados).
2. **Coleta Multi-Campo com Score de Confiança:**
   - **Prioridade 1 (Confiança 100):** campos estruturados nativos (`Google conferenceData.entryPoints[entryPointType=="video"]`, `Microsoft onlineMeeting.joinUrl` / `location.uniqueId`, `EKEvent.url`, propriedades iCal `X-GOOGLE-CONFERENCE` / `CONFERENCE`).
   - **Prioridade 2 (Confiança 85):** campo `location`.
   - **Prioridade 3 (Confiança 75):** corpo `notes` / `description`.
3. **Catálogo de Padrões Determinísticos:**

| Plataforma | Padrão Regex Canônico (Case-Insensitive, `https://`) | Notas de Normalização |
| :--- | :--- | :--- |
| `GoogleMeet` | `^https://meet\.google\.com/([a-z]{3}-[a-z]{4}-[a-z]{3})(?:[/?#]|$)` | Ignorar links de suporte `meet.google.com/new` ou ajuda. |
| `Zoom` | `^https://(?:[a-z0-9-]+\.)?zoom\.(?:us\|gov\|com\.cn\|de)/(?:j\|w\|my)/([0-9]+|[a-z0-9._-]+)` | Preservar chave canônica `(host, meeting_id)` para deduplicação; mascarar `pwd=` em logs/telemetria. |
| `MicrosoftTeams` | `^https://teams\.(?:microsoft\|live)\.com/(?:l/meetup-join\|meet)/[^\s"<>]+` | Normalizar URL decodificada removendo parâmetros de tracking. |
| `Webex` | `^https://(?:[a-z0-9-]+\.)?webex\.com/(?:meet\|join\|wbxmjs/joinservice)/[^\s"<>]+` | Suportar subdomínios corporativos (`empresa.webex.com`). |
| `SlackHuddle` | `^https://app\.slack\.com/huddle/T[A-Z0-9]+/C[A-Z0-9]+` | Identificar workspace + canal. |
| `Whereby` / `Around` | `^https://(?:whereby\.com\|meet\.around\.co)/[a-zA-Z0-9_-]+` | Apenas slug de sala válido. |

### 3.5 Deduplicação Cross-Source e Política de Merge

No macOS, é comum o mesmo evento chegar simultaneamente pelo `MacOsEventKit` e por `GoogleOAuth` ou `OutlookGraph`, ou duas contas convidadas receberem o mesmo `UID`.

**Estratégia em 3 Chaves Hierárquicas (`DedupKey`):**
1. **Chave 1 (Forte — `ical_uid`):** `sha256("uid:" + normalize_uid(ical_uid) + ":" + floor_minute(recurrence_id.unwrap_or(starts_at)))`.
   - Normalização de `ical_uid`: aplicar `trim().to_ascii_lowercase()` preservando o domínio completo (incluindo `@google.com`), pois EventKit, Google API e CalDAV mantêm o `UID` RFC 5545 idêntico. No Microsoft Graph, ler explicitamente o campo `iCalUId` (nunca apenas o `id` opaco do Graph) para alinhar com EventKit/ICS.
2. **Chave 2 (Conferência + Janela):** se `ical_uid` ausente ou divergente (ex.: evento duplicado manualmente entre duas organizações), usar `sha256("url:" + canonical_meeting_key(meeting_url) + ":" + floor_5min(starts_at))`.
3. **Chave 3 (Heurística Estrita):** quando não há `ical_uid` nem `meeting_url`, usar `sha256("heur:" + normalize_title(title) + ":" + floor_minute(starts_at) + ":" + floor_minute(ends_at) + ":" + organizer_email_or_empty)`.

**Precedência e Merge Não-Destrutivo:**
- Ordem padrão para escolha do registro canônico vencedor:
  `GoogleOAuth` > `OutlookGraph` > `ICloudCalDav` > `MacOsEventKit` > `ICalFeed`
  *(Racional: APIs diretas carregam `conferenceData`, lista completa de e-mails e status de RSVP mais confiáveis, enquanto `MacOsEventKit` continua disparando a notificação instantânea via observer local e alimentando o cache antes mesmo da rodada HTTP).*
- Durante o *merge*:
  - Preserva o registro vencedor como base.
  - Realiza **união deduplicada** de `attendees` chaveada por `email.to_lowercase()` (ou `name.to_lowercase()` se sem email), mantendo o `ResponseStatus` mais específico (ex.: `Accepted` vence `Unknown`).
  - Preenche `meeting_url` / `notes` / `location` caso estejam `None` no vencedor e presentes na fonte secundária.
  - Persiste as referências de origem na tabela de junção `calendar_event_sources_link` para que exclusões em uma única fonte não apaguem o evento enquanto outra fonte ainda o reportar ativo.

---

## 4. Especificação Técnica — Implementação Detalhada por Provedor

### 4.1 macOS Nativo via EventKit (`KageMacCalendar` em `native/macos-bridge`)

O EventKit lê de forma unificada todas as contas já sincronizadas no app Calendário do macOS (iCloud, Google, Exchange/Microsoft 365 e assinaturas locais), sem fluxo OAuth adicional no aplicativo.

**Contrato Swift (`native/macos-bridge/Sources/KageMacCalendar/EventKitCalendar.swift`):**
- Isolado em target próprio `KageMacCalendar` em [`native/macos-bridge/Package.swift`](../../native/macos-bridge/Package.swift), linkando `EventKit` e `Foundation`.
- **Autorização macOS 14+:**
  - Verificar `EKEventStore.authorizationStatus(for: .event)`:
    - `.fullAccess`: pronto para leitura.
    - `.notDetermined`: chamar `try await eventStore.requestFullAccessToEvents()`.
    - `.denied` / `.restricted` / `.writeOnly`: retornar código de erro `KAGE_CAL_ERR_PERMISSION_DENIED (-10)`.
  - **Cuidado com `LSUIElement = true` / `ActivationPolicy::Accessory`:** Quando o usuário clicar em *"Conectar Calendário do macOS"* nas configurações, garantir que a janela de configurações esteja visível/ativa (`NSApp.activate(ignoringOtherApps: true)` controlado pela UI antes de chamar `requestFullAccessToEvents`), evitando que o diálogo TCC do macOS apareça atrás de outros aplicativos. Nunca disparar `requestFullAccessToEvents()` silenciosamente em background no boot sem interação prévia do usuário.
  - O `Info.plist` já possui `NSCalendarsFullAccessUsageDescription` e `entitlements.plist` já possui `com.apple.security.personal-information.calendars = true`. A assinatura persistente `KageKoe Local Dev` (ADR-0003) impede que recompilações invalidem o TCC.
- **Observação Reativa (`EKEventStoreChangedNotification`):**
  - Registrar observer em `NotificationCenter.default` para `.EKEventStoreChanged`.
  - Aplicar *debounce* de `400 ms` no lado Swift/Rust e invocar callback C registrada (`typedef void (*KageCalChangedCb)(void* ctx)`) que envia `CalendarChangeSignal` via canal `mpsc`/`broadcast` no Rust (sem bloquear a `DispatchQueue` do EventKit!).
- **Filtragem de Ruído:**
  - Excluir por padrão calendários com `calendar.type == .birthday` (`EKCalendarType.birthday`) ou `source.sourceType == .birthdays`, permitindo ao usuário selecionar explicitamente quais `calendarIdentifier`s deseja monitorar.
- **C-ABI Segura (Zero UB / Zero Panic):**
  - Serialização das respostas em JSON UTF-8 retornado via `KageCalBuffer { ptr: *mut u8, len: usize, err_code: i32, err_msg: *mut c_char }`, sempre liberado por `kage_cal_free_buffer(buf: KageCalBuffer)` no Rust (encapsulado em RAII `Drop` struct `OwnedSwiftBuffer`).

```swift
import EventKit
import Foundation

@_cdecl("kage_cal_create")
public func kageCalCreate() -> UnsafeMutableRawPointer {
    let bridge = EventKitBridge()
    return Unmanaged.passRetained(bridge).toOpaque()
}

@_cdecl("kage_cal_destroy")
public func kageCalDestroy(_ handle: UnsafeMutableRawPointer?) {
    guard let handle else { return }
    Unmanaged<EventKitBridge>.fromOpaque(handle).release()
}

@_cdecl("kage_cal_auth_status")
public func kageCalAuthStatus() -> Int32 {
    switch EKEventStore.authorizationStatus(for: .event) {
    case .fullAccess: return 1
    case .notDetermined: return 0
    case .writeOnly: return 2
    case .denied, .restricted: return 3
    @unknown default: return 3
    }
}

public final class EventKitBridge {
    private let store = EKEventStore()
    private var observerToken: NSObjectProtocol?
    private let lock = NSLock()
    private var changeCallback: (@convention(c) (UnsafeMutableRawPointer?) -> Void)?
    private var callbackContext: UnsafeMutableRawPointer?

    public func setObserver(
        callback: @escaping @convention(c) (UnsafeMutableRawPointer?) -> Void,
        context: UnsafeMutableRawPointer?
    ) {
        lock.lock()
        defer { lock.unlock() }
        if let existing = observerToken {
            NotificationCenter.default.removeObserver(existing)
        }
        changeCallback = callback
        callbackContext = context
        observerToken = NotificationCenter.default.addObserver(
            forName: .EKEventStoreChanged,
            object: store,
            queue: nil
        ) { [weak self] _ in
            guard let self else { return }
            self.lock.lock()
            let cb = self.changeCallback
            let ctx = self.callbackContext
            self.lock.unlock()
            cb?(ctx)
        }
    }
    // requestFullAccess, listCalendarsJson, fetchEventsJson(startEpochMs, endEpochMs, calendarIdsJson)
    // extraem EKEvent.calendarItemExternalIdentifier, timeZone?.identifier, url?.absoluteString,
    // organizer/attendees (EKParticipant.name, .url -> email, .participantRole, .participantStatus).
}
```

### 4.2 Google Calendar API v3 (OAuth 2.0 PKCE Loopback + `syncToken`)

- **Autenticação OAuth 2.0 PKCE (RFC 8252):**
  - Listener efêmero `TcpListener::bind("127.0.0.1:0")` obtém porta livre `P` e registra `redirect_uri = format!("http://127.0.0.1:{P}/oauth/callback")`.
  - Gera `code_verifier` (64 bytes Base64URL), `code_challenge = BASE64URL(SHA256(code_verifier))`, `state` (32 bytes aleatórios).
  - Abre navegador padrão do SO para `https://accounts.google.com/o/oauth2/v2/auth` com parâmetros:
    - `client_id`, `redirect_uri`, `response_type=code`
    - `scope=https://www.googleapis.com/auth/calendar.readonly openid email`
    - `code_challenge`, `code_challenge_method=S256`, `state`
    - `access_type=offline&prompt=consent` (na autorização inicial para garantir emissão de `refresh_token`).
  - Timeout máximo de espera do callback: `180s`. Valida `state` em tempo constante, troca `code` em `https://oauth2.googleapis.com/token` e encerra o servidor HTTP imediatamente.
  - Suporte a **BYO Client ID** em configurações avançadas (útil para uso pessoal independente em projeto Google Cloud próprio em modo *Testing* com o e-mail do usuário na lista de testadores, eliminando processo de verificação OAuth pública).
- **Sincronização Incremental com `syncToken`:**
  1. Listar calendários via `GET /calendar/v3/users/me/calendarList` (`minAccessRole=freeBusyReader` ou superior, filtrando pelos selecionados).
  2. **Initial Full Sync (quando `syncToken` é `None`):**
     - `GET /calendar/v3/calendars/{calendarId}/events?showDeleted=true&maxResults=250&timeMin={now-30d}`
     - **Importante:** Não enviar `singleEvents=true` nem `orderBy`, pois a API Google Calendar v3 **não retorna `nextSyncToken`** quando `singleEvents=true` é usado.
     - Iterar `pageToken` até obter `nextSyncToken` na última página e gravar atomicamente no SQLite.
  3. **Incremental Sync (quando `syncToken` existe):**
     - `GET /calendar/v3/calendars/{calendarId}/events?syncToken={token}&showDeleted=true&maxResults=250`
     - Eventos retornados incluem criações, atualizações, exceções (`recurringEventId` + `originalStartTime`) e remoções (`status == "cancelled"`).
  4. **Recuperação de HTTP `410 Gone` (`SyncTokenExpired`):**
     - Se o Google invalidar o `syncToken` (expiração de retenção no servidor ou mudança de ACL), capturar `status == 410`, retornar `SyncMode::Full`, limpar o cursor antigo, marcar eventos anteriores desse `calendar_id` não presentes no novo snapshot como removidos em uma única transação SQLite e persistir o novo `nextSyncToken`.
  5. **Extração Rica de Campos Google:**
     - `conferenceData.entryPoints` (filtrar `entryPointType == "video"` -> confiança `100`), `hangoutLink`, `iCalUID`, `recurrence` (`RRULE:...` / `EXDATE:...`), `attendees[].{displayName, email, optional, responseStatus, self}`.

### 4.3 Microsoft Outlook / Microsoft Graph API (OAuth 2.0 PKCE + Delta Queries)

- **Autenticação OAuth 2.0 PKCE (Microsoft Identity Platform v2.0):**
  - Authority configurável: `common` (contas pessoais `outlook.com` + corporativas), `consumers`, ou `<tenant_id>` específico.
  - Endpoints: `https://login.microsoftonline.com/{authority}/oauth2/v2.0/authorize` e `/token`.
  - Redirect URI: `http://127.0.0.1:<port>/oauth/callback` (plataforma *Mobile and desktop applications* no Azure/Entra ID aceita qualquer porta loopback dinâmica conforme RFC 8252).
  - Scopes mínimos: `offline_access User.Read Calendars.Read`.
- **Delta Queries (`/me/calendarView/delta`):**
  - Diferente do Google, `/me/calendarView/delta?startDateTime={from}&endDateTime={to}` retorna ocorrências já expandidas para a janela solicitada **e** fornece suporte nativo a sincronização incremental:
    - Headers recomendados: `Prefer: outlook.timezone="UTC"`, `Prefer: odata.maxpagesize=100`.
    - Primeira chamada usa `startDateTime` e `endDateTime` (ex.: `[now - 7d, now + 30d]`).
    - Paginar todos os `@odata.nextLink` até receber `@odata.deltaLink`. Persistir `@odata.deltaLink` como `sync_cursor` no SQLite (junto com a âncora da janela `delta_window_end`).
    - Ciclos incrementais seguintes fazem `GET <@odata.deltaLink>` (sem adicionar novos parâmetros de query na URL opaca do `deltaLink`).
    - Itens com campo `"@removed": { "reason": "deleted" | "changed" }` disparam remoção em cache (`deleted_external_ids`).
  - **Renovação da Janela Deslizante e HTTP `410 Gone`:**
    - Como `calendarView/delta` é vinculado à janela original `[start, end]`, se `now + 14d > delta_window_end` (ex.: a cada 7 dias) ou se o Graph responder `410 Gone` (`SyncStateNotFound`), executar novo Full Delta Sync com a janela atualizada `[now - 7d, now + 30d]`.
  - **Extração de Campos Graph:**
     - `iCalUId` (chave para deduplicação com EventKit!), `isAllDay`, `isCancelled`, `responseStatus.response`, `onlineMeeting.joinUrl` / `onlineMeetingUrl` (confiança `100`), `location.displayName`, `bodyPreview` / `body.content` (sanitizado), `organizer.emailAddress`, `attendees[].{type, status.response, emailAddress.{name, address}}`.
- **Tratamento de Restrições de Tenant Corporativo (Admin Consent):**
  - Muitas organizações bloqueiam aplicativos terceiros exigindo *Admin Consent* (`error=access_denied`, `AADSTS65001` ou `AADSTS90094`).
  - Comportamento determinístico do `kage-mod-calendar`:
    1. Parsear `error` e `error_description` / códigos `AADSTS` no callback ou no `/token`.
    2. Retornar `CalendarError::TenantConsentRequired` e suspender retries automáticos.
    3. Apresentar na UI as duas rotas sem bloqueio: (a) usar conta Exchange/Outlook já conectada ao Apple Calendar no macOS via **EventKit**, ou (b) publicar/assinar URL `.ics` privada do Outlook Web via **`ICalFeed`** / configurar *Client ID* autorizado pelo próprio tenant.

### 4.4 iCloud CalDAV (`caldav.icloud.com` + App-Specific Password) para Windows/Linux

No Windows e Linux (ou no macOS caso o usuário não queira conceder acesso EventKit), o acesso ao iCloud Calendar usa **CalDAV (RFC 4791 + WebDAV RFC 4918 + Sync Collection RFC 6578)** via `reqwest` (TLS `rustls`) e parser XML `quick-xml`:

- **Credenciais:** Apple ID (email) + **App-Specific Password** (16 caracteres gerada em `appleid.apple.com`), enviados via HTTP `Authorization: Basic` exclusivamente sobre HTTPS.
- **Fluxo de Descoberta e Sincronização:**
  1. **Descoberta de Principal:** `PROPFIND https://caldav.icloud.com/` (`Depth: 0`, seguindo redirects `301/302/307/308` para o shard regional ex.: `https://p123-caldav.icloud.com/`), requisitando `<DAV:current-user-principal/>`.
  2. **Descoberta de Home Set:** `PROPFIND <principal_href>` (`Depth: 0`) requisitando `<urn:ietf:params:xml:ns:caldav:calendar-home-set/>`.
  3. **Listagem de Coleções:** `PROPFIND <home_set_href>` (`Depth: 1`) requisitando `displayname`, `resourcetype` (filtrar coleções contendo `<cal:calendar/>` e `VEVENT`), `cs:getctag` (`http://calendarserver.org/ns/`), `DAV:sync-token`, e `ical:calendar-color`.
  4. **Fast-Path via `ctag`:** Se `getctag` da coleção for idêntico ao salvo em `calendar_collections.ctag`, pular o download de eventos com custo de apenas 1 `PROPFIND`.
  5. **Delta via `sync-collection` / `calendar-multiget` (ou `calendar-query` no boot):**
     - Inicial / fallback: `REPORT <calendar_href>` (`Depth: 1`) com `<cal:calendar-query>` filtrando `<cal:comp-filter name="VCALENDAR"><cal:comp-filter name="VEVENT"><cal:time-range start="..." end="..."/></cal:comp-filter></cal:comp-filter>` solicitando `<DAV:getetag/>` e `<cal:calendar-data/>`.
     - Incremental: `REPORT <calendar_href>` (`Depth: 1`) com `<DAV:sync-collection><DAV:sync-token>...</DAV:sync-token><DAV:sync-level>1</DAV:sync-level><DAV:prop><DAV:getetag/></DAV:prop></DAV:sync-collection>`, seguido de `<cal:calendar-multiget>` em lotes de até 50 `href`s apenas para os `.ics` novos ou com `getetag` modificado (e remoção local para itens retornados com status `404` no `multiget`/`sync-collection`).
- **Proteção contra Bloqueio de Conta Apple:** Em caso de HTTP `401 Unauthorized` ou `403`, **interromper imediatamente** o polling automático, marcar `auth_state = ReauthRequired` e notificar o usuário para evitar bloqueio temporário por tentativas inválidas de App-Specific Password.

### 4.5 iCal (`.ics` / `webcal://`) Remoto e Local

Cobre assinaturas públicas/privadas de qualquer provedor (inclusive agendas corporativas restritas para OAuth).

- **Normalização de URL:** converter esquema `webcal://` -> `https://` (`webcals://` -> `https://`). Rejeitar HTTP sem TLS para hosts não-loopback salvo opção explícita `"allow_insecure_local_network"` para servidores LAN domésticos.
- **Polling HTTP Eficiente e Seguro:**
  - Enviar cabeçalhos `If-None-Match` (com `etag` persistido) e `If-Modified-Since`.
  - `304 Not Modified` atualiza apenas `last_synced_at` sem re-parsear nem tocar nos registros.
  - `200 OK`: ler streaming com limite rígido (ex.: `20 MiB`), calcular `SHA-256` do corpo; se igual ao último hash processado, abortar parse redundante; caso contrário, executar `IcalParser` + `RecurrenceExpander`.
  - Respeitar `X-PUBLISHED-TTL` / `REFRESH-INTERVAL` do VCALENDAR limitado ao piso mínimo configurável (ex.: `>= 300s`).
  - Backoff exponencial com jitter (`60s -> 120s -> 300s -> 900s`) para `429`/`5xx`, honrando header `Retry-After`.
- **Arquivo Local `.ics`:**
  - Detectado quando configuração usa `ICalFeedLocation::LocalFile { path }` (ou `file://` resolvido).
  - Usa `notify` (`RecommendedWatcher`) com debounce de `500 ms` + comparação `SHA-256` antes de re-parsear e reconciliar no SQLite.

---

## 5. Armazenamento Seguro de Tokens, Credenciais e Modo Portátil

Tokens OAuth (`access_token`, `refresh_token`), *App-Specific Passwords* do iCloud e eventuais URLs/segredos de feeds `.ics` autenticados **nunca** são gravados em texto puro no `index.sqlite` nem em arquivos JSON de configuração.

### 5.1 Interface `SecretStore` e `SecretBundle`

```rust
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

#[derive(Debug, Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct SecretBundle {
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub app_password: Option<String>,
    pub basic_username: Option<String>,
    pub client_secret: Option<String>,
    #[zeroize(skip)]
    pub expires_at: Option<DateTime<Utc>>,
    pub scopes: Vec<String>,
}

#[async_trait::async_trait]
pub trait SecretStore: Send + Sync {
    async fn load(&self, account_key: &str) -> Result<Option<SecretBundle>, CalendarError>;
    async fn save(&self, account_key: &str, bundle: &SecretBundle) -> Result<(), CalendarError>;
    async fn delete(&self, account_key: &str) -> Result<(), CalendarError>;
}
```

### 5.2 Estratégia por Modo de Execução

1. **Modo Instalado (Padrão) — `KeyringSecretStore` via crate `keyring`:**
   - **Service Name:** `"dev.miyake.kagekoe.calendar"` (alinhado ao `identifier` do `tauri.conf.json`).
   - **Account Key:** `"google:{source_id}"`, `"outlook:{source_id}"`, `"icloud:{source_id}"`, `"ical:{source_id}"`.
   - **Backends nativos:**
     - **macOS:** Apple Keychain Services (`Security.framework`). Graças ao certificado self-signed persistente `KageKoe Local Dev` (ADR-0003), recompilações mantêm o *Designated Requirement* e evitam re-prompts de acesso ao Keychain.
     - **Windows:** Windows Credential Manager (`CredWriteW` / `CredReadW` com limite de 2560 bytes por blob; manter `SecretBundle` compacto abaixo de ~1.5 KB, sem armazenar tokens de ID/claims gigantes desnecessários!).
     - **Linux:** Secret Service via D-Bus (`org.freedesktop.secrets` — GNOME Keyring / KWallet). Caso o daemon D-Bus não esteja disponível (ex.: sessão headless / TTY), realizar failover explícito para `PortableVault` criptografado com aviso ao usuário.
2. **Modo Portátil (`KAGE_KOE_DATA_DIR` / `portable.mode`) — `PortableEncryptedVault`:**
   - Armazena credenciais em `<workspace>/_system/calendar_secrets.enc` (permissão POSIX `0600`).
   - Criptografia autenticada **XChaCha20-Poly1305** (`chacha20poly1305`) com nonce aleatório de 192 bits por escrita e derivação de chave **Argon2id** (`argon2`, `m=65536 KiB`, `t=3`, `p=1`).
   - A senha-mestra de desbloqueio é solicitada em memória na sessão (ou via variável `KAGE_KOE_VAULT_PASSPHRASE` em automação headless); nunca é escrita em disco. Escrita via arquivo temporário + `fsync` + `rename` atômico.

### 5.3 Renovação Proativa, Concorrência (Single-Flight) e Revogação

```mermaid
sequenceDiagram
    autonumber
    participant Sync as "Sync Worker (Google/Outlook)"
    participant Auth as "TokenManager (Single-Flight Mutex)"
    participant Vault as "SecretStore (Keyring / PortableVault)"
    participant IdP as "OAuth Token Endpoint"
    participant Browser as "System Browser (Loopback 127.0.0.1)"

    Note over Sync,Browser: Fluxo 1 - Vinculacao Inicial PKCE
    Auth->>Browser: Abre /authorize com code_challenge=S256 e state
    Browser-->>Auth: GET http://127.0.0.1:port/oauth/callback com code e state
    Auth->>+IdP: POST /token (code + code_verifier)
    IdP-->>-Auth: 200 OK (access_token, refresh_token, expires_in)
    Auth->>Vault: save(account_key, SecretBundle)

    Note over Sync,IdP: Fluxo 2 - Sync Incremental com Refresh Single-Flight
    Sync->>+Auth: get_valid_access_token(source_id)
    Auth->>Vault: load(account_key)
    alt expires_at - now maior que 300s
        Auth-->>Sync: Retorna access_token em cache
    else Expirando em menos de 300s ou HTTP 401
        Auth->>Auth: Adquire Mutex por source_id (double-check expires_at)
        Auth->>+IdP: POST /token (grant_type=refresh_token)
        IdP-->>-Auth: Resposta do IdP (200 OK ou 400 invalid_grant)
        alt 200 OK com possivel refresh_token rotacionado
            Auth->>Vault: save(account_key, novo bundle) atomicamente
            Auth-->>Sync: Retorna novo access_token
        else 400 invalid_grant ou token revogado
            Auth-->>Sync: AuthState = ReauthRequired e pausa retries
        end
    end
    deactivate Auth
```

- **Regra Single-Flight obrigatória:** Provedores modernos (especialmente Microsoft Entra ID e Google em cenários específicos) rotacionam o `refresh_token` no uso. Sem um `tokio::sync::Mutex` por `source_id` com *double-checked locking*, duas sincronizações paralelas de calendários diferentes da mesma conta invalidariam o `refresh_token` uma da outra!
- **Política de Revogação e Desconexão:**
  1. Quando o usuário desconecta uma conta:
     - Google: `POST https://oauth2.googleapis.com/revoke?token=<refresh_or_access_token>` (best-effort com timeout 5s).
     - Microsoft / iCloud / iCal: revogação remota não padronizada para clientes nativos; instruir usuário caso deseje revogar sessão no portal M365/Apple ID.
  2. Excluir `SecretBundle` do `SecretStore`.
  3. Apagar cursor, coleções e eventos em cache dessa fonte em `_system/index.sqlite`, **preservando intactas** as sessões já gravadas em `<workspace>/recordings/` (`metadata.json` mantém `calendar_event_id`, título e participantes históricos!).

---

## 6. Especificação Técnica — Motor de Automação, Correlação de Áudio, `kage-core-bus` e Diarização/STT

### 6.1 Máquina de Estados de Automação (`MeetingAutomationEngine`)

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> PreMeetingArmed : Evento elegivel na janela de antecipacao
    PreMeetingArmed --> PromptedWaitingConfirmation : Modo DiscreteNotify e prontidao positiva
    PreMeetingArmed --> WaitingCallAudio : Modo AutoStartOnConfirmedCall
    PreMeetingArmed --> CooldownIgnored : Evento cancelado ou recusado ou janela expirou

    PromptedWaitingConfirmation --> RecordingActive : Usuario confirma e envia StartSession
    PromptedWaitingConfirmation --> CooldownIgnored : Usuario dispensa ou adia ate fim da janela

    WaitingCallAudio --> RecordingActive : CallReadiness confirma audio ou PID de chamada
    WaitingCallAudio --> CooldownIgnored : Janela de tolerancia expirou sem chamada

    RecordingActive --> GraceSilenceCountdown : Silencio sustentado no SystemAudio e Mic inativo
    GraceSilenceCountdown --> RecordingActive : Atividade de chamada ou fala no Mic retorna
    GraceSilenceCountdown --> CooldownIgnored : Countdown expira e envia StopSession
    RecordingActive --> CooldownIgnored : CoreEvent SessionCompleted recebido

    CooldownIgnored --> Idle : Proximo ciclo de verificacao
```

**Regras de Elegibilidade do Evento (`is_eligible_for_automation`):**
- `is_all_day == false`
- `status != EventStatus::Cancelled`
- `my_response_status != ResponseStatus::Declined`
- Filtro opcional por calendário/tag habilitado para automação e presença de `meeting_url.is_some()` (ou configuração explícita `"trigger_without_meeting_url"` para reuniões presenciais/sem link no convite).
- Duração mínima configurável (ex.: ignorar marcadores de `0` minutos).

### 6.2 Correlação com Áudio de Sistema Ativo e PIDs de Chamada

Para evitar gravar automaticamente reuniões canceladas informalmente ou áudio de mídia (YouTube/Spotify) fora de chamadas, `kage-mod-calendar` usa um `CallReadinessProbe` (porta read-only implementada por SO no módulo externo, sem acoplamento no Core):

1. **Detecção de Apps de Chamada Ativos (Processos / Bundle IDs):**
   - **macOS:** `NSWorkspace.shared.runningApplications` (ou `sysctl` / `libproc` por `bundleIdentifier`):
     - `us.zoom.xos` (Zoom)
     - `com.microsoft.teams2` / `com.microsoft.teams` (Teams)
     - `com.cisco.webexmeetingsapp` / `Cisco Webex Meetings`
     - `com.tinyspeck.slackmacgap` (Slack)
     - `com.apple.FaceTime` / `callservicesd` / `avconferenced`
     - Browsers (`com.google.Chrome`, `com.apple.Safari`, `company.thebrowser.Browser`, `org.mozilla.firefox`) somente quando correlacionados com `meeting_url` web (`GoogleMeet`, `MicrosoftTeams`, `Whereby`) na janela do evento!
   - **Windows:** enumeração de processos (`zoom.exe`, `ms-teams.exe`, `Teams.exe`, `webexhost.exe`, `slack.exe`, browsers) + sessões ativas de áudio WASAPI (`IAudioSessionControl2` / `AudioSessionStateActive`).
   - **Linux:** nós de stream ativos no PipeWire/PulseAudio (`application.process.id`, `media.class == "Stream/Input/Audio"` / `"Stream/Output/Audio"`).
2. **Sinal de Áudio do Sistema Ativo (Pré-Gravação):**
   - No macOS, consulta leve read-only via CoreAudio (`AudioObjectGetPropertyData` com `kAudioDevicePropertyDeviceIsRunningSomewhere` ou presença de stream ativo no device de saída padrão/microfone) — **sem** ativar `CATapDescription` antes da confirmação/início de sessão, evitando qualquer consumo de CPU ou disparo prematuro do gravador!
3. **Política de Disparo (3 Modos Configuráveis):**
   - `ManualOnly`: apenas popula seletor de reuniões na UI/tray.
   - `DiscreteNotify` *(Padrão)*: exibe notificação discreta no macOS/Win/Linux (respeitando Stealth: se captura/compartilhamento de tela estiver ativo, restringe a ícone sutil na Menu Bar sem toast flutuante sobreposto).
   - `AutoStartOnConfirmedCall`: dispara `CoreCommand::StartSession` automaticamente apenas quando `(Evento elegível na janela [T-2m, T+10m]) AND (Áudio ativo OU PID de chamada ativo)`.

### 6.3 Contratos de Integração via `kage-core-bus`

Para manter o Core 100% agnóstico a calendários, `kage-core-bus` deve expor um canal de comandos (`CoreCommand`) complementar ao `EventBus` existente (`CoreEvent`), mantendo todos os tipos puramente genéricos:

```rust
// Aditivo proposto para `crates/core/kage-core-bus/src/lib.rs` (zero dep. de kage-mod-calendar)

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerHint {
    pub display_name: String,
    pub email: Option<String>,
    pub is_self: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopReason {
    UserRequested,
    SustainedSilenceAutoStop,
    AppShutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreCommand {
    StartSession {
        command_id: Uuid,
        mode: CaptureMode,
        metadata: SessionMetadata,
        hotwords: Vec<String>,
        speaker_hints: Vec<SpeakerHint>,
        target_process_pids: Vec<u32>,
        auto_stop_eligible: bool,
    },
    EnrichActiveSession {
        session_id: SessionId,
        metadata: SessionMetadata,
        hotwords: Vec<String>,
        speaker_hints: Vec<SpeakerHint>,
    },
    StopSession {
        session_id: SessionId,
        reason: StopReason,
    },
}

// Aditivo em `CoreEvent` para telemetria genérica de atividade (1 Hz durante sessão ativa):
// CoreEvent::AudioActivityHeartbeat {
//     session_id: SessionId,
//     elapsed_ms: u64,
//     mic_speech_active: bool,
//     system_speech_active: bool,
//     sustained_system_silence_ms: u64,
//     system_rms_db: f32,
// }
```

**Fluxo de Enriquecimento Tardio:** Se o usuário iniciar a gravação manualmente antes de o evento começar (via atalho global `Cmd+Shift+R`), `kage-mod-calendar` recebe `CoreEvent::SessionStarted` com `metadata.calendar_event_id == None`, verifica se existe um evento ativo/imanente na janela atual e envia `CoreCommand::EnrichActiveSession` para preencher título, `calendar_event_id`, participantes, `hotwords` e `speaker_hints` sem reiniciar o áudio.

```mermaid
sequenceDiagram
    autonumber
    participant Cal as "kage-mod-calendar (Automation)"
    participant Bus as "kage-core-bus (Command + EventBus)"
    participant Audio as "kage-core-audio + kage-core-vad"
    participant STT as "kage-core-stt (SttRequest)"
    participant Diar as "kage-core-diarization"

    Cal->>Cal: Detecta evento e CallReadiness (PID/Audio ativo)
    Cal->>Cal: Extrai hotwords (nomes, siglas) e SpeakerHints
    Cal->>Bus: CoreCommand StartSession (metadata, hotwords, speaker_hints, pids)
    Bus->>Audio: Inicia captura Dual-Track com target_process_pids
    Bus-->>Cal: CoreEvent SessionStarted (session_id)
    Bus->>STT: Propaga SttRequest.hotwords e language_hint
    Bus->>Diar: Carrega candidate_speakers para matching de voiceprints

    loop Durante a reuniao (1 Hz)
        Audio->>Bus: CoreEvent AudioActivityHeartbeat (sustained_system_silence_ms, mic_speech_active)
        Bus-->>Cal: Avalia criterios de Auto-Stop
    end

    Note over Cal,Bus: Silencio sistema >= 180s E (mic inativo >= 60s OU app chamada fechou)
    Cal->>Bus: CoreCommand StopSession (session_id, SustainedSilenceAutoStop)
    Bus->>Audio: Finaliza gravacao atomicamente em disco
    Bus-->>Cal: CoreEvent SessionCompleted (session_dir, metadata.json)
```

### 6.4 Injeção no Glossário do `kage-core-stt` e Dicas de Diarização (`kage-core-diarization`)

1. **Construtor de Glossário (`CalendarGlossaryBuilder`):**
   - **Fontes de termos:**
     - `attendees` e `organizer`: nome completo (`"Ana Beatriz Costa"`), primeiro nome quando composto/incomum e domínio corporativo relevante (sem poluir com `@gmail.com` / `@outlook.com`).
     - `title`: tokens capitalizados, termos em `CamelCase`, siglas (`>= 2` caracteres maiúsculos, ex.: `OKR`, `LGPD`, `TCC`, `CalDAV`, `ONNX`).
     - `notes` (primeiros `1_500` chars após higienização): remove boilerplate padrão (*"Join Zoom Meeting"*, IDs numéricos de reunião, telefones discagem, avisos legais de confidencialidade e URLs) e extrai entidades/termos técnicos em `CamelCase`/aspas.
   - **Orçamento e Deduplicação:** ordenar por prioridade (`attendees` > `title` > `notes`), deduplicar *case-insensitive*, limitar a no máximo `40` termos (~200 tokens) para caber com folga na janela `initial_prompt` do `whisper.cpp`, `contextualStrings` do Apple Speech e parâmetros `keywords` de APIs cloud (Deepgram/Soniox) via `SttRequest.hotwords`.
2. **Dicas para Diarização (`SpeakerHint` -> `kage-core-diarization`):**
   - Os participantes não-recusados (`is_self == false`) são enviados como `Vec<SpeakerHint>`.
   - O Core utiliza essa lista de candidatos em três pontos:
     - **Desambiguação de `VoiceprintStore`:** ao comparar embeddings acústicos de clusters em `SystemAudio`, perfis salvos em `_system/voiceprints/` cujo `display_name` coincide com um `SpeakerHint` do convite recebem prioridade/bônus determinístico no desempate.
     - **Inferência Direta em Reuniões 1:1:** se o convite tem exatamente 1 participante remoto (`speaker_hints.iter().filter(|s| !s.is_self).count() == 1`) e o canal `SystemAudio` apresenta apenas 1 cluster vocal dominante, o Core pode atribuir o nome desse participante como rótulo sugerido (com flag de procedência `calendar_1on1_inferred`), facilitando também o aprendizado incremental do voiceprint após confirmação do usuário.
     - **Sugestão de Atribuição Pós-Chamada:** na UI de revisão da transcrição, os nomes vindos de `SpeakerHint` aparecem no topo do seletor para renomear `Speaker 1` / `Speaker 2`.

### 6.5 Auto-Stop Inteligente ao Encerrar o Áudio da Chamada

O encerramento automático nunca deve cortar uma reunião legítima em pausa breve ou durante apresentação longa do próprio usuário:

- **Pré-condições para armar o Auto-Stop:**
  1. Sessão marcada com `auto_stop_eligible == true` (iniciada pelo calendário ou explicitamente vinculada pelo usuário com opção ativa).
  2. Duração mínima de sessão atingida (`elapsed_ms >= 60_000`) **e** evidência prévia de chamada ativa (`system_speech_active` observada durante a sessão **ou** horário atual já ultrapassou `event.ends_at`).
- **Condição de Disparo (`GraceSilenceCountdown`):**
  - `sustained_system_silence_ms >= 180_000` (3 minutos configuráveis) **E** pelo menos uma das condições abaixo:
    - `mic_speech_active == false` nos últimos `60_000 ms` (ninguém remoto nem local falando), **OU**
    - O processo de chamada rastreado (`target_process_pids`) foi encerrado no SO (nesse caso o limiar de silêncio reduz-se para `30_000 ms`, confirmando que o usuário saiu da sala!).
- **Reset Imediato:** Qualquer detecção de `system_speech_active == true` ou fala ativa no microfone com o processo ainda aberto zera o contador de contagem regressiva instantaneamente.
- **Janela de Cancelamento Silencioso:** 15 segundos antes de enviar `CoreCommand::StopSession`, emitir evento de estado na Menu Bar / notificação discreta (*"Chamada silenciosa — parando em 15s [Manter gravando]"*).

---

## 7. Schema de Cache Local de Calendário em `_system/index.sqlite`

Para manter o princípio **Filesystem-First + SQLite Unificado** sem quebrar a independência do Core:
- `kage-core-storage` gerencia apenas suas próprias tabelas centrais (armazenando `calendar_event_id TEXT` de forma opaca, sem `FOREIGN KEY` para o módulo de calendário).
- `kage-mod-calendar` abre o mesmo arquivo `_system/index.sqlite` (definido por `WorkspacePaths::sqlite_path`) em modo `WAL` (`PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON;`) e executa suas próprias migrações versionadas (`calendar_schema_migrations`), isolando todas as tabelas sob o prefixo `calendar_*`.

```sql
-- Migração 0001 — kage-mod-calendar em <workspace>/_system/index.sqlite

CREATE TABLE IF NOT EXISTS calendar_schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at_utc TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS calendar_sources (
    source_id TEXT PRIMARY KEY,              -- ex: "src_google_work", "src_macos_eventkit"
    kind TEXT NOT NULL CHECK (kind IN (
        'MacOsEventKit', 'GoogleOAuth', 'OutlookGraph', 'ICloudCalDav', 'ICalFeed'
    )),
    display_name TEXT NOT NULL,
    account_hint TEXT,                       -- email mascarado/display ou caminho arquivo .ics
    config_json TEXT NOT NULL,               -- SEM segredos (nunca tokens/senhas!)
    auth_state TEXT NOT NULL CHECK (auth_state IN (
        'Ready', 'NeedsAuth', 'ReauthRequired', 'TenantBlocked', 'PermissionDenied'
    )),
    poll_interval_secs INTEGER NOT NULL DEFAULT 300,
    enabled INTEGER NOT NULL DEFAULT 1,
    last_synced_at_utc TEXT,
    last_error TEXT,
    created_at_utc TEXT NOT NULL,
    updated_at_utc TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS calendar_collections (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id TEXT NOT NULL REFERENCES calendar_sources(source_id) ON DELETE CASCADE,
    external_calendar_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    color_hex TEXT,
    is_primary INTEGER NOT NULL DEFAULT 0,
    is_selected INTEGER NOT NULL DEFAULT 1,
    automation_enabled INTEGER NOT NULL DEFAULT 1,
    sync_cursor TEXT,                        -- Google syncToken / Graph @odata.deltaLink / CalDAV sync-token
    ctag TEXT,                               -- CalDAV cs:getctag
    etag TEXT,                               -- iCal HTTP ETag
    content_sha256 TEXT,                     -- Hash do último .ics processado
    delta_window_start_utc TEXT,
    delta_window_end_utc TEXT,
    last_full_sync_at_utc TEXT,
    UNIQUE(source_id, external_calendar_id)
);

CREATE TABLE IF NOT EXISTS calendar_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    canonical_id TEXT NOT NULL UNIQUE,       -- id exposto em CalendarEvent.id
    primary_source_id TEXT NOT NULL REFERENCES calendar_sources(source_id) ON DELETE CASCADE,
    collection_id INTEGER NOT NULL REFERENCES calendar_collections(id) ON DELETE CASCADE,
    external_id TEXT NOT NULL,
    ical_uid TEXT,
    master_event_id TEXT,
    recurrence_id_utc INTEGER,               -- Unix epoch ms
    dedup_fingerprint TEXT NOT NULL,
    title TEXT NOT NULL,
    starts_at_utc INTEGER NOT NULL,          -- Unix epoch ms (índice rápido de janela)
    ends_at_utc INTEGER NOT NULL,            -- Unix epoch ms
    original_timezone TEXT,
    is_all_day INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL CHECK (status IN ('Confirmed', 'Tentative', 'Cancelled')),
    my_response_status TEXT NOT NULL CHECK (my_response_status IN (
        'Accepted', 'Tentative', 'Declined', 'NeedsAction', 'Unknown'
    )),
    organizer_name TEXT,
    organizer_email TEXT,
    meeting_url TEXT,
    meeting_platform TEXT,
    extracted_links_json TEXT NOT NULL DEFAULT '[]',
    location TEXT,
    notes_sanitized TEXT,
    etag TEXT,
    raw_rrule TEXT,
    updated_at_utc INTEGER,
    is_deleted INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_cal_events_window
    ON calendar_events(starts_at_utc, ends_at_utc)
    WHERE is_deleted = 0;

CREATE INDEX IF NOT EXISTS idx_cal_events_dedup
    ON calendar_events(dedup_fingerprint)
    WHERE is_deleted = 0;

CREATE INDEX IF NOT EXISTS idx_cal_events_uid
    ON calendar_events(ical_uid)
    WHERE ical_uid IS NOT NULL;

CREATE TABLE IF NOT EXISTS calendar_event_attendees (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    event_row_id INTEGER NOT NULL REFERENCES calendar_events(id) ON DELETE CASCADE,
    name TEXT,
    email TEXT,
    role TEXT NOT NULL CHECK (role IN ('Organizer', 'Required', 'Optional', 'Resource', 'Unknown')),
    response_status TEXT NOT NULL CHECK (response_status IN (
        'Accepted', 'Tentative', 'Declined', 'NeedsAction', 'Unknown'
    )),
    is_self INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_cal_attendees_event
    ON calendar_event_attendees(event_row_id);

CREATE TABLE IF NOT EXISTS calendar_event_sources_link (
    event_row_id INTEGER NOT NULL REFERENCES calendar_events(id) ON DELETE CASCADE,
    source_id TEXT NOT NULL REFERENCES calendar_sources(source_id) ON DELETE CASCADE,
    collection_id INTEGER NOT NULL REFERENCES calendar_collections(id) ON DELETE CASCADE,
    external_id TEXT NOT NULL,
    etag TEXT,
    last_seen_at_utc INTEGER NOT NULL,
    PRIMARY KEY (source_id, collection_id, external_id)
);

CREATE TABLE IF NOT EXISTS calendar_automation_state (
    dedup_fingerprint TEXT PRIMARY KEY,
    occurrence_key TEXT NOT NULL,
    state TEXT NOT NULL,
    linked_session_id TEXT,
    dismissed_until_utc INTEGER,
    updated_at_utc INTEGER NOT NULL
);
```

### Modelo Entidade-Relacionamento do Cache de Calendário

```mermaid
erDiagram
    CALENDAR_SOURCES ||--o{ CALENDAR_COLLECTIONS : "contem"
    CALENDAR_COLLECTIONS ||--o{ CALENDAR_EVENTS : "armazena"
    CALENDAR_EVENTS ||--o{ CALENDAR_EVENT_ATTENDEES : "possui"
    CALENDAR_EVENTS ||--o{ CALENDAR_EVENT_SOURCES_LINK : "consolida"
    CALENDAR_SOURCES ||--o{ CALENDAR_EVENT_SOURCES_LINK : "referencia"
    CALENDAR_EVENTS ||--o| CALENDAR_AUTOMATION_STATE : "controla_automacao"

    CALENDAR_SOURCES {
        text source_id PK
        text kind
        text auth_state
        integer poll_interval_secs
    }
    CALENDAR_COLLECTIONS {
        integer id PK
        text source_id FK
        text external_calendar_id
        text sync_cursor
        text ctag
        text etag
    }
    CALENDAR_EVENTS {
        integer id PK
        text canonical_id UK
        text dedup_fingerprint
        text ical_uid
        integer starts_at_utc
        integer ends_at_utc
        text meeting_url
    }
    CALENDAR_EVENT_ATTENDEES {
        integer id PK
        integer event_row_id FK
        text name
        text email
        text response_status
    }
    CALENDAR_EVENT_SOURCES_LINK {
        integer event_row_id FK
        text source_id FK
        integer collection_id FK
        text external_id
    }
    CALENDAR_AUTOMATION_STATE {
        text dedup_fingerprint PK
        text state
        text linked_session_id
    }
```

---

## 8. Dependências Planejadas para `kage-mod-calendar`

Adições propostas para [`crates/modules/kage-mod-calendar/Cargo.toml`](../../crates/modules/kage-mod-calendar/Cargo.toml) (sem impactar nenhum `Cargo.toml` de `crates/core/*`):

| Crate | Finalidade Específica | Observação de Segurança / Build |
| :--- | :--- | :--- |
| `kage-core-bus` | `CoreEvent`, `CoreCommand`, `SessionMetadata`, `SpeakerHint` | Única dependência interna do Core (além opcionalmente de `WorkspacePaths` ou path injetado). |
| `reqwest` (`rustls-tls`, `json`, `stream`) | Cliente HTTP para Google, Microsoft Graph, iCloud CalDAV e `.ics` remoto | Sem OpenSSL dinâmico para preservar portabilidade Windows/Linux. |
| `rrule` | Expansão determinística de `RRULE` / `RDATE` / `EXDATE` | Compatível com `chrono-tz` para preservar horários locais em DST. |
| `chrono-tz` | Base completa IANA Timezones | Combinada com tabela estática Windows TZID -> IANA (CLDR). |
| `icalendar` / `ical` | Parser RFC 5545 `VCALENDAR` / `VEVENT` | Usado em comum por `.ics`, iCloud CalDAV e Google/Graph quando aplicável. |
| `quick-xml` | Parser/builder XML leve e sem DOM pesado para WebDAV/CalDAV | Protegido contra entity expansion / XML bombs (desabilitar DTDs). |
| `keyring` | Cofre nativo macOS Keychain, Windows Credential Manager e Linux Secret Service | Respeita limite de blob do Windows Credential Manager. |
| `chacha20poly1305` + `argon2` + `zeroize` | `PortableEncryptedVault` (`secrets.enc`) + limpeza de segredos em RAM | Ativo em modo portátil ou Linux sem Secret Service. |
| `rusqlite` (`bundled`) | Acesso às tabelas `calendar_*` em `_system/index.sqlite` | Mesma versão bundled usada pelo storage para compatibilidade WAL. |
| `notify` + `notify-debouncer-mini` | Watcher de arquivos `.ics` locais | Debounce de 500 ms contra múltiplos eventos de escrita de editor. |
| `url` + `regex` + `sha2` + `base64` + `rand` | PKCE `S256`, normalização de links, desembrulhamento SafeLinks, SHA-256 de `.ics` | `rand::rngs::OsRng` CSPRNG obrigatório para `code_verifier` e `state`. |

---

## 9. Checklist de Testes, Riscos, Limitações e Gatilhos de Revisão

### 9.1 Checklist de Testes Obrigatórios

- [ ] **Auditoria de Fronteira Hexagonal:** `cargo test -p 'kage-core-*'` compila e passa 100% sem feature ou link de `kage-mod-calendar` nem `EventKit.framework` (`otool -L` / `nm` no binário `kage-core` não contém símbolos `EKEventStore`).
- [ ] **Expansão `RRULE` e DST:** série semanal às `09:00` em `America/New_York` e `Europe/London` cruza mudança de horário de verão mantendo `09:00` local; `EXDATE` suprime ocorrência; `RECURRENCE-ID` substitui horário/participantes; `STATUS:CANCELLED` na exceção oculta ocorrência.
- [ ] **Fusos Windows TZID -> IANA:** eventos `.ics` com `"E. South America Standard Time"`, `"Pacific Standard Time"` e `"GMT Standard Time"` convertem corretamente para UTC.
- [ ] **Extrator de URLs:** detecta Zoom, Meet, Teams, Webex, Slack Huddle e Whereby; desembrulha `safelinks.protection.outlook.com` e `google.com/url`; rejeita `javascript:`/`file:`; prioriza `conferenceData`/`onlineMeeting` sobre regex de descrição.
- [ ] **Deduplicação Cross-Source:** mesmo evento vindo de `MacOsEventKit` + `GoogleOAuth` + `ICalFeed` gera exatamente 1 entrada canônica com união de participantes, `meeting_url` preservada e remoção resiliente se apenas uma das fontes secundárias falhar.
- [ ] **Google OAuth + `syncToken` (Mock `wiremock`):** troca PKCE com validação de `state`; paginação com `pageToken`; `syncToken` incremental; recuperação limpa de HTTP `410 Gone` via Full Resync sem duplicar linhas no SQLite.
- [ ] **Microsoft Graph Delta Query (Mock `wiremock`):** `/me/calendarView/delta` com `@odata.nextLink`, `@odata.deltaLink`, tratamento de `@removed`, reset em `410 Gone` e detecção limpa de `AADSTS90094` (`TenantConsentRequired`).
- [ ] **iCloud CalDAV (Mock `wiremock`):** fluxo `PROPFIND` principal -> home-set -> coleções; skip com `ctag` igual; `REPORT calendar-query` + `sync-collection` + `calendar-multiget`; parada imediata de polling em `401`.
- [ ] **iCal Remoto e Local:** `webcal://` -> `https://`; `304 Not Modified`; skip por SHA-256; rejeição de payload acima de 20 MiB; watcher local atualiza cache após modificação de `.ics`.
- [ ] **Token Refresh Single-Flight & Vault:** 10 chamadas simultâneas sobre token expirado executam exatamente 1 requisição `/token` e persistem o `refresh_token` rotacionado atomicamente; round-trip do `PortableEncryptedVault` com `0600`.
- [ ] **Automação e `kage-core-bus` (`tokio::time::pause`):** transição completa de estados; ignora evento `All-Day` e `Declined`; `EnrichActiveSession` para gravação manual iniciada antes do horário; auto-stop **não** dispara durante monólogo ativo no microfone e dispara corretamente após 180s de silêncio pós-chamada.
- [ ] **macOS EventKit (Hardware/GUI):** solicitação TCC `requestFullAccessToEvents` em app `LSUIElement`; persistência da permissão após rebuild assinado com `KageKoe Local Dev` (ADR-0003); disparo reativo de `EKEventStoreChangedNotification`.

### 9.2 Matriz de Riscos e Mitigações

| Risco | Severidade | Probabilidade | Mitigação Concreta |
| :--- | :--- | :--- | :--- |
| **Bloqueio de Admin Consent no Microsoft 365 Corporativo (`AADSTS90094`)** | Alta | Alta | Nunca exigir Graph como único caminho: usar **EventKit** no macOS (via conta Exchange no app Calendário) ou feed `.ics` privado do Outlook Web; suportar *Tenant/Client ID* próprio na UI. |
| **Falha ou Reset Silencioso de TCC do EventKit no macOS** | Alta | Média | Usar certificado self-signed persistente `KageKoe Local Dev` (ADR-0003); checar `authorizationStatus(for: .event)` explicitamente e guiar o usuário com botão para Configurações do Sistema se `.denied`/`.writeOnly`. |
| **Prompt TCC ou Navegador OAuth Oculto em App `LSUIElement`** | Média | Alta | Acionar `requestFullAccessToEvents` e OAuth apenas mediante clique explícito na UI de configurações com janela ativa; fornecer instrução visual clara antes do diálogo do SO. |
| **Rotação Concorrente de `refresh_token` Invalidando Sessão OAuth** | Alta | Média | Lock `Single-Flight` por `source_id` antes de renovar e persistência atômica imediata do novo `SecretBundle` no cofre. |
| **Bloqueio de Conta Apple por Polling Excessivo ou Senha Inválida no CalDAV** | Alta | Média | Piso mínimo de intervalo (`>= 300s`), uso obrigatório de `ctag` para pular `REPORT`s ociosos e suspensão automática imediata no primeiro HTTP `401`. |
| **Falso Positivo de Auto-Start ou Corte Prematuro de Gravação (Auto-Stop)** | Alta | Média | Padrão seguro `DiscreteNotify`; no modo auto, exigir correlação com áudio/PID de chamada; auto-stop bloqueado enquanto `mic_speech_active == true` e protegido por contagem regressiva cancelável de 15s. |
| **Vazamento de PII / Senhas de Reunião (`pwd=`) em Logs ou Crash Dumps** | Média | Média | `SecretBundle` com `ZeroizeOnDrop`; sanitização de query strings (`pwd`, `passcode`, `token`) em `tracing` e redução de corpo de notas nos logs. |
| **Contenção `SQLITE_BUSY` em `_system/index.sqlite`** | Média | Baixa | `PRAGMA journal_mode = WAL`, `busy_timeout = 5000`, transações curtas exclusivas de escrita e pool dedicado de leitura/escrita assíncrono (`spawn_blocking`). |

### 9.3 Limitações Explícitas (v1)

- Operação estritamente **somente leitura**: o `kage-koe` não cria eventos, não envia respostas RSVP e não escreve anotações de volta no corpo do convite remoto.
- Contas corporativas antigas em **Exchange On-Premises (EWS)** sem Microsoft Graph só são suportadas indiretamente via **EventKit** (macOS) ou assinatura **`.ics`**.
- Autenticação interativa Google/Microsoft requer navegador local disponível para o fluxo loopback (`127.0.0.1`); ambientes Linux exclusivamente TTY sem browser devem importar feeds `.ics`, usar CalDAV ou copiar o `calendar_secrets.enc` no modo portátil.

### 9.4 Gatilhos de Revisão e Perguntas em Aberto

**Gatilhos para Revisão desta RFC:**
1. Consolidação da **RFC 07 (Master Consolidator)**: validar alinhamento exato dos novos variantes `CoreCommand` e `CoreEvent::AudioActivityHeartbeat` em `kage-core-bus` entre áudio, STT, diarização e calendário.
2. Qualquer decisão futura de **distribuição pública** (fora do uso pessoal): exigirá verificação de aplicativo OAuth junto ao Google (escopo sensível/restrito `calendar.readonly`), registro de publisher verificado no Microsoft Entra ID e notarização Apple.
3. Mudanças nas APIs de `EventKit` ou políticas TCC de futuras versões do macOS além do macOS 26.

**Decisões Pendentes de Aprovação antes da Implementação (Marco 3):**
- **Q1 (Idioma padrão vs `language_hint` por domínio/participante):** devemos inferir `SessionMetadata.language_hint` automaticamente a partir dos TLDs/configurações por calendário (ex.: calendário `"Trabalho US"` -> `en-US`, `"Pessoal"` -> `pt-BR`) ou manter apenas override manual por calendário selecionado?
- **Q2 (Client IDs padrão para OAuth pessoal):** o projeto distribuirá um `client_id` desktop de uso pessoal no código/build local ou exigirá configuração guiada de *BYO Client ID* no primeiro setup do usuário?
