//! Peças compartilhadas da transcrição no macOS (probes e, depois, `kage-core record`/`transcribe`).
//!
//! Disponível com a feature `macos-live`.

use std::path::Path;
use std::sync::mpsc::{channel, Sender};

use crate::bundle::Location;
use crate::config::{CoreConfig, VadPaths};
use crate::recording::{sessions_by_channel, ChannelLanguages};
use kage_core_bus::AudioChannelSource;
use kage_core_router::ProviderFailure;
use kage_core_stt::apple::{
    self, AppleSpeechBackend, AppleSpeechSession, BackendProbe, LocaleStatus, NotReady,
    ResolvedBackend, SpeechAuthorization,
};
use kage_core_stt::{SequentialRecognizer, SttStreamEvent};
use kage_core_vad::silero::{init_runtime, SileroOnnxVad};
use kage_core_vad::{EnergyVad, VadConfig, VadDecision, VadError, VoiceActivityDetector};

/// Silero quando disponível; energia como fallback.
pub enum AnyVad {
    Energy(EnergyVad),
    Silero(Box<SileroOnnxVad>),
}

impl VoiceActivityDetector for AnyVad {
    fn process_frame(&mut self, pcm: &[f32]) -> Result<VadDecision, VadError> {
        match self {
            Self::Energy(v) => v.process_frame(pcm),
            Self::Silero(v) => v.process_frame(pcm),
        }
    }
    fn reset(&mut self) {
        match self {
            Self::Energy(v) => v.reset(),
            Self::Silero(v) => v.reset(),
        }
    }
}

static SILERO_WARNING: std::sync::Once = std::sync::Once::new();

/// Detector aberto por [`open_vad`].
pub struct OpenedVad {
    pub detector: AnyVad,
    pub name: &'static str,
    /// Por que o Silero configurado não abriu (o detector é o de energia).
    pub warning: Option<String>,
}

/// Silero v5 com os caminhos de [`crate::config::CoreConfig::vad_paths`]; sem eles, ou se o Silero
/// não abrir, energia. Não imprime nada: o aviso vai no resultado.
pub fn open_vad(config: &VadConfig, paths: Option<&VadPaths>) -> OpenedVad {
    open_vad_at(&Location::current(), config, paths)
}

/// O único caminho até o `init_runtime`: a regra do bundle vale mesmo que `dylib` não venha da
/// configuração.
fn load_runtime(location: &Location, dylib: &Path) -> Result<(), VadError> {
    if !location.may_load(dylib) {
        return Err(VadError::ModelNotLoaded(format!(
            "{}: não é a ONNX Runtime do KageKoe.app",
            dylib.display()
        )));
    }
    init_runtime(dylib)
}

fn open_vad_at(location: &Location, config: &VadConfig, paths: Option<&VadPaths>) -> OpenedVad {
    let mut warning = None;
    if let Some(paths) = paths {
        match load_runtime(location, &paths.onnxruntime_dylib)
            .and_then(|_| SileroOnnxVad::open(&paths.silero_model, config.speech_threshold))
        {
            Ok(v) => {
                return OpenedVad {
                    detector: AnyVad::Silero(Box::new(v)),
                    name: "Silero v5",
                    warning: None,
                }
            }
            Err(e) => {
                warning = Some(format!("Silero indisponível ({e}); usando VAD de energia"));
            }
        }
    }
    OpenedVad {
        detector: AnyVad::Energy(EnergyVad::new(config.window_samples)),
        name: "energia",
        warning,
    }
}

/// O motivo do macOS para recusar `dylib`: a mensagem do `ort` diz só "dlopen failed", e é aqui que
/// uma assinatura sem o entitlement aparece. `None` se ela abre.
fn dlopen_error(dylib: &Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt as _;

    let path = std::ffi::CString::new(dylib.as_os_str().as_bytes()).ok()?;
    // SAFETY: `path` termina em NUL e vive durante a chamada; o texto do `dlerror` é copiado antes
    // de outra chamada de `dl*` nesta thread. Uma biblioteca que abra fica aberta, como no `ort`.
    unsafe {
        if !libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL).is_null() {
            return None;
        }
        let message = libc::dlerror();
        (!message.is_null()).then(|| {
            std::ffi::CStr::from_ptr(message)
                .to_string_lossy()
                .into_owned()
        })
    }
}

