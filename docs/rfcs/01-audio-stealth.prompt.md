# Prompt RFC 01 — Captura de Áudio Multiplataforma, Stealth Máximo e Permissões

Você é um Arquiteto de Sistemas especialista em Rust, macOS Core Audio/AppKit, Windows WASAPI/Win32 e Linux PipeWire.
Contexto arquitetural fixado (`kage-koe`):
- Aplicativo pessoal multiplataforma (prioridade macOS) em Rust + Tauri v2, local-first, zero-bot.
- Instalação com admin permitida nas máquinas próprias (com certificado self-signed local no Keychain do macOS para TCC permanente) + modo portátil opcional.
- Arquitetura estritamente modular com baixo acoplamento: `kage-core-audio` e `kage-core-bus` pertencem ao Core Reutilizável (zero dependência de UI, LLM, PDF ou Calendário) para serem reutilizados por Reuniões, Ditado Global e Voice Studio.

Crie uma Especificação Técnica (RFC) ultra-densa para `kage-core-audio` e `app-stealth` cobrindo:
1. Captura dual-track (microfone + áudio do sistema) no macOS 14.2+ usando `AudioHardwareCreateProcessTap` (`CATapDescription`) via ponte Swift/C-ABI (`native/macos-bridge`) para Rust, comparando edge cases vs `ScreenCaptureKit` e incluindo detecção automática de silêncio por bloqueio TCC.
2. Captura equivalente no Windows (WASAPI Loopback + Application Loopback por PID) e no Linux (PipeWire nativo com fallback PulseAudio).
3. Pipeline assíncrono em Rust (dual-consumer: gravação contínua em disco com resiliência a crash em Opus/WAV + resampling 16kHz mono + Silero ONNX VAD) desacoplado via traits e Event Bus (`kage-core-bus`) para permitir reuso em modo "Reunião (Dual-Track)" ou "Ditado (Mic-Only)".
4. Stealth Máximo no Dock e em Compartilhamento de Tela:
   - macOS: `LSUIElement=true`, `ActivationPolicy::Accessory`, `NSPanel` não-ativável (`ignoresCycle`, `canJoinAllSpaces`, `fullScreenAuxiliary`), `setContentProtected(true)` (`NSWindow.sharingType = .none`) + camada de proteção contra vazamento do `ScreenCaptureKit` no macOS 15+/26 (operação 100% headless via atalhos globais, Panic Hide instantâneo, auto-hide ao detectar compartilhamento de tela e ícone camaleão/ocultável na Menu Bar).
   - Windows: `WDA_EXCLUDEFROMCAPTURE` + ocultação da barra de tarefas/Alt+Tab.
   - Linux: melhores práticas em Wayland/X11.
5. Defina traits Rust concretas, contratos do Event Bus, estruturas lock-free de áudio, crates recomendadas, `Info.plist`/entitlements completos e checklist de testes.
