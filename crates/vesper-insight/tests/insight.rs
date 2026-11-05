//! A call goes in; its numbers, moods, analysis, reflection, decisions and
//! trends come out — with scripted models standing in for System 1 and 2.

use std::sync::Arc;

use serde_json::json;
use vesper::SessionEvent;
use vesper_insight::brain::{Brains, ScriptedBrain};
use vesper_insight::metrics::{CallInputs, CallMetrics, Usage};
use vesper_insight::reflect::{self, Mode, Options};
use vesper_insight::store::{DecisionFilter, NewDecision, Store};
use vesper_insight::trends::{self, Bucket, Range};
use vesper_insight::{analyze, render_playbook};
use vesper_link::history::{CallRecord, Speaker};

/// A short call: a question, an answer the caller cuts off, a complaint, a fix, thanks.
fn call() -> CallRecord {
    let mut r = CallRecord::new("stt".into(), "tts".into(), "llm".into(), "vad".into());
    r.push_user_segment("My order still hasn't arrived.", 1_000);
    r.push_assistant_sentence("I'm sorry to hear that. Let me check the order for you, it can take a moment while I look it up in the system.");
    r.mark_interrupted();
    r.push(Speaker::User, "This is ridiculous, it's been two weeks!".into());
    r.push_assistant_sentence("I understand. Your parcel is at the depot and will arrive tomorrow.");
    r.push(Speaker::User, "Okay, thank you so much.".into());
    r.push_assistant_sentence("You're welcome!");
    r.apply(&SessionEvent::PhraseSaid { text: "Mm-hmm.".into() });
    r.ended_at = Some(r.started_at + chrono::Duration::seconds(48));
    r.latencies = vec![latency(900), latency(1_400), latency(800)];
    r
}

fn latency(ms: u64) -> vesper::observe::Latency {
    vesper::observe::Latency { response: Some(ms), ..Default::default() }
}

fn inputs(record: CallRecord) -> CallInputs {
    let events = vec![
        json!({ "seq": 1, "t_ms": 10, "event": { "type": "provider_failover", "data": { "slot": "llm", "from": 0, "to": 1, "reason": "429" } } }),
        json!({ "seq": 2, "t_ms": 20, "event": { "type": "warn", "data": "tts slow" } }),
    ];
    CallInputs { record, events, usage: Usage { requests: 9, input_tokens: 1200, output_tokens: 300, cost_usd: 0.0123, audio_ms: 40_000 }, channel: "webrtc".into(), direction: String::new(), peer: None }
}

#[test]
fn metrics_count_what_happened() {
    let m = CallMetrics::compute(&inputs(call()));
    assert_eq!((m.user_turns, m.agent_turns, m.fillers, m.interruptions), (3, 3, 1, 1));
    assert_eq!((m.failovers, m.warnings, m.errors), (1, 1, 0));
    assert_eq!(m.response_ms_p50, Some(900.0));
    assert_eq!(m.first_response_ms, Some(900.0));
    assert_eq!(m.duration_ms, 48_000);
    assert!(m.talk_ratio.unwrap() > 0.0 && m.talk_ratio.unwrap() < 1.0);
    assert_eq!(m.channel, "webrtc");
}

fn system1() -> Arc<ScriptedBrain> {
    Arc::new(ScriptedBrain::new([
        // Mood of the three caller lines.
        r#"{"ratings":[{"i":1,"s":-0.4,"e":"impatience","x":0.5},{"i":2,"s":-0.85,"e":"frustration","x":0.9},{"i":3,"s":0.7,"e":"gratitude","x":0.6}]}"#,
        // Triage.
        r#"{"reflect":true,"severity":2,"categories":["brevity","empathy"],"reason":"the caller cut off a long apology"}"#,
    ]))
}

fn system2(reflection: &str) -> Arc<ScriptedBrain> {
    Arc::new(ScriptedBrain::new([
        r#"{"summary":"A late order; VESPER found it at the depot.","user_intent":"find a late parcel","outcome":"resolved","resolved":true,"quality":72,"csat":4,
            "topics":["Order status"],"issues":[{"kind":"verbosity","turn":1,"detail":"a long preamble before checking"}],"highlights":["clear answer"],
            "emotion_arc":"impatient -> frustrated -> grateful","follow_ups":[]}"#
            .to_string(),
        reflection.to_string(),
    ]))
}

