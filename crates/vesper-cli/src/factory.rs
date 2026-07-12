//! Resolve the [`AppConfig`] into concrete `Arc<dyn Trait>` instances. Every
//! backend in the config is optional — picking happens via the `backend` field.

use std::sync::Arc;

use anyhow::{anyhow, Context};
use vesper::traits::{
    EchoLlm, AudioTurnDetector, EnergyVad, EchoStt, SineSynth, SpeechDecoder,
    SpeechSynth, TextTurnDetector, ThinkingEngine, VoiceActivation,
};

use crate::app_config::{
    AppConfig, AudioTurnDetectorConfig, LlmConfig, SttConfig, TextTurnDetectorConfig, TtsConfig,
    VadConfig,
};

pub struct ResolvedBackends {
    pub vad: Arc<dyn VoiceActivation>,
    pub stt: Arc<dyn SpeechDecoder>,
    pub tts: Arc<dyn SpeechSynth>,
    pub llm: Arc<dyn ThinkingEngine>,
    pub audio_td: Option<Arc<dyn AudioTurnDetector>>,
    pub text_td: Option<Arc<dyn TextTurnDetector>>,

    /// Active sample rate of the chosen TTS. The session config needs this so
    /// echo forwards bytes at the correct rate.
    pub tts_sample_rate: u32,
}

pub fn resolve(app: &AppConfig) -> anyhow::Result<ResolvedBackends> {
    let vad = build_vad(&app.vad)?;
    let stt = build_stt(&app.stt)?;
    let (tts, tts_sample_rate) = build_tts(&app.tts)?;
    let llm = build_llm(&app.llm)?;
    let audio_td = build_audio_turn_detector(&app.audio_turn_detector)?;
    let text_td = build_text_turn_detector(&app.text_turn_detector)?;
    Ok(ResolvedBackends { vad, stt, tts, llm, audio_td, text_td, tts_sample_rate })
}

// ── VAD ──────────────────────────────────────────────────────────────────────

pub fn build_vad(cfg: &VadConfig) -> anyhow::Result<Arc<dyn VoiceActivation>> {
    match cfg.backend.as_str() {
        "stub" | "" => Ok(Arc::new(EnergyVad { threshold: cfg.stub.threshold })),

        #[cfg(feature = "earshot")]
        "earshot" => {
            let shadow = cfg.earshot.clone().unwrap_or_default();
            let real = vad_earshot::EarshotBackendConfig { threshold: shadow.threshold };
            Ok(Arc::new(vad_earshot::EarshotVad::new(&real)?))
        }

        #[cfg(feature = "silero")]
        "silero" => {
            let shadow = cfg.silero.clone().unwrap_or_default();
            let real = vad_silero::SileroBackendConfig {
                threshold: shadow.threshold,
                sample_rate: shadow.sample_rate,
                num_threads: shadow.num_threads as u32,
            };
            Ok(Arc::new(vad_silero::SileroVad::new(&real)?))
        }

        other => Err(anyhow!(
            "VAD backend `{other}` is not compiled in (build with the matching --features flag)"
        )),
    }
}

// ── STT ──────────────────────────────────────────────────────────────────────

pub fn build_stt(cfg: &SttConfig) -> anyhow::Result<Arc<dyn SpeechDecoder>> {
    match cfg.backend.as_str() {
        "stub" | "" => Ok(Arc::new(EchoStt)),

        "deepgram" => {
            let dg = cfg
                .deepgram
                .as_ref()
                .context("stt.deepgram block missing — fill in api_key + model")?;
            Ok(Arc::new(stt_deepgram::DeepgramStt::new(dg)?))
        }

        #[cfg(feature = "sensevoice")]
        "sensevoice" => {
            let s = cfg
                .sensevoice
                .as_ref()
                .context("stt.sensevoice block missing")?;
            let real = asr_sensevoice::SenseVoiceBackendConfig {
                model: s.model.clone().into(),
                tokens: s.tokens.clone().into(),
                num_threads: s.num_threads as i32,
                language: s.language.clone(),
                use_itn: s.use_itn,
            };
            Ok(Arc::new(asr_sensevoice::SenseVoiceAsr::new(&real)?))
        }

        #[cfg(feature = "whisper")]
        "whisper" => {
            let s = cfg.whisper.as_ref().context("stt.whisper block missing")?;
            let real = asr_whisper::WhisperBackendConfig {
                model: s.model.clone().into(),
                num_threads: s.num_threads as i32,
                language: s.language.clone(),
                translate: s.translate,
                use_gpu: s.use_gpu,
            };
            Ok(Arc::new(asr_whisper::WhisperAsr::new(&real)?))
        }

        other => Err(anyhow!(
            "STT backend `{other}` is not compiled in (build with the matching --features flag)"
        )),
    }
}

