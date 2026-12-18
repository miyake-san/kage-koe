// kage_mac_speech.h — Funções C-ABI exportadas por `KageMacSpeech` (Swift `@_cdecl`) para
// `kage-core-stt`. ZERO AppKit / EventKit.
//
// Modelo: uma sessão por canal (mic / sistema); dentro dela, uma tarefa de reconhecimento por
// fala, aberta e fechada pelo VAD do Rust (`utterance_begin` / `push_pcm_f32` / `utterance_end`).
// O reconhecimento é sempre on-device (`requiresOnDeviceRecognition = true` no legado; o
// `SpeechAnalyzer` é local por construção). Dois backends, mesmo contrato de eventos: um evento
// final por fala (parciais antes dele, se habilitados).
#pragma once
#include "../Sources/KageMacFFI/include/kage_speech_types.h"

#ifdef __cplusplus
extern "C" {
#endif

uint32_t kage_speech_abi_version(void);

/// Status TCC de Reconhecimento de Fala: 0=notDetermined, 1=denied, 2=restricted, 3=authorized.
int32_t kage_speech_authorization_status(void);

/// Pede a permissão (mostra o prompt do macOS se ainda não decidida) e espera a resposta.
/// O binário precisa de `NSSpeechRecognitionUsageDescription` no Info.plist (ou `__info_plist`
/// embutido), senão o macOS encerra o processo. Não chame da main thread.
int32_t kage_speech_request_authorization(void);

/// O backend (`KageSpeechBackend`) existe neste macOS? O legado sempre; o analyzer só no
/// macOS 26+ e com `SpeechTranscriber.isAvailable`. Não pede permissão nem baixa nada.
bool kage_speech_backend_available(int32_t backend);

/// `KageSpeechLocaleStatus` para um identificador BCP-47 (ex.: "pt-BR") no backend concreto
/// pedido. Somente consulta: nunca baixa assets nem abre o prompt de permissão.
int32_t kage_speech_check_locale(const char* locale_utf8, int32_t backend);

/// Instala EXPLICITAMENTE os assets do `SpeechAnalyzer` para o idioma (pode baixar centenas de MB
/// e bloquear por minutos; não chame da main thread). Nenhum outro caminho da ponte baixa nada.
/// Devolve `KAGE_SPEECH_OK` (inclusive se já estava instalado), `KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE`,
/// `KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE` ou `KAGE_SPEECH_ERR_INTERNAL`.
int32_t kage_speech_install_locale_assets(const char* locale_utf8);

/// Cria uma sessão para um canal no backend concreto pedido. Em falha devolve NULL e preenche
/// `*out_status` (`KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED`, `..._BACKEND_UNAVAILABLE`, ...).
void* kage_speech_session_create(const char* locale_utf8,
                                 uint32_t sample_rate_hz,
                                 const char* const* hotwords_utf8,
                                 size_t hotwords_count,
                                 bool enable_partials,
                                 KageSpeechCallbackFn callback,
                                 void* user_data,
                                 int32_t backend,
                                 int32_t* out_status);

/// Abre uma fala (fecha a anterior, se houver). `start_ms` = posição na trilha da sessão.
int32_t kage_speech_utterance_begin(void* session, uint64_t utterance_id, uint64_t start_ms);

/// Áudio mono Float32 na taxa da sessão para a fala aberta.
int32_t kage_speech_push_pcm_f32(void* session, const float* samples, size_t sample_count);

/// Fecha a fala aberta; o resultado final chega depois pelo callback.
int32_t kage_speech_utterance_end(void* session);

/// Cancela tudo. Nenhum callback é invocado depois do retorno. Aceita NULL.
void kage_speech_session_destroy(void* session);

#ifdef __cplusplus
}
#endif
