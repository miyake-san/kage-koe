//! `AudioIngestWorker`: o consumidor (não-RT) dos anéis SPSC.
//!
//! Para cada pacote: watchdog de silêncio absoluto → downmix mono → reamostragem para o disco
//! (taxa nativa, 48 kHz) e para a análise (16 kHz mono por canal físico). A cada volta do laço, nesta ordem:
//!
//! 1. **Disco primeiro (anti-perda, AGENTS.md §3):** o áudio de disco de todos os pacotes lidos
//!    vai para o `WavPartRecorder` (`audio.wav.part`): direto no mono; pelo `DualTrackAligner`
//!    (`[mic, sistema]`) no estéreo. O gravador é chamado em **toda** volta do laço, inclusive
//!    nas ociosas (com um bloco vazio), para que o flush em até 1 s e o fsync em até 5 s
//!    aconteçam também quando as trilhas param de entregar pacotes.
//! 2. **Depois a análise:** o áudio de análise fica numa fila por trilha e só **entra no canal
//!    da análise** até a posição (no tempo da própria trilha) que o gravador já recebeu.
//!    - No mono, a regra é estrita: nada entra no canal antes de o bloco ter passado por
//!      `write_interleaved`.
//!    - No estéreo, a trilha que está à frente espera o alinhador. A espera é limitada em
//!      **tempo de áudio**: cerca de `max_track_lead_ms` (500 ms) mais um bloco do reamostrador
//!      quando a outra trilha (por exemplo, o tap do sistema) não entrega pacotes; o alinhador
//!      completa com silêncio a trilha atrasada além disso.
//!    - No fim da sessão, o resto da fila sai depois do `finish()` do gravador.
//!
//! **Uma linha do tempo só (T31):** o arquivo e a análise contam do mesmo `T0`, o
//! `host_time_ns` do 1º pacote de qualquer trilha da sessão (mic e sistema usam o mesmo relógio
//! do host). Uma amostra capturada no instante `T` fica no frame `(T − T0) × taxa` do WAV e
//! chega ao sink com o `stream_ms` correspondente. Para isso, todo silêncio que entra no disco
//! entra também na análise da mesma trilha, uma vez só:
//! - **Trilha que começa depois** (por exemplo, o tap do sistema entregando o 1º pacote 9 s
//!   depois do mic): enquanto ela não chega, recebe silêncio de alinhamento até
//!   `max_track_lead_ms` atrás da outra; no 1º pacote, completa o que falta até `T − T0`.
//! - **Trilha que para e volta:** recebe silêncio de alinhamento durante a parada; na volta,
//!   insere só a lacuna de host **menos** esse silêncio (antes, a lacuna inteira entrava de novo
//!   e o alinhador então acolchoava a outra trilha).
//! - **Trilha que para até o fim:** o alinhador a completa até o fim do arquivo.
//!
//! O silêncio de alinhamento é inserido pela própria trilha, nos **dois** reamostradores dela
//! (disco e análise): sai depois dos frames reais que o reamostrador do disco ainda guardava, na
//! mesma ordem no arquivo e na análise. Por isso a análise nunca recebe áudio real que o arquivo
//! só teria depois da parada. O [`DualTrackAligner`] fica como rede de segurança (com uma folga
//! além de `max_track_lead_ms`) e completa a trilha menor no fim.
//!
//! **Lacunas longas em pedaços (T38):** o silêncio de uma lacuna (a trilha que volta depois de
//! dezenas de minutos, como numa suspensão do Mac) nunca fica inteiro na memória. A ingestão o
//! passa em pedaços de ~1 s e, **entre** os pedaços, entrega o áudio pronto ao gravador e só
//! depois à análise (`Pipeline::pay_gap_chunk` e `Pipeline::commit`). A lacuna é uma dívida da
//! trilha (`Track::gap_debt`, com o pacote esperando em `held`): cada rodada do laço paga um
//! pedaço, intercalado com as outras trilhas, que não passam à frente da mais lenta que ainda
//! tem pacote no anel mais que `max_track_lead_ms`. O silêncio de alinhamento só vale para uma
//! trilha **sem pacote por ler** e sem lacuna própria (`Pipeline::align_tracks`): com pacote no
//! anel, o "atraso" é áudio que a ingestão ainda não leu, e silêncio ali o deslocaria para
//! sempre. O pico de amostras paradas fica em ~1 MiB, qualquer que seja a duração da lacuna
//! ([`IngestReport::pending_peak_samples`]; uma lacuna de 20 min chegava a 588 MiB). O silêncio
//! só passa pela FFT dos reamostradores enquanto o filtro ainda guarda sinal
//! ([`StreamResampler::process_silence`]).
//!
//! **Atraso dos reamostradores (T38):** o filtro de fase linear do `rubato` atrasa o conteúdo em
//! 10–32 ms, conforme as taxas. Os reamostradores do disco e da análise são compensados
//! ([`StreamResampler::new_delay_compensated`]): o frame `k` da saída é o instante `k / taxa` da
//! entrada, nos dois caminhos. O `stream_ms` do sink bate com o arquivo (antes a análise vinha
//! 10–15 ms depois, e o WAV de uma trilha a 44,1 kHz, 11,7 ms; agora o erro é < 1 ms). O filtro
//! de fase linear olha à frente: o frame `k` da análise depende de entrada até `k + atraso`
//! (10–15 ms), então a entrega à análise desconta esse atraso do que o disco já cobre
//! (`Track::analysis_covered_by_disk`). Com isso um bloco nunca carrega informação de áudio
//! que o gravador ainda não recebeu.
//!
//! **Análise num thread próprio (RFC 01 §3.3.1, "MPSC VAD bounded"):** o [`AnalysisSink`] roda
//! no thread `kage-audio-analysis`, alimentado por um canal **limitado**. O laço de ingestão só
//! escreve no disco e envia com `try_send`; ele nunca espera o sink. A fila tem dois tetos:
//! [`IngestConfig::analysis_queue_ms`] de áudio por trilha (padrão 5 s) e
//! `ANALYSIS_QUEUE_MAX_BLOCKS` mensagens. Com a fila cheia, descarta-se o bloco **novo de
//! análise** (contado em [`IngestReport::analysis_dropped_ms`]), nunca áudio do disco. O sink
//! enxerga o descarte como um salto no `stream_ms`.
//!
//! **Fim da sessão:** depois do `finish()` do gravador, o resto da análise entra no canal (aqui
//! o envio pode esperar, porque a gravação acabou) e o sink recebe a fila até
//! [`IngestConfig::analysis_drain_timeout`] (padrão 5 s). Passado o prazo, o que sobrou é
//! descartado e contado; se o thread de análise ainda estiver preso no sink, ele é abandonado
//! (fica rodando sozinho até terminar) e o motivo vai em [`IngestReport::analysis_disabled`].
//!
//! **Pânico isolado:** cada chamada ao sink (`on_audio` e o `Drop`) roda sob `catch_unwind`,
//! dentro do thread de análise. Um pânico desliga a análise pelo resto da sessão (o thread de
//! análise descarta a fila e termina sozinho), publica [`CoreEvent::AudioAnalysisDisabled`]
//! (quando há bus) e fica em [`IngestReport::analysis_disabled`]; a gravação segue até o fim.
//! O `Drop` do sink (que pode fazer flush, ou travar) também roda só no thread de análise,
//! nunca no thread de gravação.
//!
//! Limites do `catch_unwind`: ele não segura o que não é um pânico com unwind, e nesses casos o
//! processo inteiro cai (o `.wav.part` fica recuperável pelo `doctor`):
//! - abort, segfault ou erro dentro de código FFI (C/Swift/ONNX) chamado pelo sink;
//! - pânico durante outro pânico (pânico duplo), que aborta;
//! - falta de memória (OOM) e estouro de pilha;
//! - um perfil futuro com `panic = "abort"`, que desliga o unwind.

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kage_core_bus::{AudioChannelSource, CaptureMode, CoreEvent, EventBus, SessionId};

use crate::dsp::{downmix_to_mono, DualTrackAligner, StreamResampler};
use crate::recorder::{RecorderTiming, RecordingSummary, WavPartRecorder};
use crate::ring::{PcmConsumer, PcmPacket};
use crate::watchdog::{silence_message, SilenceAlert, TccSilenceWatchdog};
use crate::AudioError;

/// Recebe áudio mono na taxa de análise, em ordem, por canal físico.
///
/// O bloco recebido já foi entregue ao gravador em disco. O sink roda num thread próprio
/// (`kage-audio-analysis`): pode ser lento sem atrasar a gravação, mas o que não couber na fila
/// é descartado (salto no `stream_ms`). Um pânico aqui (ou no `Drop`) desliga a análise da
/// sessão, sem parar a gravação.
pub trait AnalysisSink: Send {
    /// `stream_ms` = posição do primeiro sample deste bloco desde o início da **sessão** (`T0`, o
    /// 1º pacote de qualquer trilha), na mesma linha do tempo do arquivo em disco. Uma trilha que
    /// começa depois, ou que para e volta, recebe o silêncio correspondente.
    fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], stream_ms: u64);
}

/// Sink que descarta o áudio de análise (gravação pura).
pub struct NullAnalysisSink;

impl AnalysisSink for NullAnalysisSink {
    fn on_audio(&mut self, _: AudioChannelSource, _: &[f32], _: u64) {}
}

#[derive(Debug, Clone)]
pub struct IngestConfig {
    pub session_id: SessionId,
    pub session_dir: PathBuf,
    pub mode: CaptureMode,
    /// Taxa do arquivo em disco (cada trilha é reamostrada para ela se necessário).
    pub disk_sample_rate_hz: u32,
    /// Taxa entregue ao [`AnalysisSink`] (VAD/STT).
    pub analysis_sample_rate_hz: u32,
    pub silence_watchdog_ms: u64,
    /// Diferença máxima entre as trilhas no alinhador estéreo; é também o teto da espera extra
    /// da análise da trilha que está à frente.
    pub max_track_lead_ms: u64,
    pub poll_interval: Duration,
    pub recorder_timing: RecorderTiming,
    /// Teto da fila do thread de análise, em ms de áudio **por trilha**. Acima disso, o bloco
    /// novo de análise é descartado (o disco não perde nada).
    pub analysis_queue_ms: u64,
    /// Prazo, contado do fim da gravação, para o sink esvaziar a fila e terminar.
    pub analysis_drain_timeout: Duration,
}

impl IngestConfig {
    pub fn new(session_id: SessionId, session_dir: PathBuf, mode: CaptureMode) -> Self {
        Self {
            session_id,
            session_dir,
            mode,
            disk_sample_rate_hz: 48_000,
            analysis_sample_rate_hz: 16_000,
            silence_watchdog_ms: 2_000,
            max_track_lead_ms: 500,
            poll_interval: Duration::from_millis(5),
            recorder_timing: RecorderTiming::default(),
            analysis_queue_ms: 5_000,
            analysis_drain_timeout: Duration::from_secs(5),
        }
    }
}

/// Anéis de entrada. Em `MeetingDualTrack` com as duas trilhas, o disco fica estéreo `[mic, sistema]`.
#[derive(Default)]
pub struct IngestInputs {
    pub mic: Option<PcmConsumer>,
    pub system: Option<PcmConsumer>,
}

/// Latência extra da análise (relógio de parede, do bloco pronto até o sink começar a recebê-lo):
/// a espera pelo disco mais o tempo na fila do thread de análise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnalysisDelay {
    /// Frames de análise entregues ao sink (somados entre trilhas; sem os descartados).
    pub delivered_frames: u64,
    /// Maior espera de um frame, em µs.
    pub max_hold_us: u64,
    /// Espera média por frame, em µs.
    pub mean_hold_us: u64,
}

#[derive(Debug, Clone)]
pub struct IngestReport {
    pub recording: RecordingSummary,
    pub mic_frames_received: u64,
    pub system_frames_received: u64,
    /// Frames perdidos por backpressure no anel (thread RT nunca bloqueia).
    pub dropped_frames: u64,
    /// Frames de silêncio de alinhamento (taxa do disco, somados entre trilhas): trilha que
    /// começou depois, parou no meio ou parou até o fim. Entram no disco e, durante a gravação,
    /// também na análise.
    pub padded_frames: u64,
    /// Silêncio que a própria trilha inseriu (ms, somado entre trilhas): o começo atrasado em
    /// relação a `T0` (só a partir de 100 ms; abaixo disso é a diferença normal entre os
    /// começos das trilhas, que entra no arquivo sem ser contada) e as lacunas de host onde o
    /// stream parou e voltou, descontado o que o alinhador já tinha posto.
    pub gap_filled_ms: u64,
    /// Canal de cada aviso de silêncio absoluto, em ordem: o da janela inicial e os do meio da
    /// sessão (T42), um por sequência de zeros. O mesmo canal pode aparecer mais de uma vez.
    pub silence_alerts: Vec<AudioChannelSource>,
    /// `Some(motivo)` quando o sink entrou em pânico: em `on_audio` (a análise foi desligada no
    /// meio da sessão) **ou só no `Drop` final**, depois do fim da gravação (aí a análise rodou
    /// a sessão inteira, mas o flush final do sink pode ter se perdido). Também quando o thread
    /// de análise não terminou dentro de [`IngestConfig::analysis_drain_timeout`].
    pub analysis_disabled: Option<String>,
    /// Espera extra da análise: regra "disco primeiro" mais a fila do thread de análise.
    pub analysis_delay: AnalysisDelay,
    /// Análise descartada, em ms de áudio somados entre trilhas: fila cheia durante a sessão
    /// (sink lento) ou prazo do fim estourado. Só a análise; o arquivo em disco fica completo.
    pub analysis_dropped_ms: u64,
    /// Pico de amostras `f32` (4 bytes cada; somadas entre trilhas) paradas dentro da ingestão,
    /// entre a entrada e o gravador/canal da análise: saída dos reamostradores, fila do
    /// alinhador, bloco intercalado do disco e análise esperando o disco. Mede o teto de
    /// memória do laço, por exemplo numa lacuna longa (T38): o silêncio entra e sai em pedaços
    /// de ~1 s, então o pico não cresce com a duração da lacuna. Não conta a fila do thread de
    /// análise (essa tem teto próprio, `analysis_queue_ms`).
    pub pending_peak_samples: u64,
}

/// Maior [`pending_samples`] visto durante a sessão.
#[derive(Debug, Default)]
struct PendingGauge {
    peak: u64,
}

impl PendingGauge {
    fn sample(&mut self, tracks: &[Track], disk: &DiskPath) {
        self.peak = self.peak.max(pending_samples(tracks, disk));
    }
}

/// Amostras `f32` paradas na ingestão agora (ver [`IngestReport::pending_peak_samples`]).
fn pending_samples(tracks: &[Track], disk: &DiskPath) -> u64 {
    let in_tracks: usize = tracks
        .iter()
        .map(|t| t.disk_out.len() + t.analysis_out.len() + t.analysis_pending.len())
        .sum();
    in_tracks as u64 + disk.queued.iter().sum::<u64>() + disk.staged.len() as u64
}

pub struct AudioIngestWorker {
    stop: Arc<AtomicBool>,
    /// Por que a ingestão parou sem fechar o `audio.wav` (disco cheio, pânico).
    failure: Arc<OnceLock<String>>,
    handle: JoinHandle<Result<IngestReport, AudioError>>,
}

impl AudioIngestWorker {
    /// Cria `audio.wav.part` imediatamente (antes de qualquer áudio) e inicia os threads de
    /// ingestão e de análise.
    pub fn spawn(
        config: IngestConfig,
        inputs: IngestInputs,
        sink: Box<dyn AnalysisSink>,
        bus: Option<EventBus>,
    ) -> Result<Self, AudioError> {
        let mut tracks: Vec<Track> = Vec::new();
        if let Some(c) = inputs.mic {
            tracks.push(Track::new(AudioChannelSource::LocalMic, c, &config));
        }
        if let Some(c) = inputs.system {
            tracks.push(Track::new(AudioChannelSource::SystemAudio, c, &config));
        }
        if tracks.is_empty() {
            return Err(AudioError::DeviceUnavailable(
                "nenhuma trilha de entrada configurada".into(),
            ));
        }
        Self::launch(config, tracks, sink, bus)
    }

    fn launch(
        config: IngestConfig,
        tracks: Vec<Track>,
        sink: Box<dyn AnalysisSink>,
        bus: Option<EventBus>,
    ) -> Result<Self, AudioError> {
        let stereo = tracks.len() == 2;
        let recorder = WavPartRecorder::create(
            &config.session_dir,
            config.disk_sample_rate_hz,
            if stereo { 2 } else { 1 },
            config.recorder_timing,
        )?;
        let analysis = Analysis::spawn(sink, &config, bus.clone())?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let failure = Arc::new(OnceLock::new());
        let thread_failure = Arc::clone(&failure);
        let handle = std::thread::Builder::new()
            .name("kage-audio-ingest".into())
            .spawn(move || {
                run(
                    config,
                    tracks,
                    recorder,
                    analysis,
                    bus,
                    &stop_flag,
                    &thread_failure,
                )
            })?;
        Ok(Self {
            stop,
            failure,
            handle,
        })
    }

    /// Por que a ingestão morreu, se morreu: nada mais é gravado, e o que já estava em disco fica
    /// no `audio.wav.part`. Não espera; consulte durante a gravação.
    pub fn failure(&self) -> Option<&str> {
        self.failure.get().map(String::as_str)
    }

    /// Sinaliza parada, drena o que restou nos anéis e finaliza `audio.wav`.
    /// Pare o backend de captura **antes**, para que os anéis já estejam completos.
    pub fn stop(self) -> Result<IngestReport, AudioError> {
        self.stop.store(true, Ordering::Release);
        self.handle.join().map_err(|_| {
            AudioError::PermissionOrSilence("thread de ingestão entrou em pânico".into())
        })?
    }
}