#[tokio::test]
async fn a_call_is_analysed_with_both_systems_and_saved() {
    let s1 = system1();
    let brains = Brains { system1: Some(s1.clone()), system2: Some(system2("{}")) };
    let analysed = analyze(&inputs(call()), &brains).await;
    assert_eq!(analysed.affect.len(), 3);
    assert!(analysed.affect.iter().all(|a| a.source == "system1"));
    assert_eq!(analysed.mood.dominant_emotion.as_deref(), Some("frustration"));
    assert_eq!(analysed.analysis.outcome, "resolved");
    assert_eq!(analysed.analysis.topics, ["order status"]);
    // The failover is an issue the numbers raise by themselves.
    assert!(analysed.analysis.issues.iter().any(|i| i.kind == "reliability" && i.source == "metrics"));
    assert!(analysed.quality.parts.iter().any(|p| p.name == "mood"));
    // System 1 saw the conversation with the caller's lines numbered.
    let asked = s1.asked.lock().unwrap();
    assert!(asked[0].1.contains("[2] CALLER: This is ridiculous"));

    let store = Store::open_in_memory().unwrap();
    analysed.save(&store).unwrap();
    analysed.save(&store).unwrap(); // a job run twice: the same rows
    let back = store.call(&analysed.metrics.call_id).unwrap().unwrap();
    assert_eq!(back.affect.len(), 3);
    assert_eq!(back.fact.outcome.as_deref(), Some("resolved"));
    assert_eq!(back.fact.judged_quality, Some(72.0));
    assert_eq!(store.analysed_calls().unwrap(), 1);
}

#[tokio::test]
async fn without_models_the_numbers_and_lexicon_still_answer() {
    let analysed = analyze(&inputs(call()), &Brains::default()).await;
    assert!(analysed.affect.iter().all(|a| a.source == "lexicon"));
    assert_eq!(analysed.analysis.model, "none");
    let gratitude = analysed.affect.iter().find(|a| a.text.contains("thank")).unwrap();
    assert_eq!(gratitude.emotion, "gratitude");
    assert!(analysed.quality.score > 0.0);
}

async fn saved_call(store: &Store) -> String {
    let analysed = analyze(&inputs(call()), &Brains { system1: Some(system1()), system2: Some(system2("{}")) }).await;
    analysed.save(store).unwrap();
    analysed.metrics.call_id
}

#[tokio::test]
async fn reflection_adds_notes_judges_old_ones_and_keeps_the_graph() {
    let store = Store::open_in_memory().unwrap();
    let call_id = saved_call(&store).await;
    // What VESPER already decided before this call.
    let old = store
        .add_decision(&NewDecision { title: "Apologise at length".into(), kind: "note".into(), change: json!({ "note": "Apologise warmly and at length before you check anything" }), rationale: "an earlier caller wanted empathy".into(), category: "empathy".into(), priority: 2, status: "active".into(), source: "reflection".into(), call_id: None })
        .unwrap();
    let keep = store
        .add_decision(&NewDecision { title: "Name the next step".into(), kind: "note".into(), change: json!({ "note": "End each answer by naming the next step" }), rationale: "callers asked what happens next".into(), category: "clarity".into(), priority: 2, status: "active".into(), source: "user".into(), call_id: None })
        .unwrap();
    let reflection = json!({
        "summary": "Long apologies get cut off; acknowledge in a few words and act.",
        "went_well": ["found the parcel"], "went_wrong": ["the caller cut off the opening apology"], "root_causes": ["the apology note asks for length"],
        "evaluations": [
            { "decision_id": old.id, "verdict": "hurt", "evidence": "line 1: cut off mid-apology" },
            { "decision_id": keep.id, "verdict": "helped", "evidence": "line 3: named delivery tomorrow" },
            { "decision_id": "d_unknown", "verdict": "helped", "evidence": "ignored: no such decision" }
        ],
        "decisions": [
            { "action": "add_note", "title": "Acknowledge briefly", "note": "When a caller is upset, acknowledge it in one short sentence, then act", "category": "empathy", "priority": 1, "rationale": "line 1 was cut off", "relates_to": { "id": old.id, "relation": "supersedes" } },
            { "action": "add_note", "title": "dup", "note": "End each answer by naming the next step", "category": "clarity", "priority": 2, "rationale": "again" },
            { "action": "propose_setting", "title": "Answer sooner", "path": "blueprint.silence_timeout_ms", "to": 50, "rationale": "faster turns" },
            { "action": "propose_setting", "path": "context.system_instruction", "to": 1, "rationale": "not tunable: ignored" }
        ]
    });
    let s2 = system2(&reflection.to_string());
    // System 2's first scripted answer (the analysis) is not needed here: skip it.
    let _ = vesper_insight::brain::Brain::ask(s2.as_ref(), "", "").await;
    let brains = Brains { system1: Some(system1()), system2: Some(s2.clone()) };
    let record = call();
    let input = reflect::prepare(&store, &call_id, reflect::transcript_for(&record, None)).unwrap().unwrap();
    let opts = Options { settings: vec![("blueprint.silence_timeout_ms".into(), 1000.0)], ..Default::default() };
    let plan = reflect::think(&input, &brains, &opts).await;
    assert!(plan.body.is_some(), "{:?}", plan.skipped);
    // System 2 saw the decision history.
    assert!(s2.asked.lock().unwrap().last().unwrap().1.contains(&old.id));
    let out = reflect::apply(&store, &plan, &opts, 12).unwrap();
    assert!(out.reflected);
    assert_eq!(out.evaluated, 2);
    assert_eq!(out.duplicates, 1);
    assert_eq!(out.added.len(), 2, "one note and one setting proposal");
    assert_eq!(out.superseded, std::slice::from_ref(&old.id));
    let old_now = store.decision(&old.id).unwrap().unwrap();
    assert_eq!((old_now.status.as_str(), old_now.score), ("superseded", -1.0));
    let setting = store.decisions(&DecisionFilter { kind: Some("setting".into()), ..Default::default() }).unwrap();
    assert_eq!(setting.len(), 1);
    assert_eq!(setting[0].status, "proposed", "settings always wait for a person");
    assert_eq!(setting[0].change["to"], 400.0, "clamped into its range");
    assert_eq!(setting[0].change["from"], 1000.0);
    // The playbook now holds the new note and the one that helped, best first.
    let playbook = store.playbook(10).unwrap();
    assert_eq!(playbook.len(), 2);
    assert!(playbook[0].note().starts_with("When a caller is upset"));
    let text = render_playbook(&playbook, 2_000).unwrap();
    assert!(text.contains("acknowledge it in one short sentence"));
    // The graph links the new note to the one it superseded, and to its call.
    let graph = store.graph(50).unwrap();
    assert!(graph.edges.iter().any(|e| e.to == old.id && e.relation == "supersedes"));
    assert!(graph.calls.iter().any(|c| c.call_id == call_id));
    assert_eq!(graph.evaluations.len(), 2);
    // Applying the same plan again adds nothing new.
    let again = reflect::apply(&store, &plan, &opts, 12).unwrap();
    assert!(again.added.is_empty(), "the same call's plan applied twice adds nothing: {:?}", again.added);
    assert!(store.reflection(&call_id).unwrap().unwrap()["body"]["summary"].as_str().unwrap().contains("acknowledge"));
}

