// Chamam a ponte pelo header C. Nenhuma janela chega à tela: os dublês só anotam os pedidos de
// mostrar e esconder, sem repassá-los ao AppKit.

import AppKit
import KageMacStealthHeader
import XCTest
@testable import KageMacStealth

private final class FakeWindow: NSWindow {
    private var shown = true
    override var isVisible: Bool { shown }
    override func orderOut(_ sender: Any?) { shown = false }

    init() {
        super.init(contentRect: NSRect(x: 0, y: 0, width: 10, height: 10),
                   styleMask: [.titled], backing: .buffered, defer: true)
        isReleasedWhenClosed = false
    }
}

private final class FakeHud: HudPanel {
    private var shown = false
    override var isVisible: Bool { shown }
    /// O desenho estava atrasado em relação ao texto quando o painel apareceu.
    private(set) var wasStaleWhenShown: Bool?
    override func orderFrontRegardless() {
        shown = true
        wasStaleWhenShown = caption.isStale
    }
    override func orderOut(_ sender: Any?) { shown = false }
}

private func address(_ object: AnyObject) -> UnsafeMutableRawPointer {
    Unmanaged.passUnretained(object).toOpaque()
}

private func setText(_ field: CaptionField, _ text: String) -> Int32 {
    kage_stealth_hud_set_text(field.rawValue, Array(text.utf8), text.utf8.count)
}

@MainActor
final class StealthFFITests: XCTestCase {
    override func setUp() async throws {
        _ = NSApplication.shared
        HudController.shared.makePanel = { FakeHud() }
    }

    override func tearDown() async throws {
        _ = kage_stealth_hud_destroy()
        _ = kage_stealth_share_watcher_stop()
    }

    /// Roda fora da principal, com ela livre para atender.
    private func offMain(_ work: @escaping @Sendable () -> Int32) -> Int32 {
        let done = expectation(description: "chamada fora da principal")
        nonisolated(unsafe) var result: Int32 = .min
        DispatchQueue.global().async {
            XCTAssertFalse(Thread.isMainThread)
            result = work()
            done.fulfill()
        }
        wait(for: [done], timeout: 5)
        return result
    }

    // MARK: Contrato

    func testCodesMatchHeader() {
        XCTAssertEqual(StealthStatus.ok.rawValue, Int32(KAGE_STEALTH_OK.rawValue))
        XCTAssertEqual(StealthStatus.invalidArg.rawValue, Int32(KAGE_STEALTH_ERR_INVALID_ARG.rawValue))
        XCTAssertEqual(StealthStatus.noApp.rawValue, Int32(KAGE_STEALTH_ERR_NO_APP.rawValue))
        XCTAssertEqual(StealthStatus.windowNotFound.rawValue,
                       Int32(KAGE_STEALTH_ERR_WINDOW_NOT_FOUND.rawValue))
        XCTAssertEqual(StealthStatus.noHud.rawValue, Int32(KAGE_STEALTH_ERR_NO_HUD.rawValue))
        XCTAssertEqual(StealthStatus.alreadyRunning.rawValue,
                       Int32(KAGE_STEALTH_ERR_ALREADY_RUNNING.rawValue))
        XCTAssertEqual(ShareState.unknown.rawValue, Int32(KAGE_STEALTH_SHARE_UNKNOWN.rawValue))
        XCTAssertEqual(ShareState.notDetected.rawValue, Int32(KAGE_STEALTH_SHARE_NOT_DETECTED.rawValue))
        XCTAssertEqual(ShareState.likely.rawValue, Int32(KAGE_STEALTH_SHARE_LIKELY.rawValue))
    }

    func testInvalidPointersAndMissingHudReturnErrors() {
        XCTAssertEqual(kage_stealth_protect_window(nil), StealthStatus.invalidArg.rawValue)
        XCTAssertEqual(kage_stealth_protect_window(UnsafeMutableRawPointer(bitPattern: 0xDEAD0)),
                       StealthStatus.windowNotFound.rawValue)
        XCTAssertEqual(kage_stealth_share_watcher_start(nil, nil), StealthStatus.invalidArg.rawValue)
        XCTAssertEqual(kage_stealth_hud_show(), StealthStatus.noHud.rawValue)
        XCTAssertEqual(kage_stealth_hud_hide(), StealthStatus.noHud.rawValue)
        XCTAssertEqual(kage_stealth_hud_destroy(), StealthStatus.ok.rawValue)
    }

    // MARK: Janelas

