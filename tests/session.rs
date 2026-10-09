//! End-to-end orchestration tests: real session, stub backends, real time.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::{sleep, Instant};
use vesper::context::{ContextConfig, ContextEngine};
use vesper::traits::*;
use vesper::{Backends, NexusSession, SessionEvent, SessionIo, Spec};

fn spec() -> Spec {
    Spec {
        silence_timeout_ms: 120,
        pause_flush_ms: 60,
        retry_backoff_ms: 5,
        ..Spec::default()
    }
}

/// `ms` of 16 kHz i16 PCM at the given amplitude.
fn pcm(ms: usize, amp: f32) -> Vec<u8> {
    let n = 16 * ms;
    (0..n).flat_map(|i| (((amp * (i as f32 * 0.3).sin()) * 32767.0) as i16).to_le_bytes()).collect()
}

async fn say(io: &SessionIo, speech_ms: usize) {
    for _ in 0..speech_ms / 30 {
        let _ = io.input_tx.send(pcm(30, 0.3));
        sleep(Duration::from_millis(30)).await;
    }
}

async fn silence(io: &SessionIo, ms: usize) {
    for _ in 0..ms / 30 {
        let _ = io.input_tx.send(pcm(30, 0.0));
        sleep(Duration::from_millis(30)).await;
    }
}

/// Drain output + events concurrently while `f` drives the mic.
struct Rig {
    session: NexusSession,
    io: SessionIo,
    memory: ContextEngine,
}

fn start(stt: Arc<dyn SpeechDecoder>, llm: Vec<Arc<dyn ThinkingEngine>>, tts: Arc<dyn SpeechSynth>, spec: Spec) -> Rig {
    start_with(Backends { vad: Arc::new(EnergyVad::default()), stt: vec![stt], llm, tts: vec![tts], turn_judge: None, embedder: None, answer_check: None, store: None, fillers: None }, spec)
}

fn start_with(backends: Backends, spec: Spec) -> Rig {
    let memory = ContextEngine::spawn(ContextConfig::default(), backends.llm[0].clone()).unwrap();
    let (session, io) = NexusSession::awaken(spec, backends, memory.clone()).unwrap();
    Rig { session, io, memory }
}

enum Item {
    Event(SessionEvent),
    Audio(usize),
}

/// Record events and speaker output, in arrival order, for `dur` while the
/// mic plays silence.
async fn timeline(rig: &mut Rig, dur: Duration) -> Vec<Item> {
    let end = Instant::now() + dur;
    let mut items = vec![];
    while Instant::now() < end {
        let _ = rig.io.input_tx.send(pcm(30, 0.0));
        let tick = sleep(Duration::from_millis(30));
        tokio::pin!(tick);
        loop {
            tokio::select! {
                Some(e) = rig.io.events_rx.recv() => items.push(Item::Event(e)),
                Some(b) = rig.io.output_rx.recv() => items.push(Item::Audio(b.len())),
                _ = &mut tick => break,
            }
        }
    }
    items
}

async fn run_for(rig: &mut Rig, dur: Duration) -> (Vec<SessionEvent>, usize) {
    let (mut events, mut bytes) = (vec![], 0);
    for item in timeline(rig, dur).await {
        match item {
            Item::Event(e) => events.push(e),
            Item::Audio(n) => bytes += n,
        }
    }
    (events, bytes)
}

struct Words(&'static str);
#[async_trait]
impl SpeechDecoder for Words {
    async fn transcribe(&self, _: &[f32]) -> anyhow::Result<Option<String>> {
        Ok(Some(self.0.to_string()))
    }
}

/// TTS producing `secs` of quiet tone per sentence.
struct LongTone(f32);
#[async_trait]
impl SpeechSynth for LongTone {
    async fn synthesize(&self, _: &str) -> anyhow::Result<Vec<f32>> {
        Ok(vec![0.01; (16_000.0 * self.0) as usize])
    }
    fn sample_rate_hz(&self) -> u32 {
        16_000
    }
}

#[tokio::test]
async fn golden_path_hears_thinks_speaks_and_remembers() {
    let mut rig = start(Arc::new(Words("what time is it")), vec![Arc::new(EchoLlm)], Arc::new(LongTone(0.1)), spec());
    say(&rig.io, 300).await;
    let (events, bytes) = run_for(&mut rig, Duration::from_millis(2_500)).await;
    let names: Vec<String> = events.iter().map(|e| format!("{e:?}")).collect();
    let pos = |needle: &str| names.iter().position(|n| n.starts_with(needle)).unwrap_or_else(|| panic!("no {needle} in {names:#?}"));
    assert!(pos("UserTranscript") < pos("GateFired"));
    assert!(pos("GateFired") < pos("State(Thinking)"));
    assert!(pos("State(Thinking)") < pos("State(Speaking)"));
    assert!(names.iter().rposition(|n| n == "State(Listening)").unwrap() > pos("State(Speaking)"), "never returned to Listening");
    assert!(bytes > 0, "no audio reached the speaker");
    assert!(!names.iter().any(|n| n.starts_with("Error") || n.starts_with("Fatal")), "{names:#?}");

    let prompt = rig.memory.compose("next").await;
    assert_eq!(prompt.messages[0].content, "what time is it");
    assert!(prompt.messages[1].content.starts_with("I am VESPER"), "{:?}", prompt.messages);
    rig.session.decommission().await;
}

#[tokio::test]
async fn barge_in_stops_audio_and_records_only_the_heard_prefix() {
    // Each sentence is its own 1.5 s segment (no coalescing), so the reply
    // takes several seconds to play.
    let s = Spec { str_accumulator_min_len: 5, str_accumulator_max_len: 40, tts_max_segment_chars: 40, ..spec() };
    let mut rig = start(Arc::new(Words("tell me a story")), vec![Arc::new(EchoLlm)], Arc::new(LongTone(1.5)), s);
    say(&rig.io, 300).await;
    let (events, bytes_before) = run_for(&mut rig, Duration::from_millis(1_500)).await;
    assert!(events.iter().any(|e| matches!(e, SessionEvent::State(vesper::Phase::Speaking))), "never started speaking");
    assert!(bytes_before > 0);

    // User interrupts mid-reply (the interruption itself becomes the next turn).
    say(&rig.io, 150).await;
    let items = timeline(&mut rig, Duration::from_millis(800)).await;
    let barge = items.iter().position(|i| matches!(i, Item::Event(SessionEvent::BargeIn))).expect("no BargeIn");
    let next_turn = items[barge..].iter().position(|i| matches!(i, Item::Event(SessionEvent::GateFired { .. }))).map_or(items.len(), |p| barge + p);
    let leaked: usize = items[barge..next_turn].iter().map(|i| if let Item::Audio(n) = i { *n } else { 0 }).sum();
    // Only the paced lead (~200 ms ≈ 6.4 kB) may still be in flight.
    assert!(leaked <= 8_000, "old reply kept playing after barge-in: {leaked} bytes");

    let prompt = rig.memory.compose("go on").await;
    let heard = &prompt.messages[1].content;
    assert!(heard.starts_with("I am VESPER"), "{:?}", prompt.messages);
    assert!(!heard.contains("How can I help"), "unheard text stored as spoken: {heard}");
    assert!(prompt.system.contains("interrupted"), "no interruption note");
    rig.session.decommission().await;
}

struct Broken;
#[async_trait]
impl ThinkingEngine for Broken {
    async fn generate(&self, _: &ChatPrompt) -> anyhow::Result<TokenStream> {
        anyhow::bail!("401 invalid api key")
    }
}

#[tokio::test]
async fn failed_primary_llm_fails_over_to_the_next_provider() {
    let mut rig = start(Arc::new(Words("hello")), vec![Arc::new(Broken), Arc::new(EchoLlm)], Arc::new(LongTone(0.1)), spec());
    say(&rig.io, 300).await;
    let (events, bytes) = run_for(&mut rig, Duration::from_millis(2_000)).await;
    assert!(events.iter().any(|e| matches!(e, SessionEvent::ProviderFailover { slot, from: 0, to: 1, .. } if slot == "llm")), "{events:#?}");
    assert!(bytes > 0);
    rig.session.decommission().await;
}

#[tokio::test]
async fn persistent_failure_exhausts_the_error_budget_and_is_fatal() {
    let s = Spec { max_consecutive_failures: 2, ..spec() };
    let mut rig = start(Arc::new(Words("hello")), vec![Arc::new(Broken)], Arc::new(LongTone(0.1)), s);
    for _ in 0..2 {
        say(&rig.io, 300).await;
        silence(&rig.io, 300).await;
    }
    let (events, _) = run_for(&mut rig, Duration::from_millis(1_000)).await;
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Fatal(_))), "{events:#?}");
    rig.session.decommission().await;
}

