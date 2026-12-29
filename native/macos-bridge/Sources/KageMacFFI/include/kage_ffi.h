// kage_ffi.h — Tipos C-ABI compartilhados entre a ponte Swift (`KageMacAudio`) e Rust
// (`kage-core-audio`). Somente libc: ZERO AppKit / EventKit (ADR-0004).
// Contrato: docs/rfcs/01-audio-stealth.md §3.5.4.A.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// Versão do ABI. Incrementar a cada mudança incompatível de struct/callback.
/// v2: + `KAGE_EVENT_STREAM_RESTARTED` (watchdog de vida dos streams).
/// v3: + seleção explícita do microfone (`mic_selection`/`mic_device_uid`) e listagem de entradas.
#define KAGE_FFI_ABI_VERSION 3u

typedef enum KageAudioStatus {
    KAGE_AUDIO_OK = 0,
    KAGE_AUDIO_ERR_UNSUPPORTED_OS = -1,
    KAGE_AUDIO_ERR_INVALID_ARG = -2,
    KAGE_AUDIO_ERR_TAP_CREATE_FAILED = -3,
    KAGE_AUDIO_ERR_AGGREGATE_FAILED = -4,
    KAGE_AUDIO_ERR_IOPROC_FAILED = -5,
    KAGE_AUDIO_ERR_TCC_DENIED = -6,
    KAGE_AUDIO_ERR_INTERNAL = -99
} KageAudioStatus;

typedef enum KageMacChannel {
    KAGE_CHANNEL_LOCAL_MIC = 0,
    KAGE_CHANNEL_SYSTEM_AUDIO = 1
} KageMacChannel;

typedef enum KageMacAudioEventKind {
    KAGE_EVENT_DEVICE_SWITCHED = 1,
    KAGE_EVENT_DEVICE_DISCONNECTED = 2,
    KAGE_EVENT_TARGET_PID_EXITED = 3,
    KAGE_EVENT_SAMPLE_RATE_CHANGED = 4,
    /// Um stream parou de entregar frames (ou o AVAudioEngine mudou de configuração) e foi
    /// reconstruído automaticamente. `value_u32` = ms parado; `detail_utf8` = motivo.
    KAGE_EVENT_STREAM_RESTARTED = 5
} KageMacAudioEventKind;

/// Qual microfone capturar. Abrir o mic de um fone Bluetooth força o perfil HFP (16 kHz, modo
/// chamada): o fone se reconfigura por ~2–3 s, e a lacuna do mic vira silêncio na ingestão.
typedef enum KageMicSelection {
    /// Padrão do sistema, exceto quando ele é Bluetooth: aí usa o mic embutido (mantém A2DP).
    KAGE_MIC_AUTO = 0,
    /// Segue a entrada padrão do sistema, também durante a sessão (aceita o HFP se for Bluetooth).
    /// Se ela falhar, usa o dispositivo anterior ou o embutido e emite
    /// `KAGE_EVENT_DEVICE_DISCONNECTED` com o motivo. É o padrão do lado Rust.
    KAGE_MIC_SYSTEM_DEFAULT = 1,
    /// O dispositivo com o UID em `mic_device_uid`.
    KAGE_MIC_DEVICE_UID = 2
} KageMicSelection;

typedef enum KageTransportKind {
    KAGE_TRANSPORT_UNKNOWN = 0,
    KAGE_TRANSPORT_BUILT_IN = 1,
    KAGE_TRANSPORT_BLUETOOTH = 2,
    KAGE_TRANSPORT_USB = 3,
    KAGE_TRANSPORT_VIRTUAL = 4,
    KAGE_TRANSPORT_OTHER = 5
} KageTransportKind;

/// Um dispositivo de entrada (chamado uma vez por dispositivo). Strings válidas só durante a chamada.
typedef void (*KageInputDeviceCallback)(void* user_data,
                                        const char* uid_utf8,
                                        const char* name_utf8,
                                        uint32_t transport_kind,
                                        uint32_t input_channels,
                                        uint32_t nominal_sample_rate_hz,
                                        bool is_system_default,
                                        bool is_auto_choice);

typedef struct KageTapStartConfig {
    bool capture_system_audio;
    bool capture_microphone;
    /// Modo global: exclui o próprio processo do tap (evita eco de TTS/sons do KageKoe).
    bool exclude_self_pid;
    /// Se não-vazio: tap de mixdown apenas destes PIDs (Zoom, Chrome, callservicesd...).
    const uint32_t* target_pids;
    size_t target_pids_len;
    /// Reservado: 0 = taxa nativa do dispositivo. A reamostragem para 16 kHz ocorre no Rust (rubato).
    uint32_t preferred_sample_rate_hz;
    /// `KageMicSelection`.
    uint32_t mic_selection;
    /// UID (UTF-8) quando `mic_selection == KAGE_MIC_DEVICE_UID`; senão pode ser NULL.
    const char* mic_device_uid;
} KageTapStartConfig;

/// Executado no thread RT do Core Audio (sistema) ou no thread de áudio do AVAudioEngine (mic):
/// PROIBIDO bloquear, alocar, fazer I/O ou adquirir locks. `interleaved_f32` só é válido durante
/// a chamada (`num_frames * num_channels` amostras).
typedef void (*KageAudioPcmCallback)(void* user_data,
                                     uint32_t channel,
                                     uint32_t sample_rate_hz,
                                     uint16_t num_channels,
                                     uint32_t num_frames,
                                     const float* interleaved_f32,
                                     uint64_t host_time_ns);

/// Executado na fila serial de controle (fora do thread RT). `detail_utf8` pode ser NULL e só é
/// válido durante a chamada.
typedef void (*KageAudioEventCallback)(void* user_data,
                                       uint32_t event_kind,
                                       uint32_t channel,
                                       uint32_t value_u32,
                                       const char* detail_utf8);

uint32_t kage_ffi_abi_version(void);

/// Contadores atômicos relaxed (RT-safe), usados pelo watchdog de vida dos streams.
void kage_ffi_counter_add(uint64_t* counter, uint64_t value);
uint64_t kage_ffi_counter_load(const uint64_t* counter);

#ifdef __cplusplus
}
#endif
