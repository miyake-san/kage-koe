//! Núcleo HTTP comum aos clientes: validação da configuração, leitura da chave no cofre, POST
//! JSON com teto de resposta, classificação de erros e redação de segredos.

use std::net::IpAddr;
use std::time::Duration;

use kage_core_bus::{RedactedSecret, SecretKey, SecretVault, VaultError};
use kage_core_router::{parse_retry_after, ProviderFailure};
use reqwest::header::{HeaderMap, HeaderValue, CONTENT_TYPE, RETRY_AFTER};
use reqwest::Url;
use zeroize::Zeroizing;

use crate::{LlmConfigError, LlmEndpoint, MAX_RESPONSE_BYTES};

/// Tamanho máximo do trecho do corpo de erro copiado para a mensagem.
const ERROR_SNIPPET_CHARS: usize = 300;

/// Marcador que substitui a chave em qualquer mensagem.
pub(crate) const REDACTED: &str = "[REDACTED]";

pub(crate) struct HttpCore {
    pub(crate) endpoint: LlmEndpoint,
    base: Url,
    loopback: bool,
    client: reqwest::Client,
    secret_name: Option<String>,
}

impl std::fmt::Debug for HttpCore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Só configuração pública: o cliente nunca guarda a chave.
        f.debug_struct("HttpCore")
            .field("provider_id", &self.endpoint.provider_id)
            .field("base_url", &self.base.as_str())
            .field("model", &self.endpoint.model)
            .field("secret_name", &self.secret_name)
            .field("timeout_ms", &self.endpoint.timeout_ms)
            .finish()
    }
}

