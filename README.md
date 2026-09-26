# VESPER 🤖

**VESPER — Voice Exchange & Synchronous Perception-Expression Runtime.**

A real-time, full-duplex voice assistant in Rust + Tokio: a supervised cascade
(VAD → ASR → end-of-turn gate → LLM → TTS → speaker) where every backend is a
plug-in, the default stack runs **fully on-device**, and cloud providers are a
config change away.

- 🧱 **Layered**: a backend-agnostic core library (`vesper`), one crate per
  backend, and a thin composition root (`vesper-cli`).
- ⚡ **Barge-in that can't be missed**: interruption is a level-triggered
  epoch, and every turn runs as its own cancellable task.
- 🧠 **Honest memory**: the history stores what the user *heard*, not what was
  generated. Old turns are summarised in the background.
- 🛡️ **Resilient**: per-call deadlines, retries, provider failover, stage
  supervision and a stall watchdog.
- 🎙️ **Real-time-safe audio**: device callbacks never lock, allocate or log;
  the OS or WebRTC cancels VESPER's own voice.

---

## 🗂️ Layout

```
Cargo.toml                    workspace: one dependency table, MSRV 1.87
src/                          ── vesper (core library) ──────────────────────
├── traits/                   the plug-in contracts (VAD, STT, LLM, TTS, EOU)
├── session/                  NexusSession::awaken → SessionIo · supervisor
├── stages/                   frame · pulse · scribe · verdict · oracle · chorus · echo · ledger
├── resilience.rs             deadlines · retries · provider failover
├── memory/                   Engram actor · ChatPrompt compose · summary · recall · charter
├── interrupt/halt.rs         barge-in epoch + kill switch
├── events.rs                 bounded SessionEvent stream + Phase
├── audio/                    PCM utils · Clause sentence splitter · band-limited resampler
├── config.rs · error.rs      Spec (validated) · Fault + transient classification
└── model_path.rs             runtime model resolver (resolve_model!)
tests/session.rs              end-to-end orchestration tests
crates/
├── vesper-cli/               composition root: TUI, config, factory, audio devices
├── vesper-build/             build-time model fetch (streamed, size + SHA-256 pinned)
├── vesper-ort/               shared ONNX Runtime setup (CoreML / CUDA provider)
├── llm-local                 Gemma 4 GGUF via llama.cpp          (default LLM)
├── llm-openai                any OpenAI-compatible API (OpenAI, Gemini, OpenRouter, Groq, Ollama…)
├── asr-whisper               whisper.cpp small                   (default STT)
├── asr-sensevoice            sherpa-onnx SenseVoice
├── stt-deepgram              Deepgram (cloud)
├── tts-supertonic            Supertonic 3 ONNX                   (default TTS)
├── tts-kokoro                Kokoro-82M ONNX
├── tts-deepgram · tts-elevenlabs   cloud TTS
├── vad-silero                Silero v6 ONNX                      (default VAD)
├── vad-earshot               pure-Rust VAD
├── turn-detector-smart-v3    audio end-of-turn                   (default)
└── turn-detector-livekit     text end-of-turn                    (default)
```

Dependency direction is strictly one-way: backends depend only on `vesper`,
the CLI depends on everything, and the core depends on no backend.

---

## 🔄 How a turn flows

```
mic PCM ─► frame ─► pulse ─┬─► scribe ─► [query slot] ─┐
            (chunk) (VAD,   │   (ASR, text EOU)          ▼
                     timer, │                         verdict ──► oracle ──► turn task: compose ▸ LLM ▸ Clause
                     audio  │                        (AND gate)  (settle,        │ sentences
                     EOU)   └─► Halt::barge_in                    commit)        ▼
                                  (epoch++)                                chorus (TTS ▸ resample) ─► echo (pacing, heard-ledger) ─► speaker PCM
```

1. **frame** re-cuts arbitrary mic chunks into fixed VAD frames.
2. **pulse** classifies speech, keeps the utterance, and after
   `silence_timeout_ms` of silence hands it to ASR and trips the silence timer.
   If the user speaks while the assistant turn is active, it fires **barge-in**.
3. **scribe** transcribes and merges segments into one query slot. It
   optionally runs the text end-of-turn model.
4. **verdict** is the `&` gate. It fires once all segments are transcribed
   **and** either the silence timer expired (slow path) or the audio and text
   end-of-turn models agree (fast path).
5. **oracle** starts the turn as its own task: compose the prompt from memory,
   stream the LLM, and split sentences with `Clause`. It then waits until the
   turn **completes** (last audio played), is **interrupted** (task aborted
   within a teardown deadline), or the session dies.
