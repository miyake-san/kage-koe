//! Reconhecimento sequencial: uma fala por vez, em todos os canais, ao vivo quando possível.
//!
//! Teste em hardware (2026-12-07): com mic e áudio do sistema falando ao mesmo tempo, o
//! `SFSpeechRecognizer` on-device cancela a tarefa em andamento ao abrir outra no mesmo processo
//! (`erro 301: Recognition request was canceled`); 11 de 20 falas se perderam. Por isso só existe
//! uma tarefa de reconhecimento por vez.
//!
//! **Ao vivo quando livre** (2026-12-10, requisito de latência do mantenedor): se o reconhecedor
//! está livre quando o VAD confirma uma fala ([`SequentialRecognizer::begin`]), ela é reconhecida
//! em streaming enquanto a pessoa fala, com legendas parciais, e o texto final sai logo depois do
//! fim. Se outra fala está em andamento, a nova espera acumulando áudio: quando o reconhecedor
//! libera, ela entra ao vivo com o áudio acumulado; se terminar antes disso, entra inteira na fila.
//! Numa conversa as pessoas falam em turnos, então quase toda fala sai ao vivo.
//!
//! Garantias: nunca duas tarefas ao mesmo tempo; nenhuma fala se perde (falha ao vivo é refeita
//! uma vez com a fala inteira); uma fala sem resultado final não trava a fila (tempo limite).
//! Provedores que aceitam sessões paralelas (nuvem) podem continuar usando o `LiveTranscriber`.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kage_core_bus::AudioChannelSource;
use kage_core_vad::VadSpeechChunk;

use crate::speech_text::has_speech;
use crate::streaming::{StreamingSttSession, SttStreamEvent};

/// Margem além da duração da fala para esperar o resultado final.
const FINAL_GRACE: Duration = Duration::from_secs(10);
/// Quantas amostras enviar por vez ao reconhecedor (1 s a 16 kHz).
const PUSH_BLOCK: usize = 16_000;
/// Espera máxima do laço do worker por um novo trabalho (repassa resultados nesse ritmo).
const TICK: Duration = Duration::from_millis(10);

/// Contadores da fila.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SequentialStats {
    /// Tarefas de reconhecimento abertas (uma fala refeita após falha conta duas vezes).
    pub submitted: u64,
    /// Finais com fala: os sem texto falado (`"."`, `[BLANK_AUDIO]`, ver
    /// [`has_speech`]) e os erros não contam.
    pub finals: u64,
    /// Falas que não receberam resultado final dentro do prazo.
    pub timeouts: u64,
    pub provider_errors: u64,
    /// Tarefas reconhecidas ao vivo (em streaming, com parciais) em vez de inteiras na fila.
    pub live: u64,
}

enum Job {
    /// Fala completa (lote).
    Chunk(VadSpeechChunk),
    Begin {
        channel: AudioChannelSource,
        start_ms: u64,
        samples: Vec<f32>,
    },
    Push {
        channel: AudioChannelSource,
        samples: Vec<f32>,
    },
    End(VadSpeechChunk),
    Shutdown,
}

/// Fila única de reconhecimento sobre uma sessão por canal.
///
/// Largar sem [`Self::finish`] abandona a fila (ver [`RecognizerMonitor::abandon`]) e não espera.
pub struct SequentialRecognizer {
    jobs: Sender<Job>,
    worker: Option<JoinHandle<SequentialStats>>,
    monitor: RecognizerMonitor,
}

/// Acompanha a thread do reconhecedor por fora, mesmo depois de ele ser largado.
#[derive(Debug, Clone)]
pub struct RecognizerMonitor {
    abandoned: Arc<AtomicBool>,
    alive: Weak<()>,
}

impl RecognizerMonitor {
    /// A thread ainda existe, com as sessões do provedor abertas.
    pub fn is_running(&self) -> bool {
        self.alive.strong_count() > 0
    }

    /// Desiste das falas pendentes: a thread termina assim que o provedor devolver o controle.
    /// Não espera.
    pub fn abandon(&self) {
        self.abandoned.store(true, Ordering::Release);
    }
}

