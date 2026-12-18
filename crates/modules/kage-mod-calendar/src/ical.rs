//! Parser RFC 5545 e [`ICalFeedProvider`] para arquivos `.ics` **locais** (RFC 05 §4.5, parte local).
//!
//! O parser lexical é o do crate `icalendar` (`parser::read_calendar`); a semântica (fusos, dia inteiro,
//! recorrência, exceções, links, participantes) é feita aqui. `.ics` remoto, `webcal://` e o `notify`
//! (watcher) ficam para as próximas fatias: o provedor relê o arquivo a cada consulta.
//!
//! Leitura síncrona de arquivo pequeno (limite de 20 MiB) dentro de `list_events`: aceitável para `.ics`
//! local; um watcher com cache entra com o cache SQLite.

use std::collections::HashMap;
use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
use chrono_tz::Tz;
use icalendar::parser::{read_calendar, unfold, Component, Property};

use crate::dedup;
use crate::links::{LinkSources, MeetingLinkExtractor};
use crate::recurrence::{
    EventTime, ExceptionKind, RecurrenceExpander, SeriesException, SeriesInput,
    DEFAULT_MAX_OCCURRENCES,
};
use crate::timezone::resolve_tzid;
use crate::{
    Attendee, AttendeeRole, CalendarDescriptor, CalendarError, CalendarEvent, CalendarProvider,
    CalendarSourceKind, EventStatus, ProviderCapabilities, ResponseStatus,
};

/// Limite de tamanho do arquivo (RFC 05 §4.5): protege contra `.ics` gigante ou malicioso.
pub const MAX_ICS_BYTES: usize = 20 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct IcsOptions {
    /// Fuso do usuário: vale para horários flutuantes e eventos de dia inteiro.
    pub default_timezone: Tz,
    /// E-mails do próprio usuário, para marcar `is_self` e derivar `my_response_status`.
    pub self_emails: Vec<String>,
    pub max_bytes: usize,
    pub max_occurrences: u16,
}

impl Default for IcsOptions {
    fn default() -> Self {
        Self {
            default_timezone: Tz::UTC,
            self_emails: Vec::new(),
            max_bytes: MAX_ICS_BYTES,
            max_occurrences: DEFAULT_MAX_OCCURRENCES,
        }
    }
}

/// Um `VEVENT` já lido (ainda sem expansão de recorrência).
#[derive(Debug, Clone)]
pub(crate) struct VEvent {
    uid: String,
    recurrence_id: Option<EventTime>,
    summary: String,
    dtstart: Option<EventTime>,
    dtend: Option<EventTime>,
    duration: Option<Duration>,
    status: EventStatus,
    organizer: Option<Attendee>,
    attendees: Vec<Attendee>,
    location: Option<String>,
    description: Option<String>,
    alt_description: Option<String>,
    structured_links: Vec<String>,
    url: Option<String>,
    rrule_lines: Vec<String>,
    rdates: Vec<EventTime>,
    exdates: Vec<EventTime>,
    updated_at: Option<DateTime<Utc>>,
}

/// Resultado da leitura de um `.ics`.
#[derive(Debug, Clone)]
pub struct IcsDocument {
    /// `X-WR-CALNAME`, se houver.
    pub calendar_name: Option<String>,
    /// Avisos não fatais (TZID desconhecido, `DTEND` anterior ao início, série truncada…).
    pub warnings: Vec<String>,
    pub(crate) events: Vec<VEvent>,
}

impl IcsDocument {
    pub fn event_count(&self) -> usize {
        self.events.len()
    }
}

// ---------------------------------------------------------------------------------------------
// Leitura
// ---------------------------------------------------------------------------------------------

