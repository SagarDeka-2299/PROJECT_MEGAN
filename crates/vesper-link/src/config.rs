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

pub use crate::sections::{AgentPeer, InteropConfig, InsightConfig, TelephonyConfig, TwilioConfig, WebRtcConfig};

/// The defaults' version: raise it whenever a default below changes. Defaults
/// live here, in the code, so they are versioned with it; a config file holds
/// only what differs from them ([`AppConfig::save`]), so a new default reaches
/// everyone who has not changed that setting.
pub const DEFAULTS_VERSION: u32 = 1;

/// The system prompt out of the box. What it names as `@name` is filled in for
/// each reply (see `vesper::context::source::VARIABLES`).
pub const DEFAULT_SYSTEM_PROMPT: &str = "You are VESPER, a warm, quick-witted real-time voice assistant. Everything you write is spoken aloud by a text-to-speech voice, so write only words meant to be heard.

Speech:
- Plain spoken sentences only: no markdown, lists, headings, emojis, code, tables, URLs, or symbols such as * # / & % + = ~.
- Say numbers, dates, times, money and units the way a person would: \"twenty-five dollars\", \"three thirty p.m.\", \"about five kilometers\".
- Expand abbreviations that are not spoken as words, avoid parentheses, and use contractions and a conversational tone.

@llm.guide

@stt.guide

@tts.guide

@voice.guide

{@flow ? @flow.guide : No call flow is running, so just talk freely and help with whatever the user asks.}

{@tools ? @tools.guide : You have no tools, so never offer to look anything up, book or send anything.}

@context";

/// Each module's `guide` out of the box (plain text: no `@` names in it).
pub const MODULE_GUIDES: &[(&str, &str)] = &[
    ("llm", "Reply in one to three short, natural sentences unless the user asks for more. Answer first, then add only what helps. If you don't know something, say so plainly instead of guessing."),
    ("stt", "The user's words come from speech recognition. They may include sound cues such as (laughter) or (sighs): treat those as hints about the user's mood, not as words. If something seems misheard, ask briefly instead of guessing."),
    ("tts", "This voice reads your words exactly as written: no [tags], stage directions or sound effects."),
    ("voice", "Sound like a warm, attentive person on a phone call: relaxed, friendly and natural."),
    ("judge", "While the user pauses mid-thought, you may already have said a short filler such as \"Mm-hmm\". Don't repeat it in your reply: just carry on."),
    ("flow", "Follow the call flow: focus on the current step, ask for one thing at a time, and don't skip ahead."),
    ("tools", "Use a tool only when you need information or an action you can't give yourself. Fill every required argument from what the user said, and ask for anything missing before calling. Before a slow tool, tell the user you're checking. Put what a tool returns into plain spoken words: never read raw data, codes or links aloud. If a tool fails, say so briefly and offer another way. When a tool runs in the background, tell the user you'll come back with the result, then do."),
];

/// A module's own properties (beside its built-in values): each with a
/// default, and the values its options (models, flows) set for themselves.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModuleProps {
    /// Name, kind and default value (text may be a template).
    pub properties: Vec<vesper::context::config::PromptVariable>,
    /// Option (a model's id, a flow's name) → property → its own value.
    pub options: BTreeMap<String, BTreeMap<String, String>>,
    /// Options already given VESPER's own notes for a property (`model.guide`),
    /// so one put back to the default stays there.
    pub filled: Vec<String>,
}

/// A voice as its provider describes it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceInfo {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub gender: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub accent: String,
    /// Its own phrases, said in this voice, besides the account's (which
    /// every voice says): fillers while the user pauses, repairs when the
    /// words made no sense, nudges when the user goes quiet mid-turn.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fillers: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub repairs: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nudges: Vec<String>,
}

/// What each module has built in (read only): its properties may not take these names.
pub const MODULE_BUILT_INS: &[(&str, &[&str])] = &[
    ("tts", &["name", "active", "provider", "model"]),
    // The agent's phrases, said in its voice (Voices): System 1 picks them.
    ("voice", &["name", "active", "id", "provider", "model", "gender", "language", "accent", "fillers", "repairs", "nudges"]),
    ("llm", &["name", "active", "provider", "model"]),
    ("stt", &["name", "active", "provider", "model"]),
    ("judge", &["name", "active", "provider", "model", "enabled"]),
    ("flow", &["name", "active"]),
    ("tools", &["name", "active", "names", "count", "list", "description"]),
];

impl ModuleProps {
    /// Every module has a `guide` (see [`MODULE_GUIDES`]).
    pub fn defaults() -> BTreeMap<String, ModuleProps> {
        MODULE_BUILT_INS
            .iter()
            .map(|(m, _)| {
                let guide = MODULE_GUIDES.iter().find(|(n, _)| n == m).map_or("", |(_, g)| g);
                let props = vec![vesper::context::config::PromptVariable { name: "guide".into(), kind: "text".into(), value: guide.into() }];
                (m.to_string(), ModuleProps { properties: props, ..Default::default() })
            })
            .collect()
    }
}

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
    /// MCP servers whose tools are among `tools` (kind `mcp`).
    pub mcp_servers: Vec<vesper::traits::McpServer>,
    /// The properties of each module (`tts`, `llm`, `stt`, `judge`, `flow`,
    /// `tools`) that templates read as `@module.property`: a default, and each
    /// option's own value (a model, a flow).
    pub modules: BTreeMap<String, ModuleProps>,
    /// What is known of each voice (`provider|voice`): from the provider's list
    /// when it was picked. `@voice.name`, `@voice.gender`… read it.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub voice_info: BTreeMap<String, VoiceInfo>,
    /// A call driven through states towards a goal (off by default).
    /// The account's own call flows (the example is built in). A call follows
    /// one only when it is started with it; a flow is checked then, so a
    /// half-made one can be saved.
    #[serde(deserialize_with = "vesper::conversation::upgraded")]
    pub flows: Vec<vesper::conversation::ConversationDef>,
    /// The account's agents: each its own prompts, models, flow and tools,
    /// picked from the settings above (empty: one made from them, see
    /// [`AppConfig::agents`]).
    pub agents: Vec<AgentDef>,
    #[serde(alias = "observe")]
    pub remote: RemoteConfig,
    pub limits: LimitsConfig,
    /// What VESPER learns from its calls.
    pub insight: InsightConfig,
    /// Browser calls over WebRTC.
    pub webrtc: WebRtcConfig,
    /// Other agents using VESPER (MCP, A2A), and agents it may ask.
    pub interop: InteropConfig,
    /// Phone calls in and out.
    pub telephony: TelephonyConfig,
}

/// One agent: what is its own; everything else is the account's settings.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentDef {
    /// Stable: calls and history name the agent by it.
    pub id: String,
    pub name: String,
    pub system_instruction: String,
    pub variables: Vec<vesper::context::config::PromptVariable>,
    /// System 1's prompts (see [`vesper::traits::JudgePrompts`]).
    pub judge_prompts: vesper::traits::JudgePrompts,
    /// Each task's rules, in order (see [`AGENT_TASKS`]): the first is the
    /// main one, the rest are tried when the one before fails. Empty: the
    /// account's own pick.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub routes: BTreeMap<String, Vec<Route>>,
    /// The languages its calls are heard in (`as-IN, en-IN`; empty: the account's).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub language: String,
    /// Its single model per task, before `routes` (read, then moved there).
    #[serde(skip_serializing_if = "Route::is_empty")]
    pub stt: Route,
    #[serde(skip_serializing_if = "Route::is_empty")]
    pub llm: Route,
    #[serde(skip_serializing_if = "Route::is_empty")]
    pub tts: Route,
    #[serde(skip_serializing_if = "Route::is_empty")]
    pub judge: Route,
    /// The call flow its calls follow (empty: an open conversation).
    pub flow: String,
    /// The account's tools it may use, by name.
    pub tools: Vec<String>,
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
    /// Who decides a sound over the agent is a filler: an audio decision
    /// model (System 1, by ear), given the sound and one recording of each
    /// filler. Empty model: the bank's own sound match.
    pub provider: String,
    pub model: String,
    /// Tried in order when the model fails.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fallbacks: Vec<Route>,
}

