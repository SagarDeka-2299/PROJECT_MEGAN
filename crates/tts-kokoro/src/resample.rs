//! Mono linear-to-target resampler driving `rubato::SincFixedIn`.
//!
//! Used to convert Supertonic's native 44.1 kHz output to whatever the caller
//! sets via [`crate::SupertonicConfig::target_sample_rate_hz`].
//!
//! The resampler is fed `INPUT_CHUNK_SIZE` frames at a time; the final partial
//! chunk goes through `process_partial`. Identity short-circuit when input
//! and output rates match.

use anyhow::Result;
use rubato::{
    Resampler as RubatoResampler, SincFixedIn, SincInterpolationParameters,
    SincInterpolationType, WindowFunction,
};

const INPUT_CHUNK_SIZE: usize = 1024;

pub(crate) struct Resampler {
    input_rate: u32,
    output_rate: u32,
    inner: Option<SincFixedIn<f32>>,
}

impl Resampler {
    pub(crate) fn new(input_rate: u32, output_rate: u32) -> Result<Self> {
        anyhow::ensure!(input_rate > 0 && output_rate > 0, "rates must be positive");

        let inner = if input_rate == output_rate {
            None
        } else {
            let params = SincInterpolationParameters {
                sinc_len: 256,
                f_cutoff: 0.95,
                interpolation: SincInterpolationType::Linear,
                oversampling_factor: 256,
                window: WindowFunction::BlackmanHarris2,
            };
            let r = SincFixedIn::<f32>::new(
                output_rate as f64 / input_rate as f64,
                2.0,
                params,
                INPUT_CHUNK_SIZE,
                1,
            )?;
            Some(r)
        };

        Ok(Self { input_rate, output_rate, inner })
    }

    /// Resample a full mono `f32` buffer in one call.
    ///
    /// Returns a fresh `Vec<f32>` at `output_rate`. For an identity
    /// (`input == output`) configuration this is just a clone; we keep the
    /// owned-return shape so the engine's call site doesn't branch.
    pub(crate) fn process(&mut self, src: &[f32]) -> Result<Vec<f32>> {
        if src.is_empty() {
            return Ok(Vec::new());
        }
        let Some(r) = self.inner.as_mut() else {
            return Ok(src.to_vec());
        };

        let est_out_len =
            (src.len() as f64 * self.output_rate as f64 / self.input_rate as f64) as usize + 1024;
        let mut out: Vec<f32> = Vec::with_capacity(est_out_len);

        let mut idx = 0;
        while idx + INPUT_CHUNK_SIZE <= src.len() {
            let chunk: [&[f32]; 1] = [&src[idx..idx + INPUT_CHUNK_SIZE]];
            let result = r.process(&chunk, None)?;
            out.extend_from_slice(&result[0]);
            idx += INPUT_CHUNK_SIZE;
        }

        if idx < src.len() {
            let tail: [&[f32]; 1] = [&src[idx..]];
            let result = r.process_partial(Some(&tail), None)?;
            out.extend_from_slice(&result[0]);
        }

        // Flush internal state for a clean final chunk.
        let flush = r.process_partial::<&[f32]>(None, None)?;
        out.extend_from_slice(&flush[0]);

        // Reset so the next call starts fresh.
        r.reset();

        Ok(out)
    }
}
