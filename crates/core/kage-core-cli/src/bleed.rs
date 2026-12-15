//! "Bleed gate": descarta falas do microfone que são só o vazamento do alto-falante (RFC 02 §5.2).
//!
//! Sem fone, o mic capta o áudio do sistema que sai pelos alto-falantes, e a fala remota aparecia
//! também como "Você". O gate compara a energia do mic com a do sistema **no relógio de stream**
//! (posição de cada amostra desde o início da trilha, a mesma do `AnalysisSink`), janela a janela,
//! e decide por fala inteira (o que o VAD do mic delimitou).
//!
//! ## Algoritmo
//!
//! 1. **Janelas de energia.** Cada canal vira uma sequência de RMS em janelas fixas de
//!    [`BleedGateConfig::window_ms`] (40 ms, como na RFC 02), posicionadas pelo `stream_ms`.
//! 2. **Referência do sistema com histerese.** Para a janela `w` do mic, a referência é o **maior**
//!    RMS do sistema entre `w − lookback_ms` e `w + lookahead_ms`. O `lookback` (300 ms) cobre o
//!    atraso do alto-falante até o mic e a cauda de reverberação: o sistema continua "ativo" por
//!    300 ms depois de silenciar. O `lookahead` (80 ms) cobre a diferença de relógio entre as trilhas.
//! 3. **Classificação da janela do mic.**
//!    - *quieta*: `mic_rms < mic_floor_rms` (−50 dBFS), não conta;
//!    - *vazamento*: o sistema está ativo (`referência ≥ system_active_rms`, −50 dBFS) **e**
//!      `mic_rms / referência < ratio_threshold` (0,25);
//!    - *voz própria*: o resto (sistema calado, ou mic alto o bastante, ou fala simultânea real).
//! 4. **Decisão por fala, com histerese.** A fala passa assim que acumular `min_own_speech_ms`
//!    (240 ms) de janelas de voz própria; nesse momento ela é liberada ao reconhecedor e segue ao
//!    vivo. Se terminar sem isso, é descartada quando teve alguma janela de vazamento, e passa
//!    (inteira, na fila) quando não teve nenhuma (fala curta com o sistema calado).
//!
//! Na dúvida a fala passa: perder uma fala real custa mais que deixar escapar um eco.
//!
//! **Espera pelo sistema.** O áudio do mic pode chegar antes do áudio do sistema do mesmo instante.
//! As janelas do mic só são classificadas quando o sistema cobre `janela + lookahead`. Se o
//! sistema ficar mais de `max_wait_ms` (3 s) atrás do mic (trilha parada), o trecho que falta conta
//! como sistema calado: a decisão nunca espera para sempre. A folga é larga de propósito: a
//! ingestão drena cada anel por vez, e depois de um engasgo o mic pode chegar segundos à frente
//! do sistema; contar esse trecho como calado deixaria o eco passar como voz própria.
//!
//! A lógica é pura (sem relógio de parede, sem threads): [`BleedGate`] guarda as energias e julga
//! um intervalo; [`MicBleedFilter`] fica entre o segmentador do mic e o reconhecedor e devolve as
//! ações ([`GateAction`]) que o chamador aplica.

use std::collections::VecDeque;

use kage_core_bus::AudioChannelSource;
use kage_core_vad::{SegmentEvent, VadSpeechChunk};

/// Parâmetros do bleed gate. Os padrões seguem a RFC 02 (razão 0,25 em janelas de 40 ms).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BleedGateConfig {
    /// Tamanho da janela de energia.
    pub window_ms: u64,
    /// Abaixo desta razão `mic_rms / sistema_rms`, com o sistema ativo, a janela é vazamento.
    pub ratio_threshold: f32,
    /// RMS a partir do qual o sistema conta como ativo (−50 dBFS).
    pub system_active_rms: f32,
    /// RMS abaixo do qual a janela do mic é silêncio e não conta (−50 dBFS).
    pub mic_floor_rms: f32,
    /// Quanto do passado do sistema vale para uma janela do mic (atraso do alto-falante + cauda).
    pub lookback_ms: u64,
    /// Quanto do futuro do sistema vale (diferença de relógio entre as trilhas).
    pub lookahead_ms: u64,
    /// Voz própria acumulada que libera a fala (histerese da decisão).
    pub min_own_speech_ms: u64,
    /// Atraso máximo do sistema em relação ao mic antes de o trecho faltante contar como calado.
    pub max_wait_ms: u64,
}

