//! Runs the tools that are not HTTP endpoints: TypeScript (`code`, on Deno) in a sandbox,
//! and MCP servers' tools (remote over HTTP, local over stdio). Local MCP
//! servers stay up between calls; a background tool's result reaches its call
//! as an event.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{bail, Context};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{watch, Mutex};
use vesper::traits::{McpServer, ToolRunner, ToolSpec};

use crate::backbone::Live;

/// Runs a code tool: checks the arguments against its schema (TypeScript's
/// types hold only while compiling), calls `run(args)`, and prints what it
/// returns (its own logs go to stderr).
const HARNESS: &str = r#"import { run } from "./tool.ts";
import schema from "./schema.json" with { type: "json" };

type Schema = { type?: string; enum?: unknown[]; properties?: Record<string, Schema>; required?: string[]; items?: Schema };
function check(v: unknown, s: Schema, at: string): string | null {
  if (v === undefined || v === null) return null;
  if (s.enum && !s.enum.includes(v)) return `${at} must be one of ${s.enum.map((x) => JSON.stringify(x)).join(", ")}`;
  const t = s.type;
  if ((t === "number" || t === "integer") && typeof v !== "number") return `${at} must be a number`;
  if (t === "integer" && !Number.isInteger(v)) return `${at} must be a whole number`;
  if (t === "string" && typeof v !== "string") return `${at} must be text`;
  if (t === "boolean" && typeof v !== "boolean") return `${at} must be true or false`;
  if (t === "array") {
    if (!Array.isArray(v)) return `${at} must be a list`;
    for (const [i, x] of v.entries()) { const e = s.items ? check(x, s.items, `${at}[${i}]`) : null; if (e) return e; }
  }
  if (t === "object") {
    if (typeof v !== "object" || Array.isArray(v)) return `${at} must be an object`;
    const o = v as Record<string, unknown>;
    for (const r of s.required ?? []) if (o[r] === undefined || o[r] === null) return `${at}.${r} is required`;
    for (const [k, p] of Object.entries(s.properties ?? {})) { const e = check(o[k], p, `${at}.${k}`); if (e) return e; }
  }
  return null;
}

const out = new TextEncoder();
console.log = (...a: unknown[]) => console.error(...a);
const args = JSON.parse((await new Response(Deno.stdin.readable).text()) || "{}");
const wrong = check(args, schema as Schema, "args");
if (wrong) { console.error(`validation error: ${wrong}`); Deno.exit(2); }
const result = await run(args);
await Deno.stdout.write(out.encode(typeof result === "string" ? result : JSON.stringify(result ?? null)));
"#;
/// The most of a tool's reply kept.
const MAX_REPLY: usize = 16 * 1024;
const MCP_TIMEOUT: Duration = Duration::from_secs(60);
/// A local server's first start may download it (`npx`, `uvx`).
const MCP_START: Duration = Duration::from_secs(180);

/// An MCP server's connection (none until first used), and what it was opened with.
type Slot = Arc<Mutex<Option<(McpServer, Conn)>>>;

/// One per process.
pub struct Runner {
    live: OnceLock<watch::Receiver<Vec<Live>>>,
    mcp: Mutex<HashMap<String, Slot>>,
    http: reqwest::Client,
}

pub fn shared() -> Arc<Runner> {
    static RUNNER: OnceLock<Arc<Runner>> = OnceLock::new();
    RUNNER
        .get_or_init(|| Arc::new(Runner { live: OnceLock::new(), mcp: Mutex::default(), http: reqwest::Client::builder().timeout(MCP_TIMEOUT).build().expect("an HTTP client") }))
        .clone()
}

impl Runner {
    /// Where background tools find the call to tell.
    pub fn watch(&self, live: watch::Receiver<Vec<Live>>) {
        let _ = self.live.set(live);
    }
}

/// The runner a call's LLM uses: with that config's MCP servers.
#[derive(Clone)]
pub struct CallRunner {
    pub servers: Vec<McpServer>,
    /// The call's settings: what `decide()` in code mode asks System 1 with.
    pub config: Option<Arc<vesper_link::AppConfig>>,
    /// Tests: a background tool runs to the end and answers.
    pub foreground: bool,
    /// The call it serves (its background tools report back to it).
    pub call: Option<uuid::Uuid>,
}

