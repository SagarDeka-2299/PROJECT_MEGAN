//! Running the LLM's tool calls: each [`ToolSpec`] is an HTTP endpoint, or an
//! agent asked over A2A (Agent2Agent, JSON-RPC `message/send`). The URL comes
//! from the user's settings, so it may only reach the public internet: a
//! portal user must not reach the server's own network through it.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use serde_json::{json, Value};
use vesper::traits::ToolSpec;

const TIMEOUT: Duration = Duration::from_secs(10);
/// An agent may think, or work, before it answers.
const AGENT_TIMEOUT: Duration = Duration::from_secs(25);
/// The most of a reply the LLM is given.
const MAX_REPLY_BYTES: usize = 8_000;
/// The most of an agent's reply that is read: JSON is read whole, then put in words.
const MAX_AGENT_BODY: usize = 1 << 20;

/// The tools as the chat API wants them.
pub(crate) fn declarations(tools: &[ToolSpec]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            let parameters: Value = serde_json::from_str(&t.parameters).unwrap_or_else(|_| json!({ "type": "object", "properties": {} }));
            json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": parameters } })
        })
        .collect()
}

/// Call the tool named `name` with `arguments` (JSON text); what goes back to
/// the LLM, failures included (it can then tell the user).
pub(crate) async fn call(tools: &[ToolSpec], runner: Option<&dyn vesper::traits::ToolRunner>, name: &str, arguments: &str, allow_local: bool) -> String {
    let Some(tool) = tools.iter().find(|t| t.name == name) else {
        return json!({ "error": format!("no tool named {name}") }).to_string();
    };
    let reply = match (tool.is_http() && !(tool.background && runner.is_some()), runner) {
        _ if tool.is_agent() => ask(tool, arguments, allow_local).await,
        (true, _) => request(tool, arguments, allow_local).await,
        (false, Some(r)) => r.run(tool, arguments).await,
        (false, None) => Err(anyhow::anyhow!("nothing here runs {} tools", tool.kind)),
    };
    match reply {
        Ok(reply) => {
            tracing::info!(target: "llm_openai", tool = name, bytes = reply.len(), "🔧 tool called");
            reply
        }
        Err(e) => {
            tracing::warn!(target: "llm_openai", tool = name, "tool failed: {e:#}");
            json!({ "error": format!("the tool failed: {e}") }).to_string()
        }
    }
}

async fn request(tool: &ToolSpec, arguments: &str, allow_local: bool) -> anyhow::Result<String> {
    let args: Value = if arguments.trim().is_empty() { json!({}) } else { serde_json::from_str(arguments)? };
    let url = reqwest::Url::parse(&tool.url)?;
    let client = pinned(&url, TIMEOUT, allow_local).await?;
    let mut req = if tool.method == "GET" {
        let query: Vec<(String, String)> = args.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_string))).collect();
        client.get(url).query(&query)
    } else {
        client.post(url).json(&args)
    };
    if !tool.bearer_token.trim().is_empty() {
        req = req.bearer_auth(tool.bearer_token.trim());
    }
    let reply = req.send().await?;
    let status = reply.status();
    let bytes = reply.bytes().await?;
    let body = String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_REPLY_BYTES)]).into_owned();
    anyhow::ensure!(status.is_success(), "status {status}: {body}");
    Ok(body)
}

/// A client for `url`'s host alone, pinned to the addresses it resolves to now
/// (each on the public internet unless `allow_local`); it follows no
/// redirects, which could lead anywhere.
async fn pinned(url: &reqwest::Url, timeout: Duration, allow_local: bool) -> anyhow::Result<reqwest::Client> {
    anyhow::ensure!(matches!(url.scheme(), "http" | "https"), "only http and https");
    let host = url.host_str().ok_or_else(|| anyhow::anyhow!("no host"))?.to_string();
    let port = url.port_or_known_default().ok_or_else(|| anyhow::anyhow!("no port"))?;
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.trim_matches(['[', ']']), port)).await?.collect();
    anyhow::ensure!(!addrs.is_empty(), "{host} did not resolve");
    anyhow::ensure!(allow_local || addrs.iter().all(|a| public(a.ip())), "{host} is not on the public internet");
    Ok(reqwest::Client::builder().timeout(timeout).redirect(reqwest::redirect::Policy::none()).resolve_to_addrs(&host, &addrs).build()?)
}

