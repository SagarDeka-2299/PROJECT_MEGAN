//! The reflection agent: after every analysed call, VESPER looks back on it
//! and decides what to do differently — keeping a decision history so it
//! knows what it already changed, why, and whether that helped.
//!
//! 1. **Triage (System 1)**: is this call worth a deep look, how bad, about
//!    what? Without a model, the numbers decide.
//! 2. **Reflection (System 2)**: with the call, its analysis, the current
//!    prompt and the decision history in view, it judges how earlier
//!    decisions fared in this call, and adds at most a few new ones: notes
//!    for future calls (that build on, refine or supersede earlier notes),
//!    reverts, or setting proposals (never applied without a person).
//! 3. **Apply**: decisions, their relations and the verdicts go into the
//!    store's graph; a note that keeps hurting is reverted by itself.
//! 4. **Consolidate** (when the playbook outgrows its budget): System 2
//!    merges overlapping notes into fewer, clearer ones; the old ones stay in
//!    the graph as superseded, so nothing learned is lost.
//!
//! Each step is split into *prepare* (store reads), *think* (model calls)
//! and *apply* (store writes), so a caller can keep blocking I/O off its
//! async threads.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::analysis::{metrics_text, transcript_text};
use crate::brain::{ask_json, Brains};
use crate::store::{CallInsight, Decision, DecisionFilter, NewDecision, Store, CATEGORIES, RELATIONS, VERDICTS};

/// Whether new notes are followed at once or wait for a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// New notes are active from the next call.
    #[default]
    Auto,
    /// New notes are proposals until someone accepts them.
    Review,
}

/// Settings a reflection may propose changing, with their allowed range.
pub const TUNABLE: &[(&str, f64, f64, &str)] = &[
    ("blueprint.silence_timeout_ms", 400.0, 3_000.0, "silence that ends a turn (ms)"),
    ("blueprint.filler_after_ms", 300.0, 4_000.0, "quiet before a backchannel (ms)"),
    ("blueprint.nudge_after_ms", 1_500.0, 15_000.0, "quiet before a nudge (ms)"),
    ("blueprint.pause_flush_ms", 100.0, 1_000.0, "a pause that sends speech to STT (ms)"),
    ("blueprint.resume_rewind_ms", 0.0, 3_000.0, "how far a resumed reply rewinds (ms)"),
    ("llm.temperature", 0.0, 1.5, "how freely the LLM words its replies"),
    ("tts.speed", 0.7, 1.4, "how fast the voice speaks"),
];

#[derive(Debug, Clone)]
pub struct Options {
    pub mode: Mode,
    /// Reflect on every call, even when triage says it is not worth it.
    pub always: bool,
    /// New decisions one reflection may add.
    pub max_new: usize,
    /// The system prompt in use (what the notes add to).
    pub system_prompt: String,
    /// Current values of [`TUNABLE`] settings: `(path, value)`.
    pub settings: Vec<(String, f64)>,
}

