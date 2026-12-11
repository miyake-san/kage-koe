//! Expansão determinística de recorrências (RFC 05 §3.2): `RRULE`, `RDATE`, `EXDATE` e `RECURRENCE-ID`.
//!
//! A série é ancorada no **fuso local** do `DTSTART` (DST-safe): uma reunião semanal às `09:00` em
//! `America/New_York` continua às `09:00` locais depois da troca de horário (`14:00Z` → `13:00Z`), o que
//! falharia se a expansão fosse feita em UTC. Todos os resultados saem em UTC.
//!
//! Defesas contra `.ics` malformado: no máximo [`DEFAULT_MAX_OCCURRENCES`] ocorrências por série dentro da
//! janela (a expansão avisa via [`Expansion::truncated`]) e `UNTIL` sempre normalizado para UTC.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;

use crate::timezone::local_to_utc;
use crate::CalendarError;

/// Teto de ocorrências por série dentro da janela (RFC 05 §3.2, item 4).
pub const DEFAULT_MAX_OCCURRENCES: u16 = 2_048;

/// Um instante de calendário como aparece no iCalendar, antes de qualquer conversão.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventTime {
    /// `VALUE=DATE`: dia inteiro, sem horário.
    Date(NaiveDate),
    /// Horário "flutuante" (sem `Z` nem `TZID`): vale no fuso padrão do usuário.
    Floating(NaiveDateTime),
    /// Terminado em `Z`.
    Utc(DateTime<Utc>),
    /// Com `TZID` já resolvido para IANA.
    Zoned(Tz, NaiveDateTime),
}

impl EventTime {
    pub fn is_date(&self) -> bool {
        matches!(self, Self::Date(_))
    }

    /// O fuso e o horário local de parede em que a série é ancorada.
    fn wall_clock(&self, default_tz: Tz) -> (Tz, NaiveDateTime) {
        match self {
            Self::Date(d) => (
                default_tz,
                d.and_hms_opt(0, 0, 0).expect("00:00:00 é válido"),
            ),
            Self::Floating(n) => (default_tz, *n),
            Self::Utc(dt) => (Tz::UTC, dt.naive_utc()),
            Self::Zoned(tz, n) => (*tz, *n),
        }
    }

    /// Instante em UTC. Dia inteiro e horário flutuante usam `default_tz`; horário inexistente/ambíguo segue
    /// [`local_to_utc`].
    pub fn to_utc(&self, default_tz: Tz) -> DateTime<Utc> {
        match self {
            Self::Utc(dt) => *dt,
            other => {
                let (tz, naive) = other.wall_clock(default_tz);
                local_to_utc(tz, naive)
            }
        }
    }
}

/// Entrada de uma série recorrente (o `VEVENT` mestre).
#[derive(Debug, Clone)]
pub struct SeriesInput {
    pub dtstart: EventTime,
    /// Duração de cada ocorrência (`DTEND - DTSTART`); `0` para marcadores.
    pub duration: Duration,
    /// Linhas `RRULE`, com ou sem o prefixo `RRULE:` (ex.: `FREQ=WEEKLY;BYDAY=MO`).
    pub rrule_lines: Vec<String>,
    pub rdates: Vec<EventTime>,
    pub exdates: Vec<EventTime>,
}

/// O que aconteceu com uma instância marcada por `RECURRENCE-ID`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExceptionKind {
    /// `STATUS:CANCELLED`: a instância some da janela.
    Cancelled,
    /// Instância movida/alterada: novo início e fim em UTC.
    Replaced {
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    },
}

/// Evento exceção (`RECURRENCE-ID`) de uma série.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesException {
    /// Início **original** da instância (a âncora), em UTC.
    pub recurrence_id: DateTime<Utc>,
    pub kind: ExceptionKind,
}

