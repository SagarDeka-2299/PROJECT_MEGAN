//! The CLI's configuration: one TOML file, every provider fillable once, the
//! active one per slot picked by `backend = "..."` (keys of inactive providers
//! persist). Everything about *what is valid* lives here — the TUI only edits.
//!
//! ```toml
//! [blueprint]  # vesper::Spec — pipeline timing, queues, deadlines, retries
//! [memory]     # vesper::memory::EngramConfig — system_instruction is THE system prompt
//! [llm]        # backend, fallbacks, summarizer + per-provider blocks
//! [stt] [tts] [vad] [audio_turn_detector] [text_turn_detector]
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use vesper::memory::EngramConfig;
use vesper::Spec;

/// Voice id meaning "clone / use the file at `voice_example_path`".
pub const CUSTOM_VOICE: &str = "custom";

const AUDIO_EXTS: &[&str] = &["wav", "mp3", "flac", "m4a", "ogg", "opus", "aac", "aiff"];

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    pub blueprint: Spec,
    pub memory: EngramConfig,
    pub vad: VadConfig,
    pub stt: SttConfig,
    pub tts: TtsConfig,
    pub llm: LlmConfig,
    pub audio_turn_detector: TurnDetectorConfig,
    pub text_turn_detector: TurnDetectorConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            blueprint: Spec::default(),
            memory: EngramConfig::default(),
            vad: VadConfig::default(),
            stt: SttConfig::default(),
            tts: TtsConfig::default(),
            llm: LlmConfig::default(),
            audio_turn_detector: TurnDetectorConfig::new("smartv3"),
            text_turn_detector: TurnDetectorConfig::new("livekit"),
        }
    }
}

// ── Slots + the feature-aware backend catalog ────────────────────────────────

/// One pluggable slot of the pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Stt,
    Tts,
    Llm,
    Vad,
    AudioTurn,
    TextTurn,
}

impl Slot {
    pub const ALL: [Slot; 6] = [Slot::Stt, Slot::Tts, Slot::Llm, Slot::Vad, Slot::AudioTurn, Slot::TextTurn];

    pub fn title(self) -> &'static str {
        match self {
            Slot::Stt => "STT  (Speech → Text)",
            Slot::Tts => "TTS  (Text → Speech)",
            Slot::Llm => "LLM  (Brain)",
            Slot::Vad => "VAD  (Voice activity)",
            Slot::AudioTurn => "Audio turn detection",
            Slot::TextTurn => "Text turn detection",
        }
    }

    /// Backends compiled into this binary, in display order. The same list the
    /// factory can build — nothing is offered that would fail as "not compiled".
    pub fn backends(self) -> Vec<&'static str> {
        let all: &[(&str, bool)] = match self {
            Slot::Stt => &[("whisper", cfg!(feature = "whisper")), ("sensevoice", cfg!(feature = "sensevoice")), ("deepgram", true)],
            Slot::Tts => &[
                ("supertonic", cfg!(feature = "supertonic")),
                ("kokoro", cfg!(feature = "kokoro")),
                ("deepgram", true),
                ("elevenlabs", true),
            ],
            Slot::Llm => &[("local", cfg!(feature = "local-llm")), ("openai", true), ("gemini", true)],
            Slot::Vad => &[("silero", cfg!(feature = "silero")), ("earshot", cfg!(feature = "earshot")), ("energy", true)],
            Slot::AudioTurn => &[("off", true), ("smartv3", cfg!(feature = "smartv3"))],
            Slot::TextTurn => &[("off", true), ("livekit", cfg!(feature = "livekit-turn"))],
        };
        all.iter().filter(|(_, on)| *on).map(|(n, _)| *n).collect()
    }
}

impl AppConfig {
    pub fn backend(&self, slot: Slot) -> &str {
        match slot {
            Slot::Stt => &self.stt.backend,
            Slot::Tts => &self.tts.backend,
            Slot::Llm => &self.llm.backend,
            Slot::Vad => &self.vad.backend,
            Slot::AudioTurn => &self.audio_turn_detector.backend,
            Slot::TextTurn => &self.text_turn_detector.backend,
        }
    }

    pub fn set_backend(&mut self, slot: Slot, name: &str) {
        let target = match slot {
            Slot::Stt => &mut self.stt.backend,
            Slot::Tts => &mut self.tts.backend,
            Slot::Llm => &mut self.llm.backend,
            Slot::Vad => &mut self.vad.backend,
            Slot::AudioTurn => &mut self.audio_turn_detector.backend,
            Slot::TextTurn => &mut self.text_turn_detector.backend,
        };
        *target = name.to_string();
    }

    fn fallbacks(&self, slot: Slot) -> &[String] {
        match slot {
            Slot::Stt => &self.stt.fallbacks,
            Slot::Tts => &self.tts.fallbacks,
            Slot::Llm => &self.llm.fallbacks,
            _ => &[],
        }
    }

