# ADR-0002: Captura Zero-Bot via Core Audio Process Tap e Estratégia Stealth em Camadas

- **Status:** Aceito
- **Data:** 2026-12-04

## Contexto
O aplicativo não pode aparecer como participante/bot em reuniões, não deve aparecer no Dock nem no `Cmd+Tab` e deve minimizar qualquer exposição em compartilhamentos de tela.

## Decisão
1. **Áudio macOS (14.2+):** usar `AudioHardwareCreateProcessTap` (`CATapDescription`) em vez de `ScreenCaptureKit`, evitando o indicador obrigatório de gravação de tela na barra de menu e capturando daemons de chamada (`callservicesd`). Adicionar detector de silêncio absoluto nos primeiros 2s para alertar bloqueio TCC silencioso.
2. **Dock e App Switcher:** configurar `LSUIElement = true` em `Info.plist` e `ActivationPolicy::Accessory` no Tauri v2.
3. **Compartilhamento de Tela:** ativar `set_content_protected(true)` (`WDA_EXCLUDEFROMCAPTURE` no Windows; `NSWindow.sharingType = .none` + `NSPanel` no macOS). Como o `ScreenCaptureKit` no macOS 15+/26 pode ignorar `sharingType = .none` em compartilhamento de tela inteira, adotar **operação 100% headless por padrão** durante reuniões, com *Panic Hide* global e auto-hide.

## Consequências
- Captura transparente e confiável sem drivers virtuais nem bots; transparência técnica sobre a limitação do `ScreenCaptureKit` mitigada por UX headless/auto-hide.
