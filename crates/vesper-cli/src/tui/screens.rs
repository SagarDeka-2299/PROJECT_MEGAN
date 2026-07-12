//! Per-screen logic: field lists, commit handlers, backend swaps.

use crate::app_config::{
    AppConfig, DeepgramTtsConfigShadow, EarshotConfigShadow, ElevenLabsConfigShadow,
    KokoroConfigShadow, LocalLlmConfigShadow, SensevoiceConfigShadow, SileroConfigShadow,
    SupertonicConfigShadow, WhisperConfigShadow,
};
use crate::tui::app::ConfigSection;
use crate::tui::edit::FieldKind;
use crate::tui::voice_catalog;

use llm_gemini::GeminiBackendConfig;
use llm_openai::OpenAiBackendConfig;
use stt_deepgram::DeepgramSttBackendConfig;

/// Switch the active backend for `section` to `name`.
pub fn set_active_backend(app: &mut crate::tui::app::App, section: ConfigSection, name: &str) {
    match section {
        ConfigSection::Stt => app.config.stt.backend = name.into(),
        ConfigSection::Tts => app.config.tts.backend = name.into(),
        ConfigSection::Llm => app.config.llm.backend = name.into(),
        ConfigSection::Vad => app.config.vad.backend = name.into(),
        ConfigSection::AudioTurn => {
            // "off" in the UI maps to the existing "stub" variant on disk.
            app.config.audio_turn_detector.backend =
                if name == "off" { "stub".into() } else { name.into() };
        }
        ConfigSection::TextTurn => {
            app.config.text_turn_detector.backend =
                if name == "off" { "stub".into() } else { name.into() };
        }
    }
}

/// Create the per-backend config block with defaults if it doesn't exist yet.
pub fn ensure_backend_initialized(
    app: &mut crate::tui::app::App,
    section: ConfigSection,
    name: &str,
) {
    match (section, name) {
        (ConfigSection::Stt, "deepgram") => {
            if app.config.stt.deepgram.is_none() {
                app.config.stt.deepgram = Some(DeepgramSttBackendConfig::default());
            }
        }
        (ConfigSection::Stt, "sensevoice") => {
            if app.config.stt.sensevoice.is_none() {
                app.config.stt.sensevoice = Some(SensevoiceConfigShadow {
                    model: String::new(),
                    tokens: String::new(),
                    num_threads: 2,
                    language: "auto".into(),
                    use_itn: true,
                });
            }
        }
        (ConfigSection::Stt, "whisper") => {
            if app.config.stt.whisper.is_none() {
                app.config.stt.whisper = Some(WhisperConfigShadow {
                    model: String::new(),
                    num_threads: 2,
                    language: Some("en".into()),
                    translate: false,
                    use_gpu: true,
                });
            }
        }
        (ConfigSection::Tts, "deepgram") => {
            if app.config.tts.deepgram.is_none() {
                app.config.tts.deepgram = Some(DeepgramTtsConfigShadow::default());
            }
        }
        (ConfigSection::Tts, "elevenlabs") => {
            if app.config.tts.elevenlabs.is_none() {
                app.config.tts.elevenlabs = Some(ElevenLabsConfigShadow::default());
            }
        }
        (ConfigSection::Tts, "supertonic") => {
            if app.config.tts.supertonic.is_none() {
                app.config.tts.supertonic = Some(SupertonicConfigShadow::default());
            }
        }
        (ConfigSection::Tts, "kokoro") => {
            if app.config.tts.kokoro.is_none() {
                app.config.tts.kokoro = Some(KokoroConfigShadow::default());
            }
        }
        (ConfigSection::Llm, "local") => {
            if app.config.llm.local.is_none() {
                app.config.llm.local = Some(LocalLlmConfigShadow::default());
            }
        }
        (ConfigSection::Llm, "openai") => {
            if app.config.llm.openai.is_none() {
                app.config.llm.openai = Some(OpenAiBackendConfig::default());
            }
        }
        (ConfigSection::Llm, "gemini") => {
            if app.config.llm.gemini.is_none() {
                app.config.llm.gemini = Some(GeminiBackendConfig::default());
            }
        }
        (ConfigSection::Vad, "earshot") => {
            if app.config.vad.earshot.is_none() {
                app.config.vad.earshot = Some(EarshotConfigShadow { threshold: 0.5 });
            }
        }
        (ConfigSection::Vad, "silero") => {
            if app.config.vad.silero.is_none() {
                app.config.vad.silero = Some(SileroConfigShadow {
                    threshold: 0.5, sample_rate: 16000, num_threads: 1,
                });
            }
        }
        _ => {}
    }
}