impl Default for Options {
    fn default() -> Self {
        Self { mode: Mode::Auto, always: false, max_new: 3, system_prompt: String::new(), settings: Vec::new() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Triage {
    pub reflect: bool,
    /// 0 (fine) .. 3 (bad).
    pub severity: u8,
    pub categories: Vec<String>,
    pub reason: String,
    /// `system1` or `metrics`.
    pub source: String,
}

/// What reflection wants done (before it is applied).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub call_id: String,
    pub triage: Triage,
    pub model: String,
    /// `None` when the call was not reflected on (`skipped` says why).
    pub body: Option<serde_json::Value>,
    pub skipped: Option<String>,
}

/// What applying a plan did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub call_id: String,
    pub reflected: bool,
    pub skipped: Option<String>,
    pub added: Vec<String>,
    pub reverted: Vec<String>,
    pub superseded: Vec<String>,
    pub evaluated: usize,
    /// Duplicates of notes already there, not added again.
    pub duplicates: usize,
    pub summary: String,
    /// The playbook holds more active notes than its budget: consolidate.
    pub consolidate: bool,
}

/// What the reflection reads from the store.
pub struct Input {
    pub insight: CallInsight,
    pub record_text: String,
    pub active: Vec<Decision>,
    /// Recently superseded or reverted decisions (not to be revived lightly).
    pub retired: Vec<Decision>,
}

/// Read what reflecting on `call_id` needs. `transcript`: the call's
/// transcript text (from the call record).
pub fn prepare(store: &Store, call_id: &str, transcript: String) -> anyhow::Result<Option<Input>> {
    let Some(insight) = store.call(call_id)? else { return Ok(None) };
    let active = store.decisions(&DecisionFilter { status: Some("active".into()), limit: 60, ..Default::default() })?;
    let mut retired = store.decisions(&DecisionFilter { status: Some("reverted".into()), limit: 10, ..Default::default() })?;
    retired.extend(store.decisions(&DecisionFilter { status: Some("superseded".into()), limit: 10, ..Default::default() })?);
    Ok(Some(Input { insight, record_text: transcript, active, retired }))
}

/// The transcript text a reflection reads (see [`transcript_text`]).
pub fn transcript_for(record: &vesper_link::CallRecord, insight: Option<&CallInsight>) -> String {
    transcript_text(record, insight.map(|i| i.affect.as_slice()).unwrap_or_default())
}

const TRIAGE_SYSTEM: &str = "You triage finished calls of VESPER, a real-time AI voice assistant, for a coach who studies the calls worth learning from. \
A call is worth it when something went wrong or could clearly have gone better (misunderstandings, slow or long answers, the caller cut VESPER off, frustration, \
a goal not reached) or when it shows something new that went notably well. Routine calls that went fine are not. \
Answer with JSON only: {\"reflect\": true, \"severity\": 0-3, \"categories\": [\"tone|brevity|accuracy|turn_taking|latency|knowledge|flow|empathy|clarity|other\"], \"reason\": \"one sentence\"}";

/// Is the call worth a reflection? System 1, else the numbers.
pub async fn triage(input: &Input, brains: &Brains) -> Triage {
    let i = &input.insight;
    if let Some(brain) = brains.fast() {
        let issues: Vec<String> = i.analysis.issues.iter().map(|x| format!("{}: {}", x.kind, x.detail)).collect();
        let prompt = format!(
            "{}\nMeasured quality {:.0}/100. Outcome: {}. Summary: {}\nIssues: {}\nCaller mood arc: {}",
            metrics_text(&i.metrics, &i.mood),
            i.quality.score,
            i.analysis.outcome,
            i.analysis.summary,
            if issues.is_empty() { "none".into() } else { issues.join("; ") },
            if i.analysis.emotion_arc.is_empty() { "unknown" } else { &i.analysis.emotion_arc },
        );
        match ask_json(brain.as_ref(), TRIAGE_SYSTEM, &prompt).await {
            Ok(v) => {
                return Triage {
                    reflect: v.get("reflect").and_then(|r| r.as_bool()).unwrap_or(true),
                    severity: v.get("severity").and_then(|s| s.as_u64()).unwrap_or(1).min(3) as u8,
                    categories: v.get("categories").and_then(|c| c.as_array()).into_iter().flatten().filter_map(|c| c.as_str()).map(str::to_lowercase).filter(|c| CATEGORIES.contains(&c.as_str())).take(4).collect(),
                    reason: v.get("reason").and_then(|r| r.as_str()).unwrap_or_default().chars().take(300).collect(),
                    source: "system1".into(),
                }
            }
            Err(e) => tracing::warn!(target: "insight", "System 1 could not triage the call (the numbers decide): {e:#}"),
        }
    }
    measured_triage(i)
}

/// Triage from the numbers alone.
pub fn measured_triage(i: &CallInsight) -> Triage {
    let q = i.quality.score;
    let sad_end = i.mood.end.is_some_and(|e| e < -0.2);
    let severity = if q < 45.0 || i.metrics.errors > 1 { 3 } else if q < 65.0 || sad_end { 2 } else if !i.analysis.issues.is_empty() { 1 } else { 0 };
    let mut categories: Vec<String> = i
        .analysis
        .issues
        .iter()
        .map(|x| match x.kind.as_str() {
            "latency" | "reliability" => "latency",
            "interruption" | "turn_taking" => "turn_taking",
            "verbosity" | "repetition" => "brevity",
            "misunderstanding" | "wrong_answer" => "accuracy",
            "tone" => "tone",
            "flow" => "flow",
            _ => "other",
        })
        .map(str::to_string)
        .collect();
    categories.dedup();
    Triage { reflect: severity > 0 && i.metrics.user_turns > 0, severity, categories, reason: format!("measured quality {q:.0}/100, {} issues", i.analysis.issues.len()), source: "metrics".into() }
}

const REFLECT_SYSTEM: &str = "You are VESPER's reflective coach. VESPER is a real-time AI voice assistant; everything it says is spoken. \
After a call you study what happened and decide how VESPER should behave differently in future calls. \
You keep a decision history: every change has a reason, and you build on earlier decisions (refine, extend, supersede, revert) instead of flip-flopping. \
Rules:\n\
- Judge each active decision that this call tells you something about: helped, hurt, neutral or unclear, citing transcript lines.\n\
- Add a new note only for a lesson this call clearly shows and no active note already covers. At most THREE new decisions; zero is fine.\n\
- A note is one short instruction VESPER can follow live, in general terms (\"When a caller sounds frustrated, acknowledge it in one short sentence before answering\"). \
Never put a caller's private details (names, numbers, addresses) in a note.\n\
- Do not bring back a reverted or superseded decision unless this call gives new evidence, and then say so.\n\
- Propose a setting change only for a timing problem the measurements show, and only for these settings: {settings}.\n\
Answer with JSON only:\n\
{\"summary\": \"one sentence: what you concluded\", \"went_well\": [\"…\"], \"went_wrong\": [\"…\"], \"root_causes\": [\"…\"], \
\"evaluations\": [{\"decision_id\": \"d_…\", \"verdict\": \"helped|hurt|neutral|unclear\", \"evidence\": \"line 4: …\"}], \
\"decisions\": [\
{\"action\": \"add_note\", \"title\": \"short title\", \"note\": \"the instruction\", \"category\": \"tone|brevity|accuracy|turn_taking|latency|knowledge|flow|empathy|clarity|other\", \"priority\": 1, \"rationale\": \"why, citing lines\", \"relates_to\": {\"id\": \"d_…\", \"relation\": \"refines|supersedes|extends\"}}, \
{\"action\": \"revert\", \"id\": \"d_…\", \"rationale\": \"why it should stop\"}, \
{\"action\": \"propose_setting\", \"title\": \"short title\", \"path\": \"blueprint.filler_after_ms\", \"to\": 900, \"rationale\": \"why\"}]}";

fn describe(d: &Decision) -> String {
    let what = match d.kind.as_str() {
        "note" => format!("note: \u{201c}{}\u{201d}", d.note()),
        "setting" => format!("setting {} → {}", d.change["path"].as_str().unwrap_or("?"), d.change["to"]),
        _ => d.title.clone(),
    };
    format!("- {} [{} · {} · priority {} · score {:+} over {} calls] {} — why: {}", d.id, d.status, d.category, d.priority, d.score, d.evaluations, what, d.rationale.chars().take(240).collect::<String>())
}

/// Triage, then (if worth it) the reflection itself.
pub async fn think(input: &Input, brains: &Brains, opts: &Options) -> Plan {
    let call_id = input.insight.fact.call_id.clone();
    let triage = triage(input, brains).await;
    let mut plan = Plan { call_id, triage: triage.clone(), model: String::new(), body: None, skipped: None };
    if !triage.reflect && !opts.always {
        plan.skipped = Some(format!("not worth a reflection: {}", triage.reason));
        return plan;
    }
    let Some(brain) = brains.deep() else {
        plan.skipped = Some("no model to reflect with (set up the LLM)".into());
        return plan;
    };
    plan.model = brain.name();
    let i = &input.insight;
    let settings = TUNABLE.iter().map(|(p, lo, hi, what)| {
        let now = opts.settings.iter().find(|(k, _)| k == p).map(|(_, v)| format!(" (now {v})")).unwrap_or_default();
        format!("{p}{now}, {lo}–{hi}: {what}")
    });
    let system = REFLECT_SYSTEM.replace("{settings}", &settings.collect::<Vec<_>>().join("; "));
    let prompt_excerpt: String = opts.system_prompt.chars().take(2_500).collect();
    let prompt = format!(
        "VESPER's system prompt (excerpt):\n{}\n\nActive decisions:\n{}\n\nRecently retired decisions (reverted or superseded):\n{}\n\n\
         This call — triage: severity {}/3 ({}). {}\nMeasured quality {:.0}/100 ({}).\nAnalysis: {} Outcome: {}. Caller wanted: {}.\nIssues:\n{}\n\nTranscript (line numbers, {{caller mood}}):\n{}",
        if prompt_excerpt.trim().is_empty() { "(the built-in default)" } else { &prompt_excerpt },
        if input.active.is_empty() { "none yet".into() } else { input.active.iter().map(describe).collect::<Vec<_>>().join("\n") },
        if input.retired.is_empty() { "none".into() } else { input.retired.iter().map(describe).collect::<Vec<_>>().join("\n") },
        triage.severity,
        triage.reason,
        metrics_text(&i.metrics, &i.mood),
        i.quality.score,
        i.quality.parts.iter().map(|p| format!("{} {:.0}: {}", p.name, p.score, p.why)).collect::<Vec<_>>().join("; "),
        i.analysis.summary,
        i.analysis.outcome,
        i.analysis.user_intent,
        if i.analysis.issues.is_empty() { "none".into() } else { i.analysis.issues.iter().map(|x| format!("- {} (line {}): {}", x.kind, x.turn.map(|t| t.to_string()).unwrap_or_else(|| "–".into()), x.detail)).collect::<Vec<_>>().join("\n") },
        input.record_text,
    );
    match ask_json(brain.as_ref(), &system, &prompt).await {
        Ok(body) => plan.body = Some(body),
        Err(e) => plan.skipped = Some(format!("the reflection failed: {e:#}")),
    }
    plan
}

/// Words of a note, for telling near-duplicates apart.
fn words(text: &str) -> HashSet<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2).map(str::to_string).collect()
}

