# VESPER 🤖

**VESPER — Voice Exchange & Synchronous Perception-Expression Runtime.**

A **Rust + Tokio** implementation of a real-time, full-duplex voice-agent cascade pipeline.  
Each voice conversation runs as one isolated, async worker — fast, deterministic, and cleanly cancellable.

---

## 🎭 About the Name

The system and its subsystems use **backronyms** — pronounceable names with a real
systematic full-form describing the subsystem's function. The top-level runtime is
**VESPER**; each stage and major component has its own (see the naming table below).

---

## 🗂️ Project Structure

```
VESPER/
├── Cargo.toml
├── README.md
└── src/
    ├── lib.rs              ← Public API re-exports
    ├── main.rs             ← Demo binary (stub pipeline, no real AI)
    ├── config.rs           ← Spec
    ├── error.rs            ← Fault
    │
    ├── audio/
    │   ├── mod.rs
    │   ├── wave.rs  ← PCM ↔ f32 conversions (WAVE)
    │   └── accumulator.rs  ← AudioAccumulator + Clause
    │
    ├── traits/
    │   ├── mod.rs
    │   ├── voice_activation.rs  ← VoiceActivation trait (VAD) + EnergyVad stub
    │   ├── speech_decoder.rs    ← SpeechDecoder trait (ASR) + EchoStt stub
    │   ├── speech_synth.rs      ← SpeechSynth trait (TTS) + SineSynth stub
    │   ├── thinking_engine.rs   ← ThinkingEngine trait (LLM) + EchoLlm stub
    │   └── turn_detector.rs     ← AudioTurnDetector + TextTurnDetector traits (fast path)
    │
    ├── interrupt/
    │   ├── mod.rs
    │   └── halt.rs   ← Halt (barge-in bus + KillSwitch)
    │
    ├── memory/                  ← 🆕 Engram — multi-modal context memory
    │   ├── mod.rs
    │   ├── modality.rs          ← NeuralImpression (multi-modal ingest events)
    │   ├── modality_buffer.rs   ← ModalityBuffer (timestamped ring buffer)
    │   ├── context_query.rs     ← ContextQuery + ContextLayout (extraction descriptor)
    │   ├── context_payload.rs   ← ContextPayload + render() → LLM prompt
    │   ├── checkpoint.rs        ← PerfectRecall trait + VoidRecall stub
    │   ├── config.rs            ← EngramConfig
    │   └── memory_node.rs       ← Engram actor + EngramHandle
    │
    ├── stages/
    │   ├── mod.rs
    │   ├── frame.rs          ← Stage 0: Input ingestion
    │   ├── pulse.rs   ← Stage 1+2: VAD + silence timer
    │   ├── scribe.rs        ← Stage 3+4: ASR transcription
    │   ├── verdict.rs     ← Stage 5: AND gate state machine
    │   ├── oracle.rs         ← Stage 7: LLM token streaming
    │   ├── chorus.rs        ← Stage 8: TTS synthesis
    │   └── echo.rs         ← Stage 9: Playback output
    │
    └── session/
        ├── mod.rs
        └── nexus_session.rs     ← NexusSession — the full orchestrator
```

---

## 🧭 Naming Convention (Backronyms)

Each subsystem is a pronounceable name with a systematic full-form describing its job.

| Code Concept | Name | Backronym / full-form |
|---|---|---|
| Top-level runtime | `vesper` | **V**oice **E**xchange & **S**ynchronous **P**erception-**E**xpression **R**untime |
| Main conversation worker | `NexusSession` | **NEXUS** — Network of EXchanges Unifying Stages |
| Stage 0: Input ingestion | `Frame` | **FRAME** — Frame Reassembly & Audio Metering Engine |
| Stage 1+2: VAD + timer + audio-EOU | `Pulse` | **PULSE** — Perceptual Utterance & Loudness Speech Estimator |
| Stage 3+4: ASR + text-EOU | `Scribe` | **SCRIBE** — Speech-to-Character Recognition & Inference Back-End |
| Stage 5: endpoint gate | `Verdict` | **VERDICT** — Voice End-of-turn Resolution & Dialogue-Initiation Controller |
| Stage 6: Memory actor | `Engram` | **ENGRAM** — Encoded Narrative & Grounded Recall Augmentation Module |
| Stage 7: LLM thinking | `Oracle` | **ORACLE** — Online Reasoning And Conversational Language Engine |
| Stage 8: TTS voice | `Chorus` | **CHORUS** — Character-to-Harmonic Output & Resynthesis Unit-System |
| Stage 9: Audio output | `Echo` | **ECHO** — Egress Conversion & Handoff Output |
| Barge-in / kill interrupt bus | `Halt` | **HALT** — Handler for Asynchronous Lifecycle & Termination |
| Sentence splitter | `Clause` | **CLAUSE** — Chunked LLM-token Aggregation & Utterance Sentence Emitter |
| Audio utilities module | `wave` | **WAVE** — Waveform Audio Vector Encoding |
| Configuration struct | `Spec` | **SPEC** — System Parameter & Endpointing Configuration |
| Error enum | `Fault` | **FAULT** — Failure & Abnormal-state Unified Logging Type |
| Pipeline state machine | `Phase` | Listening / Hearing / Thinking / Speaking |
| Memory handle | `EngramHandle` | Clone-able reference to the session's memory actor |
| Memory ingest events | `NeuralImpression` | Multi-modal inputs flowing into the Engram |
| Memory persistence trait | `PerfectRecall` | Pluggable durable-store interface (`VoidRecall` = no-op stub) |
| Context query / output | `ContextQuery` / `ContextPayload` | Context-assembly request and rendered prompt |
| VAD / ASR / TTS / LLM stubs | `EnergyVad` / `EchoStt` / `SineSynth` / `EchoLlm` | Backend-free stubs for local development |

---

## 🔄 Pipeline Overview

