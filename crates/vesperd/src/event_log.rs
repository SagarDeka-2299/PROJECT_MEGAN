//! The event log in plain words: each event's headline (what happened, in
//! which module, its role there) and the state fields it changed, one line
//! per field, from the templates in `event_log.toml` (MiniJinja).

use std::collections::HashMap;

use minijinja::{context, Environment, Value as Jinja};
use serde::Deserialize;
use serde_json::{json, Value};

const TEMPLATES: &str = include_str!("event_log.toml");

#[derive(Deserialize)]
struct Template {
    text: String,
    #[serde(default)]
    quiet: bool,
    /// An event's module (its timeline row) and role there (a template).
    #[serde(default)]
    module: String,
    #[serde(default)]
    role: String,
}

pub struct EventLog {
    env: Environment<'static>,
    quiet: HashMap<String, bool>,
    module: HashMap<String, String>,
}

impl EventLog {
    pub fn new() -> anyhow::Result<Self> {
        let templates: HashMap<String, Template> = toml::from_str(TEMPLATES)?;
        let mut env = Environment::new();
        let (mut quiet, mut module) = (HashMap::new(), HashMap::new());
        for (name, t) in templates {
            env.add_template_owned(name.clone(), t.text)?;
            if !t.role.is_empty() {
                env.add_template_owned(format!("{name}#role"), t.role)?;
            }
            if !t.module.is_empty() {
                module.insert(name.clone(), t.module);
            }
            quiet.insert(name, t.quiet);
        }
        Ok(Self { env, quiet, module })
    }