/// Interpreta o texto de um `.ics`. Falha só se o arquivo não for iCalendar válido; problemas em um
/// `VEVENT` isolado viram avisos e o evento é ignorado.
pub fn parse_ics(text: &str, options: &IcsOptions) -> Result<IcsDocument, CalendarError> {
    if text.len() > options.max_bytes {
        return Err(CalendarError::Parse(format!(
            "arquivo .ics acima do limite de {} bytes",
            options.max_bytes
        )));
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let unfolded = unfold(text);
    let calendar = read_calendar(&unfolded).map_err(CalendarError::Parse)?;

    let mut warnings = Vec::new();
    let calendar_name = calendar
        .properties
        .iter()
        .find(|p| name_is(p, "X-WR-CALNAME"))
        .map(|p| unescape_text(p.val.as_str()));

    let mut events = Vec::new();
    for component in &calendar.components {
        if component.name.as_str().eq_ignore_ascii_case("VEVENT") {
            if let Some(event) = parse_vevent(component, options, &mut warnings) {
                events.push(event);
            }
        }
    }
    Ok(IcsDocument {
        calendar_name,
        warnings,
        events,
    })
}

fn name_is(property: &Property<'_>, name: &str) -> bool {
    property.name.as_str().eq_ignore_ascii_case(name)
}

fn param<'a>(property: &'a Property<'_>, key: &str) -> Option<&'a str> {
    property
        .params
        .iter()
        .find(|p| p.key.as_str().eq_ignore_ascii_case(key))
        .and_then(|p| p.val.as_ref())
        .map(|v| v.as_str().trim_matches('"'))
}

fn unescape_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn parse_vevent(
    component: &Component<'_>,
    options: &IcsOptions,
    warnings: &mut Vec<String>,
) -> Option<VEvent> {
    let get = |name: &str| component.properties.iter().find(|p| name_is(p, name));
    let all = |name: &'static str| {
        component
            .properties
            .iter()
            .filter(move |p| name_is(p, name))
    };

    let uid = get("UID")
        .map(|p| p.val.as_str().trim().to_owned())
        .unwrap_or_default();
    let summary = get("SUMMARY")
        .map(|p| unescape_text(p.val.as_str()))
        .unwrap_or_default();

    let dtstart = get("DTSTART").and_then(|p| parse_time(p, p.val.as_str(), warnings));
    let Some(dtstart_value) = dtstart else {
        warnings.push(format!(
            "VEVENT '{summary}' ({uid}) sem DTSTART válido: ignorado"
        ));
        return None;
    };
    let dtend = get("DTEND")
        .or_else(|| get("DUE"))
        .and_then(|p| parse_time(p, p.val.as_str(), warnings));
    let duration = get("DURATION").and_then(|p| parse_duration(p.val.as_str()));

    let status = match get("STATUS")
        .map(|p| p.val.as_str().trim().to_ascii_uppercase())
        .as_deref()
    {
        Some("CANCELLED") => EventStatus::Cancelled,
        Some("TENTATIVE") => EventStatus::Tentative,
        _ => EventStatus::Confirmed,
    };

    let is_self = |email: &Option<String>| {
        email.as_deref().is_some_and(|e| {
            options
                .self_emails
                .iter()
                .any(|me| me.trim().eq_ignore_ascii_case(e.trim()))
        })
    };
    let organizer = get("ORGANIZER").map(|p| {
        let mut a = parse_attendee(p);
        a.role = AttendeeRole::Organizer;
        a.is_self = is_self(&a.email);
        a
    });
    let attendees: Vec<Attendee> = all("ATTENDEE")
        .map(|p| {
            let mut a = parse_attendee(p);
            a.is_self = is_self(&a.email);
            a
        })
        .collect();

    let mut structured_links: Vec<String> = [
        "CONFERENCE",
        "X-GOOGLE-CONFERENCE",
        "X-MICROSOFT-SKYPETEAMSMEETINGURL",
    ]
    .into_iter()
    .flat_map(|name| all(name).map(|p| p.val.as_str().trim().to_owned()))
    .collect();
    structured_links.retain(|l| !l.is_empty());

    let mut rdates = Vec::new();
    for p in all("RDATE") {
        for part in p.val.as_str().split(',') {
            let start = part.split('/').next().unwrap_or(part);
            if let Some(t) = parse_time(p, start, warnings) {
                rdates.push(t);
            }
        }
    }
    let mut exdates = Vec::new();
    for p in all("EXDATE") {
        for part in p.val.as_str().split(',') {
            if let Some(t) = parse_time(p, part, warnings) {
                exdates.push(t);
            }
        }
    }

    let updated_at =
        get("LAST-MODIFIED")
            .or_else(|| get("DTSTAMP"))
            .and_then(|p| match parse_time(p, p.val.as_str(), &mut Vec::new()) {
                Some(EventTime::Utc(dt)) => Some(dt),
                _ => None,
            });

    Some(VEvent {
        uid,
        recurrence_id: get("RECURRENCE-ID").and_then(|p| parse_time(p, p.val.as_str(), warnings)),
        summary,
        dtstart: Some(dtstart_value),
        dtend,
        duration,
        status,
        organizer,
        attendees,
        location: get("LOCATION")
            .map(|p| unescape_text(p.val.as_str()))
            .filter(|s| !s.is_empty()),
        description: get("DESCRIPTION")
            .map(|p| unescape_text(p.val.as_str()))
            .filter(|s| !s.is_empty()),
        alt_description: get("X-ALT-DESC")
            .map(|p| unescape_text(p.val.as_str()))
            .filter(|s| !s.is_empty()),
        structured_links,
        url: get("URL")
            .map(|p| p.val.as_str().trim().to_owned())
            .filter(|s| !s.is_empty()),
        rrule_lines: all("RRULE")
            .map(|p| p.val.as_str().trim().to_owned())
            .collect(),
        rdates,
        exdates,
        updated_at,
    })
}

