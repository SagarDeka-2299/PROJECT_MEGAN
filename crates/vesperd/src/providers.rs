//! Providers from the web app: their model lists, and the setup agent that
//! finds how to reach a new API, tries it with sample data and saves it.
//!
//! The agent never sees the secret: it writes `{key}`, which is filled in
//! here — and only for addresses on the provider's own domain.

use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;
use vesper::trace::Task;
use vesper_http::Http;
use vesper_link::AppConfig;
use vesper_wire::{fill, fill_str, Vars};

use crate::backbone::Backbone;

/// The setup agent's longest run.
const STEPS: usize = 20;
/// 16 kHz mono speech, as the model checks use.
const CLIP: &[u8] = include_bytes!("check_clip.wav");

/// `action` from the web app; every answer goes to `tell` with `id`.
pub async fn op(backbone: Backbone, id: String, action: String, args: Value, tell: impl Fn(Value)) {
    let config = match backbone.hello().await {
        Ok(h) => h.config,
        Err(e) => return tell(json!({ "id": id, "done": true, "ok": false, "error": e.to_string() })),
    };
    match action.as_str() {
        "list_models" => {
            let found = list(&config, args["provider"].as_str().unwrap_or(""), args["task"].as_str().unwrap_or("")).await;
            tell(match found {
                Ok(models) => json!({ "id": id, "done": true, "ok": true, "models": models }),
                Err(e) => json!({ "id": id, "done": true, "ok": false, "error": format!("{e:#}") }),
            })
        }
        "list_voices" => tell(match voices(&config, args["provider"].as_str().unwrap_or("")).await {
            Ok(voices) => json!({ "id": id, "done": true, "ok": true, "voices": voices }),
            Err(e) => json!({ "id": id, "done": true, "ok": false, "error": format!("{e:#}") }),
        }),
        "setup" => setup(&backbone, config, &id, &args, &tell).await,
        other => tell(json!({ "id": id, "done": true, "ok": false, "error": format!("unknown action {other}") })),
    }
}

// ── Model lists ────────────────────────────────────────────────────────────

/// `name`'s models for `task`, as its list API gives them:
/// `[{id, name, price, voices}]`.
pub async fn list(config: &AppConfig, name: &str, task: &str) -> anyhow::Result<Vec<Value>> {
    let p = config.provider(name)?;
    let l = p.listing().ok_or_else(|| anyhow::anyhow!("It has no list of models: add them by name"))?;
    let vars = vars(&p.base_url, &p.api_key);
    let url = l.tasks.get(task).map(|f| f.url.as_str()).filter(|u| !u.is_empty()).unwrap_or(&l.url);
    let http = Http::untraced()?;
    let mut call = http.call(Task::Llm, name, &p.base_url, "", "Models").get(fill_str(url, &vars));
    for (k, v) in &l.headers {
        call = call.header(k, fill_str(v, &vars));
    }
    let raw = call.send().await?;
    let body: Value = serde_json::from_slice(&raw)?;
    let items = if l.items.is_empty() { Some(&body) } else { body.pointer(&l.items) };
    let items = items.and_then(Value::as_array).ok_or_else(|| anyhow::anyhow!("no list at {}", if l.items.is_empty() { "the top" } else { &l.items }))?;
    let text = |v: Option<&Value>| match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let per_m = |v: Option<&Value>| text(v).parse::<f64>().ok().map(|x| (x * 1e6 * 100.0).round() / 100.0);
    Ok(items
        .iter()
        .filter_map(|item| {
            let id = text(item.pointer(&l.id));
            let id = id.strip_prefix(l.trim.as_str()).unwrap_or(&id).to_string();
            (!id.is_empty() && l.fits(task, &id, item)).then_some((id, item))
        })
        .take(2_000)
        .map(|(id, item)| {
            let name = if l.name.is_empty() { String::new() } else { text(item.pointer(&l.name)) };
            let voices: Vec<String> = if l.voices.is_empty() { Vec::new() } else { item.pointer(&l.voices).and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect() };
            let price = match (per_m(item.pointer(&l.price_in)), per_m(item.pointer(&l.price_out))) {
                (Some(a), Some(b)) if a + b == 0.0 => "Free".to_string(),
                (Some(a), Some(b)) => format!("${a} in · ${b} out / 1M"),
                _ => String::new(),
            };
            json!({ "id": id, "name": if name.is_empty() { id.clone() } else { name }, "price": price, "voices": voices })
        })
        .collect())
}

