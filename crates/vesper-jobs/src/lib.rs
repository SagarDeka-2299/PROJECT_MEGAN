//! # `vesper-jobs` — durable background jobs
//!
//! Slow work that must neither be lost nor run twice by accident — a call's
//! analysis, its reflection, the user's filler voices — goes through a
//! [`JobQueue`]: one SQLite table that survives restarts. A [`Runner`] claims
//! due jobs, runs the handler registered for their kind and records the
//! outcome.
//!
//! - **Idempotent**: a job is named by `(kind, key)`. Enqueueing the same pair
//!   again returns the job that is already there instead of adding a second.
//! - **Persistent**: every state change is committed before it is acted on.
//! - **Leased**: a claimed job holds a lease that its runner keeps extending
//!   while the handler runs. A job whose lease ran out (its process died, or
//!   its handler hung past its timeout) is queued again.
//! - **Retried**: a retryable failure is queued again after an exponential
//!   backoff (with jitter) until `max_attempts`; after that it is `dead`.
//!
//! Delivery is **at least once**: a process can die after a handler finished
//! its work but before the result was committed. Handlers therefore write
//! idempotently (upserts keyed by the job's key), and the queue makes the
//! double run rare, never the norm.
//!
//! ```no_run
//! # async fn demo() -> anyhow::Result<()> {
//! use std::time::Duration;
//! use vesper_jobs::{JobQueue, Options, Runner};
//!
//! let queue = JobQueue::open(std::path::Path::new("jobs.sqlite"))?;
//! queue.enqueue("analyze_call", "call-1", serde_json::json!({ "call": "call-1" }), Options::default())?;
//! let runner = Runner::new(queue.clone())
//!     .handle("analyze_call", Duration::from_secs(120), |ctx| async move {
//!         // … idempotent work keyed by ctx.job.key …
//!         Ok(serde_json::json!({ "ok": true, "call": ctx.job.key }))
//!     })
//!     .spawn();
//! runner.shutdown(Duration::from_secs(5)).await;
//! # Ok(()) }
//! ```

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use futures::future::BoxFuture;
use futures::FutureExt;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{broadcast, Notify, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA busy_timeout = 5000;
CREATE TABLE IF NOT EXISTS job (
    id             INTEGER PRIMARY KEY,
    kind           TEXT    NOT NULL,
    key            TEXT    NOT NULL,
    payload        TEXT    NOT NULL,
    status         TEXT    NOT NULL,
    priority       INTEGER NOT NULL DEFAULT 0,
    attempts       INTEGER NOT NULL DEFAULT 0,
    max_attempts   INTEGER NOT NULL,
    run_after_ms   INTEGER NOT NULL,
    lease_until_ms INTEGER,
    worker         TEXT,
    last_error     TEXT,
    result         TEXT,
    created_at_ms  INTEGER NOT NULL,
    updated_at_ms  INTEGER NOT NULL,
    finished_at_ms INTEGER,
    UNIQUE (kind, key)
);
CREATE INDEX IF NOT EXISTS job_due  ON job (status, run_after_ms);
CREATE INDEX IF NOT EXISTS job_kind ON job (kind, status);
"#;

const COLUMNS: &str = "id, kind, key, payload, status, priority, attempts, max_attempts, run_after_ms, lease_until_ms, last_error, result, created_at_ms, updated_at_ms, finished_at_ms";

/// The most of an error message kept with a job.
const MAX_ERROR_CHARS: usize = 2_000;

/// Where a job is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Waiting for its `run_after_ms` and a free runner.
    Queued,
    /// Claimed: a handler is working on it under a lease.
    Running,
    /// Finished; `result` holds what the handler returned.
    Done,
    /// Failed for good (a fatal error, or every attempt used up).
    Dead,
    /// Cancelled before it ran.
    Cancelled,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Done => "done",
            Status::Dead => "dead",
            Status::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "queued" => Status::Queued,
            "running" => Status::Running,
            "done" => Status::Done,
            "dead" => Status::Dead,
            "cancelled" => Status::Cancelled,
            _ => return None,
        })
    }

    /// Done, dead or cancelled: nothing more will happen to it on its own.
    pub fn is_terminal(self) -> bool {
        matches!(self, Status::Done | Status::Dead | Status::Cancelled)
    }
}

