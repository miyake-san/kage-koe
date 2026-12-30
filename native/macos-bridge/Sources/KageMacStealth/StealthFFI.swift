// C-ABI de `include/kage_mac_stealth.h`. O contrato está documentado lá.

import AppKit

/// Espelho de `KageStealthStatus`; um teste compara os dois.
enum StealthStatus: Int32 {
    case ok = 0
    case invalidArg = -1
    case noApp = -2
    case windowNotFound = -3
    case noHud = -4
    case alreadyRunning = -5
}

/// Espelho de `KageStealthShareState`.
enum ShareState: Int32 {
    case unknown = 0
    case notDetected = 1
    case likely = 2
}

/// Roda na thread principal e espera o resultado. Na própria principal, roda direto: um
/// `DispatchQueue.main.sync` ali travaria.
private func onMain(_ work: @MainActor () -> Int32) -> Int32 {
    if Thread.isMainThread {
        return MainActor.assumeIsolated(work)
    }
    return DispatchQueue.main.sync { MainActor.assumeIsolated(work) }
}

@_cdecl("kage_stealth_protect_window")
public func kageStealthProtectWindow(_ nsWindow: UnsafeMutableRawPointer?) -> Int32 {
    guard let nsWindow else { return StealthStatus.invalidArg.rawValue }
    return onMain {
        guard let app = NSApp else { return StealthStatus.noApp.rawValue }
        guard let window = StealthWindows.find(nsWindow, in: app) else {
            return StealthStatus.windowNotFound.rawValue
        }
        StealthWindows.protect(window)
        return StealthStatus.ok.rawValue
    }
}

@_cdecl("kage_stealth_hide_all")
public func kageStealthHideAll() -> Int32 {
    onMain {
        StealthWindows.hideAll()
        return StealthStatus.ok.rawValue
    }
}

@_cdecl("kage_stealth_hud_create")
public func kageStealthHudCreate() -> Int32 {
    onMain {
        guard NSApp != nil else { return StealthStatus.noApp.rawValue }
        HudController.shared.create()
        return StealthStatus.ok.rawValue
    }
}

@_cdecl("kage_stealth_hud_show")
public func kageStealthHudShow() -> Int32 {
    onMain { (HudController.shared.show() ? StealthStatus.ok : .noHud).rawValue }
}

@_cdecl("kage_stealth_hud_hide")
public func kageStealthHudHide() -> Int32 {
    onMain { (HudController.shared.hide() ? StealthStatus.ok : .noHud).rawValue }
}

/// Espelho de `KAGE_STEALTH_HUD_MAX_BYTES`.
let hudMaxBytes = 16 * 1024

@_cdecl("kage_stealth_hud_set_text")
public func kageStealthHudSetText(_ field: Int32, _ utf8: UnsafePointer<UInt8>?, _ len: Int) -> Int32 {
    guard let field = CaptionField(rawValue: field), (0...hudMaxBytes).contains(len),
          utf8 != nil || len == 0
    else { return StealthStatus.invalidArg.rawValue }
    // Copiado aqui, na thread de quem chama. Bytes inválidos viram U+FFFD.
    let text = String(decoding: UnsafeBufferPointer(start: utf8, count: len), as: UTF8.self)
    return onMain { (HudController.shared.setText(field, text) ? StealthStatus.ok : .noHud).rawValue }
}

@_cdecl("kage_stealth_hud_destroy")
public func kageStealthHudDestroy() -> Int32 {
    onMain {
        HudController.shared.destroy()
        return StealthStatus.ok.rawValue
    }
}

@_cdecl("kage_stealth_share_watcher_start")
public func kageStealthShareWatcherStart(
    _ callback: (@convention(c) (UnsafeMutableRawPointer?, Bool) -> Void)?,
    _ userData: UnsafeMutableRawPointer?
) -> Int32 {
    guard let callback else { return StealthStatus.invalidArg.rawValue }
    let sampler = SystemSampler()
    let sample = { ScreenShareRule.detect(sampler.snapshot()) != nil }
    // Na thread de quem chama, para não ocupar a principal à toa.
    let first = sample()
    return onMain {
        let started = ScreenShareWatcher.shared.start(first: first, sample: sample,
                                                      callback: callback, userData: userData)
        return (started ? StealthStatus.ok : .alreadyRunning).rawValue
    }
}

@_cdecl("kage_stealth_share_watcher_stop")
public func kageStealthShareWatcherStop() -> Int32 {
    onMain {
        ScreenShareWatcher.shared.stop()
        return StealthStatus.ok.rawValue
    }
}

@_cdecl("kage_stealth_share_state")
public func kageStealthShareState() -> Int32 {
    onMain {
        switch ScreenShareWatcher.shared.isSharing {
        case nil: return ShareState.unknown.rawValue
        case false?: return ShareState.notDetected.rawValue
        case true?: return ShareState.likely.rawValue
        }
    }
}