// ── TTS ──────────────────────────────────────────────────────────────────────

pub fn build_tts(cfg: &TtsConfig) -> anyhow::Result<(Arc<dyn SpeechSynth>, u32)> {
    match cfg.backend.as_str() {
        "stub" | "" => Ok((Arc::new(SineSynth { sample_rate_hz: 16_000 }), 16_000)),

        "deepgram" => {
            let dg = cfg
                .deepgram
                .as_ref()
                .context("tts.deepgram block missing — fill in api_key + pick a voice")?;
            // Translate the shadow → crate config (the crate field is still
            // called `model` because that's Deepgram's API URL param).
            let real_cfg = tts_deepgram::DeepgramTtsBackendConfig {
                api_key: dg.api_key.clone(),
                model: dg.voice.clone(),
                sample_rate: 16_000,
                base_url: "https://api.deepgram.com".into(),
            };
            let real = tts_deepgram::DeepgramTts::new(&real_cfg)?;
            let rate = real.sample_rate();
            Ok((Arc::new(real), rate))
        }

        "elevenlabs" => {
            let el = cfg
                .elevenlabs
                .as_ref()
                .context("tts.elevenlabs block missing — fill in api_key + pick a voice")?;
            // The crate currently exposes `voice_id`. Translate the shadow,
            // honoring the custom-voice cloning path when voice == "custom".
            let mut real_cfg = tts_elevenlabs::ElevenLabsBackendConfig::default();
            real_cfg.api_key = el.api_key.clone();
            real_cfg.voice_id = if el.voice == crate::tui::voice_catalog::CUSTOM_SENTINEL {
                // Cloning path: defer the actual voice_id resolution to the
                // adapter (which clones the audio + caches by SHA-256).
                String::new()
            } else {
                el.voice.clone()
            };
            // Carry the cloning inputs through the adapter for resolution.
            real_cfg.voice_example_path = el.voice_example_path.clone();
            real_cfg.voice_prompt = el.voice_prompt.clone();
            let real = tts_elevenlabs::ElevenLabsTts::new(&real_cfg)?;
            let rate = real.sample_rate();
            Ok((Arc::new(real), rate))
        }

        #[cfg(feature = "supertonic")]
        "supertonic" => {
            let s = cfg
                .supertonic
                .as_ref()
                .context("tts.supertonic block missing — pick a voice")?;

            let selection = if s.voice == crate::tui::voice_catalog::CUSTOM_SENTINEL {
                tts_supertonic::VoiceSelection::Custom(
                    std::path::PathBuf::from(&s.voice_example_path),
                )
            } else {
                tts_supertonic::VoiceSelection::Preset(s.voice.clone())
            };

            let real = tts_supertonic::SupertonicSynth::spawn_with_voice(
                selection,
                if s.speed > 0.0 { s.speed } else { 1.05 },
            )?;
            let rate = real.target_sample_rate_hz();
            Ok((Arc::new(real), rate))
        }

        #[cfg(feature = "kokoro")]
        "kokoro" => {
            let k = cfg
                .kokoro
                .as_ref()
                .context("tts.kokoro block missing — pick a voice")?;

            // Extract the binary-embedded model + voices archive to disk
            // (cached in the user's data dir). Falls back to download on
            // first run if the embedded asset isn't present.
            let (model_path, voices_path) = tts_kokoro::extract_embedded()?;

            let mut k_cfg = tts_kokoro::KokoroConfig::new(model_path, voices_path);
            if !k.voice.trim().is_empty() {
                k_cfg.voice = k.voice.clone();
            }
            if !k.lang.trim().is_empty() {
                k_cfg.lang = k.lang.clone();
            }
            if k.speed > 0.0 {
                k_cfg.speed = k.speed;
            }
            // Emit at Kokoro's native 24 kHz; echo handles playback-rate
            // matching downstream.
            k_cfg.target_sample_rate_hz = 24_000;
            let rate = k_cfg.target_sample_rate_hz;

            let real = tts_kokoro::KokoroSynth::spawn(k_cfg)?;
            Ok((Arc::new(real), rate))
        }

        #[cfg(not(feature = "kokoro"))]
        "kokoro" => Err(anyhow!(
            "Kokoro TTS is not compiled in this build. Rebuild with the `kokoro` \
             feature: `cargo run -p vesper-cli --features kokoro`."
        )),

        other => Err(anyhow!(
            "TTS backend `{other}` is unknown (supported: stub | deepgram | elevenlabs | supertonic | kokoro)"
        )),
    }
}

