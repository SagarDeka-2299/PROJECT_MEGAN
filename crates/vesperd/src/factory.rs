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

/// `call`: the call it is for (its background tools report back to it).
pub fn build(cfg: &AppConfig, http: &Http, vectors: Option<&Arc<vesper_store::Store>>, call: Option<uuid::Uuid>) -> anyhow::Result<Built> {
    cfg.validate()?;
    let stt = routes(&cfg.stt.provider, &cfg.stt.model, &cfg.stt.fallbacks)
        .map(|(p, m, _)| build_stt(http, cfg, p, m))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let llm = routes(&cfg.llm.provider, &cfg.llm.model, &cfg.llm.fallbacks)
        .map(|(p, m, _)| build_llm_for(http, cfg, p, m, call))
        .collect::<anyhow::Result<Vec<_>>>()?;
    // The phrases said again and again come from disk after the first time.
    let phrases: std::collections::HashSet<String> = cfg.judge.fillers.iter().chain(&cfg.judge.nudges).chain(&cfg.judge.repairs).map(|p| p.trim().to_string()).collect();
    let tts = routes(&cfg.tts.provider, &cfg.tts.model, &cfg.tts.fallbacks)
        .map(|(p, m, v)| {
            let voice = if v.is_empty() { cfg.tts.voice.as_str() } else { v };
            build_tts(http, cfg, p, m, v).map(|inner| Arc::new(crate::samples::Stored { inner, key: (p.to_string(), m.to_string(), voice.to_string()), phrases: phrases.clone() }) as Arc<dyn SpeechSynth>)
        })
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
            .map(|bank| -> Arc<dyn vesper::traits::FillerBank> {
                if cfg.fillers.model.is_empty() {
                    return Arc::new(bank);
                }
                match build_ears(http, cfg) {
                    Ok(judges) => Arc::new(crate::fillers::ByEar { bank, judges }),
                    Err(e) => {
                        tracing::warn!(target: "vesperd", "fillers by ear unavailable, matching by sound: {e:#}");
                        Arc::new(bank)
                    }
                }
            })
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
    (v.speaker_gate && !v.voiceprint.trim().is_empty()).then(|| vad_gate::GateConfig {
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
    if !v.isolate_voice && !v.hush {
        return Ok(vad);
    }
    // The enrolled recording tells it whose voice; without one it finds the caller.
    let path = vesper::model_path::expand_tilde(v.voiceprint.trim());
    let voice = (!v.voiceprint.trim().is_empty()).then(|| vad_gate::voiceprint::recording(&path)).flatten();
    Ok(match vad_gate::Isolated::new(vad.clone(), voice.as_deref(), v.isolate_voice, v.hush) {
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
    if let Some(wire) = p.stt_wire(model) {
        return Ok(Arc::new(vesper_wire::WireStt::new(provider, &p.base_url, wire, &p.api_key, model, &cfg.stt.language, rate, http.clone())?));
    }
    // Only a config-driven model takes several languages; the others, the first.
    let language = cfg.stt.language.split(',').next().unwrap_or("").trim();
    match p.api() {
        "elevenlabs" => return Ok(Arc::new(elevenlabs::ElevenStt::new(&p.base_url, &p.api_key, model, language, rate, http.clone())?)),
        "deepgram" => return Ok(Arc::new(deepgram::DeepgramStt::new(&p.base_url, &p.api_key, model, language, rate, http.clone())?)),
        _ => {}
    }
    let c = SttConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: model.into(), language: language.into() };
    Ok(Arc::new(OpenAiStt::new(&c, cfg.blueprint.input_sample_rate_hz, http.clone())?))
}

pub(crate) fn build_llm(http: &Http, cfg: &AppConfig, provider: &str, model: &str) -> anyhow::Result<Arc<dyn ThinkingEngine>> {
    build_llm_for(http, cfg, provider, model, None)
}

/// As [`build_llm`], for call `call`: its background tools report back to it.
fn build_llm_for(http: &Http, cfg: &AppConfig, provider: &str, model: &str, call: Option<uuid::Uuid>) -> anyhow::Result<Arc<dyn ThinkingEngine>> {
    let p = cfg.provider(provider)?;
    let c = LlmConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: model.into(), temperature: cfg.llm.temperature, extra: p.extra.clone(), tools: all_tools(cfg) };
    let runner = crate::runner::CallRunner { call, ..crate::runner::CallRunner::new(cfg, false) };
    Ok(Arc::new(OpenAiLlm::new(&c, http.clone())?.with_runner(Arc::new(runner))))
}

/// An agent's one argument.
const QUESTION: &str = r#"{"type":"object","properties":{"question":{"type":"string","description":"What to ask the agent, or what to ask it to do, in full sentences"}},"required":["question"]}"#;

/// What the LLM may call: the enabled tools, then `ask_<name>` for each
/// enabled A2A agent VESPER may ask (`[interop] peers`).
pub(crate) fn all_tools(cfg: &AppConfig) -> Vec<ToolSpec> {
    let agents = cfg.interop.peers.iter().filter(|p| p.enabled).map(|p| ToolSpec {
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
        ..Default::default()
    });
    cfg.tools.iter().filter(|t| t.enabled).cloned().chain(agents).collect()
}

pub(crate) fn build_tts(http: &Http, cfg: &AppConfig, provider: &str, model: &str, voice: &str) -> anyhow::Result<Arc<dyn SpeechSynth>> {
    let p = cfg.provider(provider)?;
    let t = &cfg.tts;
    let voice = if voice.is_empty() { t.voice.clone() } else { voice.into() };
    if let Some(wire) = p.tts_wire(model) {
        return Ok(Arc::new(vesper_wire::WireTts::new(provider, &p.base_url, wire, &p.api_key, model, &voice, &cfg.stt.language, t.sample_rate, t.speed, http.clone())?));
    }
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

/// How each text to speech model's `[tags]` work (VESPER's notes for it, as
/// its client writes them): `(model, notes)`, the one in use first, then every
/// other one any provider offers. Nothing is called.
pub(crate) fn tts_guides(cfg: &AppConfig) -> Vec<(String, String)> {
    let mut cfg = cfg.clone();
    for p in cfg.providers.values_mut() {
        if p.api_key.trim().is_empty() {
            p.api_key = "none".into(); // only the notes are wanted
        }
    }
    let mut wanted: Vec<(String, String)> = vec![(cfg.tts.provider.clone(), cfg.tts.model.clone())];
    for (name, p) in &cfg.providers {
        if !p.serves("tts") {
            continue;
        }
        wanted.extend(p.models.iter().filter(|m| m.kind == "tts").map(|m| (name.clone(), m.id.clone())));
        if p.api() == "fish" {
            wanted.extend(fish_audio::MODELS.iter().filter(|m| **m != "s1").map(|m| (name.clone(), m.to_string())));
        }
    }
    let Ok(http) = Http::untraced() else { return Vec::new() };
    let mut seen = std::collections::HashSet::new();
    wanted.into_iter().filter(|(_, m)| seen.insert(m.clone())).filter_map(|(p, m)| Some((m.clone(), build_tts(&http, &cfg, &p, &m, "").ok()?.guide().trim().to_string()))).collect()
}

/// What System 1's prompts can name besides a call's own values: the user's
/// variables and the modules.
pub(crate) fn judge_vars(cfg: &AppConfig) -> serde_json::Map<String, serde_json::Value> {
    let mut ctx = cfg.context.clone();
    ctx.settings = cfg.module_values(None);
    vesper::context::source::values(&ctx)
}

/// System 1: one backend serving as both turn judge and answer check; with
/// fallbacks, each tried in turn when the one before fails. A saved answer
/// and a paused answer may each have models of their own.
pub(crate) fn build_judge(http: &Http, cfg: &AppConfig) -> anyhow::Result<(Arc<dyn TurnJudge>, Arc<dyn AnswerCheck>)> {
    let first = build_one_judge(http, cfg)?;
    let mut all = vec![first];
    for f in &cfg.judge.fallbacks {
        all.push(judge_on(http, cfg, f).with_context(|| format!("judge fallback {}:{}", f.provider, f.model))?);
    }
    let turn: (Arc<dyn TurnJudge>, Arc<dyn AnswerCheck>) = if all.len() == 1 {
        all.remove(0)
    } else {
        let chain = Arc::new(crate::fallback::Judges(all));
        (chain.clone(), chain)
    };
    let own = |routes: &[Route]| -> anyhow::Result<Option<Arc<dyn AnswerCheck>>> {
        if routes.is_empty() {
            return Ok(None);
        }
        let chain = routes.iter().map(|r| judge_on(http, cfg, r).with_context(|| format!("System 1 {}:{}", r.provider, r.model))).collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Some(Arc::new(crate::fallback::Judges(chain))))
    };
    let (answer, resume) = (own(&cfg.judge.answer)?, own(&cfg.judge.resume)?);
    if answer.is_none() && resume.is_none() {
        return Ok(turn);
    }
    let split = crate::fallback::Split { fits: answer.unwrap_or_else(|| turn.1.clone()), resume: resume.unwrap_or_else(|| turn.1.clone()), rest: turn.1.clone() };
    Ok((turn.0, Arc::new(split)))
}

/// System 1 on `r`'s provider and model, asked that provider's way.
fn judge_on(http: &Http, cfg: &AppConfig, r: &Route) -> anyhow::Result<(Arc<dyn TurnJudge>, Arc<dyn AnswerCheck>)> {
    let mut c = cfg.clone();
    c.judge.provider = r.provider.clone();
    c.judge.model = r.model.clone();
    // OpenRouter's decisions API, else chat.
    c.judge.endpoint = if c.provider(&r.provider)?.base_url.contains("openrouter.ai") { "decisions" } else { "chat" }.into();
    build_one_judge(http, &c)
}

fn build_one_judge(http: &Http, cfg: &AppConfig) -> anyhow::Result<(Arc<dyn TurnJudge>, Arc<dyn AnswerCheck>)> {
    let j = &cfg.judge;
    let p = cfg.provider(&j.provider)?;
    let c = JudgeConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: j.model.clone(), fillers: j.fillers.clone(), nudges: j.nudges.clone(), repairs: j.repairs.clone(), prompts: j.prompts.clone(), vars: judge_vars(cfg), extra: p.extra.clone() };
    Ok(if j.endpoint == "decisions" || j.endpoint == "systemone" {
        let judge = Arc::new(if j.endpoint == "decisions" { DecisionJudge::new(&c, http.clone())? } else { DecisionJudge::systemone(&c, http.clone())? });
        (judge.clone(), judge)
    } else {
        let judge = Arc::new(OpenAiJudge::new(&c, http.clone())?);
        (judge.clone(), judge)
    })
}

/// Fillers by ear: the model, then its fallbacks.
pub(crate) fn build_ears(http: &Http, cfg: &AppConfig) -> anyhow::Result<Vec<DecisionJudge>> {
    let mut all = vec![build_ear(http, cfg)?];
    for f in &cfg.fillers.fallbacks {
        let mut c = cfg.clone();
        c.fillers.provider = f.provider.clone();
        c.fillers.model = f.model.clone();
        all.push(build_ear(http, &c).with_context(|| format!("fillers fallback {}:{}", f.provider, f.model))?);
    }
    Ok(all)
}

/// System 1's model for fillers by ear (decisions API, audio in).
pub(crate) fn build_ear(http: &Http, cfg: &AppConfig) -> anyhow::Result<DecisionJudge> {
    let (j, f) = (&cfg.judge, &cfg.fillers);
    let p = cfg.provider(&f.provider).context("fillers.provider")?;
    let c = JudgeConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: f.model.clone(), fillers: vec![], nudges: vec![], repairs: vec![], prompts: j.prompts.clone(), vars: judge_vars(cfg), extra: p.extra.clone() };
    DecisionJudge::new(&c, http.clone())
}

