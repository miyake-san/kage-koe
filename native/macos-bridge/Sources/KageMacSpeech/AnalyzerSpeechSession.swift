// Backend moderno: `SpeechAnalyzer` + `SpeechTranscriber` (macOS 26+). RFC 02 §3.2.
//
// Compilado só com Swift >= 6.2 (SDK do macOS 26); com toolchain mais antigo a ponte continua
// compilando e o analyzer fica "indisponível" (o Rust cai para o legado em `Auto`).
//
// Mapeamento do contrato "uma fala por vez" (begin / push / end) para o analyzer: cada fala abre
// seu próprio `SpeechAnalyzer` alimentado por um `AsyncStream<AnalyzerInput>`; `end` fecha o stream
// e chama `finalizeAndFinishThroughEndOfInput()`. Os resultados voláteis viram parciais
// (cumulativos: finalizados + volátil) e UM evento final é emitido quando o `results` termina,
// exatamente como no legado. Os modelos do idioma são mantidos por `modelRetention: .lingering`,
// o que evita recarregar o modelo a cada fala sem prendê-lo na RAM pela vida do processo.
//
// Assets (`AssetInventory`): NADA é baixado aqui. `analyzerLocaleStatus` só consulta e a criação da
// sessão exige o idioma instalado; a instalação é a função explícita `analyzerInstallAssets`.

#if compiler(>=6.2)

import AVFoundation
import CoreMedia
import Foundation
import KageMacFFI
import Speech

// MARK: - Assets e idioma (somente consulta, exceto `analyzerInstallAssets`)

@available(macOS 26.0, *)
private func makeTranscriber(locale: Locale, partials: Bool) -> SpeechTranscriber {
    SpeechTranscriber(locale: locale,
                      transcriptionOptions: [],
                      reportingOptions: partials ? [.volatileResults] : [],
                      attributeOptions: [.audioTimeRange, .transcriptionConfidence])
}

/// O `SpeechTranscriber` existe e está disponível neste Mac (hardware/região suportados)?
@available(macOS 26.0, *)
func analyzerIsAvailable() -> Bool {
    SpeechTranscriber.isAvailable
}

/// Idioma do sistema equivalente ao pedido (ex.: "pt-BR"), ou `nil` se o analyzer não o suporta.
@available(macOS 26.0, *)
private func analyzerLocale(_ identifier: String) async -> Locale? {
    guard SpeechTranscriber.isAvailable else { return nil }
    return await SpeechTranscriber.supportedLocale(equivalentTo: Locale(identifier: identifier))
}

@available(macOS 26.0, *)
func analyzerLocaleStatus(_ identifier: String) async -> KageSpeechLocaleStatus {
    guard let locale = await analyzerLocale(identifier) else { return KAGE_SPEECH_LOCALE_UNSUPPORTED }
    switch await AssetInventory.status(forModules: [makeTranscriber(locale: locale, partials: false)]) {
    case .installed: return KAGE_SPEECH_LOCALE_READY
    case .supported, .downloading: return KAGE_SPEECH_LOCALE_NEEDS_DOWNLOAD
    case .unsupported: return KAGE_SPEECH_LOCALE_UNSUPPORTED
    @unknown default: return KAGE_SPEECH_LOCALE_UNSUPPORTED
    }
}

/// ÚNICO ponto que baixa assets: chamado só por `kage_speech_install_locale_assets`.
@available(macOS 26.0, *)
func analyzerInstallAssets(_ identifier: String) async -> Int32 {
    guard SpeechTranscriber.isAvailable else { return status(KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE) }
    guard let locale = await analyzerLocale(identifier) else { return status(KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE) }
    do {
        let transcriber = makeTranscriber(locale: locale, partials: false)
        if let request = try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) {
            try await request.downloadAndInstall()
        }
        _ = try? await AssetInventory.reserve(locale: locale)
        return status(KAGE_SPEECH_OK)
    } catch {
        return status(KAGE_SPEECH_ERR_INTERNAL)
    }
}

// MARK: - Sessão

/// Estado de uma fala em andamento. Campos mutáveis protegidos pelo lock da sessão.
@available(macOS 26.0, *)
private final class Utterance {
    let id: UInt64
    let startMs: UInt64
    let analyzer: SpeechAnalyzer
    let transcriber: SpeechTranscriber
    let input: AsyncStream<AnalyzerInput>.Continuation
    var resultsTask: Task<Void, Never>?
    var finalizedText = ""
    var firstStart: Double?
    var lastEnd: Double = 0
    var confidenceSum: Double = 0
    var confidenceCount = 0
    var finalSent = false

