//! Builds the backends an [`AppConfig`] names. This is the only file that
//! knows concrete backend types; everything it returns is a core trait object.

use std::sync::Arc;

use anyhow::Context;
use openai_compat::{DecisionJudge, EmbedConfig, JudgeConfig, LlmConfig, OpenAiEmbedder, OpenAiJudge, OpenAiLlm, OpenAiStt, OpenAiTts, SttConfig, TtsConfig};
use vesper::session::Backends;
use vesper::traits::{AnswerCheck, Embedder, EnergyVad, SpeechDecoder, SpeechSynth, ThinkingEngine, TurnJudge, VoiceActivation};

use vesper_http::Http;
use vesper_link::config::{AppConfig, Route};

/// Everything a call needs, ready to hand to `NexusSession::awaken`.
pub struct Built {
    pub backends: Backends,
    /// The engine context summaries run on.
    pub summarizer: Arc<dyn ThinkingEngine>,
    /// Local models loaded for the call: `(module, what, ms)`, reported once
    /// the session is up (the timeline shows them before the call).
    pub prepared: Vec<(&'static str, String, u64)>,
}

/// Build every backend (no network I/O happens here).
/// `http` is the transport every provider call of this session goes through
/// (it records them); each backend gets a clone.
/// Whose view of the shared store a call gets (one user for now).
pub const USER: &str = "default";

pub fn build(cfg: &AppConfig, http: &Http, vectors: Option<&Arc<vesper_store::Store>>) -> anyhow::Result<Built> {
    cfg.validate()?;
    let stt = routes(&cfg.stt.provider, &cfg.stt.model, &cfg.stt.fallbacks)
        .map(|(p, m, _)| build_stt(http, cfg, p, m))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let llm = routes(&cfg.llm.provider, &cfg.llm.model, &cfg.llm.fallbacks)
        .map(|(p, m, _)| build_llm(http, cfg, p, m))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let tts = routes(&cfg.tts.provider, &cfg.tts.model, &cfg.tts.fallbacks)
        .map(|(p, m, v)| build_tts(http, cfg, p, m, v))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let summarizer = match &cfg.llm.summarizer {
        s if s.provider.is_empty() => llm[0].clone(),
        s => build_llm(http, cfg, &s.provider, &s.model).context("llm.summarizer")?,
    };
    // System 1 (the judge's small model) also checks cached answers.
    let system_one = if cfg.judge.enabled { Some(build_judge(http, cfg)?) } else { None };
    let embedder = if cfg.cache.enabled { Some(build_embedder(http, cfg)?) } else { None };
    let (turn_judge, answer_check) = match system_one {
        // System 1 also rules on paused answers, so it serves with or without the cache.
        Some((judge, check)) => (Some(judge), Some(check)),
        None => (None, None),
    };
    let store = vectors.map(|s| s.scoped(USER));
    let mut prepared = Vec::new();
    let started = std::time::Instant::now();
    let fillers: Option<Arc<dyn vesper::traits::FillerBank>> = match &store {
        Some(store) if cfg.fillers.enabled => crate::fillers::Fillers::new(store.clone(), cfg.fillers.threshold)
            .map(|f| Arc::new(f) as _)
            .map_err(|e| tracing::warn!(target: "vesperd", "no filler bank this call: {e:#}"))
            .ok(),
        _ => None,
    };
    if fillers.is_some() {
        prepared.push(("filler", "filler sound embedder (local model) loaded + warmed up".to_string(), started.elapsed().as_millis() as u64));
    }
    let started = std::time::Instant::now();
    let vad = build_vad(cfg)?;
    let what = match gate(cfg) {
        Some(g) if g.split => "voice gate (CAM++) + voice splitter (local models) loaded + warmed up",
        Some(_) => "voice gate (CAM++, local model) loaded + warmed up",
        None => "VAD (local model) loaded + warmed up",
    };
    prepared.push(("vad", what.to_string(), started.elapsed().as_millis() as u64));
    Ok(Built { summarizer, prepared, backends: Backends { vad, stt, llm, tts, turn_judge, embedder, answer_check, store, fillers } })
}

/// Primary then fallbacks as `(provider, model, voice override)`.
fn routes<'a>(provider: &'a str, model: &'a str, fallbacks: &'a [Route]) -> impl Iterator<Item = (&'a str, &'a str, &'a str)> {
    std::iter::once((provider, model, "")).chain(fallbacks.iter().map(|f| (f.provider.as_str(), f.model.as_str(), f.voice.as_str())))
}

/// The voice gate's settings, with an enrolled user.
fn gate(cfg: &AppConfig) -> Option<vad_gate::GateConfig> {
    let v = &cfg.vad;
    (!v.voiceprint.trim().is_empty()).then(|| vad_gate::GateConfig {
        voiceprint: v.voiceprint.clone(),
        model: v.gate_model.clone(),
        floor_dbfs: v.gate_floor_dbfs,
        threshold: v.gate_threshold,
        threshold_over_assistant: v.gate_threshold_over_assistant,
        num_threads: v.num_threads.max(2),
        split: v.split_voices,
    })
}