/// How alike two notes are (0..1, Jaccard over their words).
pub fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (words(a), words(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    a.intersection(&b).count() as f64 / a.union(&b).count() as f64
}

/// Notes this alike are the same note.
const DUPLICATE: f64 = 0.6;
/// A note at or below this score after at least two verdicts is reverted.
const HURT_SCORE: f64 = -2.0;

fn s(v: &serde_json::Value, key: &str, max: usize) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or_default().trim().chars().take(max).collect()
}

/// Put a plan into the store: verdicts, new decisions with their relations,
/// reverts; and save the reflection itself. Idempotent per call: a second
/// apply of the same call's plan finds its notes already there.
pub fn apply(store: &Store, plan: &Plan, opts: &Options, max_active: usize) -> anyhow::Result<Outcome> {
    let mut out = Outcome { call_id: plan.call_id.clone(), skipped: plan.skipped.clone(), ..Default::default() };
    let triage = serde_json::to_value(&plan.triage)?;
    let Some(body) = &plan.body else {
        store.save_reflection(&plan.call_id, if plan.model.is_empty() { "none" } else { &plan.model }, &triage, None, plan.skipped.as_deref())?;
        return Ok(out);
    };
    out.reflected = true;
    out.summary = s(body, "summary", 400);
    let known: std::collections::HashMap<String, Decision> = store.decisions(&DecisionFilter::default())?.into_iter().map(|d| (d.id.clone(), d)).collect();
    // How earlier decisions fared.
    let mut judged = Vec::new();
    for e in body.get("evaluations").and_then(|a| a.as_array()).into_iter().flatten().take(30) {
        let (id, verdict) = (s(e, "decision_id", 40), s(e, "verdict", 20).to_lowercase());
        if known.contains_key(&id) && VERDICTS.contains(&verdict.as_str()) {
            store.evaluate(&id, &plan.call_id, &verdict, &s(e, "evidence", 400))?;
            out.evaluated += 1;
            judged.push(id);
        }
    }
    // A note that keeps hurting stops by itself.
    for id in judged {
        if let Some(d) = store.decision(&id)? {
            if d.status == "active" && d.evaluations >= 2 && d.score <= HURT_SCORE {
                store.set_status(&id, "reverted", &format!("hurt in later calls (score {:+} over {} calls)", d.score, d.evaluations))?;
                out.reverted.push(id);
            }
        }
    }
    // New decisions from this call already there: this plan was applied before.
    let from_this_call = store.decisions(&DecisionFilter { call_id: Some(plan.call_id.clone()), ..Default::default() })?;
    let active_notes: Vec<Decision> = store.playbook(500)?;
    let status = match opts.mode {
        Mode::Auto => "active",
        Mode::Review => "proposed",
    };
    for d in body.get("decisions").and_then(|a| a.as_array()).into_iter().flatten().take(opts.max_new.max(1) * 2) {
        if out.added.len() >= opts.max_new {
            break;
        }
        let rationale = s(d, "rationale", 600);
        match s(d, "action", 30).as_str() {
            "add_note" => {
                let note = s(d, "note", 400);
                if note.is_empty() {
                    continue;
                }
                let dup = active_notes.iter().chain(from_this_call.iter()).any(|n| similarity(n.note(), &note) >= DUPLICATE);
                if dup {
                    out.duplicates += 1;
                    continue;
                }
                let title = Some(s(d, "title", 120)).filter(|t| !t.is_empty()).unwrap_or_else(|| note.chars().take(60).collect());
                let category = s(d, "category", 30).to_lowercase();
                let priority = d.get("priority").and_then(|p| p.as_u64()).unwrap_or(2).clamp(1, 3) as u8;
                let new = store.add_decision(&NewDecision {
                    title,
                    kind: "note".into(),
                    change: serde_json::json!({ "note": note }),
                    rationale,
                    category,
                    priority,
                    status: status.into(),
                    source: "reflection".into(),
                    call_id: Some(plan.call_id.clone()),
                })?;
                if let Some(rel) = d.get("relates_to") {
                    let (to, relation) = (s(rel, "id", 40), s(rel, "relation", 20).to_lowercase());
                    if known.contains_key(&to) && RELATIONS.contains(&relation.as_str()) && relation != "reverts" {
                        store.add_edge(&new.id, &to, &relation)?;
                        if relation == "supersedes" && opts.mode == Mode::Auto && matches!(known[&to].status.as_str(), "active" | "proposed") {
                            store.set_status(&to, "superseded", &format!("superseded by {} after call {}", new.id, plan.call_id))?;
                            out.superseded.push(to);
                        }
                    }
                }
                out.added.push(new.id);
            }
            "revert" => {
                let id = s(d, "id", 40);
                let Some(target) = known.get(&id).filter(|t| matches!(t.status.as_str(), "active" | "proposed")) else { continue };
                // The revert is a decision of its own, so the graph shows when and why.
                let node = store.add_decision(&NewDecision {
                    title: format!("Stop: {}", target.title),
                    kind: "observation".into(),
                    change: serde_json::json!({ "revert": id }),
                    rationale: rationale.clone(),
                    category: target.category.clone(),
                    priority: target.priority,
                    status: "active".into(),
                    source: "reflection".into(),
                    call_id: Some(plan.call_id.clone()),
                })?;
                store.add_edge(&node.id, &id, "reverts")?;
                store.set_status(&id, "reverted", &format!("reverted after call {}: {rationale}", plan.call_id))?;
                out.reverted.push(id);
                out.added.push(node.id);
            }
            "propose_setting" => {
                let path = s(d, "path", 80);
                let Some((_, lo, hi, _)) = TUNABLE.iter().find(|(p, ..)| *p == path) else { continue };
                let Some(to) = d.get("to").and_then(|t| t.as_f64()).filter(|t| t.is_finite()) else { continue };
                let to = to.clamp(*lo, *hi);
                let from = opts.settings.iter().find(|(k, _)| *k == path).map(|(_, v)| *v);
                let again = from_this_call.iter().any(|d| d.kind == "setting" && d.change["path"] == path.as_str() && d.change["to"].as_f64() == Some(to));
                if from == Some(to) || again {
                    continue;
                }
                let title = Some(s(d, "title", 120)).filter(|t| !t.is_empty()).unwrap_or_else(|| format!("Set {path} to {to}"));
                let new = store.add_decision(&NewDecision {
                    title,
                    kind: "setting".into(),
                    change: serde_json::json!({ "path": path, "from": from, "to": to }),
                    rationale,
                    category: "latency".into(),
                    priority: 2,
                    // A setting changes how every call runs: a person decides.
                    status: "proposed".into(),
                    source: "reflection".into(),
                    call_id: Some(plan.call_id.clone()),
                })?;
                out.added.push(new.id);
            }
            _ => {}
        }
    }
    store.save_reflection(&plan.call_id, &plan.model, &triage, Some(body), None)?;
    out.consolidate = store.playbook(max_active + 1)?.len() > max_active;
    Ok(out)
}

