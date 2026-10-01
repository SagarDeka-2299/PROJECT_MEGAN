//! What each config screen shows and how an edit is written back.
//!
//! Backend screens list a curated set of user-facing knobs. The pipeline
//! screen is generated from `Spec` + `EngramConfig` through serde, so every
//! core setting appears automatically and edits are type-checked and
//! validated by the core before they are accepted.

use vesper_link::config::{AppConfig, Slot};
use crate::tui::edit::FieldKind;

/// Editable fields for the chosen `option` of `slot`: `(name, displayed value)`.
/// For API tasks the fields belong to the task, whichever provider is picked.
pub fn fields_for(slot: Slot, option: &str, cfg: &AppConfig) -> Vec<(String, String)> {
    let f = |n: &str, v: String| (n.to_string(), v);
    match slot {
        Slot::Providers => cfg.providers.get(option).map(|p| vec![f("base_url", p.base_url.clone()), f("api_key", mask(&p.api_key))]).unwrap_or_default(),
        Slot::Vad if option == "energy" => vec![f("energy_threshold", cfg.vad.energy_threshold.to_string())],
        Slot::Vad => vec![f("threshold", cfg.vad.threshold.to_string())],
        Slot::Stt => vec![f("model", cfg.stt.model.clone()), f("language", cfg.stt.language.clone())],
        Slot::Judge if option == "off" => vec![],
        Slot::Judge => vec![
            f("model", cfg.judge.model.clone()),
            f("fillers", cfg.judge.fillers.join(" | ")),
            f("nudges", cfg.judge.nudges.join(" | ")),
            f("repairs", cfg.judge.repairs.join(" | ")),
        ],
        Slot::Llm => vec![f("model", cfg.llm.model.clone()), f("temperature", cfg.llm.temperature.to_string())],
        Slot::Tts => vec![
            f("model", cfg.tts.model.clone()),
            f("voice", cfg.tts.voice.clone()),
            f("speed", cfg.tts.speed.to_string()),
            f("sample_rate", cfg.tts.sample_rate.to_string()),
        ],
    }
}

/// The un-masked value the editor should start from (api keys).
pub fn raw_value(slot: Slot, option: &str, field: &str, cfg: &AppConfig) -> Option<String> {
    match (slot, field) {
        (Slot::Providers, "api_key") => cfg.providers.get(option).map(|p| p.api_key.clone()),
        _ => None,
    }
}

/// Write an edited value back. `Err` (shown in the editor) if it doesn't parse.
pub fn commit_field(cfg: &mut AppConfig, slot: Slot, option: &str, field: &str, value: String) -> Result<(), String> {
    fn num<T: std::str::FromStr>(v: &str) -> Result<T, String> {
        v.trim().parse().map_err(|_| format!("`{v}` is not a valid number"))
    }
    let v = value.trim().to_string();
    match (slot, field) {
        (Slot::Providers, "base_url" | "api_key") => {
            let p = cfg.providers.get_mut(option).ok_or_else(|| format!("unknown provider `{option}`"))?;
            if field == "base_url" { p.base_url = v } else { p.api_key = v }
        }
        (Slot::Vad, "threshold") => cfg.vad.threshold = num(&v)?,
        (Slot::Vad, "energy_threshold") => cfg.vad.energy_threshold = num(&v)?,
        (Slot::Stt, "model") => cfg.stt.model = v,
        (Slot::Stt, "language") => cfg.stt.language = v,
        (Slot::Judge, "model") => cfg.judge.model = v,
        (Slot::Judge, "fillers") => cfg.judge.fillers = v.split('|').map(str::trim).filter(|f| !f.is_empty()).map(String::from).collect(),
        (Slot::Judge, "nudges") => cfg.judge.nudges = v.split('|').map(str::trim).filter(|f| !f.is_empty()).map(String::from).collect(),
        (Slot::Judge, "repairs") => cfg.judge.repairs = v.split('|').map(str::trim).filter(|f| !f.is_empty()).map(String::from).collect(),
        (Slot::Llm, "model") => cfg.llm.model = v,
        (Slot::Llm, "temperature") => cfg.llm.temperature = num(&v)?,
        (Slot::Tts, "model") => cfg.tts.model = v,
        (Slot::Tts, "voice") => cfg.tts.voice = v,
        (Slot::Tts, "speed") => cfg.tts.speed = num(&v)?,
        (Slot::Tts, "sample_rate") => cfg.tts.sample_rate = num(&v)?,
        _ => return Err(format!("`{field}` is not editable here")),
    }
    Ok(())
}

/// How the editor validates a field.
pub fn field_kind(field: &str) -> FieldKind {
    match field {
        "model" | "voice" | "base_url" => FieldKind::NonEmptyText,
        "api_key" => FieldKind::Text,
        "language" => FieldKind::Text,
        "threshold" | "energy_threshold" => FieldKind::FloatRange(0.0, 1.0),
        "temperature" => FieldKind::FloatRange(0.0, 2.0),
        "speed" => FieldKind::FloatRange(0.25, 4.0),
        "sample_rate" => FieldKind::Uint,
        _ => FieldKind::Text,
    }
}

// ── Pipeline screen: every Spec + context field, generated via serde ────────

/// `(key, displayed value)` with keys like `context.system_instruction` or
/// `blueprint.silence_timeout_ms`. The system prompt comes first.
pub fn pipeline_fields(cfg: &AppConfig) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (section, table) in [("context", to_table(&cfg.context)), ("blueprint", to_table(&cfg.blueprint))] {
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
    let table = if section == "context" { to_table(&cfg.context) } else { to_table(&cfg.blueprint) };
    Some(match table.get(field)? {
        toml::Value::String(s) => s.clone(),
        other => other.to_string(),
    })
}

/// Editor kind derived from the field's current TOML type.
pub fn pipeline_kind(cfg: &AppConfig, key: &str) -> FieldKind {
    let Some((section, field)) = key.split_once('.') else { return FieldKind::Text };
    let table = if section == "context" { to_table(&cfg.context) } else { to_table(&cfg.blueprint) };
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
        "context" => {
            let next: vesper::context::ContextConfig = with_field(&cfg.context, field, value)?;
            next.validate().map_err(|e| e.to_string())?;
            cfg.context = next;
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
        commit_pipeline(&mut cfg, "context.system_instruction", "Be brief.\nBe kind.").unwrap();
        assert_eq!(pipeline_value(&cfg, "context.system_instruction").unwrap(), "Be brief.\nBe kind.");
    }
}
