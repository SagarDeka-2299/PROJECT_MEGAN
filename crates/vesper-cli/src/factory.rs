//! Builds the backends an [`AppConfig`] names. This is the only file that
//! knows concrete backend types; everything it returns is a core trait object.

use std::sync::Arc;

use anyhow::Context;
use openai_compat::{EmbedConfig, JudgeConfig, LlmConfig, OpenAiEmbedder, OpenAiJudge, OpenAiLlm, OpenAiStt, OpenAiTts, SttConfig, TtsConfig};
use vesper::session::Backends;
use vesper::traits::{AnswerCheck, Embedder, EnergyVad, SpeechDecoder, SpeechSynth, ThinkingEngine, TurnJudge, VoiceActivation};

use crate::app_config::{AppConfig, Route};

/// Everything a call needs, ready to hand to `NexusSession::awaken`.
pub struct Built {
    pub backends: Backends,
    /// The engine context summaries run on.
    pub summarizer: Arc<dyn ThinkingEngine>,
}

/// Build every backend (no network I/O happens here).
pub fn build(cfg: &AppConfig) -> anyhow::Result<Built> {
    cfg.validate()?;
    let stt = routes(&cfg.stt.provider, &cfg.stt.model, &cfg.stt.fallbacks)
        .map(|(p, m, _)| build_stt(cfg, p, m))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let llm = routes(&cfg.llm.provider, &cfg.llm.model, &cfg.llm.fallbacks)
        .map(|(p, m, _)| build_llm(cfg, p, m))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let tts = routes(&cfg.tts.provider, &cfg.tts.model, &cfg.tts.fallbacks)
        .map(|(p, m, v)| build_tts(cfg, p, m, v))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let summarizer = match &cfg.llm.summarizer {
        s if s.provider.is_empty() => llm[0].clone(),
        s => build_llm(cfg, &s.provider, &s.model).context("llm.summarizer")?,
    };
    // System 1 (the judge's small model) also checks cached answers.
    let system_one = if cfg.judge.enabled { Some(build_judge(cfg)?) } else { None };
    let embedder = if cfg.cache.enabled { Some(build_embedder(cfg)?) } else { None };
    let answer_check = system_one.clone().filter(|_| embedder.is_some()).map(|j| j as Arc<dyn AnswerCheck>);
    let turn_judge = system_one.map(|j| j as Arc<dyn TurnJudge>);
    Ok(Built { summarizer, backends: Backends { vad: build_vad(cfg)?, stt, llm, tts, turn_judge, embedder, answer_check } })
}

/// Primary then fallbacks as `(provider, model, voice override)`.
fn routes<'a>(provider: &'a str, model: &'a str, fallbacks: &'a [Route]) -> impl Iterator<Item = (&'a str, &'a str, &'a str)> {
    std::iter::once((provider, model, "")).chain(fallbacks.iter().map(|f| (f.provider.as_str(), f.model.as_str(), f.voice.as_str())))
}

fn build_vad(cfg: &AppConfig) -> anyhow::Result<Arc<dyn VoiceActivation>> {
    let v = &cfg.vad;
    Ok(match v.backend.as_str() {
        "energy" => Arc::new(EnergyVad { threshold: v.energy_threshold }),
        _ => Arc::new(vad_silero::SileroVad::new(&vad_silero::SileroBackendConfig {
            threshold: v.threshold,
            sample_rate: cfg.blueprint.input_sample_rate_hz,
            num_threads: v.num_threads,
        })?),
    })
}

fn build_stt(cfg: &AppConfig, provider: &str, model: &str) -> anyhow::Result<Arc<dyn SpeechDecoder>> {
    let p = cfg.provider(provider)?;
    let c = SttConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: model.into(), language: cfg.stt.language.clone() };
    Ok(Arc::new(OpenAiStt::new(&c, cfg.blueprint.input_sample_rate_hz)?))
}

fn build_llm(cfg: &AppConfig, provider: &str, model: &str) -> anyhow::Result<Arc<dyn ThinkingEngine>> {
    let p = cfg.provider(provider)?;
    let c = LlmConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: model.into(), temperature: cfg.llm.temperature };
    Ok(Arc::new(OpenAiLlm::new(&c)?))
}

fn build_tts(cfg: &AppConfig, provider: &str, model: &str, voice: &str) -> anyhow::Result<Arc<dyn SpeechSynth>> {
    let p = cfg.provider(provider)?;
    let t = &cfg.tts;
    let c = TtsConfig {
        base_url: p.base_url.clone(),
        api_key: p.api_key.clone(),
        model: model.into(),
        voice: if voice.is_empty() { t.voice.clone() } else { voice.into() },
        speed: t.speed,
        sample_rate: t.sample_rate,
    };
    Ok(Arc::new(OpenAiTts::new(&c)?))
}

fn build_judge(cfg: &AppConfig) -> anyhow::Result<Arc<OpenAiJudge>> {
    let j = &cfg.judge;
    let p = cfg.provider(&j.provider)?;
    let c = JudgeConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: j.model.clone(), fillers: j.fillers.clone() };
    Ok(Arc::new(OpenAiJudge::new(&c)?))
}

fn build_embedder(cfg: &AppConfig) -> anyhow::Result<Arc<dyn Embedder>> {
    let p = cfg.provider(&cfg.cache.provider)?;
    let c = EmbedConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: cfg.cache.model.clone() };
    Ok(Arc::new(OpenAiEmbedder::new(&c)?))
}
