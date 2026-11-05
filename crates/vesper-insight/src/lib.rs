//! # `vesper-insight` — what VESPER learns from its calls
//!
//! After a call ends, `vesperd` hands it to a durable background job
//! (`vesper-jobs`), which runs this crate's steps:
//!
//! 1. [`metrics`] — the numbers: talk time and balance, answer delays,
//!    cut-offs, failures, cost. No model, always the same.
//! 2. [`affect`] — the caller's mood per line: **System 1** (the turn
//!    judge's small model) rates sentiment, emotion and intensity in context;
//!    a lexicon covers whatever it did not.
//! 3. [`analysis`] — **System 2** (the main LLM) summarises the call, names
//!    the outcome, judges its quality and points at what went wrong.
//! 4. [`reflect`] — the reflection agent: System 1 triages, System 2
//!    reflects with the decision history in view and adds notes for future
//!    calls; the notes VESPER follows form its playbook, injected into every
//!    call's prompt. Every change is a node in the decision graph (the
//!    "mind map") with its reason, its call, its relations and its verdicts.
//! 5. [`trends`] — the analytics page: hour/day/week/month series, a
//!    weekday × hour heatmap, emotions over time, distributions, an overview
//!    against the period before.
//!
//! Models are reached through [`brain::Brain`], so nothing here knows a
//! provider; without models every step still produces what it can.

pub mod affect;
pub mod analysis;
pub mod brain;
pub mod metrics;
pub mod pipeline;
pub mod reflect;
pub mod store;
pub mod trends;

pub use brain::{Brain, Brains, EngineBrain};
pub use metrics::{CallInputs, CallMetrics, Quality, Usage};
pub use pipeline::{analyze, Analyzed};
pub use store::{render_playbook, Decision, Graph, Store};
