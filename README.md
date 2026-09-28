# VESPER 🤖

**VESPER — Voice Exchange & Synchronous Perception-Expression Runtime.**

A real-time, full-duplex voice assistant in Rust + Tokio: a supervised cascade
(VAD → ASR → end-of-turn gate → LLM → TTS → speaker). **Silero VAD is the only
embedded model**; speech-to-text, the turn judge, the LLM and text-to-speech
all speak the **OpenAI-compatible API**, so any provider plugs in by URL.

- 🧱 **Layered**: a backend-agnostic core library (`vesper`), one crate per
  backend, and a thin composition root (`vesper-cli`).
- ⚡ **Barge-in that can't be missed**: interruption is a level-triggered
  epoch, and every turn runs as its own cancellable task.
- 🧠 **System 1 + system 2**: a small, fast *turn judge* decides on every pause
  whether the user is done. Done → the main LLM starts without waiting for the
  silence timer. Not done → a pre-voiced backchannel ("Mm-hmm.") plays while
  the user goes on.
- 📚 **Context engine**: pluggable context sources assembled under a token
  budget; history keeps what the user *heard*, not what was generated.
- 🛡️ **Resilient**: per-call deadlines, retries, provider failover, stage
  supervision and a stall watchdog.
- 🎙️ **Real-time-safe audio**: device callbacks never lock, allocate or log;
  the OS or WebRTC cancels VESPER's own voice.

---

## 🗂️ Layout

```
Cargo.toml                    workspace: one dependency table, MSRV 1.87
src/                          ── vesper (core library) ──────────────────────
├── traits/                   one contract per task (VAD, STT, TurnJudge, LLM, TTS)
├── session/                  NexusSession::awaken → SessionIo · Director · supervisor
├── stages/                   frame · pulse · scribe · oracle · chorus · echo · fillers · ledger
├── context/                  ContextEngine · pluggable sources · assembly · summary · recall · charter
├── resilience.rs             deadlines · retries · provider failover
├── interrupt/halt.rs         barge-in epoch + kill switch
├── events.rs                 bounded SessionEvent stream + Phase
├── observe.rs                Observer: events → serialisable Snapshot, fanned out
├── audio/                    PCM utils · Clause sentence splitter · band-limited resampler
├── config.rs · error.rs      Spec (validated) · Fault + transient classification
└── model_path.rs             runtime model resolver (resolve_model!)
tests/session.rs              end-to-end orchestration tests
crates/
├── vesper-cli/               composition root: TUI, config, factory, audio devices (transport)
├── openai-compat/            STT · turn judge · LLM · TTS over the OpenAI-compatible API
├── vesper-observe/           live calls over WebSocket: observe (JSON) + optional control
├── vad-silero/               Silero v6 ONNX — the one embedded model
└── vesper-build/             build-time fetch (Silero copy, ONNX Runtime; hash-pinned)
```

Dependency direction is strictly one-way: backends depend only on `vesper`,
the CLI depends on everything, and the core depends on no backend. How the
turn judge decides (which model, which prompt) lives only in `openai-compat`;
the core sees a `TurnVerdict { complete, filler }`.

---

## 🔄 How a turn flows

```
mic PCM ─► frame ─► pulse ──────► scribe ─────────────────┬──────────► oracle ──► turn task: compose ▸ LLM ▸ Clause
           (chunk)  (VAD, pause    (ASR ▸ turn judge)      │ timeout OR  (settle,        │ sentences
                     flush,         │                      │ complete    commit)         ▼
                     timeout)       │ not complete ▸ filler                        chorus (TTS ▸ resample)
                       │            └──► fillers (phrase → speech, pre-voiced) ──► echo (pacing, heard-ledger) ─► speaker PCM
                       └─► Halt::barge_in (epoch++)
```

1. **frame** re-cuts arbitrary mic chunks into fixed VAD frames.
2. **pulse** classifies speech (Silero). A short pause (`pause_flush_ms`) sends
   the speech so far to ASR without ending the turn; `silence_timeout_ms` of
   silence sends the rest marked *end of turn*. Speech during an assistant
   turn fires **barge-in**.
3. **scribe** transcribes and merges segments into one query slot. The turn
   ends on **either** trigger — no AND gate:
   - **silence timeout** → the brain starts (the queue is FIFO, so every
     earlier segment is already transcribed);
   - **turn judge** (system 1), asked after each transcript with the
     conversation from the context engine: *complete* → the brain starts now;
     *not complete* → its filler phrase goes to the **text queue** like any
     other phrase. A ruling counts only if the user said nothing newer meanwhile.