// ── Consolidation ────────────────────────────────────────────────────────

const CONSOLIDATE_SYSTEM: &str = "You keep VESPER's playbook: the short notes it follows in every live voice call. \
The playbook has grown too long. Merge notes that overlap into one clearer note, keep the distinct ones, and retire notes that no longer pull their weight \
(low or negative scores). Keep the most important first. Every new note must say which old notes it replaces. Write at most {max} notes in total. \
Answer with JSON only: {\"notes\": [{\"title\": \"…\", \"note\": \"…\", \"category\": \"…\", \"priority\": 1, \"replaces\": [\"d_…\"]}], \"retire\": [{\"id\": \"d_…\", \"reason\": \"…\"}]}";

/// What a consolidation did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Consolidated {
    pub before: usize,
    pub after: usize,
    pub merged: Vec<String>,
    pub retired: Vec<String>,
    pub added: Vec<String>,
    /// `model` or `trim` (no model: the least useful notes were set aside).
    pub how: String,
}

/// Shrink the playbook to `max` notes: System 2 merges, else the least
/// useful are set aside. The old notes stay in the graph as superseded.
pub async fn consolidate(store: &Store, brains: &Brains, max: usize) -> anyhow::Result<Consolidated> {
    let notes = store.playbook(500)?;
    let mut out = Consolidated { before: notes.len(), ..Default::default() };
    if notes.len() <= max {
        out.after = notes.len();
        out.how = "nothing to do".into();
        return Ok(out);
    }
    let ids: HashSet<&str> = notes.iter().map(|n| n.id.as_str()).collect();
    if let Some(brain) = brains.deep() {
        let list = notes.iter().map(|n| format!("- {} [priority {} · score {:+} over {} calls · {}] {}", n.id, n.priority, n.score, n.evaluations, n.category, n.note())).collect::<Vec<_>>().join("\n");
        match ask_json(brain.as_ref(), &CONSOLIDATE_SYSTEM.replace("{max}", &max.to_string()), &format!("The playbook ({} notes, budget {max}):\n{list}", notes.len())).await {
            Ok(v) => {
                let mut replaced: HashSet<String> = HashSet::new();
                for n in v.get("notes").and_then(|a| a.as_array()).into_iter().flatten().take(max) {
                    let replaces: Vec<String> = n.get("replaces").and_then(|r| r.as_array()).into_iter().flatten().filter_map(|r| r.as_str()).filter(|r| ids.contains(r)).map(str::to_string).collect();
                    let note = s(n, "note", 400);
                    if note.is_empty() || replaces.is_empty() {
                        continue; // a note that replaces nothing is no consolidation
                    }
                    // Kept as it was: nothing to record.
                    if replaces.len() == 1 && notes.iter().any(|o| o.id == replaces[0] && o.note() == note) {
                        replaced.insert(replaces[0].clone());
                        continue;
                    }
                    let new = store.add_decision(&NewDecision {
                        title: Some(s(n, "title", 120)).filter(|t| !t.is_empty()).unwrap_or_else(|| note.chars().take(60).collect()),
                        kind: "note".into(),
                        change: serde_json::json!({ "note": note }),
                        rationale: format!("merged from {} notes during consolidation", replaces.len()),
                        category: s(n, "category", 30).to_lowercase(),
                        priority: n.get("priority").and_then(|p| p.as_u64()).unwrap_or(2).clamp(1, 3) as u8,
                        status: "active".into(),
                        source: "consolidation".into(),
                        call_id: None,
                    })?;
                    for old in &replaces {
                        store.add_edge(&new.id, old, "supersedes")?;
                        store.set_status(old, "superseded", &format!("merged into {}", new.id))?;
                        out.merged.push(old.clone());
                        replaced.insert(old.clone());
                    }
                    out.added.push(new.id);
                }
                for r in v.get("retire").and_then(|a| a.as_array()).into_iter().flatten() {
                    let id = s(r, "id", 40);
                    if ids.contains(id.as_str()) && !replaced.contains(&id) {
                        store.set_status(&id, "superseded", &format!("retired during consolidation: {}", s(r, "reason", 300)))?;
                        out.retired.push(id);
                    }
                }
                out.how = "model".into();
            }
            Err(e) => tracing::warn!(target: "insight", "consolidation by model failed (trimming instead): {e:#}"),
        }
    }
    // Still over budget (no model, or it left too many): set the least useful aside.
    let left = store.playbook(500)?;
    if left.len() > max {
        for n in &left[max..] {
            store.set_status(&n.id, "superseded", &format!("set aside: the playbook keeps its {max} most useful notes"))?;
            out.retired.push(n.id.clone());
        }
        if out.how.is_empty() {
            out.how = "trim".into();
        }
    }
    out.after = store.playbook(500)?.len();
    Ok(out)
}

