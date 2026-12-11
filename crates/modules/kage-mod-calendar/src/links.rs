//! Extrator determinístico de links de reunião (RFC 05 §3.4).
//!
//! Ordem de prioridade: campos estruturados (confiança 100) > `location` (85) > corpo/notas (75).
//! Convites corporativos embrulham URLs em HTML e em *redirectors* (Safe Links, Google, Proofpoint);
//! o extrator desembrulha, rejeita qualquer esquema que não seja `https://` (`zoommtg://` e `msteams://` só
//! viram o `https://` equivalente para identificar a plataforma e nunca são executados) e remove parâmetros
//! de rastreio. Nenhuma rede é usada.

use regex::Regex;
use std::sync::LazyLock;
use url::Url;

use crate::{MeetingLink, MeetingPlatform};

const CONF_STRUCTURED: u8 = 100;
const CONF_LOCATION: u8 = 85;
const CONF_NOTES: u8 = 75;

/// Profundidade máxima de desembrulho de redirectors (evita laços em URLs hostis).
const MAX_UNWRAP_DEPTH: usize = 3;

/// Textos onde procurar links. Os campos estruturados já vêm como URLs; os demais são texto livre ou HTML.
#[derive(Debug, Clone, Default)]
pub struct LinkSources {
    /// Campos nativos de conferência (`CONFERENCE`, `X-GOOGLE-CONFERENCE`, `conferenceData`, `joinUrl`…).
    /// Aceitam qualquer `https://`: o que não for plataforma conhecida vira `CustomConference`.
    pub structured: Vec<String>,
    pub location: Option<String>,
    /// `description`/`notes`, em texto ou HTML (inclusive `X-ALT-DESC`).
    pub notes: Vec<String>,
}

pub struct MeetingLinkExtractor;

impl MeetingLinkExtractor {
    /// Todos os links encontrados, ordenados por confiança (decrescente) e, em empate, pela ordem de
    /// aparição. URLs repetidas (após normalização) aparecem uma vez, com a maior confiança.
    pub fn extract(sources: &LinkSources) -> Vec<MeetingLink> {
        let mut found: Vec<MeetingLink> = Vec::new();

        for raw in &sources.structured {
            if let Some((url, platform)) = normalize_url(raw) {
                let platform = platform.unwrap_or(MeetingPlatform::CustomConference);
                push_unique(&mut found, url, platform, CONF_STRUCTURED);
            }
        }
        if let Some(location) = &sources.location {
            collect_from_text(location, CONF_LOCATION, &mut found);
        }
        for notes in &sources.notes {
            collect_from_text(notes, CONF_NOTES, &mut found);
        }

        // Ordenação estável: preserva a ordem de aparição dentro da mesma confiança.
        found.sort_by_key(|link| std::cmp::Reverse(link.confidence));
        found
    }

    /// O melhor link (primeiro da lista de [`extract`](Self::extract)).
    pub fn best(sources: &LinkSources) -> Option<MeetingLink> {
        Self::extract(sources).into_iter().next()
    }

    /// Normaliza uma URL isolada e devolve-a só se for de uma plataforma de reunião conhecida.
    pub fn identify(raw_url: &str, confidence: u8) -> Option<MeetingLink> {
        let (url, platform) = normalize_url(raw_url)?;
        platform.map(|platform| MeetingLink {
            url,
            platform,
            confidence,
        })
    }
}

fn push_unique(
    found: &mut Vec<MeetingLink>,
    url: String,
    platform: MeetingPlatform,
    confidence: u8,
) {
    if found.iter().any(|link| link.url == url) {
        return;
    }
    found.push(MeetingLink {
        url,
        platform,
        confidence,
    });
}

