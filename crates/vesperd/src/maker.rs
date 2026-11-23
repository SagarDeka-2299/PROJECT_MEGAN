//! Making tools. A coding agent (Claude Code, Codex, Antigravity…) reaches
//! them over MCP at `POST /mcp`; VESPER's own tool-making agent uses the same
//! actions: list, test, save and delete a tool, and add an MCP server.

use std::path::PathBuf;

use futures::StreamExt;
use serde_json::{json, Value};
use vesper::traits::{McpServer, ToolSpec};
use vesper_link::AppConfig;

use crate::backbone::{Backbone, Cmd, Update};

/// What every agent is told about VESPER's tools.
const ABOUT: &str = "VESPER is a voice agent. Its LLM (and its call flows) can call its tools during a call. Every tool has a `name`, a `description` \
(how the LLM decides when to call it) and `parameters` (a JSON Schema object for its arguments); replies go back to the LLM, so keep them short. Kinds:\n\
- kind \"code\" (preferred when you write the tool): TypeScript that runs on Deno, type-checked strictly before it runs. You write only two parts; VESPER writes the rest from the tool's `parameters` and `description` \
(an `interface Args` with one typed field per argument, then `export async function run(args: Args): Promise<unknown>` with the description as its doc comment, `let result: unknown` declared, and `return result` at the end). \
`imports`: ES import lines only (`import { z } from \"npm:zod@3\";`, `import { format } from \"jsr:@std/datetime\";`); most tools need none, since `fetch` is built in. \
`body`: the statements inside run (no function head, no return): read the arguments as `args.city`, `await fetch(...)`, and set `result` to a string or anything JSON-able. Types must check: narrow `unknown` before using it, give JSON a type (`const data = await r.json() as { temp: number }`). \
It runs sandboxed with network access only; it cannot read the user's files or environment; its `console.log` output is ignored. Everything it needs comes in `args`. `timeout_s` caps it (default 30). \
For slow work set `background: true`: the caller gets a task id at once, the code runs on (default cap 600 s) and its result reaches the call as an event; \
`on_done` is \"queue\" (say it after the current answer) or \"interrupt\" (cut in at once).\n\
- kind \"http\": an endpoint on the public internet; arguments go as the JSON body (POST) or the query (GET).\n\
- kind \"mcp\": a tool of an MCP server; add servers with add_mcp_server (remote `url` + `token`, or a local `command` + `args` + `env` [\"KEY=VALUE\"]).\n\
Always test a tool with test_tool (pass `tool` to try one before saving) and realistic arguments, then save it with save_tool.";

/// The bearer token MCP clients send: kept next to the config, made once.
pub fn token() -> String {
    let path = token_path();
    if let Ok(t) = std::fs::read_to_string(&path) {
        if t.trim().len() >= 32 {
            return t.trim().to_string();
        }
    }
    let t = format!("vsp_{}", uuid::Uuid::new_v4().simple());
    if let Err(e) = std::fs::write(&path, &t) {
        tracing::warn!(target: "vesperd", "MCP token not saved at {}: {e}", path.display());
    }
    t
}

fn token_path() -> PathBuf {
    AppConfig::default_path().with_file_name("mcp_token")
}

/// The tools, as agents see them (no tokens).
fn shown(tools: &[ToolSpec]) -> Value {
    tools
        .iter()
        .map(|t| {
            let mut v = serde_json::to_value(t).unwrap_or_default();
            let o = v.as_object_mut().expect("a struct");
            o.remove("bearer_token");
            o.insert("has_token".into(), (!t.bearer_token.is_empty()).into());
            o.insert("parameters".into(), serde_json::from_str::<Value>(&t.parameters).unwrap_or(Value::Null));
            v
        })
        .collect()
}

