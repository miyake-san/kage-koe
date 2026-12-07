//! Apple Speech on-device via a ponte Swift `KageMacSpeech` (`include/kage_mac_speech.h`).
//!
//! Disponível com `--features macos-apple-speech` em macOS. Uma [`AppleSpeechSession`] por canal;
//! resultados chegam como [`SttStreamEvent`] no canal entregue em [`AppleSpeechSession::new`].
//!
//! TCC: pedir a permissão exige `NSSpeechRecognitionUsageDescription` no Info.plist do binário
//! (ou `__info_plist` embutido); sem isso o macOS encerra o processo ao pedir.

use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::mpsc::Sender;

use kage_core_bus::AudioChannelSource;
use kage_core_router::ProviderFailure;

use crate::streaming::{StreamingSttSession, SttStreamEvent};

pub const PROVIDER_ID: &str = "apple_speech";
/// Deve coincidir com `KAGE_SPEECH_ABI_VERSION` em `kage_speech_types.h`.
pub const EXPECTED_SPEECH_ABI_VERSION: u32 = 1;

const KAGE_SPEECH_OK: i32 = 0;
const KAGE_SPEECH_ERR_INVALID_ARG: i32 = -1;
const KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE: i32 = -2;
const KAGE_SPEECH_ERR_TCC: i32 = -3;
const KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE: i32 = -4;
const KAGE_SPEECH_ERR_NO_UTTERANCE: i32 = -5;

#[repr(C)]
struct KageSpeechEventC {
    utterance_id: u64,
    start_ms: u64,
    end_ms: u64,
    text_utf8: *const c_char,
    confidence: f32,
    is_final: bool,
    error_code: i32,
    error_utf8: *const c_char,
}

type KageSpeechCallbackFn =
    unsafe extern "C" fn(user_data: *mut c_void, event: *const KageSpeechEventC);

extern "C" {
    fn kage_speech_abi_version() -> u32;
    fn kage_speech_authorization_status() -> i32;
    fn kage_speech_request_authorization() -> i32;
    fn kage_speech_check_locale(locale_utf8: *const c_char) -> i32;
    fn kage_speech_session_create(
        locale_utf8: *const c_char,
        sample_rate_hz: u32,
        hotwords_utf8: *const *const c_char,
        hotwords_count: usize,
        enable_partials: bool,
        callback: Option<KageSpeechCallbackFn>,
        user_data: *mut c_void,
        out_status: *mut i32,
    ) -> *mut c_void;
    fn kage_speech_utterance_begin(session: *mut c_void, utterance_id: u64, start_ms: u64) -> i32;
    fn kage_speech_push_pcm_f32(
        session: *mut c_void,
        samples: *const f32,
        sample_count: usize,
    ) -> i32;
    fn kage_speech_utterance_end(session: *mut c_void) -> i32;
    fn kage_speech_session_destroy(session: *mut c_void);
}

/// Permissão de Reconhecimento de Fala (TCC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechAuthorization {
    NotDetermined,
    Denied,
    Restricted,
    Authorized,
}

impl SpeechAuthorization {
    fn from_raw(raw: i32) -> Self {
        match raw {
            1 => Self::Denied,
            2 => Self::Restricted,
            3 => Self::Authorized,
            _ => Self::NotDetermined,
        }
    }
}

/// Disponibilidade de um idioma no reconhecimento on-device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocaleStatus {
    Unsupported,
    /// Suportado, mas o modelo on-device não está instalado (Ajustes › Teclado › Ditado).
    NeedsDownload,
    Ready,
    PermissionDenied,
    NeedsAuthorization,
}

pub fn abi_version() -> u32 {
    // SAFETY: função C pura sem argumentos.
    unsafe { kage_speech_abi_version() }
}

pub fn authorization_status() -> SpeechAuthorization {
    // SAFETY: leitura do status TCC, sem efeitos colaterais.
    SpeechAuthorization::from_raw(unsafe { kage_speech_authorization_status() })
}