impl SequentialRecognizer {
    /// `results` é o canal onde as sessões entregam os eventos; o worker os repassa para `output`
    /// (incluindo parciais) e usa os finais para liberar a próxima fala.
    pub fn spawn<S: StreamingSttSession + 'static>(
        sessions: HashMap<AudioChannelSource, S>,
        results: Receiver<SttStreamEvent>,
        output: Sender<SttStreamEvent>,
    ) -> Self {
        Self::spawn_with_grace(sessions, results, output, FINAL_GRACE)
    }

    /// Como [`Self::spawn`], com a margem de espera pelo resultado final configurável.
    pub fn spawn_with_grace<S: StreamingSttSession + 'static>(
        sessions: HashMap<AudioChannelSource, S>,
        results: Receiver<SttStreamEvent>,
        output: Sender<SttStreamEvent>,
        final_grace: Duration,
    ) -> Self {
        let (jobs, job_rx) = channel();
        let alive = Arc::new(());
        let monitor = RecognizerMonitor {
            abandoned: Arc::new(AtomicBool::new(false)),
            alive: Arc::downgrade(&alive),
        };
        let abandoned = Arc::clone(&monitor.abandoned);
        let worker = std::thread::Builder::new()
            .name("kage-stt-sequential".into())
            .spawn(move || {
                // Largado por último, depois das sessões do provedor (que o `run` consome).
                let _alive = alive;
                Worker::new(sessions, output, final_grace).run(job_rx, results, &abandoned)
            })
            .expect("falha ao criar a thread de reconhecimento");
        Self {
            jobs,
            worker: Some(worker),
            monitor,
        }
    }

    pub fn monitor(&self) -> RecognizerMonitor {
        self.monitor.clone()
    }

    /// Enfileira uma fala completa (lote). Nunca bloqueia.
    pub fn submit(&self, chunk: VadSpeechChunk) {
        let _ = self.jobs.send(Job::Chunk(chunk));
    }

    /// Ao vivo: o VAD confirmou uma fala que começa em `start_ms`; `samples` traz o pré-roll e o
    /// áudio já acumulado. Siga com [`Self::push`] e feche com [`Self::end`]. Nunca bloqueia.
    pub fn begin(&self, channel: AudioChannelSource, start_ms: u64, samples: Vec<f32>) {
        let _ = self.jobs.send(Job::Begin {
            channel,
            start_ms,
            samples,
        });
    }

    /// Ao vivo: mais áudio da fala aberta neste canal.
    pub fn push(&self, channel: AudioChannelSource, samples: Vec<f32>) {
        let _ = self.jobs.send(Job::Push { channel, samples });
    }

    /// Ao vivo: a fala terminou; `chunk` traz o áudio completo (usado se ela não saiu ao vivo).
    pub fn end(&self, chunk: VadSpeechChunk) {
        let _ = self.jobs.send(Job::End(chunk));
    }

    /// Processa o que restou e encerra. Devolve os contadores.
    pub fn finish(mut self) -> SequentialStats {
        let _ = self.jobs.send(Job::Shutdown);
        self.worker
            .take()
            .and_then(|w| w.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for SequentialRecognizer {
    /// Não espera a thread: o provedor pode estar travado, e ninguém mais lê os resultados.
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.monitor.abandon();
            let _ = self.jobs.send(Job::Shutdown);
        }
    }
}

enum State {
    Idle,
    /// Fala em streaming: o áudio chega conforme a pessoa fala.
    Live {
        channel: AudioChannelSource,
        utterance: u64,
    },
    /// Áudio entregue; esperando o resultado final.
    Awaiting {
        channel: AudioChannelSource,
        utterance: u64,
        deadline: Instant,
        /// Fala ao vivo: se o final vier com erro, ela é refeita inteira (uma vez).
        retry: Option<VadSpeechChunk>,
    },
}

struct Worker<S> {
    sessions: HashMap<AudioChannelSource, S>,
    output: Sender<SttStreamEvent>,
    grace: Duration,
    stats: SequentialStats,
    next_id: HashMap<AudioChannelSource, u64>,
    state: State,
    /// Falas completas esperando a vez (as mais antigas primeiro).
    pending: VecDeque<VadSpeechChunk>,
    /// Falas em andamento de canais que não estão ao vivo: (início, áudio acumulado).
    waiting: HashMap<AudioChannelSource, (u64, Vec<f32>)>,
    /// Canais cuja fala ao vivo foi interrompida: `true` = refazer inteira quando terminar.
    detached: HashMap<AudioChannelSource, bool>,
}

fn push_blocks<S: StreamingSttSession>(
    session: &mut S,
    samples: &[f32],
) -> Result<(), kage_core_router::ProviderFailure> {
    samples
        .chunks(PUSH_BLOCK)
        .try_for_each(|block| session.push_audio(block))
}

impl<S: StreamingSttSession> Worker<S> {
    fn new(
        sessions: HashMap<AudioChannelSource, S>,
        output: Sender<SttStreamEvent>,
        grace: Duration,
    ) -> Self {
        Self {
            sessions,
            output,
            grace,
            stats: SequentialStats::default(),
            next_id: HashMap::new(),
            state: State::Idle,
            pending: VecDeque::new(),
            waiting: HashMap::new(),
            detached: HashMap::new(),
        }
    }

