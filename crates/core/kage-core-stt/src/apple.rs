//! Apple Speech on-device via a ponte Swift `KageMacSpeech` (`include/kage_mac_speech.h`).
//!
//! Disponível com `--features macos-apple-speech` em macOS. Uma [`AppleSpeechSession`] por canal;
//! resultados chegam como [`SttStreamEvent`] no canal entregue em [`AppleSpeechSession::new`].
//!
//! # Backends
//! Dois motores atrás do mesmo contrato (RFC 02 §3.2–§3.3), escolhidos por [`AppleSpeechBackend`]:
//! - `Analyzer`: `SpeechAnalyzer` + `SpeechTranscriber` (macOS 26+; precisa dos assets do idioma);
//! - `Legacy`: `SFSpeechRecognizer` on-device (macOS 14+).
//!
//! `Auto` (padrão) usa o analyzer quando ele existe E o idioma está instalado; senão cai para o
//! legado. A política fica aqui no Rust ([`resolve_backend`], pura e testada); a ponte Swift só
//! recebe um backend concreto. O padrão pode ser trocado por `KAGE_APPLE_SPEECH_BACKEND`
//! (`auto`, `analyzer` ou `legacy`).
//!
//! # Assets
//! Nada é baixado implicitamente. Com o idioma do analyzer ausente, a sessão falha com uma
//! mensagem que diz como instalar ([`install_locale_assets`], explícito) e o `Auto` usa o legado.
//!
//! # Uma tarefa de reconhecimento por processo
//! Vale para o legado (hardware, 2026-12-07: a segunda tarefa cancela a primeira, `erro 301`). Para
//! o analyzer ainda não foi medido; por isso o [`crate::SequentialRecognizer`] continua sendo o
//! único caminho de uso e as falas seguem serializadas.
//!
//! TCC: pedir a permissão exige `NSSpeechRecognitionUsageDescription` no Info.plist do binário
//! (ou `__info_plist` embutido); sem isso o macOS encerra o processo ao pedir.

use std::ffi::{c_char, c_void, CStr, CString};
use std::str::FromStr;
use std::sync::mpsc::Sender;

use kage_core_bus::AudioChannelSource;
use kage_core_router::ProviderFailure;

use crate::streaming::{StreamingSttSession, SttStreamEvent};

pub const PROVIDER_ID: &str = "apple_speech";
/// Deve coincidir com `KAGE_SPEECH_ABI_VERSION` em `kage_speech_types.h`.
/// v2 (T10): backend `SpeechAnalyzer`; `check_locale`/`session_create` recebem o backend concreto.
pub const EXPECTED_SPEECH_ABI_VERSION: u32 = 2;
/// Variável de ambiente que sobrescreve o backend padrão (`auto`, `analyzer`, `legacy`).
pub const BACKEND_ENV_VAR: &str = "KAGE_APPLE_SPEECH_BACKEND";

const KAGE_SPEECH_OK: i32 = 0;
const KAGE_SPEECH_ERR_INVALID_ARG: i32 = -1;
const KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE: i32 = -2;
const KAGE_SPEECH_ERR_TCC: i32 = -3;
const KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE: i32 = -4;
const KAGE_SPEECH_ERR_NO_UTTERANCE: i32 = -5;
const KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE: i32 = -6;
const KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED: i32 = -7;
const KAGE_SPEECH_BACKEND_ANALYZER: i32 = 1;
const KAGE_SPEECH_BACKEND_LEGACY: i32 = 2;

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
    fn kage_speech_backend_available(backend: i32) -> bool;
    fn kage_speech_check_locale(locale_utf8: *const c_char, backend: i32) -> i32;
    fn kage_speech_install_locale_assets(locale_utf8: *const c_char) -> i32;
    fn kage_speech_session_create(
        locale_utf8: *const c_char,
        sample_rate_hz: u32,
        hotwords_utf8: *const *const c_char,
        hotwords_count: usize,
        enable_partials: bool,
        callback: Option<KageSpeechCallbackFn>,
        user_data: *mut c_void,
        backend: i32,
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
    /// Suportado, mas o modelo on-device não está instalado. Legado: Ajustes › Teclado › Ditado.
    /// Analyzer: [`install_locale_assets`] (explícito; nada é baixado implicitamente).
    NeedsDownload,
    Ready,
    PermissionDenied,
    NeedsAuthorization,
}

