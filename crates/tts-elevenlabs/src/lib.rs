//! ElevenLabs TTS adapter.
//!
//! Two voice paths:
//!
//! 1. **Preset voice** — `voice_id` is a real ElevenLabs voice id (a UUID-ish
//!    string from the voice library). Synthesis hits
//!    `POST /v1/text-to-speech/{voice_id}` directly.
//!
//! 2. **Cloned voice** — `voice_example_path` points at a local audio file
//!    (.wav/.mp3/etc.). On the first synthesis call we upload it via
//!    `POST /v1/voices/add` (Instant Voice Cloning), cache the returned id
//!    keyed by the file's SHA-256, and use that id for every subsequent
//!    request. Re-runs with the same file are a cache hit — no extra
//!    uploads. The cloning path is triggered when `voice_example_path` is
//!    non-empty AND `voice_id` is empty (the orchestrator clears `voice_id`
//!    when the user selects `"custom"` from the voice picker).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use vesper::traits::SpeechSynth;
use tokio::sync::OnceCell;

const DEFAULT_BASE_URL: &str = "https://api.elevenlabs.io";
/// Rachel — the canonical default ElevenLabs voice.
const DEFAULT_VOICE_ID: &str = "21m00Tcm4TlvDq8ikWAM";
const DEFAULT_MODEL_ID: &str = "eleven_flash_v2_5";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ElevenLabsBackendConfig {
    pub api_key: String,
    /// Pre-existing voice id from ElevenLabs (preset). Empty triggers the
    /// cloning path if `voice_example_path` is also set.
    #[serde(default = "default_voice_id")]
    pub voice_id: String,
    /// Path to an audio clip used for Instant Voice Cloning. Ignored when
    /// empty.
    #[serde(default)]
    pub voice_example_path: String,
    /// Optional short description / transcript paired with the audio.
    #[serde(default)]
    pub voice_prompt: String,
    #[serde(default = "default_model_id")]
    pub model_id: String,
    /// Supported: 16000 / 22050 / 24000 / 44100.
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_base_url")]
    pub base_url: String,
}

fn default_voice_id() -> String { DEFAULT_VOICE_ID.to_string() }
fn default_model_id() -> String { DEFAULT_MODEL_ID.to_string() }
fn default_sample_rate() -> u32 { 16_000 }
fn default_base_url() -> String { DEFAULT_BASE_URL.to_string() }

impl Default for ElevenLabsBackendConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            voice_id: default_voice_id(),
            voice_example_path: String::new(),
            voice_prompt: String::new(),
            model_id: default_model_id(),
            sample_rate: default_sample_rate(),
            base_url: default_base_url(),
        }
    }
}

#[derive(Debug, Serialize)]
struct TtsRequest<'a> {
    text: &'a str,
    model_id: &'a str,
}

/// Cache file shape written to `~/Library/Caches/vesper/
/// elevenlabs-clones/<sha256>.json` after a successful voice-add.
#[derive(Debug, Clone, Deserialize, Serialize)]
struct CachedClone {
    voice_id: String,
    source_path: String,
    voice_prompt: String,
}

#[derive(Debug, Deserialize)]
struct VoiceAddResponse {
    voice_id: String,
}

pub struct ElevenLabsTts {
    cfg: ElevenLabsBackendConfig,
    client: reqwest::Client,
    /// Lazily-resolved voice id. For the preset path this just stores
    /// `cfg.voice_id` on first call. For the cloning path it stores the
    /// cached or freshly-uploaded id, so the cloning POST fires at most
    /// once per process.
    resolved_voice_id: OnceCell<String>,
}

impl ElevenLabsTts {
    pub fn new(cfg: &ElevenLabsBackendConfig) -> anyhow::Result<Self> {
        if cfg.api_key.trim().is_empty() {
            anyhow::bail!("ElevenLabs api_key is empty");
        }
        // Either path must be takeable. If voice_id is empty AND
        // voice_example_path is empty too, we can't synthesize.
        if cfg.voice_id.trim().is_empty() && cfg.voice_example_path.trim().is_empty() {
            anyhow::bail!(
                "ElevenLabs needs either a preset voice_id OR a voice_example_path \
                 (use the voice picker to choose)"
            );
        }
        // If a custom voice example is set, validate it before we even spin
        // up the client so the error is visible at activation time.
        if !cfg.voice_example_path.trim().is_empty() {
            let p = expand_tilde(Path::new(&cfg.voice_example_path));
            if !p.exists() {
                anyhow::bail!(
                    "ElevenLabs voice_example_path does not exist: {}",
                    p.display()
                );
            }
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !matches!(
                ext.as_str(),
                "wav" | "mp3" | "flac" | "m4a" | "ogg" | "opus" | "aac" | "aiff"
            ) {
                anyhow::bail!(
                    "ElevenLabs cloning expects an audio file (.wav/.mp3/.flac/.m4a/\
                     .ogg/.opus/.aac/.aiff), got `.{ext}` at {}",
                    p.display()
                );
            }
        }

        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()?;
        Ok(Self {
            cfg: cfg.clone(),
            client,
            resolved_voice_id: OnceCell::new(),
        })
    }

