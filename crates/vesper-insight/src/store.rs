//! Where insight lives: `insight.sqlite` beside the call history. One row of
//! facts per analysed call (the columns the trends need, plus the whole
//! metrics and analysis as JSON), each user line's mood, the topics and
//! issues, every reflection, and the **decision graph**: what VESPER decided
//! to change, why, from which call, how it related to earlier decisions, and
//! how it fared in later calls.
//!
//! Every write is an upsert keyed by the call (or the decision), so running
//! a job twice leaves the same rows.

use std::path::Path;
use std::sync::Mutex;

use anyhow::Context;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::affect::{AffectSummary, TurnAffect};
use crate::analysis::CallAnalysis;
use crate::metrics::{CallMetrics, Quality};

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA busy_timeout = 5000;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS call_fact (
    call_id          TEXT PRIMARY KEY,
    started_at_ms    INTEGER NOT NULL,
    ended_at_ms      INTEGER NOT NULL,
    duration_ms      INTEGER NOT NULL,
    channel          TEXT NOT NULL,
    direction        TEXT NOT NULL DEFAULT '',
    flow             TEXT,
    user_turns       INTEGER NOT NULL,
    agent_turns      INTEGER NOT NULL,
    interruptions    INTEGER NOT NULL,
    asides           INTEGER NOT NULL,
    fillers          INTEGER NOT NULL,
    errors           INTEGER NOT NULL,
    failovers        INTEGER NOT NULL,
    response_p50_ms  REAL,
    response_p95_ms  REAL,
    talk_ratio       REAL,
    goal_reached     INTEGER,
    cost_usd         REAL NOT NULL,
    tokens_in        INTEGER NOT NULL,
    tokens_out       INTEGER NOT NULL,
    quality          REAL NOT NULL,
    judged_quality   REAL,
    sentiment_avg    REAL,
    sentiment_start  REAL,
    sentiment_end    REAL,
    sentiment_min    REAL,
    dominant_emotion TEXT,
    outcome          TEXT,
    resolved         INTEGER,
    csat             REAL,
    summary          TEXT,
    metrics          TEXT NOT NULL,
    quality_parts    TEXT NOT NULL,
    mood             TEXT NOT NULL,
    analysis         TEXT NOT NULL,
    analyzed_at_ms   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS call_fact_started ON call_fact (started_at_ms);

CREATE TABLE IF NOT EXISTS turn_affect (
    call_id   TEXT NOT NULL REFERENCES call_fact ON DELETE CASCADE,
    idx       INTEGER NOT NULL,
    text      TEXT NOT NULL,
    at_ms     INTEGER,
    sentiment REAL NOT NULL,
    emotion   TEXT NOT NULL,
    intensity REAL NOT NULL,
    source    TEXT NOT NULL,
    PRIMARY KEY (call_id, idx)
);
CREATE TABLE IF NOT EXISTS call_topic (
    call_id TEXT NOT NULL REFERENCES call_fact ON DELETE CASCADE,
    topic   TEXT NOT NULL,
    PRIMARY KEY (call_id, topic)
);
CREATE TABLE IF NOT EXISTS call_issue (
    call_id TEXT NOT NULL REFERENCES call_fact ON DELETE CASCADE,
    idx     INTEGER NOT NULL,
    kind    TEXT NOT NULL,
    turn    INTEGER,
    detail  TEXT NOT NULL,
    source  TEXT NOT NULL,
    PRIMARY KEY (call_id, idx)
);

CREATE TABLE IF NOT EXISTS reflection (
    call_id       TEXT PRIMARY KEY,
    created_at_ms INTEGER NOT NULL,
    model         TEXT NOT NULL,
    triage        TEXT NOT NULL,
    body          TEXT,
    skipped       TEXT
);

CREATE TABLE IF NOT EXISTS decision (
    id            TEXT PRIMARY KEY,
    title         TEXT NOT NULL,
    kind          TEXT NOT NULL,
    change        TEXT NOT NULL,
    rationale     TEXT NOT NULL,
    category      TEXT NOT NULL,
    priority      INTEGER NOT NULL,
    status        TEXT NOT NULL,
    source        TEXT NOT NULL,
    call_id       TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    status_note   TEXT,
    score         REAL NOT NULL DEFAULT 0,
    evaluations   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS decision_status ON decision (status, priority);
CREATE TABLE IF NOT EXISTS decision_edge (
    from_id       TEXT NOT NULL REFERENCES decision ON DELETE CASCADE,
    to_id         TEXT NOT NULL REFERENCES decision ON DELETE CASCADE,
    relation      TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (from_id, to_id, relation)
);
CREATE TABLE IF NOT EXISTS decision_eval (
    decision_id   TEXT NOT NULL REFERENCES decision ON DELETE CASCADE,
    call_id       TEXT NOT NULL,
    verdict       TEXT NOT NULL,
    evidence      TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (decision_id, call_id)
);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
"#;

/// A decision's possible states.
pub const STATUSES: &[&str] = &["proposed", "active", "superseded", "reverted", "rejected"];
/// How one decision relates to an earlier one.
pub const RELATIONS: &[&str] = &["refines", "supersedes", "reverts", "extends"];
/// How a decision fared in a call.
pub const VERDICTS: &[&str] = &["helped", "hurt", "neutral", "unclear"];
/// What a note is about.
pub const CATEGORIES: &[&str] = &["tone", "brevity", "accuracy", "turn_taking", "latency", "knowledge", "flow", "empathy", "clarity", "other"];

/// One decision: a note for future calls, a proposed setting change, or an
/// observation; why it was made and where it stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub id: String,
    pub title: String,
    /// `note`, `setting` or `observation`.
    pub kind: String,
    /// `{"note": "…"}`, or `{"path": "blueprint.filler_after_ms", "from": 1200, "to": 900}`.
    pub change: serde_json::Value,
    pub rationale: String,
    pub category: String,
    /// 1 (most important) .. 3.
    pub priority: u8,
    pub status: String,
    /// `reflection`, `consolidation`, `user` or `agent`.
    pub source: String,
    /// The call that prompted it.
    pub call_id: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// Why its status last changed.
    pub status_note: Option<String>,
    /// Helped (+1) minus hurt (−1) over the calls that judged it.
    pub score: f64,
    pub evaluations: u32,
}

impl Decision {
    /// The note's text (empty for other kinds).
    pub fn note(&self) -> &str {
        self.change.get("note").and_then(|n| n.as_str()).unwrap_or_default()
    }
}

/// A decision to record (the store gives it its id and times).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NewDecision {
    pub title: String,
    pub kind: String,
    pub change: serde_json::Value,
    pub rationale: String,
    pub category: String,
    pub priority: u8,
    pub status: String,
    pub source: String,
    pub call_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub relation: String,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evaluation {
    pub decision_id: String,
    pub call_id: String,
    pub verdict: String,
    pub evidence: String,
    pub created_at_ms: i64,
}

/// A call as the decision graph shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallNode {
    pub call_id: String,
    pub started_at_ms: i64,
    pub summary: Option<String>,
    pub quality: f64,
    pub sentiment: Option<f64>,
}

