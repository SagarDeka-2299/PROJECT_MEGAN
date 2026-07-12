# `tts-kokoro`

Plug-and-play Kokoro-82M TTS adapter for [`vesper`](../..).

Implements [`vesper::traits::SpeechSynth`](../../src/traits/speech_synth.rs)
by running Kokoro's StyleTTS 2 + ISTFTNet ONNX model on a dedicated CPU worker
thread via the upstream [`kokoros`](https://github.com/lucasjinreal/Kokoros)
crate. Async callers send sentences over a tokio mpsc and await synthesized
`Vec<f32>` samples — Tokio runtime threads are never blocked.

## Highlights

- **CPU only** (v0.1). CUDA could be added behind a cargo feature later.
- **Single dedicated OS thread** named `kokoro-tts` owns the ONNX session.
- **Sample-rate adaptive.** Resamples Kokoro's native 24 kHz to whatever
  `target_sample_rate_hz` you set (via `rubato::SincFixedIn`).
- **Drop-clean.** `Drop` closes the request channel and joins the worker.
- **Trait-shaped, identical to** [`tts-supertonic`](../tts-supertonic). Swap
  by changing one `Arc::new(...)` line.

## Toolchain requirement

**Rust ≥ 1.85** — upstream `kokoros` is `edition = "2024"` and uses
`ort = "2.0.0-rc.11"`. Both push the MSRV above what `tts-supertonic`
accepts (1.83). Bump via `rustup update stable`.

If you see edition2024 build errors, that's the toolchain talking.

### Not a workspace member

This crate intentionally lives **outside** the repo's `[workspace.members]`
list. Cargo parses every member's transitive git deps at workspace-resolve
time, and the upstream `kokoros` repo's sibling `kokoros-openai` package is
also `edition = "2024"` — adding `tts-kokoro` as a member would break the
whole workspace on Rust < 1.85.

Build it standalone:

```bash
cargo build --manifest-path crates/tts-kokoro/Cargo.toml
cargo test  --manifest-path crates/tts-kokoro/Cargo.toml
```

Once the project as a whole moves to Rust ≥ 1.85, you can add
`"crates/tts-kokoro"` back to the root `Cargo.toml`'s `[workspace.members]`
and use the normal `-p tts-kokoro` invocations.

## ONNX Runtime

Upstream `kokoros` enables `ort`'s default features, which include
`download-binaries` — ort fetches its own runtime at build time. **No
`ORT_DYLIB_PATH` setup is needed**, unlike `tts-supertonic`.

## Fetching the model weights

Upstream `TTSKoko::new` auto-downloads from the kokoro-onnx GitHub release
on first use if the files don't exist. For air-gapped or production
deployments, pre-fetch them:

```bash
mkdir -p models/kokoro
curl -L -o models/kokoro/kokoro-v1.0.onnx \
  https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/kokoro-v1.0.onnx
curl -L -o models/kokoro/voices-v1.0.bin \
  https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/voices-v1.0.bin
```

Total disk: ~330 MB (single fp32 ONNX file + ~1 MB NPZ voice archive).

## Usage

```rust
use std::sync::Arc;
use vesper::{Spec, traits::SpeechSynth};
use tts_kokoro::{KokoroConfig, KokoroSynth};

# fn main() -> anyhow::Result<()> {
let mut cfg = KokoroConfig::new(
    "./models/kokoro/kokoro-v1.0.onnx".into(),
    "./models/kokoro/voices-v1.0.bin".into(),
);
cfg.voice = "af_heart".into();           // the only A-grade voice
cfg.lang = "a".into();                   // American English
cfg.target_sample_rate_hz = 22_050;      // match Spec::tts_sample_rate_hz

let synth: Arc<dyn SpeechSynth> = Arc::new(KokoroSynth::spawn(cfg)?);

// Inject into a NexusSession like any other SpeechSynth implementation.
// session = NexusSession::new(blueprint, vad, asr, synth, llm);
# Ok(()) }
```

## Voice catalog

54 hand-curated voices. Grade A: `af_heart` (only). Grade A-: `af_bella`. The
rest range B through F. See the full `VOICES.md` in the
[Hugging Face model card](https://huggingface.co/hexgrad/Kokoro-82M/blob/main/VOICES.md).

Voice naming convention is `{lang_code}{gender}_{name}`:

| Prefix | Language | Gender |
|---|---|---|
| `af_…` / `am_…` | American English | female / male |
| `bf_…` / `bm_…` | British English | f / m |
| `jf_…` / `jm_…` | Japanese | f / m |
| `zf_…` / `zm_…` | Mandarin Chinese | f / m |
| `ef_…` / `em_…` | Spanish | f / m |
| `ff_…` | French | f |
| `hf_…` / `hm_…` | Hindi | f / m |
| `if_…` / `im_…` | Italian | f / m |
| `pf_…` / `pm_…` | Brazilian Portuguese | f / m |

`KokoroConfig::lang` is the single-character language code without the gender
suffix — `"a"`, `"b"`, `"j"`, `"z"`, `"e"`, `"f"`, `"h"`, `"i"`, `"p"`.

## Threading model

```
async caller (Tokio runtime thread)
     │ synthesize("…").await
     ▼
mpsc<Request>           (bounded, capacity = request_queue_capacity)
     │
     ▼
kokoro-tts thread (std::thread)
     ├── current-thread Tokio runtime  (one-off, for the async load)
     ├── TTSKoko ───→ kokoro-v1.0.onnx + voices-v1.0.bin
     ├── tts_raw_audio()              → 24 kHz Vec<f32>
     └── Resampler                    → target_sample_rate_hz Vec<f32>
     │
     ▼
oneshot reply → awaited by the async caller
```

`ort` spins up its own intra-op CPU thread pool internally for matmul/conv
parallelism — that's *in addition to* the dedicated `kokoro-tts` thread.

## Limitations

- **No mid-sentence cancellation.** VESPER's existing barge-in handling
  discards audio at the stage boundary, not mid-synthesis. Same trade-off as
  `tts-supertonic`.
- **CUDA not exposed yet.** Upstream supports `ort/cuda`; a `cuda` feature
  here will be added when someone needs it.
- **Streaming not exposed.** Upstream has `tts_raw_audio_streaming` with
  chunk callbacks, but the `SpeechSynth` trait returns a single
  `Vec<f32>`. Trait extension would be a separate task.
- **Not yet wired into `vesper-cli`'s `[tts]` dispatch.** Same gap as
  `tts-supertonic` today — depend on this crate directly from a custom
  binary or session builder.

## License

This crate is MIT. The upstream `kokoros` crate it depends on is Apache-2.0,
as are the Kokoro-82M weights — see the
[Kokoro-82M model card](https://huggingface.co/hexgrad/Kokoro-82M).
