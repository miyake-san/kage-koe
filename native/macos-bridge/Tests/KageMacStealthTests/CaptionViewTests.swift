// O layout e o desenho da legenda, sem janela: a vista desenha direto num bitmap, com ou sem monitor.

import AppKit
import XCTest
@testable import KageMacStealth

private let longText = """
    então o que eu queria propor é que a gente feche o escopo desta entrega ainda hoje, porque a \
    equipe de dados já terminou a parte dela e o cliente pediu para ver uma primeira versão \
    funcionando na quinta-feira de manhã
    """

@MainActor
final class CaptionViewTests: XCTestCase {
    private func lines(_ settled: String, _ partial: String = "") -> [String] {
        CaptionView.lane(settled: settled, partial: partial).strings
    }

    private func caption(_ texts: [CaptionField: String]) -> CaptionView {
        let view = CaptionView(frame: NSRect(origin: .zero, size: CaptionView.size))
        for (field, text) in texts { view.set(field, text) }
        return view
    }

    /// Desenha em 2x, com `backdrop` atrás e uma margem em volta.
    private func render(_ view: CaptionView, on backdrop: NSColor) throws -> NSBitmapImageRep {
        let margin: CGFloat = 20
        let size = NSSize(width: view.bounds.width + 2 * margin, height: view.bounds.height + 2 * margin)
        let bitmap = try XCTUnwrap(NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: Int(size.width) * 2, pixelsHigh: Int(size.height) * 2,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0))
        bitmap.size = size
        let context = try XCTUnwrap(NSGraphicsContext(bitmapImageRep: bitmap))
        NSGraphicsContext.saveGraphicsState()
        defer { NSGraphicsContext.restoreGraphicsState() }
        NSGraphicsContext.current = context
        backdrop.setFill()
        NSRect(origin: .zero, size: size).fill()
        context.cgContext.translateBy(x: margin, y: margin)
        view.displayIgnoringOpacity(view.bounds, in: context)
        context.flushGraphics()
        return bitmap
    }

    // MARK: Linhas

    func testLongTextShowsItsEndInTwoLines() {
        let shown = lines("", longText + "…")
        XCTAssertEqual(shown.count, 2)
        XCTAssertTrue(shown.joined().hasSuffix("quinta-feira de manhã…"), "\(shown)")
        XCTAssertEqual(lines("Oi."), ["Oi."])
        XCTAssertEqual(lines(""), [])
    }

    func testGrowingTextOnlyScrollsUp() {
        let words = longText.split(separator: " ")
        var previous: [String] = []
        for count in 1...words.count {
            let shown = lines("", words.prefix(count).joined(separator: " "))
            if previous.count == 2, shown[0] != previous[0] {
                // Rolou: a linha de baixo foi para cima. Só o fim dela muda, com a palavra que chegou
                // ("quinta-feira" quebra no hífen).
                XCTAssertTrue(shown[0].hasPrefix(previous[1]) || previous[1].hasPrefix(shown[0]),
                              "\(previous) → \(shown)")
            }
            previous = shown
        }
        XCTAssertEqual(previous.count, 2)
    }

    func testNextPhraseStartsOnItsOwnLine() {
        XCTAssertEqual(lines("Um.", "dois…"), ["Um.", "dois…"])
        XCTAssertEqual(lines("Um.\nDois.", "três…"), ["Dois.", "três…"])
    }

    func testPartialIsNotToldApartByColorAlone() throws {
        let final = try XCTUnwrap(CaptionView.finalStyle[.font] as? NSFont)
        let partial = try XCTUnwrap(CaptionView.partialStyle[.font] as? NSFont)
        XCTAssertFalse(final.fontDescriptor.symbolicTraits.contains(.italic))
        XCTAssertTrue(partial.fontDescriptor.symbolicTraits.contains(.italic))
    }

    func testHostileTextStaysInsideItsPlace() throws {
        let hostile = [
            String(repeating: "W", count: 5_000),
            "e" + String(repeating: "\u{0301}", count: 5_000),
            String(repeating: "👩‍👩‍👧", count: 600),
            "\u{202E}\u{0000}\u{FFFD}" + String(repeating: "\u{200B}", count: 2_000),
        ]
        for text in hostile {
            XCTAssertLessThanOrEqual(lines(text, text).count, 2)
            let started = Date()
            let bitmap = try render(caption([.youFinal: text, .youPartial: text]), on: .white)
            XCTAssertLessThan(Date().timeIntervalSince(started), 2)
            // No meio do vão entre as faixas só há fundo.
            let empty = try render(caption([:]), on: .white)
            let gap = CaptionView.laneRect(1).minY - 5
            for x in stride(from: CaptionView.laneRect(0).minX, to: CaptionView.size.width, by: 3) {
                let (px, py) = (Int((x + 20) * 2), Int((gap + 20) * 2))
                XCTAssertEqual(bitmap.colorAt(x: px, y: py), empty.colorAt(x: px, y: py))
            }
        }
    }

    // MARK: Vista

    func testPlacesDoNotOverlapAndFitThePanel() {
        let bounds = NSRect(origin: .zero, size: CaptionView.size)
        let places = [CaptionView.laneRect(0), CaptionView.laneRect(1), CaptionView.noticeRect]
        for (index, place) in places.enumerated() {
            XCTAssertTrue(bounds.contains(place))
            for other in places[(index + 1)...] { XCTAssertFalse(place.intersects(other)) }
        }
        XCTAssertEqual(HudPanel().contentView?.frame.size, CaptionView.size)
    }

    func testEqualTextDoesNotRedraw() {
        let view = caption([:])
        XCTAssertFalse(view.set(.status, ""))
        XCTAssertTrue(view.set(.status, "Ouvindo…"))
        XCTAssertFalse(view.set(.status, "Ouvindo…"))
        XCTAssertTrue(view.set(.status, ""))
    }

    func testTextIsNotExposedToAccessibility() {
        let view = caption([.youFinal: "segredo"])
        XCTAssertFalse(view.isAccessibilityElement())
        XCTAssertEqual(view.accessibilityChildren()?.count, 0)
        XCTAssertNil(view.accessibilityValue())
        XCTAssertNil(view.accessibilityLabel())
    }

    /// Texto branco sobre o fundo do painel: ao menos 7:1, com qualquer coisa atrás.
    func testBackgroundKeepsContrastOverAnything() throws {
        for backdrop in [NSColor.white, .black] {
            let bitmap = try render(caption([:]), on: backdrop)
            let color = try XCTUnwrap(bitmap.colorAt(x: bitmap.pixelsWide / 2, y: bitmap.pixelsHigh / 2))
            let linear = pow((color.redComponent + 0.055) / 1.055, 2.4)
            XCTAssertGreaterThan(1.05 / (linear + 0.05), 7)
        }
    }

    // MARK: Imagens

    /// Grava PNGs em `KAGE_HUD_PNG_DIR`, para olhar o resultado; sem a variável, só desenha.
    func testRenderSamples() throws {
        let samples: [(name: String, texts: [CaptionField: String])] = [
            ("parcial", [.youPartial: "acho que dá para fechar isso ainda hoje…"]),
            ("final", [.youFinal: "Acho que dá para fechar isso ainda hoje.",
                       .meetingFinal: "Perfeito. Então eu aviso o cliente e a gente se fala amanhã cedo."]),
            ("final-e-parcial", [.youFinal: "Perfeito.",
                                 .meetingFinal: "Vamos começar pelo orçamento.",
                                 .meetingPartial: "a primeira linha é a de infraestrutura…"]),
            ("texto-longo", [.youFinal: longText + ".", .meetingPartial: longText + "…"]),
            ("aviso", [.youFinal: "Vocês estão me ouvindo?",
                       .notice: "Nenhum som da reunião; a gravação continua"]),
            ("aviso-longo", [.status: "Ouvindo…",
                             .notice: "transcrição (SystemAudio): " + longText]),
            ("so-audio", [.status: "Gravando só o áudio, sem transcrição"]),
            ("ouvindo", [.status: "Ouvindo…"]),
            ("alfabetos", [.youFinal: "Ótimo 👩‍👩‍👧 🎉, até amanhã! 日本語も大丈夫",
                           .meetingFinal: "שלום לכולם, נתחיל בעוד רגע.",
                           .meetingPartial: "مرحبا بكم في الاجتماع…"]),
            ("sem-espacos", [.youPartial: String(repeating: "abcdefghij", count: 40) + "…",
                             .meetingFinal: "Z" + String(repeating: "\u{0301}\u{0323}", count: 200)]),
        ]
        let directory = ProcessInfo.processInfo.environment["KAGE_HUD_PNG_DIR"]
            .map { URL(fileURLWithPath: $0, isDirectory: true) }
        if let directory {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        }
        for (name, texts) in samples {
            for (backdropName, backdrop) in [("claro", NSColor.white), ("escuro", NSColor(white: 0.1, alpha: 1))] {
                let bitmap = try render(caption(texts), on: backdrop)
                let png = try XCTUnwrap(bitmap.representation(using: .png, properties: [:]))
                if let directory {
                    try png.write(to: directory.appendingPathComponent("\(name)-\(backdropName).png"))
                }
            }
        }
    }
}
