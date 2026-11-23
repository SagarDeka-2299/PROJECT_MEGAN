//! `vesperd` — VESPER's backbone. It owns the config, the call history and
//! the calls (backends, session, audio), and opens two doors:
//!
//! - **local** (feature `local`): the TUI (`vesper`) on this machine, over a
//!   Unix socket — calls on this machine's mic + speaker.
//! - **remote** (feature `remote`): the web app from any machine, over
//!   WebSocket (`[remote] listen`) — calls on the browser's mic + speaker.
//!
//! Logs go to stderr (`RUST_LOG` filters). Point it at a config with
//! `VESPER_CONFIG=/path`; validate one without starting with
//! `vesperd --check-config`.

// A one-door build leaves the other door's half of the backbone unused.
#![cfg_attr(not(all(feature = "local", feature = "remote")), allow(dead_code))]

#[cfg(feature = "remote")]
mod agents;
mod audio;
mod backbone;
mod check;
mod event_log;
mod factory;
mod fallback;
mod fillers;
mod learn;
#[cfg(feature = "local")]
mod local;
#[cfg(feature = "remote")]
mod maker;
#[cfg(feature = "remote")]
mod providers;
mod recorder;
mod runner;
mod samples;
mod ort_runtime;
#[cfg(feature = "remote")]
mod phone;
#[cfg(feature = "remote")]
mod remote;
mod repl;
mod session_runtime;
#[cfg(all(test, feature = "remote"))]
mod test_support;
mod tokens;
#[cfg(feature = "remote")]
mod ui;

use anyhow::Result;
use tracing_subscriber::EnvFilter;
use vesper_link::AppConfig;

use crate::backbone::Backbone;

#[cfg(not(any(feature = "local", feature = "remote")))]
compile_error!("vesperd needs a door: enable feature `local` (TUI) and/or `remote` (web app)");

fn main() -> Result<()> {
    let path = AppConfig::default_path();
    if std::env::args().any(|a| a == "--check-config") {
        AppConfig::load(&path)?.validate()?;
        println!("✅ {} is valid", path.display());
        return Ok(());
    }
    tracing_subscriber::fmt().with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))).with_target(true).compact().init();
    // Before the runtime spawns threads (`set_var` is not thread-safe) and
    // before any backend creates an ORT session.
    if let Err(e) = ort_runtime::init() {
        tracing::warn!(target: "vesperd", "ONNX Runtime not located: {e:#}");
    }
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(run(path))
}

async fn run(path: std::path::PathBuf) -> Result<()> {
    tracing::info!(target: "vesperd", config = %path.display(), "🌒 vesperd starting");
    // Every provider call, exactly as it went: <data dir>/vesper/trace.sqlite
    // plus the audio as WAV files next to it.
    let data = vesper_link::local::socket_path().parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let traces = match vesper_trace::Store::open(&data.join("trace.sqlite"), &data.join("trace-audio")) {
        Ok(store) => {
            tracing::info!(target: "vesperd", db = %data.join("trace.sqlite").display(), "🧾 tracing every provider call");
            Some(std::sync::Arc::new(store))
        }
        Err(e) => {
            tracing::warn!(target: "vesperd", "provider calls not traced: {e:#}");
            None
        }
    };
    // The vector store every call shares: the semantic cache, the users' fillers.
    let vectors = vesper_store::Store::open(&data.join("vectors.sqlite"))
        .map_err(|e| tracing::warn!(target: "vesperd", "no vector store (cached answers and fillers last one call): {e:#}"))
        .ok();
    // What VESPER learns from its calls: a durable job queue and the insight store.
    let learn = learn::open(&data).map_err(|e| tracing::warn!(target: "vesperd", "no call insight (analysis, reflection, playbook): {e:#}")).ok();
    let backbone = Backbone::spawn(path, traces.clone(), vectors.clone(), learn.clone());
    // Background tools report back to the live call that started them.
    runner::shared().watch(backbone.live.clone());
    // Topics the background jobs publish to the web app (through the remote door).
    let (topics, topics_rx) = tokio::sync::mpsc::unbounded_channel::<(String, serde_json::Value)>();
    let notify: learn::Notify = std::sync::Arc::new(move |topic: &str, data: serde_json::Value| drop(topics.send((topic.to_string(), data))));
    let jobs = learn.as_ref().map(|l| learn::run(l, backbone.clone(), traces.clone(), vectors, notify));
    #[cfg(feature = "remote")]
    let remote = remote::open(&backbone, &backbone.hello().await?.config.remote, traces.clone(), learn.clone(), topics_rx, &data).await?;
    #[cfg(not(feature = "remote"))]
    drop(topics_rx);
    #[cfg(feature = "remote")]
    let remote_addr = remote.as_ref().map(|(addr, _)| addr.clone());
    #[cfg(not(feature = "remote"))]
    let remote_addr: Option<String> = None;
    #[cfg(feature = "local")]
    let _local = local::open(&backbone, remote_addr).await?;
    #[cfg(not(feature = "local"))]
    let _ = remote_addr;

    stopped().await;
    tracing::info!(target: "vesperd", "🌘 stopping");
    backbone.shutdown().await;
    if let Some(r) = jobs {
        r.shutdown(std::time::Duration::from_secs(10)).await;
    }
    Ok(())
}

/// Ctrl-C or SIGTERM.
async fn stopped() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