    fn run(
        mut self,
        jobs: Receiver<Job>,
        results: Receiver<SttStreamEvent>,
        abandoned: &AtomicBool,
    ) -> SequentialStats {
        let mut shutting_down = false;
        while !abandoned.load(Ordering::Acquire) {
            while let Ok(ev) = results.try_recv() {
                self.on_result(ev);
            }
            self.check_deadline();
            self.advance();
            if shutting_down
                && matches!(self.state, State::Idle)
                && self.pending.is_empty()
                && self.waiting.is_empty()
            {
                break;
            }
            match jobs.recv_timeout(TICK) {
                Ok(Job::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                    if !shutting_down {
                        shutting_down = true;
                        self.on_shutdown();
                    }
                }
                Ok(job) => self.on_job(job),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        // Eventos que chegaram depois da última fala.
        while let Ok(ev) = results.try_recv() {
            let _ = self.output.send(ev);
        }
        self.stats
    }

    fn alloc_id(&mut self, channel: AudioChannelSource) -> u64 {
        let id = self.next_id.entry(channel).or_insert(0);
        let utterance = *id;
        *id += 1;
        utterance
    }

    fn start_live(&mut self, channel: AudioChannelSource, start_ms: u64, samples: &[f32]) {
        if !self.sessions.contains_key(&channel) {
            return;
        }
        let utterance = self.alloc_id(channel);
        self.stats.submitted += 1;
        self.stats.live += 1;
        let session = self.sessions.get_mut(&channel).expect("verificado acima");
        let sent = session
            .begin_utterance(utterance, start_ms)
            .and_then(|_| push_blocks(session, samples));
        if sent.is_err() {
            self.stats.provider_errors += 1;
            self.detached.insert(channel, true);
            return;
        }
        self.state = State::Live { channel, utterance };
    }

    fn start_batch(&mut self, chunk: VadSpeechChunk, retry: Option<VadSpeechChunk>) {
        if !self.sessions.contains_key(&chunk.channel) {
            return;
        }
        let utterance = self.alloc_id(chunk.channel);
        self.stats.submitted += 1;
        let session = self
            .sessions
            .get_mut(&chunk.channel)
            .expect("verificado acima");
        let sent = session
            .begin_utterance(utterance, chunk.start_ms)
            .and_then(|_| push_blocks(session, &chunk.samples_16khz_mono))
            .and_then(|_| session.end_utterance());
        if sent.is_err() {
            self.stats.provider_errors += 1;
            return;
        }
        let duration = Duration::from_millis(chunk.end_ms.saturating_sub(chunk.start_ms));
        self.state = State::Awaiting {
            channel: chunk.channel,
            utterance,
            deadline: Instant::now() + duration + self.grace,
            retry,
        };
    }

    fn on_job(&mut self, job: Job) {
        match job {
            Job::Chunk(chunk) => self.pending.push_back(chunk),
            Job::Begin {
                channel,
                start_ms,
                samples,
            } => {
                if matches!(self.state, State::Idle) && self.pending.is_empty() {
                    self.start_live(channel, start_ms, &samples);
                } else {
                    self.waiting.insert(channel, (start_ms, samples));
                }
            }
            Job::Push { channel, samples } => match self.state {
                State::Live {
                    channel: live_channel,
                    ..
                } if live_channel == channel => {
                    let session = self.sessions.get_mut(&channel).expect("canal ao vivo");
                    if push_blocks(session, &samples).is_err() {
                        self.stats.provider_errors += 1;
                        self.detached.insert(channel, true);
                        self.state = State::Idle;
                    }
                }
                _ => {
                    if let Some((_, acc)) = self.waiting.get_mut(&channel) {
                        acc.extend_from_slice(&samples);
                    }
                }
            },
            Job::End(chunk) => self.on_end(chunk),
            Job::Shutdown => {}
        }
    }

    fn on_end(&mut self, chunk: VadSpeechChunk) {
        let channel = chunk.channel;
        if let State::Live {
            channel: live_channel,
            utterance,
        } = self.state
        {
            if live_channel == channel {
                let session = self.sessions.get_mut(&channel).expect("canal ao vivo");
                if session.end_utterance().is_err() {
                    self.stats.provider_errors += 1;
                    self.state = State::Idle;
                    self.pending.push_front(chunk);
                } else {
                    // O áudio já foi reconhecido em tempo real: o final vem logo.
                    self.state = State::Awaiting {
                        channel,
                        utterance,
                        deadline: Instant::now() + self.grace,
                        retry: Some(chunk),
                    };
                }
                return;
            }
        }
        match self.detached.remove(&channel) {
            Some(true) => self.pending.push_back(chunk),
            Some(false) => {}
            None => {
                self.waiting.remove(&channel);
                self.pending.push_back(chunk);
            }
        }
    }

    fn on_result(&mut self, ev: SttStreamEvent) {
        let current = match &self.state {
            State::Live { channel, utterance }
            | State::Awaiting {
                channel, utterance, ..
            } => Some((*channel, *utterance)),
            State::Idle => None,
        };
        let done = ev.is_final && current == Some((ev.channel, ev.utterance_id));
        if done {
            let failed = ev.is_error();
            if failed {
                self.stats.provider_errors += 1;
            } else if has_speech(&ev.text) {
                // Final sem fala (`"."`, `[BLANK_AUDIO]`) fecha a fala e libera a fila, mas não
                // conta como frase reconhecida (T37). O evento segue para a saída; o filtro de
                // texto é de quem consome.
                self.stats.finals += 1;
            }
            match std::mem::replace(&mut self.state, State::Idle) {
                // Final antes do fim da fala: o resto dela é descartado (ou refeito, se falhou).
                State::Live { channel, .. } => {
                    self.detached.insert(channel, failed);
                }
                State::Awaiting {
                    retry: Some(chunk), ..
                } if failed => self.pending.push_front(chunk),
                _ => {}
            }
        }
        let _ = self.output.send(ev);
    }

    fn check_deadline(&mut self) {
        if let State::Awaiting {
            channel,
            utterance,
            deadline,
            ..
        } = self.state
        {
            if Instant::now() >= deadline {
                self.stats.timeouts += 1;
                self.state = State::Idle;
                // Final vazio no lugar do que não veio: só apaga a legenda da fala. Como todo final
                // sem fala, não vira frase (por isso os tempos não importam).
                let _ = self.output.send(SttStreamEvent {
                    channel,
                    utterance_id: utterance,
                    start_ms: 0,
                    end_ms: 0,
                    text: String::new(),
                    is_final: true,
                    confidence: None,
                    provider: self
                        .sessions
                        .get(&channel)
                        .map_or("", |s| s.provider_id())
                        .into(),
                });
            }
        }
    }

    /// Com o reconhecedor livre: primeiro as falas completas, depois a fala em andamento mais antiga.
    fn advance(&mut self) {
        while matches!(self.state, State::Idle) {
            if let Some(chunk) = self.pending.pop_front() {
                self.start_batch(chunk, None);
            } else if let Some(channel) = self
                .waiting
                .iter()
                .min_by_key(|(_, (start, _))| *start)
                .map(|(ch, _)| *ch)
            {
                let (start_ms, samples) = self.waiting.remove(&channel).expect("existe");
                self.start_live(channel, start_ms, &samples);
            } else {
                break;
            }
        }
    }

    /// Sem mais áudio: fecha a fala ao vivo e descarta falas que nunca terminaram.
    fn on_shutdown(&mut self) {
        if let State::Live { channel, utterance } = self.state {
            let ended = self
                .sessions
                .get_mut(&channel)
                .map(|s| s.end_utterance().is_ok())
                .unwrap_or(false);
            self.state = if ended {
                State::Awaiting {
                    channel,
                    utterance,
                    deadline: Instant::now() + self.grace,
                    retry: None,
                }
            } else {
                State::Idle
            };
        }
        self.waiting.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kage_core_router::ProviderFailure;
    use std::sync::{Arc, Mutex};
    use uuid::Uuid;

    /// Sessão falsa que, como o SFSpeechRecognizer, cancela a fala anterior se uma nova começa
    /// antes do resultado final; responde o final de forma assíncrona após `end_utterance`.
    struct RacySession {
        channel: AudioChannelSource,
        tx: Sender<SttStreamEvent>,
        active: Arc<Mutex<Option<(AudioChannelSource, u64)>>>,
        current: Option<(u64, u64, usize)>,
        canceled: Arc<Mutex<u32>>,
    }

    impl StreamingSttSession for RacySession {
        fn provider_id(&self) -> &'static str {
            "racy"
        }
        fn begin_utterance(&mut self, id: u64, start_ms: u64) -> Result<(), ProviderFailure> {
            if self
                .active
                .lock()
                .unwrap()
                .replace((self.channel, id))
                .is_some()
            {
                *self.canceled.lock().unwrap() += 1;
            }
            self.current = Some((id, start_ms, 0));
            Ok(())
        }
        fn push_audio(&mut self, samples: &[f32]) -> Result<(), ProviderFailure> {
            if let Some(cur) = self.current.as_mut() {
                cur.2 += samples.len();
            }
            Ok(())
        }
        fn end_utterance(&mut self) -> Result<(), ProviderFailure> {
            let (id, start, n) = self.current.take().unwrap();
            let (tx, channel, active) = (self.tx.clone(), self.channel, Arc::clone(&self.active));
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                active.lock().unwrap().take();
                let _ = tx.send(SttStreamEvent {
                    channel,
                    utterance_id: id,
                    start_ms: start,
                    end_ms: start + (n as u64) / 16,
                    text: format!("{channel:?}#{id}"),
                    is_final: true,
                    confidence: Some(0.9),
                    provider: "racy".into(),
                });
            });
            Ok(())
        }
    }