/// One job, as stored.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Job {
    pub id: i64,
    pub kind: String,
    /// With `kind`, what makes the job unique (e.g. the call id).
    pub key: String,
    pub payload: Value,
    pub status: Status,
    /// Higher runs first among due jobs.
    pub priority: i32,
    /// Attempts started so far (the one running included).
    pub attempts: u32,
    pub max_attempts: u32,
    /// Not before this (wall clock, ms since the epoch).
    pub run_after_ms: i64,
    pub lease_until_ms: Option<i64>,
    pub last_error: Option<String>,
    pub result: Option<Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub finished_at_ms: Option<i64>,
}

/// How a job is enqueued.
#[derive(Debug, Clone)]
pub struct Options {
    pub priority: i32,
    pub max_attempts: u32,
    /// Wait this long before the first attempt.
    pub delay: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self { priority: 0, max_attempts: 5, delay: Duration::ZERO }
    }
}

impl Options {
    pub fn priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }
    pub fn max_attempts(mut self, n: u32) -> Self {
        self.max_attempts = n.max(1);
        self
    }
    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

/// What [`JobQueue::enqueue`] did: `created` is false when the job was there already.
#[derive(Debug, Clone)]
pub struct Enqueued {
    pub job: Job,
    pub created: bool,
}

/// A change of a job's state, for live views.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobEvent {
    pub id: i64,
    pub kind: String,
    pub key: String,
    pub status: Status,
    pub attempts: u32,
    pub error: Option<String>,
}

/// Which jobs [`JobQueue::list`] returns (newest first).
#[derive(Debug, Clone, Default)]
pub struct ListFilter {
    pub status: Option<Status>,
    pub kind: Option<String>,
    /// At most this many (0: 100).
    pub limit: usize,
    /// Only jobs older than this id (paging).
    pub before_id: Option<i64>,
}

/// How many jobs are in each state, overall and per kind.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stats {
    pub by_status: BTreeMap<String, u64>,
    pub by_kind: BTreeMap<String, BTreeMap<String, u64>>,
    /// When the oldest job still waiting became due (ms since the epoch).
    pub oldest_due_ms: Option<i64>,
}

/// The queue: cheap to clone, every clone is the same queue.
#[derive(Clone)]
pub struct JobQueue {
    inner: Arc<Inner>,
}

struct Inner {
    db: Mutex<Connection>,
    /// Pokes waiting runners when something became due.
    wake: Notify,
    events: broadcast::Sender<JobEvent>,
    /// This process's name in the `worker` column.
    me: String,
}

/// Milliseconds since the epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or_default()
}