```
[Client Microphone — i16 PCM bytes]
         │
         ▼
┌─────────────────────────────────────────────────────────────────────────┐
│                        NexusSession (one per call)                      │
│                                                                         │
│  [Frame]            Stage 0: normalise chunk sizes                    │
│       │                                                                 │
│  [Pulse]     Stage 1+2: VAD + 600ms silence debounce          │
│       │                    └──► Halt.trigger_barge_in()       │
│       │                    └──► AudioTurnDetector ──► audio_eou prob   │
│  [Scribe]          Stage 3+4: ASR transcription + merge              │
│       │  └──► gate_asr signal ──►                                       │
│       │  └──► TextTurnDetector ──► text_eou prob ──►                   │
│  [Verdict]       Stage 5: fast-path / slow-path gate              │
│       │  ◄── gate_timer signal     (slow path: ASR done ∧ timer)       │
│       │  ◄── audio_eou, text_eou   (fast path: ASR done ∧ both ≥ τ)   │
│       │                                                                 │
│  [Engram] 🆕     Stage 6: Async memory actor                       │
│       │  ◄── NeuralImpression (multi-modal ingest from all stages)      │
│       │  ──► ContextPayload (structured prompt via ContextQuery)        │
│       │                                                                 │
│  [Oracle]          Stage 7: LLM streaming + Clause sentences    │
│       │                    ◄── Halt.barge_in (cancels)        │
│       │                    └──► UnspokenThought captured on barge-in   │
│  [Chorus]          Stage 8: TTS synthesis + back-pressure            │
│       │                    ◄── Halt.barge_in (drains)         │
│  [Echo]          Stage 9: jitter buffer → output sink             │
│                                                                         │
└─────────────────────────────────────────────────────────────────────────┘
         │
         ▼
[Client Speaker — i16 PCM bytes]
```

---

## 🧠 Engram — Multi-Modal Memory (Stage 6)

The `memory` module replaces the old single-turn `MemoryPalace` stub with a
full **multi-modal context engineering system**.

### Input Modalities (`NeuralImpression`)

VESPER absorbs context from seven input streams:

| Modality | Source | Description |
|---|---|---|
| `UserTranscript` | Scribe (ASR) | The user's spoken words |
| `AssistantText` | Oracle (LLM) | VESPER's full responses |
| `UnspokenThought` | Oracle | Interrupted partial LLM output (barge-in captured) |
| `UserAudioMeta` | Pulse | Duration + energy level of user speech segments |
| `AssistantAudioMeta` | Chorus | Duration + energy level of synthesised audio |
| `EmotionalContext` | Future stage | Human-readable label: `"curious"`, `"frustrated"` |
| `AmbientSound` | Future stage | Ambient label: `"quiet room"`, `"busy café"` |

### Context Assembly (`ContextQuery` → `ContextPayload`)

Before each LLM call, `cognition_loop` sends a `ContextQuery` to the
`EngramHandle`:

```rust
let query = ContextQuery {
    recent_transcript_turns:  10,   // last 10 user turns
    recent_assistant_turns:   10,   // last 10 assistant turns
    recent_unspoken_turns:     2,   // last 2 interrupted thoughts
    include_emotional_context: true,
    include_ambient_sound:     false,
    semantic_queries:          vec![], // future: vector DB
    char_budget:               Some(6_000),
    current_turn:              Some(query_text.clone()),
    ..ContextQuery::default()
};
let payload = engram.extract_context(query).await;
let prompt   = payload.render(); // → XML-tagged sections for LLM
```

The rendered prompt has this structure:

```xml
<system>
You are VESPER, a real-time voice assistant.
</system>

<emotional_state>
curious and engaged
</emotional_state>

<conversation_history>
user: What time is it?
assistant: It is currently 10:30 AM.
</conversation_history>

<unspoken_thoughts>
— Well, actually the reason for that is—
</unspoken_thoughts>

<current_turn>
user: And what's on my calendar?
</current_turn>
```

### Future Backends (`PerfectRecall`)

Plug in a real graph/vector store by implementing `PerfectRecall`:

```rust
use vesper::memory::checkpoint::{PerfectRecall, MemoryImprint};

pub struct MyQdrantStore { /* client */ }

impl PerfectRecall for MyQdrantStore {
    fn imprint<'a>(&'a self, event: &'a MemoryImprint)
        -> Pin<Box<dyn Future<Output=()> + Send + 'a>>
    {
        Box::pin(async { /* store to Qdrant */ })
    }

    fn semantic_query<'a>(&'a self, query: &'a str, top_k: usize)
        -> Pin<Box<dyn Future<Output=Vec<String>> + Send + 'a>>
    {
        Box::pin(async { /* vector search */ vec![] })
    }
}

// Wire into the session:
let memory = EngramHandle::spawn(
    EngramConfig::default(),
    Arc::new(MyQdrantStore::new()),
);
```

---

## 🚀 Quick Start

### Prerequisites

- **Rust ≥ 1.85** (the workspace uses transitives that require `edition2024`).
  ```bash
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  source "$HOME/.cargo/env"
  ```
- **CMake + a C++ toolchain** (whisper-rs and sherpa-rs build their native
  libs from source).
  ```bash
  brew install cmake             # macOS
  xcode-select --install         # macOS
  # Linux: apt install cmake build-essential
  ```
- ~5 GB of free disk space — the first build downloads ~1.6 GB of model
  weights (Whisper, SenseVoice, LiveKit-Turn, Supertonic, Smart-Turn-V3,
  ONNX Runtime), bakes them into the binary via `include_bytes!`, and
  produces a self-contained ~1.2 GB executable.

### Build

```bash
cd VESPER

# First build downloads ~1.6 GB of model weights and embeds them into the
# binary. Subsequent builds are cached and run in ~10 seconds.
cargo build -p vesper-cli --release

# Verbose build output (useful while large downloads run)
RUST_LOG=info cargo build -p vesper-cli --release
```

To share the model cache between rebuilds (e.g. CI):

```bash
VESPER_MODEL_CACHE_DIR=/path/to/shared/cache cargo build -p vesper-cli --release
```

### Run

```bash
# Configure the API keys (one-time)
cp config.example.toml config.toml
$EDITOR config.toml                # or set them later inside the TUI

# Launch the TUI directly — no need for ORT_DYLIB_PATH or other env vars,
# the ONNX Runtime dylib is embedded and auto-staged on first launch.
./target/release/vesper

# Or via cargo (auto-rebuilds if anything changed)
cargo run -p vesper-cli --release

# Verbose tracing → ~/Library/Application Support/vesper/vesper.log
RUST_LOG=debug cargo run -p vesper-cli --release
```

