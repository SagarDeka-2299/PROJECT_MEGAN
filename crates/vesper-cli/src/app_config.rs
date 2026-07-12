//! TUI-friendly config — every provider can be filled in once and the active
//! one is selected via the `backend = "..."` field. Switching providers in the
//! TUI is therefore one mutation; keys for inactive providers persist on disk.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use vesper::Spec;

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct AppConfig {
    #[serde(default)]
    pub blueprint: Spec,
    #[serde(default)]
    pub session: SessionConfig,
    #[serde(default)]
    pub vad: VadConfig,
    #[serde(default)]
    pub stt: SttConfig,
    #[serde(default)]
    pub tts: TtsConfig,
    #[serde(default)]
    pub llm: LlmConfig,
    #[serde(default)]
    pub audio_turn_detector: AudioTurnDetectorConfig,
    #[serde(default)]
    pub text_turn_detector: TextTurnDetectorConfig,
}

/// Per-session knobs that layer on top of the LLM provider's `system_prompt`.
/// The session_instruction text is rendered into a `<session_instruction>`
/// XML section by [`vesper`]'s Engram before every LLM turn.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SessionConfig {
    /// Optional overlay instruction for the current call only. Empty by
    /// default — the LLM's `system_prompt` then carries the entire
    /// instruction load.
    pub session_instruction: String,
}

impl AppConfig {
    pub fn from_toml_path(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();
        let raw = fs::read_to_string(path)
            .with_context(|| format!("reading config file `{}`", path.display()))?;
        let parsed: Self = toml::from_str(&raw)
            .with_context(|| format!("parsing config file `{}`", path.display()))?;
        Ok(parsed)
    }

    pub fn save_toml(&self, path: impl AsRef<Path>) -> anyhow::Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).ok();
        }
        let serialized = toml::to_string_pretty(self).context("serialising config")?;
        fs::write(path, serialized).with_context(|| format!("writing config `{}`", path.display()))?;
        Ok(())
    }

    /// Resolve the config path. Order: explicit `VESPER_CONFIG` env var → CWD
    /// `config.toml` → `~/.config/vesper/config.toml`.
    pub fn default_path() -> PathBuf {
        if let Ok(p) = std::env::var("VESPER_CONFIG") {
            return PathBuf::from(p);
        }
        let cwd = std::env::current_dir()
            .map(|p| p.join("config.toml"))
            .ok();
        if let Some(p) = cwd.as_ref() {
            if p.exists() {
                return p.clone();
            }
        }
        if let Some(home) = dirs::config_dir() {
            return home.join("vesper").join("config.toml");
        }
        cwd.unwrap_or_else(|| PathBuf::from("config.toml"))
    }
}

// ── Spec (re-export) needs Serialize for save_toml ────────────────
//
// `vesper::Spec` only derives Deserialize today. Rather than
// touch the library crate, we keep a private serialisable mirror and convert.
// Actually — the easiest path is to add Serialize there too, which is harmless.

// ── VAD ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct VadConfig {
    pub backend: String,
    pub stub: StubVadConfig,
    #[serde(default)]
    pub earshot: Option<EarshotConfigShadow>,
    #[serde(default)]
    pub silero: Option<SileroConfigShadow>,
}

