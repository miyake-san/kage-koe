import AppKit

/// Os lugares do texto no HUD. Espelho de `KageStealthHudField`; um teste compara os dois.
enum CaptionField: Int32, CaseIterable {
    case youFinal = 0
    case youPartial = 1
    case meetingFinal = 2
    case meetingPartial = 3
    case status = 4
    case notice = 5
}

/// Desenha a legenda. O que mostrar, e por quanto tempo, é decidido no Rust; aqui só há lugar fixo e
/// fonte. O tamanho nunca muda com o texto.
///
/// O texto é desenhado, e não posto em `NSTextField`, para não ficar exposto na árvore de
/// acessibilidade, que outros apps podem ler.
final class CaptionView: NSView {
    static let size = NSSize(width: 680, height: 160)

    private static let padding = NSSize(width: 20, height: 14)
    private static let labelWidth: CGFloat = 72
    private static let lineHeight: CGFloat = 24
    private static let laneHeight = lineHeight * 2
    private static let laneGap: CGFloat = 10
    private static let noticeHeight: CGFloat = 17

    private var texts: [CaptionField: String] = [:]
    /// O último desenho não é o do texto atual.
    private(set) var isStale = false

    override var isFlipped: Bool { true }
    override func isAccessibilityElement() -> Bool { false }
    override func accessibilityChildren() -> [Any]? { [] }

    func text(_ field: CaptionField) -> String { texts[field] ?? "" }

    /// `false` = o texto é igual ao atual, e nada é redesenhado.
    @discardableResult
    func set(_ field: CaptionField, _ text: String) -> Bool {
        guard text != self.text(field) else { return false }
        texts[field] = text
        isStale = true
        needsDisplay = true
        return true
    }

    func clear() {
        texts.removeAll()
        isStale = true
        needsDisplay = true
    }

    // MARK: Lugares

    /// As duas faixas ficam sempre no mesmo lugar, com ou sem fala.
    static func laneRect(_ index: Int) -> NSRect {
        let x = padding.width + labelWidth
        return NSRect(x: x, y: padding.height + CGFloat(index) * (laneHeight + laneGap),
                      width: size.width - x - padding.width, height: laneHeight)
    }

    static var noticeRect: NSRect {
        NSRect(x: padding.width, y: size.height - 8 - noticeHeight,
               width: size.width - 2 * padding.width, height: noticeHeight)
    }

    static func lane(settled: String, partial: String) -> CaptionLines {
        let text = NSMutableAttributedString(string: settled, attributes: finalStyle)
        if !partial.isEmpty {
            if !settled.isEmpty { text.append(NSAttributedString(string: "\n", attributes: finalStyle)) }
            text.append(NSAttributedString(string: partial, attributes: partialStyle))
        }
        return CaptionLines(text, width: laneRect(0).width, limit: 2)
    }

    // MARK: Desenho

    override func draw(_ dirtyRect: NSRect) {
        isStale = false
        // Fundo quase opaco: o contraste não depende do que está atrás.
        let shape = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 14, yRadius: 14)
        NSColor(white: 0.07, alpha: 0.86).setFill()
        shape.fill()
        NSColor(white: 1, alpha: 0.16).setStroke()
        shape.stroke()

