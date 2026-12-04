import Foundation

/// Ponte nativa para captura de áudio do sistema no macOS 14.2+ via Core Audio Process Tap
/// (`AudioHardwareCreateProcessTap` / `CATapDescription`), evitando o indicador obrigatório
/// de gravação de tela imposto pelo `ScreenCaptureKit`.
///
/// Referência de implementação: `docs/rfcs/01-audio-stealth.prompt.md`.
public final class ProcessTapCapture {
    public init() {}

    public func isSupported() -> Bool {
        if #available(macOS 14.2, *) {
            return true
        }
        return false
    }
}
