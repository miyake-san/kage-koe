//! Reconhecimento sequencial: uma fala por vez, em todos os canais.
//!
//! Teste em hardware (2026-12-07): com mic e áudio do sistema falando ao mesmo tempo, o
//! `SFSpeechRecognizer` on-device cancela a tarefa em andamento ao abrir outra no mesmo processo
//! (`erro 301: Recognition request was canceled`); 11 de 20 falas se perderam. Este módulo
//! serializa as falas já fechadas pelo VAD numa fila única: a próxima só começa quando o
//! resultado final da anterior chega (ou o tempo limite estoura).
//!
//! Troca: não há legenda parcial ao vivo, mas nenhuma fala se perde. O reconhecimento on-device é
//! mais rápido que o tempo real, então o texto chega ~1–2 s depois do fim de cada frase.
//! Provedores que aceitam sessões paralelas (nuvem) podem continuar usando o `LiveTranscriber`.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kage_core_bus::AudioChannelSource;
use kage_core_vad::VadSpeechChunk;

use crate::streaming::{StreamingSttSession, SttStreamEvent};

/// Margem além da duração da fala para esperar o resultado final.
const FINAL_GRACE: Duration = Duration::from_secs(10);
/// Quantas amostras enviar por vez ao reconhecedor (1 s a 16 kHz).
const PUSH_BLOCK: usize = 16_000;

/// Contadores da fila.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SequentialStats {
    pub submitted: u64,
    pub finals: u64,
    /// Falas que não receberam resultado final dentro do prazo.
    pub timeouts: u64,
    pub provider_errors: u64,
}

enum Job {
    Chunk(VadSpeechChunk),
    Shutdown,
}

/// Fila única de reconhecimento sobre uma sessão por canal.
pub struct SequentialRecognizer {
    jobs: Sender<Job>,
    worker: Option<JoinHandle<SequentialStats>>,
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
        let worker = std::thread::Builder::new()
            .name("kage-stt-sequential".into())
            .spawn(move || run(sessions, job_rx, results, output, final_grace))
            .expect("falha ao criar a thread de reconhecimento");
        Self {
            jobs,
            worker: Some(worker),
        }
    }

    /// Enfileira uma fala fechada pelo VAD. Nunca bloqueia a ingestão de áudio.
    pub fn submit(&self, chunk: VadSpeechChunk) {
        let _ = self.jobs.send(Job::Chunk(chunk));
    }

    /// Processa o que restou na fila e encerra. Devolve os contadores.
    pub fn finish(mut self) -> SequentialStats {
        let _ = self.jobs.send(Job::Shutdown);
        self.worker
            .take()
            .and_then(|w| w.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for SequentialRecognizer {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.jobs.send(Job::Shutdown);
            let _ = worker.join();
        }
    }
}

fn run<S: StreamingSttSession>(
    mut sessions: HashMap<AudioChannelSource, S>,
    jobs: Receiver<Job>,
    results: Receiver<SttStreamEvent>,
    output: Sender<SttStreamEvent>,
    final_grace: Duration,
) -> SequentialStats {
    let mut stats = SequentialStats::default();
    let mut next_id: HashMap<AudioChannelSource, u64> = HashMap::new();

    while let Ok(Job::Chunk(chunk)) = jobs.recv() {
        stats.submitted += 1;
        // Repassa eventos atrasados de falas anteriores antes de começar outra.
        while let Ok(ev) = results.try_recv() {
            let _ = output.send(ev);
        }
        let Some(session) = sessions.get_mut(&chunk.channel) else {
            continue;
        };
        let id = next_id.entry(chunk.channel).or_insert(0);
        let utterance = *id;
        *id += 1;

        let sent = session
            .begin_utterance(utterance, chunk.start_ms)
            .and_then(|_| {
                chunk
                    .samples_16khz_mono
                    .chunks(PUSH_BLOCK)
                    .try_for_each(|block| session.push_audio(block))
            })
            .and_then(|_| session.end_utterance());
        if sent.is_err() {
            stats.provider_errors += 1;
            continue;
        }

        let budget =
            Duration::from_millis(chunk.end_ms.saturating_sub(chunk.start_ms)) + final_grace;
        let deadline = Instant::now() + budget;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match results.recv_timeout(left) {
                Ok(ev) => {
                    let done =
                        ev.is_final && ev.channel == chunk.channel && ev.utterance_id == utterance;
                    if done {
                        if ev.text.starts_with("[erro") {
                            stats.provider_errors += 1;
                        } else {
                            stats.finals += 1;
                        }
                    }
                    let _ = output.send(ev);
                    if done {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    stats.timeouts += 1;
                    break;
                }
                Err(RecvTimeoutError::Disconnected) => return stats,
            }
        }
    }
    // Eventos que chegaram depois da última fala.
    while let Ok(ev) = results.try_recv() {
        let _ = output.send(ev);
    }
    stats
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
        let active = Arc::new(Mutex::new(None));
        let canceled = Arc::new(Mutex::new(0));
        let mut sessions = HashMap::new();
        for ch in [
            AudioChannelSource::LocalMic,
            AudioChannelSource::SystemAudio,
        ] {
            sessions.insert(
                ch,
                RacySession {
                    channel: ch,
                    tx: res_tx.clone(),
                    active: Arc::clone(&active),
                    current: None,
                    canceled: Arc::clone(&canceled),
                },
            );
        }
        let recognizer = SequentialRecognizer::spawn(sessions, res_rx, out_tx);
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
                provider_errors: 0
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
        let (out_tx, _out_rx) = channel();
        let sessions = HashMap::from([(AudioChannelSource::LocalMic, SilentSession)]);
        let grace = Duration::from_millis(200);
        let recognizer = SequentialRecognizer::spawn_with_grace(sessions, res_rx, out_tx, grace);
        recognizer.submit(chunk(AudioChannelSource::LocalMic, 0, 100));
        recognizer.submit(chunk(AudioChannelSource::LocalMic, 200, 100));
        let started = Instant::now();
        let stats = recognizer.finish();
        assert_eq!(
            stats.timeouts, 2,
            "cada fala sem final estoura o prazo e a fila segue"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