// ── LLM ──────────────────────────────────────────────────────────────────────

pub fn build_llm(cfg: &LlmConfig) -> anyhow::Result<Arc<dyn ThinkingEngine>> {
    match cfg.backend.as_str() {
        "stub" | "" => Ok(Arc::new(EchoLlm)),

        // Local on-device GGUF (default: Gemma 4 E2B). Fully offline.
        #[cfg(feature = "local-llm")]
        "local" | "gemma" => {
            let lc = cfg.local.clone().unwrap_or_default();
            let local_cfg = llm_local::LocalLlmConfig {
                model_path: lc.model_path.into(),
                n_ctx: lc.n_ctx,
                max_tokens: lc.max_tokens,
                n_gpu_layers: lc.n_gpu_layers,
            };
            Ok(Arc::new(llm_local::LocalLlm::new(&local_cfg)?))
        }
        #[cfg(not(feature = "local-llm"))]
        "local" | "gemma" => Err(anyhow!(
            "LLM backend `local` requires building with the `local-llm` feature"
        )),

        // Universal OpenAI-compatible gateway: one client for OpenAI, Groq,
        // Together, OpenRouter, Ollama, vLLM, DeepSeek, Anthropic-compat, … —
        // pick the provider purely via the `[llm.openai]` block's base_url +
        // auth_header/auth_prefix + model. No per-provider struct/recompile.
        "openai" | "gateway" => {
            let oa = cfg
                .openai
                .as_ref()
                .context("llm.openai/gateway block missing — fill in api_key + base_url + model")?;
            Ok(Arc::new(llm_openai::OpenAiEngine::new(oa)?))
        }

        "gemini" => {
            let g = cfg
                .gemini
                .as_ref()
                .context("llm.gemini block missing — fill in api_key + model")?;
            Ok(Arc::new(llm_gemini::GeminiEngine::new(g)?))
        }

        other => Err(anyhow!(
            "LLM backend `{other}` is unknown (supported: stub | local | openai | gateway | gemini)"
        )),
    }
}

// ── Turn detectors ──────────────────────────────────────────────────────────

pub fn build_audio_turn_detector(
    cfg: &AudioTurnDetectorConfig,
) -> anyhow::Result<Option<Arc<dyn AudioTurnDetector>>> {
    match cfg.backend.as_str() {
        "stub" | "" => Ok(None),

        #[cfg(feature = "smartv3")]
        "smartv3" => {
            let real = turn_detector_smart_v3::SmartTurnV3Config {
                // Empty path → use the binary-embedded model.
                model: cfg.model.clone().into(),
                num_threads: cfg.num_threads as i16,
            };
            Ok(Some(Arc::new(turn_detector_smart_v3::SmartTurnV3::new(&real)?)))
        }

        other => Err(anyhow!(
            "audio_turn_detector backend `{other}` is not compiled in"
        )),
    }
}

pub fn build_text_turn_detector(
    cfg: &TextTurnDetectorConfig,
) -> anyhow::Result<Option<Arc<dyn TextTurnDetector>>> {
    match cfg.backend.as_str() {
        "stub" | "" => Ok(None),

        #[cfg(feature = "livekit-turn")]
        "livekit" => {
            let real = turn_detector_livekit::LiveKitTurnConfig {
                // Empty paths → use the binary-embedded files.
                model: cfg.model.clone().into(),
                tokenizer: cfg.tokenizer.clone().into(),
                languages_json: cfg.languages_json.clone().into(),
                num_threads: cfg.num_threads as i16,
            };
            Ok(Some(Arc::new(turn_detector_livekit::LiveKitTurn::new(&real)?)))
        }

        other => Err(anyhow!(
            "text_turn_detector backend `{other}` is not compiled in"
        )),
    }
}

// Supertonic voice-example logic now lives inside the tts-supertonic crate
// (see `VoiceSelection` + `spawn_with_voice`). The orchestrator only chooses
// between a preset name and a `custom` path; the adapter handles extension
// sniffing, error reporting, and fallback to the bundled F1 preset.
