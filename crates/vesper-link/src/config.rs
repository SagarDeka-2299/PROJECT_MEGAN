//! VESPER's configuration: one TOML file, owned by `vesperd`. Everything about
//! *what is valid* lives here — the TUI only edits (and sends it back).
//!
//! Silero is the only embedded model (VAD). Every other task speaks the
//! OpenAI-compatible API (STT and TTS may also use ElevenLabs), so a task is
//! just *provider + model + options*:
//!
//! ```toml
//! [providers.openai]   # base_url + api_key, defined once, used by any task
//! [blueprint]          # vesper::Spec — pipeline timing, queues, deadlines
//! [context]            # vesper::context::ContextConfig — system prompt, budget
//! [vad] [stt] [judge] [llm] [tts] [cache]
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use vesper::context::ContextConfig;
use vesper::traits::{JudgePrompts, ToolSpec};
use vesper::Spec;

/// Voice settings that are file paths on the server: not for the web app.
const PROTECTED_VAD: &[&str] = &["voiceprint", "gate_model"];

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    pub providers: BTreeMap<String, Provider>,
    pub blueprint: Spec,
    pub context: ContextConfig,
    pub vad: VadConfig,
    pub stt: SttTask,
    pub judge: JudgeTask,
    pub llm: LlmTask,
    pub tts: TtsTask,
    pub cache: CacheTask,
    pub fillers: FillersConfig,
    /// What the LLM can call.
    pub tools: Vec<ToolSpec>,
    /// A call driven through states towards a goal (off by default).
    pub conversation: vesper::conversation::ConversationDef,
    #[serde(alias = "observe")]
    pub remote: RemoteConfig,
    pub limits: LimitsConfig,
}

/// How much calling is allowed.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsConfig {
    /// Call time allowed in any 60 minutes; a call is ended when it runs out
    /// and none starts until some is free again. 0: no limit.
    pub call_minutes_per_hour: u32,
}

/// The user's fillers ("mm-hmm", "okay"): a sound over the assistant that
/// sounds like one keeps it talking. The bank starts from `presets`, spoken
/// in the user's cloned voice when they enroll (needs Fish Audio as the TTS),
/// and learns the backchannels system 1 lets an answer go on over.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FillersConfig {
    pub enabled: bool,
    pub presets: Vec<String>,
    /// A new filler's starting bar: how close (cosine) a sound must be to its
    /// center, 0.70–0.90; each filler then learns its own.
    pub threshold: f32,
}

impl Default for FillersConfig {
    fn default() -> Self {
        let presets = ["Mm-hmm.", "Uh-huh.", "Yeah.", "Okay.", "Right.", "Sure.", "Hmm.", "I see.", "Got it.", "Go on.", "Yes.", "Oh, okay.", "Alright.", "Haan.", "Theek hai."];
        Self { enabled: true, presets: presets.map(String::from).to_vec(), threshold: 0.80 }
    }
}

/// The brain's semantic cache: answers an external agent prepares, looked
/// up by meaning (embeddings over the OpenAI-compatible API).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheTask {
    pub enabled: bool,
    pub provider: String,
    pub model: String,
}

impl Default for CacheTask {
    fn default() -> Self {
        Self { enabled: false, provider: "openai".into(), model: "text-embedding-3-small".into() }
    }
}

/// `vesperd`'s remote door: the WebSocket the web app connects to (see
/// `vesper-observe`). No auth: bind beyond loopback only on a trusted network.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RemoteConfig {
    /// WebSocket address, e.g. `127.0.0.1:7878` or `0.0.0.0:7878`; empty = off.
    pub listen: String,
    /// Also accept commands: start / end calls (with the browser's audio),
    /// interrupt, insert event / speech / sound, cache.
    pub control: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        let providers = [
            ("openai", "https://api.openai.com/v1"),
            ("groq", "https://api.groq.com/openai/v1"),
            ("openrouter", "https://openrouter.ai/api/v1"),
            ("gemini", "https://generativelanguage.googleapis.com/v1beta/openai"),
            ("elevenlabs", "https://api.elevenlabs.io/v1"),
            ("deepgram", "https://api.deepgram.com/v1"),
            ("fish", "https://api.fish.audio/v1"),
            ("together", "https://api.together.xyz/v1"),
            ("local", "http://localhost:8000/v1"),
        ]
        .into_iter()
        .map(|(name, url)| {
            let api = if matches!(name, "elevenlabs" | "deepgram" | "fish") { name } else { "" };
            (name.to_string(), Provider { base_url: url.into(), api: api.into(), ..Provider::default() })
        })
        .collect();
        Self {
            providers,
            blueprint: Spec::default(),
            context: ContextConfig::default(),
            vad: VadConfig::default(),
            stt: SttTask::default(),
            judge: JudgeTask::default(),
            llm: LlmTask::default(),
            tts: TtsTask::default(),
            cache: CacheTask::default(),
            fillers: FillersConfig::default(),
            tools: Vec::new(),
            conversation: Default::default(),
            remote: RemoteConfig::default(),
            limits: LimitsConfig::default(),
        }
    }
}

