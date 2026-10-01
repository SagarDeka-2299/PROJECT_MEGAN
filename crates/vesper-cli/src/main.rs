//! `vesper` — the TUI: a human at this machine's terminal, managing VESPER's
//! config and running calls on this machine's mic + speaker. It is a client:
//! `vesperd` (the backbone) must be running; they talk over a Unix socket
//! (`vesper_link::local`, `VESPER_SOCKET` overrides the path).
//!
//! Logs go to `<data dir>/vesper/vesper.log` to keep the TUI clean.

mod client;
mod tui;

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use tracing_subscriber::EnvFilter;

fn main() -> Result<()> {
    init_logging();
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(tui::run())
}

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