/// Only `{base}` (the key filled later, for the right site).
fn base_only(base: &str) -> Vars {
    json!({ "base": base.trim_end_matches('/') }).as_object().cloned().unwrap_or_default()
}

/// `name`'s voices: `[{id, name, about, language, gender, accent}]`.
pub async fn voices(config: &AppConfig, name: &str) -> anyhow::Result<Vec<Value>> {
    let p = config.provider(name)?;
    let l = p.voices.as_ref().ok_or_else(|| anyhow::anyhow!("It has no list of voices: type the voice's name"))?;
    let vars = vars(&p.base_url, &p.api_key);
    let http = Http::untraced()?;
    let mut items: Vec<Value> = Vec::new();
    let mut token = String::new();
    // Page after page while the answer names a next one (at most 20).
    for _ in 0..20 {
        let mut url = fill_str(&l.url, &vars);
        if !token.is_empty() && !l.page_param.is_empty() {
            url = format!("{url}{}{}={}", if url.contains('?') { '&' } else { '?' }, l.page_param, token);
        }
        let mut call = http.call(Task::Tts, name, &p.base_url, "", "Voices").get(url);
        for (k, v) in &l.headers {
            call = call.header(k, fill_str(v, &vars));
        }
        let body: Value = serde_json::from_slice(&call.send().await?)?;
        let page = if l.items.is_empty() { Some(&body) } else { body.pointer(&l.items) };
        items.extend(page.and_then(Value::as_array).ok_or_else(|| anyhow::anyhow!("no list of voices in its answer"))?.iter().cloned());
        token = if l.next.is_empty() { String::new() } else { body.pointer(&l.next).and_then(Value::as_str).unwrap_or_default().to_string() };
        if token.is_empty() {
            break;
        }
    }
    let at = |item: &Value, p: &str| if p.is_empty() { String::new() } else { item.pointer(p).and_then(Value::as_str).unwrap_or_default().to_string() };
    Ok(items
        .iter()
        .filter_map(|v| {
            let id = at(v, &l.id);
            (!id.is_empty()).then(|| json!({ "id": id, "name": at(v, &l.name), "about": at(v, &l.about), "language": at(v, &l.language), "gender": at(v, &l.gender), "accent": at(v, &l.accent) }))
        })
        .collect())
}

fn vars(base: &str, key: &str) -> Vars {
    json!({ "base": base.trim_end_matches('/'), "key": key.trim() }).as_object().cloned().unwrap_or_default()
}

// ── The setup agent ────────────────────────────────────────────────────────

const ABOUT: &str = r#"You set up a new API provider for VESPER, a voice agent, so its models can be used: find how to reach them, test them with sample data, then save. The user is not technical: do it all yourself, in plain words.

Write {key} wherever the secret goes (VESPER fills it in; you never see it) and {base} for the provider's API address.

How VESPER reaches a provider (its "connection"):
1. api "openai" — OpenAI-compatible: GET {base}/models, POST {base}/chat/completions, {base}/audio/transcriptions, {base}/audio/speech, {base}/embeddings, with "Authorization: Bearer {key}". It serves the LLM, System 1 (a small fast chat model), STT and TTS. Most LLM providers are this: try GET {base}/models with that header first.
2. Speech by config — `stt` and `tts`, lists of tables (each may set `models`: id patterns with *, to serve only those; the first that matches serves a model). Use api "custom" when the provider has no OpenAI-compatible API at all.
   Templates are JSON: a string that is exactly "{name}" becomes the value itself; elsewhere {name} is replaced in the text. Names: key, model, voice, text, language, languages (a list), rate, speed, audio (base64 16-bit PCM; raw bytes in msgpack), wav (base64 WAV). Answers are read by JSON pointer ("/a/0/b").
   stt over WebSocket: {transport:"ws", url, headers, frames:"json"|"msgpack", start (sent on connect), ready (pointer of the ready message), audio (template with "{audio}", or "binary" for raw PCM frames), chunk_ms, end (sent when the user stops), interim (pointer to words so far), text (pointer to finished text), done (pointer marking the end; else settle_ms of quiet), finalize_ms, session_s (reconnect before this), keepalive + keepalive_s, stop}.
   stt over HTTP: {transport:"http", url, headers, body (template, or "wav"/"pcm" to send the audio itself), text (pointer)}.
   tts over HTTP: {transport:"http", url, headers, body, response:"raw"|"events"|"json", audio (pointer to base64 audio in each event/body; none for raw), format:"pcm16"|"wav", sample_rate}. Ask for 16-bit PCM (or WAV) mono, streamed when the API can.
   tts over WebSocket: {transport:"ws", url, headers, frames, start, send (the sentence), end, audio (pointer, or "binary"), done (pointer), format, sample_rate}.