/// Uma ocorrência já resolvida.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// Início original da instância (igual a `RECURRENCE-ID`); igual a `start` quando não foi movida.
    pub anchor: DateTime<Utc>,
    /// Índice, na fatia de exceções recebida, da exceção que substituiu esta instância.
    pub exception: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expansion {
    pub occurrences: Vec<Occurrence>,
    /// `true` se o teto de ocorrências foi atingido (pode haver mais na janela).
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct RecurrenceExpander {
    default_tz: Tz,
    max_occurrences: u16,
}

impl RecurrenceExpander {
    /// `default_tz` é o fuso do usuário: vale para horários flutuantes e eventos de dia inteiro.
    pub fn new(default_tz: Tz) -> Self {
        Self {
            default_tz,
            max_occurrences: DEFAULT_MAX_OCCURRENCES,
        }
    }

    pub fn with_max_occurrences(mut self, max: u16) -> Self {
        self.max_occurrences = max.max(1);
        self
    }

    pub fn default_tz(&self) -> Tz {
        self.default_tz
    }

    /// Expande a série na janela `[from, to)` (sobreposição) e aplica as exceções.
    ///
    /// Uma ocorrência entra se `start < to` e `end >= from`. A ordem da saída é por início.
    pub fn expand(
        &self,
        series: &SeriesInput,
        exceptions: &[SeriesException],
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Expansion, CalendarError> {
        let (zone, naive_start) = series.dtstart.wall_clock(self.default_tz);
        let dtstart_utc = series.dtstart.to_utc(self.default_tz);
        let duration = series.duration.max(Duration::zero());

        let mut starts: BTreeSet<DateTime<Utc>> = BTreeSet::new();
        let mut truncated = false;

        // 1. `RRULE`s (o `rrule` só recebe DTSTART + RRULE; `RDATE`/`EXDATE` são aplicados aqui, por instante).
        if !series.rrule_lines.is_empty() {
            let mut text = format!("DTSTART{}", dtstart_line(zone, naive_start));
            for line in &series.rrule_lines {
                text.push('\n');
                text.push_str(&normalize_rrule(line, zone)?);
            }
            let set: rrule::RRuleSet = text.parse().map_err(|e: rrule::RRuleError| {
                CalendarError::Parse(format!("RRULE inválida: {e}"))
            })?;
            let result = set
                .after((from - duration - Duration::seconds(1)).with_timezone(&rrule::Tz::UTC))
                .before(to.with_timezone(&rrule::Tz::UTC))
                .all(self.max_occurrences);
            truncated = result.limited;
            starts.extend(result.dates.iter().map(|d| d.with_timezone(&Utc)));
        }

        // 2. `DTSTART` é sempre a primeira instância (RFC 5545 §3.8.5.3) e `RDATE` acrescenta instâncias.
        starts.insert(dtstart_utc);
        starts.extend(series.rdates.iter().map(|r| r.to_utc(self.default_tz)));

        // 3. `EXDATE`: por instante UTC exato, ou pela data local quando `VALUE=DATE`.
        let mut ex_instants: BTreeSet<DateTime<Utc>> = BTreeSet::new();
        let mut ex_days: BTreeSet<NaiveDate> = BTreeSet::new();
        for ex in &series.exdates {
            match ex {
                EventTime::Date(d) => {
                    ex_days.insert(*d);
                }
                other => {
                    ex_instants.insert(other.to_utc(self.default_tz));
                }
            }
        }
        starts.retain(|s| {
            !ex_instants.contains(s) && !ex_days.contains(&s.with_timezone(&zone).date_naive())
        });

        // 4. Exceções: a instância original sai (cancelada ou movida); as movidas voltam com os novos horários.
        let by_anchor: HashMap<DateTime<Utc>, usize> = exceptions
            .iter()
            .enumerate()
            .map(|(idx, e)| (e.recurrence_id, idx))
            .collect();

        let mut occurrences: Vec<Occurrence> = starts
            .into_iter()
            .filter(|start| !by_anchor.contains_key(start))
            .map(|start| Occurrence {
                start,
                end: start + duration,
                anchor: start,
                exception: None,
            })
            .collect();

        for (idx, exception) in exceptions.iter().enumerate() {
            if let ExceptionKind::Replaced { start, end } = &exception.kind {
                occurrences.push(Occurrence {
                    start: *start,
                    end: (*end).max(*start),
                    anchor: exception.recurrence_id,
                    exception: Some(idx),
                });
            }
        }

        occurrences.retain(|o| o.start < to && o.end >= from);
        occurrences.sort_by_key(|o| (o.start, o.anchor));
        Ok(Expansion {
            occurrences,
            truncated,
        })
    }
}

/// Parte da linha `DTSTART` depois do nome (parâmetros + `:` + valor).
fn dtstart_line(zone: Tz, naive: NaiveDateTime) -> String {
    if zone == Tz::UTC {
        format!(":{}Z", naive.format("%Y%m%dT%H%M%S"))
    } else {
        format!(";TZID={}:{}", zone.name(), naive.format("%Y%m%dT%H%M%S"))
    }
}

/// Normaliza uma linha `RRULE` para o formato aceito pelo `rrule`: remove o prefixo e converte `UNTIL` para
/// UTC (o crate rejeita `UNTIL` fora de UTC quando o `DTSTART` tem fuso). `UNTIL` só com data vale até o fim
/// daquele dia no fuso da série.
fn normalize_rrule(line: &str, zone: Tz) -> Result<String, CalendarError> {
    let body = line.trim();
    let body = match body.get(..6) {
        Some(prefix) if prefix.eq_ignore_ascii_case("RRULE:") => &body[6..],
        _ => body,
    };
    if body.is_empty() {
        return Err(CalendarError::Parse("RRULE vazia".to_owned()));
    }
    let parts: Result<Vec<String>, CalendarError> = body
        .split(';')
        .filter(|p| !p.is_empty())
        .map(|part| {
            let Some((key, value)) = part.split_once('=') else {
                return Ok(part.to_owned());
            };
            if !key.eq_ignore_ascii_case("UNTIL") {
                return Ok(part.to_owned());
            }
            let value = value.trim();
            let utc = if value.len() == 8 {
                let day = NaiveDate::parse_from_str(value, "%Y%m%d")
                    .map_err(|_| CalendarError::Parse(format!("UNTIL inválido: {value}")))?;
                local_to_utc(
                    zone,
                    day.and_hms_opt(23, 59, 59).expect("23:59:59 é válido"),
                )
            } else if let Some(stripped) = value.strip_suffix(['Z', 'z']) {
                let naive = NaiveDateTime::parse_from_str(stripped, "%Y%m%dT%H%M%S")
                    .map_err(|_| CalendarError::Parse(format!("UNTIL inválido: {value}")))?;
                Utc.from_utc_datetime(&naive)
            } else {
                let naive = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S")
                    .map_err(|_| CalendarError::Parse(format!("UNTIL inválido: {value}")))?;
                local_to_utc(zone, naive)
            };
            Ok(format!("UNTIL={}", utc.format("%Y%m%dT%H%M%SZ")))
        })
        .collect();
    Ok(format!("RRULE:{}", parts?.join(";")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(y: i32, m: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, mi, 0).unwrap()
    }

    fn ny(y: i32, m: u32, d: u32, h: u32, mi: u32) -> EventTime {
        EventTime::Zoned(
            Tz::America__New_York,
            NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(h, mi, 0)
                .unwrap(),
        )
    }

    fn weekly_ny() -> SeriesInput {
        // Segunda-feira 2026-03-02 às 09:00 em Nova York (antes do horário de verão, que começa em 08/03).
        SeriesInput {
            dtstart: ny(2026, 3, 2, 9, 0),
            duration: Duration::hours(1),
            rrule_lines: vec!["RRULE:FREQ=WEEKLY;BYDAY=MO".to_owned()],
            rdates: vec![],
            exdates: vec![],
        }
    }

    fn expander() -> RecurrenceExpander {
        RecurrenceExpander::new(Tz::America__Sao_Paulo)
    }

    fn starts(expansion: &Expansion) -> Vec<String> {
        expansion
            .occurrences
            .iter()
            .map(|o| o.start.format("%Y-%m-%dT%H:%MZ").to_string())
            .collect()
    }

    #[test]
    fn semanal_as_nove_em_nova_york_atravessa_o_horario_de_verao() {
        let exp = expander()
            .expand(
                &weekly_ny(),
                &[],
                utc(2026, 3, 1, 0, 0),
                utc(2026, 3, 24, 0, 0),
            )
            .unwrap();
        // 02/03 e (09/03 já é EDT): 14:00Z antes, 13:00Z depois.
        assert_eq!(
            starts(&exp),
            vec![
                "2026-03-02T14:00Z",
                "2026-03-09T13:00Z",
                "2026-03-16T13:00Z",
                "2026-03-23T13:00Z"
            ]
        );
        assert!(!exp.truncated);
    }

    #[test]
    fn semanal_as_nove_em_londres_atravessa_o_fim_do_horario_de_verao() {
        let series = SeriesInput {
            dtstart: EventTime::Zoned(
                Tz::Europe__London,
                NaiveDate::from_ymd_opt(2026, 10, 19)
                    .unwrap()
                    .and_hms_opt(9, 0, 0)
                    .unwrap(),
            ),
            duration: Duration::minutes(30),
            rrule_lines: vec!["FREQ=WEEKLY;COUNT=3".to_owned()],
            rdates: vec![],
            exdates: vec![],
        };
        let exp = expander()
            .expand(&series, &[], utc(2026, 10, 1, 0, 0), utc(2026, 12, 1, 0, 0))
            .unwrap();
        // 19/10 ainda é BST (UTC+1 → 08:00Z); 26/10 o relógio volta (GMT → 09:00Z).
        assert_eq!(
            starts(&exp),
            vec![
                "2026-10-19T08:00Z",
                "2026-10-26T09:00Z",
                "2026-11-02T09:00Z"
            ]
        );
    }

    #[test]
    fn exdate_suprime_a_ocorrencia_por_instante() {
        let mut series = weekly_ny();
        series.exdates = vec![ny(2026, 3, 9, 9, 0)];
        let exp = expander()
            .expand(&series, &[], utc(2026, 3, 1, 0, 0), utc(2026, 3, 24, 0, 0))
            .unwrap();
        assert_eq!(
            starts(&exp),
            vec![
                "2026-03-02T14:00Z",
                "2026-03-16T13:00Z",
                "2026-03-23T13:00Z"
            ]
        );
    }

    #[test]
    fn exdate_value_date_suprime_pelo_dia_local() {
        let mut series = weekly_ny();
        series.exdates = vec![EventTime::Date(
            NaiveDate::from_ymd_opt(2026, 3, 16).unwrap(),
        )];
        let exp = expander()
            .expand(&series, &[], utc(2026, 3, 1, 0, 0), utc(2026, 3, 24, 0, 0))
            .unwrap();
        assert_eq!(
            starts(&exp),
            vec![
                "2026-03-02T14:00Z",
                "2026-03-09T13:00Z",
                "2026-03-23T13:00Z"
            ]
        );
    }

    #[test]
    fn rdate_acrescenta_instancia_extra_sem_duplicar() {
        let mut series = weekly_ny();
        series.rdates = vec![ny(2026, 3, 12, 15, 0), ny(2026, 3, 9, 9, 0)];
        let exp = expander()
            .expand(&series, &[], utc(2026, 3, 1, 0, 0), utc(2026, 3, 17, 0, 0))
            .unwrap();
        assert_eq!(
            starts(&exp),
            vec![
                "2026-03-02T14:00Z",
                "2026-03-09T13:00Z",
                "2026-03-12T19:00Z",
                "2026-03-16T13:00Z"
            ]
        );
    }

    #[test]
    fn recurrence_id_move_a_instancia() {
        let exceptions = vec![SeriesException {
            // A instância de 09/03 (09:00 EDT = 13:00Z) foi movida para 10/03 às 16:00Z.
            recurrence_id: utc(2026, 3, 9, 13, 0),
            kind: ExceptionKind::Replaced {
                start: utc(2026, 3, 10, 16, 0),
                end: utc(2026, 3, 10, 17, 30),
            },
        }];
        let exp = expander()
            .expand(
                &weekly_ny(),
                &exceptions,
                utc(2026, 3, 1, 0, 0),
                utc(2026, 3, 17, 0, 0),
            )
            .unwrap();
        assert_eq!(
            starts(&exp),
            vec![
                "2026-03-02T14:00Z",
                "2026-03-10T16:00Z",
                "2026-03-16T13:00Z"
            ]
        );
        let moved = &exp.occurrences[1];
        assert_eq!(moved.anchor, utc(2026, 3, 9, 13, 0));
        assert_eq!(moved.exception, Some(0));
        assert_eq!(moved.end, utc(2026, 3, 10, 17, 30));
    }

    #[test]
    fn instancia_movida_para_dentro_da_janela_aparece_mesmo_com_o_original_fora() {
        let exceptions = vec![SeriesException {
            recurrence_id: utc(2026, 3, 2, 14, 0),
            kind: ExceptionKind::Replaced {
                start: utc(2026, 3, 9, 20, 0),
                end: utc(2026, 3, 9, 21, 0),
            },
        }];
        // Janela só cobre a tarde de 09/03 (depois da instância regular das 13:00Z): o original (02/03) está
        // fora, a movida (09/03 20:00Z) está dentro.
        let exp = expander()
            .expand(
                &weekly_ny(),
                &exceptions,
                utc(2026, 3, 9, 15, 0),
                utc(2026, 3, 10, 0, 0),
            )
            .unwrap();
        assert_eq!(starts(&exp), vec!["2026-03-09T20:00Z"]);
    }

    #[test]
    fn recurrence_id_cancelado_oculta_a_ocorrencia() {
        let exceptions = vec![SeriesException {
            recurrence_id: utc(2026, 3, 16, 13, 0),
            kind: ExceptionKind::Cancelled,
        }];
        let exp = expander()
            .expand(
                &weekly_ny(),
                &exceptions,
                utc(2026, 3, 1, 0, 0),
                utc(2026, 3, 24, 0, 0),
            )
            .unwrap();
        assert_eq!(
            starts(&exp),
            vec![
                "2026-03-02T14:00Z",
                "2026-03-09T13:00Z",
                "2026-03-23T13:00Z"
            ]
        );
    }

    #[test]
    fn until_so_com_data_vale_ate_o_fim_do_dia_local() {
        let mut series = weekly_ny();
        series.rrule_lines = vec!["RRULE:FREQ=WEEKLY;BYDAY=MO;UNTIL=20260309".to_owned()];
        let exp = expander()
            .expand(&series, &[], utc(2026, 3, 1, 0, 0), utc(2026, 4, 30, 0, 0))
            .unwrap();
        assert_eq!(starts(&exp), vec!["2026-03-02T14:00Z", "2026-03-09T13:00Z"]);
    }

    #[test]
    fn dia_inteiro_usa_o_fuso_padrao_do_usuario() {
        let series = SeriesInput {
            dtstart: EventTime::Date(NaiveDate::from_ymd_opt(2026, 3, 2).unwrap()),
            duration: Duration::days(1),
            rrule_lines: vec!["FREQ=DAILY;COUNT=2".to_owned()],
            rdates: vec![],
            exdates: vec![],
        };
        let exp = expander()
            .expand(&series, &[], utc(2026, 3, 1, 0, 0), utc(2026, 3, 10, 0, 0))
            .unwrap();
        // Meia-noite em São Paulo (UTC-3).
        assert_eq!(starts(&exp), vec!["2026-03-02T03:00Z", "2026-03-03T03:00Z"]);
    }

    #[test]
    fn sem_rrule_so_o_dtstart_e_filtrado_pela_janela() {
        let series = SeriesInput {
            dtstart: ny(2026, 3, 2, 9, 0),
            duration: Duration::hours(1),
            rrule_lines: vec![],
            rdates: vec![],
            exdates: vec![],
        };
        let dentro = expander()
            .expand(&series, &[], utc(2026, 3, 2, 0, 0), utc(2026, 3, 3, 0, 0))
            .unwrap();
        assert_eq!(dentro.occurrences.len(), 1);
        let fora = expander()
            .expand(&series, &[], utc(2026, 4, 1, 0, 0), utc(2026, 4, 2, 0, 0))
            .unwrap();
        assert!(fora.occurrences.is_empty());
    }

    #[test]
    fn serie_infinita_respeita_o_teto_defensivo() {
        let series = SeriesInput {
            dtstart: EventTime::Utc(utc(2026, 1, 1, 10, 0)),
            duration: Duration::minutes(15),
            rrule_lines: vec!["FREQ=MINUTELY".to_owned()],
            rdates: vec![],
            exdates: vec![],
        };
        let exp = RecurrenceExpander::new(Tz::UTC)
            .with_max_occurrences(100)
            .expand(&series, &[], utc(2026, 1, 1, 0, 0), utc(2026, 6, 1, 0, 0))
            .unwrap();
        assert!(exp.truncated);
        assert_eq!(exp.occurrences.len(), 100);
    }

    #[test]
    fn rrule_invalida_devolve_erro_de_parse() {
        let mut series = weekly_ny();
        series.rrule_lines = vec!["FREQ=QUANDO_DER".to_owned()];
        let err = expander()
            .expand(&series, &[], utc(2026, 3, 1, 0, 0), utc(2026, 3, 24, 0, 0))
            .unwrap_err();
        assert!(matches!(err, CalendarError::Parse(_)));
    }
}