impl CallRunner {
    pub fn new(config: &vesper_link::AppConfig, foreground: bool) -> Self {
        Self { servers: config.mcp_servers.clone(), config: Some(Arc::new(config.clone())), foreground, call: None }
    }
}

#[async_trait::async_trait]
impl ToolRunner for CallRunner {
    async fn run(&self, tool: &ToolSpec, arguments: &str) -> anyhow::Result<String> {
        let args: Value = if arguments.trim().is_empty() { json!({}) } else { serde_json::from_str(arguments).context("the arguments are not JSON")? };
        if tool.background && !self.foreground {
            let runner = CallRunner { foreground: true, ..self.clone() };
            return Ok(background(tool.clone(), args, runner));
        }
        self.now(tool, args).await
    }

    /// Code mode is offered when there is something to call or a state to set.
    fn code_api(&self, tools: &[ToolSpec], local: Option<&Arc<dyn vesper::traits::LocalTools>>) -> Option<String> {
        (which("deno").is_some() && (tools.iter().any(|t| t.enabled) || local.is_some_and(|l| !l.declarations().is_empty()))).then(|| crate::repl::api(tools, local))
    }

    async fn run_code(&self, code: &str, tools: &[ToolSpec], local: Option<Arc<dyn vesper::traits::LocalTools>>) -> String {
        let api = crate::repl::api(tools, local.as_ref());
        crate::repl::run(self.call, code, &api, local, |ask| async move {
            match ask {
                crate::repl::Ask::Tool { name, args } => {
                    let tool = tools.iter().find(|t| t.enabled && t.name == name).with_context(|| format!("no tool named {name}"))?;
                    let text = self.run(tool, &args.to_string()).await?;
                    Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
                }
                crate::repl::Ask::Decide { question, choices, context } => self.decide(&question, &choices, &context).await,
            }
        })
        .await
    }
}

impl CallRunner {
    /// System 1 picks one of `choices` (its decisions API, as the call's judge).
    async fn decide(&self, question: &str, choices: &[String], context: &str) -> anyhow::Result<Value> {
        anyhow::ensure!(!choices.is_empty(), "decide() needs at least one choice");
        let cfg = self.config.as_ref().context("no System 1 here")?;
        let (judge, _) = crate::factory::build_judge(&vesper_http::Http::untraced()?, cfg)?;
        let criteria: serde_json::Map<String, Value> = choices.iter().map(|c| (c.clone(), json!(c))).collect();
        let questions = json!({ "answer": { "type": "choice", "instructions": question, "criteria": criteria } });
        let state = vec![vesper::media::Part::Text(if context.trim().is_empty() { question.to_string() } else { context.to_string() })];
        let answers = judge.ask(&state, &questions).await?;
        let pick = answers.get("answer").and_then(|a| a["choice"].as_str().or_else(|| a.as_str())).map(str::to_string).context("System 1 gave no choice")?;
        anyhow::ensure!(choices.contains(&pick), "System 1 answered {pick}, not one of the choices");
        Ok(Value::String(pick))
    }
}

impl CallRunner {
    /// Run `tool` to the end.
    async fn now(&self, tool: &ToolSpec, args: Value) -> anyhow::Result<String> {
        match tool.kind.as_str() {
            "" | "http" => {
                let once = ToolSpec { background: false, ..tool.clone() };
                let reply = openai_compat::call_tool(std::slice::from_ref(&once), None, &once.name, &args.to_string()).await;
                match serde_json::from_str::<Value>(&reply) {
                    Ok(Value::Object(o)) if o.len() == 1 && o.contains_key("error") => bail!("{}", o["error"].as_str().unwrap_or("it failed")),
                    _ => Ok(reply),
                }
            }
            "code" => run_code(tool, &args).await,
            "mcp" => {
                let server = self.servers.iter().find(|s| s.name == tool.server).with_context(|| format!("no MCP server named {}", tool.server))?;
                anyhow::ensure!(server.enabled, "the MCP server {} is turned off", server.name);
                mcp_call(server, &tool.mcp_tool, args).await
            }
            k => bail!("no runner for {k} tools"),
        }
    }
}