/// O que o `kage-core doctor` conta sobre o detector de fala: linhas e JSON. Carrega a ONNX Runtime
/// de verdade, sem gravar nem pedir permissão.
pub fn vad_report(config: &CoreConfig) -> (Vec<String>, serde_json::Value) {
    let runtime = config.onnxruntime_dylib.as_ref().map(|dylib| {
        let location = Location::current();
        let error = load_runtime(&location, &dylib.value).err().map(|e| {
            let reason = Some(&dylib.value)
                .filter(|path| location.may_load(path))
                .and_then(|path| dlopen_error(path));
            reason.unwrap_or_else(|| e.to_string())
        });
        (dylib, error)
    });
    let vad = open_vad(&VadConfig::meeting_default(), config.vad_paths().as_ref());

    let mut lines = vec![format!("Detector de fala: {}", vad.name)];
    lines.push(match &runtime {
        None => "ONNX Runtime: não encontrada".to_string(),
        Some((dylib, error)) => format!(
            "ONNX Runtime: {} ({}): {}",
            if error.is_none() {
                "carregada"
            } else {
                "NÃO carregou"
            },
            dylib.source.label(),
            error.clone().unwrap_or(dylib.value.display().to_string())
        ),
    });
    lines.push(match &config.silero_model {
        None => "Modelo Silero: não encontrado".to_string(),
        Some(model) => format!(
            "Modelo Silero: {} ({})",
            model.value.display(),
            model.source.label()
        ),
    });
    // Com a biblioteca carregada, o que falta explicar é o modelo.
    let runtime_failed = runtime.as_ref().is_some_and(|(_, error)| error.is_some());
    let model_warning = vad.warning.as_ref().filter(|_| !runtime_failed);
    lines.extend(
        config
            .warnings
            .iter()
            .chain(model_warning)
            .map(|w| format!("  ⚠ {w}")),
    );

    let json = serde_json::json!({
        "engine": match vad.detector {
            AnyVad::Silero(_) => "silero",
            AnyVad::Energy(_) => "energy",
        },
        "onnxruntime": runtime.map(|(dylib, error)| serde_json::json!({
            "path": dylib.value,
            "source": dylib.source,
            "loaded": error.is_none(),
            "error": error,
        })),
        "silero_model": config.silero_model,
        "warning": vad.warning,
        "config_warnings": config.warnings,
    });
    (lines, json)
}

/// [`open_vad`] para os comandos de terminal: o aviso vai para o stderr, uma vez por processo
/// (há um detector por canal).
pub fn make_vad(config: &VadConfig, paths: Option<&VadPaths>) -> (AnyVad, &'static str) {
    let vad = open_vad(config, paths);
    if let Some(warning) = vad.warning {
        SILERO_WARNING.call_once(|| eprintln!("⚠ {warning}"));
    }
    (vad.detector, vad.name)
}

/// Aviso mostrado logo antes do pedido de permissão (o prompt do macOS aparece em seguida).
pub const PERMISSION_PROMPT_NOTICE: &str = "Pedindo permissão de Reconhecimento de Fala ao macOS…";

/// O que o `speech status` e o [`ensure_speech_ready`] consultam no Apple Speech. Nos testes, um
/// backend falso toma o lugar do [`AppleSpeechPlatform`] (nenhum teste pede a permissão real).
pub trait SpeechPlatform {
    fn authorization_status(&self) -> SpeechAuthorization;
    /// Mostra o prompt do macOS (se ainda não decidido) e espera a resposta.
    fn request_authorization(&self) -> SpeechAuthorization;
    /// Sonda os dois backends para `locale` (só consulta).
    fn probe_locale(&self, locale: &str) -> BackendProbe;
}

/// O Apple Speech de verdade, pela ponte Swift.
pub struct AppleSpeechPlatform;

impl SpeechPlatform for AppleSpeechPlatform {
    fn authorization_status(&self) -> SpeechAuthorization {
        apple::authorization_status()
    }

    fn request_authorization(&self) -> SpeechAuthorization {
        // A ponte espera a resposta do macOS: fora da main thread. Pânico na thread = nada decidido.
        std::thread::spawn(apple::request_authorization)
            .join()
            .unwrap_or(SpeechAuthorization::NotDetermined)
    }

    fn probe_locale(&self, locale: &str) -> BackendProbe {
        apple::probe_locale(locale, AppleSpeechBackend::Auto)
    }
}

/// Pede a permissão de Reconhecimento de Fala só se ela ainda não foi pedida (`NotDetermined`),
/// avisando antes por `notice`; devolve o estado depois do pedido. Já decidida, só consulta. É o
/// mesmo caminho do `record`/`transcribe` ([`ensure_speech_ready`]) e do `speech status`.
pub fn authorize_if_undetermined(
    platform: &impl SpeechPlatform,
    notice: impl FnOnce(&str),
) -> SpeechAuthorization {
    let auth = platform.authorization_status();
    if auth != SpeechAuthorization::NotDetermined {
        return auth;
    }
    notice(PERMISSION_PROMPT_NOTICE);
    platform.request_authorization()
}