3b. `voices` — how it lists the voices of its TTS models (when it has such an API): {url, headers, items, id, name, about, language, gender, accent}.
3. `list` — how it lists models, when not OpenAI-compatible: {url, headers, items (pointer to the array), id, name, trim (prefix to cut from ids), voices, price_in, price_out (USD per token), tasks: {stt|llm|tts|judge|fillers: {url, id (pattern), field (pointer), has}}}.
4. `extra` — JSON merged into every LLM request (rarely needed).

Each answer is one action, with `input` as its JSON arguments (a string):
- http {method:"GET"|"POST", url, headers, body (JSON), audio:"wav"|"pcm"} — one request; `audio` sends a 3 s English speech clip (16 kHz mono) as the body.
- ws {url, headers, frames, send:[messages], wait_ms} — open a WebSocket, send the messages in order ("{audio}" inside one = the clip as base64 16-bit PCM 16 kHz; the string "BINARY_AUDIO" = the clip as raw binary frames), and return what comes back.
- docs {url, from} — read a documentation page (from: a character offset, to read on).
- try {connection:{api, stt, tts, list, extra}, models:{llm, stt, tts, judge}, voice} — run VESPER's real clients with sample data: STT hears the clip ("And so my fellow Americans"), TTS speaks a sentence, the LLM answers; and the model list is fetched. Only the models you name are tried.
- finish {connection, models:{llm, stt, tts, judge}, voice, say} — save the provider with the models that worked. Only after `try` succeeded for every task you claim.
- give_up {say} — when it cannot work (the secret is refused, the address is wrong, the API offers none of the tasks); say what the user can do.

Rules: test before you finish; when a try fails, read the error, fix the connection and try again; read the docs when you are unsure of an API's shape (search the provider's site, e.g. its API reference); prefer streaming endpoints (WebSocket for STT, streamed HTTP or WebSocket for TTS); test with small, cheap, fast models; keep `say` to one short line the user sees."#;

struct Setup {
    name: String,
    base: String,
    key: String,
    http: Http,
    config: AppConfig,
}

impl Setup {
    /// `{key}` and `{base}` filled — the key only for the provider's own domain.
    fn vars_for(&self, url: &str) -> Vars {
        let mut v = vars(&self.base, &self.key);
        if !same_site(url, &self.base) {
            v.insert("key".into(), "".into());
        }
        v
    }

    fn masked(&self, text: &str) -> String {
        if self.key.is_empty() { text.to_string() } else { text.replace(&self.key, "{key}") }
    }

    async fn http(&self, input: &Value) -> Result<String, String> {
        let url = fill_str(input["url"].as_str().ok_or("give `url`")?, &base_only(&self.base));
        let vars = self.vars_for(&url);
        let url = fill_str(&url, &vars);
        let mut call = self.http.call(Task::Llm, &self.name, &self.base, "", "Setup");
        call = if input["method"].as_str().unwrap_or("GET").eq_ignore_ascii_case("POST") { call.post(&url) } else { call.get(&url) };
        for (k, v) in input["headers"].as_object().into_iter().flatten() {
            call = call.header(k, fill_str(v.as_str().unwrap_or_default(), &vars));
        }
        call = match (input["audio"].as_str(), input.get("body").filter(|b| !b.is_null())) {
            (Some("wav"), _) => call.body("audio/wav", CLIP.to_vec()),
            (Some("pcm"), _) => call.body("audio/pcm", CLIP[44..].to_vec()),
            (_, Some(body)) => call.json(&fill(body, &with_clip(&vars))).map_err(|e| e.to_string())?,
            _ => call,
        };
        match call.send().await {
            Ok(raw) => Ok(self.masked(&shown(&raw, 3_000))),
            Err(e) => Err(self.masked(&format!("{e:#}").chars().take(3_000).collect::<String>())),
        }
    }

