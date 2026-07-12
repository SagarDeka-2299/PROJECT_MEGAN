//! Whisper-style log-mel spectrogram for smart-turn-v3's `input_features`.
//!
//! Matches the HuggingFace `WhisperFeatureExtractor` exactly:
//! * sample rate `16_000` Hz
//! * `n_fft = 400`, `hop_length = 160`
//! * Hann window (periodic, length 400), centered (reflect-padded by `n_fft/2`)
//! * `n_mels = 80`, `f_min = 0`, `f_max = 8_000`
//! * `mel_scale = "slaney"`, `norm = "slaney"`
//! * `log10`, clamp to `[max - 8, max]`, then `(x + 4) / 4`
//!
//! Output shape is `[1, 80, 800]` — 800 frames covers exactly 8 s of audio at
//! the parameters above (`(8 s * 16_000 Hz) / 160 hop = 800 frames`). The
//! input slice is always 128_000 samples (the engine's `shape_input` helper
//! already pads / trims to that length before we run).

use std::sync::{Arc, OnceLock};

use ndarray::Array3;
use rustfft::{num_complex::Complex32, Fft, FftPlanner};

pub const SAMPLE_RATE: usize = 16_000;
pub const N_FFT: usize = 400;
pub const HOP_LENGTH: usize = 160;
pub const N_MELS: usize = 80;
/// 8 s × 100 frames/s — the smart-turn-v3 ONNX export hard-codes this.
pub const N_FRAMES: usize = 800;
pub const N_SAMPLES: usize = N_FRAMES * HOP_LENGTH; // 128_000

/// Apply the Slaney piecewise mel scale: linear below 1 kHz, log above.
fn hz_to_mel(hz: f32) -> f32 {
    const MIN_LOG_HZ: f32 = 1000.0;
    const MIN_LOG_MEL: f32 = 15.0;
    let logstep = (6.4_f32.ln()) / 27.0;
    if hz >= MIN_LOG_HZ {
        MIN_LOG_MEL + (hz / MIN_LOG_HZ).ln() / logstep
    } else {
        3.0 * hz / 200.0
    }
}

fn mel_to_hz(mels: f32) -> f32 {
    const MIN_LOG_HZ: f32 = 1000.0;
    const MIN_LOG_MEL: f32 = 15.0;
    let logstep = (6.4_f32.ln()) / 27.0;
    if mels >= MIN_LOG_MEL {
        MIN_LOG_HZ * ((mels - MIN_LOG_MEL) * logstep).exp()
    } else {
        200.0 * mels / 3.0
    }
}

/// Build the Slaney-normalized triangular mel filterbank.
/// Returned shape: `[N_MELS, n_fft/2 + 1]` = `[80, 201]`.
fn build_mel_filterbank() -> Vec<Vec<f32>> {
    let n_bins = N_FFT / 2 + 1; // 201

    // FFT bin centre frequencies in Hz.
    let mut fft_freqs = vec![0.0_f32; n_bins];
    for k in 0..n_bins {
        fft_freqs[k] = (SAMPLE_RATE as f32) * (k as f32) / (N_FFT as f32);
    }

    // (N_MELS + 2) mel-spaced boundary points across [0, 8000 Hz].
    let mel_min = hz_to_mel(0.0);
    let mel_max = hz_to_mel((SAMPLE_RATE as f32) / 2.0);
    let mut mel_points = vec![0.0_f32; N_MELS + 2];
    for i in 0..(N_MELS + 2) {
        let t = (i as f32) / ((N_MELS + 1) as f32);
        mel_points[i] = mel_min + t * (mel_max - mel_min);
    }
    let hz_points: Vec<f32> = mel_points.iter().map(|&m| mel_to_hz(m)).collect();

    let mut filters = vec![vec![0.0_f32; n_bins]; N_MELS];
    for m in 0..N_MELS {
        let f_left   = hz_points[m];
        let f_center = hz_points[m + 1];
        let f_right  = hz_points[m + 2];
        // Slaney normalization: divide each filter by half its frequency span.
        let enorm = 2.0 / (hz_points[m + 2] - hz_points[m]);
        for k in 0..n_bins {
            let f = fft_freqs[k];
            let w = if f < f_left || f > f_right {
                0.0
            } else if f <= f_center {
                (f - f_left) / (f_center - f_left)
            } else {
                (f_right - f) / (f_right - f_center)
            };
            filters[m][k] = w * enorm;
        }
    }
    filters
}

/// Periodic Hann window of length `N_FFT`.
fn hann_window() -> Vec<f32> {
    let mut w = vec![0.0_f32; N_FFT];
    for n in 0..N_FFT {
        // Periodic (divide by N, not N-1) — matches `torch.hann_window(periodic=True)`.
        let t = (n as f32) / (N_FFT as f32);
        w[n] = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * t).cos();
    }
    w
}

/// Centered STFT: reflect-pad the signal by `N_FFT/2` on each side, then
/// take frames every `HOP_LENGTH` samples until we have `N_FRAMES` of them.
fn stft(
    samples: &[f32],
    fft: &Arc<dyn Fft<f32>>,
    window: &[f32],
) -> Vec<Vec<f32>> {
    let pad = N_FFT / 2;
    let mut padded = Vec::with_capacity(samples.len() + 2 * pad);
    // Reflect-pad left.
    for i in (1..=pad).rev() {
        padded.push(*samples.get(i).unwrap_or(&0.0));
    }
    padded.extend_from_slice(samples);
    // Reflect-pad right.
    let n = samples.len();
    for i in 0..pad {
        let idx = n.saturating_sub(2 + i);
        padded.push(*samples.get(idx).unwrap_or(&0.0));
    }

    let n_bins = N_FFT / 2 + 1;
    let mut power = vec![vec![0.0_f32; n_bins]; N_FRAMES];
    let mut buf = vec![Complex32::new(0.0, 0.0); N_FFT];

    for t in 0..N_FRAMES {
        let start = t * HOP_LENGTH;
        // Apply Hann window, write into complex buffer.
        for n in 0..N_FFT {
            let s = *padded.get(start + n).unwrap_or(&0.0);
            buf[n] = Complex32::new(s * window[n], 0.0);
        }
        fft.process(&mut buf);
        // Magnitude squared on the first half + Nyquist.
        for k in 0..n_bins {
            let c = buf[k];
            power[t][k] = c.re * c.re + c.im * c.im;
        }
    }
    power
}

