//! Builds the concrete backends an [`AppConfig`] names. This is the only file
//! that knows about backend crates; everything it returns is a core trait
//! object, so the session never sees a concrete provider.

use std::sync::Arc;

use anyhow::{anyhow, Context};
use vesper::session::Backends;
use vesper::traits::{
    AudioTurnDetector, EnergyVad, SpeechDecoder, SpeechSynth, TextTurnDetector, ThinkingEngine,
    VoiceActivation,
};

use crate::app_config::{AppConfig, CUSTOM_VOICE};

/// Everything a call needs, ready to hand to `NexusSession::awaken`.
pub struct Built {
    pub backends: Backends,
    /// The engine memory summarisation runs on.
    pub summarizer: Arc<dyn ThinkingEngine>,
    /// Thresholds of the configured end-of-turn detectors (for the UI lanes).
    pub audio_eou_threshold: Option<f32>,
    pub text_eou_threshold: Option<f32>,
}

/// Build every backend. Heavy model loads happen here — run it off the UI thread.
pub async fn build(cfg: &AppConfig) -> anyhow::Result<Built> {
    cfg.validate()?;
    let chain = |primary: &String, fallbacks: &[String]| -> Vec<String> {
        std::iter::once(primary.clone()).chain(fallbacks.iter().cloned()).collect()
    };

    let mut llm = Vec::new();
    for name in chain(&cfg.llm.backend, &cfg.llm.fallbacks) {
        llm.push(build_llm(cfg, &name).with_context(|| format!("LLM `{name}`"))?);
    }
    let summarizer = if cfg.llm.summarizer.is_empty() || cfg.llm.summarizer == cfg.llm.backend {
        llm[0].clone()
    } else {
        build_llm(cfg, &cfg.llm.summarizer).context("llm.summarizer")?
    };
    let mut stt = Vec::new();
    for name in chain(&cfg.stt.backend, &cfg.stt.fallbacks) {
        stt.push(build_stt(cfg, &name).with_context(|| format!("STT `{name}`"))?);
    }
    let mut tts = Vec::new();
    for name in chain(&cfg.tts.backend, &cfg.tts.fallbacks) {
        tts.push(build_tts(cfg, &name).await.with_context(|| format!("TTS `{name}`"))?);
    }
    let vad = build_vad(cfg).with_context(|| format!("VAD `{}`", cfg.vad.backend))?;
    let audio_eou = build_audio_eou(cfg).context("audio turn detector")?;
    let text_eou = build_text_eou(cfg).context("text turn detector")?;

    Ok(Built {
        audio_eou_threshold: audio_eou.as_ref().map(|_| cfg.blueprint.audio_eou_threshold),
        text_eou_threshold: text_eou.as_ref().map(|d| d.threshold(&cfg.blueprint.language)),
        summarizer,
        backends: Backends { vad, stt, llm, tts, audio_eou, text_eou },
    })
}

fn build_vad(cfg: &AppConfig) -> anyhow::Result<Arc<dyn VoiceActivation>> {
    let v = &cfg.vad;
    Ok(match v.backend.as_str() {
        "energy" => Arc::new(EnergyVad { threshold: v.energy_threshold }),
        #[cfg(feature = "silero")]
        "silero" => {
            let s = v.silero.clone().unwrap_or_default();
            Arc::new(vad_silero::SileroVad::new(&vad_silero::SileroBackendConfig {
                threshold: s.threshold,
                sample_rate: cfg.blueprint.input_sample_rate_hz,
                num_threads: s.num_threads,
            })?)
        }
        #[cfg(feature = "earshot")]
        "earshot" => {
            let t = v.earshot.clone().unwrap_or_default().threshold;
            Arc::new(vad_earshot::EarshotVad::new(&vad_earshot::EarshotBackendConfig { threshold: t })?)
        }
        other => return Err(unavailable(other)),
    })
}

fn build_stt(cfg: &AppConfig, name: &str) -> anyhow::Result<Arc<dyn SpeechDecoder>> {
    let s = &cfg.stt;
    Ok(match name {
        "deepgram" => {
            let mut dg = s.deepgram.clone().context("[stt.deepgram] block missing")?;
            dg.sample_rate = cfg.blueprint.input_sample_rate_hz;
            Arc::new(stt_deepgram::DeepgramStt::new(&dg)?)
        }
        #[cfg(feature = "whisper")]
        "whisper" => {
            let w = s.whisper.clone().unwrap_or_default();
            Arc::new(asr_whisper::WhisperAsr::new(&asr_whisper::WhisperBackendConfig {
                model: w.model.into(),
                num_threads: w.num_threads as i32,
                language: Some(w.language).filter(|l| !l.is_empty()),
                translate: w.translate,
                use_gpu: w.use_gpu,
            })?)
        }
        #[cfg(feature = "sensevoice")]
        "sensevoice" => {
            let sv = s.sensevoice.clone().unwrap_or_default();
            Arc::new(asr_sensevoice::SenseVoiceAsr::new(&asr_sensevoice::SenseVoiceBackendConfig {
                model: sv.model.into(),
                tokens: sv.tokens.into(),
                num_threads: sv.num_threads as i32,
                language: sv.language,
                use_itn: sv.use_itn,
            })?)
        }
        other => return Err(unavailable(other)),
    })
}