/// Editable field list for a given (section, backend) pair.
/// Returns `Vec<(field_name, current_value_as_string)>`.
///
/// Deliberately minimal — only "user-facing" knobs. Internal stuff
/// (model file paths, base URLs, sample rates, thread counts) stays in the
/// TOML at default values, never shown.
pub fn fields_for(
    section: ConfigSection,
    backend: &str,
    cfg: &AppConfig,
) -> Vec<(String, String)> {
    match (section, backend) {
        // ── STT ──
        (ConfigSection::Stt, "deepgram") => cfg.stt.deepgram.as_ref().map(|d| vec![
            ("api_key".into(),  mask(&d.api_key)),
            ("language".into(), d.language.clone()),
        ]).unwrap_or_default(),

        (ConfigSection::Stt, "sensevoice") => cfg.stt.sensevoice.as_ref().map(|s| vec![
            ("language".into(), s.language.clone()),
        ]).unwrap_or_default(),

        (ConfigSection::Stt, "whisper") => cfg.stt.whisper.as_ref().map(|s| vec![
            ("language".into(),  s.language.clone().unwrap_or_default()),
            ("translate".into(), s.translate.to_string()),
        ]).unwrap_or_default(),

        // ── TTS — uniform voice surface across providers ──
        (ConfigSection::Tts, "deepgram") => cfg.tts.deepgram.as_ref().map(|d| vec![
            ("api_key".into(), mask(&d.api_key)),
            ("voice".into(),   voice_display(section, backend, &d.voice)),
        ]).unwrap_or_default(),

        (ConfigSection::Tts, "elevenlabs") => cfg.tts.elevenlabs.as_ref().map(|e| {
            let mut v = vec![
                ("api_key".into(), mask(&e.api_key)),
                ("voice".into(),   voice_display(section, backend, &e.voice)),
            ];
            if e.voice == crate::tui::voice_catalog::CUSTOM_SENTINEL {
                v.push(("voice_example_path".into(), e.voice_example_path.clone()));
                v.push(("voice_prompt".into(),       e.voice_prompt.clone()));
            }
            v
        }).unwrap_or_default(),

        (ConfigSection::Tts, "supertonic") => cfg.tts.supertonic.as_ref().map(|s| {
            let mut v = vec![
                ("voice".into(), voice_display(section, backend, &s.voice)),
            ];
            if s.voice == crate::tui::voice_catalog::CUSTOM_SENTINEL {
                v.push(("voice_example_path".into(), s.voice_example_path.clone()));
                v.push(("voice_prompt".into(),       s.voice_prompt.clone()));
            }
            v.push(("speed".into(), s.speed.to_string()));
            v
        }).unwrap_or_default(),

        (ConfigSection::Tts, "kokoro") => cfg.tts.kokoro.as_ref().map(|k| vec![
            ("voice".into(), voice_display(section, backend, &k.voice)),
            ("lang".into(),  k.lang.clone()),
            ("speed".into(), k.speed.to_string()),
        ]).unwrap_or_default(),

        // ── LLM ──
        // Local on-device GGUF (default: Gemma 4 E2B). Empty model_path → the
        // build-provisioned model resolved from disk at startup.
        (ConfigSection::Llm, "local") => {
            let l = cfg.llm.local.clone().unwrap_or_default();
            let model_path = if l.model_path.trim().is_empty() {
                "(auto — build-provisioned Gemma 4 E2B)".to_string()
            } else {
                l.model_path
            };
            vec![
                ("model_path".into(),   model_path),
                ("n_ctx".into(),        l.n_ctx.to_string()),
                ("max_tokens".into(),   l.max_tokens.to_string()),
                ("n_gpu_layers".into(), l.n_gpu_layers.to_string()),
            ]
        }

        (ConfigSection::Llm, "openai") => cfg.llm.openai.as_ref().map(|o| vec![
            ("api_key".into(),       mask(&o.api_key)),
            ("model".into(),         o.model.clone()),
            ("system_prompt".into(), preview(&o.system_prompt)),
        ]).unwrap_or_default(),

        (ConfigSection::Llm, "gemini") => cfg.llm.gemini.as_ref().map(|g| vec![
            ("api_key".into(),       mask(&g.api_key)),
            ("model".into(),         g.model.clone()),
            ("system_prompt".into(), preview(&g.system_prompt)),
        ]).unwrap_or_default(),

        // ── VAD ──
        (ConfigSection::Vad, "earshot") => cfg.vad.earshot.as_ref().map(|e| vec![
            ("threshold".into(), e.threshold.to_string()),
        ]).unwrap_or_default(),

        (ConfigSection::Vad, "silero") => cfg.vad.silero.as_ref().map(|s| vec![
            ("threshold".into(), s.threshold.to_string()),
        ]).unwrap_or_default(),

        // ── Turn detectors: nothing to configure beyond the activation toggle ──
        (ConfigSection::AudioTurn, _) | (ConfigSection::TextTurn, _) => vec![],

        _ => vec![],
    }
}

