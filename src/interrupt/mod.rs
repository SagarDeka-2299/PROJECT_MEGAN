//! # `interrupt` — Halt (Barge-In + KillSwitch)
//!
//! The interrupt subsystem that lets the user override VESPER mid-sentence.

pub mod halt;

pub use halt::Halt;
