//! `vesper` — TUI for managing VESPER config and running voice calls.
//!
//! Logs go to `<data dir>/vesper/vesper.log` to keep the TUI clean.
//! Override the config location with `VESPER_CONFIG=/path`; validate a config
//! without starting the TUI with `vesper --check-config`.

mod app_config;
mod audio;
mod factory;
mod history;
mod ort_runtime;
mod session_runtime;
mod tui;

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use tracing_subscriber::EnvFilter;

use crate::app_config::AppConfig;

fn main() -> Result<()> {
    // `vesper --check-config`: validate the config file and exit (no TUI).
    if std::env::args().any(|a| a == "--check-config") {
        let path = AppConfig::default_path();
        let cfg = AppConfig::load(&path)?;
        cfg.validate()?;
        println!("✅ {} is valid", path.display());
        return Ok(());
    }
    init_logging();
    redirect_stderr_to_log();
    // Before the runtime spawns threads (`set_var` is not thread-safe) and
    // before any backend creates an ORT session.
    if let Err(e) = ort_runtime::init() {
        tracing::warn!(target: "vesper_cli", "ONNX Runtime not located: {e:#}");
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(tui::run(AppConfig::default_path()))
}

/// Redirect file descriptor 2 (stderr) to the log file so the alternate-screen
/// TUI never gets corrupted by C-side chatter (ONNX Runtime, whisper.cpp,
/// llama.cpp, sherpa-onnx diagnostics).
#[cfg(unix)]
fn redirect_stderr_to_log() {
    use std::os::unix::io::AsRawFd;
    let log_path = log_path();
    let Ok(file) = OpenOptions::new().create(true).append(true).open(&log_path) else {
        return;
    };
    // Don't close the file when this scope ends — dup2 takes ownership of
    // the descriptor at fd 2.
    let file = std::mem::ManuallyDrop::new(file);
    unsafe {
        libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO);
    }
}

#[cfg(not(unix))]
fn redirect_stderr_to_log() {}

fn log_path() -> std::path::PathBuf {
    let p = dirs::data_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("vesper")
        .join("vesper.log");
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    p
}

fn init_logging() {
    let log_path = log_path();
    let Ok(file) = OpenOptions::new().create(true).append(true).open(&log_path) else {
        return;
    };
    let writer = FileWriter(Arc::new(Mutex::new(file)));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(writer)
        .with_ansi(false)
        .with_target(true)
        .compact()
        .try_init();
}

#[derive(Clone)]
struct FileWriter(Arc<Mutex<std::fs::File>>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for FileWriter {
    type Writer = FileWriterGuard;
    fn make_writer(&'a self) -> Self::Writer {
        FileWriterGuard(self.0.clone())
    }
}

struct FileWriterGuard(Arc<Mutex<std::fs::File>>);

impl Write for FileWriterGuard {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut g = self.0.lock().map_err(|_| std::io::Error::other("log mutex poisoned"))?;
        g.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let mut g = self.0.lock().map_err(|_| std::io::Error::other("log mutex poisoned"))?;
        g.flush()
    }
}