impl LocaleStatus {
    fn from_raw(raw: i32) -> Self {
        match raw {
            1 => Self::NeedsDownload,
            2 => Self::Ready,
            3 => Self::PermissionDenied,
            4 => Self::NeedsAuthorization,
            _ => Self::Unsupported,
        }
    }
}

/// Qual motor do Apple Speech usar. O padrão é [`AppleSpeechBackend::Auto`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AppleSpeechBackend {
    /// `SpeechAnalyzer` se existir (macOS 26+) e o idioma estiver instalado; senão `SFSpeechRecognizer`.
    #[default]
    Auto,
    /// Só `SpeechAnalyzer`; erro claro se indisponível ou sem assets (nunca cai para o legado).
    Analyzer,
    /// Só `SFSpeechRecognizer`.
    Legacy,
}

impl AppleSpeechBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Analyzer => "analyzer",
            Self::Legacy => "legacy",
        }
    }

    /// Lê `KAGE_APPLE_SPEECH_BACKEND`. Ausente ou vazia vale `Auto`; valor inválido é erro
    /// (um typo não pode cair em silêncio num backend diferente do pedido).
    pub fn from_env() -> Result<Self, String> {
        Self::from_env_value(std::env::var(BACKEND_ENV_VAR).ok().as_deref())
    }

    /// Parte pura de [`Self::from_env`] (testável sem mexer no ambiente do processo).
    pub fn from_env_value(value: Option<&str>) -> Result<Self, String> {
        match value.map(str::trim) {
            None | Some("") => Ok(Self::Auto),
            Some(v) => v.parse().map_err(|e| format!("{BACKEND_ENV_VAR}: {e}")),
        }
    }
}

impl FromStr for AppleSpeechBackend {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "analyzer" => Ok(Self::Analyzer),
            "legacy" => Ok(Self::Legacy),
            other => Err(format!(
                "backend `{other}` desconhecido (use auto, analyzer ou legacy)"
            )),
        }
    }
}

/// Backend concreto de uma sessão (o resultado de [`resolve_backend`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedBackend {
    Analyzer,
    Legacy,
}

impl ResolvedBackend {
    fn raw(self) -> i32 {
        match self {
            Self::Analyzer => KAGE_SPEECH_BACKEND_ANALYZER,
            Self::Legacy => KAGE_SPEECH_BACKEND_LEGACY,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Analyzer => "analyzer",
            Self::Legacy => "legacy",
        }
    }
}

/// O que cada backend responde para um idioma (resultado das sondagens da ponte).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendProbe {
    /// `SpeechAnalyzer` existe neste macOS (26+ e `SpeechTranscriber.isAvailable`).
    pub analyzer_available: bool,
    pub analyzer: LocaleStatus,
    pub legacy: LocaleStatus,
}

