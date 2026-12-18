//! STT em streaming, uma tarefa de reconhecimento por fala (RFC 07 §6.1.2).
//!
//! O VAD (`kage-core-vad`) decide quando uma fala começa e termina; o [`LiveTranscriber`] abre uma
//! "utterance" no reconhecedor ao confirmar a fala, envia o áudio ao vivo (legendas parciais) e a
//! fecha no hangover de silêncio (texto final). Isso:
//! - respeita o limite de ~60 s do `SFSpeechRecognizer` (o segmento máximo de reunião é 10 s);
//! - alinha o texto final às frases, com timestamps da trilha da sessão;
//! - serve igual para provedores de nuvem (Deepgram, OpenAI Realtime, Gemini Live), que só
//!   precisam implementar [`StreamingSttSession`].
//!
//! Resultados chegam de forma assíncrona como [`SttStreamEvent`] pelo canal entregue ao provedor.

use kage_core_bus::{AudioChannelSource, SessionId, TranscriptSegment};
use kage_core_router::ProviderFailure;
use kage_core_vad::{
    SegmentEvent, SpeechSegmenter, VadError, VadSpeechChunk, VoiceActivityDetector,
};

/// Hipótese (parcial) ou resultado final de uma fala.
#[derive(Debug, Clone, PartialEq)]
pub struct SttStreamEvent {
    pub channel: AudioChannelSource,
    pub utterance_id: u64,
    /// Na trilha da sessão.
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub is_final: bool,
    pub confidence: Option<f32>,
    pub provider: String,
}

impl SttStreamEvent {
    /// Resultado final que, na verdade, é um erro do provedor (`[erro <código>: …]`): não é fala e
    /// não deve ir para a transcrição.
    pub fn is_error(&self) -> bool {
        self.text.starts_with("[erro")
    }

    /// Segmento sem idioma (`language = None`): o evento não diz em que locale foi reconhecido.
    /// Quem montou a sessão do canal sabe; use [`SttStreamEvent::to_segment_in`].
    pub fn to_segment(&self, session_id: SessionId) -> TranscriptSegment {
        self.to_segment_in(session_id, None)
    }

    /// Segmento com o idioma (tag BCP-47) com que o canal foi reconhecido, por exemplo o locale
    /// passado à sessão do canal (`--lang` para "Você", `--lang-remote` para "Remoto").
    pub fn to_segment_in(
        &self,
        session_id: SessionId,
        language: Option<&str>,
    ) -> TranscriptSegment {
        TranscriptSegment {
            session_id,
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            channel: self.channel,
            speaker_id: None,
            text: self.text.clone(),
            is_final: self.is_final,
            provider: self.provider.clone(),
            confidence: self.confidence,
            language: language.map(str::to_string),
        }
    }
}

/// Sessão de reconhecimento em streaming de UM canal.
pub trait StreamingSttSession: Send {
    fn provider_id(&self) -> &'static str;
    /// Abre uma fala que começa em `start_ms` (posição na trilha da sessão).
    fn begin_utterance(&mut self, utterance_id: u64, start_ms: u64) -> Result<(), ProviderFailure>;
    /// Áudio mono a 16 kHz da fala aberta.
    fn push_audio(&mut self, samples_16khz: &[f32]) -> Result<(), ProviderFailure>;
    /// Fecha a fala aberta; o resultado final chega depois, de forma assíncrona.
    fn end_utterance(&mut self) -> Result<(), ProviderFailure>;
}

/// Contadores do [`LiveTranscriber`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveStats {
    pub utterances: u64,
    /// Falhas do provedor ignoradas: o STT nunca derruba a captura (AGENTS.md §2).
    pub provider_errors: u64,
}

/// VAD + reconhecedor em streaming de um canal físico.
pub struct LiveTranscriber<D: VoiceActivityDetector, S: StreamingSttSession> {
    segmenter: SpeechSegmenter<D>,
    session: S,
    next_utterance: u64,
    open: bool,
    stats: LiveStats,
    last_error: Option<ProviderFailure>,
}

impl<D: VoiceActivityDetector, S: StreamingSttSession> LiveTranscriber<D, S> {
    pub fn new(segmenter: SpeechSegmenter<D>, session: S) -> Self {
        Self {
            segmenter,
            session,
            next_utterance: 0,
            open: false,
            stats: LiveStats::default(),
            last_error: None,
        }
    }

