import AppKit
import QuartzCore

/// Painel flutuante da legenda, que nunca recebe foco nem ativa o app. Nasce escondido e vazio.
class HudPanel: NSPanel {
    let caption = CaptionView(frame: NSRect(origin: .zero, size: CaptionView.size))
    private var isPlaced = false

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    init() {
        super.init(contentRect: NSRect(origin: .zero, size: CaptionView.size),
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
        // Cliques passam para o que está embaixo.
        ignoresMouseEvents = true
        // O fundo, com cantos redondos, é da `CaptionView`.
        isOpaque = false
        backgroundColor = .clear
        hasShadow = false
        // O AppKit só criaria a camada na primeira exibição, e sem ela `drawNow` não desenha.
        caption.wantsLayer = true
        contentView = caption
    }

    /// Centro da parte de baixo do monitor principal, se o painel ainda não tem lugar (foi criado com a
    /// tela apagada) ou está fora de todos os monitores.
    func placeIfOffscreen() {
        let isOnScreen = isPlaced && NSScreen.screens.contains { $0.visibleFrame.intersects(frame) }
        guard !isOnScreen, let area = NSScreen.main?.visibleFrame else { return }
        setFrameOrigin(NSPoint(x: area.midX - frame.width / 2, y: area.minY + 48))
        isPlaced = true
    }

    /// Desenha o texto atual mesmo com o painel fora da tela, para ele não aparecer com o da última vez.
    /// O `displayIfNeeded` da janela não desenha nada enquanto ela está escondida; o da vista, sim.
    /// O `flush` entrega o desenho antes de o painel ser mostrado.
    func drawNow() {
        caption.displayIfNeeded()
        CATransaction.flush()
    }
}

/// Dono do único HUD do app. Mexer no conteúdo não mostra o painel.
@MainActor
final class HudController {
    static let shared = HudController()

    /// Trocado nos testes, para não abrir janela na tela.
    var makePanel: @MainActor () -> HudPanel = { HudPanel() }
    private(set) var panel: HudPanel?

    func create() {
        guard panel == nil else { return }
        let panel = makePanel()
        panel.placeIfOffscreen()
        self.panel = panel
    }

    /// Único lugar que põe o painel na tela.
    func show() -> Bool {
        guard let panel else { return false }
        panel.placeIfOffscreen()
        panel.drawNow()
        panel.orderFrontRegardless()
        return true
    }

    /// Troca um texto, com o painel visível ou não.
    func setText(_ field: CaptionField, _ text: String) -> Bool {
        // `false` = não há painel.
        guard let panel else { return false }
        panel.caption.set(field, text)
        return true
    }

    /// Esconde e só então esquece o texto, inclusive o desenho dele: quem mostrar de novo preenche antes.
    @discardableResult
    func hide() -> Bool {
        guard let panel else { return false }
        panel.orderOut(nil)
        panel.caption.clear()
        panel.drawNow()
        return true
    }

    func destroy() {
        hide()
        panel?.close()
        panel = nil
    }
}