/// The decision graph ("mind map"): decisions, how they relate, the calls
/// behind them, and how later calls judged them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    pub decisions: Vec<Decision>,
    pub edges: Vec<Edge>,
    pub calls: Vec<CallNode>,
    pub evaluations: Vec<Evaluation>,
}

/// One analysed call's row (what lists and trends use).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallFact {
    pub call_id: String,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub duration_ms: i64,
    pub channel: String,
    pub direction: String,
    pub flow: Option<String>,
    pub user_turns: u32,
    pub agent_turns: u32,
    pub interruptions: u32,
    pub asides: u32,
    pub fillers: u32,
    pub errors: u32,
    pub failovers: u32,
    pub response_p50_ms: Option<f64>,
    pub response_p95_ms: Option<f64>,
    pub talk_ratio: Option<f64>,
    pub goal_reached: Option<bool>,
    pub cost_usd: f64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub quality: f64,
    pub judged_quality: Option<f64>,
    pub sentiment_avg: Option<f64>,
    pub sentiment_start: Option<f64>,
    pub sentiment_end: Option<f64>,
    pub sentiment_min: Option<f64>,
    pub dominant_emotion: Option<String>,
    pub outcome: Option<String>,
    pub resolved: Option<bool>,
    pub csat: Option<f64>,
    pub summary: Option<String>,
}

/// Everything insight knows about one call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallInsight {
    pub fact: CallFact,
    pub metrics: CallMetrics,
    pub quality: Quality,
    pub mood: AffectSummary,
    pub affect: Vec<TurnAffect>,
    pub analysis: CallAnalysis,
    pub reflection: Option<serde_json::Value>,
    /// Decisions this call prompted.
    pub decisions: Vec<Decision>,
}