    async fn ws(&self, input: &Value) -> Result<String, String> {
        let url = fill_str(input["url"].as_str().ok_or("give `url`")?, &base_only(&self.base));
        let vars = with_clip(&self.vars_for(&url));
        let url = fill_str(&url, &vars);
        let mut req = tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(url.as_str()).map_err(|e| e.to_string())?;
        for (k, v) in input["headers"].as_object().into_iter().flatten() {
            let name = tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(k.as_bytes()).map_err(|e| e.to_string())?;
            req.headers_mut().insert(name, fill_str(v.as_str().unwrap_or_default(), &vars).parse().map_err(|_| format!("bad header {k}"))?);
        }
        let (mut ws, _) = tokio::time::timeout(std::time::Duration::from_secs(10), tokio_tungstenite::connect_async(req)).await.map_err(|_| "no connection in 10 s".to_string())?.map_err(|e| self.masked(&e.to_string()))?;
        let msgpack = input["frames"] == "msgpack";
        for m in input["send"].as_array().into_iter().flatten() {
            let msg = match m {
                Value::String(s) if s == "BINARY_AUDIO" => {
                    for piece in CLIP[44..].chunks(3_200) {
                        ws.send(Message::binary(piece.to_vec())).await.map_err(|e| e.to_string())?;
                    }
                    continue;
                }
                m if msgpack => {
                    let mut buf = Vec::new();
                    let _ = rmpv::encode::write_value(&mut buf, &to_msgpack(&fill(m, &vars)));
                    Message::binary(buf)
                }
                m => Message::text(fill(m, &vars).to_string()),
            };
            ws.send(msg).await.map_err(|e| e.to_string())?;
        }
        let wait = std::time::Duration::from_millis(input["wait_ms"].as_u64().unwrap_or(4_000).min(15_000));
        let mut got = Vec::new();
        let until = tokio::time::Instant::now() + wait;
        while got.len() < 30 {
            match tokio::time::timeout_at(until, ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => got.push(t.chars().take(600).collect::<String>()),
                Ok(Some(Ok(Message::Binary(b)))) => got.push(match serde_json::from_slice::<Value>(&b) {
                    Ok(v) => v.to_string().chars().take(600).collect(),
                    Err(_) => format!("<{} bytes, binary>", b.len()),
                }),
                Ok(Some(Ok(Message::Close(f)))) => {
                    got.push(format!("<closed: {}>", f.map(|f| f.reason.to_string()).unwrap_or_default()));
                    break;
                }
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(e))) => {
                    got.push(format!("<error: {e}>"));
                    break;
                }
                Ok(None) | Err(_) => break,
            }
        }
        let _ = ws.close(None).await;
        Ok(self.masked(&if got.is_empty() { "nothing came back".to_string() } else { got.join("\n") }))
    }

    async fn docs(&self, input: &Value) -> Result<String, String> {
        let url = input["url"].as_str().ok_or("give `url`")?;
        let from = input["from"].as_u64().unwrap_or(0) as usize;
        let raw = self.http.call(Task::Llm, &self.name, &self.base, "", "Docs").get(url).send().await.map_err(|e| format!("{e:#}"))?;
        let text = page_text(&String::from_utf8_lossy(&raw));
        let total = text.chars().count();
        let part: String = text.chars().skip(from).take(8_000).collect();
        Ok(format!("{part}\n[characters {from}–{} of {total}]", from + part.chars().count()))
    }

    /// The config with this provider as `connection` says (not saved).
    fn candidate(&self, connection: &Value, models: Vec<Value>) -> anyhow::Result<AppConfig> {
        let edit = json!({ "provider_edits": { &self.name: { "base_url": self.base, "api_key": self.key, "connection": connection, "models": models } } });
        self.config.with_settings(&edit)
    }

    /// Each named model tried with sample data, and the list fetched:
    /// `(report, the models that worked)`.
    async fn try_all(&self, input: &Value) -> Result<(String, Vec<Value>), String> {
        let connection = input.get("connection").cloned().unwrap_or(json!({}));
        let cfg = self.candidate(&connection, Vec::new()).map_err(|e| format!("not a valid connection: {e:#}"))?;
        let voice = input["voice"].as_str().unwrap_or("").trim().to_string();
        let mut lines = Vec::new();
        let mut worked = Vec::new();
        for (task, model) in input["models"].as_object().into_iter().flatten() {
            let Some(model) = model.as_str().filter(|m| !m.trim().is_empty()) else { continue };
            let m = json!({ "id": model.trim(), "kind": task, "name": model.trim(), "voice": voice });
            let found = crate::check::model(&cfg, &json!({}), &self.name, m.clone()).await;
            if found["ok"] == true {
                let note = found["note"].as_str().map(|n| format!(" ({n})")).unwrap_or_default();
                lines.push(format!("{task} {model}: works, first answer in {} ms{note}", found["first_ms"]));
                let mut m = m;
                m["first_ms"] = found["first_ms"].clone();
                m["streamed"] = found["streamed"].clone();
                m["note"] = found["note"].as_str().unwrap_or_default().into();
                worked.push(m);
            } else {
                lines.push(format!("{task} {model}: failed: {}", found["error"].as_str().unwrap_or("?")));
            }
        }
        if cfg.provider(&self.name).is_ok_and(|p| p.listing().is_some()) {
            let task = input["models"].as_object().and_then(|m| m.keys().next().cloned()).unwrap_or_else(|| "llm".into());
            match list(&cfg, &self.name, &task).await {
                Ok(models) => lines.push(format!("model list ({task}): {} models, e.g. {}", models.len(), models.iter().take(8).filter_map(|m| m["id"].as_str()).collect::<Vec<_>>().join(", "))),
                Err(e) => lines.push(format!("model list: failed: {e:#}")),
            }
        }
        if lines.is_empty() {
            return Err("name a model to try in `models`".into());
        }
        Ok((self.masked(&lines.join("\n")), worked))
    }
}

