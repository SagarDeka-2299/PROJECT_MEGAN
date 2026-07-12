//! # `session` — NexusSession Orchestrator
//!
//! One [`NexusSession`] per active voice conversation. The session is
//! deliberately modular:
//!
//! * **Inputs** — raw i16 PCM bytes pushed to [`NexusSession::input_tx`].
//! * **Outputs** — raw i16 PCM bytes drained from [`NexusSession::output_rx`]
//!   for speaker playback.
//! * **Observability** — structured [`SessionEvent`]s drained from
//!   [`NexusSession::events_rx`]. The consumer subscribes once after
//!   construction and uses these events to drive a UI, capture
//!   transcripts to a history store, gate a half-duplex mic mute, etc.
//! * **Backends** — every ML / cloud service is injected as
//!   `Arc<dyn …>` at construction time. The trait surface lives in
//!   [`crate::traits`]; any implementation works.
//!
//! Concrete adapter crates (`stt-deepgram`, `tts-elevenlabs`, etc.)
//! live outside this crate and slot in via [`crate::traits`].

pub mod events;
pub mod nexus_session;

pub use events::{emit, GatePath, SessionEvent, SessionEventRx, SessionEventTx, Phase};
pub use nexus_session::NexusSession;