fn ms(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

fn clip(error: &str) -> String {
    error.chars().take(MAX_ERROR_CHARS).collect()
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
    let parse = |s: Option<String>| s.and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let status: String = r.get(4)?;
    Ok(Job {
        id: r.get(0)?,
        kind: r.get(1)?,
        key: r.get(2)?,
        payload: parse(Some(r.get(3)?)).unwrap_or(Value::Null),
        status: Status::parse(&status).unwrap_or(Status::Dead),
        priority: r.get(5)?,
        attempts: r.get::<_, i64>(6)?.max(0) as u32,
        max_attempts: r.get::<_, i64>(7)?.max(1) as u32,
        run_after_ms: r.get(8)?,
        lease_until_ms: r.get(9)?,
        last_error: r.get(10)?,
        result: parse(r.get(11)?),
        created_at_ms: r.get(12)?,
        updated_at_ms: r.get(13)?,
        finished_at_ms: r.get(14)?,
    })
}

impl JobQueue {
    /// Open (or create) the queue at `path`. Jobs a previous process left
    /// running are queued again: their handlers died with it.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let db = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        Self::with(db)
    }

    /// A queue that lives only as long as this value (tests, previews).
    pub fn open_in_memory() -> anyhow::Result<Self> {
        Self::with(Connection::open_in_memory()?)
    }

    fn with(db: Connection) -> anyhow::Result<Self> {
        db.execute_batch(SCHEMA)?;
        let (events, _) = broadcast::channel(256);
        let queue = Self { inner: Arc::new(Inner { db: Mutex::new(db), wake: Notify::new(), events, me: format!("vesper-{}", uuid::Uuid::new_v4()) }) };
        let orphans = queue.recover_orphans()?;
        if orphans > 0 {
            info!(target: "jobs", orphans, "♻️ jobs left running by a previous process are queued again");
        }
        Ok(queue)
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.inner.db.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn emit(&self, job: &Job) {
        let _ = self.inner.events.send(JobEvent { id: job.id, kind: job.kind.clone(), key: job.key.clone(), status: job.status, attempts: job.attempts, error: job.last_error.clone() });
    }

    /// Every running job not claimed by this process goes back to the queue.
    fn recover_orphans(&self) -> anyhow::Result<usize> {
        let now = now_ms();
        let n = self.db().execute(
            "UPDATE job SET status = 'queued', lease_until_ms = NULL, worker = NULL, updated_at_ms = ?1,
                    last_error = COALESCE(last_error, 'interrupted: the process stopped while it ran')
             WHERE status = 'running' AND (worker IS NULL OR worker != ?2)",
            params![now, self.inner.me],
        )?;
        Ok(n)
    }

    /// Add the job `(kind, key)` unless it exists; either way, the job.
    pub fn enqueue(&self, kind: &str, key: &str, payload: Value, opts: Options) -> anyhow::Result<Enqueued> {
        anyhow::ensure!(!kind.trim().is_empty(), "a job needs a kind");
        let now = now_ms();
        let created = {
            let db = self.db();
            db.execute(
                "INSERT INTO job (kind, key, payload, status, priority, attempts, max_attempts, run_after_ms, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, 'queued', ?4, 0, ?5, ?6, ?7, ?7)
                 ON CONFLICT (kind, key) DO NOTHING",
                params![kind, key, payload.to_string(), opts.priority, opts.max_attempts.max(1), now + ms(opts.delay), now],
            )? > 0
        };
        let job = self.find(kind, key)?.context("the job just enqueued is gone")?;
        if created {
            debug!(target: "jobs", id = job.id, kind, key, "job queued");
            self.emit(&job);
            self.inner.wake.notify_one();
        }
        Ok(Enqueued { job, created })
    }

    /// Run job `id` again from scratch (attempts reset), unless it is running.
    /// Returns whether it was requeued.
    pub fn retry(&self, id: i64) -> anyhow::Result<bool> {
        let now = now_ms();
        let n = self.db().execute(
            "UPDATE job SET status = 'queued', attempts = 0, run_after_ms = ?1, lease_until_ms = NULL, worker = NULL,
                    finished_at_ms = NULL, updated_at_ms = ?1
             WHERE id = ?2 AND status != 'running'",
            params![now, id],
        )?;
        if n > 0 {
            if let Some(job) = self.get(id)? {
                self.emit(&job);
            }
            self.inner.wake.notify_one();
        }
        Ok(n > 0)
    }

    /// Cancel job `id` if it has not started. Returns whether it was cancelled.
    pub fn cancel(&self, id: i64) -> anyhow::Result<bool> {
        let now = now_ms();
        let n = self.db().execute("UPDATE job SET status = 'cancelled', finished_at_ms = ?1, updated_at_ms = ?1 WHERE id = ?2 AND status = 'queued'", params![now, id])?;
        if n > 0 {
            if let Some(job) = self.get(id)? {
                self.emit(&job);
            }
        }
        Ok(n > 0)
    }

    pub fn get(&self, id: i64) -> anyhow::Result<Option<Job>> {
        Ok(self.db().query_row(&format!("SELECT {COLUMNS} FROM job WHERE id = ?1"), params![id], row).optional()?)
    }

    pub fn find(&self, kind: &str, key: &str) -> anyhow::Result<Option<Job>> {
        Ok(self.db().query_row(&format!("SELECT {COLUMNS} FROM job WHERE kind = ?1 AND key = ?2"), params![kind, key], row).optional()?)
    }

    /// Jobs matching `filter`, newest first.
    pub fn list(&self, filter: &ListFilter) -> anyhow::Result<Vec<Job>> {
        let limit = if filter.limit == 0 { 100 } else { filter.limit.min(1_000) } as i64;
        let db = self.db();
        let mut q = db.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM job WHERE (?1 IS NULL OR status = ?1) AND (?2 IS NULL OR kind = ?2) AND (?3 IS NULL OR id < ?3)
             ORDER BY id DESC LIMIT ?4"
        ))?;
        let rows = q.query_map(params![filter.status.map(Status::as_str), filter.kind, filter.before_id, limit], row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn stats(&self) -> anyhow::Result<Stats> {
        let db = self.db();
        let mut stats = Stats::default();
        let mut q = db.prepare_cached("SELECT kind, status, COUNT(*) FROM job GROUP BY kind, status")?;
        for r in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))? {
            let (kind, status, n) = r?;
            *stats.by_status.entry(status.clone()).or_default() += n as u64;
            *stats.by_kind.entry(kind).or_default().entry(status).or_default() += n as u64;
        }
        stats.oldest_due_ms = db.query_row("SELECT MIN(run_after_ms) FROM job WHERE status = 'queued'", [], |r| r.get(0))?;
        Ok(stats)
    }

    /// Follow every job's state changes.
    pub fn subscribe(&self) -> broadcast::Receiver<JobEvent> {
        self.inner.events.subscribe()
    }

    /// Wait until job `id` is done, dead or cancelled (at most `timeout`).
    pub async fn wait(&self, id: i64, timeout: Duration) -> anyhow::Result<Option<Job>> {
        let mut events = self.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let job = self.get(id)?;
            match &job {
                Some(j) if !j.status.is_terminal() => {}
                _ => return Ok(job),
            }
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => return self.get(id),
                ev = events.recv() => match ev {
                    Ok(e) if e.id != id => continue,
                    _ => {} // ours, lagged or closed: read it again
                },
                // Belt and braces: another process may have changed it.
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
        }
    }

    /// Delete finished (done or cancelled) jobs that ended more than `older_than` ago.
    pub fn prune(&self, older_than: Duration) -> anyhow::Result<usize> {
        let before = now_ms() - ms(older_than);
        Ok(self.db().execute("DELETE FROM job WHERE status IN ('done', 'cancelled') AND finished_at_ms <= ?1", params![before])?)
    }

    // ── What the runner does ─────────────────────────────────────────────

    /// Claim the next due job of one of `kinds` for `lease`.
    fn claim(&self, kinds: &[String], lease: Duration) -> anyhow::Result<Option<Job>> {
        if kinds.is_empty() {
            return Ok(None);
        }
        let now = now_ms();
        let job = {
            let mut db = self.db();
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let marks = vec!["?"; kinds.len()].join(",");
            let id: Option<i64> = {
                let mut q = tx.prepare_cached(&format!(
                    "SELECT id FROM job WHERE status = 'queued' AND run_after_ms <= ? AND kind IN ({marks})
                     ORDER BY priority DESC, run_after_ms, id LIMIT 1"
                ))?;
                let mut args: Vec<&dyn rusqlite::ToSql> = vec![&now];
                args.extend(kinds.iter().map(|k| k as &dyn rusqlite::ToSql));
                q.query_row(args.as_slice(), |r| r.get(0)).optional()?
            };
            let Some(id) = id else { return Ok(None) };
            tx.execute(
                "UPDATE job SET status = 'running', attempts = attempts + 1, lease_until_ms = ?1, worker = ?2, updated_at_ms = ?3 WHERE id = ?4",
                params![now + ms(lease), self.inner.me, now, id],
            )?;
            let job = tx.query_row(&format!("SELECT {COLUMNS} FROM job WHERE id = ?1"), params![id], row)?;
            tx.commit()?;
            job
        };
        self.emit(&job);
        Ok(Some(job))
    }

    /// Keep holding job `id` for `lease` more (only while this process runs it).
    fn extend(&self, id: i64, lease: Duration) -> anyhow::Result<()> {
        let now = now_ms();
        self.db().execute("UPDATE job SET lease_until_ms = ?1, updated_at_ms = ?2 WHERE id = ?3 AND status = 'running' AND worker = ?4", params![now + ms(lease), now, id, self.inner.me])?;
        Ok(())
    }

    fn complete(&self, id: i64, result: &Value) -> anyhow::Result<()> {
        let now = now_ms();
        self.db().execute(
            "UPDATE job SET status = 'done', result = ?1, last_error = NULL, lease_until_ms = NULL, worker = NULL, finished_at_ms = ?2, updated_at_ms = ?2 WHERE id = ?3",
            params![result.to_string(), now, id],
        )?;
        if let Some(job) = self.get(id)? {
            self.emit(&job);
        }
        Ok(())
    }

    /// A failed attempt: queued again at `retry_at`, or dead without one.
    fn fail(&self, id: i64, error: &str, retry_at: Option<i64>) -> anyhow::Result<()> {
        let now = now_ms();
        let error = clip(error);
        match retry_at {
            Some(at) => self.db().execute(
                "UPDATE job SET status = 'queued', run_after_ms = ?1, last_error = ?2, lease_until_ms = NULL, worker = NULL, updated_at_ms = ?3 WHERE id = ?4",
                params![at, error, now, id],
            )?,
            None => self.db().execute(
                "UPDATE job SET status = 'dead', last_error = ?1, lease_until_ms = NULL, worker = NULL, finished_at_ms = ?2, updated_at_ms = ?2 WHERE id = ?3",
                params![error, now, id],
            )?,
        };
        if let Some(job) = self.get(id)? {
            self.emit(&job);
        }
        Ok(())
    }

    /// Running jobs whose lease ran out (a hung handler) go back to the queue,
    /// or die when they have used every attempt. Returns how many.
    fn reclaim_expired(&self) -> anyhow::Result<usize> {
        let now = now_ms();
        let db = self.db();
        let dead = db.execute(
            "UPDATE job SET status = 'dead', lease_until_ms = NULL, worker = NULL, finished_at_ms = ?1, updated_at_ms = ?1,
                    last_error = 'lease expired on its last attempt'
             WHERE status = 'running' AND lease_until_ms < ?1 AND attempts >= max_attempts",
            params![now],
        )?;
        let requeued = db.execute(
            "UPDATE job SET status = 'queued', lease_until_ms = NULL, worker = NULL, updated_at_ms = ?1, last_error = 'lease expired'
             WHERE status = 'running' AND lease_until_ms < ?1",
            params![now],
        )?;
        Ok(dead + requeued)
    }

    /// When the next queued job of `kinds` becomes due, if any.
    fn next_due(&self, kinds: &[String]) -> anyhow::Result<Option<i64>> {
        if kinds.is_empty() {
            return Ok(None);
        }
        let db = self.db();
        let marks = vec!["?"; kinds.len()].join(",");
        let mut q = db.prepare_cached(&format!("SELECT MIN(run_after_ms) FROM job WHERE status = 'queued' AND kind IN ({marks})"))?;
        let args: Vec<&dyn rusqlite::ToSql> = kinds.iter().map(|k| k as &dyn rusqlite::ToSql).collect();
        Ok(q.query_row(args.as_slice(), |r| r.get(0))?)
    }
}

