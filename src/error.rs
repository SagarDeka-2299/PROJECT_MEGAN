//! # `error` — Fault
//!
//! Project-wide error type for VESPER.
//! **FAULT — Failure & Abnormal-state Unified Logging Type.**
//!
//! Backends return `anyhow::Error`; the resilience layer only needs one bit of
//! classification — *is this failure worth retrying / failing over?* Backends
//! set it with [`transient`]; everything unmarked is treated as permanent
//! (bad key, malformed request, model load failure), which is never retried.

use thiserror::Error;

/// The single error type for the VESPER pipeline's own (non-backend) failures.
#[derive(Debug, Error)]
pub enum Fault {
    /// The `Spec` / `EngramConfig` contains invalid parameters.
    #[error("invalid config: {0}")]
    ConfigInvalid(String),

    /// A session lifecycle misuse (e.g. `awaken` twice).
    #[error("session error: {0}")]
    Session(String),
}

/// Convenience alias used throughout the pipeline.
pub type VesperResult<T> = Result<T, Fault>;

/// Marker: the wrapped failure is transient (timeout, connection reset, HTTP
/// 408/429/5xx) and safe to retry or fail over. It displays as the wrapped
/// error, so the marker never shows up in messages.
#[derive(Debug)]
pub struct Transient(anyhow::Error);

impl std::fmt::Display for Transient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for Transient {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

/// Mark `err` as transient (retry-safe).
pub fn transient(err: impl Into<anyhow::Error>) -> anyhow::Error {
    anyhow::Error::new(Transient(err.into()))
}

/// `true` if `err` (or anything it wraps) was marked with [`transient`].
pub fn is_transient(err: &anyhow::Error) -> bool {
    err.downcast_ref::<Transient>().is_some()
}

/// Classify an HTTP status the standard way: 408, 429 and 5xx are transient.
pub fn is_transient_status(status: u16) -> bool {
    status == 408 || status == 429 || (500..=599).contains(&status)
}

/// Error for a failed HTTP call to a provider: transient for 408/429/5xx,
/// permanent otherwise (bad key, bad request). The body is truncated so a
/// verbose error page can't flood logs.
pub fn http_error(provider: &str, status: u16, body: &str) -> anyhow::Error {
    let body: String = body.chars().take(300).collect();
    let err = anyhow::anyhow!("{provider} HTTP {status}: {body}");
    if is_transient_status(status) {
        transient(err)
    } else {
        err
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_marker_roundtrips() {
        let e = transient(anyhow::anyhow!("503 upstream"));
        assert!(is_transient(&e));
        assert_eq!(format!("{e:#}"), "503 upstream", "the marker never shows in messages");
        assert!(!is_transient(&anyhow::anyhow!("401 bad key")));
        // survives further context layers
        assert!(is_transient(&e.context("calling openai")));
    }

    #[test]
    fn status_classification() {
        assert!(is_transient_status(429) && is_transient_status(503) && is_transient_status(408));
        assert!(!is_transient_status(400) && !is_transient_status(401) && !is_transient_status(200));
        assert!(is_transient(&http_error("x", 503, "busy")) && !is_transient(&http_error("x", 401, "no")));
    }
}