/// Cache the FFT plan, Hann window, and mel filterbank for the lifetime of
/// the process. Building them on every call cost ~50-100 ms of allocation
/// + filter construction — which, run every 200 ms, was enough to glitch the
/// cpal callback's audio output (the user reported sample-rate-like
/// crackling immediately after the model started actually predicting).
struct MelCache {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    filters: Vec<Vec<f32>>,
}

fn mel_cache() -> &'static MelCache {
    static CACHE: OnceLock<MelCache> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut planner = FftPlanner::<f32>::new();
        MelCache {
            fft: planner.plan_fft_forward(N_FFT),
            window: hann_window(),
            filters: build_mel_filterbank(),
        }
    })
}

/// Multiply the per-frame power spectrum by the mel filterbank, apply log10,
/// normalize the way HuggingFace's Whisper feature extractor does, and stack
/// into `[1, N_MELS, N_FRAMES]`.
pub fn log_mel_spectrogram(samples: &[f32]) -> Array3<f32> {
    let cache = mel_cache();
    let fft = &cache.fft;
    let window: &[f32] = &cache.window;
    let filters = &cache.filters;

    // STFT magnitude squared (power).
    let power = stft(samples, fft, window);

    // Apply mel filterbank: mel_spec[m, t] = sum_k(filter[m, k] * power[t, k]).
    let mut mel = vec![vec![0.0_f32; N_FRAMES]; N_MELS];
    for m in 0..N_MELS {
        for t in 0..N_FRAMES {
            let mut sum = 0.0_f32;
            let n_bins = N_FFT / 2 + 1;
            for k in 0..n_bins {
                sum += filters[m][k] * power[t][k];
            }
            mel[m][t] = sum;
        }
    }

    // log10 with floor 1e-10, then HF Whisper's normalization:
    //   log_spec = log10(clamp(mel, 1e-10, inf))
    //   log_spec = max(log_spec, log_spec.max() - 8.0)
    //   log_spec = (log_spec + 4.0) / 4.0
    let mut max_log: f32 = f32::NEG_INFINITY;
    for m in 0..N_MELS {
        for t in 0..N_FRAMES {
            let v = mel[m][t].max(1e-10).log10();
            mel[m][t] = v;
            if v > max_log {
                max_log = v;
            }
        }
    }
    let floor = max_log - 8.0;
    for m in 0..N_MELS {
        for t in 0..N_FRAMES {
            let v = mel[m][t].max(floor);
            mel[m][t] = (v + 4.0) / 4.0;
        }
    }

    // Pack into ndarray [1, 80, 800].
    let mut flat: Vec<f32> = Vec::with_capacity(N_MELS * N_FRAMES);
    for m in 0..N_MELS {
        flat.extend_from_slice(&mel[m]);
    }
    Array3::from_shape_vec((1, N_MELS, N_FRAMES), flat).expect("mel shape mismatch")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_is_one_eighty_eight_hundred() {
        let zeros = vec![0.0_f32; N_SAMPLES];
        let mel = log_mel_spectrogram(&zeros);
        assert_eq!(mel.shape(), &[1, N_MELS, N_FRAMES]);
    }

    #[test]
    fn silence_produces_constant_floor() {
        let zeros = vec![0.0_f32; N_SAMPLES];
        let mel = log_mel_spectrogram(&zeros);
        // Silence + (log10(1e-10) - 8.0 clamp + (x+4)/4) → every cell equal.
        let first = mel[[0, 0, 0]];
        for m in 0..N_MELS {
            for t in 0..N_FRAMES {
                assert!(
                    (mel[[0, m, t]] - first).abs() < 1e-5,
                    "silence should produce a flat mel; bin ({m},{t}) diverges"
                );
            }
        }
    }

    #[test]
    fn sine_concentrates_energy_around_expected_band() {
        // 440 Hz sine for the full 8 s window.
        let freq = 440.0_f32;
        let samples: Vec<f32> = (0..N_SAMPLES)
            .map(|n| (2.0 * std::f32::consts::PI * freq * (n as f32) / (SAMPLE_RATE as f32)).sin())
            .collect();
        let mel = log_mel_spectrogram(&samples);

        // Find the mel band with the largest mean energy across all frames.
        let mut best_band = 0;
        let mut best_energy = f32::NEG_INFINITY;
        for m in 0..N_MELS {
            let mut sum = 0.0_f32;
            for t in 0..N_FRAMES {
                sum += mel[[0, m, t]];
            }
            if sum > best_energy {
                best_energy = sum;
                best_band = m;
            }
        }
        // 440 Hz falls in mel band ≈ 14-18 with Slaney scale (linear below
        // 1 kHz). Loose tolerance — we only care that energy lands in the
        // bottom half, not the top.
        assert!(
            best_band < 40,
            "440 Hz tone should peak in lower mel bands, got band {best_band}"
        );
    }
}