/// An MCP server from an agent or the web app; what it leaves out (its hidden
/// token and environment) kept from the saved one.
fn server_of(v: &Value, saved: &[McpServer]) -> Result<McpServer, String> {
    let mut v = v.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("has_token");
        o.remove("has_env");
        o.retain(|_, x| !x.is_null());
        o.entry("enabled").or_insert(true.into());
    }
    let mut s: McpServer = serde_json::from_value(v).map_err(|e| format!("not an MCP server: {e}"))?;
    if let Some(old) = saved.iter().find(|o| o.name == s.name) {
        if s.token.trim().is_empty() {
            s.token = old.token.clone();
        }
        if s.env.is_empty() {
            s.env = old.env.clone();
        }
    }
    s.check()?;
    Ok(s)
}

/// A tool from an agent's JSON: `parameters` as an object or a string.
fn spec(v: &Value) -> Result<ToolSpec, String> {
    let mut v = v.clone();
    if let Some(p) = v.get("parameters").filter(|p| p.is_object()) {
        v["parameters"] = p.to_string().into();
    }
    if let Some(o) = v.as_object_mut() {
        o.remove("has_token");
        o.retain(|_, x| !x.is_null());
    }
    let t: ToolSpec = serde_json::from_value(v).map_err(|e| format!("not a tool: {e}"))?;
    t.check()?;
    Ok(t)
}

/// One of the four, by name; the text an agent reads back, and whether it failed.
pub async fn run(backbone: &Backbone, name: &str, args: &Value) -> (String, bool) {
    match act(backbone, name, args).await {
        Ok(v) => (v, false),
        Err(e) => (e, true),
    }
}

async fn act(backbone: &Backbone, name: &str, args: &Value) -> Result<String, String> {
    let config = backbone.hello().await.map_err(|e| e.to_string())?.config;
    match name {
        "list_tools" => Ok(shown(&config.tools).to_string()),
        "test_tool" => test_tool(&config, args).await,
        "mcp_tools" => {
            let server = server_of(&args["server"], &config.mcp_servers)?;
            let tools = crate::runner::mcp_tools(&server).await.map_err(|e| format!("{e:#}"))?;
            Ok(shown(&tools).to_string())
        }
        "add_mcp_server" => {
            let server = server_of(args.get("server").unwrap_or(args), &config.mcp_servers)?;
            let found = crate::runner::mcp_tools(&server).await.map_err(|e| format!("could not reach {}: {e:#}", server.name))?;
            let mut config = config;
            let names: Vec<String> = found.iter().map(|t| t.name.clone()).collect();
            let old: Vec<ToolSpec> = config.tools.iter().filter(|t| t.server == server.name).cloned().collect();
            config.tools.retain(|t| !(t.kind == "mcp" && t.server == server.name));
            config.tools.extend(found.into_iter().map(|t| ToolSpec { enabled: old.iter().find(|o| o.name == t.name).is_none_or(|o| o.enabled), ..t }));
            config.mcp_servers.retain(|s| s.name != server.name);
            config.mcp_servers.push(server.clone());
            save(backbone, config).await?;
            Ok(format!("Added the MCP server `{}` with {} tools: {}", server.name, names.len(), names.join(", ")))
        }
        "save_tool" => {
            let tool = args.get("tool").filter(|t| t.is_object()).unwrap_or(args);
            // Agents write a code tool's imports and body; VESPER writes the rest.
            if tool["kind"] == "code" && tool["code"].as_str().is_some_and(|c| !c.trim().is_empty()) {
                return Err("for a code tool, send `imports` and `body` (the TypeScript statements inside run that set `result`), not `code`: VESPER writes the arguments' interface, the function head and the return".into());
            }
            let mut t = spec(tool)?;
            let mut config = config;
            match config.tools.iter_mut().find(|o| o.name == t.name) {
                Some(old) => {
                    if t.bearer_token.is_empty() {
                        t.bearer_token = std::mem::take(&mut old.bearer_token);
                    }
                    *old = t.clone();
                }
                None => config.tools.push(t.clone()),
            }
            save(backbone, config).await?;
            Ok(format!("Saved `{}`. Flows and the LLM can call it from the next call.", t.name))
        }
        "delete_tool" => {
            let name = args["name"].as_str().ok_or("give `name`")?;
            let mut config = config;
            let before = config.tools.len();
            config.tools.retain(|t| t.name != name);
            if config.tools.len() == before {
                return Err(format!("no tool named `{name}`"));
            }
            save(backbone, config).await?;
            Ok(format!("Deleted `{name}`."))
        }
        "template" => template_preview(&config, args),
        // The part of a code tool nobody edits, for the page to show.
        "code_layout" => {
            let mut v = args["tool"].clone();
            if let Some(p) = v.get("parameters").filter(|p| p.is_object()) {
                v["parameters"] = p.to_string().into();
            }
            if let Some(o) = v.as_object_mut() {
                o.remove("has_token");
                o.retain(|_, x| !x.is_null());
            }
            Ok(crate::runner::signature(&serde_json::from_value::<ToolSpec>(v).map_err(|e| format!("not a tool: {e}"))?))
        }
        "tests_all" => Ok(Value::Object(tests_read().await).to_string()),
        "tests_save" => {
            let name = args["name"].as_str().ok_or("give `name`")?;
            tests_write(name, args["cases"].clone()).await;
            Ok("saved".into())
        }
        "tests_make" => {
            let tool = spec(args.get("tool").ok_or("give `tool`")?)?;
            let cases = make_tests(&config, &tool).await?;
            tests_write(&tool.name, cases.clone()).await;
            Ok(cases.to_string())
        }
        other => Err(format!("no tool named `{other}`")),
    }
}

