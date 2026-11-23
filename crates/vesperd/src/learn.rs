//! What VESPER learns from its calls, as durable background jobs
//! (`vesper-jobs`): a finished call is analysed (`insight.analyze`), then
//! reflected on (`insight.reflect`); an overgrown playbook is consolidated
//! (`insight.consolidate`); the user's filler voices are made off the call
//! path (`fillers.presets`, `fillers.add`). Every job is keyed, so it runs
//! once per call (or per voice, per phrase); a restart picks up whatever was
//! queued or interrupted.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tracing::warn;
use uuid::Uuid;
use vesper_insight::brain::{Brain, Brains, EngineBrain};
use vesper_insight::reflect;
use vesper_jobs::{JobContext, JobError, JobQueue, Options, Runner, RunnerHandle};
use vesper_link::{AppConfig, HistoryStore};

use crate::backbone::{Backbone, Cmd, Learn, Update};

pub const ANALYZE: &str = "insight.analyze";
pub const REFLECT: &str = "insight.reflect";
pub const CONSOLIDATE: &str = "insight.consolidate";
pub const PRUNE: &str = "jobs.prune";
pub const FILLER_PRESETS: &str = "fillers.presets";
pub const FILLER_ADD: &str = "fillers.add";

/// Event types a call's metrics count (the rest of its events are not read).
const COUNTED_EVENTS: &[&str] = &["error", "fatal", "warn", "provider_failover", "stage_restarted", "turn_judge_failed", "conversation_ended"];

/// Open the queue and the insight store under `data`.
pub fn open(data: &Path) -> anyhow::Result<Learn> {
    let jobs = JobQueue::open(&data.join("jobs.sqlite"))?;
    let insight = Arc::new(vesper_insight::Store::open(&data.join("insight.sqlite"))?);
    Ok(Learn { jobs, insight })
}

/// Enqueue `(kind, key)`, or run it again if it finished before.
pub fn enqueue_fresh(jobs: &JobQueue, kind: &str, key: &str, payload: Value) -> anyhow::Result<i64> {
    let e = jobs.enqueue(kind, key, payload, Options::default())?;
    if !e.created && e.job.status.is_terminal() {
        jobs.retry(e.job.id)?;
    }
    Ok(e.job.id)
}

/// Something learned that the web app should hear about.
pub type Notify = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// Everything a job handler may need.
#[derive(Clone)]
struct Ctx {
    learn: Learn,
    backbone: Backbone,
    traces: Option<Arc<vesper_trace::Store>>,
    vectors: Option<Arc<vesper_store::Store>>,
    notify: Notify,
}

impl Ctx {
    fn config(&self) -> Arc<AppConfig> {
        self.backbone.config.borrow().clone()
    }

    /// The provider transport for insight's own model calls, recorded apart
    /// from the call (`insight-<call>`), so they count in usage but never in
    /// call time.
    fn brains(&self, cfg: &AppConfig, about: &str) -> Brains {
        let tracer = self.traces.as_ref().map_or_else(vesper::trace::Tracer::off, |t| vesper::trace::Tracer::new(t.sink(), &format!("insight-{about}")));
        match vesper_http::Http::new(tracer) {
            Ok(http) => brains(cfg, &http),
            Err(e) => {
                warn!(target: "vesperd", "no HTTP client for insight's models: {e:#}");
                Brains::default()
            }
        }
    }
}

/// Start the runner for every learning job.
pub fn run(learn: &Learn, backbone: Backbone, traces: Option<Arc<vesper_trace::Store>>, vectors: Option<Arc<vesper_store::Store>>, notify: Notify) -> RunnerHandle {
    let ctx = Ctx { learn: learn.clone(), backbone, traces, vectors, notify };
    // Housekeeping once a day (keyed by the date, so a restart does not repeat it).
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    if let Err(e) = learn.jobs.enqueue(PRUNE, &today, json!({}), Options::default().priority(-10)) {
        warn!(target: "vesperd", "housekeeping not queued: {e:#}");
    }
    let c = ctx.clone();
    let runner = Runner::new(learn.jobs.clone()).concurrency(2).lease(Duration::from_secs(90));
    let runner = runner.handle(ANALYZE, Duration::from_secs(300), move |job| analyze(c.clone(), job));
    let c = ctx.clone();
    let runner = runner.handle(REFLECT, Duration::from_secs(300), move |job| reflect_on(c.clone(), job));
    let c = ctx.clone();
    let runner = runner.handle(CONSOLIDATE, Duration::from_secs(300), move |job| consolidate(c.clone(), job));
    let c = ctx.clone();
    let runner = runner.handle(PRUNE, Duration::from_secs(60), move |job| prune(c.clone(), job));
    let c = ctx.clone();
    let runner = runner.handle(FILLER_PRESETS, Duration::from_secs(600), move |job| filler_presets(c.clone(), job));
    let c = ctx;
    let runner = runner.handle(FILLER_ADD, Duration::from_secs(120), move |job| filler_add(c.clone(), job));
    runner.spawn()
}

