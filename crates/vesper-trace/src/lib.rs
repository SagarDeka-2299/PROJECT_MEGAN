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

-- Every session event of a call, in order (seq from 1, none skipped), with its
-- turn and stage: the event (the input), the state fields it changed (diff, a
-- JSON merge patch) and, at the first event and every phase change, the whole
-- state after it (snapshot). Any moment's state: the nearest snapshot at or
-- before it, then the diffs after that, in order.
DROP TABLE IF EXISTS session_event;
CREATE TABLE IF NOT EXISTS call_event (
    call_id  TEXT NOT NULL,
    seq      INTEGER NOT NULL,
    t_ms     INTEGER NOT NULL,
    turn     INTEGER NOT NULL,
    stage    TEXT NOT NULL,
    type     TEXT NOT NULL,
    event    TEXT NOT NULL,
    diff     TEXT,
    snapshot TEXT,
    PRIMARY KEY (call_id, seq)
);
CREATE INDEX IF NOT EXISTS call_event_snapshots ON call_event (call_id, seq) WHERE snapshot IS NOT NULL;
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

/// How fast one task's provider calls were (successful ones).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct TaskLatency {
    pub requests: u64,
    /// Whole call: request to last byte.
    pub avg_ms: f64,
    pub p50_ms: u64,
    pub p95_ms: u64,
    /// Request to first byte (first token, first audio), where known.
    pub first_byte_ms: Option<f64>,
    /// Output tokens, and the time spent producing them (first to last byte;
    /// the whole call for a reply that was not streamed).
    pub output_tokens: u64,
    pub generating_ms: u64,
    /// Audio in (STT) or out (TTS), and all the calls' time together.
    pub audio_ms: u64,
    pub busy_ms: u64,
    /// Latency by input length: up to [`INPUT_GROUPS`] groups of about as
    /// many calls each, shortest inputs first (calls with known input tokens).
    pub by_input: Vec<InputGroup>,
}

/// Calls whose input was `min_tokens..=max_tokens` long, and how fast.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct InputGroup {
    pub min_tokens: u64,
    pub max_tokens: u64,
    pub requests: u64,
    pub avg_ms: f64,
    pub p95_ms: u64,
}

/// Groups in [`TaskLatency::by_input`].
pub const INPUT_GROUPS: usize = 5;