/// LLM that takes a while before its first token.
struct SlowLlm(AtomicU32);
#[async_trait]
impl ThinkingEngine for SlowLlm {
    async fn generate(&self, prompt: &ChatPrompt) -> anyhow::Result<TokenStream> {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        let echo = prompt.messages.last().map(|m| m.content.clone()).unwrap_or_default();
        let first = if n == 0 { 400 } else { 0 };
        Ok(Box::pin(futures::stream::once(async move {
            sleep(Duration::from_millis(first)).await;
            Ok(format!("You said: {echo}."))
        })))
    }
}

struct Parts(AtomicU32);
#[async_trait]
impl SpeechDecoder for Parts {
    async fn transcribe(&self, _: &[f32]) -> anyhow::Result<Option<String>> {
        Ok(Some(["book a table", "for two"][self.0.fetch_add(1, Ordering::SeqCst).min(1) as usize].to_string()))
    }
}

#[tokio::test]
async fn false_start_restores_the_query_and_merges_the_continuation() {
    let llm = Arc::new(SlowLlm(AtomicU32::new(0)));
    let mut rig = start(Arc::new(Parts(AtomicU32::new(0))), vec![llm.clone()], Arc::new(LongTone(0.1)), spec());
    say(&rig.io, 300).await; // "book a table"
    silence(&rig.io, 180).await; // gate fires, LLM is still thinking…
    say(&rig.io, 300).await; // "for two" — barges in before any audio
    let (events, _) = run_for(&mut rig, Duration::from_millis(2_000)).await;
    let spoken: Vec<&String> = events.iter().filter_map(|e| match e { SessionEvent::AssistantSentence(s) => Some(s), _ => None }).collect();
    assert!(spoken.iter().any(|s| s.contains("book a table for two")), "continuation not merged: {spoken:?}");
    rig.session.decommission().await;
}

#[tokio::test]
async fn invalid_config_is_rejected_before_anything_starts() {
    let memory = ContextEngine::spawn(ContextConfig::default(), Arc::new(EchoLlm)).unwrap();
    let backends = Backends { vad: Arc::new(EnergyVad::default()), stt: vec![], llm: vec![Arc::new(EchoLlm)], tts: vec![Arc::new(SineSynth::default())], turn_judge: None, embedder: None, answer_check: None, store: None, fillers: None };
    assert!(NexusSession::awaken(Spec::default(), backends, memory).is_err());
    let s = Spec { text_queue_capacity: 0, ..Spec::default() };
    assert!(s.validate().is_err());
}

/// A system-1 judge: complete once the user said "done", else backchannels.
struct Judge;
#[async_trait]
impl TurnJudge for Judge {
    async fn judge(&self, _: &ChatPrompt, said: &str) -> anyhow::Result<TurnVerdict> {
        let complete = said.contains("done");
        Ok(TurnVerdict { complete, filler: (!complete).then(|| "Mm-hmm.".into()), ..TurnVerdict::default() })
    }
    fn fillers(&self) -> Vec<String> {
        vec!["Mm-hmm.".into()]
    }
}

fn judged(words: &'static str, s: Spec) -> Rig {
    start_with(
        Backends {
            vad: Arc::new(EnergyVad::default()),
            stt: vec![Arc::new(Words(words))],
            llm: vec![Arc::new(EchoLlm)],
            tts: vec![Arc::new(LongTone(0.1))],
            turn_judge: Some(Arc::new(Judge)),
            embedder: None,
            answer_check: None,
            store: None,
            fillers: None,
        },
        s,
    )
}