    fn racy_sessions(
        res_tx: &Sender<SttStreamEvent>,
        canceled: &Arc<Mutex<u32>>,
    ) -> HashMap<AudioChannelSource, RacySession> {
        let active = Arc::new(Mutex::new(None));
        [
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        ]
        .into_iter()
        .map(|ch| {
            let s = RacySession {
                channel: ch,
                tx: res_tx.clone(),
                active: Arc::clone(&active),
                current: None,
                canceled: Arc::clone(canceled),
            };
            (ch, s)
        })
        .collect()
    }

    fn chunk(channel: AudioChannelSource, start_ms: u64, ms: u64) -> VadSpeechChunk {
        VadSpeechChunk {
            session_id: Uuid::nil(),
            channel,
            start_ms,
            end_ms: start_ms + ms,
            sample_rate_hz: 16_000,
            samples_16khz_mono: vec![0.1; (ms * 16) as usize],
            max_speech_probability: 0.9,
        }
    }

    #[test]
    fn overlapping_channels_are_recognized_one_at_a_time_without_losses() {
        let (res_tx, res_rx) = channel();
        let (out_tx, out_rx) = channel();
        let canceled = Arc::new(Mutex::new(0));
        let recognizer =
            SequentialRecognizer::spawn(racy_sessions(&res_tx, &canceled), res_rx, out_tx);
        // Falas sobrepostas no tempo, como você e o vídeo falando juntos.
        for i in 0..5 {
            recognizer.submit(chunk(AudioChannelSource::LocalMic, i * 1_000, 1_500));
            recognizer.submit(chunk(
                AudioChannelSource::SystemAudio,
                i * 1_000 + 200,
                1_500,
            ));
        }
        let stats = recognizer.finish();

        assert_eq!(
            *canceled.lock().unwrap(),
            0,
            "nunca duas tarefas ao mesmo tempo"
        );
        assert_eq!(
            stats,
            SequentialStats {
                submitted: 10,
                finals: 10,
                timeouts: 0,
                provider_errors: 0,
                live: 0,
            }
        );
        let finals: Vec<_> = out_rx.try_iter().filter(|e| e.is_final).collect();
        assert_eq!(finals.len(), 10);
        let mic = finals
            .iter()
            .filter(|e| e.channel == AudioChannelSource::LocalMic)
            .count();
        assert_eq!(mic, 5);
        assert!(
            finals.iter().all(|e| e.end_ms > e.start_ms),
            "timestamps preservados"
        );
    }