4. **oracle** starts the turn as its own task: context engine ▸ **semantic
   cache** ▸ brain. An answer an external brain prepared for a question that
   *means* about the same is a candidate; **system 1** (the judge's model,
   `AnswerCheck`) decides whether it is **delivered as it is** (straight to the
   text queue, no LLM) or given to the LLM **as context**. No candidate: the
   LLM (system 2) answers on its own, streamed and split with `Clause`. It settles when the
   turn **completes**, is **interrupted** (aborted within a teardown
   deadline), or the session dies.
5. **chorus** synthesises sentences in order, coalescing short ones, and
   resamples to the output rate. A **phrase cache** (exact text → audio) plays
   repeats — fillers are voiced at call start — without a TTS call. **echo** paces audio at most `output_lead_ms`
   ahead of real time and records when each sentence becomes audible.
6. On barge-in the turn is aborted and the text and **playback queues are
   cleared**; the context engine commits only the **heard prefix**, plus the
   unspoken rest as a note. If nothing was heard yet, the query goes back to
   the slot and merges with what the user says next.

Every stage runs under the **supervisor**, which restarts a stage that panics
or stays busy past `stage_stall_timeout_ms`. Budgets end the session cleanly
with `SessionEvent::Fatal` instead of crash-looping.

### Resilience

| Mechanism | Where | Config |
|---|---|---|
| Per-call deadline (STT, TTS, VAD, turn judge, LLM first token + inter-token stall) | `resilience.rs` | `*_timeout_ms` |
| Retry of transient failures (timeouts, 408/429/5xx, network) | `resilience.rs` | `retry_attempts`, `retry_backoff_ms` |
| Provider failover with cooldown (LLM only before the first token, so nothing is spoken twice) | `resilience.rs` | `[stt\|llm\|tts] fallbacks`, `provider_cooldown_ms` |
| A slow or failing turn judge never blocks a turn (the silence timer remains) | `resilience.rs`, `stages/scribe.rs` | `judge_timeout_ms` |
| Error budget: repeated failed turns end the call | `stages/mod.rs` | `max_consecutive_failures` |
| Stage restart + stall watchdog | `session/supervisor.rs` | `stage_stall_timeout_ms`, `max_stage_restarts` |
| Barge-in teardown deadline | `stages/oracle.rs` | `bargein_teardown_timeout_ms` |
| Bounded queues everywhere; telemetry is shed before lifecycle events | `events.rs`, `session/` | `*_queue_capacity` |

### Context engine

One actor per session (`context::ContextEngine`). It commits settled turns and
builds every prompt:

- **system block**: one section per `ContextSource`, in order: charter ▸ your
  `system_instruction` ▸ session overlay ▸ *your own sources* ▸ rolling summary
  ▸ recalled excerpts ▸ interruption note
- **messages**: recent turns (oldest trimmed to `compose_budget_tokens`) ▸ the
  current query
- **history()**: the same without a current query, for the turn judge

Add a source (user profile, retrieved documents, device state…) by
implementing `ContextSource` and passing it to `ContextEngine::spawn_with`.
LLMs are stateless, so a fallback provider sees the exact same context.
Summarisation runs off the actor loop and a failed summary loses nothing;
`[llm.summarizer]` can point it at a cheaper model.

### External agents (`Director`)

A background agent (a slow thinker, a tool runner, an app) steers a live call
through `SessionIo::director`:

| call | effect | starts |
|---|---|---|
| `interrupt()` | cuts the assistant off exactly like a user barge-in (heard prefix remembered) | now |
| `insert_event(text)` | the LLM answers the event as a turn of its own | as soon as the current answer is **generated** |
| `insert_speech(text)` | spoken verbatim (TTS only) | once the current answer is **delivered** |
| `insert_sound(pcm, rate)` | played as-is | once the current answer is **delivered** |
| `cache_answer(question, answer)` | teaches the brain's semantic cache | now |
| `clear_cache()` | empties it | now |

Inserts never cut into what is playing, never talk over the user (the user's
turn goes first) and run in order. To make one take over *now*, call
`interrupt()` first: the delivery in progress (an insert too) is dropped, and
queued inserts are kept. Every step is an event (`insert_queued`,
`insert_started`, `insert_delivered`, `insert_dropped`, `agent_interrupt`), so
the agent can follow its requests; the TUI shows them as `agent` lines.