/// Mostra o prompt do macOS (se ainda não decidido) e espera a resposta. Não chame da main thread.
pub fn request_authorization() -> SpeechAuthorization {
    // SAFETY: bloqueia esta thread até o usuário responder (timeout de 5 min na ponte).
    SpeechAuthorization::from_raw(unsafe { kage_speech_request_authorization() })
}

pub fn check_locale(locale: &str) -> LocaleStatus {
    let Ok(c) = CString::new(locale) else {
        return LocaleStatus::Unsupported;
    };
    // SAFETY: string C válida durante a chamada.
    match unsafe { kage_speech_check_locale(c.as_ptr()) } {
        1 => LocaleStatus::NeedsDownload,
        2 => LocaleStatus::Ready,
        3 => LocaleStatus::PermissionDenied,
        4 => LocaleStatus::NeedsAuthorization,
        _ => LocaleStatus::Unsupported,
    }
}

struct CallbackCtx {
    tx: Sender<SttStreamEvent>,
    channel: AudioChannelSource,
}

unsafe extern "C" fn on_event(user_data: *mut c_void, event: *const KageSpeechEventC) {
    if user_data.is_null() || event.is_null() {
        return;
    }
    // SAFETY: `user_data` é o `CallbackCtx` vivo até `destroy`, após o qual a ponte não chama mais.
    let ctx = unsafe { &*(user_data as *const CallbackCtx) };
    // SAFETY: ponteiro válido durante o callback.
    let ev = unsafe { &*event };
    let text = |p: *const c_char| {
        if p.is_null() {
            String::new()
        } else {
            // SAFETY: string UTF-8 terminada em NUL, válida durante o callback.
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    };
    let mut body = text(ev.text_utf8);
    if ev.error_code != 0 {
        body = format!("[erro {}: {}]", ev.error_code, text(ev.error_utf8));
    }
    let _ = ctx.tx.send(SttStreamEvent {
        channel: ctx.channel,
        utterance_id: ev.utterance_id,
        start_ms: ev.start_ms,
        end_ms: ev.end_ms,
        text: body,
        is_final: ev.is_final,
        confidence: (ev.confidence >= 0.0).then_some(ev.confidence),
        provider: PROVIDER_ID.to_string(),
    });
}

fn failure(code: i32, context: &str) -> ProviderFailure {
    let why = match code {
        KAGE_SPEECH_ERR_TCC => "permissão de Reconhecimento de Fala não concedida",
        KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE => "idioma não suportado pelo Apple Speech",
        KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE => {
            "modelo on-device indisponível (instale em Ajustes › Teclado › Ditado)"
        }
        KAGE_SPEECH_ERR_NO_UTTERANCE => "nenhuma fala aberta",
        KAGE_SPEECH_ERR_INVALID_ARG => "argumento inválido",
        _ => "erro interno da ponte de fala",
    };
    match code {
        KAGE_SPEECH_ERR_TCC => ProviderFailure::Auth(format!("{context}: {why}")),
        KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE
        | KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE
        | KAGE_SPEECH_ERR_INVALID_ARG => {
            ProviderFailure::InvalidRequest(format!("{context}: {why}"))
        }
        _ => ProviderFailure::Transient(format!("{context}: {why} ({code})")),
    }
}

/// Sessão Apple Speech de um canal. Implementa [`StreamingSttSession`].
pub struct AppleSpeechSession {
    handle: std::ptr::NonNull<c_void>,
    // Mantido vivo até depois do `destroy`.
    ctx: Box<CallbackCtx>,
}

// SAFETY: o handle opaco só é usado pelas funções C-ABI, que serializam internamente.
unsafe impl Send for AppleSpeechSession {}

impl AppleSpeechSession {
    /// `locale` BCP-47 (ex.: "pt-BR"); `hotwords` melhoram nomes próprios (participantes, glossário).
    pub fn new(
        locale: &str,
        channel: AudioChannelSource,
        hotwords: &[String],
        enable_partials: bool,
        tx: Sender<SttStreamEvent>,
    ) -> Result<Self, ProviderFailure> {
        let c_locale =
            CString::new(locale).map_err(|_| failure(KAGE_SPEECH_ERR_INVALID_ARG, "locale"))?;
        let c_words: Vec<CString> = hotwords
            .iter()
            .filter_map(|w| CString::new(w.as_str()).ok())
            .collect();
        let ptrs: Vec<*const c_char> = c_words.iter().map(|w| w.as_ptr()).collect();
        let ctx = Box::new(CallbackCtx { tx, channel });
        let mut status = KAGE_SPEECH_OK;
        // SAFETY: strings válidas durante a chamada (a ponte copia); `ctx` vive em `self`.
        let raw = unsafe {
            kage_speech_session_create(
                c_locale.as_ptr(),
                16_000,
                ptrs.as_ptr(),
                ptrs.len(),
                enable_partials,
                Some(on_event),
                &*ctx as *const CallbackCtx as *mut c_void,
                &mut status,
            )
        };
        let handle = std::ptr::NonNull::new(raw).ok_or_else(|| failure(status, "Apple Speech"))?;
        Ok(Self { handle, ctx })
    }

    pub fn channel(&self) -> AudioChannelSource {
        self.ctx.channel
    }
}

impl StreamingSttSession for AppleSpeechSession {
    fn provider_id(&self) -> &'static str {
        PROVIDER_ID
    }

    fn begin_utterance(&mut self, utterance_id: u64, start_ms: u64) -> Result<(), ProviderFailure> {
        // SAFETY: handle válido enquanto `self` existir.
        let code =
            unsafe { kage_speech_utterance_begin(self.handle.as_ptr(), utterance_id, start_ms) };
        (code == KAGE_SPEECH_OK)
            .then_some(())
            .ok_or_else(|| failure(code, "início de fala"))
    }

    fn push_audio(&mut self, samples_16khz: &[f32]) -> Result<(), ProviderFailure> {
        // SAFETY: slice válido durante a chamada; a ponte copia para um AVAudioPCMBuffer.
        let code = unsafe {
            kage_speech_push_pcm_f32(
                self.handle.as_ptr(),
                samples_16khz.as_ptr(),
                samples_16khz.len(),
            )
        };
        (code == KAGE_SPEECH_OK)
            .then_some(())
            .ok_or_else(|| failure(code, "envio de áudio"))
    }

    fn end_utterance(&mut self) -> Result<(), ProviderFailure> {
        // SAFETY: handle válido.
        let code = unsafe { kage_speech_utterance_end(self.handle.as_ptr()) };
        (code == KAGE_SPEECH_OK)
            .then_some(())
            .ok_or_else(|| failure(code, "fim de fala"))
    }
}