impl Default for BleedGateConfig {
    fn default() -> Self {
        Self {
            window_ms: 40,
            ratio_threshold: DEFAULT_RATIO,
            system_active_rms: DBFS_MINUS_50,
            mic_floor_rms: DBFS_MINUS_50,
            lookback_ms: 300,
            lookahead_ms: 80,
            min_own_speech_ms: 240,
            max_wait_ms: 3_000,
        }
    }
}

/// Razão padrão `mic_rms / sistema_rms` (RFC 02 §5.2).
pub const DEFAULT_RATIO: f32 = 0.25;
/// −50 dBFS em amplitude RMS.
const DBFS_MINUS_50: f32 = 0.003_162_278;
/// Histórico de energia guardado por canal (bem acima do segmento máximo de 10 s do VAD).
const HISTORY_MS: u64 = 60_000;

impl BleedGateConfig {
    /// Configuração vinda das flags da CLI: `None` quando o gate foi desligado.
    pub fn from_flags(disabled: bool, ratio: f32) -> Result<Option<Self>, String> {
        if disabled {
            return Ok(None);
        }
        if !ratio.is_finite() || ratio <= 0.0 {
            return Err(format!(
                "--bleed-ratio inválido: {ratio} (use um número maior que zero, ex.: 0.25)"
            ));
        }
        Ok(Some(Self {
            ratio_threshold: ratio,
            ..Self::default()
        }))
    }

    fn windows(&self, ms: u64) -> u64 {
        ms.div_ceil(self.window_ms.max(1))
    }
}

/// RMS por janela de um canal, no relógio de stream.
#[derive(Debug, Clone)]
struct EnergyTrack {
    window_samples: u64,
    rate_hz: u64,
    max_windows: usize,
    /// Índice (desde o início da trilha) da janela em `rms[0]`.
    first: u64,
    rms: VecDeque<f32>,
    acc_sq: f64,
    acc_n: u64,
    /// Posição da próxima amostra esperada, desde o início da trilha.
    next_sample: u64,
}

impl EnergyTrack {
    fn new(window_samples: u64, rate_hz: u64, max_windows: usize) -> Self {
        Self {
            window_samples: window_samples.max(1),
            rate_hz: rate_hz.max(1),
            max_windows: max_windows.max(1),
            first: 0,
            rms: VecDeque::new(),
            acc_sq: 0.0,
            acc_n: 0,
            next_sample: 0,
        }
    }

    /// `stream_ms` posiciona o bloco. Blocos contíguos seguem pela contagem de amostras (o
    /// `stream_ms` é truncado em ms); um salto maior que uma janela vira silêncio.
    fn push(&mut self, samples: &[f32], stream_ms: u64) {
        let at = stream_ms * self.rate_hz / 1000;
        if at > self.next_sample + self.window_samples {
            self.skip_silence(at - self.next_sample);
        }
        for &s in samples {
            self.acc_sq += f64::from(s) * f64::from(s);
            self.acc_n += 1;
            if self.acc_n == self.window_samples {
                self.close_window();
            }
        }
        self.next_sample += samples.len() as u64;
    }

    fn close_window(&mut self) {
        let rms = (self.acc_sq / self.acc_n.max(1) as f64).sqrt() as f32;
        self.rms.push_back(rms);
        self.acc_sq = 0.0;
        self.acc_n = 0;
        while self.rms.len() > self.max_windows {
            self.rms.pop_front();
            self.first += 1;
        }
    }

    fn skip_silence(&mut self, samples: u64) {
        let mut left = samples;
        if self.acc_n > 0 {
            let fill = (self.window_samples - self.acc_n).min(left);
            self.acc_n += fill;
            left -= fill;
            if self.acc_n == self.window_samples {
                self.close_window();
            }
        }
        let whole = left / self.window_samples;
        if whole as usize >= self.max_windows {
            // O histórico inteiro seria silêncio: só reposiciona.
            self.first = self.completed() + whole;
            self.rms.clear();
        } else {
            for _ in 0..whole {
                self.rms.push_back(0.0);
                if self.rms.len() > self.max_windows {
                    self.rms.pop_front();
                    self.first += 1;
                }
            }
        }
        self.acc_n = left % self.window_samples;
        self.next_sample += samples;
    }