#[tokio::test]
async fn a_complete_ruling_ends_the_turn_before_the_silence_timeout() {
    // The silence timer alone would wait 3 s; the judge rules after the short pause.
    let mut rig = judged("I am done", Spec { silence_timeout_ms: 3_000, pause_flush_ms: 150, ..spec() });
    say(&rig.io, 300).await;
    let started = Instant::now();
    let mut fired = None;
    while started.elapsed() < Duration::from_millis(1_500) && fired.is_none() {
        let _ = rig.io.input_tx.send(pcm(30, 0.0));
        if let Ok(Some(SessionEvent::GateFired { path })) = tokio::time::timeout(Duration::from_millis(30), rig.io.events_rx.recv()).await {
            fired = Some(path);
        }
    }
    assert_eq!(fired, Some(vesper::GatePath::Fast), "the fast path never fired within 1.5 s");
    rig.session.decommission().await;
}

#[tokio::test]
async fn an_incomplete_ruling_plays_the_filler_and_waits_for_more_words() {
    let mut rig = judged("I want to", Spec { silence_timeout_ms: 1_000, pause_flush_ms: 150, ..spec() });
    say(&rig.io, 300).await;
    let items = timeline(&mut rig, Duration::from_millis(3_000)).await;
    assert!(items.iter().any(|i| matches!(i, Item::Audio(_))), "the filler never played");
    assert!(pos(&items, |e| matches!(e, SessionEvent::GateFired { .. })).is_none(), "the silence alone must not end an unfinished turn");
    rig.session.decommission().await;
}

#[tokio::test]
async fn the_user_cuts_a_filler_like_any_speech() {
    let mut rig = start_with(
        Backends {
            vad: Arc::new(EnergyVad::default()),
            stt: vec![Arc::new(Words("I want to"))],
            llm: vec![Arc::new(EchoLlm)],
            tts: vec![Arc::new(LongTone(2.0))], // a long filler, to talk over
            turn_judge: Some(Arc::new(Judge)),
            embedder: None,
            answer_check: None,
            store: None,
            fillers: None,
        },
        Spec { silence_timeout_ms: 1_000, pause_flush_ms: 150, ..spec() },
    );
    say(&rig.io, 300).await;
    let mut playing = false;
    let started = Instant::now();
    while !playing && started.elapsed() < Duration::from_millis(3_000) {
        let _ = rig.io.input_tx.send(pcm(30, 0.0));
        playing = matches!(tokio::time::timeout(Duration::from_millis(30), rig.io.events_rx.recv()).await, Ok(Some(SessionEvent::PlaybackQueued { .. })));
    }
    assert!(playing, "the filler never played");
    say(&rig.io, 300).await;
    let items = timeline(&mut rig, Duration::from_millis(1_500)).await;
    assert!(pos(&items, |e| matches!(e, SessionEvent::PlaybackHeld | SessionEvent::BargeIn)).is_some(), "talking over the filler must pause or cut it");
    rig.session.decommission().await;
}

// ── Director: an external agent steering the session ────────────────────────

fn pos(items: &[Item], f: impl Fn(&SessionEvent) -> bool) -> Option<usize> {
    items.iter().position(|i| matches!(i, Item::Event(e) if f(e)))
}

fn audio_between(items: &[Item], from: usize, to: usize) -> usize {
    items[from..to].iter().map(|i| if let Item::Audio(n) = i { *n } else { 0 }).sum()
}

/// Speak one question and wait until the reply is audible.
async fn until_speaking(rig: &mut Rig) {
    say(&rig.io, 300).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let _ = rig.io.input_tx.send(pcm(30, 0.0));
        if let Ok(Some(SessionEvent::State(vesper::Phase::Speaking))) = tokio::time::timeout(Duration::from_millis(30), rig.io.events_rx.recv()).await {
            return;
        }
    }
    panic!("never started speaking");
}

#[tokio::test]
async fn inserted_speech_waits_for_the_reply_to_be_delivered() {
    let mut rig = start(Arc::new(Words("hello")), vec![Arc::new(EchoLlm)], Arc::new(LongTone(0.4)), spec());
    until_speaking(&mut rig).await;
    rig.io.director.insert_speech("Your pizza is ready.").await.unwrap();
    let items = timeline(&mut rig, Duration::from_millis(4_000)).await;
    let queued = pos(&items, |e| matches!(e, SessionEvent::InsertQueued { .. })).expect("queued");
    let started = pos(&items, |e| matches!(e, SessionEvent::InsertStarted { .. })).expect("never started");
    let said = pos(&items, |e| matches!(e, SessionEvent::AssistantSentence(s) if s == "Your pizza is ready.")).expect("never spoken");
    assert!(audio_between(&items, queued, started) > 0, "the reply must keep playing until it is delivered");
    assert!(started < said && pos(&items, |e| matches!(e, SessionEvent::InsertDelivered { .. })).is_some());
    assert!(pos(&items, |e| matches!(e, SessionEvent::BargeIn)).is_none(), "an insert never interrupts");
    rig.session.decommission().await;
}

#[tokio::test]
async fn an_inserted_event_is_answered_as_soon_as_the_reply_is_generated() {
    let mut rig = start(Arc::new(Words("hello")), vec![Arc::new(EchoLlm)], Arc::new(LongTone(1.0)), spec());
    until_speaking(&mut rig).await;
    rig.io.director.insert_event("The user's taxi has arrived.").await.unwrap();
    let items = timeline(&mut rig, Duration::from_millis(6_000)).await;
    let queued = pos(&items, |e| matches!(e, SessionEvent::InsertQueued { .. })).expect("queued");
    let started = pos(&items, |e| matches!(e, SessionEvent::InsertStarted { kind: vesper::InsertKind::Event, .. })).expect("never started");
    assert!(pos(&items[queued..started], |e| matches!(e, SessionEvent::State(vesper::Phase::Listening))).is_none(), "the event's LLM turn must not wait for playback");
    assert!(pos(&items, |e| matches!(e, SessionEvent::InsertDelivered { kind: vesper::InsertKind::Event })).is_some(), "event reply never delivered");
    assert!(pos(&items, |e| matches!(e, SessionEvent::BargeIn)).is_none());
    let prompt = rig.memory.compose("next").await;
    assert!(prompt.messages.iter().any(|m| m.content.contains("taxi has arrived")), "the event is part of the conversation");
    rig.session.decommission().await;
}