struct Track {
    channel: AudioChannelSource,
    consumer: PcmConsumer,
    watchdog: TccSilenceWatchdog,
    to_disk: StreamResampler,
    to_analysis: StreamResampler,
    disk_hz: u32,
    analysis_hz: u32,
    /// Frames de análise já entregues ao sink (base do `stream_ms`).
    analysis_delivered: u64,
    mono: Vec<f32>,
    disk_out: Vec<f32>,
    analysis_out: Vec<f32>,
    /// Análise pronta, esperando o disco alcançá-la.
    analysis_pending: Vec<f32>,
    /// `(primeiro frame, quando ficou pronto)` de cada trecho de `analysis_pending`, em ordem.
    pending_marks: VecDeque<(u64, Instant)>,
    /// Relógio do host (ns) esperado para o próximo pacote; detecta streams que pararam e voltaram.
    /// `None` até o 1º pacote (aí a referência é o `T0` da sessão).
    next_host_ns: Option<u64>,
    /// Silêncio (ns) que o alinhador pôs nesta trilha desde o último pacote real (ou desde `T0`,
    /// antes do 1º). Descontado da lacuna quando a trilha volta, para não inseri-lo duas vezes.
    aligned_since_ns: u64,
    /// Resto da conversão do silêncio do alinhador (taxa do disco → taxa de entrada da trilha),
    /// para que blocos pequenos não acumulem erro de arredondamento.
    aligned_carry: u64,
    /// Silêncio de alinhamento que a própria trilha inseriu (taxa do disco), para o relatório.
    aligned_frames: u64,
    gap_filled_ms: u64,
    /// Pacote já tirado do anel e ainda não processado: o 1º de cada trilha, lido antes de
    /// começar para escolher `T0`, ou o que [`Self::has_unread`] espiou.
    primed: Option<PcmPacket>,
    /// Silêncio da lacuna que ainda falta passar antes do áudio de `held` (taxa de entrada).
    gap_debt: usize,
    /// Pacote que espera o silêncio da lacuna (`gap_debt`) acabar de ser passado.
    held: Option<PcmPacket>,
}

/// Saltos no relógio do host acima disso viram silêncio (jitter normal de callback fica abaixo).
const GAP_FILL_THRESHOLD_NS: u64 = 100_000_000;
/// Saltos absurdos (relógio inválido, suspensão longa) não são preenchidos.
const GAP_FILL_MAX_NS: u64 = 30 * 60 * 1_000_000_000;
/// Folga do [`DualTrackAligner`] além de `max_track_lead_ms`. A trilha atrasada já recebe o
/// silêncio dela antes (com [`Track::insert_alignment_silence`]); a fila do disco só passa de
/// `max_track_lead_ms` pelo que o reamostrador da trilha ainda guarda (um bloco de saída mais
/// o atraso do filtro, 1,5 bloco: 35 ms a 44,1 kHz, 96 ms a 16 kHz, 192 ms a 8 kHz). O
/// alinhador fica só como rede de segurança.
const ALIGNER_SAFETY_MARGIN_MS: u64 = 250;

impl Track {
    fn new(channel: AudioChannelSource, consumer: PcmConsumer, cfg: &IngestConfig) -> Self {
        Self {
            channel,
            consumer,
            watchdog: TccSilenceWatchdog::new(cfg.silence_watchdog_ms),
            to_disk: StreamResampler::new_delay_compensated(
                cfg.disk_sample_rate_hz,
                cfg.disk_sample_rate_hz,
            ),
            to_analysis: StreamResampler::new_delay_compensated(
                cfg.disk_sample_rate_hz,
                cfg.analysis_sample_rate_hz,
            ),
            disk_hz: cfg.disk_sample_rate_hz,
            analysis_hz: cfg.analysis_sample_rate_hz,
            analysis_delivered: 0,
            mono: Vec::with_capacity(4096),
            disk_out: Vec::with_capacity(8192),
            analysis_out: Vec::with_capacity(4096),
            analysis_pending: Vec::with_capacity(16_384),
            pending_marks: VecDeque::new(),
            next_host_ns: None,
            aligned_since_ns: 0,
            aligned_carry: 0,
            aligned_frames: 0,
            gap_filled_ms: 0,
            primed: None,
            gap_debt: 0,
            held: None,
        }
    }

    /// Próximo pacote: o lido para escolher `T0`, se houver, e depois o anel.
    fn next_packet(&mut self) -> Option<PcmPacket> {
        self.primed.take().or_else(|| self.consumer.pop())
    }

    /// A trilha tem pacote por processar (no anel ou já espiado)? Espiar tira o pacote do anel
    /// e o guarda em `primed`; [`Self::next_packet`] o devolve primeiro.
    fn has_unread(&mut self) -> bool {
        if self.primed.is_none() {
            self.primed = self.consumer.pop();
        }
        self.primed.is_some()
    }

    /// Mantém a trilha fiel ao relógio do host, contado de `t0` (o início da sessão): os
    /// timestamps da transcrição e o arquivo dependem disso. Devolve **quantos frames de
    /// silêncio** (na taxa do pacote) a trilha deve receber antes do áudio dele; quem chama os
    /// passa em pedaços de ~1 s, escrevendo no disco entre eles ([`Self::push_silence`]).
    /// - **1º pacote:** completa com silêncio o que falta de `t0` até ele (trilha que começou
    ///   depois da outra).
    /// - **Stream parado que voltou** (callbacks pararam): insere a lacuna de host.
    ///
    /// Nos dois casos desconta o silêncio de alinhamento que esta trilha já recebeu nesse
    /// intervalo. Quando ele passou da lacuna (a trilha só atrasou a entrega, sem parar), o
    /// excesso fica: tirar áudio real para compensar seria perda.
    ///
    /// **1º pacote mais antigo que `t0`:** o `T0` já foi fixado por outra trilha numa volta
    /// anterior e este pacote chegou atrasado, com `host_time_ns` < `t0`. A lacuna é zero, e a
    /// trilha começa em `T0` (ou depois do silêncio de alinhamento que já recebeu), deslocada
    /// para depois em `t0 − host_time_ns`, sem descartar áudio. O laço lê o 1º pacote de cada
    /// trilha antes de fixar `T0`, então isso só acontece quando a entrega atrasa mais que uma
    /// volta (alguns ms).
    fn plan_gap_before(&mut self, pkt: &PcmPacket, t0: u64) -> usize {
        let rate = u64::from(pkt.sample_rate_hz.max(1));
        let first = self.next_host_ns.is_none();
        let expected = self.next_host_ns.unwrap_or(t0);
        let gap_ns = pkt.host_time_ns.saturating_sub(expected);
        let mut gap_frames = 0;
        if first || gap_ns >= GAP_FILL_THRESHOLD_NS {
            let fill_ns = gap_ns.saturating_sub(self.aligned_since_ns);
            // Saltos absurdos (relógio inválido, suspensão longa) não são preenchidos.
            if fill_ns <= GAP_FILL_MAX_NS {
                gap_frames = (fill_ns * rate / 1_000_000_000) as usize;
                // Uma diferença pequena entre os começos das trilhas é normal (não é lacuna):
                // entra no arquivo, mas não no relatório.
                if gap_frames > 0 && (!first || fill_ns >= GAP_FILL_THRESHOLD_NS) {
                    self.gap_filled_ms += fill_ns / 1_000_000;
                }
            }
        }
        self.aligned_since_ns = 0;
        let duration_ns = pkt.frames() as u64 * 1_000_000_000 / rate;
        self.next_host_ns = Some(pkt.host_time_ns.saturating_add(duration_ns));
        gap_frames
    }

    /// Tamanho máximo de um pedaço de silêncio: 1 s na taxa de entrada atual. Uma lacuna de
    /// dezenas de minutos nunca vira um buffer do tamanho dela: o laço escreve no disco entre
    /// os pedaços.
    fn silence_chunk_frames(&self) -> usize {
        (self.to_disk.from_hz() as usize).max(1)
    }

    /// Passa `frames` de silêncio (na taxa de entrada atual) pelos dois reamostradores. Quem
    /// chama limita `frames` a [`Self::silence_chunk_frames`] e entrega a saída ao disco antes
    /// do pedaço seguinte; o laço interno é só uma guarda para chamadas maiores.
    fn push_silence(&mut self, frames: usize) {
        let chunk = self.silence_chunk_frames();
        let mut left = frames;
        while left > 0 {
            let n = left.min(chunk);
            // Com o filtro quieto, o silêncio não passa pela FFT (`process_silence`).
            self.to_disk.process_silence(n, &mut self.disk_out);
            self.to_analysis.process_silence(n, &mut self.analysis_out);
            left -= n;
        }
    }

    /// Frames de `disk_frames` (taxa do disco) na taxa de entrada atual, com o resto guardado
    /// para que blocos pequenos não acumulem erro de arredondamento.
    fn disk_to_input_frames(&mut self, disk_frames: u64) -> u64 {
        let disk_hz = u64::from(self.disk_hz.max(1));
        let input_hz = u64::from(self.to_disk.from_hz().max(1));
        let scaled = disk_frames * input_hz + self.aligned_carry;
        self.aligned_carry = scaled % disk_hz;
        scaled / disk_hz
    }

    /// Frames que o reamostrador do disco ainda guarda, na taxa do disco: a entrada esperando
    /// um bloco mais o atraso do filtro (compensado). Já fazem parte da linha do tempo da
    /// trilha, mas ainda não saíram para o caminho do disco.
    fn disk_backlog_frames(&self) -> u64 {
        self.to_disk.owed_frames()
    }

    /// A trilha está `disk_frames` (taxa do disco) atrás da outra além de `max_track_lead_ms`
    /// (parada ou ainda não começou): ela mesma insere o silêncio, pelos **dois** reamostradores.
    /// Assim o silêncio sai depois dos frames reais que o reamostrador do disco ainda guardava,
    /// no disco e na análise na mesma ordem, e a análise nunca recebe áudio real que o arquivo
    /// só teria depois da parada. Fica anotado para não ser inserido de novo na volta.
    fn insert_alignment_silence(&mut self, disk_frames: u64) {
        let input_hz = u64::from(self.to_disk.from_hz().max(1));
        let frames = self.disk_to_input_frames(disk_frames);
        self.push_silence(frames as usize);
        self.aligned_since_ns += frames * 1_000_000_000 / input_hz;
        self.aligned_frames += disk_frames;
    }

    /// **Rede de segurança:** o próprio alinhador estéreo pôs `disk_frames` de silêncio no fim da
    /// fila desta trilha. Não acontece em operação normal: [`Self::insert_alignment_silence`]
    /// mantém a trilha dentro de `max_track_lead_ms`, e o alinhador só age com uma folga a mais
    /// ([`ALIGNER_SAFETY_MARGIN_MS`]) e no fim. Se acontecer, o mesmo silêncio entra na análise
    /// (para o `stream_ms` seguir o arquivo) e fica anotado para não ser inserido de novo.
    fn absorb_alignment_padding(&mut self, disk_frames: u64) {
        if disk_frames == 0 {
            return;
        }
        let input_hz = u64::from(self.to_disk.from_hz().max(1));
        let frames = self.disk_to_input_frames(disk_frames);
        self.to_analysis
            .process_silence(frames as usize, &mut self.analysis_out);
        self.aligned_since_ns += frames * 1_000_000_000 / input_hz;
    }

    /// Primeira metade de um pacote: watchdog, troca de taxa e a lacuna de host. `t0` =
    /// `host_time_ns` do início da sessão. Devolve o alerta do watchdog, que só vê o áudio
    /// recebido (nunca o silêncio inserido por nós), e os frames de silêncio que a lacuna pede
    /// **antes** do áudio do pacote (ver [`Self::plan_gap_before`]). O áudio do pacote só entra depois, em [`Self::push_audio`].
    fn begin_packet(&mut self, pkt: &PcmPacket, t0: u64) -> (Option<SilenceAlert>, usize) {
        let alert = self
            .watchdog
            .feed(pkt.samples(), pkt.sample_rate_hz, pkt.channels);
        if pkt.sample_rate_hz != self.to_disk.from_hz() {
            // Troca de dispositivo/taxa: esvazia os reamostradores antigos e recria com a taxa nova.
            self.to_disk.flush(&mut self.disk_out);
            self.to_analysis.flush(&mut self.analysis_out);
            self.to_disk = StreamResampler::new_delay_compensated(pkt.sample_rate_hz, self.disk_hz);
            self.to_analysis =
                StreamResampler::new_delay_compensated(pkt.sample_rate_hz, self.analysis_hz);
            self.aligned_carry = 0;
        }
        let gap_frames = self.plan_gap_before(pkt, t0);
        (alert, gap_frames)
    }

    /// Segunda metade de um pacote: o áudio dele, depois do silêncio da lacuna; deixa a saída
    /// em `disk_out` / `analysis_out`.
    fn push_audio(&mut self, pkt: &PcmPacket) {
        self.mono.clear();
        downmix_to_mono(pkt.samples(), pkt.channels, &mut self.mono);
        self.to_disk.process(&self.mono, &mut self.disk_out);
        self.to_analysis.process(&self.mono, &mut self.analysis_out);
    }

    fn flush(&mut self) {
        self.to_disk.flush(&mut self.disk_out);
        self.to_analysis.flush(&mut self.analysis_out);
    }

    /// Move `analysis_out` para a fila de espera (ou descarta, com a análise desligada).
    fn stage_analysis(&mut self, enabled: bool, now: Instant) {
        if !enabled {
            self.discard_analysis();
            return;
        }
        if self.analysis_out.is_empty() {
            return;
        }
        self.pending_marks
            .push_back((self.analysis_produced(), now));
        self.analysis_pending.extend_from_slice(&self.analysis_out);
        self.analysis_out.clear();
    }

    fn discard_analysis(&mut self) {
        self.analysis_out.clear();
        self.analysis_pending.clear();
        self.pending_marks.clear();
    }

    /// Frames de análise produzidos até agora (entregues + na fila).
    fn analysis_produced(&self) -> u64 {
        self.analysis_delivered + self.analysis_pending.len() as u64
    }

    /// Até que frame de análise o disco já cobre, dado quantos frames reais desta trilha o
    /// gravador recebeu (as duas posições no tempo da própria trilha).
    ///
    /// Desconta o atraso do filtro da análise: o frame `k` dela depende de entrada até
    /// `k + atraso` (fase linear), então o bloco só sai quando o disco já cobre também esse
    /// trecho à frente (10–15 ms a 48 e 44,1 kHz; zero no passthrough). Assim, um bloco nunca
    /// carrega informação de áudio que o gravador ainda não recebeu.
    fn analysis_covered_by_disk(&self, disk_frames: u64) -> u64 {
        (disk_frames * u64::from(self.analysis_hz) / u64::from(self.disk_hz.max(1)))
            .saturating_sub(self.to_analysis.output_delay_frames() as u64)
    }

    /// Retira da fila os frames até `target` (já entregues ao sink) e contabiliza a espera.
    fn consume_pending(&mut self, target: u64, now: Instant, delay: &mut DelayStats) {
        let produced = self.analysis_produced();
        let mut pos = self.analysis_delivered;
        while pos < target {
            let Some(&(_, ready_at)) = self.pending_marks.front() else {
                break;
            };
            let end = self.pending_marks.get(1).map_or(produced, |m| m.0);
            let stop = end.min(target);
            delay.record(stop - pos, now.saturating_duration_since(ready_at));
            if stop == end {
                self.pending_marks.pop_front();
            } else if let Some(front) = self.pending_marks.front_mut() {
                front.0 = stop;
            }
            pos = stop;
        }
        let n = (target - self.analysis_delivered) as usize;
        self.analysis_pending.drain(..n);
        self.analysis_delivered = target;
    }
}

/// Caminho do disco. No estéreo, espelha as filas do [`DualTrackAligner`] para saber até que
/// ponto da linha do tempo de cada trilha o gravador já recebeu.
///
/// Os contadores são da **linha do tempo da trilha**: os frames que ela mesma empurrou (áudio
/// real e o silêncio de começo atrasado/lacuna, que também vai para a análise dela) mais o
/// silêncio que o alinhador pôs nela (que a ingestão repassa à análise com
/// [`Track::absorb_alignment_padding`]). Assim, `written` corresponde, frame a frame, ao que a
/// análise da trilha pode receber.
struct DiskPath {
    stereo: bool,
    aligner: DualTrackAligner,
    /// Frames intercalados prontos para o `write_interleaved`.
    staged: Vec<f32>,
    /// Por trilha: frames da linha do tempo que entraram no caminho do disco.
    pushed: [u64; 2],
    /// Por trilha: frames ainda na fila do alinhador.
    queued: [u64; 2],
    /// Por trilha: frames da linha do tempo já entregues ao gravador.
    written: [u64; 2],
    /// Por trilha: silêncio do alinhador ainda não repassado à análise.
    fresh_padding: [u64; 2],
}

impl DiskPath {
    fn new(stereo: bool, max_lead_frames: usize) -> Self {
        Self {
            stereo,
            aligner: DualTrackAligner::new(max_lead_frames),
            staged: Vec::with_capacity(16_384),
            pushed: [0; 2],
            queued: [0; 2],
            written: [0; 2],
            fresh_padding: [0; 2],
        }
    }

    /// Recebe a saída de disco da trilha `idx` (0 = mic, 1 = sistema no estéreo) e a esvazia:
    /// áudio real e o silêncio que a própria trilha inseriu.
    fn push(&mut self, idx: usize, disk_out: &mut Vec<f32>) {
        if disk_out.is_empty() {
            return;
        }
        let n = disk_out.len() as u64;
        self.pushed[idx] += n;
        if !self.stereo {
            self.staged.extend_from_slice(disk_out);
        } else {
            self.queued[idx] += n;
            if idx == 0 {
                self.aligner.push_mic(disk_out);
            } else {
                self.aligner.push_system(disk_out);
            }
        }
        disk_out.clear();
    }

    /// No estéreo, tira do alinhador os frames prontos (`finish`: completa a trilha menor).
    fn drain(&mut self, finish: bool) {
        if !self.stereo {
            return;
        }
        let padded_before = self.aligner.padded_frames_per_track();
        let staged_before = self.staged.len();
        self.aligner.drain_into(&mut self.staged, finish);
        let padded_after = self.aligner.padded_frames_per_track();
        for idx in 0..2 {
            // O silêncio entra no fim da fila da trilha: passa a fazer parte da linha do tempo dela.
            let pad = padded_after[idx] - padded_before[idx];
            self.pushed[idx] += pad;
            self.queued[idx] += pad;
            self.fresh_padding[idx] += pad;
        }
        let drained = ((self.staged.len() - staged_before) / 2) as u64;
        for q in &mut self.queued {
            *q = q.saturating_sub(drained);
        }
    }

    /// Silêncio que o alinhador pôs na trilha `idx` desde a última chamada (na taxa do disco).
    fn take_alignment_padding(&mut self, idx: usize) -> u64 {
        std::mem::take(&mut self.fresh_padding[idx])
    }

    /// Entrega ao gravador o que está pronto. Só depois disto a análise pode avançar.
    ///
    /// Chamado em toda volta, mesmo sem frames: o `write_interleaved` vazio não grava amostras,
    /// mas roda os prazos de flush (1 s) e fsync (5 s) do gravador com as trilhas paradas.
    fn write(&mut self, recorder: &mut WavPartRecorder) -> Result<(), AudioError> {
        recorder.write_interleaved(&self.staged)?;
        self.staged.clear();
        // A fila de cada trilha sai em ordem (o silêncio do alinhador entra no fim dela); então
        // `pushed − queued` é exatamente o que já foi ao gravador (e nunca otimista).
        for idx in 0..2 {
            self.written[idx] = self.pushed[idx].saturating_sub(self.queued[idx]);
        }
        Ok(())
    }