/// Política de seleção, pura (sem FFI). `Err` traz o código `KAGE_SPEECH_ERR_*` do motivo.
///
/// - `Legacy` e `Analyzer` são rígidos: nunca trocam de motor.
/// - `Auto` prefere o analyzer pronto, depois o legado pronto; nada pronto vira o erro mais útil
///   (permissão, assets a instalar, modelo on-device a instalar, idioma sem suporte).
pub fn resolve_backend(
    requested: AppleSpeechBackend,
    probe: &BackendProbe,
) -> Result<ResolvedBackend, i32> {
    fn from_status(
        status: LocaleStatus,
        backend: ResolvedBackend,
        missing_model: i32,
    ) -> Result<ResolvedBackend, i32> {
        match status {
            LocaleStatus::Ready => Ok(backend),
            LocaleStatus::NeedsDownload => Err(missing_model),
            LocaleStatus::Unsupported => Err(KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE),
            LocaleStatus::PermissionDenied | LocaleStatus::NeedsAuthorization => {
                Err(KAGE_SPEECH_ERR_TCC)
            }
        }
    }
    let needs_permission = |s: LocaleStatus| {
        matches!(
            s,
            LocaleStatus::PermissionDenied | LocaleStatus::NeedsAuthorization
        )
    };
    match requested {
        AppleSpeechBackend::Legacy => from_status(
            probe.legacy,
            ResolvedBackend::Legacy,
            KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE,
        ),
        AppleSpeechBackend::Analyzer if !probe.analyzer_available => {
            Err(KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE)
        }
        AppleSpeechBackend::Analyzer => from_status(
            probe.analyzer,
            ResolvedBackend::Analyzer,
            KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED,
        ),
        AppleSpeechBackend::Auto => {
            if probe.analyzer_available && probe.analyzer == LocaleStatus::Ready {
                Ok(ResolvedBackend::Analyzer)
            } else if probe.legacy == LocaleStatus::Ready {
                Ok(ResolvedBackend::Legacy)
            } else if needs_permission(probe.legacy)
                || (probe.analyzer_available && needs_permission(probe.analyzer))
            {
                Err(KAGE_SPEECH_ERR_TCC)
            } else if probe.analyzer_available && probe.analyzer == LocaleStatus::NeedsDownload {
                Err(KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED)
            } else if probe.legacy == LocaleStatus::NeedsDownload {
                Err(KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE)
            } else {
                Err(KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE)
            }
        }
    }
}

/// No `Auto`, uma falha do analyzer na criação (que não seja permissão ou argumento) tenta o
/// legado, se ele estava pronto. Backends rígidos nunca trocam.
fn should_fallback_to_legacy(
    requested: AppleSpeechBackend,
    resolved: ResolvedBackend,
    code: i32,
    probe: &BackendProbe,
) -> bool {
    requested == AppleSpeechBackend::Auto
        && resolved == ResolvedBackend::Analyzer
        && !matches!(code, KAGE_SPEECH_ERR_TCC | KAGE_SPEECH_ERR_INVALID_ARG)
        && probe.legacy == LocaleStatus::Ready
}