fn collect_from_text(text: &str, confidence: u8, found: &mut Vec<MeetingLink>) {
    let (plain, hrefs) = html_to_text(text);
    // `href` primeiro: em convites HTML o botão "Participar" é o link canônico; o texto repete a URL.
    let candidates = hrefs.into_iter().chain(
        URL_CANDIDATE
            .find_iter(&plain)
            .map(|m| m.as_str().to_owned()),
    );
    for candidate in candidates {
        let candidate = trim_trailing_punctuation(&candidate);
        if let Some((url, Some(platform))) = normalize_url(candidate) {
            push_unique(found, url, platform, confidence);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// HTML → texto
// ---------------------------------------------------------------------------------------------

static URL_CANDIDATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:https?|zoommtg|msteams)://[^\s<>"'`\\]+"#).expect("regex de URL válida")
});

static HREF_ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)\bhref\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#)
        .expect("regex de href válida")
});

static HTML_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<(/?)([a-zA-Z][a-zA-Z0-9]*)([^>]*)>").expect("regex de tag válida")
});

/// Converte HTML em texto simples e devolve também os `href` das tags `<a>` (já sem entidades HTML).
/// Texto sem HTML passa intacto. `<script>` e `<style>` são descartados com o conteúdo.
fn html_to_text(input: &str) -> (String, Vec<String>) {
    if !input.contains('<') {
        return (input.to_owned(), Vec::new());
    }
    let mut hrefs = Vec::new();
    for tag in HTML_TAG.captures_iter(input) {
        let closing = &tag[1];
        let name = tag[2].to_ascii_lowercase();
        if closing.is_empty() && name == "a" {
            if let Some(attr) = HREF_ATTR.captures(&tag[3]) {
                let value = attr
                    .get(1)
                    .or_else(|| attr.get(2))
                    .or_else(|| attr.get(3))
                    .map_or("", |m| m.as_str());
                hrefs.push(decode_entities(value));
            }
        }
    }

    let without_blocks = strip_element(&strip_element(input, "script"), "style");
    let mut text = String::with_capacity(without_blocks.len());
    let mut last = 0;
    for tag in HTML_TAG.captures_iter(&without_blocks) {
        let whole = tag.get(0).expect("grupo 0 sempre existe");
        text.push_str(&without_blocks[last..whole.start()]);
        let name = tag[2].to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3"
        ) {
            text.push('\n');
        } else {
            text.push(' ');
        }
        last = whole.end();
    }
    text.push_str(&without_blocks[last..]);
    (decode_entities(&text), hrefs)
}

fn strip_element(input: &str, element: &str) -> String {
    let pattern = format!(r"(?is)<{element}\b.*?</{element}\s*>");
    match Regex::new(&pattern) {
        Ok(re) => re.replace_all(input, " ").into_owned(),
        Err(_) => input.to_owned(),
    }
}

fn decode_entities(input: &str) -> String {
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"&(#x[0-9a-fA-F]+|#[0-9]+|[a-zA-Z]+);").expect("regex de entidade válida")
    });
    ENTITY
        .replace_all(input, |caps: &regex::Captures<'_>| {
            let entity = &caps[1];
            let decoded = if let Some(hex) = entity.strip_prefix("#x") {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(dec) = entity.strip_prefix('#') {
                dec.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    _ => None,
                }
            };
            decoded.map_or_else(|| caps[0].to_owned(), |c| c.to_string())
        })
        .into_owned()
}

fn trim_trailing_punctuation(candidate: &str) -> &str {
    candidate.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}', '>'])
}

// ---------------------------------------------------------------------------------------------
// Desembrulho + normalização
// ---------------------------------------------------------------------------------------------

/// Parâmetros de rastreio removidos de qualquer URL de reunião.
fn is_tracking_param(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.starts_with("utm_")
        || matches!(
            key.as_str(),
            "fbclid"
                | "gclid"
                | "msclkid"
                | "mc_cid"
                | "mc_eid"
                | "mkt_tok"
                | "_hsenc"
                | "_hsmi"
                | "ref"
                | "from"
        )
}

