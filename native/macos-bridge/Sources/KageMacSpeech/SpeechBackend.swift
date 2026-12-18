// Peças compartilhadas pelos dois backends do Apple Speech (contrato: include/kage_mac_speech.h).
//
// - `SFSpeechRecognizer` (macOS 14+): `LegacySpeechSession.swift`.
// - `SpeechAnalyzer` + `SpeechTranscriber` (macOS 26+): `AnalyzerSpeechSession.swift`.
//
// A política "Auto" (preferir o analyzer, cair para o legado) fica no Rust; esta ponte só recebe
// um backend concreto (`KageSpeechBackend`), então a seleção é testável sem hardware.

import Foundation
import KageMacFFI

func status(_ s: KageSpeechStatus) -> Int32 { Int32(s.rawValue) }
func localeStatus(_ s: KageSpeechLocaleStatus) -> Int32 { Int32(s.rawValue) }

let backendAnalyzer = Int32(KAGE_SPEECH_BACKEND_ANALYZER.rawValue)
let backendLegacy = Int32(KAGE_SPEECH_BACKEND_LEGACY.rawValue)

/// Uma sessão por canal; dentro dela, uma fala por vez (`begin` / `push` / `end`).
/// Implementada por cada backend. Todos os métodos podem ser chamados de qualquer thread do Rust.
protocol SpeechUtteranceSession: AnyObject {
    func beginUtterance(id: UInt64, startMs: UInt64) -> Int32
    func push(_ samples: UnsafePointer<Float>, count: Int) -> Int32
    func endUtterance() -> Int32
    /// Cancela tudo. Depois do retorno nenhum callback chega ao Rust.
    func destroy()
}

/// Caixa que o handle opaco do C aponta (o protocolo não pode ser passado direto a `Unmanaged`).
final class SpeechSessionBox {
    let impl: SpeechUtteranceSession
    init(_ impl: SpeechUtteranceSession) { self.impl = impl }
}

/// "Nenhuma fala reconhecida" no áudio: `kAFAssistantErrorDomain` 1110 ("No speech detected") e 203,
/// que o `SFSpeechRecognizer` devolve para trechos só com ruído ou silêncio. Não é falha.
/// (O `SpeechAnalyzer` não tem um código equivalente em `SFSpeechError.Code`; sem fala, o
/// `results` dele termina sem resultados finais e a fala fecha com texto vazio.)
func isNoSpeechError(_ error: Error) -> Bool {
    let ns = error as NSError
    return ns.domain == "kAFAssistantErrorDomain" && (ns.code == 1110 || ns.code == 203)
}

/// Código e texto do evento final de uma fala que terminou em erro. Fala vazia vira
/// `KAGE_SPEECH_ERR_NO_SPEECH`, que o Rust transforma num final vazio; os outros erros levam o
/// código do reconhecedor e, no texto, o domínio (para o diagnóstico em hardware).
func finalErrorFields(_ error: Error) -> (code: Int32, text: String) {
    if isNoSpeechError(error) {
        return (status(KAGE_SPEECH_ERR_NO_SPEECH), error.localizedDescription)
    }
    let ns = error as NSError
    let raw = Int32(truncatingIfNeeded: ns.code)
    // 0 seria "sem erro" e -8 seria "fala vazia" para o Rust: nenhum erro real pode virar um deles.
    let code = (raw == 0 || raw == status(KAGE_SPEECH_ERR_NO_SPEECH)) ? status(KAGE_SPEECH_ERR_INTERNAL) : raw
    return (code, "\(error.localizedDescription) (\(ns.domain) \(ns.code))")
}

/// Entrega um evento ao Rust. As strings só valem durante o callback (o Rust copia).
/// Quem chama deve garantir que a sessão não foi destruída (lock + flag `closed`).
func emitSpeechEvent(callback: KageSpeechCallbackFn, userData: UnsafeMutableRawPointer?, id: UInt64,
                     start: UInt64, end: UInt64, text: String, confidence: Float, isFinal: Bool,
                     errorCode: Int32, errorText: String?)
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

private final class BlockingBox<T>: @unchecked Sendable {
    var value: T?
}

/// Roda uma função `async` e espera o resultado nesta thread (as funções C-ABI são síncronas).
/// Devolve `nil` no tempo limite. Nunca chame da main thread do app.
func runBlocking<T>(timeout: TimeInterval, _ body: @escaping () async -> T) -> T? {
    let box = BlockingBox<T>()
    let semaphore = DispatchSemaphore(value: 0)
    Task.detached {
        box.value = await body()
        semaphore.signal()
    }
    guard semaphore.wait(timeout: .now() + timeout) == .success else { return nil }
    return box.value
}
