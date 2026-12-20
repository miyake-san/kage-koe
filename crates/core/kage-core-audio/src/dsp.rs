//! DSP fora do thread RT: downmix para mono, reamostragem em streaming (`rubato`) e alinhamento
//! dual-track para o arquivo em disco.

use std::collections::VecDeque;

use rubato::{FftFixedInOut, Resampler};

/// Média dos canais de um buffer intercalado.
pub fn downmix_to_mono(samples: &[f32], channels: u16, out: &mut Vec<f32>) {
    let ch = usize::from(channels.max(1));
    if ch == 1 {
        out.extend_from_slice(samples);
        return;
    }
    let scale = 1.0 / ch as f32;
    out.extend(
        samples
            .chunks_exact(ch)
            .map(|frame| frame.iter().sum::<f32>() * scale),
    );
}

/// Reamostrador mono em streaming: aceita blocos de qualquer tamanho e entrega o que estiver pronto.
/// Quando as taxas coincidem, é passthrough (zero custo).
pub struct StreamResampler {
    from_hz: u32,
    to_hz: u32,
    inner: Option<FftFixedInOut<f32>>,
    pending: Vec<f32>,
}

impl StreamResampler {
    pub fn new(from_hz: u32, to_hz: u32) -> Self {
        let inner = (from_hz != to_hz && from_hz > 0 && to_hz > 0)
            .then(|| FftFixedInOut::<f32>::new(from_hz as usize, to_hz as usize, 1024, 1).ok())
            .flatten();
        Self {
            from_hz,
            to_hz,
            inner,
            pending: Vec::new(),
        }
    }

    pub fn from_hz(&self) -> u32 {
        self.from_hz
    }

    pub fn to_hz(&self) -> u32 {
        self.to_hz
    }

    /// Frames de entrada recebidos e ainda sem saída (esperando completar um bloco).
    pub fn pending_frames(&self) -> usize {
        self.pending.len()
    }

    /// Processa `input` e anexa a saída disponível em `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let Some(resampler) = self.inner.as_mut() else {
            out.extend_from_slice(input);
            return;
        };
        self.pending.extend_from_slice(input);
        loop {
            let need = resampler.input_frames_next();
            if self.pending.len() < need {
                break;
            }
            let chunk = [&self.pending[..need]];
            if let Ok(result) = resampler.process(&chunk, None) {
                out.extend_from_slice(&result[0]);
            }
            self.pending.drain(..need);
        }
    }

    /// Esvazia o resto (preenchendo com zeros até um bloco completo) no fim da sessão.
    pub fn flush(&mut self, out: &mut Vec<f32>) {
        let Some(resampler) = self.inner.as_mut() else {
            return;
        };
        if self.pending.is_empty() {
            return;
        }
        let need = resampler.input_frames_next();
        let real = self.pending.len().min(need);
        let expected_out = (real as u64 * u64::from(self.to_hz) / u64::from(self.from_hz)) as usize;
        self.pending.resize(need, 0.0);
        if let Ok(result) = resampler.process(&[&self.pending[..]], None) {
            out.extend_from_slice(&result[0][..expected_out.min(result[0].len())]);
        }
        self.pending.clear();
    }
}

/// Junta duas trilhas mono (mic, sistema) na mesma taxa em frames estéreo `[mic, sistema]`.
///
/// As fontes têm relógios independentes; quando uma trilha atrasa mais que `max_lead_frames`
/// (dispositivo trocando, stream parado), a trilha atrasada é preenchida com silêncio para que a
/// outra nunca seja perdida nem fique desalinhada indefinidamente.
///
/// O silêncio entra sempre **no fim** da fila da trilha atrasada, depois de tudo o que ela já
/// empurrou. Quem usa o alinhador (a ingestão) lê [`Self::padded_frames_per_track`] para pôr o
/// mesmo silêncio na análise daquela trilha e não inseri-lo de novo quando ela voltar.
pub struct DualTrackAligner {
    mic: VecDeque<f32>,
    system: VecDeque<f32>,
    max_lead_frames: usize,
    /// Silêncio inserido por trilha: `[mic, sistema]`.
    padded: [u64; 2],
}

impl DualTrackAligner {
    pub fn new(max_lead_frames: usize) -> Self {
        Self {
            mic: VecDeque::new(),
            system: VecDeque::new(),
            max_lead_frames,
            padded: [0; 2],
        }
    }

    pub fn push_mic(&mut self, samples: &[f32]) {
        self.mic.extend(samples);
    }

    pub fn push_system(&mut self, samples: &[f32]) {
        self.system.extend(samples);
    }

    /// Frames de silêncio inseridos para compensar atraso de uma das trilhas (as duas somadas).
    pub fn padded_frames(&self) -> u64 {
        self.padded[0] + self.padded[1]
    }

    /// Frames de silêncio inseridos em cada trilha: `[mic, sistema]`.
    pub fn padded_frames_per_track(&self) -> [u64; 2] {
        self.padded
    }

