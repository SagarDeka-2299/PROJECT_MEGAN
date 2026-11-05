//! # `audio::stream` — a low-latency streaming resampler
//!
//! [`Resampler`](super::Resampler) works in 1024-sample blocks: right for TTS
//! audio, too slow for a live link (64 ms of delay at 16 kHz). Transports
//! that convert rates on the fly — WebRTC's 48 kHz Opus, the phone's 8 kHz
//! μ-law — use [`StreamResampler`] instead: a windowed-sinc interpolator that
//! takes any piece size and adds only half its kernel of delay (~8 input
//! samples upsampling, a few more downsampling).

/// Converts one fixed rate pair, piece by piece.
pub struct StreamResampler {
    /// Input samples per output sample.
    step: f64,
    /// Where the next output falls, in input samples from `hist[0]`.
    pos: f64,
    hist: Vec<f32>,
    /// Half the kernel, in input samples.
    half: usize,
    cutoff: f64,
}

impl StreamResampler {
    pub fn new(from: u32, to: u32) -> Self {
        let step = from.max(1) as f64 / to.max(1) as f64;
        // Downsampling low-passes below the new Nyquist; upsampling below the old.
        let cutoff = (1.0 / step).min(1.0) * 0.95;
        let half = (8.0 / cutoff).ceil() as usize;
        Self { step, pos: half as f64, hist: vec![0.0; half], half, cutoff }
    }

    /// Resample `input`, appending what is ready to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if (self.step - 1.0).abs() < f64::EPSILON {
            out.extend_from_slice(input);
            return;
        }
        self.hist.extend_from_slice(input);
        while self.pos + self.half as f64 + 1.0 < self.hist.len() as f64 {
            let center = self.pos;
            let first = (center - self.half as f64).ceil() as isize;
            let last = (center + self.half as f64).floor() as isize;
            let (mut acc, mut norm) = (0.0f64, 0.0f64);
            for i in first.max(0)..=last.min(self.hist.len() as isize - 1) {
                let x = i as f64 - center;
                let w = blackman(x / (self.half as f64 + 1.0));
                let s = if x.abs() < 1e-9 { self.cutoff } else { (std::f64::consts::PI * self.cutoff * x).sin() / (std::f64::consts::PI * x) };
                acc += self.hist[i as usize] as f64 * s * w;
                norm += s * w;
            }
            out.push(if norm.abs() > 1e-9 { (acc / norm) as f32 } else { 0.0 });
            self.pos += self.step;
        }
        // Keep only the history the kernel can still reach.
        let drop = (self.pos - self.half as f64).floor().max(0.0) as usize;
        if drop > 0 {
            self.hist.drain(..drop.min(self.hist.len()));
            self.pos -= drop as f64;
        }
    }

    /// [`Self::process`] on i16 LE PCM bytes.
    pub fn process_i16_le(&mut self, pcm: &[u8]) -> Vec<u8> {
        if (self.step - 1.0).abs() < f64::EPSILON {
            return pcm.to_vec();
        }
        let input: Vec<f32> = pcm.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0).collect();
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 4);
        self.process(&input, &mut out);
        out.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32_767.0).round() as i16).to_le_bytes()).collect()
    }
}

/// The Blackman window at `x` in −1..1.
fn blackman(x: f64) -> f64 {
    if x.abs() >= 1.0 {
        return 0.0;
    }
    let t = std::f64::consts::PI * (x + 1.0);
    0.42 - 0.5 * t.cos() + 0.08 * (2.0 * t).cos()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f64, secs: f64) -> Vec<f32> {
        (0..(rate as f64 * secs) as usize).map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64).sin() as f32 * 0.5).collect()
    }

    fn frequency(v: &[f32], rate: u32) -> f64 {
        v.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f64 * rate as f64 / v.len() as f64
    }

    #[test]
    fn pitch_length_and_level_survive_small_pieces() {
        for (from, to) in [(16_000, 48_000), (24_000, 48_000), (48_000, 16_000), (8_000, 16_000), (24_000, 8_000)] {
            let input = tone(from, 300.0, 1.0);
            let mut s = StreamResampler::new(from, to);
            let mut out = Vec::new();
            for chunk in input.chunks(160) {
                s.process(chunk, &mut out);
            }
            assert!((out.len() as f64 - to as f64).abs() < to as f64 * 0.01, "{from}→{to}: {} samples", out.len());
            let settled = &out[(to / 10) as usize..];
            assert!((frequency(settled, to) - 300.0).abs() < 5.0, "{from}→{to}");
            let peak = settled.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!((peak - 0.5).abs() < 0.05, "{from}→{to}: amplitude {peak}");
        }
    }

    #[test]
    fn the_same_rate_passes_through() {
        let mut s = StreamResampler::new(16_000, 16_000);
        assert_eq!(s.process_i16_le(&[1, 0, 2, 0]), vec![1, 0, 2, 0]);
    }
}