/// Why an attempt failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobError {
    /// Worth another try (network, rate limit, a provider down).
    Retry(String),
    /// Never going to work (bad payload, the thing it was about is gone).
    Fatal(String),
}

impl JobError {
    pub fn retry(e: impl std::fmt::Display) -> Self {
        Self::Retry(e.to_string())
    }
    pub fn fatal(e: impl std::fmt::Display) -> Self {
        Self::Fatal(e.to_string())
    }
}

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JobError::Retry(e) => write!(f, "{e}"),
            JobError::Fatal(e) => write!(f, "fatal: {e}"),
        }
    }
}

impl std::error::Error for JobError {}

/// Any other error is taken as worth another try.
impl From<anyhow::Error> for JobError {
    fn from(e: anyhow::Error) -> Self {
        Self::Retry(format!("{e:#}"))
    }
}

/// What a handler gets: its job, the queue (to enqueue follow-ups) and a
/// token that fires when the runner shuts down.
pub struct JobContext {
    pub job: Job,
    pub queue: JobQueue,
    pub shutdown: CancellationToken,
}

type Handler = Arc<dyn Fn(JobContext) -> BoxFuture<'static, Result<Value, JobError>> + Send + Sync>;

struct Registered {
    handler: Handler,
    timeout: Duration,
}

