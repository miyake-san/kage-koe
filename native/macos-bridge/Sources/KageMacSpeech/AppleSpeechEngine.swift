// Exportações C-ABI do Apple Speech on-device para `kage-core-stt` (contrato: include/kage_mac_speech.h).
//
// Dois backends concretos atrás do mesmo contrato:
// - `SpeechAnalyzer` + `SpeechTranscriber` (macOS 26+; `AnalyzerSpeechSession.swift`);
// - `SFSpeechRecognizer` on-device (macOS 14+; `LegacySpeechSession.swift`).
// Quem escolhe entre eles (`Auto`/`Analyzer`/`Legacy`) é o Rust; aqui o backend chega concreto.
//
// Nada daqui baixa assets: a única função que baixa é `kage_speech_install_locale_assets`,
// chamada de forma explícita.

import Foundation
import KageMacFFI
import Speech

@_cdecl("kage_speech_abi_version")
public func kageSpeechAbiVersion() -> UInt32 {
    UInt32(KAGE_SPEECH_ABI_VERSION)
}

@_cdecl("kage_speech_authorization_status")
public func kageSpeechAuthorizationStatus() -> Int32 {
    Int32(SFSpeechRecognizer.authorizationStatus().rawValue)
}

@_cdecl("kage_speech_request_authorization")
public func kageSpeechRequestAuthorization() -> Int32 {
    let current = SFSpeechRecognizer.authorizationStatus()
    guard current == .notDetermined else { return Int32(current.rawValue) }
    let semaphore = DispatchSemaphore(value: 0)
    let box = StatusBox()
    SFSpeechRecognizer.requestAuthorization { granted in
        box.value = granted
        semaphore.signal()
    }
    _ = semaphore.wait(timeout: .now() + 300)
    return Int32((box.value ?? SFSpeechRecognizer.authorizationStatus()).rawValue)
}

private final class StatusBox: @unchecked Sendable {
    var value: SFSpeechRecognizerAuthorizationStatus?
}

/// Tempo máximo para consultas de idioma/assets do analyzer (só consulta, sem download).
private let analyzerQueryTimeout: TimeInterval = 30
/// Tempo máximo para preparar uma sessão do analyzer.
private let analyzerCreateTimeout: TimeInterval = 60
/// Tempo máximo da instalação explícita de assets (download).
private let analyzerInstallTimeout: TimeInterval = 1800

@_cdecl("kage_speech_backend_available")
public func kageSpeechBackendAvailable(_ backend: Int32) -> Bool {
    switch backend {
    case backendLegacy:
        return true
    case backendAnalyzer:
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) { return analyzerIsAvailable() }
        #endif
        return false
    default:
        return false
    }
}

@_cdecl("kage_speech_check_locale")
public func kageSpeechCheckLocale(_ locale: UnsafePointer<CChar>?, _ backend: Int32) -> Int32 {
    switch SFSpeechRecognizer.authorizationStatus() {
    case .denied, .restricted: return localeStatus(KAGE_SPEECH_TCC_DENIED)
    case .notDetermined: return localeStatus(KAGE_SPEECH_NEEDS_AUTHORIZATION)
    default: break
    }
    guard let locale else { return localeStatus(KAGE_SPEECH_LOCALE_UNSUPPORTED) }
    let identifier = String(cString: locale)
    switch backend {
    case backendLegacy:
        return localeStatus(legacyLocaleStatus(identifier))
    case backendAnalyzer:
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            let result = runBlocking(timeout: analyzerQueryTimeout) { await analyzerLocaleStatus(identifier) }
            return localeStatus(result ?? KAGE_SPEECH_LOCALE_UNSUPPORTED)
        }
        #endif
        return localeStatus(KAGE_SPEECH_LOCALE_UNSUPPORTED)
    default:
        return localeStatus(KAGE_SPEECH_LOCALE_UNSUPPORTED)
    }
}

@_cdecl("kage_speech_install_locale_assets")
public func kageSpeechInstallLocaleAssets(_ locale: UnsafePointer<CChar>?) -> Int32 {
    guard let locale else { return status(KAGE_SPEECH_ERR_INVALID_ARG) }
    #if compiler(>=6.2)
    if #available(macOS 26.0, *) {
        let identifier = String(cString: locale)
        return runBlocking(timeout: analyzerInstallTimeout) { await analyzerInstallAssets(identifier) }
            ?? status(KAGE_SPEECH_ERR_INTERNAL)
    }
    #endif
    return status(KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE)
}

