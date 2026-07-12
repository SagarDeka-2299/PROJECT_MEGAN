//! End-to-end smoke test for `KokoroSynth`.
//!
//! Skipped unless the env vars `KOKORO_MODEL_PATH` and `KOKORO_VOICES_PATH`
//! point at real ONNX weights — so CI without weights still passes.
//!
//! Run with weights present:
//!     KOKORO_MODEL_PATH=/path/to/kokoro-v1.0.onnx \
//!     KOKORO_VOICES_PATH=/path/to/voices-v1.0.bin \
//!     cargo test -p tts-kokoro --test smoke -- --nocapture

use std::path::PathBuf;
use std::sync::Arc;

use vesper::traits::SpeechSynth;
use tts_kokoro::{KokoroConfig, KokoroSynth};

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn smoke_synthesize_hello_world() {
    let Some(model_path) = env_path("KOKORO_MODEL_PATH") else {
        eprintln!("skipping: set KOKORO_MODEL_PATH to enable");
        return;
    };
    let Some(voices_path) = env_path("KOKORO_VOICES_PATH") else {
        eprintln!("skipping: set KOKORO_VOICES_PATH to enable");
        return;
    };

    // Native 24 kHz path — exercises the identity resampler short-circuit.
    let mut cfg = KokoroConfig::new(model_path.clone(), voices_path.clone());
    cfg.target_sample_rate_hz = 24_000;

    let synth: Arc<dyn SpeechSynth> =
        Arc::new(KokoroSynth::spawn(cfg).expect("spawn kokoro"));

    let samples = synth
        .synthesize("Hello, world.")
        .await
        .expect("synthesize");

    assert!(!samples.is_empty(), "expected non-empty audio");
    assert!(
        samples.len() > 12_000,
        "expected ≥ 0.5 s at 24 kHz, got {} samples",
        samples.len()
    );
    assert!(
        samples.iter().all(|s| s.is_finite()),
        "audio contains NaN or infinity"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn smoke_resamples_to_22050() {
    let Some(model_path) = env_path("KOKORO_MODEL_PATH") else {
        eprintln!("skipping: set KOKORO_MODEL_PATH to enable");
        return;
    };
    let Some(voices_path) = env_path("KOKORO_VOICES_PATH") else {
        eprintln!("skipping: set KOKORO_VOICES_PATH to enable");
        return;
    };

    let mut cfg = KokoroConfig::new(model_path, voices_path);
    cfg.target_sample_rate_hz = 22_050;

    let synth = KokoroSynth::spawn(cfg).expect("spawn kokoro");
    assert_eq!(synth.target_sample_rate_hz(), 22_050);

    let samples = synth
        .synthesize("Hello, world.")
        .await
        .expect("synthesize");

    assert!(samples.iter().all(|s| s.is_finite()));
    // Expect roughly (22_050 / 24_000) of the 24k length. Use a loose lower
    // bound to absorb sinc tail / rounding noise.
    assert!(
        samples.len() > 8_000,
        "resampled output suspiciously short: {} samples",
        samples.len()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_text_returns_empty() {
    let Some(model_path) = env_path("KOKORO_MODEL_PATH") else {
        eprintln!("skipping: set KOKORO_MODEL_PATH to enable");
        return;
    };
    let Some(voices_path) = env_path("KOKORO_VOICES_PATH") else {
        eprintln!("skipping: set KOKORO_VOICES_PATH to enable");
        return;
    };

    let cfg = KokoroConfig::new(model_path, voices_path);
    let synth = KokoroSynth::spawn(cfg).expect("spawn kokoro");

    let samples = synth.synthesize("   ").await.expect("synthesize empty");
    assert!(samples.is_empty());
}