/// Se o `speech status` pode pedir a permissão quando ela ainda não foi pedida.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionPrompt {
    /// Pede se estiver `NotDetermined` (padrão do `speech status`).
    IfUndetermined,
    /// Só consulta (`speech status --no-prompt` e o resumo depois do `speech install`).
    Never,
}

/// Garante a permissão de Reconhecimento de Fala e um backend pronto para o idioma, segundo
/// `KAGE_APPLE_SPEECH_BACKEND` (padrão `auto`). Nada é baixado aqui: se faltarem os assets do
/// `SpeechAnalyzer`, o erro cita `kage-core speech install <locale>`.
/// Chame depois de `tcc::ensure_responsible_or_exit()`.
pub fn ensure_speech_ready(locale: &str) -> Result<(), String> {
    let auth = authorize_if_undetermined(&AppleSpeechPlatform, |m| println!("{m}"));
    if auth != SpeechAuthorization::Authorized {
        return Err(permission_message(auth));
    }
    let requested = AppleSpeechBackend::from_env()?;
    let probe = apple::probe_locale(locale, requested);
    apple::diagnose(requested, &probe)
        .map(|_| ())
        .map_err(|reason| not_ready_message(locale, requested, reason, &probe))
}

fn permission_message(auth: SpeechAuthorization) -> String {
    format!(
        "Reconhecimento de Fala: {auth:?}. Libere em Ajustes › Privacidade e Segurança › \
         Reconhecimento de Fala e rode de novo."
    )
}

/// Explica por que nenhum backend do Apple Speech atende `locale` e o que fazer. Pura (testada).
pub fn not_ready_message(
    locale: &str,
    requested: AppleSpeechBackend,
    reason: NotReady,
    probe: &BackendProbe,
) -> String {
    let install = apple::install_command(locale);
    let status = apple::status_command(locale);
    let env = apple::BACKEND_ENV_VAR;
    let dictation = "em Ajustes › Teclado › Ditado, ative o Ditado e adicione o idioma; espere o \
                     download e rode de novo";
    match reason {
        NotReady::Permission => permission_message(SpeechAuthorization::Denied),
        NotReady::AnalyzerAssetsMissing => {
            let mut msg = format!(
                "{locale}: os assets do SpeechAnalyzer (macOS 26) para este idioma não estão \
                 instalados, e nada é baixado automaticamente. Instale com `{install}` (confira \
                 com `{status}`)"
            );
            match requested {
                AppleSpeechBackend::Analyzer => msg.push_str(&format!(
                    ", ou use {env}=auto para cair no SFSpeechRecognizer quando ele estiver pronto"
                )),
                // No `Auto`, o legado também não está pronto (senão ele teria sido usado).
                _ => msg.push_str(&format!(
                    ". Outra opção é o SFSpeechRecognizer: {dictation}"
                )),
            }
            msg + "."
        }
        NotReady::OnDeviceModelMissing => {
            let mut msg = format!(
                "{locale}: o modelo on-device do SFSpeechRecognizer não está instalado. Para usá-lo, \
                 {dictation}."
            );
            // O analyzer existe e conhece o idioma, mas não foi usado: faltam os assets (no
            // `Auto`) ou o backend foi forçado para o legado.
            let analyzer_knows_locale = probe.analyzer_available
                && matches!(
                    probe.analyzer,
                    LocaleStatus::NeedsDownload | LocaleStatus::Ready
                );
            if analyzer_knows_locale {
                msg.push_str(&format!(
                    " Outra opção, neste macOS, é o SpeechAnalyzer: `{install}`"
                ));
                if requested == AppleSpeechBackend::Legacy {
                    msg.push_str(&format!(" e {env}=auto"));
                }
                msg.push('.');
            }
            msg
        }
        NotReady::AnalyzerUnavailable => format!(
            "o SpeechAnalyzer exige macOS 26 ou superior; use {env}=auto ou {env}=legacy \
             (SFSpeechRecognizer)."
        ),
        NotReady::UnsupportedLocale => format!(
            "{locale}: idioma não suportado pelo Apple Speech on-device (nem SpeechAnalyzer, nem \
             SFSpeechRecognizer). Veja os detalhes com `{status}`."
        ),
    }
}

/// O que `kage-core speech status <locale>` mostra. Nunca baixa nada; com
/// [`PermissionPrompt::IfUndetermined`], pede a permissão se ela ainda não foi pedida.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechStatus {
    pub locale: String,
    pub authorization: SpeechAuthorization,
    /// Política pedida (`KAGE_APPLE_SPEECH_BACKEND`, padrão `auto`).
    pub requested: AppleSpeechBackend,
    /// Os dois backends sondados, sempre (independente da política).
    pub probe: BackendProbe,
    /// O que uma sessão nova usaria, ou por que nenhum backend serve.
    pub decision: Result<ResolvedBackend, NotReady>,
}

