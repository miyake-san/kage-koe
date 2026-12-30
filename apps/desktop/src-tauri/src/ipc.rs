//! Os comandos da interface. Só validam a entrada e chamam o Core.
//!
//! Os argumentos são `snake_case`, como os dados que voltam. Um comando novo também precisa entrar em
//! `build.rs`, `capabilities/default.json` e `main.rs`.

use kage_core_bus::{CaptureMode, SessionId};
use kage_core_cli::session_actor::SessionState;
use kage_core_storage::{Bookmark, SearchHit, SessionDetail, SessionSummary};
use tauri::{AppHandle, Manager, State};

use crate::desktop::{self, Desktop};
use crate::error::{CommandError, ErrorCode};
use crate::input;
use crate::menu::Action;
use crate::permissions::{self, Permissions};
use crate::sessions::{StartOptions, StoppedSession};

/// Registra a falha só com o comando, o código e o texto já sem caminhos.
fn logged<T>(command: &str, result: Result<T, CommandError>) -> Result<T, CommandError> {
    if let Err(e) = &result {
        tracing::warn!(command, code = ?e.code, error = %e.message, "comando recusado");
    }
    result
}

#[tauri::command(rename_all = "snake_case")]
pub async fn start_recording(
    desktop: State<'_, Desktop>,
    mode: Option<CaptureMode>,
    title: Option<String>,
) -> Result<SessionId, CommandError> {
    logged(
        "start_recording",
        async {
            let title = input::line("título", title, input::MAX_TITLE_CHARS)?;
            desktop.core()?.start(StartOptions { mode, title }).await
        }
        .await,
    )
}

#[tauri::command(rename_all = "snake_case")]
pub async fn stop_recording(
    desktop: State<'_, Desktop>,
    session_id: SessionId,
) -> Result<StoppedSession, CommandError> {
    logged(
        "stop_recording",
        async { desktop.core()?.stop(session_id).await }.await,
    )
}

/// Só na sessão em andamento. Sem `timestamp_ms`, marca o instante atual.
#[tauri::command(rename_all = "snake_case")]
pub async fn add_session_bookmark(
    desktop: State<'_, Desktop>,
    session_id: SessionId,
    timestamp_ms: Option<u64>,
    label: Option<String>,
) -> Result<Bookmark, CommandError> {
    logged(
        "add_session_bookmark",
        async {
            let label = input::line("rótulo", label, input::MAX_LABEL_CHARS)?;
            let core = desktop.core()?;
            core.bookmark(session_id, timestamp_ms, label).await
        }
        .await,
    )
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_sessions(
    desktop: State<'_, Desktop>,
    limit: Option<usize>,
    offset: Option<usize>,
) -> Result<Vec<SessionSummary>, CommandError> {
    logged(
        "list_sessions",
        async {
            let limit = input::limit(limit, input::DEFAULT_LIST, input::MAX_LIST)?;
            let offset = input::offset(offset)?;
            desktop.core()?.list(limit, offset).await
        }
        .await,
    )
}

/// Além do detalhe, libera para a WebView (`asset:`) o áudio desta sessão, e só ele.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_session_detail(
    app: AppHandle,
    desktop: State<'_, Desktop>,
    session_id: SessionId,
) -> Result<SessionDetail, CommandError> {
    logged(
        "get_session_detail",
        async {
            // Na saída também: um conflito nas notas só se resolve relendo.
            let (core, _inside) = desktop.core_for_notes()?;
            let detail = core.detail(session_id).await?;
            if let Some(audio) = &detail.audio_path {
                app.asset_protocol_scope().allow_file(audio).map_err(|_| {
                    CommandError::new(ErrorCode::Storage, "o áudio não pôde ser liberado")
                })?;
            }
            Ok(detail)
        }
        .await,
    )
}

#[tauri::command(rename_all = "snake_case")]
pub async fn search_sessions(
    desktop: State<'_, Desktop>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<SearchHit>, CommandError> {
    logged(
        "search_sessions",
        async {
            let query = input::query(query)?;
            let limit = input::limit(limit, input::DEFAULT_SEARCH, input::MAX_SEARCH)?;
            desktop.core()?.search(&query, limit).await
        }
        .await,
    )
}

/// Devolve o SHA-256 das notas salvas, para o próximo salvamento. `expected_sha256` é obrigatório.
#[tauri::command(rename_all = "snake_case")]
pub async fn save_manual_notes(
    desktop: State<'_, Desktop>,
    session_id: SessionId,
    markdown: String,
    expected_sha256: String,
) -> Result<String, CommandError> {
    logged(
        "save_manual_notes",
        async {
            let (core, _inside) = desktop.core_for_notes()?;
            core.save_notes(session_id, &markdown, &expected_sha256)
                .await
        }
        .await,
    )
}

/// A resposta a `kage://closing`: não falta salvar mais nada das notas, ou não adianta insistir.
#[tauri::command(rename_all = "snake_case")]
pub fn notes_settled(desktop: State<'_, Desktop>) {
    desktop.notes_settled();
}

/// Síncrono de propósito: assim o Tauri o roda na thread principal, sem fila.
#[tauri::command(rename_all = "snake_case")]
pub fn panic_hide(app: AppHandle) {
    desktop::run(&app, Action::HideAll);
}

/// `not_ready` enquanto as gravações são recuperadas; a interface então espera
/// `kage://session-state`.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_session_state(desktop: State<'_, Desktop>) -> Result<SessionState, CommandError> {
    Ok(desktop.core()?.state())
}

/// Nunca abre um pedido do macOS.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_runtime_permissions_status() -> Permissions {
    permissions::query()
}