/// Latency per task.
pub type LatencyByTask = std::collections::BTreeMap<String, TaskLatency>;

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
    /// `among`: only these calls (a JSON list of ids).
    pub fn usage(&self, call_id: Option<&str>, among: Option<&str>) -> anyhow::Result<UsageByTask> {
        let db = self.read.lock().unwrap_or_else(|p| p.into_inner());
        let mut q = db.prepare_cached(
            "SELECT task, COUNT(*), COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0),
                    COALESCE(SUM(cost_usd),0.0), COALESCE(SUM(audio_ms),0)
             FROM v_request WHERE (?1 IS NULL OR call_id = ?1) AND (?2 IS NULL OR call_id IN (SELECT value FROM json_each(?2))) GROUP BY task",
        )?;
        let rows = q.query_map(params![call_id, among], |r| {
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

    /// Every finished call's `(started_at_ms, ended_at_ms)` (wall clock) that
    /// ended after `since_ms`.
    pub fn calls_since(&self, since_ms: u64) -> anyhow::Result<Vec<(u64, u64)>> {
        let db = self.read.lock().unwrap_or_else(|p| p.into_inner());
        let mut q = db.prepare_cached("SELECT started_at_ms, ended_at_ms FROM dim_call WHERE started_at_ms IS NOT NULL AND ended_at_ms > ?1")?;
        let rows = q.query_map(params![since_ms as i64], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// How fast each task's provider calls were (all calls, or one call's).
    /// `among`: only these calls (a JSON list of ids).
    pub fn latency(&self, call_id: Option<&str>, among: Option<&str>) -> anyhow::Result<LatencyByTask> {
        let db = self.read.lock().unwrap_or_else(|p| p.into_inner());
        let mut q = db.prepare_cached(
            "SELECT task, duration_ms, first_byte_ms, COALESCE(output_tokens,0), COALESCE(audio_ms,0), COALESCE(input_tokens,0)
             FROM v_request WHERE outcome = 'ok' AND (?1 IS NULL OR call_id = ?1) AND (?2 IS NULL OR call_id IN (SELECT value FROM json_each(?2)))",
        )?;
        /// One call: duration, first byte, output tokens, audio ms, input tokens.
        type Call = (u64, Option<u64>, u64, u64, u64);
        let mut rows: std::collections::BTreeMap<String, Vec<Call>> = Default::default();
        for r in q.query_map(params![call_id, among], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64, r.get::<_, Option<i64>>(2)?.map(|v| v as u64), r.get::<_, i64>(3)? as u64, r.get::<_, i64>(4)? as u64, r.get::<_, i64>(5)? as u64))
        })? {
            let (task, dur, first, tokens, audio, input) = r?;
            rows.entry(task).or_default().push((dur, first, tokens, audio, input));
        }
        Ok(rows
            .into_iter()
            .map(|(task, calls)| {
                let mut durs: Vec<u64> = calls.iter().map(|c| c.0).collect();
                durs.sort_unstable();
                let pct = |p: f64| durs[((durs.len() - 1) as f64 * p).round() as usize];
                let firsts: Vec<u64> = calls.iter().filter_map(|c| c.1.filter(|f| *f <= c.0)).collect();
                // Streamed: first to last byte. A reply that came whole (first byte at the
                // end) took its whole call to make.
                let generating = calls
                    .iter()
                    .filter(|c| c.2 > 0)
                    .map(|c| match c.0.saturating_sub(c.1.unwrap_or(0).min(c.0)) {
                        g if g * 10 < c.0 => c.0,
                        g => g,
                    })
                    .sum();
                let busy: u64 = durs.iter().sum();
                (task, TaskLatency {
                    requests: calls.len() as u64,
                    avg_ms: busy as f64 / calls.len() as f64,
                    p50_ms: pct(0.5),
                    p95_ms: pct(0.95),
                    first_byte_ms: (!firsts.is_empty()).then(|| firsts.iter().sum::<u64>() as f64 / firsts.len() as f64),
                    output_tokens: calls.iter().map(|c| c.2).sum(),
                    generating_ms: generating,
                    audio_ms: calls.iter().map(|c| c.3).sum(),
                    busy_ms: busy,
                    by_input: by_input(&calls.iter().filter(|c| c.4 > 0).map(|c| (c.4, c.0)).collect::<Vec<_>>()),
                })
            })
            .collect())
    }

    /// Call `call_id`'s events after `after` (0: all), in order:
    /// `{"seq", "t_ms", "turn", "stage", "event", "diff", "snapshot"}`.
    pub fn events(&self, call_id: &str, after: u64) -> anyhow::Result<Vec<serde_json::Value>> {
        let db = self.read.lock().unwrap_or_else(|p| p.into_inner());
        let mut q = db.prepare_cached("SELECT seq, t_ms, turn, stage, event, diff, snapshot FROM call_event WHERE call_id = ?1 AND seq > ?2 ORDER BY seq")?;
        let rows = q.query_map(params![call_id, after as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<String>>(5)?, r.get::<_, Option<String>>(6)?))
        })?;
        let parse = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap_or_default();
        rows.map(|r| {
            let (seq, t_ms, turn, stage, event, diff, snapshot) = r?;
            Ok(serde_json::json!({ "seq": seq, "t_ms": t_ms, "turn": turn, "stage": stage, "event": parse(&event), "diff": diff.as_deref().map(parse), "snapshot": snapshot.as_deref().map(parse) }))
        })
        .collect()
    }

    /// Call `call_id`'s events of these `types` only (e.g. its failures), in
    /// order, shaped like [`Self::events`] (without diffs and snapshots).
    pub fn events_typed(&self, call_id: &str, types: &[&str]) -> anyhow::Result<Vec<serde_json::Value>> {
        if types.is_empty() {
            return Ok(Vec::new());
        }
        let db = self.read.lock().unwrap_or_else(|p| p.into_inner());
        let marks = vec!["?"; types.len()].join(",");
        let mut q = db.prepare_cached(&format!("SELECT seq, t_ms, turn, stage, event FROM call_event WHERE call_id = ? AND type IN ({marks}) ORDER BY seq"))?;
        let mut args: Vec<&dyn rusqlite::ToSql> = vec![&call_id];
        args.extend(types.iter().map(|t| t as &dyn rusqlite::ToSql));
        let rows = q.query_map(args.as_slice(), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))?;
        rows.map(|r| {
            let (seq, t_ms, turn, stage, event) = r?;
            Ok(serde_json::json!({ "seq": seq, "t_ms": t_ms, "turn": turn, "stage": stage, "event": serde_json::from_str::<serde_json::Value>(&event).unwrap_or_default() }))
        })
        .collect()
    }

    /// Call `call_id`'s whole state right after event `seq`: the nearest
    /// snapshot at or before it, then each diff after that. `None`: no such
    /// event, or no snapshot before it.
    pub fn state_at(&self, call_id: &str, seq: u64) -> anyhow::Result<Option<serde_json::Value>> {
        let db = self.read.lock().unwrap_or_else(|p| p.into_inner());
        let base: Option<(i64, String)> = db
            .query_row("SELECT seq, snapshot FROM call_event WHERE call_id = ?1 AND seq <= ?2 AND snapshot IS NOT NULL ORDER BY seq DESC LIMIT 1", params![call_id, seq as i64], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((from, snapshot)) = base else { return Ok(None) };
        let mut state: serde_json::Value = serde_json::from_str(&snapshot)?;
        let mut q = db.prepare_cached("SELECT diff FROM call_event WHERE call_id = ?1 AND seq > ?2 AND seq <= ?3 ORDER BY seq")?;
        for diff in q.query_map(params![call_id, from, seq as i64], |r| r.get::<_, Option<String>>(0))? {
            if let Some(d) = diff? {
                patch(&mut state, &serde_json::from_str(&d)?);
            }
        }
        Ok(Some(state))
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

/// The JSON merge patch (RFC 7386) that turns `a` into `b`: only what
/// changed; `None` when nothing did. A field that became `null` is dropped by
/// the patch (to serde, a missing `Option` is `None`, the same).
pub fn diff(a: &serde_json::Value, b: &serde_json::Value) -> Option<serde_json::Value> {
    use serde_json::Value::{Null, Object};
    match (a, b) {
        (Object(a), Object(b)) => {
            let mut d = serde_json::Map::new();
            for (k, bv) in b {
                match a.get(k) {
                    Some(av) => {
                        if let Some(x) = diff(av, bv) {
                            d.insert(k.clone(), x);
                        }
                    }
                    None => drop(d.insert(k.clone(), bv.clone())),
                }
            }
            for k in a.keys().filter(|k| !b.contains_key(*k)) {
                d.insert(k.clone(), Null);
            }
            (!d.is_empty()).then_some(Object(d))
        }
        _ => (a != b).then(|| b.clone()),
    }
}

/// Apply JSON merge patch `p` (RFC 7386) to `target`.
pub fn patch(target: &mut serde_json::Value, p: &serde_json::Value) {
    use serde_json::Value::{Null, Object};
    let Object(p) = p else { return *target = p.clone() };
    if !target.is_object() {
        *target = Object(Default::default());
    }
    let t = target.as_object_mut().expect("made an object");
    for (k, v) in p {
        match v {
            Null => drop(t.remove(k)),
            v => patch(t.entry(k.clone()).or_insert(Null), v),
        }
    }
}

/// `(input tokens, ms)` calls in up to [`INPUT_GROUPS`] groups of about as
/// many calls each, by input length.
fn by_input(calls: &[(u64, u64)]) -> Vec<InputGroup> {
    let mut calls = calls.to_vec();
    calls.sort_unstable();
    let n = calls.len();
    let groups = INPUT_GROUPS.min(n);
    (0..groups)
        .map(|g| &calls[g * n / groups..(g + 1) * n / groups])
        .filter(|c| !c.is_empty())
        .map(|c| {
            let mut ms: Vec<u64> = c.iter().map(|x| x.1).collect();
            ms.sort_unstable();
            InputGroup {
                min_tokens: c[0].0,
                max_tokens: c[c.len() - 1].0,
                requests: c.len() as u64,
                avg_ms: ms.iter().sum::<u64>() as f64 / ms.len() as f64,
                p95_ms: ms[((ms.len() - 1) as f64 * 0.95).round() as usize],
            }
        })
        .collect()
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
            Entry::Event { call_id, seq, t_ms, turn, stage, kind, event, diff, snapshot } => {
                tx.prepare_cached("INSERT OR REPLACE INTO call_event (call_id, seq, t_ms, turn, stage, type, event, diff, snapshot) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)")?
                    .execute(params![&**call_id, *seq as i64, *t_ms as i64, *turn as i64, stage, kind, event, diff, snapshot])?;
            }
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
        let s0 = serde_json::json!({ "phase": "listening", "user": { "said": "", "speaking": false }, "judge": null });
        let s1 = serde_json::json!({ "phase": "thinking", "user": { "said": "", "speaking": false }, "judge": null });
        let s2 = serde_json::json!({ "phase": "thinking", "user": { "said": "hi", "speaking": false }, "judge": { "outcome": "complete" } });
        tracer.event(1, 0, 0, "listening", &vesper::SessionEvent::State(vesper::Phase::Listening), None, Some(&s0));
        tracer.event(2, 10, 1, "thinking", &vesper::SessionEvent::State(vesper::Phase::Thinking), diff(&s0, &s1).as_ref(), Some(&s1));
        tracer.event(3, 40, 1, "thinking", &vesper::SessionEvent::UserTranscript("hi".into()), diff(&s1, &s2).as_ref(), None);
        tracer.call_ended();

        std::thread::sleep(std::time::Duration::from_millis(300)); // the writer is async
        let usage = store.usage(Some("call-a"), None).unwrap();
        assert_eq!((usage["llm"].input_tokens, usage["llm"].output_tokens, usage["llm"].cost_usd), (100, 20, 0.001));
        assert_eq!(usage["tts"].requests, 1);
        let latency = store.latency(Some("call-a"), None).unwrap();
        assert_eq!((latency["llm"].requests, latency["llm"].output_tokens), (1, 20));
        assert!(latency["llm"].first_byte_ms.is_some(), "the first chunk marks the first byte");
        assert_eq!(latency["tts"].audio_ms, 0, "4 samples round to 0 ms");
        assert!(store.latency(Some("no-such-call"), None).unwrap().is_empty());
        assert_eq!(store.usage(None, Some(r#"["call-a"]"#)).unwrap(), usage, "among a list of calls");
        assert!(store.usage(None, Some(r#"["other"]"#)).unwrap().is_empty());
        let calls = store.calls_since(0).unwrap();
        assert_eq!(calls.len(), 1, "the call, start and end");
        assert!(calls[0].1 >= calls[0].0);
        let events = store.events("call-a", 0).unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!((events[1]["event"]["type"].as_str(), events[1]["snapshot"].is_object(), events[1]["turn"].as_i64()), (Some("state"), true, Some(1)), "a phase change carries the state");
        assert_eq!(events[2]["diff"], serde_json::json!({ "user": { "said": "hi" }, "judge": { "outcome": "complete" } }), "only what changed");
        assert_eq!(store.events("call-a", 2).unwrap().len(), 1, "after a seq");
        assert_eq!(store.state_at("call-a", 3).unwrap(), Some(s2.clone()), "the last snapshot, then the diffs: the exact state");
        assert_eq!(store.state_at("call-a", 1).unwrap(), Some(s0.clone()));
        assert_eq!(latency["llm"].by_input.len(), 1, "one call: one group");
        let groups = by_input(&(1..=10).map(|t| (t * 100, t * 10)).collect::<Vec<_>>());
        assert_eq!(groups.len(), INPUT_GROUPS);
        assert_eq!((groups[0].min_tokens, groups[0].max_tokens, groups[0].requests), (100, 200, 2), "shortest inputs first, equal groups");
        assert!(groups.windows(2).all(|w| w[0].avg_ms < w[1].avg_ms));
        // A diff applied to the old state gives the new one; a cleared field too.
        let (a, b) = (serde_json::json!({ "x": 1, "o": { "k": "v", "n": 2 }, "gone": true }), serde_json::json!({ "x": 2, "o": { "k": "v", "n": 3 }, "new": [1] }));
        let mut c = a.clone();
        patch(&mut c, &diff(&a, &b).unwrap());
        assert_eq!(c, b);
        assert_eq!(diff(&b, &b), None);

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