    func testProtectWindowFromAnyThread() {
        for callOffMain in [false, true] {
            let window = FakeWindow()
            window.collectionBehavior = [.moveToActiveSpace, .fullScreenPrimary]
            nonisolated(unsafe) let pointer = address(window)
            let status = callOffMain
                ? offMain { kage_stealth_protect_window(pointer) }
                : kage_stealth_protect_window(pointer)
            XCTAssertEqual(status, StealthStatus.ok.rawValue)
            XCTAssertEqual(window.sharingType, .none)
            XCTAssertEqual(window.collectionBehavior, StealthWindows.collectionBehavior)
        }
    }

    func testHideAllFromMainReturnsWithEverythingHidden() {
        let windows = [FakeWindow(), FakeWindow()]
        XCTAssertEqual(kage_stealth_hud_create(), StealthStatus.ok.rawValue)
        XCTAssertEqual(kage_stealth_hud_show(), StealthStatus.ok.rawValue)
        XCTAssertTrue(HudController.shared.panel!.isVisible)

        XCTAssertEqual(kage_stealth_hide_all(), StealthStatus.ok.rawValue)

        XCTAssertTrue(windows.allSatisfy { !$0.isVisible })
        XCTAssertFalse(HudController.shared.panel!.isVisible)
    }

    func testHideAllFromAnotherThread() {
        let window = FakeWindow()
        XCTAssertEqual(offMain { kage_stealth_hide_all() }, StealthStatus.ok.rawValue)
        XCTAssertFalse(window.isVisible)
    }