6. **chorus** synthesises sentences in order, coalescing short ones, and
   resamples to the output rate. **echo** paces audio out at most
   `output_lead_ms` ahead of real time and records when each sentence becomes
   audible.
7. On barge-in, memory commits only the **heard prefix**, plus the unspoken
   rest as a note. If nothing was heard yet, the query goes back to the slot
   and merges with what the user says next.

Every stage runs under the **supervisor**, which restarts a stage that panics
or stays busy past `stage_stall_timeout_ms`. Budgets end the session cleanly
with `SessionEvent::Fatal` instead of crash-looping.

### Resilience

| Mechanism | Where | Config |
|---|---|---|
| Per-call deadline (STT, TTS, VAD, EOU, LLM first token + inter-token stall) | `resilience.rs` | `*_timeout_ms` |
| Retry of transient failures (timeouts, 408/429/5xx, network) | `resilience.rs` | `retry_attempts`, `retry_backoff_ms` |
| Provider failover with cooldown (LLM only before the first token, so nothing is spoken twice) | `resilience.rs` | `[stt\|tts\|llm] fallbacks`, `provider_cooldown_ms` |
| Error budget: repeated failed turns end the call | `stages/mod.rs` | `max_consecutive_failures` |
| Stage restart + stall watchdog | `session/supervisor.rs` | `stage_stall_timeout_ms`, `max_stage_restarts` |
| Barge-in teardown deadline | `stages/oracle.rs` | `bargein_teardown_timeout_ms` |
| Bounded queues everywhere; telemetry is shed before lifecycle events | `events.rs`, `session/` | `*_queue_capacity` |

### Memory (Engram)

One actor per session. It commits settled turns and composes a structured
`ChatPrompt`:

- **system**: charter ▸ talking contract ▸ your `system_instruction` ▸
  session overlay ▸ rolling summary ▸ recalled excerpts
- **messages**: recent turns (oldest trimmed to budget) ▸ the current query

LLM backends are stateless, so a fallback provider sees the exact same
context. Summarisation runs off the actor loop, and a failed summary loses
nothing. `[llm] summarizer` can point it at a different (e.g. cheaper) model.

---

## 🚀 Quick start

```bash
cp config.example.toml config.toml
```

```bash
cargo run --release -p vesper-cli
```

The **first build fetches the default models** (Gemma 4 E2B, Whisper small,
Supertonic 3, Smart-Turn v3, LiveKit turn detector, ONNX Runtime; ~4.2 GB)
into `~/.cache/vesper-models`. Each file is streamed to disk and checked
against a pinned size and SHA-256. Nothing is ever embedded in the binary or
downloaded at runtime.

| Env var | Effect |
|---|---|
| `VESPER_MODEL_CACHE_DIR` | where builds put models (default `~/.cache/vesper-models`) |
| `VESPER_SKIP_MODEL_FETCH=1` | skip fetching (fast `cargo check` / CI) |
| `VESPER_MODEL_DIR` | extra runtime search dir (also `<exe dir>/models/`) |
| `VESPER_CONFIG` | config file path |
| `ORT_DYLIB_PATH` | use your own ONNX Runtime |

**Shipping a binary**: copy the models dir next to it as `models/`.

Useful commands:

```bash
cargo run -p vesper-cli -- --check-config
```

```bash
VESPER_SKIP_MODEL_FETCH=1 cargo test --workspace
```

Model-loading tests are `#[ignore]`d; run them with `-- --ignored` once
models are fetched. Logs go to `<data dir>/vesper/vesper.log`
(`RUST_LOG=debug` for more).

### Build features (`vesper-cli`)

Default: `silero whisper supertonic smartv3 livekit-turn local-llm aec-vpio`.
Cloud providers (Deepgram, ElevenLabs, OpenAI-compatible, Gemini) are always
compiled in.

| Feature | Adds |
|---|---|
| `kokoro`, `sensevoice`, `earshot` | alternative local TTS / STT / VAD |
| `gemma-e4b` (on `llm-local`) | the larger Gemma 4 E4B |
| `aec-webrtc` | WebRTC AEC3 echo cancellation for the cpal backend (needs meson + ninja) |
| `offline`, `all-local` | bundles |

`--no-default-features` gives a cloud-only binary with an RMS energy VAD. The
TUI only offers backends that are compiled in.

### Echo cancellation (full duplex)

The mic stays open while VESPER speaks, so barge-in works mid-sentence.
- **macOS default (`aec-vpio`)**: the VoiceProcessingIO unit owns mic and
  speaker and removes VESPER's voice in the OS.
