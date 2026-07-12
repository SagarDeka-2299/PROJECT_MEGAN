//! End-to-end smoke test for `SupertonicSynth`.
//!
//! Skipped unless the env var `SUPERTONIC_ONNX_DIR` points at a real ONNX
//! weights directory (CI without weights still passes). When skipped, the
//! test prints a hint and returns early.
//!
//! Run with weights present:
//!     SUPERTONIC_ONNX_DIR=/path/to/supertonic-3/onnx \
//!     SUPERTONIC_VOICE_STYLE=/path/to/supertonic-3/voice_styles/M1.json \
//!     cargo test -p tts-supertonic --test smoke -- --nocapture

use std::path::PathBuf;
use std::sync::Arc;

use vesper::traits::SpeechSynth;
use tts_supertonic::{SupertonicConfig, SupertonicSynth};

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn smoke_synthesize_hello_world() {
    let Some(onnx_dir) = env_path("SUPERTONIC_ONNX_DIR") else {
        eprintln!("skipping: set SUPERTONIC_ONNX_DIR to enable");
        return;
    };
    let Some(voice_style) = env_path("SUPERTONIC_VOICE_STYLE") else {
        eprintln!("skipping: set SUPERTONIC_VOICE_STYLE to enable");
        return;
    };

    // Native 44.1 kHz path — exercises the identity resampler short-circuit.
    let mut cfg = SupertonicConfig::new(onnx_dir.clone(), voice_style.clone());
    cfg.target_sample_rate_hz = 44_100;

    let synth: Arc<dyn SpeechSynth> =
        Arc::new(SupertonicSynth::spawn(cfg).expect("spawn supertonic"));

    let samples = synth
        .synthesize("Hello, world.")
        .await
        .expect("synthesize");

    assert!(!samples.is_empty(), "expected non-empty audio");
    assert!(
        samples.len() > 22_050,
        "expected ≥ 0.5 s at 44.1 kHz, got {} samples",
        samples.len()
    );
    assert!(
        samples.iter().all(|s| s.is_finite()),
        "audio contains NaN or infinity"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn smoke_resamples_to_22050() {
    let Some(onnx_dir) = env_path("SUPERTONIC_ONNX_DIR") else {
        eprintln!("skipping: set SUPERTONIC_ONNX_DIR to enable");
        return;
    };
    let Some(voice_style) = env_path("SUPERTONIC_VOICE_STYLE") else {
        eprintln!("skipping: set SUPERTONIC_VOICE_STYLE to enable");
        return;
    };

    let mut cfg = SupertonicConfig::new(onnx_dir, voice_style);
    cfg.target_sample_rate_hz = 22_050;

    let synth = SupertonicSynth::spawn(cfg).expect("spawn supertonic");
    assert_eq!(synth.target_sample_rate_hz(), 22_050);

    let samples = synth
        .synthesize("Hello, world.")
        .await
        .expect("synthesize");

    assert!(samples.iter().all(|s| s.is_finite()));
    // Expect roughly half the 44.1k length (within 25% tolerance for sinc
    // padding and rounding).
    assert!(
        samples.len() > 8_000,
        "resampled output suspiciously short: {} samples",
        samples.len()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_text_returns_empty() {
    let Some(onnx_dir) = env_path("SUPERTONIC_ONNX_DIR") else {
        eprintln!("skipping: set SUPERTONIC_ONNX_DIR to enable");
        return;
    };
    let Some(voice_style) = env_path("SUPERTONIC_VOICE_STYLE") else {
        eprintln!("skipping: set SUPERTONIC_VOICE_STYLE to enable");
        return;
    };

    let cfg = SupertonicConfig::new(onnx_dir, voice_style);
    let synth = SupertonicSynth::spawn(cfg).expect("spawn supertonic");

    let samples = synth.synthesize("   ").await.expect("synthesize empty");
    assert!(samples.is_empty());
}
