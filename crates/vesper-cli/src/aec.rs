//! Acoustic echo cancellation (WebRTC AEC3) for full-duplex voice.
//!
//! VESPER's mic stays open while it speaks, so the mic picks up VESPER's own
//! speaker output. Without cancellation that loopback trips the VAD → spurious
//! barge-in (cutting the reply short) and phantom self-transcription. This
//! module wraps WebRTC's `AudioProcessing` module so we can subtract the
//! played audio (the *render* / far-end reference) from the mic signal (the
//! *capture* / near-end), leaving only the user's voice. **Genuine barge-in is
//! preserved** — the user's real speech survives cancellation and still trips
//! the VAD.
//!
//! ## Wiring
//! - Near-end: the mic pump feeds each captured chunk through
//!   [`EchoCanceller::process_capture`]; the cleaned bytes go to the pipeline.
//! - Far-end: the speaker pump feeds every chunk it sends to the speaker
//!   through [`EchoCanceller::process_render`] *as the reference* (the original
//!   audio still plays unchanged).
//!
//! WebRTC processes fixed 10 ms frames at a single rate, so both streams are
//! resampled to `rate` (the pipeline input rate, typically 16 kHz) and buffered
//! into `rate / 100`-sample frames. AEC3 estimates the render→capture delay
//! itself, so exact alignment isn't required — only that the reference is fed.

use std::sync::Mutex;

use tracing::warn;
use webrtc_audio_processing::{
    config::{Config, EchoCanceller as EchoCancellerCfg, HighPassFilter, NoiseSuppression},
    Processor,
};

use crate::audio_io::LinearResampler;

/// Full-duplex echo canceller shared (via `Arc`) by the mic and speaker pumps.
///
/// `Processor` is internally synchronised (`Send + Sync`), so it needs no outer
/// lock. The per-stream resamplers/accumulators each get their own `Mutex`; the
/// two streams never contend with each other.
pub struct EchoCanceller {
    processor: Processor,
    /// Samples per 10 ms frame at `rate` (e.g. 160 @ 16 kHz).
    frame: usize,
    rate: u32,

    /// Near-end (mic) accumulator — already at `rate`.
    capture: Mutex<Vec<f32>>,
    /// Far-end (speaker) accumulator at `rate`, fed from `render_rs`.
    render: Mutex<Vec<f32>>,
    /// Resamples far-end audio from the playback rate down to `rate`.
    render_rs: Mutex<LinearResampler>,
}

impl EchoCanceller {
    /// Build an AEC operating at `rate` Hz (the pipeline/mic rate), with the
    /// far-end reference arriving at `render_rate` Hz (the TTS/playback rate).
    pub fn new(rate: u32, render_rate: u32) -> anyhow::Result<Self> {
        let processor = Processor::new(rate)
            .map_err(|e| anyhow::anyhow!("webrtc AudioProcessing init failed: {e:?}"))?;
        // Full AEC3 with automatic delay estimation, plus the high-pass filter
        // (strongly recommended with AEC) and light noise suppression.
        processor.set_config(Config {
            echo_canceller: Some(EchoCancellerCfg::Full { stream_delay_ms: None }),
            high_pass_filter: Some(HighPassFilter::default()),
            noise_suppression: Some(NoiseSuppression::default()),
            ..Config::default()
        });
        let frame = processor.num_samples_per_frame();
        Ok(Self {
            processor,
            frame,
            rate,
            capture: Mutex::new(Vec::with_capacity(frame * 4)),
            render: Mutex::new(Vec::with_capacity(frame * 4)),
            render_rs: Mutex::new(LinearResampler::new(render_rate, rate)),
        })
    }

    /// Feed a far-end (speaker) chunk as the AEC reference. The bytes are i16 LE
    /// mono at the playback rate; they're resampled to `rate` and consumed in
    /// 10 ms frames. The played audio itself is unaffected — this only updates
    /// the canceller's reference.
    pub fn process_render(&self, bytes: &[u8]) {
        let samples = i16_bytes_to_f32(bytes);
        let resampled = {
            let mut rs = self.render_rs.lock().unwrap();
            rs.process(&samples)
        };
        let mut buf = self.render.lock().unwrap();
        buf.extend_from_slice(&resampled);
        let mut frame = vec![0.0f32; self.frame];
        while buf.len() >= self.frame {
            frame.copy_from_slice(&buf[..self.frame]);
            buf.drain(..self.frame);
            if let Err(e) = self.processor.process_render_frame([frame.as_mut_slice()]) {
                warn!(target: "aec", "render frame error: {e:?}");
            }
        }
    }

    /// Run a near-end (mic) chunk through the canceller. Input is i16 LE mono at
    /// `rate`; returns the echo-cancelled bytes for whatever whole 10 ms frames
    /// completed this call (leftover samples are buffered for next time, so the
    /// output may be shorter/longer than the input — the pipeline re-chunks
    /// downstream anyway).
    pub fn process_capture(&self, bytes: &[u8]) -> Vec<u8> {
        let samples = i16_bytes_to_f32(bytes);
        let mut buf = self.capture.lock().unwrap();
        buf.extend_from_slice(&samples);

        let mut out = Vec::with_capacity(buf.len() * 2);
        let mut frame = vec![0.0f32; self.frame];
        while buf.len() >= self.frame {
            frame.copy_from_slice(&buf[..self.frame]);
            buf.drain(..self.frame);
            match self.processor.process_capture_frame([frame.as_mut_slice()]) {
                Ok(()) => f32_to_i16_bytes_into(&frame, &mut out),
                Err(e) => {
                    warn!(target: "aec", "capture frame error: {e:?}");
                    // Pass the (uncancelled) frame through rather than dropping
                    // audio — a failed cancel is better than a deaf agent.
                    f32_to_i16_bytes_into(&frame, &mut out);
                }
            }
        }
        out
    }
}

fn i16_bytes_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
        .collect()
}

fn f32_to_i16_bytes_into(samples: &[f32], out: &mut Vec<u8>) {
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_size_is_10ms() {
        let aec = EchoCanceller::new(16_000, 16_000).expect("init");
        assert_eq!(aec.frame, 160); // 16 kHz × 10 ms
    }

    #[test]
    fn capture_buffers_partial_frames() {
        let aec = EchoCanceller::new(16_000, 16_000).expect("init");
        // 100 samples (< 160) → nothing emitted yet, all buffered.
        let bytes = vec![0u8; 100 * 2];
        let out = aec.process_capture(&bytes);
        assert!(out.is_empty(), "partial frame should be buffered, got {} bytes", out.len());
        // 100 more → 200 buffered → one 160-sample frame emitted (320 bytes).
        let out = aec.process_capture(&bytes);
        assert_eq!(out.len(), 160 * 2);
    }

    #[test]
    fn render_resamples_without_panic() {
        let aec = EchoCanceller::new(16_000, 44_100).expect("init");
        let bytes = vec![0u8; 441 * 2]; // ~10 ms @ 44.1 kHz
        aec.process_render(&bytes); // must not panic on frame-size assertions
    }
}