impl SpeechStatus {
    /// Sonda os dois backends no Apple Speech de verdade; antes, conforme `prompt`, pede a
    /// permissão (avisando por `notice`). Erro só se `KAGE_APPLE_SPEECH_BACKEND` for inválida.
    pub fn query(
        locale: &str,
        prompt: PermissionPrompt,
        notice: impl FnOnce(&str),
    ) -> Result<Self, String> {
        let requested = AppleSpeechBackend::from_env()?;
        Ok(Self::query_with(
            &AppleSpeechPlatform,
            locale,
            requested,
            prompt,
            notice,
        ))
    }

    /// [`Self::query`] sobre qualquer [`SpeechPlatform`] (testado com um backend falso). A sondagem
    /// vem depois do pedido: antes da permissão, os backends respondem "permissão ainda não pedida".
    pub fn query_with(
        platform: &impl SpeechPlatform,
        locale: &str,
        requested: AppleSpeechBackend,
        prompt: PermissionPrompt,
        notice: impl FnOnce(&str),
    ) -> Self {
        let authorization = match prompt {
            PermissionPrompt::IfUndetermined => authorize_if_undetermined(platform, notice),
            PermissionPrompt::Never => platform.authorization_status(),
        };
        let probe = platform.probe_locale(locale);
        Self::from_parts(locale, authorization, requested, probe)
    }