impl HttpCore {
    /// Valida `endpoint` e cria o cliente HTTP. `default_secret` é o nome da chave no cofre
    /// quando a configuração não informa outro (`None` = provedor sem chave).
    pub(crate) fn new(
        endpoint: LlmEndpoint,
        default_secret: Option<&str>,
    ) -> Result<Self, LlmConfigError> {
        if endpoint.provider_id.trim().is_empty() {
            return Err(LlmConfigError::MissingField("provider_id"));
        }
        if endpoint.model.trim().is_empty() {
            return Err(LlmConfigError::MissingField("model"));
        }
        if endpoint.base_url.trim().is_empty() {
            return Err(LlmConfigError::MissingField("base_url"));
        }
        if endpoint.timeout_ms == 0 {
            return Err(LlmConfigError::MissingField("timeout_ms"));
        }
        let base = Url::parse(endpoint.base_url.trim())
            .map_err(|e| LlmConfigError::InvalidBaseUrl(e.to_string()))?;
        if !matches!(base.scheme(), "http" | "https") {
            return Err(LlmConfigError::InvalidBaseUrl(format!(
                "esquema `{}` não suportado (use http ou https)",
                base.scheme()
            )));
        }
        if !base.username().is_empty() || base.password().is_some() {
            return Err(LlmConfigError::InvalidBaseUrl(
                "credenciais na URL não são aceitas; guarde a chave no cofre".into(),
            ));
        }
        if base.host_str().is_none() || base.cannot_be_a_base() {
            return Err(LlmConfigError::InvalidBaseUrl("URL sem host".into()));
        }
        // Consulta (`?key=…`) ou fragmento na base: segredo fora do cofre ou URL mal montada.
        if base.query().is_some() || base.fragment().is_some() {
            return Err(LlmConfigError::InvalidBaseUrl(
                "a URL base não aceita consulta (`?…`) nem fragmento (`#…`)".into(),
            ));
        }
        let loopback = is_loopback(&base);

        let secret_name = default_secret.map(|default| {
            endpoint
                .secret_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| default.to_string())
        });
        // Cliente com chave fora do loopback: só HTTPS, para a chave nunca trafegar em claro
        // (nem ficar visível a um proxy HTTP).
        if secret_name.is_some() && !loopback && base.scheme() != "https" {
            return Err(LlmConfigError::InvalidBaseUrl(
                "provedor com chave exige https fora do loopback".into(),
            ));
        }

        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_millis(endpoint.timeout_ms))
            // Redirecionamento desligado: o cabeçalho com a chave nunca segue para outro host.
            .redirect(reqwest::redirect::Policy::none());
        if loopback {
            // Tráfego local não passa por proxy (nem sai da máquina por ele).
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|e| LlmConfigError::Http(e.without_url().to_string()))?;
        Ok(Self {
            endpoint,
            base,
            loopback,
            client,
            secret_name,
        })
    }

    pub(crate) fn provider_id(&self) -> &str {
        &self.endpoint.provider_id
    }

    pub(crate) fn model(&self) -> &str {
        &self.endpoint.model
    }

    /// `true` quando o host da URL base é de loopback (`localhost`, `127.0.0.0/8`, `::1`).
    pub(crate) fn is_loopback(&self) -> bool {
        self.loopback
    }

    /// URL base + segmentos de caminho (cada segmento é codificado; `/` dentro dele vira `%2F`).
    pub(crate) fn url(&self, segments: &[&str]) -> Url {
        let mut url = self.base.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().extend(segments);
        }
        url
    }

    /// Lê a chave do cofre (a cada chamada). Ausente, cofre bloqueado ou falha do backend →
    /// `Auth` (sem retry: um retry reabriria o pedido de acesso do Keychain). A chave volta sem
    /// espaços nas pontas (quebra de linha colada no Keychain).
    pub(crate) async fn api_key(
        &self,
        vault: &dyn SecretVault,
    ) -> Result<RedactedSecret, ProviderFailure> {
        let Some(name) = self.secret_name.as_deref() else {
            return Err(ProviderFailure::Auth(format!(
                "{}: provedor sem chave configurada",
                self.provider_id()
            )));
        };
        let key = SecretKey::LlmApiKey(name.to_string());
        let secret = match vault.get(&key).await {
            Ok(secret) => secret,
            Err(VaultError::NotFound(_)) => {
                return Err(ProviderFailure::Auth(format!(
                    "{}: chave `{}` ausente no cofre",
                    self.provider_id(),
                    key.account_name()
                )))
            }
            Err(VaultError::Locked) => {
                return Err(ProviderFailure::Auth(format!(
                    "{}: cofre bloqueado; desbloqueie para ler `{}`",
                    self.provider_id(),
                    key.account_name()
                )))
            }
            // O texto do backend não é repassado: só a conta, que não é segredo.
            Err(VaultError::Backend(_)) => {
                return Err(ProviderFailure::Auth(format!(
                    "{}: falha do backend do cofre ao ler `{}`",
                    self.provider_id(),
                    key.account_name()
                )))
            }
        };
        let trimmed = secret.expose().trim();
        if trimmed.is_empty() {
            return Err(ProviderFailure::Auth(format!(
                "{}: chave `{}` vazia no cofre",
                self.provider_id(),
                key.account_name()
            )));
        }
        if trimmed.len() == secret.expose().len() {
            return Ok(secret);
        }
        // A cópia aparada também é zerada no `Drop` (`RedactedSecret` usa `Zeroizing`).
        Ok(RedactedSecret::new(trimmed.to_string()))
    }

    /// Cabeçalho sensível com o valor da chave (`prefix` + chave), sem nunca citar o valor.
    pub(crate) fn secret_header(
        &self,
        prefix: &str,
        secret: &RedactedSecret,
    ) -> Result<HeaderValue, ProviderFailure> {
        // A `String` temporária com a chave é zerada ao sair do escopo.
        let raw = Zeroizing::new(format!("{prefix}{}", secret.expose()));
        let mut value = HeaderValue::from_str(raw.as_str()).map_err(|_| {
            ProviderFailure::Auth(format!(
                "{}: a chave do cofre tem caracteres inválidos para um cabeçalho HTTP",
                self.provider_id()
            ))
        })?;
        value.set_sensitive(true);
        Ok(value)
    }

    /// POST de `body` (JSON) em `url`. Devolve o corpo de uma resposta 2xx; os demais status
    /// passam por `ProviderFailure::from_http_status`. `secret` é removido de toda mensagem.
    pub(crate) async fn post_json(
        &self,
        url: Url,
        mut headers: HeaderMap,
        body: &serde_json::Value,
        secret: Option<&RedactedSecret>,
    ) -> Result<Vec<u8>, ProviderFailure> {
        let payload = serde_json::to_vec(body).map_err(|e| {
            ProviderFailure::InvalidRequest(format!("{}: corpo JSON: {e}", self.provider_id()))
        })?;
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let mut response = self
            .client
            .post(url)
            .headers(headers)
            .body(payload)
            .send()
            .await
            .map_err(|e| self.transport_failure(e, secret))?;

        let status = response.status();
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_retry_after);

        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| self.transport_failure(e, secret))?
        {
            if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(ProviderFailure::Transient(format!(
                    "{}: resposta acima de {MAX_RESPONSE_BYTES} bytes",
                    self.provider_id()
                )));
            }
            bytes.extend_from_slice(&chunk);
        }

        if status.is_success() {
            return Ok(bytes);
        }
        let snippet = snippet(&String::from_utf8_lossy(&bytes), secret);
        Err(ProviderFailure::from_http_status(
            status.as_u16(),
            retry_after,
            format!(
                "{}: HTTP {}: {snippet}",
                self.provider_id(),
                status.as_u16()
            ),
        ))
    }

    /// Resposta 2xx que não pôde ser interpretada: erro transitório (failover), nunca pânico.
    pub(crate) fn malformed(&self, what: &str, secret: Option<&RedactedSecret>) -> ProviderFailure {
        ProviderFailure::Transient(redact(
            &format!("{}: resposta malformada: {what}", self.provider_id()),
            secret,
        ))
    }

    fn transport_failure(
        &self,
        err: reqwest::Error,
        secret: Option<&RedactedSecret>,
    ) -> ProviderFailure {
        // `without_url`: a mensagem não carrega a URL (nem consulta, nem caminho).
        let timeout = err.is_timeout();
        let builder = err.is_builder();
        let detail = redact(&error_chain(&err.without_url()), secret);
        if builder {
            ProviderFailure::InvalidRequest(format!(
                "{}: pedido inválido: {detail}",
                self.provider_id()
            ))
        } else if timeout {
            ProviderFailure::Transient(format!("{}: tempo esgotado: {detail}", self.provider_id()))
        } else {
            ProviderFailure::Transient(format!("{}: falha de rede: {detail}", self.provider_id()))
        }
    }
}