The TUI walks you through:

- **Start call** — voice in / voice out using the configured backends
- **Configure backends** — pick STT / TTS / LLM / VAD / turn-detectors and
  edit the relevant fields (API keys, model selection, voice IDs, etc.)
- **Pipeline blueprint** — sample rates, silence timeout, chunk sizes
- **History** — past calls + their transcripts

Keyboard: `↑↓` navigate, `Enter` select / edit, `Space` activate a backend
without entering its fields, `Esc` go back, `d` delete a history entry,
`q` quit from the home screen, `Esc` / `Ctrl-C` to end a call.

### Slimmer builds (skip some local backends)

Every local model adds ~50 MB – ~400 MB to the binary. If you only want a
specific subset, disable defaults and pick features explicitly:

```bash
# Cloud-only build (Deepgram STT/TTS, OpenAI/Gemini LLM, RMS-energy VAD).
# ~25 MB binary, no model downloads.
cargo build -p vesper-cli --release --no-default-features

# Cloud + local Silero VAD (recommended minimal)
cargo build -p vesper-cli --release --no-default-features --features silero

# Cloud + Whisper STT only
cargo build -p vesper-cli --release --no-default-features --features whisper,silero
```

Available features: `earshot`, `silero`, `whisper`, `sensevoice`, `smartv3`,
`livekit-turn`, `supertonic`, `kokoro`. All on by default; opt out for a
slimmer build. The umbrella feature `all-tts` enables both `supertonic`
and `kokoro`.

### Tests

```bash
cargo test --workspace
```

---

## 🎙️ Echo / self-listening (half-duplex mic mute)

Native voice agents have a problem that browser-based ones don't: when the
assistant speaks through the laptop speakers, the laptop mic picks up that
voice, the VAD says "user is talking", STT transcribes VESPER's own words,
and the LLM dutifully replies — to itself. Infinite loop.

Browsers escape this because `getUserMedia` runs Chromium's full
**WebRTC audio processing chain** (Acoustic Echo Cancellation, noise
suppression, AGC) on the mic input automatically. `cpal` gives us raw
audio with none of that.

### What we do — sample-accurate half-duplex

[`crates/vesper-cli/src/call.rs`](crates/vesper-cli/src/call.rs) implements
a strict half-duplex protocol: while VESPER is talking, the mic is muted.
The trick is knowing *exactly when the user is done*.

1. Every sentence the TTS produces returns a sample count
   (`synthesize_and_play` → `usize`).
2. `handle_utterance` accumulates the total across the whole reply.
3. Playback duration = `total_samples / tts_sample_rate_hz` (e.g. 80 000
   samples ÷ 16 000 Hz = 5.0 s).
4. Mic stays muted for that exact duration **plus a 900 ms hangover**
   (`ECHO_HANGOVER` constant). The hangover covers:
   * OS audio pipeline latency (~30–150 ms on macOS — the bytes we
     wrote to `cpal` aren't actually out of the speaker yet)
   * Tail of the sound physically fading from the room

So a 5-second reply mutes the mic for ~5.9 s. By the time VESPER listens
again, the speaker is physically silent and there's no audio to echo.

### Levers if echo still leaks

The hangover is conservative for most rooms but not bulletproof. Try, in
order of effort:

1. **Use headphones / earbuds.** Eliminates the acoustic loop entirely.
   Most reliable fix for any native voice agent.
2. **Increase `ECHO_HANGOVER`** at the top of
   [`crates/vesper-cli/src/call.rs`](crates/vesper-cli/src/call.rs).
   Try 1500–2000 ms in a reverberant room.
3. **Raise the VAD threshold** in `Configure → VAD → silero/earshot →
   threshold`. 0.5 → 0.7 makes the VAD less twitchy at the cost of
   responsiveness to soft speech.
4. **Use real AEC.** Two paths exist if half-duplex isn't enough:
   * On macOS, wrap CoreAudio's `VoiceProcessingIO` audio unit (Apple's
     built-in AEC). `cpal` doesn't expose it today; ~200 lines of
     unsafe Rust.
   * Cross-platform: pull `webrtc-audio-processing` (wraps WebRTC's
     `AudioProcessing` module — same chain Chrome uses). Adds ~3 MB to
     the binary. Enables true full-duplex (VESPER can hear you mid-reply
     and stop talking).

Half-duplex is what >90% of native voice agents ship. Browsers go
further because their AEC is "free" via the platform.

---

## 🔌 Plug-and-Play VAD Backends

Three VAD backends ship as drop-in `VoiceActivation` implementations, picked
via the `[vad]` block in `config.toml` — same pattern as ASR.