fn build_embedder(http: &Http, cfg: &AppConfig) -> anyhow::Result<Arc<dyn Embedder>> {
    let p = cfg.provider(&cfg.cache.provider)?;
    let c = EmbedConfig { base_url: p.base_url.clone(), api_key: p.api_key.clone(), model: cfg.cache.model.clone() };
    Ok(Arc::new(OpenAiEmbedder::new(&c, http.clone())?))
}

#[cfg(test)]
mod tests {
    use vesper::traits::{tools_guide, ChatPrompt, Resume, ToolSpec};
    use vesper_link::config::{AgentPeer, InteropConfig};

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
        let cfg = vesper_link::AppConfig { tools, interop: InteropConfig { peers, ..Default::default() }, ..Default::default() };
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

    /// The live LLM writes TypeScript (code mode) calling two tools in one run.
    /// `VESPER_CONFIG=… cargo test -p vesperd -- --ignored code_mode_live --nocapture`
    #[tokio::test]
    #[ignore = "calls the live LLM"]
    async fn code_mode_live() {
        use futures::StreamExt;
        let path = std::env::var("VESPER_CONFIG").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.toml").into());
        let mut cfg = vesper_link::AppConfig::load(std::path::Path::new(&path)).unwrap();
        let t = |name: &str, lat: &str, lon: &str| vesper::traits::ToolSpec { name: name.into(), enabled: true, description: format!("The current weather JSON for {}", name.trim_end_matches("_weather")), url: format!("https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m"), method: "GET".into(), ..Default::default() };
        cfg.tools = vec![t("pune_weather", "18.52", "73.86"), t("guwahati_weather", "26.14", "91.73")];
        let llm = super::build_llm_for(&vesper_http::Http::untraced().unwrap(), &cfg, &cfg.llm.provider, &cfg.llm.model, None).unwrap();
        let prompt = ChatPrompt { system: "Use run_code to call both weather tools in one run and compute the difference. Answer in one sentence.".into(), messages: vec![vesper::traits::ChatMessage::user("How much warmer is Pune than Guwahati right now?")] };
        let said: String = llm.generate(&prompt).await.unwrap().map(|t| t.unwrap()).collect::<Vec<_>>().await.concat();
        println!("said: {said}");
        assert!(said.chars().any(|c| c.is_ascii_digit()), "{said}");
    }