pub fn blueprint_fields(cfg: &AppConfig) -> Vec<(String, String)> {
    let b = &cfg.blueprint;
    vec![
        // First: the per-session instruction overlay. Sits above the
        // LLM provider's `system_prompt` and is included in every LLM
        // turn via Engram's `<session_instruction>` block.
        ("session_instruction".into(),      preview(&cfg.session.session_instruction)),
        ("input_sample_rate_hz".into(),     b.input_sample_rate_hz.to_string()),
        ("tts_sample_rate_hz".into(),       b.tts_sample_rate_hz.to_string()),
        ("output_sample_rate_hz".into(),    b.output_sample_rate_hz.to_string()),
        ("vad_chunk_duration_ms".into(),    b.vad_chunk_duration_ms.to_string()),
        ("asr_chunk_duration_ms".into(),    b.asr_chunk_duration_ms.to_string()),
        ("silence_timeout_ms".into(),       b.silence_timeout_ms.to_string()),
        ("str_accumulator_min_len".into(),  b.str_accumulator_min_len.to_string()),
        ("str_accumulator_max_len".into(),  b.str_accumulator_max_len.to_string()),
        ("language".into(),                 b.language.clone()),
    ]
}

pub fn commit_field(
    cfg: &mut AppConfig,
    section: ConfigSection,
    backend: &str,
    field: &str,
    value: String,
) {
    match (section, backend, field) {
        // ── Deepgram STT ──
        (ConfigSection::Stt, "deepgram", "api_key") => {
            if let Some(d) = cfg.stt.deepgram.as_mut() { d.api_key = value; }
        }
        (ConfigSection::Stt, "deepgram", "language") => {
            if let Some(d) = cfg.stt.deepgram.as_mut() { d.language = value; }
        }

        // ── SenseVoice ──
        (ConfigSection::Stt, "sensevoice", "language") => {
            if let Some(s) = cfg.stt.sensevoice.as_mut() { s.language = value; }
        }

        // ── Whisper ──
        (ConfigSection::Stt, "whisper", "language") => {
            if let Some(s) = cfg.stt.whisper.as_mut() {
                s.language = if value.trim().is_empty() { None } else { Some(value) };
            }
        }
        (ConfigSection::Stt, "whisper", "translate") => {
            if let Some(s) = cfg.stt.whisper.as_mut() { s.translate = parse_bool(&value); }
        }

        // ── Deepgram TTS ──
        (ConfigSection::Tts, "deepgram", "api_key") => {
            if let Some(d) = cfg.tts.deepgram.as_mut() { d.api_key = value; }
        }
        (ConfigSection::Tts, "deepgram", "voice") => {
            if let Some(d) = cfg.tts.deepgram.as_mut() { d.voice = value; }
        }

        // ── ElevenLabs ──
        (ConfigSection::Tts, "elevenlabs", "api_key") => {
            if let Some(e) = cfg.tts.elevenlabs.as_mut() { e.api_key = value; }
        }
        (ConfigSection::Tts, "elevenlabs", "voice") => {
            if let Some(e) = cfg.tts.elevenlabs.as_mut() { e.voice = value; }
        }
        (ConfigSection::Tts, "elevenlabs", "voice_example_path") => {
            if let Some(e) = cfg.tts.elevenlabs.as_mut() { e.voice_example_path = value; }
        }
        (ConfigSection::Tts, "elevenlabs", "voice_prompt") => {
            if let Some(e) = cfg.tts.elevenlabs.as_mut() { e.voice_prompt = value; }
        }

        // ── Supertonic ──
        (ConfigSection::Tts, "supertonic", "voice") => {
            if let Some(s) = cfg.tts.supertonic.as_mut() { s.voice = value; }
        }
        (ConfigSection::Tts, "supertonic", "voice_example_path") => {
            if let Some(s) = cfg.tts.supertonic.as_mut() { s.voice_example_path = value; }
        }
        (ConfigSection::Tts, "supertonic", "voice_prompt") => {
            if let Some(s) = cfg.tts.supertonic.as_mut() { s.voice_prompt = value; }
        }
        (ConfigSection::Tts, "supertonic", "speed") => {
            if let (Some(s), Ok(v)) = (cfg.tts.supertonic.as_mut(), value.parse()) { s.speed = v; }
        }

        // ── Kokoro ──
        (ConfigSection::Tts, "kokoro", "voice") => {
            if let Some(k) = cfg.tts.kokoro.as_mut() { k.voice = value; }
        }
        (ConfigSection::Tts, "kokoro", "lang") => {
            if let Some(k) = cfg.tts.kokoro.as_mut() { k.lang = value; }
        }
        (ConfigSection::Tts, "kokoro", "speed") => {
            if let (Some(k), Ok(v)) = (cfg.tts.kokoro.as_mut(), value.parse()) { k.speed = v; }
        }

        // ── Local (on-device GGUF, default Gemma 4 E2B) ──
        (ConfigSection::Llm, "local", "model_path") => {
            let l = cfg.llm.local.get_or_insert_with(Default::default);
            // The display sentinel maps back to "auto" (empty).
            l.model_path = if value.starts_with("(auto") { String::new() } else { value };
        }
        (ConfigSection::Llm, "local", "n_ctx") => {
            if let Ok(v) = value.parse() { cfg.llm.local.get_or_insert_with(Default::default).n_ctx = v; }
        }
        (ConfigSection::Llm, "local", "max_tokens") => {
            if let Ok(v) = value.parse() { cfg.llm.local.get_or_insert_with(Default::default).max_tokens = v; }
        }
        (ConfigSection::Llm, "local", "n_gpu_layers") => {
            if let Ok(v) = value.parse() { cfg.llm.local.get_or_insert_with(Default::default).n_gpu_layers = v; }
        }

        // ── OpenAI ──
        (ConfigSection::Llm, "openai", "api_key") => {
            if let Some(o) = cfg.llm.openai.as_mut() { o.api_key = value; }
        }
        (ConfigSection::Llm, "openai", "model") => {
            if let Some(o) = cfg.llm.openai.as_mut() { o.model = value; }
        }
        (ConfigSection::Llm, "openai", "system_prompt") => {
            if let Some(o) = cfg.llm.openai.as_mut() { o.system_prompt = value; }
        }

        // ── Gemini ──
        (ConfigSection::Llm, "gemini", "api_key") => {
            if let Some(g) = cfg.llm.gemini.as_mut() { g.api_key = value; }
        }
        (ConfigSection::Llm, "gemini", "model") => {
            if let Some(g) = cfg.llm.gemini.as_mut() { g.model = value; }
        }
        (ConfigSection::Llm, "gemini", "system_prompt") => {
            if let Some(g) = cfg.llm.gemini.as_mut() { g.system_prompt = value; }
        }

        // ── VAD ──
        (ConfigSection::Vad, "earshot", "threshold") => {
            if let (Some(e), Ok(v)) = (cfg.vad.earshot.as_mut(), value.parse()) { e.threshold = v; }
        }
        (ConfigSection::Vad, "silero", "threshold") => {
            if let (Some(s), Ok(v)) = (cfg.vad.silero.as_mut(), value.parse()) { s.threshold = v; }
        }

        _ => {}
    }
}

