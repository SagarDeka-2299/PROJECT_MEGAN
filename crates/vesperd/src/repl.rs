//! Code mode: one Deno REPL per call. The LLM's TypeScript is type-checked
//! against the call's API — its tools, its `state` (the flow's variables) and
//! `decide()` (System 1) — then run in the REPL, which lives as long as the
//! call. Tool calls, judgements and state writes come back here over stdio:
//! tools run as usual, `decide` asks System 1, and state writes go through the
//! flow's own setters (typed, checked, and its required ones enforced).

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Context;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;
use vesper::traits::{LocalTools, ToolSpec};

use crate::runner::{data_dir, sandboxed, ts_type, which};

/// The longest one run may take, tool calls included.
const RUN_FOR: Duration = Duration::from_secs(60);
/// The most of a run's answer the LLM reads back.
const MAX_ANSWER: usize = 12 * 1024;

/// The REPL: one run at a time; tools, `decide` and `state` reach VESPER as
/// `{ask}` lines and get `{answer}` lines back.
const REPL: &str = r#"const enc = new TextEncoder();
const send = (o: unknown) => Deno.stdout.writeSync(enc.encode(JSON.stringify(o) + "\n"));
const waiting = new Map<number, { ok: (v: unknown) => void; no: (e: Error) => void }>();
let asked = 0;
const ask = (kind: string, body: Record<string, unknown>) => new Promise<unknown>((ok, no) => { const id = ++asked; waiting.set(id, { ok, no }); send({ ask: id, kind, ...body }); });

type Schema = { type?: string | string[]; enum?: unknown[]; properties?: Record<string, Schema>; required?: string[]; items?: Schema };
function check(v: unknown, s: Schema, at: string): string | null {
  if (v === undefined || v === null) return null;
  if (s.enum && !s.enum.includes(v)) return `${at} must be one of ${s.enum.map((x) => JSON.stringify(x)).join(", ")}`;
  const types = Array.isArray(s.type) ? s.type : s.type ? [s.type] : [];
  const is = (t: string) => t === "string" ? typeof v === "string" : t === "number" || t === "integer" ? typeof v === "number" : t === "boolean" ? typeof v === "boolean" : t === "array" ? Array.isArray(v) : t === "object" ? typeof v === "object" && !Array.isArray(v) : t === "null";
  if (types.length && !types.some(is)) return `${at} must be ${types.filter((t) => t !== "null").join(" or ")}`;
  if (Array.isArray(v) && s.items) for (const [i, x] of v.entries()) { const e = check(x, s.items, `${at}[${i}]`); if (e) return e; }
  if (v && typeof v === "object" && !Array.isArray(v)) {
    const o = v as Record<string, unknown>;
    for (const r of s.required ?? []) if (o[r] === undefined) return `${at}.${r} is required`;
    for (const [k, p] of Object.entries(s.properties ?? {})) { const e = check(o[k], p, `${at}.${k}`); if (e) return e; }
  }
  return null;
}

// The call's state: exactly the flow's variables. No new names, no deletes, every write typed.
let schemas: Record<string, Schema> = {};
let values: Record<string, unknown> = {};
let writes: Record<string, unknown> = {};
const state = new Proxy({} as Record<string, unknown>, {
  get: (_t, k) => (typeof k === "string" ? values[k] : undefined),
  has: (_t, k) => typeof k === "string" && k in schemas,
  ownKeys: () => Object.keys(schemas),
  getOwnPropertyDescriptor: (_t, k) => (typeof k === "string" && k in schemas ? { value: values[k], writable: true, enumerable: true, configurable: true } : undefined),
  set: (_t, k, v) => {
    const name = String(k);
    if (!(name in schemas)) throw new TypeError(`state has no ${name}: it holds only ${Object.keys(schemas).join(", ") || "nothing"}`);
    const wrong = check(v, schemas[name], `state.${name}`);
    if (wrong) throw new TypeError(wrong);
    values[name] = v; writes[name] = v;
    return true;
  },
  deleteProperty: (_t, k) => { throw new TypeError(`state.${String(k)} cannot be deleted`); },
  defineProperty: () => { throw new TypeError("state is sealed: set its names, don't define new ones"); },
});
const g = globalThis as Record<string, unknown>;
g.state = state;
g.tools = new Proxy({}, { get: (_t, name) => (args: unknown = {}) => ask("tool", { name: String(name), args }) });
g.decide = (question: string, choices: readonly string[], context = "") => ask("decide", { question, choices, context });
let logs: string[] = [];
const said = (...a: unknown[]) => { logs.push(a.map((x) => (typeof x === "string" ? x : JSON.stringify(x))).join(" ")); };
console.log = said; console.info = said; console.warn = said; console.error = said;