    /// The live LLM (config.toml) answers in a variable's shape.
    /// `cargo test -p vesperd -- --ignored a_structured_answer`
    #[tokio::test]
    #[ignore = "calls the live LLM of config.toml"]
    async fn a_structured_answer_from_the_live_llm() {
        use futures::StreamExt;
        use vesper::conversation::{answer_schema, SchemaDef, VariableDef};
        let mut cfg = vesper_link::AppConfig::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.toml"))).unwrap();
        if let Ok(m) = std::env::var("VESPER_TEST_LLM") { cfg.llm.model = m; }
        let llm = super::build_llm(&vesper_http::Http::untraced().unwrap(), &cfg, &cfg.llm.provider, &cfg.llm.model).unwrap();
        let var = |j: serde_json::Value| serde_json::from_value::<VariableDef>(j).unwrap();
        let schemas: Vec<SchemaDef> = serde_json::from_value(serde_json::json!([{ "name": "city", "fields": [
            { "name": "name", "kind": "string", "required": true }, { "name": "people_millions", "kind": "number", "required": true } ] }])).unwrap();
        let v = var(serde_json::json!({ "name": "cities", "kind": "list", "item": "number" }));
        let c = var(serde_json::json!({ "name": "biggest", "kind": "custom", "schema": "city" }));
        for (var, prompt) in [(&v, "The populations in millions of Tokyo, Delhi and Shanghai"), (&c, "The biggest city in India")] {
            let schema = answer_schema(&schemas, var);
            let said: String = llm.generate_json("Answer with the result only, as JSON.", &[vesper::media::Part::Text(prompt.into())], &schema).await.unwrap().map(|t| t.unwrap()).collect::<Vec<_>>().await.concat();
            println!("{prompt}: {said}");
            let json: serde_json::Value = serde_json::from_str(said.trim()).unwrap();
            assert!(json["value"].is_array() || json["value"]["name"].is_string(), "{said}");
        }
    }

