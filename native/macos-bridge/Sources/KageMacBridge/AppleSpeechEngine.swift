import Foundation

/// Ponte nativa para Apple Speech on-device:
/// - Prioritário (macOS 26 Tahoe+): `SpeechAnalyzer` + `SpeechTranscriber`
/// - Fallback (macOS 14–15): `SFSpeechRecognizer` com `requiresOnDeviceRecognition = true`
///
/// Referência de implementação: `docs/rfcs/02-stt-diarization-router.prompt.md`.
public final class AppleSpeechEngine {
    public init() {}

    public func preferredBackendName() -> String {
        if #available(macOS 26.0, *) {
            return "SpeechAnalyzer"
        }
        return "SFSpeechRecognizer"
    }
}
