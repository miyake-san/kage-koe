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
#define KAGE_SPEECH_ABI_VERSION 1u

typedef enum KageSpeechLocaleStatus {
    KAGE_SPEECH_LOCALE_UNSUPPORTED = 0,
    /// Idioma suportado, mas o modelo on-device não está instalado (Ajustes › Teclado › Ditado).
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
    /// 0 = OK. Em erro, `is_final = true` e `text_utf8` vazio.
    int32_t error_code;
    const char* error_utf8;
} KageSpeechEventC;

/// Chamado numa fila serial interna (nunca no thread de áudio). Não pode bloquear por muito tempo.
typedef void (*KageSpeechCallbackFn)(void* user_data, const KageSpeechEventC* event);

#ifdef __cplusplus
}
#endif