/// Interpreta um valor de data/hora segundo os parâmetros da propriedade (`VALUE`, `TZID`) e o sufixo `Z`.
fn parse_time(
    property: &Property<'_>,
    value: &str,
    warnings: &mut Vec<String>,
) -> Option<EventTime> {
    let value = value.trim();
    let is_date = param(property, "VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE"))
        || value.len() == 8;
    if is_date {
        return match NaiveDate::parse_from_str(value, "%Y%m%d") {
            Ok(d) => Some(EventTime::Date(d)),
            Err(_) => {
                warnings.push(format!(
                    "data inválida em {}: '{value}'",
                    property.name.as_str()
                ));
                None
            }
        };
    }
    if let Some(stripped) = value.strip_suffix(['Z', 'z']) {
        return match NaiveDateTime::parse_from_str(stripped, "%Y%m%dT%H%M%S") {
            Ok(n) => Some(EventTime::Utc(DateTime::from_naive_utc_and_offset(n, Utc))),
            Err(_) => {
                warnings.push(format!(
                    "data/hora inválida em {}: '{value}'",
                    property.name.as_str()
                ));
                None
            }
        };
    }
    let naive = match NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S") {
        Ok(n) => n,
        Err(_) => {
            warnings.push(format!(
                "data/hora inválida em {}: '{value}'",
                property.name.as_str()
            ));
            return None;
        }
    };
    match param(property, "TZID") {
        Some(tzid) => match resolve_tzid(tzid) {
            Ok(tz) => Some(EventTime::Zoned(tz, naive)),
            Err(_) => {
                // RFC 05 §3.3, item 4: sem como resolver, cai para UTC com aviso.
                warnings.push(format!("TZID desconhecido '{tzid}': usando UTC"));
                Some(EventTime::Zoned(Tz::UTC, naive))
            }
        },
        None => Some(EventTime::Floating(naive)),
    }
}

