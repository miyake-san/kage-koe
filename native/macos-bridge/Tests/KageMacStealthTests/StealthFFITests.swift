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
    override func orderFrontRegardless() { shown = true }
    override func orderOut(_ sender: Any?) { shown = false }
}

private func address(_ object: AnyObject) -> UnsafeMutableRawPointer {
    Unmanaged.passUnretained(object).toOpaque()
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
        XCTAssertEqual(panel.sharingType, .none)
        XCTAssertEqual(panel.collectionBehavior, StealthWindows.collectionBehavior)
    }

    func testHudStaysHiddenAfterHideAllWhenContentChanges() throws {
        XCTAssertEqual(kage_stealth_hud_create(), StealthStatus.ok.rawValue)
        let panel = try XCTUnwrap(HudController.shared.panel)
        XCTAssertFalse(panel.isVisible)
        XCTAssertEqual(kage_stealth_hud_show(), StealthStatus.ok.rawValue)
        XCTAssertEqual(kage_stealth_hide_all(), StealthStatus.ok.rawValue)

        try XCTUnwrap(HudController.shared.contentView).addSubview(NSTextField(labelWithString: "legenda"))
        panel.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(kage_stealth_hud_create(), StealthStatus.ok.rawValue)

        XCTAssertTrue(HudController.shared.panel === panel)
        XCTAssertFalse(panel.isVisible)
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
