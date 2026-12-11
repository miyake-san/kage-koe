//! Deduplicação entre fontes e política de merge (RFC 05 §3.5).
//!
//! O mesmo evento pode chegar do EventKit, do Google e de um `.ics`. Cada evento ganha até 3 chaves
//! (SHA-256 hexadecimal):
//!
//! 1. **forte** — `ical_uid` normalizado + minuto da instância (`recurrence_id` ou início);
//! 2. **conferência** — chave canônica da URL da reunião + início arredondado a 5 minutos;
//! 3. **heurística** — título normalizado + início + fim + e-mail do organizador, **só** quando não há
//!    `ical_uid` nem `meeting_url`.
//!
//! Dois eventos são o mesmo se compartilham **qualquer** chave (fecho transitivo). O registro canônico é o
//! da fonte de maior precedência; o merge é não destrutivo (união de participantes, preenchimento de campos
//! vazios) e guarda as referências de origem em [`MergedEvent::sources`].

use chrono::{DateTime, SecondsFormat, Utc};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

use crate::links::canonical_meeting_key;
use crate::{Attendee, AttendeeRole, CalendarEvent, CalendarSourceKind, MeetingLink};

/// As chaves de deduplicação de um evento. Chaves ausentes não participam da comparação.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DedupKeys {
    pub uid: Option<String>,
    pub conference: Option<String>,
    pub heuristic: Option<String>,
}

impl DedupKeys {
    pub fn of(event: &CalendarEvent) -> Self {
        let uid = event
            .ical_uid
            .as_deref()
            .map(normalize_uid)
            .filter(|u| !u.is_empty())
            .map(|uid| {
                let instance = event.recurrence_id.unwrap_or(event.starts_at);
                sha256_hex(&format!("uid:{uid}:{}", floor_to(instance, 60)))
            });
        let conference = event
            .meeting_url
            .as_deref()
            .filter(|u| !u.trim().is_empty())
            .map(|url| {
                sha256_hex(&format!(
                    "url:{}:{}",
                    canonical_meeting_key(url),
                    floor_to(event.starts_at, 300)
                ))
            });
        let heuristic = if uid.is_none() && conference.is_none() {
            let organizer = event
                .organizer
                .as_ref()
                .and_then(|o| o.email.as_deref())
                .map(|e| e.trim().to_lowercase())
                .unwrap_or_default();
            Some(sha256_hex(&format!(
                "heur:{}:{}:{}:{}",
                normalize_title(&event.title),
                floor_to(event.starts_at, 60),
                floor_to(event.ends_at, 60),
                organizer
            )))
        } else {
            None
        };
        Self {
            uid,
            conference,
            heuristic,
        }
    }

    /// A chave mais forte disponível (`uid` > conferência > heurística); vira `dedup_fingerprint`.
    pub fn strongest(&self) -> Option<&str> {
        self.uid
            .as_deref()
            .or(self.conference.as_deref())
            .or(self.heuristic.as_deref())
    }

    fn all(&self) -> impl Iterator<Item = &str> {
        [&self.uid, &self.conference, &self.heuristic]
            .into_iter()
            .filter_map(|k| k.as_deref())
    }
}

/// `trim` + minúsculas, preservando o domínio completo (`@google.com`).
pub fn normalize_uid(uid: &str) -> String {
    uid.trim().to_ascii_lowercase()
}

