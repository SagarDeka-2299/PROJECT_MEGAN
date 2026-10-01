//! # `vesper-trace` — the trace store
//!
//! Every provider call a [`vesper::trace::Span`] recorded lands here exactly
//! as it went: request and response bodies byte for byte, every streamed
//! chunk with its arrival time, response headers, the usage the API
//! reported, and audio as real WAV files (not offsets into a call recording)
//! — for auditing what a provider was sent and said, and for training data.
//!
//! **Never blocks the pipeline**: spans are queued on an unbounded channel
//! and written by a thread of the store's own, in batched transactions.
//!
//! ## Schema — a normalised snowflake
//!
//! ```text
//!                          dim_api ─┐
//!                     dim_provider ◄┘
//!                          ▲
//!   dim_task   dim_model ──┘       dim_outcome
//!       ▲          ▲                    ▲
//!       └───── fact_request ────────────┘ ──► dim_call ──► dim_origin
//!                ▲    ▲    ▲    ▲
//!     request_usage   │    │    request_header ──► dim_header_name
//!                     │    stream_chunk
//!                  payload ──► dim_content_type, dim_direction
//!                  audio   ──► dim_direction   (+ the WAV file on disk)
//! ```

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use vesper::trace::{Audio, Body, Entry, Record};

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS dim_api          (api_id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS dim_provider     (provider_id INTEGER PRIMARY KEY,
                                             api_id INTEGER NOT NULL REFERENCES dim_api,
                                             base_url TEXT NOT NULL, UNIQUE (api_id, base_url));
CREATE TABLE IF NOT EXISTS dim_model        (model_id INTEGER PRIMARY KEY,
                                             provider_id INTEGER NOT NULL REFERENCES dim_provider,
                                             name TEXT NOT NULL, UNIQUE (provider_id, name));
CREATE TABLE IF NOT EXISTS dim_task         (task_id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS dim_outcome      (outcome_id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS dim_origin       (origin_id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS dim_call         (call_id TEXT PRIMARY KEY,
                                             origin_id INTEGER REFERENCES dim_origin,
                                             started_at_ms INTEGER, ended_at_ms INTEGER);
CREATE TABLE IF NOT EXISTS dim_direction    (direction_id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS dim_content_type (content_type_id INTEGER PRIMARY KEY, mime TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS dim_header_name  (header_name_id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);

CREATE TABLE IF NOT EXISTS fact_request (
    request_id    TEXT PRIMARY KEY,
    call_id       TEXT NOT NULL REFERENCES dim_call,
    task_id       INTEGER NOT NULL REFERENCES dim_task,
    model_id      INTEGER NOT NULL REFERENCES dim_model,
    outcome_id    INTEGER NOT NULL REFERENCES dim_outcome,
    started_at_ms INTEGER NOT NULL,
    first_byte_ms INTEGER,
    duration_ms   INTEGER NOT NULL,
    error         TEXT
);
CREATE INDEX IF NOT EXISTS fact_request_call ON fact_request (call_id, started_at_ms);

CREATE TABLE IF NOT EXISTS request_usage (
    request_id    TEXT PRIMARY KEY REFERENCES fact_request,
    input_tokens  INTEGER, output_tokens INTEGER, cost_usd REAL,
    audio_ms      INTEGER, chars INTEGER
);
CREATE TABLE IF NOT EXISTS payload (
    request_id      TEXT NOT NULL REFERENCES fact_request,
    direction_id    INTEGER NOT NULL REFERENCES dim_direction,
    content_type_id INTEGER NOT NULL REFERENCES dim_content_type,
    body            BLOB NOT NULL,
    sha256          TEXT NOT NULL,
    PRIMARY KEY (request_id, direction_id)
);
CREATE TABLE IF NOT EXISTS stream_chunk (
    request_id TEXT NOT NULL REFERENCES fact_request,
    seq        INTEGER NOT NULL,
    t_ms       INTEGER NOT NULL,
    body       BLOB NOT NULL,
    PRIMARY KEY (request_id, seq)
);
CREATE TABLE IF NOT EXISTS request_header (
    request_id     TEXT NOT NULL REFERENCES fact_request,
    header_name_id INTEGER NOT NULL REFERENCES dim_header_name,
    value          TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS audio (
    audio_id     TEXT PRIMARY KEY,
    request_id   TEXT NOT NULL REFERENCES fact_request,
    direction_id INTEGER NOT NULL REFERENCES dim_direction,
    sample_rate  INTEGER NOT NULL,
    samples      INTEGER NOT NULL,
    duration_ms  INTEGER NOT NULL,
    path         TEXT NOT NULL,
    -- Served by vesperd's remote door: http(s)://<host>:<port><url>
    url          TEXT NOT NULL,
    sha256       TEXT NOT NULL
);

-- Everything about one request in a single row (for browsing and export).
CREATE VIEW IF NOT EXISTS v_request AS
SELECT r.request_id, r.call_id, t.name AS task, a.name AS api, p.base_url, m.name AS model,
       o.name AS outcome, r.started_at_ms, r.first_byte_ms, r.duration_ms, r.error,
       u.input_tokens, u.output_tokens, u.cost_usd, u.audio_ms, u.chars
FROM fact_request r
JOIN dim_task t ON t.task_id = r.task_id
JOIN dim_model m ON m.model_id = r.model_id
JOIN dim_provider p ON p.provider_id = m.provider_id
JOIN dim_api a ON a.api_id = p.api_id
JOIN dim_outcome o ON o.outcome_id = r.outcome_id
LEFT JOIN request_usage u ON u.request_id = r.request_id;
"#;

/// Usage summed per task.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct TaskUsage {
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub audio_ms: u64,
}

/// Usage per task (`stt`, `llm`, `tts`, `judge`, `embed`).
pub type UsageByTask = std::collections::BTreeMap<String, TaskUsage>;

/// An open store: a queue into its writer, and reads.
pub struct Store {
    tx: mpsc::UnboundedSender<Entry>,
    read: Arc<Mutex<Connection>>,
    audio_dir: PathBuf,
}

impl Store {
    /// Open (or create) `db` and keep audio files under `audio_dir`.
    pub fn open(db: &Path, audio_dir: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = db.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::create_dir_all(audio_dir)?;
        let write = Connection::open(db).with_context(|| format!("opening {}", db.display()))?;
        write.execute_batch(SCHEMA)?;
        let read = Connection::open(db)?;
        let (tx, rx) = mpsc::unbounded_channel();
        let dir = audio_dir.to_path_buf();
        std::thread::Builder::new().name("vesper-trace".into()).spawn(move || writer(write, rx, dir))?;
        Ok(Self { tx, read: Arc::new(Mutex::new(read)), audio_dir: audio_dir.to_path_buf() })
    }

    /// Where spans go (hand clones to `vesper::trace::Tracer::new`).
    pub fn sink(&self) -> mpsc::UnboundedSender<Entry> {
        self.tx.clone()
    }

    /// Usage per task: one call's, or everything (`None`).
    pub fn usage(&self, call_id: Option<&str>) -> anyhow::Result<UsageByTask> {
        let db = self.read.lock().unwrap_or_else(|p| p.into_inner());
        let mut q = db.prepare_cached(
            "SELECT task, COUNT(*), COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0),
                    COALESCE(SUM(cost_usd),0.0), COALESCE(SUM(audio_ms),0)
             FROM v_request WHERE (?1 IS NULL OR call_id = ?1) GROUP BY task",
        )?;
        let rows = q.query_map(params![call_id], |r| {
            Ok((r.get::<_, String>(0)?, TaskUsage {
                requests: r.get::<_, i64>(1)? as u64,
                input_tokens: r.get::<_, i64>(2)? as u64,
                output_tokens: r.get::<_, i64>(3)? as u64,
                cost_usd: r.get(4)?,
                audio_ms: r.get::<_, i64>(5)? as u64,
            }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Where the WAV files live (served under `/audio/<call>/<id>.wav`).
    pub fn audio_dir(&self) -> &Path {
        &self.audio_dir
    }

    /// The WAV file for `audio_id`.
    pub fn audio_path(&self, audio_id: &str) -> Option<PathBuf> {
        let db = self.read.lock().unwrap_or_else(|p| p.into_inner());
        let path: Option<String> = db.query_row("SELECT path FROM audio WHERE audio_id = ?1", params![audio_id], |r| r.get(0)).optional().ok().flatten();
        path.map(PathBuf::from).filter(|p| p.starts_with(&self.audio_dir))
    }
}

/// Drain the queue into SQLite, a transaction per batch.
fn writer(mut db: Connection, mut rx: mpsc::UnboundedReceiver<Entry>, audio_dir: PathBuf) {
    while let Some(first) = rx.blocking_recv() {
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        if let Err(e) = write_batch(&mut db, &batch, &audio_dir) {
            tracing::warn!(target: "vesper_trace", "trace batch lost: {e:#}");
        }
    }
}

fn write_batch(db: &mut Connection, batch: &[Entry], audio_dir: &Path) -> anyhow::Result<()> {
    let tx = db.transaction()?;
    for entry in batch {
        match entry {
            Entry::CallStarted { call_id, at_ms, origin } => {
                let origin = dim(&tx, "dim_origin", "origin_id", "name", origin)?;
                tx.execute(
                    "INSERT INTO dim_call (call_id, origin_id, started_at_ms) VALUES (?1, ?2, ?3)
                     ON CONFLICT (call_id) DO UPDATE SET origin_id = ?2, started_at_ms = ?3",
                    params![&**call_id, origin, *at_ms as i64],
                )?;
            }
            Entry::CallEnded { call_id, at_ms } => {
                tx.execute("INSERT INTO dim_call (call_id, ended_at_ms) VALUES (?1, ?2) ON CONFLICT (call_id) DO UPDATE SET ended_at_ms = ?2", params![&**call_id, *at_ms as i64])?;
            }
            Entry::Request(r) => request(&tx, r, audio_dir)?,
        }
    }
    tx.commit()?;
    Ok(())
}

fn request(tx: &rusqlite::Transaction, r: &Record, audio_dir: &Path) -> anyhow::Result<()> {
    tx.execute("INSERT OR IGNORE INTO dim_call (call_id) VALUES (?1)", params![&*r.call_id])?;
    let api = dim(tx, "dim_api", "api_id", "name", &r.api)?;
    tx.execute("INSERT OR IGNORE INTO dim_provider (api_id, base_url) VALUES (?1, ?2)", params![api, r.base_url])?;
    let provider: i64 = tx.query_row("SELECT provider_id FROM dim_provider WHERE api_id = ?1 AND base_url = ?2", params![api, r.base_url], |x| x.get(0))?;
    tx.execute("INSERT OR IGNORE INTO dim_model (provider_id, name) VALUES (?1, ?2)", params![provider, r.model])?;
    let model: i64 = tx.query_row("SELECT model_id FROM dim_model WHERE provider_id = ?1 AND name = ?2", params![provider, r.model], |x| x.get(0))?;
    let task = dim(tx, "dim_task", "task_id", "name", r.task.name())?;
    let outcome = dim(tx, "dim_outcome", "outcome_id", "name", r.outcome.name())?;
    tx.execute(
        "INSERT INTO fact_request (request_id, call_id, task_id, model_id, outcome_id, started_at_ms, first_byte_ms, duration_ms, error)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![r.id, &*r.call_id, task, model, outcome, r.started_at_ms as i64, r.first_byte_ms.map(|v| v as i64), r.duration_ms as i64, r.error],
    )?;
    let u = &r.usage;
    tx.execute(
        "INSERT INTO request_usage (request_id, input_tokens, output_tokens, cost_usd, audio_ms, chars) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![r.id, u.input_tokens.map(|v| v as i64), u.output_tokens.map(|v| v as i64), u.cost_usd, u.audio_ms.map(|v| v as i64), u.chars.map(|v| v as i64)],
    )?;
    for (dir, body) in [("in", &r.request), ("out", &r.response)] {
        if let Some(Body { content_type, bytes }) = body {
            let (d, ct) = (dim(tx, "dim_direction", "direction_id", "name", dir)?, dim(tx, "dim_content_type", "content_type_id", "mime", content_type)?);
            tx.execute("INSERT INTO payload (request_id, direction_id, content_type_id, body, sha256) VALUES (?1, ?2, ?3, ?4, ?5)", params![r.id, d, ct, bytes, sha(bytes)])?;
        }
    }
    for (seq, (t_ms, bytes)) in r.chunks.iter().enumerate() {
        tx.execute("INSERT INTO stream_chunk (request_id, seq, t_ms, body) VALUES (?1, ?2, ?3, ?4)", params![r.id, seq as i64, *t_ms as i64, bytes])?;
    }
    for (name, value) in &r.headers {
        let h = dim(tx, "dim_header_name", "header_name_id", "name", &name.to_ascii_lowercase())?;
        tx.execute("INSERT INTO request_header (request_id, header_name_id, value) VALUES (?1, ?2, ?3)", params![r.id, h, value])?;
    }
    for (dir, audio) in [("in", &r.audio_in), ("out", &r.audio_out)] {
        if let Some(a) = audio {
            let d = dim(tx, "dim_direction", "direction_id", "name", dir)?;
            let id = format!("{}-{dir}", r.id);
            let path = audio_dir.join(&*r.call_id).join(format!("{id}.wav"));
            std::fs::create_dir_all(path.parent().expect("has a parent"))?;
            let file = wav(a);
            std::fs::write(&path, &file).with_context(|| format!("writing {}", path.display()))?;
            let samples = a.pcm.len() / 2;
            tx.execute(
                "INSERT INTO audio (audio_id, request_id, direction_id, sample_rate, samples, duration_ms, path, url, sha256) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![id, r.id, d, a.sample_rate, samples as i64, (samples as u64 * 1000 / a.sample_rate.max(1) as u64) as i64, path.to_string_lossy(), format!("/audio/{}/{id}.wav", r.call_id), sha(&a.pcm)],
            )?;
        }
    }
    Ok(())
}

/// Id of `value` in a dimension table, inserting it on first sight.
fn dim(tx: &rusqlite::Transaction, table: &str, id: &str, col: &str, value: &str) -> rusqlite::Result<i64> {
    tx.execute(&format!("INSERT OR IGNORE INTO {table} ({col}) VALUES (?1)"), params![value])?;
    tx.query_row(&format!("SELECT {id} FROM {table} WHERE {col} = ?1"), params![value], |r| r.get(0))
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// A 16-bit mono WAV file of `a`, samples exactly as they went over the wire.
fn wav(a: &Audio) -> Vec<u8> {
    let n = a.pcm.len() as u32;
    let mut out = Vec::with_capacity(44 + a.pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + n).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&a.sample_rate.to_le_bytes());
    out.extend_from_slice(&(a.sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&a.pcm);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper::trace::{Task, Tracer, Usage};

    #[test]
    fn spans_land_in_the_snowflake_with_exact_bodies_and_wav_files() {
        let dir = std::env::temp_dir().join(format!("vesper-trace-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir.join("trace.sqlite"), &dir.join("audio")).unwrap();
        let tracer = Tracer::new(store.sink(), "call-a");
        tracer.call_started("remote");

        let mut llm = tracer.span(Task::Llm, "openai", "https://openrouter.ai/api/v1", "deepseek");
        llm.request("application/json", br#"{"messages":[]}"#);
        llm.chunk(b"data: {\"choices\":[]}\n\n");
        llm.header("x-request-id", "req-1");
        llm.usage(Usage { input_tokens: Some(100), output_tokens: Some(20), cost_usd: Some(0.001), ..Usage::default() });
        llm.finish(Ok(()));
        let mut tts = tracer.span(Task::Tts, "fish", "https://api.fish.audio/v1", "s2.1-pro-free");
        tts.request("application/json", br#"{"text":"hi"}"#);
        tts.audio_out(&[1, 0, 2, 0, 3, 0, 4, 0], 16_000); // 4 samples
        tts.finish(Ok(()));
        tracer.call_ended();

        std::thread::sleep(std::time::Duration::from_millis(300)); // the writer is async
        let usage = store.usage(Some("call-a")).unwrap();
        assert_eq!((usage["llm"].input_tokens, usage["llm"].output_tokens, usage["llm"].cost_usd), (100, 20, 0.001));
        assert_eq!(usage["tts"].requests, 1);

        let db = store.read.lock().unwrap();
        let body: Vec<u8> = db.query_row("SELECT body FROM payload JOIN dim_direction USING (direction_id) WHERE name = 'in' AND request_id IN (SELECT request_id FROM v_request WHERE task = 'llm')", [], |r| r.get(0)).unwrap();
        assert_eq!(body, br#"{"messages":[]}"#, "request stored byte for byte");
        let (audio_id, path, url): (String, String, String) = db.query_row("SELECT audio_id, path, url FROM audio", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(url, format!("/audio/call-a/{audio_id}.wav"));
        drop(db);
        let file = std::fs::read(&path).unwrap();
        assert_eq!(&file[..4], b"RIFF");
        assert_eq!(&file[44..], &[1, 0, 2, 0, 3, 0, 4, 0], "the WAV holds exactly the samples received");
        assert_eq!(store.audio_path(&audio_id).as_deref(), Some(Path::new(&path)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