    init(id: UInt64, startMs: UInt64, analyzer: SpeechAnalyzer, transcriber: SpeechTranscriber,
         input: AsyncStream<AnalyzerInput>.Continuation)
    {
        self.id = id
        self.startMs = startMs
        self.analyzer = analyzer
        self.transcriber = transcriber
        self.input = input
    }
}

private func millis(_ seconds: Double) -> UInt64 {
    seconds.isFinite && seconds > 0 ? UInt64(seconds * 1000) : 0
}

private func joined(_ a: String, _ b: String) -> String {
    a.isEmpty ? b : (b.isEmpty ? a : a + " " + b)
}

@available(macOS 26.0, *)
final class AnalyzerSpeechSession: SpeechUtteranceSession {
    private let locale: Locale
    private let partials: Bool
    private let context: AnalysisContext
    /// Float32 mono na taxa da sessão (o que o Rust empurra).
    private let inputFormat: AVAudioFormat
    /// Formato que o analyzer pede (normalmente Int16 16 kHz mono).
    private let analyzerFormat: AVAudioFormat
    private let converter: AVAudioConverter?
    private let convertLock = NSLock()
    private let callback: KageSpeechCallbackFn
    private let userData: UnsafeMutableRawPointer?

    /// Protege `closed`, `current`, `running` e os campos de `Utterance`; o callback para o Rust só
    /// roda com o lock e `!closed`, então depois de `destroy()` nenhum callback chega ao Rust.
    private let lock = NSLock()
    private var closed = false
    private var current: Utterance?
    private var running: [UInt64: Utterance] = [:]

    private init(locale: Locale, partials: Bool, context: AnalysisContext, inputFormat: AVAudioFormat,
                 analyzerFormat: AVAudioFormat, converter: AVAudioConverter?,
                 callback: @escaping KageSpeechCallbackFn, userData: UnsafeMutableRawPointer?)
    {
        self.locale = locale
        self.partials = partials
        self.context = context
        self.inputFormat = inputFormat
        self.analyzerFormat = analyzerFormat
        self.converter = converter
        self.callback = callback
        self.userData = userData
    }