/// Desembrulha, valida o esquema e normaliza. Devolve `(url_normalizada, plataforma_conhecida)`;
/// `None` se a URL é inválida ou não é `https://`.
fn normalize_url(raw: &str) -> Option<(String, Option<MeetingPlatform>)> {
    let mut current = raw.trim().to_owned();
    for _ in 0..=MAX_UNWRAP_DEPTH {
        match unwrap_redirector(&current) {
            Some(inner) => current = inner,
            None => break,
        }
    }
    let https = to_https(&current)?;
    let mut parsed = Url::parse(&https).ok()?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() {
        return None;
    }
    parsed.set_fragment(None);
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);

    let platform = detect_platform(parsed.as_str());
    // O Meet não precisa de query (`authuser`, `hs`, `pli`…); nas demais só se tira o rastreio.
    let cleaned_query = match platform {
        Some(MeetingPlatform::GoogleMeet) => None,
        _ => parsed.query().map(strip_tracking).filter(|q| !q.is_empty()),
    };
    parsed.set_query(cleaned_query.as_deref());
    Some((parsed.to_string(), platform))
}

fn strip_tracking(query: &str) -> String {
    query
        .split('&')
        .filter(|segment| {
            let key = segment.split('=').next().unwrap_or("");
            !key.is_empty() && !is_tracking_param(key)
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// `zoommtg://` e `msteams://` viram o `https://` equivalente (só para identificar a plataforma);
/// `https://` passa; qualquer outro esquema (`javascript:`, `file:`, `data:`, `http:`) é rejeitado.
fn to_https(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Some(url.to_owned());
    }
    if lower.starts_with("msteams://") {
        return Some(format!("https://{}", &url["msteams://".len()..]));
    }
    if lower.starts_with("zoommtg://") {
        let parsed = Url::parse(url).ok()?;
        let host = parsed.host_str()?;
        let confno = parsed
            .query_pairs()
            .find(|(k, _)| k == "confno")?
            .1
            .into_owned();
        if confno.is_empty() || !confno.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        let mut out = format!("https://{host}/j/{confno}");
        if let Some((_, pwd)) = parsed.query_pairs().find(|(k, _)| k == "pwd") {
            out.push_str("?pwd=");
            out.push_str(&pwd);
        }
        return Some(out);
    }
    None
}

/// Desembrulha um nível de *redirector* conhecido; `None` se a URL não é um redirector.
fn unwrap_redirector(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let param = |name: &str| {
        parsed
            .query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };

    if host == "safelinks.protection.outlook.com"
        || host.ends_with(".safelinks.protection.outlook.com")
    {
        return param("url");
    }
    if (host == "google.com" || host == "www.google.com") && parsed.path() == "/url" {
        return param("q").or_else(|| param("url"));
    }
    if host == "urldefense.proofpoint.com" {
        let path = parsed.path();
        if path.starts_with("/v2/url") {
            return param("u").map(|u| decode_proofpoint_v2(&u));
        }
        if path.starts_with("/v1/url") {
            return param("u");
        }
    }
    if host == "urldefense.com" && parsed.path().starts_with("/v3/") {
        // `/v3/__<url>__;!!<token>$`
        let rest = raw.split("/v3/__").nth(1)?;
        let end = rest.find("__;")?;
        return Some(rest[..end].to_owned());
    }
    None
}

/// Proofpoint v2 codifica `/` como `_` e bytes especiais como `-XX` (hexadecimal).
fn decode_proofpoint_v2(encoded: &str) -> String {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'_' => out.push(b'/'),
            b'-' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 2;
                    }
                    Err(_) => out.push(b'-'),
                }
            }
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------------------------
// Catálogo de plataformas (RFC 05 §3.4)
// ---------------------------------------------------------------------------------------------