/// Run a tool once: a saved one (`name`), or `tool` as given (with `server`
/// for an MCP tool not saved yet).
async fn test_tool(config: &AppConfig, args: &Value) -> Result<String, String> {
    let mut servers = config.mcp_servers.clone();
    if let Some(s) = args.get("server").filter(|s| s.is_object()) {
        let s = server_of(s, &config.mcp_servers)?;
        servers.retain(|o| o.name != s.name);
        servers.push(s);
    }
    let tools = match args.get("tool").filter(|t| t.is_object()) {
        Some(t) => {
            let mut t = spec(t)?;
            if let Some(old) = config.tools.iter().find(|o| o.name == t.name).filter(|_| t.bearer_token.is_empty()) {
        t.bearer_token = old.bearer_token.clone();
            }
            vec![t]
        }
        None => config.tools.clone(),
    };
    let name = args.get("tool").and_then(|t| t["name"].as_str()).or(args["name"].as_str()).ok_or("give `name` (a saved tool) or `tool`")?;
    let arguments = match &args["arguments"] {
        Value::String(s) => s.clone(),
        Value::Null => "{}".into(),
        v => v.to_string(),
    };
    let mut runner = crate::runner::CallRunner::new(config, true);
    runner.servers = servers;
    let reply = openai_compat::call_tool(&tools, Some(&runner), name, &arguments).await;
    match serde_json::from_str::<Value>(&reply) {
        Ok(Value::Object(o)) if o.len() == 1 && o.contains_key("error") => Err(o["error"].as_str().unwrap_or("it failed").to_string()),
        _ => Ok(reply),
    }
        }

/// A template filled with the current settings (and the page's unsaved
/// variables): `{text}` or the reason it doesn't parse.
fn template_preview(config: &AppConfig, args: &Value) -> Result<String, String> {
    let text = args["text"].as_str().ok_or("give `text`")?;
    let mut ctx = config.context.clone();
    if let Ok(vars) = serde_json::from_value(args["variables"].clone()) {
        ctx.variables = vars;
    }
    ctx.settings = config.module_values(None);
    ctx.tts_guide = ctx.settings["tts"]["guide"].as_str().unwrap_or_default().to_string();
    ctx.tools_guide = vesper::traits::tools_guide(&config.tools);
    match args["items"].as_array() {
        Some(items) => vesper::context::source::preview_each(&ctx, text, items),
        None => vesper::context::source::preview(&ctx, text),
    }
}

// ── Test cases: per tool, next to the call data (they are not settings) ──

static TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn tests_path() -> std::path::PathBuf {
    crate::runner::data_dir().join("tool_tests.json")
}