### Observability

`vesper::Observer` sits between a session and its consumers. It stamps every
`SessionEvent` and folds the stream into a `Snapshot` of *now*: the phase, who
is talking, each stage's state, the judge's last ruling, counters, and the last
turn's latencies (**response** = user stopped → first reply audio, split into
turn detect · ASR · LLM first token · first audio). The TUI draws from it, and
`vesper-observe` streams it to any other platform:

```toml
[observe]
listen = "127.0.0.1:7878"      # ws://… — one JSON object per frame
control = true                 # also accept Director commands
```

Open `http://127.0.0.1:7878/` for the **live dashboard**: the phase orb,
both voices' waveforms, every pipeline stage, the conversation as it streams,
per-turn latency, and (with `control`) buttons to interrupt, insert and cache.
A page opened mid-call gets the conversation so far.

Frames are tagged by `kind`: `hello` (`control`), `idle`, `call_started`, `snapshot` (≤10 Hz),
`event` (`{seq, t_ms, event: {type, data}}`), `call_ended`, and `ack` / `error` for
commands. With `control` on, a client drives the `Director`:

```json
{"op": "interrupt"}
{"op": "insert_event",  "text": "The taxi has arrived."}
{"op": "insert_speech", "text": "Your order is confirmed."}
{"op": "insert_sound",  "pcm_base64": "<i16 LE mono>", "sample_rate": 16000}
{"op": "cache_answer",  "question": "When does the shop open?", "answer": "At nine."}
{"op": "clear_cache"}
```

The semantic cache needs `[cache] enabled = true` (embeddings over the
OpenAI-compatible `/embeddings`); with the judge on, its model is the system 1
that decides as-is vs as context (without it, cached answers only ever reach
the LLM as context). `semantic_cache_threshold` (0.5) only admits candidates:
with `text-embedding-3-small`, paraphrases score about 0.65–0.75 and
related-but-different questions about 0.5, and system 1 sorts those out.

Clients stay connected across calls. Transcripts are sensitive and control
steers the conversation, so keep it on loopback.

---

## 🚀 Quick start

```bash
cp config.example.toml config.toml
```

Paste an API key under `[providers.openai]` (or point the tasks at another
provider), then:

```bash
cargo run --release -p vesper-cli
```

The build copies the Silero model and fetches the ONNX Runtime library it runs
on into `~/.cache/vesper-models` (size + SHA-256 checked, never embedded in the
binary). Nothing else is downloaded.

| Env var | Effect |
|---|---|
| `VESPER_CONFIG` | config file path |
| `VESPER_MODEL_CACHE_DIR` | where the build puts Silero + ONNX Runtime |
| `VESPER_SKIP_MODEL_FETCH=1` | skip the fetch (fast `cargo check` / CI) |
| `VESPER_MODEL_DIR` | extra runtime search dir (also `<exe dir>/models/`) |
| `ORT_DYLIB_PATH` | use your own ONNX Runtime |

```bash
cargo run -p vesper-cli -- --check-config
```

```bash
VESPER_SKIP_MODEL_FETCH=1 cargo test --workspace
```

Logs go to `<data dir>/vesper/vesper.log` (`RUST_LOG=debug` for more).

**Headless calls** (demos, end-to-end checks without a microphone): the call
hears WAV files instead of the mic, each followed by `VESPER_MIC_GAP_MS`
(default 7000) of silence; replies are paced and metered but not played.

```bash
say -o q.wav --data-format=LEI16@16000 "What is the tallest mountain?"
VESPER_MIC_FILE=q.wav cargo run -p vesper-cli
```

### Echo cancellation (full duplex)

The mic stays open while VESPER speaks, so barge-in works mid-sentence.
- **macOS default (`aec-vpio`)**: the VoiceProcessingIO unit owns mic and
  speaker and removes VESPER's voice in the OS.
- **Elsewhere**: cpal streams, optionally with WebRTC AEC3 (`aec-webrtc`, needs
  meson + ninja). The reference is fed as audio enters a shallow (~100 ms)
  playback ring, so it lines up with what actually plays.

Either way, device callbacks only touch lock-free rings.

---

## ⚙️ Configuration