/// Start `tool` and answer with its task id; the result goes to the call it
/// started in, as an event (after an interrupt, if it says so).
fn background(tool: ToolSpec, args: Value, runner: CallRunner) -> String {
    let id = format!("task_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    // Its own call (without one: the only call running).
    let director = shared().live.get().and_then(|l| {
        let calls = l.borrow();
        match runner.call {
            Some(id) => calls.iter().find(|c| c.call_id == id).map(|c| c.director.clone()),
            None => (calls.len() == 1).then(|| calls[0].director.clone()),
        }
    });
    let task = id.clone();
    tokio::spawn(async move {
        let text = match runner.now(&tool, args).await {
            Ok(r) => format!("Background task {task} ({}) finished: {r}", tool.name),
            Err(e) => format!("Background task {task} ({}) failed: {e:#}", tool.name),
        };
        tracing::info!(target: "vesperd", tool = %tool.name, %task, "🧵 background tool done");
        let Some(director) = director else { return tracing::info!(target: "vesperd", %task, "no call to tell: {text}") };
        if tool.on_done == "interrupt" {
            director.interrupt();
        }
        if let Err(e) = director.insert_event(text).await {
            tracing::info!(target: "vesperd", %task, "its call has ended: {e}");
        }
    });
    json!({ "task_id": id, "status": "running", "note": "It runs in the background; its result arrives as an event. Tell the caller you're on it." }).to_string()
}

pub fn data_dir() -> PathBuf {
    vesper_link::local::socket_path().parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

/// `name` on the PATH, or where installers usually put it.
pub(crate) fn which(name: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .chain([PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin"), home.join(".local/bin"), home.join(".cargo/bin")])
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// `program args` in `dir` (its home), sandboxed where the OS can: it may
/// write only there and in `cache`, and not read the rest of the user's home
/// (configs, keys, call history); the network stays open.
// ponytail: no memory cap and no OS sandbox without sandbox-exec (macOS) or bwrap (Linux); add rlimits / install bubblewrap on servers
pub(crate) fn sandboxed(program: &Path, args: &[String], dir: &Path, cache: &Path, env: &[String]) -> Command {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut cmd = if cfg!(target_os = "macos") && Path::new("/usr/bin/sandbox-exec").exists() {
        let q = |p: &Path| format!("\"{}\"", p.display().to_string().replace('"', ""));
        let profile = format!(
            "(version 1)(allow default)\
             (deny file-write*)(allow file-write* (subpath {dir}) (subpath {cache}) (subpath \"/private/tmp\") (subpath \"/private/var/folders\") (subpath \"/dev\"))\
             (deny file-read* (subpath {home}))(allow file-read* (subpath {dir}) (subpath {cache}) (subpath {uvpy}) (literal {home}))",
            dir = q(dir),
            cache = q(cache),
            home = q(&home),
            uvpy = q(&home.join(".local/share/uv")),
        );
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.arg("-p").arg(profile).arg(program).args(args);
        c
    } else if let Some(bwrap) = which("bwrap").filter(|_| cfg!(target_os = "linux")) {
        let mut c = Command::new(bwrap);
        c.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"]).arg("--tmpfs").arg(&home);
        for d in [dir, cache] {
            c.arg("--bind").arg(d).arg(d);
        }
        c.args(["--unshare-pid", "--die-with-parent", "--new-session"]).arg(program).args(args);
        c
    } else {
        tracing::warn!(target: "vesperd", "no OS sandbox here (install bubblewrap): {} runs with VESPER's rights", program.display());
        let mut c = Command::new(program);
        c.args(args);
        c
    };
    let path = std::env::var("PATH").unwrap_or_default();
    cmd.env_clear()
        .env("PATH", format!("{path}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"))
        .env("HOME", dir)
        .env("TMPDIR", dir.join("tmp"))
        .env("UV_CACHE_DIR", cache)
        .env("LANG", "C.UTF-8")
        .current_dir(dir)
        .kill_on_drop(true);
    for kv in env {
        if let Some((k, v)) = kv.split_once('=') {
            cmd.env(k.trim(), v);
        }
    }
    cmd
}

/// A code tool's whole TypeScript: its imports, then what VESPER writes from
/// its arguments and description, then its body (which sets `result`).
pub fn source(tool: &ToolSpec) -> String {
    let body: String = tool.body.trim_end().lines().map(|l| if l.trim().is_empty() { "\n".to_string() } else { format!("  {l}\n") }).collect();
    format!("{}{}{}  return result;\n}}\n", if tool.imports.trim().is_empty() { String::new() } else { format!("{}\n\n", tool.imports.trim_end()) }, signature(tool), body)
}

/// What VESPER writes and nobody edits: the arguments' interface and the
/// function's head (from the tool's parameters and description).
pub fn signature(tool: &ToolSpec) -> String {
    let schema: Value = serde_json::from_str(&tool.parameters).unwrap_or_else(|_| json!({}));
    let doc = tool.description.trim().replace("*/", "*\\/");
    format!(
        "/** What VESPER passes in: the tool's arguments. */\nexport interface Args {}\n\n/** {} */\nexport async function run(args: Args): Promise<unknown> {{\n  let result: unknown = undefined;\n",
        ts_fields(&schema, 0),
        if doc.is_empty() { "(no description yet)".into() } else { doc }
    )
}

/// An object schema's fields as a TypeScript type literal.
fn ts_fields(schema: &Value, depth: usize) -> String {
    let pad = "  ".repeat(depth + 1);
    let required: Vec<&str> = schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let props = schema["properties"].as_object().cloned().unwrap_or_default();
    if props.is_empty() {
        return "{}".into();
    }
    let lines: String = props
        .iter()
        .map(|(field, p)| {
            let doc = p["description"].as_str().filter(|d| !d.trim().is_empty()).map(|d| format!("{pad}/** {} */\n", d.trim().replace("*/", "*\\/"))).unwrap_or_default();
            let name = if field.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !field.starts_with(|c: char| c.is_ascii_digit()) { field.clone() } else { serde_json::to_string(field).unwrap_or_default() };
            format!("{doc}{pad}{name}{}: {};\n", if required.contains(&field.as_str()) { "" } else { "?" }, ts_type(p, depth + 1))
        })
        .collect();
    format!("{{\n{lines}{}}}", "  ".repeat(depth))
}

/// A JSON Schema's TypeScript type.
pub fn ts_type(p: &Value, depth: usize) -> String {
    if let Some(choices) = p["enum"].as_array() {
        return choices.iter().map(|c| serde_json::to_string(c).unwrap_or_default()).collect::<Vec<_>>().join(" | ");
    }
    // `["number", "null"]`: the type, and whether it may be null (the caller adds `| null`).
    let t = p["type"].as_str().or_else(|| p["type"].as_array().and_then(|a| a.iter().filter_map(Value::as_str).find(|t| *t != "null"))).unwrap_or("string");
    match t {
        "number" | "integer" => "number".into(),
        "boolean" => "boolean".into(),
        "array" => {
            let inner = ts_type(&p["items"], depth);
            if inner.contains(' ') { format!("Array<{inner}>") } else { format!("{inner}[]") }
        }
        "object" if p.get("properties").is_some() => ts_fields(p, depth),
        "object" => "Record<string, unknown>".into(),
        _ => "string".into(),
    }
}

/// Run a code tool once: `run(args)`'s reply, or what went wrong (a type
/// error from the compiler included).
pub async fn run_code(tool: &ToolSpec, args: &Value) -> anyhow::Result<String> {
    anyhow::ensure!(tool.code.trim().is_empty() || !tool.code.contains("def run"), "this tool is still in Python: ask the tool agent to rewrite it in TypeScript");
    let dir = data_dir().join("tools").join(&tool.name);
    let cache = data_dir().join("deno-cache");
    for d in [&dir.join("tmp"), &cache] {
        tokio::fs::create_dir_all(d).await?;
    }
    let schema = serde_json::from_str::<Value>(&tool.parameters).unwrap_or_else(|_| json!({ "type": "object" }));
    tokio::fs::write(dir.join("tool.ts"), source(tool)).await?;
    tokio::fs::write(dir.join("schema.json"), schema.to_string()).await?;
    tokio::fs::write(dir.join("main.ts"), HARNESS).await?;
    let deno = which("deno").context("Deno is not installed (brew install deno)")?;
    let flags: Vec<String> = ["run", "--check", "--quiet", "--no-prompt", "--no-config", "--allow-net", "main.ts"].map(String::from).to_vec();
    let env = [format!("DENO_DIR={}", cache.display()), "DENO_NO_UPDATE_CHECK=1".into(), "NO_COLOR=1".into()];
    let mut child = sandboxed(&deno, &flags, &dir, &cache, &env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("starting Deno")?;
    let mut stdin = child.stdin.take().expect("piped");
    stdin.write_all(args.to_string().as_bytes()).await?;
    drop(stdin);
    let limit = Duration::from_secs(match tool.timeout_s {
        0 if tool.background => 600,
        0 => 30,
        s => s as u64,
    });
    let out = tokio::time::timeout(limit, child.wait_with_output()).await.map_err(|_| anyhow::anyhow!("it ran past {} s", limit.as_secs()))??;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    if !out.status.success() {
        let err = text(&out.stderr).replace(&dir.display().to_string(), ".");
        let tail: String = err.chars().rev().take(1500).collect::<Vec<_>>().into_iter().rev().collect();
        bail!("it failed ({}): {tail}", out.status);
    }
    Ok(text(&out.stdout).chars().take(MAX_REPLY).collect())
}

// ── MCP client ──────────────────────────────────────────────────────────────

enum Conn {
    Remote { session: Option<String>, next: u64 },
    Local(Box<LocalConn>),
}

/// A local server's process, its input, its output lines.
struct LocalConn {
    _child: Child,
    stdin: ChildStdin,
    out: tokio::io::Lines<BufReader<ChildStdout>>,
    next: u64,
}

const INIT: &str = r#"{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"vesper","version":"0.1"}}"#;

impl Conn {
    async fn open(server: &McpServer) -> anyhow::Result<Self> {
        let mut conn = if server.command.trim().is_empty() {
            Conn::Remote { session: None, next: 0 }
        } else {
            let dir = data_dir().join("mcp").join(&server.name);
            tokio::fs::create_dir_all(dir.join("tmp")).await?;
            let program = which(server.command.trim()).unwrap_or_else(|| PathBuf::from(server.command.trim()));
            let log = std::fs::File::create(dir.join("stderr.log"))?;
            let mut child = sandboxed(&program, &server.args, &dir, &data_dir().join("uv-cache"), &server.env)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(log)
                .spawn()
                .with_context(|| format!("starting {}", server.command))?;
            let (stdin, out) = (child.stdin.take().expect("piped"), BufReader::new(child.stdout.take().expect("piped")).lines());
            Conn::Local(Box::new(LocalConn { _child: child, stdin, out, next: 0 }))
        };
        tokio::time::timeout(MCP_START, conn.call(server, "initialize", serde_json::from_str(INIT)?)).await.map_err(|_| anyhow::anyhow!("{} did not start in time", server.name))??;
        conn.notify(server, "notifications/initialized").await?;
        Ok(conn)
    }

    async fn notify(&mut self, server: &McpServer, method: &str) -> anyhow::Result<()> {
        let msg = json!({ "jsonrpc": "2.0", "method": method });
        match self {
            Conn::Remote { session, .. } => post(server, session, &msg).await.map(|_| ()),
            Conn::Local(l) => Ok(l.stdin.write_all(format!("{msg}\n").as_bytes()).await?),
        }
    }

    async fn call(&mut self, server: &McpServer, method: &str, params: Value) -> anyhow::Result<Value> {
        let reply = match self {
            Conn::Remote { session, next } => {
                *next += 1;
                post(server, session, &json!({ "jsonrpc": "2.0", "id": *next, "method": method, "params": params })).await?.context("no reply")?
            }
            Conn::Local(l) => {
                l.next += 1;
                let id = l.next;
                l.stdin.write_all(format!("{}\n", json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).as_bytes()).await?;
                loop {
                    let line = l.out.next_line().await?.context("the server stopped")?;
                    match serde_json::from_str::<Value>(&line) {
                        Ok(m) if m["id"] == id && m.get("method").is_none() => break m,
                        _ => continue, // its notifications, logs and requests
                    }
                }
            }
        };
        match reply.get("error") {
            Some(e) => bail!("{}", e["message"].as_str().unwrap_or("error")),
            None => Ok(reply["result"].clone()),
        }
    }
}

/// One JSON-RPC message over streamable HTTP; the reply to it (JSON or SSE).
async fn post(server: &McpServer, session: &mut Option<String>, msg: &Value) -> anyhow::Result<Option<Value>> {
    let mut req = shared().http.post(server.url.trim()).header("Accept", "application/json, text/event-stream").header("MCP-Protocol-Version", "2025-06-18").json(msg);
    if !server.token.trim().is_empty() {
        req = req.bearer_auth(server.token.trim());
    }
    if let Some(s) = session.as_deref() {
        req = req.header("Mcp-Session-Id", s);
    }
    let resp = req.send().await?;
    if let Some(s) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
        *session = Some(s.to_string());
    }
    let (status, sse) = (resp.status(), resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|c| c.contains("event-stream")));
    let body = resp.text().await?;
    anyhow::ensure!(status.is_success(), "{status}: {}", body.chars().take(300).collect::<String>());
    if msg.get("id").is_none() {
        return Ok(None);
    }
    Ok(if sse {
        body.lines().filter_map(|l| l.strip_prefix("data:")).filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok()).find(|m| m["id"] == msg["id"])
    } else {
        Some(serde_json::from_str(&body)?)
    })
}

/// `method` on `server`, over its open connection (opened, or reopened once).
async fn rpc(server: &McpServer, method: &str, params: Value) -> anyhow::Result<Value> {
    let slot = shared().mcp.lock().await.entry(server.name.clone()).or_default().clone();
    let mut held = slot.lock().await; // ponytail: one request at a time per server
    for retry in [false, true] {
        if held.as_ref().is_none_or(|(s, _)| s != server) {
            *held = Some((server.clone(), Conn::open(server).await?));
        }
        let (_, conn) = held.as_mut().expect("just opened");
        match tokio::time::timeout(MCP_TIMEOUT, conn.call(server, method, params.clone())).await.unwrap_or_else(|_| Err(anyhow::anyhow!("no answer in {} s", MCP_TIMEOUT.as_secs()))) {
            Ok(v) => return Ok(v),
            Err(e) if !retry => {
                tracing::info!(target: "vesperd", server = %server.name, "MCP connection dropped, reopening: {e:#}");
                *held = None;
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// Call `tool` on `server`: its text.
pub async fn mcp_call(server: &McpServer, tool: &str, args: Value) -> anyhow::Result<String> {
    let r = rpc(server, "tools/call", json!({ "name": tool, "arguments": args })).await?;
    let text: Vec<String> = r["content"].as_array().into_iter().flatten().map(|c| c["text"].as_str().map_or_else(|| c.to_string(), str::to_string)).collect();
    let text = if text.is_empty() { r.get("structuredContent").map(Value::to_string).unwrap_or_default() } else { text.join("\n") };
    anyhow::ensure!(r["isError"] != true, "{text}");
    Ok(text.chars().take(MAX_REPLY).collect())
}

/// `server`'s tools, as VESPER's (`<server>_<tool>`).
pub async fn mcp_tools(server: &McpServer) -> anyhow::Result<Vec<ToolSpec>> {
    let (mut tools, mut cursor) = (Vec::new(), None::<String>);
    loop {
        let r = rpc(server, "tools/list", cursor.as_ref().map_or_else(|| json!({}), |c| json!({ "cursor": c }))).await?;
        for t in r["tools"].as_array().into_iter().flatten() {
            let remote = t["name"].as_str().unwrap_or_default();
            let name: String = format!("{}_{remote}", server.name).chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).take(64).collect();
            let description = t["description"].as_str().filter(|d| !d.trim().is_empty()).unwrap_or(remote);
            let parameters = t.get("inputSchema").filter(|s| s.is_object()).cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            tools.push(ToolSpec { name, description: description.into(), parameters: parameters.to_string(), kind: "mcp".into(), server: server.name.clone(), mcp_tool: remote.into(), method: String::new(), ..Default::default() });
        }
        match r["nextCursor"].as_str() {
            Some(c) if !c.is_empty() => cursor = Some(c.into()),
            _ => return Ok(tools),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_typescript_is_built_from_the_settings() {
        let tool = ToolSpec {
            name: "weather".into(),
            description: "Weather in a city".into(),
            parameters: r#"{"type":"object","properties":{"city":{"type":"string","description":"The city"},"units":{"type":"string","enum":["metric","imperial"]},"home":{"type":"object","properties":{"zip":{"type":"integer"}},"required":["zip"]},"tags":{"type":"array","items":{"type":"string"}}},"required":["city"]}"#.into(),
            kind: "code".into(),
            imports: "import { format } from \"jsr:@std/fmt/duration\";".into(),
            body: "result = args.city;\n\nif (args.units) result += args.units;".into(),
            ..Default::default()
        };
        let src = source(&tool);
        for want in ["export interface Args {", "  /** The city */\n  city: string;", "  units?: \"metric\" | \"imperial\";", "  home?: {\n    zip: number;\n  };", "  tags?: string[];", "/** Weather in a city */\nexport async function run(args: Args): Promise<unknown> {\n  let result: unknown = undefined;\n  result = args.city;\n\n  if (args.units) result += args.units;\n  return result;\n}"] {
            assert!(src.contains(want), "missing {want:?} in:\n{src}");
        }
        assert!(src.starts_with("import { format }"));
    }

    /// Real TypeScript on Deno (skipped where Deno is missing): typed, checked, sandboxed.
    #[tokio::test]
    async fn a_code_tool_runs() {
        if which("deno").is_none() {
            return;
        }
        std::env::set_var("VESPER_SOCKET", std::env::temp_dir().join("vesper-runner-test").join("s.sock"));
        let params = r#"{"type":"object","properties":{"a":{"type":"number"},"b":{"type":"number"}},"required":["a","b"]}"#;
        let tool = ToolSpec { name: "adder".into(), description: "adds".into(), kind: "code".into(), parameters: params.into(), body: "console.log(\"noise\");\nresult = { sum: args.a + args.b };".into(), ..Default::default() };
        assert_eq!(run_code(&tool, &json!({ "a": 2, "b": 3 })).await.unwrap(), r#"{"sum":5}"#);
        // The compiler refuses a type error before anything runs.
        let wrong = ToolSpec { body: "const n: number = args.a.toUpperCase();\nresult = n;".into(), ..tool.clone() };
        assert!(format!("{:#}", run_code(&wrong, &json!({ "a": 1, "b": 2 })).await.unwrap_err()).contains("TS2339"));
        // Arguments are checked against the schema when it runs.
        assert!(format!("{:#}", run_code(&tool, &json!({ "a": "two", "b": 3 })).await.unwrap_err()).contains("args.a must be a number"));
        let broken = ToolSpec { body: "throw new Error(\"nope\");".into(), ..tool.clone() };
        assert!(format!("{:#}", run_code(&broken, &json!({ "a": 1, "b": 2 })).await.unwrap_err()).contains("nope"));
        // In a call, a background tool answers with its task id at once.
        let slow = ToolSpec { name: "slow".into(), body: "result = \"late\";".into(), background: true, ..tool };
        let reply = CallRunner { servers: vec![], config: None, foreground: false, call: None }.run(&slow, "{}").await.unwrap();
        assert!(reply.contains("task_") && reply.contains("running"), "{reply}");
    }
}