    pub fn sample_rate(&self) -> u32 { self.cfg.sample_rate }

    /// Resolve the voice id, doing the clone-and-cache dance on first call.
    async fn voice_id(&self) -> anyhow::Result<&str> {
        self.resolved_voice_id
            .get_or_try_init(|| async {
                if !self.cfg.voice_example_path.trim().is_empty() {
                    self.resolve_custom_voice_id().await
                } else {
                    Ok(self.cfg.voice_id.clone())
                }
            })
            .await
            .map(|s| s.as_str())
    }

    async fn resolve_custom_voice_id(&self) -> anyhow::Result<String> {
        let path = expand_tilde(Path::new(&self.cfg.voice_example_path));
        let hash = sha256_file(&path)?;
        let cache_path = clone_cache_dir()?.join(format!("{hash}.json"));

        if let Ok(bytes) = fs::read(&cache_path) {
            if let Ok(cached) = serde_json::from_slice::<CachedClone>(&bytes) {
                tracing::info!(
                    target: "tts_elevenlabs",
                    voice_id = %cached.voice_id,
                    cache = %cache_path.display(),
                    "♻︎ reusing cached ElevenLabs clone"
                );
                return Ok(cached.voice_id);
            }
        }

        // Cache miss — upload + cache.
        let voice_id = self.clone_voice_via_api(&path, &hash).await?;
        let record = CachedClone {
            voice_id: voice_id.clone(),
            source_path: path.to_string_lossy().into_owned(),
            voice_prompt: self.cfg.voice_prompt.clone(),
        };
        if let Some(parent) = cache_path.parent() {
            fs::create_dir_all(parent).ok();
        }
        if let Ok(json) = serde_json::to_vec_pretty(&record) {
            fs::write(&cache_path, json).ok();
        }
        Ok(voice_id)
    }

    async fn clone_voice_via_api(
        &self,
        path: &Path,
        hash: &str,
    ) -> anyhow::Result<String> {
        let bytes = fs::read(path)?;
        let filename = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("voice.wav")
            .to_string();
        let mime = mime_for(path);
        let file_part = reqwest::multipart::Part::bytes(bytes)
            .file_name(filename)
            .mime_str(mime)?;

        let prompt = if self.cfg.voice_prompt.trim().is_empty() {
            format!("VESPER clone {}", &hash[..8])
        } else {
            self.cfg.voice_prompt.clone()
        };
        let form = reqwest::multipart::Form::new()
            .text("name", format!("VESPER-clone-{}", &hash[..8]))
            .text("description", prompt)
            .part("files", file_part);

        let url = format!("{}/v1/voices/add", self.cfg.base_url.trim_end_matches('/'));
        tracing::info!(
            target: "tts_elevenlabs",
            url = %url,
            source = %path.display(),
            sha256_prefix = %&hash[..8],
            "↑ uploading audio to ElevenLabs Instant Voice Cloning"
        );

        let resp = self
            .client
            .post(&url)
            .header("xi-api-key", &self.cfg.api_key)
            .multipart(form)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("ElevenLabs voice-add HTTP {}: {}", status, body);
        }

        let parsed: VoiceAddResponse = resp.json().await?;
        tracing::info!(
            target: "tts_elevenlabs",
            voice_id = %parsed.voice_id,
            "✓ ElevenLabs clone ready"
        );
        Ok(parsed.voice_id)
    }
}

#[async_trait]
impl SpeechSynth for ElevenLabsTts {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(vec![]);
        }

        let voice_id = self.voice_id().await?;
        let url = format!(
            "{}/v1/text-to-speech/{}?output_format=pcm_{}",
            self.cfg.base_url.trim_end_matches('/'),
            voice_id,
            self.cfg.sample_rate,
        );

        let resp = self
            .client
            .post(&url)
            .header("xi-api-key", &self.cfg.api_key)
            .header("Content-Type", "application/json")
            .header("Accept", "audio/pcm")
            .json(&TtsRequest { text, model_id: &self.cfg.model_id })
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("ElevenLabs HTTP {}: {}", status, body);
        }

        let bytes = resp.bytes().await?;
        let samples: Vec<f32> = bytes
            .chunks_exact(2)
            .map(|b| {
                let v = i16::from_le_bytes([b[0], b[1]]);
                v as f32 / 32768.0
            })
            .collect();

        Ok(samples)
    }
}

// ── Helpers ─────────────────────────────────────────────────────────────────

fn clone_cache_dir() -> anyhow::Result<PathBuf> {
    let dir = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("vesper")
        .join("elevenlabs-clones");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let mut hasher = Sha256::new();
    let mut file = fs::File::open(path)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn mime_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "ogg" | "opus" => "audio/ogg",
        "m4a" | "aac" => "audio/mp4",
        "aiff" => "audio/aiff",
        _ => "application/octet-stream",
    }
}

fn expand_tilde(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if s == "~" {
        if let Some(home) = dirs::home_dir() { return home; }
    } else if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() { return home.join(rest); }
    }
    p.to_path_buf()
}