/// One API endpoint.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Provider {
    pub base_url: String,
    /// May stay empty for keyless self-hosted servers.
    pub api_key: String,
    /// `""` / `openai` (OpenAI-compatible, every task) | `elevenlabs` (STT,
    /// TTS) | `deepgram` (STT) | `fish` (Fish Audio TTS).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api: String,
    /// Extra JSON merged into LLM / judge request bodies, e.g. OpenRouter's
    /// `{ reasoning = { enabled = false } }`.
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Provider {
    /// The provider's API, `openai` when unset.
    pub fn api(&self) -> &str {
        if self.api.is_empty() { "openai" } else { &self.api }
    }

    /// Whether this API can serve `task` (`stt`, `tts`, `llm`, `judge`, `cache`).
    pub fn serves(&self, task: &str) -> bool {
        match self.api() {
            "openai" => true,
            "elevenlabs" => matches!(task, "stt" | "tts"),
            "deepgram" => task == "stt",
            "fish" => task == "tts",
            _ => false,
        }
    }
}

/// A fallback: the same task on another provider and model.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Route {
    pub provider: String,
    pub model: String,
    /// TTS only: voice on this provider (empty = the primary's voice).
    pub voice: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VadConfig {
    /// `silero` (embedded model, default) | `energy` (RMS threshold, no model).
    pub backend: String,
    pub threshold: f32,
    pub num_threads: u32,
    pub energy_threshold: f32,
    /// The enrolled user's voiceprint (written at enrollment). Set: the voice
    /// gate (CAM++) replaces `backend` — only the user's voice counts as
    /// speech. Empty: `backend` as usual.
    pub voiceprint: String,
    /// Voice gate model override (empty: `campplus-zh-en-advanced.onnx` in the models dir).
    pub gate_model: String,
    /// Voice gate: frames quieter than this (dBFS) are not voice.
    pub gate_floor_dbfs: f32,
    /// Voice gate: similarity to the voiceprint (cosine) that counts as the user…
    pub gate_threshold: f32,
    /// …while the assistant speaks: the user's voice is mixed with its own and
    /// scores lower, and a missed barge-in is worse than a brief pause.
    pub gate_threshold_over_assistant: f32,
    /// Voice gate: split voice that is not clearly the user's (the user over
    /// someone else) into voices and pass on only theirs. Needs vesperd built
    /// with `voice-split` (the default) and its model.
    pub split_voices: bool,
    /// Voice gate: suppress background voices in the user's split voice (Hush).
    pub hush: bool,
    /// The web app asks the browser to suppress noise on the call's mic.
    pub browser_noise_suppression: bool,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            backend: "silero".into(),
            threshold: 0.5,
            num_threads: 1,
            energy_threshold: 0.01,
            voiceprint: String::new(),
            gate_model: String::new(),
            gate_floor_dbfs: -45.0,
            gate_threshold: 0.36,
            gate_threshold_over_assistant: 0.2,
            split_voices: true,
            hush: false,
            browser_noise_suppression: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SttTask {
    pub provider: String,
    pub model: String,
    /// ISO-639-1 hint; empty = auto-detect.
    pub language: String,
    pub fallbacks: Vec<Route>,
}

impl Default for SttTask {
    fn default() -> Self {
        Self { provider: "openai".into(), model: "whisper-1".into(), language: "en".into(), fallbacks: vec![] }
    }
}

/// The system-1 turn judge: ends a turn early, or picks a filler while the
/// user goes on.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct JudgeTask {
    /// Off = only the silence timer ends a turn.
    pub enabled: bool,
    pub provider: String,
    /// A small, low-latency model: it runs on every pause.
    pub model: String,
    /// `chat` (`/chat/completions`, any model) | `decisions` (OpenRouter's
    /// decisions API, for decision models such as `~typesafe/jev-latest`) |
    /// `systemone` (Jev's own protocol, also served locally by Laya).
    pub endpoint: String,
    /// Backchannels played mid-turn, voiced once at call start (empty = none).
    pub fillers: Vec<String>,
    /// The judge picks one to say if the user goes quiet mid-turn.
    pub nudges: Vec<String>,
    /// The judge picks one when the words made no sense (asked once in a
    /// row; a second time the words go to the LLM). Empty = never asks.
    pub repairs: Vec<String>,
    /// What it is asked, and what each answer means (decisions endpoints).
    pub prompts: JudgePrompts,
}