/// `DURATION` do iCalendar (`P1W`, `P1DT2H30M`, `PT45M`, com sinal opcional).
fn parse_duration(raw: &str) -> Option<Duration> {
    let raw = raw.trim();
    let (negative, rest) = match raw.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, raw.strip_prefix('+').unwrap_or(raw)),
    };
    let rest = rest.strip_prefix('P')?;
    let mut total = Duration::zero();
    let mut number = String::new();
    let mut in_time = false;
    for c in rest.chars() {
        match c {
            'T' => in_time = true,
            '0'..='9' => number.push(c),
            unit => {
                let n: i64 = number.parse().ok()?;
                number.clear();
                total += match (unit, in_time) {
                    ('W', false) => Duration::weeks(n),
                    ('D', false) => Duration::days(n),
                    ('H', true) => Duration::hours(n),
                    ('M', true) => Duration::minutes(n),
                    ('S', true) => Duration::seconds(n),
                    _ => return None,
                };
            }
        }
    }
    if !number.is_empty() {
        return None;
    }
    Some(if negative { -total } else { total })
}

fn parse_attendee(property: &Property<'_>) -> Attendee {
    let value = property.val.as_str().trim();
    let email = match value.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("mailto:") => &value[7..],
        _ => value,
    };
    let email = (!email.is_empty() && email.contains('@')).then(|| email.to_owned());
    let role = match param(property, "ROLE")
        .map(str::to_ascii_uppercase)
        .as_deref()
    {
        Some("CHAIR") => AttendeeRole::Organizer,
        Some("REQ-PARTICIPANT") => AttendeeRole::Required,
        Some("OPT-PARTICIPANT") => AttendeeRole::Optional,
        Some("NON-PARTICIPANT") => AttendeeRole::Resource,
        _ if param(property, "CUTYPE").is_some_and(|c| c.eq_ignore_ascii_case("RESOURCE")) => {
            AttendeeRole::Resource
        }
        _ => AttendeeRole::Unknown,
    };
    let response_status = match param(property, "PARTSTAT")
        .map(str::to_ascii_uppercase)
        .as_deref()
    {
        Some("ACCEPTED") => ResponseStatus::Accepted,
        Some("TENTATIVE") => ResponseStatus::Tentative,
        Some("DECLINED") => ResponseStatus::Declined,
        Some("NEEDS-ACTION") => ResponseStatus::NeedsAction,
        _ => ResponseStatus::Unknown,
    };
    Attendee {
        name: param(property, "CN")
            .map(str::to_owned)
            .filter(|n| !n.is_empty()),
        email,
        role,
        response_status,
        is_self: false,
    }
}

// ---------------------------------------------------------------------------------------------
// Eventos normalizados dentro de uma janela
// ---------------------------------------------------------------------------------------------

struct SourceContext<'a> {
    source_id: &'a str,
    calendar_id: &'a str,
    calendar_name: &'a str,
}

/// Duração do evento (`DTEND - DTSTART`), com as regras da RFC 05 §3.2 item 4 e da RFC 5545.
fn event_duration(event: &VEvent, tz: Tz, warnings: &mut Vec<String>) -> Duration {
    let Some(start) = event.dtstart.as_ref() else {
        return Duration::zero();
    };
    let start_utc = start.to_utc(tz);
    if let Some(end) = &event.dtend {
        let diff = end.to_utc(tz) - start_utc;
        if diff < Duration::zero() {
            warnings.push(format!(
                "evento '{}' ({}) com DTEND anterior ao DTSTART: duração zerada",
                event.summary, event.uid
            ));
            return Duration::zero();
        }
        return diff;
    }
    if let Some(d) = event.duration {
        return d.max(Duration::zero());
    }
    // Sem DTEND/DURATION: dia inteiro dura 1 dia; os demais viram marcador (fim = início).
    if start.is_date() {
        Duration::days(1)
    } else {
        Duration::zero()
    }
}