/// Ask an A2A agent its `question` (a blocking `message/send`); its answer in words.
async fn ask(tool: &ToolSpec, arguments: &str, allow_local: bool) -> anyhow::Result<String> {
    let question = question(arguments)?;
    let url = reqwest::Url::parse(&tool.url)?;
    let client = pinned(&url, AGENT_TIMEOUT, allow_local).await?;
    let body = json!({
        "jsonrpc": "2.0",
        "id": uuid::Uuid::new_v4().to_string(),
        "method": "message/send",
        "params": {
            "message": { "kind": "message", "role": "user", "messageId": uuid::Uuid::new_v4().to_string(), "parts": [{ "kind": "text", "text": question }] },
            "configuration": { "blocking": true, "acceptedOutputModes": ["text/plain", "application/json"] },
        },
    });
    let mut req = client.post(url).header(reqwest::header::ACCEPT, "application/json").json(&body);
    if !tool.bearer_token.trim().is_empty() {
        req = req.bearer_auth(tool.bearer_token.trim());
    }
    let mut reply = req.send().await.map_err(plainly)?;
    let status = reply.status();
    let mut bytes = Vec::new();
    while let Some(chunk) = reply.chunk().await.map_err(plainly)? {
        bytes.extend_from_slice(&chunk);
        anyhow::ensure!(bytes.len() <= MAX_AGENT_BODY, "the agent's reply is over {} KB", MAX_AGENT_BODY / 1024);
    }
    let rpc: Option<Value> = serde_json::from_slice(&bytes).ok();
    let error = rpc.as_ref().and_then(|r| r.get("error")).filter(|e| !e.is_null()).map(|e| e["message"].as_str().or(e.as_str()).map_or_else(|| e.to_string(), str::to_string));
    let raw = || cut(String::from_utf8_lossy(&bytes).trim(), 300);
    anyhow::ensure!(status.is_success(), "status {status}: {}", error.clone().unwrap_or_else(raw));
    if let Some(e) = error {
        anyhow::bail!("the agent answered with an error: {e}");
    }
    let result = rpc.as_ref().and_then(|r| r.get("result")).filter(|r| !r.is_null()).ok_or_else(|| anyhow::anyhow!("the agent's reply is not a JSON-RPC result: {}", raw()))?;
    Ok(cut(&answer(result), MAX_REPLY_BYTES))
}

/// What to ask: the `question` argument, else all the arguments as the LLM
/// wrote them.
fn question(arguments: &str) -> anyhow::Result<String> {
    let raw = arguments.trim();
    let Ok(args) = serde_json::from_str::<Value>(if raw.is_empty() { "{}" } else { raw }) else { return Ok(raw.to_string()) };
    if let Some(q) = args.get("question").and_then(Value::as_str).map(str::trim).filter(|q| !q.is_empty()) {
        return Ok(q.to_string());
    }
    let nothing = args.is_null() || args.as_object().is_some_and(|o| o.iter().all(|(k, v)| k == "question" || v.is_null()));
    anyhow::ensure!(!nothing, "there was no question to ask");
    Ok(raw.to_string())
}

/// A timeout, said plainly (the LLM tells the user).
fn plainly(e: reqwest::Error) -> anyhow::Error {
    if e.is_timeout() {
        anyhow::anyhow!("the agent did not answer within {} seconds", AGENT_TIMEOUT.as_secs())
    } else {
        e.into()
    }
}

/// An A2A result in words: a `Message`'s parts, or how its `Task` stands.
fn answer(result: &Value) -> String {
    let task = result["kind"] == "task" || (result.get("kind").is_none() && result.get("status").is_some());
    if !task {
        return match result.get("parts") {
            Some(parts) => Some(parts_text(parts)).filter(|t| !t.is_empty()).unwrap_or_else(|| "The agent answered without words.".into()),
            None => result.as_str().map_or_else(|| result.to_string(), str::to_string),
        };
    }
    let id = result["id"].as_str().unwrap_or("?");
    let state = result["status"]["state"].as_str().unwrap_or("unknown");
    let said = parts_text(&result["status"]["message"]["parts"]);
    let lead = match state {
        "completed" => {
            let artifacts = result["artifacts"].as_array().into_iter().flatten().filter_map(|a| {
                let body = parts_text(&a["parts"]);
                (!body.is_empty()).then(|| match a["name"].as_str().map(str::trim).filter(|n| !n.is_empty()) {
                    Some(name) => format!("{name}: {body}"),
                    None => body,
                })
            });
            let blocks: Vec<String> = Some(said).filter(|s| !s.is_empty()).into_iter().chain(artifacts).collect();
            return if blocks.is_empty() { "The agent finished, without words.".into() } else { blocks.join("\n\n") };
        }
        "failed" => format!("The agent could not do it: its task failed (task {id})."),
        "rejected" => format!("The agent turned it down (task {id} was rejected)."),
        "canceled" => format!("The agent's task was canceled (task {id})."),
        _ => format!("The agent is still working on it (task {id}, state: {state})."),
    };
    if said.is_empty() { lead } else { format!("{lead}\n{said}") }
}