impl Drop for AppleSpeechSession {
    fn drop(&mut self) {
        // SAFETY: após o retorno nenhum callback é invocado; então `ctx` pode ser liberado.
        unsafe { kage_speech_session_destroy(self.handle.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Não pedem permissão nem abrem reconhecimento: nenhum prompt TCC.

    #[test]
    fn swift_bridge_abi_matches() {
        assert_eq!(abi_version(), EXPECTED_SPEECH_ABI_VERSION);
    }

    #[test]
    fn status_queries_do_not_prompt() {
        let auth = authorization_status();
        let locale = check_locale("pt-BR");
        eprintln!("Speech TCC: {auth:?} | pt-BR: {locale:?}");
        if auth == SpeechAuthorization::NotDetermined {
            assert_eq!(
                locale,
                LocaleStatus::NeedsAuthorization,
                ".notDetermined não é negação"
            );
        }
    }

    #[test]
    fn session_creation_fails_cleanly_without_permission_or_with_bad_locale() {
        let (tx, _rx) = std::sync::mpsc::channel();
        if authorization_status() != SpeechAuthorization::Authorized {
            let err =
                AppleSpeechSession::new("pt-BR", AudioChannelSource::LocalMic, &[], true, tx).err();
            assert!(matches!(err, Some(ProviderFailure::Auth(_))), "{err:?}");
        } else {
            let err =
                AppleSpeechSession::new("xx-INVALID", AudioChannelSource::LocalMic, &[], true, tx)
                    .err();
            assert!(err.is_some());
        }
    }
}
