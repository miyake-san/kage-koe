import AppKit

/// Proteção e ocultação das janelas do app. O modo headless e o "esconder tudo" são a garantia real:
/// `sharingType = .none` pode ser ignorado pelo `ScreenCaptureKit` (macOS 15+/26).
@MainActor
enum StealthWindows {
    static let collectionBehavior: NSWindow.CollectionBehavior = [
        .canJoinAllSpaces,
        .fullScreenAuxiliary,
        .ignoresCycle,
        .stationary,
    ]

    static func protect(_ window: NSWindow) {
        window.sharingType = .none
        // Substitui em vez de somar: algumas combinações com o que a janela já tinha são inválidas.
        window.collectionBehavior = collectionBehavior
        // Sem animação, a janela some na hora ao ser escondida.
        window.animationBehavior = .none
    }

    /// Acha a janela viva com esse endereço, sem seguir o ponteiro.
    static func find(_ pointer: UnsafeMutableRawPointer, in app: NSApplication) -> NSWindow? {
        app.windows.first { Unmanaged.passUnretained($0).toOpaque() == pointer }
    }

    static func hideAll() {
        HudController.shared.hide()
        // `NSApp`, não `NSApplication.shared`: este criaria a instância no lugar da do Tauri.
        guard let app = NSApp else { return }
        // Sem filtrar por `isVisible`: uma janela minimizada não é "visível", mas aparece no Dock.
        for window in app.windows where !isStatusBarWindow(window) {
            window.orderOut(nil)
        }
    }

    /// A janela que o AppKit cria para um `NSStatusItem`. A classe é privada, e não há outra forma de
    /// reconhecê-la sem ter o item, que é do Tauri. Escondê-la faria o ícone sumir.
    static func isStatusBarWindow(_ window: NSWindow) -> Bool {
        guard let statusBarClass = NSClassFromString("NSStatusBarWindow") else { return false }
        return window.isKind(of: statusBarClass)
    }
}