    /// Janelas completas desde o início da trilha.
    fn completed(&self) -> u64 {
        self.first + self.rms.len() as u64
    }

    /// RMS da janela `w` (0 fora do histórico).
    fn get(&self, w: u64) -> f32 {
        w.checked_sub(self.first)
            .and_then(|i| self.rms.get(i as usize))
            .copied()
            .unwrap_or(0.0)
    }
}

/// Como cada janela do mic foi classificada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowKind {
    Quiet,
    Own,
    Bleed,
}

/// Contagem das janelas já classificáveis de um intervalo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Assessment {
    pub own_ms: u64,
    pub bleed_ms: u64,
    pub quiet_ms: u64,
    /// Todas as janelas do intervalo já puderam ser classificadas.
    pub complete: bool,
}

/// Decisão sobre uma fala do mic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Voz própria: vai ao reconhecedor.
    Speech,
    /// Só vazamento do alto-falante: descartada.
    Bleed,
    /// Ainda falta áudio (do mic ou do sistema) para decidir.
    Undecided,
}

/// Energias do mic e do sistema e o julgamento de intervalos do mic.
#[derive(Debug, Clone)]
pub struct BleedGate {
    config: BleedGateConfig,
    mic: EnergyTrack,
    system: EnergyTrack,
}

impl BleedGate {
    /// `sample_rate_hz` é a taxa do áudio de análise (16 kHz).
    pub fn new(config: BleedGateConfig, sample_rate_hz: u32) -> Self {
        let rate = u64::from(sample_rate_hz.max(1));
        let window_samples = (rate * config.window_ms.max(1) / 1000).max(1);
        let max_windows = config.windows(HISTORY_MS) as usize;
        Self {
            config,
            mic: EnergyTrack::new(window_samples, rate, max_windows),
            system: EnergyTrack::new(window_samples, rate, max_windows),
        }
    }

    pub fn config(&self) -> &BleedGateConfig {
        &self.config
    }

    /// Áudio de análise de um canal (`stream_ms` = posição da primeira amostra do bloco).
    /// `Mixed` não participa.
    pub fn push(&mut self, channel: AudioChannelSource, samples: &[f32], stream_ms: u64) {
        match channel {
            AudioChannelSource::LocalMic => self.mic.push(samples, stream_ms),
            AudioChannelSource::SystemAudio => self.system.push(samples, stream_ms),
            AudioChannelSource::Mixed => {}
        }
    }

    /// Janelas do mic (índice exclusivo) que já podem ser classificadas.
    fn decidable_until(&self) -> u64 {
        let wait = self.config.windows(self.config.max_wait_ms);
        let lookahead = self.config.windows(self.config.lookahead_ms);
        let system = self
            .system
            .completed()
            .max(self.mic.completed().saturating_sub(wait));
        self.mic.completed().min(system.saturating_sub(lookahead))
    }

    fn classify(&self, w: u64) -> WindowKind {
        let mic = self.mic.get(w);
        if mic < self.config.mic_floor_rms {
            return WindowKind::Quiet;
        }
        let lo = w.saturating_sub(self.config.windows(self.config.lookback_ms));
        let hi = w + self.config.windows(self.config.lookahead_ms);
        let reference = (lo..=hi.min(self.system.completed().saturating_sub(1)))
            .map(|v| self.system.get(v))
            .fold(0.0f32, f32::max);
        if reference >= self.config.system_active_rms
            && mic < self.config.ratio_threshold * reference
        {
            WindowKind::Bleed
        } else {
            WindowKind::Own
        }
    }

