//! Builds the backends an [`AppConfig`] names. This is the only file that
//! knows concrete backend types; everything it returns is a core trait object.

use std::sync::Arc;

use anyhow::Context;
use openai_compat::{DecisionJudge, EmbedConfig, JudgeConfig, LlmConfig, OpenAiEmbedder, OpenAiJudge, OpenAiLlm, OpenAiStt, OpenAiTts, SttConfig, TtsConfig};
use vesper::session::Backends;
use vesper::traits::{AnswerCheck, Embedder, EnergyVad, SpeechDecoder, SpeechSynth, ThinkingEngine, ToolSpec, TurnJudge, VoiceActivation};

use vesper_http::Http;
use vesper_link::config::{AppConfig, Route};

/// Everything a call needs, ready to hand to `NexusSession::awaken`.
pub struct Built {
    pub backends: Backends,
    /// The engine context summaries run on.
    pub summarizer: Arc<dyn ThinkingEngine>,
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
    let fillers: Option<Arc<dyn vesper::traits::FillerBank>> = match &store {
        Some(store) if cfg.fillers.enabled => crate::fillers::Fillers::new(store.clone(), cfg.fillers.threshold)
            .map(|f| Arc::new(f) as _)
            .map_err(|e| tracing::warn!(target: "vesperd", "no filler bank this call: {e:#}"))
            .ok(),
        _ => None,
    };
    Ok(Built { summarizer, backends: Backends { vad: build_vad(cfg)?, stt, llm, tts, turn_judge, embedder, answer_check, store, fillers } })
}

/// Primary then fallbacks as `(provider, model, voice override)`.
fn routes<'a>(provider: &'a str, model: &'a str, fallbacks: &'a [Route]) -> impl Iterator<Item = (&'a str, &'a str, &'a str)> {
    std::iter::once((provider, model, "")).chain(fallbacks.iter().map(|f| (f.provider.as_str(), f.model.as_str(), f.voice.as_str())))
}

/// The voice gate's settings, with an enrolled user.
pub(crate) fn gate(cfg: &AppConfig) -> Option<vad_gate::GateConfig> {
    let v = &cfg.vad;
    (!v.voiceprint.trim().is_empty()).then(|| vad_gate::GateConfig {
        voiceprint: v.voiceprint.clone(),
        model: v.gate_model.clone(),
        floor_dbfs: v.gate_floor_dbfs,
        threshold: v.gate_threshold,
        threshold_over_assistant: v.gate_threshold_over_assistant,
        num_threads: v.num_threads.max(2),
    })
}

fn build_vad(cfg: &AppConfig) -> anyhow::Result<Arc<dyn VoiceActivation>> {
    let v = &cfg.vad;
    let vad: Arc<dyn VoiceActivation> = if let Some(g) = gate(cfg) {
        // An enrolled user: only their voice (CAM++) counts as speech.
        Arc::new(vad_gate::VoiceGate::new(&g)?)
    } else {
        plain_vad(cfg)?
    };
    if !v.isolate_voice {
        return Ok(vad);
    }
    // The enrolled recording tells it whose voice; without one it finds the caller.
    let path = vesper::model_path::expand_tilde(v.voiceprint.trim());
    let voice = (!v.voiceprint.trim().is_empty()).then(|| vad_gate::voiceprint::recording(&path)).flatten();
    Ok(match vad_gate::Isolated::new(vad.clone(), voice.as_deref(), v.hush) {
        Ok(isolated) => Arc::new(isolated),
        Err(e) => {
            tracing::warn!(target: "vesperd", "no voice isolation this call: {e:#}");
            vad
        }
    })
}

fn plain_vad(cfg: &AppConfig) -> anyhow::Result<Arc<dyn VoiceActivation>> {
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

pub(crate) fn build_llm(http: &Http, cfg: &AppConfig, provider: &str, model: &str) -> anyhow::Result<Arc<dyn ThinkingEngine>> {
    let p = cfg.provider(provider)?;
    let c = LlmConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: model.into(), temperature: cfg.llm.temperature, extra: p.extra.clone(), tools: all_tools(cfg) };
    Ok(Arc::new(OpenAiLlm::new(&c, http.clone())?))
}