fn build_event(
    ctx: &SourceContext<'_>,
    from_vevent: &VEvent,
    master: &VEvent,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    instance_anchor: Option<DateTime<Utc>>,
) -> CalendarEvent {
    let external_id = match instance_anchor {
        Some(anchor) => format!("{}#{}", master.uid, anchor.format("%Y%m%dT%H%M%SZ")),
        None => master.uid.clone(),
    };
    let notes = from_vevent
        .description
        .clone()
        .or_else(|| from_vevent.alt_description.clone());

    let mut structured = from_vevent.structured_links.clone();
    if let Some(url) = &from_vevent.url {
        // `URL` é genérico (página do evento): só vale como link de reunião se for de plataforma conhecida.
        if MeetingLinkExtractor::identify(url, 100).is_some() {
            structured.push(url.clone());
        }
    }
    let mut note_texts = Vec::new();
    note_texts.extend(from_vevent.description.clone());
    note_texts.extend(from_vevent.alt_description.clone());
    let links = MeetingLinkExtractor::extract(&LinkSources {
        structured,
        location: from_vevent.location.clone(),
        notes: note_texts,
    });

    let organizer = from_vevent.organizer.clone();
    let my_response_status = from_vevent
        .attendees
        .iter()
        .find(|a| a.is_self)
        .map_or(ResponseStatus::Unknown, |a| a.response_status);
    let original_timezone = match &from_vevent.dtstart {
        Some(EventTime::Zoned(tz, _)) => Some(tz.name().to_owned()),
        Some(EventTime::Utc(_)) => Some("UTC".to_owned()),
        _ => None,
    };

    let mut event = CalendarEvent {
        id: format!("{}:{}", ctx.source_id, external_id),
        source: CalendarSourceKind::ICalFeed,
        source_id: ctx.source_id.to_owned(),
        calendar_id: ctx.calendar_id.to_owned(),
        calendar_name: ctx.calendar_name.to_owned(),
        external_id,
        ical_uid: (!master.uid.is_empty()).then(|| master.uid.clone()),
        master_event_id: instance_anchor.map(|_| master.uid.clone()),
        recurrence_id: instance_anchor,
        title: from_vevent.summary.clone(),
        starts_at: start,
        ends_at: end,
        original_timezone,
        is_all_day: from_vevent.dtstart.as_ref().is_some_and(EventTime::is_date),
        status: from_vevent.status,
        my_response_status,
        organizer,
        attendees: from_vevent.attendees.clone(),
        meeting_url: links.first().map(|l| l.url.clone()),
        meeting_platform: links.first().map(|l| l.platform),
        extracted_links: links,
        location: from_vevent.location.clone(),
        notes,
        etag: None,
        updated_at: from_vevent.updated_at,
        dedup_fingerprint: String::new(),
    };
    event.dedup_fingerprint = dedup::fingerprint(&event);
    event
}

