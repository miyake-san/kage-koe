import CoreGraphics

/// O que se sabe do sistema numa leitura. Só metadados públicos: nunca o título das janelas.
struct ScreenSnapshot {
    struct Window {
        /// Bundle id do dono: não muda com o idioma, ao contrário do nome.
        var bundleID: String?
        var layer: Int
        var bounds: CGRect
    }

    var windows: [Window] = []
    /// Nomes dos executáveis em execução.
    var processes: Set<String> = []
    /// Área de cada monitor, nas mesmas coordenadas de `Window.bounds`.
    var displays: [CGRect] = []
}

enum ScreenShareSignal: Equatable {
    case zoomHelper
    case systemCapture
    case browserBar
    case meetingBorder
}

/// Regra pura da heurística. Ter um app de reunião aberto, ou em chamada, não é compartilhar: cada
/// sinal é algo que só aparece durante o compartilhamento.
///
/// `avconferenced`, citado na RFC 01 §3.4.1, fica de fora: ele roda o tempo todo.
enum ScreenShareRule {
    private static let meetingApps = [
        "us.zoom.xos", "com.microsoft.teams2", "com.microsoft.teams",
    ]
    private static let chromiumBrowsers = [
        "com.google.Chrome", "com.microsoft.edgemac", "com.brave.Browser", "org.chromium.Chromium",
    ]
    /// `NSWindow.Level.statusBar`, onde o Chromium põe a barra de compartilhamento.
    private static let statusLayer = 25

    static func detect(_ snapshot: ScreenSnapshot) -> ScreenShareSignal? {
        if snapshot.processes.contains("CptHost") { return .zoomHelper }
        if snapshot.processes.contains("screencaptureui") { return .systemCapture }
        for window in snapshot.windows {
            if isBrowserBar(window) { return .browserBar }
            if isMeetingBorder(window, displays: snapshot.displays) { return .meetingBorder }
        }
        return nil
    }

    private static func isBrowserBar(_ window: ScreenSnapshot.Window) -> Bool {
        belongs(window, to: chromiumBrowsers)
            && window.layer == statusLayer
            && (300...1100).contains(window.bounds.width)
            && (20...80).contains(window.bounds.height)
    }

    /// Moldura acima das janelas normais cobrindo quase um monitor inteiro. A reunião em tela cheia
    /// fica na camada 0; menus e avisos são pequenos.
    private static func isMeetingBorder(_ window: ScreenSnapshot.Window, displays: [CGRect]) -> Bool {
        guard belongs(window, to: meetingApps), window.layer > 0 else { return false }
        return displays.contains { display in
            let covered = display.intersection(window.bounds)
            return !covered.isNull
                && covered.width * covered.height >= 0.9 * display.width * display.height
        }
    }

    /// Aceita também as variantes com sufixo (`com.google.Chrome.beta`).
    private static func belongs(_ window: ScreenSnapshot.Window, to families: [String]) -> Bool {
        guard let id = window.bundleID else { return false }
        return families.contains { id == $0 || id.hasPrefix($0 + ".") }
    }
}
