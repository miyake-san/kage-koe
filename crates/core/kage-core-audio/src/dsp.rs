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
///
/// **Atraso do filtro.** O reamostrador por FFT (`rubato`) é de fase linear: tudo que entra sai
/// `output_delay()` frames depois (metade do bloco de saída: ~10,7 ms de 48 para 16 kHz, ~15 ms
/// de 44,1 para 16 kHz, ~32 ms de 16 para 48 kHz). [`Self::new`] mantém esse comportamento (a
/// saída começa com o pré-rolamento do filtro). [`Self::new_delay_compensated`] descarta o
/// pré-rolamento e, no [`Self::flush`], tira o final que o filtro ainda guardava: o frame `k` da
/// saída corresponde então ao instante `k / to_hz` da entrada, e a saída total tem exatamente
/// `entrada × to_hz / from_hz` frames.
pub struct StreamResampler {
    from_hz: u32,
    to_hz: u32,
    inner: Option<FftFixedInOut<f32>>,
    pending: Vec<f32>,
    compensate_delay: bool,
    /// Frames de saída ainda a descartar (o pré-rolamento do filtro): só no modo compensado.
    skip_out: usize,
    /// Frames de entrada recebidos desde a criação.
    in_frames: u64,
    /// Frames zero seguidos no fim da entrada recebida (todos, se só chegou zero).
    zero_run: u64,
    /// Frames de saída entregues a quem chamou (já sem o pré-rolamento descartado).
    out_frames: u64,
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
            compensate_delay: false,
            skip_out: 0,
            in_frames: 0,
            zero_run: 0,
            out_frames: 0,
        }
    }

    /// Como [`Self::new`], mas a saída fica na mesma linha do tempo da entrada: o pré-rolamento
    /// do filtro (`output_delay()`) é descartado e o [`Self::flush`] entrega o final que o
    /// filtro ainda guardava.
    pub fn new_delay_compensated(from_hz: u32, to_hz: u32) -> Self {
        let mut r = Self::new(from_hz, to_hz);
        r.compensate_delay = true;
        r.skip_out = r.inner.as_ref().map_or(0, |r| r.output_delay());
        r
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

    /// Atraso do filtro, em frames de saída: o frame `k` da saída depende de entrada até cerca
    /// de `k + output_delay_frames()` (fase linear). Zero no passthrough. Vale com ou sem
    /// compensação: a compensação só descarta o pré-rolamento, a dependência continua.
    pub fn output_delay_frames(&self) -> usize {
        self.inner.as_ref().map_or(0, |r| r.output_delay())
    }

    /// Frames de saída (na taxa de saída) que a entrada já recebida deveria ter produzido e
    /// que ainda não foram entregues: a entrada esperando um bloco **mais** o atraso do filtro,
    /// quando compensado. Entrada recebida = entregue + isto (arredondado para baixo). É o que
    /// falta para a saída alcançar a linha do tempo da entrada. Zero no passthrough.
    pub fn owed_frames(&self) -> u64 {
        if self.inner.is_none() {
            return 0;
        }
        let due = u128::from(self.in_frames) * u128::from(self.to_hz) / u128::from(self.from_hz);
        u64::try_from(due)
            .unwrap_or(u64::MAX)
            .saturating_sub(self.out_frames)
    }

    /// Anexa a saída de um bloco ao `out`, descartando o que ainda for pré-rolamento.
    fn emit(skip_out: &mut usize, out_frames: &mut u64, block: &[f32], out: &mut Vec<f32>) {
        let skip = (*skip_out).min(block.len());
        *skip_out -= skip;
        out.extend_from_slice(&block[skip..]);
        *out_frames += (block.len() - skip) as u64;
    }

    /// O filtro está zerado e a entrada que espera um bloco é só zeros: mais silêncio de entrada
    /// só produz silêncio de saída, sem precisar passar pela FFT. Vale quando o último frame
    /// diferente de zero já saiu do bloco em que entrou **e** pelo menos um bloco inteiro de
    /// zeros foi processado depois dele (a sobreposição, a cauda da convolução do bloco
    /// anterior, é então exatamente zero).
    fn filter_is_quiet(&self) -> bool {
        let Some(resampler) = self.inner.as_ref() else {
            return false;
        };
        if self.skip_out > 0 {
            return false;
        }
        if self.zero_run >= self.in_frames {
            return true; // nunca entrou nada além de zeros
        }
        let need = resampler.input_frames_next() as u64;
        let last_nonzero = self.in_frames - self.zero_run; // frames até o último não-zero
        let block_of_last = (last_nonzero - 1) / need;
        let blocks_done = (self.in_frames - self.pending.len() as u64) / need;
        blocks_done >= block_of_last + 2
    }

    /// Processa `frames` de silêncio (zeros) e anexa a saída em `out`. A saída é idêntica à de
    /// [`Self::process`] com um buffer de zeros, mas quando o filtro já está zerado
    /// ([`Self::filter_is_quiet`]) os blocos de zeros não passam pela FFT: uma lacuna de 30 min
    /// custa um `memset`, não 56 mil FFTs por reamostrador (e não depende da duração só para
    /// achar que ela é silêncio).
    pub fn process_silence(&mut self, frames: usize, out: &mut Vec<f32>) {
        if self.inner.is_none() {
            self.in_frames += frames as u64;
            self.out_frames += frames as u64;
            out.resize(out.len() + frames, 0.0);
            return;
        }
        let mut left = frames;
        while left > 0 {
            if self.filter_is_quiet() {
                self.skip_quiet_input(left, out);
                return;
            }
            // Um bloco por vez até o filtro esvaziar (1 ou 2 blocos depois do último sinal).
            let step = left.min(self.inner.as_ref().map_or(left, |r| r.input_frames_next()));
            self.process(&vec![0.0; step], out);
            left -= step;
        }
    }

    /// `frames` de entrada zero com o filtro quieto: a saída é só zeros, na quantidade que os
    /// blocos completos teriam produzido.
    fn skip_quiet_input(&mut self, frames: usize, out: &mut Vec<f32>) {
        let Some(resampler) = self.inner.as_ref() else {
            return;
        };
        let need = resampler.input_frames_next();
        let total = self.pending.len() + frames;
        let blocks = total / need;
        let produced = blocks * resampler.output_frames_next();
        self.in_frames += frames as u64;
        self.zero_run += frames as u64;
        self.out_frames += produced as u64;
        out.resize(out.len() + produced, 0.0);
        // O resto espera o próximo bloco, como no `process` (só zeros, por construção).
        self.pending.clear();
        self.pending.resize(total % need, 0.0);
    }

    /// Processa `input` e anexa a saída disponível em `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.in_frames += input.len() as u64;
        let trailing_zeros = input.iter().rev().take_while(|s| **s == 0.0).count();
        if trailing_zeros == input.len() {
            self.zero_run += input.len() as u64;
        } else {
            self.zero_run = trailing_zeros as u64;
        }
        let Some(resampler) = self.inner.as_mut() else {
            out.extend_from_slice(input);
            self.out_frames += input.len() as u64;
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
                Self::emit(&mut self.skip_out, &mut self.out_frames, &result[0], out);
            }
            self.pending.drain(..need);
        }
    }

    /// Esvazia o resto (preenchendo com zeros até um bloco completo) no fim da sessão.
    ///
    /// Compensado: completa também o final que o filtro guardava (alimenta zeros até a saída
    /// somar `entrada × to_hz / from_hz` frames, e corta o excesso).
    pub fn flush(&mut self, out: &mut Vec<f32>) {
        let Some(resampler) = self.inner.as_mut() else {
            return;
        };
        if self.compensate_delay {
            let due =
                u128::from(self.in_frames) * u128::from(self.to_hz) / u128::from(self.from_hz);
            let due = u64::try_from(due).unwrap_or(u64::MAX);
            let start = out.len();
            // No máximo 2 blocos de zeros cobrem o resto do bloco atual e o atraso do filtro
            // (que é metade de um bloco); o limite só protege de um erro do `rubato`.
            for _ in 0..4 {
                if self.out_frames >= due {
                    break;
                }
                let need = resampler.input_frames_next();
                self.pending.resize(need, 0.0);
                let Ok(result) = resampler.process(&[&self.pending[..]], None) else {
                    break;
                };
                Self::emit(&mut self.skip_out, &mut self.out_frames, &result[0], out);
                self.pending.clear();
            }
            if self.out_frames > due {
                let excess = (self.out_frames - due) as usize;
                out.truncate(out.len().saturating_sub(excess).max(start));
                self.out_frames = due;
            }
            self.pending.clear();
            return;
        }
        if self.pending.is_empty() {
            return;
        }
        let need = resampler.input_frames_next();
        let real = self.pending.len().min(need);
        let expected_out = (real as u64 * u64::from(self.to_hz) / u64::from(self.from_hz)) as usize;
        self.pending.resize(need, 0.0);
        if let Ok(result) = resampler.process(&[&self.pending[..]], None) {
            let kept = expected_out.min(result[0].len());
            out.extend_from_slice(&result[0][..kept]);
            self.out_frames += kept as u64;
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

    /// Taxas que o gravador e a análise usam de verdade (mic 48 e 16 kHz, sistema 44,1 kHz).
    const RATE_PAIRS: [(u32, u32); 4] = [
        (48_000, 16_000),
        (44_100, 16_000),
        (44_100, 48_000),
        (16_000, 48_000),
    ];

    /// Nível 0,1 que sobe a 0,9 em `edge_ms` e fica lá: o degrau a achar na saída.
    fn step(rate: u32, total_ms: u64, edge_ms: u64) -> Vec<f32> {
        (0..total_ms * u64::from(rate) / 1000)
            .map(|i| {
                if i * 1000 / u64::from(rate) >= edge_ms {
                    0.9
                } else {
                    0.1
                }
            })
            .collect()
    }

    /// Instante (ms) em que a saída cruza 0,5 pela primeira vez.
    fn crossing_ms(out: &[f32], rate: u32) -> f64 {
        let i = out.iter().position(|&s| s >= 0.5).expect("sem degrau");
        i as f64 * 1000.0 / f64::from(rate)
    }

    fn run_resampler(mut r: StreamResampler, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        for block in input.chunks(733) {
            r.process(block, &mut out);
        }
        r.flush(&mut out);
        out
    }

    /// O atraso do filtro empurrava o conteúdo para depois (10,7 ms de 48 para 16 kHz, 15 ms de
    /// 44,1 para 16 kHz, 11,7 ms de 44,1 para 48 kHz, 32 ms de 16 para 48 kHz). Compensado, o
    /// degrau fica onde estava na entrada; o reamostrador comum segue atrasado (compatibilidade).
    #[test]
    fn delay_compensated_resampler_keeps_the_signal_on_the_input_timeline() {
        for (from, to) in RATE_PAIRS {
            let input = step(from, 1_500, 500);
            let plain = crossing_ms(&run_resampler(StreamResampler::new(from, to), &input), to);
            let fixed = crossing_ms(
                &run_resampler(StreamResampler::new_delay_compensated(from, to), &input),
                to,
            );
            assert!(plain >= 509.0, "{from}→{to}: sem compensar, {plain} ms");
            assert!(
                (fixed - 500.0).abs() <= 0.5,
                "{from}→{to}: compensado, {fixed} ms (esperado 500)"
            );
        }
    }

    /// Compensado, a saída tem exatamente `entrada × to / from` frames depois do `flush`,
    /// inclusive o final que o filtro guardava (o reamostrador comum perdia ~o atraso).
    #[test]
    fn delay_compensated_flush_delivers_exactly_the_resampled_length() {
        for (from, to) in RATE_PAIRS {
            for frames in [1usize, 700, 1_323, 12_345, 100_001] {
                let out = run_resampler(
                    StreamResampler::new_delay_compensated(from, to),
                    &vec![0.3; frames],
                );
                let expected = frames as u64 * u64::from(to) / u64::from(from);
                assert_eq!(out.len() as u64, expected, "{from}→{to}, {frames} frames");
            }
        }
    }

    /// O conteúdo do final (o último trecho com sinal) sai no `flush`, no lugar certo.
    #[test]
    fn delay_compensated_flush_keeps_the_tail_of_the_signal() {
        for (from, to) in RATE_PAIRS {
            // 1,1 s de nível 0,9 e o resto 0,1; o `flush` tem de entregar o último degrau para
            // baixo no lugar dele, mesmo com o fim da entrada no meio de um bloco.
            let input: Vec<f32> = step(from, 1_000, 0)
                .into_iter()
                .chain(vec![0.1; 421])
                .collect();
            let out = run_resampler(StreamResampler::new_delay_compensated(from, to), &input);
            let fall = out.iter().rposition(|&s| s >= 0.5).expect("sem sinal");
            let fall_ms = fall as f64 * 1000.0 / f64::from(to);
            assert!(
                (fall_ms - 1_000.0).abs() <= 0.5,
                "{from}→{to}: o sinal acaba em {fall_ms} ms (esperado 1000)"
            );
        }
    }

    /// `owed_frames` é o que falta à saída para alcançar a linha do tempo da entrada: entregue
    /// mais devido é sempre `entrada × to / from`, comum ou compensado.
    #[test]
    fn owed_frames_complete_the_output_up_to_the_input_timeline() {
        for (from, to) in RATE_PAIRS {
            for compensate in [false, true] {
                let mut r = if compensate {
                    StreamResampler::new_delay_compensated(from, to)
                } else {
                    StreamResampler::new(from, to)
                };
                let mut out = Vec::new();
                let mut fed = 0u64;
                for block in [441usize, 2_000, 733, 5_000, 17, 20_000] {
                    r.process(&vec![0.2; block], &mut out);
                    fed += block as u64;
                    let due = fed * u64::from(to) / u64::from(from);
                    assert_eq!(
                        out.len() as u64 + r.owed_frames(),
                        due,
                        "{from}→{to}, compensado: {compensate}, {fed} frames"
                    );
                }
                if compensate {
                    // O atraso do filtro (metade do bloco de saída) está sempre devendo.
                    assert!(r.owed_frames() >= 100, "{from}→{to}: {}", r.owed_frames());
                }
            }
        }
        let mut same = StreamResampler::new_delay_compensated(48_000, 48_000);
        let mut out = Vec::new();
        same.process(&[0.1; 123], &mut out);
        assert_eq!((out.len(), same.owed_frames()), (123, 0), "passthrough");
    }

    /// `process_silence` (que pula a FFT quando o filtro já está quieto) entrega exatamente o
    /// que `process` com zeros entregaria: mesma saída, bit a bit, antes, durante e depois do
    /// silêncio, inclusive quando o silêncio começa no meio de um bloco e quando acaba nele.
    #[test]
    fn silence_shortcut_is_bit_identical_to_processing_zeros() {
        for (from, to) in RATE_PAIRS {
            for compensate in [false, true] {
                let make = || {
                    if compensate {
                        StreamResampler::new_delay_compensated(from, to)
                    } else {
                        StreamResampler::new(from, to)
                    }
                };
                let (mut fast, mut slow) = (make(), make());
                let (mut out_fast, mut out_slow) = (Vec::new(), Vec::new());
                let tone = sine(440.0, from, from as usize / 3); // 0,33 s, termina no meio de um bloco
                fast.process(&tone, &mut out_fast);
                slow.process(&tone, &mut out_slow);
                // 1, um pouco mais de um bloco, vários blocos, e um número que não fecha bloco.
                for silence in [1usize, 1_100, 60_000, 40_001, 3, 20_011] {
                    assert!(!fast.filter_is_quiet(), "o filtro guarda o sinal anterior");
                    fast.process_silence(silence, &mut out_fast);
                    slow.process(&vec![0.0; silence], &mut out_slow);
                    if silence >= 20_000 {
                        assert!(fast.filter_is_quiet(), "{from}→{to}: {silence} frames");
                    }
                    assert_eq!(
                        out_fast, out_slow,
                        "{from}→{to}, {compensate}: {silence} frames"
                    );
                    assert_eq!(fast.owed_frames(), slow.owed_frames());
                    assert_eq!(fast.pending_frames(), slow.pending_frames());
                    // Sinal de volta no meio: o filtro não pode ter perdido o estado.
                    fast.process(&tone[..1_001], &mut out_fast);
                    slow.process(&tone[..1_001], &mut out_slow);
                    assert_eq!(out_fast, out_slow, "{from}→{to}: sinal depois de {silence}");
                }
                fast.flush(&mut out_fast);
                slow.flush(&mut out_slow);
                assert_eq!(out_fast, out_slow, "{from}→{to}, {compensate}: flush");
            }
        }
        // Passthrough.
        let mut same = StreamResampler::new(48_000, 48_000);
        let mut out = Vec::new();
        same.process_silence(10, &mut out);
        assert_eq!(out, vec![0.0; 10]);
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