#[tokio::test]
async fn review_mode_proposes_and_a_person_decides() {
    let store = Store::open_in_memory().unwrap();
    let call_id = saved_call(&store).await;
    let reflection = json!({ "summary": "s", "decisions": [{ "action": "add_note", "title": "t", "note": "Spell out confirmation numbers digit by digit", "category": "clarity", "priority": 2, "rationale": "r" }] });
    let s2 = system2(&reflection.to_string());
    let _ = vesper_insight::brain::Brain::ask(s2.as_ref(), "", "").await;
    let brains = Brains { system1: Some(system1()), system2: Some(s2) };
    let input = reflect::prepare(&store, &call_id, String::new()).unwrap().unwrap();
    let opts = Options { mode: Mode::Review, ..Default::default() };
    let plan = reflect::think(&input, &brains, &opts).await;
    let out = reflect::apply(&store, &plan, &opts, 12).unwrap();
    let id = &out.added[0];
    assert_eq!(store.decision(id).unwrap().unwrap().status, "proposed");
    assert!(store.playbook(10).unwrap().is_empty(), "a proposal is not followed yet");
    let accepted = reflect::act(&store, id, "accept", "makes sense", "ann").unwrap();
    assert_eq!(accepted.status, "active");
    assert!(accepted.status_note.unwrap().contains("ann"));
    assert_eq!(store.playbook(10).unwrap().len(), 1);
    assert!(reflect::act(&store, id, "accept", "", "ann").is_err(), "only a proposal can be accepted");
    let reverted = reflect::act(&store, id, "revert", "", "ann").unwrap();
    assert_eq!(reverted.status, "reverted");
}