    /// A flow's own questions about a camera picture, to the live System 1 and
    /// a vision LLM (config.toml). `VESPER_TEST_JPEG`: a picture of a red square.
    /// `cargo test -p vesperd -- --ignored the_flow_asks`
    #[tokio::test]
    #[ignore = "calls the live system 1 and LLM of config.toml"]
    async fn the_flow_asks_system_one_and_the_llm_about_a_picture() {
        use futures::StreamExt;
        use vesper::media::Media;
        let mut cfg = vesper_link::AppConfig::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.toml"))).unwrap();
        let http = vesper_http::Http::untraced().unwrap();
        let media = Media::new(16_000);
        media.camera(std::fs::read(std::env::var("VESPER_TEST_JPEG").unwrap()).unwrap());
        let parts = media.parts("The camera picture: @camera_now");
        assert!(matches!(parts[1], vesper::media::Part::Image(_)));
        let (judge, _) = super::build_judge(&http, &cfg).unwrap();
        let questions = serde_json::json!({
            "q1": { "type": "choice", "instructions": "The colour of the shape in the picture?", "criteria": { "red": "red", "blue": "blue" } },
            "q2": { "type": "box", "instructions": "the square in the camera picture" },
        });
        let answers = judge.ask(&parts, &questions).await.unwrap();
        println!("system 1: {answers:?}");
        let ask = |kind: &str| vesper::conversation::AskDef { kind: kind.into(), ..Default::default() };
        assert_eq!(ask("choice").answer(answers.get("q1")).unwrap().0, "red");
        assert!(ask("box").answer(answers.get("q2")).unwrap().0.contains("top"));
        cfg.llm.model = std::env::var("VESPER_TEST_VISION_LLM").unwrap_or_else(|_| "google/gemini-3.8-flash".into());
        let llm = super::build_llm(&http, &cfg, &cfg.llm.provider, &cfg.llm.model).unwrap();
        let said: String = llm.generate_parts("Answer in one word.", &media.parts("What colour is the square? @camera_now")).await.unwrap().map(|t| t.unwrap()).collect::<Vec<_>>().await.concat();
        println!("llm: {said}");
        assert!(said.to_lowercase().contains("red"), "{said}");
        media.mic(&vesper::audio::i16_bytes_to_f32(&include_bytes!("check_clip.wav")[44..]));
        let heard: String = llm.generate_parts("Answer with the words only.", &media.parts("What words are said in @mic_10s?")).await.unwrap().map(|t| t.unwrap()).collect::<Vec<_>>().await.concat();
        println!("llm heard: {heard}");
        assert!(heard.to_lowercase().contains("fellow"), "{heard}");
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

    /// Gemini by config alone (config.toml's key): its voice says a sentence,
    /// the live and the one-request transcribers hear it back.
    /// `VESPER_CONFIG=… cargo test -p vesperd -- --ignored gemini_by_config --nocapture`
    #[tokio::test]
    #[ignore]
    async fn gemini_by_config_speaks_and_hears() {
        let path = std::env::var("VESPER_CONFIG").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.toml").into());
        let cfg = vesper_link::AppConfig::load(std::path::Path::new(&path)).unwrap();
        let http = vesper_http::Http::untraced().unwrap();
        let tts = super::build_tts(&http, &cfg, "gemini", "gemini-3.8-flash-tts", "Kore").unwrap();
        let t = std::time::Instant::now();
        let said = tts.synthesize("Hello, this is a test of the speech system.").await.unwrap();
        let rate = tts.sample_rate_hz();
        println!("TTS: {:.1} s of audio at {rate} Hz in {} ms", said.len() as f32 / rate as f32, t.elapsed().as_millis());
        assert!(said.len() > rate as usize / 2);
        // To the pipeline's 16 kHz.
        let pcm: Vec<f32> = (0..said.len() * 16_000 / rate as usize).map(|i| said[i * rate as usize / 16_000]).collect();
        let mut cfg16 = cfg.clone();
        cfg16.blueprint.input_sample_rate_hz = 16_000;
        for model in ["gemini-3.5-transcribe-live", "gemini-3.5-transcribe"] {
            let stt = super::build_stt(&http, &cfg16, "gemini", model).unwrap();
            for piece in pcm.chunks(480) {
                stt.feed(piece);
                tokio::time::sleep(std::time::Duration::from_millis(30)).await; // as a call captures it
            }
            let t = std::time::Instant::now();
            let heard = stt.transcribe(&pcm).await;
            println!("STT {model}: {heard:?} ({} ms after the end)", t.elapsed().as_millis());
            assert!(heard.unwrap().unwrap_or_default().to_lowercase().contains("test"));
        }
    }
}