/// An agent's one argument.
const QUESTION: &str = r#"{"type":"object","properties":{"question":{"type":"string","description":"What to ask the agent, or what to ask it to do, in full sentences"}},"required":["question"]}"#;

/// What the LLM may call: the enabled tools, then `ask_<name>` for each
/// enabled A2A agent VESPER may ask (`[agents] peers`).
pub(crate) fn all_tools(cfg: &AppConfig) -> Vec<ToolSpec> {
    let agents = cfg.agents.peers.iter().filter(|p| p.enabled).map(|p| ToolSpec {
        enabled: true,
        kind: "a2a".into(),
        name: p.tool_name(),
        description: match p.description.trim() {
            "" => format!("Ask the {} agent a question, or ask it to do something; returns its answer.", p.name),
            said => said.to_string(),
        },
        parameters: QUESTION.into(),
        url: p.url.clone(),
        method: "POST".into(),
        bearer_token: p.bearer_token.clone(),
    });
    cfg.tools.iter().filter(|t| t.enabled).cloned().chain(agents).collect()
}

pub(crate) fn build_tts(http: &Http, cfg: &AppConfig, provider: &str, model: &str, voice: &str) -> anyhow::Result<Arc<dyn SpeechSynth>> {
    let p = cfg.provider(provider)?;
    let t = &cfg.tts;
    let voice = if voice.is_empty() { t.voice.clone() } else { voice.into() };
    match p.api() {
        "elevenlabs" => return Ok(Arc::new(elevenlabs::ElevenTts::new(&p.base_url, &p.api_key, model, &voice, t.sample_rate, t.speed, http.clone())?)),
        "fish" => {
            let options = fish_audio::FishOptions {
                latency: t.latency.clone(),
                temperature: t.temperature,
                top_p: t.top_p,
                volume: t.volume_db,
                normalize_loudness: t.normalize_loudness,
                quality_guard: t.quality_guard,
                cast: t.cast.iter().map(|c| (c.name.clone(), c.voice.clone())).collect(),
                pronunciations: t.pronunciations.iter().map(|p| (p.word.clone(), p.phonemes.clone())).collect(),
            };
            return Ok(Arc::new(fish_audio::FishTts::new(&p.base_url, &p.api_key, model, &voice, t.sample_rate, t.speed, http.clone())?.with_live(t.live).with_options(options)));
        }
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

/// The guide each model's voice gives for writing for it: `(model, guide)`, for
/// the configured model and any others its provider documents.
pub(crate) fn tts_guides(cfg: &AppConfig) -> Vec<(String, String)> {
    let mut cfg = cfg.clone();
    let Some(p) = cfg.providers.get_mut(&cfg.tts.provider) else { return Vec::new() };
    let fish = p.api() == "fish";
    if p.api_key.trim().is_empty() {
        p.api_key = "none".into(); // only the guide is wanted: nothing is called
    }
    let mut models = vec![cfg.tts.model.clone()];
    if fish {
        models.extend(fish_audio::MODELS.iter().filter(|m| **m != "s1" && **m != cfg.tts.model).map(|m| m.to_string()));
    }
    let Ok(http) = Http::untraced() else { return Vec::new() };
    models.into_iter().filter_map(|m| Some((m.clone(), build_tts(&http, &cfg, &cfg.tts.provider, &m, "").ok()?.guide().trim().to_string()))).collect()
}

/// System 1: one backend serving as both turn judge and answer check.
pub(crate) fn build_judge(http: &Http, cfg: &AppConfig) -> anyhow::Result<(Arc<dyn TurnJudge>, Arc<dyn AnswerCheck>)> {
    let j = &cfg.judge;
    let p = cfg.provider(&j.provider)?;
    let c = JudgeConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: j.model.clone(), fillers: j.fillers.clone(), nudges: j.nudges.clone(), repairs: j.repairs.clone(), prompts: j.prompts.clone(), extra: p.extra.clone() };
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
    use vesper::traits::{tools_guide, ChatPrompt, Resume, ToolSpec};
    use vesper_link::config::{AgentPeer, AgentsConfig};

    #[test]
    fn the_agents_vesper_may_ask_are_tools_too() {
        let tools = vec![
            ToolSpec { name: "weather".into(), description: "The weather".into(), url: "https://example.com/w".into(), ..Default::default() },
            ToolSpec { enabled: false, name: "off".into(), description: "Not offered".into(), url: "https://example.com/o".into(), ..Default::default() },
        ];
        let peers = vec![
            AgentPeer { enabled: true, name: "travel".into(), url: "https://travel.example/a2a".into(), bearer_token: "T".into(), description: " Books flights and hotels. ".into() },
            AgentPeer { enabled: true, name: "quiet".into(), url: "https://quiet.example/a2a".into(), ..Default::default() },
            AgentPeer { enabled: false, name: "away".into(), url: "https://away.example/a2a".into(), ..Default::default() },
        ];
        let cfg = vesper_link::AppConfig { tools, agents: AgentsConfig { peers, ..Default::default() }, ..Default::default() };
        let tools = super::all_tools(&cfg);
        assert_eq!(tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["weather", "ask_travel", "ask_quiet"], "enabled ones only, tools first");
        assert_eq!(tools[0], cfg.tools[0], "a tool goes as it is");
        let travel = &tools[1];
        assert_eq!((travel.kind.as_str(), travel.method.as_str(), travel.url.as_str(), travel.bearer_token.as_str()), ("a2a", "POST", "https://travel.example/a2a", "T"));
        assert!(travel.is_agent() && travel.enabled);
        assert_eq!(travel.description, "Books flights and hotels.");
        assert!(tools[2].description.contains("quiet"), "a default that names the agent: {}", tools[2].description);
        let parameters: serde_json::Value = serde_json::from_str(&travel.parameters).unwrap();
        assert_eq!(parameters["required"], serde_json::json!(["question"]));
        assert_eq!(parameters["properties"]["question"]["type"], "string");
        for t in &tools {
            t.check().unwrap();
        }
        let guide = tools_guide(&tools);
        assert!(guide.contains("- weather: The weather") && guide.contains("- ask_travel: Books flights and hotels.") && !guide.contains("away"), "{guide}");
    }

    /// The live LLM (config.toml) calls a real tool and answers from it.
    /// `cargo test -p vesperd -- --ignored the_live_llm_calls_a_tool --nocapture`
    #[tokio::test]
    #[ignore]
    async fn the_live_llm_calls_a_tool() {
        use futures::StreamExt;
        let mut cfg = vesper_link::AppConfig::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.toml"))).unwrap();
        cfg.tools = vec![vesper::traits::ToolSpec {
            name: "pune_weather".into(),
            description: "The current temperature in Pune in Celsius. Always call it when asked about the weather in Pune.".into(),
            url: "https://api.open-meteo.com/v1/forecast?latitude=18.52&longitude=73.86&current=temperature_2m".into(),
            method: "GET".into(),
            ..Default::default()
        }];
        let llm = super::build_llm(&vesper_http::Http::untraced().unwrap(), &cfg, &cfg.llm.provider, &cfg.llm.model).unwrap();
        let prompt = ChatPrompt { system: "Answer in one short sentence.".into(), messages: vec![vesper::traits::ChatMessage::user("What's the temperature in Pune right now?")] };
        let tokens: Vec<_> = llm.generate(&prompt).await.unwrap().map(|t| t.unwrap()).collect().await;
        let said = tokens.concat();
        println!("said: {said}");
        assert!(said.chars().any(|c| c.is_ascii_digit()), "it answers with the number: {said}");
    }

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
