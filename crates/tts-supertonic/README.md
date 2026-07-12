# `tts-supertonic`

Plug-and-play Supertonic 3 TTS adapter for [`vesper`](../..).

Implements [`vesper::traits::SpeechSynth`](../../src/traits/speech_synth.rs) by
running Supertone's four ONNX models on a dedicated CPU worker thread. Async
callers send sentences over a tokio mpsc and await synthesized `Vec<f32>`
samples — Tokio runtime threads are never blocked by inference.

## Highlights

- **CPU only.** No GPU code paths.
- **Single dedicated OS thread** named `supertonic-tts` owns all four ONNX
  sessions. One inference at a time per `SupertonicSynth` instance.
- **Sample-rate adaptive.** Resamples Supertonic's native 44.1 kHz to whatever
  `target_sample_rate_hz` you set (via `rubato::SincFixedIn`).
- **Drop-clean.** `Drop` closes the request channel and joins the worker, so
  ONNX resources release deterministically.
- **Trait-shaped.** Future TTS backends (ElevenLabs, XTTS, Kokoro, …) implement
  the same `SpeechSynth` trait and swap in with one line.

## Fetching the model weights

The crate does **not** bundle the ~400 MB ONNX weights. Fetch them once from
Hugging Face:

```bash
# Requires git-lfs (brew install git-lfs / apt install git-lfs; then `git lfs install`)
git clone https://huggingface.co/Supertone/supertonic-3
cd supertonic-3
git lfs pull
```

The directory you want to point the crate at is `supertonic-3/onnx/`, which
should contain:

- `duration_predictor.onnx`
- `text_encoder.onnx`
- `vector_estimator.onnx`
- `vocoder.onnx`
- `tts.json`
- `unicode_indexer.json`

Voice-style JSONs live under `supertonic-3/voice_styles/`. `M1.json` is a
sensible default for English.

## Usage

```rust
use std::sync::Arc;
use vesper::{Spec, traits::SpeechSynth};
use tts_supertonic::{SupertonicConfig, SupertonicSynth};

# fn main() -> anyhow::Result<()> {
let mut cfg = SupertonicConfig::new(
    "./supertonic-3/onnx".into(),
    "./supertonic-3/voice_styles/M1.json".into(),
);
cfg.lang = "en".into();
cfg.target_sample_rate_hz = 22_050; // match Spec::tts_sample_rate_hz

let synth: Arc<dyn SpeechSynth> = Arc::new(SupertonicSynth::spawn(cfg)?);

// Inject into a NexusSession like any other SpeechSynth implementation.
// session = NexusSession::new(blueprint, vad, asr, synth, llm);
# Ok(()) }
```

## Spec pairing

Whatever you set as `target_sample_rate_hz` on `SupertonicConfig`, set the
same value as `Spec::tts_sample_rate_hz` in `vesper` so the
`vocal_cord_loop` stage doesn't trigger its sample-rate-mismatch warning.

If you also want to skip VESPER's stub identity resampler in
`vocal_cord_loop`, set `output_sample_rate_hz` to the same value as well.

## Threading model

```
async caller (Tokio runtime thread)
     │  synthesize("…")
     ▼
mpsc<Request>  (bounded, capacity = request_queue_capacity)
     │
     ▼
supertonic-tts thread (std::thread)
     ├── duration_predictor.onnx
     ├── text_encoder.onnx
     ├── vector_estimator.onnx  (× total_step iterations)
     ├── vocoder.onnx           → 44.1 kHz Vec<f32>
     └── Resampler              → target_sample_rate_hz Vec<f32>
     │
     ▼
oneshot reply → awaited by the async caller
```

ONNX Runtime spins up its own intra-op CPU thread pool internally — that's
*in addition to* the dedicated worker thread above, used for parallelizing
individual matmul/conv ops.

## Limitations

- No mid-sentence cancellation. VESPER's existing barge-in handling discards
  audio at the stage boundary, not mid-synthesis. Worst-case latency before
  the synth reacts to barge-in is one chunk (≤300 characters, sub-second on
  CPU for short text).
- No GPU support. Upstream Rust crate still marks `--use-gpu` as
  "not yet supported."
- The vendored `helper.rs` is upstream code (MIT — see `LICENSE-UPSTREAM`)
  copied verbatim. Tracking upstream changes requires re-vendoring.

## License

This crate is MIT. The vendored `src/helper.rs` is © 2025 Supertone Inc.,
MIT-licensed — see [`LICENSE-UPSTREAM`](./LICENSE-UPSTREAM).
