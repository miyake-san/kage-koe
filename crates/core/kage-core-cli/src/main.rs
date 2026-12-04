//! CLI headless do Core (`kage-core`).
//!
//! Permite gravar, transcrever e acionar exportações agendadas (via `LaunchAgent`,
//! Task Scheduler ou `systemd --user`) sem abrir interface gráfica.

use std::path::PathBuf;

use kage_core_storage::WorkspacePaths;

#[tokio::main]
async fn main() {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    let default_dir = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Meetings"))
        .unwrap_or_else(|| PathBuf::from("./kage-koe-data"));
    let env_override = std::env::var_os("KAGE_KOE_DATA_DIR").map(PathBuf::from);

    let paths = WorkspacePaths::resolve(&exe_dir, &default_dir, env_override);
    println!("kage-core (影声) — Core Headless CLI");
    println!("Modo: {:?} | Root: {}", paths.mode, paths.root_dir.display());
    println!("Comandos planejados: record | transcribe | sessions | run-scheduled-exports");
}
