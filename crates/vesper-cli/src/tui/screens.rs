//! What each config screen shows and how an edit is written back.
//!
//! Backend screens list a curated set of user-facing knobs. The pipeline
//! screen is generated from `Spec` + `EngramConfig` through serde, so every
//! core setting appears automatically and edits are type-checked and
//! validated by the core before they are accepted.

use crate::app_config::{AppConfig, Slot, CUSTOM_VOICE};
use crate::tui::edit::FieldKind;
use crate::tui::voice_catalog;

/// Editable fields for `(slot, backend)`: `(name, displayed value)`.
pub fn fields_for(slot: Slot, backend: &str, cfg: &AppConfig) -> Vec<(String, String)> {
    let f = |n: &str, v: String| (n.to_string(), v);
    let voice = |id: &str| voice_catalog::display_for(slot, backend, id);
    match (slot, backend) {
        (Slot::Stt, "deepgram") => cfg.stt.deepgram.as_ref().map(|d| vec![f("api_key", mask(&d.api_key)), f("language", d.language.clone())]),
        (Slot::Stt, "sensevoice") => cfg.stt.sensevoice.as_ref().map(|s| vec![f("language", s.language.clone())]),
        (Slot::Stt, "whisper") => cfg.stt.whisper.as_ref().map(|w| vec![f("language", w.language.clone()), f("translate", w.translate.to_string())]),

        (Slot::Tts, "deepgram") => cfg.tts.deepgram.as_ref().map(|d| vec![f("api_key", mask(&d.api_key)), f("voice", voice(&d.voice))]),
        (Slot::Tts, "elevenlabs") => cfg.tts.elevenlabs.as_ref().map(|e| {
            let mut v = vec![f("api_key", mask(&e.api_key)), f("voice", voice(&e.voice))];
            if e.voice == CUSTOM_VOICE {
                v.push(f("voice_example_path", e.voice_example_path.clone()));
                v.push(f("voice_prompt", e.voice_prompt.clone()));
            }
            v
        }),
        (Slot::Tts, "supertonic") => cfg.tts.supertonic.as_ref().map(|s| {
            let mut v = vec![f("voice", voice(&s.voice))];
            if s.voice == CUSTOM_VOICE {
                v.push(f("voice_example_path", s.voice_example_path.clone()));
            }
            v.push(f("speed", s.speed.to_string()));
            v
        }),
        (Slot::Tts, "kokoro") => cfg.tts.kokoro.as_ref().map(|k| vec![f("voice", voice(&k.voice)), f("lang", k.lang.clone()), f("speed", k.speed.to_string())]),

        (Slot::Llm, "local") => cfg.llm.local.as_ref().map(|l| {
            let path = if l.model_path.is_empty() { "(build-provisioned Gemma)".into() } else { l.model_path.clone() };
            vec![f("model_path", path), f("n_ctx", l.n_ctx.to_string()), f("max_tokens", l.max_tokens.to_string()), f("n_gpu_layers", l.n_gpu_layers.to_string())]
        }),
        (Slot::Llm, "openai") => cfg.llm.openai.as_ref().map(|o| vec![f("api_key", mask(&o.api_key)), f("model", o.model.clone()), f("base_url", o.base_url.clone())]),
        (Slot::Llm, "gemini") => cfg.llm.gemini.as_ref().map(|g| vec![f("api_key", mask(&g.api_key)), f("model", g.model.clone())]),

        (Slot::Vad, "energy") => Some(vec![f("threshold", cfg.vad.energy_threshold.to_string())]),
        (Slot::Vad, "earshot") => cfg.vad.earshot.as_ref().map(|e| vec![f("threshold", e.threshold.to_string())]),
        (Slot::Vad, "silero") => cfg.vad.silero.as_ref().map(|s| vec![f("threshold", s.threshold.to_string())]),
        _ => None,
    }
    .unwrap_or_default()
}

