//! # `session` — NexusSession orchestrator
//!
//! One [`NexusSession`] per conversation: [`NexusSession::awaken`] takes a
//! [`Spec`](crate::Spec), the injected [`Backends`] and an
//! [`ContextEngine`](crate::context::ContextEngine), and returns the running
//! session plus its [`SessionIo`] (PCM in, PCM out, events, and a
//! [`Director`] for external agents).

mod director;
mod nexus_session;
mod supervisor;

pub use director::{Director, Insert, InsertKind};
pub use nexus_session::{Backends, NexusSession, SessionIo};