/// A person (or an external agent) acts on a decision: `accept` a proposal,
/// `reject` it, `revert` an active one, or bring one back (`restore`).
pub fn act(store: &Store, id: &str, action: &str, why: &str, who: &str) -> anyhow::Result<Decision> {
    let d = store.decision(id)?.ok_or_else(|| anyhow::anyhow!("no decision {id}"))?;
    let why = if why.trim().is_empty() { format!("{action} by {who}") } else { format!("{action} by {who}: {}", why.trim()) };
    let status = match (action, d.status.as_str()) {
        ("accept", "proposed") => "active",
        ("reject", "proposed") => "rejected",
        ("revert", "active") => "reverted",
        ("restore", "reverted" | "superseded" | "rejected") => "active",
        (a, s) => anyhow::bail!("cannot {a} a decision that is {s}"),
    };
    store.set_status(id, status, &why)?;
    store.decision(id)?.ok_or_else(|| anyhow::anyhow!("decision {id} vanished"))
}

/// A note added by hand (a person or an external agent): active at once.
pub fn add_note(store: &Store, note: &str, category: &str, priority: u8, why: &str, source: &str) -> anyhow::Result<Decision> {
    let note = note.trim();
    anyhow::ensure!(!note.is_empty(), "a note needs text");
    anyhow::ensure!(note.chars().count() <= 400, "keep a note under 400 characters");
    if let Some(dup) = store.playbook(500)?.into_iter().find(|n| similarity(n.note(), note) >= DUPLICATE) {
        anyhow::bail!("the playbook already has this: \u{201c}{}\u{201d} ({})", dup.note(), dup.id);
    }
    store.add_decision(&NewDecision {
        title: note.chars().take(60).collect(),
        kind: "note".into(),
        change: serde_json::json!({ "note": note }),
        rationale: if why.trim().is_empty() { format!("added by {source}") } else { why.trim().to_string() },
        category: category.to_string(),
        priority,
        status: "active".into(),
        source: source.into(),
        call_id: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_duplicate_notes_are_told_apart() {
        assert!(similarity("Keep replies under two short sentences", "Keep your replies under two sentences") >= DUPLICATE);
        assert!(similarity("Keep replies short", "Acknowledge frustration before answering") < 0.2);
        assert_eq!(similarity("", "x"), 0.0);
    }
}