    /// Frames da linha do tempo da trilha `idx` (reais e silêncio) já entregues ao gravador.
    /// Frames da linha do tempo da trilha `idx` que já entraram no caminho do disco.
    fn pushed(&self, idx: usize) -> u64 {
        self.pushed[idx]
    }

    fn written(&self, idx: usize) -> u64 {
        self.written[idx]
    }

    fn padded_frames(&self) -> u64 {
        self.aligner.padded_frames()
    }
}

#[derive(Default)]
struct DelayStats {
    frames: u64,
    weighted_us: u128,
    max_us: u64,
}

impl DelayStats {
    fn record(&mut self, frames: u64, hold: Duration) {
        let us = duration_us(hold);
        self.frames += frames;
        self.weighted_us += u128::from(frames) * u128::from(us);
        self.max_us = self.max_us.max(us);
    }

    /// Soma um bloco que chegou ao sink: a espera pelo disco (já medida por frame no laço de
    /// ingestão) mais o tempo que o bloco inteiro passou na fila.
    fn record_block(&mut self, block: &AnalysisBlock, queued: Duration) {
        let frames = block.samples.len() as u64;
        let queued_us = duration_us(queued);
        self.frames += frames;
        self.weighted_us += block.held.weighted_us + u128::from(frames) * u128::from(queued_us);
        self.max_us = self.max_us.max(block.held.max_us.saturating_add(queued_us));
    }

    fn summary(&self) -> AnalysisDelay {
        AnalysisDelay {
            delivered_frames: self.frames,
            max_hold_us: self.max_us,
            mean_hold_us: self
                .weighted_us
                .checked_div(u128::from(self.frames))
                .map_or(0, |m| u64::try_from(m).unwrap_or(u64::MAX)),
        }
    }
}

fn duration_us(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// Teto de mensagens no canal da análise. A fila é limitada de fato pelo tempo de áudio
/// ([`IngestConfig::analysis_queue_ms`]); este teto só segura blocos minúsculos (em tempo real,
/// ~400 blocos/s com as duas trilhas, então 5 s cabem com folga).
const ANALYSIS_QUEUE_MAX_BLOCKS: usize = 4_096;

/// Um bloco de análise a caminho do sink (já entregue ao gravador).
struct AnalysisBlock {
    channel: AudioChannelSource,
    samples: Vec<f32>,
    stream_ms: u64,
    /// Espera pelo disco de cada frame do bloco, até o envio.
    held: DelayStats,
    sent_at: Instant,
}

/// Estado da análise visto pelos dois threads. O laço de ingestão só toca os atômicos durante a
/// gravação; o `Mutex` é do thread de análise (uma trava curta por bloco) e do fechamento.
struct AnalysisShared {
    /// Por trilha ([`queue_slot`]): frames enviados e ainda não tirados da fila pelo thread de
    /// análise. Cada trilha tem o seu orçamento: o silêncio de alinhamento de uma trilha parada
    /// nunca ocupa a vaga da outra.
    queued_frames: [AtomicU64; 2],
    /// O sink entrou em pânico: o laço para de enviar.
    dead: AtomicBool,
    state: Mutex<AnalysisState>,
    session_id: SessionId,
    bus: Option<EventBus>,
}

#[derive(Default)]
struct AnalysisState {
    disabled: Option<String>,
    delay: DelayStats,
    /// Frames que o thread de análise descartou (prazo do fim estourado).
    dropped_frames: u64,
    /// Fim do prazo para esvaziar a fila (definido no fim da gravação).
    drain_deadline: Option<Instant>,
}

/// Índice da fila da análise de uma trilha: 0 = mic, 1 = sistema.
fn queue_slot(channel: AudioChannelSource) -> usize {
    usize::from(channel == AudioChannelSource::SystemAudio)
}

impl AnalysisShared {
    fn state(&self) -> MutexGuard<'_, AnalysisState> {
        // O sink nunca roda com a trava pega, então ela não fica envenenada; se ficar, o estado
        // (contadores) continua utilizável.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Desliga a análise e avisa uma vez. Um segundo motivo só completa o primeiro.
    fn disable(&self, reason: String) {
        let publish = {
            let mut state = self.state();
            match state.disabled.as_mut() {
                Some(first) => {
                    first.push_str("; ");
                    first.push_str(&reason);
                    false
                }
                None => {
                    state.disabled = Some(reason.clone());
                    true
                }
            }
        };
        if publish {
            if let Some(bus) = &self.bus {
                bus.publish(CoreEvent::AudioAnalysisDisabled {
                    session_id: self.session_id,
                    reason,
                });
            }
        }
    }
}

/// Lado da ingestão do thread de análise: envia sem esperar e descarta quando a fila enche.
struct Analysis {
    /// `None` depois do fechamento ou quando o thread de análise já saiu.
    tx: Option<SyncSender<AnalysisBlock>>,
    shared: Arc<AnalysisShared>,
    handle: Option<JoinHandle<()>>,
    /// Nunca recebe nada: fica desconectado quando o thread de análise termina.
    done: Receiver<()>,
    /// Teto da fila em frames de análise, **por trilha**.
    budget_frames: u64,
    /// Frames que a ingestão descartou (fila cheia).
    dropped_frames: u64,
    analysis_hz: u32,
    drain_timeout: Duration,
}

/// Resumo da análise para o [`IngestReport`].
struct AnalysisSummary {
    disabled: Option<String>,
    delay: AnalysisDelay,
    dropped_ms: u64,
}

impl Analysis {
    fn spawn(
        sink: Box<dyn AnalysisSink>,
        config: &IngestConfig,
        bus: Option<EventBus>,
    ) -> Result<Self, AudioError> {
        let shared = Arc::new(AnalysisShared {
            queued_frames: [AtomicU64::new(0), AtomicU64::new(0)],
            dead: AtomicBool::new(false),
            state: Mutex::new(AnalysisState::default()),
            session_id: config.session_id,
            bus,
        });
        let (tx, rx) = mpsc::sync_channel(ANALYSIS_QUEUE_MAX_BLOCKS);
        let (done_tx, done) = mpsc::channel::<()>();
        let thread_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("kage-audio-analysis".into())
            .spawn(move || analysis_thread(sink, rx, &thread_shared, done_tx))?;
        let per_track = config.analysis_queue_ms * u64::from(config.analysis_sample_rate_hz) / 1000;
        Ok(Self {
            tx: Some(tx),
            shared,
            handle: Some(handle),
            done,
            budget_frames: per_track,
            dropped_frames: 0,
            analysis_hz: config.analysis_sample_rate_hz,
            drain_timeout: config.analysis_drain_timeout,
        })
    }

    fn enabled(&self) -> bool {
        self.tx.is_some() && !self.shared.dead.load(Ordering::Acquire)
    }

    /// Envia a análise de `track` até onde o disco cobre (`disk_frames` = frames reais da trilha
    /// já no gravador), ou tudo (`None`, quando o disco já terminou).
    ///
    /// Com `wait_until = None` (durante a gravação) o envio nunca espera: fila cheia descarta o
    /// bloco. Com um prazo (fim da sessão, gravação já fechada) espera vaga até ele.
    fn deliver(
        &mut self,
        track: &mut Track,
        disk_frames: Option<u64>,
        wait_until: Option<Instant>,
    ) {
        if !self.enabled() {
            track.discard_analysis();
            return;
        }
        let produced = track.analysis_produced();
        let target = disk_frames.map_or(produced, |d| {
            produced.min(track.analysis_covered_by_disk(d))
        });
        if target <= track.analysis_delivered {
            return;
        }
        let n = (target - track.analysis_delivered) as usize;
        let stream_ms = track.analysis_delivered * 1000 / u64::from(track.analysis_hz.max(1));
        let now = Instant::now();
        let samples = track.analysis_pending[..n].to_vec();
        let mut held = DelayStats::default();
        track.consume_pending(target, now, &mut held);
        self.send(
            AnalysisBlock {
                channel: track.channel,
                samples,
                stream_ms,
                held,
                sent_at: now,
            },
            wait_until,
        );
    }

    fn send(&mut self, mut block: AnalysisBlock, wait_until: Option<Instant>) {
        let n = block.samples.len() as u64;
        let queued_frames = &self.shared.queued_frames[queue_slot(block.channel)];
        loop {
            let Some(tx) = self.tx.as_ref() else {
                return;
            };
            let queued = queued_frames.load(Ordering::Acquire);
            // Teto da própria trilha. Um bloco maior que o teto inteiro ainda passa com a fila
            // da trilha vazia.
            if queued == 0 || queued + n <= self.budget_frames {
                // Conta antes de enviar: o thread de análise desconta ao receber.
                queued_frames.fetch_add(n, Ordering::AcqRel);
                match tx.try_send(block) {
                    Ok(()) => return,
                    Err(TrySendError::Full(b)) => {
                        queued_frames.fetch_sub(n, Ordering::AcqRel);
                        block = b;
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        // O thread de análise saiu (pânico): análise desligada.
                        queued_frames.fetch_sub(n, Ordering::AcqRel);
                        self.tx = None;
                        return;
                    }
                }
            }
            match wait_until {
                Some(deadline) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                _ => {
                    self.dropped_frames += n;
                    return;
                }
            }
        }
    }

    /// Começa o prazo do fim da sessão (gravação já finalizada) e o devolve.
    fn start_drain(&self) -> Instant {
        let deadline = Instant::now() + self.drain_timeout;
        self.shared.state().drain_deadline = Some(deadline);
        deadline
    }

    /// Fecha o canal e espera o thread de análise até `deadline`. Se ele não terminar, fica
    /// abandonado (continua sozinho até sair do sink); o que estava na fila conta como descartado.
    fn close(mut self, deadline: Instant) -> AnalysisSummary {
        drop(self.tx.take());
        let wait = deadline.saturating_duration_since(Instant::now());
        let finished = !matches!(self.done.recv_timeout(wait), Err(RecvTimeoutError::Timeout));
        let mut stranded = 0;
        if finished {
            if let Some(handle) = self.handle.take() {
                if handle.join().is_err() {
                    self.shared
                        .disable("o thread de análise caiu fora do catch_unwind".into());
                }
            }
        } else {
            stranded = self
                .shared
                .queued_frames
                .iter()
                .map(|q| q.load(Ordering::Acquire))
                .sum();
            self.shared.disable(format!(
                "a análise não terminou em {} ms depois do fim da gravação (sink lento ou \
                 travado); o thread de análise foi abandonado",
                self.drain_timeout.as_millis()
            ));
        }
        let state = self.shared.state();
        let dropped = self.dropped_frames + state.dropped_frames + stranded;
        AnalysisSummary {
            disabled: state.disabled.clone(),
            delay: state.delay.summary(),
            dropped_ms: dropped * 1000 / u64::from(self.analysis_hz.max(1)),
        }
    }
}

/// O thread de análise: entrega a fila ao sink, sob `catch_unwind`, e descarta o sink no fim.
/// O `Drop` do sink roda sempre aqui, nunca no thread de gravação.
fn analysis_thread(
    sink: Box<dyn AnalysisSink>,
    rx: Receiver<AnalysisBlock>,
    shared: &AnalysisShared,
    done: mpsc::Sender<()>,
) {
    // Descartado ao sair (inclusive por unwind): o `close()` vê o canal desconectado.
    let _done = done;
    let mut sink = sink;
    let mut rx = Some(rx);
    while let Some(block) = rx.as_ref().and_then(|r| r.recv().ok()) {
        let n = block.samples.len() as u64;
        let now = Instant::now();
        {
            let mut state = shared.state();
            shared.queued_frames[queue_slot(block.channel)].fetch_sub(n, Ordering::AcqRel);
            if state.drain_deadline.is_some_and(|d| now >= d) {
                state.dropped_frames += n;
                continue;
            }
            state
                .delay
                .record_block(&block, now.saturating_duration_since(block.sent_at));
        }
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            sink.on_audio(block.channel, &block.samples, block.stream_ms);
        }));
        if let Err(payload) = outcome {
            shared.dead.store(true, Ordering::Release);
            shared.disable(format!(
                "pânico no AnalysisSink::on_audio ({:?}): {}",
                block.channel,
                panic_message(payload.as_ref())
            ));
            // Solta a fila primeiro: a ingestão para de enviar e a memória volta já.
            drop(rx.take());
            break;
        }
    }
    drop(rx);
    if let Some(drop_panic) = guarded_drop(Some(sink)) {
        shared.disable(format!("pânico no Drop do AnalysisSink: {drop_panic}"));
    }
}

/// Descarta o sink sob `catch_unwind`; devolve a mensagem do pânico, se houve.
fn guarded_drop(sink: Option<Box<dyn AnalysisSink>>) -> Option<String> {
    let sink = sink?;
    catch_unwind(AssertUnwindSafe(move || drop(sink)))
        .err()
        .map(|payload| panic_message(payload.as_ref()))
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "pânico sem mensagem".into()
    }
}

/// Tudo que o laço de ingestão move entre a entrada e o gravador/análise de uma sessão.
struct Pipeline<'a> {
    tracks: Vec<Track>,
    disk: DiskPath,
    recorder: WavPartRecorder,
    analysis: &'a mut Analysis,
    gauge: PendingGauge,
    /// `max_track_lead_ms` em frames do disco.
    lead_frames: u64,
}

impl Pipeline<'_> {
    /// Move o que a trilha `idx` produziu para o caminho do disco e para a fila de espera da
    /// análise.
    fn stage(&mut self, idx: usize) {
        let enabled = self.analysis.enabled();
        let track = &mut self.tracks[idx];
        self.disk.push(idx, &mut track.disk_out);
        track.stage_analysis(enabled, Instant::now());
    }

    /// Linha do tempo da trilha `idx` (taxa do disco): o que já entrou no caminho do disco mais
    /// o que o reamostrador dela ainda guarda.
    fn timeline(&self, idx: usize) -> u64 {
        self.disk.pushed(idx) + self.tracks[idx].disk_backlog_frames()
    }

    /// Passa **um pedaço** (≤ ~1 s) do silêncio da lacuna que a trilha `idx` deve antes do
    /// pacote que espera em `held` e, quando a dívida acaba, o áudio desse pacote. Devolve se
    /// passou algo.
    ///
    /// A lacuna é passada em pedaços, com o disco escrito entre eles (`commit`), para nunca
    /// ficar inteira na memória (uma suspensão de 30 min seriam ~350 MiB só no disco, fora a
    /// análise). Os pedaços se intercalam com as outras trilhas: enquanto outra trilha ainda
    /// tem o que processar (pacote no anel ou lacuna própria), esta não passa à frente dela
    /// mais que `max_track_lead_ms`. Sem isso o alinhador forçaria silêncio na trilha de trás,
    /// e o áudio real dela, que ainda está no anel, sairia deslocado para sempre. `force` ignora
    /// a espera (só quando nenhuma trilha andou, para nunca travar).
    fn pay_gap_chunk(&mut self, idx: usize, force: bool) -> bool {
        let mut n = self.tracks[idx]
            .gap_debt
            .min(self.tracks[idx].silence_chunk_frames());
        if self.disk.stereo && !force {
            let mut slowest: Option<u64> = None;
            for other in (0..self.tracks.len()).filter(|&j| j != idx) {
                if self.tracks[other].gap_debt > 0 || self.tracks[other].has_unread() {
                    let t = self.timeline(other);
                    slowest = Some(slowest.map_or(t, |s| s.min(t)));
                }
            }
            if let Some(slowest) = slowest {
                let room_disk = (slowest + self.lead_frames).saturating_sub(self.timeline(idx));
                let input_hz = u64::from(self.tracks[idx].to_disk.from_hz().max(1));
                let room_in = room_disk * input_hz / u64::from(self.tracks[idx].disk_hz.max(1));
                n = n.min(room_in as usize);
            }
        }
        if n == 0 {
            return false;
        }
        self.tracks[idx].push_silence(n);
        self.tracks[idx].gap_debt -= n;
        self.stage(idx);
        if self.tracks[idx].gap_debt == 0 {
            if let Some(pkt) = self.tracks[idx].held.take() {
                self.tracks[idx].push_audio(&pkt);
                self.stage(idx);
            }
        }
        true
    }

    /// Silêncio de alinhamento, em pedaços de ~1 s: a trilha parada (ou que ainda não começou)
    /// mais de `max_track_lead_ms` atrás da outra recebe o silêncio ela mesma, nos dois
    /// reamostradores, antes do alinhador. Devolve `true` quando ainda sobrou silêncio por
    /// inserir (o pedaço foi cortado em 1 s).
    ///
    /// Só vale para uma trilha **sem nada por processar**: sem lacuna própria em andamento
    /// (ela se preenche sozinha) e sem pacote no anel. Com pacote no anel, o que parece atraso
    /// é só áudio que a ingestão ainda não leu, e o silêncio o deslocaria.
    fn align_tracks(&mut self) -> bool {
        if !self.disk.stereo {
            return false;
        }
        // No estéreo há sempre as duas trilhas: `[mic, sistema]`.
        let timeline = [0, 1].map(|idx| self.timeline(idx));
        let head = timeline[0].max(timeline[1]);
        let mut more = false;
        for idx in 0..2 {
            let behind = head
                .saturating_sub(self.lead_frames)
                .saturating_sub(timeline[idx]);
            if behind == 0 || self.tracks[idx].gap_debt > 0 || self.tracks[idx].has_unread() {
                continue;
            }
            let piece = behind.min(u64::from(self.tracks[idx].disk_hz.max(1)));
            more |= behind > piece;
            self.tracks[idx].insert_alignment_silence(piece);
            self.stage(idx);
        }
        more
    }

    /// Entrega ao gravador o que está pronto e só então libera a análise (disco primeiro).
    fn commit(&mut self) -> Result<(), AudioError> {
        loop {
            let more = self.align_tracks();
            // 1. Disco primeiro.
            self.disk.drain(false);
            // Rede de segurança: silêncio que o próprio alinhador pôs (não acontece em operação
            // normal) entra também na análise, para que o `stream_ms` siga a linha do tempo do
            // arquivo.
            for idx in 0..self.tracks.len() {
                let padding = self.disk.take_alignment_padding(idx);
                if padding > 0 {
                    self.tracks[idx].absorb_alignment_padding(padding);
                    let enabled = self.analysis.enabled();
                    self.tracks[idx].stage_analysis(enabled, Instant::now());
                }
            }
            self.gauge.sample(&self.tracks, &self.disk);
            self.disk.write(&mut self.recorder)?;
            // 2. Análise só até onde o disco já cobre; o envio nunca espera o sink.
            for idx in 0..self.tracks.len() {
                let written = self.disk.written(idx);
                self.analysis
                    .deliver(&mut self.tracks[idx], Some(written), None);
            }
            if !more {
                return Ok(());
            }
        }
    }
}