    /// Create the provider block for `name` with defaults if it's missing.
    pub fn ensure_block(&mut self, slot: Slot, name: &str) {
        fn init<T: Default>(o: &mut Option<T>) {
            o.get_or_insert_with(T::default);
        }
        match (slot, name) {
            (Slot::Stt, "deepgram") => init(&mut self.stt.deepgram),
            (Slot::Stt, "sensevoice") => init(&mut self.stt.sensevoice),
            (Slot::Stt, "whisper") => init(&mut self.stt.whisper),
            (Slot::Tts, "deepgram") => init(&mut self.tts.deepgram),
            (Slot::Tts, "elevenlabs") => init(&mut self.tts.elevenlabs),
            (Slot::Tts, "supertonic") => init(&mut self.tts.supertonic),
            (Slot::Tts, "kokoro") => init(&mut self.tts.kokoro),
            (Slot::Llm, "local") => init(&mut self.llm.local),
            (Slot::Llm, "openai") => init(&mut self.llm.openai),
            (Slot::Llm, "gemini") => init(&mut self.llm.gemini),
            (Slot::Vad, "earshot") => init(&mut self.vad.earshot),
            (Slot::Vad, "silero") => init(&mut self.vad.silero),
            _ => {}
        }
    }

    // ── Validation ──────────────────────────────────────────────────────────

    /// Everything a call needs, checked before any model is loaded.
    pub fn validate(&self) -> anyhow::Result<()> {
        self.blueprint.validate()?;
        self.memory.validate()?;
        for slot in Slot::ALL {
            self.validate_backend(slot, self.backend(slot)).map_err(|e| anyhow::anyhow!("{}: {e}", slot.title()))?;
            for fb in self.fallbacks(slot) {
                anyhow::ensure!(fb != self.backend(slot), "{}: fallback `{fb}` is also the primary", slot.title());
                self.validate_backend(slot, fb).map_err(|e| anyhow::anyhow!("{} fallback: {e}", slot.title()))?;
            }
        }
        if !self.llm.summarizer.is_empty() {
            self.validate_backend(Slot::Llm, &self.llm.summarizer).map_err(|e| anyhow::anyhow!("llm.summarizer: {e}"))?;
        }
        Ok(())
    }

