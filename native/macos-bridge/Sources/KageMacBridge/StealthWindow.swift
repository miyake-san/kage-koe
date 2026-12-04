import Foundation
#if canImport(AppKit)
import AppKit

/// Configuração de janela Stealth no macOS:
/// - `LSUIElement = true` (oculto no Dock e Cmd+Tab)
/// - `NSWindow.sharingType = .none` + `collectionBehavior` auxiliar
/// - Combinado com modo headless + auto-hide para proteção contra `ScreenCaptureKit` (macOS 15+/26).
public enum StealthWindowHelper {
    @MainActor
    public static func applyStealth(to window: NSWindow) {
        window.sharingType = .none
        window.collectionBehavior = [
            .canJoinAllSpaces,
            .fullScreenAuxiliary,
            .ignoresCycle,
            .stationary,
        ]
    }
}
#endif
