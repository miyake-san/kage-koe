// Backend legado: `SFSpeechRecognizer` com `requiresOnDeviceRecognition = true` (macOS 14+, inclusive
// 26). Cada fala detectada pelo VAD do Rust vira uma `SFSpeechRecognitionTask` própria:
// parciais ao vivo enquanto a pessoa fala, resultado final no hangover de silêncio. Como o VAD
// limita a fala a 10 s, nunca chegamos ao limite de ~60 s por tarefa do SFSpeechRecognizer.
//
// Armadilha (hardware, 2026-12-07): uma tarefa de reconhecimento por processo; abrir uma segunda
// cancela a primeira (`erro 301`). Quem serializa é o `SequentialRecognizer` do Rust.
//
// Fila de callbacks: o `SFSpeechRecognizer` entrega resultados na main queue por padrão, que
// não roda numa CLI headless; usamos uma `OperationQueue` serial própria.

import AVFoundation
import Foundation
import KageMacFFI
import Speech

/// Erro do Speech para "nenhuma fala reconhecida" (kAFAssistantErrorDomain 1110): não é falha.
private func isNoSpeechError(_ error: Error) -> Bool {
    let ns = error as NSError
    return ns.domain == "kAFAssistantErrorDomain" && (ns.code == 1110 || ns.code == 203)
}

final class LegacySpeechSession: SpeechUtteranceSession {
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
        emitSpeechEvent(callback: callback, userData: userData, id: id, start: start, end: end, text: text,
                        confidence: confidence, isFinal: isFinal, errorCode: errorCode, errorText: errorText)
    }
}

/// Status do idioma no `SFSpeechRecognizer` (sem checar a permissão TCC; quem chama já checou).
func legacyLocaleStatus(_ identifier: String) -> KageSpeechLocaleStatus {
    guard let recognizer = SFSpeechRecognizer(locale: Locale(identifier: identifier)) else {
        return KAGE_SPEECH_LOCALE_UNSUPPORTED
    }
    return recognizer.supportsOnDeviceRecognition ? KAGE_SPEECH_LOCALE_READY : KAGE_SPEECH_LOCALE_NEEDS_DOWNLOAD
}