    /// Sessão que nunca responde: a fila não pode travar.
    struct SilentSession;

    impl StreamingSttSession for SilentSession {
        fn provider_id(&self) -> &'static str {
            "silent"
        }
        fn begin_utterance(&mut self, _: u64, _: u64) -> Result<(), ProviderFailure> {
            Ok(())
        }
        fn push_audio(&mut self, _: &[f32]) -> Result<(), ProviderFailure> {
            Ok(())
        }
        fn end_utterance(&mut self) -> Result<(), ProviderFailure> {
            Ok(())
        }
    }

    #[test]
    fn missing_final_times_out_instead_of_blocking_the_queue() {
        let (_res_tx, res_rx) = channel();
        let (out_tx, out_rx) = channel();
        let sessions = HashMap::from([(AudioChannelSource::LocalMic, SilentSession)]);
        let grace = Duration::from_millis(200);
        let recognizer = SequentialRecognizer::spawn_with_grace(sessions, res_rx, out_tx, grace);
        recognizer.submit(chunk(AudioChannelSource::LocalMic, 0, 100));
        recognizer.submit(chunk(AudioChannelSource::LocalMic, 200, 100));
        let started = Instant::now();
        let stats = recognizer.finish();
        assert_eq!(
            stats,
            SequentialStats {
                submitted: 2,
                timeouts: 2,
                ..SequentialStats::default()
            },
            "cada fala sem final estoura o prazo e a fila segue"
        );
        // A legenda de cada uma é apagada por um final vazio.
        let ends: Vec<_> = out_rx
            .try_iter()
            .map(|e| (e.utterance_id, e.is_final, e.text))
            .collect();
        assert_eq!(ends, [(0, true, String::new()), (1, true, String::new())]);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn abandoning_ends_a_backlog_without_waiting_for_it() {
        let (_res_tx, res_rx) = channel();
        let (out_tx, _out_rx) = channel();
        let sessions = HashMap::from([(AudioChannelSource::LocalMic, SilentSession)]);
        // Sem abandonar, cada fala esperaria a margem inteira.
        let grace = Duration::from_secs(3_600);
        let recognizer = SequentialRecognizer::spawn_with_grace(sessions, res_rx, out_tx, grace);
        let monitor = recognizer.monitor();
        for i in 0..100 {
            recognizer.submit(chunk(AudioChannelSource::LocalMic, i * 200, 100));
        }
        assert!(monitor.is_running());
        let finishing = std::thread::spawn(move || recognizer.finish());
        monitor.abandon();
        finishing.join().unwrap();
        assert!(!monitor.is_running());
    }

    /// Sessão cujo `Drop` só termina quando o teste deixa.
    struct StuckDrop(Receiver<()>);

    impl Drop for StuckDrop {
        fn drop(&mut self) {
            let _ = self.0.recv();
        }
    }

    impl StreamingSttSession for StuckDrop {
        fn provider_id(&self) -> &'static str {
            "stuck"
        }
        fn begin_utterance(&mut self, _: u64, _: u64) -> Result<(), ProviderFailure> {
            Ok(())
        }
        fn push_audio(&mut self, _: &[f32]) -> Result<(), ProviderFailure> {
            Ok(())
        }
        fn end_utterance(&mut self) -> Result<(), ProviderFailure> {
            Ok(())
        }
    }

    #[test]
    fn dropping_the_recognizer_never_waits_and_the_monitor_sees_the_stuck_thread() {
        let (_res_tx, res_rx) = channel();
        let (out_tx, _out_rx) = channel();
        let (release, gate) = channel();
        let sessions = HashMap::from([(AudioChannelSource::LocalMic, StuckDrop(gate))]);
        let recognizer = SequentialRecognizer::spawn(sessions, res_rx, out_tx);
        let monitor = recognizer.monitor();
        drop(recognizer);
        std::thread::sleep(Duration::from_millis(100));
        assert!(monitor.is_running(), "as sessões ainda não foram fechadas");

        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while monitor.is_running() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Sessão que manda uma parcial a cada bloco de áudio e o final ao fechar. Opcionalmente, o
    /// primeiro final é um erro (como o 301).
    struct PartialSession {
        channel: AudioChannelSource,
        tx: Sender<SttStreamEvent>,
        current: Option<(u64, u64, usize)>,
        fail_first_final: bool,
    }

    impl PartialSession {
        fn event(&self, id: u64, start: u64, n: usize, text: String, is_final: bool) {
            let _ = self.tx.send(SttStreamEvent {
                channel: self.channel,
                utterance_id: id,
                start_ms: start,
                end_ms: start + n as u64 / 16,
                text,
                is_final,
                confidence: None,
                provider: "partial".into(),
            });
        }
    }

    impl StreamingSttSession for PartialSession {
        fn provider_id(&self) -> &'static str {
            "partial"
        }
        fn begin_utterance(&mut self, id: u64, start_ms: u64) -> Result<(), ProviderFailure> {
            self.current = Some((id, start_ms, 0));
            Ok(())
        }
        fn push_audio(&mut self, samples: &[f32]) -> Result<(), ProviderFailure> {
            let (id, start, n) = self
                .current
                .as_mut()
                .map(|c| {
                    c.2 += samples.len();
                    *c
                })
                .expect("fala aberta");
            self.event(id, start, n, format!("parcial {n}"), false);
            Ok(())
        }
        fn end_utterance(&mut self) -> Result<(), ProviderFailure> {
            let (id, start, n) = self.current.take().expect("fala aberta");
            let text = if std::mem::take(&mut self.fail_first_final) {
                "[erro 301: Recognition request was canceled]".to_string()
            } else {
                format!("final {n}")
            };
            self.event(id, start, n, text, true);
            Ok(())
        }
    }

    fn partial_sessions(
        tx: &Sender<SttStreamEvent>,
        fail_first_final: bool,
    ) -> HashMap<AudioChannelSource, PartialSession> {
        [
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        ]
        .into_iter()
        .map(|ch| {
            let s = PartialSession {
                channel: ch,
                tx: tx.clone(),
                current: None,
                fail_first_final,
            };
            (ch, s)
        })
        .collect()
    }

    #[test]
    fn idle_recognizer_streams_the_utterance_live_with_partials() {
        let (res_tx, res_rx) = channel();
        let (out_tx, out_rx) = channel();
        let recognizer =
            SequentialRecognizer::spawn(partial_sessions(&res_tx, false), res_rx, out_tx);
        let mic = AudioChannelSource::LocalMic;
        recognizer.begin(mic, 0, vec![0.1; 4_800]);
        recognizer.push(mic, vec![0.1; 1_600]);

        // A legenda parcial chega enquanto a pessoa ainda fala (antes do `end`).
        let first = out_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!first.is_final);
        assert!(first.text.starts_with("parcial"));

        recognizer.end(chunk(mic, 0, 400));
        let stats = recognizer.finish();
        assert_eq!(
            stats,
            SequentialStats {
                submitted: 1,
                finals: 1,
                timeouts: 0,
                provider_errors: 0,
                live: 1,
            }
        );
        let finals: Vec<_> = out_rx.try_iter().filter(|e| e.is_final).collect();
        assert_eq!(finals.len(), 1);
        assert_eq!(finals[0].text, "final 6400", "pré-roll + áudio ao vivo");
    }

    #[test]
    fn busy_recognizer_holds_the_other_channel_without_cancellations() {
        let (res_tx, res_rx) = channel();
        let (out_tx, out_rx) = channel();
        let canceled = Arc::new(Mutex::new(0));
        let recognizer =
            SequentialRecognizer::spawn(racy_sessions(&res_tx, &canceled), res_rx, out_tx);
        let (mic, sys) = (
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        );
        // Você começa; o vídeo começa por cima e termina depois de você.
        recognizer.begin(mic, 0, vec![0.1; 1_600]);
        recognizer.begin(sys, 50, vec![0.1; 1_600]);
        recognizer.push(sys, vec![0.1; 1_600]);
        recognizer.push(mic, vec![0.1; 1_600]);
        recognizer.end(chunk(mic, 0, 200));
        std::thread::sleep(Duration::from_millis(100));
        recognizer.push(sys, vec![0.1; 1_600]);
        recognizer.end(chunk(sys, 50, 300));
        let stats = recognizer.finish();

        assert_eq!(*canceled.lock().unwrap(), 0, "nunca duas tarefas juntas");
        assert_eq!((stats.submitted, stats.finals, stats.timeouts), (2, 2, 0));
        assert_eq!(
            stats.live, 2,
            "o vídeo entra ao vivo assim que você termina"
        );
        let sys_final = out_rx
            .try_iter()
            .find(|e| e.is_final && e.channel == sys)
            .unwrap();
        assert_eq!(sys_final.start_ms, 50);
        assert_eq!(
            sys_final.end_ms,
            50 + 4_800 / 16,
            "o áudio acumulado na espera não se perde"
        );
    }

    /// Sessão cuja finalização falha, como o `finalizeAndFinishThroughEndOfInput` do
    /// `SpeechAnalyzer`: de forma assíncrona (final com erro) ou síncrona (`end_utterance` com
    /// `Err`). Conta as liberações: no `AppleSpeechSession`, o `Drop` chama o `destroy` nativo,
    /// que solta o analyzer de cada fala ainda aberta.
    struct FailingFinalizeSession {
        channel: AudioChannelSource,
        tx: Sender<SttStreamEvent>,
        current: Option<(u64, u64)>,
        sync_failure: bool,
        released: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl StreamingSttSession for FailingFinalizeSession {
        fn provider_id(&self) -> &'static str {
            "failing-finalize"
        }
        fn begin_utterance(&mut self, id: u64, start_ms: u64) -> Result<(), ProviderFailure> {
            self.current = Some((id, start_ms));
            Ok(())
        }
        fn push_audio(&mut self, _: &[f32]) -> Result<(), ProviderFailure> {
            Ok(())
        }
        fn end_utterance(&mut self) -> Result<(), ProviderFailure> {
            let (id, start) = self.current.take().expect("fala aberta");
            if self.sync_failure {
                return Err(ProviderFailure::Transient("finalização falhou".into()));
            }
            let _ = self.tx.send(SttStreamEvent {
                channel: self.channel,
                utterance_id: id,
                start_ms: start,
                end_ms: start,
                text: "[erro -99: finalização falhou]".into(),
                is_final: true,
                confidence: None,
                provider: "failing-finalize".into(),
            });
            Ok(())
        }
    }

    impl Drop for FailingFinalizeSession {
        fn drop(&mut self) {
            self.released
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn failed_finalization_releases_the_sessions_without_stalling_the_queue() {
        let (res_tx, res_rx) = channel();
        let (out_tx, out_rx) = channel();
        let released = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (mic, sys) = (
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        );
        let sessions = HashMap::from([
            (
                mic,
                FailingFinalizeSession {
                    channel: mic,
                    tx: res_tx.clone(),
                    current: None,
                    sync_failure: false,
                    released: Arc::clone(&released),
                },
            ),
            (
                sys,
                FailingFinalizeSession {
                    channel: sys,
                    tx: res_tx.clone(),
                    current: None,
                    sync_failure: true,
                    released: Arc::clone(&released),
                },
            ),
        ]);
        // Prazo longo: se a fila esperasse por um final que nunca vem, o teste estouraria o tempo.
        let recognizer = SequentialRecognizer::spawn_with_grace(
            sessions,
            res_rx,
            out_tx,
            Duration::from_secs(30),
        );
        let started = Instant::now();
        recognizer.begin(mic, 0, vec![0.1; 1_600]);
        recognizer.end(chunk(mic, 0, 100));
        recognizer.submit(chunk(sys, 200, 100));
        let stats = recognizer.finish();

        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a falha não trava a fila"
        );
        assert_eq!(
            released.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "as duas sessões são liberadas no fim, mesmo com a finalização falhando"
        );
        // Mic: ao vivo falha, é refeito inteiro uma vez e falha de novo. Sistema: falha síncrona.
        assert_eq!(
            stats,
            SequentialStats {
                submitted: 3,
                finals: 0,
                timeouts: 0,
                provider_errors: 3,
                live: 1,
            }
        );
        assert!(
            out_rx.try_iter().all(|e| e.is_error()),
            "nenhum erro vira texto de transcrição"
        );
    }

    /// Motor falso que devolve, em ordem, os textos de um roteiro: um final por fala.
    struct ScriptedSession {
        channel: AudioChannelSource,
        tx: Sender<SttStreamEvent>,
        script: VecDeque<&'static str>,
        current: Option<(u64, u64)>,
    }

    impl StreamingSttSession for ScriptedSession {
        fn provider_id(&self) -> &'static str {
            "scripted"
        }
        fn begin_utterance(&mut self, id: u64, start_ms: u64) -> Result<(), ProviderFailure> {
            self.current = Some((id, start_ms));
            Ok(())
        }
        fn push_audio(&mut self, _: &[f32]) -> Result<(), ProviderFailure> {
            Ok(())
        }
        fn end_utterance(&mut self) -> Result<(), ProviderFailure> {
            let (id, start) = self.current.take().expect("fala aberta");
            let _ = self.tx.send(SttStreamEvent {
                channel: self.channel,
                utterance_id: id,
                start_ms: start,
                end_ms: start + 100,
                text: self.script.pop_front().unwrap_or("").to_string(),
                is_final: true,
                confidence: Some(0.9),
                provider: "scripted".into(),
            });
            Ok(())
        }
    }

    #[test]
    fn finals_without_speech_are_forwarded_but_not_counted() {
        let (res_tx, res_rx) = channel();
        let (out_tx, out_rx) = channel();
        let mic = AudioChannelSource::LocalMic;
        let sessions = HashMap::from([(
            mic,
            ScriptedSession {
                channel: mic,
                tx: res_tx.clone(),
                script: VecDeque::from([".", "[BLANK_AUDIO]", "olá, tudo bem?"]),
                current: None,
            },
        )]);
        let recognizer = SequentialRecognizer::spawn(sessions, res_rx, out_tx);
        for i in 0..3 {
            recognizer.submit(chunk(mic, i * 1_000, 300));
        }
        let stats = recognizer.finish();

        assert_eq!(
            (stats.submitted, stats.finals, stats.timeouts),
            (3, 1, 0),
            "só o texto real conta; as 3 falas foram abertas e fechadas"
        );
        assert_eq!(stats.provider_errors, 0);
        let texts: Vec<String> = out_rx
            .try_iter()
            .filter(|e| e.is_final)
            .map(|e| e.text)
            .collect();
        assert_eq!(
            texts,
            [".", "[BLANK_AUDIO]", "olá, tudo bem?"],
            "os finais seguem para a saída como antes: o filtro de texto é da CLI"
        );
    }

    #[test]
    fn failed_live_utterance_is_recognized_again_whole() {
        let (res_tx, res_rx) = channel();
        let (out_tx, out_rx) = channel();
        let recognizer =
            SequentialRecognizer::spawn(partial_sessions(&res_tx, true), res_rx, out_tx);
        let mic = AudioChannelSource::LocalMic;
        recognizer.begin(mic, 0, vec![0.1; 1_600]);
        recognizer.end(chunk(mic, 0, 300));
        let stats = recognizer.finish();

        assert_eq!(
            (
                stats.submitted,
                stats.finals,
                stats.provider_errors,
                stats.live
            ),
            (2, 1, 1, 1)
        );
        let finals: Vec<_> = out_rx
            .try_iter()
            .filter(|e| e.is_final && !e.is_error())
            .collect();
        assert_eq!(finals.len(), 1);
        assert_eq!(finals[0].text, "final 4800", "refeita com a fala inteira");
    }
}