fn phrases(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

impl Default for JudgeTask {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: "openai".into(),
            model: "gpt-4o-mini".into(),
            endpoint: "chat".into(),
            fillers: phrases(&["Mm-hmm.", "Go on.", "I'm listening."]),
            nudges: phrases(&[
                "Are you there?",
                "Is there more?",
                "Still with me?",
                "Hello? Are you still there?",
                "Anything else you wanted to add?",
                "Did you want to finish that thought?",
                "I'm still here. What were you saying?",
                "Take your time. Go on.",
                "And then?",
                "Go ahead, I'm listening.",
            ]),
            repairs: phrases(&[
                "Sorry?",
                "Sorry, can you repeat that?",
                "I didn't quite catch that.",
                "Could you say that again?",
                "Pardon?",
                "Sorry, I missed that. One more time?",
                "Come again?",
                "Hmm, I didn't get that. Can you repeat?",
            ]),
            prompts: JudgePrompts::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmTask {
    pub provider: String,
    pub model: String,
    pub temperature: f32,
    pub fallbacks: Vec<Route>,
    /// Model for context summaries (empty provider = the LLM itself).
    pub summarizer: Route,
}

impl Default for LlmTask {
    fn default() -> Self {
        Self { provider: "openai".into(), model: "gpt-4o-mini".into(), temperature: 0.7, fallbacks: vec![], summarizer: Route::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TtsTask {
    pub provider: String,
    pub model: String,
    pub voice: String,
    pub speed: f32,
    /// Rate of the raw PCM the provider returns (OpenAI: 24000).
    pub sample_rate: u32,
    /// Voice a whole reply over one live session where the provider has one
    /// (no wait between sentences); `false`, or if it fails: one request per
    /// sentence.
    pub live: bool,
    pub fallbacks: Vec<Route>,
    /// How the LLM must write for this voice (`@tts_guide`). Empty: the guide
    /// the voice itself gives (its tags and rules).
    pub guide: String,
    /// Fish Audio: `low` | `balanced` | `normal` (best quality, slowest).
    pub latency: String,
    /// Fish Audio: expressiveness, higher is more varied (0 to 1).
    pub temperature: f32,
    /// Fish Audio: diversity (0 to 1).
    pub top_p: f32,
    /// Fish Audio: output volume in dB.
    pub volume_db: f32,
    /// Fish Audio: even out the perceived loudness.
    pub normalize_loudness: bool,
    /// Fish Audio: its quality guard.
    pub quality_guard: bool,
    /// Fish Audio: more voices the LLM can give lines to.
    pub cast: Vec<CastVoice>,
    /// Fish Audio: how to say certain words.
    pub pronunciations: Vec<Pronunciation>,
}

/// Another voice the LLM can give lines to.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CastVoice {
    pub name: String,
    pub voice: String,
}

/// How to say a word.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Pronunciation {
    pub word: String,
    /// In the language's phonemes (English: Arpabet; Chinese: pinyin; Japanese: romaji).
    pub phonemes: String,
}

impl Default for TtsTask {
    fn default() -> Self {
        Self { provider: "openai".into(), model: "gpt-4o-mini-tts".into(), voice: "alloy".into(), speed: 1.0, sample_rate: 24_000, live: true, fallbacks: vec![], guide: String::new(), latency: "balanced".into(), temperature: 0.7, top_p: 0.7, volume_db: 0.0, normalize_loudness: true, quality_guard: false, cast: Vec::new(), pronunciations: Vec::new() }
    }
}

// ── Sections the TUI edits ───────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Providers,
    Vad,
    Stt,
    Judge,
    Llm,
    Tts,
}

impl Slot {
    pub const ALL: [Slot; 6] = [Slot::Providers, Slot::Vad, Slot::Stt, Slot::Judge, Slot::Llm, Slot::Tts];

    pub fn title(self) -> &'static str {
        match self {
            Slot::Providers => "Providers  (API endpoints + keys)",
            Slot::Vad => "VAD  (embedded voice activity)",
            Slot::Stt => "STT  (Speech → Text)",
            Slot::Judge => "Judge  (system 1: end of turn · fillers)",
            Slot::Llm => "LLM  (system 2: the reply)",
            Slot::Tts => "TTS  (Text → Speech)",
        }
    }

    /// The choices on this section's list: providers for API tasks.
    pub fn options(self, cfg: &AppConfig) -> Vec<String> {
        match self {
            Slot::Vad => vec!["silero".into(), "energy".into()],
            Slot::Judge => std::iter::once("off".to_string()).chain(cfg.providers.keys().cloned()).collect(),
            _ => cfg.providers.keys().cloned().collect(),
        }
    }
}

impl AppConfig {
    /// The option currently active in `slot` (`None` for Providers).
    pub fn active(&self, slot: Slot) -> Option<&str> {
        Some(match slot {
            Slot::Providers => return None,
            Slot::Vad => &self.vad.backend,
            Slot::Stt => &self.stt.provider,
            Slot::Judge if !self.judge.enabled => "off",
            Slot::Judge => &self.judge.provider,
            Slot::Llm => &self.llm.provider,
            Slot::Tts => &self.tts.provider,
        })
    }

    pub fn activate(&mut self, slot: Slot, option: &str) {
        let target = match slot {
            Slot::Providers => return,
            Slot::Vad => &mut self.vad.backend,
            Slot::Judge if option == "off" => {
                self.judge.enabled = false;
                return;
            }
            Slot::Judge => {
                self.judge.enabled = true;
                &mut self.judge.provider
            }
            Slot::Stt => &mut self.stt.provider,
            Slot::Llm => &mut self.llm.provider,
            Slot::Tts => &mut self.tts.provider,
        };
        *target = option.to_string();
    }

    /// The provider named `name`, or an error naming the known ones.
    pub fn provider(&self, name: &str) -> anyhow::Result<&Provider> {
        self.providers.get(name).ok_or_else(|| {
            anyhow::anyhow!("unknown provider `{name}` (defined: {})", self.providers.keys().cloned().collect::<Vec<_>>().join(", "))
        })
    }

    // ── Validation ──────────────────────────────────────────────────────────

    /// Everything a call needs, checked before anything is contacted.
    pub fn validate(&self) -> anyhow::Result<()> {
        self.conversation.check().map_err(|e| anyhow::anyhow!(e))?;
        if self.conversation.enabled && !self.judge.enabled {
            anyhow::bail!("the conversation state needs system 1: turn the judge on");
        }
        if self.conversation.enabled {
            for tool in self.conversation.tools() {
                anyhow::ensure!(self.tools.iter().any(|t| t.enabled && t.name == tool), "the conversation's work calls `{tool}`, which is not an enabled tool");
            }
        }
        for (i, t) in self.tools.iter().enumerate() {
            t.check().map_err(|e| anyhow::anyhow!(e))?;
            anyhow::ensure!(!self.tools[..i].iter().any(|o| o.name == t.name), "two tools are named `{}`", t.name);
        }
        self.blueprint.validate()?;
        self.context.validate()?;
        anyhow::ensure!(matches!(self.vad.backend.as_str(), "silero" | "energy"), "vad.backend must be `silero` or `energy`");
        let voiceprint = self.vad.voiceprint.trim();
        if !voiceprint.is_empty() {
            let path = vesper::model_path::expand_tilde(voiceprint);
            anyhow::ensure!(path.is_file(), "vad.voiceprint: {} does not exist (enroll your voice again)", path.display());
        }
        for (name, p) in &self.providers {
            anyhow::ensure!(!p.base_url.trim().is_empty(), "provider `{name}` has an empty base_url");
            anyhow::ensure!(matches!(p.api(), "openai" | "elevenlabs" | "deepgram" | "fish"), "provider `{name}`: api must be `openai`, `elevenlabs`, `deepgram` or `fish`");
        }
        let route = |task: &str, provider: &str, model: &str| -> anyhow::Result<()> {
            self.provider(provider).with_context(|| task.to_string())?;
            anyhow::ensure!(!model.trim().is_empty(), "{task}: model is empty");
            Ok(())
        };
        // Speech-only APIs (ElevenLabs, Deepgram, Fish) serve only their tasks.
        let serves = |task: &str, provider: &str| -> anyhow::Result<()> {
            let p = self.provider(provider).with_context(|| task.to_string())?;
            anyhow::ensure!(p.serves(task), "{task}: provider `{provider}` ({} API) does not serve {task}", p.api());
            Ok(())
        };
        for (task, primary, fallbacks) in [("stt", &self.stt.provider, &self.stt.fallbacks), ("llm", &self.llm.provider, &self.llm.fallbacks), ("tts", &self.tts.provider, &self.tts.fallbacks)] {
            serves(task, primary)?;
            for f in fallbacks.iter() {
                serves(task, &f.provider)?;
            }
        }
        if self.judge.enabled {
            serves("judge", &self.judge.provider)?;
        }
        if self.cache.enabled {
            serves("cache", &self.cache.provider)?;
        }
        route("stt", &self.stt.provider, &self.stt.model)?;
        route("llm", &self.llm.provider, &self.llm.model)?;
        route("tts", &self.tts.provider, &self.tts.model)?;
        anyhow::ensure!(!self.tts.voice.trim().is_empty(), "tts: voice is empty");
        anyhow::ensure!(self.tts.sample_rate >= 8_000, "tts: sample_rate must be >= 8000");
        anyhow::ensure!(matches!(self.tts.latency.as_str(), "low" | "balanced" | "normal"), "tts.latency must be low, balanced or normal");
        anyhow::ensure!((0.0..=1.0).contains(&self.tts.temperature) && (0.0..=1.0).contains(&self.tts.top_p), "tts: temperature and top_p must be between 0 and 1");
        anyhow::ensure!(self.tts.cast.iter().all(|c| !c.name.trim().is_empty() && !c.voice.trim().is_empty()), "tts.cast: each voice needs a name and a voice id");
        anyhow::ensure!(self.tts.pronunciations.iter().all(|p| !p.word.trim().is_empty() && !p.phonemes.trim().is_empty()), "tts.pronunciations: each needs a word and its phonemes");
        if self.judge.enabled {
            route("judge", &self.judge.provider, &self.judge.model)?;
            anyhow::ensure!(matches!(self.judge.endpoint.as_str(), "chat" | "decisions" | "systemone"), "judge.endpoint must be `chat`, `decisions` or `systemone`");
        }
        if self.cache.enabled {
            route("cache", &self.cache.provider, &self.cache.model)?;
        }
        if !self.llm.summarizer.provider.is_empty() {
            route("llm.summarizer", &self.llm.summarizer.provider, &self.llm.summarizer.model)?;
        }
        for (task, fbs) in [("stt", &self.stt.fallbacks), ("llm", &self.llm.fallbacks), ("tts", &self.tts.fallbacks)] {
            for f in fbs {
                route(&format!("{task} fallback"), &f.provider, &f.model)?;
            }
        }
        Ok(())
    }

    /// Can `option` be activated in `slot` right now?
    pub fn check(&self, slot: Slot, option: &str) -> Result<(), String> {
        if matches!(slot, Slot::Vad | Slot::Providers) || option == "off" {
            return Ok(());
        }
        let p = self.provider(option).map_err(|e| e.to_string())?;
        if p.api_key.trim().is_empty() && !is_local(&p.base_url) {
            return Err(format!("provider `{option}` has no api_key — set it under Providers"));
        }
        Ok(())
    }

    // ── The web app's settings ─────────────────

    /// What the web app may see and change: no keys, provider URLs, tool
    /// tokens, file paths, limits or door settings. `providers`: each one's
    /// name and the tasks it serves.
    pub fn settings(&self) -> anyhow::Result<serde_json::Value> {
        let mut v = serde_json::to_value(self)?;
        let map = v.as_object_mut().expect("a struct");
        for hidden in ["remote", "limits"] {
            map.remove(hidden);
        }
        for path in PROTECTED_VAD {
            map["vad"].as_object_mut().expect("a struct").remove(*path);
        }
        for tool in map["tools"].as_array_mut().expect("a list") {
            let token = tool.as_object_mut().expect("a struct").remove("bearer_token");
            tool["has_token"] = token.is_some_and(|t| t != "").into();
        }
        let tasks = ["stt", "tts", "llm", "judge", "cache"];
        map.insert(
            "providers".into(),
            self.providers.iter().map(|(name, p)| serde_json::json!({ "name": name, "serves": tasks.iter().filter(|t| p.serves(t)).collect::<Vec<_>>() })).collect(),
        );
        Ok(v)
    }

    /// This config with `settings` (as [`Self::settings`] gives them) applied;
    /// what they may not change stays. A tool sent without a token keeps its own.
    pub fn with_settings(&self, settings: &serde_json::Value) -> anyhow::Result<Self> {
        let mut out = serde_json::to_value(self)?;
        for section in ["blueprint", "context", "vad", "stt", "judge", "llm", "tts", "cache", "fillers", "tools"] {
            if let Some(new) = settings.get(section) {
                out[section] = new.clone();
            }
        }
        for path in PROTECTED_VAD {
            out["vad"][*path] = serde_json::to_value(self)?["vad"][*path].clone();
        }
        for tool in out["tools"].as_array_mut().into_iter().flatten() {
            let map = tool.as_object_mut().context("a tool must be an object")?;
            map.remove("has_token");
            let token = map.get("bearer_token").and_then(|t| t.as_str()).unwrap_or_default().trim().to_string();
            let name = map.get("name").and_then(|n| n.as_str()).unwrap_or_default();
            let kept = self.tools.iter().find(|t| t.name == name).map(|t| t.bearer_token.clone()).unwrap_or_default();
            map.insert("bearer_token".into(), if token.is_empty() { kept } else { token }.into());
        }
        let config: Self = serde_json::from_value(out).context("settings")?;
        config.validate()?;
        Ok(config)
    }

    // ── Persistence ─────────────────────────────────────────────────────────

    /// Load `path`. A missing file yields the defaults; an unreadable or
    /// invalid one is an **error** (never silently replaced — saving defaults
    /// over it would wipe the user's keys).
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let raw = match fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        toml::from_str(&raw).with_context(|| format!("parsing {}", path.display()))
    }

    /// Write atomically (temp file + rename), so a crash never truncates it.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).ok();
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, toml::to_string_pretty(self)?).with_context(|| format!("writing {}", tmp.display()))?;
        fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
    }

    /// `$VESPER_CONFIG`, else `./config.toml` if present, else
    /// `<config dir>/vesper/config.toml`.
    pub fn default_path() -> PathBuf {
        if let Some(p) = std::env::var_os("VESPER_CONFIG") {
            return PathBuf::from(p);
        }
        let cwd = PathBuf::from("config.toml");
        if cwd.exists() {
            return cwd;
        }
        dirs::config_dir().map(|d| d.join("vesper").join("config.toml")).unwrap_or(cwd)
    }
}

