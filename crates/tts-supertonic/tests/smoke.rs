//! End-to-end smoke test for `SupertonicSynth` against the build-provisioned
//! model files. Needs the models fetched (not `VESPER_SKIP_MODEL_FETCH`):
//!     cargo test -p tts-supertonic --test smoke -- --ignored --nocapture

use std::path::PathBuf;

use tts_supertonic::{SupertonicConfig, SupertonicSynth, VoiceSelection};
use vesper::traits::SpeechSynth;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "loads the real Supertonic models; run with --ignored"]
async fn synthesizes_native_44k_audio() {
    let synth = SupertonicSynth::spawn_with_voice(VoiceSelection::Preset("F1".into()), 1.05).expect("spawn");
    assert_eq!(synth.sample_rate_hz(), 44_100);

    let samples = synth.synthesize("Hello, world.").await.expect("synthesize");
    assert!(samples.len() > 22_050, "expected >= 0.5 s at 44.1 kHz, got {} samples", samples.len());
    assert!(samples.iter().all(|s| s.is_finite()), "audio contains NaN or infinity");
    assert!(synth.synthesize("   ").await.expect("empty").is_empty());
}

#[test]
fn missing_override_dir_is_rejected() {
    let cfg = SupertonicConfig::new(PathBuf::from("/definitely/not/here"), PathBuf::new());
    let err = SupertonicSynth::spawn(cfg).err().expect("must fail");
    assert!(format!("{err:#}").contains("does not exist"), "{err:#}");
}