/// The text and data parts (data as compact JSON), one per line.
fn parts_text(parts: &Value) -> String {
    let texts = parts.as_array().into_iter().flatten().filter_map(|p| match (p.get("text").and_then(Value::as_str), p.get("data")) {
        (Some(text), _) => Some(text.trim().to_string()),
        (None, Some(data)) => Some(data.to_string()),
        _ => None,
    });
    texts.filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n")
}

/// `text` in at most `max` bytes, cut on a character boundary (`…` marks a cut).
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// An address on the public internet: not this machine, a private network, a
/// link-local one (cloud metadata lives there) or anything reserved.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, ..] = v.octets();
            !(v.is_loopback() || v.is_private() || v.is_link_local() || v.is_broadcast() || v.is_multicast() || v.is_unspecified() || v.is_documentation() || a == 0 || (a == 100 && (64..128).contains(&b)) || a >= 240)
        }
        IpAddr::V6(v) => match v.to_ipv4_mapped() {
            Some(mapped) => public(IpAddr::V4(mapped)),
            None => {
                let first = v.segments()[0];
                !(v.is_loopback() || v.is_unspecified() || v.is_multicast() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn only_the_public_internet_is_reachable() {
        for bad in ["127.0.0.1", "10.0.0.8", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "::1", "fc00::1", "fe80::1", "::ffff:127.0.0.1", "::ffff:169.254.169.254"] {
            assert!(!public(bad.parse().unwrap()), "{bad}");
        }
        for good in ["8.8.8.8", "2606:4700:4700::1111"] {
            assert!(public(good.parse().unwrap()), "{good}");
        }
    }

    /// An A2A agent on a local port: it answers each question its own way,
    /// and every request it gets is kept.
    async fn agent() -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let (mut buf, mut n) = (vec![0u8; 65_536], 0);
                let (head, len) = loop {
                    let got = sock.read(&mut buf[n..]).await.unwrap();
                    n += got;
                    let text = String::from_utf8_lossy(&buf[..n]).to_string();
                    let len = text.to_lowercase().split("content-length:").nth(1).and_then(|l| l.split("\r\n").next()?.trim().parse::<usize>().ok()).unwrap_or(0);
                    match text.find("\r\n\r\n") {
                        Some(head) if n >= head + 4 + len => break (head, len),
                        _ if got == 0 => panic!("the request ended early: {text}"),
                        _ => {}
                    }
                };
                let text = String::from_utf8_lossy(&buf[..n]).to_string();
                log.lock().unwrap().push(text.clone());
                let rpc: Value = serde_json::from_slice(&buf[head + 4..head + 4 + len]).unwrap_or_default();
                let question = rpc["params"]["message"]["parts"][0]["text"].as_str().unwrap_or("").to_string();
                let agent_says = |words: &str| json!({ "kind": "message", "role": "agent", "messageId": "m-status", "parts": [{ "kind": "text", "text": words }] });
                let result = match question.as_str() {
                    "How is the weather?" => json!({ "kind": "message", "role": "agent", "messageId": "m1", "parts": [{ "kind": "text", "text": " Sunny, 31 degrees. " }, { "kind": "data", "data": { "temp_c": 31 } }] }),
                    "Book a table for four" => json!({
                        "kind": "task", "id": "t1", "contextId": "c1",
                        "status": { "state": "completed", "message": agent_says("Booked for 7 pm.") },
                        "artifacts": [
                            { "artifactId": "a1", "name": "booking", "parts": [{ "kind": "data", "data": { "table": 4, "time": "19:00" } }] },
                            { "artifactId": "a2", "parts": [{ "kind": "text", "text": "Confirmation code QX7." }] },
                        ],
                    }),
                    "Call the shop" => json!({ "kind": "task", "id": "t2", "contextId": "c2", "status": { "state": "working", "message": agent_says("Calling the shop…") } }),
                    "Call nobody" => json!({ "kind": "task", "id": "t3", "contextId": "c3", "status": { "state": "failed", "message": agent_says("Nobody answered.") } }),
                    "Break something" => Value::Null,
                    other => json!({ "kind": "message", "role": "agent", "messageId": "m2", "parts": [{ "kind": "text", "text": format!("You said: {other}") }] }),
                };
                let body = if result.is_null() {
                    json!({ "jsonrpc": "2.0", "id": rpc["id"], "error": { "code": -32602, "message": "I will not break things" } })
                } else {
                    json!({ "jsonrpc": "2.0", "id": rpc["id"], "result": result })
                }
                .to_string();
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                sock.write_all(reply.as_bytes()).await.unwrap();
                sock.shutdown().await.ok();
            }
        });
        (addr, seen)
    }

    async fn ask_helper(tools: &[ToolSpec], question: &str) -> String {
        call(tools, None, "ask_helper", &json!({ "question": question }).to_string(), true).await
    }

    /// Each kind of answer reaches the LLM in words; the question goes as a
    /// JSON-RPC `message/send`, with the agent's token.
    #[tokio::test]
    async fn an_agent_is_asked_over_a2a_and_its_answer_comes_back_in_words() {
        let (addr, seen) = agent().await;
        let tool = ToolSpec { kind: "a2a".into(), name: "ask_helper".into(), description: "A helpful agent".into(), url: format!("http://{addr}/a2a"), bearer_token: " agent-secret ".into(), ..Default::default() };
        let tools = [tool];

        // (a) A message: its text and data parts.
        assert_eq!(ask_helper(&tools, "How is the weather?").await, "Sunny, 31 degrees.\n{\"temp_c\":31}");
        {
            let seen = seen.lock().unwrap();
            let request = &seen[0];
            assert!(request.starts_with("POST /a2a HTTP/1.1"), "{request}");
            assert!(request.to_lowercase().contains("authorization: bearer agent-secret\r\n"), "the token is sent: {request}");
            let rpc: Value = serde_json::from_str(&request[request.find("\r\n\r\n").unwrap() + 4..]).unwrap();
            assert_eq!((rpc["jsonrpc"].as_str(), rpc["method"].as_str()), (Some("2.0"), Some("message/send")));
            assert!(rpc["id"].is_string(), "{rpc}");
            let message = &rpc["params"]["message"];
            assert_eq!((message["kind"].as_str(), message["role"].as_str()), (Some("message"), Some("user")));
            assert_eq!(message["parts"], json!([{ "kind": "text", "text": "How is the weather?" }]));
            let id = message["messageId"].as_str().unwrap();
            assert_eq!(uuid::Uuid::parse_str(id).unwrap().get_version_num(), 4, "a v4 message id: {id}");
            assert_eq!(rpc["params"]["configuration"], json!({ "blocking": true, "acceptedOutputModes": ["text/plain", "application/json"] }));
        }

        // (b) A completed task: its status message, then each artifact.
        assert_eq!(ask_helper(&tools, "Book a table for four").await, "Booked for 7 pm.\n\nbooking: {\"table\":4,\"time\":\"19:00\"}\n\nConfirmation code QX7.");
        // (c) A task still at work: its id, and what it said last.
        assert_eq!(ask_helper(&tools, "Call the shop").await, "The agent is still working on it (task t2, state: working).\nCalling the shop…");
        // (d) A JSON-RPC error: its message, as a failure.
        assert_eq!(ask_helper(&tools, "Break something").await, json!({ "error": "the tool failed: the agent answered with an error: I will not break things" }).to_string());
        // A task that failed says so.
        assert_eq!(ask_helper(&tools, "Call nobody").await, "The agent could not do it: its task failed (task t3).\nNobody answered.");

        // Arguments without a `question` go whole; with nothing to ask, nothing is sent.
        assert_eq!(call(&tools, None, "ask_helper", r#"{"city":"Pune"}"#, true).await, r#"You said: {"city":"Pune"}"#);
        let sent = seen.lock().unwrap().len();
        assert!(call(&tools, None, "ask_helper", "{}", true).await.contains("no question to ask"));
        assert_eq!(seen.lock().unwrap().len(), sent);

        // An agent on a private address is refused unless allowed, like any tool.
        let reply = call(&tools, None, "ask_helper", r#"{"question":"Hi"}"#, false).await;
        assert!(reply.contains("not on the public internet"), "{reply}");
        assert_eq!(seen.lock().unwrap().len(), sent);
    }

    #[test]
    fn answers_are_cut_on_a_character() {
        assert_eq!(cut("short", 10), "short");
        let long = "é".repeat(10); // 20 bytes
        let got = cut(&long, 8);
        assert!(got.len() <= 8 && got.ends_with('…'), "{got}");
        assert_eq!(got, "éé…");
        let reply = answer(&json!({ "kind": "message", "parts": [{ "kind": "text", "text": "x".repeat(MAX_REPLY_BYTES * 2) }] }));
        assert_eq!(cut(&reply, MAX_REPLY_BYTES).len(), MAX_REPLY_BYTES);
    }
}