/// Claims and runs jobs of the kinds it has handlers for.
pub struct Runner {
    queue: JobQueue,
    handlers: HashMap<String, Registered>,
    concurrency: usize,
    lease: Duration,
    backoff_base: Duration,
    backoff_cap: Duration,
    /// Longest wait between looks at the queue (leases are reclaimed then too).
    poll: Duration,
}

impl Runner {
    pub fn new(queue: JobQueue) -> Self {
        Self { queue, handlers: HashMap::new(), concurrency: 2, lease: Duration::from_secs(60), backoff_base: Duration::from_secs(5), backoff_cap: Duration::from_secs(15 * 60), poll: Duration::from_secs(5) }
    }

    /// Jobs run at once (at least 1).
    pub fn concurrency(mut self, n: usize) -> Self {
        self.concurrency = n.max(1);
        self
    }

    /// How long a claim holds before it must be extended (the runner extends
    /// it every third of that while the handler runs).
    pub fn lease(mut self, lease: Duration) -> Self {
        self.lease = lease.max(Duration::from_millis(30));
        self
    }

    /// Retry `n` waits `base · 2^(n-1)`, at most `cap`, ±20 %.
    pub fn backoff(mut self, base: Duration, cap: Duration) -> Self {
        self.backoff_base = base;
        self.backoff_cap = cap.max(base);
        self
    }