async fn tests_read() -> serde_json::Map<String, Value> {
    let raw = tokio::fs::read(tests_path()).await.unwrap_or_default();
    serde_json::from_slice::<Value>(&raw).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

/// `name`'s cases (none: forgotten).
pub async fn tests_write(name: &str, cases: Value) {
    let _held = TESTS.lock().await;
    let mut all = tests_read().await;
    match cases.as_array() {
        Some(c) if !c.is_empty() => all.insert(name.into(), cases),
        _ => all.remove(name),
    };
    if let Err(e) = tokio::fs::write(tests_path(), Value::Object(all).to_string()).await {
        tracing::warn!(target: "vesperd", "tool tests not saved: {e}");
    }
}

pub async fn has_tests(name: &str) -> bool {
    tests_read().await.get(name).and_then(Value::as_array).is_some_and(|c| !c.is_empty())
}

/// The LLM VESPER thinks with, without tools.
pub(crate) fn thinker(config: &AppConfig) -> Result<std::sync::Arc<dyn vesper::traits::ThinkingEngine>, String> {
    let mut cfg = config.clone();
    cfg.tools.clear();
    vesper_http::Http::untraced().and_then(|h| crate::factory::build_llm(&h, &cfg, &cfg.llm.provider, &cfg.llm.model)).map_err(|e| format!("No LLM to think with: {e:#}"))
}

/// A few test cases for `tool` from its description and arguments, run at
/// once unless it would change things in the world (book, send, delete…).
pub async fn make_tests(config: &AppConfig, tool: &ToolSpec) -> Result<Value, String> {
    let llm = thinker(config)?;
    let schema = json!({ "type": "object", "additionalProperties": false, "required": ["side_effects", "cases"], "properties": {
        "side_effects": { "type": "boolean" },
        "cases": { "type": "array", "items": { "type": "object", "additionalProperties": false, "required": ["why", "args"], "properties": { "why": { "type": "string" }, "args": { "type": "string" } } } } } });
    let code: String = if tool.kind == "code" { crate::runner::source(tool).chars().take(4000).collect() } else { String::new() };
    let about = format!("Tool `{}` ({}): {}\nArguments (JSON Schema): {}\n{}", tool.name, if tool.kind.is_empty() { "http" } else { &tool.kind }, tool.description, tool.parameters, if code.is_empty() { String::new() } else { format!("Code:\n{code}") });
    let system = "Write 3 test cases for a tool a voice agent calls: a typical call, an edge case, and one more realistic one. \
        `args` is a JSON object (as a string) that fits the tool's JSON Schema, with realistic values. `why` says in a few words what it checks. \
        `side_effects` is true when calling the tool changes something in the world (books, buys, sends, posts, writes, deletes); reading or computing is false.";
    let answer = ask(&*llm, system, &about, &schema).await.map_err(|e| format!("{e:#}"))?;
    let safe = !answer["side_effects"].as_bool().unwrap_or(true);
    let mut cases = Vec::new();
    for c in answer["cases"].as_array().into_iter().flatten().take(5) {
        let args: Value = serde_json::from_str(c["args"].as_str().unwrap_or("{}")).unwrap_or(json!({}));
        let mut case = json!({ "why": c["why"], "args": args, "output": "", "status": "" });
        if safe {
            let (output, failed) = match test_tool(config, &json!({ "tool": tool, "arguments": args })).await {
                Ok(o) => (o, false),
                Err(e) => (e, true),
            };
            case["output"] = output.chars().take(2000).collect::<String>().into();
            case["status"] = if failed { "failed" } else { "passed" }.into();
        } else {
            case["note"] = "Not run: it may change things (book, send, delete…). Run it by hand.".into();
        }
        cases.push(case);
    }
    Ok(Value::Array(cases))
}

pub(crate) async fn save(backbone: &Backbone, config: AppConfig) -> Result<(), String> {
    config.validate().map_err(|e| format!("{e:#}"))?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    backbone.send(Cmd::SaveConfig(Box::new(config.clone()), tx));
    rx.await.map_err(|e| e.to_string())??;
    let _ = backbone.updates.send(Update::Settings(Box::new(config)));
    Ok(())
}

/// The four, as MCP lists them.
fn declarations() -> Value {
    let tool = json!({ "type": "object", "description": "A tool (see the server's instructions for the kinds)",
        "properties": { "kind": { "type": "string", "enum": ["code", "http"] }, "name": { "type": "string" }, "description": { "type": "string" }, "parameters": { "type": "object" },
            "imports": { "type": "string", "description": "code: TypeScript import lines (npm:/jsr: specifiers), usually none" }, "body": { "type": "string", "description": "code: the TypeScript statements inside run(args: Args), reading args.<name>, setting result" }, "background": { "type": "boolean" }, "on_done": { "type": "string", "enum": ["queue", "interrupt"] }, "timeout_s": { "type": "integer" },
            "url": { "type": "string" }, "method": { "type": "string", "enum": ["GET", "POST"] }, "bearer_token": { "type": "string" }, "enabled": { "type": "boolean" } },
        "required": ["kind", "name", "description", "parameters"] });
    let server = json!({ "type": "object", "properties": { "name": { "type": "string" }, "url": { "type": "string" }, "token": { "type": "string" }, "command": { "type": "string" }, "args": { "type": "array", "items": { "type": "string" } }, "env": { "type": "array", "items": { "type": "string" } } }, "required": ["name"] });
    json!([
        { "name": "list_tools", "description": "List VESPER's tools.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "test_tool", "description": "Call a tool once with example arguments and show its reply. Give `name` for a saved tool, or `tool` to try one before saving.",
          "inputSchema": { "type": "object", "properties": { "name": { "type": "string" }, "tool": tool, "arguments": { "type": "object" } } } },
        { "name": "save_tool", "description": "Add a tool to VESPER, or replace the one with the same name. It is checked first.", "inputSchema": { "type": "object", "properties": { "tool": tool }, "required": ["tool"] } },
        { "name": "delete_tool", "description": "Remove a tool from VESPER.", "inputSchema": { "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] } },
        { "name": "add_mcp_server", "description": "Connect an MCP server (remote url + token, or a local command + args + env) and add all its tools to VESPER.", "inputSchema": { "type": "object", "properties": { "server": server }, "required": ["server"] } },
    ])
}

/// An MCP JSON-RPC request (streamable HTTP, JSON replies): status and body.
pub async fn mcp(backbone: Backbone, token: String, auth: Option<String>, body: Vec<u8>) -> (u16, String) {
    if auth.as_deref().and_then(|a| a.strip_prefix("Bearer ")).map(str::trim) != Some(token.as_str()) {
        return (401, json!({ "error": "send Authorization: Bearer <VESPER's MCP token>" }).to_string());
    }
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        return (400, json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "not JSON" } }).to_string());
    };
    let Some(id) = req.get("id").cloned() else { return (202, String::new()) }; // a notification
    let params = &req["params"];
    let result = match req["method"].as_str().unwrap_or("") {
        "initialize" => Ok(json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "vesper", "version": env!("CARGO_PKG_VERSION") },
            "instructions": ABOUT,
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": declarations() })),
        "tools/call" => {
            let (text, failed) = run(&backbone, params["name"].as_str().unwrap_or(""), &params["arguments"]).await;
            Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": failed }))
        }
        m => Err(json!({ "code": -32601, "message": format!("no method {m}") })),
    };
    let reply = match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e }),
    };
    (200, reply.to_string())
}