    /// `events` (rows of `Store::events`, in order) in plain words; `before`:
    /// the state before the first. Each row: `{seq, t_ms, turn, stage, type,
    /// keyframe, quiet, headline, module, role, lines: [{text, quiet}]}` —
    /// `headline`: what happened; `lines`: what it changed (`quiet`: all is noise).
    pub fn render(&self, events: &[Value], mut before: Value) -> Vec<Value> {
        events
            .iter()
            .map(|row| {
                let mut after = before.clone();
                if let Some(d) = row.get("diff").filter(|d| !d.is_null()) {
                    vesper_trace::patch(&mut after, d);
                }
                let (kind, data) = (row["event"]["type"].as_str().unwrap_or_default(), &row["event"]["data"]);
                let ctx = |path: &str, from: &Value, to: &Value| {
                    context! { path, from => Jinja::from_serialize(from), to => Jinja::from_serialize(to), r#type => kind, data => Jinja::from_serialize(data), snap => Jinja::from_serialize(&after), turn => Jinja::from_serialize(&row["turn"]), stage => Jinja::from_serialize(&row["stage"]) }
                };
                let mut changes = Vec::new();
                if let (Some(d), false) = (row.get("diff"), before.is_null()) {
                    fields("", d, &before, &after, &mut changes);
                }
                let name = format!("event.{kind}");
                let name = if self.quiet.contains_key(&name) { name } else { "event.*".into() };
                let headline = self.line(&name, ctx("", &Value::Null, &Value::Null));
                let role = self.env.get_template(&format!("{name}#role")).ok().and_then(|t| t.render(ctx("", &Value::Null, &Value::Null)).ok()).unwrap_or_default();
                let mut lines: Vec<Value> = changes.iter().filter_map(|(path, from, to)| self.line(&self.template_for(path), ctx(path, from, to))).collect();
                if before.is_null() {
                    lines.extend(self.line("call.start", ctx("", &Value::Null, &Value::Null)));
                }
                lines.retain(|l| headline.as_ref().is_none_or(|h| h["text"] != l["text"])); // said once
                let quiet = headline.as_ref().is_none_or(|h| h["quiet"] == true) && lines.iter().all(|l| l["quiet"] == true);
                before = row.get("snapshot").filter(|s| !s.is_null()).cloned().unwrap_or(after);
                json!({ "seq": row["seq"], "t_ms": row["t_ms"], "turn": row["turn"], "stage": row["stage"], "type": kind, "keyframe": !row["snapshot"].is_null(), "quiet": quiet,
                        "headline": headline.map(|h| h["text"].clone()), "module": self.module.get(&name), "role": role.trim(), "lines": lines })
            })
            .collect()
    }

    /// The template for a changed field: its own, its nearest parent's, or `*`.
    fn template_for(&self, path: &str) -> String {
        let mut p = path;
        loop {
            if self.quiet.contains_key(p) {
                return p.to_string();
            }
            match p.rfind('.') {
                Some(i) => p = &p[..i],
                None => return "*".into(),
            }
        }
    }

    fn line(&self, name: &str, ctx: Jinja) -> Option<Value> {
        let text = self.env.get_template(name).ok()?.render(ctx).unwrap_or_else(|e| format!("({name}: {e})"));
        let text = text.trim();
        (!text.is_empty()).then(|| json!({ "text": text, "quiet": self.quiet.get(name).copied().unwrap_or(false) }))
    }
}

/// The leaf fields `diff` changed, as `(path, before, after)`: into objects
/// on both sides, a whole value otherwise.
fn fields(prefix: &str, diff: &Value, before: &Value, after: &Value, out: &mut Vec<(String, Value, Value)>) {
    let Value::Object(d) = diff else { return };
    for (k, v) in d {
        let path = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
        let (b, a) = (before.get(k).unwrap_or(&Value::Null), after.get(k).unwrap_or(&Value::Null));
        if v.is_object() && b.is_object() && a.is_object() {
            fields(&path, v, b, a, out);
        } else {
            out.push((path, b.clone(), a.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_read_as_plain_words_and_noise_is_quiet() {
        let log = EventLog::new().unwrap();
        let s0 = json!({ "phase": "listening", "user": { "speaking": false, "level": 0.0, "said": "" }, "judge": null, "counters": { "turns": 0 }, "t_ms": 0 });
        let s1 = json!({ "phase": "hearing_user", "user": { "speaking": true, "level": 0.2, "said": "" }, "judge": null, "counters": { "turns": 0 }, "t_ms": 30 });
        let s2 = json!({ "phase": "thinking", "user": { "speaking": false, "level": 0.0, "said": "" }, "judge": { "outcome": "complete", "t_ms": 900 }, "counters": { "turns": 1 }, "t_ms": 900 });
        let row = |seq: u64, ev: Value, a: &Value, b: &Value| json!({ "seq": seq, "t_ms": 0, "turn": 0, "stage": "x", "event": ev, "diff": vesper_trace::diff(a, b), "snapshot": null });
        let rows = vec![
            row(1, json!({ "type": "vad_frame", "data": { "is_speech": true, "rms": 0.2 } }), &s0, &s1),
            row(2, json!({ "type": "gate_fired", "data": { "path": "fast" } }), &s1, &s2),
            row(3, json!({ "type": "assistant_sentence", "data": "Hi there." }), &s2, &s2),
        ];
        let first = log.render(&rows[..1], Value::Null);
        assert_eq!(first[0]["lines"][0]["text"], "The call started", "the first event is one line");
        let out = log.render(&rows, s0);
        let text = |i: usize| out[i]["lines"].as_array().unwrap().iter().filter(|l| l["quiet"] == false).map(|l| l["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(text(0), ["You started talking"], "what the headline says is not repeated");
        assert!(text(1).contains(&"Turn 1 begins".to_string()), "{:?}", text(1));
        assert!(text(2).is_empty(), "an event that changed nothing has only its headline");
        assert_eq!((out[2]["headline"].as_str(), out[2]["module"].as_str(), out[2]["role"].as_str()), (Some("LLM wrote: “Hi there.”"), Some("LLM"), Some("output")));
        assert_eq!((out[1]["module"].as_str(), out[1]["role"].as_str()), (Some("Turn detector"), Some("decision")), "every event says where it happened and its role");
        assert!(out[0]["lines"].as_array().unwrap().iter().any(|l| l["quiet"] == true && l["text"].as_str().unwrap().starts_with("Mic level")), "the mic level is quiet");
    }
}