#[tokio::test]
async fn a_note_that_keeps_hurting_is_reverted_and_triage_can_skip() {
    let store = Store::open_in_memory().unwrap();
    let call_id = saved_call(&store).await;
    let bad = store.add_decision(&NewDecision { title: "x".into(), kind: "note".into(), change: json!({ "note": "Always tell a joke first" }), rationale: "r".into(), category: "tone".into(), priority: 3, status: "active".into(), source: "reflection".into(), call_id: None }).unwrap();
    store.evaluate(&bad.id, "an-earlier-call", "hurt", "flat").unwrap();
    let reflection = json!({ "summary": "s", "evaluations": [{ "decision_id": bad.id, "verdict": "hurt", "evidence": "line 0" }] });
    let s2 = system2(&reflection.to_string());
    let _ = vesper_insight::brain::Brain::ask(s2.as_ref(), "", "").await;
    let brains = Brains { system1: Some(system1()), system2: Some(s2) };
    let input = reflect::prepare(&store, &call_id, String::new()).unwrap().unwrap();
    let plan = reflect::think(&input, &brains, &Options::default()).await;
    let out = reflect::apply(&store, &plan, &Options::default(), 12).unwrap();
    assert_eq!(out.reverted, std::slice::from_ref(&bad.id));
    assert_eq!(store.decision(&bad.id).unwrap().unwrap().status, "reverted");

    // Triage says no: nothing is asked of System 2.
    let quiet = Arc::new(ScriptedBrain::new([r#"{"reflect":false,"severity":0,"categories":[],"reason":"routine"}"#]));
    let s2 = Arc::new(ScriptedBrain::new(["{}"]));
    let plan = reflect::think(&input, &Brains { system1: Some(quiet), system2: Some(s2.clone()) }, &Options::default()).await;
    assert!(plan.body.is_none() && plan.skipped.unwrap().contains("routine"));
    assert!(s2.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn consolidation_merges_by_model_or_trims_without_one() {
    let store = Store::open_in_memory().unwrap();
    let mut ids = Vec::new();
    for (i, n) in ["Keep replies short", "Use short replies of one or two sentences", "Confirm dates back to the caller", "Avoid jargon", "Say prices in words"].iter().enumerate() {
        let d = reflect::add_note(&store, n, "brevity", if i < 2 { 1 } else { 2 }, "", "user").unwrap();
        ids.push(d.id);
    }
    assert!(reflect::add_note(&store, "keep replies short", "brevity", 1, "", "user").is_err(), "duplicates are refused");
    let merged = json!({ "notes": [
        { "title": "Brevity", "note": "Reply in one or two short sentences", "category": "brevity", "priority": 1, "replaces": [ids[0], ids[1]] },
        { "title": "Dates", "note": "Confirm dates back to the caller", "category": "clarity", "priority": 2, "replaces": [ids[2]] },
        { "title": "Plain words", "note": "Use plain words: no jargon, prices in words", "category": "clarity", "priority": 2, "replaces": [ids[3], ids[4]] }
    ], "retire": [] });
    let brains = Brains { system1: None, system2: Some(Arc::new(ScriptedBrain::new([merged.to_string()]))) };
    let out = reflect::consolidate(&store, &brains, 3).await.unwrap();
    assert_eq!((out.before, out.after, out.how.as_str()), (5, 3, "model"));
    assert_eq!(out.merged.len(), 4, "the unchanged note was kept, not re-made");
    assert_eq!(store.decision(&ids[0]).unwrap().unwrap().status, "superseded");
    assert_eq!(store.decision(&ids[2]).unwrap().unwrap().status, "active");

    // No model: the least useful are set aside.
    for n in ["One", "Two different", "Three again", "Four more"] {
        reflect::add_note(&store, &format!("{n} unique lesson"), "other", 3, "", "user").unwrap();
    }
    let trimmed = reflect::consolidate(&store, &Brains::default(), 4).await.unwrap();
    assert_eq!((trimmed.after, trimmed.how.as_str()), (4, "trim"));
}

#[tokio::test]
async fn the_dashboard_buckets_calls_and_moods() {
    let store = Store::open_in_memory().unwrap();
    let mut first_start = 0;
    for day in 0..3 {
        let mut record = call();
        record.started_at = chrono::Utc::now() - chrono::Duration::days(day);
        record.ended_at = Some(record.started_at + chrono::Duration::seconds(60));
        first_start = record.started_at.timestamp_millis();
        let fresh = Brains { system1: Some(system1()), system2: Some(system2("{}")) };
        analyze(&inputs(record), &fresh).await.save(&store).unwrap();
    }
    let now = chrono::Utc::now().timestamp_millis();
    let range = Range { from_ms: now - 7 * 86_400_000, to_ms: now + 1, tz_offset_min: 330 };
    let d = trends::dashboard(&store, Bucket::Day, &range).unwrap();
    assert_eq!(d.overview.calls, 3);
    assert_eq!(d.series.iter().map(|p| p.calls).sum::<u64>(), 3);
    assert!(d.series.len() >= 7);
    assert_eq!(d.heatmap.calls.iter().flatten().sum::<u32>(), 3);
    assert_eq!(d.emotions.get("frustration"), Some(&3));
    assert_eq!(d.sentiment_histogram.iter().sum::<u64>(), 9);
    assert_eq!(d.channels.get("webrtc"), Some(&3));
    assert_eq!(d.topics[0], ("order status".to_string(), 3));
    assert!(d.overview.negative_share.unwrap() > 0.6);
    assert_eq!(d.previous.calls, 0);
    assert!(first_start > 0);
    let weeks = trends::dashboard(&store, Bucket::Week, &range).unwrap();
    assert!(weeks.series.len() <= 2);
}