    /// Classifica as janelas do mic em `[start_ms, end_ms)` que já podem ser julgadas.
    pub fn assess(&self, start_ms: u64, end_ms: u64) -> Assessment {
        let w_ms = self.config.window_ms.max(1);
        let first = start_ms / w_ms;
        let last = end_ms.div_ceil(w_ms);
        let until = self.decidable_until().min(last);
        let mut a = Assessment {
            complete: until >= last,
            ..Assessment::default()
        };
        for w in first..until {
            match self.classify(w) {
                WindowKind::Quiet => a.quiet_ms += w_ms,
                WindowKind::Own => a.own_ms += w_ms,
                WindowKind::Bleed => a.bleed_ms += w_ms,
            }
        }
        a
    }

    /// Julga a fala `[start_ms, end_ms)`.
    ///
    /// - `ended`: a fala terminou (sem isso, só a voz própria suficiente decide);
    /// - `force`: decide com o que houver (fim da trilha).
    pub fn verdict(&self, start_ms: u64, end_ms: u64, ended: bool, force: bool) -> Verdict {
        let a = self.assess(start_ms, end_ms);
        if a.own_ms >= self.config.min_own_speech_ms {
            return Verdict::Speech;
        }
        if !ended || !(a.complete || force) {
            return Verdict::Undecided;
        }
        if a.bleed_ms > 0 {
            Verdict::Bleed
        } else {
            Verdict::Speech
        }
    }
}

/// O que fazer com a fala do mic, na ordem em que as ações saem.
#[derive(Debug, Clone)]
pub enum GateAction {
    /// A fala em andamento foi liberada: abra-a ao vivo com o áudio acumulado.
    Begin { start_ms: u64, samples: Vec<f32> },
    /// Mais áudio da fala liberada.
    Push(Vec<f32>),
    /// A fala liberada terminou.
    End(VadSpeechChunk),
    /// A fala terminou antes de ser liberada e passou: reconheça-a inteira.
    Submit(VadSpeechChunk),
    /// A fala era só vazamento: não vai ao reconhecedor.
    Discard(VadSpeechChunk),
}

/// Contadores do [`MicBleedFilter`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BleedStats {
    /// Falas descartadas como vazamento.
    pub discarded: u64,
    pub discarded_ms: u64,
    /// Falas liberadas enquanto a pessoa falava (seguem ao vivo).
    pub released_live: u64,
    /// Falas que só passaram depois de terminar (sem voz própria suficiente, sem vazamento).
    pub passed_after_end: u64,
}

#[derive(Debug)]
enum Hold {
    Idle,
    /// Fala aberta ainda não liberada: o áudio fica guardado aqui.
    Holding {
        start_ms: u64,
        samples: Vec<f32>,
    },
    /// Fala aberta e já entregue ao reconhecedor.
    Released,
}

/// Fica entre o segmentador do mic e o reconhecedor: segura cada fala até o gate decidir.
#[derive(Debug)]
pub struct MicBleedFilter {
    gate: BleedGate,
    hold: Hold,
    /// Falas que terminaram antes da decisão, na ordem.
    ended: VecDeque<VadSpeechChunk>,
    stats: BleedStats,
}

impl MicBleedFilter {
    pub fn new(config: BleedGateConfig, sample_rate_hz: u32) -> Self {
        Self {
            gate: BleedGate::new(config, sample_rate_hz),
            hold: Hold::Idle,
            ended: VecDeque::new(),
            stats: BleedStats::default(),
        }
    }

    pub fn stats(&self) -> BleedStats {
        self.stats
    }

    /// Áudio de análise de qualquer canal; pode liberar ou decidir falas pendentes.
    pub fn push_audio(
        &mut self,
        channel: AudioChannelSource,
        samples: &[f32],
        stream_ms: u64,
    ) -> Vec<GateAction> {
        self.gate.push(channel, samples, stream_ms);
        let mut out = Vec::new();
        self.poll(false, &mut out);
        out
    }