pub struct Store {
    db: Mutex<Connection>,
}

/// One user line's mood: (its call's start, its offset ms, sentiment, emotion).
pub type MoodRow = (i64, Option<i64>, f64, String);

/// A reflection row: (created, model, triage, body, skipped).
type ReflectionRow = (i64, String, String, Option<String>, Option<String>);

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

const FACT_COLUMNS: &str = "call_id, started_at_ms, ended_at_ms, duration_ms, channel, direction, flow, user_turns, agent_turns, interruptions, asides, fillers, errors, failovers, response_p50_ms, response_p95_ms, talk_ratio, goal_reached, cost_usd, tokens_in, tokens_out, quality, judged_quality, sentiment_avg, sentiment_start, sentiment_end, sentiment_min, dominant_emotion, outcome, resolved, csat, summary";

fn fact_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<CallFact> {
    let u = |i: usize| -> rusqlite::Result<u32> { Ok(r.get::<_, i64>(i)?.max(0) as u32) };
    Ok(CallFact {
        call_id: r.get(0)?,
        started_at_ms: r.get(1)?,
        ended_at_ms: r.get(2)?,
        duration_ms: r.get(3)?,
        channel: r.get(4)?,
        direction: r.get(5)?,
        flow: r.get(6)?,
        user_turns: u(7)?,
        agent_turns: u(8)?,
        interruptions: u(9)?,
        asides: u(10)?,
        fillers: u(11)?,
        errors: u(12)?,
        failovers: u(13)?,
        response_p50_ms: r.get(14)?,
        response_p95_ms: r.get(15)?,
        talk_ratio: r.get(16)?,
        goal_reached: r.get::<_, Option<i64>>(17)?.map(|v| v != 0),
        cost_usd: r.get(18)?,
        tokens_in: r.get::<_, i64>(19)?.max(0) as u64,
        tokens_out: r.get::<_, i64>(20)?.max(0) as u64,
        quality: r.get(21)?,
        judged_quality: r.get(22)?,
        sentiment_avg: r.get(23)?,
        sentiment_start: r.get(24)?,
        sentiment_end: r.get(25)?,
        sentiment_min: r.get(26)?,
        dominant_emotion: r.get(27)?,
        outcome: r.get(28)?,
        resolved: r.get::<_, Option<i64>>(29)?.map(|v| v != 0),
        csat: r.get(30)?,
        summary: r.get(31)?,
    })
}

const DECISION_COLUMNS: &str = "id, title, kind, change, rationale, category, priority, status, source, call_id, created_at_ms, updated_at_ms, status_note, score, evaluations";

fn decision_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Decision> {
    Ok(Decision {
        id: r.get(0)?,
        title: r.get(1)?,
        kind: r.get(2)?,
        change: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
        rationale: r.get(4)?,
        category: r.get(5)?,
        priority: r.get::<_, i64>(6)?.clamp(1, 3) as u8,
        status: r.get(7)?,
        source: r.get(8)?,
        call_id: r.get(9)?,
        created_at_ms: r.get(10)?,
        updated_at_ms: r.get(11)?,
        status_note: r.get(12)?,
        score: r.get(13)?,
        evaluations: r.get::<_, i64>(14)?.max(0) as u32,
    })
}