/// Resume a decisão da política num [`LocaleStatus`] (para pré-checagens de CLI).
fn effective_status(requested: AppleSpeechBackend, probe: &BackendProbe) -> LocaleStatus {
    match resolve_backend(requested, probe) {
        Ok(_) => LocaleStatus::Ready,
        Err(KAGE_SPEECH_ERR_TCC) => {
            if probe.legacy == LocaleStatus::NeedsAuthorization
                || probe.analyzer == LocaleStatus::NeedsAuthorization
            {
                LocaleStatus::NeedsAuthorization
            } else {
                LocaleStatus::PermissionDenied
            }
        }
        Err(KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED | KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE) => {
            LocaleStatus::NeedsDownload
        }
        Err(_) => LocaleStatus::Unsupported,
    }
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

/// O `SpeechAnalyzer` existe neste Mac (macOS 26+ com o `SpeechTranscriber` disponível)?
/// Não pede permissão nem baixa nada.
pub fn analyzer_available() -> bool {
    // SAFETY: consulta pura.
    unsafe { kage_speech_backend_available(KAGE_SPEECH_BACKEND_ANALYZER) }
}

fn probe_status(locale: &CStr, backend: i32) -> LocaleStatus {
    // SAFETY: string C válida durante a chamada; só consulta (não baixa nem pede permissão).
    LocaleStatus::from_raw(unsafe { kage_speech_check_locale(locale.as_ptr(), backend) })
}

/// Sonda os backends relevantes para `requested` (só consulta; nunca baixa assets nem pede TCC).
fn probe(locale: &CStr, requested: AppleSpeechBackend) -> BackendProbe {
    let analyzer_available = requested != AppleSpeechBackend::Legacy && analyzer_available();
    let analyzer = if analyzer_available {
        probe_status(locale, KAGE_SPEECH_BACKEND_ANALYZER)
    } else {
        LocaleStatus::Unsupported
    };
    let legacy = if requested == AppleSpeechBackend::Analyzer {
        LocaleStatus::Unsupported
    } else {
        probe_status(locale, KAGE_SPEECH_BACKEND_LEGACY)
    };
    BackendProbe {
        analyzer_available,
        analyzer,
        legacy,
    }
}

/// Disponibilidade do idioma para `backend`, já aplicando a política (`Auto` = "algum backend
/// serve"). Só consulta: não pede permissão nem baixa nada.
pub fn check_locale_with(locale: &str, backend: AppleSpeechBackend) -> LocaleStatus {
    let Ok(c) = CString::new(locale) else {
        return LocaleStatus::Unsupported;
    };
    effective_status(backend, &probe(&c, backend))
}

/// Como [`check_locale_with`] usando `KAGE_APPLE_SPEECH_BACKEND` (valor inválido vale `Auto` aqui;
/// o erro claro sai ao criar a sessão).
pub fn check_locale(locale: &str) -> LocaleStatus {
    check_locale_with(locale, AppleSpeechBackend::from_env().unwrap_or_default())
}

/// Instala EXPLICITAMENTE os assets do `SpeechAnalyzer` para `locale` (macOS 26+). Pode baixar
/// centenas de MB e bloquear por minutos; não chame de uma thread de UI. Já instalado: não faz nada.
/// Nenhum outro caminho deste módulo baixa assets.
pub fn install_locale_assets(locale: &str) -> Result<(), ProviderFailure> {
    let c = CString::new(locale).map_err(|_| failure(KAGE_SPEECH_ERR_INVALID_ARG, "locale"))?;
    // SAFETY: string C válida durante a chamada (a ponte bloqueia até terminar ou estourar o prazo).
    let code = unsafe { kage_speech_install_locale_assets(c.as_ptr()) };
    if code == KAGE_SPEECH_OK {
        Ok(())
    } else {
        Err(failure_for_locale(code, locale))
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
        KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE => {
            "o SpeechAnalyzer exige macOS 26 ou superior (use KAGE_APPLE_SPEECH_BACKEND=legacy ou auto)"
        }
        KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED => {
            "assets de fala do idioma não instalados (nada é baixado automaticamente)"
        }
        _ => "erro interno da ponte de fala",
    };
    match code {
        KAGE_SPEECH_ERR_TCC => ProviderFailure::Auth(format!("{context}: {why}")),
        KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE
        | KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE
        | KAGE_SPEECH_ERR_INVALID_ARG
        | KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE
        | KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED => {
            ProviderFailure::InvalidRequest(format!("{context}: {why}"))
        }
        _ => ProviderFailure::Transient(format!("{context}: {why} ({code})")),
    }
}

/// [`failure`] com o idioma no contexto e, para assets ausentes, o passo a passo da instalação.
fn failure_for_locale(code: i32, locale: &str) -> ProviderFailure {
    let context = format!("Apple Speech [{locale}]");
    if code != KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED {
        return failure(code, &context);
    }
    ProviderFailure::InvalidRequest(format!(
        "{context}: os assets do SpeechAnalyzer para este idioma não estão instalados e nada é \
         baixado automaticamente. Instale com \
         `kage_core_stt::apple::install_locale_assets(\"{locale}\")` (download explícito), ou use \
         {BACKEND_ENV_VAR}=legacy (SFSpeechRecognizer: Ajustes › Teclado › Ditado)"
    ))
}

/// Sessão Apple Speech de um canal. Implementa [`StreamingSttSession`].
pub struct AppleSpeechSession {
    handle: std::ptr::NonNull<c_void>,
    backend: ResolvedBackend,
    // Mantido vivo até depois do `destroy`.
    ctx: Box<CallbackCtx>,
}

// SAFETY: o handle opaco só é usado pelas funções C-ABI, que serializam internamente.
unsafe impl Send for AppleSpeechSession {}

impl AppleSpeechSession {
    /// `locale` BCP-47 (ex.: "pt-BR"); `hotwords` melhoram nomes próprios (participantes, glossário).
    /// O backend vem de `KAGE_APPLE_SPEECH_BACKEND` (padrão `Auto`); valor inválido é erro.
    pub fn new(
        locale: &str,
        channel: AudioChannelSource,
        hotwords: &[String],
        enable_partials: bool,
        tx: Sender<SttStreamEvent>,
    ) -> Result<Self, ProviderFailure> {
        let backend = AppleSpeechBackend::from_env().map_err(ProviderFailure::InvalidRequest)?;
        Self::new_with_backend(locale, channel, hotwords, enable_partials, backend, tx)
    }

    /// Como [`Self::new`], com o backend explícito. Nunca baixa assets.
    pub fn new_with_backend(
        locale: &str,
        channel: AudioChannelSource,
        hotwords: &[String],
        enable_partials: bool,
        backend: AppleSpeechBackend,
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

        let probe = probe(&c_locale, backend);
        let resolved =
            resolve_backend(backend, &probe).map_err(|code| failure_for_locale(code, locale))?;

        let create = |which: ResolvedBackend| -> Result<std::ptr::NonNull<c_void>, i32> {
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
                    which.raw(),
                    &mut status,
                )
            };
            std::ptr::NonNull::new(raw).ok_or(status)
        };

        let (handle, used) = match create(resolved) {
            Ok(handle) => (handle, resolved),
            Err(code) if should_fallback_to_legacy(backend, resolved, code, &probe) => {
                let handle =
                    create(ResolvedBackend::Legacy).map_err(|c| failure_for_locale(c, locale))?;
                (handle, ResolvedBackend::Legacy)
            }
            Err(code) => return Err(failure_for_locale(code, locale)),
        };
        Ok(Self {
            handle,
            backend: used,
            ctx,
        })
    }

    pub fn channel(&self) -> AudioChannelSource {
        self.ctx.channel
    }

    /// Backend que esta sessão realmente usa (útil para registrar qual motor rodou).
    pub fn backend(&self) -> ResolvedBackend {
        self.backend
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

    const TYPES_H: &str = include_str!(
        "../../../../native/macos-bridge/Sources/KageMacFFI/include/kage_speech_types.h"
    );

    /// Valor de `NOME = <n>` (enum) ou `#define NOME <n>u` no header C.
    fn header_value(name: &str) -> i64 {
        let line = TYPES_H
            .lines()
            .map(str::trim)
            .find(|l| {
                l.strip_prefix(name)
                    .or_else(|| {
                        l.strip_prefix("#define ")
                            .and_then(|r| r.strip_prefix(name))
                    })
                    .is_some_and(|rest| rest.starts_with(' '))
            })
            .unwrap_or_else(|| panic!("`{name}` não encontrado em kage_speech_types.h"));
        let number: String = line
            .rsplit(['=', ' '])
            .find(|t| !t.is_empty())
            .unwrap()
            .trim_end_matches([',', 'u'])
            .to_string();
        number
            .parse()
            .unwrap_or_else(|_| panic!("valor inválido em `{line}`"))
    }

    fn probe_of(available: bool, analyzer: LocaleStatus, legacy: LocaleStatus) -> BackendProbe {
        BackendProbe {
            analyzer_available: available,
            analyzer,
            legacy,
        }
    }

    // Os testes abaixo não pedem permissão nem abrem reconhecimento: nenhum prompt TCC.

    #[test]
    fn swift_bridge_abi_matches() {
        assert_eq!(abi_version(), EXPECTED_SPEECH_ABI_VERSION);
    }

    #[test]
    fn rust_abi_version_matches_c_header() {
        assert_eq!(
            i64::from(EXPECTED_SPEECH_ABI_VERSION),
            header_value("KAGE_SPEECH_ABI_VERSION"),
            "kage_speech_types.h e apple.rs divergem: suba os dois juntos"
        );
    }

    #[test]
    fn rust_codes_match_c_header() {
        for (name, rust) in [
            ("KAGE_SPEECH_OK", KAGE_SPEECH_OK),
            ("KAGE_SPEECH_ERR_INVALID_ARG", KAGE_SPEECH_ERR_INVALID_ARG),
            (
                "KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE",
                KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE,
            ),
            ("KAGE_SPEECH_ERR_TCC", KAGE_SPEECH_ERR_TCC),
            (
                "KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE",
                KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE,
            ),
            ("KAGE_SPEECH_ERR_NO_UTTERANCE", KAGE_SPEECH_ERR_NO_UTTERANCE),
            (
                "KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE",
                KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE,
            ),
            (
                "KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED",
                KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED,
            ),
            ("KAGE_SPEECH_BACKEND_ANALYZER", KAGE_SPEECH_BACKEND_ANALYZER),
            ("KAGE_SPEECH_BACKEND_LEGACY", KAGE_SPEECH_BACKEND_LEGACY),
            ("KAGE_SPEECH_LOCALE_NEEDS_DOWNLOAD", 1),
            ("KAGE_SPEECH_LOCALE_READY", 2),
            ("KAGE_SPEECH_TCC_DENIED", 3),
            ("KAGE_SPEECH_NEEDS_AUTHORIZATION", 4),
        ] {
            assert_eq!(i64::from(rust), header_value(name), "{name}");
        }
    }

    #[test]
    fn backend_parses_names_and_rejects_typos() {
        assert_eq!("auto".parse(), Ok(AppleSpeechBackend::Auto));
        assert_eq!(" Analyzer ".parse(), Ok(AppleSpeechBackend::Analyzer));
        assert_eq!("LEGACY".parse(), Ok(AppleSpeechBackend::Legacy));
        assert!("analyser".parse::<AppleSpeechBackend>().is_err());
        assert_eq!(AppleSpeechBackend::default(), AppleSpeechBackend::Auto);
    }

    #[test]
    fn env_value_defaults_to_auto_and_invalid_is_an_error() {
        assert_eq!(
            AppleSpeechBackend::from_env_value(None),
            Ok(AppleSpeechBackend::Auto)
        );
        assert_eq!(
            AppleSpeechBackend::from_env_value(Some("  ")),
            Ok(AppleSpeechBackend::Auto)
        );
        assert_eq!(
            AppleSpeechBackend::from_env_value(Some("legacy")),
            Ok(AppleSpeechBackend::Legacy)
        );
        let err = AppleSpeechBackend::from_env_value(Some("nativo")).unwrap_err();
        assert!(
            err.contains(BACKEND_ENV_VAR) && err.contains("nativo"),
            "{err}"
        );
    }

    #[test]
    fn auto_prefers_analyzer_when_installed() {
        let p = probe_of(true, LocaleStatus::Ready, LocaleStatus::Ready);
        assert_eq!(
            resolve_backend(AppleSpeechBackend::Auto, &p),
            Ok(ResolvedBackend::Analyzer)
        );
    }

    #[test]
    fn auto_falls_back_to_legacy_before_macos_26() {
        let p = probe_of(false, LocaleStatus::Unsupported, LocaleStatus::Ready);
        assert_eq!(
            resolve_backend(AppleSpeechBackend::Auto, &p),
            Ok(ResolvedBackend::Legacy)
        );
    }

    #[test]
    fn auto_falls_back_to_legacy_when_analyzer_assets_are_missing() {
        // Nada é baixado para o analyzer: o legado atende enquanto os assets não são instalados.
        let p = probe_of(true, LocaleStatus::NeedsDownload, LocaleStatus::Ready);
        assert_eq!(
            resolve_backend(AppleSpeechBackend::Auto, &p),
            Ok(ResolvedBackend::Legacy)
        );
    }

    #[test]
    fn auto_with_nothing_ready_reports_the_most_useful_error() {
        let assets = probe_of(
            true,
            LocaleStatus::NeedsDownload,
            LocaleStatus::NeedsDownload,
        );
        assert_eq!(
            resolve_backend(AppleSpeechBackend::Auto, &assets),
            Err(KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED)
        );
        let old_os = probe_of(
            false,
            LocaleStatus::Unsupported,
            LocaleStatus::NeedsDownload,
        );
        assert_eq!(
            resolve_backend(AppleSpeechBackend::Auto, &old_os),
            Err(KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE)
        );
        let tcc = probe_of(
            true,
            LocaleStatus::NeedsAuthorization,
            LocaleStatus::NeedsAuthorization,
        );
        assert_eq!(
            resolve_backend(AppleSpeechBackend::Auto, &tcc),
            Err(KAGE_SPEECH_ERR_TCC)
        );
        let none = probe_of(true, LocaleStatus::Unsupported, LocaleStatus::Unsupported);
        assert_eq!(
            resolve_backend(AppleSpeechBackend::Auto, &none),
            Err(KAGE_SPEECH_ERR_UNSUPPORTED_LOCALE)
        );
    }

    #[test]
    fn forced_backends_never_switch_engines() {
        // Analyzer sem assets: erro, mesmo com o legado pronto.
        let p = probe_of(true, LocaleStatus::NeedsDownload, LocaleStatus::Ready);
        assert_eq!(
            resolve_backend(AppleSpeechBackend::Analyzer, &p),
            Err(KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED)
        );
        // Analyzer num macOS sem SpeechAnalyzer: backend indisponível.
        let old = probe_of(false, LocaleStatus::Unsupported, LocaleStatus::Ready);
        assert_eq!(
            resolve_backend(AppleSpeechBackend::Analyzer, &old),
            Err(KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE)
        );
        // Legacy ignora o analyzer, mesmo pronto.
        let both = probe_of(true, LocaleStatus::Ready, LocaleStatus::Ready);
        assert_eq!(
            resolve_backend(AppleSpeechBackend::Legacy, &both),
            Ok(ResolvedBackend::Legacy)
        );
        let legacy_missing = probe_of(true, LocaleStatus::Ready, LocaleStatus::NeedsDownload);
        assert_eq!(
            resolve_backend(AppleSpeechBackend::Legacy, &legacy_missing),
            Err(KAGE_SPEECH_ERR_ON_DEVICE_UNAVAILABLE)
        );
    }

    #[test]
    fn effective_status_summarises_the_policy() {
        let ready = probe_of(true, LocaleStatus::NeedsDownload, LocaleStatus::Ready);
        assert_eq!(
            effective_status(AppleSpeechBackend::Auto, &ready),
            LocaleStatus::Ready
        );
        assert_eq!(
            effective_status(AppleSpeechBackend::Analyzer, &ready),
            LocaleStatus::NeedsDownload
        );
        let tcc = probe_of(
            true,
            LocaleStatus::NeedsAuthorization,
            LocaleStatus::NeedsAuthorization,
        );
        assert_eq!(
            effective_status(AppleSpeechBackend::Auto, &tcc),
            LocaleStatus::NeedsAuthorization
        );
        let denied = probe_of(
            true,
            LocaleStatus::PermissionDenied,
            LocaleStatus::PermissionDenied,
        );
        assert_eq!(
            effective_status(AppleSpeechBackend::Legacy, &denied),
            LocaleStatus::PermissionDenied
        );
    }

    #[test]
    fn runtime_fallback_only_for_auto_when_analyzer_creation_fails() {
        let p = probe_of(true, LocaleStatus::Ready, LocaleStatus::Ready);
        let auto = AppleSpeechBackend::Auto;
        let analyzer = ResolvedBackend::Analyzer;
        assert!(should_fallback_to_legacy(auto, analyzer, -99, &p));
        assert!(should_fallback_to_legacy(
            auto,
            analyzer,
            KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED,
            &p
        ));
        // Permissão e argumento inválido não melhoram trocando de motor.
        assert!(!should_fallback_to_legacy(
            auto,
            analyzer,
            KAGE_SPEECH_ERR_TCC,
            &p
        ));
        assert!(!should_fallback_to_legacy(
            auto,
            analyzer,
            KAGE_SPEECH_ERR_INVALID_ARG,
            &p
        ));
        // Backend rígido nunca troca; legado nunca "cai" para si mesmo.
        assert!(!should_fallback_to_legacy(
            AppleSpeechBackend::Analyzer,
            analyzer,
            -99,
            &p
        ));
        assert!(!should_fallback_to_legacy(
            auto,
            ResolvedBackend::Legacy,
            -99,
            &p
        ));
        // Sem legado pronto, não há para onde cair.
        let no_legacy = probe_of(true, LocaleStatus::Ready, LocaleStatus::NeedsDownload);
        assert!(!should_fallback_to_legacy(auto, analyzer, -99, &no_legacy));
    }

    #[test]
    fn missing_assets_error_says_how_to_install() {
        let err = failure_for_locale(KAGE_SPEECH_ERR_ASSETS_NOT_INSTALLED, "pt-BR");
        let ProviderFailure::InvalidRequest(msg) = err else {
            panic!("esperava InvalidRequest, veio {err:?}");
        };
        assert!(msg.contains("install_locale_assets(\"pt-BR\")"), "{msg}");
        assert!(msg.contains("nada é baixado automaticamente"), "{msg}");
        assert!(msg.contains(BACKEND_ENV_VAR), "{msg}");
        let old_os = failure_for_locale(KAGE_SPEECH_ERR_BACKEND_UNAVAILABLE, "pt-BR");
        assert!(matches!(old_os, ProviderFailure::InvalidRequest(m) if m.contains("macOS 26")));
    }

    #[test]
    fn status_queries_do_not_prompt() {
        let auth = authorization_status();
        let locale = check_locale("pt-BR");
        eprintln!(
            "Speech TCC: {auth:?} | pt-BR: {locale:?} | analyzer disponível: {}",
            analyzer_available()
        );
        if auth == SpeechAuthorization::NotDetermined {
            assert_eq!(
                locale,
                LocaleStatus::NeedsAuthorization,
                ".notDetermined não é negação"
            );
        }
        // O analyzer sondado diretamente também só consulta (não baixa nem pede permissão).
        let _ = check_locale_with("pt-BR", AppleSpeechBackend::Analyzer);
        let _ = check_locale_with("pt-BR", AppleSpeechBackend::Legacy);
    }

    #[test]
    fn session_creation_fails_cleanly_without_permission_or_with_bad_locale() {
        for backend in [
            AppleSpeechBackend::Auto,
            AppleSpeechBackend::Analyzer,
            AppleSpeechBackend::Legacy,
        ] {
            let (tx, _rx) = std::sync::mpsc::channel();
            if authorization_status() != SpeechAuthorization::Authorized {
                let err = AppleSpeechSession::new_with_backend(
                    "pt-BR",
                    AudioChannelSource::LocalMic,
                    &[],
                    true,
                    backend,
                    tx,
                )
                .err();
                // Analyzer em macOS < 26 falha por backend indisponível, não por permissão.
                let expected = matches!(err, Some(ProviderFailure::Auth(_)))
                    || (backend == AppleSpeechBackend::Analyzer
                        && !analyzer_available()
                        && matches!(err, Some(ProviderFailure::InvalidRequest(_))));
                assert!(expected, "{backend:?}: {err:?}");
            } else {
                let err = AppleSpeechSession::new_with_backend(
                    "xx-INVALID",
                    AudioChannelSource::LocalMic,
                    &[],
                    true,
                    backend,
                    tx,
                )
                .err();
                assert!(err.is_some(), "{backend:?}");
            }
        }
    }
}