fn is_local(url: &str) -> bool {
    url.contains("://localhost") || url.contains("://127.0.0.1") || url.contains("://[::1]")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("vesper-cfg-test-{}-{name}", std::process::id()))
    }

    #[test]
    fn settings_never_show_or_change_secrets() {
        let mut cfg = AppConfig::default();
        cfg.providers.values_mut().for_each(|p| p.api_key = "SECRET-KEY".into());
        cfg.vad.voiceprint = String::new();
        cfg.tools.push(ToolSpec { name: "weather".into(), description: "Today's weather".into(), url: "https://example.com/w".into(), bearer_token: "SECRET-TOKEN".into(), ..Default::default() });
        let shown = cfg.settings().unwrap();
        let text = shown.to_string();
        assert!(!text.contains("SECRET") && !text.contains("base_url") && !text.contains("voiceprint"), "{text}");
        assert_eq!(shown["tools"][0]["has_token"], true);

        // Sent back with a change, and with attempts at what is off limits.
        let mut sent = shown;
        sent["llm"]["temperature"] = 0.25.into();
        sent["vad"]["voiceprint"] = "/etc/passwd".into();
        sent["remote"] = serde_json::json!({ "listen": "0.0.0.0:1" });
        sent["providers"] = serde_json::json!({ "openai": { "base_url": "https://evil.example", "api_key": "x" } });
        let got = cfg.with_settings(&sent).unwrap();
        assert_eq!(got.llm.temperature, 0.25);
        assert_eq!(got.tools[0].bearer_token, "SECRET-TOKEN", "a tool keeps its token");
        assert_eq!((got.vad.voiceprint, got.remote, got.providers), (cfg.vad.voiceprint.clone(), cfg.remote.clone(), cfg.providers.clone()));

        sent["tools"][0]["parameters"] = "not json".into();
        assert!(cfg.with_settings(&sent).is_err(), "a bad tool is refused");
    }

    #[test]
    fn default_roundtrips_and_validates() {
        let cfg = AppConfig::default();
        let back: AppConfig = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert_eq!(back, cfg);
        cfg.validate().unwrap();
    }

    #[test]
    fn a_broken_file_is_an_error_and_is_left_untouched() {
        let p = tmp("broken.toml");
        fs::write(&p, "[llm]\nprovider = \"openai\"\ntypo_field = 1\n").unwrap();
        assert!(AppConfig::load(&p).is_err(), "unknown fields must not be silently ignored");
        assert!(fs::read_to_string(&p).unwrap().contains("typo_field"));
        fs::remove_file(p).ok();
    }

    #[test]
    fn missing_file_is_defaults_and_save_is_atomic() {
        let p = tmp("fresh.toml");
        assert_eq!(AppConfig::load(&p).unwrap(), AppConfig::default());
        let mut cfg = AppConfig::default();
        cfg.context.system_instruction = "Be brief.".into();
        cfg.save(&p).unwrap();
        assert_eq!(AppConfig::load(&p).unwrap(), cfg);
        assert!(!p.with_extension("toml.tmp").exists());
        fs::remove_file(p).ok();
    }

    #[test]
    fn the_shipped_example_matches_the_schema() {
        let example = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.example.toml");
        AppConfig::load(Path::new(example)).expect("config.example.toml must parse").validate().unwrap();
    }

    #[test]
    fn elevenlabs_serves_speech_only_and_extra_reaches_the_body() {
        let p: Provider = toml::from_str("base_url = \"https://openrouter.ai/api/v1\"\nextra = { reasoning = { enabled = false } }").unwrap();
        let mut cfg = AppConfig::default();
        cfg.providers.insert("openrouter".into(), p);
        (cfg.stt.provider, cfg.stt.model) = ("elevenlabs".into(), "scribe_v2".into());
        cfg.validate().unwrap();
        assert_eq!(cfg.providers["openrouter"].extra["reasoning"]["enabled"], false);
        let mut bad = cfg.clone();
        bad.llm.provider = "elevenlabs".into();
        assert!(bad.validate().unwrap_err().to_string().contains("does not serve llm"));
        let mut bad = cfg.clone();
        bad.stt.provider = "fish".into();
        assert!(bad.validate().unwrap_err().to_string().contains("does not serve stt"));
        let mut ok = cfg.clone();
        (ok.stt.provider, ok.stt.model) = ("deepgram".into(), "nova-3".into());
        (ok.tts.provider, ok.tts.model) = ("fish".into(), "s2.1-pro".into());
        ok.validate().unwrap();
    }

    #[test]
    fn tasks_must_name_a_known_provider_and_cloud_providers_need_keys() {
        let mut cfg = AppConfig::default();
        cfg.llm.provider = "nowhere".into();
        assert!(cfg.validate().is_err());
        let cfg = AppConfig::default();
        assert!(cfg.check(Slot::Llm, "openai").is_err(), "no key yet");
        assert!(cfg.check(Slot::Llm, "local").is_ok(), "keyless localhost is fine");
        assert!(cfg.check(Slot::Judge, "off").is_ok());
    }
}
