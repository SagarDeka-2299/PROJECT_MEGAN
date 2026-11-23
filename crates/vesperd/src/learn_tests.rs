//! The learning jobs' helpers: which models insight thinks with, which
//! settings a reflection may change, and how a finished job is run again.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use vesper_jobs::{JobQueue, Runner, Status};
use vesper_link::config::Route;
use vesper_link::AppConfig;

use super::*;

fn names(cfg: &AppConfig) -> (Option<String>, Option<String>) {
    let b = brains_untraced(cfg);
    (b.system1.map(|b| b.name()), b.system2.map(|b| b.name()))
}

#[test]
fn brains_need_a_key_or_a_server_on_this_machine() {
    // Out of the box no provider has a key: insight thinks without a model.
    let cfg = AppConfig::default();
    assert_eq!(names(&cfg), (None, None), "no keys, no models");

    // A key for the LLM's provider makes System 2 the LLM; the judge's
    // decisions endpoint is no chat model, so System 1 stays empty.
    let mut keyed = AppConfig::default();
    keyed.providers.get_mut("openrouter").unwrap().api_key = "sk-test".into();
    assert_eq!(names(&keyed), (None, Some(format!("openrouter:{}", keyed.llm.model))));

    // A chat-endpoint judge with a key is System 1.
    keyed.judge.endpoint = "chat".into();
    keyed.judge.model = "small/fast".into();
    assert_eq!(names(&keyed).0.as_deref(), Some("openrouter:small/fast"));

    // [insight]'s own models win; a server on this machine needs no key.
    let mut own = AppConfig::default();
    own.insight.system2 = Route { provider: "local".into(), model: "qwen".into(), voice: String::new(), ..Default::default() };
    assert_eq!(names(&own), (None, Some("local:qwen".into())));

    // A provider that serves no LLM, an empty model or an unknown provider: none.
    for route in [("fish", "s1"), ("local", " "), ("nobody", "m")] {
        let mut cfg = AppConfig::default();
        cfg.insight.system2 = Route { provider: route.0.into(), model: route.1.into(), voice: String::new(), ..Default::default() };
        cfg.providers.get_mut("fish").unwrap().api_key = "k".into();
        assert_eq!(names(&cfg).1, None, "{route:?}");
    }
    // System 1 without System 2 still serves where a deep model is wanted.
    let mut fast = AppConfig::default();
    fast.insight.system1 = Route { provider: "local".into(), model: "tiny".into(), voice: String::new(), ..Default::default() };
    let b = brains_untraced(&fast);
    assert_eq!(b.deep().map(|b| b.name()).as_deref(), Some("local:tiny"));
}

#[test]
fn tunable_reads_the_settings_a_reflection_may_change() {
    let got = tunable(&AppConfig::default());
    let want: Vec<(String, f64)> = [
        ("blueprint.silence_timeout_ms", 1_000.0),
        ("blueprint.filler_after_ms", 1_200.0),
        ("blueprint.nudge_after_ms", 1_500.0),
        ("blueprint.pause_flush_ms", 150.0),
        ("blueprint.resume_rewind_ms", 1_000.0),
        // An f32 setting reads as written, not as its nearest f64 (0.699999988…):
        // a reflection compares its proposal with it.
        ("llm.temperature", 0.7),
        ("tts.speed", 1.0),
    ]
    .into_iter()
    .map(|(p, v)| (p.to_string(), v))
    .collect();
    assert_eq!(got, want, "every tunable setting is found, with its value");
    assert_eq!(got.len(), vesper_insight::reflect::TUNABLE.len());

    let mut cfg = AppConfig::default();
    cfg.llm.temperature = 0.35;
    cfg.blueprint.silence_timeout_ms = 900;
    let got = tunable(&cfg);
    assert!(got.contains(&("llm.temperature".into(), 0.35)) && got.contains(&("blueprint.silence_timeout_ms".into(), 900.0)), "{got:?}");
}

#[tokio::test]
async fn enqueue_fresh_reruns_a_finished_job_and_never_doubles_one() {
    let jobs = JobQueue::open_in_memory().unwrap();
    // A queued job is not duplicated.
    let id = enqueue_fresh(&jobs, REFLECT, "call-1", json!({ "call_id": "call-1" })).unwrap();
    assert_eq!(enqueue_fresh(&jobs, REFLECT, "call-1", json!({})).unwrap(), id);
    assert_eq!(jobs.list(&vesper_jobs::ListFilter::default()).unwrap().len(), 1);

    // Cancelled (finished): queued again, attempts reset.
    assert!(jobs.cancel(id).unwrap());
    assert_eq!(jobs.get(id).unwrap().unwrap().status, Status::Cancelled);
    assert_eq!(enqueue_fresh(&jobs, REFLECT, "call-1", json!({})).unwrap(), id);
    let again = jobs.get(id).unwrap().unwrap();
    assert_eq!((again.status, again.attempts), (Status::Queued, 0));

    // Done: run again, by a runner, from scratch.
    let runs = Arc::new(AtomicUsize::new(0));
    let r = runs.clone();
    let runner = Runner::new(jobs.clone()).poll(Duration::from_millis(20)).handle(REFLECT, Duration::from_secs(5), move |_job| {
        let r = r.clone();
        async move { Ok(json!({ "run": r.fetch_add(1, Ordering::SeqCst) + 1 })) }
    });
    let handle = runner.spawn();
    let done = jobs.wait(id, Duration::from_secs(5)).await.unwrap().unwrap();
    assert_eq!((done.status, runs.load(Ordering::SeqCst)), (Status::Done, 1));
    assert_eq!(enqueue_fresh(&jobs, REFLECT, "call-1", json!({})).unwrap(), id);
    let mut done = jobs.get(id).unwrap().unwrap();
    for _ in 0..200 {
        if done.status == Status::Done && runs.load(Ordering::SeqCst) == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        done = jobs.get(id).unwrap().unwrap();
    }
    assert_eq!((done.status, runs.load(Ordering::SeqCst)), (Status::Done, 2), "the finished job ran a second time");
    assert_eq!(done.result, Some(json!({ "run": 2 })));
    handle.shutdown(Duration::from_secs(1)).await;
}