See [`config.example.toml`](config.example.toml): every field, its default
and what it does. Unknown keys are rejected. A config that fails to load is
never overwritten; the TUI runs on defaults and says why.

- `[providers.<name>]` holds a `base_url` + `api_key`, defined once. Presets
  for OpenAI, Groq, OpenRouter, Gemini, Together and a local server ship in
  the defaults.
- `[stt]`, `[judge]`, `[llm]`, `[tts]` each pick `provider` + `model` (+ task
  options) and may list `fallbacks`.
- `[context] system_instruction` is **the** system prompt, for every LLM.
- The TUI's **Pipeline** screen edits every `[blueprint]` and `[context]`
  field, validated by the core before anything is saved.

---

## 🔌 Using the library

```rust
use std::sync::Arc;
use vesper::{context::{ContextConfig, ContextEngine}, traits::*, Backends, NexusSession, Spec};

let llm: Arc<dyn ThinkingEngine> = Arc::new(EchoLlm);
let context = ContextEngine::spawn(ContextConfig::default(), llm.clone())?;
let backends = Backends {
    vad: Arc::new(EnergyVad::default()),
    stt: vec![Arc::new(EchoStt)],                 // primary first, then fallbacks
    llm: vec![llm],
    tts: vec![Arc::new(SineSynth::default())],
    turn_judge: None,                              // Some(..) enables early end of turn + fillers
    embedder: None,                                // Some(..) enables the semantic answer cache
    answer_check: None,                            // Some(..): system 1 may deliver cached answers as-is
};
let (session, mut io) = NexusSession::awaken(Spec::default(), backends, context)?;
// io.input_tx  ← i16 LE mono mic PCM      io.output_rx → speaker PCM
// io.events_rx → SessionEvent (on BargeIn: drop any audio you still buffer)
session.decommission().await;
```

### The task contracts

| Trait | Method | Implemented by |
|---|---|---|
| `VoiceActivation` | `is_speech(&[f32]) -> Result<bool>` | `vad-silero` (embedded), `EnergyVad` |
| `SpeechDecoder` | `transcribe(&[f32]) -> Result<Option<String>>` | `openai-compat::OpenAiStt` |
| `TurnJudge` | `judge(&history, user_said) -> Result<TurnVerdict { complete, filler }>` | `openai-compat::OpenAiJudge` |
| `ThinkingEngine` | `generate(&ChatPrompt) -> Result<TokenStream>` (stateless) | `openai-compat::OpenAiLlm` |
| `SpeechSynth` | `synthesize(&str) -> Result<Vec<f32>>`, `sample_rate_hz()` | `openai-compat::OpenAiTts` |

Mark retry-safe failures with `vesper::error::transient` (`http_error` does it
for 408/429/5xx).

---

## 🧭 Names

| Name | Backronym | Role |
|---|---|---|
| **VESPER** | Voice Exchange & Synchronous Perception-Expression Runtime | the whole runtime |
| **NexusSession** | Network of EXchanges Unifying Stages | one conversation |
| **Frame** | Frame Reassembly & Audio Metering Engine | input chunking |
| **Pulse** | Perceptual Utterance & Loudness Speech Estimator | VAD, pause flush, silence timer, barge-in |
| **Scribe** | Speech-to-Character Recognition & Inference Back-End | ASR + turn judge |
| **Verdict** | Voice End-of-turn Resolution & Dialogue-Initiation Controller | the `&` gate |
| **Oracle** | Online Reasoning And Conversational Language Engine | turn controller |
| **Chorus** | Character-to-Harmonic Output & Resynthesis Unit-System | TTS |
| **Echo** | Egress Conversion & Handoff Output | playback pacing |
| **Halt** | Handler for Asynchronous Lifecycle & Termination | barge-in epoch + kill switch |
| **Clause** | Chunked LLM-token Aggregation & Utterance Sentence Emitter | sentence splitter |
| **Spec** / **Fault** | System Parameter & Endpointing Configuration / Failure & Abnormal-state Unified Logging Type | config / errors |

---

## 🗺️ Roadmap

- [ ] WebSocket / WebRTC transport (the session is already transport-agnostic)
- [ ] Streaming STT (partial transcripts into the gate)
- [ ] Durable store behind `Recall` / a retrieval `ContextSource` (vector / graph)
- [ ] OpenTelemetry per-stage latency metrics

## 📜 License

MIT
