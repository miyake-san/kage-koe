//! Integração unificada de calendários: macOS EventKit, Google Calendar, Outlook Graph, iCloud CalDAV e iCal (.ics).
//!
//! Esta fatia (T09, Marco 3 fatia 1) entrega a **lógica pura e sem rede** do módulo (RFC 05 §3):
//!
//! - [`recurrence`]: `RecurrenceExpander` (`RRULE`, `RDATE`, `EXDATE`, `RECURRENCE-ID`) ancorado em fuso IANA;
//! - [`timezone`]: normalização de `TZID` (IANA + mapa Windows → IANA) e resolução de horário na transição de DST;
//! - [`links`]: `MeetingLinkExtractor` (Meet, Zoom, Teams, Webex, Slack Huddle, Whereby, Around);
//! - [`dedup`]: deduplicação entre fontes pelas 3 chaves da §3.5 e merge não destrutivo;
//! - [`ical`]: parser RFC 5545 e [`ICalFeedProvider`] para `.ics` **local**.
//!
//! Fora de escopo (próximas fatias): OAuth (Google/Outlook), CalDAV, `.ics` remoto, EventKit, cache SQLite
//! e `MeetingAutomationEngine`. O módulo é somente leitura e nunca é dependência do Core (AGENTS.md §2).

pub mod dedup;
pub mod ical;
pub mod links;
pub mod recurrence;
pub mod timezone;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use dedup::{deduplicate, DedupKeys, MergedEvent, SourceRef};
pub use ical::{ICalFeedProvider, IcsDocument, IcsOptions};
pub use links::{canonical_meeting_key, LinkSources, MeetingLinkExtractor};
pub use recurrence::{
    EventTime, Expansion, Occurrence, RecurrenceExpander, SeriesException, SeriesInput,
};
pub use timezone::{local_to_utc, resolve_tzid, windows_zone_to_iana};

/// Erros do módulo de calendário (subconjunto da RFC 05 §3.1 usado até aqui).
#[derive(Debug, Error)]
pub enum CalendarError {
    #[error("autenticação/permissão de calendário necessária: {0}")]
    Auth(String),
    #[error("falha na sincronização do calendário: {0}")]
    Sync(String),
    #[error("erro ao interpretar payload iCalendar: {0}")]
    Parse(String),
    #[error("fuso horário inválido ou não mapeado: {0}")]
    Timezone(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CalendarSourceKind {
    MacOsEventKit,
    GoogleOAuth,
    OutlookGraph,
    ICloudCalDav,
    ICalFeed,
}

impl CalendarSourceKind {
    /// Precedência na escolha do registro canônico (RFC 05 §3.5): menor número vence.
    pub fn merge_rank(self) -> u8 {
        match self {
            Self::GoogleOAuth => 0,
            Self::OutlookGraph => 1,
            Self::ICloudCalDav => 2,
            Self::MacOsEventKit => 3,
            Self::ICalFeed => 4,
        }
    }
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

impl ResponseStatus {
    /// Quão específica é a resposta (usado no merge: `Accepted` vence `Unknown`).
    pub(crate) fn specificity(self) -> u8 {
        match self {
            Self::Accepted | Self::Tentative | Self::Declined => 3,
            Self::NeedsAction => 2,
            Self::Unknown => 1,
        }
    }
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
    /// 100 = campo estruturado; 85 = `location`; 75 = corpo (`notes`/`description`) (RFC 05 §3.4).
    pub confidence: u8,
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

#[async_trait]
pub trait CalendarProvider: Send + Sync {
    fn source_id(&self) -> &str;
    fn kind(&self) -> CalendarSourceKind;
    fn capabilities(&self) -> ProviderCapabilities;

    async fn list_calendars(&self) -> Result<Vec<CalendarDescriptor>, CalendarError>;

    /// Consulta direta normalizada sobre uma janela específica (compatível com o stub inicial).
    async fn list_events(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<CalendarEvent>, CalendarError>;
}