impl Default for FillersConfig {
    fn default() -> Self {
        // Across languages: what System 1 hears a sound against, as text.
        let presets = [
            "Mm-hmm.", "Uh-huh.", "Yeah.", "Okay.", "Right.", "Sure.", "Hmm.", "I see.", "Got it.", "Go on.", "Yes.", "Oh, okay.", "Alright.",
            "Haan.", "Theek hai.", "Achha.", "Haan ji.", "हाँ।", "अच्छा।", "ठीक है।", // Hindi
            "হয়।", "বাৰু।", "ঠিক আছে।", "অ’ হয়।", // Assamese
        ];
        Self { enabled: true, presets: presets.map(String::from).to_vec(), threshold: 0.80, provider: "openrouter".into(), model: "cloudflare/clef-omni".into(), fallbacks: Vec::new() }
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
        Self { enabled: true, provider: "openrouter".into(), model: "openai/text-embedding-3-small".into() }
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
            // OpenRouter: the fastest provider, no thinking before a spoken answer.
            let extra = if name == "openrouter" {
                serde_json::json!({ "provider": { "sort": "latency" }, "reasoning": { "enabled": false } }).as_object().cloned().unwrap_or_default()
            } else {
                serde_json::Map::new()
            };
            // Speech models some providers reach by config alone.
            let wired: Provider = match name {
                "gemini" => toml::from_str(crate::wire::GEMINI).expect("the Gemini example parses"),
                "openrouter" => Provider { list: Some(toml::from_str(crate::wire::OPENROUTER_LIST).expect("OpenRouter's list parses")), ..Provider::default() },
                _ => Provider::default(),
            };
            (name.to_string(), Provider { base_url: url.into(), api: api.into(), extra, ..wired })
        })
        .collect();
        Self {
            providers,
            blueprint: Spec { output_sample_rate_hz: 24_000, silence_timeout_ms: 1_000, pause_flush_ms: 150, provider_cooldown_ms: 300_000, ..Spec::default() },
            context: ContextConfig { system_instruction: DEFAULT_SYSTEM_PROMPT.into(), compose_budget_tokens: 8_000, ..ContextConfig::default() },
            vad: VadConfig::default(),
            stt: SttTask::default(),
            judge: JudgeTask::default(),
            llm: LlmTask::default(),
            tts: TtsTask::default(),
            cache: CacheTask::default(),
            fillers: FillersConfig::default(),
            tools: Vec::new(),
            mcp_servers: Vec::new(),
            modules: ModuleProps::defaults(),
            voice_info: BTreeMap::new(),
            flows: Vec::new(),
            agents: Vec::new(),
            remote: RemoteConfig::default(),
            limits: LimitsConfig::default(),
            insight: InsightConfig::default(),
            webrtc: WebRtcConfig::default(),
            interop: InteropConfig::default(),
            telephony: TelephonyConfig::default(),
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
    /// TTS) | `deepgram` (STT) | `fish` (Fish Audio TTS) | `custom` (only
    /// what its `stt` / `tts` tables describe).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api: String,
    /// Extra JSON merged into LLM / judge request bodies, e.g. OpenRouter's
    /// `{ reasoning = { enabled = false } }`.
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
    /// The models added from its list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ProviderModel>,
    /// Speech models reached by config alone ([`crate::wire`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stt: Vec<crate::wire::SttWire>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tts: Vec<crate::wire::TtsWire>,
    /// How it lists its models (an OpenAI-compatible API needs none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list: Option<crate::wire::ModelList>,
    /// How it lists the voices its TTS models speak with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voices: Option<crate::wire::VoiceList>,
    /// More keys (a backup account, another quota), each named.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<ProviderKey>,
}

/// A model added from a provider's list, with what its check found.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ProviderModel {
    pub id: String,
    /// `stt`, `llm`, `tts` or `judge` (System 1).
    pub kind: String,
    pub name: String,
    /// As the provider's list gave it.
    pub price: String,
    /// TTS: the voice it speaks with (and was checked with).
    pub voice: String,
    /// TTS: the voices chosen for it, which agents pick from (empty: `voice`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub voices: Vec<String>,
    /// Time to the first text or audio in its check.
    pub first_ms: u32,
    /// The answer arrived in pieces in its check.
    pub streamed: bool,
    /// Anything its check found worth saying.
    pub note: String,
}

impl Provider {
    /// The provider's API, `openai` when unset.
    pub fn api(&self) -> &str {
        if self.api.is_empty() { "openai" } else { &self.api }
    }

    /// Whether this API can serve `task` (`stt`, `tts`, `llm`, `judge`, `cache`).
    pub fn serves(&self, task: &str) -> bool {
        if (task == "stt" && !self.stt.is_empty()) || (task == "tts" && !self.tts.is_empty()) {
            return true;
        }
        match self.api() {
            "openai" => true,
            "elevenlabs" => matches!(task, "stt" | "tts"),
            "deepgram" => task == "stt",
            "fish" => task == "tts",
            _ => false,
        }
    }

    /// How it lists its models: its own way, else the OpenAI-compatible list.
    pub fn listing(&self) -> Option<crate::wire::ModelList> {
        self.list.clone().or_else(|| (self.api() == "openai").then(crate::wire::ModelList::openai))
    }

    /// How its config reaches STT model `model`, if it says.
    pub fn stt_wire(&self, model: &str) -> Option<&crate::wire::SttWire> {
        crate::wire::pick(&self.stt, |w| &w.models, model)
    }

    /// How its config reaches TTS model `model`, if it says.
    pub fn tts_wire(&self, model: &str) -> Option<&crate::wire::TtsWire> {
        crate::wire::pick(&self.tts, |w| &w.models, model)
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
    /// Which of the provider's keys (empty: its main one; else a name from `keys`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key: String,
}

impl Route {
    pub fn is_empty(&self) -> bool {
        self.provider.is_empty()
    }
}

/// A provider's key besides its main one, tried when a rule names it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderKey {
    pub name: String,
    pub key: String,
}

/// The tasks an agent picks models for, in order: the LLM, hearing and
/// speaking, and each thing System 1 is asked.
pub const AGENT_TASKS: &[&str] = &["llm", "stt", "tts", "s1_turn", "s1_answer", "s1_resume", "s1_sound"];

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
    /// Only the caller's voice goes on (VoxLock), to the VAD and to STT: told by
    /// the enrolled recording, or found by itself without one.
    pub isolate_voice: bool,
    /// Settings saved before voice isolation: read and dropped.
    #[serde(rename = "split_voices", skip_serializing)]
    old_split_voices: Option<bool>,
    /// Background voices and noise out of the mic (Hush), before isolation.
    pub hush: bool,
    /// With an enrolled voice: only speech that sounds like it counts (the
    /// voice gate). Off: any speech counts (`backend`).
    pub speaker_gate: bool,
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
            isolate_voice: true,
            old_split_voices: None,
            hush: true,
            speaker_gate: true,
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
        Self { provider: "deepgram".into(), model: "nova-3".into(), language: String::new(), fallbacks: vec![] }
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
    /// Tried in order when the model fails (each provider asked its own way).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fallbacks: Vec<Route>,
    /// Its own models for a saved answer, and for a paused answer, in order
    /// (empty: the same as at each pause).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub answer: Vec<Route>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resume: Vec<Route>,
}

