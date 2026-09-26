//! End-to-end smoke test for `KokoroSynth` against the build-provisioned
//! weights. Needs the models fetched (not `VESPER_SKIP_MODEL_FETCH`):
//!     cargo test -p tts-kokoro --test smoke -- --ignored --nocapture

use tts_kokoro::{KokoroConfig, KokoroSynth};
use vesper::traits::SpeechSynth;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "loads the real Kokoro model; run with --ignored"]
async fn synthesizes_native_24k_audio() {
    let synth = KokoroSynth::spawn(KokoroConfig::default()).expect("spawn");
    assert_eq!(synth.sample_rate_hz(), 24_000);
    let samples = synth.synthesize("Hello, world.").await.expect("synthesize");
    assert!(samples.len() > 12_000, "expected >= 0.5 s at 24 kHz, got {}", samples.len());
    assert!(samples.iter().all(|s| s.is_finite()));
    assert!(synth.synthesize("   ").await.expect("empty").is_empty());
}

#[test]
fn missing_override_is_a_load_error_not_a_download() {
    let cfg = KokoroConfig { model_path: "/definitely/not/here.onnx".into(), ..KokoroConfig::default() };
    let err = KokoroSynth::spawn(cfg).err().expect("must fail");
    assert!(format!("{err:#}").contains("does not exist"), "{err:#}");
}
