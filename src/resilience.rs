//! # `resilience` — deadlines, retries and provider failover
//!
//! Every backend call the cascade makes goes through this module, so the
//! stages stay free of timeout/retry plumbing:
//!
//! - **Deadline** — each call is bounded by its `Spec` timeout; an expiry is a
//!   transient failure. Nothing can hang a stage.
//! - **Retry** — transient failures ([`crate::error::is_transient`]) are retried
//!   `retry_attempts` times with a constant short backoff (fine for real time).
//!   Permanent failures are never retried.
//! - **Failover** — a slot may hold several providers in priority order. A
//!   provider that fails (after its retries) is skipped for
//!   `provider_cooldown_ms`, then lazily tried again; if all are cooling down
//!   they are all tried anyway, primary first.
//! - **No replay** — the LLM only fails over before its first token; TTS
//!   synthesises a whole sentence before any of it is queued for playback, so a
//!   retried or failed-over sentence can never be heard twice.

use std::future::Future;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;

use crate::config::Spec;
use crate::error::{is_transient, transient};
use crate::events::{Events, SessionEvent};
use crate::traits::{
    AnswerCheck, ChatPrompt, SpeechDecoder, SpeechSynth, ThinkingEngine, TokenStream, TurnJudge, TurnVerdict,
    VoiceActivation,
};

/// Deadline + retry budget for one kind of call.
#[derive(Debug, Clone, Copy)]
pub struct CallPolicy {
    pub timeout: Duration,
    pub retries: u32,
    pub backoff: Duration,
}

/// Run `fut` under `timeout`; an expiry becomes a transient error.
pub async fn deadline<T>(
    timeout: Duration,
    what: &str,
    fut: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    match tokio::time::timeout(timeout, fut).await {
        Ok(r) => r,
        Err(_) => Err(transient(anyhow::anyhow!("{what} timed out after {timeout:?}"))),
    }
}

