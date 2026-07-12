//! # `audio` — Audio Processing Subsystem
//!
//! Everything the runtime uses to hear and be heard:
//! - [`wave`]  : raw PCM ↔ f32 conversion utilities
//! - [`accumulator`]  : fixed-size audio chunker + sentence filter

pub mod accumulator;
pub mod wave;

// Convenient re-exports for crate-internal use
pub use accumulator::{AudioAccumulator, Clause};
pub use wave::{f32_to_i16_bytes, i16_bytes_to_f32, silent_f32, silent_i16_bytes};