        if text(.status).isEmpty {
            drawLane(0, label: "Você", settled: text(.youFinal), partial: text(.youPartial))
            drawLane(1, label: "Reunião", settled: text(.meetingFinal), partial: text(.meetingPartial))
        } else {
            let lanes = Self.laneRect(0).union(Self.laneRect(1))
            drawLine(text(.status), Self.statusStyle,
                     in: NSRect(x: Self.padding.width, y: lanes.midY - 10,
                                width: bounds.width - 2 * Self.padding.width, height: 20))
        }
        if !text(.notice).isEmpty {
            drawLine("⚠\u{FE0E} " + text(.notice), Self.noticeStyle, in: Self.noticeRect)
        }
    }

    private func drawLane(_ index: Int, label: String, settled: String, partial: String) {
        let rect = Self.laneRect(index)
        let isQuiet = settled.isEmpty && partial.isEmpty
        drawLine(label, isQuiet ? Self.quietLabelStyle : Self.labelStyle,
                 in: NSRect(x: Self.padding.width, y: rect.minY + 5, width: Self.labelWidth - 8, height: 18))
        guard !isQuiet else { return }
        NSGraphicsContext.saveGraphicsState()
        // Acentos empilhados podem sair da linha, mas não chegar à outra faixa. A folga é para as
        // letras que descem mais, como as do árabe.
        rect.insetBy(dx: 0, dy: -4).clip()
        Self.lane(settled: settled, partial: partial).draw(at: rect.origin)
        NSGraphicsContext.restoreGraphicsState()
    }

    private func drawLine(_ text: String, _ style: [NSAttributedString.Key: Any], in rect: NSRect) {
        (text as NSString).draw(with: rect, options: [.usesLineFragmentOrigin, .truncatesLastVisibleLine],
                                attributes: style)
    }

    // MARK: Estilos

    private static func paragraph(_ alignment: NSTextAlignment, _ mode: NSLineBreakMode,
                                  lineHeight: CGFloat? = nil) -> NSParagraphStyle {
        let style = NSMutableParagraphStyle()
        style.alignment = alignment
        style.lineBreakMode = mode
        // A direção sai do próprio texto. Árabe e hebraico são lidos da direita para a esquerda, mas
        // ficam encostados no nome do canal, como os outros.
        style.baseWritingDirection = .natural
        if let lineHeight {
            // Fixa: um emoji ou outro alfabeto não empurra as linhas.
            style.minimumLineHeight = lineHeight
            style.maximumLineHeight = lineHeight
        }
        return style
    }

    private static func style(_ font: NSFont, white alpha: CGFloat,
                              _ paragraph: NSParagraphStyle) -> [NSAttributedString.Key: Any] {
        [.font: font, .foregroundColor: NSColor(white: 1, alpha: alpha), .paragraphStyle: paragraph]
    }

    private static let laneParagraph = paragraph(.natural, .byWordWrapping, lineHeight: lineHeight)
    static let finalStyle = style(.systemFont(ofSize: 18, weight: .medium), white: 1, laneParagraph)
    /// Itálico, além das reticências que vêm no texto: a diferença não depende de cor.
    static let partialStyle: [NSAttributedString.Key: Any] = {
        let regular = NSFont.systemFont(ofSize: 18)
        let italic = NSFont(descriptor: regular.fontDescriptor.withSymbolicTraits(.italic), size: 18)
        return style(italic ?? regular, white: 0.86, laneParagraph)
    }()
    private static let labelStyle = style(
        .systemFont(ofSize: 13, weight: .semibold), white: 0.72, paragraph(.left, .byTruncatingTail))
    private static let quietLabelStyle = style(
        .systemFont(ofSize: 13, weight: .semibold), white: 0.4, paragraph(.left, .byTruncatingTail))
    private static let statusStyle = style(
        .systemFont(ofSize: 15), white: 0.8, paragraph(.center, .byTruncatingTail))
    private static let noticeStyle: [NSAttributedString.Key: Any] = [
        .font: NSFont.systemFont(ofSize: 12, weight: .medium),
        .foregroundColor: NSColor(red: 1, green: 0.82, blue: 0.42, alpha: 1),
        .paragraphStyle: paragraph(.left, .byTruncatingTail),
    ]
}

/// As últimas linhas de um texto quebrado numa largura. A quebra é sempre a do texto inteiro: quando
/// ele cresce, as linhas sobem sem mudar de conteúdo.
@MainActor
struct CaptionLines {
    private let storage: NSTextStorage
    private let layout = NSLayoutManager()
    private var last: [(rect: NSRect, glyphs: NSRange)] = []

    init(_ text: NSAttributedString, width: CGFloat, limit: Int) {
        storage = NSTextStorage(attributedString: text)
        let container = NSTextContainer(size: NSSize(width: width, height: .greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        layout.addTextContainer(container)
        storage.addLayoutManager(layout)
        var lines: [(rect: NSRect, glyphs: NSRange)] = []
        layout.enumerateLineFragments(forGlyphRange: layout.glyphRange(for: container)) { rect, _, _, glyphs, _ in
            lines.append((rect, glyphs))
        }
        last = lines.suffix(limit)
    }

    var strings: [String] {
        last.map {
            let characters = layout.characterRange(forGlyphRange: $0.glyphs, actualGlyphRange: nil)
            return (storage.string as NSString).substring(with: characters)
                .trimmingCharacters(in: .whitespacesAndNewlines)
        }
    }

    func draw(at origin: NSPoint) {
        guard let first = last.first, let end = last.last else { return }
        layout.drawGlyphs(forGlyphRange: NSUnionRange(first.glyphs, end.glyphs),
                          at: NSPoint(x: origin.x, y: origin.y - first.rect.minY))
    }
}