#[tokio::test]
async fn agent_interrupt_cuts_like_a_barge_in_and_queued_inserts_survive() {
    let mut rig = start(Arc::new(Words("tell me a story")), vec![Arc::new(EchoLlm)], Arc::new(LongTone(1.5)), spec());
    until_speaking(&mut rig).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    rig.io.director.insert_speech("After the interruption.").await.unwrap();
    assert!(rig.io.director.interrupt(), "a reply was being delivered");
    let items = timeline(&mut rig, Duration::from_millis(3_000)).await;
    let barge = pos(&items, |e| matches!(e, SessionEvent::BargeIn)).expect("no BargeIn");
    let agent = pos(&items, |e| matches!(e, SessionEvent::AgentInterrupt)).expect("no AgentInterrupt");
    let started = pos(&items, |e| matches!(e, SessionEvent::InsertStarted { .. })).expect("the queued insert was lost");
    assert!(barge < agent && agent < started);
    assert!(audio_between(&items, barge, started) <= 8_000, "old reply kept playing after the interrupt");
    assert!(pos(&items, |e| matches!(e, SessionEvent::InsertDelivered { .. })).is_some());
    // Remembered as for a user barge-in: only what was heard, then the insert.
    let prompt = rig.memory.compose("go on").await;
    let said = &prompt.messages[1].content;
    assert!(said.starts_with("I am VESPER") && said.contains("After the interruption."), "{:?}", prompt.messages);
    assert!(!said.contains("How can I help"), "unheard text stored as spoken: {said}");
    rig.session.decommission().await;
}

#[tokio::test]
async fn inserted_sound_plays_as_is_when_idle() {
    let mut rig = start(Arc::new(Words("hello")), vec![Arc::new(EchoLlm)], Arc::new(LongTone(0.1)), spec());
    rig.io.director.insert_sound(vec![0.1; 8_000], 8_000).await.unwrap(); // 1 s at 8 kHz
    let items = timeline(&mut rig, Duration::from_millis(2_000)).await;
    let bytes = audio_between(&items, 0, items.len());
    assert!(bytes >= 30_000, "1 s at 16 kHz is 32 kB of PCM, got {bytes}");
    assert!(pos(&items, |e| matches!(e, SessionEvent::InsertDelivered { kind: vesper::InsertKind::Sound })).is_some());
    rig.session.decommission().await;
}

#[tokio::test]
async fn inserts_wait_while_the_user_speaks_and_the_user_goes_first() {
    let mut rig = start(Arc::new(Words("hello")), vec![Arc::new(EchoLlm)], Arc::new(LongTone(0.1)), spec());
    let director = rig.io.director.clone();
    let speaking = say(&rig.io, 400);
    let insert = async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        director.insert_speech("Meanwhile.").await.unwrap();
    };
    tokio::join!(speaking, insert);
    let items = timeline(&mut rig, Duration::from_millis(3_000)).await;
    let user_turn = pos(&items, |e| matches!(e, SessionEvent::GateFired { .. })).expect("no user turn");
    let started = pos(&items, |e| matches!(e, SessionEvent::InsertStarted { .. })).expect("insert never started");
    assert!(user_turn < started, "the user's turn goes before a waiting insert");
    rig.session.decommission().await;
}

/// An LLM that says whether a prepared answer reached it as context.
struct Peek;
#[async_trait]
impl ThinkingEngine for Peek {
    async fn generate(&self, prompt: &ChatPrompt) -> anyhow::Result<TokenStream> {
        let seen = if prompt.system.contains("Prepared answer") { "LLM with context." } else { "LLM on its own." };
        Ok(Box::pin(futures::stream::once(async move { Ok(seen.to_string()) })))
    }
}

/// System 1 approving cached answers that mention Paris.
struct Approve;
#[async_trait]
impl AnswerCheck for Approve {
    async fn fits(&self, _: &ChatPrompt, _: &str, _: &str, answer: &str) -> anyhow::Result<bool> {
        Ok(answer.contains("Paris"))
    }
    async fn resume(&self, _: &ChatPrompt, _: &str, _: &str, user_said: &str, _: &[String]) -> anyhow::Result<Resume> {
        Ok(if user_said.is_empty() { Resume::Continue } else { Resume::Answer })
    }
}

async fn ask(rig: &mut Rig) -> (Vec<String>, Vec<vesper::CacheRoute>) {
    say(&rig.io, 300).await;
    let (events, _) = run_for(rig, Duration::from_millis(1_500)).await;
    let spoken = events.iter().filter_map(|e| match e { SessionEvent::AssistantSentence(s) => Some(s.clone()), _ => None }).collect();
    let routes = events.iter().filter_map(|e| match e { SessionEvent::CacheLookup { route, .. } => Some(*route), _ => None }).collect();
    (spoken, routes)
}

#[tokio::test]
async fn system_one_routes_a_cached_answer_as_is_or_as_context() {
    let backends = Backends {
        vad: Arc::new(EnergyVad::default()),
        stt: vec![Arc::new(Words("what is the capital of france"))],
        llm: vec![Arc::new(Peek)],
        tts: vec![Arc::new(LongTone(0.1))],
        turn_judge: None,
        embedder: Some(Arc::new(BagOfWords)),
        answer_check: Some(Arc::new(Approve)),
        store: None,
        fillers: None,
    };
    let mut rig = start_with(backends, spec());
    let director = rig.io.director.clone();

    // Approved by system 1: spoken as it is, no LLM.
    director.cache_answer("the capital of france is what", "Paris is the capital of France.").await.unwrap();
    assert_eq!(ask(&mut rig).await, (vec!["Paris is the capital of France.".into()], vec![vesper::CacheRoute::AsIs]));

    // Rejected by system 1: the LLM answers, with the prepared answer as context.
    director.clear_cache().await.unwrap();
    director.cache_answer("the capital of france is what", "It was Lutetia in Roman times.").await.unwrap();
    assert_eq!(ask(&mut rig).await, (vec!["LLM with context.".into()], vec![vesper::CacheRoute::AsContext]));

    // Nothing close enough: the LLM on its own.
    director.clear_cache().await.unwrap();
    director.cache_answer("how tall is mount everest", "About 8,849 metres.").await.unwrap();
    assert_eq!(ask(&mut rig).await, (vec!["LLM on its own.".into()], vec![vesper::CacheRoute::Miss]));
    rig.session.decommission().await;
}

