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
  whether the user is done and offers a filler ("Let me check.") that is spoken
  at once, while the main LLM writes the real reply.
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
├── session/                  NexusSession::awaken → SessionIo · supervisor
├── stages/                   frame · pulse · scribe · verdict · oracle · chorus · echo · ledger
├── context/                  ContextEngine · pluggable sources · assembly · summary · recall · charter
├── resilience.rs             deadlines · retries · provider failover
├── interrupt/halt.rs         barge-in epoch + kill switch
├── events.rs                 bounded SessionEvent stream + Phase
├── audio/                    PCM utils · Clause sentence splitter · band-limited resampler
├── config.rs · error.rs      Spec (validated) · Fault + transient classification
└── model_path.rs             runtime model resolver (resolve_model!)
tests/session.rs              end-to-end orchestration tests
crates/
├── vesper-cli/               composition root: TUI, config, factory, audio devices (transport)
├── openai-compat/            STT · turn judge · LLM · TTS over the OpenAI-compatible API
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
mic PCM ─► frame ─► pulse ─┬─► scribe ─► [query slot] ─┐
            (chunk) (VAD,   │   (ASR, turn judge)         ▼
                     pause, │                         verdict ──► oracle ──► turn task: filler ▸ compose ▸ LLM ▸ Clause
                     timer) │                        (AND gate)  (settle,        │ sentences
                            └─► Halt::barge_in                    commit)        ▼
                                  (epoch++)                                chorus (TTS ▸ resample) ─► echo (pacing, heard-ledger) ─► speaker PCM
```

1. **frame** re-cuts arbitrary mic chunks into fixed VAD frames.
2. **pulse** classifies speech (Silero). A short pause (`pause_flush_ms`) sends
   the speech so far to ASR without ending the turn; `silence_timeout_ms` of
   silence ends it (slow path). Speech during an assistant turn fires
   **barge-in**.
3. **scribe** transcribes and merges segments into one query slot, then asks
   the **turn judge** (system 1) about the whole query, with the conversation
   from the context engine. A ruling is kept only if the query hasn't grown.
4. **verdict** is the `&` gate. It fires once all segments are transcribed
   **and** either the silence timer expired (slow) or the judge ruled the turn
   complete while the user is quiet (fast).
5. **oracle** starts the turn as its own task. If the judge gave a **filler**,
   it is spoken first and the LLM is told it was said. Then it composes the
   prompt, streams the LLM (system 2) and splits sentences with `Clause`. It
   settles when the turn **completes**, is **interrupted** (aborted within a
   teardown deadline), or the session dies.
6. **chorus** synthesises sentences in order, coalescing short ones, and
   resamples to the output rate. **echo** paces audio at most `output_lead_ms`
   ahead of real time and records when each sentence becomes audible.
7. On barge-in, the context engine commits only the **heard prefix**, plus the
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
| A slow or failing turn judge never blocks a turn (the silence timer remains) | `resilience.rs`, `stages/verdict.rs` | `judge_timeout_ms` |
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
    turn_judge: None,                              // Some(..) enables the fast path + fillers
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