/// The un-masked value the editor should start from (api keys, empty model path).
pub fn raw_value(slot: Slot, backend: &str, field: &str, cfg: &AppConfig) -> Option<String> {
    match (slot, backend, field) {
        (Slot::Stt, "deepgram", "api_key") => cfg.stt.deepgram.as_ref().map(|d| d.api_key.clone()),
        (Slot::Tts, "deepgram", "api_key") => cfg.tts.deepgram.as_ref().map(|d| d.api_key.clone()),
        (Slot::Tts, "elevenlabs", "api_key") => cfg.tts.elevenlabs.as_ref().map(|e| e.api_key.clone()),
        (Slot::Llm, "openai", "api_key") => cfg.llm.openai.as_ref().map(|o| o.api_key.clone()),
        (Slot::Llm, "gemini", "api_key") => cfg.llm.gemini.as_ref().map(|g| g.api_key.clone()),
        (Slot::Llm, "local", "model_path") => cfg.llm.local.as_ref().map(|l| l.model_path.clone()),
        _ => None,
    }
}

/// Write an edited value back. `Err` (shown in the editor) if it doesn't parse.
pub fn commit_field(cfg: &mut AppConfig, slot: Slot, backend: &str, field: &str, value: String) -> Result<(), String> {
    fn num<T: std::str::FromStr>(v: &str) -> Result<T, String> {
        v.trim().parse().map_err(|_| format!("`{v}` is not a valid number"))
    }
    let v = value;
    match (slot, backend, field) {
        (Slot::Stt, "deepgram", "api_key") => block(&mut cfg.stt.deepgram)?.api_key = v,
        (Slot::Stt, "deepgram", "language") => block(&mut cfg.stt.deepgram)?.language = v,
        (Slot::Stt, "sensevoice", "language") => block(&mut cfg.stt.sensevoice)?.language = v,
        (Slot::Stt, "whisper", "language") => block(&mut cfg.stt.whisper)?.language = v.trim().to_string(),
        (Slot::Stt, "whisper", "translate") => block(&mut cfg.stt.whisper)?.translate = parse_bool(&v),

        (Slot::Tts, "deepgram", "api_key") => block(&mut cfg.tts.deepgram)?.api_key = v,
        (Slot::Tts, "deepgram", "voice") => block(&mut cfg.tts.deepgram)?.voice = v,
        (Slot::Tts, "elevenlabs", "api_key") => block(&mut cfg.tts.elevenlabs)?.api_key = v,
        (Slot::Tts, "elevenlabs", "voice") => block(&mut cfg.tts.elevenlabs)?.voice = v,
        (Slot::Tts, "elevenlabs", "voice_example_path") => block(&mut cfg.tts.elevenlabs)?.voice_example_path = v,
        (Slot::Tts, "elevenlabs", "voice_prompt") => block(&mut cfg.tts.elevenlabs)?.voice_prompt = v,
        (Slot::Tts, "supertonic", "voice") => block(&mut cfg.tts.supertonic)?.voice = v,
        (Slot::Tts, "supertonic", "voice_example_path") => block(&mut cfg.tts.supertonic)?.voice_example_path = v,
        (Slot::Tts, "supertonic", "speed") => block(&mut cfg.tts.supertonic)?.speed = num(&v)?,
        (Slot::Tts, "kokoro", "voice") => block(&mut cfg.tts.kokoro)?.voice = v,
        (Slot::Tts, "kokoro", "lang") => block(&mut cfg.tts.kokoro)?.lang = v,
        (Slot::Tts, "kokoro", "speed") => block(&mut cfg.tts.kokoro)?.speed = num(&v)?,

        (Slot::Llm, "local", "model_path") => block(&mut cfg.llm.local)?.model_path = v.trim().to_string(),
        (Slot::Llm, "local", "n_ctx") => block(&mut cfg.llm.local)?.n_ctx = num(&v)?,
        (Slot::Llm, "local", "max_tokens") => block(&mut cfg.llm.local)?.max_tokens = num(&v)?,
        (Slot::Llm, "local", "n_gpu_layers") => block(&mut cfg.llm.local)?.n_gpu_layers = num(&v)?,
        (Slot::Llm, "openai", "api_key") => block(&mut cfg.llm.openai)?.api_key = v,
        (Slot::Llm, "openai", "model") => block(&mut cfg.llm.openai)?.model = v,
        (Slot::Llm, "openai", "base_url") => block(&mut cfg.llm.openai)?.base_url = v.trim().to_string(),
        (Slot::Llm, "gemini", "api_key") => block(&mut cfg.llm.gemini)?.api_key = v,
        (Slot::Llm, "gemini", "model") => block(&mut cfg.llm.gemini)?.model = v,

        (Slot::Vad, "energy", "threshold") => cfg.vad.energy_threshold = num(&v)?,
        (Slot::Vad, "earshot", "threshold") => block(&mut cfg.vad.earshot)?.threshold = num(&v)?,
        (Slot::Vad, "silero", "threshold") => block(&mut cfg.vad.silero)?.threshold = num(&v)?,
        _ => return Err(format!("`{field}` is not editable here")),
    }
    Ok(())
}