    pub fn poll(mut self, poll: Duration) -> Self {
        self.poll = poll.max(Duration::from_millis(10));
        self
    }

    /// Run jobs of `kind` with `f`; an attempt that takes longer than
    /// `timeout` fails (and is retried).
    pub fn handle<F, Fut>(mut self, kind: &str, timeout: Duration, f: F) -> Self
    where
        F: Fn(JobContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, JobError>> + Send + 'static,
    {
        let handler: Handler = Arc::new(move |ctx| f(ctx).boxed());
        self.handlers.insert(kind.to_string(), Registered { handler, timeout });
        self
    }

    /// The wait before attempt `attempts + 1`.
    fn backoff_for(&self, attempts: u32) -> Duration {
        let exp = self.backoff_base.saturating_mul(1u32.checked_shl(attempts.saturating_sub(1).min(20)).unwrap_or(u32::MAX));
        let capped = exp.min(self.backoff_cap);
        // ±20 % so jobs that failed together do not retry together.
        let jitter = (uuid::Uuid::new_v4().as_u128() % 401) as f64 / 1000.0 + 0.8;
        capped.mul_f64(jitter)
    }

    /// Start claiming. The handle stops it.
    pub fn spawn(self) -> RunnerHandle {
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(self.run(shutdown.clone()));
        RunnerHandle { shutdown, task: Some(task) }
    }

    async fn run(self, shutdown: CancellationToken) {
        let this = Arc::new(self);
        let kinds: Vec<String> = this.handlers.keys().cloned().collect();
        let slots = Arc::new(Semaphore::new(this.concurrency));
        let mut running = JoinSet::new();
        info!(target: "jobs", kinds = ?kinds, concurrency = this.concurrency, "🧵 background jobs running");
        let mut last_reclaim = tokio::time::Instant::now();
        loop {
            while running.try_join_next().is_some() {}
            if last_reclaim.elapsed() >= this.poll {
                last_reclaim = tokio::time::Instant::now();
                match blocking(&this.queue, |q| q.reclaim_expired()).await {
                    Ok(n) if n > 0 => warn!(target: "jobs", n, "jobs whose lease ran out were taken back"),
                    Ok(_) => {}
                    Err(e) => warn!(target: "jobs", "could not reclaim expired jobs: {e:#}"),
                }
            }
            let permit = tokio::select! {
                p = slots.clone().acquire_owned() => match p { Ok(p) => p, Err(_) => break },
                _ = shutdown.cancelled() => break,
            };
            let lease = this.lease;
            let claimed = {
                let kinds = kinds.clone();
                blocking(&this.queue, move |q| q.claim(&kinds, lease)).await
            };
            match claimed {
                Ok(Some(job)) => {
                    let this = this.clone();
                    let shutdown = shutdown.clone();
                    running.spawn(async move {
                        this.attempt(job, shutdown).await;
                        drop(permit);
                    });
                }
                Ok(None) => {
                    drop(permit);
                    // Sleep until poked, until the next job is due, or a poll at most.
                    let wait = {
                        let kinds = kinds.clone();
                        match blocking(&this.queue, move |q| q.next_due(&kinds)).await {
                            Ok(Some(at)) => Duration::from_millis((at - now_ms()).clamp(0, ms(this.poll)) as u64),
                            _ => this.poll,
                        }
                    };
                    tokio::select! {
                        _ = this.queue.inner.wake.notified() => {}
                        _ = tokio::time::sleep(wait.max(Duration::from_millis(5))) => {}
                        _ = shutdown.cancelled() => break,
                    }
                }
                Err(e) => {
                    drop(permit);
                    warn!(target: "jobs", "could not claim a job: {e:#}");
                    tokio::select! {
                        _ = tokio::time::sleep(this.poll) => {}
                        _ = shutdown.cancelled() => break,
                    }
                }
            }
        }
        // Let the handlers in flight finish; their leases cover them if we are killed.
        while running.join_next().await.is_some() {}
        info!(target: "jobs", "🧵 background jobs stopped");
    }

    /// Run one claimed job and record how it went.
    async fn attempt(&self, job: Job, shutdown: CancellationToken) {
        let Some(reg) = self.handlers.get(&job.kind) else { return };
        let (id, kind, attempts, max) = (job.id, job.kind.clone(), job.attempts, job.max_attempts);
        let started = std::time::Instant::now();
        debug!(target: "jobs", id, kind = %kind, key = %job.key, attempt = attempts, "▶ job started");
        let heartbeat = {
            let (queue, lease) = (self.queue.clone(), self.lease);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(lease / 3).await;
                    if let Err(e) = blocking(&queue, move |q| q.extend(id, lease)).await {
                        warn!(target: "jobs", id, "could not extend a lease: {e:#}");
                    }
                }
            })
        };
        let ctx = JobContext { job, queue: self.queue.clone(), shutdown };
        // Its own task: a panicking handler fails its attempt, not the runner.
        let work = tokio::spawn((reg.handler)(ctx));
        let outcome = match tokio::time::timeout(reg.timeout, work).await {
            Ok(Ok(result)) => result,
            Ok(Err(e)) if e.is_panic() => Err(JobError::Retry(format!("the handler panicked: {}", panic_message(e)))),
            Ok(Err(e)) => Err(JobError::Retry(format!("the handler was stopped: {e}"))),
            Err(_) => Err(JobError::Retry(format!("timed out after {} s", reg.timeout.as_secs_f32()))),
        };
        heartbeat.abort();
        let took = started.elapsed().as_millis() as u64;
        let recorded = match &outcome {
            Ok(result) => {
                info!(target: "jobs", id, kind = %kind, took_ms = took, "✅ job done");
                let result = result.clone();
                blocking(&self.queue, move |q| q.complete(id, &result)).await
            }
            Err(JobError::Retry(e)) if attempts < max => {
                let wait = self.backoff_for(attempts);
                warn!(target: "jobs", id, kind = %kind, attempt = attempts, of = max, retry_in_ms = wait.as_millis() as u64, "job failed, will retry: {e}");
                let (e, at) = (e.clone(), now_ms() + ms(wait));
                blocking(&self.queue, move |q| q.fail(id, &e, Some(at))).await
            }
            Err(e) => {
                warn!(target: "jobs", id, kind = %kind, attempt = attempts, "💀 job failed for good: {e}");
                let e = e.to_string();
                blocking(&self.queue, move |q| q.fail(id, &e, None)).await
            }
        };
        if let Err(e) = recorded {
            warn!(target: "jobs", id, "could not record a job's outcome (its lease will run out and it runs again): {e:#}");
        }
    }
}

