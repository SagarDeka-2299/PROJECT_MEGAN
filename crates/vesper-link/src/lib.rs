//! # `vesper-link` — what `vesperd` and its clients share
//!
//! - [`config`]: the one TOML file `vesperd` owns (clients edit a copy and send it back).
//! - [`history`]: call records, built from a call's events.
//! - [`local`]: the **local protocol** — the TUI ↔ `vesperd` over a Unix socket.
//!
//! The web app speaks the **remote protocol** instead (JSON + PCM over
//! WebSocket, see `vesper-observe`).

pub mod config;
pub mod history;
pub mod wire;
pub mod local;
pub mod sections;

pub use config::AppConfig;
pub use history::{CallRecord, HistoryStore, Speaker};

/// `provider:model`, as shown in the UI and saved in history.
pub fn route(provider: &str, model: &str) -> String {
    format!("{provider}:{model}")
}