static MEET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https://meet\.google\.com/([a-z]{3}-[a-z]{4}-[a-z]{3})(?:[/?#]|$)")
        .expect("regex Meet")
});
// A RFC cita `zoom.gov`, que não existe: o domínio governamental real é `zoomgov.com`.
static ZOOM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^https://(?:[a-z0-9-]+\.)?(zoom\.(?:us|com|com\.cn|de)|zoomgov\.com)/(?:j|w|my)/([0-9]+|[a-z0-9._-]+)",
    )
    .expect("regex Zoom")
});
static TEAMS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)^https://teams\.(?:microsoft|live)\.com/(?:l/meetup-join|meet)/[^\s"<>]+"#)
        .expect("regex Teams")
});
static WEBEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)^https://(?:[a-z0-9-]+\.)?webex\.com/(?:meet|join|wbxmjs/joinservice)/[^\s"<>]+"#,
    )
    .expect("regex Webex")
});
static SLACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https://app\.slack\.com/huddle/(T[A-Z0-9]+)/(C[A-Z0-9]+)")
        .expect("regex Slack")
});
static WHEREBY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https://whereby\.com/([a-zA-Z0-9_-]+)").expect("regex Whereby")
});
static AROUND: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https://meet\.around\.co/([a-zA-Z0-9_-]+)").expect("regex Around")
});

fn detect_platform(url: &str) -> Option<MeetingPlatform> {
    if MEET.is_match(url) {
        Some(MeetingPlatform::GoogleMeet)
    } else if ZOOM.is_match(url) {
        Some(MeetingPlatform::Zoom)
    } else if TEAMS.is_match(url) {
        Some(MeetingPlatform::MicrosoftTeams)
    } else if WEBEX.is_match(url) {
        Some(MeetingPlatform::Webex)
    } else if SLACK.is_match(url) {
        Some(MeetingPlatform::SlackHuddle)
    } else if WHEREBY.is_match(url) {
        Some(MeetingPlatform::Whereby)
    } else if AROUND.is_match(url) {
        Some(MeetingPlatform::Around)
    } else {
        None
    }
}