    /// Can `backend` be activated in `slot` with the current settings?
    pub fn validate_backend(&self, slot: Slot, backend: &str) -> Result<(), String> {
        if !slot.backends().contains(&backend) {
            return Err(format!(
                "`{backend}` is not available in this build (choose from: {})",
                slot.backends().join(", ")
            ));
        }
        let key = |k: Option<&str>, who: &str| match k {
            Some(k) if !k.trim().is_empty() => Ok(()),
            _ => Err(format!("{who} needs an api_key")),
        };
        match (slot, backend) {
            (Slot::Stt, "deepgram") => key(self.stt.deepgram.as_ref().map(|d| d.api_key.as_str()), "Deepgram STT"),
            (Slot::Tts, "deepgram") => key(self.tts.deepgram.as_ref().map(|d| d.api_key.as_str()), "Deepgram TTS"),
            (Slot::Llm, "openai") => {
                // Keyless local gateways (Ollama, vLLM) are fine; just need a model.
                let o = self.llm.openai.as_ref().ok_or("OpenAI-compatible block missing")?;
                if o.model.trim().is_empty() {
                    return Err("OpenAI-compatible LLM needs a model".into());
                }
                Ok(())
            }
            (Slot::Llm, "gemini") => key(self.llm.gemini.as_ref().map(|g| g.api_key.as_str()), "Gemini"),
            (Slot::Tts, "elevenlabs") => {
                let e = self.tts.elevenlabs.as_ref().ok_or("ElevenLabs block missing")?;
                key(Some(&e.api_key), "ElevenLabs")?;
                if e.voice == CUSTOM_VOICE {
                    check_voice_file(&e.voice_example_path, "an audio sample", AUDIO_EXTS)?;
                }
                Ok(())
            }
            (Slot::Tts, "supertonic") => {
                let s = self.tts.supertonic.as_ref().ok_or("Supertonic block missing")?;
                if s.voice == CUSTOM_VOICE {
                    // Upstream ships no voice encoder: only style descriptors work.
                    check_voice_file(&s.voice_example_path, "a voice_styles/*.json descriptor", &["json"])?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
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

fn check_voice_file(path: &str, what: &str, exts: &[&str]) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err(format!("voice 'custom' needs {what} — set voice_example_path or pick a preset"));
    }
    let p = vesper::model_path::expand_tilde(path.trim());
    if !p.is_file() {
        return Err(format!("voice_example_path does not exist: {}", p.display()));
    }
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or_default().to_ascii_lowercase();
    if !exts.contains(&ext.as_str()) {
        return Err(format!("voice 'custom' needs {what} (got .{ext})"));
    }
    Ok(())
}

// ── VAD ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VadConfig {
    /// `silero` (default) | `earshot` | `energy` (RMS threshold, no model).
    pub backend: String,
    pub energy_threshold: f32,
    pub earshot: Option<ThresholdConfig>,
    pub silero: Option<SileroConfig>,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self { backend: "silero".into(), energy_threshold: 0.01, earshot: None, silero: Some(SileroConfig::default()) }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ThresholdConfig {
    pub threshold: f32,
}

impl Default for ThresholdConfig {
    fn default() -> Self {
        Self { threshold: 0.5 }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SileroConfig {
    pub threshold: f32,
    pub num_threads: u32,
}

impl Default for SileroConfig {
    fn default() -> Self {
        Self { threshold: 0.5, num_threads: 1 }
    }
}

// ── STT ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SttConfig {
    /// `whisper` (default) | `sensevoice` | `deepgram`.
    pub backend: String,
    /// Tried in order when the primary fails (e.g. `["deepgram"]`).
    pub fallbacks: Vec<String>,
    pub deepgram: Option<stt_deepgram::DeepgramSttBackendConfig>,
    pub sensevoice: Option<SensevoiceConfig>,
    pub whisper: Option<WhisperConfig>,
}

impl Default for SttConfig {
    fn default() -> Self {
        Self { backend: "whisper".into(), fallbacks: vec![], deepgram: None, sensevoice: None, whisper: Some(WhisperConfig::default()) }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SensevoiceConfig {
    /// Model / tokens overrides; empty = the build-provisioned files.
    pub model: String,
    pub tokens: String,
    pub num_threads: u32,
    /// `auto` | `zh` | `en` | `yue` | `ja` | `ko`.
    pub language: String,
    pub use_itn: bool,
}

impl Default for SensevoiceConfig {
    fn default() -> Self {
        Self { model: String::new(), tokens: String::new(), num_threads: 2, language: "auto".into(), use_itn: true }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WhisperConfig {
    /// GGML override; empty = the build-provisioned whisper-small.
    pub model: String,
    /// 0 = whisper.cpp default.
    pub num_threads: u32,
    /// ISO-639-1 code; empty = auto-detect.
    pub language: String,
    pub translate: bool,
    /// Use Metal/CUDA when compiled in (whisper.cpp falls back to CPU).
    pub use_gpu: bool,
}

impl Default for WhisperConfig {
    fn default() -> Self {
        Self { model: String::new(), num_threads: 0, language: "en".into(), translate: false, use_gpu: true }
    }
}

// ── TTS ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TtsConfig {
    /// `supertonic` (default) | `kokoro` | `deepgram` | `elevenlabs`.
    pub backend: String,
    pub fallbacks: Vec<String>,
    pub deepgram: Option<DeepgramTtsConfig>,
    pub elevenlabs: Option<ElevenLabsConfig>,
    pub supertonic: Option<SupertonicConfig>,
    pub kokoro: Option<KokoroConfig>,
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            backend: "supertonic".into(),
            fallbacks: vec![],
            deepgram: None,
            elevenlabs: None,
            supertonic: Some(SupertonicConfig::default()),
            kokoro: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeepgramTtsConfig {
    pub api_key: String,
    /// Aura voice id (e.g. `aura-asteria-en`).
    pub voice: String,
    /// 16000 / 22050 / 24000 / 32000 / 48000.
    pub sample_rate: u32,
}

impl Default for DeepgramTtsConfig {
    fn default() -> Self {
        Self { api_key: String::new(), voice: "aura-asteria-en".into(), sample_rate: 24_000 }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ElevenLabsConfig {
    pub api_key: String,
    /// Preset voice id, or `custom` to clone `voice_example_path` (cached by hash).
    pub voice: String,
    pub voice_example_path: String,
    pub voice_prompt: String,
    pub model_id: String,
}

impl Default for ElevenLabsConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            voice: "21m00Tcm4TlvDq8ikWAM".into(), // Rachel
            voice_example_path: String::new(),
            voice_prompt: String::new(),
            model_id: "eleven_flash_v2_5".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SupertonicConfig {
    /// `F1`…`F2`, `M1`…`M4`, or `custom` (a `voice_styles/*.json` at `voice_example_path`).
    pub voice: String,
    pub voice_example_path: String,
    /// Playback speed (upstream default 1.05).
    pub speed: f32,
}

impl Default for SupertonicConfig {
    fn default() -> Self {
        Self { voice: "F1".into(), voice_example_path: String::new(), speed: 1.05 }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct KokoroConfig {
    /// One of the 54 preset voices (e.g. `af_heart`).
    pub voice: String,
    /// Upstream phonemizer language code (`a` American English, `b` British, …).
    pub lang: String,
    pub speed: f32,
}

impl Default for KokoroConfig {
    fn default() -> Self {
        Self { voice: "af_heart".into(), lang: "a".into(), speed: 1.0 }
    }
}

// ── LLM ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmConfig {
    /// `local` (default, on-device Gemma) | `openai` (any OpenAI-compatible
    /// gateway: OpenAI, OpenRouter, Groq, Ollama…) | `gemini`.
    pub backend: String,
    pub fallbacks: Vec<String>,
    /// Backend used for memory summarisation; empty = the conversation LLM.
    pub summarizer: String,
    pub local: Option<LocalLlmConfig>,
    pub openai: Option<llm_openai::OpenAiBackendConfig>,
    pub gemini: Option<GeminiConfig>,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            backend: "local".into(),
            fallbacks: vec![],
            summarizer: String::new(),
            local: Some(LocalLlmConfig::default()),
            openai: None,
            gemini: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LocalLlmConfig {
    /// GGUF override; empty = the build-provisioned model.
    pub model_path: String,
    pub n_ctx: u32,
    pub max_tokens: i32,
    pub n_gpu_layers: u32,
}

impl Default for LocalLlmConfig {
    fn default() -> Self {
        Self { model_path: String::new(), n_ctx: 4096, max_tokens: 512, n_gpu_layers: 999 }
    }
}

/// Gemini through its OpenAI-compatible endpoint (mapped onto `llm-openai`).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeminiConfig {
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
}

impl Default for GeminiConfig {
    fn default() -> Self {
        let g = llm_openai::OpenAiBackendConfig::gemini();
        Self { api_key: String::new(), model: g.model, temperature: g.temperature }
    }
}

// ── Turn detectors ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TurnDetectorConfig {
    /// `off`, or the detector name (`smartv3` / `livekit`).
    pub backend: String,
    /// Model override; empty = the build-provisioned files.
    pub model: String,
    pub num_threads: u32,
}

impl TurnDetectorConfig {
    fn new(backend: &str) -> Self {
        Self { backend: backend.into(), model: String::new(), num_threads: 1 }
    }
}

impl Default for TurnDetectorConfig {
    fn default() -> Self {
        Self::new("off")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("vesper-cfg-test-{}-{name}", std::process::id()))
    }

    #[test]
    fn default_roundtrips_and_validates_for_this_build() {
        let cfg = AppConfig::default();
        let back: AppConfig = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert_eq!(back, cfg);
        for slot in Slot::ALL {
            // Every default backend is compiled into the default build.
            if cfg!(all(feature = "silero", feature = "whisper", feature = "supertonic", feature = "local-llm")) {
                assert!(slot.backends().contains(&cfg.backend(slot)), "{slot:?}");
            }
        }
    }

    #[test]
    fn a_broken_file_is_an_error_and_is_left_untouched() {
        let p = tmp("broken.toml");
        fs::write(&p, "[llm]\nbackend = \"openai\"\ntypo_field = 1\n").unwrap();
        assert!(AppConfig::load(&p).is_err(), "unknown fields must not be silently ignored");
        assert!(fs::read_to_string(&p).unwrap().contains("typo_field"));
        fs::remove_file(p).ok();
    }

    #[test]
    fn missing_file_is_defaults_and_save_is_atomic() {
        let p = tmp("fresh.toml");
        assert_eq!(AppConfig::load(&p).unwrap(), AppConfig::default());
        let mut cfg = AppConfig::default();
        cfg.memory.system_instruction = "Be brief.".into();
        cfg.save(&p).unwrap();
        assert_eq!(AppConfig::load(&p).unwrap(), cfg);
        assert!(!p.with_extension("toml.tmp").exists());
        fs::remove_file(p).ok();
    }

    #[test]
    fn the_shipped_example_matches_the_schema() {
        let example = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.example.toml");
        let cfg = AppConfig::load(Path::new(example)).expect("config.example.toml must parse");
        cfg.blueprint.validate().unwrap();
        cfg.memory.validate().unwrap();
    }

    #[test]
    fn cloud_backends_need_keys_and_fallbacks_are_checked() {
        let mut cfg = AppConfig::default();
        cfg.ensure_block(Slot::Llm, "gemini");
        assert!(cfg.validate_backend(Slot::Llm, "gemini").is_err());
        cfg.llm.gemini.as_mut().unwrap().api_key = "k".into();
        assert!(cfg.validate_backend(Slot::Llm, "gemini").is_ok());
        cfg.llm.fallbacks = vec![cfg.llm.backend.clone()];
        assert!(cfg.validate().is_err(), "a fallback equal to the primary is rejected");
        assert!(cfg.validate_backend(Slot::Llm, "not-a-backend").is_err());
    }
}
