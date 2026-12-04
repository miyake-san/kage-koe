//! Integração unificada de calendários: macOS EventKit, Google Calendar, Outlook Graph, iCloud CalDAV e iCal (.ics).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CalendarError {
    #[error("autenticação/permissão de calendário necessária: {0}")]
    Auth(String),
    #[error("falha na sincronização do calendário: {0}")]
    Sync(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CalendarSourceKind {
    MacOsEventKit,
    GoogleOAuth,
    OutlookGraph,
    ICloudCalDav,
    ICalFeed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub id: String,
    pub source: CalendarSourceKind,
    pub title: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub attendees: Vec<String>,
    pub meeting_url: Option<String>,
    pub notes: Option<String>,
}

#[async_trait]
pub trait CalendarProvider: Send + Sync {
    fn kind(&self) -> CalendarSourceKind;
    async fn list_events(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<CalendarEvent>, CalendarError>;
}