fn is_loopback(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    // IPv6 vem entre colchetes em `host_str` (`[::1]`).
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

/// Mensagem de erro com as causas encadeadas (o `Display` do reqwest omite a causa raiz).
fn error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        out.push_str(": ");
        out.push_str(&cause.to_string());
        source = cause.source();
    }
    out
}

/// Substitui o valor do segredo por [`REDACTED`] em `text`.
pub(crate) fn redact(text: &str, secret: Option<&RedactedSecret>) -> String {
    match secret.map(RedactedSecret::expose) {
        Some(raw) if !raw.is_empty() => text.replace(raw, REDACTED),
        _ => text.to_string(),
    }
}

/// Trecho curto, numa linha e sem o segredo, do corpo de uma resposta de erro.
fn snippet(body: &str, secret: Option<&RedactedSecret>) -> String {
    // Redige antes de cortar: um corte no meio da chave não deixa um pedaço dela para trás.
    let redacted = redact(body, secret);
    let one_line: String = redacted
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = one_line.trim();
    let mut out: String = trimmed.chars().take(ERROR_SNIPPET_CHARS).collect();
    if trimmed.chars().count() > ERROR_SNIPPET_CHARS {
        out.push('…');
    }
    if out.is_empty() {
        out.push_str("(corpo vazio)");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core(base: &str) -> Result<HttpCore, LlmConfigError> {
        HttpCore::new(LlmEndpoint::new("p", base, "modelo-falso"), Some("p"))
    }

    #[test]
    fn rejects_missing_fields_and_bad_urls() {
        let empty_model = HttpCore::new(LlmEndpoint::new("p", "http://127.0.0.1:1", " "), None);
        assert_eq!(
            empty_model.unwrap_err(),
            LlmConfigError::MissingField("model")
        );
        let empty_url = HttpCore::new(LlmEndpoint::new("p", "", "m"), None);
        assert_eq!(
            empty_url.unwrap_err(),
            LlmConfigError::MissingField("base_url")
        );
        let empty_id = HttpCore::new(LlmEndpoint::new("", "http://127.0.0.1:1", "m"), None);
        assert_eq!(
            empty_id.unwrap_err(),
            LlmConfigError::MissingField("provider_id")
        );
        assert!(matches!(
            core("ftp://host"),
            Err(LlmConfigError::InvalidBaseUrl(_))
        ));
        assert!(matches!(
            core("not a url"),
            Err(LlmConfigError::InvalidBaseUrl(_))
        ));
        assert!(matches!(
            core("https://user:senha@api.example.invalid"),
            Err(LlmConfigError::InvalidBaseUrl(_))
        ));
        for with_query_or_fragment in [
            "https://api.example.invalid/?key=abc",
            "https://api.example.invalid/v1#x",
            "http://127.0.0.1:1/?key=abc",
        ] {
            assert!(
                matches!(
                    core(with_query_or_fragment),
                    Err(LlmConfigError::InvalidBaseUrl(_))
                ),
                "{with_query_or_fragment}"
            );
        }
    }

    #[test]
    fn keyed_client_requires_https_outside_loopback() {
        // Com chave: http só no loopback.
        for plain in [
            "http://api.example.invalid",
            "http://192.168.0.10:11434",
            "http://10.0.0.5",
        ] {
            assert!(
                matches!(core(plain), Err(LlmConfigError::InvalidBaseUrl(m)) if m.contains("https")),
                "{plain}"
            );
        }
        assert!(core("https://api.example.invalid").is_ok());
        assert!(core("http://127.0.0.1:8080").is_ok());
        assert!(core("http://localhost:8080").is_ok());
        // Sem chave (Ollama), http numa máquina da rede continua aceito.
        let keyless = HttpCore::new(
            LlmEndpoint::new("o", "http://192.168.0.10:11434", "m"),
            None,
        );
        assert!(keyless.is_ok());
    }

    #[test]
    fn url_joins_segments_and_encodes_slashes() {
        let c = core("https://api.example.invalid/api/").unwrap();
        assert_eq!(
            c.url(&["v1", "chat", "completions"]).as_str(),
            "https://api.example.invalid/api/v1/chat/completions"
        );
        assert_eq!(
            c.url(&["models", "a/b:generateContent"]).as_str(),
            "https://api.example.invalid/api/models/a%2Fb:generateContent"
        );
        let root = core("http://127.0.0.1:11434").unwrap();
        assert_eq!(
            root.url(&["api", "chat"]).as_str(),
            "http://127.0.0.1:11434/api/chat"
        );
    }

    #[test]
    fn loopback_detection() {
        assert!(core("http://127.0.0.1:1").unwrap().is_loopback());
        assert!(core("http://localhost:1").unwrap().is_loopback());
        assert!(core("http://[::1]:1").unwrap().is_loopback());
        assert!(!core("https://192.168.0.10:11434").unwrap().is_loopback());
        assert!(!core("https://api.example.invalid").unwrap().is_loopback());
    }

    #[test]
    fn snippet_redacts_before_truncating() {
        let secret = RedactedSecret::new("sk-segredo-123".into());
        let body = format!("{}sk-segredo-123\nfim", "x".repeat(ERROR_SNIPPET_CHARS - 5));
        let s = snippet(&body, Some(&secret));
        assert!(!s.contains("sk-segredo"));
        assert!(
            !s.contains("sk-se"),
            "nenhum pedaço da chave sobra depois do corte"
        );
        assert!(!s.contains('\n'));
        assert_eq!(snippet("", None), "(corpo vazio)");
    }

    #[test]
    fn debug_shows_config_only() {
        let c = core("https://api.example.invalid").unwrap();
        let dbg = format!("{c:?}");
        assert!(dbg.contains("modelo-falso"));
        assert!(dbg.contains("secret_name"));
    }
}
