//! The CLI's configuration: one TOML file. Everything about *what is valid*
//! lives here — the TUI only edits.
//!
//! Silero is the only embedded model (VAD). Every other task speaks the
//! OpenAI-compatible API, so a task is just *provider + model + options*:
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
use vesper::Spec;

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
    pub observe: ObserveConfig,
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

/// Stream live calls to other platforms (see `vesper-observe`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ObserveConfig {
    /// WebSocket address, e.g. `127.0.0.1:7878`; empty = off.
    pub listen: String,
    /// Also accept commands (interrupt, insert event / speech / sound).
    pub control: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        let providers = [
            ("openai", "https://api.openai.com/v1"),
            ("groq", "https://api.groq.com/openai/v1"),
            ("openrouter", "https://openrouter.ai/api/v1"),
            ("gemini", "https://generativelanguage.googleapis.com/v1beta/openai"),
            ("together", "https://api.together.xyz/v1"),
            ("local", "http://localhost:8000/v1"),
        ]
        .into_iter()
        .map(|(name, url)| (name.to_string(), Provider { base_url: url.into(), api_key: String::new() }))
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
            observe: ObserveConfig::default(),
        }
    }
}

/// One OpenAI-compatible endpoint.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Provider {
    pub base_url: String,
    /// May stay empty for keyless self-hosted servers.
    pub api_key: String,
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
}

impl Default for VadConfig {
    fn default() -> Self {
        Self { backend: "silero".into(), threshold: 0.5, num_threads: 1, energy_threshold: 0.01 }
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
    /// Backchannels played mid-turn, voiced once at call start (empty = none).
    pub fillers: Vec<String>,
}

impl Default for JudgeTask {
    fn default() -> Self {
        Self { enabled: true, provider: "openai".into(), model: "gpt-4o-mini".into(), fillers: openai_compat::default_fillers() }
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
    pub fallbacks: Vec<Route>,
}

impl Default for TtsTask {
    fn default() -> Self {
        Self { provider: "openai".into(), model: "gpt-4o-mini-tts".into(), voice: "alloy".into(), speed: 1.0, sample_rate: 24_000, fallbacks: vec![] }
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
        self.blueprint.validate()?;
        self.context.validate()?;
        anyhow::ensure!(matches!(self.vad.backend.as_str(), "silero" | "energy"), "vad.backend must be `silero` or `energy`");
        for (name, p) in &self.providers {
            anyhow::ensure!(!p.base_url.trim().is_empty(), "provider `{name}` has an empty base_url");
        }
        let route = |task: &str, provider: &str, model: &str| -> anyhow::Result<()> {
            self.provider(provider).with_context(|| task.to_string())?;
            anyhow::ensure!(!model.trim().is_empty(), "{task}: model is empty");
            Ok(())
        };
        route("stt", &self.stt.provider, &self.stt.model)?;
        route("llm", &self.llm.provider, &self.llm.model)?;
        route("tts", &self.tts.provider, &self.tts.model)?;
        anyhow::ensure!(!self.tts.voice.trim().is_empty(), "tts: voice is empty");
        anyhow::ensure!(self.tts.sample_rate >= 8_000, "tts: sample_rate must be >= 8000");
        if self.judge.enabled {
            route("judge", &self.judge.provider, &self.judge.model)?;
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