fn panic_message(e: tokio::task::JoinError) -> String {
    let p = e.into_panic();
    p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "a non-string panic".into())
}

/// Run a queue operation off the async threads (SQLite may wait on a lock).
async fn blocking<T: Send + 'static>(queue: &JobQueue, f: impl FnOnce(&JobQueue) -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
    let queue = queue.clone();
    tokio::task::spawn_blocking(move || f(&queue)).await.context("a queue task died")?
}

/// A running [`Runner`].
pub struct RunnerHandle {
    shutdown: CancellationToken,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl RunnerHandle {
    /// Stop claiming, give the handlers in flight up to `grace` to finish,
    /// then stop. Unfinished jobs keep their lease and run again later.
    pub async fn shutdown(mut self, grace: Duration) {
        self.shutdown.cancel();
        let Some(mut task) = self.task.take() else { return };
        if tokio::time::timeout(grace, &mut task).await.is_err() {
            warn!(target: "jobs", "background jobs still running at shutdown: they run again at the next start");
            task.abort();
        }
    }

    /// Whether it stopped (e.g. after a panic in the runner itself).
    pub fn is_finished(&self) -> bool {
        self.task.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for RunnerHandle {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_up_to_the_cap() {
        let r = Runner::new(JobQueue::open_in_memory().unwrap()).backoff(Duration::from_secs(10), Duration::from_secs(60));
        let within = |d: Duration, want: f64| (d.as_secs_f64() - want).abs() <= want * 0.2 + 1e-9;
        assert!(within(r.backoff_for(1), 10.0));
        assert!(within(r.backoff_for(2), 20.0));
        assert!(within(r.backoff_for(3), 40.0));
        assert!(within(r.backoff_for(9), 60.0), "capped");
        assert!(within(r.backoff_for(200), 60.0), "no overflow");
    }

    #[test]
    fn status_round_trips() {
        for s in [Status::Queued, Status::Running, Status::Done, Status::Dead, Status::Cancelled] {
            assert_eq!(Status::parse(s.as_str()), Some(s));
        }
        assert!(Status::Done.is_terminal() && !Status::Queued.is_terminal());
    }
}
