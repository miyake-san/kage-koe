# `apps/desktop` — Shell Tauri v2 (Stealth)

Esta pasta contém apenas a **casca gráfica fina** (Tauri v2 + UI React/TypeScript).
Toda a lógica de negócio, áudio, STT, roteamento, conversão e agendamento reside em `crates/core/*` e `crates/modules/*`.

## Garantias de Stealth Configuradas
- `src-tauri/Info.plist`: `LSUIElement = true` (invisível no Dock e Cmd+Tab no macOS) + descrições TCC (`NSAudioCaptureUsageDescription`, `NSMicrophoneUsageDescription`, `NSCalendarsFullAccessUsageDescription`, `NSSpeechRecognitionUsageDescription`).
- `src-tauri/capabilities/default.json`: `core:window:allow-set-content-protected` (ativa `WDA_EXCLUDEFROMCAPTURE` no Windows e `NSWindow.sharingType = .none` no macOS).
- `src-tauri/tauri.conf.json`: janela principal inicia oculta (`visible: false`, `skipTaskbar: true`) operando via Menu Bar/Tray e hotkeys globais.