/// STT that takes `0` to answer (a slow network, a stuck stream).
struct SlowStt(Duration);
#[async_trait]
impl SpeechDecoder for SlowStt {
    async fn transcribe(&self, _: &[f32]) -> anyhow::Result<Option<String>> {
        sleep(self.0).await;
        Ok(Some("late".into()))
    }
}

#[tokio::test]
async fn a_stuck_stt_never_stalls_the_microphone_or_the_vad() {
    // The input path is unbounded (as with asyncio queues): however many
    // segments wait on a slow STT, capture and VAD keep running — so barge-in
    // and speech detection never freeze behind a transcription.
    let spec = spec();
    let mut rig = start(Arc::new(SlowStt(Duration::from_secs(3))), vec![Arc::new(EchoLlm)], Arc::new(LongTone(0.2)), spec);
    // Twelve short utterances → twelve segments queued behind the stuck STT
    // (more than any fixed-size queue on the way used to hold).
    for _ in 0..12 {
        say(&rig.io, 90).await;
        silence(&rig.io, 90).await;
    }
    let mut vad_frames = 0;
    for item in timeline(&mut rig, Duration::from_millis(600)).await {
        if let Item::Event(SessionEvent::VadFrame { .. }) = item {
            vad_frames += 1;
        }
    }
    assert!(vad_frames >= 10, "the VAD kept running while STT was stuck ({vad_frames} frames)");
    rig.session.decommission().await;
}

/// STT answering from a script, one entry per segment (`None`: no words).
struct Script(std::sync::Mutex<std::collections::VecDeque<Option<&'static str>>>);
#[async_trait]
impl SpeechDecoder for Script {
    async fn transcribe(&self, _: &[f32]) -> anyhow::Result<Option<String>> {
        Ok(self.0.lock().unwrap().pop_front().flatten().map(String::from))
    }
}

/// `secs` of tone per sentence, counting synthesis calls.
struct CountingTone(f32, AtomicU32);
#[async_trait]
impl SpeechSynth for CountingTone {
    async fn synthesize(&self, _: &str) -> anyhow::Result<Vec<f32>> {
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(vec![0.01; (16_000.0 * self.0) as usize])
    }
    fn sample_rate_hz(&self) -> u32 {
        16_000
    }
}

#[tokio::test]
async fn a_sound_without_words_pauses_the_reply_then_it_resumes_where_it_stopped() {
    // Three 1.5 s sentences; a cough 1.5 s in; STT finds no words in it.
    let s = Spec { str_accumulator_min_len: 5, str_accumulator_max_len: 40, tts_max_segment_chars: 40, ..spec() };
    let stt = Arc::new(Script(std::sync::Mutex::new([Some("tell me a story"), None, None].into())));
    let tts = Arc::new(CountingTone(1.5, AtomicU32::new(0)));
    let mut rig = start(stt, vec![Arc::new(EchoLlm)], tts.clone(), s.clone());
    say(&rig.io, 300).await;
    let (_, before) = run_for(&mut rig, Duration::from_millis(1_500)).await;
    say(&rig.io, 150).await; // the cough
    let items = timeline(&mut rig, Duration::from_millis(6_000)).await;
    let events: Vec<&SessionEvent> = items.iter().filter_map(|i| if let Item::Event(e) = i { Some(e) } else { None }).collect();
    let after: usize = items.iter().map(|i| if let Item::Audio(n) = i { *n } else { 0 }).sum();

    let held = events.iter().position(|e| matches!(e, SessionEvent::PlaybackHeld)).expect("the cough did not hold playback");
    let resumed = events.iter().position(|e| matches!(e, SessionEvent::PlaybackResumed)).expect("the reply never resumed");
    assert!(held < resumed);
    assert!(!events.iter().any(|e| matches!(e, SessionEvent::BargeIn)), "a sound without words must not cancel the reply");
    // Three sentences, plus the three trouble phrases voiced at start.
    assert_eq!(tts.1.load(Ordering::SeqCst), 3 + 3, "nothing is synthesised twice");
    let whole = 3 * 24_000 * 2; // three 1.5 s sentences of i16 at 16 kHz
    assert!(before + after >= whole, "the whole reply played: {} of {whole} bytes", before + after);
    let rewind = s.resume_rewind_ms as usize * 32; // i16 at 16 kHz
    assert!(before + after >= whole + rewind, "the resume replays the last {} ms ({} extra bytes)", s.resume_rewind_ms, before + after - whole);
    assert!(before + after <= whole + 16_000 + rewind, "only audio from the rewound cut on is resent ({} extra bytes)", before + after - whole);

    let prompt = rig.memory.compose("next").await;
    assert_eq!(prompt.messages[1].content, "I am VESPER, your voice assistant. I am always listening. How can I help you today?", "memory keeps the whole, resumed reply");
    rig.session.decommission().await;
}

#[tokio::test]
async fn words_in_the_sound_make_it_a_barge_in_cut_where_playback_was_held() {
    let s = Spec { str_accumulator_min_len: 5, str_accumulator_max_len: 40, tts_max_segment_chars: 40, ..spec() };
    let stt = Arc::new(Script(std::sync::Mutex::new([Some("tell me a story"), Some("wait stop")].into())));
    let mut rig = start(stt, vec![Arc::new(EchoLlm)], Arc::new(LongTone(1.5)), s);
    say(&rig.io, 300).await;
    run_for(&mut rig, Duration::from_millis(1_500)).await;
    say(&rig.io, 150).await;
    let (events, _) = run_for(&mut rig, Duration::from_millis(1_200)).await;
    let held = events.iter().position(|e| matches!(e, SessionEvent::PlaybackHeld)).expect("no hold");
    let barge = events.iter().position(|e| matches!(e, SessionEvent::BargeIn)).expect("words must confirm the barge-in");
    assert!(held < barge && !events.iter().any(|e| matches!(e, SessionEvent::PlaybackResumed)));
    let prompt = rig.memory.compose("go on").await;
    let heard = &prompt.messages[1].content;
    assert!(heard.starts_with("I am VESPER") && !heard.contains("How can I help"), "heard prefix ends at the hold: {heard}");
    rig.session.decommission().await;
}

/// System 1 that continues a paused answer after a backchannel, and records
/// what it was shown.
#[derive(Default)]
struct Backchannel(std::sync::Mutex<Vec<(String, String, String)>>);
#[async_trait]
impl AnswerCheck for Backchannel {
    async fn fits(&self, _: &ChatPrompt, _: &str, _: &str, _: &str) -> anyhow::Result<bool> {
        Ok(false)
    }
    async fn resume(&self, _: &ChatPrompt, heard: &str, unspoken: &str, user_said: &str, fillers: &[String]) -> anyhow::Result<Resume> {
        self.0.lock().unwrap().push((heard.into(), unspoken.into(), user_said.into()));
        Ok(match user_said.to_lowercase().trim_end_matches('.') {
            "" => Resume::Continue,
            // A listed filler by its place in the list, else a new one.
            w @ ("uh-huh" | "okay") => Resume::Filler(fillers.iter().position(|f| f.eq_ignore_ascii_case(w))),
            "and the price?" => Resume::Continue, // the rest of the answer is about it
            _ => Resume::Answer,
        })
    }
}

#[tokio::test]
async fn system_one_continues_a_paused_answer_after_a_backchannel() {
    // "uh-huh" has words, but system 1 rules it no reason to stop.
    let s = Spec { str_accumulator_min_len: 5, str_accumulator_max_len: 40, tts_max_segment_chars: 40, ..spec() };
    let system_one = Arc::new(Backchannel::default());
    let backends = Backends {
        vad: Arc::new(EnergyVad::default()),
        stt: vec![Arc::new(Script(std::sync::Mutex::new([Some("tell me a story"), Some("uh-huh")].into())))],
        llm: vec![Arc::new(EchoLlm)],
        tts: vec![Arc::new(LongTone(1.5))],
        turn_judge: None,
        embedder: None,
        answer_check: Some(system_one.clone()),
        store: None,
        fillers: None,
    };
    let mut rig = start_with(backends, s);
    say(&rig.io, 300).await;
    run_for(&mut rig, Duration::from_millis(1_500)).await;
    say(&rig.io, 150).await; // "uh-huh"
    let (events, _) = run_for(&mut rig, Duration::from_millis(5_500)).await;

    assert!(events.iter().any(|e| matches!(e, SessionEvent::PlaybackResumed)), "system 1 said go on");
    assert!(!events.iter().any(|e| matches!(e, SessionEvent::BargeIn)));
    assert_eq!(events.iter().filter(|e| matches!(e, SessionEvent::GateFired { .. })).count(), 0, "a backchannel is not a new query");
    let shown = system_one.0.lock().unwrap().clone();
    let (heard, unspoken, said) = &shown[0];
    assert!(heard.starts_with("I am") && !unspoken.is_empty() && said == "uh-huh", "system 1 sees the paused answer and the words: {shown:?}");
    let prompt = rig.memory.compose("next").await;
    // This voice reports no word timings, so where "uh-huh" fell in the answer
    // is not exactly known: the answer stays whole and the aside follows it
    // (the event keeps when it was said).
    let m: Vec<&str> = prompt.messages.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(m.len(), 3, "{m:?}");
    assert_eq!(m[0], "tell me a story");
    assert_eq!(m[1], "I am VESPER, your voice assistant. I am always listening. How can I help you today?", "the whole answer, not split at a guess");
    assert!(m[2].starts_with("uh-huh [said while you were still answering") && m[2].ends_with("next"), "the aside after it, then the new query: {m:?}");
    let aside = events.iter().find_map(|e| match e { SessionEvent::Aside { heard, ago_ms, .. } => Some((heard.clone(), *ago_ms)), _ => None });
    assert!(matches!(aside, Some((None, _))), "the event says the place is not known: {aside:?}");
    rig.session.decommission().await;
}

/// A filler bank that matches nothing and records what it learns.
#[derive(Default)]
struct Learner(std::sync::Mutex<Vec<String>>);
#[async_trait]
impl FillerBank for Learner {
    async fn matches(&self, _: &[f32]) -> anyhow::Result<Option<FillerMatch>> {
        Ok(None)
    }
    async fn phrases(&self) -> anyhow::Result<Vec<(u64, String)>> {
        Ok(vec![(7, "uh-huh".into())])
    }
    async fn learn(&self, _: &[f32], text: &str, phrase: Option<u64>) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(match phrase {
            Some(id) => format!("{text} → #{id}"),
            None => format!("{text} → new"),
        });
        Ok(())
    }
    async fn confirm(&self, _: &FillerMatch, _: &[f32], _: &str) -> anyhow::Result<bool> {
        Ok(true)
    }
}