/// Expande o documento na janela `[from, to)`. Devolve os eventos ordenados por início e os avisos.
fn events_in_window(
    doc: &IcsDocument,
    ctx: &SourceContext<'_>,
    options: &IcsOptions,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> (Vec<CalendarEvent>, Vec<String>) {
    let tz = options.default_timezone;
    let expander = RecurrenceExpander::new(tz).with_max_occurrences(options.max_occurrences);
    let mut warnings = doc.warnings.clone();
    let mut out = Vec::new();

    // Exceções (`RECURRENCE-ID`) agrupadas pelo UID da série.
    let mut exceptions_by_uid: HashMap<&str, Vec<&VEvent>> = HashMap::new();
    let mut masters: Vec<&VEvent> = Vec::new();
    for event in &doc.events {
        if event.recurrence_id.is_some() && !event.uid.is_empty() {
            exceptions_by_uid
                .entry(event.uid.as_str())
                .or_default()
                .push(event);
        } else {
            masters.push(event);
        }
    }
    // Exceção órfã (sem mestre no arquivo) é tratada como evento avulso.
    for (uid, list) in &exceptions_by_uid {
        if !masters.iter().any(|m| m.uid == *uid) {
            masters.extend(list.iter().copied());
        }
    }

    for master in masters {
        if master.status == EventStatus::Cancelled {
            continue;
        }
        let Some(dtstart) = master.dtstart.clone() else {
            continue;
        };
        let exceptions: Vec<&VEvent> = if master.recurrence_id.is_some() {
            Vec::new()
        } else {
            exceptions_by_uid
                .get(master.uid.as_str())
                .cloned()
                .unwrap_or_default()
        };
        // Cada `SeriesException` anda junto do seu `VEvent`: o índice da exceção identifica a fonte dos campos.
        let mut series_exceptions: Vec<SeriesException> = Vec::new();
        let mut exception_events: Vec<&VEvent> = Vec::new();
        for e in exceptions {
            let (Some(recurrence_id), Some(e_start)) =
                (e.recurrence_id.as_ref(), e.dtstart.as_ref())
            else {
                continue;
            };
            let kind = if e.status == EventStatus::Cancelled {
                ExceptionKind::Cancelled
            } else {
                let start = e_start.to_utc(tz);
                ExceptionKind::Replaced {
                    start,
                    end: start + event_duration(e, tz, &mut warnings),
                }
            };
            series_exceptions.push(SeriesException {
                recurrence_id: recurrence_id.to_utc(tz),
                kind,
            });
            exception_events.push(e);
        }

        let series = SeriesInput {
            dtstart,
            duration: event_duration(master, tz, &mut warnings),
            rrule_lines: master.rrule_lines.clone(),
            rdates: master.rdates.clone(),
            exdates: master.exdates.clone(),
        };
        let recurring = !series.rrule_lines.is_empty()
            || !series.rdates.is_empty()
            || !series_exceptions.is_empty();

        let expansion = match expander.expand(&series, &series_exceptions, from, to) {
            Ok(exp) => exp,
            Err(err) => {
                warnings.push(format!(
                    "série '{}' ({}) com recorrência inválida ({err}): só a primeira ocorrência é usada",
                    master.summary, master.uid
                ));
                let mut single = series.clone();
                single.rrule_lines.clear();
                match expander.expand(&single, &series_exceptions, from, to) {
                    Ok(exp) => exp,
                    Err(err) => {
                        warnings.push(format!("série '{}' ignorada: {err}", master.uid));
                        continue;
                    }
                }
            }
        };
        if expansion.truncated {
            warnings.push(format!(
                "série '{}' ({}) truncada em {} ocorrências na janela",
                master.summary, master.uid, options.max_occurrences
            ));
        }

        for occurrence in expansion.occurrences {
            let source_vevent = occurrence
                .exception
                .and_then(|idx| exception_events.get(idx).copied())
                .unwrap_or(master);
            let anchor = recurring.then_some(occurrence.anchor);
            out.push(build_event(
                ctx,
                source_vevent,
                master,
                occurrence.start,
                occurrence.end,
                anchor,
            ));
        }
    }

    out.sort_by(|a, b| (a.starts_at, &a.id).cmp(&(b.starts_at, &b.id)));
    (out, warnings)
}

// ---------------------------------------------------------------------------------------------
// Provedor
// ---------------------------------------------------------------------------------------------

enum Origin {
    File(PathBuf),
    Inline(String),
}

/// Provedor de calendário a partir de um `.ics` local (somente leitura).
pub struct ICalFeedProvider {
    source_id: String,
    origin: Origin,
    options: IcsOptions,
}

impl ICalFeedProvider {
    pub fn from_file(
        source_id: impl Into<String>,
        path: impl Into<PathBuf>,
        options: IcsOptions,
    ) -> Self {
        Self {
            source_id: source_id.into(),
            origin: Origin::File(path.into()),
            options,
        }
    }

    /// Conteúdo já em memória (útil para testes e para feeds baixados por outra camada).
    pub fn from_ics_text(
        source_id: impl Into<String>,
        ics: impl Into<String>,
        options: IcsOptions,
    ) -> Self {
        Self {
            source_id: source_id.into(),
            origin: Origin::Inline(ics.into()),
            options,
        }
    }

    fn read_text(&self) -> Result<String, CalendarError> {
        match &self.origin {
            Origin::Inline(text) => Ok(text.clone()),
            Origin::File(path) => {
                let meta = std::fs::metadata(path).map_err(|e| {
                    CalendarError::Sync(format!("não foi possível ler {}: {e}", path.display()))
                })?;
                if meta.len() > self.options.max_bytes as u64 {
                    return Err(CalendarError::Parse(format!(
                        "{} acima do limite de {} bytes",
                        path.display(),
                        self.options.max_bytes
                    )));
                }
                let bytes = std::fs::read(path).map_err(|e| {
                    CalendarError::Sync(format!("não foi possível ler {}: {e}", path.display()))
                })?;
                String::from_utf8(bytes)
                    .map_err(|_| CalendarError::Parse(format!("{} não é UTF-8", path.display())))
            }
        }
    }

    pub fn read_document(&self) -> Result<IcsDocument, CalendarError> {
        parse_ics(&self.read_text()?, &self.options)
    }

    fn calendar_id(&self) -> String {
        match &self.origin {
            Origin::File(path) => path.file_stem().map_or_else(
                || "default".to_owned(),
                |s| s.to_string_lossy().into_owned(),
            ),
            Origin::Inline(_) => "default".to_owned(),
        }
    }

    /// Como [`CalendarProvider::list_events`], mas devolve também os avisos não fatais.
    pub fn events_with_warnings(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<(Vec<CalendarEvent>, Vec<String>), CalendarError> {
        let doc = self.read_document()?;
        let calendar_id = self.calendar_id();
        let calendar_name = doc
            .calendar_name
            .clone()
            .unwrap_or_else(|| calendar_id.clone());
        let ctx = SourceContext {
            source_id: &self.source_id,
            calendar_id: &calendar_id,
            calendar_name: &calendar_name,
        };
        Ok(events_in_window(&doc, &ctx, &self.options, from, to))
    }
}

#[async_trait]
impl CalendarProvider for ICalFeedProvider {
    fn source_id(&self) -> &str {
        &self.source_id
    }

    fn kind(&self) -> CalendarSourceKind {
        CalendarSourceKind::ICalFeed
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            supports_incremental_cursor: false,
            supports_push_notifications: false,
            expands_recurrences_server_side: false,
            requires_oauth: false,
        }
    }

    async fn list_calendars(&self) -> Result<Vec<CalendarDescriptor>, CalendarError> {
        let doc = self.read_document()?;
        let calendar_id = self.calendar_id();
        Ok(vec![CalendarDescriptor {
            source_id: self.source_id.clone(),
            name: doc.calendar_name.unwrap_or_else(|| calendar_id.clone()),
            calendar_id,
            account_label: None,
            color_hex: None,
            is_primary: false,
            is_selected: true,
        }])
    }

    async fn list_events(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<CalendarEvent>, CalendarError> {
        self.events_with_warnings(from, to)
            .map(|(events, _)| events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duracoes_do_icalendar() {
        assert_eq!(parse_duration("PT1H30M"), Some(Duration::minutes(90)));
        assert_eq!(parse_duration("P1D"), Some(Duration::days(1)));
        assert_eq!(parse_duration("P1W"), Some(Duration::weeks(1)));
        assert_eq!(parse_duration("-PT15M"), Some(-Duration::minutes(15)));
        assert_eq!(parse_duration("1H"), None);
        assert_eq!(parse_duration("PT5"), None);
    }

    #[test]
    fn desescapa_texto() {
        assert_eq!(unescape_text(r"a\, b\; c\nd\\e"), "a, b; c\nd\\e");
    }

    #[test]
    fn ics_acima_do_limite_e_rejeitado() {
        let options = IcsOptions {
            max_bytes: 10,
            ..IcsOptions::default()
        };
        assert!(matches!(
            parse_ics("BEGIN:VCALENDAR\nEND:VCALENDAR\n", &options),
            Err(CalendarError::Parse(_))
        ));
    }

    #[test]
    fn ics_invalido_devolve_erro_de_parse() {
        assert!(parse_ics("isso não é iCalendar", &IcsOptions::default()).is_err());
    }
}