/// Run `call` with the policy's deadline, retrying transient failures.
pub async fn attempt<T, F, Fut>(policy: CallPolicy, what: &str, mut call: F) -> anyhow::Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = anyhow::Result<T>>,
{
    let mut tries = 0;
    loop {
        match deadline(policy.timeout, what, call()).await {
            Ok(v) => return Ok(v),
            Err(e) if is_transient(&e) && tries < policy.retries => {
                tries += 1;
                tracing::debug!(target: "resilience", what, tries, "retrying: {e:#}");
                tokio::time::sleep(policy.backoff).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// An ordered provider chain with cooldown-based health tracking.
struct Chain<T: ?Sized> {
    slot: &'static str,
    providers: Vec<Arc<T>>,
    /// Per provider: "skip until" in ms since `epoch` (0 = healthy).
    down_until: Vec<AtomicU64>,
    last_used: AtomicUsize,
    cooldown: Duration,
    epoch: Instant,
    events: Events,
}

impl<T: ?Sized> Chain<T> {
    fn new(slot: &'static str, providers: Vec<Arc<T>>, cooldown: Duration, events: Events) -> Self {
        let down_until = providers.iter().map(|_| AtomicU64::new(0)).collect();
        Self { slot, providers, down_until, last_used: AtomicUsize::new(0), cooldown, epoch: Instant::now(), events }
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    /// Healthy providers first (priority order), then cooling-down ones.
    fn order(&self) -> Vec<usize> {
        let now = self.now_ms();
        let (mut up, down): (Vec<usize>, Vec<usize>) = (0..self.providers.len())
            .partition(|&i| self.down_until[i].load(Ordering::Relaxed) <= now);
        up.extend(down);
        up
    }

    fn succeeded(&self, i: usize, reason: &str) {
        self.down_until[i].store(0, Ordering::Relaxed);
        let prev = self.last_used.swap(i, Ordering::Relaxed);
        if prev != i {
            self.events.emit(SessionEvent::ProviderFailover {
                slot: self.slot,
                from: prev,
                to: i,
                reason: reason.to_string(),
            });
        }
    }

    fn failed(&self, i: usize) {
        let until = self.now_ms() + self.cooldown.as_millis() as u64;
        self.down_until[i].store(until.max(1), Ordering::Relaxed);
    }

    /// Try providers in order until one succeeds.
    async fn call<R, F, Fut>(&self, mut f: F) -> anyhow::Result<R>
    where
        F: FnMut(usize, Arc<T>) -> Fut,
        Fut: Future<Output = anyhow::Result<R>>,
    {
        let mut last_err = None;
        for i in self.order() {
            match f(i, self.providers[i].clone()).await {
                Ok(r) => {
                    let reason = last_err.as_ref().map(|e: &anyhow::Error| format!("{e:#}")).unwrap_or_default();
                    self.succeeded(i, &reason);
                    return Ok(r);
                }
                Err(e) => {
                    tracing::warn!(target: "resilience", slot = self.slot, provider = i, "provider failed: {e:#}");
                    self.failed(i);
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("{}: no providers configured", self.slot)))
    }
}

/// Speech-to-text with deadlines, retries and failover.
pub struct Stt {
    chain: Chain<dyn SpeechDecoder>,
    policy: CallPolicy,
}

impl Stt {
    pub fn new(providers: Vec<Arc<dyn SpeechDecoder>>, spec: &Spec, events: Events) -> Self {
        Self { chain: Chain::new("stt", providers, Spec::ms(spec.provider_cooldown_ms), events), policy: policy(spec, spec.stt_timeout_ms) }
    }

    pub async fn transcribe(&self, pcm: &[f32]) -> anyhow::Result<Option<String>> {
        self.chain
            .call(|_, p| async move { attempt(self.policy, "stt", || p.transcribe(pcm)).await })
            .await
    }
}

/// Text-to-speech with deadlines, retries and failover. Returns the audio and
/// the rate of the provider that produced it.
pub struct Tts {
    chain: Chain<dyn SpeechSynth>,
    policy: CallPolicy,
    phrases: Mutex<PhraseCache>,
}

/// Synthesised speech; `cached` = replayed from the phrase cache, no TTS call.
pub struct Speech {
    pub pcm: Vec<f32>,
    pub rate: u32,
    pub cached: bool,
}

/// Audio kept for repeated phrases (fillers, acknowledgements).
const PHRASE_CACHE_SECONDS: f32 = 120.0;

/// Phrase → its speech, keyed by the exact text. Oldest out once the total
/// audio passes [`PHRASE_CACHE_SECONDS`].
#[derive(Default)]
struct PhraseCache {
    audio: std::collections::HashMap<String, (Arc<[f32]>, u32)>,
    order: std::collections::VecDeque<String>,
    seconds: f32,
}

impl PhraseCache {
    fn get(&self, text: &str) -> Option<(Arc<[f32]>, u32)> {
        self.audio.get(text).cloned()
    }

    fn put(&mut self, text: &str, pcm: &[f32], rate: u32) {
        let secs = pcm.len() as f32 / rate.max(1) as f32;
        if secs > PHRASE_CACHE_SECONDS || self.audio.contains_key(text) {
            return;
        }
        while self.seconds + secs > PHRASE_CACHE_SECONDS {
            let Some(old) = self.order.pop_front() else { break };
            if let Some((pcm, rate)) = self.audio.remove(&old) {
                self.seconds -= pcm.len() as f32 / rate.max(1) as f32;
            }
        }
        self.audio.insert(text.to_string(), (pcm.into(), rate));
        self.order.push_back(text.to_string());
        self.seconds += secs;
    }
}

impl Tts {
    pub fn new(providers: Vec<Arc<dyn SpeechSynth>>, spec: &Spec, events: Events) -> Self {
        Self {
            chain: Chain::new("tts", providers, Spec::ms(spec.provider_cooldown_ms), events),
            policy: policy(spec, spec.tts_timeout_ms),
            phrases: Mutex::default(),
        }
    }

    /// Speech for `text`: from the phrase cache when this exact text was
    /// synthesised before, otherwise from the provider chain (then cached).
    pub async fn synthesize(&self, text: &str) -> anyhow::Result<Speech> {
        let key = text.trim();
        if let Some((pcm, rate)) = self.phrases.lock().unwrap_or_else(|p| p.into_inner()).get(key) {
            return Ok(Speech { pcm: pcm.to_vec(), rate, cached: true });
        }
        let (pcm, rate) = self
            .chain
            .call(|_, p| async move {
                let pcm = attempt(self.policy, "tts", || p.synthesize(text)).await?;
                Ok((pcm, p.sample_rate_hz()))
            })
            .await?;
        if !pcm.is_empty() {
            self.phrases.lock().unwrap_or_else(|p| p.into_inner()).put(key, &pcm, rate);
        }
        Ok(Speech { pcm, rate, cached: false })
    }
}

/// LLM with a first-token deadline, retries and failover before the first
/// token, and an inter-token stall deadline afterwards.
pub struct Llm {
    chain: Chain<dyn ThinkingEngine>,
    policy: CallPolicy,
    stall: Duration,
}

impl Llm {
    pub fn new(providers: Vec<Arc<dyn ThinkingEngine>>, spec: &Spec, events: Events) -> Self {
        Self {
            chain: Chain::new("llm", providers, Spec::ms(spec.provider_cooldown_ms), events),
            policy: policy(spec, spec.llm_first_token_timeout_ms),
            stall: Spec::ms(spec.llm_stall_timeout_ms),
        }
    }

    pub async fn generate(&self, prompt: &ChatPrompt) -> anyhow::Result<TokenStream> {
        let (first, rest) = self
            .chain
            .call(|_, p| async move {
                attempt(self.policy, "llm first token", || {
                    let p = p.clone();
                    async move {
                        let mut s = p.generate(prompt).await?;
                        match s.next().await {
                            Some(Ok(tok)) => Ok((Some(tok), s)),
                            Some(Err(e)) => Err(e),
                            None => Ok((None, s)),
                        }
                    }
                })
                .await
            })
            .await?;
        let stall = self.stall;
        let tail = futures::stream::unfold(Some(rest), move |state| async move {
            let mut s = state?;
            match tokio::time::timeout(stall, s.next()).await {
                Ok(Some(item)) => Some((item, Some(s))),
                Ok(None) => None,
                Err(_) => Some((Err(transient(anyhow::anyhow!("llm stream stalled for {stall:?}"))), None)),
            }
        });
        Ok(Box::pin(futures::stream::iter(first.map(Ok)).chain(tail)))
    }
}

/// VAD with a per-call deadline (single provider; a VAD must be local).
pub struct Vad {
    inner: Arc<dyn VoiceActivation>,
    timeout: Duration,
}

impl Vad {
    pub fn new(inner: Arc<dyn VoiceActivation>, spec: &Spec) -> Self {
        Self { inner, timeout: Spec::ms(spec.vad_timeout_ms) }
    }

    pub async fn is_speech(&self, chunk: &[f32]) -> anyhow::Result<bool> {
        deadline(self.timeout, "vad", self.inner.is_speech(chunk)).await
    }
}

/// The optional turn judge with a per-call deadline. A slow or failing judge
/// can never wedge a turn: the silence timer always remains.
#[derive(Clone)]
pub struct Judge {
    inner: Option<Arc<dyn TurnJudge>>,
    timeout: Duration,
}

impl Judge {
    pub fn new(inner: Option<Arc<dyn TurnJudge>>, spec: &Spec) -> Self {
        Self { inner, timeout: Spec::ms(spec.judge_timeout_ms) }
    }

    pub fn armed(&self) -> bool {
        self.inner.is_some()
    }

    pub fn fillers(&self) -> Vec<String> {
        self.inner.as_ref().map(|j| j.fillers()).unwrap_or_default()
    }

    pub async fn judge(&self, history: &ChatPrompt, user_said: &str) -> anyhow::Result<TurnVerdict> {
        let judge = self.inner.as_ref().ok_or_else(|| anyhow::anyhow!("no turn judge"))?;
        deadline(self.timeout, "turn judge", judge.judge(history, user_said)).await
    }
}

fn policy(spec: &Spec, timeout_ms: u64) -> CallPolicy {
    CallPolicy {
        timeout: Spec::ms(timeout_ms),
        retries: spec.retry_attempts,
        backoff: Spec::ms(spec.retry_backoff_ms),
    }
}

/// System 1's verdict on a cached answer, bounded by `judge_timeout_ms`.
/// No checker, a failure or a timeout all mean "as context" (the safe way).
pub struct Check {
    inner: Option<Arc<dyn AnswerCheck>>,
    timeout: Duration,
}

impl Check {
    pub fn new(inner: Option<Arc<dyn AnswerCheck>>, spec: &Spec) -> Self {
        Self { inner, timeout: Spec::ms(spec.judge_timeout_ms) }
    }

    pub async fn fits(&self, history: &ChatPrompt, user_said: &str, question: &str, answer: &str) -> bool {
        let Some(check) = &self.inner else { return false };
        match deadline(self.timeout, "answer check", check.fits(history, user_said, question, answer)).await {
            Ok(fits) => fits,
            Err(e) => {
                tracing::warn!(target: "oracle", "answer check failed: {e:#}");
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::AtomicU32;

    fn spec() -> Spec {
        Spec { stt_timeout_ms: 50, retry_backoff_ms: 1, llm_first_token_timeout_ms: 50, llm_stall_timeout_ms: 50, ..Spec::default() }
    }

    struct Flaky {
        calls: AtomicU32,
        fail_first: u32,
        permanent: bool,
    }

    #[async_trait]
    impl SpeechDecoder for Flaky {
        async fn transcribe(&self, _: &[f32]) -> anyhow::Result<Option<String>> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n < self.fail_first {
                let e = anyhow::anyhow!("boom {n}");
                return Err(if self.permanent { e } else { transient(e) });
            }
            Ok(Some("ok".into()))
        }
    }

    struct Hang;
    #[async_trait]
    impl SpeechDecoder for Hang {
        async fn transcribe(&self, _: &[f32]) -> anyhow::Result<Option<String>> {
            std::future::pending().await
        }
    }

    fn flaky(fail_first: u32, permanent: bool) -> Arc<Flaky> {
        Arc::new(Flaky { calls: AtomicU32::new(0), fail_first, permanent })
    }

    #[tokio::test]
    async fn transient_failure_is_retried() {
        let (ev, _rx) = Events::channel(64);
        let p = flaky(1, false);
        let stt = Stt::new(vec![p.clone()], &spec(), ev);
        assert_eq!(stt.transcribe(&[]).await.unwrap().as_deref(), Some("ok"));
        assert_eq!(p.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn permanent_failure_is_not_retried_but_fails_over() {
        let (ev, mut rx) = Events::channel(64);
        let a = flaky(u32::MAX, true);
        let b = flaky(0, false);
        let stt = Stt::new(vec![a.clone(), b.clone()], &spec(), ev);
        assert_eq!(stt.transcribe(&[]).await.unwrap().as_deref(), Some("ok"));
        assert_eq!(a.calls.load(Ordering::SeqCst), 1, "permanent error retried");
        assert!(matches!(rx.try_recv(), Ok(SessionEvent::ProviderFailover { from: 0, to: 1, .. })));
        // The failed primary is now cooling down → the secondary is tried first.
        stt.transcribe(&[]).await.unwrap();
        assert_eq!(a.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn hung_provider_times_out_then_fails_over() {
        let (ev, _rx) = Events::channel(64);
        let stt = Stt::new(vec![Arc::new(Hang), flaky(0, false)], &spec(), ev);
        let r = tokio::time::timeout(Duration::from_secs(2), stt.transcribe(&[])).await;
        assert_eq!(r.expect("deadline not enforced").unwrap().as_deref(), Some("ok"));
    }

    struct StallingLlm;
    #[async_trait]
    impl ThinkingEngine for StallingLlm {
        async fn generate(&self, _: &ChatPrompt) -> anyhow::Result<TokenStream> {
            let s = futures::stream::iter([Ok("hi ".to_string())]).chain(futures::stream::pending());
            Ok(Box::pin(s))
        }
    }

    #[tokio::test]
    async fn llm_stall_ends_stream_with_error() {
        let (ev, _rx) = Events::channel(64);
        let llm = Llm::new(vec![Arc::new(StallingLlm)], &spec(), ev);
        let items: Vec<_> = llm.generate(&ChatPrompt::default()).await.unwrap().collect().await;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].as_deref().unwrap(), "hi ");
        assert!(items[1].as_ref().is_err_and(is_transient));
    }

    struct Counting(AtomicU32);
    #[async_trait]
    impl SpeechSynth for Counting {
        async fn synthesize(&self, _: &str) -> anyhow::Result<Vec<f32>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(vec![0.1; 1_600])
        }
        fn sample_rate_hz(&self) -> u32 {
            16_000
        }
    }

    #[tokio::test]
    async fn a_repeated_phrase_plays_from_the_cache_without_a_tts_call() {
        let (events, _rx) = Events::channel(16);
        let synth = Arc::new(Counting(AtomicU32::new(0)));
        let tts = Tts::new(vec![synth.clone()], &Spec::default(), events);
        assert!(!tts.synthesize("Go on.").await.unwrap().cached);
        let again = tts.synthesize(" Go on. ").await.unwrap();
        assert!(again.cached && again.pcm.len() == 1_600);
        assert!(!tts.synthesize("Mm-hmm.").await.unwrap().cached, "a different phrase is synthesised");
        assert_eq!(synth.0.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn the_phrase_cache_evicts_oldest_past_its_audio_budget() {
        let mut c = PhraseCache::default();
        let minute = vec![0.0; 60 * 1_000];
        c.put("a", &minute, 1_000);
        c.put("b", &minute, 1_000);
        c.put("c", &minute, 1_000); // 180 s > 120 s budget: "a" goes
        assert!(c.get("a").is_none() && c.get("b").is_some() && c.get("c").is_some());
    }
}
