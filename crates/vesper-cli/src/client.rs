//! The TUI's link to `vesperd`: the local protocol ([`vesper_link::local`])
//! over its Unix socket. A reader and a writer task turn the socket into two
//! channels, so the (synchronous) UI only ever sends and receives messages.

use anyhow::Context;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use vesper_link::local::{line, socket_path, FromDaemon, ToDaemon};

/// Sends commands to the daemon (cheap to clone; never blocks).
#[derive(Clone)]
pub struct Daemon(mpsc::UnboundedSender<ToDaemon>);

impl Daemon {
    pub fn send(&self, cmd: ToDaemon) {
        let _ = self.0.send(cmd);
    }
}

/// Connect and read the daemon's `hello`. The receiver yields every later
/// message and closes when the daemon goes away.
pub async fn connect() -> anyhow::Result<(Daemon, FromDaemon, mpsc::UnboundedReceiver<FromDaemon>)> {
    let path = socket_path();
    let stream = UnixStream::connect(&path).await.with_context(|| format!("vesperd is not running (no socket at {}) — start it first: vesperd", path.display()))?;
    let (rd, mut wr) = stream.into_split();
    let mut lines = BufReader::new(rd).lines();
    let hello = lines.next_line().await?.context("vesperd closed the connection")?;
    let hello: FromDaemon = serde_json::from_str(&hello).context("vesperd spoke an unknown protocol (version mismatch?)")?;

    let (in_tx, in_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(Some(l)) = lines.next_line().await {
            match serde_json::from_str(&l) {
                Ok(msg) => {
                    if in_tx.send(msg).is_err() {
                        return;
                    }
                }
                Err(e) => tracing::warn!(target: "vesper_cli", "unreadable message from vesperd: {e}"),
            }
        }
    });
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ToDaemon>();
    tokio::spawn(async move {
        while let Some(cmd) = out_rx.recv().await {
            if wr.write_all(&line(&cmd)).await.is_err() {
                return;
            }
        }
    });
    Ok((Daemon(out_tx), hello, in_rx))
}