    func testMenuBarIconWindowIsRecognized() throws {
        // Se o macOS renomear a classe, este teste avisa antes de o ícone sumir.
        let type = try XCTUnwrap(NSClassFromString("NSStatusBarWindow") as? NSWindow.Type)
        let window = type.init(contentRect: .zero, styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        XCTAssertTrue(StealthWindows.isStatusBarWindow(window))
        XCTAssertFalse(StealthWindows.isStatusBarWindow(FakeWindow()))
    }

    // MARK: HUD

    func testHudPanelNeverTakesFocus() {
        let panel = HudPanel()
        XCTAssertFalse(panel.isVisible)
        XCTAssertTrue(panel.styleMask.contains(.nonactivatingPanel))
        XCTAssertFalse(panel.canBecomeKey)
        XCTAssertFalse(panel.canBecomeMain)
        XCTAssertFalse(panel.hidesOnDeactivate)
        XCTAssertEqual(panel.level, .floating)
        XCTAssertTrue(panel.ignoresMouseEvents)
        XCTAssertEqual(panel.title, "")
        XCTAssertEqual(panel.sharingType, .none)
        XCTAssertEqual(panel.collectionBehavior, StealthWindows.collectionBehavior)
    }

    func testHudStaysHiddenAfterHideAllWhenContentChanges() throws {
        XCTAssertEqual(kage_stealth_hud_create(), StealthStatus.ok.rawValue)
        let panel = try XCTUnwrap(HudController.shared.panel)
        XCTAssertFalse(panel.isVisible)
        XCTAssertEqual(kage_stealth_hud_show(), StealthStatus.ok.rawValue)
        XCTAssertEqual(kage_stealth_hide_all(), StealthStatus.ok.rawValue)

        for field in CaptionField.allCases {
            XCTAssertEqual(setText(field, "legenda"), StealthStatus.ok.rawValue)
            XCTAssertEqual(offMain { setText(field, "outra") }, StealthStatus.ok.rawValue)
        }
        panel.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(kage_stealth_hud_create(), StealthStatus.ok.rawValue)

        XCTAssertTrue(HudController.shared.panel === panel)
        XCTAssertFalse(panel.isVisible)
    }

    func testHidingErasesTheText() throws {
        for hide in [kage_stealth_hud_hide, kage_stealth_hide_all] {
            XCTAssertEqual(kage_stealth_hud_create(), StealthStatus.ok.rawValue)
            let caption = try XCTUnwrap(HudController.shared.panel).caption
            for field in CaptionField.allCases {
                XCTAssertEqual(setText(field, "segredo"), StealthStatus.ok.rawValue)
            }
            XCTAssertEqual(kage_stealth_hud_show(), StealthStatus.ok.rawValue)
            XCTAssertEqual(caption.text(.youFinal), "segredo")
            XCTAssertEqual(hide(), StealthStatus.ok.rawValue)
            XCTAssertTrue(CaptionField.allCases.allSatisfy { caption.text($0).isEmpty })
        }
    }

    func testTheTextIsDrawnBeforeShowingAndErasedAfterHiding() throws {
        XCTAssertEqual(kage_stealth_hud_create(), StealthStatus.ok.rawValue)
        let panel = try XCTUnwrap(HudController.shared.panel as? FakeHud)
        for text in ["primeiro", "segundo"] {
            XCTAssertEqual(setText(.youFinal, text), StealthStatus.ok.rawValue)
            XCTAssertTrue(panel.caption.isStale)
            XCTAssertEqual(kage_stealth_hud_show(), StealthStatus.ok.rawValue)
            XCTAssertEqual(panel.wasStaleWhenShown, false)
            XCTAssertEqual(kage_stealth_hide_all(), StealthStatus.ok.rawValue)
            XCTAssertFalse(panel.caption.isStale, "o desenho antigo continua no painel")
        }
    }

    func testSetTextValidatesAndCopies() throws {
        XCTAssertEqual(CaptionField.allCases.map(\.rawValue), [
            KAGE_STEALTH_HUD_YOU_FINAL, KAGE_STEALTH_HUD_YOU_PARTIAL,
            KAGE_STEALTH_HUD_MEETING_FINAL, KAGE_STEALTH_HUD_MEETING_PARTIAL,
            KAGE_STEALTH_HUD_STATUS, KAGE_STEALTH_HUD_NOTICE,
        ].map { Int32($0.rawValue) })
        XCTAssertEqual(hudMaxBytes, Int(KAGE_STEALTH_HUD_MAX_BYTES))
        XCTAssertEqual(setText(.notice, "sem painel"), StealthStatus.noHud.rawValue)

        XCTAssertEqual(kage_stealth_hud_create(), StealthStatus.ok.rawValue)
        let caption = try XCTUnwrap(HudController.shared.panel).caption
        var bytes = Array("ação 👩‍👩‍👧 שלום".utf8)
        XCTAssertEqual(kage_stealth_hud_set_text(0, bytes, bytes.count), StealthStatus.ok.rawValue)
        bytes = Array(repeating: 0x41, count: bytes.count)
        XCTAssertEqual(caption.text(.youFinal), "ação 👩‍👩‍👧 שלום")

        let invalid = StealthStatus.invalidArg.rawValue
        XCTAssertEqual(kage_stealth_hud_set_text(0, nil, 3), invalid)
        XCTAssertEqual(kage_stealth_hud_set_text(6, bytes, 1), invalid)
        XCTAssertEqual(kage_stealth_hud_set_text(-1, bytes, 1), invalid)
        XCTAssertEqual(kage_stealth_hud_set_text(0, bytes, -1), invalid)
        let huge = [UInt8](repeating: 0x41, count: hudMaxBytes + 1)
        XCTAssertEqual(kage_stealth_hud_set_text(0, huge, huge.count), invalid)
        XCTAssertEqual(caption.text(.youFinal), "ação 👩‍👩‍👧 שלום", "um erro não muda nada")

        XCTAssertEqual(kage_stealth_hud_set_text(0, [0x61, 0xFF, 0x62], 3), StealthStatus.ok.rawValue)
        XCTAssertEqual(caption.text(.youFinal), "a\u{FFFD}b")
        XCTAssertEqual(kage_stealth_hud_set_text(0, nil, 0), StealthStatus.ok.rawValue)
        XCTAssertEqual(caption.text(.youFinal), "")
    }

    func testHudCanBeRecreated() {
        XCTAssertEqual(kage_stealth_hud_create(), StealthStatus.ok.rawValue)
        XCTAssertEqual(kage_stealth_hud_destroy(), StealthStatus.ok.rawValue)
        XCTAssertNil(HudController.shared.panel)
        XCTAssertEqual(offMain { kage_stealth_hud_create() }, StealthStatus.ok.rawValue)
        XCTAssertEqual(offMain { kage_stealth_hud_show() }, StealthStatus.ok.rawValue)
        XCTAssertTrue(HudController.shared.panel!.isVisible)
    }

    // MARK: Observador pela C-ABI, com a leitura real do sistema

    func testShareWatcherLifecycleThroughHeader() {
        let ignore: KageStealthShareCallback = { _, _ in }
        XCTAssertEqual(kage_stealth_share_state(), ShareState.unknown.rawValue)
        XCTAssertEqual(kage_stealth_share_watcher_start(ignore, nil), StealthStatus.ok.rawValue)
        XCTAssertNotEqual(kage_stealth_share_state(), ShareState.unknown.rawValue)
        XCTAssertEqual(kage_stealth_share_watcher_start(ignore, nil), StealthStatus.alreadyRunning.rawValue)
        XCTAssertEqual(offMain { kage_stealth_share_watcher_stop() }, StealthStatus.ok.rawValue)
        XCTAssertEqual(kage_stealth_share_state(), ShareState.unknown.rawValue)
    }
}
