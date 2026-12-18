// kage_mac_audio.h — Funções C-ABI exportadas por `KageMacAudio` (Swift `@_cdecl`) para
// `kage-core-audio`. ZERO AppKit / EventKit. Contrato: docs/rfcs/01-audio-stealth.md §3.5.4.A.
//
// Ciclo de vida: create → start → (stop → start)* → stop → destroy.
// Todas as funções são chamadas de um thread não-RT; são serializadas internamente.
#pragma once
#include "../Sources/KageMacFFI/include/kage_ffi.h"

#ifdef __cplusplus
extern "C" {
#endif

/// `true` em macOS 14.2+ (`AudioHardwareCreateProcessTap` / `CATapDescription`).
bool kage_audio_is_process_tap_supported(void);

/// Status TCC do microfone: 0=notDetermined, 1=restricted, 2=denied, 3=authorized.
/// (Não há API pública para o TCC do Process Tap: o bloqueio aparece como silêncio absoluto e é
/// detectado pelo `TccSilenceWatchdog` no Rust.)
int32_t kage_audio_check_mic_tcc_status(void);

/// Lista os dispositivos de entrada (não exige permissão TCC; não abre nenhum stream) e indica qual
/// seria escolhido por `KAGE_MIC_AUTO`. Retorna o número de dispositivos.
int32_t kage_audio_list_input_devices(KageInputDeviceCallback cb, void* user_data);

/// Cria o Process Tap privado + Aggregate Device privado (sem iniciar I/O).
/// Retorna `KAGE_AUDIO_OK` e preenche `*out_handle`, ou um `KageAudioStatus` negativo.
int32_t kage_audio_tap_create(const KageTapStartConfig* config,
                              KageAudioPcmCallback pcm_cb,
                              KageAudioEventCallback event_cb,
                              void* user_data,
                              void** out_handle);

int32_t kage_audio_tap_start(void* handle);
int32_t kage_audio_tap_stop(void* handle);

/// Para (se necessário) e libera tudo: IOProc → Aggregate Device → Process Tap. Aceita NULL.
/// Nenhum callback é invocado após o retorno.
void kage_audio_tap_destroy(void* handle);

#ifdef __cplusplus
}
#endif