fn block<T: Default>(o: &mut Option<T>) -> Result<&mut T, String> {
    Ok(o.get_or_insert_with(T::default))
}

/// How the editor validates a backend field.
pub fn field_kind(field: &str) -> FieldKind {
    match field {
        "api_key" | "model" | "voice" => FieldKind::NonEmptyText,
        "voice_example_path" => FieldKind::Path { must_exist: true },
        "model_path" => FieldKind::Path { must_exist: false },
        "language" | "lang" => FieldKind::ShortCode,
        "translate" => FieldKind::Boolean,
        "threshold" => FieldKind::FloatRange(0.0, 1.0),
        "speed" => FieldKind::FloatRange(0.25, 4.0),
        "n_ctx" | "max_tokens" | "n_gpu_layers" => FieldKind::Uint,
        _ => FieldKind::Text,
    }
}

// ── Pipeline screen: every Spec + memory field, generated via serde ─────────

/// `(key, displayed value)` with keys like `memory.system_instruction` or
/// `blueprint.silence_timeout_ms`. The system prompt comes first.
pub fn pipeline_fields(cfg: &AppConfig) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (section, table) in [("memory", to_table(&cfg.memory)), ("blueprint", to_table(&cfg.blueprint))] {
        let mut rows: Vec<_> = table.into_iter().collect();
        // Instructions first, then alphabetical (stable, scannable).
        rows.sort_by_key(|(k, _)| (!k.ends_with("_instruction"), k.clone()));
        for (k, v) in rows {
            let shown = match &v {
                toml::Value::String(s) => preview(s),
                other => other.to_string(),
            };
            out.push((format!("{section}.{k}"), shown));
        }
    }
    out
}

/// The full (un-previewed) value to preload in the editor.
pub fn pipeline_value(cfg: &AppConfig, key: &str) -> Option<String> {
    let (section, field) = key.split_once('.')?;
    let table = if section == "memory" { to_table(&cfg.memory) } else { to_table(&cfg.blueprint) };
    Some(match table.get(field)? {
        toml::Value::String(s) => s.clone(),
        other => other.to_string(),
    })
}

/// Editor kind derived from the field's current TOML type.
pub fn pipeline_kind(cfg: &AppConfig, key: &str) -> FieldKind {
    let Some((section, field)) = key.split_once('.') else { return FieldKind::Text };
    let table = if section == "memory" { to_table(&cfg.memory) } else { to_table(&cfg.blueprint) };
    match table.get(field) {
        Some(toml::Value::Integer(_)) => FieldKind::Uint,
        Some(toml::Value::Float(_)) => FieldKind::Float,
        Some(toml::Value::Boolean(_)) => FieldKind::Boolean,
        _ => FieldKind::Text,
    }
}