/// The longest the agent works on one message.
const STEPS: usize = 8;

/// VESPER's own tool-making agent: answers `messages` (`[{role, content}]`),
/// calling the four as it goes; each step and the reply go to `tell`.
pub async fn agent(backbone: Backbone, id: String, messages: Value, tell: impl Fn(Value)) {
    let config = match backbone.hello().await {
        Ok(h) => h.config,
        Err(e) => return tell(json!({ "id": id, "done": true, "error": e.to_string() })),
    };
    let llm = match thinker(&config) {
        Ok(l) => l,
        Err(e) => return tell(json!({ "id": id, "done": true, "error": e })),
    };
    let system = format!(
        "You make tools for VESPER. {ABOUT}\n\nWork step by step. Each answer is one action: `reply` (talk to the user, and stop), or `list_tools`, `test_tool`, `save_tool`, `delete_tool`, `add_mcp_server` with `input` as that action's JSON arguments (a string).\n\
         test_tool input: {{\"tool\": {{kind, name, description, parameters, imports+body | url+method}}, \"arguments\": {{…}}}} — always test with realistic example arguments before saving; if it fails, fix the body or imports and test again.\n\
         save_tool input: {{\"tool\": {{…, enabled: true}}}}. delete_tool input: {{\"name\": …}}. add_mcp_server input: {{\"server\": {{name, url, token}} or {{name, command, args, env}}}}.\n\
         Prefer a code tool calling a public API with fetch; if an API needs a key the user hasn't given, ask for it. If test_tool reports a TypeScript error (TS…), fix the types and test again.\n\
         Making a tool means: test it until it works, then save it with save_tool, and only then reply. Reply earlier only to ask a question you can't decide, or when it can't be done.\n\
         `say` is a short line the user sees for this step; with `reply`, `say` is your whole answer (list what you found, don't just announce it). Ask before deleting."
    );
    let schema = json!({ "type": "object", "additionalProperties": false, "required": ["say", "action", "input"],
        "properties": { "say": { "type": "string" }, "action": { "type": "string", "enum": ["reply", "list_tools", "test_tool", "save_tool", "delete_tool"] }, "input": { "type": "string" } } });
    let mut transcript: String = messages.as_array().into_iter().flatten().map(|m| format!("{}: {}\n", m["role"].as_str().unwrap_or("user"), m["content"].as_str().unwrap_or(""))).collect();
    transcript = format!("Tools now: {}\n\nConversation:\n{transcript}", shown(&config.tools));
    for _ in 0..STEPS {
        let answer = match ask(&*llm, &system, &transcript, &schema).await {
            Ok(a) => a,
            Err(e) => return tell(json!({ "id": id, "done": true, "error": format!("{e:#}") })),
        };
        let (say, action) = (answer["say"].as_str().unwrap_or("").to_string(), answer["action"].as_str().unwrap_or("reply"));
        if action == "reply" {
            return tell(json!({ "id": id, "done": true, "reply": say }));
        }
        let input: Value = serde_json::from_str(answer["input"].as_str().unwrap_or("{}")).unwrap_or(json!({}));
        let (result, failed) = run(&backbone, action, &input).await;
        let short: String = result.chars().take(4000).collect();
        tell(json!({ "id": id, "step": { "say": say, "action": action, "input": input, "result": short.chars().take(600).collect::<String>(), "failed": failed } }));
        transcript.push_str(&format!("assistant ({action}): {say}\n{action} {} → {}\n", input, short));
    }
    tell(json!({ "id": id, "done": true, "reply": "I stopped after several steps — tell me how to go on." }));
}

pub(crate) async fn ask(llm: &dyn vesper::traits::ThinkingEngine, system: &str, transcript: &str, schema: &Value) -> anyhow::Result<Value> {
    let mut tokens = llm.generate_json(system, &[vesper::media::Part::Text(transcript.to_string())], schema).await?;
    let mut text = String::new();
    while let Some(t) = tokens.next().await {
        text.push_str(&t?);
    }
    let start = text.find('{').unwrap_or(0);
    let end = text.rfind('}').map_or(text.len(), |e| e + 1);
    Ok(serde_json::from_str(&text[start..end.max(start)])?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_from_an_agent() {
        let t = spec(&json!({ "name": "weather", "description": "Today's weather", "url": "https://example.com/w", "method": "GET", "parameters": { "type": "object", "properties": {} }, "has_token": false })).unwrap();
        assert!(t.parameters.starts_with('{') && t.enabled);
        assert!(spec(&json!({ "name": "bad name", "description": "x", "url": "https://e.com", "method": "GET" })).is_err());
        assert!(spec(&json!({ "name": "x", "description": "x", "url": "ftp://e.com", "method": "GET" })).is_err());
    }
}
