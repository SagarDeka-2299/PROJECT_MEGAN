//! The queue's promises: one job per (kind, key), outcomes recorded, retries
//! with backoff, nothing lost across a restart, nothing run twice at once.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use vesper_jobs::{JobError, JobQueue, ListFilter, Options, Runner, Status};

fn temp_db(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("vesper-jobs-test-{}-{name}", uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("jobs.sqlite")
}

fn uuid() -> String {
    format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

fn fast(queue: JobQueue) -> Runner {
    Runner::new(queue).poll(Duration::from_millis(20)).backoff(Duration::from_millis(10), Duration::from_millis(40)).lease(Duration::from_millis(300))
}

#[test]
fn enqueueing_the_same_kind_and_key_twice_keeps_one_job() {
    let q = JobQueue::open_in_memory().unwrap();
    let a = q.enqueue("analyze", "call-1", json!({ "n": 1 }), Options::default()).unwrap();
    let b = q.enqueue("analyze", "call-1", json!({ "n": 2 }), Options::default()).unwrap();
    assert!(a.created && !b.created);
    assert_eq!(a.job.id, b.job.id);
    assert_eq!(b.job.payload, json!({ "n": 1 }), "the first payload stays");
    let other = q.enqueue("reflect", "call-1", json!({}), Options::default()).unwrap();
    assert!(other.created, "another kind with the same key is another job");
    assert_eq!(q.list(&ListFilter::default()).unwrap().len(), 2);
}

#[tokio::test]
async fn a_handler_runs_the_job_and_its_result_is_kept() {
    let q = JobQueue::open_in_memory().unwrap();
    let id = q.enqueue("double", "7", json!({ "x": 7 }), Options::default()).unwrap().job.id;
    let runner = fast(q.clone())
        .handle("double", Duration::from_secs(5), |ctx| async move { Ok(json!({ "y": ctx.job.payload["x"].as_i64().unwrap() * 2 })) })
        .spawn();
    let job = q.wait(id, Duration::from_secs(5)).await.unwrap().unwrap();
    assert_eq!(job.status, Status::Done);
    assert_eq!(job.result, Some(json!({ "y": 14 })));
    assert_eq!(job.attempts, 1);
    assert!(job.finished_at_ms.is_some());
    runner.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn retryable_failures_are_retried_until_they_succeed() {
    let q = JobQueue::open_in_memory().unwrap();
    let id = q.enqueue("flaky", "a", json!({}), Options::default().max_attempts(5)).unwrap().job.id;
    let tries = Arc::new(AtomicU32::new(0));
    let t = tries.clone();
    let runner = fast(q.clone())
        .handle("flaky", Duration::from_secs(5), move |_| {
            let t = t.clone();
            async move {
                match t.fetch_add(1, Ordering::SeqCst) {
                    0 | 1 => Err(JobError::retry("the provider is down")),
                    _ => Ok(json!("ok")),
                }
            }
        })
        .spawn();
    let job = q.wait(id, Duration::from_secs(5)).await.unwrap().unwrap();
    assert_eq!((job.status, job.attempts), (Status::Done, 3));
    assert_eq!(tries.load(Ordering::SeqCst), 3);
    assert_eq!(job.last_error, None, "a success clears the last error");
    runner.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn a_fatal_error_or_the_last_attempt_kills_the_job() {
    let q = JobQueue::open_in_memory().unwrap();
    let fatal = q.enqueue("work", "fatal", json!({}), Options::default()).unwrap().job.id;
    let spent = q.enqueue("work", "spent", json!({}), Options::default().max_attempts(2)).unwrap().job.id;
    let runner = fast(q.clone())
        .handle("work", Duration::from_secs(5), |ctx| async move {
            if ctx.job.key == "fatal" {
                Err(JobError::fatal("the call is gone"))
            } else {
                Err(JobError::retry("still down"))
            }
        })
        .spawn();
    let f = q.wait(fatal, Duration::from_secs(5)).await.unwrap().unwrap();
    assert_eq!((f.status, f.attempts), (Status::Dead, 1));
    assert!(f.last_error.unwrap().contains("the call is gone"));
    let s = q.wait(spent, Duration::from_secs(5)).await.unwrap().unwrap();
    assert_eq!((s.status, s.attempts), (Status::Dead, 2));
    runner.shutdown(Duration::from_secs(1)).await;
    // A dead job can be run again by hand.
    assert!(q.retry(spent).unwrap());
    assert_eq!(q.get(spent).unwrap().unwrap().status, Status::Queued);
}

#[tokio::test]
async fn a_hung_handler_times_out_and_is_retried() {
    let q = JobQueue::open_in_memory().unwrap();
    let id = q.enqueue("slow", "s", json!({}), Options::default().max_attempts(3)).unwrap().job.id;
    let tries = Arc::new(AtomicU32::new(0));
    let t = tries.clone();
    let runner = fast(q.clone())
        .handle("slow", Duration::from_millis(100), move |_| {
            let n = t.fetch_add(1, Ordering::SeqCst);
            async move {
                if n == 0 {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
                Ok(json!(n))
            }
        })
        .spawn();
    let job = q.wait(id, Duration::from_secs(5)).await.unwrap().unwrap();
    assert_eq!((job.status, job.result), (Status::Done, Some(json!(1))));
    runner.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn a_panicking_handler_fails_its_attempt_not_the_runner() {
    let q = JobQueue::open_in_memory().unwrap();
    let boom = q.enqueue("p", "boom", json!({}), Options::default().max_attempts(1)).unwrap().job.id;
    let fine = q.enqueue("p", "fine", json!({}), Options::default()).unwrap().job.id;
    let runner = fast(q.clone())
        .handle("p", Duration::from_secs(5), |ctx| async move {
            if ctx.job.key == "boom" {
                panic!("kaboom");
            }
            Ok(json!("fine"))
        })
        .spawn();
    let b = q.wait(boom, Duration::from_secs(5)).await.unwrap().unwrap();
    assert_eq!(b.status, Status::Dead);
    assert!(b.last_error.unwrap().contains("kaboom"));
    assert_eq!(q.wait(fine, Duration::from_secs(5)).await.unwrap().unwrap().status, Status::Done);
    assert!(!runner.is_finished());
    runner.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn jobs_survive_a_restart_and_orphans_run_again() {
    let path = temp_db("restart");
    let (queued, orphan) = {
        let q = JobQueue::open(&path).unwrap();
        let queued = q.enqueue("w", "queued", json!({}), Options::default()).unwrap().job.id;
        let orphan = q.enqueue("w", "orphan", json!({}), Options::default()).unwrap().job.id;
        // A process claims the orphan and dies mid-run (no runner: we claim by hand).
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute("UPDATE job SET status = 'running', attempts = 1, worker = 'a-dead-process', lease_until_ms = 9999999999999 WHERE id = ?1", [orphan]).unwrap();
        (queued, orphan)
    };
    let q = JobQueue::open(&path).unwrap();
    let o = q.get(orphan).unwrap().unwrap();
    assert_eq!(o.status, Status::Queued, "the dead process's job is queued again at open");
    assert!(o.last_error.unwrap().contains("interrupted"));
    let runner = fast(q.clone()).handle("w", Duration::from_secs(5), |ctx| async move { Ok(json!(ctx.job.key)) }).spawn();
    assert_eq!(q.wait(queued, Duration::from_secs(5)).await.unwrap().unwrap().status, Status::Done);
    let o = q.wait(orphan, Duration::from_secs(5)).await.unwrap().unwrap();
    assert_eq!((o.status, o.attempts), (Status::Done, 2), "the interrupted attempt counts");
    runner.shutdown(Duration::from_secs(1)).await;
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[tokio::test]
async fn many_jobs_on_many_slots_each_run_exactly_once() {
    let q = JobQueue::open_in_memory().unwrap();
    let ids: Vec<i64> = (0..40).map(|i| q.enqueue("count", &i.to_string(), json!(i), Options::default()).unwrap().job.id).collect();
    let runs = Arc::new(AtomicU32::new(0));
    let r = runs.clone();
    let runner = fast(q.clone())
        .concurrency(6)
        .handle("count", Duration::from_secs(5), move |_| {
            let r = r.clone();
            async move {
                r.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(5)).await;
                Ok(json!(null))
            }
        })
        .spawn();
    for id in ids {
        assert_eq!(q.wait(id, Duration::from_secs(10)).await.unwrap().unwrap().status, Status::Done);
    }
    assert_eq!(runs.load(Ordering::SeqCst), 40);
    let stats = q.stats().unwrap();
    assert_eq!(stats.by_status.get("done"), Some(&40));
    runner.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn delayed_jobs_wait_and_follow_ups_can_be_enqueued() {
    let q = JobQueue::open_in_memory().unwrap();
    let first = q.enqueue("analyze", "c1", json!({}), Options::default()).unwrap().job.id;
    let started = std::time::Instant::now();
    let runner = fast(q.clone())
        .handle("analyze", Duration::from_secs(5), |ctx| async move {
            ctx.queue.enqueue("reflect", &ctx.job.key, json!({ "after": "analyze" }), Options::default().delay(Duration::from_millis(150)))?;
            Ok(json!("analyzed"))
        })
        .handle("reflect", Duration::from_secs(5), |_| async move { Ok(json!("reflected")) })
        .spawn();
    assert_eq!(q.wait(first, Duration::from_secs(5)).await.unwrap().unwrap().status, Status::Done);
    let follow = loop {
        if let Some(j) = q.find("reflect", "c1").unwrap() {
            break j.id;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let job = q.wait(follow, Duration::from_secs(5)).await.unwrap().unwrap();
    assert_eq!(job.result, Some(json!("reflected")));
    assert!(started.elapsed() >= Duration::from_millis(150), "the follow-up waited for its delay");
    runner.shutdown(Duration::from_secs(1)).await;
}

#[test]
fn cancel_only_touches_jobs_that_have_not_started() {
    let q = JobQueue::open_in_memory().unwrap();
    let id = q.enqueue("w", "x", json!({}), Options::default()).unwrap().job.id;
    assert!(q.cancel(id).unwrap());
    assert!(!q.cancel(id).unwrap(), "already cancelled");
    assert_eq!(q.get(id).unwrap().unwrap().status, Status::Cancelled);
    assert_eq!(q.prune(Duration::ZERO).unwrap(), 1, "finished jobs can be pruned");
    assert!(q.get(id).unwrap().is_none());
}