/// The answer goes on over `said`; what the filler bank learned.
async fn learned_over(said: &'static str) -> Vec<String> {
    let s = Spec { str_accumulator_min_len: 5, str_accumulator_max_len: 40, tts_max_segment_chars: 40, ..spec() };
    let bank = Arc::new(Learner::default());
    let backends = Backends {
        vad: Arc::new(EnergyVad::default()),
        stt: vec![Arc::new(Script(std::sync::Mutex::new([Some("tell me a story"), Some(said)].into())))],
        llm: vec![Arc::new(EchoLlm)],
        tts: vec![Arc::new(LongTone(1.5))],
        turn_judge: None,
        embedder: None,
        answer_check: Some(Arc::new(Backchannel::default())),
        store: None,
        fillers: Some(bank.clone()),
    };
    let mut rig = start_with(backends, s);
    say(&rig.io, 300).await;
    run_for(&mut rig, Duration::from_millis(1_500)).await;
    say(&rig.io, 150).await;
    let (events, _) = run_for(&mut rig, Duration::from_millis(2_500)).await;
    assert!(events.iter().any(|e| matches!(e, SessionEvent::PlaybackResumed)), "system 1 said go on over {said:?}");
    rig.session.decommission().await;
    let learned = bank.0.lock().unwrap().clone();
    learned
}

#[tokio::test]
async fn only_a_backchannel_is_learned_as_a_filler() {
    assert_eq!(learned_over("uh-huh").await, ["uh-huh → #7"], "system 1 named a listed filler: its sound joins it");
    assert_eq!(learned_over("okay").await, ["okay → new"], "a filler not in the list: a new one");
    assert!(learned_over("and the price?").await.is_empty(), "a question the rest answers lets it go on, but is no filler");
}

