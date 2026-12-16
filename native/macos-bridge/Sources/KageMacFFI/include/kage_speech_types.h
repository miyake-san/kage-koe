// kage_speech_types.h — Tipos C-ABI da ponte `KageMacSpeech` (Apple Speech on-device) ↔
// `kage-core-stt`. Somente libc. Versionado separado do ABI de áudio (`KAGE_FFI_ABI_VERSION`).
// Contrato: docs/rfcs/02-stt-diarization-router.md §3.5, adaptado para "uma tarefa por fala".
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// Incrementar a cada mudança incompatível; conferido pelo Rust (`EXPECTED_SPEECH_ABI_VERSION`).
/// v2 (T10): backend `SpeechAnalyzer` (macOS 26) ao lado do `SFSpeechRecognizer`. Mudanças:
/// `kage_speech_check_locale` e `kage_speech_session_create` recebem o backend concreto; novos
/// `kage_speech_backend_available` e `kage_speech_install_locale_assets`; novos status -6 e -7.
/// v3 (T22): `KAGE_SPEECH_ERR_NO_SPEECH` (-8) no `error_code` do evento final: áudio sem fala
/// reconhecível é um final vazio, não uma falha (antes o legado mandava `error_code = 0` e o
/// analyzer mandava o código cru do erro).
#define KAGE_SPEECH_ABI_VERSION 3u

/// Motor de reconhecimento concreto. A política "Auto" (preferir o analyzer, cair para o legado)
/// vive no Rust (`AppleSpeechBackend`), que sonda os dois e passa aqui sempre um valor concreto.
typedef enum KageSpeechBackend {
    /// `SpeechAnalyzer` + `SpeechTranscriber` (macOS 26+).
    KAGE_SPEECH_BACKEND_ANALYZER = 1,
    /// `SFSpeechRecognizer` on-device (macOS 14+).
    KAGE_SPEECH_BACKEND_LEGACY = 2
} KageSpeechBackend;

typedef enum KageSpeechLocaleStatus {
    KAGE_SPEECH_LOCALE_UNSUPPORTED = 0,
    /// Idioma suportado, mas o modelo on-device não está instalado. Nada é baixado
    /// implicitamente: o legado usa Ajustes › Teclado › Ditado; o analyzer usa
    /// `kage_speech_install_locale_assets` (explícito).
    KAGE_SPEECH_LOCALE_NEEDS_DOWNLOAD = 1,
    KAGE_SPEECH_LOCALE_READY = 2,
    KAGE_SPEECH_TCC_DENIED = 3,
    /// Permissão ainda não pedida (`.notDetermined`): NÃO é negação (achado da auditoria RFC 02).
    KAGE_SPEECH_NEEDS_AUTHORIZATION = 4
} KageSpeechLocaleStatus;

typedef enum KageSpeechStatus {
    KAGE_SPEECH_OK = 0,
    KAGE_SPEECH_ERR_INVALID_ARG = -1,
    KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE = -2,
    KAGE_SPEECH_ERR_TCC = -3,
    /// Reconhecimento on-device indisponível: nunca caímos para os servidores da Apple.
    KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE = -4,
    KAGE_SPEECH_ERR_NO_UTTERANCE = -5,
    /// O backend pedido não existe neste macOS (ex.: `SpeechAnalyzer` antes do macOS 26).
    KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE = -6,
    /// Idioma suportado pelo `SpeechAnalyzer`, mas os assets não estão instalados (nunca baixados
    /// implicitamente; ver `kage_speech_install_locale_assets`).
    KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED = -7,
    /// Só no `error_code` do evento final: o reconhecedor não achou fala no áudio (ex.:
    /// `kAFAssistantErrorDomain` 1110, "No speech detected"). Não é falha: o Rust o trata como
    /// um final vazio, que não entra na transcrição nem conta como erro.
    KAGE_SPEECH_ERR_NO_SPEECH = -8,
    KAGE_SPEECH_ERR_INTERNAL = -99
} KageSpeechStatus;

/// Hipótese parcial ou resultado final de uma fala. Strings válidas só durante o callback.
typedef struct KageSpeechEventC {
    uint64_t utterance_id;
    /// Na trilha da sessão (o `start_ms` da fala + o deslocamento reconhecido).
    uint64_t start_ms;
    uint64_t end_ms;
    const char* text_utf8;
    /// -1 quando indisponível (parciais não têm confiança).
    float confidence;
    bool is_final;
    /// 0 = OK. Em erro, `is_final = true` e `text_utf8` vazio. `KAGE_SPEECH_ERR_NO_SPEECH` = áudio
    /// sem fala (final vazio, não é falha); qualquer outro valor é o código do erro do reconhecedor.
    int32_t error_code;
    const char* error_utf8;
} KageSpeechEventC;

/// Chamado numa fila serial interna (nunca no thread de áudio). Não pode bloquear por muito tempo.
typedef void (*KageSpeechCallbackFn)(void* user_data, const KageSpeechEventC* event);

#ifdef __cplusplus
}
#endif