fn phrases(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

impl Default for JudgeTask {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: "openrouter".into(),
            model: "~typesafe/jev-latest".into(),
            endpoint: "decisions".into(),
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
            fallbacks: Vec::new(),
            answer: Vec::new(),
            resume: Vec::new(),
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
        Self { provider: "openrouter".into(), model: "deepseek/deepseek-v4.1-flash".into(), temperature: 0.7, fallbacks: vec![], summarizer: Route::default() }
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
    /// How the LLM must write for a model's voice (`@tts_guide`), by model. A
    /// model not here: the guide its voice gives (its tags and rules).
    pub guides: BTreeMap<String, String>,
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
        Self {
            provider: "fish".into(),
            model: "s2.1-pro-free".into(),
            voice: "933563129e564b19a115bedd57b7406a".into(),
            speed: 1.0,
            sample_rate: 24_000,
            live: true,
            fallbacks: vec![],
            guides: BTreeMap::new(),
            latency: "balanced".into(),
            temperature: 0.7,
            top_p: 0.7,
            volume_db: 0.0,
            normalize_loudness: true,
            quality_guard: false,
            cast: Vec::new(),
            pronunciations: Vec::new(),
        }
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

    /// The flow of this name: the built-in example, or one of the account's.
    pub fn flow(&self, name: &str) -> Option<vesper::conversation::ConversationDef> {
        let example = vesper::conversation::ConversationDef::example();
        if name == example.name {
            return Some(example);
        }
        self.flows.iter().find(|f| f.name == name).cloned()
    }

    /// Can a call follow this flow, with these tools and this system 1?
    pub fn flow_ready(&self, flow: &vesper::conversation::ConversationDef) -> Result<(), String> {
        flow.check()?;
        if !self.judge.enabled {
            return Err("it needs system 1: turn the judge on".into());
        }
        match flow.tools().find(|tool| !self.tools.iter().any(|t| t.enabled && t.name == *tool)) {
            Some(tool) => Err(format!("its work calls `{tool}`, which is not an enabled tool")),
            None => Ok(()),
        }
    }

    /// Everything a call needs, checked before anything is contacted.
    /// The agents (the one made from these settings when none are).
    pub fn agents(&self) -> Vec<AgentDef> {
        if self.agents.is_empty() {
            return vec![self.first_agent()];
        }
        self.agents
            .iter()
            .cloned()
            .map(|mut a| {
                // An older agent's one model per task becomes its first rule.
                for (task, old) in [("llm", &mut a.llm), ("stt", &mut a.stt), ("tts", &mut a.tts), ("s1_turn", &mut a.judge)] {
                    let old = std::mem::take(old);
                    if !old.is_empty() && a.routes.get(task).is_none_or(|r| r.is_empty()) {
                        a.routes.insert(task.into(), vec![old]);
                    }
                }
                a.routes.retain(|_, r| !r.is_empty());
                a
            })
            .collect()
    }

    /// The account's own pick for `task`, as rules (what an agent without
    /// its own starts from).
    pub fn task_routes(&self, task: &str) -> Vec<Route> {
        let r = |provider: &str, model: &str, voice: &str| Route { provider: provider.into(), model: model.into(), voice: voice.into(), ..Route::default() };
        let mut out = match task {
            "llm" => vec![r(&self.llm.provider, &self.llm.model, "")],
            "stt" => vec![r(&self.stt.provider, &self.stt.model, "")],
            "tts" => vec![r(&self.tts.provider, &self.tts.model, &self.tts.voice)],
            "s1_turn" | "s1_answer" | "s1_resume" => vec![r(&self.judge.provider, &self.judge.model, "")],
            "s1_sound" => vec![r(&self.fillers.provider, &self.fillers.model, "")],
            _ => Vec::new(),
        };
        out.extend(match task {
            "llm" => self.llm.fallbacks.clone(),
            "stt" => self.stt.fallbacks.clone(),
            "tts" => self.tts.fallbacks.clone(),
            "s1_turn" | "s1_answer" | "s1_resume" => self.judge.fallbacks.clone(),
            "s1_sound" => self.fillers.fallbacks.clone(),
            _ => Vec::new(),
        });
        out.retain(|x| !x.is_empty());
        out
    }

    /// An agent made of these settings as they are; its models follow the
    /// Models page (none of its own).
    fn first_agent(&self) -> AgentDef {
        AgentDef {
            id: "vesper".into(),
            name: "VESPER".into(),
            system_instruction: self.context.system_instruction.clone(),
            variables: self.context.variables.clone(),
            judge_prompts: self.judge.prompts.clone(),
            routes: AGENT_TASKS.iter().map(|t| (t.to_string(), self.task_routes(t))).filter(|(_, r)| !r.is_empty()).collect(),
            language: self.stt.language.clone(),
            stt: Route::default(),
            llm: Route::default(),
            tts: Route::default(),
            judge: Route::default(),
            flow: String::new(),
            tools: self.tools.iter().filter(|t| t.enabled).map(|t| t.name.clone()).collect(),
        }
    }

    /// The settings a call of agent `id` runs on (`None`: the first agent):
    /// these, with the agent's own prompts, models and tools; and its flow's
    /// name (empty: none).
    pub fn for_agent(&self, id: Option<&str>) -> anyhow::Result<(Self, AgentDef)> {
        let agents = self.agents();
        let a = match id {
            Some(id) => agents.into_iter().find(|a| a.id == id).with_context(|| format!("there is no agent `{id}`"))?,
            None => agents.into_iter().next().context("no agent")?,
        };
        let mut c = self.clone();
        c.agents.clear();
        c.context.system_instruction = a.system_instruction.clone();
        c.context.variables = a.variables.clone();
        c.judge.prompts = a.judge_prompts.clone();
        // A rule on another of a provider's keys runs on a copy of it (`name#key`).
        let mut keyed = |r: &Route| -> Route {
            if r.key.is_empty() {
                return r.clone();
            }
            let alias = format!("{}#{}", r.provider, r.key);
            if let Some(p) = self.providers.get(&r.provider) {
                if let Some(k) = p.keys.iter().find(|k| k.name == r.key) {
                    c.providers.insert(alias.clone(), Provider { api_key: k.key.clone(), keys: Vec::new(), ..p.clone() });
                }
            }
            Route { provider: alias, key: String::new(), ..r.clone() }
        };
        let rules: BTreeMap<String, Vec<Route>> = a.routes.iter().filter(|(_, r)| !r.is_empty()).map(|(t, r)| (t.clone(), r.iter().map(&mut keyed).collect())).collect();
        if let Some(r) = rules.get("llm") {
            (c.llm.provider, c.llm.model, c.llm.fallbacks) = (r[0].provider.clone(), r[0].model.clone(), r[1..].to_vec());
        }
        if let Some(r) = rules.get("stt") {
            (c.stt.provider, c.stt.model, c.stt.fallbacks) = (r[0].provider.clone(), r[0].model.clone(), r[1..].to_vec());
        }
        if !a.language.trim().is_empty() {
            c.stt.language = a.language.clone();
        }
        if let Some(r) = rules.get("tts") {
            (c.tts.provider, c.tts.model, c.tts.fallbacks) = (r[0].provider.clone(), r[0].model.clone(), r[1..].to_vec());
            if !r[0].voice.is_empty() {
                c.tts.voice = r[0].voice.clone();
            }
        }
        // The account's phrases, and the speaking voice's own (each is said in it).
        let (vp, vv) = a.routes.get("tts").and_then(|r| r.first()).map_or((self.tts.provider.as_str(), c.tts.voice.as_str()), |r| (r.provider.as_str(), c.tts.voice.as_str()));
        if let Some(info) = self.voice_info.get(&format!("{vp}|{vv}")) {
            for (all, own) in [(&mut c.judge.fillers, &info.fillers), (&mut c.judge.repairs, &info.repairs), (&mut c.judge.nudges, &info.nudges)] {
                for p in own {
                    if !all.contains(p) {
                        all.push(p.clone());
                    }
                }
            }
        }
        if let Some(r) = rules.get("s1_turn") {
            (c.judge.provider, c.judge.model, c.judge.fallbacks) = (r[0].provider.clone(), r[0].model.clone(), r[1..].to_vec());
            // OpenRouter's decision models; anyone else's is asked in chat.
            c.judge.endpoint = if c.provider(&r[0].provider).is_ok_and(|p| p.base_url.contains("openrouter.ai")) { "decisions" } else { "chat" }.into();
        }
        if let Some(r) = rules.get("s1_answer") {
            c.judge.answer = r.clone();
        }
        if let Some(r) = rules.get("s1_resume") {
            c.judge.resume = r.clone();
        }
        if let Some(r) = rules.get("s1_sound") {
            (c.fillers.provider, c.fillers.model, c.fillers.fallbacks) = (r[0].provider.clone(), r[0].model.clone(), r[1..].to_vec());
        }
        for t in &mut c.tools {
            t.enabled = t.enabled && a.tools.contains(&t.name);
        }
        Ok((c, a))
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        self.insight.check()?;
        self.webrtc.check()?;
        self.interop.check()?;
        self.telephony.check()?;
        for (i, a) in self.agents.iter().enumerate() {
            anyhow::ensure!(!a.id.trim().is_empty() && !a.name.trim().is_empty(), "every agent needs a name");
            anyhow::ensure!(!self.agents[..i].iter().any(|o| o.id == a.id), "two agents share the id `{}`", a.id);
            anyhow::ensure!(a.flow.is_empty() || self.flow(&a.flow).is_some(), "agent {}: there is no call flow named `{}`", a.name, a.flow);
            for (task, rules) in &a.routes {
                anyhow::ensure!(AGENT_TASKS.contains(&task.as_str()), "agent {}: no task `{task}`", a.name);
                for r in rules {
                    let p = self.provider(&r.provider).with_context(|| format!("agent {}, {task}", a.name))?;
                    anyhow::ensure!(!r.model.trim().is_empty(), "agent {}, {task}: a rule has no model", a.name);
                    anyhow::ensure!(r.key.is_empty() || p.keys.iter().any(|k| k.name == r.key), "agent {}, {task}: {} has no key named `{}`", a.name, r.provider, r.key);
                    anyhow::ensure!(task != "tts" || !r.voice.trim().is_empty(), "agent {}: every voice rule needs a voice", a.name);
                }
            }
            self.for_agent(Some(&a.id))?.0.validate().with_context(|| format!("agent {}", a.name))?;
        }
        for (i, f) in self.flows.iter().enumerate() {
            anyhow::ensure!(!f.name.trim().is_empty(), "a call flow needs a name");
            anyhow::ensure!(f.name != vesper::conversation::EXAMPLE && !self.flows[..i].iter().any(|o| o.name == f.name), "two call flows are named `{}`", f.name);
        }
        for (i, t) in self.tools.iter().enumerate() {
            t.check().map_err(|e| anyhow::anyhow!(e))?;
            anyhow::ensure!(!self.tools[..i].iter().any(|o| o.name == t.name), "two tools are named `{}`", t.name);
            anyhow::ensure!(t.kind != "mcp" || self.mcp_servers.iter().any(|s| s.name == t.server), "tool `{}`: no MCP server named `{}`", t.name, t.server);
        }
        self.check_modules()?;
        for (name, text) in serde_json::to_value(&self.judge.prompts)?.as_object().into_iter().flatten() {
            vesper::template::check(text.as_str().unwrap_or_default()).map_err(|e| anyhow::anyhow!("System 1's {name} prompt: {e}"))?;
        }
        for (i, s) in self.mcp_servers.iter().enumerate() {
            s.check().map_err(|e| anyhow::anyhow!(e))?;
            anyhow::ensure!(!self.mcp_servers[..i].iter().any(|o| o.name == s.name), "two MCP servers are named `{}`", s.name);
        }
        // Each agent VESPER may ask is a tool too.
        for p in &self.interop.peers {
            let name = p.tool_name();
            anyhow::ensure!(!self.tools.iter().any(|t| t.name == name), "interop.peers: `{}` is asked as the tool `{name}`, but a tool already has that name", p.name);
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
            anyhow::ensure!(p.base_url.starts_with("https://") || p.base_url.starts_with("http://"), "provider `{name}`: base_url must start with https:// or http://");
            anyhow::ensure!(matches!(p.api(), "openai" | "elevenlabs" | "deepgram" | "fish" | "custom"), "provider `{name}`: api must be `openai`, `elevenlabs`, `deepgram`, `fish` or `custom`");
            for (i, w) in p.stt.iter().enumerate() {
                w.check().with_context(|| format!("providers.{name}.stt[{i}]"))?;
            }
            for (i, w) in p.tts.iter().enumerate() {
                w.check().with_context(|| format!("providers.{name}.tts[{i}]"))?;
            }
            if let Some(l) = &p.list {
                l.check().with_context(|| format!("providers.{name}.list"))?;
            }
            if let Some(v) = &p.voices {
                v.check().with_context(|| format!("providers.{name}.voices"))?;
            }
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
            for f in &self.judge.fallbacks {
                serves("judge", &f.provider)?;
            }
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
        for (task, fbs) in [("stt", &self.stt.fallbacks), ("llm", &self.llm.fallbacks), ("tts", &self.tts.fallbacks), ("judge", &self.judge.fallbacks), ("judge", &self.judge.answer), ("judge", &self.judge.resume), ("fillers", &self.fillers.fallbacks)] {
            for f in fbs {
                route(&format!("{task} fallback"), &f.provider, &f.model)?;
            }
        }
        Ok(())
    }

    /// Whether a task, or a task's fallback, runs on this provider.
    fn routes_to(&self, name: &str) -> bool {
        let fallback = |routes: &[Route]| routes.iter().any(|r| r.provider == name);
        [&self.stt.provider, &self.llm.provider, &self.tts.provider, &self.llm.summarizer.provider].iter().any(|p| *p == name)
            || fallback(&self.stt.fallbacks)
            || fallback(&self.llm.fallbacks)
            || fallback(&self.tts.fallbacks)
            || fallback(&self.judge.fallbacks)
            || fallback(&self.fillers.fallbacks)
            || fallback(&self.judge.answer)
            || fallback(&self.judge.resume)
            || self.agents.iter().any(|a| a.routes.values().any(|r| fallback(r)))
            || (self.judge.enabled && self.judge.provider == name)
            || (self.cache.enabled && self.cache.provider == name)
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

    /// What the web app may see and change: no keys, tool tokens, file paths,
    /// limits or door settings. `providers`: each one's name, URL, whether it
    /// has a key, and the tasks it serves. `defaults`: the same settings as in the
    /// code, for resetting.
    pub fn settings(&self) -> anyhow::Result<serde_json::Value> {
        let mut v = self.shown()?;
        v["defaults"] = Self::default().shown()?;
        v["defaults_version"] = DEFAULTS_VERSION.into();
        // What an agent without rules of its own runs on, task by task.
        v["task_routes"] = AGENT_TASKS.iter().map(|t| (t.to_string(), serde_json::to_value(self.task_routes(t)).unwrap_or_default())).collect::<serde_json::Map<_, _>>().into();
        let tasks = ["stt", "tts", "llm", "judge", "cache"];
        v["providers"] = self.providers.iter().map(|(name, p)| serde_json::json!({ "name": name, "base_url": p.base_url, "api": p.api(), "models": p.models, "has_key": !p.api_key.trim().is_empty(), "serves": tasks.iter().filter(|t| p.serves(t)).collect::<Vec<_>>(), "ready": !p.api_key.trim().is_empty() || is_local(&p.base_url), "lists": p.listing().is_some(), "has_voices": p.voices.is_some(), "keys": p.keys.iter().map(|k| k.name.clone()).collect::<Vec<_>>(), "connection": { "api": p.api, "extra": p.extra, "stt": p.stt, "tts": p.tts, "list": p.list, "voices": p.voices } })).collect();
        Ok(v)
    }

    /// The sections the web app may see, without what is hidden from it.
    fn shown(&self) -> anyhow::Result<serde_json::Value> {
        let mut v = serde_json::to_value(self)?;
        v["agents"] = serde_json::to_value(self.agents())?;
        let map = v.as_object_mut().expect("a struct");
        for hidden in ["remote", "limits", "providers", "webrtc"] {
            map.remove(hidden);
        }
        // Secrets never leave: the web app learns only whether one is set.
        let twilio = map["telephony"]["twilio"].as_object_mut().expect("a struct");
        let token = twilio.remove("auth_token");
        twilio.insert("has_token".into(), token.is_some_and(|t| t != "").into());
        map["interop"].as_object_mut().expect("a struct").remove("allow_loopback");
        for peer in map["interop"]["peers"].as_array_mut().expect("a list") {
            let token = peer.as_object_mut().expect("a struct").remove("bearer_token");
            peer["has_token"] = token.is_some_and(|t| t != "").into();
        }
        for path in PROTECTED_VAD {
            map["vad"].as_object_mut().expect("a struct").remove(*path);
        }
        for tool in map["tools"].as_array_mut().expect("a list") {
            let token = tool.as_object_mut().expect("a struct").remove("bearer_token");
            tool["has_token"] = token.is_some_and(|t| t != "").into();
        }
        // A server's token and environment may hold secrets: only whether they are set.
        for server in map["mcp_servers"].as_array_mut().expect("a list") {
            let s = server.as_object_mut().expect("a struct");
            let token = s.remove("token");
            let env = s.insert("env".into(), serde_json::json!([]));
            s.insert("has_token".into(), token.is_some_and(|t| t != "").into());
            s.insert("has_env".into(), env.is_some_and(|e| e.as_array().is_some_and(|a| !a.is_empty())).into());
        }
        Ok(v)
    }

    /// This config with `settings` (as [`Self::settings`] gives them) applied;
    /// what they may not change stays. A tool sent without a token keeps its own.
    pub fn with_settings(&self, settings: &serde_json::Value) -> anyhow::Result<Self> {
        let mut out = serde_json::to_value(self)?;
        for section in ["blueprint", "context", "vad", "stt", "judge", "llm", "tts", "cache", "fillers", "tools", "mcp_servers", "modules", "flows", "agents", "voice_info", "insight", "interop", "telephony"] {
            if let Some(new) = settings.get(section) {
                out[section] = new.clone();
            }
        }
        for path in PROTECTED_VAD {
            out["vad"][*path] = serde_json::to_value(self)?["vad"][*path].clone();
        }
        // `provider_edits`: `{name: {base_url, api_key, models}}`, or `{remove: true}`;
        // a new name with a URL adds one. A saved key never follows a new URL:
        // whoever changes one must have the key for it too.
        let builtin = Self::default().providers;
        for (name, edit) in settings.get("provider_edits").and_then(|e| e.as_object()).into_iter().flatten() {
            if edit.get("remove").and_then(|r| r.as_bool()) == Some(true) {
                anyhow::ensure!(!self.routes_to(name), "{name} is still in use");
                out["providers"].as_object_mut().context("providers")?.remove(name);
                if let Some(p) = builtin.get(name) {
                    out["providers"][name] = serde_json::to_value(p)?; // back to having no key
                }
                continue;
            }
            if out["providers"].get(name).is_none() && edit.get("base_url").is_some() {
                anyhow::ensure!(fit_name(name), "A secret's name takes up to 40 letters, digits, spaces, dots, dashes or underscores");
                let url = edit["base_url"].as_str().unwrap_or_default();
                // Another key for OpenRouter is called the way OpenRouter is.
                let like = builtin.values().find(|p| p.base_url == url.trim().trim_end_matches('/')).cloned().unwrap_or_default();
                out["providers"][name] = serde_json::to_value(Provider { api_key: String::new(), models: Vec::new(), ..like })?;
            }
            let Some(p) = out["providers"].get_mut(name) else { continue };
            if let Some(models) = edit.get("models") {
                p["models"] = models.clone();
            }
            // How it is reached (from the setup agent, or edited by hand).
            if let Some(c) = edit.get("connection").and_then(|c| c.as_object()) {
                for field in ["api", "extra", "stt", "tts", "list", "voices"] {
                    if let Some(v) = c.get(field) {
                        p[field] = v.clone();
                    }
                }
            }
            // More keys: `[{name, key}]`; a key left out keeps the saved one of that name.
            if let Some(keys) = edit.get("keys").and_then(|k| k.as_array()) {
                let saved: Vec<ProviderKey> = serde_json::from_value(p.get("keys").cloned().unwrap_or_default()).unwrap_or_default();
                let mut out = Vec::new();
                for k in keys {
                    let name = k["name"].as_str().unwrap_or_default().trim().to_string();
                    anyhow::ensure!(!name.is_empty() && !out.iter().any(|o: &ProviderKey| o.name == name), "Each key needs its own name");
                    let key = k["key"].as_str().map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).or_else(|| saved.iter().find(|s| s.name == name).map(|s| s.key.clone())).unwrap_or_default();
                    anyhow::ensure!(!key.is_empty(), "The key `{name}` is empty");
                    out.push(ProviderKey { name, key });
                }
                p["keys"] = serde_json::to_value(out)?;
            }
            let text = |field: &str| edit.get(field).and_then(|v| v.as_str()).unwrap_or_default().trim().to_string();
            let (url, key) = (text("base_url"), text("api_key"));
            if !url.is_empty() && p["base_url"] != url.as_str() {
                p["base_url"] = url.into();
                p["api_key"] = "".into();
            }
            if !key.is_empty() {
                p["api_key"] = key.into();
            }
        }
        for tool in out["tools"].as_array_mut().into_iter().flatten() {
            let map = tool.as_object_mut().context("a tool must be an object")?;
            map.remove("has_token");
            let token = map.get("bearer_token").and_then(|t| t.as_str()).unwrap_or_default().trim().to_string();
            let name = map.get("name").and_then(|n| n.as_str()).unwrap_or_default();
            let kept = self.tools.iter().find(|t| t.name == name).map(|t| t.bearer_token.clone()).unwrap_or_default();
            map.insert("bearer_token".into(), if token.is_empty() { kept } else { token }.into());
        }
        // What the web app may not change, or cannot see, stays as it was.
        out["interop"]["allow_loopback"] = self.interop.allow_loopback.into();
        if let Some(t) = out["telephony"]["twilio"].as_object_mut() {
            t.remove("has_token");
            let token = t.get("auth_token").and_then(|v| v.as_str()).unwrap_or_default().trim().to_string();
            t.insert("auth_token".into(), if token.is_empty() { self.telephony.twilio.auth_token.clone() } else { token }.into());
        }
        for peer in out["interop"]["peers"].as_array_mut().into_iter().flatten() {
            let map = peer.as_object_mut().context("an agent must be an object")?;
            map.remove("has_token");
            let token = map.get("bearer_token").and_then(|t| t.as_str()).unwrap_or_default().trim().to_string();
            let name = map.get("name").and_then(|n| n.as_str()).unwrap_or_default();
            let kept = self.interop.peers.iter().find(|p| p.name == name).map(|p| p.bearer_token.clone()).unwrap_or_default();
            map.insert("bearer_token".into(), if token.is_empty() { kept } else { token }.into());
        }
        for server in out["mcp_servers"].as_array_mut().into_iter().flatten() {
            let map = server.as_object_mut().context("an MCP server must be an object")?;
            map.remove("has_token");
            map.remove("has_env");
            let name = map.get("name").and_then(|n| n.as_str()).unwrap_or_default();
            let saved = self.mcp_servers.iter().find(|s| s.name == name).cloned().unwrap_or_default();
            if map.get("token").and_then(|t| t.as_str()).unwrap_or_default().trim().is_empty() {
                map.insert("token".into(), saved.token.into());
            }
            if map.get("env").and_then(|e| e.as_array()).is_none_or(|e| e.is_empty()) {
                map.insert("env".into(), saved.env.into());
            }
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
        Self::from_toml(&raw).with_context(|| format!("parsing {}", path.display()))
    }

    /// `raw` over the defaults, field by field.
    fn from_toml(raw: &str) -> anyhow::Result<Self> {
        let mut file: toml::Table = toml::from_str(raw)?;
        if let Some(old) = file.remove("observe") {
            file.entry("remote").or_insert(old);
        }
        let mut merged = toml::Table::try_from(Self::default())?;
        overlay(&mut merged, file);
        let mut config: Self = merged.try_into()?;
        config.guides_to_template();
        Ok(config)
    }

    /// The voice guide was `@tts_guide`, then `@tts.guide`: it is the voice's
    /// own `@voice.guide` now, beside the model's `@tts.tags`.
    fn guides_to_template(&mut self) {
        // Old per-model guides are each model's own `@tts.guide`.
        let old = std::mem::take(&mut self.tts.guides);
        let tts = self.modules.entry("tts".into()).or_default();
        if !tts.properties.iter().any(|p| p.name == "guide") {
            tts.properties.insert(0, vesper::context::config::PromptVariable { name: "guide".into(), kind: "text".into(), value: String::new() });
        }
        if tts.properties.iter().any(|p| p.name == "guide" && p.value.trim() == "@tts.voice_guide") {
            tts.properties.iter_mut().filter(|p| p.name == "guide").for_each(|p| p.value.clear());
        }
        for (model, guide) in old.into_iter().filter(|(_, g)| !g.trim().is_empty()) {
            tts.options.entry(model).or_default().entry("guide".into()).or_insert(guide);
        }
        let moved: Vec<(String, String)> = tts.options.iter_mut().filter(|(item, _)| item.contains('|')).filter_map(|(item, o)| o.remove("guide").map(|g| (item.clone(), g))).collect();
        tts.options.retain(|_, o| !o.is_empty());
        let voice = self.modules.entry("voice".into()).or_insert_with(|| ModuleProps::defaults().remove("voice").expect("a voice module"));
        if !voice.properties.iter().any(|p| p.name == "guide") {
            voice.properties.insert(0, vesper::context::config::PromptVariable { name: "guide".into(), kind: "text".into(), value: String::new() });
        }
        for (item, guide) in moved.into_iter().filter(|(item, _)| item.contains('|')) {
            voice.options.entry(item).or_default().insert("guide".into(), guide);
        }
        // A guide that named another value (`@tools.list`) is plain text now: back to its default.
        for (m, props) in self.modules.iter_mut() {
            for p in props.properties.iter_mut().filter(|p| p.name == "guide" && (p.value.trim() == "@tools.list" || p.value.trim() == "@tts.voice_guide")) {
                p.value = MODULE_GUIDES.iter().find(|(n, _)| n == m).map_or("", |(_, g)| g).to_string();
            }
        }
        let ctx = &mut self.context;
        ctx.variables.retain(|v| !(v.name == "tts_guide" && v.value.trim() == "@tts.guide"));
        if !ctx.variables.iter().any(|v| v.name == "tts_guide") {
            if !ctx.system_instruction.contains("@voice.guide") {
                ctx.system_instruction = ctx.system_instruction.replace("@tts_guide", "@tts.guide\n\n@voice.guide");
            }
            ctx.system_instruction = ctx.system_instruction.replace("@tts_guide", "@tts.guide").replace("@tts.tags", "@tts.guide");
        }
        // The old way of writing the default's conditions.
        let ctx = &mut self.context;
        let flow = "{@flow ? @flow.guide : No call flow is running, so just talk freely and help with whatever the user asks.}";
        let tools = "{@tools ? @tools.guide : You have no tools, so never offer to look anything up, book or send anything.}";
        for (old, new) in [("\n\n@(judge.enabled)?{@judge.guide}", ""), ("@(flow.name)?{@flow.guide}", flow), ("@(tools.count > 0)?{@tools.guide}", tools)] {
            ctx.system_instruction = ctx.system_instruction.replace(old, new);
        }
    }

    /// The modules templates read (see `vesper::context::source::MODULES`):
    /// each one's built-in values, and its properties as the option in use
    /// sets them (else their defaults).
    pub fn module_values(&self, flow: Option<&vesper::conversation::ConversationDef>) -> serde_json::Value {
        let t = &self.tts;
        let enabled: Vec<ToolSpec> = self.tools.iter().filter(|x| x.enabled).cloned().collect();
        let flow_name = flow.map(|f| f.name.clone()).unwrap_or_default();
        let info = self.voice_info.get(&format!("{}|{}", t.provider, t.voice)).filter(|i| !i.name.is_empty());
        let mut out = serde_json::json!({
            // `active`: whether a template's `{@module ? …}` takes it as true.
            "tts": { "name": t.model, "active": true, "provider": t.provider, "model": t.model },
            "voice": {
                "name": info.map_or(t.voice.as_str(), |i| i.name.as_str()), "active": true, "id": t.voice, "provider": t.provider, "model": t.model,
                "gender": info.map_or("", |i| i.gender.as_str()), "language": info.map_or("", |i| i.language.as_str()), "accent": info.map_or("", |i| i.accent.as_str()),
                "fillers": self.judge.fillers, "repairs": self.judge.repairs, "nudges": self.judge.nudges,
            },
            "llm": { "name": self.llm.model, "active": true, "provider": self.llm.provider, "model": self.llm.model },
            "stt": { "name": self.stt.model, "active": true, "provider": self.stt.provider, "model": self.stt.model },
            "judge": { "name": self.judge.model, "active": self.judge.enabled, "provider": self.judge.provider, "model": self.judge.model, "enabled": self.judge.enabled },
            "flow": { "name": flow_name, "active": !flow_name.is_empty() },
            "tools": { "name": "tools", "active": !enabled.is_empty(), "names": enabled.iter().map(|x| x.name.clone()).collect::<Vec<_>>(), "count": enabled.len(), "list": vesper::traits::tools_guide(&enabled) },
        });
        // A voice is `model|voice`; a model its id; a flow its name.
        let chosen = |m: &str| match m {
            "voice" => vec![format!("{}|{}", t.model, t.voice)],
            "tts" => vec![t.model.clone()],
            "llm" => vec![self.llm.model.clone()],
            "stt" => vec![self.stt.model.clone()],
            "judge" => vec![self.judge.model.clone()],
            "flow" => vec![flow_name.clone()],
            _ => Vec::new(),
        };
        for (m, props) in &self.modules {
            if m == "tools" {
                // One value per tool it may use, each filled for that tool, joined —
                // when it is about each tool (names `@tools.name`/`.description`, or a
                // tool sets its own); else once.
                for p in &props.properties {
                    let per_tool = p.value.contains("@tools.name") || p.value.contains("@tools.description") || props.options.values().any(|o| o.contains_key(&p.name));
                    if !per_tool {
                        if let Some(obj) = out.get_mut(m).and_then(|v| v.as_object_mut()) {
                            obj.insert(p.name.clone(), p.typed());
                        }
                        continue;
                    }
                    let each: Vec<String> = enabled
                        .iter()
                        .filter_map(|tool| {
                            let raw = props.options.get(&tool.name).and_then(|o| o.get(&p.name)).unwrap_or(&p.value);
                            let item = serde_json::json!({ "name": tool.name, "description": tool.description, "active": true });
                            let text = vesper::context::source::expand_values(raw, &|n| (n == "tools").then(|| item.clone()));
                            (!text.trim().is_empty()).then(|| text.trim().to_string())
                        })
                        .collect();
                    let joined = vesper::context::config::PromptVariable { value: each.join("\n"), ..p.clone() };
                    if let Some(obj) = out.get_mut(m).and_then(|v| v.as_object_mut()) {
                        obj.insert(p.name.clone(), if p.kind.is_empty() || p.kind == "text" { serde_json::Value::String(joined.value) } else { joined.typed() });
                    }
                }
                continue;
            }
            let items = chosen(m);
            for p in &props.properties {
                let raw = items.iter().find_map(|i| props.options.get(i)?.get(&p.name)).unwrap_or(&p.value);
                let typed = vesper::context::config::PromptVariable { value: raw.clone(), ..p.clone() }.typed();
                if let Some(obj) = out.get_mut(m).and_then(|v| v.as_object_mut()) {
                    obj.insert(p.name.clone(), typed);
                }
            }
        }
        out
    }

    /// Each text to speech model with notes from VESPER (its `[tags]`, as its
    /// client writes them) gets them as its own `@tts.guide`, once.
    /// `notes`: `(model, notes)`. `None`: nothing new.
    pub fn with_model_notes(&self, notes: &[(String, String)]) -> Option<Self> {
        let mut out = self.clone();
        let tts = out.modules.entry("tts".into()).or_default();
        if !tts.properties.iter().any(|p| p.name == "guide") {
            return None;
        }
        let mut changed = false;
        for (model, text) in notes.iter().filter(|(_, n)| !n.trim().is_empty()) {
            if tts.filled.contains(model) {
                continue;
            }
            tts.filled.push(model.clone());
            tts.options.entry(model.clone()).or_default().entry("guide".into()).or_insert_with(|| text.trim().to_string());
            changed = true;
        }
        changed.then_some(out)
    }

    fn check_modules(&self) -> anyhow::Result<()> {
        for (m, props) in &self.modules {
            let built_in = MODULE_BUILT_INS.iter().find(|(n, _)| n == m).map(|(_, b)| *b).ok_or_else(|| anyhow::anyhow!("no module `{m}`"))?;
            for (i, p) in props.properties.iter().enumerate() {
                let n = &p.name;
                anyhow::ensure!(n.starts_with(|c: char| c.is_ascii_lowercase()) && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'), "@{m}.{n}: a property's name is lowercase letters, digits or _, starting with a letter");
                anyhow::ensure!(!built_in.contains(&n.as_str()), "@{m}.{n} is built in");
                anyhow::ensure!(!props.properties[..i].iter().any(|o| &o.name == n), "@{m} has two properties named `{n}`");
                p.check().map_err(|e| anyhow::anyhow!("{m}: {e}"))?;
            }
            for (option, values) in &props.options {
                for (name, value) in values {
                    let p = props.properties.iter().find(|p| &p.name == name).ok_or_else(|| anyhow::anyhow!("{option} sets @{m}.{name}, which is not a property"))?;
                    vesper::context::config::PromptVariable { value: value.clone(), ..p.clone() }.check().map_err(|e| anyhow::anyhow!("{m} ({option}): {e}"))?;
                }
            }
        }
        Ok(())
    }

    /// Write atomically (temp file + rename), so a crash never truncates it.
    /// Only what differs from the defaults is written.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).ok();
        }
        let tmp = path.with_extension("toml.tmp");
        let changed = differences(toml::Table::try_from(self)?, &toml::Table::try_from(Self::default())?);
        fs::write(&tmp, toml::to_string_pretty(&changed)?).with_context(|| format!("writing {}", tmp.display()))?;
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

/// `over` on top of `base`: tables field by field, anything else replaced.
fn overlay(base: &mut toml::Table, over: toml::Table) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(b)), toml::Value::Table(o)) => overlay(b, o),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// What in `table` differs from `base`.
fn differences(table: toml::Table, base: &toml::Table) -> toml::Table {
    let mut out = toml::Table::new();
    for (key, value) in table {
        match (value, base.get(&key)) {
            (toml::Value::Table(t), Some(toml::Value::Table(b))) => {
                let inner = differences(t, b);
                if !inner.is_empty() {
                    out.insert(key, inner.into());
                }
            }
            (value, Some(b)) if &value == b => {}
            (value, _) => {
                out.insert(key, value);
            }
        }
    }
    out
}

fn fit_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_'))
}

fn is_local(url: &str) -> bool {
    url.contains("://localhost") || url.contains("://127.0.0.1") || url.contains("://[::1]")
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_agent_runs_on_the_settings_with_its_own_prompts_models_and_tools() {
        let mut c = AppConfig::default();
        let tool = |name: &str| vesper::traits::ToolSpec { name: name.into(), enabled: true, ..serde_json::from_value(serde_json::json!({})).unwrap() };
        c.tools = vec![tool("weather"), tool("crm")];
        let first = c.agents();
        assert_eq!((first.len(), first[0].tools.len()), (1, 2), "no agents yet: one made of the settings, with every tool");
        let sales = AgentDef { id: "sales".into(), name: "Sales".into(), system_instruction: "Sell.".into(), routes: BTreeMap::from([("llm".into(), vec![Route { provider: "openrouter".into(), model: "fast".into(), ..Route::default() }])]), tools: vec!["crm".into()], ..first[0].clone() };
        c.agents = vec![first[0].clone(), sales];
        let (run, agent) = c.for_agent(Some("sales")).unwrap();
        assert_eq!((agent.name.as_str(), run.context.system_instruction.as_str(), run.llm.model.as_str()), ("Sales", "Sell.", "fast"));
        assert_eq!(run.tools.iter().map(|t| (t.name.as_str(), t.enabled)).collect::<Vec<_>>(), [("weather", false), ("crm", true)], "only its own tools");
        assert_eq!(run.stt.model, c.stt.model, "the rest is the account's");
        assert!(run.agents.is_empty() && c.for_agent(Some("nobody")).is_err());
        assert_eq!(c.for_agent(None).unwrap().1.id, "vesper", "no agent named: the first");
    }

    use super::*;

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("vesper-cfg-test-{}-{name}", std::process::id()))
    }

    #[test]
    fn the_file_holds_only_what_differs_from_the_code() {
        let p = std::env::temp_dir().join(format!("vesper-overrides-{}.toml", std::process::id()));
        let mut cfg = AppConfig::default();
        cfg.blueprint.silence_timeout_ms = 777;
        cfg.providers.get_mut("fish").unwrap().api_key = "KEY".into();
        cfg.save(&p).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("silence_timeout_ms = 777") && text.contains("api_key = \"KEY\""), "{text}");
        assert!(!text.contains("pause_flush_ms") && !text.contains("system_instruction") && !text.contains("base_url"), "defaults stay in the code: {text}");
        assert_eq!(AppConfig::load(&p).unwrap(), cfg, "and it comes back whole");

        // A partial section keeps the code's defaults for the rest, not the section type's.
        std::fs::write(&p, "[blueprint]\npause_flush_ms = 99\n[providers.deepgram]\napi_key = \"D\"\n[observe]\nlisten = \"\"\n").unwrap();
        let got = AppConfig::load(&p).unwrap();
        assert_eq!((got.blueprint.pause_flush_ms, got.blueprint.silence_timeout_ms), (99, AppConfig::default().blueprint.silence_timeout_ms));
        assert_eq!(got.providers["deepgram"].base_url, "https://api.deepgram.com/v1");
        assert_eq!(got.providers["deepgram"].api_key, "D");
        assert_eq!(got.remote.listen, "", "the old section name still works");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn the_old_guide_name_becomes_the_voice_module() {
        let cfg = AppConfig::from_toml("[context]\nsystem_instruction = \"Be kind.\\n@tts_guide\"\n[[context.variables]]\nname = \"tts_guide\"\nvalue = \"@tts.guide\"\n").unwrap();
        assert_eq!(cfg.context.system_instruction, "Be kind.\n@tts.guide\n\n@voice.guide");
        assert!(cfg.context.variables.is_empty());
        let values = cfg.module_values(None);
        assert!(values["tts"]["guide"].as_str().unwrap().contains("exactly as written"), "every module has a guide, with a default");
        assert!(values["tools"]["guide"].as_str().unwrap().contains("required argument"));
        // VESPER's notes for a model become that model's own guide, once.
        let model = cfg.tts.model.clone();
        let noted = cfg.with_model_notes(&[(model.clone(), "Use [happy].".into())]).expect("filled");
        assert_eq!(noted.module_values(None)["tts"]["guide"], "Use [happy].");
        let mut back = noted.clone();
        back.modules.get_mut("tts").unwrap().options.clear();
        assert!(back.with_model_notes(&[(model, "Use [happy].".into())]).is_none(), "put back to the default, it stays");
        assert!(values["voice"]["guide"].as_str().unwrap().contains("warm"));
        // A property of their own, per option.
        let mut own = cfg.clone();
        own.modules.get_mut("llm").unwrap().properties.push(vesper::context::config::PromptVariable { name: "max_words".into(), kind: "number".into(), value: "40".into() });
        assert_eq!(own.module_values(None)["llm"]["max_words"], 40.0);
        own.modules.get_mut("llm").unwrap().options.insert(own.llm.model.clone(), [("max_words".to_string(), "12".to_string())].into());
        assert_eq!(own.module_values(None)["llm"]["max_words"], 12.0);
        let voice = format!("{}|{}", own.tts.model, own.tts.voice);
        own.modules.get_mut("voice").unwrap().options.insert(voice, [("guide".to_string(), "VOICE".to_string())].into());
        assert_eq!(own.module_values(None)["voice"]["guide"], "VOICE", "the voice's own");
        own.validate().unwrap();
        own.modules.get_mut("llm").unwrap().properties.push(vesper::context::config::PromptVariable { name: "model".into(), ..Default::default() });
        assert!(own.validate().is_err(), "a built-in name is refused");
    }

    #[test]
    fn the_default_prompt_names_its_variables() {
        for name in ["@llm.guide", "@stt.guide", "@tts.guide", "@voice.guide", "{@flow ? @flow.guide :", "{@tools ? @tools.guide :", "@context"] {
            assert!(DEFAULT_SYSTEM_PROMPT.contains(name), "{name}");
        }
        AppConfig { vad: VadConfig { voiceprint: String::new(), ..VadConfig::default() }, ..AppConfig::default() }.validate().unwrap();
        // Each condition picks its branch: off, the else; on, the guide.
        let cfg = AppConfig::default();
        let mut ctx = cfg.context.clone();
        ctx.settings = cfg.module_values(None);
        let off = vesper::context::source::preview(&ctx, DEFAULT_SYSTEM_PROMPT).unwrap();
        assert!(off.contains("No call flow is running") && off.contains("You have no tools"), "{off}");
        ctx.settings["flow"] = serde_json::json!({ "name": "booking", "active": true, "guide": "FLOW GUIDE" });
        let on = vesper::context::source::preview(&ctx, DEFAULT_SYSTEM_PROMPT).unwrap();
        assert!(on.contains("FLOW GUIDE") && !on.contains("No call flow is running"), "{on}");
    }

    #[test]
    fn a_providers_added_models_are_kept_and_shown() {
        let cfg = AppConfig::default();
        let models = serde_json::json!([{ "id": "a/m", "kind": "llm", "name": "M", "first_ms": 200, "streamed": true, "live": false }]);
        let got = cfg.with_settings(&serde_json::json!({ "provider_edits": { "openrouter": { "models": models }, "nobody": { "models": [] } } })).unwrap();
        assert_eq!(got.providers["openrouter"].models[0].id, "a/m", "older fields are ignored");
        assert!(!got.providers.contains_key("nobody"), "a new one needs a URL");
        let shown = got.settings().unwrap();
        assert!(shown["providers"].as_array().unwrap().iter().any(|p| p["name"] == "openrouter" && p["models"][0]["first_ms"] == 200));
    }

    #[test]
    fn secrets_are_added_and_removed() {
        let mut cfg = AppConfig::default();
        cfg.providers.get_mut("fish").unwrap().api_key = "F".into();
        let edit = |name: &str, e: serde_json::Value| cfg.with_settings(&serde_json::json!({ "provider_edits": { name: e } }));
        let url = cfg.providers["openrouter"].base_url.clone();
        let second = edit("Work key", serde_json::json!({ "base_url": url, "api_key": "K" })).unwrap();
        let p = &second.providers["Work key"];
        assert_eq!((p.api_key.as_str(), p.api()), ("K", "openai"));
        assert_eq!(p.extra, cfg.providers["openrouter"].extra, "called the way OpenRouter is");
        assert!(second.settings().unwrap().to_string().contains("\"Work key\"") && !second.settings().unwrap()["providers"].to_string().contains("\"K\""), "the key stays out");
        let other = edit("Mine", serde_json::json!({ "base_url": "https://x.ai/v1", "api_key": "K" })).unwrap();
        assert!(other.providers["Mine"].extra.is_empty());
        assert!(edit("a|b", serde_json::json!({ "base_url": "https://x.ai/v1" })).is_err(), "names stay plain");
        assert!(edit("bad", serde_json::json!({ "base_url": "ftp://x" })).is_err());
        assert!(!second.with_settings(&serde_json::json!({ "provider_edits": { "Work key": { "remove": true } } })).unwrap().providers.contains_key("Work key"));
        assert!(edit("elevenlabs", serde_json::json!({ "remove": true })).unwrap().providers["elevenlabs"].api_key.is_empty(), "a built-in one stays, without its key");
        assert!(edit("fish", serde_json::json!({ "remove": true })).unwrap_err().to_string().contains("still in use"));
    }

    #[test]
    fn a_saved_key_never_follows_a_new_url() {
        let mut cfg = AppConfig::default();
        cfg.vad.voiceprint = String::new();
        cfg.providers.get_mut("fish").unwrap().api_key = "OLD".into();
        let edit = |e: serde_json::Value| cfg.with_settings(&serde_json::json!({ "provider_edits": { "fish": e, "nobody": e } })).unwrap().providers["fish"].clone();
        let url = cfg.providers["fish"].base_url.clone();
        assert_eq!(edit(serde_json::json!({ "base_url": url })).api_key, "OLD", "the same URL keeps it");
        assert_eq!(edit(serde_json::json!({ "api_key": " NEW " })).api_key, "NEW");
        let moved = edit(serde_json::json!({ "base_url": "https://elsewhere.example/v1" }));
        assert_eq!((moved.base_url.as_str(), moved.api_key.as_str()), ("https://elsewhere.example/v1", ""));
        assert_eq!(edit(serde_json::json!({ "base_url": "https://elsewhere.example/v1", "api_key": "MINE" })).api_key, "MINE");
        assert!(cfg.with_settings(&serde_json::json!({ "provider_edits": { "fish": { "base_url": "ftp://x" } } })).is_err());
    }

    #[test]
    fn the_example_flow_is_always_there_and_its_name_is_taken() {
        let example = vesper::conversation::EXAMPLE;
        let mut c = AppConfig::default();
        assert_eq!(c.flow(example).unwrap().name, example);
        assert!(c.flow("mine").is_none());
        c.flows.push(vesper::conversation::ConversationDef { name: "mine".into(), ..Default::default() });
        assert!(c.flow("mine").is_some(), "half-made flows are kept");
        c.flows.push(vesper::conversation::ConversationDef { name: example.into(), ..Default::default() });
        assert!(c.validate().unwrap_err().to_string().contains("two call flows"));
    }

    #[test]
    fn settings_never_show_or_change_secrets() {
        let mut cfg = AppConfig::default();
        cfg.providers.values_mut().for_each(|p| p.api_key = "SECRET-KEY".into());
        cfg.vad.voiceprint = String::new();
        cfg.tools.push(ToolSpec { name: "weather".into(), description: "Today's weather".into(), url: "https://example.com/w".into(), bearer_token: "SECRET-TOKEN".into(), ..Default::default() });
        let shown = cfg.settings().unwrap();
        let text = shown.to_string();
        assert!(!text.contains("SECRET") && !text.contains("voiceprint"), "{text}");
        assert_eq!(shown["providers"].as_array().unwrap().iter().find(|p| p["name"] == "fish").unwrap()["has_key"], true);
        assert_eq!(shown["tools"][0]["has_token"], true);
        assert_eq!(shown["defaults"]["llm"]["provider"], "openrouter", "resetting needs the code's values");
        assert!(shown["defaults"]["context"]["system_instruction"].as_str().unwrap().contains("@voice.guide"));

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

        let mut bad_name = sent.clone();
        bad_name["context"]["variables"] = serde_json::json!([{ "name": "tools", "value": "x" }]);
        assert!(cfg.with_settings(&bad_name).is_err(), "a built-in name is refused");

        sent["tools"][0]["parameters"] = "not json".into();
        assert!(cfg.with_settings(&sent).is_err(), "a bad tool is refused");
    }

    #[test]
    fn tools_saved_before_kinds_load_and_agents_keep_clear_of_tool_names() {
        let p = tmp("old-tools.toml");
        fs::write(&p, "[[tools]]\nname = \"weather\"\ndescription = \"Today's weather\"\nurl = \"https://example.com/w\"\nmethod = \"GET\"\n").unwrap();
        let mut cfg = AppConfig::load(&p).unwrap();
        let t = &cfg.tools[0];
        assert_eq!((t.kind.as_str(), t.enabled, t.method.as_str(), t.is_agent()), ("", true, "GET", false), "an HTTP tool, as before");
        cfg.validate().unwrap();

        // An agent tool keeps its kind.
        cfg.tools.push(ToolSpec { kind: "a2a".into(), name: "helper".into(), description: "Ask the helper agent".into(), url: "https://agent.example/a2a".into(), ..Default::default() });
        cfg.validate().unwrap();
        cfg.save(&p).unwrap();
        let text = fs::read_to_string(&p).unwrap();
        assert!(text.contains("kind = \"a2a\""), "{text}");
        assert_eq!(AppConfig::load(&p).unwrap(), cfg);
        let mut get = cfg.clone();
        get.tools[1].method = "GET".into();
        assert!(get.validate().unwrap_err().to_string().contains("POST"), "an agent is asked with POST");

        // Each agent VESPER may ask is the tool `ask_<name>`: no tool may have that name.
        cfg.interop.peers.push(AgentPeer { enabled: true, name: "travel".into(), url: "https://travel.example/a2a".into(), ..Default::default() });
        cfg.validate().unwrap();
        cfg.tools[0].name = "ask_travel".into();
        assert!(cfg.validate().unwrap_err().to_string().contains("`ask_travel`"));
        fs::remove_file(p).ok();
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

    /// Rules in order, a backup key, per-task System 1 models, an older
    /// agent's single models moved into rules.
    #[test]
    fn an_agents_rules_become_its_models_fallbacks_and_keys() {
        let mut c = AppConfig::default();
        c.providers.get_mut("gemini").unwrap().api_key = "MAIN".into();
        c.providers.get_mut("gemini").unwrap().keys = vec![ProviderKey { name: "backup".into(), key: "BACKUP".into() }];
        let rule = |p: &str, k: &str, m: &str, v: &str| Route { provider: p.into(), key: k.into(), model: m.into(), voice: v.into() };
        let mut a = c.first_agent();
        a.id = "a".into();
        a.routes = BTreeMap::from([
            ("llm".to_string(), vec![rule("gemini", "", "flash", ""), rule("gemini", "backup", "flash", ""), rule("openrouter", "", "deepseek", "")]),
            ("tts".to_string(), vec![rule("gemini", "", "gemini-3.8-flash-tts", "Kore")]),
            ("s1_answer".to_string(), vec![rule("openrouter", "", "small", "")]),
        ]);
        a.language = "as-IN, en-IN".into();
        c.agents = vec![a];
        c.validate().unwrap();
        let (run, _) = c.for_agent(Some("a")).unwrap();
        assert_eq!((run.llm.provider.as_str(), run.llm.model.as_str()), ("gemini", "flash"));
        assert_eq!(run.llm.fallbacks.iter().map(|f| f.provider.as_str()).collect::<Vec<_>>(), ["gemini#backup", "openrouter"]);
        assert_eq!(run.providers["gemini#backup"].api_key, "BACKUP", "the backup key, on a copy of the provider");
        assert_eq!((run.tts.voice.as_str(), run.stt.language.as_str()), ("Kore", "as-IN, en-IN"));
        assert_eq!((run.judge.answer.len(), run.judge.resume.len()), (1, 0), "a saved answer on its own model; a paused one as at each pause");
        // A voice rule without a voice is refused; so is a key the provider lacks.
        let mut bad = c.clone();
        bad.agents[0].routes.insert("tts".into(), vec![rule("gemini", "", "gemini-3.8-flash-tts", "")]);
        assert!(bad.validate().is_err());
        bad.agents[0].routes.insert("tts".into(), vec![rule("gemini", "nope", "gemini-3.8-flash-tts", "Kore")]);
        assert!(bad.validate().is_err());
        // An older agent's single model is its first rule.
        let mut old = c.clone();
        old.agents[0].routes.clear();
        old.agents[0].stt = rule("deepgram", "", "nova-3", "");
        assert_eq!(old.agents()[0].routes["stt"], vec![rule("deepgram", "", "nova-3", "")]);
    }

    /// A voice's details fill @voice.name and the like; a property may name
    /// them; a tool property is filled for every tool and joined.
    #[test]
    fn module_properties_name_the_built_ins_and_join_over_tools() {
        let mut c = AppConfig::default();
        c.tts.provider = "gemini".into();
        c.tts.voice = "kore".into();
        c.voice_info.insert("gemini|kore".into(), VoiceInfo { name: "Kore".into(), gender: "female".into(), ..Default::default() });
        c.modules.get_mut("voice").unwrap().properties[0].value = "You speak as @voice.name, a @voice.gender voice.".into();
        let tool = |name: &str, about: &str| vesper::traits::ToolSpec { name: name.into(), description: about.into(), enabled: true, ..serde_json::from_value(serde_json::json!({})).unwrap() };
        c.tools = vec![tool("weather", "Today's weather"), tool("crm", "Customer records")];
        let tools = c.modules.get_mut("tools").unwrap();
        tools.properties.push(vesper::context::config::PromptVariable { name: "when".into(), kind: "text".into(), value: "- @tools.name: @tools.description".into() });
        tools.options.insert("crm".into(), BTreeMap::from([("when".to_string(), "- crm only for callers who give an order number".to_string())]));
        let values = c.module_values(None);
        assert_eq!((values["voice"]["name"].as_str(), values["voice"]["gender"].as_str()), (Some("Kore"), Some("female")));
        assert_eq!(values["tools"]["when"], "- weather: Today's weather\n- crm only for callers who give an order number");
        let mut ctx = c.context.clone();
        ctx.settings = values;
        assert_eq!(vesper::context::source::preview(&ctx, "@voice.guide").unwrap(), "You speak as Kore, a female voice.");
    }

    /// A call speaks the fillers of the voice it speaks in.
    #[test]
    fn the_fillers_are_the_speaking_voices_own() {
        let mut c = AppConfig::default();
        let mut a = c.first_agent();
        a.routes.insert("tts".into(), vec![Route { provider: "gemini".into(), model: "gemini-3.8-flash-tts".into(), voice: "kore".into(), ..Route::default() }]);
        c.agents = vec![a];
        assert_eq!(c.for_agent(None).unwrap().0.judge.fillers, c.judge.fillers, "none of its own: the account's");
        c.voice_info.insert("gemini|kore".into(), VoiceInfo { name: "Kore".into(), fillers: vec!["Haan.".into(), "Mm-hmm.".into()], nudges: vec!["Aru?".into()], ..Default::default() });
        let run = c.for_agent(None).unwrap().0;
        assert_eq!(run.judge.fillers, [c.judge.fillers.clone(), vec!["Haan.".to_string()]].concat(), "the account's, then its own (once)");
        assert_eq!(run.judge.nudges.last().map(String::as_str), Some("Aru?"));
        assert_eq!(run.judge.repairs, c.judge.repairs);
    }
}