fn is_local(url: &str) -> bool {
    url.contains("://localhost") || url.contains("://127.0.0.1") || url.contains("://[::1]")
}

/// [`brains`] with provider calls not recorded (quick questions from agents).
pub fn brains_untraced(cfg: &AppConfig) -> Brains {
    vesper_http::Http::untraced().map(|http| brains(cfg, &http)).unwrap_or_default()
}

/// System 1 and System 2 as `cfg` names them: `[insight]`'s own models, else
/// the turn judge's (a chat endpoint) and the LLM's. A model without a key is
/// left out; insight then does what it can without it.
pub fn brains(cfg: &AppConfig, http: &vesper_http::Http) -> Brains {
    let llm = |provider: &str, model: &str, temperature: f32| -> Option<Arc<dyn Brain>> {
        let p = cfg.provider(provider).ok()?;
        if !p.serves("llm") || model.trim().is_empty() || (p.api_key.trim().is_empty() && !is_local(&p.base_url)) {
            return None;
        }
        // No tools: reflection must never call the user's tools.
        let c = openai_compat::LlmConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: model.into(), temperature, extra: p.extra.clone(), tools: Vec::new() };
        let engine = openai_compat::OpenAiLlm::new(&c, http.clone()).ok()?;
        Some(Arc::new(EngineBrain::new(Arc::new(engine), vesper_link::route(provider, model))))
    };
    let i = &cfg.insight;
    let system2 = if i.system2.provider.is_empty() { llm(&cfg.llm.provider, &cfg.llm.model, 0.2) } else { llm(&i.system2.provider, &i.system2.model, 0.2) };
    let system1 = if !i.system1.provider.is_empty() {
        llm(&i.system1.provider, &i.system1.model, 0.0)
    } else if cfg.judge.enabled && cfg.judge.endpoint == "chat" {
        llm(&cfg.judge.provider, &cfg.judge.model, 0.0)
    } else {
        None
    };
    Brains { system1, system2 }
}

/// The values of the settings a reflection may propose changing.
fn tunable(cfg: &AppConfig) -> Vec<(String, f64)> {
    let v = serde_json::to_value(cfg).unwrap_or_default();
    // An f32 setting serialises as its nearest f64 (0.7 → 0.699999988…): read it as written,
    // or a reflection proposing the value it has would not see that it has it.
    let as_written = |x: f64| if f64::from(x as f32) == x { (x as f32).to_string().parse().unwrap_or(x) } else { x };
    reflect::TUNABLE.iter().filter_map(|(path, ..)| v.pointer(&format!("/{}", path.replace('.', "/"))).and_then(|x| x.as_f64()).map(|x| (path.to_string(), as_written(x)))).collect()
}