    /// Parte pura de [`Self::query`].
    pub fn from_parts(
        locale: &str,
        authorization: SpeechAuthorization,
        requested: AppleSpeechBackend,
        probe: BackendProbe,
    ) -> Self {
        Self {
            locale: locale.to_string(),
            authorization,
            requested,
            decision: apple::diagnose(requested, &probe),
            probe,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.decision.is_ok()
    }

    /// Linhas para o terminal.
    pub fn lines(&self) -> Vec<String> {
        let analyzer = if self.probe.analyzer_available {
            locale_status_text(self.probe.analyzer, true)
        } else {
            "indisponível neste macOS (exige macOS 26)".to_string()
        };
        let mut lines = vec![
            format!("Apple Speech · {}", self.locale),
            format!("  permissão:          {:?}", self.authorization),
            format!("  SpeechAnalyzer:     {analyzer}"),
            format!(
                "  SFSpeechRecognizer: {}",
                locale_status_text(self.probe.legacy, false)
            ),
        ];
        let policy = format!("{}={}", apple::BACKEND_ENV_VAR, self.requested.as_str());
        match self.decision {
            Ok(backend) => lines.push(format!("  em uso ({policy}):  {}", backend.engine_name())),
            Err(reason) => {
                lines.push(format!("  em uso ({policy}):  nenhum"));
                let why = if self.authorization == SpeechAuthorization::NotDetermined {
                    format!(
                        "permissão ainda não pedida: `kage-core speech status {}` (sem \
                         `--no-prompt`), `record` ou `transcribe` pedem; depois, rode este comando \
                         de novo para ver os idiomas.",
                        self.locale
                    )
                } else {
                    not_ready_message(&self.locale, self.requested, reason, &self.probe)
                };
                lines.push(format!("  ⚠ {why}"));
            }
        }
        lines
    }
}

fn locale_status_text(status: LocaleStatus, analyzer: bool) -> String {
    match status {
        LocaleStatus::Ready => "pronto".to_string(),
        LocaleStatus::NeedsDownload if analyzer => {
            "assets não instalados (`kage-core speech install`)".to_string()
        }
        LocaleStatus::NeedsDownload => "modelo on-device não instalado (Ditado)".to_string(),
        LocaleStatus::Unsupported => "idioma não suportado".to_string(),
        LocaleStatus::PermissionDenied => "sem permissão".to_string(),
        LocaleStatus::NeedsAuthorization => "permissão ainda não pedida".to_string(),
    }
}

/// `kage-core speech install <locale>`: baixa os assets do `SpeechAnalyzer` (pode levar minutos e
/// bloqueia a thread; chame fora do runtime async). Já instalado: não faz nada.
pub fn install_speech_assets(locale: &str) -> Result<(), String> {
    apple::install_locale_assets(locale).map_err(|e| match e {
        // Sem o prefixo HTTP ("(400)") do router: aqui não há rede envolvida na mensagem.
        ProviderFailure::InvalidRequest(m)
        | ProviderFailure::Auth(m)
        | ProviderFailure::Transient(m) => m,
        other => other.to_string(),
    })
}

/// Backend do Apple Speech que cada canal realmente usa, na ordem dos canais pedidos.
pub type ChannelBackends = Vec<(AudioChannelSource, ResolvedBackend)>;

/// Texto do backend em uso: um nome só se todos os canais usam o mesmo; senão, por canal
/// (`Você SpeechAnalyzer · Remoto SFSpeechRecognizer`).
pub fn describe_backends(backends: &[(AudioChannelSource, ResolvedBackend)]) -> String {
    match backends {
        [] => String::new(),
        [(_, first), rest @ ..] if rest.iter().all(|(_, b)| b == first) => {
            first.engine_name().to_string()
        }
        _ => backends
            .iter()
            .map(|(ch, b)| format!("{} {}", label(*ch), b.engine_name()))
            .collect::<Vec<_>>()
            .join(" · "),
    }
}

/// [`ensure_speech_ready`] para cada idioma distinto usado por estes canais (mic e sistema podem
/// ter idiomas diferentes: `--lang` e `--lang-remote`).
pub fn ensure_speech_ready_for(
    languages: &ChannelLanguages,
    channels: &[AudioChannelSource],
) -> Result<(), String> {
    languages
        .distinct_for(channels)
        .into_iter()
        .try_for_each(ensure_speech_ready)
}

/// Fila única de reconhecimento Apple Speech para os canais pedidos (uma fala por vez: o
/// `SFSpeechRecognizer` cancela tarefas concorrentes no mesmo processo), com o mesmo idioma em
/// todos os canais.
///
/// `partials`: legendas parciais enquanto a pessoa fala (útil ao vivo, com `begin`/`push`/`end`);
/// em lote (`submit`), só o final importa.
pub fn apple_sequential(
    locale: &str,
    channels: &[AudioChannelSource],
    partials: bool,
    output: Sender<SttStreamEvent>,
) -> Result<SequentialRecognizer, ProviderFailure> {
    apple_sequential_by_channel(
        &ChannelLanguages::uniform(locale),
        channels,
        partials,
        output,
    )
}

/// Como [`apple_sequential`], com uma sessão Apple Speech por canal no idioma desse canal.
pub fn apple_sequential_by_channel(
    languages: &ChannelLanguages,
    channels: &[AudioChannelSource],
    partials: bool,
    output: Sender<SttStreamEvent>,
) -> Result<SequentialRecognizer, ProviderFailure> {
    apple_sequential_with_backends(languages, channels, partials, output).map(|(r, _)| r)
}

/// Como [`apple_sequential_by_channel`], e devolve o backend que cada canal realmente usa
/// (`SpeechAnalyzer` ou `SFSpeechRecognizer`; no `Auto` pode diferir por idioma). Mostre com
/// [`describe_backends`].
pub fn apple_sequential_with_backends(
    languages: &ChannelLanguages,
    channels: &[AudioChannelSource],
    partials: bool,
    output: Sender<SttStreamEvent>,
) -> Result<(SequentialRecognizer, ChannelBackends), ProviderFailure> {
    let (results_tx, results_rx) = channel();
    let sessions = sessions_by_channel(languages, channels, |locale, ch| {
        AppleSpeechSession::new(locale, ch, &[], partials, results_tx.clone())
    })?;
    let backends = channels
        .iter()
        .filter_map(|ch| sessions.get(ch).map(|s| (*ch, s.backend())))
        .collect();
    Ok((
        SequentialRecognizer::spawn(sessions, results_rx, output),
        backends,
    ))
}

pub fn label(channel: AudioChannelSource) -> &'static str {
    if channel == AudioChannelSource::LocalMic {
        "Você"
    } else {
        "Remoto"
    }
}

pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// `[mm:ss] Você: texto`, ou um aviso quando o reconhecedor devolveu erro.
pub fn format_line(ev: &SttStreamEvent) -> String {
    format!(
        "[{}] {}: {}",
        clock(ev.start_ms),
        label(ev.channel),
        ev.text.trim()
    )
}

/// Largura do terminal. Uma linha de status que quebra não é apagada pelo `\r`.
pub fn terminal_width() -> usize {
    // SAFETY: TIOCGWINSZ só preenche a struct `winsize` passada.
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0;
    if ok && ws.ws_col > 0 {
        usize::from(ws.ws_col)
    } else {
        100
    }
}

/// Os últimos `max` caracteres de `text` (o fim da legenda é o que importa), com `…` se cortou.
pub fn tail(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.trim().chars().collect();
    if chars.len() <= max {
        return chars.into_iter().collect();
    }
    let keep = max.saturating_sub(1);
    std::iter::once('…')
        .chain(chars[chars.len() - keep..].iter().copied())
        .collect()
}