async function run(id: number, file: string) {
  logs = []; writes = {};
  try {
    const m = await import(new URL(file, `file://${Deno.cwd()}/`).href);
    const value = await m.default();
    send({ done: id, ok: true, value: value ?? null, logs, writes });
  } catch (e) {
    send({ done: id, ok: false, error: e instanceof Error ? `${e.name}: ${e.message}` : String(e), logs, writes });
  }
}

const dec = new TextDecoder();
let buf = "";
for await (const chunk of Deno.stdin.readable) {
  buf += dec.decode(chunk, { stream: true });
  let nl;
  while ((nl = buf.indexOf("\n")) >= 0) {
    const line = buf.slice(0, nl); buf = buf.slice(nl + 1);
    if (!line.trim()) continue;
    const m = JSON.parse(line);
    if (m.answer) { const w = waiting.get(m.answer); waiting.delete(m.answer); if (w) m.ok ? w.ok(m.value) : w.no(new Error(m.error)); }
    else if (m.run) { schemas = m.schemas ?? {}; values = m.values ?? {}; run(m.run, m.file); }
  }
}
"#;

struct Repl {
    _child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    dir: PathBuf,
    runs: u64,
}

/// One per call; `None`: not in a call (a fresh one each run).
type Shared = Arc<Mutex<Option<Repl>>>;
fn repls() -> &'static std::sync::Mutex<HashMap<uuid::Uuid, Shared>> {
    static R: OnceLock<std::sync::Mutex<HashMap<uuid::Uuid, Shared>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// The call ended: its REPL goes.
pub fn end(call: uuid::Uuid) {
    repls().lock().unwrap_or_else(|p| p.into_inner()).remove(&call);
}

async fn start(dir: PathBuf) -> anyhow::Result<Repl> {
    let cache = data_dir().join("deno-cache");
    tokio::fs::create_dir_all(dir.join("tmp")).await?;
    tokio::fs::create_dir_all(&cache).await?;
    tokio::fs::write(dir.join("repl.ts"), REPL).await?;
    let deno = which("deno").context("Deno is not installed (brew install deno)")?;
    // No network and no files beyond its own folder: tools do the outside work.
    let flags: Vec<String> = ["run", "--quiet", "--no-prompt", "--no-config", "--allow-read=.", "repl.ts"].map(String::from).to_vec();
    let env = [format!("DENO_DIR={}", cache.display()), "DENO_NO_UPDATE_CHECK=1".into(), "NO_COLOR=1".into()];
    let mut child = sandboxed(&deno, &flags, &dir, &cache, &env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().context("starting the REPL")?;
    let (stdin, stdout) = (child.stdin.take().expect("piped"), child.stdout.take().expect("piped"));
    Ok(Repl { _child: child, stdin, lines: BufReader::new(stdout).lines(), dir, runs: 0 })
}

/// The state's variables as the flow declares them: `name → JSON Schema`.
fn state_schemas(local: Option<&Arc<dyn LocalTools>>) -> serde_json::Map<String, Value> {
    local
        .into_iter()
        .flat_map(|l| l.declarations())
        .filter_map(|d| {
            let f = &d["function"];
            let name = f["name"].as_str()?.strip_prefix("set_")?.to_string();
            Some((name, f["parameters"]["properties"]["value"].clone()))
        })
        .collect()
}

fn ident(name: &str) -> String {
    if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit()) { name.into() } else { serde_json::to_string(name).unwrap_or_default() }
}

fn doc(text: &str, pad: &str) -> String {
    let t = text.trim().replace("*/", "*\\/");
    if t.is_empty() { String::new() } else { format!("{pad}/** {t} */\n") }
}

