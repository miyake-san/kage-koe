import AppKit

/// Painel flutuante que nunca recebe foco nem ativa o app. Nasce escondido e vazio.
class HudPanel: NSPanel {
    static let defaultSize = NSSize(width: 640, height: 120)

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    init() {
        super.init(contentRect: NSRect(origin: .zero, size: Self.defaultSize),
                   styleMask: [.borderless, .nonactivatingPanel],
                   backing: .buffered,
                   defer: true)
        StealthWindows.protect(self)
        isFloatingPanel = true
        level = .floating
        // O app quase nunca está ativo: sem isto o painel sumiria.
        hidesOnDeactivate = false
        // Quem controla a vida do painel é o `HudController`.
        isReleasedWhenClosed = false
        // Cliques passam para o que está embaixo. Rever na T50 se a legenda tiver controles.
        ignoresMouseEvents = true
        isOpaque = false
        backgroundColor = NSColor.black.withAlphaComponent(0.6)
    }

    /// Centro da parte de baixo do monitor principal, se o painel estiver fora de todos os monitores.
    func placeIfOffscreen(force: Bool = false) {
        let isOnScreen = NSScreen.screens.contains { $0.visibleFrame.intersects(frame) }
        guard force || !isOnScreen, let area = NSScreen.main?.visibleFrame else { return }
        setFrameOrigin(NSPoint(x: area.midX - frame.width / 2, y: area.minY + 48))
    }
}

/// Dono do único HUD do app. A T50 preenche `contentView`; mexer no conteúdo não mostra o painel.
@MainActor
final class HudController {
    static let shared = HudController()

    /// Trocado nos testes, para não abrir janela na tela.
    var makePanel: @MainActor () -> HudPanel = { HudPanel() }
    private(set) var panel: HudPanel?

    var contentView: NSView? { panel?.contentView }

    func create() {
        guard panel == nil else { return }
        let panel = makePanel()
        panel.placeIfOffscreen(force: true)
        self.panel = panel
    }

    /// Único lugar que põe o painel na tela.
    func show() -> Bool {
        guard let panel else { return false }
        panel.placeIfOffscreen()
        panel.orderFrontRegardless()
        return true
    }

    @discardableResult
    func hide() -> Bool {
        guard let panel else { return false }
        panel.orderOut(nil)
        return true
    }

    func destroy() {
        hide()
        panel?.close()
        panel = nil
    }
}