/// O que sobra quando o `audio.wav` está fechado.
struct Recorded {
    recording: RecordingSummary,
    tracks: Vec<Track>,
    disk: DiskPath,
    alerts: Vec<AudioChannelSource>,
    pending_peak_samples: u64,
}

fn run(
    config: IngestConfig,
    tracks: Vec<Track>,
    recorder: WavPartRecorder,
    mut analysis: Analysis,
    bus: Option<EventBus>,
    stop: &AtomicBool,
    failure: &OnceLock<String>,
) -> Result<IngestReport, AudioError> {
    let recorded = catch_unwind(AssertUnwindSafe(|| {
        record(&config, tracks, recorder, &mut analysis, bus, stop)
    }))
    .unwrap_or_else(|payload| {
        Err(AudioError::PermissionOrSilence(format!(
            "thread de ingestão entrou em pânico: {}",
            panic_message(payload.as_ref())
        )))
    });
    if let Err(e) = &recorded {
        // Antes de esperar a análise: o aviso ao usuário não pode atrasar.
        let _ = failure.set(e.to_string());
    }
    // A gravação terminou (ou morreu): o resto da análise vai para a fila (aqui o envio pode
    // esperar vaga) e o sink a esvazia até o prazo; depois ele é descartado no próprio thread. Com
    // erro também, para que as últimas falas do que já foi gravado cheguem à transcrição.
    let deadline = analysis.start_drain();
    let Recorded {
        recording,
        mut tracks,
        disk,
        alerts,
        pending_peak_samples,
    } = match recorded {
        Ok(recorded) => recorded,
        Err(e) => {
            analysis.close(deadline);
            return Err(e);
        }
    };
    for track in tracks.iter_mut() {
        analysis.deliver(track, None, Some(deadline));
    }
    let summary = analysis.close(deadline);

    let received = |ch: AudioChannelSource| {
        tracks
            .iter()
            .filter(|t| t.channel == ch)
            .map(|t| t.consumer.stats().received_frames.load(Ordering::Relaxed))
            .sum()
    };
    Ok(IngestReport {
        recording,
        mic_frames_received: received(AudioChannelSource::LocalMic),
        system_frames_received: received(AudioChannelSource::SystemAudio),
        dropped_frames: tracks
            .iter()
            .map(|t| t.consumer.stats().dropped_frames.load(Ordering::Relaxed))
            .sum(),
        padded_frames: disk.padded_frames() + tracks.iter().map(|t| t.aligned_frames).sum::<u64>(),
        gap_filled_ms: tracks.iter().map(|t| t.gap_filled_ms).sum(),
        silence_alerts: alerts,
        analysis_disabled: summary.disabled,
        analysis_delay: summary.delay,
        analysis_dropped_ms: summary.dropped_ms,
        pending_peak_samples,
    })
}

