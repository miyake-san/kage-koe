#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Ponto de entrada da casca Tauri v2 (Stealth Shell).
//!
//! No macOS, ativa `ActivationPolicy::Accessory` para permanecer fora do Dock e Cmd+Tab,
//! operando a partir da Menu Bar e de atalhos globais.

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("erro ao iniciar shell Tauri do KageKoe");
}