fn json<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let db = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        Self::with(db)
    }

    pub fn open_in_memory() -> anyhow::Result<Self> {
        Self::with(Connection::open_in_memory()?)
    }

    fn with(db: Connection) -> anyhow::Result<Self> {
        db.execute_batch(SCHEMA)?;
        Ok(Self { db: Mutex::new(db) })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|p| p.into_inner())
    }

    // ── Calls ────────────────────────────────────────────────────────────

    /// Save (or replace) one call's analysis, all in one transaction.
    pub fn save_call(&self, m: &CallMetrics, quality: &Quality, mood: &AffectSummary, affect: &[TurnAffect], analysis: &CallAnalysis) -> anyhow::Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute(
            &format!(
                "INSERT OR REPLACE INTO call_fact ({FACT_COLUMNS}, metrics, quality_parts, mood, analysis, analyzed_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35, ?36, ?37)"
            ),
            params![
                m.call_id,
                m.started_at_ms,
                m.ended_at_ms,
                m.duration_ms,
                m.channel,
                m.direction,
                m.flow,
                m.user_turns,
                m.agent_turns,
                m.interruptions,
                m.asides,
                m.fillers,
                m.errors,
                m.failovers,
                m.response_ms_p50,
                m.response_ms_p95,
                m.talk_ratio,
                m.goal_reached,
                m.usage.cost_usd,
                m.usage.input_tokens as i64,
                m.usage.output_tokens as i64,
                quality.score,
                analysis.quality,
                mood.average,
                mood.start,
                mood.end,
                mood.min,
                mood.dominant_emotion,
                analysis.outcome,
                analysis.resolved,
                analysis.csat,
                analysis.summary,
                json(m),
                json(quality),
                json(mood),
                json(analysis),
                now_ms(),
            ],
        )?;
        // Children: replaced whole (the REPLACE above already cascaded old ones away).
        for t in ["turn_affect", "call_topic", "call_issue"] {
            tx.execute(&format!("DELETE FROM {t} WHERE call_id = ?1"), params![m.call_id])?;
        }
        for a in affect {
            tx.execute("INSERT INTO turn_affect (call_id, idx, text, at_ms, sentiment, emotion, intensity, source) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)", params![m.call_id, a.index, a.text, a.at_ms.map(|v| v as i64), a.sentiment, a.emotion, a.intensity, a.source])?;
        }
        for t in &analysis.topics {
            tx.execute("INSERT OR IGNORE INTO call_topic (call_id, topic) VALUES (?1, ?2)", params![m.call_id, t])?;
        }
        for (i, issue) in analysis.issues.iter().enumerate() {
            tx.execute("INSERT INTO call_issue (call_id, idx, kind, turn, detail, source) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![m.call_id, i as i64, issue.kind, issue.turn, issue.detail, issue.source])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn fact(&self, call_id: &str) -> anyhow::Result<Option<CallFact>> {
        Ok(self.db().query_row(&format!("SELECT {FACT_COLUMNS} FROM call_fact WHERE call_id = ?1"), params![call_id], fact_row).optional()?)
    }

    /// Facts of calls that started in `[from_ms, to_ms)`, oldest first.
    pub fn facts(&self, from_ms: i64, to_ms: i64) -> anyhow::Result<Vec<CallFact>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {FACT_COLUMNS} FROM call_fact WHERE started_at_ms >= ?1 AND started_at_ms < ?2 ORDER BY started_at_ms"))?;
        let rows = q.query_map(params![from_ms, to_ms], fact_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The most recent facts (newest first).
    pub fn recent_facts(&self, limit: usize) -> anyhow::Result<Vec<CallFact>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {FACT_COLUMNS} FROM call_fact ORDER BY started_at_ms DESC LIMIT ?1"))?;
        let rows = q.query_map(params![limit as i64], fact_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// User lines' moods of calls that started in `[from_ms, to_ms)`:
    /// `(call started, the line's offset ms, sentiment, emotion)`.
    pub fn moods(&self, from_ms: i64, to_ms: i64) -> anyhow::Result<Vec<MoodRow>> {
        let db = self.db();
        let mut q = db.prepare_cached(
            "SELECT f.started_at_ms, a.at_ms, a.sentiment, a.emotion FROM turn_affect a JOIN call_fact f ON f.call_id = a.call_id
             WHERE f.started_at_ms >= ?1 AND f.started_at_ms < ?2 ORDER BY f.started_at_ms, a.idx",
        )?;
        let rows = q.query_map(params![from_ms, to_ms], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `(topic, calls)` for calls in the range, most frequent first.
    pub fn topics(&self, from_ms: i64, to_ms: i64, limit: usize) -> anyhow::Result<Vec<(String, u64)>> {
        let db = self.db();
        let mut q = db.prepare_cached(
            "SELECT t.topic, COUNT(*) n FROM call_topic t JOIN call_fact f ON f.call_id = t.call_id
             WHERE f.started_at_ms >= ?1 AND f.started_at_ms < ?2 GROUP BY t.topic ORDER BY n DESC, t.topic LIMIT ?3",
        )?;
        let rows = q.query_map(params![from_ms, to_ms, limit as i64], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `(kind, count, an example detail)` for issues of calls in the range.
    pub fn issues(&self, from_ms: i64, to_ms: i64, limit: usize) -> anyhow::Result<Vec<(String, u64, String)>> {
        let db = self.db();
        let mut q = db.prepare_cached(
            "SELECT i.kind, COUNT(*) n, MAX(i.detail) FROM call_issue i JOIN call_fact f ON f.call_id = i.call_id
             WHERE f.started_at_ms >= ?1 AND f.started_at_ms < ?2 GROUP BY i.kind ORDER BY n DESC, i.kind LIMIT ?3",
        )?;
        let rows = q.query_map(params![from_ms, to_ms, limit as i64], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Everything about one call.
    pub fn call(&self, call_id: &str) -> anyhow::Result<Option<CallInsight>> {
        let row: Option<(CallFact, String, String, String, String)> = {
            let db = self.db();
            db.query_row(&format!("SELECT {FACT_COLUMNS}, metrics, quality_parts, mood, analysis FROM call_fact WHERE call_id = ?1"), params![call_id], |r| Ok((fact_row(r)?, r.get(32)?, r.get(33)?, r.get(34)?, r.get(35)?)))
                .optional()?
        };
        let Some((fact, metrics, quality, mood, analysis)) = row else { return Ok(None) };
        let affect = {
            let db = self.db();
            let mut q = db.prepare_cached("SELECT idx, text, at_ms, sentiment, emotion, intensity, source FROM turn_affect WHERE call_id = ?1 ORDER BY idx")?;
            let rows = q.query_map(params![call_id], |r| {
                Ok(TurnAffect { index: r.get::<_, i64>(0)? as u32, text: r.get(1)?, at_ms: r.get::<_, Option<i64>>(2)?.map(|v| v as u64), sentiment: r.get(3)?, emotion: r.get(4)?, intensity: r.get(5)?, source: r.get(6)? })
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let reflection = self.reflection(call_id)?;
        let decisions = self.decisions(&DecisionFilter { call_id: Some(call_id.to_string()), ..Default::default() })?;
        Ok(Some(CallInsight {
            fact,
            metrics: serde_json::from_str(&metrics).unwrap_or_default(),
            quality: serde_json::from_str(&quality).unwrap_or_default(),
            mood: serde_json::from_str(&mood).unwrap_or_default(),
            affect,
            analysis: serde_json::from_str(&analysis).unwrap_or_default(),
            reflection,
            decisions,
        }))
    }

    /// Forget a call's insight (its decisions stay: they are history).
    pub fn delete_call(&self, call_id: &str) -> anyhow::Result<()> {
        let db = self.db();
        db.execute("DELETE FROM call_fact WHERE call_id = ?1", params![call_id])?;
        db.execute("DELETE FROM reflection WHERE call_id = ?1", params![call_id])?;
        Ok(())
    }

    // ── Reflections ──────────────────────────────────────────────────────

    pub fn save_reflection(&self, call_id: &str, model: &str, triage: &serde_json::Value, body: Option<&serde_json::Value>, skipped: Option<&str>) -> anyhow::Result<()> {
        self.db().execute(
            "INSERT OR REPLACE INTO reflection (call_id, created_at_ms, model, triage, body, skipped) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![call_id, now_ms(), model, triage.to_string(), body.map(|b| b.to_string()), skipped],
        )?;
        Ok(())
    }

    /// `{"call_id", "created_at_ms", "model", "triage", "body", "skipped"}`.
    pub fn reflection(&self, call_id: &str) -> anyhow::Result<Option<serde_json::Value>> {
        let row: Option<ReflectionRow> =
            self.db().query_row("SELECT created_at_ms, model, triage, body, skipped FROM reflection WHERE call_id = ?1", params![call_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).optional()?;
        Ok(row.map(|(at, model, triage, body, skipped)| {
            let parse = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap_or_default();
            serde_json::json!({ "call_id": call_id, "created_at_ms": at, "model": model, "triage": parse(&triage), "body": body.as_deref().map(parse), "skipped": skipped })
        }))
    }

    /// The newest reflections (newest first).
    pub fn reflections(&self, limit: usize) -> anyhow::Result<Vec<serde_json::Value>> {
        let ids: Vec<String> = {
            let db = self.db();
            let mut q = db.prepare_cached("SELECT call_id FROM reflection ORDER BY created_at_ms DESC LIMIT ?1")?;
            let rows = q.query_map(params![limit as i64], |r| r.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        Ok(ids.iter().filter_map(|id| self.reflection(id).ok().flatten()).collect())
    }

    /// Reflections made since `since_ms` (that were not skipped).
    pub fn reflections_since(&self, since_ms: i64) -> anyhow::Result<u64> {
        Ok(self.db().query_row("SELECT COUNT(*) FROM reflection WHERE created_at_ms > ?1 AND skipped IS NULL", params![since_ms], |r| r.get::<_, i64>(0))? as u64)
    }

    // ── Decisions ────────────────────────────────────────────────────────

    pub fn add_decision(&self, d: &NewDecision) -> anyhow::Result<Decision> {
        anyhow::ensure!(!d.title.trim().is_empty(), "a decision needs a title");
        anyhow::ensure!(STATUSES.contains(&d.status.as_str()), "unknown status {}", d.status);
        let id = format!("d_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = now_ms();
        let category = if CATEGORIES.contains(&d.category.as_str()) { d.category.clone() } else { "other".into() };
        self.db().execute(
            &format!("INSERT INTO decision ({DECISION_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, NULL, 0, 0)"),
            params![id, d.title.trim(), d.kind, d.change.to_string(), d.rationale.trim(), category, d.priority.clamp(1, 3), d.status, d.source, d.call_id, now],
        )?;
        self.decision(&id)?.context("the decision just added is gone")
    }

    pub fn decision(&self, id: &str) -> anyhow::Result<Option<Decision>> {
        Ok(self.db().query_row(&format!("SELECT {DECISION_COLUMNS} FROM decision WHERE id = ?1"), params![id], decision_row).optional()?)
    }

    /// Set decision `id`'s status (with why). Returns whether it exists.
    pub fn set_status(&self, id: &str, status: &str, note: &str) -> anyhow::Result<bool> {
        anyhow::ensure!(STATUSES.contains(&status), "unknown status {status}");
        Ok(self.db().execute("UPDATE decision SET status = ?1, status_note = ?2, updated_at_ms = ?3 WHERE id = ?4", params![status, note, now_ms(), id])? > 0)
    }

    /// Change a note's text (a person editing what VESPER learned).
    pub fn edit_note(&self, id: &str, text: &str, priority: Option<u8>) -> anyhow::Result<bool> {
        let text = text.trim();
        anyhow::ensure!(!text.is_empty(), "a note needs text");
        let change = serde_json::json!({ "note": text }).to_string();
        let db = self.db();
        let n = match priority {
            Some(p) => db.execute("UPDATE decision SET change = ?1, priority = ?2, updated_at_ms = ?3 WHERE id = ?4 AND kind = 'note'", params![change, p.clamp(1, 3), now_ms(), id])?,
            None => db.execute("UPDATE decision SET change = ?1, updated_at_ms = ?2 WHERE id = ?3 AND kind = 'note'", params![change, now_ms(), id])?,
        };
        Ok(n > 0)
    }

    pub fn add_edge(&self, from: &str, to: &str, relation: &str) -> anyhow::Result<()> {
        anyhow::ensure!(RELATIONS.contains(&relation), "unknown relation {relation}");
        anyhow::ensure!(from != to, "a decision cannot relate to itself");
        self.db().execute("INSERT OR IGNORE INTO decision_edge (from_id, to_id, relation, created_at_ms) VALUES (?1, ?2, ?3, ?4)", params![from, to, relation, now_ms()])?;
        Ok(())
    }

    /// Record how decision `id` fared in a call (once per call: a second
    /// verdict replaces the first) and refresh its score.
    pub fn evaluate(&self, decision_id: &str, call_id: &str, verdict: &str, evidence: &str) -> anyhow::Result<()> {
        anyhow::ensure!(VERDICTS.contains(&verdict), "unknown verdict {verdict}");
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("INSERT OR REPLACE INTO decision_eval (decision_id, call_id, verdict, evidence, created_at_ms) VALUES (?1, ?2, ?3, ?4, ?5)", params![decision_id, call_id, verdict, evidence, now_ms()])?;
        tx.execute(
            "UPDATE decision SET
                score = (SELECT COALESCE(SUM(CASE verdict WHEN 'helped' THEN 1.0 WHEN 'hurt' THEN -1.0 ELSE 0 END), 0) FROM decision_eval WHERE decision_id = ?1),
                evaluations = (SELECT COUNT(*) FROM decision_eval WHERE decision_id = ?1),
                updated_at_ms = ?2
             WHERE id = ?1",
            params![decision_id, now_ms()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn decisions(&self, f: &DecisionFilter) -> anyhow::Result<Vec<Decision>> {
        let limit = if f.limit == 0 { 500 } else { f.limit } as i64;
        let db = self.db();
        let mut q = db.prepare_cached(&format!(
            "SELECT {DECISION_COLUMNS} FROM decision WHERE (?1 IS NULL OR status = ?1) AND (?2 IS NULL OR kind = ?2) AND (?3 IS NULL OR call_id = ?3)
             ORDER BY created_at_ms DESC LIMIT ?4"
        ))?;
        let rows = q.query_map(params![f.status, f.kind, f.call_id, limit], decision_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The active notes VESPER follows, most important first.
    pub fn playbook(&self, max: usize) -> anyhow::Result<Vec<Decision>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!(
            "SELECT {DECISION_COLUMNS} FROM decision WHERE status = 'active' AND kind = 'note'
             ORDER BY priority, score DESC, updated_at_ms DESC LIMIT ?1"
        ))?;
        let rows = q.query_map(params![max as i64], decision_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The decision graph: the newest `limit` decisions, the edges among
    /// them, the calls behind them, and their evaluations.
    pub fn graph(&self, limit: usize) -> anyhow::Result<Graph> {
        let decisions = self.decisions(&DecisionFilter { limit, ..Default::default() })?;
        let ids: std::collections::HashSet<&str> = decisions.iter().map(|d| d.id.as_str()).collect();
        let db = self.db();
        let mut q = db.prepare_cached("SELECT from_id, to_id, relation, created_at_ms FROM decision_edge ORDER BY created_at_ms")?;
        let edges: Vec<Edge> = q
            .query_map([], |r| Ok(Edge { from: r.get(0)?, to: r.get(1)?, relation: r.get(2)?, created_at_ms: r.get(3)? }))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|e| ids.contains(e.from.as_str()) && ids.contains(e.to.as_str()))
            .collect();
        let mut q = db.prepare_cached("SELECT decision_id, call_id, verdict, evidence, created_at_ms FROM decision_eval ORDER BY created_at_ms")?;
        let evaluations: Vec<Evaluation> = q
            .query_map([], |r| Ok(Evaluation { decision_id: r.get(0)?, call_id: r.get(1)?, verdict: r.get(2)?, evidence: r.get(3)?, created_at_ms: r.get(4)? }))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|e| ids.contains(e.decision_id.as_str()))
            .collect();
        let mut call_ids: Vec<&str> = decisions.iter().filter_map(|d| d.call_id.as_deref()).chain(evaluations.iter().map(|e| e.call_id.as_str())).collect();
        call_ids.sort_unstable();
        call_ids.dedup();
        let mut calls = Vec::new();
        let mut q = db.prepare_cached("SELECT call_id, started_at_ms, summary, quality, sentiment_avg FROM call_fact WHERE call_id = ?1")?;
        for id in call_ids {
            if let Some(c) = q.query_row(params![id], |r| Ok(CallNode { call_id: r.get(0)?, started_at_ms: r.get(1)?, summary: r.get(2)?, quality: r.get(3)?, sentiment: r.get(4)? })).optional()? {
                calls.push(c);
            }
        }
        Ok(Graph { decisions, edges, calls, evaluations })
    }

    // ── Bookkeeping ──────────────────────────────────────────────────────

    pub fn meta(&self, key: &str) -> anyhow::Result<Option<String>> {
        Ok(self.db().query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| r.get(0)).optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.db().execute("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)", params![key, value])?;
        Ok(())
    }

    /// How many calls have been analysed.
    pub fn analysed_calls(&self) -> anyhow::Result<u64> {
        Ok(self.db().query_row("SELECT COUNT(*) FROM call_fact", [], |r| r.get::<_, i64>(0))? as u64)
    }
}

/// Which decisions [`Store::decisions`] returns (newest first).
#[derive(Debug, Clone, Default)]
pub struct DecisionFilter {
    pub status: Option<String>,
    pub kind: Option<String>,
    pub call_id: Option<String>,
    /// 0: 500.
    pub limit: usize,
}

/// The playbook as the LLM reads it in every call's system prompt.
pub fn render_playbook(notes: &[Decision], max_chars: usize) -> Option<String> {
    let mut out = String::from("Lessons from your earlier calls (follow them unless the caller asks otherwise):");
    let mut any = false;
    for n in notes {
        let line = format!("\n- {}", n.note().trim());
        if n.note().trim().is_empty() || out.len() + line.len() > max_chars {
            continue;
        }
        out.push_str(&line);
        any = true;
    }
    any.then_some(out)
}
