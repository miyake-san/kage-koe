// Apple Speech on-device para `kage-core-stt` (contrato: include/kage_mac_speech.h).
//
// Backend atual: `SFSpeechRecognizer` com `requiresOnDeviceRecognition = true` (macOS 14+, inclusive
// 26). Cada fala detectada pelo VAD do Rust vira uma `SFSpeechRecognitionTask` própria:
// parciais ao vivo enquanto a pessoa fala, resultado final no hangover de silêncio. Como o VAD
// limita a fala a 25 s, nunca chegamos ao limite de ~60 s por tarefa do SFSpeechRecognizer.
// O backend `SpeechAnalyzer`/`SpeechTranscriber` (macOS 26) fica para uma etapa seguinte.
//
// Fila de callbacks: o `SFSpeechRecognizer` entrega resultados na main queue por padrão, que
// não roda numa CLI headless; usamos uma `OperationQueue` serial própria.

import AVFoundation
import Foundation
import KageMacFFI
import Speech

private func status(_ s: KageSpeechStatus) -> Int32 { Int32(s.rawValue) }

/// Erro do Speech para "nenhuma fala reconhecida" (kAFAssistantErrorDomain 1110): não é falha.
private func isNoSpeechError(_ error: Error) -> Bool {
    let ns = error as NSError
    return ns.domain == "kAFAssistantErrorDomain" && (ns.code == 1110 || ns.code == 203)
}

final class SpeechSession {
    private let recognizer: SFSpeechRecognizer
    private let format: AVAudioFormat
    private let hotwords: [String]
    private let partials: Bool
    private let callback: KageSpeechCallbackFn
    private let userData: UnsafeMutableRawPointer?
    private let callbackQueue: OperationQueue

    /// Protege `closed` e as tarefas; o callback para o Rust só roda com o lock e `!closed`,
    /// então depois de `destroy()` nenhum callback chega ao Rust.
    private let lock = NSLock()
    private var closed = false
    private var currentRequest: SFSpeechAudioBufferRecognitionRequest?
    private var tasks: [UInt64: SFSpeechRecognitionTask] = [:]

    init(recognizer: SFSpeechRecognizer, sampleRate: Double, hotwords: [String], partials: Bool,
         callback: @escaping KageSpeechCallbackFn, userData: UnsafeMutableRawPointer?) throws
    {
        guard let format = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: sampleRate,
                                         channels: 1, interleaved: false)
        else { throw NSError(domain: "KageMacSpeech", code: 1) }
        self.recognizer = recognizer
        self.format = format
        self.hotwords = hotwords
        self.partials = partials
        self.callback = callback
        self.userData = userData
        callbackQueue = OperationQueue()
        callbackQueue.maxConcurrentOperationCount = 1
        callbackQueue.name = "dev.miyake.kagekoe.speech.results"
        recognizer.queue = callbackQueue
    }

    func beginUtterance(id: UInt64, startMs: UInt64) -> Int32 {
        lock.lock()
        defer { lock.unlock() }
        guard !closed else { return status(KAGE_SPEECH_ERR_INVALID_ARG) }
        currentRequest?.endAudio()

        let request = SFSpeechAudioBufferRecognitionRequest()
        request.requiresOnDeviceRecognition = true // nunca envia áudio aos servidores da Apple
        request.shouldReportPartialResults = partials
        request.contextualStrings = hotwords
        request.addsPunctuation = true
        let task = recognizer.recognitionTask(with: request) { [weak self] result, error in
            self?.handle(id: id, startMs: startMs, result: result, error: error)
        }
        tasks[id] = task
        currentRequest = request
        return status(KAGE_SPEECH_OK)
    }

    func push(_ samples: UnsafePointer<Float>, count: Int) -> Int32 {
        guard count > 0 else { return status(KAGE_SPEECH_OK) }
        lock.lock()
        let request = closed ? nil : currentRequest
        lock.unlock()
        guard let request else { return status(KAGE_SPEECH_ERR_NO_UTTERANCE) }
        guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(count)),
              let channel = buffer.floatChannelData?[0]
        else { return status(KAGE_SPEECH_ERR_INTERNAL) }
        channel.update(from: samples, count: count)
        buffer.frameLength = AVAudioFrameCount(count)
        request.append(buffer)
        return status(KAGE_SPEECH_OK)
    }

    func endUtterance() -> Int32 {
        lock.lock()
        defer { lock.unlock() }
        guard let request = currentRequest else { return status(KAGE_SPEECH_ERR_NO_UTTERANCE) }
        request.endAudio()
        currentRequest = nil
        return status(KAGE_SPEECH_OK)
    }

    func destroy() {
        lock.lock()
        closed = true
        let pending = Array(tasks.values)
        tasks.removeAll()
        currentRequest?.endAudio()
        currentRequest = nil
        lock.unlock()
        pending.forEach { $0.cancel() }
    }

    // MARK: Resultados (fila serial própria)

    private func handle(id: UInt64, startMs: UInt64, result: SFSpeechRecognitionResult?, error: Error?) {
        lock.lock()
        defer { lock.unlock() }
        guard !closed else { return }

        if let result {
            let transcription = result.bestTranscription
            let segments = transcription.segments
            let offsetStart = segments.first.map { UInt64(max(0, $0.timestamp) * 1000) } ?? 0
            let offsetEnd = segments.last.map { UInt64(max(0, $0.timestamp + $0.duration) * 1000) } ?? 0
            var confidence: Float = -1
            if result.isFinal, !segments.isEmpty {
                confidence = segments.map(\.confidence).reduce(0, +) / Float(segments.count)
            }
            emit(id: id, start: startMs + offsetStart, end: startMs + max(offsetEnd, offsetStart),
                 text: transcription.formattedString, confidence: confidence, isFinal: result.isFinal,
                 errorCode: 0, errorText: nil)
            if result.isFinal {
                tasks[id] = nil
            }
            return
        }
        if let error {
            tasks[id] = nil
            if isNoSpeechError(error) {
                // Fala sem palavras reconhecíveis: fecha a utterance com texto vazio.
                emit(id: id, start: startMs, end: startMs, text: "", confidence: -1, isFinal: true,
                     errorCode: 0, errorText: nil)
            } else {
                emit(id: id, start: startMs, end: startMs, text: "", confidence: -1, isFinal: true,
                     errorCode: Int32((error as NSError).code), errorText: error.localizedDescription)
            }
        }
    }

    /// Chamado com `lock` adquirido.
    private func emit(id: UInt64, start: UInt64, end: UInt64, text: String, confidence: Float,
                      isFinal: Bool, errorCode: Int32, errorText: String?)
    {
        text.withCString { textPtr in
            func send(_ errPtr: UnsafePointer<CChar>?) {
                var event = KageSpeechEventC(utterance_id: id, start_ms: start, end_ms: end, text_utf8: textPtr,
                                             confidence: confidence, is_final: isFinal, error_code: errorCode,
                                             error_utf8: errPtr)
                callback(userData, &event)
            }
            if let errorText {
                errorText.withCString { send($0) }
            } else {
                send(nil)
            }
        }
    }
}

