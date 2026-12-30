//! A WebView só navega dentro da interface que vem no app.
//!
//! O Tauri pergunta aos plugins antes de cada navegação, de página inteira ou de quadro. Janelas
//! novas e arquivos arrastados são recusados pelo `tauri.conf.json` (`onNewWindow` e
//! `dragDropEnabled`: com o tratador do Tauri ligado, o WebKit não abre o arquivo solto).

use tauri::plugin::{Builder, TauriPlugin};
use tauri::{Url, Wry};

pub fn plugin() -> TauriPlugin<Wry> {
    Builder::new("navigation")
        .on_navigation(|_, url| {
            let allowed = is_interface(url);
            if !allowed {
                // Sem o endereço: ele pode vir do texto de uma conversa.
                tracing::warn!(scheme = url.scheme(), "navegação recusada");
            }
            allowed
        })
        .build()
}

/// `tauri://localhost`, de onde o Tauri serve a interface no macOS. O áudio (`asset:`) e os comandos
/// (`ipc:`) são recursos da página, não navegações.
fn is_interface(url: &Url) -> bool {
    url.scheme() == "tauri"
        && url.host_str() == Some("localhost")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_bundled_interface_can_be_opened() {
        let allowed = |url: &str| is_interface(&url.parse().unwrap());
        for url in [
            "tauri://localhost",
            "tauri://localhost/",
            "tauri://localhost/index.html#x",
        ] {
            assert!(allowed(url), "{url}");
        }
        for url in [
            "https://example.com/",
            "http://localhost/",
            "http://tauri.localhost/",
            "http://127.0.0.1:5173/",
            "https://tauri@localhost/",
            "tauri://localhost.example.com/",
            "tauri://localhost:80/",
            "tauri://a@localhost/",
            "tauri://example.com/",
            "tauri:localhost",
            "file:///Users/ana/Meetings/notes.md",
            "asset://localhost/%2FUsers%2Fana%2Faudio.flac",
            "ipc://localhost/save_manual_notes",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "blob:tauri://localhost/1",
            "about:blank",
            "mailto:ana@example.com",
        ] {
            assert!(!allowed(url), "{url}");
        }
    }
}
