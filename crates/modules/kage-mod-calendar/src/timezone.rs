//! Normalização de fusos horários (RFC 05 §3.3): IANA (`chrono-tz`) + `TZID` proprietário do Windows.
//!
//! Feeds `.ics` do Exchange/Outlook costumam trazer `TZID="E. South America Standard Time"` em vez de
//! `America/Sao_Paulo`. [`resolve_tzid`] aceita as duas formas; [`local_to_utc`] resolve horários ambíguos
//! ou inexistentes na transição de horário de verão de modo determinístico.

use chrono::{DateTime, Duration, FixedOffset, LocalResult, NaiveDateTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use std::str::FromStr;

use crate::CalendarError;

/// Subconjunto do CLDR `windowsZones.xml` (território "001", o fuso "dourado" de cada nome do Windows).
///
/// Cobre as Américas, a Europa, a África, o Oriente Médio, a Ásia e a Oceania. Fonte:
/// <https://github.com/unicode-org/cldr/blob/main/common/supplemental/windowsZones.xml>.
/// Os valores usam nomes IANA canônicos presentes no `chrono-tz` (o teste `todo_valor_do_mapa_e_iana_valido`
/// garante que cada um resolve).
const WINDOWS_TO_IANA: &[(&str, &str)] = &[
    // --- Américas ---
    ("Dateline Standard Time", "Etc/GMT+12"),
    ("UTC-11", "Etc/GMT+11"),
    ("Aleutian Standard Time", "America/Adak"),
    ("Hawaiian Standard Time", "Pacific/Honolulu"),
    ("Marquesas Standard Time", "Pacific/Marquesas"),
    ("Alaskan Standard Time", "America/Anchorage"),
    ("UTC-09", "Etc/GMT+9"),
    ("Pacific Standard Time (Mexico)", "America/Tijuana"),
    ("UTC-08", "Etc/GMT+8"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("US Mountain Standard Time", "America/Phoenix"),
    ("Mountain Standard Time (Mexico)", "America/Mazatlan"),
    ("Mountain Standard Time", "America/Denver"),
    ("Yukon Standard Time", "America/Whitehorse"),
    ("Central America Standard Time", "America/Guatemala"),
    ("Central Standard Time", "America/Chicago"),
    ("Easter Island Standard Time", "Pacific/Easter"),
    ("Central Standard Time (Mexico)", "America/Mexico_City"),
    ("Canada Central Standard Time", "America/Regina"),
    ("SA Pacific Standard Time", "America/Bogota"),
    ("Eastern Standard Time (Mexico)", "America/Cancun"),
    ("Eastern Standard Time", "America/New_York"),
    ("Haiti Standard Time", "America/Port-au-Prince"),
    ("Cuba Standard Time", "America/Havana"),
    ("US Eastern Standard Time", "America/Indiana/Indianapolis"),
    ("Turks And Caicos Standard Time", "America/Grand_Turk"),
    ("Paraguay Standard Time", "America/Asuncion"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("Venezuela Standard Time", "America/Caracas"),
    ("Central Brazilian Standard Time", "America/Cuiaba"),
    ("SA Western Standard Time", "America/La_Paz"),
    ("Pacific SA Standard Time", "America/Santiago"),
    ("Newfoundland Standard Time", "America/St_Johns"),
    ("Tocantins Standard Time", "America/Araguaina"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
    ("SA Eastern Standard Time", "America/Cayenne"),
    ("Argentina Standard Time", "America/Argentina/Buenos_Aires"),
    ("Greenland Standard Time", "America/Nuuk"),
    ("Montevideo Standard Time", "America/Montevideo"),
    ("Magallanes Standard Time", "America/Punta_Arenas"),
    ("Saint Pierre Standard Time", "America/Miquelon"),
    ("Bahia Standard Time", "America/Bahia"),
    ("UTC-02", "Etc/GMT+2"),
    ("Azores Standard Time", "Atlantic/Azores"),
    ("Cape Verde Standard Time", "Atlantic/Cape_Verde"),
    // --- UTC, Europa e África ---
    ("UTC", "Etc/UTC"),
    ("GMT Standard Time", "Europe/London"),
    ("Greenwich Standard Time", "Atlantic/Reykjavik"),
    ("Sao Tome Standard Time", "Africa/Sao_Tome"),
    ("Morocco Standard Time", "Africa/Casablanca"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Romance Standard Time", "Europe/Paris"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("W. Central Africa Standard Time", "Africa/Lagos"),
    ("GTB Standard Time", "Europe/Bucharest"),
    ("Middle East Standard Time", "Asia/Beirut"),
    ("Egypt Standard Time", "Africa/Cairo"),
    ("E. Europe Standard Time", "Europe/Chisinau"),
    ("Syria Standard Time", "Asia/Damascus"),
    ("West Bank Standard Time", "Asia/Hebron"),
    ("South Africa Standard Time", "Africa/Johannesburg"),
    ("FLE Standard Time", "Europe/Kyiv"),
    ("Israel Standard Time", "Asia/Jerusalem"),
    ("Kaliningrad Standard Time", "Europe/Kaliningrad"),
    ("Sudan Standard Time", "Africa/Khartoum"),
    ("Libya Standard Time", "Africa/Tripoli"),
    ("Namibia Standard Time", "Africa/Windhoek"),
    ("Jordan Standard Time", "Asia/Amman"),
    ("Arabic Standard Time", "Asia/Baghdad"),
    ("Turkey Standard Time", "Europe/Istanbul"),
    ("Arab Standard Time", "Asia/Riyadh"),
    ("Belarus Standard Time", "Europe/Minsk"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("E. Africa Standard Time", "Africa/Nairobi"),
    // --- Oriente Médio e Ásia ---
    ("Iran Standard Time", "Asia/Tehran"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("Astrakhan Standard Time", "Europe/Astrakhan"),
    ("Azerbaijan Standard Time", "Asia/Baku"),
    ("Russia Time Zone 3", "Europe/Samara"),
    ("Mauritius Standard Time", "Indian/Mauritius"),
    ("Saratov Standard Time", "Europe/Saratov"),
    ("Georgian Standard Time", "Asia/Tbilisi"),
    ("Volgograd Standard Time", "Europe/Volgograd"),
    ("Caucasus Standard Time", "Asia/Yerevan"),
    ("Afghanistan Standard Time", "Asia/Kabul"),
    ("West Asia Standard Time", "Asia/Tashkent"),
    ("Ekaterinburg Standard Time", "Asia/Yekaterinburg"),
    ("Pakistan Standard Time", "Asia/Karachi"),
    ("Qyzylorda Standard Time", "Asia/Qyzylorda"),
    ("India Standard Time", "Asia/Kolkata"),
    ("Sri Lanka Standard Time", "Asia/Colombo"),
    ("Nepal Standard Time", "Asia/Kathmandu"),
    ("Central Asia Standard Time", "Asia/Almaty"),
    ("Bangladesh Standard Time", "Asia/Dhaka"),
    ("Omsk Standard Time", "Asia/Omsk"),
    ("Myanmar Standard Time", "Asia/Yangon"),
    ("SE Asia Standard Time", "Asia/Bangkok"),
    ("Altai Standard Time", "Asia/Barnaul"),
    ("W. Mongolia Standard Time", "Asia/Hovd"),
    ("North Asia Standard Time", "Asia/Krasnoyarsk"),
    ("N. Central Asia Standard Time", "Asia/Novosibirsk"),
    ("Tomsk Standard Time", "Asia/Tomsk"),
    ("China Standard Time", "Asia/Shanghai"),
    ("North Asia East Standard Time", "Asia/Irkutsk"),
    ("Singapore Standard Time", "Asia/Singapore"),
    ("W. Australia Standard Time", "Australia/Perth"),
    ("Taipei Standard Time", "Asia/Taipei"),
    ("Ulaanbaatar Standard Time", "Asia/Ulaanbaatar"),
    ("Aus Central W. Standard Time", "Australia/Eucla"),
    ("Transbaikal Standard Time", "Asia/Chita"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("North Korea Standard Time", "Asia/Pyongyang"),
    ("Korea Standard Time", "Asia/Seoul"),
    ("Yakutsk Standard Time", "Asia/Yakutsk"),
    // --- Oceania e Pacífico ---
    ("Cen. Australia Standard Time", "Australia/Adelaide"),
    ("AUS Central Standard Time", "Australia/Darwin"),
    ("E. Australia Standard Time", "Australia/Brisbane"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("West Pacific Standard Time", "Pacific/Port_Moresby"),
    ("Tasmania Standard Time", "Australia/Hobart"),
    ("Vladivostok Standard Time", "Asia/Vladivostok"),
    ("Lord Howe Standard Time", "Australia/Lord_Howe"),
    ("Bougainville Standard Time", "Pacific/Bougainville"),
    ("Russia Time Zone 10", "Asia/Srednekolymsk"),
    ("Magadan Standard Time", "Asia/Magadan"),
    ("Norfolk Standard Time", "Pacific/Norfolk"),
    ("Sakhalin Standard Time", "Asia/Sakhalin"),
    ("Central Pacific Standard Time", "Pacific/Guadalcanal"),
    ("Russia Time Zone 11", "Asia/Kamchatka"),
    ("New Zealand Standard Time", "Pacific/Auckland"),
    ("UTC+12", "Etc/GMT-12"),
    ("Fiji Standard Time", "Pacific/Fiji"),
    ("Kamchatka Standard Time", "Asia/Kamchatka"),
    ("Chatham Islands Standard Time", "Pacific/Chatham"),
    ("UTC+13", "Etc/GMT-13"),
    ("Tonga Standard Time", "Pacific/Tongatapu"),
    ("Samoa Standard Time", "Pacific/Apia"),
    ("Line Islands Standard Time", "Pacific/Kiritimati"),
];

/// Nome IANA de um `TZID` do Windows (comparação sem diferenciar maiúsculas), se conhecido.
pub fn windows_zone_to_iana(windows_name: &str) -> Option<&'static str> {
    let wanted = windows_name.trim();
    WINDOWS_TO_IANA
        .iter()
        .find(|(win, _)| win.eq_ignore_ascii_case(wanted))
        .map(|(_, iana)| *iana)
}

/// Resolve um `TZID` bruto (RFC 5545) para um fuso IANA.
///
/// Pipeline (RFC 05 §3.3): remove aspas e `/` espúrias, tenta IANA direto (inclusive aliases legados como
/// `US/Eastern` e prefixos de ferramentas como `/mozilla.org/20050126_1/America/Sao_Paulo`) e, por fim,
/// consulta o mapa Windows → IANA. Falha com [`CalendarError::Timezone`] se nada resolver.
pub fn resolve_tzid(raw: &str) -> Result<Tz, CalendarError> {
    let cleaned = raw.trim().trim_matches('"').trim();
    if cleaned.is_empty() {
        return Err(CalendarError::Timezone("TZID vazio".to_owned()));
    }
    if let Some(tz) = parse_iana(cleaned) {
        return Ok(tz);
    }
    if let Some(iana) = windows_zone_to_iana(cleaned) {
        if let Some(tz) = parse_iana(iana) {
            return Ok(tz);
        }
    }
    Err(CalendarError::Timezone(cleaned.to_owned()))
}

/// IANA direto, ignorando a barra inicial e prefixos de ferramentas (tenta os sufixos de caminho, do maior ao menor).
fn parse_iana(candidate: &str) -> Option<Tz> {
    let trimmed = candidate.trim_start_matches('/');
    let segments: Vec<&str> = trimmed.split('/').collect();
    for start in 0..segments.len() {
        let suffix = segments[start..].join("/");
        if let Ok(tz) = Tz::from_str(&suffix) {
            return Some(tz);
        }
        if let Some(tz) = chrono_tz::TZ_VARIANTS
            .iter()
            .find(|tz| tz.name().eq_ignore_ascii_case(&suffix))
        {
            return Some(*tz);
        }
    }
    None
}

/// Converte um horário local de parede em UTC, de forma determinística (RFC 05 §3.3, item 5).
///
/// - horário único: conversão direta;
/// - **ambíguo** (relógio atrasa e a hora se repete): escolhe a **primeira** ocorrência;
/// - **inexistente** (relógio adianta): aplica o deslocamento vigente *antes* do salto, como manda a
///   RFC 5545 §3.3.5. Ex.: `02:30` em `America/New_York` no dia do início do horário de verão vira
///   `03:30 EDT` (07:30Z), o que também é o comportamento do `EKEvent`.
pub fn local_to_utc(tz: Tz, naive: NaiveDateTime) -> DateTime<Utc> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => dt.with_timezone(&Utc),
        LocalResult::Ambiguous(early, _late) => early.with_timezone(&Utc),
        LocalResult::None => {
            // Pega o deslocamento imediatamente anterior ao salto (algumas horas antes sempre existe).
            let before = naive - Duration::hours(3);
            let offset = match tz.from_local_datetime(&before) {
                LocalResult::Single(dt) => dt.offset().fix(),
                LocalResult::Ambiguous(early, _) => early.offset().fix(),
                LocalResult::None => FixedOffset::east_opt(0).expect("offset zero é válido"),
            };
            DateTime::<Utc>::from_naive_utc_and_offset(
                naive - Duration::seconds(i64::from(offset.local_minus_utc())),
                Utc,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn naive(y: i32, m: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, mi, 0)
            .unwrap()
    }

    #[test]
    fn windows_e_south_america_vira_sao_paulo() {
        assert_eq!(
            windows_zone_to_iana("E. South America Standard Time"),
            Some("America/Sao_Paulo")
        );
        assert_eq!(
            resolve_tzid("\"E. South America Standard Time\"").unwrap(),
            Tz::America__Sao_Paulo
        );
    }

    #[test]
    fn windows_pacific_e_gmt_standard_time() {
        assert_eq!(
            resolve_tzid("Pacific Standard Time").unwrap(),
            Tz::America__Los_Angeles
        );
        assert_eq!(
            resolve_tzid("GMT Standard Time").unwrap(),
            Tz::Europe__London
        );
        assert_eq!(
            resolve_tzid("Tokyo Standard Time").unwrap(),
            Tz::Asia__Tokyo
        );
    }

    #[test]
    fn iana_direto_alias_e_prefixos_espurios() {
        assert_eq!(
            resolve_tzid("America/Sao_Paulo").unwrap(),
            Tz::America__Sao_Paulo
        );
        assert_eq!(
            resolve_tzid("/America/Sao_Paulo").unwrap(),
            Tz::America__Sao_Paulo
        );
        assert_eq!(resolve_tzid("US/Eastern").unwrap(), Tz::US__Eastern);
        assert_eq!(
            resolve_tzid("/mozilla.org/20050126_1/Europe/Paris").unwrap(),
            Tz::Europe__Paris
        );
        assert_eq!(resolve_tzid("europe/london").unwrap(), Tz::Europe__London);
    }

    #[test]
    fn tzid_desconhecido_ou_vazio_falha() {
        assert!(matches!(
            resolve_tzid("Fuso Inventado"),
            Err(CalendarError::Timezone(_))
        ));
        assert!(matches!(
            resolve_tzid("  "),
            Err(CalendarError::Timezone(_))
        ));
    }

    #[test]
    fn todo_valor_do_mapa_e_iana_valido() {
        for (win, iana) in WINDOWS_TO_IANA {
            assert!(
                Tz::from_str(iana).is_ok(),
                "o mapa de '{win}' aponta para '{iana}', que o chrono-tz não conhece"
            );
        }
        assert!(WINDOWS_TO_IANA.len() > 130, "o mapa deve cobrir >130 fusos");
    }

    #[test]
    fn mapa_cobre_americas_e_europa() {
        for win in [
            "Eastern Standard Time",
            "Central Standard Time",
            "Mountain Standard Time",
            "Argentina Standard Time",
            "SA Pacific Standard Time",
            "Romance Standard Time",
            "W. Europe Standard Time",
            "Central Europe Standard Time",
            "GTB Standard Time",
            "FLE Standard Time",
            "Russian Standard Time",
        ] {
            assert!(windows_zone_to_iana(win).is_some(), "faltou {win}");
        }
    }

    #[test]
    fn horario_unico_converte_direto() {
        // 09:00 em Nova York, em janeiro (EST, UTC-5).
        let utc = local_to_utc(Tz::America__New_York, naive(2026, 1, 5, 9, 0));
        assert_eq!(utc.to_rfc3339(), "2026-01-05T14:00:00+00:00");
    }

    #[test]
    fn horario_ambiguo_escolhe_a_primeira_ocorrencia() {
        // 01:30 em 01/11/2026 ocorre duas vezes em Nova York (EDT e depois EST): vale a primeira (EDT, UTC-4).
        let utc = local_to_utc(Tz::America__New_York, naive(2026, 11, 1, 1, 30));
        assert_eq!(utc.to_rfc3339(), "2026-11-01T05:30:00+00:00");
    }

    #[test]
    fn horario_inexistente_usa_o_offset_anterior_ao_salto() {
        // 02:30 em 08/03/2026 não existe em Nova York: vale 03:30 EDT = 07:30Z (offset EST = -5 aplicado a 02:30).
        let utc = local_to_utc(Tz::America__New_York, naive(2026, 3, 8, 2, 30));
        assert_eq!(utc.to_rfc3339(), "2026-03-08T07:30:00+00:00");
    }
}
