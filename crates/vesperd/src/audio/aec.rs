//! Acoustic echo cancellation (WebRTC AEC3) for the cpal backend.
//!
//! The mic stays open while VESPER speaks, so it hears VESPER's own voice.
//! AEC3 subtracts the played audio (the *render* reference) from the mic (the
//! *capture*), leaving only the user — so genuine barge-in still trips the VAD
//! and VESPER never interrupts itself.
//!
//! The playback feeder calls [`EchoCanceller::render`] as audio enters the
//! shallow playback ring (so the reference is at most ~100 ms ahead of the
//! speaker, well inside AEC3's delay estimator); the capture worker calls
//! [`EchoCanceller::capture`]. Both run on worker threads, never in a device
//! callback. WebRTC processes 10 ms frames at one rate, so the reference is
//! resampled to the capture rate first.

use std::sync::Mutex;

use tracing::warn;
use vesper::audio::Resampler;
use webrtc_audio_processing::{
    config::{Config, EchoCanceller as EchoCancellerCfg, HighPassFilter, NoiseSuppression},
    Processor,
};

pub struct EchoCanceller {
    processor: Processor,
    /// Samples per 10 ms frame at the capture rate.
    frame: usize,
    capture_buf: Mutex<Vec<f32>>,
    render_buf: Mutex<(Resampler, Vec<f32>)>,
}

impl EchoCanceller {
    /// AEC at `rate` (the capture/pipeline rate) with a reference at `render_rate`.
    pub fn new(rate: u32, render_rate: u32) -> anyhow::Result<Self> {
        let processor =
            Processor::new(rate).map_err(|e| anyhow::anyhow!("webrtc AudioProcessing init failed: {e:?}"))?;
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
            capture_buf: Mutex::new(Vec::with_capacity(frame * 4)),
            render_buf: Mutex::new((Resampler::new(render_rate, rate)?, Vec::with_capacity(frame * 4))),
        })
    }

    /// Feed played audio (mono f32 @ `render_rate`) as the far-end reference.
    pub fn render(&self, samples: &[f32]) {
        let mut guard = self.render_buf.lock().unwrap_or_else(|p| p.into_inner());
        let (resampler, buf) = &mut *guard;
        if let Err(e) = resampler.process_chunk(samples, buf) {
            warn!(target: "aec", "reference resample failed: {e:#}");
            return;
        }
        let whole = buf.len() / self.frame * self.frame;
        for frame in buf[..whole].chunks_mut(self.frame) {
            if let Err(e) = self.processor.process_render_frame([frame]) {
                warn!(target: "aec", "render frame error: {e:?}");
            }
        }
        buf.drain(..whole);
    }

    /// Cancel echo from mic audio (mono f32 @ `rate`). Returns the whole 10 ms
    /// frames completed so far; the remainder waits for the next call.
    pub fn capture(&self, samples: &[f32]) -> Vec<f32> {
        let mut buf = self.capture_buf.lock().unwrap_or_else(|p| p.into_inner());
        buf.extend_from_slice(samples);
        let whole = buf.len() / self.frame * self.frame;
        let mut out: Vec<f32> = buf.drain(..whole).collect();
        for frame in out.chunks_mut(self.frame) {
            // On failure the frame passes through uncancelled: better than a deaf agent.
            if let Err(e) = self.processor.process_capture_frame([frame]) {
                warn!(target: "aec", "capture frame error: {e:?}");
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_emits_whole_10ms_frames_only() {
        let aec = EchoCanceller::new(16_000, 16_000).unwrap();
        assert!(aec.capture(&[0.0; 100]).is_empty());
        assert_eq!(aec.capture(&[0.0; 100]).len(), 160);
    }

    #[test]
    fn reference_at_another_rate_is_accepted() {
        let aec = EchoCanceller::new(16_000, 44_100).unwrap();
        aec.render(&[0.0; 441]);
    }
}