impl Default for VadConfig {
    fn default() -> Self {
        // Local-first: Silero ONNX VAD by default (model auto-fetched to cache on
        // first run). Switch to "earshot" (pure-Rust, no model) or "stub" via config.
        Self {
            backend: "silero".into(),
            stub: StubVadConfig::default(),
            earshot: None,
            silero: Some(SileroConfigShadow::default()),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct StubVadConfig {
    pub threshold: f32,
}
impl Default for StubVadConfig { fn default() -> Self { Self { threshold: 0.005 } } }

/// Shadow types for the optional local-VAD configs. Carrying the raw struct
/// would require feature gating in serde derive — instead we keep a friendly
/// generic shape here and only the factory pulls real types when the feature
/// is enabled.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct EarshotConfigShadow {
    pub threshold: f32,
}

impl Default for EarshotConfigShadow {
    fn default() -> Self { Self { threshold: 0.5 } }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct SileroConfigShadow {
    pub threshold: f32,
    pub sample_rate: u32,
    pub num_threads: usize,
}

impl Default for SileroConfigShadow {
    fn default() -> Self {
        Self { threshold: 0.5, sample_rate: 16_000, num_threads: 1 }
    }
}

// ── STT ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct SttConfig {
    pub backend: String,
    pub deepgram: Option<stt_deepgram::DeepgramSttBackendConfig>,
    #[serde(default)]
    pub sensevoice: Option<SensevoiceConfigShadow>,
    #[serde(default)]
    pub whisper: Option<WhisperConfigShadow>,
}

impl Default for SttConfig {
    fn default() -> Self {
        // Local-first: Whisper (whisper.cpp) by default; model auto-fetched on first
        // run. Switch backend to "deepgram" (cloud) at runtime — no recompile.
        Self {
            backend: "whisper".into(),
            deepgram: None,
            sensevoice: None,
            whisper: Some(WhisperConfigShadow::default()),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct SensevoiceConfigShadow {
    pub model: String,
    pub tokens: String,
    pub num_threads: usize,
    pub language: String,
    pub use_itn: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct WhisperConfigShadow {
    pub model: String,
    pub num_threads: usize,
    pub language: Option<String>,
    pub translate: bool,
    /// Offload Whisper inference to the GPU (Metal/CUDA) when compiled in;
    /// whisper.cpp falls back to CPU automatically. Default `true`.
    pub use_gpu: bool,
}

impl Default for WhisperConfigShadow {
    fn default() -> Self {
        Self {
            model: String::new(),
            num_threads: 0,
            language: None,
            translate: false,
            use_gpu: true,
        }
    }
}

// ── TTS ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct TtsConfig {
    pub backend: String,
    pub deepgram: Option<DeepgramTtsConfigShadow>,
    pub elevenlabs: Option<ElevenLabsConfigShadow>,
    #[serde(default)]
    pub supertonic: Option<SupertonicConfigShadow>,
    #[serde(default)]
    pub kokoro: Option<KokoroConfigShadow>,
}

impl Default for TtsConfig {
    fn default() -> Self {
        // Local-first: Supertonic ONNX TTS by default; models auto-fetched on first
        // run. Switch backend to "deepgram"/"elevenlabs" (cloud) at runtime.
        Self {
            backend: "supertonic".into(),
            deepgram: None,
            elevenlabs: None,
            supertonic: Some(SupertonicConfigShadow::default()),
            kokoro: None,
        }
    }
}

/// Deepgram Aura — preset-only TTS.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct DeepgramTtsConfigShadow {
    pub api_key: String,
    /// Aura voice id (e.g. `"aura-asteria-en"`). Legacy `model` is accepted.
    #[serde(alias = "model")]
    pub voice: String,
}

impl Default for DeepgramTtsConfigShadow {
    fn default() -> Self {
        Self { api_key: String::new(), voice: "aura-asteria-en".into() }
    }
}

/// ElevenLabs — supports both preset voice ids AND on-the-fly cloning from a
/// raw audio example. `voice == "custom"` activates the cloning path; the
/// adapter uploads the file at `voice_example_path` once and caches the
/// returned `voice_id` by audio SHA-256.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ElevenLabsConfigShadow {
    pub api_key: String,
    /// Preset voice id OR the literal `"custom"`. Legacy `voice_id` is accepted.
    #[serde(alias = "voice_id")]
    pub voice: String,
    /// Only read when `voice == "custom"` — path to an audio file (.wav/.mp3/…).
    pub voice_example_path: String,
    /// Optional short description / transcript hint for the cloned voice.
    pub voice_prompt: String,
}

impl Default for ElevenLabsConfigShadow {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            voice: "21m00Tcm4TlvDq8ikWAM".into(), // Rachel
            voice_example_path: String::new(),
            voice_prompt: String::new(),
        }
    }
}

/// Voice-cloning TTS — picks one of the bundled `voice_styles/*.json`
/// presets, or a user-supplied `.json` style descriptor via `"custom"`.
/// Raw audio is rejected by `validate_activate` (no upstream encoder yet).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct SupertonicConfigShadow {
    /// `"F1"` | `"F2"` | `"M1"` … `"M4"` OR the literal `"custom"`.
    pub voice: String,
    /// Only read when `voice == "custom"` — must be a `voice_styles/*.json`.
    pub voice_example_path: String,
    pub voice_prompt: String,
    /// Playback speed scale; upstream default 1.05.
    pub speed: f32,
}

impl Default for SupertonicConfigShadow {
    fn default() -> Self {
        Self {
            voice: "F1".into(),
            voice_example_path: String::new(),
            voice_prompt: String::new(),
            speed: 1.05,
        }
    }
}

/// Kokoro-82M preset-voice TTS.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct KokoroConfigShadow {
    /// One of the 54 preset voices (e.g. `"af_heart"`).
    pub voice: String,
    /// Single-char language code per upstream phonemizer (`"a"`, `"b"`, ...).
    pub lang: String,
    pub speed: f32,
}

impl Default for KokoroConfigShadow {
    fn default() -> Self {
        Self { voice: "af_heart".into(), lang: "a".into(), speed: 1.0 }
    }
}

// ── LLM ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct LlmConfig {
    pub backend: String,
    pub openai: Option<llm_openai::OpenAiBackendConfig>,
    pub gemini: Option<llm_gemini::GeminiBackendConfig>,
    #[serde(default)]
    pub local: Option<LocalLlmConfigShadow>,
}

impl Default for LlmConfig {
    fn default() -> Self {
        // Local-first: on-device Gemma 4 by default; switch to "openai"/"gemini"
        // (cloud) at runtime via config — no recompile.
        Self {
            backend: "local".into(),
            openai: None,
            gemini: None,
            local: None,
        }
    }
}

/// Shadow of `llm_local::LocalLlmConfig` (kept feature-agnostic in the config
/// layer; the factory maps it into the real type when `local-llm` is built).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct LocalLlmConfigShadow {
    /// Explicit GGUF path override. Empty → resolve the build-provisioned model.
    pub model_path: String,
    pub n_ctx: u32,
    pub max_tokens: i32,
    pub n_gpu_layers: u32,
}

impl Default for LocalLlmConfigShadow {
    fn default() -> Self {
        Self { model_path: String::new(), n_ctx: 4096, max_tokens: 512, n_gpu_layers: 999 }
    }
}

// ── Turn detectors ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct AudioTurnDetectorConfig {
    pub backend: String,
    pub model: String,
    pub num_threads: usize,
}
impl Default for AudioTurnDetectorConfig {
    fn default() -> Self {
        // Local-first audio end-of-turn: Smart-Turn-v3 (model auto-fetched on first run).
        Self { backend: "smartv3".into(), model: String::new(), num_threads: 1 }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct TextTurnDetectorConfig {
    pub backend: String,
    pub model: String,
    pub tokenizer: String,
    pub languages_json: String,
    pub num_threads: usize,
}
impl Default for TextTurnDetectorConfig {
    fn default() -> Self {
        // Local-first text end-of-turn: LiveKit turn-detector (model auto-fetched
        // on first run; ~391 MB — downloaded once into the cache dir).
        Self {
            backend: "livekit".into(),
            model: String::new(),
            tokenizer: String::new(),
            languages_json: String::new(),
            num_threads: 1,
        }
    }
}