    pub fn channel(&self) -> AudioChannelSource {
        self.segmenter.channel()
    }

    pub fn stats(&self) -> LiveStats {
        self.stats
    }

    pub fn last_error(&self) -> Option<&ProviderFailure> {
        self.last_error.as_ref()
    }

    /// Alimenta áudio mono a 16 kHz (blocos de qualquer tamanho). Devolve as falas fechadas
    /// (úteis para reprocessar em lote, ex.: Whisper ou nuvem, e para diarização).
    pub fn push(&mut self, samples: &[f32]) -> Result<Vec<VadSpeechChunk>, VadError> {
        let events = self.segmenter.push_events(samples)?;
        Ok(self.drive(events))
    }

    /// Encerra a trilha (fim da sessão): fecha a fala em andamento.
    pub fn finish(&mut self) -> Vec<VadSpeechChunk> {
        let events = self.segmenter.flush_events();
        let mut chunks = self.drive(events);
        if self.open {
            // Fala aberta sem `Ended` (não confirmada): fecha mesmo assim para liberar a tarefa.
            self.open = false;
            let result = self.session.end_utterance();
            self.note(result);
        }
        chunks.shrink_to_fit();
        chunks
    }

    fn drive(&mut self, events: Vec<SegmentEvent>) -> Vec<VadSpeechChunk> {
        let mut chunks = Vec::new();
        for event in events {
            match event {
                SegmentEvent::Started { start_ms, samples } => {
                    let id = self.next_utterance;
                    self.next_utterance += 1;
                    self.stats.utterances += 1;
                    let result = self.session.begin_utterance(id, start_ms);
                    self.open = result.is_ok();
                    self.note(result);
                    if self.open && !samples.is_empty() {
                        let result = self.session.push_audio(&samples);
                        self.note(result);
                    }
                }
                SegmentEvent::Continued { samples } => {
                    if self.open {
                        let result = self.session.push_audio(&samples);
                        self.note(result);
                    }
                }
                SegmentEvent::Ended { chunk } => {
                    if self.open {
                        self.open = false;
                        let result = self.session.end_utterance();
                        self.note(result);
                    }
                    chunks.push(chunk);
                }
            }
        }
        chunks
    }