fn call_id(job: &JobContext) -> Result<Uuid, JobError> {
    job.job.payload["call_id"].as_str().or(Some(job.job.key.as_str())).and_then(|s| s.parse().ok()).ok_or_else(|| JobError::fatal("no call id"))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> Result<T, JobError> {
    tokio::task::spawn_blocking(f).await.map_err(JobError::retry)?.map_err(Into::into)
}

/// The call's record from the history (it is saved before the job is queued).
async fn record(id: Uuid) -> Result<vesper_link::CallRecord, JobError> {
    match blocking(move || Ok(HistoryStore::open_default()?.get(id))).await? {
        Some(r) => Ok(r),
        None => Err(JobError::fatal(format!("call {id} has no saved record (deleted?)"))),
    }
}

async fn analyze(ctx: Ctx, job: JobContext) -> Result<Value, JobError> {
    let id = call_id(&job)?;
    let cfg = ctx.config();
    let record = record(id).await?;
    let (events, usage) = match ctx.traces.clone() {
        Some(t) => {
            let key = id.to_string();
            blocking(move || {
                let events = t.events_typed(&key, COUNTED_EVENTS)?;
                let usage = t.usage(Some(&key), None)?.values().fold(vesper_insight::Usage::default(), |mut u, x| {
                    u.requests += x.requests;
                    u.input_tokens += x.input_tokens;
                    u.output_tokens += x.output_tokens;
                    u.cost_usd += x.cost_usd;
                    u.audio_ms += x.audio_ms;
                    u
                });
                Ok((events, usage))
            })
            .await?
        }
        None => (Vec::new(), vesper_insight::Usage::default()),
    };
    let channel = if record.channel.is_empty() { "unknown".to_string() } else { record.channel.clone() };
    let inputs = vesper_insight::CallInputs { direction: record.direction.clone(), peer: record.peer.clone(), record, events, usage, channel };
    let brains = ctx.brains(&cfg, &id.to_string());
    let analysed = vesper_insight::analyze(&inputs, &brains).await;
    let store = ctx.learn.insight.clone();
    let saved = analysed.clone();
    blocking(move || saved.save(&store)).await?;
    if cfg.insight.reflect != "off" {
        if let Err(e) = job.queue.enqueue(REFLECT, &id.to_string(), json!({ "call_id": id }), Options::default().max_attempts(3)) {
            warn!(target: "vesperd", %id, "the reflection was not queued: {e:#}");
        }
    }
    let headline = analysed.headline();
    (ctx.notify)("insight", json!({ "event": "analyzed", "call": headline }));
    Ok(headline)
}

async fn reflect_on(ctx: Ctx, job: JobContext) -> Result<Value, JobError> {
    let id = call_id(&job)?;
    let cfg = ctx.config();
    let record = record(id).await?;
    let store = ctx.learn.insight.clone();
    let key = id.to_string();
    let input = blocking(move || {
        let insight = store.call(&key)?;
        let transcript = reflect::transcript_for(&record, insight.as_ref());
        reflect::prepare(&store, &key, transcript)
    })
    .await?
    .ok_or_else(|| JobError::fatal(format!("call {id} has not been analysed")))?;
    let opts = reflect::Options {
        mode: if cfg.insight.reflect == "review" { reflect::Mode::Review } else { reflect::Mode::Auto },
        always: cfg.insight.reflect_always,
        max_new: 3,
        system_prompt: cfg.context.system_instruction.clone(),
        settings: tunable(&cfg),
    };
    let brains = ctx.brains(&cfg, &id.to_string());
    let plan = reflect::think(&input, &brains, &opts).await;
    let store = ctx.learn.insight.clone();
    let max = cfg.insight.max_notes as usize;
    let applied = plan.clone();
    let outcome = blocking(move || reflect::apply(&store, &applied, &opts, max)).await?;
    if outcome.consolidate {
        let hour = chrono::Utc::now().format("%Y-%m-%dT%H").to_string();
        if let Err(e) = job.queue.enqueue(CONSOLIDATE, &hour, json!({}), Options::default()) {
            warn!(target: "vesperd", "the playbook's consolidation was not queued: {e:#}");
        }
    }
    let result = serde_json::to_value(&outcome).unwrap_or_default();
    (ctx.notify)("insight", json!({ "event": "reflected", "outcome": result }));
    Ok(result)
}

async fn consolidate(ctx: Ctx, _job: JobContext) -> Result<Value, JobError> {
    let cfg = ctx.config();
    let brains = ctx.brains(&cfg, "playbook");
    let done = reflect::consolidate(&ctx.learn.insight, &brains, cfg.insight.max_notes as usize).await?;
    let result = serde_json::to_value(&done).unwrap_or_default();
    (ctx.notify)("insight", json!({ "event": "consolidated", "outcome": result }));
    Ok(result)
}

async fn prune(ctx: Ctx, _job: JobContext) -> Result<Value, JobError> {
    let jobs = ctx.learn.jobs.clone();
    let removed = blocking(move || jobs.prune(Duration::from_secs(30 * 86_400))).await?;
    Ok(json!({ "removed": removed }))
}

fn user_store(ctx: &Ctx) -> Result<Arc<dyn vesper::traits::VectorStore>, JobError> {
    ctx.vectors.as_ref().map(|v| v.scoped(crate::factory::USER)).ok_or_else(|| JobError::fatal("no vector store: fillers are off"))
}

async fn filler_presets(ctx: Ctx, job: JobContext) -> Result<Value, JobError> {
    let cfg = ctx.config();
    let store = user_store(&ctx)?;
    if job.job.payload["only_if_missing"].as_bool().unwrap_or(false) && crate::fillers::has_presets(&store).await {
        return Ok(json!({ "made": 0, "skipped": "the bank has its presets" }));
    }
    let made = crate::fillers::make_presets(&cfg, store).await;
    ctx.backbone.send(Cmd::RefreshFillers);
    Ok(json!({ "made": made? }))
}

async fn filler_add(ctx: Ctx, job: JobContext) -> Result<Value, JobError> {
    let cfg = ctx.config();
    let text = job.job.payload["text"].as_str().unwrap_or_default().to_string();
    if text.trim().is_empty() {
        return Err(JobError::fatal("no text"));
    }
    let store = user_store(&ctx)?;
    let done = crate::fillers::add_spoken(&cfg, store, &text).await;
    ctx.backbone.send(Cmd::RefreshFillers);
    if let Err(e) = &done {
        if job.job.attempts >= job.job.max_attempts {
            let _ = ctx.backbone.updates.send(Update::Failed(format!("Filler “{text}” not added: {e:#}")));
        }
    }
    done?;
    Ok(json!({ "added": text }))
}

#[cfg(test)]
#[path = "learn_tests.rs"]
mod tests;