pub fn commit_blueprint_field(cfg: &mut AppConfig, field: &str, value: String) {
    if field == "session_instruction" {
        cfg.session.session_instruction = value;
        return;
    }
    let b = &mut cfg.blueprint;
    match field {
        "input_sample_rate_hz"     => if let Ok(v) = value.parse() { b.input_sample_rate_hz = v; },
        "tts_sample_rate_hz"       => if let Ok(v) = value.parse() { b.tts_sample_rate_hz = v; },
        "output_sample_rate_hz"    => if let Ok(v) = value.parse() { b.output_sample_rate_hz = v; },
        "vad_chunk_duration_ms"    => if let Ok(v) = value.parse() { b.vad_chunk_duration_ms = v; },
        "asr_chunk_duration_ms"    => if let Ok(v) = value.parse() { b.asr_chunk_duration_ms = v; },
        "silence_timeout_ms"       => if let Ok(v) = value.parse() { b.silence_timeout_ms = v; },
        "str_accumulator_min_len"  => if let Ok(v) = value.parse() { b.str_accumulator_min_len = v; },
        "str_accumulator_max_len"  => if let Ok(v) = value.parse() { b.str_accumulator_max_len = v; },
        "language"                 => { b.language = value; }
        _ => {}
    }
}

/// Render the stored `voice` id as the user-facing display string.
/// Falls back to the raw id when the catalog doesn't know it.
pub fn voice_display(section: ConfigSection, backend: &str, id: &str) -> String {
    voice_catalog::display_for(section, backend, id)
}

