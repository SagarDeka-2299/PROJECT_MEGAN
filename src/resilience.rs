//! # `resilience` — retries and provider failover
//!
//! Every backend call the cascade makes goes through this module, so the
//! stages stay free of retry plumbing:
//!
//! - **No deadlines** — a call takes as long as it takes (local models and
//!   providers alike); stages are joined by queues, so a slow one only makes
//!   its queue longer. The one deadline left is the semantic cache lookup
//!   ([`deadline`]): a slow lookup is just a miss.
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
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use tokio::sync::{mpsc, Notify};

use crate::config::Spec;
use crate::error::{is_transient, transient};
use crate::events::{Events, SessionEvent};
use crate::traits::{
    AnswerCheck, ChatPrompt, LiveSpeech, SpeechDecoder, SpeechSynth, ThinkingEngine, TokenStream, TurnJudge, TurnVerdict,
    VoiceActivation, Voiced, Word,
};

/// Retry budget for one kind of call.
#[derive(Debug, Clone, Copy)]
pub struct CallPolicy {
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

/// Run `call`, retrying transient failures.
pub async fn attempt<T, F, Fut>(policy: CallPolicy, what: &str, mut call: F) -> anyhow::Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = anyhow::Result<T>>,
{
    let mut tries = 0;
    loop {
        match call().await {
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
                slot: self.slot.into(),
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
        Self { chain: Chain::new("stt", providers, Spec::ms(spec.provider_cooldown_ms), events), policy: policy(spec) }
    }

    /// What happens to the primary provider's live connection (see
    /// [`SpeechDecoder::links`]).
    pub fn links(&self) -> Option<mpsc::UnboundedReceiver<crate::traits::Link>> {
        self.chain.providers.first()?.links()
    }

    pub async fn transcribe(&self, pcm: &[f32]) -> anyhow::Result<Option<String>> {
        self.chain
            .call(|_, p| async move { attempt(self.policy, "stt", || p.transcribe(pcm)).await })
            .await
    }

    /// Captured audio for streaming providers (every one, so a failover
    /// target has heard it too).
    pub fn feed(&self, pcm: &[f32]) {
        self.chain.providers.iter().for_each(|p| p.feed(pcm));
    }

    pub fn discard(&self) {
        self.chain.providers.iter().for_each(|p| p.discard());
    }

    /// The live words of the first provider that streams them.
    pub fn hearing(&self) -> Option<tokio::sync::watch::Receiver<String>> {
        self.chain.providers.iter().find_map(|p| p.hearing())
    }
}

/// A live voice session that lived less than this is reopened only after
/// this long (a provider that closes each one at once is not hammered).
const LIVE_REOPEN_MIN: Duration = Duration::from_secs(2);

/// Text-to-speech with deadlines, retries and failover. Returns the audio and
/// the rate of the provider that produced it.
pub struct Tts {
    chain: Chain<dyn SpeechSynth>,
    policy: CallPolicy,
    phrases: Mutex<PhraseCache>,
    /// The live session kept open across replies (see [`Tts::prepare_live`]).
    ready: tokio::sync::Mutex<Option<Prep>>,
    events: Events,
}

/// A live session opened before the reply that will use it, its audio rate
/// and where its audio arrives.
pub struct ReadyLive {
    pub session: Box<dyn LiveSpeech>,
    pub rate: u32,
    pub rx: mpsc::Receiver<Voiced>,
}

enum Prep {
    Opening(tokio::task::JoinHandle<Option<ReadyLive>>),
    Ready(ReadyLive),
}

/// Synthesised speech; `cached` = replayed from the phrase cache, no TTS call.
pub struct Speech {
    pub pcm: Vec<f32>,
    pub rate: u32,
    pub cached: bool,
    /// The sentence's word timings so far (see [`Voiced::words`]).
    pub words: Vec<Word>,
}

/// A phrase's audio, its rate and its word timings.
type Phrase = (Arc<[f32]>, u32, Arc<[Word]>);

/// Audio kept for repeated phrases (fillers, acknowledgements).
const PHRASE_CACHE_SECONDS: f32 = 120.0;

/// Phrase → its speech, keyed by the exact text. Oldest out once the total
/// audio passes [`PHRASE_CACHE_SECONDS`].
#[derive(Default)]
struct PhraseCache {
    audio: std::collections::HashMap<String, Phrase>,
    order: std::collections::VecDeque<String>,
    seconds: f32,
}

impl PhraseCache {
    fn get(&self, text: &str) -> Option<Phrase> {
        self.audio.get(text).cloned()
    }

    fn put(&mut self, text: &str, pcm: &[f32], rate: u32, words: &[Word]) {
        let secs = pcm.len() as f32 / rate.max(1) as f32;
        if secs > PHRASE_CACHE_SECONDS || self.audio.contains_key(text) {
            return;
        }
        while self.seconds + secs > PHRASE_CACHE_SECONDS {
            let Some(old) = self.order.pop_front() else { break };
            if let Some((pcm, rate, _)) = self.audio.remove(&old) {
                self.seconds -= pcm.len() as f32 / rate.max(1) as f32;
            }
        }
        self.audio.insert(text.to_string(), (pcm.into(), rate, words.into()));
        self.order.push_back(text.to_string());
        self.seconds += secs;
    }
}

impl Tts {
    pub fn new(providers: Vec<Arc<dyn SpeechSynth>>, spec: &Spec, events: Events) -> Self {
        Self {
            chain: Chain::new("tts", providers, Spec::ms(spec.provider_cooldown_ms), events.clone()),
            policy: policy(spec),
            phrases: Mutex::default(),
            ready: tokio::sync::Mutex::new(None),
            events,
        }
    }

    /// Make sure a live session is open (or opening) for the next reply, in
    /// the background: nothing if one is, a new one if it is not (never
    /// opened, or closed). The primary voice must stream text.
    pub fn prepare_live(self: &Arc<Self>) {
        if !self.streams_text() {
            return;
        }
        let this = self.clone();
        tokio::spawn(async move {
            let mut slot = this.ready.lock().await;
            // One done opening is looked at (it may have closed since).
            let ready = match slot.take() {
                Some(Prep::Opening(h)) if !h.is_finished() => Some(Prep::Opening(h)),
                Some(Prep::Opening(h)) => h.await.ok().flatten().map(Prep::Ready),
                other => other,
            };
            *slot = ready.filter(|p| !matches!(p, Prep::Ready(r) if r.rx.is_closed()));
            if slot.is_none() {
                let opener = this.clone();
                *slot = Some(Prep::Opening(tokio::spawn(async move { opener.open_live().await })));
            }
        });
    }

    /// Open a live session now (reported as [`SessionEvent::Prepared`]). Its
    /// audio passes through a watcher, so the session closing — idle or
    /// mid-reply, by the provider or by a barge-in — is seen at once:
    /// reported ([`SessionEvent::Disconnected`]) and a new one opened.
    async fn open_live(self: &Arc<Self>) -> Option<ReadyLive> {
        let started = Instant::now();
        let (tx, mut from_voice) = mpsc::channel(64);
        let opened = self.live(&tx).await;
        drop(tx); // the session holds the sender: `from_voice` closes when it ends
        let ms = started.elapsed().as_millis() as u64;
        self.events.emit(SessionEvent::Prepared { module: "tts".into(), what: "live voice connection".into(), ms, ok: opened.is_some() });
        let (session, rate) = opened?;
        let (out, rx) = mpsc::channel(64);
        let this = Arc::downgrade(self);
        tokio::spawn(async move {
            let opened = Instant::now();
            while let Some(v) = from_voice.recv().await {
                if out.send(v).await.is_err() {
                    break; // the reply dropped the session (a barge-in)
                }
            }
            drop(out); // `rx` closes: whoever holds the session sees it ended
            match this.upgrade() {
                Some(tts) => tts.events.emit(SessionEvent::Disconnected { module: "tts".into(), what: "live voice connection closed".into() }),
                None => return, // the call is over
            }
            if opened.elapsed() < LIVE_REOPEN_MIN {
                tokio::time::sleep(LIVE_REOPEN_MIN).await; // one that closes at once: not in a tight loop
            }
            if let Some(tts) = this.upgrade() {
                tts.prepare_live();
            }
        });
        Some(ReadyLive { session, rate, rx })
    }

    /// The live session for a reply: the open one (waiting if it is still
    /// opening), checked first — a closed one is replaced by a new one now.
    /// Audio still queued from an earlier reply is dropped.
    pub async fn take_live(self: &Arc<Self>) -> Option<ReadyLive> {
        let prep = self.ready.lock().await.take();
        let kept = match prep {
            Some(Prep::Ready(r)) => Some(r),
            Some(Prep::Opening(h)) => h.await.ok().flatten(),
            None => None,
        };
        let mut live = match kept.filter(|r| !r.rx.is_closed()) {
            Some(r) => r,
            None => self.open_live().await?,
        };
        while live.rx.try_recv().is_ok() {}
        Some(live)
    }

    /// A taken session that was not used, kept for the next reply.
    pub async fn give_back(&self, ready: ReadyLive) {
        let mut slot = self.ready.lock().await;
        if slot.is_none() {
            *slot = Some(Prep::Ready(ready));
        }
    }

    /// Stream the speech for `text` to `out`, piece by piece (each piece
    /// carries its rate). A cached phrase goes as one piece. A provider may be
    /// retried or failed over only until its first piece went out — after
    /// that, a break ends the sentence early rather than repeat what played.
    pub async fn synthesize_stream(&self, text: &str, out: &mpsc::Sender<Speech>) -> anyhow::Result<()> {
        let key = text.trim();
        let hit = self.phrases.lock().unwrap_or_else(|p| p.into_inner()).get(key);
        if let Some((pcm, rate, words)) = hit {
            let _ = out.send(Speech { pcm: pcm.to_vec(), rate, cached: true, words: words.to_vec() }).await;
            return Ok(());
        }
        let sent = std::sync::atomic::AtomicBool::new(false);
        let whole = self
            .chain
            .call(|_, p| {
                let sent = &sent;
                async move {
                    let mut tries = 0;
                    loop {
                        match self.stream_once(&p, text, out, sent).await {
                            Ok((whole, words)) => return Ok((whole, p.sample_rate_hz(), words)),
                            Err(e) if sent.load(Ordering::Relaxed) => {
                                tracing::warn!(target: "resilience", "tts stream broke mid-sentence: {e:#}");
                                return Ok((Vec::new(), p.sample_rate_hz(), Vec::new())); // partial: never cached
                            }
                            Err(e) if is_transient(&e) && tries < self.policy.retries => {
                                tries += 1;
                                tokio::time::sleep(self.policy.backoff).await;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                }
            })
            .await?;
        if !whole.0.is_empty() {
            self.phrases.lock().unwrap_or_else(|p| p.into_inner()).put(key, &whole.0, whole.1, &whole.2);
        }
        Ok(())
    }

    /// One provider's stream of `text` to `out`. Returns the whole audio and
    /// its last word timings.
    async fn stream_once(&self, p: &Arc<dyn SpeechSynth>, text: &str, out: &mpsc::Sender<Speech>, sent: &std::sync::atomic::AtomicBool) -> anyhow::Result<(Vec<f32>, Vec<Word>)> {
        let rate = p.sample_rate_hz();
        let (tx, mut rx) = mpsc::channel::<Voiced>(64);
        let synth = p.synthesize_stream(text, &tx);
        tokio::pin!(synth);
        let (mut whole, mut timings) = (Vec::new(), Vec::new());
        loop {
            let Voiced { pcm, words } = tokio::select! {
                r = &mut synth => {
                    while let Ok(Voiced { pcm, words }) = rx.try_recv() {
                        whole.extend_from_slice(&pcm);
                        if !words.is_empty() {
                            timings.clone_from(&words);
                        }
                        let _ = out.send(Speech { pcm, rate, cached: false, words }).await;
                    }
                    return r.map(|()| (whole, timings));
                }
                piece = rx.recv() => match piece {
                    Some(piece) => piece,
                    None => unreachable!("the sender lives in this frame"),
                },
            };
            sent.store(true, Ordering::Relaxed);
            whole.extend_from_slice(&pcm);
            if !words.is_empty() {
                timings.clone_from(&words);
            }
            if out.send(Speech { pcm, rate, cached: false, words }).await.is_err() {
                return Ok((whole, timings)); // the listener is gone (barge-in)
            }
        }
    }

    /// A live session for one reply on the first provider that has one,
    /// with its audio rate; its audio goes to `out`. `None`: no provider has
    /// one, or opening failed — the reply is voiced sentence by sentence.
    pub async fn live(&self, out: &mpsc::Sender<Voiced>) -> Option<(Box<dyn LiveSpeech>, u32)> {
        for p in &self.chain.providers {
            match p.live(out.clone()).await {
                Ok(Some(session)) => return Some((session, p.sample_rate_hz())),
                Ok(None) => {}
                Err(e) => tracing::warn!(target: "chorus", "live TTS did not open — voicing sentence by sentence: {e:#}"),
            }
        }
        None
    }

    /// The primary voice takes a reply token by token (see
    /// [`SpeechSynth::streams_text`]).
    pub fn streams_text(&self) -> bool {
        self.chain.providers.first().is_some_and(|p| p.streams_text())
    }

    /// `text` from the phrase cache only (no provider call), if it is there.
    pub fn cached(&self, text: &str) -> Option<Speech> {
        let (pcm, rate, words) = self.phrases.lock().unwrap_or_else(|p| p.into_inner()).get(text.trim())?;
        Some(Speech { pcm: pcm.to_vec(), rate, cached: true, words: words.to_vec() })
    }

    /// Speech for `text`: from the phrase cache when this exact text was
    /// synthesised before, otherwise from the provider chain (then cached).
    pub async fn synthesize(&self, text: &str) -> anyhow::Result<Speech> {
        let key = text.trim();
        if let Some((pcm, rate, words)) = self.phrases.lock().unwrap_or_else(|p| p.into_inner()).get(key) {
            return Ok(Speech { pcm: pcm.to_vec(), rate, cached: true, words: words.to_vec() });
        }
        let (pcm, rate) = self
            .chain
            .call(|_, p| async move {
                let pcm = attempt(self.policy, "tts", || p.synthesize(text)).await?;
                Ok((pcm, p.sample_rate_hz()))
            })
            .await?;
        if !pcm.is_empty() {
            self.phrases.lock().unwrap_or_else(|p| p.into_inner()).put(key, &pcm, rate, &[]);
        }
        Ok(Speech { pcm, rate, cached: false, words: Vec::new() })
    }
}

/// LLM with retries and failover before the first token.
pub struct Llm {
    chain: Chain<dyn ThinkingEngine>,
    policy: CallPolicy,
    /// Replies being generated now, and a wake-up when that drops to none.
    busy: Arc<AtomicUsize>,
    idle: Arc<Notify>,
    /// The prompt to warm next (the latest wins) and whether a warm-up task runs.
    pending: Arc<Mutex<Option<ChatPrompt>>>,
    warming: Arc<AtomicBool>,
    events: Events,
}

/// Counts a reply as generating until its stream is dropped.
struct Generating(Arc<AtomicUsize>, Arc<Notify>);

impl Drop for Generating {
    fn drop(&mut self) {
        if self.0.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.1.notify_one();
        }
    }
}

impl Llm {
    pub fn new(providers: Vec<Arc<dyn ThinkingEngine>>, spec: &Spec, events: Events) -> Self {
        Self {
            chain: Chain::new("llm", providers, Spec::ms(spec.provider_cooldown_ms), events.clone()),
            policy: policy(spec),
            busy: Arc::default(),
            idle: Arc::default(),
            pending: Arc::default(),
            warming: Arc::default(),
            events,
        }
    }

    /// Warm the primary provider's prompt cache with `prompt` (the start of
    /// the next request) as soon as no reply is generating; a newer prompt
    /// replaces one still waiting. Reported as [`SessionEvent::Prepared`].
    pub fn warm_when_free(&self, prompt: ChatPrompt) {
        *self.pending.lock().unwrap_or_else(|p| p.into_inner()) = Some(prompt);
        if self.warming.swap(true, Ordering::SeqCst) {
            return; // the running warm-up task takes it
        }
        let Some(provider) = self.chain.providers.first().cloned() else { return };
        let (busy, idle, pending, warming, events) = (self.busy.clone(), self.idle.clone(), self.pending.clone(), self.warming.clone(), self.events.clone());
        tokio::spawn(async move {
            loop {
                while busy.load(Ordering::SeqCst) > 0 {
                    idle.notified().await;
                }
                let Some(prompt) = pending.lock().unwrap_or_else(|p| p.into_inner()).take() else {
                    warming.store(false, Ordering::SeqCst);
                    // A prompt set as this was ending: carry on with it (once).
                    if pending.lock().unwrap_or_else(|p| p.into_inner()).is_some() && !warming.swap(true, Ordering::SeqCst) {
                        continue;
                    }
                    break;
                };
                let started = Instant::now();
                let r = provider.warm(&prompt).await;
                let ms = started.elapsed().as_millis() as u64;
                if let Err(e) = &r {
                    tracing::warn!(target: "llm", "prompt cache warm-up failed: {e:#}");
                }
                events.emit(SessionEvent::Prepared { module: "llm".into(), what: format!("LLM prompt cache warmed ({} turns)", prompt.messages.len()), ms, ok: r.is_ok() });
            }
        });
    }

    pub async fn generate(&self, prompt: &ChatPrompt) -> anyhow::Result<TokenStream> {
        self.busy.fetch_add(1, Ordering::SeqCst);
        let generating = Generating(self.busy.clone(), self.idle.clone()); // until the stream is dropped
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
        Ok(Box::pin(futures::stream::iter(first.map(Ok)).chain(rest).map(move |item| {
            let _ = &generating;
            item
        })))
    }
}

/// The VAD (single provider; a VAD must be local: no deadline, the mic
/// queues before it).
pub struct Vad {
    inner: Arc<dyn VoiceActivation>,
}

impl Vad {
    pub fn new(inner: Arc<dyn VoiceActivation>) -> Self {
        Self { inner }
    }

    pub fn lag_ms(&self) -> u32 {
        self.inner.lag_ms()
    }

    pub fn assistant_speaking(&self, on: bool) {
        self.inner.assistant_speaking(on)
    }

    pub async fn filter(&self, chunk: &[f32]) -> anyhow::Result<Vec<(Vec<f32>, bool)>> {
        self.inner.filter(chunk).await
    }

    pub fn take_split(&self) -> Option<(Vec<f32>, Option<usize>, usize)> {
        self.inner.take_split()
    }
}

/// Attempts per system 1 call. System 1 has no time limit (the turn waits
/// for its verdict); only temporary errors (network, 408/429/5xx, a garbled
/// reply) are asked again. A permanent one (bad key, bad request, a choice
/// it does not offer) or the last failure: the caller does what it does
/// without a system 1.
const SYSTEM1_TRIES: u32 = 3;

async fn system1<T, Fut>(what: &str, mut call: impl FnMut() -> Fut) -> anyhow::Result<T>
where
    Fut: Future<Output = anyhow::Result<T>>,
{
    let mut attempt = 1;
    loop {
        match call().await {
            Ok(v) => return Ok(v),
            Err(e) if attempt < SYSTEM1_TRIES && is_transient(&e) => tracing::warn!(target: "system1", attempt, "{what} failed, asking again: {e:#}"),
            Err(e) => return Err(e.context(format!("{what} failed (try {attempt})"))),
        }
        attempt += 1;
    }
}

/// The optional turn judge (system 1). Failing it is the same as not having
/// it: the silence timer ends the turn.
#[derive(Clone)]
pub struct Judge {
    inner: Option<Arc<dyn TurnJudge>>,
}

impl Judge {
    pub fn new(inner: Option<Arc<dyn TurnJudge>>) -> Self {
        Self { inner }
    }

    pub fn armed(&self) -> bool {
        self.inner.is_some()
    }

    pub fn fillers(&self) -> Vec<String> {
        self.inner.as_ref().map(|j| j.fillers()).unwrap_or_default()
    }

    pub async fn judge(&self, history: &ChatPrompt, user_said: &str) -> anyhow::Result<TurnVerdict> {
        let judge = self.inner.as_ref().ok_or_else(|| anyhow::anyhow!("no turn judge"))?;
        system1("turn judge", || judge.judge(history, user_said)).await
    }
}

fn policy(spec: &Spec) -> CallPolicy {
    CallPolicy {
        retries: spec.retry_attempts,
        backoff: Spec::ms(spec.retry_backoff_ms),
    }
}

/// System 1's checks on a cached answer and on a paused one. Failing them
/// is the same as not having them: a cached answer is only context, and a
/// paused answer goes on only over a sound without words.
pub struct Check {
    inner: Option<Arc<dyn AnswerCheck>>,
}

impl Check {
    pub fn new(inner: Option<Arc<dyn AnswerCheck>>) -> Self {
        Self { inner }
    }

    /// System 1 on a paused answer, or `None` without one or when it failed
    /// (the caller decides then).
    pub async fn resume(&self, history: &ChatPrompt, heard: &str, unspoken: &str, user_said: &str, fillers: &[String]) -> Option<crate::traits::Resume> {
        let check = self.inner.as_ref()?;
        match system1("resume check", || check.resume(history, heard, unspoken, user_said, fillers)).await {
            Ok(go_on) => Some(go_on),
            Err(e) => {
                tracing::warn!(target: "scribe", "resume check gave up: {e:#}");
                None
            }
        }
    }

    pub async fn fits(&self, history: &ChatPrompt, user_said: &str, question: &str, answer: &str) -> bool {
        let Some(check) = &self.inner else { return false };
        match system1("answer check", || check.fits(history, user_said, question, answer)).await {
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
        Spec { retry_backoff_ms: 1, ..Spec::default() }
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
        c.put("a", &minute, 1_000, &[]);
        c.put("b", &minute, 1_000, &[]);
        c.put("c", &minute, 1_000, &[]); // 180 s > 120 s budget: "a" goes
        assert!(c.get("a").is_none() && c.get("b").is_some() && c.get("c").is_some());
    }

    #[tokio::test]
    async fn system1_is_asked_again_only_after_a_temporary_error() {
        let calls = AtomicU32::new(0);
        let flaky = || async { if calls.fetch_add(1, Ordering::SeqCst) < 2 { Err(transient(anyhow::anyhow!("503"))) } else { Ok(7) } };
        assert_eq!(system1("t", flaky).await.unwrap(), 7, "the third try answers");
        let calls = AtomicU32::new(0);
        let down = || async { calls.fetch_add(1, Ordering::SeqCst); Err::<u8, _>(transient(anyhow::anyhow!("503"))) };
        assert!(system1("t", down).await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), SYSTEM1_TRIES);
        let calls = AtomicU32::new(0);
        let bad_key = || async { calls.fetch_add(1, Ordering::SeqCst); Err::<u8, _>(anyhow::anyhow!("401")) };
        assert!(system1("t", bad_key).await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1, "a permanent error is not asked again");
    }
}