/// Chave canônica da conferência, usada na Chave 2 da deduplicação (RFC 05 §3.5).
///
/// - Zoom: `(domínio, id da reunião)` — o subdomínio corporativo e o `pwd` não entram;
/// - Meet: o código `abc-defg-hij`; Slack: `(workspace, canal)`; Whereby/Around: o slug da sala;
/// - Teams: o caminho decodificado em minúsculas, sem a query;
/// - demais: `host + caminho` em minúsculas.
pub fn canonical_meeting_key(url: &str) -> String {
    let normalized = normalize_url(url).map_or_else(|| url.trim().to_owned(), |(u, _)| u);
    let lower = |s: &str| s.to_ascii_lowercase();
    if let Some(c) = MEET.captures(&normalized) {
        return format!("meet:{}", lower(&c[1]));
    }
    if let Some(c) = ZOOM.captures(&normalized) {
        return format!("zoom:{}:{}", lower(&c[1]), lower(&c[2]));
    }
    if let Some(c) = SLACK.captures(&normalized) {
        return format!("slack:{}:{}", lower(&c[1]), lower(&c[2]));
    }
    if let Some(c) = WHEREBY.captures(&normalized) {
        return format!("whereby:{}", lower(&c[1]));
    }
    if let Some(c) = AROUND.captures(&normalized) {
        return format!("around:{}", lower(&c[1]));
    }
    match Url::parse(&normalized) {
        Ok(parsed) => {
            let path = percent_decode(parsed.path());
            let host = parsed.host_str().unwrap_or("");
            if TEAMS.is_match(&normalized) {
                format!("teams:{}", lower(&path))
            } else if WEBEX.is_match(&normalized) {
                format!("webex:{}{}", lower(host), lower(&path))
            } else {
                format!("url:{}{}", lower(host), lower(&path))
            }
        }
        Err(_) => format!("raw:{}", lower(&normalized)),
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(Ok(byte)) = input
                .get(i + 1..i + 3)
                .map(|hex| u8::from_str_radix(hex, 16))
            {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes(text: &str) -> LinkSources {
        LinkSources {
            notes: vec![text.to_owned()],
            ..LinkSources::default()
        }
    }

    fn first(text: &str) -> MeetingLink {
        MeetingLinkExtractor::best(&notes(text)).expect("deveria achar um link")
    }

    #[test]
    fn reconhece_as_cinco_plataformas_principais() {
        let meet = first("Entre: https://meet.google.com/abc-defg-hij?authuser=0&hs=122");
        assert_eq!(meet.platform, MeetingPlatform::GoogleMeet);
        assert_eq!(meet.url, "https://meet.google.com/abc-defg-hij");

        let zoom = first("Zoom: https://empresa.zoom.us/j/123456789?pwd=abc123&from=addon");
        assert_eq!(zoom.platform, MeetingPlatform::Zoom);
        assert_eq!(zoom.url, "https://empresa.zoom.us/j/123456789?pwd=abc123");

        let teams = first("https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc%40thread.v2/0?context=%7b%22Tid%22%3a%22x%22%7d");
        assert_eq!(teams.platform, MeetingPlatform::MicrosoftTeams);

        let webex = first("https://empresa.webex.com/meet/fulano");
        assert_eq!(webex.platform, MeetingPlatform::Webex);

        let whereby = first("sala: https://whereby.com/minha-sala.");
        assert_eq!(whereby.platform, MeetingPlatform::Whereby);
        assert_eq!(whereby.url, "https://whereby.com/minha-sala");
    }

    #[test]
    fn reconhece_slack_huddle_e_around() {
        assert_eq!(
            first("https://app.slack.com/huddle/T0123ABC/C0456DEF").platform,
            MeetingPlatform::SlackHuddle
        );
        assert_eq!(
            first("https://meet.around.co/sala-x").platform,
            MeetingPlatform::Around
        );
    }

    #[test]
    fn ignora_meet_new_e_links_que_nao_sao_reuniao() {
        assert!(MeetingLinkExtractor::extract(&notes("https://meet.google.com/new")).is_empty());
        assert!(MeetingLinkExtractor::extract(&notes("https://example.com/pagina")).is_empty());
    }

    #[test]
    fn remove_parametros_de_rastreio() {
        let link = first("https://teams.microsoft.com/meet/123456?utm_source=x&p=abc&fbclid=zzz");
        assert_eq!(link.url, "https://teams.microsoft.com/meet/123456?p=abc");
        let zoom = first("https://zoom.us/j/987654321?utm_campaign=a&utm_medium=b");
        assert_eq!(zoom.url, "https://zoom.us/j/987654321");
    }

    #[test]
    fn desembrulha_safelinks_e_google_redirect() {
        let safe = first(
            "https://nam12.safelinks.protection.outlook.com/?url=https%3A%2F%2Fteams.microsoft.com%2Fl%2Fmeetup-join%2F19%253ameeting_x%2540thread.v2%2F0&data=05%7C01&sdata=abc",
        );
        assert_eq!(safe.platform, MeetingPlatform::MicrosoftTeams);
        assert!(safe
            .url
            .starts_with("https://teams.microsoft.com/l/meetup-join/"));

        let google =
            first("https://www.google.com/url?q=https%3A%2F%2Fmeet.google.com%2Faaa-bbbb-ccc&sa=D");
        assert_eq!(google.url, "https://meet.google.com/aaa-bbbb-ccc");

        let proof =
            first("https://urldefense.proofpoint.com/v2/url?u=https-3A__zoom.us_j_111222333&d=x");
        assert_eq!(proof.platform, MeetingPlatform::Zoom);
        assert_eq!(proof.url, "https://zoom.us/j/111222333");
    }

    #[test]
    fn rejeita_esquemas_perigosos() {
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<a>",
            "http://meet.google.com/abc-defg-hij",
        ] {
            assert!(
                MeetingLinkExtractor::extract(&LinkSources {
                    structured: vec![bad.to_owned()],
                    notes: vec![bad.to_owned()],
                    location: Some(bad.to_owned()),
                })
                .is_empty(),
                "{bad} deveria ser rejeitado"
            );
        }
        // Um redirector que embrulha `javascript:` também não vaza nada.
        assert!(MeetingLinkExtractor::extract(&notes(
            "https://www.google.com/url?q=javascript%3Aalert(1)"
        ))
        .is_empty());
    }

    #[test]
    fn zoommtg_e_msteams_viram_https_equivalente() {
        let zoom = first("zoommtg://zoom.us/join?confno=123456789&pwd=segredo&zc=0");
        assert_eq!(zoom.platform, MeetingPlatform::Zoom);
        assert_eq!(zoom.url, "https://zoom.us/j/123456789?pwd=segredo");

        let teams =
            first("msteams://teams.microsoft.com/l/meetup-join/19%3ameeting_a%40thread.v2/0");
        assert_eq!(teams.platform, MeetingPlatform::MicrosoftTeams);
        assert!(teams
            .url
            .starts_with("https://teams.microsoft.com/l/meetup-join/"));
    }

    #[test]
    fn extrai_de_html_href_e_entidades() {
        let html = r#"<html><body><p>Participe:</p>
            <a href="https://nam.safelinks.protection.outlook.com/?url=https%3A%2F%2Fteams.microsoft.com%2Fl%2Fmeetup-join%2F19%253ameeting_z%2540thread.v2%2F0%3Fcontext%3D%257b%2522Tid%2522%257d&amp;data=05">Participar da reunião</a>
            <script>var u = "https://zoom.us/j/999";</script></body></html>"#;
        let links = MeetingLinkExtractor::extract(&notes(html));
        assert_eq!(links.len(), 1, "script não conta: {links:?}");
        assert_eq!(links[0].platform, MeetingPlatform::MicrosoftTeams);
        assert_eq!(links[0].confidence, CONF_NOTES);
    }

    #[test]
    fn prioridade_estruturado_depois_location_depois_notas() {
        let sources = LinkSources {
            structured: vec!["https://meet.google.com/aaa-bbbb-ccc".to_owned()],
            location: Some("https://zoom.us/j/111".to_owned()),
            notes: vec!["https://empresa.webex.com/meet/x".to_owned()],
        };
        let links = MeetingLinkExtractor::extract(&sources);
        let platforms: Vec<_> = links.iter().map(|l| l.platform).collect();
        assert_eq!(
            platforms,
            vec![
                MeetingPlatform::GoogleMeet,
                MeetingPlatform::Zoom,
                MeetingPlatform::Webex
            ]
        );
        let confs: Vec<_> = links.iter().map(|l| l.confidence).collect();
        assert_eq!(confs, vec![100, 85, 75]);
    }

    #[test]
    fn mesma_url_em_varios_campos_aparece_uma_vez_com_a_maior_confianca() {
        let sources = LinkSources {
            structured: vec!["https://meet.google.com/aaa-bbbb-ccc?authuser=1".to_owned()],
            location: Some("https://meet.google.com/aaa-bbbb-ccc".to_owned()),
            notes: vec!["https://meet.google.com/aaa-bbbb-ccc".to_owned()],
        };
        let links = MeetingLinkExtractor::extract(&sources);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].confidence, 100);
    }

    #[test]
    fn estruturado_desconhecido_vira_conferencia_customizada() {
        let sources = LinkSources {
            structured: vec!["https://sala.interna.example.com/r/42".to_owned()],
            ..LinkSources::default()
        };
        let best = MeetingLinkExtractor::best(&sources).unwrap();
        assert_eq!(best.platform, MeetingPlatform::CustomConference);
    }

    #[test]
    fn chave_canonica_ignora_subdominio_pwd_e_query() {
        let a = canonical_meeting_key("https://empresa.zoom.us/j/123456789?pwd=abc");
        let b = canonical_meeting_key("https://zoom.us/j/123456789");
        assert_eq!(a, b);
        assert_eq!(
            canonical_meeting_key("https://meet.google.com/aaa-bbbb-ccc?authuser=2"),
            canonical_meeting_key("https://meet.google.com/AAA-BBBB-CCC")
        );
        assert_ne!(
            canonical_meeting_key("https://zoom.us/j/1"),
            canonical_meeting_key("https://zoom.us/j/2")
        );
    }
}