#[tokio::test]
async fn system_one_drops_a_paused_answer_for_a_new_question() {
    let s = Spec { str_accumulator_min_len: 5, str_accumulator_max_len: 40, tts_max_segment_chars: 40, ..spec() };
    let backends = Backends {
        vad: Arc::new(EnergyVad::default()),
        stt: vec![Arc::new(Script(std::sync::Mutex::new([Some("tell me a story"), Some("wait what time is it")].into())))],
        llm: vec![Arc::new(EchoLlm)],
        tts: vec![Arc::new(LongTone(1.5))],
        turn_judge: None,
        embedder: None,
        answer_check: Some(Arc::new(Backchannel::default())),
        store: None,
        fillers: None,
    };
    let mut rig = start_with(backends, s);
    say(&rig.io, 300).await;
    run_for(&mut rig, Duration::from_millis(1_500)).await;
    say(&rig.io, 150).await;
    let (events, _) = run_for(&mut rig, Duration::from_millis(1_500)).await;
    assert!(events.iter().any(|e| matches!(e, SessionEvent::BargeIn)), "a new question drops the paused answer");
    assert!(!events.iter().any(|e| matches!(e, SessionEvent::PlaybackResumed)));
    assert!(events.iter().any(|e| matches!(e, SessionEvent::UserTranscript(t) if t == "wait what time is it")), "and becomes the next query");
    rig.session.decommission().await;
}

struct BrokenStt;
#[async_trait]
impl SpeechDecoder for BrokenStt {
    async fn transcribe(&self, _: &[f32]) -> anyhow::Result<Option<String>> {
        anyhow::bail!("stt down")
    }
}

/// Speaks only the phrases it voiced at session start; every reply fails.
struct BrokenTts;
#[async_trait]
impl SpeechSynth for BrokenTts {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        anyhow::ensure!(text.starts_with("There is something wrong"), "tts down");
        Ok(vec![0.01; 16_000])
    }
    fn sample_rate_hz(&self) -> u32 {
        16_000
    }
}

fn said(events: &[SessionEvent], part: &str) -> bool {
    events.iter().any(|e| matches!(e, SessionEvent::Error(t) if t.starts_with(&format!("There is something wrong with my {part}."))))
}

#[tokio::test]
async fn a_broken_stt_is_said_aloud() {
    let mut rig = start(Arc::new(BrokenStt), vec![Arc::new(EchoLlm)], Arc::new(LongTone(0.5)), spec());
    sleep(Duration::from_millis(100)).await; // the trouble phrases are voiced
    say(&rig.io, 300).await;
    let (events, bytes) = run_for(&mut rig, Duration::from_millis(2_000)).await;
    assert!(said(&events, "hearing"), "{events:?}");
    assert!(bytes > 0, "the phrase was played");
    rig.session.decommission().await;
}

#[tokio::test]
async fn a_broken_tts_is_said_aloud_from_the_phrase_cache() {
    let mut rig = start(Arc::new(EchoStt), vec![Arc::new(EchoLlm)], Arc::new(BrokenTts), spec());
    sleep(Duration::from_millis(100)).await;
    say(&rig.io, 300).await;
    let (events, bytes) = run_for(&mut rig, Duration::from_millis(2_000)).await;
    assert!(said(&events, "vocal cord"), "{events:?}");
    assert!(bytes >= 16_000 * 2, "the cached phrase was played ({bytes} bytes)");
    rig.session.decommission().await;
}

struct BrokenLlm;
#[async_trait]
impl ThinkingEngine for BrokenLlm {
    async fn generate(&self, _: &ChatPrompt) -> anyhow::Result<TokenStream> {
        anyhow::bail!("llm down")
    }
}

#[tokio::test]
async fn a_broken_llm_is_said_aloud() {
    let mut rig = start(Arc::new(EchoStt), vec![Arc::new(BrokenLlm)], Arc::new(LongTone(0.5)), spec());
    sleep(Duration::from_millis(100)).await;
    say(&rig.io, 300).await;
    let (events, bytes) = run_for(&mut rig, Duration::from_millis(2_000)).await;
    assert!(said(&events, "brain"), "{events:?}");
    assert!(bytes > 0, "the phrase was played");
    rig.session.decommission().await;
}

/// A voice with a live mode: each flush (a sentence) comes back as 0.5 s of
/// tone (or, `broken`, the session refuses text); `tokens`: it takes text
/// token by token. Counts its one-shot calls; logs the text sent and flushes.
struct LiveTone {
    one_shot: AtomicU32,
    broken: bool,
    tokens: bool,
    log: Arc<std::sync::Mutex<(String, u32)>>,
}

fn live_tone(broken: bool, tokens: bool) -> Arc<LiveTone> {
    Arc::new(LiveTone { one_shot: AtomicU32::new(0), broken, tokens, log: Arc::default() })
}
#[async_trait]
impl SpeechSynth for LiveTone {
    async fn synthesize(&self, _: &str) -> anyhow::Result<Vec<f32>> {
        self.one_shot.fetch_add(1, Ordering::SeqCst);
        Ok(vec![0.01; 8_000])
    }
    fn sample_rate_hz(&self) -> u32 {
        16_000
    }
    async fn live(&self, out: tokio::sync::mpsc::Sender<Voiced>) -> anyhow::Result<Option<Box<dyn LiveSpeech>>> {
        Ok(Some(Box::new(ToneSession { out, broken: self.broken, log: self.log.clone() })))
    }
    fn streams_text(&self) -> bool {
        self.tokens
    }
}
struct ToneSession {
    out: tokio::sync::mpsc::Sender<Voiced>,
    broken: bool,
    log: Arc<std::sync::Mutex<(String, u32)>>,
}
#[async_trait]
impl LiveSpeech for ToneSession {
    async fn say(&mut self, text: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!self.broken, "live session down");
        self.log.lock().unwrap().0.push_str(text);
        Ok(())
    }
    async fn flush(&mut self) -> anyhow::Result<()> {
        self.log.lock().unwrap().1 += 1;
        let _ = self.out.send(Voiced { pcm: vec![0.01; 8_000], words: Vec::new() }).await;
        Ok(())
    }
    async fn finish(self: Box<Self>) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A live voice whose connection the provider closes 100 ms after it opens.