// MARK: - Exportações C-ABI (`include/kage_mac_speech.h`)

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

@_cdecl("kage_speech_check_locale")
public func kageSpeechCheckLocale(_ locale: UnsafePointer<CChar>?) -> Int32 {
    switch SFSpeechRecognizer.authorizationStatus() {
    case .denied, .restricted: return Int32(KAGE_SPEECH_TCC_DENIED.rawValue)
    case .notDetermined: return Int32(KAGE_SPEECH_NEEDS_AUTHORIZATION.rawValue)
    default: break
    }
    guard let locale, let recognizer = SFSpeechRecognizer(locale: Locale(identifier: String(cString: locale))) else {
        return Int32(KAGE_SPEECH_LOCALE_UNSUPPORTED.rawValue)
    }
    return Int32(recognizer.supportsOnDeviceRecognition
        ? KAGE_SPEECH_LOCALE_READY.rawValue
        : KAGE_SPEECH_LOCALE_NEEDS_DOWNLOAD.rawValue)
}

@_cdecl("kage_speech_session_create")
public func kageSpeechSessionCreate(_ locale: UnsafePointer<CChar>?,
                                    _ sampleRateHz: UInt32,
                                    _ hotwords: UnsafePointer<UnsafePointer<CChar>?>?,
                                    _ hotwordsCount: Int,
                                    _ enablePartials: Bool,
                                    _ callback: KageSpeechCallbackFn?,
                                    _ userData: UnsafeMutableRawPointer?,
                                    _ outStatus: UnsafeMutablePointer<Int32>?) -> UnsafeMutableRawPointer?
{
    func fail(_ s: KageSpeechStatus) -> UnsafeMutableRawPointer? {
        outStatus?.pointee = status(s)
        return nil
    }
    guard let locale, let callback, sampleRateHz > 0 else { return fail(KAGE_SPEECH_ERR_INVALID_ARG) }
    let auth = SFSpeechRecognizer.authorizationStatus()
    guard auth == .authorized else { return fail(KAGE_SPEECH_ERR_TCC) }
    guard let recognizer = SFSpeechRecognizer(locale: Locale(identifier: String(cString: locale))) else {
        return fail(KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE)
    }
    guard recognizer.supportsOnDeviceRecognition else { return fail(KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE) }

    var words: [String] = []
    if let hotwords, hotwordsCount > 0 {
        words = UnsafeBufferPointer(start: hotwords, count: hotwordsCount).compactMap { $0.map { String(cString: $0) } }
    }
    do {
        let session = try SpeechSession(recognizer: recognizer, sampleRate: Double(sampleRateHz), hotwords: words,
                                        partials: enablePartials, callback: callback, userData: userData)
        outStatus?.pointee = status(KAGE_SPEECH_OK)
        return Unmanaged.passRetained(session).toOpaque()
    } catch {
        return fail(KAGE_SPEECH_ERR_INTERNAL)
    }
}

private func speechSession(_ handle: UnsafeMutableRawPointer) -> SpeechSession {
    Unmanaged<SpeechSession>.fromOpaque(handle).takeUnretainedValue()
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
    let unmanaged = Unmanaged<SpeechSession>.fromOpaque(handle)
    unmanaged.takeUnretainedValue().destroy()
    unmanaged.release()
}