fn build_vad(cfg: &AppConfig) -> anyhow::Result<Arc<dyn VoiceActivation>> {
    let v = &cfg.vad;
    if let Some(g) = gate(cfg) {
        // An enrolled user: only their voice (CAM++) counts as speech.
        return Ok(Arc::new(vad_gate::VoiceGate::new(&g)?));
    }
    Ok(match v.backend.as_str() {
        "energy" => Arc::new(EnergyVad { threshold: v.energy_threshold }),
        _ => Arc::new(vad_silero::SileroVad::new(&vad_silero::SileroBackendConfig {
            threshold: v.threshold,
            sample_rate: cfg.blueprint.input_sample_rate_hz,
            num_threads: v.num_threads,
        })?),
    })
}

pub(crate) fn build_stt(http: &Http, cfg: &AppConfig, provider: &str, model: &str) -> anyhow::Result<Arc<dyn SpeechDecoder>> {
    let p = cfg.provider(provider)?;
    let rate = cfg.blueprint.input_sample_rate_hz;
    match p.api() {
        "elevenlabs" => return Ok(Arc::new(elevenlabs::ElevenStt::new(&p.base_url, &p.api_key, model, &cfg.stt.language, rate, http.clone())?)),
        "deepgram" => return Ok(Arc::new(deepgram::DeepgramStt::new(&p.base_url, &p.api_key, model, &cfg.stt.language, rate, http.clone())?)),
        _ => {}
    }
    let c = SttConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: model.into(), language: cfg.stt.language.clone() };
    Ok(Arc::new(OpenAiStt::new(&c, cfg.blueprint.input_sample_rate_hz, http.clone())?))
}

fn build_llm(http: &Http, cfg: &AppConfig, provider: &str, model: &str) -> anyhow::Result<Arc<dyn ThinkingEngine>> {
    let p = cfg.provider(provider)?;
    let c = LlmConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: model.into(), temperature: cfg.llm.temperature, extra: p.extra.clone() };
    Ok(Arc::new(OpenAiLlm::new(&c, http.clone())?))
}

fn build_tts(http: &Http, cfg: &AppConfig, provider: &str, model: &str, voice: &str) -> anyhow::Result<Arc<dyn SpeechSynth>> {
    let p = cfg.provider(provider)?;
    let t = &cfg.tts;
    let voice = if voice.is_empty() { t.voice.clone() } else { voice.into() };
    match p.api() {
        "elevenlabs" => return Ok(Arc::new(elevenlabs::ElevenTts::new(&p.base_url, &p.api_key, model, &voice, t.sample_rate, t.speed, http.clone())?)),
        "fish" => return Ok(Arc::new(fish_audio::FishTts::new(&p.base_url, &p.api_key, model, &voice, t.sample_rate, t.speed, http.clone())?.with_live(t.live))),
        _ => {}
    }
    let c = TtsConfig {
        base_url: p.base_url.clone(),
        api_key: p.api_key.clone(),
        model: model.into(),
        voice,
        speed: t.speed,
        sample_rate: t.sample_rate,
    };
    Ok(Arc::new(OpenAiTts::new(&c, http.clone())?))
}

/// System 1: one backend serving as both turn judge and answer check.
fn build_judge(http: &Http, cfg: &AppConfig) -> anyhow::Result<(Arc<dyn TurnJudge>, Arc<dyn AnswerCheck>)> {
    let j = &cfg.judge;
    let p = cfg.provider(&j.provider)?;
    let c = JudgeConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: j.model.clone(), fillers: j.fillers.clone(), nudges: j.nudges.clone(), repairs: j.repairs.clone(), extra: p.extra.clone() };
    Ok(if j.endpoint == "decisions" || j.endpoint == "systemone" {
        let judge = Arc::new(if j.endpoint == "decisions" { DecisionJudge::new(&c, http.clone())? } else { DecisionJudge::systemone(&c, http.clone())? });
        (judge.clone(), judge)
    } else {
        let judge = Arc::new(OpenAiJudge::new(&c, http.clone())?);
        (judge.clone(), judge)
    })
}

fn build_embedder(http: &Http, cfg: &AppConfig) -> anyhow::Result<Arc<dyn Embedder>> {
    let p = cfg.provider(&cfg.cache.provider)?;
    let c = EmbedConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: cfg.cache.model.clone() };
    Ok(Arc::new(OpenAiEmbedder::new(&c, http.clone())?))
}

#[cfg(test)]
mod tests {
    use vesper::traits::{ChatPrompt, Resume};

    /// The live system 1 (config.toml) tells a backchannel from other reasons to go on.
    /// `cargo test -p vesperd -- --ignored system_one_tells`
    #[tokio::test]
    #[ignore = "calls the live system 1 of config.toml"]
    async fn system_one_tells_a_backchannel_from_a_question() {
        let cfg = vesper_link::AppConfig::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.toml"))).unwrap();
        let (_, check) = super::build_judge(&vesper_http::Http::untraced().unwrap(), &cfg).unwrap();
        let (heard, unspoken) = ("The Pixel 9 has a great camera and a bright screen.", "It costs 799 dollars and ships next week.");
        let mut wrong = Vec::new();
        let fillers = ["Mm-hmm.".to_string(), "Okay.".into(), "Haan.".into()];
        for (said, want) in [
            ("ok", Resume::Filler(Some(1))),
            ("haan", Resume::Filler(Some(2))),
            ("yep, sure", Resume::Filler(None)),
            ("and the price?", Resume::Continue),
            ("what's the weather today?", Resume::Answer),
        ] {
            let got = check.resume(&ChatPrompt::default(), heard, unspoken, said, &fillers).await.unwrap();
            println!("{said:?} → {got:?}");
            if got != want {
                wrong.push((said, got, want));
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}
