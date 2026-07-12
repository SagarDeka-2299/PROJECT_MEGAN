//! `vesper` — TUI for managing VESPER config and running voice calls.
//!
//! Logs go to `$XDG_DATA_HOME/vesper/vesper.log` to keep the TUI clean.
//! Override the config location with `VESPER_CONFIG=/path cargo run -p vesper-cli`.

mod app_config;
// Echo cancellation engines (build-time selectable; see the `aec-*` features).
#[cfg(feature = "aec-webrtc")]
mod aec;
#[cfg(all(target_os = "macos", feature = "aec-vpio", not(feature = "aec-webrtc")))]
mod audio_vpio;
mod audio_io;
mod embedded_models;
mod embedded_onnx;
mod factory;
mod history;
mod session_runtime;
mod tui;

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use tracing_subscriber::EnvFilter;

use crate::app_config::AppConfig;

#[tokio::main]
async fn main() -> Result<()> {
    init_logging();
    redirect_stderr_to_log();

    // Materialize the embedded ONNX Runtime dylib and point ORT_DYLIB_PATH at
    // it BEFORE any backend constructs an `ort::Session`. Without this the
    // ort crate's `load-dynamic` mode can't find libonnxruntime at runtime.
    if let Err(e) = embedded_onnx::ensure_onnx_dylib() {
        eprintln!("warning: could not stage embedded onnxruntime: {e:#}");
    }

    let config_path = AppConfig::default_path();
    tui::run(config_path).await?;
    Ok(())
}

/// Redirect file descriptor 2 (stderr) to the log file so the alternate-screen
/// TUI never gets corrupted by C-side chatter (objc class warnings, ONNX
/// Runtime informational prints, sherpa-rs diagnostics).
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
        let mut g = self.0.lock().map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "log mutex poisoned"))?;
        g.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let mut g = self.0.lock().map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "log mutex poisoned"))?;
        g.flush()
    }
}