@_cdecl("kage_speech_session_create")
public func kageSpeechSessionCreate(_ locale: UnsafePointer<CChar>?,
                                    _ sampleRateHz: UInt32,
                                    _ hotwords: UnsafePointer<UnsafePointer<CChar>?>?,
                                    _ hotwordsCount: Int,
                                    _ enablePartials: Bool,
                                    _ callback: KageSpeechCallbackFn?,
                                    _ userData: UnsafeMutableRawPointer?,
                                    _ backend: Int32,
                                    _ outStatus: UnsafeMutablePointer<Int32>?) -> UnsafeMutableRawPointer?
{
    func fail(_ code: Int32) -> UnsafeMutableRawPointer? {
        outStatus?.pointee = code
        return nil
    }
    guard let locale, let callback, sampleRateHz > 0 else { return fail(status(KAGE_SPEECH_ERR_INVALID_ARG)) }
    guard backend == backendLegacy || backend == backendAnalyzer else {
        return fail(status(KAGE_SPEECH_ERR_INVALID_ARG))
    }
    guard SFSpeechRecognizer.authorizationStatus() == .authorized else { return fail(status(KAGE_SPEECH_ERR_TCC)) }

    let identifier = String(cString: locale)
    var words: [String] = []
    if let hotwords, hotwordsCount > 0 {
        words = UnsafeBufferPointer(start: hotwords, count: hotwordsCount).compactMap { $0.map { String(cString: $0) } }
    }

    let impl: SpeechUtteranceSession
    if backend == backendAnalyzer {
        #if compiler(>=6.2)
        guard #available(macOS 26.0, *) else { return fail(status(KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE)) }
        let prepared = runBlocking(timeout: analyzerCreateTimeout) {
            await AnalyzerSpeechSession.make(localeIdentifier: identifier, sampleRate: Double(sampleRateHz),
                                             hotwords: words, partials: enablePartials,
                                             callback: callback, userData: userData)
        }
        guard let (session, code) = prepared else { return fail(status(KAGE_SPEECH_ERR_INTERNAL)) }
        guard let session else { return fail(code) }
        impl = session
        #else
        return fail(status(KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE))
        #endif
    } else {
        guard let recognizer = SFSpeechRecognizer(locale: Locale(identifier: identifier)) else {
            return fail(status(KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE))
        }
        guard recognizer.supportsOnDeviceRecognition else { return fail(status(KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE)) }
        do {
            impl = try LegacySpeechSession(recognizer: recognizer, sampleRate: Double(sampleRateHz), hotwords: words,
                                           partials: enablePartials, callback: callback, userData: userData)
        } catch {
            return fail(status(KAGE_SPEECH_ERR_INTERNAL))
        }
    }
    outStatus?.pointee = status(KAGE_SPEECH_OK)
    return Unmanaged.passRetained(SpeechSessionBox(impl)).toOpaque()
}

private func speechSession(_ handle: UnsafeMutableRawPointer) -> SpeechUtteranceSession {
    Unmanaged<SpeechSessionBox>.fromOpaque(handle).takeUnretainedValue().impl
}

@_cdecl("kage_speech_utterance_begin")
public func kageSpeechUtteranceBegin(_ handle: UnsafeMutableRawPointer?, _ utteranceId: UInt64, _ startMs: UInt64) -> Int32 {
    guard let handle else { return status(KAGE_SPEECH_ERR_INVALID_ARG) }
    return speechSession(handle).beginUtterance(id: utteranceId, startMs: startMs)
}

@_cdecl("kage_speech_push_pcm_f32")
public func kageSpeechPushPcmF32(_ handle: UnsafeMutableRawPointer?, _ samples: UnsafePointer<Float>?, _ count: Int) -> Int32 {
    guard let handle, let samples else { return status(KAGE_SPEECH_ERR_INVALID_ARG) }
    return speechSession(handle).push(samples, count: count)
}

@_cdecl("kage_speech_utterance_end")
public func kageSpeechUtteranceEnd(_ handle: UnsafeMutableRawPointer?) -> Int32 {
    guard let handle else { return status(KAGE_SPEECH_ERR_INVALID_ARG) }
    return speechSession(handle).endUtterance()
}

@_cdecl("kage_speech_session_destroy")
public func kageSpeechSessionDestroy(_ handle: UnsafeMutableRawPointer?) {
    guard let handle else { return }
    let unmanaged = Unmanaged<SpeechSessionBox>.fromOpaque(handle)
    unmanaged.takeUnretainedValue().impl.destroy()
    unmanaged.release()
}