struct ShortLived(AtomicU32);
#[async_trait]
impl SpeechSynth for ShortLived {
    async fn synthesize(&self, _: &str) -> anyhow::Result<Vec<f32>> {
        Ok(vec![0.01; 800])
    }
    fn sample_rate_hz(&self) -> u32 {
        16_000
    }
    async fn live(&self, out: tokio::sync::mpsc::Sender<Voiced>) -> anyhow::Result<Option<Box<dyn LiveSpeech>>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        tokio::spawn(async move {
            sleep(Duration::from_millis(100)).await;
            drop(out); // the provider hung up
        });
        Ok(Some(Box::new(ToneSession { out: tokio::sync::mpsc::channel(1).0, broken: false, log: Arc::default() })))
    }
    fn streams_text(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn a_live_voice_connection_that_closes_is_reported_and_reopened_at_once() {
    let tts = Arc::new(ShortLived(AtomicU32::new(0)));
    let mut rig = start(Arc::new(EchoStt), vec![Arc::new(EchoLlm)], tts.clone(), spec());
    let (events, _) = run_for(&mut rig, Duration::from_millis(2_800)).await;
    let opened = events.iter().filter(|e| matches!(e, SessionEvent::Prepared { module, ok: true, .. } if module == "tts")).count();
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Disconnected { module, .. } if module == "tts")), "{events:?}");
    assert!(opened >= 2 && tts.0.load(Ordering::SeqCst) >= 2, "reopened without waiting for a reply ({opened} opened)");
    rig.session.decommission().await;
}

const REPLY: &str = "I am VESPER, your voice assistant. I am always listening. How can I help you today?";

#[tokio::test]
async fn a_reply_is_voiced_over_one_live_session() {
    let s = Spec { str_accumulator_min_len: 5, str_accumulator_max_len: 40, tts_max_segment_chars: 40, ..spec() };
    let tts = live_tone(false, false);
    let mut rig = start(Arc::new(EchoStt), vec![Arc::new(EchoLlm)], tts.clone(), s);
    sleep(Duration::from_millis(100)).await;
    say(&rig.io, 300).await;
    let (events, bytes) = run_for(&mut rig, Duration::from_millis(3_000)).await;
    assert!(!events.iter().any(|e| matches!(e, SessionEvent::Warn(w) if w.contains("live TTS failed"))), "{events:?}");
    assert_eq!(tts.one_shot.load(Ordering::SeqCst), 3, "only the trouble phrases were voiced one-shot");
    assert!(bytes >= 2 * 8_000 * 3 / 2, "the live audio played ({bytes} bytes)");
    let prompt = rig.memory.compose("next").await;
    assert_eq!(prompt.messages[1].content, REPLY, "memory keeps the whole reply");
    rig.session.decommission().await;
}

#[tokio::test]
async fn a_failing_live_session_falls_back_to_one_request_per_sentence() {
    let s = Spec { str_accumulator_min_len: 5, str_accumulator_max_len: 40, tts_max_segment_chars: 40, ..spec() };
    let tts = live_tone(true, false);
    let mut rig = start(Arc::new(EchoStt), vec![Arc::new(EchoLlm)], tts.clone(), s);
    sleep(Duration::from_millis(100)).await;
    say(&rig.io, 300).await;
    let (events, bytes) = run_for(&mut rig, Duration::from_millis(3_000)).await;
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Warn(w) if w.contains("live TTS failed"))), "{events:?}");
    assert!(tts.one_shot.load(Ordering::SeqCst) > 3, "the reply went one request per sentence");
    assert!(bytes > 0, "and it played");
    let prompt = rig.memory.compose("next").await;
    assert_eq!(prompt.messages[1].content, REPLY, "nothing was lost");
    rig.session.decommission().await;
}

#[tokio::test]
async fn a_voice_that_takes_tokens_gets_the_reply_as_it_is_written() {
    let s = Spec { str_accumulator_min_len: 5, str_accumulator_max_len: 40, tts_max_segment_chars: 40, ..spec() };
    let tts = live_tone(false, true);
    let mut rig = start(Arc::new(EchoStt), vec![Arc::new(EchoLlm)], tts.clone(), s);
    sleep(Duration::from_millis(100)).await;
    say(&rig.io, 300).await;
    let (events, bytes) = run_for(&mut rig, Duration::from_millis(3_000)).await;
    assert!(!events.iter().any(|e| matches!(e, SessionEvent::Warn(w) if w.contains("live TTS failed"))), "{events:?}");
    let (said, flushes) = tts.log.lock().unwrap().clone();
    assert_eq!(said, REPLY, "every token, exactly as written");
    // The text accumulator's cuts (min 5): "I am VESPER," | " your voice assistant." | …
    assert_eq!(flushes, 4, "told to speak where the accumulator cuts (commas too, past min_len)");
    assert!(bytes > 0, "and it played");
    let prompt = rig.memory.compose("next").await;
    assert_eq!(prompt.messages[1].content, REPLY, "memory keeps the whole reply");
    rig.session.decommission().await;
}

#[tokio::test]
async fn tokens_go_back_into_sentences_when_the_live_session_fails() {
    let s = Spec { str_accumulator_min_len: 5, str_accumulator_max_len: 40, tts_max_segment_chars: 40, ..spec() };
    let tts = live_tone(true, true);
    let mut rig = start(Arc::new(EchoStt), vec![Arc::new(EchoLlm)], tts.clone(), s);
    sleep(Duration::from_millis(100)).await;
    say(&rig.io, 300).await;
    let (events, bytes) = run_for(&mut rig, Duration::from_millis(3_000)).await;
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Warn(w) if w.contains("live TTS failed"))), "{events:?}");
    let one_shot = tts.one_shot.load(Ordering::SeqCst) - 3; // the trouble phrases
    assert!((1..=4).contains(&one_shot), "a request per sentence, not per token ({one_shot})");
    assert!(bytes > 0);
    let prompt = rig.memory.compose("next").await;
    assert_eq!(prompt.messages[1].content, REPLY, "nothing was lost");
    rig.session.decommission().await;
}