    fn note(&mut self, result: Result<(), ProviderFailure>) {
        if let Err(e) = result {
            self.stats.provider_errors += 1;
            self.last_error = Some(e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kage_core_vad::{EnergyVad, VadConfig};
    use std::sync::{Arc, Mutex};
    use uuid::Uuid;

    #[derive(Debug, Clone, PartialEq)]
    enum Call {
        Begin(u64, u64),
        Push(usize),
        End,
    }

    #[derive(Clone, Default)]
    struct FakeSession {
        calls: Arc<Mutex<Vec<Call>>>,
        fail_begin: bool,
    }

    impl StreamingSttSession for FakeSession {
        fn provider_id(&self) -> &'static str {
            "fake"
        }
        fn begin_utterance(&mut self, id: u64, start_ms: u64) -> Result<(), ProviderFailure> {
            if self.fail_begin {
                return Err(ProviderFailure::Transient("indisponível".into()));
            }
            self.calls.lock().unwrap().push(Call::Begin(id, start_ms));
            Ok(())
        }
        fn push_audio(&mut self, samples: &[f32]) -> Result<(), ProviderFailure> {
            self.calls.lock().unwrap().push(Call::Push(samples.len()));
            Ok(())
        }
        fn end_utterance(&mut self) -> Result<(), ProviderFailure> {
            self.calls.lock().unwrap().push(Call::End);
            Ok(())
        }
    }

    const RATE: usize = 16_000;

    fn tone(ms: usize) -> Vec<f32> {
        (0..RATE * ms / 1000)
            .map(|i| (i as f32 * 0.0864).sin() * 0.3)
            .collect()
    }

    fn quiet(ms: usize) -> Vec<f32> {
        (0..RATE * ms / 1000)
            .map(|i| if i % 2 == 0 { 3e-4 } else { -3e-4 })
            .collect()
    }

    fn transcriber(session: FakeSession) -> LiveTranscriber<EnergyVad, FakeSession> {
        let seg = SpeechSegmenter::new(
            EnergyVad::new(512),
            VadConfig::meeting_default(),
            Uuid::nil(),
            AudioChannelSource::LocalMic,
        );
        LiveTranscriber::new(seg, session)
    }

    fn feed(
        t: &mut LiveTranscriber<EnergyVad, FakeSession>,
        parts: &[Vec<f32>],
    ) -> Vec<VadSpeechChunk> {
        let mut chunks = Vec::new();
        for p in parts {
            for block in p.chunks(320) {
                chunks.extend(t.push(block).unwrap());
            }
        }
        chunks.extend(t.finish());
        chunks
    }

    #[test]
    fn opens_streams_and_closes_one_task_per_utterance() {
        let session = FakeSession::default();
        let calls = Arc::clone(&session.calls);
        let mut t = transcriber(session);
        let chunks = feed(
            &mut t,
            &[
                quiet(1_000),
                tone(1_200),
                quiet(1_500),
                tone(900),
                quiet(1_500),
            ],
        );

        assert_eq!(chunks.len(), 2);
        let calls = calls.lock().unwrap();
        let begins: Vec<_> = calls
            .iter()
            .filter(|c| matches!(c, Call::Begin(..)))
            .collect();
        assert_eq!(
            begins,
            vec![
                &Call::Begin(0, chunks[0].start_ms),
                &Call::Begin(1, chunks[1].start_ms)
            ]
        );
        assert_eq!(calls.iter().filter(|c| **c == Call::End).count(), 2);
        // Áudio enviado ao vivo entre o início e o fim de cada fala.
        let pushed: usize = calls
            .iter()
            .map(|c| if let Call::Push(n) = c { *n } else { 0 })
            .sum();
        let speech: usize = chunks.iter().map(|c| c.samples_16khz_mono.len()).sum();
        assert!(pushed >= speech);
        assert_eq!(
            t.stats(),
            LiveStats {
                utterances: 2,
                provider_errors: 0
            }
        );
    }

    #[test]
    fn utterance_in_progress_is_closed_on_finish() {
        let session = FakeSession::default();
        let calls = Arc::clone(&session.calls);
        let mut t = transcriber(session);
        for block in [quiet(800), tone(1_500)] {
            t.push(&block).unwrap();
        }
        assert!(!calls.lock().unwrap().contains(&Call::End));
        let chunks = t.finish();
        assert_eq!(chunks.len(), 1);
        assert_eq!(calls.lock().unwrap().last(), Some(&Call::End));
    }

    #[test]
    fn provider_failures_never_stop_segmentation() {
        let session = FakeSession {
            fail_begin: true,
            ..FakeSession::default()
        };
        let calls = Arc::clone(&session.calls);
        let mut t = transcriber(session);
        let chunks = feed(&mut t, &[quiet(1_000), tone(1_200), quiet(1_500)]);

        assert_eq!(
            chunks.len(),
            1,
            "a fala continua sendo segmentada (e pode ir para reprocessamento)"
        );
        assert!(
            calls.lock().unwrap().is_empty(),
            "nada é enviado a uma tarefa que não abriu"
        );
        assert_eq!(t.stats().provider_errors, 1);
        assert!(t.last_error().is_some());
    }

    #[test]
    fn stream_events_convert_to_transcript_segments() {
        let event = SttStreamEvent {
            channel: AudioChannelSource::SystemAudio,
            utterance_id: 3,
            start_ms: 1_000,
            end_ms: 2_500,
            text: "bom dia".into(),
            is_final: true,
            confidence: Some(0.9),
            provider: "apple_speech".into(),
        };
        let seg = event.to_segment(Uuid::nil());
        assert_eq!(
            (seg.start_ms, seg.end_ms, seg.is_final),
            (1_000, 2_500, true)
        );
        assert_eq!(seg.channel, AudioChannelSource::SystemAudio);
        assert_eq!(seg.provider, "apple_speech");
        assert_eq!(seg.language, None, "o evento sozinho não sabe o idioma");

        let seg = event.to_segment_in(Uuid::nil(), Some("en-US"));
        assert_eq!(seg.language.as_deref(), Some("en-US"));
        assert_eq!((seg.text.as_str(), seg.start_ms), ("bom dia", 1_000));
    }
}
