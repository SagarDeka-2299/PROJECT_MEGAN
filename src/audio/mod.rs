//! # `audio` — Audio Processing Subsystem
//!
//! Everything the runtime uses to hear and be heard:
//! - [`wave`]  : raw PCM ↔ f32 conversion utilities
//! - [`accumulator`]  : fixed-size audio chunker + sentence filter
//! - [`resample`]  : shared band-limited resampler
//! - [`stream`]  : low-latency streaming resampler for live transports

pub mod accumulator;
pub mod resample;
pub mod stream;
pub mod wave;

// Convenient re-exports for crate-internal use
pub use accumulator::{AudioAccumulator, Chunker, Clause, Piece};
pub use resample::{resample, Resampler};
pub use stream::StreamResampler;
pub use wave::{f32_to_i16_bytes, i16_bytes_to_f32, level, rms, wav, PcmPieces};