/// Grava até o fim da captura e fecha o `audio.wav`.
fn record(
    config: &IngestConfig,
    tracks: Vec<Track>,
    recorder: WavPartRecorder,
    analysis: &mut Analysis,
    bus: Option<EventBus>,
    stop: &AtomicBool,
) -> Result<Recorded, AudioError> {
    let stereo = tracks.len() == 2;
    let ms_to_disk_frames = |ms: u64| (ms * u64::from(config.disk_sample_rate_hz) / 1000) as usize;
    let lead_frames = ms_to_disk_frames(config.max_track_lead_ms);
    let mut pipe = Pipeline {
        tracks,
        disk: DiskPath::new(
            stereo,
            lead_frames + ms_to_disk_frames(ALIGNER_SAFETY_MARGIN_MS),
        ),
        recorder,
        analysis,
        gauge: PendingGauge::default(),
        lead_frames: lead_frames as u64,
    };
    let mut alerts = Vec::new();
    // Início da sessão no relógio do host: o 1º pacote de qualquer trilha.
    let mut t0: Option<u64> = None;

    loop {
        let stopping = stop.load(Ordering::Acquire);
        let mut got_any = false;

        if t0.is_none() {
            // Até o 1º áudio: lê o 1º pacote de cada trilha antes de processar qualquer um, para
            // que `T0` seja o mais antigo entre elas (e não o da trilha lida primeiro).
            for track in pipe.tracks.iter_mut() {
                if track.primed.is_none() {
                    track.primed = track.consumer.pop();
                }
            }
            t0 = pipe
                .tracks
                .iter()
                .filter_map(|t| t.primed.as_ref().map(|p| p.host_time_ns))
                .min();
        }
        // Um pacote de cada trilha por vez, até esvaziar os anéis. O silêncio de alinhamento só
        // é decidido depois deste laço, então a ordem de leitura não importa quando os anéis
        // param de crescer durante a leitura (tempo real). Ela importa quando um anel continua
        // recebendo pacotes enquanto é lido (produtor mais rápido que o tempo real, como nos
        // testes): lendo um anel inteiro de cada vez, uma trilha poderia avançar muito além da
        // outra só nesta volta, e a outra levaria silêncio sem ter parado.
        //
        // Uma lacuna (T38) vira dívida da trilha (`gap_debt`): cada rodada paga um pedaço de ~1 s
        // (`pay_gap_chunk`), intercalado com as outras trilhas, e o pacote espera em `held`. Na
        // rodada em que se paga lacuna, o `commit` roda no meio do laço, para o disco e a
        // análise andarem junto e a memória não crescer com a lacuna. O silêncio de alinhamento
        // desse `commit` só vale para trilhas sem pacote por ler (ver `align_tracks`).
        let mut stuck = false;
        loop {
            let mut progressed = false;
            let mut paid_gap = false;
            for idx in 0..pipe.tracks.len() {
                if pipe.tracks[idx].gap_debt > 0 {
                    if pipe.pay_gap_chunk(idx, stuck) {
                        progressed = true;
                        paid_gap = true;
                    }
                    continue;
                }
                let Some(pkt) = pipe.tracks[idx].next_packet() else {
                    continue;
                };
                progressed = true;
                let session_t0 = *t0.get_or_insert(pkt.host_time_ns);
                let channel = pipe.tracks[idx].channel;
                let (alert, gap_frames) = pipe.tracks[idx].begin_packet(&pkt, session_t0);
                if let Some(alert) = alert {
                    alerts.push(channel);
                    if let Some(bus) = &bus {
                        bus.publish(CoreEvent::AudioSilenceWarning {
                            session_id: config.session_id,
                            channel,
                            message: silence_message(
                                channel == AudioChannelSource::SystemAudio,
                                &alert,
                            ),
                        });
                    }
                }
                if gap_frames > 0 {
                    // O silêncio da lacuna vai antes do áudio do pacote, em pedaços.
                    pipe.tracks[idx].gap_debt = gap_frames;
                    pipe.tracks[idx].held = Some(pkt);
                    paid_gap |= pipe.pay_gap_chunk(idx, stuck);
                } else {
                    pipe.tracks[idx].push_audio(&pkt);
                    pipe.stage(idx);
                }
            }
            pipe.gauge.sample(&pipe.tracks, &pipe.disk);
            if paid_gap {
                pipe.commit()?;
            }
            if progressed {
                got_any = true;
                stuck = false;
            } else if pipe.tracks.iter().any(|t| t.gap_debt > 0) {
                // Nenhuma trilha andou, mas há lacuna por pagar: as trilhas esperam umas pelas
                // outras (só com `max_track_lead_ms` muito pequeno). Paga sem esperar.
                stuck = true;
            } else {
                break;
            }
        }
        // Silêncio de alinhamento, disco e depois análise.
        pipe.commit()?;

        // Um pacote espiado por `commit` (`has_unread`) ainda não foi processado.
        let unread = pipe.tracks.iter().any(|t| t.primed.is_some());
        let drained = pipe.tracks.iter().all(|t| t.consumer.is_finished());
        if !unread && ((stopping && !got_any) || drained) {
            break;
        }
        if !got_any && !unread {
            std::thread::sleep(config.poll_interval);
        }
    }

    let Pipeline {
        mut tracks,
        mut disk,
        mut recorder,
        analysis,
        gauge,
        ..
    } = pipe;
    for (idx, track) in tracks.iter_mut().enumerate() {
        track.flush();
        disk.push(idx, &mut track.disk_out);
        track.stage_analysis(analysis.enabled(), Instant::now());
    }
    // O silêncio que completa a trilha menor no fim só vai ao disco: depois dele não há nada a
    // analisar.
    disk.drain(true);
    disk.write(&mut recorder)?;
    let recording = recorder.finish()?;
    Ok(Recorded {
        recording,
        tracks,
        disk,
        alerts,
        pending_peak_samples: gauge.peak,
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    use uuid::Uuid;

    use super::*;
    use crate::mock::{MockAudioBackend, MockSignal, MockTrack};
    use crate::recorder::{FINAL_FILE, PART_FILE};
    use crate::ring::{pcm_ring, PcmProducer, DEFAULT_RING_PACKETS};
    use crate::{AudioCaptureBackend, CaptureConfig, CaptureSinks};

    const DISK_HZ: u64 = 48_000;
    const ANALYSIS_HZ: u64 = 16_000;

    fn sine(rate: u32, channels: u16) -> MockTrack {
        MockTrack {
            signal: MockSignal::Sine {
                freq_hz: 440.0,
                amplitude: 0.5,
            },
            sample_rate_hz: rate,
            channels,
        }
    }

    /// Flush a cada escrita: o tamanho do `.part` mostra exatamente o que o gravador já recebeu.
    fn config(dir: &Path, mode: CaptureMode) -> IngestConfig {
        let mut cfg = IngestConfig::new(Uuid::new_v4(), dir.to_path_buf(), mode);
        cfg.recorder_timing = RecorderTiming {
            flush_interval: Duration::ZERO,
            fsync_interval: Duration::from_secs(3600),
        };
        cfg
    }

    fn run_session(
        dir: &Path,
        mic: Option<MockTrack>,
        system: Option<MockTrack>,
        secs: u64,
        realtime: bool,
        sink: Box<dyn AnalysisSink>,
        bus: Option<EventBus>,
    ) -> IngestReport {
        let (mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (has_mic, has_sys) = (mic.is_some(), system.is_some());
        let mode = if has_mic && has_sys {
            CaptureMode::MeetingDualTrack
        } else {
            CaptureMode::MicOnly
        };
        let inputs = IngestInputs {
            mic: has_mic.then_some(mic_c),
            system: has_sys.then_some(sys_c),
        };
        let worker = AudioIngestWorker::spawn(config(dir, mode), inputs, sink, bus).unwrap();
        let mut backend = MockAudioBackend::new(mic, system, Duration::from_secs(secs));
        backend.realtime = realtime;
        let sinks = CaptureSinks {
            mic: has_mic.then_some(mic_p),
            system: has_sys.then_some(sys_p),
            events: None,
        };
        backend.start(&CaptureConfig::default(), sinks).unwrap();
        backend.wait_finished();
        backend.stop().unwrap();
        worker.stop().unwrap()
    }

    #[test]
    fn a_dead_ingestion_says_why_without_waiting_for_stop() {
        let dir = tempfile::tempdir().unwrap();
        let (mut mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let inputs = IngestInputs {
            mic: Some(mic_c),
            system: None,
        };
        let worker = AudioIngestWorker::spawn(
            config(dir.path(), CaptureMode::MicOnly),
            inputs,
            Box::new(NullAnalysisSink),
            None,
        )
        .unwrap();
        mic_p.push_interleaved(48_000, 1, &[0.5; 480], 0);
        assert_eq!(worker.failure(), None);

        // O `audio.wav` não pode ser criado: a ingestão termina com erro.
        std::fs::create_dir(dir.path().join(FINAL_FILE)).unwrap();
        drop(mic_p);
        let deadline = Instant::now() + Duration::from_secs(10);
        while worker.failure().is_none() {
            assert!(Instant::now() < deadline, "a falha não apareceu");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(dir.path().join(PART_FILE).exists());
        assert!(matches!(worker.stop(), Err(AudioError::Io(_))));
    }

    /// Com a análise atrasada, a falha aparece na hora, e o `stop` ainda espera o sink receber o que
    /// já estava na fila e ser descartado (é o `Drop` dele que fecha as últimas falas).
    #[test]
    fn a_dead_ingestion_still_drains_the_analysis() {
        struct LateSink {
            gate: Receiver<()>,
            frames: Arc<AtomicUsize>,
            closed: Arc<AtomicBool>,
        }
        impl AnalysisSink for LateSink {
            fn on_audio(&mut self, _: AudioChannelSource, samples: &[f32], _: u64) {
                let _ = self.gate.recv();
                self.frames.fetch_add(samples.len(), Ordering::SeqCst);
            }
        }
        impl Drop for LateSink {
            fn drop(&mut self) {
                std::thread::sleep(Duration::from_millis(200));
                self.closed.store(true, Ordering::SeqCst);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let (mut mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (release, gate) = mpsc::channel();
        let frames = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(AtomicBool::new(false));
        let mut cfg = config(dir.path(), CaptureMode::MicOnly);
        cfg.analysis_drain_timeout = Duration::from_secs(60);
        let worker = AudioIngestWorker::spawn(
            cfg,
            IngestInputs {
                mic: Some(mic_c),
                system: None,
            },
            Box::new(LateSink {
                gate,
                frames: Arc::clone(&frames),
                closed: Arc::clone(&closed),
            }),
            None,
        )
        .unwrap();
        // 1 s em blocos de 100 ms, dando tempo de cada um ir ao disco e à fila da análise.
        for i in 0..10 {
            mic_p.push_interleaved(48_000, 1, &[0.5; 4_800], i * 100_000_000);
            wait_ring_drained(&mic_p);
        }
        std::fs::create_dir(dir.path().join(FINAL_FILE)).unwrap();
        drop(mic_p);
        let deadline = Instant::now() + Duration::from_secs(30);
        while worker.failure().is_none() {
            assert!(Instant::now() < deadline, "o aviso esperou a análise");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(frames.load(Ordering::SeqCst), 0, "o sink ainda espera");

        drop(release);
        assert!(worker.stop().is_err());
        assert!(closed.load(Ordering::SeqCst), "o sink não foi fechado");
        let heard = frames.load(Ordering::SeqCst);
        assert!(heard >= 12_000, "só {heard} de 16.000 frames");
    }

    #[test]
    fn a_panic_in_the_ingestion_thread_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path(), CaptureMode::MicOnly);
        // Três trilhas não existem: o caminho do disco só tem lugar para duas e entra em pânico.
        let (mut producers, tracks): (Vec<_>, Vec<_>) = (0..3)
            .map(|_| {
                let (producer, consumer) = pcm_ring(DEFAULT_RING_PACKETS);
                let track = Track::new(AudioChannelSource::LocalMic, consumer, &cfg);
                (producer, track)
            })
            .unzip();
        let worker =
            AudioIngestWorker::launch(cfg, tracks, Box::new(NullAnalysisSink), None).unwrap();
        producers[2].push_interleaved(48_000, 1, &[0.5; 480], 0);
        let deadline = Instant::now() + Duration::from_secs(30);
        while worker.failure().is_none() {
            assert!(Instant::now() < deadline, "a falha não apareceu");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(worker.failure().unwrap().contains("pânico"));
        assert!(dir.path().join(PART_FILE).exists());
        assert!(worker.stop().is_err());
    }

    /// Uma entrega ao sink: frames de análise do canal até o fim do bloco e frames que o
    /// gravador já tinha recebido naquele instante (lidos do próprio arquivo em disco).
    #[derive(Debug, Clone, Copy)]
    struct Probe {
        channel: AudioChannelSource,
        analysis_end: u64,
        disk_frames: u64,
    }

    struct DiskProbeSink {
        dir: PathBuf,
        disk_channels: u64,
        delivered: [u64; 2],
        log: Arc<Mutex<Vec<Probe>>>,
    }

    impl DiskProbeSink {
        fn boxed(
            dir: &Path,
            disk_channels: u64,
        ) -> (Box<dyn AnalysisSink>, Arc<Mutex<Vec<Probe>>>) {
            let log = Arc::new(Mutex::new(Vec::new()));
            let sink = Self {
                dir: dir.to_path_buf(),
                disk_channels,
                delivered: [0; 2],
                log: Arc::clone(&log),
            };
            (Box::new(sink), log)
        }
    }

    fn frames_on_disk(dir: &Path, channels: u64) -> u64 {
        let len = std::fs::metadata(dir.join(PART_FILE))
            .or_else(|_| std::fs::metadata(dir.join(FINAL_FILE)))
            .map(|m| m.len())
            .unwrap_or(0);
        len.saturating_sub(44) / (2 * channels)
    }

    fn slot(channel: AudioChannelSource) -> usize {
        usize::from(channel == AudioChannelSource::SystemAudio)
    }

    impl AnalysisSink for DiskProbeSink {
        fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], _stream_ms: u64) {
            let i = slot(channel);
            self.delivered[i] += samples.len() as u64;
            self.log.lock().unwrap().push(Probe {
                channel,
                analysis_end: self.delivered[i],
                disk_frames: frames_on_disk(&self.dir, self.disk_channels),
            });
        }
    }

    fn assert_disk_before_analysis(log: &[Probe]) {
        assert!(!log.is_empty(), "o sink precisa ter recebido áudio");
        for p in log {
            assert!(
                p.analysis_end * DISK_HZ <= p.disk_frames * ANALYSIS_HZ,
                "análise à frente do disco: {p:?}"
            );
        }
    }

    fn delivered(log: &[Probe], channel: AudioChannelSource) -> u64 {
        log.iter()
            .filter(|p| p.channel == channel)
            .map(|p| p.analysis_end)
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn mono_analysis_never_runs_ahead_of_the_recorder() {
        // 48 kHz (passthrough no disco) e 44,1 kHz (o disco sai em blocos do reamostrador).
        for rate in [48_000, 44_100] {
            let dir = tempfile::tempdir().unwrap();
            let (sink, log) = DiskProbeSink::boxed(dir.path(), 1);
            let report = run_session(dir.path(), Some(sine(rate, 1)), None, 2, false, sink, None);
            let log = log.lock().unwrap();

            assert_disk_before_analysis(&log);
            let total = delivered(&log, AudioChannelSource::LocalMic);
            assert!((total as i64 - 32_000).abs() <= 1_200, "{rate} Hz: {total}");
            assert_eq!(report.analysis_disabled, None);
            assert_eq!(report.analysis_delay.delivered_frames, total);
        }
    }

    #[test]
    fn stereo_analysis_never_runs_ahead_of_the_recorder() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, log) = DiskProbeSink::boxed(dir.path(), 2);
        let report = run_session(
            dir.path(),
            Some(sine(48_000, 1)),
            Some(sine(44_100, 2)),
            3,
            false,
            sink,
            None,
        );
        let log = log.lock().unwrap();

        assert_disk_before_analysis(&log);
        for ch in [
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        ] {
            let total = delivered(&log, ch);
            assert!((total as i64 - 48_000).abs() <= 1_200, "{ch:?}: {total}");
        }
        assert_eq!(report.recording.channels, 2);
    }

    #[test]
    fn stalled_system_track_holds_mic_analysis_at_most_max_track_lead() {
        let dir = tempfile::tempdir().unwrap();
        let (mut mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (mut sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (sink, log) = DiskProbeSink::boxed(dir.path(), 2);
        let worker = AudioIngestWorker::spawn(
            config(dir.path(), CaptureMode::MeetingDualTrack),
            IngestInputs {
                mic: Some(mic_c),
                system: Some(sys_c),
            },
            sink,
            None,
        )
        .unwrap();

        let block = vec![0.3f32; 480]; // 10 ms a 48 kHz
        let push = |p: &mut PcmProducer, i: u64| {
            while p.free_packets() == 0 {
                std::thread::sleep(Duration::from_micros(200));
            }
            p.push_interleaved(48_000, 1, &block, i * 10_000_000);
        };
        for i in 0..200u64 {
            push(&mut mic_p, i); // mic: 2 s
            if i < 50 {
                push(&mut sys_p, i); // sistema: 0,5 s e para (produtor vivo, sem pacotes)
            }
        }

        // Com o sistema parado, o mic só espera `max_track_lead_ms` (500 ms) além do disco.
        let need = (2_000 - 500 - 50) * ANALYSIS_HZ / 1_000;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut mic = 0;
        while Instant::now() < deadline {
            mic = delivered(&log.lock().unwrap(), AudioChannelSource::LocalMic);
            if mic >= need {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            mic >= need,
            "análise do mic presa atrás do sistema: {mic} < {need}"
        );

        drop(mic_p);
        drop(sys_p);
        let report = worker.stop().unwrap();
        let log = log.lock().unwrap();
        assert_disk_before_analysis(&log);
        assert_eq!(report.recording.frames, 96_000);
        // T31: o silêncio da parada também chega à análise do sistema (0,5 s reais + 1 s de
        // alinhamento, até `max_track_lead_ms` atrás do mic), sem passar à frente do disco.
        let system = delivered(&log, AudioChannelSource::SystemAudio);
        assert!(
            (system as i64 - 24_000).abs() <= 1_200,
            "análise do sistema: {system}"
        );
    }

    #[test]
    fn disk_path_counts_timeline_frames_per_track_around_alignment_padding() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec =
            WavPartRecorder::create(dir.path(), 48_000, 2, RecorderTiming::default()).unwrap();
        let mut disk = DiskPath::new(true, 50);

        disk.push(0, &mut vec![0.1; 100]);
        disk.push(1, &mut vec![0.2; 30]);
        disk.drain(false); // sistema 70 atrás: 20 de silêncio, 50 frames saem
        disk.write(&mut rec).unwrap();
        // A linha do tempo do sistema já no gravador: 30 reais + 20 de silêncio.
        assert_eq!((disk.written(0), disk.written(1)), (50, 50));
        assert_eq!(rec.frames_written(), 50);
        assert_eq!(
            (
                disk.take_alignment_padding(0),
                disk.take_alignment_padding(1)
            ),
            (0, 20)
        );
        assert_eq!(disk.take_alignment_padding(1), 0, "repassado uma vez só");

        disk.push(1, &mut vec![0.2; 60]);
        disk.drain(false);
        disk.write(&mut rec).unwrap();
        assert_eq!((disk.written(0), disk.written(1)), (100, 100));
        assert_eq!(
            disk.queued,
            [0, 10],
            "10 frames do sistema esperam o mic na fila"
        );

        disk.drain(true);
        disk.write(&mut rec).unwrap();
        assert_eq!((disk.written(0), disk.written(1)), (110, 110));
        assert_eq!(disk.take_alignment_padding(0), 10, "o fim completa o mic");
        assert_eq!(disk.padded_frames(), 30);
        assert_eq!(
            rec.frames_written(),
            110,
            "100 do mic + 10 de silêncio no fim"
        );
    }

    struct PanicSink {
        calls: Arc<AtomicUsize>,
        panic_on_call: Option<usize>,
        panic_on_drop: bool,
        /// Simula um `Drop` que trava (flush sobre estado quebrado, lock, envio bloqueante).
        drop_sleep: Duration,
    }

    impl PanicSink {
        fn boxed(
            panic_on_call: Option<usize>,
            panic_on_drop: bool,
        ) -> (Box<dyn AnalysisSink>, Arc<AtomicUsize>) {
            Self::boxed_with_sleep(panic_on_call, panic_on_drop, Duration::ZERO)
        }

        fn boxed_with_sleep(
            panic_on_call: Option<usize>,
            panic_on_drop: bool,
            drop_sleep: Duration,
        ) -> (Box<dyn AnalysisSink>, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            let sink = Self {
                calls: Arc::clone(&calls),
                panic_on_call,
                panic_on_drop,
                drop_sleep,
            };
            (Box::new(sink), calls)
        }
    }

    impl AnalysisSink for PanicSink {
        fn on_audio(&mut self, _: AudioChannelSource, _: &[f32], _: u64) {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.panic_on_call == Some(n) {
                panic!("sink de teste quebrou no bloco {n}");
            }
        }
    }

    impl Drop for PanicSink {
        fn drop(&mut self) {
            std::thread::sleep(self.drop_sleep);
            if self.panic_on_drop && !std::thread::panicking() {
                panic!("sink de teste quebrou no Drop");
            }
        }
    }

    fn panicking_session(
        panic_on_call: Option<usize>,
        panic_on_drop: bool,
    ) -> (tempfile::TempDir, IngestReport, usize, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let bus = EventBus::new(64);
        let mut rx = bus.subscribe();
        let (sink, calls) = PanicSink::boxed(panic_on_call, panic_on_drop);
        // Tempo real: o sink recebe muitos blocos pequenos (o pânico cai no meio da sessão).
        let report = run_session(
            dir.path(),
            Some(sine(48_000, 1)),
            Some(sine(48_000, 2)),
            2,
            true,
            sink,
            Some(bus),
        );
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let CoreEvent::AudioAnalysisDisabled { reason, .. } = event {
                events.push(reason);
            }
        }
        (dir, report, calls.load(Ordering::SeqCst), events)
    }

    fn assert_recording_complete(dir: &Path, report: &IngestReport) {
        assert_eq!(report.mic_frames_received, 96_000);
        assert_eq!(
            report.recording.frames, 96_000,
            "o WAV tem todas as amostras"
        );
        assert_eq!(report.dropped_frames, 0);
        assert!(dir.join(FINAL_FILE).exists());
        assert!(!dir.join(PART_FILE).exists());
        assert_eq!(
            std::fs::metadata(dir.join(FINAL_FILE)).unwrap().len(),
            44 + 96_000 * 2 * 2
        );
    }

    #[test]
    fn sink_panic_disables_analysis_and_recording_runs_to_the_end() {
        let (dir, report, calls, events) = panicking_session(Some(5), false);

        assert_recording_complete(dir.path(), &report);
        assert_eq!(calls, 5, "o sink não é mais chamado depois do pânico");
        let reason = report.analysis_disabled.expect("análise desligada");
        assert!(reason.contains("on_audio"), "{reason}");
        assert!(reason.contains("quebrou no bloco 5"), "{reason}");
        assert_eq!(events, vec![reason]);
    }

    #[test]
    fn sink_drop_panic_does_not_bring_down_ingestion() {
        let (dir, report, calls, events) = panicking_session(None, true);

        assert_recording_complete(dir.path(), &report);
        assert!(calls > 5);
        let reason = report.analysis_disabled.expect("pânico do Drop informado");
        assert!(reason.contains("Drop"), "{reason}");
        assert_eq!(events, vec![reason]);
    }

    #[test]
    fn sink_panicking_in_call_and_in_drop_reports_both() {
        let (dir, report, calls, events) = panicking_session(Some(3), true);

        assert_recording_complete(dir.path(), &report);
        assert_eq!(calls, 3);
        let reason = report.analysis_disabled.expect("análise desligada");
        assert!(reason.contains("quebrou no bloco 3"), "{reason}");
        assert!(reason.contains("quebrou no Drop"), "{reason}");
        assert_eq!(events.len(), 1);
    }

    /// Critério 3 da T24: latência extra da análise com as duas trilhas fluindo em tempo real.
    /// `cargo test -p kage-core-audio analysis_delay -- --nocapture` mostra os números.
    #[test]
    fn analysis_delay_in_normal_dual_track_operation_is_small() {
        for (label, system_rate) in [("sistema 48 kHz", 48_000), ("sistema 44,1 kHz", 44_100)] {
            let dir = tempfile::tempdir().unwrap();
            let report = run_session(
                dir.path(),
                Some(sine(48_000, 1)),
                Some(sine(system_rate, 2)),
                2,
                true,
                Box::new(NullAnalysisSink),
                None,
            );
            let d = report.analysis_delay;
            println!(
                "latência extra da análise ({label}): média {} µs, máx {} µs, {} frames",
                d.mean_hold_us, d.max_hold_us, d.delivered_frames
            );
            assert!(d.delivered_frames >= 60_000, "{d:?}");
            assert_eq!(
                report.analysis_dropped_ms, 0,
                "sink rápido não perde análise"
            );
            // Meta da T28: média < 20 ms (disco + fila). O teto aqui tem margem para CI lento.
            assert!(d.mean_hold_us <= 100_000, "média alta demais: {d:?}");
            // O teto de verdade é em tempo de áudio (max_track_lead_ms = 500 ms); este é relógio
            // de parede, então leva margem para CI lento.
            assert!(
                d.max_hold_us <= 750_000,
                "acima de max_track_lead_ms + margem: {d:?}"
            );
        }
    }

    #[test]
    fn poisoned_sink_drop_never_stalls_the_recording() {
        // Anel pequeno (64 pacotes ≈ 0,64 s): se o Drop do sink (que dorme 2 s) rodasse no thread
        // de gravação, o laço pararia de drenar e o anel descartaria áudio. Ele roda no thread
        // de análise, logo depois do pânico.
        let dir = tempfile::tempdir().unwrap();
        let (mic_p, mic_c) = pcm_ring(64);
        let (sink, calls) = PanicSink::boxed_with_sleep(Some(5), false, Duration::from_secs(2));
        let worker = AudioIngestWorker::spawn(
            config(dir.path(), CaptureMode::MicOnly),
            IngestInputs {
                mic: Some(mic_c),
                system: None,
            },
            sink,
            None,
        )
        .unwrap();
        let mut backend =
            MockAudioBackend::new(Some(sine(48_000, 1)), None, Duration::from_secs(2));
        backend.realtime = true;
        let sinks = CaptureSinks {
            mic: Some(mic_p),
            system: None,
            events: None,
        };
        backend.start(&CaptureConfig::default(), sinks).unwrap();
        backend.wait_finished();
        backend.stop().unwrap();
        let report = worker.stop().unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 5);
        assert_eq!(
            report.dropped_frames, 0,
            "o Drop travado não pode parar o laço"
        );
        assert_eq!(report.mic_frames_received, 96_000);
        assert_eq!(report.recording.frames, 96_000);
        let reason = report.analysis_disabled.expect("análise desligada");
        assert!(reason.contains("quebrou no bloco 5"), "{reason}");
    }

    #[test]
    fn idle_loop_still_flushes_what_the_recorder_buffered() {
        let dir = tempfile::tempdir().unwrap();
        let (mut p, c) = pcm_ring(DEFAULT_RING_PACKETS);
        let mut cfg = IngestConfig::new(
            Uuid::new_v4(),
            dir.path().to_path_buf(),
            CaptureMode::MicOnly,
        );
        cfg.recorder_timing = RecorderTiming {
            flush_interval: Duration::from_millis(200),
            fsync_interval: Duration::from_secs(3600),
        };
        let worker = AudioIngestWorker::spawn(
            cfg,
            IngestInputs {
                mic: Some(c),
                system: None,
            },
            Box::new(NullAnalysisSink),
            None,
        )
        .unwrap();

        // 100 ms logo depois de criar o `.part` (antes do 1º prazo de flush): fica no buffer.
        for i in 0..10u64 {
            p.push_interleaved(48_000, 1, &[0.3; 480], i * 10_000_000);
        }
        // Mic parado (produtor vivo, sem pacotes): o prazo de flush vale mesmo assim.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut on_disk = 0;
        while Instant::now() < deadline {
            on_disk = frames_on_disk(dir.path(), 1);
            if on_disk >= 4_800 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(on_disk, 4_800, "o buffer ficou em RAM com o mic parado");

        drop(p);
        let report = worker.stop().unwrap();
        assert_eq!(report.recording.frames, 4_800);
    }

    // ---- T28: análise num thread próprio -------------------------------------------------

    #[derive(Default)]
    struct SlowLog {
        frames: AtomicU64,
        /// Threads em que o sink rodou (`on_audio` e `Drop`), sem repetição.
        threads: Mutex<Vec<String>>,
        dropped: AtomicBool,
    }

    impl SlowLog {
        fn note_thread(&self) {
            let name = std::thread::current().name().unwrap_or("?").to_string();
            let mut threads = self.threads.lock().unwrap();
            if !threads.contains(&name) {
                threads.push(name);
            }
        }
    }

    /// Sink que leva `factor`× o tempo real de cada bloco (a 16 kHz); o `Drop` dorme `drop_sleep`.
    struct SlowSink {
        factor: u32,
        drop_sleep: Duration,
        log: Arc<SlowLog>,
    }

    impl SlowSink {
        fn boxed(factor: u32, drop_sleep: Duration) -> (Box<dyn AnalysisSink>, Arc<SlowLog>) {
            let log = Arc::new(SlowLog::default());
            let sink = Self {
                factor,
                drop_sleep,
                log: Arc::clone(&log),
            };
            (Box::new(sink), log)
        }
    }

    impl AnalysisSink for SlowSink {
        fn on_audio(&mut self, _: AudioChannelSource, samples: &[f32], _: u64) {
            self.log.note_thread();
            self.log
                .frames
                .fetch_add(samples.len() as u64, Ordering::SeqCst);
            let block = Duration::from_micros(samples.len() as u64 * 1_000_000 / ANALYSIS_HZ);
            std::thread::sleep(block * self.factor);
        }
    }

    impl Drop for SlowSink {
        fn drop(&mut self) {
            std::thread::sleep(self.drop_sleep);
            self.log.note_thread();
            self.log.dropped.store(true, Ordering::SeqCst);
        }
    }

    /// Sessão em tempo real (mic 48 kHz; no dual-track, sistema 48 kHz estéreo) com anéis de
    /// `ring_packets`. Devolve também quanto o `stop()` levou.
    fn timed_session(
        ring_packets: usize,
        dual: bool,
        secs: u64,
        drain_timeout: Duration,
        sink: Box<dyn AnalysisSink>,
        bus: Option<EventBus>,
    ) -> (tempfile::TempDir, IngestReport, Duration) {
        let dir = tempfile::tempdir().unwrap();
        let (mic_p, mic_c) = pcm_ring(ring_packets);
        let (sys_p, sys_c) = pcm_ring(ring_packets);
        let mode = if dual {
            CaptureMode::MeetingDualTrack
        } else {
            CaptureMode::MicOnly
        };
        let mut cfg = config(dir.path(), mode);
        cfg.analysis_drain_timeout = drain_timeout;
        let inputs = IngestInputs {
            mic: Some(mic_c),
            system: dual.then_some(sys_c),
        };
        let worker = AudioIngestWorker::spawn(cfg, inputs, sink, bus).unwrap();
        let mut backend = MockAudioBackend::new(
            Some(sine(48_000, 1)),
            dual.then(|| sine(48_000, 2)),
            Duration::from_secs(secs),
        );
        backend.realtime = true;
        let sinks = CaptureSinks {
            mic: Some(mic_p),
            system: dual.then_some(sys_p),
            events: None,
        };
        backend.start(&CaptureConfig::default(), sinks).unwrap();
        backend.wait_finished();
        backend.stop().unwrap();
        let t = Instant::now();
        let report = worker.stop().unwrap();
        (dir, report, t.elapsed())
    }

    fn delivered_ms(report: &IngestReport) -> u64 {
        report.analysis_delay.delivered_frames * 1000 / ANALYSIS_HZ
    }

    fn assert_wav_complete(dir: &Path, report: &IngestReport, frames: u64, channels: u64) {
        assert_eq!(report.dropped_frames, 0, "o anel não pode descartar áudio");
        assert_eq!(report.mic_frames_received, frames);
        assert_eq!(
            report.recording.frames, frames,
            "o WAV tem todas as amostras"
        );
        assert_eq!(
            std::fs::metadata(dir.join(FINAL_FILE)).unwrap().len(),
            44 + frames * 2 * channels
        );
    }

    /// Critério 2 da T28: sink 10× mais lento que o tempo real, anéis pequenos (64 pacotes ≈
    /// 0,64 s). Com o sink no thread de ingestão, os anéis transbordariam em menos de 1 s.
    #[test]
    fn slow_sink_never_delays_the_recording() {
        let (sink, log) = SlowSink::boxed(10, Duration::ZERO);
        let (dir, report, stop_took) =
            timed_session(64, true, 3, Duration::from_millis(500), sink, None);

        assert_wav_complete(dir.path(), &report, 144_000, 2);
        assert!(
            report.analysis_dropped_ms > 0,
            "um sink 10× lento precisa perder análise: {report:?}"
        );
        // Nada some sem conta: entregue + descartado = o que as duas trilhas produziram (2 × 3 s).
        let accounted = delivered_ms(&report) + report.analysis_dropped_ms;
        assert!(
            (accounted as i64 - 6_000).abs() <= 150,
            "entregue {} ms + descartado {} ms",
            delivered_ms(&report),
            report.analysis_dropped_ms
        );
        assert!(log.frames.load(Ordering::SeqCst) <= report.analysis_delay.delivered_frames);
        // Prazo do fim (0,5 s) + margem para CI lento.
        assert!(
            stop_took < Duration::from_secs(3),
            "stop() levou {stop_took:?}"
        );
    }

    /// Critérios 3 e 4 da T28: no fim, o sink recebe toda a fila (dentro do prazo), e tanto o
    /// `on_audio` quanto o `Drop` rodam no thread de análise.
    #[test]
    fn end_of_session_drains_the_queue_into_the_sink_on_the_analysis_thread() {
        // 3× o tempo real: em 1 s de gravação sobra ~0,7 s de fila, que leva ~2 s para esvaziar.
        let (sink, log) = SlowSink::boxed(3, Duration::from_millis(100));
        let (dir, report, _) = timed_session(
            DEFAULT_RING_PACKETS,
            false,
            1,
            Duration::from_secs(20),
            sink,
            None,
        );

        assert_wav_complete(dir.path(), &report, 48_000, 1);
        assert_eq!(report.analysis_dropped_ms, 0, "{report:?}");
        assert_eq!(report.analysis_disabled, None);
        let sunk = log.frames.load(Ordering::SeqCst);
        assert_eq!(sunk, report.analysis_delay.delivered_frames);
        assert!((sunk as i64 - 16_000).abs() <= 1_200, "{sunk}");
        assert!(
            log.dropped.load(Ordering::SeqCst),
            "o Drop do sink roda antes de o stop() voltar"
        );
        assert_eq!(
            *log.threads.lock().unwrap(),
            vec!["kage-audio-analysis".to_string()]
        );
    }

    /// Critério 4 da T28: passado o prazo, o resto da fila é descartado e contado.
    #[test]
    fn end_of_session_deadline_discards_and_counts_the_rest() {
        let (sink, _log) = SlowSink::boxed(10, Duration::ZERO);
        let (dir, report, stop_took) = timed_session(
            DEFAULT_RING_PACKETS,
            false,
            1,
            Duration::from_millis(300),
            sink,
            None,
        );

        assert_wav_complete(dir.path(), &report, 48_000, 1);
        assert!(report.analysis_dropped_ms > 0, "{report:?}");
        let accounted = delivered_ms(&report) + report.analysis_dropped_ms;
        assert!((accounted as i64 - 1_000).abs() <= 100, "{report:?}");
        assert!(
            stop_took < Duration::from_secs(3),
            "stop() levou {stop_took:?}"
        );
    }

    /// Critério 4 da T28: um sink travado (aqui, no `Drop`) não segura o fim da sessão além do
    /// prazo; o thread de análise é abandonado e o motivo sai no relatório e no bus.
    #[test]
    fn stuck_sink_is_abandoned_after_the_drain_deadline() {
        let bus = EventBus::new(16);
        let mut rx = bus.subscribe();
        let (sink, log) = SlowSink::boxed(0, Duration::from_secs(4));
        let (dir, report, stop_took) = timed_session(
            DEFAULT_RING_PACKETS,
            false,
            1,
            Duration::from_millis(300),
            sink,
            Some(bus),
        );

        assert_wav_complete(dir.path(), &report, 48_000, 1);
        assert!(
            stop_took < Duration::from_millis(2_500),
            "stop() levou {stop_took:?}"
        );
        assert!(
            !log.dropped.load(Ordering::SeqCst),
            "o Drop ainda está preso"
        );
        let reason = report.analysis_disabled.expect("prazo estourado informado");
        assert!(reason.contains("abandonado"), "{reason}");
        match rx.try_recv() {
            Ok(CoreEvent::AudioAnalysisDisabled { reason: r, .. }) => assert_eq!(r, reason),
            other => panic!("evento esperado, veio {other:?}"),
        }
    }

    #[test]
    fn panicking_sink_runs_on_the_analysis_thread_and_frees_the_queue() {
        let (dir, report, calls, events) = panicking_session(Some(2), false);

        assert_recording_complete(dir.path(), &report);
        assert_eq!(calls, 2);
        assert_eq!(events.len(), 1);
        // Depois do pânico a análise está desligada: nada é contado como descartado.
        assert_eq!(report.analysis_dropped_ms, 0);
    }

    // ---- T31: a linha do tempo da análise é a mesma do arquivo ---------------------------

    const MS_NS: u64 = 1_000_000;
    /// Relógio do host no começo do cenário: arbitrário (≠ 0), para provar que tudo conta de T0.
    const HOST_BASE_NS: u64 = 7_000_000_000;
    /// Erro máximo de posição de um marcador, no WAV **e** no sink, e de duração do arquivo
    /// (critério 4 da T31). A T31 aceitava 20 ms; a T38 compensa o atraso dos reamostradores
    /// (a análise estava 10–15 ms depois do arquivo; o WAV de uma trilha a 44,1 kHz, 11,7 ms),
    /// e as medições ficam abaixo de 1 ms.
    const POSITION_TOLERANCE_MS: f64 = 5.0;
    const DURATION_TOLERANCE_MS: f64 = 50.0;

    /// Uma trilha sintética, em ms de host desde o início do cenário: entrega pacotes de 10 ms
    /// em `[start_ms, end_ms)`, menos as paradas. O nível é 0,1 e sobe a 0,9 por 50 ms em cada
    /// marcador, para achar a mesma amostra no WAV e no sink. Padrão: 48 kHz mono.
    #[derive(Debug, Clone)]
    struct Lane {
        start_ms: u64,
        end_ms: u64,
        stalls: Vec<(u64, u64)>,
        markers: Vec<u64>,
        rate_hz: u32,
        channels: u16,
        /// Os pacotes antes deste instante só são entregues nele, todos juntos e com os
        /// `host_time_ns` originais (entrega atrasada, sem perda).
        held_until_ms: Option<u64>,
    }

    impl Lane {
        fn new(start_ms: u64, end_ms: u64, markers: &[u64]) -> Self {
            Self {
                start_ms,
                end_ms,
                stalls: Vec::new(),
                markers: markers.to_vec(),
                rate_hz: 48_000,
                channels: 1,
                held_until_ms: None,
            }
        }

        fn held_until(mut self, t_ms: u64) -> Self {
            self.held_until_ms = Some(t_ms);
            self
        }

        /// Pacotes que saem no instante `t` do cenário (o atraso de entrega incluído).
        fn due(&self, t: u64) -> Vec<u64> {
            match self.held_until_ms {
                Some(h) if t < h => Vec::new(),
                Some(h) if t == h => (self.start_ms..=h)
                    .step_by(10)
                    .filter(|&tt| self.active(tt))
                    .collect(),
                _ => Vec::from_iter(self.active(t).then_some(t)),
            }
        }

        fn stalled(mut self, from_ms: u64, to_ms: u64) -> Self {
            self.stalls.push((from_ms, to_ms));
            self
        }

        fn format(mut self, rate_hz: u32, channels: u16) -> Self {
            self.rate_hz = rate_hz;
            self.channels = channels;
            self
        }

        /// Um pacote de 10 ms no instante `t`.
        fn block(&self, t: u64) -> Vec<f32> {
            let samples = self.rate_hz as usize / 100 * usize::from(self.channels);
            vec![self.level(t); samples]
        }

        fn active(&self, t: u64) -> bool {
            t >= self.start_ms
                && t < self.end_ms
                && !self.stalls.iter().any(|&(a, b)| t >= a && t < b)
        }

        fn level(&self, t: u64) -> f32 {
            if self.markers.iter().any(|&m| t >= m && t < m + 50) {
                0.9
            } else {
                0.1
            }
        }
    }

    type TimelineLog = Arc<Mutex<Vec<(AudioChannelSource, u64, Vec<f32>)>>>;

    /// Guarda cada bloco com o seu `stream_ms`.
    struct TimelineSink {
        blocks: TimelineLog,
    }

    impl AnalysisSink for TimelineSink {
        fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], stream_ms: u64) {
            self.blocks
                .lock()
                .unwrap()
                .push((channel, stream_ms, samples.to_vec()));
        }
    }

    struct TimelineOutcome {
        report: IngestReport,
        /// Canais do WAV final (`[mic, sistema]`), em `f32`.
        wav: [Vec<f32>; 2],
        blocks: Vec<(AudioChannelSource, u64, Vec<f32>)>,
    }

    fn wait_ring_drained(p: &PcmProducer) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while p.free_packets() < DEFAULT_RING_PACKETS {
            assert!(Instant::now() < deadline, "a ingestão parou de ler o anel");
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    /// Roda um cenário dual-track com relógio de host sintético (mesmo relógio nas duas
    /// trilhas, como na ponte Swift). Os pacotes saem em lotes de 100 ms, e cada lote só sai
    /// depois de a ingestão ler o anterior: as trilhas que estão vivas andam juntas, como em
    /// tempo real, e só uma trilha parada (ou que ainda não começou) fica para trás.
    ///
    /// O 1º lote já está nos anéis quando a ingestão começa: quando as duas trilhas começam
    /// nele, a ingestão as vê juntas na 1ª volta (e o mic, lido primeiro, pode ser o mais novo).
    fn run_timeline(mic: &Lane, system: &Lane) -> TimelineOutcome {
        let log: TimelineLog = Arc::default();
        let sink = TimelineSink {
            blocks: Arc::clone(&log),
        };
        let (report, wav) = run_timeline_with(mic, system, Box::new(sink), |_| {});
        let blocks = std::mem::take(&mut *log.lock().unwrap());
        TimelineOutcome {
            report,
            wav,
            blocks,
        }
    }

    /// [`run_timeline`] com um sink qualquer; `tune` ajusta a configuração.
    fn run_timeline_with(
        mic: &Lane,
        system: &Lane,
        sink: Box<dyn AnalysisSink>,
        tune: impl FnOnce(&mut IngestConfig),
    ) -> (IngestReport, [Vec<f32>; 2]) {
        let dir = tempfile::tempdir().unwrap();
        let (mut mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (mut sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let mut cfg = config(dir.path(), CaptureMode::MeetingDualTrack);
        cfg.poll_interval = Duration::from_millis(1);
        tune(&mut cfg);
        let session_dir = cfg.session_dir.clone();
        let end = mic.end_ms.max(system.end_ms);
        let push_batch = |batch: u64, mic_p: &mut PcmProducer, sys_p: &mut PcmProducer| {
            for t in (batch..(batch + 100).min(end)).step_by(10) {
                for (lane, p) in [(mic, &mut *mic_p), (system, &mut *sys_p)] {
                    for tt in lane.due(t) {
                        let block = lane.block(tt);
                        let host_ns = HOST_BASE_NS + tt * MS_NS;
                        p.push_interleaved(lane.rate_hz, lane.channels, &block, host_ns);
                    }
                }
            }
        };
        push_batch(0, &mut mic_p, &mut sys_p);
        let worker = AudioIngestWorker::spawn(
            cfg,
            IngestInputs {
                mic: Some(mic_c),
                system: Some(sys_c),
            },
            sink,
            None,
        )
        .unwrap();
        wait_ring_drained(&mic_p);
        wait_ring_drained(&sys_p);
        for batch in (100..end).step_by(100) {
            push_batch(batch, &mut mic_p, &mut sys_p);
            wait_ring_drained(&mic_p);
            wait_ring_drained(&sys_p);
        }
        drop(mic_p);
        drop(sys_p);
        let report = worker.stop().unwrap();
        let wav = read_stereo_wav(&session_dir.join(FINAL_FILE)).unwrap();
        drop(dir);
        (report, wav)
    }

    /// Canais `[mic, sistema]` de um WAV estéreo de 16 bits (`.wav.part` incluso), em `f32`.
    fn read_stereo_wav(path: &Path) -> Option<[Vec<f32>; 2]> {
        let bytes = std::fs::read(path).ok()?;
        let mut wav: [Vec<f32>; 2] = Default::default();
        for (i, pair) in bytes.get(44..)?.as_chunks::<2>().0.iter().enumerate() {
            let v = f32::from(i16::from_le_bytes(*pair)) / f32::from(i16::MAX);
            wav[i % 2].push(v);
        }
        Some(wav)
    }

    /// Instantes (ms) em que o sinal sobe acima de 0,6: os marcadores.
    fn rising_edges(samples: impl Iterator<Item = (f64, f32)>) -> Vec<f64> {
        let mut prev = 0.0f32;
        let mut edges = Vec::new();
        for (ms, s) in samples {
            if prev < 0.6 && s >= 0.6 {
                edges.push(ms);
            }
            prev = s;
        }
        edges
    }

    fn wav_edges(out: &TimelineOutcome, idx: usize) -> Vec<f64> {
        rising_edges(
            out.wav[idx]
                .iter()
                .enumerate()
                .map(|(i, &s)| (i as f64 * 1000.0 / DISK_HZ as f64, s)),
        )
    }

    fn analysis_edges(out: &TimelineOutcome, channel: AudioChannelSource) -> Vec<f64> {
        rising_edges(
            out.blocks
                .iter()
                .filter(|(ch, _, _)| *ch == channel)
                .flat_map(|(_, stream_ms, samples)| {
                    samples.iter().enumerate().map(move |(j, &s)| {
                        (
                            *stream_ms as f64 + j as f64 * 1000.0 / ANALYSIS_HZ as f64,
                            s,
                        )
                    })
                }),
        )
    }

    /// Critérios 1 e 4 da T31: cada marcador, no instante de host `T`, fica em `T − T0` no WAV e
    /// no `stream_ms` do sink (±5 ms desde a T38; era ±20 ms), e o WAV dura o relógio de parede
    /// (±50 ms).
    fn assert_timeline(label: &str, mic: &Lane, system: &Lane, out: &TimelineOutcome) {
        let t0 = mic.start_ms.min(system.start_ms);
        let wall_ms = mic.end_ms.max(system.end_ms) - t0;
        let wav_ms = out.wav[0].len() as f64 * 1000.0 / DISK_HZ as f64;
        println!(
            "{label}: WAV {wav_ms:.1} ms (relógio {wall_ms} ms); padded_frames {}; \
             gap_filled_ms {}; análise descartada {} ms",
            out.report.padded_frames, out.report.gap_filled_ms, out.report.analysis_dropped_ms
        );
        let mut failures = Vec::new();
        for (idx, channel, lane) in [
            (0, AudioChannelSource::LocalMic, mic),
            (1, AudioChannelSource::SystemAudio, system),
        ] {
            let expected: Vec<f64> = lane.markers.iter().map(|&m| (m - t0) as f64).collect();
            let wav = wav_edges(out, idx);
            let live = analysis_edges(out, channel);
            println!("  {channel:?}: esperado {expected:?}; WAV {wav:?}; sink {live:?}");
            for (what, got) in [("WAV", &wav), ("sink", &live)] {
                let worst = got
                    .iter()
                    .zip(&expected)
                    .map(|(g, e)| (g - e).abs())
                    .fold(0.0, f64::max);
                println!("    erro máximo {what}: {worst:.2} ms");
                let ok = got.len() == expected.len()
                    && got
                        .iter()
                        .zip(&expected)
                        .all(|(g, e)| (g - e).abs() <= POSITION_TOLERANCE_MS);
                if !ok {
                    failures.push(format!("{channel:?} {what}: {got:?} ≠ {expected:?}"));
                }
            }
        }
        if (wav_ms - wall_ms as f64).abs() > DURATION_TOLERANCE_MS {
            failures.push(format!("WAV {wav_ms:.1} ms ≠ relógio {wall_ms} ms"));
        }
        assert!(failures.is_empty(), "{label}: {failures:#?}");
        assert_eq!(out.report.analysis_dropped_ms, 0, "{label}");
        assert_eq!(out.report.dropped_frames, 0, "{label}");
    }

    /// Critério 2(a): o tap do sistema só entrega o 1º pacote 9 s depois do mic (sessão
    /// `1b0b6fba`, 8,96 s).
    #[test]
    fn late_system_track_keeps_its_live_timestamps_on_the_file_timeline() {
        let mic = Lane::new(0, 16_000, &[2_000, 12_000]);
        let system = Lane::new(9_000, 16_000, &[10_400, 14_000]);
        let out = run_timeline(&mic, &system);
        assert_timeline("(a) sistema 9 s atrasado", &mic, &system, &out);
    }

    /// Critério 2(a) e 2(c) com o sistema em 44,1 kHz estéreo: o silêncio do alinhador (na taxa
    /// do disco) entra na análise pelo reamostrador da trilha, que troca de taxa no 1º pacote.
    #[test]
    fn late_and_stalled_system_track_at_44k1_stays_on_the_file_timeline() {
        let mic = Lane::new(0, 16_000, &[2_000, 12_000]);
        let system = Lane::new(9_000, 16_000, &[10_400, 14_000]).format(44_100, 2);
        let out = run_timeline(&mic, &system);
        assert_timeline("(a) sistema 44,1 kHz 9 s atrasado", &mic, &system, &out);

        let system = Lane::new(0, 16_000, &[3_000, 12_000, 14_000])
            .stalled(5_000, 10_000)
            .format(44_100, 2);
        let out = run_timeline(&mic, &system);
        assert_timeline("(c) sistema 44,1 kHz parado 5–10 s", &mic, &system, &out);
    }

    /// Critério 2(b): o mic começa 9 s depois do sistema.
    #[test]
    fn late_mic_track_keeps_its_live_timestamps_on_the_file_timeline() {
        let mic = Lane::new(9_000, 16_000, &[10_400, 14_000]);
        let system = Lane::new(0, 16_000, &[2_000, 12_000]);
        let out = run_timeline(&mic, &system);
        assert_timeline("(b) mic 9 s atrasado", &mic, &system, &out);
    }

    /// `T0` é o pacote mais antigo entre as trilhas, mesmo quando o mic (lido primeiro) chega
    /// junto mas começou 60 ms depois; essa diferença pequena entra no arquivo sem virar lacuna
    /// no relatório.
    #[test]
    fn session_start_is_the_oldest_first_packet_of_any_track() {
        let mic = Lane::new(60, 6_000, &[1_000, 4_000]);
        let system = Lane::new(0, 6_000, &[2_000, 5_000]);
        let out = run_timeline(&mic, &system);
        assert_timeline("mic 60 ms depois", &mic, &system, &out);
        assert_eq!(out.report.gap_filled_ms, 0);
        assert_eq!(out.report.padded_frames, 0);
    }

    /// Critérios 2(c) e 3: o sistema para 5 s no meio e volta.
    #[test]
    fn mid_session_stall_is_filled_once_on_disk_and_in_the_analysis() {
        let mic = Lane::new(0, 16_000, &[3_000, 12_000]);
        let system = Lane::new(0, 16_000, &[3_000, 12_000, 14_000]).stalled(5_000, 10_000);
        let out = run_timeline(&mic, &system);
        assert_timeline("(c) sistema parado 5–10 s", &mic, &system, &out);
    }

    /// Critério 2(d): o sistema para aos 5 s e não volta até o fim.
    #[test]
    fn track_stalled_until_the_end_keeps_the_file_on_the_wall_clock() {
        let mic = Lane::new(0, 12_000, &[3_000, 10_000]);
        let system = Lane::new(0, 12_000, &[3_000]).stalled(5_000, 12_000);
        let out = run_timeline(&mic, &system);
        assert_timeline("(d) sistema parado de 5 s até o fim", &mic, &system, &out);
    }

    /// Confere o **conteúdo**, e não só a contagem: a cada bloco, todo trecho com áudio real
    /// (|s| > 0,05) que o sink recebe já está no arquivo, na mesma posição e com áudio real ali,
    /// e não com o silêncio do alinhamento. A janela vai de `early_ms` antes a `late_ms` depois:
    /// o reamostrador do disco pode atrasar o conteúdo mais que o da análise (16 → 48 kHz no
    /// disco contra passthrough 16 → 16 kHz na análise).
    struct ContentProbeSink {
        dir: PathBuf,
        early_ms: f64,
        late_ms: f64,
        checked: Arc<AtomicU64>,
        violations: Arc<Mutex<Vec<String>>>,
    }

    impl AnalysisSink for ContentProbeSink {
        fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], stream_ms: u64) {
            let wav = read_stereo_wav(&self.dir.join(PART_FILE))
                .or_else(|| read_stereo_wav(&self.dir.join(FINAL_FILE)))
                .unwrap_or_default();
            let disk = &wav[slot(channel)];
            // Prefixo de amostras reais no disco: cada janela custa O(1).
            let mut real = Vec::with_capacity(disk.len() + 1);
            real.push(0u32);
            for v in disk {
                real.push(real.last().unwrap() + u32::from(v.abs() > 0.05));
            }
            let to_frames = |ms: f64| (ms * DISK_HZ as f64 / 1000.0) as usize;
            let (early, late) = (to_frames(self.early_ms), to_frames(self.late_ms));
            // Uma amostra por ms de análise.
            for (j, s) in samples.iter().enumerate().step_by(16) {
                if s.abs() <= 0.05 {
                    continue;
                }
                self.checked.fetch_add(1, Ordering::Relaxed);
                let t_ms = stream_ms as f64 + j as f64 * 1000.0 / ANALYSIS_HZ as f64;
                let center = (t_ms * DISK_HZ as f64 / 1000.0) as usize;
                // A amostra precisa estar no arquivo; a janela só cobre o que já está nele.
                let (lo, hi) = (
                    center.saturating_sub(early),
                    (center + late).min(disk.len()),
                );
                if center >= disk.len() || real[hi] == real[lo] {
                    self.violations.lock().unwrap().push(format!(
                        "{channel:?} em {t_ms:.1} ms: disco tem {} frames, real na janela: {}",
                        disk.len(),
                        real[hi] - real[lo.min(hi)]
                    ));
                    return;
                }
            }
        }
    }

    fn assert_analysis_content_is_on_disk(
        label: &str,
        mic: &Lane,
        system: &Lane,
        (early_ms, late_ms): (f64, f64),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let checked = Arc::new(AtomicU64::new(0));
        let violations = Arc::new(Mutex::new(Vec::new()));
        let sink = ContentProbeSink {
            dir: dir.path().to_path_buf(),
            early_ms,
            late_ms,
            checked: Arc::clone(&checked),
            violations: Arc::clone(&violations),
        };
        let probe_dir = dir.path().to_path_buf();
        let (report, _) = run_timeline_with(mic, system, Box::new(sink), |cfg| {
            cfg.session_dir = probe_dir;
        });
        let violations = violations.lock().unwrap();
        println!(
            "{label}: {} amostras conferidas, {} violações; padded_frames {}",
            checked.load(Ordering::Relaxed),
            violations.len(),
            report.padded_frames
        );
        assert!(
            checked.load(Ordering::Relaxed) > 1_000,
            "{label}: nada conferido"
        );
        assert!(violations.is_empty(), "{label}: {violations:#?}");
    }

    /// Bloqueante da revisão da T31 (AGENTS.md §3, pelo conteúdo): uma trilha com taxa ≠ 48 kHz
    /// que para no meio ainda tem frames reais no reamostrador do disco. O silêncio da parada
    /// não pode entrar no disco antes deles enquanto a análise já os recebeu.
    #[test]
    fn analysis_content_of_a_stalled_44k1_system_track_is_already_on_disk() {
        // Sistema a 44,1 kHz estéreo parando aos 4.990 ms: 882 frames reais (20 ms) presos no
        // reamostrador 44,1 → 48 kHz na hora da parada.
        let mic = Lane::new(0, 8_000, &[]);
        let system = Lane::new(0, 8_000, &[])
            .stalled(4_990, 6_990)
            .format(44_100, 2);
        assert_analysis_content_is_on_disk("sistema 44,1 kHz parado", &mic, &system, (8.0, 8.0));
    }

    /// O mesmo com um mic HFP a 16 kHz parando aos 4.990 ms: 992 frames reais (62 ms) presos no
    /// reamostrador 16 → 48 kHz.
    #[test]
    fn analysis_content_of_a_stalled_16k_mic_track_is_already_on_disk() {
        let mic = Lane::new(0, 8_000, &[])
            .stalled(4_990, 6_990)
            .format(16_000, 1);
        let system = Lane::new(0, 8_000, &[]);
        // O reamostrador 16 → 48 kHz do disco atrasa o conteúdo em relação à análise
        // (passthrough): o áudio real pode estar até 85 ms depois no arquivo. A parada antiga
        // deixava ~2 s de silêncio ali, bem além da janela.
        assert_analysis_content_is_on_disk("mic 16 kHz parado", &mic, &system, (25.0, 85.0));
    }

    /// Sink preso no 1º bloco até o teste soltar (o extremo de um sink lento); conta os frames
    /// recebidos por trilha.
    struct GateSink {
        entered: mpsc::Sender<()>,
        release: Option<Receiver<()>>,
        frames: Arc<Mutex<[u64; 2]>>,
    }

    impl AnalysisSink for GateSink {
        fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], _: u64) {
            if let Some(release) = self.release.take() {
                let _ = self.entered.send(());
                let _ = release.recv();
            }
            self.frames.lock().unwrap()[slot(channel)] += samples.len() as u64;
        }
    }

    /// Item 2 da revisão da T31: com o sistema parado, o silêncio de alinhamento dele vai para
    /// a fila da análise. Com o sink lento (aqui, preso), esses zeros não podem ocupar a vaga do
    /// mic: cada trilha tem o seu teto (`analysis_queue_ms`, 5 s). Com o teto único de antes
    /// (5 s × 2 trilhas), 8 s de zeros do sistema deixavam só 2 s para o mic.
    #[test]
    fn stalled_system_silence_never_takes_the_mic_analysis_budget() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path(), CaptureMode::MeetingDualTrack);
        cfg.analysis_drain_timeout = Duration::from_secs(10);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let frames = Arc::new(Mutex::new([0u64; 2]));
        let sink = GateSink {
            entered: entered_tx,
            release: Some(release_rx),
            frames: Arc::clone(&frames),
        };
        let mut analysis = Analysis::spawn(Box::new(sink), &cfg, None).unwrap();
        let block = |channel, ms: u64| AnalysisBlock {
            channel,
            samples: vec![0.0; (ms * ANALYSIS_HZ / 1000) as usize],
            stream_ms: 0,
            held: DelayStats::default(),
            sent_at: Instant::now(),
        };

        // O sink pega o 1º bloco e trava: a partir daqui, tudo fica na fila.
        analysis.send(block(AudioChannelSource::SystemAudio, 10), None);
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // 8 s de silêncio do sistema parado chegam primeiro; depois, 5 s do mic.
        for _ in 0..80 {
            analysis.send(block(AudioChannelSource::SystemAudio, 100), None);
        }
        for _ in 0..50 {
            analysis.send(block(AudioChannelSource::LocalMic, 100), None);
        }
        release_tx.send(()).unwrap();
        let summary = analysis.close(Instant::now() + Duration::from_secs(10));

        let frames = *frames.lock().unwrap();
        assert_eq!(
            frames[0],
            5 * ANALYSIS_HZ,
            "o mic recebe os 5 s inteiros: os zeros do sistema não tomam a vaga dele"
        );
        assert_eq!(
            frames[1],
            160 + 5 * ANALYSIS_HZ,
            "o sistema fica no teto dele"
        );
        assert_eq!(summary.dropped_ms, 3_000, "só o excesso do próprio sistema");
        assert_eq!(summary.disabled, None);
    }

    /// Item 3 da revisão da T31: o `T0` já foi fixado pelo mic quando chega o 1º pacote do
    /// sistema, com `host_time_ns` 20 ms **anterior** a `T0` (entrega atrasada). O sistema começa
    /// em `T0`, deslocado 20 ms para depois, sem perder áudio; o mic fica exato.
    #[test]
    fn first_packet_older_than_an_already_fixed_t0_starts_at_t0_without_loss() {
        let mic = Lane::new(100, 4_000, &[1_000, 3_000]);
        let system = Lane::new(80, 4_000, &[2_000, 3_500]).held_until(300);
        let out = run_timeline(&mic, &system);
        let t0 = 100.0;
        let expect = |markers: &[u64], shift: f64| -> Vec<f64> {
            markers.iter().map(|&m| m as f64 - t0 + shift).collect()
        };
        let cases = [
            (0, AudioChannelSource::LocalMic, expect(&mic.markers, 0.0)),
            (
                1,
                AudioChannelSource::SystemAudio,
                expect(&system.markers, 20.0),
            ),
        ];
        for (idx, channel, expected) in cases {
            for (what, got) in [
                ("WAV", wav_edges(&out, idx)),
                ("sink", analysis_edges(&out, channel)),
            ] {
                assert_eq!(got.len(), expected.len(), "{channel:?} {what}: {got:?}");
                for (g, e) in got.iter().zip(&expected) {
                    assert!(
                        (g - e).abs() <= POSITION_TOLERANCE_MS,
                        "{channel:?} {what}: {got:?} ≠ {expected:?}"
                    );
                }
            }
        }
        // Nada do sistema se perdeu: 3,92 s de áudio, todo no arquivo depois de `T0`.
        assert_eq!(out.report.system_frames_received, 3_920 * 48);
        assert_eq!(out.report.gap_filled_ms, 0);
        let wav_ms = out.wav[0].len() as f64 * 1000.0 / DISK_HZ as f64;
        assert!(
            (wav_ms - 3_920.0).abs() <= DURATION_TOLERANCE_MS,
            "{wav_ms}"
        );
    }

    /// Roda um cenário com os anéis **cheios antes de o worker existir** (a ingestão atrasada,
    /// por exemplo com I/O lento num volume externo): todos os pacotes já estão no anel quando
    /// a ingestão lê o primeiro.
    fn run_prefilled(mic: &Lane, system: &Lane) -> TimelineOutcome {
        let dir = tempfile::tempdir().unwrap();
        let (mut mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (mut sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let end = mic.end_ms.max(system.end_ms);
        for t in (0..end).step_by(10) {
            for (lane, p) in [(mic, &mut mic_p), (system, &mut sys_p)] {
                for tt in lane.due(t) {
                    let host_ns = HOST_BASE_NS + tt * MS_NS;
                    p.push_interleaved(lane.rate_hz, lane.channels, &lane.block(tt), host_ns);
                }
            }
        }
        // Cabe tudo nos anéis: o cenário depende de nenhum pacote ter sido descartado.
        assert!(mic_p.free_packets() > 0 && sys_p.free_packets() > 0);
        let log: TimelineLog = Arc::default();
        let sink = TimelineSink {
            blocks: Arc::clone(&log),
        };
        let cfg = config(dir.path(), CaptureMode::MeetingDualTrack);
        let session_dir = cfg.session_dir.clone();
        let worker = AudioIngestWorker::spawn(
            cfg,
            IngestInputs {
                mic: Some(mic_c),
                system: Some(sys_c),
            },
            Box::new(sink),
            None,
        )
        .unwrap();
        drop(mic_p);
        drop(sys_p);
        let report = worker.stop().unwrap();
        let wav = read_stereo_wav(&session_dir.join(FINAL_FILE)).unwrap();
        let blocks = std::mem::take(&mut *log.lock().unwrap());
        TimelineOutcome {
            report,
            wav,
            blocks,
        }
    }

    /// Revisão da T38: o mic para de 1.000 a 4.000 ms (lacuna de 3 s) e o sistema é contínuo,
    /// com **todos** os pacotes já nos anéis. O silêncio de alinhamento só pode valer para uma
    /// trilha sem pacotes por ler: o sistema ainda tem 3,5 s no anel quando o mic preenche a
    /// lacuna, e o silêncio posto nele nessa hora deslocava o áudio real para sempre (WAV de
    /// 6.000 ms, marcador do sistema em 4.500 ms em vez de 3.000).
    #[test]
    fn ring_backlog_on_the_other_track_is_never_padded_while_a_gap_is_filled() {
        let mic = Lane::new(0, 4_500, &[500, 4_200]).stalled(1_000, 4_000);
        let system = Lane::new(0, 4_500, &[3_000]);
        let out = run_prefilled(&mic, &system);
        assert_timeline("anéis cheios, mic com lacuna de 3 s", &mic, &system, &out);
        assert_eq!(
            out.report.padded_frames, 0,
            "nenhum silêncio de alinhamento: o sistema nunca parou"
        );
        assert_eq!(out.report.gap_filled_ms, 3_000);

        // O espelho: o sistema é quem para (a 44,1 kHz) e o mic é contínuo e está no anel.
        let mic = Lane::new(0, 4_500, &[3_000]);
        let system = Lane::new(0, 4_500, &[500, 4_200])
            .stalled(1_000, 4_000)
            .format(44_100, 2);
        let out = run_prefilled(&mic, &system);
        assert_timeline("espelho: sistema com lacuna de 3 s", &mic, &system, &out);
        assert_eq!(out.report.padded_frames, 0);
        assert_eq!(out.report.gap_filled_ms, 3_000);
    }

    /// As duas trilhas com lacuna e os anéis cheios: cada uma preenche a sua (a contabilidade
    /// do relatório é a de sempre: `gap_filled_ms` soma as duas, sem `padded_frames`), mesmo
    /// com a lacuna paga em pedaços intercalados.
    #[test]
    fn both_tracks_gap_with_full_rings_fill_their_own_gaps() {
        let mic = Lane::new(0, 8_000, &[500, 7_000]).stalled(1_000, 6_000);
        let system = Lane::new(0, 8_000, &[500, 7_000]).stalled(1_000, 6_000);
        let out = run_prefilled(&mic, &system);
        assert_timeline("duas lacunas de 5 s, anéis cheios", &mic, &system, &out);
        assert_eq!(out.report.padded_frames, 0);
        assert_eq!(out.report.gap_filled_ms, 10_000);
    }

    // ---- T38: lacuna longa em pedaços ----------------------------------------------------

    /// Acha os marcadores pelo `stream_ms` sem guardar o áudio (20 min de silêncio de análise
    /// não cabem num `Vec` de teste) e confere que cada trilha chega sem buracos.
    struct EdgeSink {
        dir: PathBuf,
        disk_channels: u64,
        prev: [f32; 2],
        next_ms: [Option<f64>; 2],
        edges: Arc<Mutex<[Vec<f64>; 2]>>,
        delivered: Arc<Mutex<[u64; 2]>>,
        stats: Arc<EdgeStats>,
    }

    /// O que o [`EdgeSink`] viu, lido pelo teste depois da sessão.
    #[derive(Default)]
    struct EdgeStats {
        /// Miolo da lacuna (ms): sem as pontas, onde o produtor de teste, mais rápido que o
        /// tempo real, entrega o áudio de antes e de depois em rajada.
        gap_window_ms: (f64, f64),
        /// Trechos fora de ordem ou com buraco no `stream_ms` (análise descartada).
        jumps: AtomicU64,
        /// Maior bloco entregue ao sink que cobre algum trecho de `gap_window_ms`, em frames de
        /// análise. Antes da T38 era um bloco só com a lacuna inteira.
        max_gap_block: AtomicU64,
        /// Blocos entregues antes de o arquivo cobri-los (AGENTS.md §3).
        ahead_of_disk: AtomicU64,
    }

    impl AnalysisSink for EdgeSink {
        fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], stream_ms: u64) {
            let i = slot(channel);
            let at = |j: usize| stream_ms as f64 + j as f64 * 1000.0 / ANALYSIS_HZ as f64;
            if let Some(expected) = self.next_ms[i] {
                if (at(0) - expected).abs() > 1.0 {
                    self.stats.jumps.fetch_add(1, Ordering::Relaxed);
                }
            }
            self.next_ms[i] = Some(at(samples.len()));
            // Blocos que cobrem algum trecho do miolo da lacuna.
            let (gap_from, gap_to) = self.stats.gap_window_ms;
            if at(0) < gap_to && at(samples.len()) > gap_from {
                self.stats
                    .max_gap_block
                    .fetch_max(samples.len() as u64, Ordering::Relaxed);
            }
            let mut found = Vec::new();
            for (j, &s) in samples.iter().enumerate() {
                if self.prev[i] < 0.6 && s >= 0.6 {
                    found.push(at(j));
                }
                self.prev[i] = s;
            }
            self.edges.lock().unwrap()[i].extend(found);
            let mut delivered = self.delivered.lock().unwrap();
            delivered[i] += samples.len() as u64;
            // O arquivo já tem o que a análise acabou de receber (o gravador vem antes).
            let on_disk = frames_on_disk(&self.dir, self.disk_channels);
            if delivered[i] * DISK_HZ > on_disk * ANALYSIS_HZ {
                self.stats.ahead_of_disk.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Um WAV de 16 bits grande demais para ler inteiro (20 min estéreo = 230 MB): lê só janelas.
    struct BigWav {
        file: std::fs::File,
        channels: usize,
        frames: u64,
    }

    impl BigWav {
        fn open(path: &Path, channels: usize) -> Self {
            let file = std::fs::File::open(path).unwrap();
            let frames = file.metadata().unwrap().len().saturating_sub(44) / (2 * channels as u64);
            Self {
                file,
                channels,
                frames,
            }
        }

        /// Cada canal de `[from_ms, to_ms)`.
        fn window(&mut self, from_ms: u64, to_ms: u64) -> Vec<Vec<f32>> {
            use std::io::{Read, Seek, SeekFrom};
            let frame_bytes = 2 * self.channels as u64;
            let first = from_ms * DISK_HZ / 1000;
            let last = (to_ms * DISK_HZ / 1000).min(self.frames);
            let mut bytes = vec![0u8; (last.saturating_sub(first) * frame_bytes) as usize];
            self.file
                .seek(SeekFrom::Start(44 + first * frame_bytes))
                .unwrap();
            self.file.read_exact(&mut bytes).unwrap();
            let mut out = vec![Vec::new(); self.channels];
            for (i, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
                out[i % self.channels]
                    .push(f32::from(i16::from_le_bytes(*pair)) / f32::from(i16::MAX));
            }
            out
        }

        /// Marcadores (instantes em ms) que sobem acima de 0,6 em `[from_ms, to_ms)`, por canal.
        /// A janela precisa começar fora de um marcador.
        fn edges(&mut self, from_ms: u64, to_ms: u64) -> Vec<Vec<f64>> {
            self.window(from_ms, to_ms)
                .iter()
                .map(|channel| {
                    rising_edges(
                        channel.iter().enumerate().map(|(i, &s)| {
                            (from_ms as f64 + i as f64 * 1000.0 / DISK_HZ as f64, s)
                        }),
                    )
                })
                .collect()
        }
    }

    /// Teto do pico de amostras paradas na ingestão numa lacuna longa: 10 s de áudio do disco das
    /// duas trilhas (3,7 MiB). Antes da T38 o silêncio da lacuna inteira ficava parado de uma
    /// vez, e o pico crescia com a duração dela (20 min: 588 MiB).
    const LONG_GAP_PENDING_CEILING: u64 = 10 * DISK_HZ * 2;

    /// Maior bloco que o sink pode receber durante uma lacuna longa: ~1 s de silêncio mais o
    /// que um pacote e um bloco do reamostrador somam. Antes da T38 era a lacuna inteira.
    const LONG_GAP_MAX_BLOCK: u64 = 2 * ANALYSIS_HZ;

    /// Uma sessão com uma lacuna longa (as trilhas param e voltam) e o que ela deixou.
    struct LongGapRun {
        report: IngestReport,
        wav: BigWav,
        edges: [Vec<f64>; 2],
        delivered: [u64; 2],
        stats: Arc<EdgeStats>,
        _dir: tempfile::TempDir,
    }

    /// Roda `mic` e/ou `system` (relógio de host sintético, sem esperar o relógio de parede). Os
    /// pacotes saem o mais rápido que a ingestão lê; o produtor espera vaga no anel, então nada
    /// se perde. A fila da análise não tem o teto padrão de 5 s: o teste é sobre a memória da
    /// ingestão, e uma máquina carregada não pode descartar silêncio e atrapalhar a conta.
    fn run_long_gap(
        mic: Option<&Lane>,
        system: Option<&Lane>,
        gap_window_ms: (u64, u64),
    ) -> LongGapRun {
        let dir = tempfile::tempdir().unwrap();
        let mode = if mic.is_some() && system.is_some() {
            CaptureMode::MeetingDualTrack
        } else {
            CaptureMode::MicOnly
        };
        let channels = if mode == CaptureMode::MeetingDualTrack {
            2
        } else {
            1
        };
        let end_ms = mic.iter().chain(&system).map(|l| l.end_ms).max().unwrap();
        let mut cfg = config(dir.path(), mode);
        cfg.analysis_queue_ms = end_ms + 60_000;
        let edges: Arc<Mutex<[Vec<f64>; 2]>> = Arc::default();
        let delivered = Arc::new(Mutex::new([0u64; 2]));
        let stats = Arc::new(EdgeStats {
            gap_window_ms: (gap_window_ms.0 as f64, gap_window_ms.1 as f64),
            ..EdgeStats::default()
        });
        let sink = EdgeSink {
            dir: dir.path().to_path_buf(),
            disk_channels: channels,
            prev: [0.0; 2],
            next_ms: [None; 2],
            edges: Arc::clone(&edges),
            delivered: Arc::clone(&delivered),
            stats: Arc::clone(&stats),
        };
        let (mut mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (mut sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let worker = AudioIngestWorker::spawn(
            cfg,
            IngestInputs {
                mic: mic.map(|_| mic_c),
                system: system.map(|_| sys_c),
            },
            Box::new(sink),
            None,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(180);
        for t in (0..end_ms).step_by(10) {
            for (lane, p) in [(mic, &mut mic_p), (system, &mut sys_p)] {
                let Some(lane) = lane else { continue };
                for tt in lane.due(t) {
                    while p.free_packets() == 0 {
                        assert!(Instant::now() < deadline, "a ingestão parou de ler o anel");
                        std::thread::sleep(Duration::from_micros(200));
                    }
                    let host_ns = HOST_BASE_NS + tt * MS_NS;
                    p.push_interleaved(lane.rate_hz, lane.channels, &lane.block(tt), host_ns);
                }
            }
        }
        drop(mic_p);
        drop(sys_p);
        let report = worker.stop().unwrap();
        let wav = BigWav::open(&dir.path().join(FINAL_FILE), channels as usize);
        let edges = std::mem::take(&mut *edges.lock().unwrap());
        let delivered = *delivered.lock().unwrap();
        LongGapRun {
            report,
            wav,
            edges,
            delivered,
            stats,
            _dir: dir,
        }
    }

    impl LongGapRun {
        /// Confere o que a T38 promete para qualquer lacuna longa: arquivo e análise na linha do
        /// tempo do relógio, sem perda, com a memória da ingestão limitada.
        fn assert_timeline_and_memory(&mut self, label: &str, end_ms: u64, markers: &[u64]) {
            let report = &self.report;
            let wav_ms = self.wav.frames as f64 * 1000.0 / DISK_HZ as f64;
            let expected: Vec<f64> = markers.iter().map(|&m| m as f64).collect();
            let mut wav_edges = vec![Vec::new(); self.wav.channels];
            for &m in markers {
                // Janela de 400 ms que começa 100 ms antes do marcador (de 50 ms).
                for (all, mut found) in wav_edges.iter_mut().zip(self.wav.edges(m - 100, m + 300)) {
                    all.append(&mut found);
                }
            }
            println!(
                "{label}: pico pendente {} amostras ({:.2} MiB); maior bloco da análise {} frames; \
                 WAV {wav_ms:.1} ms (relógio {end_ms} ms); sink {:?}; WAV {wav_edges:?}; \
                 saltos no stream_ms {}; padded_frames {}; gap_filled_ms {}",
                report.pending_peak_samples,
                report.pending_peak_samples as f64 * 4.0 / (1024.0 * 1024.0),
                self.stats.max_gap_block.load(Ordering::Relaxed),
                self.edges,
                self.stats.jumps.load(Ordering::Relaxed),
                report.padded_frames,
                report.gap_filled_ms,
            );
            // O WAV tem a duração do relógio (±50 ms) e cada marcador no lugar dele.
            assert!(
                (wav_ms - end_ms as f64).abs() <= DURATION_TOLERANCE_MS,
                "{label}: WAV {wav_ms:.1} ms ≠ relógio {end_ms} ms"
            );
            let mut got_edges = vec![("sink mic", &self.edges[0])];
            if self.wav.channels == 2 {
                got_edges.push(("sink sistema", &self.edges[1]));
            }
            for (ch, edges) in wav_edges.iter().enumerate() {
                got_edges.push((["WAV mic", "WAV sistema"][ch], edges));
            }
            for (what, got) in got_edges {
                assert_eq!(got.len(), expected.len(), "{label}, {what}: {got:?}");
                for (g, e) in got.iter().zip(&expected) {
                    assert!(
                        (g - e).abs() <= POSITION_TOLERANCE_MS,
                        "{label}, {what}: {got:?} ≠ {expected:?}"
                    );
                }
            }
            // A análise recebeu a lacuna inteira, sem buracos, na mesma linha do tempo.
            for (ch, frames) in self.delivered.iter().enumerate().take(self.wav.channels) {
                let analysis_ms = *frames as f64 * 1000.0 / ANALYSIS_HZ as f64;
                assert!(
                    (analysis_ms - end_ms as f64).abs() <= POSITION_TOLERANCE_MS,
                    "{label}: análise do canal {ch}: {analysis_ms:.1} ms ≠ relógio {end_ms} ms"
                );
            }
            assert_eq!(self.stats.jumps.load(Ordering::Relaxed), 0, "{label}");
            assert_eq!(
                self.stats.ahead_of_disk.load(Ordering::Relaxed),
                0,
                "{label}"
            );
            assert_eq!(report.analysis_dropped_ms, 0, "{label}");
            assert_eq!(report.dropped_frames, 0, "{label}");
            assert_eq!(report.analysis_disabled, None, "{label}");
            // O ponto da T38: o silêncio entra e sai em pedaços, em vez de ficar inteiro parado.
            assert!(
                report.pending_peak_samples <= LONG_GAP_PENDING_CEILING,
                "{label}: pico de {} amostras ({:.1} MiB) paradas na ingestão; teto {}",
                report.pending_peak_samples,
                report.pending_peak_samples as f64 * 4.0 / (1024.0 * 1024.0),
                LONG_GAP_PENDING_CEILING
            );
            let biggest = self.stats.max_gap_block.load(Ordering::Relaxed);
            assert!(
                biggest > 0 && biggest <= LONG_GAP_MAX_BLOCK,
                "{label}: bloco de {biggest} frames de análise no miolo da lacuna (teto \
                 {LONG_GAP_MAX_BLOCK}, e 0 seria o sink sem ver a lacuna)"
            );
        }
    }

    /// Critério 1 da T38: as duas trilhas (mic 48 kHz, sistema 44,1 kHz estéreo) param juntas
    /// por 10 min de relógio sintético (suspensão do Mac, troca de dispositivo) e voltam. O
    /// silêncio da lacuna vai para o `.wav.part` e para a análise em pedaços de ~1 s.
    ///
    /// 10 min, e não 20: são ~1.200 blocos de análise, bem abaixo do teto do canal
    /// (`ANALYSIS_QUEUE_MAX_BLOCKS` = 4.096), então uma máquina lenta não descarta análise e
    /// estraga a conta. Medido com 20 min (mesma lógica): pico de 1,34 MiB contra 588 MiB antes.
    #[test]
    fn long_gap_is_written_between_chunks_with_bounded_pending_memory() {
        const GAP_MS: u64 = 10 * 60 * 1_000;
        const BEFORE_MS: u64 = 2_000;
        let end_ms = BEFORE_MS + GAP_MS + 2_000;
        let markers = [1_000, BEFORE_MS + GAP_MS + 1_000];
        let mic = Lane::new(0, end_ms, &markers).stalled(BEFORE_MS, BEFORE_MS + GAP_MS);
        let system = Lane::new(0, end_ms, &markers)
            .stalled(BEFORE_MS, BEFORE_MS + GAP_MS)
            .format(44_100, 2);
        let window = (BEFORE_MS + 5_000, BEFORE_MS + GAP_MS - 5_000);
        let mut run = run_long_gap(Some(&mic), Some(&system), window);
        run.assert_timeline_and_memory("2 trilhas, 10 min", end_ms, &markers);
        // Contabilidade do relatório: cada trilha preenche a própria lacuna (`gap_filled_ms`
        // soma as duas) e nenhuma recebe silêncio de alinhamento.
        assert_eq!(run.report.gap_filled_ms, 2 * GAP_MS);
        assert_eq!(run.report.padded_frames, 0);
        // No meio da lacuna o arquivo é só silêncio, nos dois canais.
        for at in (BEFORE_MS + 5_000..BEFORE_MS + GAP_MS - 5_000).step_by(30_000) {
            let window = run.wav.window(at, at + 20);
            assert!(
                window.iter().flatten().all(|s| s.abs() < 0.001),
                "o arquivo não é silêncio aos {at} ms"
            );
        }
    }

    /// O mesmo no mono (só o mic, 44,1 kHz): o caminho do disco não tem alinhador, e o silêncio
    /// ainda sai em pedaços.
    #[test]
    fn long_gap_in_a_mono_session_is_written_between_chunks_too() {
        const GAP_MS: u64 = 10 * 60 * 1_000;
        let end_ms = 2_000 + GAP_MS + 2_000;
        let markers = [1_000, 2_000 + GAP_MS + 1_000];
        let mic = Lane::new(0, end_ms, &markers)
            .stalled(2_000, 2_000 + GAP_MS)
            .format(44_100, 1);
        let mut run = run_long_gap(Some(&mic), None, (7_000, GAP_MS - 3_000));
        run.assert_timeline_and_memory("mic 44,1 kHz, 10 min", end_ms, &markers);
    }

    /// As duas trilhas param por 10 min e o sistema (16 kHz) volta 300 ms antes do mic: a que
    /// volta primeiro preenche a lacuna dela enquanto a outra recebe silêncio de alinhamento
    /// (em pedaços também), e as duas terminam na linha do tempo do relógio.
    #[test]
    fn long_gap_where_the_system_track_returns_before_the_mic_keeps_both_on_the_clock() {
        const GAP_MS: u64 = 10 * 60 * 1_000;
        let end_ms = 2_000 + GAP_MS + 2_000;
        let markers = [1_000, 2_000 + GAP_MS + 1_000];
        let mic = Lane::new(0, end_ms, &markers).stalled(2_000, 2_000 + GAP_MS + 300);
        let system = Lane::new(0, end_ms, &markers)
            .stalled(2_000, 2_000 + GAP_MS)
            .format(16_000, 1);
        let mut run = run_long_gap(Some(&mic), Some(&system), (7_000, GAP_MS - 3_000));
        run.assert_timeline_and_memory("mic volta 300 ms depois, 10 min", end_ms, &markers);
        // Cada uma preenche a própria lacuna (a do mic tem 300 ms a mais); sem alinhamento.
        assert_eq!(run.report.gap_filled_ms, 2 * GAP_MS + 300);
        assert_eq!(run.report.padded_frames, 0);
    }

    /// Empurra `ms` de áudio constante (mono, 48 kHz, blocos de 10 ms) a partir de `start_ms`.
    fn push_level(p: &mut PcmProducer, start_ms: u64, ms: u64, level: f32) {
        let block = [level; 480];
        for at in (start_ms..start_ms + ms).step_by(10) {
            while p.free_packets() == 0 {
                std::thread::sleep(Duration::from_micros(200));
            }
            p.push_interleaved(48_000, 1, &block, HOST_BASE_NS + at * MS_NS);
        }
    }

    fn silence_warnings(
        next_event: impl FnMut() -> Option<CoreEvent>,
    ) -> Vec<(AudioChannelSource, String)> {
        std::iter::from_fn(next_event)
            .filter_map(|ev| match ev {
                CoreEvent::AudioSilenceWarning {
                    channel, message, ..
                } => Some((channel, message)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn system_zeroed_mid_session_warns_once_per_run_and_keeps_recording() {
        let dir = tempfile::tempdir().unwrap();
        let bus = EventBus::new(16);
        let mut rx = bus.subscribe();
        let (mut mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (mut sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let (sink, log) = DiskProbeSink::boxed(dir.path(), 2);
        let worker = AudioIngestWorker::spawn(
            config(dir.path(), CaptureMode::MeetingDualTrack),
            IngestInputs {
                mic: Some(mic_c),
                system: Some(sys_c),
            },
            sink,
            Some(bus),
        )
        .unwrap();

        // Sistema: 3 s de som, 15 s de zeros, 1 s de som, 11 s de zeros. Mic sempre com som.
        for ms in (0..30_000).step_by(10) {
            push_level(&mut mic_p, ms, 10, 0.3);
            let playing = ms < 3_000 || (18_000..19_000).contains(&ms);
            push_level(&mut sys_p, ms, 10, if playing { 0.2 } else { 0.0 });
        }
        drop(mic_p);
        drop(sys_p);
        let report = worker.stop().unwrap();

        assert_eq!(
            report.silence_alerts,
            vec![AudioChannelSource::SystemAudio; 2]
        );
        let warnings = silence_warnings(|| rx.try_recv().ok());
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        for (channel, message) in &warnings {
            assert_eq!(*channel, AudioChannelSource::SystemAudio);
            assert!(message.contains("vídeo pausado"), "{message}");
            assert!(!message.contains("permissão"), "{message}");
        }
        assert_eq!(report.recording.frames, 30 * DISK_HZ);
        assert_eq!(report.dropped_frames, 0);
        assert_disk_before_analysis(&log.lock().unwrap());
    }

    #[test]
    fn mic_zeroed_mid_session_warns_about_mute_or_device() {
        let dir = tempfile::tempdir().unwrap();
        let bus = EventBus::new(16);
        let mut rx = bus.subscribe();
        let (mut mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let worker = AudioIngestWorker::spawn(
            config(dir.path(), CaptureMode::MicOnly),
            IngestInputs {
                mic: Some(mic_c),
                system: None,
            },
            Box::new(NullAnalysisSink),
            Some(bus),
        )
        .unwrap();
        push_level(&mut mic_p, 0, 1_000, 0.3);
        push_level(&mut mic_p, 1_000, 12_000, 0.0);
        drop(mic_p);
        let report = worker.stop().unwrap();

        assert_eq!(report.silence_alerts, vec![AudioChannelSource::LocalMic]);
        let warnings = silence_warnings(|| rx.try_recv().ok());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].1.contains("mudo"), "{}", warnings[0].1);
        assert!(warnings[0].1.contains("dispositivo"), "{}", warnings[0].1);
    }

    /// Sistema com 1 s de som, 6 s de zeros, 20 s sem pacotes (a ingestão insere o silêncio) e
    /// `zeros_after_ms` de zeros recebidos.
    fn alerts_around_a_gap(zeros_after_ms: u64) -> IngestReport {
        let dir = tempfile::tempdir().unwrap();
        let (mut sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
        let worker = AudioIngestWorker::spawn(
            config(dir.path(), CaptureMode::MeetingDualTrack),
            IngestInputs {
                mic: None,
                system: Some(sys_c),
            },
            Box::new(NullAnalysisSink),
            None,
        )
        .unwrap();
        push_level(&mut sys_p, 0, 1_000, 0.2);
        push_level(&mut sys_p, 1_000, 6_000, 0.0);
        push_level(&mut sys_p, 27_000, zeros_after_ms, 0.0);
        drop(sys_p);
        let report = worker.stop().unwrap();
        assert_eq!(report.gap_filled_ms, 20_000);
        report
    }

    #[test]
    fn gap_silence_inserted_by_ingestion_does_not_count_towards_the_warning() {
        // 6 + 3 s de zeros recebidos: os 20 s da lacuna não completam a janela.
        assert!(alerts_around_a_gap(3_000).silence_alerts.is_empty());
        // 6 + 4 s: a lacuna também não zera a contagem.
        assert_eq!(
            alerts_around_a_gap(4_000).silence_alerts,
            vec![AudioChannelSource::SystemAudio]
        );
    }
}