/// Parse `value` as the field's type, rebuild the struct and run the core's
/// validation. Nothing changes unless the result is valid.
pub fn commit_pipeline(cfg: &mut AppConfig, key: &str, value: &str) -> Result<(), String> {
    let (section, field) = key.split_once('.').ok_or("bad key")?;
    match section {
        "memory" => {
            let next: vesper::memory::EngramConfig = with_field(&cfg.memory, field, value)?;
            next.validate().map_err(|e| e.to_string())?;
            cfg.memory = next;
        }
        "blueprint" => {
            let next: vesper::Spec = with_field(&cfg.blueprint, field, value)?;
            next.validate().map_err(|e| e.to_string())?;
            cfg.blueprint = next;
        }
        _ => return Err(format!("unknown section `{section}`")),
    }
    Ok(())
}

fn to_table<T: serde::Serialize>(v: &T) -> toml::Table {
    toml::Table::try_from(v).unwrap_or_default()
}

fn with_field<T: serde::Serialize + serde::de::DeserializeOwned>(current: &T, field: &str, value: &str) -> Result<T, String> {
    let mut table = to_table(current);
    let old = table.get(field).ok_or_else(|| format!("unknown field `{field}`"))?;
    let bad = || format!("`{value}` is not a valid value for {field}");
    let new = match old {
        toml::Value::Integer(_) => toml::Value::Integer(value.trim().parse().map_err(|_| bad())?),
        toml::Value::Float(_) => toml::Value::Float(value.trim().parse().map_err(|_| bad())?),
        toml::Value::Boolean(_) => toml::Value::Boolean(parse_bool(value)),
        _ => toml::Value::String(value.to_string()),
    };
    table.insert(field.to_string(), new);
    table.try_into().map_err(|e: toml::de::Error| e.to_string())
}

// ── Display helpers ─────────────────────────────────────────────────────────

fn mask(s: &str) -> String {
    let n = s.chars().count();
    match n {
        0 => "(unset)".into(),
        1..=8 => "•".repeat(n),
        _ => format!("{}…{}", "•".repeat(8), s.chars().skip(n - 4).collect::<String>()),
    }
}

fn preview(s: &str) -> String {
    let line = s.replace('\n', " ");
    if line.chars().count() > 60 {
        line.chars().take(60).collect::<String>() + "…"
    } else {
        line
    }
}

fn parse_bool(s: &str) -> bool {
    matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "1" | "on" | "y")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_lists_every_spec_field() {
        let cfg = AppConfig::default();
        let keys: Vec<_> = pipeline_fields(&cfg).into_iter().map(|(k, _)| k).collect();
        let spec_fields = to_table(&cfg.blueprint).len();
        assert_eq!(keys.iter().filter(|k| k.starts_with("blueprint.")).count(), spec_fields);
        assert!(keys[0].ends_with("_instruction"), "the system prompt comes first: {}", keys[0]);
    }

    #[test]
    fn pipeline_edits_are_typed_and_validated() {
        let mut cfg = AppConfig::default();
        commit_pipeline(&mut cfg, "blueprint.silence_timeout_ms", "750").unwrap();
        assert_eq!(cfg.blueprint.silence_timeout_ms, 750);
        assert!(commit_pipeline(&mut cfg, "blueprint.silence_timeout_ms", "abc").is_err());
        assert!(commit_pipeline(&mut cfg, "blueprint.text_queue_capacity", "0").is_err(), "core validation applies");
        assert_eq!(cfg.blueprint.text_queue_capacity, AppConfig::default().blueprint.text_queue_capacity);
        commit_pipeline(&mut cfg, "memory.system_instruction", "Be brief.\nBe kind.").unwrap();
        assert_eq!(pipeline_value(&cfg, "memory.system_instruction").unwrap(), "Be brief.\nBe kind.");
    }
}