pub fn is_error(ev: &SttStreamEvent) -> bool {
    ev.is_error()
}

/// Grava as frases finais (sem erros nem as sem fala, ver [`crate::speech_text::has_speech`]) em
/// ordem de tempo.
pub fn write_transcript(path: &Path, finals: &mut [SttStreamEvent]) -> std::io::Result<()> {
    finals.sort_by_key(|e| {
        (
            e.start_ms,
            e.channel == AudioChannelSource::SystemAudio,
            e.utterance_id,
        )
    });
    let body: String = finals
        .iter()
        .filter(|e| !is_error(e) && crate::speech_text::has_speech(&e.text))
        .map(|e| format_line(e) + "\n")
        .collect();
    std::fs::write(path, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIC: AudioChannelSource = AudioChannelSource::LocalMic;
    const SYS: AudioChannelSource = AudioChannelSource::SystemAudio;

    fn probe(available: bool, analyzer: LocaleStatus, legacy: LocaleStatus) -> BackendProbe {
        BackendProbe {
            analyzer_available: available,
            analyzer,
            legacy,
        }
    }

    #[test]
    fn a_library_from_outside_the_bundle_is_never_opened() {
        let paths = VadPaths {
            silero_model: "/x/silero_vad.onnx".into(),
            onnxruntime_dylib: "/x/libonnxruntime.dylib".into(),
        };
        let config = VadConfig::meeting_default();
        let vad = open_vad_at(&Location::Inside(None), &config, Some(&paths));
        assert!(matches!(vad.detector, AnyVad::Energy(_)));
        let warning = vad.warning.unwrap();
        // A mensagem é a da recusa, não a do `dlopen` de um arquivo que não existe.
        assert!(warning.contains("não é a ONNX Runtime do KageKoe.app"));
    }

    #[test]
    fn the_reason_of_a_refused_library_comes_from_the_system() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("texto.dylib");
        std::fs::write(&file, "não é uma biblioteca").unwrap();
        let reason = dlopen_error(&file).unwrap();
        assert!(reason.contains("texto.dylib"), "{reason}");
        assert_eq!(dlopen_error(Path::new("/usr/lib/libSystem.B.dylib")), None);
    }

    #[test]
    fn backend_is_one_name_when_channels_agree_and_per_channel_otherwise() {
        use ResolvedBackend::{Analyzer, Legacy};
        assert_eq!(describe_backends(&[]), "");
        assert_eq!(describe_backends(&[(MIC, Analyzer)]), "SpeechAnalyzer");
        assert_eq!(
            describe_backends(&[(MIC, Legacy), (SYS, Legacy)]),
            "SFSpeechRecognizer"
        );
        assert_eq!(
            describe_backends(&[(MIC, Analyzer), (SYS, Legacy)]),
            "Você SpeechAnalyzer · Remoto SFSpeechRecognizer"
        );
    }

    #[test]
    fn missing_analyzer_assets_message_cites_the_analyzer_and_the_install_command() {
        let p = probe(
            true,
            LocaleStatus::NeedsDownload,
            LocaleStatus::NeedsDownload,
        );
        let auto = not_ready_message(
            "pt-BR",
            AppleSpeechBackend::Auto,
            NotReady::AnalyzerAssetsMissing,
            &p,
        );
        assert!(auto.contains("SpeechAnalyzer"), "{auto}");
        assert!(auto.contains("`kage-core speech install pt-BR`"), "{auto}");
        assert!(auto.contains("kage-core speech status pt-BR"), "{auto}");
        assert!(auto.contains("nada é baixado automaticamente"), "{auto}");
        assert!(
            auto.contains("Ditado"),
            "no Auto, o legado também é uma saída: {auto}"
        );

        let forced = not_ready_message(
            "en-US",
            AppleSpeechBackend::Analyzer,
            NotReady::AnalyzerAssetsMissing,
            &p,
        );
        assert!(
            forced.contains("kage-core speech install en-US"),
            "{forced}"
        );
        assert!(
            forced.contains("KAGE_APPLE_SPEECH_BACKEND=auto"),
            "{forced}"
        );
    }

    #[test]
    fn missing_dictation_model_points_to_the_analyzer_only_when_it_exists() {
        let with_analyzer = probe(
            true,
            LocaleStatus::NeedsDownload,
            LocaleStatus::NeedsDownload,
        );
        let msg = not_ready_message(
            "ja-JP",
            AppleSpeechBackend::Legacy,
            NotReady::OnDeviceModelMissing,
            &with_analyzer,
        );
        assert!(
            msg.contains("SFSpeechRecognizer") && msg.contains("Ditado"),
            "{msg}"
        );
        assert!(msg.contains("SpeechAnalyzer"), "{msg}");
        assert!(msg.contains("kage-core speech install ja-JP"), "{msg}");
        assert!(msg.contains("KAGE_APPLE_SPEECH_BACKEND=auto"), "{msg}");

        let old_os = probe(
            false,
            LocaleStatus::Unsupported,
            LocaleStatus::NeedsDownload,
        );
        let msg = not_ready_message(
            "ja-JP",
            AppleSpeechBackend::Auto,
            NotReady::OnDeviceModelMissing,
            &old_os,
        );
        assert!(msg.contains("Ditado"), "{msg}");
        assert!(
            !msg.contains("speech install"),
            "sem analyzer, não há o que instalar: {msg}"
        );
    }

    #[test]
    fn speech_status_shows_both_backends_and_the_one_in_use() {
        let ready = SpeechStatus::from_parts(
            "pt-BR",
            SpeechAuthorization::Authorized,
            AppleSpeechBackend::Auto,
            probe(true, LocaleStatus::NeedsDownload, LocaleStatus::Ready),
        );
        assert!(ready.is_ready());
        assert_eq!(ready.decision, Ok(ResolvedBackend::Legacy));
        let text = ready.lines().join("\n");
        assert!(
            text.contains("SpeechAnalyzer:     assets não instalados"),
            "{text}"
        );
        assert!(text.contains("SFSpeechRecognizer: pronto"), "{text}");
        assert!(
            text.contains("em uso (KAGE_APPLE_SPEECH_BACKEND=auto):  SFSpeechRecognizer"),
            "{text}"
        );

        let missing = SpeechStatus::from_parts(
            "pt-BR",
            SpeechAuthorization::Authorized,
            AppleSpeechBackend::Analyzer,
            probe(true, LocaleStatus::NeedsDownload, LocaleStatus::Ready),
        );
        assert_eq!(missing.decision, Err(NotReady::AnalyzerAssetsMissing));
        assert!(missing
            .lines()
            .join("\n")
            .contains("kage-core speech install pt-BR"));

        let old_os = SpeechStatus::from_parts(
            "pt-BR",
            SpeechAuthorization::Authorized,
            AppleSpeechBackend::Auto,
            probe(false, LocaleStatus::Unsupported, LocaleStatus::Ready),
        );
        assert!(old_os.lines().join("\n").contains("exige macOS 26"));

        let unasked = SpeechStatus::from_parts(
            "pt-BR",
            SpeechAuthorization::NotDetermined,
            AppleSpeechBackend::Auto,
            probe(
                true,
                LocaleStatus::NeedsAuthorization,
                LocaleStatus::NeedsAuthorization,
            ),
        );
        assert_eq!(unasked.decision, Err(NotReady::Permission));
        assert!(unasked.lines().join("\n").contains("ainda não pedida"));
    }

    /// Apple Speech falso: guarda a permissão, conta os pedidos e só mostra os idiomas depois
    /// da permissão concedida (como o macOS).
    struct FakeSpeech {
        auth: std::cell::Cell<SpeechAuthorization>,
        /// O que a pessoa responde no prompt.
        answer: SpeechAuthorization,
        /// O que os backends respondem com a permissão concedida.
        authorized_probe: BackendProbe,
        requests: std::cell::Cell<u32>,
    }

    impl FakeSpeech {
        fn new(auth: SpeechAuthorization, answer: SpeechAuthorization) -> Self {
            Self {
                auth: std::cell::Cell::new(auth),
                answer,
                authorized_probe: probe(true, LocaleStatus::Ready, LocaleStatus::Ready),
                requests: std::cell::Cell::new(0),
            }
        }

        fn status(&self, prompt: PermissionPrompt) -> (SpeechStatus, Vec<String>) {
            let mut notices = Vec::new();
            let status =
                SpeechStatus::query_with(self, "pt-BR", AppleSpeechBackend::Auto, prompt, |m| {
                    notices.push(m.to_string())
                });
            (status, notices)
        }
    }

    impl SpeechPlatform for FakeSpeech {
        fn authorization_status(&self) -> SpeechAuthorization {
            self.auth.get()
        }

        fn request_authorization(&self) -> SpeechAuthorization {
            self.requests.set(self.requests.get() + 1);
            if self.auth.get() == SpeechAuthorization::NotDetermined {
                self.auth.set(self.answer);
            }
            self.auth.get()
        }

        fn probe_locale(&self, _locale: &str) -> BackendProbe {
            let both = |s| probe(true, s, s);
            match self.auth.get() {
                SpeechAuthorization::Authorized => self.authorized_probe,
                SpeechAuthorization::NotDetermined => both(LocaleStatus::NeedsAuthorization),
                _ => both(LocaleStatus::PermissionDenied),
            }
        }
    }

    #[test]
    fn speech_status_asks_for_permission_when_not_determined_and_shows_the_real_state() {
        use SpeechAuthorization::{Authorized, Denied, NotDetermined};

        let granted = FakeSpeech::new(NotDetermined, Authorized);
        let (status, notices) = granted.status(PermissionPrompt::IfUndetermined);
        assert_eq!(granted.requests.get(), 1, "pede uma vez");
        assert_eq!(notices, [PERMISSION_PROMPT_NOTICE], "avisa antes do prompt");
        assert!(PERMISSION_PROMPT_NOTICE.starts_with("Pedindo permissão"));
        assert_eq!(status.authorization, Authorized);
        assert_eq!(status.decision, Ok(ResolvedBackend::Analyzer));
        let text = status.lines().join("\n");
        assert!(text.contains("permissão:          Authorized"), "{text}");
        assert!(text.contains("SpeechAnalyzer:     pronto"), "{text}");
        assert!(text.contains("SFSpeechRecognizer: pronto"), "{text}");
        assert!(
            text.contains("em uso (KAGE_APPLE_SPEECH_BACKEND=auto):  SpeechAnalyzer"),
            "a sondagem vem depois do pedido: {text}"
        );
        assert!(!text.contains("ainda não pedida"), "{text}");

        // Recusada no prompt: mostra o estado real e como liberar.
        let refused = FakeSpeech::new(NotDetermined, Denied);
        let (status, notices) = refused.status(PermissionPrompt::IfUndetermined);
        assert_eq!((refused.requests.get(), notices.len()), (1, 1));
        assert_eq!(status.authorization, Denied);
        let text = status.lines().join("\n");
        assert!(text.contains("permissão:          Denied"), "{text}");
        assert!(text.contains("SpeechAnalyzer:     sem permissão"), "{text}");
        assert!(text.contains("Ajustes › Privacidade e Segurança"), "{text}");

        // Já decidida: só consulta, sem aviso nem prompt.
        for decided in [Authorized, Denied] {
            let fake = FakeSpeech::new(decided, Authorized);
            let (status, notices) = fake.status(PermissionPrompt::IfUndetermined);
            assert_eq!(fake.requests.get(), 0, "{decided:?}");
            assert!(notices.is_empty(), "{decided:?}");
            assert_eq!(status.authorization, decided);
        }
    }

    #[test]
    fn speech_status_no_prompt_keeps_only_querying() {
        let fake = FakeSpeech::new(
            SpeechAuthorization::NotDetermined,
            SpeechAuthorization::Authorized,
        );
        let (status, notices) = fake.status(PermissionPrompt::Never);
        assert_eq!(fake.requests.get(), 0, "--no-prompt nunca pede");
        assert!(notices.is_empty());
        assert_eq!(status.authorization, SpeechAuthorization::NotDetermined);
        assert_eq!(status.decision, Err(NotReady::Permission));
        let text = status.lines().join("\n");
        assert!(text.contains("permissão:          NotDetermined"), "{text}");
        assert!(
            text.contains("em uso (KAGE_APPLE_SPEECH_BACKEND=auto):  nenhum"),
            "{text}"
        );
        assert!(
            text.contains("ainda não pedida")
                && text.contains("`kage-core speech status pt-BR` (sem `--no-prompt`)"),
            "diz como pedir: {text}"
        );
    }

    fn final_event(channel: AudioChannelSource, start_ms: u64, text: &str) -> SttStreamEvent {
        SttStreamEvent {
            channel,
            utterance_id: start_ms,
            start_ms,
            end_ms: start_ms + 500,
            text: text.to_string(),
            is_final: true,
            confidence: None,
            provider: apple::PROVIDER_ID.to_string(),
        }
    }

    #[test]
    fn empty_finals_from_silence_never_reach_the_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.txt");
        // Fala vazia (`KAGE_SPEECH_ERR_NO_SPEECH`) chega como final com texto vazio.
        let mut finals = vec![
            final_event(MIC, 2_000, "bom dia"),
            final_event(SYS, 1_000, ""),
            final_event(MIC, 3_000, "[erro 301: Recognition request was canceled]"),
            final_event(SYS, 4_000, "tudo bem?"),
        ];
        write_transcript(&path, &mut finals).unwrap();
        let body = std::fs::read_to_string(&path).unwrap();
        assert_eq!(body, "[00:02] Você: bom dia\n[00:04] Remoto: tudo bem?\n");
    }
}