    /// Prepara a sessão. Não baixa nada: sem assets instalados devolve `ERR_ASSETS_NOT_INSTALLED`.
    static func make(localeIdentifier: String, sampleRate: Double, hotwords: [String], partials: Bool,
                     callback: @escaping KageSpeechCallbackFn,
                     userData: UnsafeMutableRawPointer?) async -> (AnalyzerSpeechSession?, Int32)
    {
        guard SpeechTranscriber.isAvailable else { return (nil, status(KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE)) }
        guard let locale = await analyzerLocale(localeIdentifier) else {
            return (nil, status(KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE))
        }
        let probe = makeTranscriber(locale: locale, partials: partials)
        switch await AssetInventory.status(forModules: [probe]) {
        case .installed: break
        case .supported, .downloading: return (nil, status(KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED))
        case .unsupported: return (nil, status(KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE))
        @unknown default: return (nil, status(KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE))
        }
        // Já instalado: reservar o idioma não baixa nada (falha de cota é ignorada).
        _ = try? await AssetInventory.reserve(locale: locale)

        guard let inputFormat = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: sampleRate,
                                              channels: 1, interleaved: false),
              let analyzerFormat = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [probe],
                                                                                  considering: inputFormat)
        else { return (nil, status(KAGE_SPEECH_ERR_INTERNAL)) }
        var converter: AVAudioConverter?
        if inputFormat != analyzerFormat {
            guard let c = AVAudioConverter(from: inputFormat, to: analyzerFormat) else {
                return (nil, status(KAGE_SPEECH_ERR_INTERNAL))
            }
            converter = c
        }
        let context = AnalysisContext()
        if !hotwords.isEmpty {
            context.contextualStrings[.general] = hotwords
        }
        let session = AnalyzerSpeechSession(locale: locale, partials: partials, context: context,
                                            inputFormat: inputFormat, analyzerFormat: analyzerFormat,
                                            converter: converter, callback: callback, userData: userData)
        return (session, status(KAGE_SPEECH_OK))
    }

    // MARK: SpeechUtteranceSession

    func beginUtterance(id: UInt64, startMs: UInt64) -> Int32 {
        lock.lock()
        defer { lock.unlock() }
        guard !closed else { return status(KAGE_SPEECH_ERR_INVALID_ARG) }
        if let previous = current {
            current = nil
            closeInput(of: previous)
        }

        // Um transcriber e um analyzer novos por fala: um módulo só atende um analyzer.
        let transcriber = makeTranscriber(locale: locale, partials: partials)
        let (stream, continuation) = AsyncStream<AnalyzerInput>.makeStream()
        let analyzer = SpeechAnalyzer(inputSequence: stream, modules: [transcriber],
                                      options: SpeechAnalyzer.Options(priority: .userInitiated,
                                                                      modelRetention: .lingering),
                                      analysisContext: context)
        let utterance = Utterance(id: id, startMs: startMs, analyzer: analyzer, transcriber: transcriber,
                                  input: continuation)
        convertLock.lock()
        converter?.reset()
        convertLock.unlock()

        utterance.resultsTask = Task { [weak self] in
            do {
                for try await result in transcriber.results {
                    self?.handle(utterance, result)
                }
                self?.finish(utterance, error: nil)
            } catch {
                self?.finish(utterance, error: error)
            }
        }
        running[id] = utterance
        current = utterance
        return status(KAGE_SPEECH_OK)
    }

    func push(_ samples: UnsafePointer<Float>, count: Int) -> Int32 {
        guard count > 0 else { return status(KAGE_SPEECH_OK) }
        lock.lock()
        let utterance = closed ? nil : current
        lock.unlock()
        guard let utterance else { return status(KAGE_SPEECH_ERR_NO_UTTERANCE) }

        guard let source = AVAudioPCMBuffer(pcmFormat: inputFormat, frameCapacity: AVAudioFrameCount(count)),
              let channel = source.floatChannelData?[0]
        else { return status(KAGE_SPEECH_ERR_INTERNAL) }
        channel.update(from: samples, count: count)
        source.frameLength = AVAudioFrameCount(count)

        guard let buffer = convert(source) else { return status(KAGE_SPEECH_ERR_INTERNAL) }
        utterance.input.yield(AnalyzerInput(buffer: buffer))
        return status(KAGE_SPEECH_OK)
    }

    func endUtterance() -> Int32 {
        lock.lock()
        guard let utterance = current else {
            lock.unlock()
            return status(KAGE_SPEECH_ERR_NO_UTTERANCE)
        }
        current = nil
        closeInput(of: utterance)
        lock.unlock()
        return status(KAGE_SPEECH_OK)
    }

    func destroy() {
        lock.lock()
        closed = true
        let pending = Array(running.values)
        running.removeAll()
        current = nil
        lock.unlock()
        // Com `closed`, nada mais toca nestas falas (`handle`/`finish` saem cedo).
        pending.forEach(Self.teardown)
    }

    // MARK: Internos

    /// Libera uma fala que não vai produzir mais nada (erro, cancelamento ou `destroy`): fecha a
    /// entrada, cancela a tarefa do `results` e o próprio `SpeechAnalyzer`. Idempotente.
    ///
    /// Sem isto, uma finalização que falha deixava o analyzer, o transcriber (com o modelo) e a
    /// tarefa do `results` vivos até o fim do processo: o `results` nunca terminava e o ciclo
    /// `Utterance → resultsTask → closure → Utterance` não se desfazia.
    /// Chame com o `lock` da sessão, ou depois que nenhum outro caminho puder tocar na fala.
    private static func teardown(_ utterance: Utterance) {
        utterance.input.finish()
        let task = utterance.resultsTask
        utterance.resultsTask = nil
        task?.cancel()
        let analyzer = utterance.analyzer
        Task { await analyzer.cancelAndFinishNow() }
    }

    /// Fecha a entrada da fala e pede a finalização; o evento final sai quando o `results` termina.
    /// Pode ser chamado com ou sem `lock` (não toca no estado protegido).
    private func closeInput(of utterance: Utterance) {
        utterance.input.finish()
        Task { [weak self] in
            do {
                try await utterance.analyzer.finalizeAndFinishThroughEndOfInput()
            } catch {
                if let self {
                    // Emite o final com erro (o Rust refaz a fala) e libera o analyzer.
                    self.finish(utterance, error: error)
                } else {
                    // Sessão já destruída: ninguém mais toca nesta fala.
                    Self.teardown(utterance)
                }
            }
        }
    }

    private func convert(_ source: AVAudioPCMBuffer) -> AVAudioPCMBuffer? {
        guard let converter else { return source }
        let ratio = analyzerFormat.sampleRate / inputFormat.sampleRate
        let capacity = AVAudioFrameCount((Double(source.frameLength) * ratio).rounded(.up)) + 32
        guard let output = AVAudioPCMBuffer(pcmFormat: analyzerFormat, frameCapacity: capacity) else { return nil }
        convertLock.lock()
        defer { convertLock.unlock() }
        var supplied = false
        var error: NSError?
        let result = converter.convert(to: output, error: &error) { _, outStatus in
            if supplied {
                outStatus.pointee = .noDataNow
                return nil
            }
            supplied = true
            outStatus.pointee = .haveData
            return source
        }
        return (result == .error || error != nil) ? nil : output
    }

    /// Resultado do transcriber (fila cooperativa do Swift). Parciais só quando habilitados.
    private func handle(_ utterance: Utterance, _ result: SpeechTranscriber.Result) {
        lock.lock()
        defer { lock.unlock() }
        guard !closed, !utterance.finalSent else { return }

        let text = String(result.text.characters).trimmingCharacters(in: .whitespacesAndNewlines)
        let start = result.range.start.seconds
        let end = result.range.end.seconds
        if start.isFinite { utterance.firstStart = min(utterance.firstStart ?? start, start) }
        if end.isFinite { utterance.lastEnd = max(utterance.lastEnd, end) }

        if result.isFinal {
            utterance.finalizedText = joined(utterance.finalizedText, text)
            for run in result.text.runs {
                if let confidence = run[AttributeScopes.SpeechAttributes.ConfidenceAttribute.self] {
                    utterance.confidenceSum += confidence
                    utterance.confidenceCount += 1
                }
            }
        }
        guard partials else { return }
        // Parcial cumulativo: o que já estabilizou + a hipótese volátil atual.
        let body = result.isFinal ? utterance.finalizedText : joined(utterance.finalizedText, text)
        let first = utterance.firstStart ?? 0
        emitSpeechEvent(callback: callback, userData: userData, id: utterance.id,
                        start: utterance.startMs + millis(first),
                        end: utterance.startMs + millis(max(utterance.lastEnd, first)),
                        text: body, confidence: -1, isFinal: false, errorCode: 0, errorText: nil)
    }

    /// Emite o ÚNICO evento final da fala (texto acumulado, ou erro). Em erro, libera o analyzer.
    private func finish(_ utterance: Utterance, error: Error?) {
        lock.lock()
        defer { lock.unlock() }
        guard !closed, !utterance.finalSent else { return }
        utterance.finalSent = true
        running[utterance.id] = nil
        if current === utterance { current = nil }

        if let error {
            // A fala não termina mais sozinha: solta analyzer, transcriber e a tarefa do `results`.
            Self.teardown(utterance)
            if error is CancellationError { return }
            // Sem fala reconhecível vira `KAGE_SPEECH_ERR_NO_SPEECH` (final vazio no Rust).
            let (code, text) = finalErrorFields(error)
            emitSpeechEvent(callback: callback, userData: userData, id: utterance.id, start: utterance.startMs,
                            end: utterance.startMs, text: "", confidence: -1, isFinal: true,
                            errorCode: code, errorText: text)
            return
        }
        // Caminho normal: o `results` terminou; a tarefa acaba sozinha e o ciclo se desfaz.
        utterance.resultsTask = nil
        let first = utterance.firstStart ?? 0
        let confidence: Float = utterance.confidenceCount > 0
            ? Float(utterance.confidenceSum / Double(utterance.confidenceCount))
            : -1
        emitSpeechEvent(callback: callback, userData: userData, id: utterance.id,
                        start: utterance.startMs + millis(first),
                        end: utterance.startMs + millis(max(utterance.lastEnd, first)),
                        text: utterance.finalizedText, confidence: confidence, isFinal: true,
                        errorCode: 0, errorText: nil)
    }
}

#endif
