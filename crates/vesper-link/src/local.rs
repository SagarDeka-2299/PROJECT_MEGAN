//! The **local protocol**: the TUI ↔ `vesperd` over a Unix socket, one JSON
//! object per line (NDJSON) each way. The socket is created `0600`, so only
//! the daemon's user can connect.
//!
//! On connect the daemon sends [`FromDaemon::Hello`], then — if a call is
//! starting or live — its current state, then updates as they happen. Calls
//! started here use the daemon machine's mic and speaker; a call the web app
//! started (on the browser's audio) shows up here too.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper::{Snapshot, Stamped};

use crate::{AppConfig, CallRecord};

/// `$VESPER_SOCKET`, else `<data dir>/vesper/vesperd.sock`.
pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("VESPER_SOCKET") {
        return PathBuf::from(p);
    }
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("vesper").join("vesperd.sock")
}

/// Who started a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The TUI, on the daemon machine's mic + speaker.
    Local,
    /// The web app, on the browser's mic + speaker.
    Remote,
    /// A phone call (in or out), through the telephony provider.
    Phone,
}

/// TUI → daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ToDaemon {
    /// Replace and save the config (answered by `config_saved` or `error`).
    SaveConfig { config: Box<AppConfig> },
    DeleteHistory { id: Uuid },
    /// Start a call on the daemon machine's mic + speaker.
    StartCall,
    /// End the live call (or cancel one that is still starting).
    EndCall,
    /// Record `seconds` of the user on the daemon machine's mic (no call may
    /// be running) and enroll that voice (answered by `voice` or `error`).
    EnrollVoice { seconds: u32 },
    /// Forget the enrolled voice: the plain VAD hears everyone again.
    ForgetVoice,
}

/// The enrolled voice (its voiceprint makes the voice gate the VAD).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Voice {
    pub enrolled: bool,
    /// Length of the enrollment recording.
    pub seconds: f32,
    /// The voiceprint file (`[vad] voiceprint`; empty when not enrolled).
    pub voiceprint: String,
}

/// Daemon → TUI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FromDaemon {
    Hello {
        config: Box<AppConfig>,
        /// The config file did not load: the daemon runs on defaults and
        /// refuses to save over it.
        config_error: Option<String>,
        /// Past calls, newest first.
        history: Vec<CallRecord>,
        /// The remote door's address, if it is open.
        remote: Option<String>,
        #[serde(default)]
        voice: Voice,
    },
    ConfigSaved,
    /// A command failed, or a call could not start.
    Error { message: String },
    CallStarting { origin: Origin },
    /// Also sent on connect when a call is live: `record` is the call so far.
    CallStarted { origin: Origin, judge_armed: bool, t_ms: u64, record: Box<CallRecord> },
    Event(Stamped),
    /// At most ~30 Hz, while it changes.
    Snapshot { snapshot: Box<Snapshot> },
    /// Mic / speaker RMS in `[0, 1]`, ~30 Hz during a call.
    Levels { mic: f32, speaker: f32 },
    /// `record` is what was saved to history (none if the call never started).
    CallEnded { reason: Option<String>, record: Option<Box<CallRecord>> },
    /// The enrolled voice changed (or was asked about).
    Voice { voice: Voice },
}

/// One protocol line: JSON + `\n`.
pub fn line<T: Serialize>(msg: &T) -> Vec<u8> {
    let mut out = serde_json::to_vec(msg).unwrap_or_default();
    out.push(b'\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_roundtrip_as_single_lines() {
        let msg = FromDaemon::CallStarted { origin: Origin::Remote, judge_armed: true, t_ms: 42, record: Box::new(CallRecord::new("a".into(), "b".into(), "c".into(), "d".into())) };
        let bytes = line(&msg);
        assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
        let back: FromDaemon = serde_json::from_slice(&bytes).unwrap();
        assert!(matches!(back, FromDaemon::CallStarted { origin: Origin::Remote, t_ms: 42, .. }));
        let cmd: ToDaemon = serde_json::from_str(r#"{"op":"start_call"}"#).unwrap();
        assert!(matches!(cmd, ToDaemon::StartCall));
    }
}
