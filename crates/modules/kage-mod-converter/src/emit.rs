//! Peças comuns aos emissores que consomem o [`crate::ir::DocumentIr`]: filtro de URLs,
//! caracteres invisíveis e o orçamento global de saída (nós e bytes).

use std::cell::Cell;

/// Tamanho máximo, em bytes, de uma URL de link (bem abaixo do teto de 8.000 do Typst).
pub const MAX_URL_BYTES: usize = 2_000;

/// Só deixa passar URLs `http://`, `https://` e `mailto:` (RFC 04 §3.3.3). Qualquer outro
/// esquema (`javascript:`, `file:`, `data:`), âncora ou caminho relativo vira `None` e o link
/// degrada para texto simples. URLs acima de [`MAX_URL_BYTES`] também degradam: o Typst recusa
/// URLs com mais de 8.000 bytes (`Url::new`) e isso derrubaria o PDF inteiro.
#[must_use]
pub fn safe_url(url: &str) -> Option<&str> {
    let url = url.trim();
    if url.len() > MAX_URL_BYTES {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    let allowed = ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme));
    // Sem caracteres de controle: nada de quebra de linha escondida na URL.
    (allowed && !url.chars().any(char::is_control)).then_some(url)
}

/// Caracteres de formatação invisíveis que não têm lugar em texto de documento: controles bidi
/// (U+202A–202E, U+2066–2069, U+200E/F) e de largura zero (U+200B–200D, U+FEFF). Servem para
/// disfarçar texto ("trojan source"); os emissores os descartam.
#[must_use]
pub fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// Limites de um emissor (PDF ou DOCX): impedem saída ilimitada a partir de uma entrada pequena.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmitLimits {
    /// Máximo de nós (blocos + inlines) visitados.
    pub max_nodes: usize,
    /// Máximo de bytes de texto emitidos.
    pub max_bytes: usize,
}

impl Default for EmitLimits {
    fn default() -> Self {
        Self {
            max_nodes: 2_000_000,
            max_bytes: 64 * 1024 * 1024,
        }
    }
}

/// Aviso acrescentado ao documento quando o orçamento estoura.
pub const TRUNCATION_NOTICE: &str =
    "[Documento truncado: o conteúdo excedeu o limite de tamanho do conversor.]";

/// Orçamento em uso. Depois de estourar, todo gasto falha e o emissor para de produzir conteúdo.
#[derive(Debug)]
pub struct Budget {
    limits: EmitLimits,
    nodes: Cell<usize>,
    bytes: Cell<usize>,
    truncated: Cell<bool>,
}

impl Budget {
    #[must_use]
    pub fn new(limits: EmitLimits) -> Self {
        Self {
            limits,
            nodes: Cell::new(0),
            bytes: Cell::new(0),
            truncated: Cell::new(false),
        }
    }

    /// Gasta um nó e `bytes` bytes. `false` = orçamento estourado (o chamador deve parar).
    pub fn spend(&self, bytes: usize) -> bool {
        if self.truncated.get() {
            return false;
        }
        let nodes = self.nodes.get().saturating_add(1);
        let total = self.bytes.get().saturating_add(bytes);
        self.nodes.set(nodes);
        self.bytes.set(total);
        if nodes > self.limits.max_nodes || total > self.limits.max_bytes {
            self.truncated.set(true);
            return false;
        }
        true
    }

    /// `true` se algo foi cortado por falta de orçamento.
    #[must_use]
    pub fn truncated(&self) -> bool {
        self.truncated.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_https_and_mailto_urls_are_safe() {
        assert_eq!(safe_url("https://a.dev/x"), Some("https://a.dev/x"));
        assert_eq!(safe_url("HTTP://a.dev"), Some("HTTP://a.dev"));
        assert_eq!(safe_url("mailto:a@b.dev"), Some("mailto:a@b.dev"));
        assert_eq!(safe_url("javascript:alert(1)"), None);
        assert_eq!(safe_url("file:///etc/passwd"), None);
        assert_eq!(safe_url("data:text/html,x"), None);
        assert_eq!(safe_url("#ancora"), None);
        assert_eq!(safe_url("../x.md"), None);
    }

    #[test]
    fn urls_longer_than_the_limit_are_not_links() {
        let ok = format!("https://x.dev/{}", "a".repeat(MAX_URL_BYTES - 14));
        assert_eq!(ok.len(), MAX_URL_BYTES);
        assert_eq!(safe_url(&ok), Some(ok.as_str()));
        let long = format!("{ok}a");
        assert_eq!(safe_url(&long), None);
    }

    #[test]
    fn budget_stops_spending_after_the_limit() {
        let budget = Budget::new(EmitLimits {
            max_nodes: 3,
            max_bytes: 100,
        });
        assert!(budget.spend(0) && budget.spend(0) && budget.spend(0));
        assert!(!budget.truncated());
        assert!(!budget.spend(0));
        assert!(budget.truncated());
        // Estourado, todo gasto falha.
        assert!(!budget.spend(0));
        let bytes = Budget::new(EmitLimits {
            max_nodes: 10,
            max_bytes: 5,
        });
        assert!(!bytes.spend(6) && bytes.truncated());
    }
}
