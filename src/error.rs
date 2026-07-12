//! # `error` — Fault
//!
//! Project-wide error type for VESPER.
//! **FAULT — Failure & Abnormal-state Unified Logging Type.**
//!
//! Every pipeline stage wraps its failures into one of the variants below so
//! the session orchestrator (`NexusSession`) can handle them uniformly.

use thiserror::Error;

/// The single error type for the entire VESPER pipeline.
///
/// Each variant is a distinct failure mode — from a closed channel to a
/// backend inference error.
#[derive(Debug, Error)]
pub enum Fault {
    /// An async MPSC or oneshot channel was closed unexpectedly.
    /// Analogous to VESPER losing a communication link.
    #[error("channel closed: {0}")]
    ChannelClosed(String),

    /// A spawned Tokio task was aborted via the KillSwitch or barge-in.
    /// This is expected during clean interruption — not always fatal.
    #[error("task aborted: {0}")]
    TaskAborted(String),

    /// A generic error from within a pipeline stage.
    /// Carries the stage name and a human-readable description.
    #[error("stage error in `{stage}`: {detail}")]
    StageError { stage: &'static str, detail: String },

    /// The `Spec` contains invalid or contradictory parameters.
    /// VESPER refuses to boot with a bad blueprint.
    #[error("invalid blueprint config: {0}")]
    ConfigInvalid(String),

    /// An error bubbled up from an injected trait implementation
    /// (VAD, ASR, TTS, or LLM).  Wraps `anyhow::Error` for flexibility.
    #[error("inference backend error: {0:#}")]
    InferenceError(#[from] anyhow::Error),
}

/// Convenience alias used throughout the pipeline.
pub type VesperResult<T> = Result<T, Fault>;
