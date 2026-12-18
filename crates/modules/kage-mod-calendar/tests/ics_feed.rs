//! Testes de integração do `ICalFeedProvider` com fixtures `.ics` locais (sem rede, sem permissões do SO).

use std::path::PathBuf;

use chrono::{TimeZone, Utc};
use chrono_tz::Tz;
use kage_mod_calendar::{
    deduplicate, CalendarProvider, CalendarSourceKind, ICalFeedProvider, IcsOptions,
    MeetingPlatform, ResponseStatus,
};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn provider(name: &str, tz: Tz) -> ICalFeedProvider {
    ICalFeedProvider::from_file(
        format!("ics-{name}"),
        fixture(name),
        IcsOptions {
            default_timezone: tz,
            self_emails: vec!["EU@empresa.com".to_owned()],
            ..IcsOptions::default()
        },
    )
}

fn utc(y: i32, m: u32, d: u32, h: u32, mi: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, mi, 0).unwrap()
}

fn starts(events: &[kage_mod_calendar::CalendarEvent]) -> Vec<String> {
    events
        .iter()
        .map(|e| e.starts_at.format("%Y-%m-%dT%H:%MZ").to_string())
        .collect()
}

#[tokio::test]
async fn semanal_com_exdate_atravessa_o_horario_de_verao() {
    let p = provider("weekly_exdate.ics", Tz::America__Sao_Paulo);
    let events = p
        .list_events(utc(2026, 3, 1, 0, 0), utc(2026, 3, 31, 0, 0))
        .await
        .unwrap();
    // 16/03 removida pelo EXDATE; 02/03 é EST (14:00Z) e a partir de 09/03 EDT (13:00Z).
    assert_eq!(
        starts(&events),
        vec![
            "2026-03-02T14:00Z",
            "2026-03-09T13:00Z",
            "2026-03-23T13:00Z",
            "2026-03-30T13:00Z"
        ]
    );
    let first = &events[0];
    assert_eq!(first.source, CalendarSourceKind::ICalFeed);
    assert_eq!(first.calendar_name, "Equipe");
    assert_eq!(first.ical_uid.as_deref(), Some("semanal-1@kage.test"));
    assert_eq!(
        first.master_event_id.as_deref(),
        Some("semanal-1@kage.test")
    );
    assert_eq!(first.recurrence_id, Some(utc(2026, 3, 2, 14, 0)));
    assert_eq!(first.ends_at, utc(2026, 3, 2, 15, 0));
    assert_eq!(first.original_timezone.as_deref(), Some("America/New_York"));
    assert_eq!(first.location.as_deref(), Some("Sala 3"));
    assert!(!first.is_all_day);
    assert!(!first.dedup_fingerprint.is_empty());
    // Instâncias diferentes têm ids e fingerprints diferentes.
    assert_ne!(events[0].id, events[1].id);
    assert_ne!(events[0].dedup_fingerprint, events[1].dedup_fingerprint);
}

#[tokio::test]
async fn participantes_papeis_e_resposta_do_proprio_usuario() {
    let p = provider("weekly_exdate.ics", Tz::UTC);
    let events = p
        .list_events(utc(2026, 3, 1, 0, 0), utc(2026, 3, 3, 0, 0))
        .await
        .unwrap();
    let e = &events[0];
    assert_eq!(
        e.organizer.as_ref().and_then(|o| o.email.as_deref()),
        Some("chefe@empresa.com")
    );
    assert_eq!(e.attendees.len(), 3);
    assert_eq!(e.my_response_status, ResponseStatus::Accepted);
    // Exclui o próprio usuário e quem recusou.
    assert_eq!(e.attendee_display_names(), vec!["Ana".to_owned()]);
}

#[tokio::test]
async fn instancia_movida_e_cancelada_por_recurrence_id() {
    let p = provider("moved_instance.ics", Tz::UTC);
    let events = p
        .list_events(utc(2026, 3, 1, 0, 0), utc(2026, 4, 3, 0, 0))
        .await
        .unwrap();
    // 09/03 foi movida para 10/03 15:00Z; 16/03 foi cancelada; 30/03 já é BST (09:00Z).
    assert_eq!(
        starts(&events),
        vec![
            "2026-03-02T10:00Z",
            "2026-03-10T15:00Z",
            "2026-03-23T10:00Z",
            "2026-03-30T09:00Z"
        ]
    );
    let moved = &events[1];
    assert_eq!(moved.title, "Revisão de roadmap (remarcada)");
    assert_eq!(moved.ends_at, utc(2026, 3, 10, 16, 0));
    assert_eq!(
        moved.recurrence_id,
        Some(utc(2026, 3, 9, 10, 0)),
        "âncora = horário original"
    );
    assert_eq!(
        moved.master_event_id.as_deref(),
        Some("serie-londres@kage.test")
    );
    assert_eq!(moved.attendees.len(), 1);
    // As demais instâncias mantêm os dados do mestre.
    assert_eq!(events[0].title, "Revisão de roadmap");
    assert_eq!(events[0].notes.as_deref(), Some("Pauta original"));
}