/// The typed API the LLM's code is checked against (a global script).
pub fn api(tools: &[ToolSpec], local: Option<&Arc<dyn LocalTools>>) -> String {
    let tool_lines: String = tools
        .iter()
        .filter(|t| t.enabled)
        .map(|t| {
            let schema: Value = serde_json::from_str(&t.parameters).unwrap_or_else(|_| json!({}));
            let args = ts_type(&json!({ "type": "object", "properties": schema["properties"], "required": schema["required"] }), 1);
            format!("{}  {}(args: {args}): Promise<unknown>;\n", doc(&t.description, "  "), ident(&t.name))
        })
        .collect();
    let state_lines: String = state_schemas(local).iter().map(|(name, s)| format!("{}  {}: {} | null;\n", doc(s["description"].as_str().unwrap_or(""), "  "), ident(name), ts_type(s, 1))).collect();
    format!(
        "/** The tools: each answers what the tool said (JSON parsed, else text). */\ndeclare const tools: {{\n{tool_lines}}};\n\n\
         /** The call's state (the flow's variables): set only what the caller really said. Sealed: no new names, no deletes, every write typed. */\ninterface State {{\n{state_lines}}}\ndeclare const state: State;\n\n\
         /** System 1 picks one of `choices` for `question` (with `context` if given): for fuzzy judgements. */\ndeclare function decide<const C extends readonly string[]>(question: string, choices: C, context?: string): Promise<C[number]>;\n"
    )
}

/// What one run asks of VESPER, answered by the caller.
pub enum Ask {
    Tool { name: String, args: Value },
    Decide { question: String, choices: Vec<String>, context: String },
}

/// Type-check `code` against `api`, run it in the call's REPL, and answer
/// its asks with `answer`. Then the state it wrote goes to the flow's setters.
pub async fn run<F, Fut>(call: Option<uuid::Uuid>, code: &str, api_text: &str, local: Option<Arc<dyn LocalTools>>, answer: F) -> String
where
    F: Fn(Ask) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Value>>,
{
    match tokio::time::timeout(RUN_FOR, run_once(call, code, api_text, local, answer)).await {
        Ok(Ok(text)) => text,
        Ok(Err(e)) => json!({ "error": format!("{e:#}") }).to_string(),
        Err(_) => {
            if let Some(id) = call {
                end(id); // it may be stuck: the next run starts a fresh one
            }
            json!({ "error": format!("it ran past {} s", RUN_FOR.as_secs()) }).to_string()
        }
    }
}

