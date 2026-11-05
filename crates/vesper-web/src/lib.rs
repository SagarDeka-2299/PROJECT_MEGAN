//! # `vesper-web` — VESPER's pages, embedded in the binaries
//!
//! - [`APP`]: the web app (React, `web/app`, built into one self-contained
//!   `web/dist/index.html`); the classic page when it was not built.
//! - [`CLASSIC`]: the classic single-file web app (`web/index.html`), kept
//!   reachable at `/classic`.
//! - [`LOGIN`]: the portal's sign-in page.

/// The web app.
pub const APP: &str = include_str!(concat!(env!("OUT_DIR"), "/app.html"));
/// The classic web app.
pub const CLASSIC: &str = include_str!("../../../web/index.html");
/// The portal's sign-in page.
pub const LOGIN: &str = include_str!("../../../web/login.html");

/// Whether [`APP`] is the built web app (not the classic page standing in).
pub const fn app_built() -> bool {
    cfg!(vesper_app_built)
}