/// The two addresses are on the same site (the last two parts of the host).
fn same_site(a: &str, b: &str) -> bool {
    let site = |u: &str| {
        let host = u.split("://").nth(1).unwrap_or(u).split(['/', '?', ':']).next().unwrap_or("").to_lowercase();
        let parts: Vec<&str> = host.rsplit('.').take(2).collect();
        parts.into_iter().rev().collect::<Vec<_>>().join(".")
    };
    let s = site(b);
    !s.is_empty() && site(a) == s
}

fn with_clip(vars: &Vars) -> Vars {
    use base64::Engine;
    let mut v = vars.clone();
    v.insert("audio".into(), base64::engine::general_purpose::STANDARD.encode(&CLIP[44..]).into());
    v.insert("wav".into(), base64::engine::general_purpose::STANDARD.encode(CLIP).into());
    v.insert("rate".into(), 16_000.into());
    v
}

fn to_msgpack(v: &Value) -> rmpv::Value {
    use rmpv::Value as M;
    match v {
        Value::Null => M::Nil,
        Value::Bool(b) => M::from(*b),
        Value::Number(n) => n.as_u64().map(M::from).or_else(|| n.as_i64().map(M::from)).unwrap_or_else(|| M::from(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => M::from(s.as_str()),
        Value::Array(a) => M::Array(a.iter().map(to_msgpack).collect()),
        Value::Object(o) => M::Map(o.iter().map(|(k, v)| (M::from(k.as_str()), to_msgpack(v))).collect()),
    }
}

/// A response for the agent: text (cut), or what binary it was.
fn shown(raw: &[u8], max: usize) -> String {
    match std::str::from_utf8(raw) {
        Ok(t) if !t.contains('\0') => {
            let cut: String = t.chars().take(max).collect();
            if cut.len() < t.len() { format!("{cut}… [{} bytes in all]", raw.len()) } else { cut }
        }
        _ => format!("<{} bytes, binary{}>", raw.len(), if raw.starts_with(b"RIFF") { ", WAV audio" } else { " (audio?)" }),
    }
}

/// A web page's readable text.
fn page_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 3);
    let (mut tag, mut skip) = (false, false);
    let lower = html.to_lowercase();
    let mut i = 0;
    let bytes = html.as_bytes();
    while i < bytes.len() {
        if !tag && bytes[i] == b'<' {
            tag = true;
            let rest = &lower[i..];
            if rest.starts_with("<script") || rest.starts_with("<style") {
                skip = true;
            } else if rest.starts_with("</script") || rest.starts_with("</style") {
                skip = false;
            }
            if rest.starts_with("<p") || rest.starts_with("<br") || rest.starts_with("<li") || rest.starts_with("<h") || rest.starts_with("<pre") || rest.starts_with("<tr") {
                out.push('\n');
            }
        } else if tag && bytes[i] == b'>' {
            tag = false;
        } else if !tag && !skip {
            let ch = html[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        i += 1;
    }
    let out = out.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&").replace("&nbsp;", " ");
    out.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

/// Find how to reach a new provider, try it, and save it.
async fn setup(backbone: &Backbone, config: AppConfig, id: &str, args: &Value, tell: &impl Fn(Value)) {
    let text = |k: &str| args[k].as_str().unwrap_or("").trim().to_string();
    let (name, base, key) = (text("name"), text("base_url").trim_end_matches('/').to_string(), text("api_key"));
    let end = |ok: bool, say: String| tell(json!({ "id": id, "done": true, "ok": ok, "say": say, "provider": name }));
    if name.is_empty() || !(base.starts_with("https://") || base.starts_with("http://")) {
        return end(false, "Give it a name and an API address starting with https://".into());
    }
    if config.providers.get(&name).is_some_and(|p| !p.api_key.trim().is_empty()) && args["replace"] != true {
        return end(false, format!("There is already a provider called {name}."));
    }
    // Set up again: the saved secret, unless a new one was given.
    let key = if key.is_empty() && args["replace"] == true { config.providers.get(&name).map(|p| p.api_key.clone()).unwrap_or_default() } else { key };
    let llm = match crate::maker::thinker(&config) {
        Ok(l) => l,
        Err(e) => return end(false, e),
    };
    let s = match Http::untraced() {
        Ok(http) => Setup { name: name.clone(), base: base.clone(), key, http, config: config.clone() },
        Err(e) => return end(false, e.to_string()),
    };
    let tasks: Vec<&str> = args["tasks"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut transcript = format!(
        "Provider: {name}\nAPI address: {base}\nSecret: given (write {{key}})\nWanted for: {}\nDocumentation: {}\nModel list address: {}\nNotes from the user: {}\n\nSteps so far:\n",
        if tasks.is_empty() { "whatever it offers (LLM, System 1, STT, TTS)".to_string() } else { tasks.join(", ") },
        or_none(&text("docs_url")),
        or_none(&text("list_url")),
        or_none(&text("notes")),
    );
    let schema = json!({ "type": "object", "additionalProperties": false, "required": ["say", "action", "input"],
        "properties": { "say": { "type": "string" }, "action": { "type": "string", "enum": ["http", "ws", "docs", "try", "finish", "give_up"] }, "input": { "type": "string" } } });
    let mut tried_ok = false;
    for _ in 0..STEPS {
        let answer = match crate::maker::ask(&*llm, ABOUT, &transcript, &schema).await {
            Ok(a) => a,
            Err(e) => return end(false, format!("The setup agent stopped: {e:#}")),
        };
        let (say, action) = (answer["say"].as_str().unwrap_or("").to_string(), answer["action"].as_str().unwrap_or("give_up").to_string());
        let input: Value = serde_json::from_str(answer["input"].as_str().unwrap_or("{}")).unwrap_or(json!({}));
        let result = match action.as_str() {
            "give_up" => return end(false, if say.is_empty() { input["say"].as_str().unwrap_or("It could not be set up.").to_string() } else { say }),
            "http" => s.http(&input).await,
            "ws" => s.ws(&input).await,
            "docs" => s.docs(&input).await,
            "try" => s.try_all(&input).await.map(|(report, worked)| {
                tried_ok |= !worked.is_empty();
                report
            }),
            "finish" if !tried_ok => Err("try it first: finish saves only what a try showed working".into()),
            "finish" => match s.try_all(&input).await {
                Ok((_, worked)) if worked.is_empty() => Err("none of these models worked in the final check".into()),
                Ok((report, worked)) => {
                    let saved = async {
                        let cfg = s.candidate(input.get("connection").unwrap_or(&json!({})), worked.clone()).map_err(|e| format!("{e:#}"))?;
                        crate::maker::save(backbone, cfg).await
                    };
                    match saved.await {
                        Ok(()) => {
                            tell(json!({ "id": id, "step": { "say": say, "action": "finish", "result": report, "failed": false } }));
                            let title = |k: &str| match k { "llm" => "LLM", "stt" => "speech to text", "tts" => "text to speech", "judge" => "System 1", other => other }.to_string();
                            let works: Vec<String> = worked.iter().map(|m| format!("{} ({})", title(m["kind"].as_str().unwrap_or("")), m["id"].as_str().unwrap_or(""))).collect();
                            return end(true, format!("{name} is ready. Works for {}.", works.join(", ")));
                        }
                        Err(e) => Err(format!("not saved: {e}")),
                    }
                }
                Err(e) => Err(e),
            },
            other => Err(format!("unknown action {other}")),
        };
        let (text, failed) = match result {
            Ok(t) => (t, false),
            Err(e) => (e, true),
        };
        tell(json!({ "id": id, "step": { "say": say, "action": action, "result": text.chars().take(800).collect::<String>(), "failed": failed } }));
        transcript.push_str(&format!("- {action} {input}\n  → {}{}\n", if failed { "FAILED: " } else { "" }, text));
    }
    end(false, "I stopped after many steps without a working setup. Check the address and the secret, or add a documentation link.".into())
}

fn or_none(s: &str) -> &str {
    if s.is_empty() { "none" } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_goes_only_to_the_providers_own_site() {
        assert!(same_site("https://api.acme.com/v1/models", "https://acme.com"));
        assert!(same_site("wss://generativelanguage.googleapis.com/ws/x?key=1", "https://generativelanguage.googleapis.com/v1beta"));
        assert!(!same_site("https://evil.example/steal", "https://api.acme.com"));
        assert!(!same_site("https://acme.com.evil.io/x", "https://api.acme.com"));
    }

    #[test]
    fn pages_read_as_text() {
        let t = page_text("<html><style>a{}</style><h1>API</h1><p>POST <code>/v1/speak</code> &amp; more</p><script>x()</script></html>");
        assert_eq!(t, "API\nPOST /v1/speak & more");
        assert_eq!(shown(b"RIFF\0\0", 10), "<6 bytes, binary, WAV audio>");
    }

    /// A provider's list mapped by its config: ids trimmed, filtered per task, priced.
    #[tokio::test]
    async fn a_list_is_read_by_its_mapping() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = server.accept().await.unwrap();
            let mut req = vec![0; 2048];
            let n = s.read(&mut req).await.unwrap();
            assert!(String::from_utf8_lossy(&req[..n]).starts_with("GET /v1/models"));
            let body = r#"{"models":[{"name":"models/a-tts","p":{"in":"0.000001","out":"0.000002"}},{"name":"models/b-chat","p":{"in":"0","out":"0"}}]}"#;
            s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        });
        let mut cfg = AppConfig::default();
        let mapping: vesper_link::wire::ModelList = serde_json::from_value(json!({ "url": "{base}/models", "items": "/models", "id": "/name", "trim": "models/", "price_in": "/p/in", "price_out": "/p/out", "tasks": { "tts": { "id": "*-tts" } } })).unwrap();
        cfg.providers.insert("acme".into(), vesper_link::config::Provider { base_url: format!("http://{addr}/v1"), api: "custom".into(), list: Some(mapping), ..Default::default() });
        let got = list(&cfg, "acme", "tts").await.unwrap();
        assert_eq!(got, vec![json!({ "id": "a-tts", "name": "a-tts", "price": "$1 in · $2 out / 1M", "voices": [] })]);
    }
}