/// Minúsculas, sem espaços nas pontas e com espaços internos colapsados.
pub fn normalize_title(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Fingerprint (chave mais forte) de um evento. Eventos sem nenhuma chave não existem: a heurística
/// sempre cobre o caso sem `ical_uid` nem `meeting_url`.
pub fn fingerprint(event: &CalendarEvent) -> String {
    DedupKeys::of(event)
        .strongest()
        .map(str::to_owned)
        .unwrap_or_default()
}

fn floor_to(instant: DateTime<Utc>, bucket_secs: i64) -> String {
    let secs = instant.timestamp();
    let floored = secs - secs.rem_euclid(bucket_secs);
    DateTime::<Utc>::from_timestamp(floored, 0)
        .unwrap_or(instant)
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn sha256_hex(input: &str) -> String {
    use std::fmt::Write;
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// De onde veio um dos registros fundidos (equivale à tabela `calendar_event_sources_link`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRef {
    pub source: CalendarSourceKind,
    pub source_id: String,
    pub calendar_id: String,
    pub external_id: String,
}

/// Um evento canônico, já fundido, com todas as fontes que o reportam.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedEvent {
    pub event: CalendarEvent,
    pub sources: Vec<SourceRef>,
}

/// Agrupa os eventos que compartilham alguma chave e funde cada grupo em um registro canônico.
/// A saída é ordenada por início e `id`, independentemente da ordem de entrada.
pub fn deduplicate(events: Vec<CalendarEvent>) -> Vec<MergedEvent> {
    let keys: Vec<DedupKeys> = events.iter().map(DedupKeys::of).collect();

    // União-busca sobre os índices: eventos com alguma chave em comum ficam no mesmo grupo.
    let mut parent: Vec<usize> = (0..events.len()).collect();
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut first_with_key: HashMap<&str, usize> = HashMap::new();
    for (idx, k) in keys.iter().enumerate() {
        for key in k.all() {
            match first_with_key.get(key) {
                Some(&other) => {
                    let (a, b) = (find(&mut parent, idx), find(&mut parent, other));
                    if a != b {
                        parent[a.max(b)] = a.min(b);
                    }
                }
                None => {
                    first_with_key.insert(key, idx);
                }
            }
        }
    }

    let mut groups: HashMap<usize, Vec<CalendarEvent>> = HashMap::new();
    for (idx, event) in events.into_iter().enumerate() {
        let root = find(&mut parent, idx);
        groups.entry(root).or_default().push(event);
    }

    let mut merged: Vec<MergedEvent> = groups.into_values().map(merge_group).collect();
    merged.sort_by(|a, b| (a.event.starts_at, &a.event.id).cmp(&(b.event.starts_at, &b.event.id)));
    merged
}

fn merge_group(mut group: Vec<CalendarEvent>) -> MergedEvent {
    // O vencedor é a fonte de maior precedência; o desempate por (source_id, external_id) torna o resultado
    // independente da ordem em que as fontes foram consultadas.
    group.sort_by(|a, b| {
        (a.source.merge_rank(), &a.source_id, &a.external_id).cmp(&(
            b.source.merge_rank(),
            &b.source_id,
            &b.external_id,
        ))
    });

    let mut sources: Vec<SourceRef> = Vec::new();
    for event in &group {
        let source_ref = SourceRef {
            source: event.source,
            source_id: event.source_id.clone(),
            calendar_id: event.calendar_id.clone(),
            external_id: event.external_id.clone(),
        };
        if !sources.contains(&source_ref) {
            sources.push(source_ref);
        }
    }

    let mut iter = group.into_iter();
    let mut winner = iter.next().expect("grupo nunca é vazio");
    for other in iter {
        merge_into(&mut winner, other);
    }
    winner.dedup_fingerprint = fingerprint(&winner);
    MergedEvent {
        event: winner,
        sources,
    }
}

/// Merge não destrutivo: o vencedor é a base; só se completa o que falta.
fn merge_into(winner: &mut CalendarEvent, other: CalendarEvent) {
    if winner.ical_uid.is_none() {
        winner.ical_uid = other.ical_uid;
    }
    if winner.meeting_url.is_none() {
        winner.meeting_url = other.meeting_url;
        winner.meeting_platform = other.meeting_platform;
    }
    if winner.notes.is_none() {
        winner.notes = other.notes;
    }
    if winner.location.is_none() {
        winner.location = other.location;
    }
    if winner.organizer.is_none() {
        winner.organizer = other.organizer;
    }
    if winner.original_timezone.is_none() {
        winner.original_timezone = other.original_timezone;
    }
    if other.my_response_status.specificity() > winner.my_response_status.specificity() {
        winner.my_response_status = other.my_response_status;
    }
    for link in other.extracted_links {
        add_link(&mut winner.extracted_links, link);
    }
    for attendee in other.attendees {
        add_attendee(&mut winner.attendees, attendee);
    }
}

fn add_link(links: &mut Vec<MeetingLink>, link: MeetingLink) {
    match links.iter_mut().find(|l| l.url == link.url) {
        Some(existing) => existing.confidence = existing.confidence.max(link.confidence),
        None => links.push(link),
    }
}

fn same_person(a: &Attendee, b: &Attendee) -> bool {
    let email = |x: &Attendee| x.email.as_deref().map(|e| e.trim().to_lowercase());
    let name = |x: &Attendee| x.name.as_deref().map(|n| n.trim().to_lowercase());
    match (email(a), email(b)) {
        (Some(ea), Some(eb)) => ea == eb,
        // Sem e-mail em um dos lados, só o nome identifica a pessoa.
        _ => matches!((name(a), name(b)), (Some(na), Some(nb)) if !na.is_empty() && na == nb),
    }
}

fn add_attendee(attendees: &mut Vec<Attendee>, incoming: Attendee) {
    match attendees.iter_mut().find(|a| same_person(a, &incoming)) {
        Some(existing) => {
            // Mantém a resposta mais específica (`Accepted` vence `Unknown`); empate fica com o existente.
            if incoming.response_status.specificity() > existing.response_status.specificity() {
                existing.response_status = incoming.response_status;
            }
            if existing.role == AttendeeRole::Unknown {
                existing.role = incoming.role;
            }
            if existing.name.is_none() {
                existing.name = incoming.name;
            }
            if existing.email.is_none() {
                existing.email = incoming.email;
            }
            existing.is_self |= incoming.is_self;
        }
        None => attendees.push(incoming),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EventStatus, MeetingPlatform, ResponseStatus};
    use chrono::TimeZone;

    fn at(h: u32, m: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 10, h, m, s).unwrap()
    }

    fn event(source: CalendarSourceKind, source_id: &str, ext: &str) -> CalendarEvent {
        CalendarEvent {
            id: format!("{source_id}:{ext}"),
            source,
            source_id: source_id.to_owned(),
            calendar_id: "cal".to_owned(),
            calendar_name: "Cal".to_owned(),
            external_id: ext.to_owned(),
            ical_uid: None,
            master_event_id: None,
            recurrence_id: None,
            title: "Alinhamento semanal".to_owned(),
            starts_at: at(14, 0, 0),
            ends_at: at(15, 0, 0),
            original_timezone: None,
            is_all_day: false,
            status: EventStatus::Confirmed,
            my_response_status: ResponseStatus::Unknown,
            organizer: None,
            attendees: vec![],
            meeting_url: None,
            meeting_platform: None,
            extracted_links: vec![],
            location: None,
            notes: None,
            etag: None,
            updated_at: None,
            dedup_fingerprint: String::new(),
        }
    }

    fn person(name: Option<&str>, email: Option<&str>, status: ResponseStatus) -> Attendee {
        Attendee {
            name: name.map(str::to_owned),
            email: email.map(str::to_owned),
            role: AttendeeRole::Required,
            response_status: status,
            is_self: false,
        }
    }

    #[test]
    fn chave_forte_ignora_caixa_e_segundos() {
        let mut a = event(CalendarSourceKind::GoogleOAuth, "g", "1");
        a.ical_uid = Some("ABC123@Google.com".to_owned());
        let mut b = event(CalendarSourceKind::MacOsEventKit, "ek", "9");
        b.ical_uid = Some("  abc123@google.com ".to_owned());
        b.starts_at = at(14, 0, 42);
        assert_eq!(DedupKeys::of(&a).uid, DedupKeys::of(&b).uid);
        assert_eq!(DedupKeys::of(&a).uid.unwrap().len(), 64);
    }

    #[test]
    fn instancias_diferentes_da_mesma_serie_tem_chaves_diferentes() {
        let mut a = event(CalendarSourceKind::ICalFeed, "f", "1");
        a.ical_uid = Some("serie@x".to_owned());
        a.recurrence_id = Some(at(14, 0, 0));
        let mut b = a.clone();
        b.recurrence_id = Some(Utc.with_ymd_and_hms(2026, 3, 17, 14, 0, 0).unwrap());
        assert_ne!(DedupKeys::of(&a).uid, DedupKeys::of(&b).uid);
    }

    #[test]
    fn chave_de_conferencia_junta_uids_divergentes() {
        let mut a = event(CalendarSourceKind::GoogleOAuth, "g", "1");
        a.ical_uid = Some("uid-a@org1".to_owned());
        a.meeting_url = Some("https://meet.google.com/aaa-bbbb-ccc".to_owned());
        let mut b = event(CalendarSourceKind::OutlookGraph, "o", "2");
        b.ical_uid = Some("uid-b@org2".to_owned());
        b.meeting_url = Some("https://meet.google.com/aaa-bbbb-ccc?authuser=1".to_owned());
        b.starts_at = at(14, 3, 0); // mesma janela de 5 minutos? 14:03 cai no balde 14:00-14:04

        let merged = deduplicate(vec![a, b]);
        assert_eq!(
            merged.len(),
            1,
            "uids divergentes, mesma conferência e janela: 1 evento"
        );
        assert_eq!(merged[0].sources.len(), 2);
    }

    #[test]
    fn heuristica_so_vale_sem_uid_e_sem_url() {
        let a = event(CalendarSourceKind::ICalFeed, "f", "1");
        let k = DedupKeys::of(&a);
        assert!(k.uid.is_none() && k.conference.is_none());
        assert!(k.heuristic.is_some());

        let mut com_uid = a.clone();
        com_uid.ical_uid = Some("x@y".to_owned());
        assert!(DedupKeys::of(&com_uid).heuristic.is_none());
    }

    #[test]
    fn heuristica_agrupa_titulo_normalizado_e_organizador() {
        let mut a = event(CalendarSourceKind::MacOsEventKit, "ek", "1");
        a.title = "  Alinhamento   Semanal ".to_owned();
        a.organizer = Some(person(
            None,
            Some("Chefe@Empresa.com"),
            ResponseStatus::Accepted,
        ));
        let mut b = event(CalendarSourceKind::ICalFeed, "f", "2");
        b.title = "alinhamento semanal".to_owned();
        b.organizer = Some(person(
            None,
            Some("chefe@empresa.com"),
            ResponseStatus::Unknown,
        ));
        assert_eq!(deduplicate(vec![a.clone(), b]).len(), 1);

        let mut c = event(CalendarSourceKind::ICalFeed, "f", "3");
        c.title = a.title.clone();
        c.organizer = Some(person(
            None,
            Some("outro@empresa.com"),
            ResponseStatus::Unknown,
        ));
        assert_eq!(
            deduplicate(vec![a, c]).len(),
            2,
            "organizador diferente não deduplica"
        );
    }

    #[test]
    fn tres_fontes_geram_uma_entrada_canonica_com_uniao_de_participantes() {
        let uid = Some("reuniao-1@google.com".to_owned());

        let mut google = event(CalendarSourceKind::GoogleOAuth, "google", "g1");
        google.ical_uid = uid.clone();
        google.meeting_url = Some("https://meet.google.com/aaa-bbbb-ccc".to_owned());
        google.meeting_platform = Some(MeetingPlatform::GoogleMeet);
        google.attendees = vec![
            person(Some("Ana"), Some("ana@x.com"), ResponseStatus::Accepted),
            person(Some("Bia"), Some("bia@x.com"), ResponseStatus::Unknown),
        ];

        let mut eventkit = event(CalendarSourceKind::MacOsEventKit, "eventkit", "e1");
        eventkit.ical_uid = uid.clone();
        eventkit.attendees = vec![
            person(Some("Bia"), Some("BIA@x.com"), ResponseStatus::Accepted),
            person(
                Some("Caio"),
                Some("caio@x.com"),
                ResponseStatus::NeedsAction,
            ),
        ];
        eventkit.notes = Some("pauta: orçamento".to_owned());
        eventkit.location = Some("Sala 3".to_owned());

        let mut feed = event(CalendarSourceKind::ICalFeed, "feed", "f1");
        feed.ical_uid = uid;
        feed.attendees = vec![person(Some("Dani"), None, ResponseStatus::Unknown)];

        let merged = deduplicate(vec![feed, eventkit, google]);
        assert_eq!(merged.len(), 1);
        let m = &merged[0];
        assert_eq!(
            m.event.source,
            CalendarSourceKind::GoogleOAuth,
            "Google vence"
        );
        assert_eq!(
            m.event.meeting_url.as_deref(),
            Some("https://meet.google.com/aaa-bbbb-ccc")
        );
        assert_eq!(
            m.event.notes.as_deref(),
            Some("pauta: orçamento"),
            "preenche o que faltava"
        );
        assert_eq!(m.event.location.as_deref(), Some("Sala 3"));
        assert_eq!(m.sources.len(), 3);

        let nomes: Vec<_> = m
            .event
            .attendees
            .iter()
            .filter_map(|a| a.name.clone())
            .collect();
        assert_eq!(nomes, vec!["Ana", "Bia", "Caio", "Dani"]);
        let bia = m
            .event
            .attendees
            .iter()
            .find(|a| a.name.as_deref() == Some("Bia"))
            .unwrap();
        assert_eq!(
            bia.response_status,
            ResponseStatus::Accepted,
            "a resposta mais específica vence"
        );
        assert_eq!(
            m.event.dedup_fingerprint,
            DedupKeys::of(&m.event).uid.unwrap()
        );
    }

    #[test]
    fn falha_de_uma_fonte_secundaria_nao_apaga_o_evento() {
        let mut google = event(CalendarSourceKind::GoogleOAuth, "google", "g1");
        google.ical_uid = Some("u@x".to_owned());
        let mut feed = event(CalendarSourceKind::ICalFeed, "feed", "f1");
        feed.ical_uid = Some("u@x".to_owned());

        // Com as duas fontes: 1 evento, 2 referências.
        let ambas = deduplicate(vec![google.clone(), feed]);
        assert_eq!((ambas.len(), ambas[0].sources.len()), (1, 2));
        // Se o feed falhar (não devolve nada), o evento canônico continua lá com 1 referência.
        let so_google = deduplicate(vec![google]);
        assert_eq!((so_google.len(), so_google[0].sources.len()), (1, 1));
    }

    #[test]
    fn resultado_nao_depende_da_ordem_de_entrada() {
        let mk = |source, sid: &str| {
            let mut e = event(source, sid, "1");
            e.ical_uid = Some("u@x".to_owned());
            e
        };
        let a = deduplicate(vec![
            mk(CalendarSourceKind::ICalFeed, "f"),
            mk(CalendarSourceKind::OutlookGraph, "o"),
        ]);
        let b = deduplicate(vec![
            mk(CalendarSourceKind::OutlookGraph, "o"),
            mk(CalendarSourceKind::ICalFeed, "f"),
        ]);
        assert_eq!(a[0].event.source, CalendarSourceKind::OutlookGraph);
        assert_eq!(a, b);
    }

    #[test]
    fn precedencia_google_outlook_icloud_eventkit_ical() {
        let ordem = [
            CalendarSourceKind::ICalFeed,
            CalendarSourceKind::MacOsEventKit,
            CalendarSourceKind::ICloudCalDav,
            CalendarSourceKind::OutlookGraph,
            CalendarSourceKind::GoogleOAuth,
        ];
        let eventos: Vec<_> = ordem
            .iter()
            .map(|s| {
                let mut e = event(*s, "s", "1");
                e.ical_uid = Some("u@x".to_owned());
                e
            })
            .collect();
        assert_eq!(
            deduplicate(eventos)[0].event.source,
            CalendarSourceKind::GoogleOAuth
        );
    }
}