- **Elsewhere**: cpal streams, optionally with WebRTC AEC3. The reference is
  fed as audio enters a shallow (~100 ms) playback ring, so it lines up with
  what actually plays.

Either way, device callbacks only touch lock-free rings.

---

## ⚙️ Configuration

See [`config.example.toml`](config.example.toml): every field, its default
and what it does. Unknown keys are rejected. A config that fails to load is
never overwritten; the TUI runs on defaults and says why.

- `[memory] system_instruction` is **the** system prompt, for every LLM.
- `backend = "…"` picks the active provider per slot. `fallbacks = […]` lists
  the ones to fail over to.
- The **Pipeline** screen in the TUI edits every `[blueprint]` and `[memory]`
  field, with the core's validation applied before anything is saved.

---

## 🔌 Using the library

```rust
use std::sync::Arc;
use vesper::{memory::{EngramConfig, EngramHandle}, traits::*, Backends, NexusSession, SessionEvent, Spec};

let llm: Arc<dyn ThinkingEngine> = Arc::new(EchoLlm);
let memory = EngramHandle::spawn(EngramConfig::default(), llm.clone())?;
let backends = Backends {
    vad: Arc::new(EnergyVad::default()),
    stt: vec![Arc::new(EchoStt)],                 // primary first, then fallbacks
    llm: vec![llm],
    tts: vec![Arc::new(SineSynth::default())],
    audio_eou: None,
    text_eou: None,
};
let (session, mut io) = NexusSession::awaken(Spec::default(), backends, memory)?;
// io.input_tx  ← i16 LE mono mic PCM      io.output_rx → speaker PCM
// io.events_rx → SessionEvent (on BargeIn: drop any audio you still buffer)
session.decommission().await;
```

### Writing a backend

Implement one trait from `vesper::traits`:

| Trait | Method | Notes |
|---|---|---|
| `VoiceActivation` | `is_speech(&[f32]) -> Result<bool>` | errors are surfaced, never a silent `false` |
| `SpeechDecoder` | `transcribe(&[f32]) -> Result<Option<String>>` | one finished utterance |
| `ThinkingEngine` | `generate(&ChatPrompt) -> Result<TokenStream>` | stateless; `Err` items = truncated stream |
| `SpeechSynth` | `synthesize(&str) -> Result<Vec<f32>>`, `sample_rate_hz()` | native rate; the core resamples |
| `AudioTurnDetector` / `TextTurnDetector` | `predict(…) -> Result<f32>` | fast-path end-of-turn |

Mark retry-safe failures with `vesper::error::transient`. For HTTP there is
`vesper::error::http_error`, which treats 408/429/5xx as transient. For
weights, fetch them in `build.rs` with `vesper_build::provide(&[Model { … }])`
and locate them at runtime with `vesper::resolve_model!("file", override)`.

---

## 🧭 Names

| Name | Backronym | Role |
|---|---|---|
| **VESPER** | Voice Exchange & Synchronous Perception-Expression Runtime | the whole runtime |
| **NexusSession** | Network of EXchanges Unifying Stages | one conversation |
| **Frame** | Frame Reassembly & Audio Metering Engine | input chunking |
| **Pulse** | Perceptual Utterance & Loudness Speech Estimator | VAD, silence timer, barge-in |
| **Scribe** | Speech-to-Character Recognition & Inference Back-End | ASR + text EOU |
| **Verdict** | Voice End-of-turn Resolution & Dialogue-Initiation Controller | the `&` gate |
| **Oracle** | Online Reasoning And Conversational Language Engine | turn controller |
| **Chorus** | Character-to-Harmonic Output & Resynthesis Unit-System | TTS |
| **Echo** | Egress Conversion & Handoff Output | playback pacing |
| **Engram** | Encoded Narrative & Grounded Recall Augmentation Module | memory |
| **Halt** | Handler for Asynchronous Lifecycle & Termination | barge-in epoch + kill switch |
| **Clause** | Chunked LLM-token Aggregation & Utterance Sentence Emitter | sentence splitter |
| **Spec** / **Fault** | System Parameter & Endpointing Configuration / Failure & Abnormal-state Unified Logging Type | config / errors |

---

## 🗺️ Roadmap

- [ ] WebSocket / WebRTC transport (the session is already transport-agnostic)
- [ ] Streaming STT (partial transcripts into the gate)
- [ ] Durable memory store behind `Recall` (vector / graph)
- [ ] OpenTelemetry per-stage latency metrics

## 📜 License

MIT