#[tokio::test]
async fn evento_de_dia_inteiro_usa_meia_noite_do_fuso_do_usuario() {
    let p = provider("all_day.ics", Tz::America__Sao_Paulo);
    let events = p
        .list_events(utc(2026, 3, 1, 0, 0), utc(2026, 3, 31, 0, 0))
        .await
        .unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e.is_all_day));
    assert_eq!(events[0].title, "Feriado");
    assert_eq!(
        events[0].starts_at,
        utc(2026, 3, 5, 3, 0),
        "00:00 em São Paulo = 03:00Z"
    );
    assert_eq!(events[0].ends_at, utc(2026, 3, 6, 3, 0));
    assert_eq!(events[1].title, "Offsite");
    assert_eq!(
        events[1].ends_at,
        utc(2026, 3, 13, 3, 0),
        "DTEND de dia inteiro é exclusivo"
    );
    assert_eq!(events[0].original_timezone, None);
}

#[tokio::test]
async fn tzid_do_windows_vira_iana() {
    let p = provider("windows_tzid.ics", Tz::UTC);
    let (events, warnings) = p
        .events_with_warnings(utc(2026, 3, 10, 0, 0), utc(2026, 3, 11, 0, 0))
        .unwrap();
    let by_title = |t: &str| {
        events
            .iter()
            .find(|e| e.title == t)
            .unwrap_or_else(|| panic!("sem {t}"))
    };
    // E. South America Standard Time = America/Sao_Paulo (UTC-3): 14:00 -> 17:00Z.
    let brasil = by_title("Reunião em Brasília");
    assert_eq!(brasil.starts_at, utc(2026, 3, 10, 17, 0));
    assert_eq!(
        brasil.original_timezone.as_deref(),
        Some("America/Sao_Paulo")
    );
    // Pacific Standard Time = America/Los_Angeles; em 10/03/2026 já vale PDT (UTC-7): 09:00 -> 16:00Z.
    assert_eq!(
        by_title("Reunião na costa oeste").starts_at,
        utc(2026, 3, 10, 16, 0)
    );
    // GMT Standard Time = Europe/London; em 10/03 ainda é GMT (UTC+0).
    assert_eq!(
        by_title("Reunião em Londres").starts_at,
        utc(2026, 3, 10, 10, 0)
    );
    // TZID irreconhecível: cai para UTC e avisa.
    assert_eq!(
        by_title("Fuso desconhecido").starts_at,
        utc(2026, 3, 10, 12, 0)
    );
    assert!(
        warnings.iter().any(|w| w.contains("Fuso Inventado")),
        "avisos: {warnings:?}"
    );
}

#[tokio::test]
async fn link_do_teams_em_html_desembrulha_safelinks() {
    let p = provider("teams_html.ics", Tz::UTC);
    let events = p
        .list_events(utc(2026, 3, 10, 0, 0), utc(2026, 3, 11, 0, 0))
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    let e = &events[0];
    assert_eq!(e.meeting_platform, Some(MeetingPlatform::MicrosoftTeams));
    let url = e.meeting_url.as_deref().unwrap();
    assert!(
        url.starts_with("https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc%40thread.v2/0"),
        "{url}"
    );
    assert!(!url.contains("safelinks"), "o wrapper foi removido: {url}");
    assert_eq!(e.extracted_links.len(), 1);
    assert_eq!(e.extracted_links[0].confidence, 75);
}

#[tokio::test]
async fn fora_da_janela_nao_devolve_nada() {
    let p = provider("weekly_exdate.ics", Tz::UTC);
    let events = p
        .list_events(utc(2025, 1, 1, 0, 0), utc(2025, 2, 1, 0, 0))
        .await
        .unwrap();
    assert!(events.is_empty());
}

#[tokio::test]
async fn arquivo_inexistente_devolve_erro_de_sincronizacao() {
    let p = provider("nao_existe.ics", Tz::UTC);
    let err = p
        .list_events(utc(2026, 3, 1, 0, 0), utc(2026, 3, 2, 0, 0))
        .await
        .unwrap_err();
    assert!(
        matches!(err, kage_mod_calendar::CalendarError::Sync(_)),
        "{err}"
    );
}

#[tokio::test]
async fn trait_expoe_calendarios_e_capacidades() {
    let p = provider("weekly_exdate.ics", Tz::UTC);
    assert_eq!(p.kind(), CalendarSourceKind::ICalFeed);
    assert!(!p.capabilities().requires_oauth);
    let cals = p.list_calendars().await.unwrap();
    assert_eq!(cals.len(), 1);
    assert_eq!(cals[0].name, "Equipe");
    assert_eq!(cals[0].calendar_id, "weekly_exdate");
}

#[tokio::test]
async fn mesmo_feed_em_duas_fontes_deduplica_para_um_evento() {
    let a = provider("teams_html.ics", Tz::UTC);
    let b = ICalFeedProvider::from_file(
        "ics-copia",
        fixture("teams_html.ics"),
        IcsOptions::default(),
    );
    let mut all = a
        .list_events(utc(2026, 3, 10, 0, 0), utc(2026, 3, 11, 0, 0))
        .await
        .unwrap();
    all.extend(
        b.list_events(utc(2026, 3, 10, 0, 0), utc(2026, 3, 11, 0, 0))
            .await
            .unwrap(),
    );
    assert_eq!(all.len(), 2);
    let merged = deduplicate(all);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].sources.len(), 2);
}