    /// Eventos do segmentador do mic (chame depois de [`Self::push_audio`] com o mesmo bloco).
    pub fn on_mic_events(&mut self, events: Vec<SegmentEvent>) -> Vec<GateAction> {
        let mut out = Vec::new();
        for event in events {
            match event {
                SegmentEvent::Started { start_ms, samples } => {
                    self.hold = Hold::Holding { start_ms, samples };
                }
                SegmentEvent::Continued { samples } => match &mut self.hold {
                    Hold::Holding { samples: acc, .. } => acc.extend_from_slice(&samples),
                    Hold::Released => out.push(GateAction::Push(samples)),
                    Hold::Idle => {}
                },
                SegmentEvent::Ended { chunk } => {
                    if matches!(self.hold, Hold::Released) {
                        out.push(GateAction::End(chunk));
                    } else {
                        self.ended.push_back(chunk);
                    }
                    self.hold = Hold::Idle;
                }
            }
            // Decide a cada evento: uma liberação precisa sair antes do `Push` seguinte.
            self.poll(false, &mut out);
        }
        out
    }

    /// Fim da trilha (depois de entregar o `flush` do segmentador): decide o que restou.
    pub fn finish(&mut self) -> Vec<GateAction> {
        let mut out = Vec::new();
        self.poll(true, &mut out);
        out
    }

