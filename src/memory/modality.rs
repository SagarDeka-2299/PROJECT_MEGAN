//! # `memory::modality` — Neural Impressions (Multi-Modal Ingest Events)
//!
//! [`NeuralImpression`] is the **single unified type** that any stage in the
//! pipeline sends to the [`Engram`] actor to record context.
//!
//! ## Design Philosophy
//!
//! This is a **context-engineering machine**, not a compute-side deep learning
//! cache.  Every modality is represented as human-readable text or lightweight
//! metadata — no embedding vectors, no tensors.  The goal is prompt assembly
//! with rich, structured context, arranged in a particular layout within the
//! context window.
//!
//! ## Impressions
//!
//! `NeuralImpression` events are the raw multi-modal inputs that flow into the
//! [`Engram`]: user transcripts, assistant text, audio metadata, unspoken
//! (interrupted) thoughts, emotional-context labels, and ambient-sound labels.
//!
//! ## Modality Map
//!
//! | Variant | Source Stage | When |
//! |---|---|---|
//! | `UserTranscript` | Scribe (ASR) | After each ASR result |
//! | `AssistantText` | Oracle (LLM) | After full response |
//! | `UserAudioMeta` | Pulse | Segment-level metadata (duration, energy) |
//! | `AssistantAudioMeta` | Chorus (TTS) | Segment-level metadata |
//! | `UnspokenThought` | Oracle | Partial LLM output discarded on barge-in |
//! | `EmotionalContext` | External / future | Human-readable label (e.g. "curious") |
//! | `AmbientSound` | External / future | Ambient analysis label |
//!
//! [`Engram`]: crate::memory::memory_node::Engram

use std::time::Duration;

/// A single piece of context flowing into VESPER's [`Engram`].
///
/// Each variant represents one **input modality**.
/// All data is text or lightweight metadata — no float embeddings.
/// This is a context engineering machine.
///
/// [`Engram`]: crate::memory::memory_node::Engram
#[derive(Debug, Clone)]
pub enum NeuralImpression {
    /// Transcript produced by ASR — the user's spoken words.
    ///
    /// This is the **primary textual modality** for building conversation history.
    UserTranscript(String),

    /// Full response text produced by the LLM (recorded after completion or barge-in).
    AssistantText(String),

    /// Lightweight metadata about a user audio segment.
    ///
    /// Stored as a summary string (e.g. `"3.2s, high energy"`), not raw audio.
    /// Raw f32 audio is never held here — this is a context machine.
    UserAudioMeta(AudioMeta),

    /// Lightweight metadata about a synthesised assistant audio segment.
    AssistantAudioMeta(AudioMeta),

    /// A partial LLM token stream cut off by a barge-in interrupt.
    ///
    /// An unfinished assistant reply — captured when a barge-in interrupts
    /// generation, so the agent can reference its own interrupted reasoning in
    /// future turns instead of losing it.
    ///
    /// Example: `"Well, actually the reason for that is—"` (never finished)
    UnspokenThought(String),

    /// Human-readable emotional context label, derived externally.
    ///
    /// Examples: `"frustrated"`, `"curious and engaged"`, `"neutral"`.
    /// This is **descriptive text for prompt assembly** — not an embedding vector.
    /// Could be produced by a tone/prosody classifier in a future stage.
    /// This is where that analysis would enter the assembled context.
    EmotionalContext(String),

    /// Human-readable ambient sound description.
    ///
    /// Examples: `"quiet room"`, `"background music"`, `"busy café"`.
    /// Produced by a future ambient sound analysis stage.
    AmbientSound(String),
}

/// Lightweight audio segment metadata.
///
/// When the pipeline needs to record *that* audio was processed, it stores
/// this summary, not raw samples. Keeps the Engram lean.
#[derive(Debug, Clone)]
pub struct AudioMeta {
    /// Approximate duration of the segment.
    pub duration: Duration,
    /// Human-readable energy level: `"low"`, `"medium"`, or `"high"`.
    pub energy_level: EnergyLevel,
    /// Optional label from a classifier (e.g. VAD confidence, noise type).
    pub label: Option<String>,
}

/// Coarse energy level of an audio segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnergyLevel {
    Low,
    Medium,
    High,
}

impl std::fmt::Display for EnergyLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Low    => write!(f, "low"),
            Self::Medium => write!(f, "medium"),
            Self::High   => write!(f, "high"),
        }
    }
}

impl AudioMeta {
    /// Render as a compact summary string for prompt inclusion.
    pub fn summary(&self) -> String {
        match &self.label {
            Some(lbl) => format!(
                "{:.1}s, {} energy, {}",
                self.duration.as_secs_f32(),
                self.energy_level,
                lbl
            ),
            None => format!(
                "{:.1}s, {} energy",
                self.duration.as_secs_f32(),
                self.energy_level
            ),
        }
    }
}

impl NeuralImpression {
    /// Returns a short label identifying the modality variant, for logging.
    pub fn modality_name(&self) -> &'static str {
        match self {
            Self::UserTranscript(_)     => "UserTranscript",
            Self::AssistantText(_)      => "AssistantText",
            Self::UserAudioMeta(_)      => "UserAudioMeta",
            Self::AssistantAudioMeta(_) => "AssistantAudioMeta",
            Self::UnspokenThought(_)    => "UnspokenThought",
            Self::EmotionalContext(_)   => "EmotionalContext",
            Self::AmbientSound(_)       => "AmbientSound",
        }
    }
}