fn mask(s: &str) -> String {
    if s.is_empty() { return "(unset)".into(); }
    let n = s.chars().count();
    if n <= 8 { return "•".repeat(n); }
    let tail: String = s.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{}…{}", "•".repeat(8), tail)
}

fn preview(s: &str) -> String {
    let one_line = s.replace('\n', " ");
    if one_line.chars().count() > 60 {
        one_line.chars().take(60).collect::<String>() + "…"
    } else {
        one_line
    }
}

fn parse_bool(s: &str) -> bool {
    matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "1" | "on" | "y")
}

// ── Field-kind / unmasked-value helpers used by the edit overlay ───────────

/// What kind of value does this field accept? Drives validation + hints.
pub fn field_kind(section: ConfigSection, backend: &str, field: &str) -> FieldKind {
    match field {
        // Always-string fields
        "api_key" => FieldKind::NonEmptyText,
        "model" => match (section, backend) {
            (ConfigSection::Stt, "sensevoice")
            | (ConfigSection::Stt, "whisper") => FieldKind::Path { must_exist: false },
            _ => FieldKind::NonEmptyText,
        },
        "tokens" => FieldKind::Path { must_exist: false },
        "voice_id" | "model_id" | "voice" => FieldKind::NonEmptyText,
        "voice_example_path" => FieldKind::Path { must_exist: true },
        "voice_prompt" => FieldKind::Text,
        "system_prompt" => FieldKind::NonEmptyText,
        "language" => FieldKind::ShortCode,
        "lang" => FieldKind::ShortCode,

        // Booleans
        "translate" | "use_itn" | "smart_format" | "punctuate" => FieldKind::Boolean,

        // Floats
        "threshold" => FieldKind::FloatRange(0.0, 1.0),
        "temperature" => FieldKind::FloatRange(0.0, 2.0),
        "speed" => FieldKind::FloatRange(0.25, 4.0),

        // Integers
        "sample_rate" | "num_threads" | "max_history_turns" => FieldKind::Uint,

        _ => FieldKind::Text,
    }
}

/// What kind does this blueprint field accept?
pub fn blueprint_field_kind(field: &str) -> FieldKind {
    match field {
        "language" => FieldKind::ShortCode,
        "input_sample_rate_hz"
        | "tts_sample_rate_hz"
        | "output_sample_rate_hz"
        | "vad_chunk_duration_ms"
        | "asr_chunk_duration_ms"
        | "silence_timeout_ms"
        | "str_accumulator_min_len"
        | "str_accumulator_max_len" => FieldKind::Uint,
        _ => FieldKind::Text,
    }
}

/// Returns the un-previewed value that the editor should preload for a
/// blueprint field. For most fields the list view value is already the
/// canonical string; `session_instruction` is the exception — the list
/// view shows a single-line preview while the editor wants the full
/// (potentially multi-line) text.
pub fn blueprint_full_value(cfg: &AppConfig, field: &str) -> Option<String> {
    match field {
        "session_instruction" => Some(cfg.session.session_instruction.clone()),
        _ => None,
    }
}

/// Look up the un-masked, fully-typed string value the editor should preload.
/// For api-key fields we bypass the mask so the user can actually edit the
/// real secret; for everything else this returns `None` and the caller falls
/// back to whatever the list view showed.
pub fn unmasked_field_value(
    section: ConfigSection,
    backend: &str,
    field: &str,
    cfg: &AppConfig,
) -> Option<String> {
    if field != "api_key" { return None; }
    match (section, backend) {
        (ConfigSection::Stt, "deepgram") => cfg.stt.deepgram.as_ref().map(|d| d.api_key.clone()),
        (ConfigSection::Tts, "deepgram") => cfg.tts.deepgram.as_ref().map(|d| d.api_key.clone()),
        (ConfigSection::Tts, "elevenlabs") => cfg.tts.elevenlabs.as_ref().map(|e| e.api_key.clone()),
        (ConfigSection::Llm, "openai") => cfg.llm.openai.as_ref().map(|o| o.api_key.clone()),
        (ConfigSection::Llm, "gemini") => cfg.llm.gemini.as_ref().map(|g| g.api_key.clone()),
        _ => None,
    }
}