| Backend | Crate | Underlying | Model size | When to pick |
|---|---|---|---|---|
| `stub` | _built-in_ | `EnergyVad` (RMS energy threshold) | n/a | Pipeline development without a model |
| `earshot` | [crates/vad-earshot](crates/vad-earshot) | [`earshot 1.x`](https://crates.io/crates/earshot) — pure Rust, no ONNX Runtime | ~75 KiB (in-binary) | Smallest footprint; no native dylib; fastest inference (~12 µs / 16 ms frame). **Requires Rust ≥ 1.87** (earshot is `edition = "2024"`). |
| `silero` | [crates/vad-silero](crates/vad-silero) | Silero VAD **v6.2.1** ONNX via `ort 2.0.0-rc.7` | ~2.22 MiB (bundled via `include_bytes!`) | Battle-tested, multilingual, supports 8 kHz telephony. Requires `ORT_DYLIB_PATH` at runtime (same as the turn detectors). |

See [temp/vad-silero-vs-earshot-comparison.md](temp/vad-silero-vs-earshot-comparison.md)
for the full side-by-side rationale.

### Selecting a VAD

```bash
cargo run                            # stub VAD (default, no features)
cargo run --features earshot         # then in config.toml: [vad] backend = "earshot"
cargo run --features silero          # then in config.toml: [vad] backend = "silero"
cargo run --features all-vad         # both compiled in; pick via TOML
```

`config.toml` example:

```toml
[vad]
backend     = "silero"
threshold   = 0.5
sample_rate = 16000     # 8000 or 16000 only (silero-specific)
num_threads = 1
```

Earshot requires no model file on disk; Silero's ONNX is `include_bytes!`d into
the `vad-silero` crate, so neither backend needs a download step.

### Per-backend model details

#### `stub` — `EnergyVad`
- **Implementation:** [src/traits/voice_activation.rs](src/traits/voice_activation.rs).
- **Algorithm:** RMS energy threshold per chunk — no neural network.
- **State:** Stateless. Chunk-size agnostic.
- **Knob:** `threshold` (default `0.005`). Lower = more sensitive; raise if the
  input mic floor is noisy.

#### `earshot` — `EarshotVad` (pure-Rust neural VAD)
- **Crate:** [crates/vad-earshot](crates/vad-earshot) wraps [`earshot`](https://github.com/pykeio/earshot) v1.x.
- **Model:** Custom pyke NN — pre-emphasis → Hann/FFT 1024 → 40-mel log
  filterbank → 3× depthwise-separable conv → 2× **MinGRU(64)** → sigmoid.
  Weights are baked into the `earshot` crate via `include_bytes!` (~75 KiB).
- **Sample rate:** **16 kHz only** (resample upstream if your source is 48 kHz
  or 8 kHz).
- **Native frame size:** exactly **256 samples (16 ms)**. `EarshotVad`
  internally buffers whatever the pipeline hands it (default 30 ms / 480
  samples) and drains 256-sample frames; the latest frame's score determines
  the returned `is_speech` decision.
- **Inference cost:** ~12 µs per frame (no allocation, no FFI). Runs inline
  from the async trait — no `spawn_blocking`.
- **Knob:** `threshold` (default `0.5`). Scores ≥ threshold count as speech.
- **License:** MIT OR Apache-2.0.

#### `silero` — `SileroVad` (bundled Silero v6.2.1 ONNX)
- **Crate:** [crates/vad-silero](crates/vad-silero) wraps Silero VAD via
  `ort 2.0.0-rc.7` (`load-dynamic`).
- **Model:** [Silero VAD v6.2.1](https://github.com/snakers4/silero-vad)
  (STFT-as-Conv1d → 4× Conv1d+ReLU → LSTM(128) → Conv1d → sigmoid; ~309K
  params). Source ONNX is `temp/silero-vad/src/silero_vad/data/silero_vad.onnx`,
  copied into [crates/vad-silero/src/silero_vad.onnx](crates/vad-silero/src/silero_vad.onnx)
  and embedded in the binary at compile time (~2.22 MiB).
- **Sample rate:** **8 kHz or 16 kHz** — set via `sample_rate` in
  `config.toml`. Must match `blueprint.input_sample_rate_hz`.
- **Native frame size:** **512 samples @ 16 kHz** or **256 samples @ 8 kHz**
  (32 ms either way). `SileroVad` internally buffers like Earshot, so any
  upstream chunk size works.
- **Streaming state:** `(2, 1, 128)` LSTM h+c tensor + `context_size`-sample
  trailing tail (64 @ 16k / 32 @ 8k). Managed inside the engine — caller does
  nothing.
- **Inference cost:** ~189 µs per frame (single-thread CPU). Runs inline.
- **Knobs:** `threshold` (default `0.5`), `sample_rate` (default `16000`),
  `num_threads` (default `1`, ORT intra-op thread count).
- **License:** MIT.

### Prerequisites for the real VAD backends

Like the ASR backends, the stub needs nothing — only the real VADs do.

| Backend | Prereq | Why |
|---|---|---|
| `earshot` | **Rust ≥ 1.87** | `earshot 1.x` is `edition = "2024"`. The workspace's Rust 1.83 pins keep the stub + silero paths on 1.83, but the `earshot` feature alone needs the newer toolchain (`rustup update stable`). |
| `silero` | **`ORT_DYLIB_PATH`** | `ort` is built with `load-dynamic` (no `download-binaries`) to avoid the `security-framework 3.7` transitive that breaks Rust 1.83. Set the env var to `libonnxruntime.{dylib,so,dll}` at run time. macOS Homebrew: `brew install onnxruntime && export ORT_DYLIB_PATH=$(brew --prefix)/lib/libonnxruntime.dylib`. |

No model downloads, no CMake, no C++ toolchain — both VAD crates link only
to pure Rust or to a single shared library at runtime.

### Notes on the bundled Silero ONNX file

[crates/vad-silero/src/silero_vad.onnx](crates/vad-silero/src/silero_vad.onnx)
is the upstream `silero_vad.onnx` shipped in the Silero v6.2.1 release (full
8k+16k unified model, opset 16, ~2.22 MiB). To upgrade in place: drop the new
release's ONNX over the existing file and rebuild — no code changes needed
unless the input/output tensor names change. Swap to the narrower
`silero_vad_16k_op15.onnx` variant only if you need a smaller binary and will
never run at 8 kHz.

---

## 🔌 Plug-and-Play STT (ASR) Backends — `[stt]`

Three real STT backends ship as separate workspace crates, plus a stub.
Swappable via `config.toml` without recompiling (assuming the chosen backend
was compiled in).

| Backend | Crate | Underlying | Where it runs | Languages | When to pick |
|---|---|---|---|---|---|
| `stub` | _built-in_ | `EchoStt` | — | n/a (canned) | Pipeline development without models |
| `deepgram` | [crates/stt-deepgram](crates/stt-deepgram) | Deepgram Nova-3 (WebSocket streaming) | **Cloud** | 36+ (incl. Hindi, code-switching) | Lowest local CPU; production accuracy; needs `DEEPGRAM_API_KEY` |
| `sensevoice` | [crates/asr-sensevoice](crates/asr-sensevoice) | [`sherpa-rs`](https://crates.io/crates/sherpa-rs) → sherpa-onnx | Local CPU | zh / en / yue / ja / ko **(NO Hindi)** | Fastest local CPU path; bonus emotion + event tags |
| `whisper` | [crates/asr-whisper](crates/asr-whisper) | [`whisper-rs`](https://crates.io/crates/whisper-rs) → whisper.cpp | Local CPU | 99 languages **including Hindi** | Multilingual incl. Hindi; or translation to English |

The Deepgram backend is **always compiled in** (it's a pure WebSocket client —
no native build). The local backends are opt-in via `--features sensevoice` /
`--features whisper` to keep the default build downloadless.

`[stt]` config schema (one nested sub-table per backend, all retained even when
inactive so switching is a one-line edit):

```toml
[stt]
backend = "sensevoice"          # stub | deepgram | sensevoice | whisper

[stt.deepgram]
api_key      = "dg-..."         # or set DEEPGRAM_API_KEY env var
model        = "nova-3"
language     = "en"
sample_rate  = 16000
smart_format = true

[stt.sensevoice]
model       = "models/sensevoice/model.int8.onnx"
tokens      = "models/sensevoice/tokens.txt"
num_threads = 2
language    = "auto"            # auto | zh | en | yue | ja | ko
use_itn     = true

[stt.whisper]
model       = "models/whisper/ggml-small.bin"
num_threads = 2
language    = "hi"              # any Whisper ISO-639-1 code; omit for auto
translate   = false             # true = translate source → English
```

See [temp/sensevoice_feasibility.md §11](temp/sensevoice_feasibility.md) for the
full comparison and recommendation rationale.

### 1. Copy the example config

```bash
cp config.example.toml config.toml
# Edit config.toml — pick the [asr] backend block you want
```

### 2. Download model files

```bash
# SenseVoice — extracts to models/sensevoice/{model.int8.onnx, tokens.txt}
mkdir -p models/sensevoice && cd models/sensevoice
curl -L https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17.tar.bz2 \
  | tar -xj --strip-components=1
cd ../..

# Whisper — small.bin (multilingual incl. Hindi). ~466 MB fp16, ~190 MB Q5_0.
mkdir -p models/whisper
bash temp/whisper.cpp/models/download-ggml-model.sh small models/whisper/
```

### 3. Build and run with the chosen feature

```bash
cargo run --features sensevoice           # uses [asr] block with backend = "sensevoice"
cargo run --features whisper              # uses [asr] block with backend = "whisper"
cargo run --features all-asr              # both compiled in; pick via TOML
VESPER_CONFIG=/abs/path/cfg.toml cargo run # custom config path
```

To swap models afterwards, edit `config.toml` and re-run — no recompile needed
(as long as the chosen backend was already enabled at compile time).

### 4. Prerequisites for the real backends

The real backends compile native code via build scripts. **The stub build needs none of this** — only the real backends do.

| Prereq | Why | Install (macOS) |
|---|---|---|
| **Rust ≥ 1.85** | Modern transitive deps (`indexmap 2.14`, `hashbrown 0.17`, `icu_*`) require `edition2024`. The workspace pins down to Rust-1.83-compatible versions where possible, but the real backends pull deps that need newer toolchains. | `rustup update stable` |
| **CMake ≥ 3.10** | `whisper-rs` and `sherpa-rs-sys` build their C++ libs from source. | `brew install cmake` |
| **C++ toolchain** | Same. | `xcode-select --install` |

If you're stuck on an older Rust toolchain and only need the stub for pipeline
work, you can keep using `cargo run` (default features) indefinitely — nothing
beyond `tokio` is required.

### 5. Known build flag (recent CMake on macOS)

If you hit `CMake Error … Compatibility with CMake < 3.5 has been removed` while
the `sensevoice` build configures kaldi-native-fbank, prepend the policy
shim — this is harmless to keep set in your shell rc:

```bash
CMAKE_POLICY_VERSION_MINIMUM=3.5 cargo build --features sensevoice
```

---

## 🔌 Plug-and-Play TTS Backends — `[tts]`

Three TTS backends ship — two cloud streaming and one local ONNX. All
implement `SpeechSynth`; pick via `[tts] backend = "..."`.

| Backend | Crate | Underlying | Where it runs | Default sample rate | When to pick |
|---|---|---|---|---|---|
| `stub` | _built-in_ | `SineSynth` (sine wave) | — | matches `tts_sample_rate_hz` | Pipeline development without a model |
| `deepgram` | [crates/tts-deepgram](crates/tts-deepgram) | Deepgram Aura WebSocket | **Cloud** | 16 kHz | Lowest TTFB on cloud; English voices only |
| `elevenlabs` | [crates/tts-elevenlabs](crates/tts-elevenlabs) | ElevenLabs WebSocket | **Cloud** | 16 kHz (configurable) | Highest voice quality; cloned voices; 29 languages |
| _(library only)_ `tts-supertonic` | [crates/tts-supertonic](crates/tts-supertonic) | Supertonic 3 ONNX (4 components, flow matching, 31 langs, expression tags) | Local CPU | 44.1 kHz native (resampled in-crate) | On-device, character voice with `<laugh>`/`<sigh>`, zero-shot cloning; needs `ORT_DYLIB_PATH` |
| _(library only)_ `tts-kokoro` | [crates/tts-kokoro](crates/tts-kokoro) | Kokoro-82M ONNX (StyleTTS 2 + ISTFTNet, 9 langs, 54 voices) | Local CPU | 24 kHz native (resampled in-crate) | On-device English (`af_heart` A-grade), Apache-2 weights, smaller footprint; **requires Rust ≥ 1.85** |

> Both `tts-supertonic` and `tts-kokoro` are now wired into `vesper-cli`'s
> `[tts]` factory dispatch (Cargo features `supertonic` and `kokoro`,
> both on by default). Every local ORT backend in the workspace is pinned
> to `ort 2.0.0-rc.11` matching upstream `kokoros`, so they all co-exist
> in one binary. Requires Rust ≥ 1.85 (`edition2024`).

### Local TTS: Supertonic 3

[crates/tts-supertonic](crates/tts-supertonic) wraps Supertone's
[Supertonic 3](https://github.com/supertone-inc/supertonic) ONNX models.
Released 2026-04-29, ~99 M parameters total across four files, **31 languages**,
**10 inline expression tags** (`<laugh>`, `<sigh>`, `<breath>`, …), and
zero-shot voice cloning via Supertone's Voice Builder.

Architecture is flow-matching TTS over a learned 24-dim speech latent — four
ONNX components chained on a single dedicated CPU thread:

| File | Size | Role |
|---|---|---|
| `duration_predictor.onnx` | 3.7 MB | Per-token durations |
| `text_encoder.onnx` | 36 MB | Char IDs + voice style → text embeddings (Length-Aware RoPE) |
| `vector_estimator.onnx` | 257 MB | Flow-matching velocity field; iterates `total_step` times (default 8) |
| `vocoder.onnx` | 101 MB | 24-dim latent → 44.1 kHz f32 waveform |

Threading model — Tokio worker threads never block on inference. Each
`SupertonicSynth::synthesize(text)` handoffs a request over a bounded
`tokio::mpsc` to a dedicated `std::thread` named `supertonic-tts`, which owns
all four ONNX `Session`s plus a `rubato::SincFixedIn` resampler. One inference
at a time; back-pressure via the bounded channel:

```
async caller (Tokio thread)            ── synthesize(text).await
        │
        ▼
  tokio::mpsc<Request>                 ── bounded (request_queue_capacity)
        │
        ▼
  std::thread "supertonic-tts"         ── dedicated OS thread, CPU only
    ├─ duration_predictor.onnx
    ├─ text_encoder.onnx
    ├─ vector_estimator.onnx × N steps  (flow matching)
    ├─ vocoder.onnx                    → 44.1 kHz f32
    └─ Resampler (rubato SincFixedIn)  → target_sample_rate_hz f32
        │
        ▼
  oneshot reply → awaited by caller
```

Usage from a custom binary today:

```rust
use std::sync::Arc;
use vesper::traits::SpeechSynth;
use tts_supertonic::{SupertonicConfig, SupertonicSynth};

let mut cfg = SupertonicConfig::new(
    "./models/supertonic-3/onnx".into(),
    "./models/supertonic-3/voice_styles/M1.json".into(),
);
cfg.lang = "en".into();
cfg.target_sample_rate_hz = 22_050;  // match Spec::tts_sample_rate_hz
cfg.total_step = 8;                  // quality knob, lower = faster
cfg.speed = 1.05;                    // 0.9..=1.5

let tts: Arc<dyn SpeechSynth> = Arc::new(SupertonicSynth::spawn(cfg)?);
// session = NexusSession::new(blueprint, vad, asr, tts, llm);
```

Setup notes:

- **ONNX Runtime**: the crate links via `ort`'s `load-dynamic` feature (to keep
  Rust 1.83 compatibility — the `download-binaries` feature pulls deps that
  need edition2024). Install ORT separately and export `ORT_DYLIB_PATH`:
  ```bash
  brew install onnxruntime
  export ORT_DYLIB_PATH=/opt/homebrew/lib/libonnxruntime.dylib
  ```
- **Weights**: not bundled (~398 MB). One-time fetch from Hugging Face:
  ```bash
  git lfs install
  git clone https://huggingface.co/Supertone/supertonic-3 models/supertonic-3
  cd models/supertonic-3 && git lfs pull
  ```
- **Vendored upstream**: `helper.rs` is copied verbatim from
  `supertone-inc/supertonic@67175af` (MIT — see `crates/tts-supertonic/LICENSE-UPSTREAM`),
  with three patches noted inline for `ort 2.0.0-rc.7` API drift.

Limitations vs the cloud backends:

| | Supertonic 3 | Deepgram / ElevenLabs |
|---|---|---|
| Network needed | No | Yes |
| First-audio latency | One full sentence of CPU inference | Network RTT (~150–300 ms) + first chunk |
| Streaming | **No** — full chunk synthesized before any audio | Yes (chunked WebSocket) |
| GPU | No (`--use-gpu` is upstream-unimplemented) | n/a |
| Weight license | **OpenRAIL** (use-restricted) | n/a (service) |

See [crates/tts-supertonic/README.md](crates/tts-supertonic/README.md) for the
full setup and [temp/comparison.md](temp/comparison.md) for the
Supertonic-vs-Kokoro capability/quality writeup.

`[tts]` config schema:

```toml
[tts]
backend = "deepgram"            # stub | deepgram | elevenlabs

[tts.deepgram]
api_key     = "dg-..."          # or DEEPGRAM_API_KEY
model       = "aura-asteria-en" # any Deepgram Aura voice
sample_rate = 16000

[tts.elevenlabs]
api_key     = "el-..."          # or ELEVENLABS_API_KEY
voice_id    = "21m00Tcm4TlvDq8ikWAM"
model_id    = "eleven_turbo_v2_5"
sample_rate = 16000
```

Both cloud backends stream PCM frames so the pipeline can begin playback before
synthesis finishes — same back-pressure shape as `tts-supertonic`.

---

## 🔌 Plug-and-Play LLM Backends — `[llm]`

Two streaming LLM providers ship, both always compiled in (no model files):

| Backend | Crate | Underlying | Where it runs | Default model | When to pick |
|---|---|---|---|---|---|
| `stub` | _built-in_ | `EchoLlm` (echoes input) | — | n/a | Pipeline development without an API key |
| `openai` | [crates/llm-openai](crates/llm-openai) | OpenAI Chat Completions (SSE) | **Cloud** | `gpt-4o-mini` | Best general quality; tool/function calling roadmap |
| `gemini` | [crates/llm-gemini](crates/llm-gemini) | Google Gemini `generateContent` (streaming) | **Cloud** | `gemini-1.5-flash` | Cheapest streaming; long context |

Both adapters implement `ThinkingEngine` and stream tokens via `BoxStream`, so
`Clause` can chunk sentences and start TTS mid-generation.

`[llm]` config schema:

```toml
[llm]
backend = "openai"              # stub | openai | gemini

[llm.openai]
api_key       = "sk-..."        # or OPENAI_API_KEY
model         = "gpt-4o-mini"
temperature   = 0.7
max_history   = 20              # how many prior turns to keep in context
system_prompt = "You are VESPER…"

[llm.gemini]
api_key       = "..."           # or GEMINI_API_KEY
model         = "gemini-1.5-flash"
temperature   = 0.7
max_history   = 20
system_prompt = "You are VESPER…"
```

Conversation history is maintained per `NexusSession` and capped by
`max_history` to keep the prompt within model context limits.

---

## 🔌 Plug-and-Play Turn-Detection Backends (Fast Path)

The default end-of-turn signal is a fixed 600 ms silence debounce. Two optional
detectors short-circuit that wait when they both agree the user has finished:

```
Verdict fires when:
  (ASR done  AND  silence_timer_fired)                       ← slow path (always)
  OR
  (ASR done  AND  audio_eou ≥ τ_audio  AND  text_eou ≥ τ_text)  ← fast path
```

Both detectors are optional and additive — when neither is configured, the gate
behaves identically to master. They live in dedicated workspace crates and are
selected via TOML the same way ASR is.

| Slot | Backend | Crate | Underlying | Size | When to pick |
|---|---|---|---|---|---|
| Audio | `stub` | _built-in_ | always returns 0.0 | n/a | Slow path only |
| Audio | `smartv3` | [crates/turn-detector-smart-v3](crates/turn-detector-smart-v3) | [pipecat-ai/smart-turn-v3](https://huggingface.co/pipecat-ai/smart-turn-v3) — Whisper-tiny encoder + linear head, ~8 M params, int8 ONNX via `ort 2.0.0-rc.7` | 8 MB on disk, tens of MB RAM | Prosody-aware (catches falling pitch, trailing breath); 10–60 ms CPU; 23 languages |
| Text  | `stub` | _built-in_ | always returns 0.0 | n/a | Slow path only |
| Text  | `livekit` | [crates/turn-detector-livekit](crates/turn-detector-livekit) | [livekit/turn-detector](https://huggingface.co/livekit/turn-detector) — Qwen2.5-0.5B-Instruct distilled, ~100 M params, int8 ONNX via `ort 2.0.0-rc.7` + HF `tokenizers` | 396 MB on disk, <500 MB RAM | Lexical reasoning (clauses, structured inputs); 50–160 ms CPU; 14 languages with per-language thresholds |

See [temp/turn-detection-comparison.md](temp/turn-detection-comparison.md) for
the architectural deep-dive and the rationale behind running both in parallel.

### 1. Add the new TOML sections

In `config.toml`, alongside `[blueprint]` and `[asr]`:

```toml
[blueprint]
language                  = "en"     # passed to the text detector
audio_eou_threshold       = 0.7      # fast path needs P(eou) ≥ this on audio
audio_eou_window_ms       = 2000     # rolling tail length (≤ 8000)
audio_eou_run_interval_ms = 200      # how often the audio detector runs
text_eou_min_chars        = 4        # skip text detector on very short transcripts

[audio_turn_detector]
backend = "smartv3"
model   = "models/smart-turn-v3/smart-turn-v3.int8.onnx"
num_threads = 1

[text_turn_detector]
backend        = "livekit"
model          = "models/livekit-turn-detector/model_q8.onnx"
tokenizer      = "models/livekit-turn-detector/tokenizer.json"
languages_json = "models/livekit-turn-detector/languages.json"
num_threads    = 1
```

To disable either detector keep the section out (or set `backend = "stub"`) —
the gate falls back to the silence-timer slow path for that signal. Because
the text-side per-language threshold is set to `∞` when no detector is wired
in, the fast path is statically unreachable in that configuration.

### 2. Download the model files

```bash
# smart-turn-v3 — ~8 MB int8 ONNX
mkdir -p models/smart-turn-v3 && cd models/smart-turn-v3
curl -L -o smart-turn-v3.int8.onnx \
  https://huggingface.co/pipecat-ai/smart-turn-v3/resolve/main/smart-turn-v3.int8.onnx
cd ../..

# livekit/turn-detector — 396 MB int8 ONNX + tokenizer + per-language thresholds
mkdir -p models/livekit-turn-detector && cd models/livekit-turn-detector
for f in model_q8.onnx tokenizer.json languages.json; do
  curl -L -o "$f" "https://huggingface.co/livekit/turn-detector/resolve/main/$f"
done
cd ../..
```

### 3. Build and run with the chosen features

```bash
cargo run --features turn-detector-smart-v3                 # audio detector only
cargo run --features turn-detector-livekit                  # text detector only
cargo run --features all-turn-detectors                     # both compiled in
cargo run --features all-asr,all-turn-detectors             # everything
```

Both detectors load ONNX Runtime dynamically via the `ort` crate's
`load-dynamic` feature (same mechanism as `tts-supertonic`). Point
`ORT_DYLIB_PATH` at the local `libonnxruntime.dylib` / `.so` / `.dll` before
launch:

```bash
export ORT_DYLIB_PATH=/path/to/libonnxruntime.dylib
cargo run --features all-turn-detectors
```

### 4. Programmatic injection

If you're not using the CLI, construct the session with the full signature
instead of `NexusSession::new`:

```rust
use std::sync::Arc;
use std::path::PathBuf;
use vesper::{Spec, NexusSession};
use vesper::traits::{EnergyVad, EchoStt, SineSynth, EchoLlm};
use turn_detector_smart_v3::{SmartTurnV3, SmartTurnV3Config};
use turn_detector_livekit::{LiveKitTurn, LiveKitTurnConfig};

let audio_td = Arc::new(SmartTurnV3::new(&SmartTurnV3Config {
    model:       PathBuf::from("models/smart-turn-v3/smart-turn-v3.int8.onnx"),
    num_threads: 1,
})?);

let text_td = Arc::new(LiveKitTurn::new(&LiveKitTurnConfig {
    model:          PathBuf::from("models/livekit-turn-detector/model_q8.onnx"),
    tokenizer:      PathBuf::from("models/livekit-turn-detector/tokenizer.json"),
    languages_json: PathBuf::from("models/livekit-turn-detector/languages.json"),
    num_threads:    1,
})?);

let mut session = NexusSession::with_turn_detectors(
    Spec::default(),
    Arc::new(EnergyVad::default()),
    Arc::new(EchoStt),
    Arc::new(SineSynth::default()),
    Arc::new(EchoLlm),
    Some(audio_td),
    Some(text_td),
);
session.awaken().await?;
```

Pass `None` for either slot to disable that detector.

### 5. How it plugs into the pipeline

- **Audio side** — [src/stages/pulse.rs](src/stages/pulse.rs)
  maintains a rolling `audio_eou_window_ms` tail of speech-tagged f32 samples.
  Every `audio_eou_run_interval_ms` it dispatches a non-blocking detector
  inference (guarded by an `AtomicBool` so overlapping calls are dropped, not
  queued) and publishes the result over a `watch::Sender<f32>`.
- **Text side** — [src/stages/scribe.rs](src/stages/scribe.rs) keeps a
  6-turn rolling transcript history (the livekit model's context window) and
  runs the detector after each STT result above `text_eou_min_chars`.
- **Gate** — [src/stages/verdict.rs](src/stages/verdict.rs) is now
  a 4-input watch loop: `asr_done`, `timer_done`, `audio_eou`, `text_eou`. It
  fires `brain_notify` on the OR of slow and fast paths, logs which path won,
  and resets state so a single edge can't re-fire.

---

## 🔌 Extending: Plug In Real AI Backends

All four AI stages are behind async traits with stub defaults.  
Implement the trait for your backend and inject via `Arc<dyn Trait>`:

### 1. VAD — `VoiceActivation`

```rust
use vesper::traits::VoiceActivation;
use async_trait::async_trait;

pub struct MySileroVad { /* ort session etc. */ }

#[async_trait]
impl VoiceActivation for MySileroVad {
    async fn is_speech(&self, chunk: &[f32]) -> bool {
        // run ONNX inference
        todo!()
    }
}
```

### 2. ASR — `SpeechDecoder`

```rust
use vesper::traits::SpeechDecoder;

pub struct MyTritonAsr { client: AsrClient<Channel> }

#[async_trait]
impl SpeechDecoder for MyTritonAsr {
    async fn transcribe(&self, chunk: &[f32]) -> anyhow::Result<Option<String>> {
        let resp = self.client.transcribe(chunk).await?;
        Ok(Some(resp.text))
    }
}
```

### 3. TTS — `SpeechSynth`

```rust
use vesper::traits::SpeechSynth;

pub struct MyKokoroTts;

#[async_trait]
impl SpeechSynth for MyKokoroTts {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        todo!()
    }
}
```

### 4. LLM — `ThinkingEngine`

```rust
use vesper::traits::ThinkingEngine;
use futures::stream::BoxStream;

pub struct MyOpenAiLlm { client: Client }

#[async_trait]
impl ThinkingEngine for MyOpenAiLlm {
    async fn generate<'a>(&'a self, query: &'a str) -> anyhow::Result<BoxStream<'static, String>> {
        // stream tokens from OpenAI chat completions
        todo!()
    }
}
```

### Wiring a Session with Real Backends

```rust
let mut session = NexusSession::new(
    Spec::default(),
    Arc::new(MySileroVad::new()),
    Arc::new(MyTritonAsr::new(channel.clone())),
    Arc::new(MyKokoroTts::new()),
    Arc::new(MyOpenAiLlm::new()),
);
session.awaken().await?;
```

---

## 🔀 Multiple Sessions (Production Pattern)

Each incoming WebSocket connection spawns exactly one `NexusSession`.  
Sessions share no global state — they run fully in parallel:

```rust
// In your WebSocket acceptor:
while let Ok((ws_stream, _addr)) = listener.accept().await {
    let vad = vad_arc.clone();   // share backends via Arc — zero cost
    let asr = asr_arc.clone();
    let tts = tts_arc.clone();
    let llm = llm_arc.clone();

    tokio::spawn(async move {
        let (ws_sink, ws_source) = ws_stream.split();
        let mut session = NexusSession::new(default_config(), vad, asr, tts, llm);
        session.awaken().await.unwrap();

        // Bridge WebSocket ↔ session channels
        // ... (forward ws frames to session.input_tx, session.output_rx to ws_sink)

        session.decommission().await;
    });
}
```

---

## 📦 Dependencies

| Crate | Purpose |
|---|---|
| `tokio` | Async runtime — VESPER's neural substrate |
| `tokio-util` | `CancellationToken` — the KillSwitch |
| `async-trait` | Async trait objects for all 4 AI interfaces |
| `futures` | `BoxStream` for LLM token streaming |
| `thiserror` + `anyhow` | `Fault` + propagation |
| `tracing` + `tracing-subscriber` | Structured per-stage logging |
| `bytes` | Zero-copy byte buffer utilities |

---

## 🗺️ Roadmap

- [x] **Silero VAD** (`ort` crate, bundled v6.2.1 ONNX) — see `crates/vad-silero`
- [x] **Earshot VAD** (pure-Rust pyke/earshot, ~75 KiB embedded) — see `crates/vad-earshot`
- [x] **Audio turn detector** (pipecat-ai/smart-turn-v3, 8 MB int8 ONNX) — see `crates/turn-detector-smart-v3`
- [x] **Text turn detector** (livekit/turn-detector, Qwen2.5-0.5B distilled) — see `crates/turn-detector-livekit`
- [x] **Local CPU TTS — Supertonic 3** (4-component flow-matching ONNX, 31 languages, dedicated worker thread) — see `crates/tts-supertonic`; comparison vs Kokoro in [temp/comparison.md](temp/comparison.md)
- [x] **Cloud streaming TTS** (Deepgram Aura, ElevenLabs) — see `crates/tts-deepgram`, `crates/tts-elevenlabs`
- [ ] **Wire `tts-supertonic` / `tts-kokoro` into `vesper-cli` `[tts]` dispatch** (both currently library-only)
- [x] **Local CPU TTS — Kokoro-82M** (Apache-2 weights, StyleTTS 2 + ISTFTNet, 54 voices) — see `crates/tts-kokoro` (out-of-workspace; requires Rust ≥ 1.85)
- [ ] **Triton gRPC ASR** (`tonic`) — WhisperX transcription
- [x] **Rubato resampling inside `tts-supertonic`** — high-quality 44.1 kHz → target SR
- [ ] **OpenAI / Ollama LLM** — real streaming token generation
- [ ] **Qdrant vector store** — `PerfectRecall` backend for semantic memory
- [ ] **Neo4j graph DB** — relationship-aware `MemoryImprint` persistence
- [ ] **Tone/prosody stage** — `EmotionalContext` labels from audio analysis
- [ ] **Ambient sound stage** — `AmbientSound` labels from background analysis
- [ ] **Rubato resampling in `chorus` stage** — finish the pipeline-level resampler (currently identity stub)
- [ ] **WebSocket transport** (`tokio-tungstenite`) — production WS integration
- [ ] **Metrics** (`opentelemetry`) — per-stage latency tracing

---

## 📜 License

MIT — PROJECT VESPER