    /// Emite em `out` os frames estéreo prontos. Com `finish = true`, completa a trilha menor com zeros.
    pub fn drain_into(&mut self, out: &mut Vec<f32>, finish: bool) {
        let lead = self.mic.len().abs_diff(self.system.len());
        if finish || lead > self.max_lead_frames {
            let excess = if finish {
                lead
            } else {
                lead - self.max_lead_frames
            };
            let (lagging, idx) = if self.mic.len() < self.system.len() {
                (&mut self.mic, 0)
            } else {
                (&mut self.system, 1)
            };
            lagging.extend(std::iter::repeat_n(0.0, excess));
            self.padded[idx] += excess as u64;
        }
        let ready = self.mic.len().min(self.system.len());
        out.reserve(ready * 2);
        for (m, s) in self.mic.drain(..ready).zip(self.system.drain(..ready)) {
            out.push(m);
            out.push(s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.5)
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn downmixes_stereo() {
        let mut out = Vec::new();
        downmix_to_mono(&[1.0, 0.0, 0.5, 0.5, -1.0, 1.0], 2, &mut out);
        assert_eq!(out, vec![0.5, 0.5, 0.0]);
    }

    #[test]
    fn resamples_48k_to_16k_preserving_length_and_energy() {
        let input = sine(440.0, 48_000, 48_000); // 1 s
        let mut r = StreamResampler::new(48_000, 16_000);
        let mut out = Vec::new();
        for block in input.chunks(733) {
            r.process(block, &mut out); // blocos de tamanho arbitrário
        }
        r.flush(&mut out);
        assert!(
            (out.len() as i64 - 16_000).abs() <= 1_100,
            "len = {}",
            out.len()
        );
        // Ignora o atraso inicial do filtro ao medir energia.
        let steady = &out[2_000..out.len() - 2_000];
        assert!(
            (rms(steady) - 0.5 / 2f32.sqrt()).abs() < 0.02,
            "rms = {}",
            rms(steady)
        );
    }

    #[test]
    fn same_rate_is_passthrough() {
        let mut r = StreamResampler::new(48_000, 48_000);
        let mut out = Vec::new();
        r.process(&[0.1, 0.2, 0.3], &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3]);
        assert_eq!(r.pending_frames(), 0);
    }

    #[test]
    fn resampler_reports_input_still_waiting_for_a_block() {
        let mut r = StreamResampler::new(44_100, 48_000);
        let mut out = Vec::new();
        r.process(&[0.1; 441], &mut out);
        assert!(out.is_empty(), "bloco incompleto ainda não sai");
        assert_eq!(r.pending_frames(), 441);
        r.process(&[0.1; 2_000], &mut out);
        assert!(!out.is_empty());
        assert!(r.pending_frames() < 2_441);
        r.flush(&mut out);
        assert_eq!(r.pending_frames(), 0);
    }

    #[test]
    fn aligner_interleaves_mic_and_system() {
        let mut a = DualTrackAligner::new(100);
        a.push_mic(&[1.0, 2.0, 3.0]);
        a.push_system(&[10.0, 20.0]);
        let mut out = Vec::new();
        a.drain_into(&mut out, false);
        assert_eq!(out, vec![1.0, 10.0, 2.0, 20.0]);
        a.drain_into(&mut out, true);
        assert_eq!(&out[4..], &[3.0, 0.0]);
        assert_eq!(a.padded_frames(), 1);
    }

    #[test]
    fn aligner_pads_lagging_track_beyond_max_lead() {
        let mut a = DualTrackAligner::new(10);
        a.push_mic(&[0.5; 50]); // sistema parado (ex.: troca de dispositivo)
        let mut out = Vec::new();
        a.drain_into(&mut out, false);
        assert_eq!(out.len(), 40 * 2, "emite tudo além do lead máximo");
        assert_eq!(a.padded_frames(), 40);
    }

    #[test]
    fn aligner_reports_padding_per_track() {
        let mut a = DualTrackAligner::new(10);
        let mut out = Vec::new();
        a.push_mic(&[0.5; 50]); // sistema parado: 40 de silêncio no sistema
        a.drain_into(&mut out, false);
        assert_eq!(a.padded_frames_per_track(), [0, 40]);
        a.push_system(&[0.2; 70]); // sistema volta à frente: 50 de silêncio no mic
        a.drain_into(&mut out, false);
        assert_eq!(a.padded_frames_per_track(), [50, 40]);
        a.push_mic(&[0.5; 15]);
        a.drain_into(&mut out, true); // fim: completa o sistema (10 na fila contra 15 do mic)
        assert_eq!(a.padded_frames_per_track(), [50, 45]);
        assert_eq!(a.padded_frames(), 95);
        // O silêncio entra no fim da fila da trilha atrasada, depois do que ela já empurrou.
        let system: Vec<f32> = out.iter().skip(1).step_by(2).copied().collect();
        assert_eq!(system.len(), 115);
        assert_eq!(&system[..40], &[0.0; 40]);
        assert_eq!(&system[40..110], &[0.2; 70]);
        assert_eq!(&system[110..], &[0.0; 5]);
    }
}