async fn build_tts(cfg: &AppConfig, name: &str) -> anyhow::Result<Arc<dyn SpeechSynth>> {
    let t = &cfg.tts;
    Ok(match name {
        "deepgram" => {
            let d = t.deepgram.clone().context("[tts.deepgram] block missing")?;
            Arc::new(tts_deepgram::DeepgramTts::new(&tts_deepgram::DeepgramTtsBackendConfig {
                api_key: d.api_key,
                model: d.voice,
                sample_rate: d.sample_rate,
                ..Default::default()
            })?)
        }
        "elevenlabs" => {
            let e = t.elevenlabs.clone().context("[tts.elevenlabs] block missing")?;
            let custom = e.voice == CUSTOM_VOICE;
            Arc::new(
                tts_elevenlabs::ElevenLabsTts::new(&tts_elevenlabs::ElevenLabsBackendConfig {
                    api_key: e.api_key,
                    voice_id: if custom { String::new() } else { e.voice },
                    voice_example_path: if custom { e.voice_example_path } else { String::new() },
                    voice_prompt: e.voice_prompt,
                    model_id: e.model_id,
                    ..Default::default()
                })
                .await?,
            )
        }
        #[cfg(feature = "supertonic")]
        "supertonic" => {
            let s = t.supertonic.clone().unwrap_or_default();
            let voice = if s.voice == CUSTOM_VOICE {
                tts_supertonic::VoiceSelection::Custom(s.voice_example_path.into())
            } else {
                tts_supertonic::VoiceSelection::Preset(s.voice)
            };
            Arc::new(tts_supertonic::SupertonicSynth::spawn_with_voice(voice, s.speed)?)
        }
        #[cfg(feature = "kokoro")]
        "kokoro" => {
            let k = t.kokoro.clone().unwrap_or_default();
            Arc::new(tts_kokoro::KokoroSynth::spawn(tts_kokoro::KokoroConfig {
                voice: k.voice,
                lang: k.lang,
                speed: k.speed,
                ..Default::default()
            })?)
        }
        other => return Err(unavailable(other)),
    })
}

fn build_llm(cfg: &AppConfig, name: &str) -> anyhow::Result<Arc<dyn ThinkingEngine>> {
    let l = &cfg.llm;
    Ok(match name {
        "openai" => Arc::new(llm_openai::OpenAiEngine::new(l.openai.as_ref().context("[llm.openai] block missing")?)?),
        "gemini" => {
            let g = l.gemini.clone().context("[llm.gemini] block missing")?;
            Arc::new(llm_openai::OpenAiEngine::new(&llm_openai::OpenAiBackendConfig {
                api_key: g.api_key,
                model: g.model,
                temperature: g.temperature,
                ..llm_openai::OpenAiBackendConfig::gemini()
            })?)
        }
        #[cfg(feature = "local-llm")]
        "local" => {
            let c = l.local.clone().unwrap_or_default();
            Arc::new(llm_local::LocalLlm::new(&llm_local::LocalLlmConfig {
                model_path: c.model_path.into(),
                n_ctx: c.n_ctx,
                max_tokens: c.max_tokens,
                n_gpu_layers: c.n_gpu_layers,
            })?)
        }
        other => return Err(unavailable(other)),
    })
}

fn build_audio_eou(cfg: &AppConfig) -> anyhow::Result<Option<Arc<dyn AudioTurnDetector>>> {
    let d = &cfg.audio_turn_detector;
    Ok(match d.backend.as_str() {
        "off" => None,
        #[cfg(feature = "smartv3")]
        "smartv3" => Some(Arc::new(turn_detector_smart_v3::SmartTurnV3::new(&turn_detector_smart_v3::SmartTurnV3Config {
            model: d.model.clone().into(),
            num_threads: d.num_threads as i16,
        })?)),
        other => return Err(unavailable(other)),
    })
}

fn build_text_eou(cfg: &AppConfig) -> anyhow::Result<Option<Arc<dyn TextTurnDetector>>> {
    let d = &cfg.text_turn_detector;
    Ok(match d.backend.as_str() {
        "off" => None,
        #[cfg(feature = "livekit-turn")]
        "livekit" => Some(Arc::new(turn_detector_livekit::LiveKitTurn::new(&turn_detector_livekit::LiveKitTurnConfig {
            model: d.model.clone().into(),
            num_threads: d.num_threads as i16,
            ..Default::default()
        })?)),
        other => return Err(unavailable(other)),
    })
}

/// Unreachable after `validate()`, which only accepts compiled backends.
fn unavailable(name: &str) -> anyhow::Error {
    anyhow!("backend `{name}` is not available in this build")
}