    fn poll(&mut self, force: bool, out: &mut Vec<GateAction>) {
        while let Some(front) = self.ended.front() {
            match self.gate.verdict(front.start_ms, front.end_ms, true, force) {
                Verdict::Undecided => break,
                Verdict::Speech => {
                    let chunk = self.ended.pop_front().expect("frente existe");
                    self.stats.passed_after_end += 1;
                    out.push(GateAction::Submit(chunk));
                }
                Verdict::Bleed => {
                    let chunk = self.ended.pop_front().expect("frente existe");
                    self.stats.discarded += 1;
                    self.stats.discarded_ms += chunk.end_ms.saturating_sub(chunk.start_ms);
                    out.push(GateAction::Discard(chunk));
                }
            }
        }
        if let Hold::Holding { start_ms, .. } = self.hold {
            if self.gate.verdict(start_ms, u64::MAX, false, false) == Verdict::Speech {
                let Hold::Holding { start_ms, samples } =
                    std::mem::replace(&mut self.hold, Hold::Released)
                else {
                    unreachable!("conferido acima");
                };
                self.stats.released_live += 1;
                out.push(GateAction::Begin { start_ms, samples });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use kage_core_vad::{EnergyVad, SpeechSegmenter, VadConfig};
    use uuid::Uuid;

    use super::*;

    const RATE: u32 = 16_000;
    /// Bloco de entrega (10 ms), como os pacotes da ingestão.
    const BLOCK: usize = 160;

    fn ms(n: u64) -> usize {
        (n * u64::from(RATE) / 1000) as usize
    }

    /// Sinal "de fala" sintético: tom de `freq` Hz com amplitude `amp` em `[from, to)` ms, ruído
    /// mínimo (−70 dBFS) no resto. Total de `total` ms.
    fn signal(total: u64, parts: &[(u64, u64, f32, f32)]) -> Vec<f32> {
        let mut s: Vec<f32> = (0..ms(total))
            .map(|i| if i % 2 == 0 { 3e-4 } else { -3e-4 })
            .collect();
        for &(from, to, freq, amp) in parts {
            for i in ms(from)..ms(to).min(s.len()) {
                let t = i as f32 / RATE as f32;
                s[i] += amp * (2.0 * std::f32::consts::PI * freq * t).sin();
            }
        }
        s
    }

    /// Eco: o sinal do sistema atenuado por `gain` e atrasado `delay_ms`, mais o ruído do mic.
    fn echo(system: &[f32], gain: f32, delay_ms: u64) -> Vec<f32> {
        let d = ms(delay_ms);
        (0..system.len())
            .map(|i| {
                let noise = if i % 2 == 0 { 3e-4 } else { -3e-4 };
                noise + if i >= d { gain * system[i - d] } else { 0.0 }
            })
            .collect()
    }

    fn add(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(x, y)| x + y).collect()
    }

    #[derive(Debug, Default, PartialEq, Eq)]
    struct Outcome {
        live: usize,
        after_end: usize,
        discarded: usize,
        /// Amostras entregues ao reconhecedor (`Begin` + `Push` ou `Submit`).
        delivered_samples: usize,
    }

    fn tally(out: &mut Outcome, actions: Vec<GateAction>) {
        for a in actions {
            match a {
                GateAction::Begin { samples, .. } => {
                    out.live += 1;
                    out.delivered_samples += samples.len();
                }
                GateAction::Push(samples) => out.delivered_samples += samples.len(),
                GateAction::End(_) => {}
                GateAction::Submit(chunk) => {
                    out.after_end += 1;
                    out.delivered_samples += chunk.samples_16khz_mono.len();
                }
                GateAction::Discard(_) => out.discarded += 1,
            }
        }
    }

    /// Simula a ingestão: blocos de 10 ms intercalados (mic, depois sistema), com o sistema
    /// atrasado `system_lag_blocks` blocos na entrega (o relógio de stream continua certo).
    fn run_with(
        mic: &[f32],
        system: Option<&[f32]>,
        config: BleedGateConfig,
        system_lag_blocks: usize,
    ) -> (Outcome, BleedStats) {
        let mut filter = MicBleedFilter::new(config, RATE);
        let mut segmenter = SpeechSegmenter::new(
            EnergyVad::new(512),
            VadConfig::meeting_default(),
            Uuid::nil(),
            AudioChannelSource::LocalMic,
        );
        let mut out = Outcome::default();
        let blocks = mic.len().div_ceil(BLOCK);
        let total = blocks + system_lag_blocks;
        for b in 0..total {
            if b < blocks {
                let block = &mic[b * BLOCK..((b + 1) * BLOCK).min(mic.len())];
                let at = (b * BLOCK) as u64 * 1000 / u64::from(RATE);
                tally(
                    &mut out,
                    filter.push_audio(AudioChannelSource::LocalMic, block, at),
                );
                let events = segmenter.push_events(block).unwrap();
                tally(&mut out, filter.on_mic_events(events));
            }
            if let Some(sys) = system {
                if let Some(sb) = b.checked_sub(system_lag_blocks) {
                    if sb * BLOCK < sys.len() {
                        let block = &sys[sb * BLOCK..((sb + 1) * BLOCK).min(sys.len())];
                        let at = (sb * BLOCK) as u64 * 1000 / u64::from(RATE);
                        tally(
                            &mut out,
                            filter.push_audio(AudioChannelSource::SystemAudio, block, at),
                        );
                    }
                }
            }
        }
        tally(&mut out, filter.on_mic_events(segmenter.flush_events()));
        tally(&mut out, filter.finish());
        (out, filter.stats())
    }

    fn run(mic: &[f32], system: Option<&[f32]>) -> (Outcome, BleedStats) {
        run_with(mic, system, BleedGateConfig::default(), 0)
    }

    /// Fala remota de 2,5 s (tom de 300 Hz, RMS 0,354 = −9 dBFS, o nível medido no probe).
    fn remote_speech() -> Vec<f32> {
        signal(4_000, &[(500, 3_000, 300.0, 0.5)])
    }

    #[test]
    fn attenuated_echo_of_the_system_is_discarded() {
        let system = remote_speech();
        // Eco a −24 dB (razão 0,06), 20 ms depois: o VAD do mic vê fala (−33 dBFS).
        let mic = echo(&system, 0.06, 20);
        let (out, stats) = run(&mic, Some(&system));

        assert_eq!(out.discarded, 1, "{out:?}");
        assert_eq!((out.live, out.after_end, out.delivered_samples), (0, 0, 0));
        assert_eq!(stats.discarded, 1);
        assert!(stats.discarded_ms >= 2_000, "{stats:?}");
    }

    #[test]
    fn own_voice_with_the_system_silent_passes_live() {
        let mic = signal(3_000, &[(500, 2_000, 220.0, 0.3)]);
        let system = signal(3_000, &[]);
        let (out, stats) = run(&mic, Some(&system));

        assert_eq!((out.live, out.discarded), (1, 0), "{out:?}");
        assert_eq!(stats.released_live, 1);
        // Toda a fala (pré-roll incluso) chega ao reconhecedor.
        assert!(out.delivered_samples >= ms(1_500), "{out:?}");
    }

    #[test]
    fn real_simultaneous_speech_passes() {
        let system = remote_speech();
        // A pessoa fala por cima do vídeo (RMS 0,21), com o eco do vídeo junto no mic.
        let own = signal(4_000, &[(1_000, 2_500, 180.0, 0.3)]);
        let mic = add(&echo(&system, 0.06, 20), &own);
        let (out, stats) = run(&mic, Some(&system));

        assert_eq!(out.discarded, 0, "{out:?} {stats:?}");
        assert_eq!(out.live + out.after_end, 1, "{out:?}");
    }

    #[test]
    fn reply_right_after_the_remote_stops_passes() {
        // Turnos: o remoto fala até 2,0 s; a pessoa responde em 2,2 s, dentro do lookback.
        let system = signal(4_000, &[(500, 2_000, 300.0, 0.5)]);
        let own = signal(4_000, &[(2_200, 3_500, 220.0, 0.1)]);
        let mic = add(&echo(&system, 0.06, 20), &own);
        let (out, _) = run(&mic, Some(&system));

        // Pausa < 700 ms: eco e resposta viram uma fala só no VAD. Os primeiros 300 ms da
        // resposta contam como vazamento (lookback), o resto como voz própria: a fala passa.
        assert_eq!((out.live + out.after_end, out.discarded), (1, 0), "{out:?}");
    }

    #[test]
    fn short_own_utterance_with_the_system_silent_passes_after_end() {
        // Fala curta com o sistema calado e uma exigência de voz própria que ela não alcança:
        // sem nenhuma janela de vazamento, passa no fim (inteira, na fila).
        let mic = signal(2_000, &[(500, 900, 220.0, 0.3)]);
        let system = signal(2_000, &[]);
        let config = BleedGateConfig {
            min_own_speech_ms: 10_000,
            ..BleedGateConfig::default()
        };
        let (out, stats) = run_with(&mic, Some(&system), config, 0);

        assert_eq!((out.after_end, out.discarded), (1, 0), "{out:?}");
        assert_eq!(stats.passed_after_end, 1);
    }

    #[test]
    fn the_threshold_is_configurable() {
        let system = remote_speech();
        let mic = echo(&system, 0.06, 20);
        let config = BleedGateConfig::from_flags(false, 0.05).unwrap().unwrap();
        let (out, _) = run_with(&mic, Some(&system), config, 0);
        // Com o limiar abaixo da razão do eco (0,06), ele passa como voz própria.
        assert_eq!((out.discarded, out.live), (0, 1), "{out:?}");
    }

    #[test]
    fn a_lagging_system_track_delays_but_does_not_change_the_decision() {
        let system = remote_speech();
        let mic = echo(&system, 0.06, 20);
        // O sistema chega 400 ms atrasado na entrega (o alinhador da ingestão tolera 500 ms).
        let (out, _) = run_with(&mic, Some(&system), BleedGateConfig::default(), 40);
        assert_eq!(out.discarded, 1, "{out:?}");

        let own = signal(3_000, &[(500, 2_000, 220.0, 0.3)]);
        let silent = signal(3_000, &[]);
        let (out, _) = run_with(&own, Some(&silent), BleedGateConfig::default(), 40);
        assert_eq!((out.live, out.discarded), (1, 0), "{out:?}");
    }

    #[test]
    fn a_missing_system_track_never_holds_the_mic_forever() {
        // Sem nada do sistema, o trecho além de `max_wait_ms` (3 s) conta como calado: uma fala
        // longa é liberada ao vivo uns 3 s depois de começar…
        let mic = signal(6_000, &[(500, 5_000, 220.0, 0.3)]);
        let (out, _) = run(&mic, None);
        assert_eq!((out.live, out.discarded), (1, 0), "{out:?}");
        // …e uma curta passa no fim da trilha.
        let mic = signal(3_000, &[(500, 2_000, 220.0, 0.3)]);
        let (out, _) = run(&mic, None);
        assert_eq!((out.after_end, out.discarded), (1, 0), "{out:?}");
    }

    #[test]
    fn a_burst_of_mic_ahead_of_the_system_does_not_let_the_echo_through() {
        // Depois de um engasgo, a ingestão entrega o mic 2 s à frente do sistema.
        let system = remote_speech();
        let mic = echo(&system, 0.06, 20);
        let (out, _) = run_with(&mic, Some(&system), BleedGateConfig::default(), 200);
        assert_eq!(
            (out.discarded, out.live, out.after_end),
            (1, 0, 0),
            "{out:?}"
        );
    }

    #[test]
    fn released_utterance_forwards_the_rest_live_in_order() {
        let mic = signal(3_000, &[(500, 2_000, 220.0, 0.3)]);
        let system = signal(3_000, &[]);
        let mut filter = MicBleedFilter::new(BleedGateConfig::default(), RATE);
        let mut segmenter = SpeechSegmenter::new(
            EnergyVad::new(512),
            VadConfig::meeting_default(),
            Uuid::nil(),
            AudioChannelSource::LocalMic,
        );
        let mut kinds = Vec::new();
        let mut record = |actions: Vec<GateAction>| {
            for a in actions {
                kinds.push(match a {
                    GateAction::Begin { .. } => 'B',
                    GateAction::Push(_) => 'P',
                    GateAction::End(_) => 'E',
                    GateAction::Submit(_) => 'S',
                    GateAction::Discard(_) => 'D',
                });
            }
        };
        for (b, block) in mic.chunks(BLOCK).enumerate() {
            let at = (b * BLOCK) as u64 * 1000 / u64::from(RATE);
            record(filter.push_audio(
                AudioChannelSource::SystemAudio,
                &system[b * BLOCK..(b + 1) * BLOCK],
                at,
            ));
            record(filter.push_audio(AudioChannelSource::LocalMic, block, at));
            record(filter.on_mic_events(segmenter.push_events(block).unwrap()));
        }
        record(filter.on_mic_events(segmenter.flush_events()));
        record(filter.finish());

        let text: String = kinds.into_iter().collect();
        assert!(text.starts_with('B'), "{text}");
        assert!(text.ends_with('E'), "{text}");
        assert!(text[1..text.len() - 1].chars().all(|c| c == 'P'), "{text}");
    }

    #[test]
    fn energy_windows_follow_the_stream_clock() {
        let config = BleedGateConfig::default();
        let mut gate = BleedGate::new(config, RATE);
        // O sistema começa 1 s depois (stream_ms = 1000): o primeiro segundo é silêncio.
        gate.push(AudioChannelSource::SystemAudio, &vec![0.5; ms(500)], 1_000);
        assert_eq!(gate.system.completed(), 1_500 / 40);
        assert_eq!(gate.system.get(0), 0.0);
        assert!((gate.system.get(30) - 0.5).abs() < 1e-6);
        // Blocos contíguos seguem pela contagem, mesmo com o `stream_ms` truncado.
        gate.push(AudioChannelSource::SystemAudio, &[0.5; 15], 1_500);
        gate.push(AudioChannelSource::SystemAudio, &[0.5; 625], 1_500);
        assert_eq!(gate.system.completed(), 1_540 / 40);
    }

    #[test]
    fn verdict_waits_for_the_system_to_cover_the_utterance() {
        let config = BleedGateConfig::default();
        let mut gate = BleedGate::new(config, RATE);
        gate.push(AudioChannelSource::LocalMic, &vec![0.05; ms(1_000)], 0);
        // Mic coberto, sistema ainda não: a fala (que terminou) espera.
        assert_eq!(gate.verdict(0, 1_000, true, false), Verdict::Undecided);
        gate.push(AudioChannelSource::SystemAudio, &vec![0.5; ms(1_200)], 0);
        assert_eq!(gate.verdict(0, 1_000, true, false), Verdict::Bleed);
        let a = gate.assess(0, 1_000);
        assert_eq!((a.own_ms, a.bleed_ms, a.complete), (0, 1_000, true));
    }

    #[test]
    fn flags_build_the_config() {
        assert_eq!(BleedGateConfig::from_flags(true, 0.25), Ok(None));
        let c = BleedGateConfig::from_flags(false, 0.3).unwrap().unwrap();
        assert_eq!(c.ratio_threshold, 0.3);
        assert_eq!(c.window_ms, 40);
        assert!(BleedGateConfig::from_flags(false, 0.0).is_err());
        assert!(BleedGateConfig::from_flags(false, f32::NAN).is_err());
    }
}