async fn run_once<F, Fut>(call: Option<uuid::Uuid>, code: &str, api_text: &str, local: Option<Arc<dyn LocalTools>>, answer: F) -> anyhow::Result<String>
where
    F: Fn(Ask) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Value>>,
{
    let shared: Shared = match call {
        Some(id) => repls().lock().unwrap_or_else(|p| p.into_inner()).entry(id).or_default().clone(),
        None => Arc::default(),
    };
    let mut guard = shared.lock().await;
    if guard.is_none() {
        let dir = data_dir().join("repl").join(call.map_or_else(|| format!("once-{}", uuid::Uuid::new_v4().simple()), |c| c.simple().to_string()));
        *guard = Some(start(dir).await?);
    }
    let repl = guard.as_mut().expect("started");
    repl.runs += 1;
    let file = format!("run_{}.ts", repl.runs);
    tokio::fs::write(repl.dir.join("api.d.ts"), api_text).await?;
    let body: String = code.lines().map(|l| format!("  {l}\n")).collect();
    tokio::fs::write(repl.dir.join(&file), format!("/// <reference path=\"./api.d.ts\" />\nexport default async function main() {{\n{body}}}\n")).await?;
    // Strict TypeScript first: a type error goes back to the LLM to fix.
    let deno = which("deno").context("Deno is not installed (brew install deno)")?;
    let cache = data_dir().join("deno-cache");
    let env = [format!("DENO_DIR={}", cache.display()), "DENO_NO_UPDATE_CHECK=1".into(), "NO_COLOR=1".into()];
    let checked = sandboxed(&deno, &["check".into(), "--quiet".into(), "--no-config".into(), file.clone()], &repl.dir, &cache, &env).stdout(Stdio::piped()).stderr(Stdio::piped()).output().await.context("type-checking")?;
    if !checked.status.success() {
        // Where it is, as the LLM wrote it: line 1 is the first line of its code.
        let raw = String::from_utf8_lossy(&checked.stderr).to_string();
        let err = raw.lines().map(|l| match l.trim_start().strip_prefix("at file://").and_then(|r| r.rsplit_once(&file)).map(|(_, pos)| pos) {
            Some(pos) => { let mut p = pos.trim_start_matches(':').splitn(2, ':'); let (line, col) = (p.next().and_then(|x| x.parse::<i64>().ok()).unwrap_or(2) - 2, p.next().unwrap_or("1")); format!("    at line {line}, column {col} of your code") }
            None => l.to_string(),
        }).collect::<Vec<_>>().join("\n");
        return Ok(json!({ "type_error": err.trim().chars().take(3000).collect::<String>(), "fix": "Correct the types and run it again." }).to_string());
    }
    let schemas = Value::Object(state_schemas(local.as_ref()));
    let values = local.as_ref().and_then(|l| l.values()).unwrap_or_else(|| json!({}));
    let msg = json!({ "run": repl.runs, "file": file, "schemas": schemas, "values": values });
    repl.stdin.write_all(format!("{msg}\n").as_bytes()).await?;
    let done = loop {
        let line = repl.lines.next_line().await?.context("the REPL stopped")?;
        let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
        if m.get("done").is_some() {
            break m;
        }
        let Some(id) = m["ask"].as_u64() else { continue };
        let asked = match m["kind"].as_str() {
            Some("tool") => Ask::Tool { name: m["name"].as_str().unwrap_or_default().into(), args: m["args"].clone() },
            _ => Ask::Decide {
                question: m["question"].as_str().unwrap_or_default().into(),
                choices: m["choices"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(str::to_string)).collect(),
                context: m["context"].as_str().unwrap_or_default().into(),
            },
        };
        // ponytail: asks are answered one at a time; Promise.all over tools runs them in turn
        let reply = match answer(asked).await {
            Ok(value) => json!({ "answer": id, "ok": true, "value": value }),
            Err(e) => json!({ "answer": id, "ok": false, "error": format!("{e:#}") }),
        };
        repl.stdin.write_all(format!("{reply}\n").as_bytes()).await?;
    };
    // What it wrote goes through the flow's setters (the flow has the last word).
    let mut refused = serde_json::Map::new();
    if let (Some(l), Some(writes)) = (local.as_ref(), done["writes"].as_object()) {
        for (name, value) in writes {
            if let Some(out) = l.call(&format!("set_{name}"), &json!({ "value": value }).to_string()) {
                if let Ok(v) = serde_json::from_str::<Value>(&out.result) {
                    if let Some(e) = v.get("error") {
                        refused.insert(name.clone(), e.clone());
                    }
                }
            }
        }
    }
    let mut out = json!({ "ok": done["ok"], "logs": done["logs"] });
    if done["ok"] == true {
        out["value"] = done["value"].clone();
    } else {
        out["error"] = done["error"].clone();
    }
    if done["writes"].as_object().is_some_and(|w| !w.is_empty()) {
        out["state_set"] = done["writes"].clone();
    }
    if !refused.is_empty() {
        out["state_refused"] = Value::Object(refused);
    }
    if let Some(still) = local.as_ref().map(|l| l.forced()).filter(|f| !f.is_empty()) {
        out["state_still_required"] = json!(still.iter().map(|n| n.trim_start_matches("set_")).collect::<Vec<_>>());
    }
    Ok(out.to_string().chars().take(MAX_ANSWER).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper::traits::ToolOutcome;

    /// A flow's state as the conversation engine would give it: `city` (text)
    /// and `seats` (a number), with `seats` required.
    struct Flow(std::sync::Mutex<serde_json::Map<String, Value>>);
    impl LocalTools for Flow {
        fn declarations(&self) -> Vec<Value> {
            vec![
                json!({ "type": "function", "function": { "name": "set_city", "parameters": { "type": "object", "properties": { "value": { "type": ["string", "null"], "description": "The city" } } } } }),
                json!({ "type": "function", "function": { "name": "set_seats", "parameters": { "type": "object", "properties": { "value": { "type": ["number", "null"] } } } } }),
            ]
        }
        fn forced(&self) -> Vec<String> {
            if self.0.lock().unwrap().get("seats").is_some_and(|v| !v.is_null()) { vec![] } else { vec!["set_seats".into()] }
        }
        fn call(&self, name: &str, arguments: &str) -> Option<ToolOutcome> {
            let v: Value = serde_json::from_str(arguments).ok()?;
            self.0.lock().unwrap().insert(name.trim_start_matches("set_").into(), v["value"].clone());
            Some(ToolOutcome { result: json!({ "ok": true }).to_string(), stop: false })
        }
        fn values(&self) -> Option<Value> {
            Some(Value::Object(self.0.lock().unwrap().clone()))
        }
    }

    /// Checked, run with tools, `decide` and state; the REPL keeps going between runs.
    #[tokio::test]
    async fn code_mode_runs_typed_code_with_tools_decide_and_state() {
        if which("deno").is_none() {
            return;
        }
        std::env::set_var("VESPER_SOCKET", std::env::temp_dir().join("vesper-repl-test").join("s.sock"));
        let id = uuid::Uuid::new_v4();
        let call = Some(id);
        let local: Arc<dyn LocalTools> = Arc::new(Flow(std::sync::Mutex::new(serde_json::Map::from_iter([("city".to_string(), json!("Pune")), ("seats".to_string(), Value::Null)]))));
        let tools = vec![ToolSpec { name: "weather".into(), description: "Weather in a city".into(), parameters: r#"{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}"#.into(), enabled: true, ..Default::default() }];
        let api_text = api(&tools, Some(&local));
        assert!(api_text.contains("weather(args: {\n    city: string;\n  }): Promise<unknown>;") && api_text.contains("seats: number | null;") && api_text.contains("/** The city */\n  city: string | null;"), "{api_text}");
        let answer = |ask: Ask| async move {
            Ok(match ask {
                Ask::Tool { name, args } => json!(format!("{name}: sunny in {}", args["city"].as_str().unwrap_or("?"))),
                Ask::Decide { choices, .. } => json!(choices.last().cloned().unwrap_or_default()),
            })
        };
        // Tools, a judgement, typed state, a log and a returned value, in one run.
        let code = "const w = await tools.weather({ city: state.city ?? \"Delhi\" });\nconst size = await decide(\"Which size?\", [\"small\", \"large\"] as const);\nconsole.log(\"size\", size);\nstate.seats = size === \"large\" ? 40 : 4;\nreturn { w, size };";
        let out: Value = serde_json::from_str(&run(call, code, &api_text, Some(local.clone()), answer).await).unwrap();
        assert_eq!(out["value"], json!({ "w": "weather: sunny in Pune", "size": "large" }), "{out}");
        assert_eq!((out["logs"][0].as_str(), &out["state_set"]["seats"]), (Some("size large"), &json!(40)));
        assert!(out.get("state_still_required").is_none(), "seats was required, and set: {out}");
        assert_eq!(local.values().unwrap()["seats"], json!(40), "through the flow's setter");
        // The compiler refuses a wrong type before it runs.
        let typed: Value = serde_json::from_str(&run(call, "state.seats = \"many\";", &api_text, Some(local.clone()), answer).await).unwrap();
        assert!(typed["type_error"].as_str().unwrap_or_default().contains("TS2322"), "{typed}");
        // Sealed: no new names, no deletes (caught when it runs, past `any`).
        let sealed: Value = serde_json::from_str(&run(call, "(state as any).mood = \"happy\";", &api_text, Some(local.clone()), answer).await).unwrap();
        assert!(sealed["error"].as_str().unwrap_or_default().contains("state has no mood"), "{sealed}");
        let kept: Value = serde_json::from_str(&run(call, "delete (state as any).city;", &api_text, Some(local.clone()), answer).await).unwrap();
        assert!(kept["error"].as_str().unwrap_or_default().contains("cannot be deleted"), "{kept}");
        // The REPL keeps going between runs: a global set before is still there.
        run(call, "(globalThis as any).seen = 1; return null;", &api_text, Some(local.clone()), answer).await;
        let again: Value = serde_json::from_str(&run(call, "return (globalThis as any).seen;", &api_text, Some(local), answer).await).unwrap();
        assert_eq!(again["value"], json!(1), "{again}");
        end(id);
    }
}
