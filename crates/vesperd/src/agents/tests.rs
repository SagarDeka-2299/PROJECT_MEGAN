//! The agents' doors end to end: who may call (tokens, this machine,
//! proxies), MCP at `/mcp` and A2A at `/a2a`, served on a loopback port by a
//! real backbone, hub and phone (see [`crate::test_support`]).

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::time::Duration;

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use serde_json::{json, Value};
use vesper_link::AppConfig;

use super::Caller;
use crate::test_support::*;
use crate::tokens::Token;

const SUPPORTED: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const READ_TOOLS: &[&str] = &["vesper_status", "list_calls", "get_call", "get_analytics", "get_playbook", "get_decisions", "get_decision_graph"];

fn peer(addr: &str) -> SocketAddr {
    addr.parse().unwrap()
}

fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (k, v) in pairs {
        h.insert(*k, HeaderValue::from_str(v).unwrap());
    }
    h
}

fn bearer(secret: &str) -> String {
    format!("Bearer {secret}")
}

/// The first text of a tool result or an A2A message.
fn text(v: &Value) -> String {
    v["content"][0]["text"].as_str().or_else(|| v["parts"][0]["text"].as_str()).unwrap_or_default().to_string()
}

// ── Who may call ─────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callers_from_afar_need_a_token_and_this_machine_needs_none() {
    let rig = Rig::start(AppConfig::default()).await;
    let afar = peer("203.0.113.9:443");

    let refused = rig.hub.caller(&HeaderMap::new(), afar).unwrap_err();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(refused.headers()[header::WWW_AUTHENTICATE], "Bearer realm=\"vesper\"");

    // Directly from this machine (IPv4 or IPv6): every scope, no token.
    for local in ["127.0.0.1:5000", "[::1]:5000"] {
        assert!(matches!(rig.hub.caller(&HeaderMap::new(), peer(local)), Ok(Caller::Local)), "{local}");
    }
    // From this machine through a proxy: it may be anyone.
    for proxied in ["x-forwarded-for", "x-vesper-proxy", "forwarded"] {
        let res = rig.hub.caller(&headers(&[(proxied, "198.51.100.7")]), peer("127.0.0.1:5000")).unwrap_err();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{proxied}");
        assert!(res.headers().contains_key(header::WWW_AUTHENTICATE));
    }

    let (made, secret) = rig.tokens.create("ci", &["read".into()]).unwrap();
    for auth in [bearer(&secret), format!("bearer {secret}"), format!("Bearer  {secret} ")] {
        match rig.hub.caller(&headers(&[("authorization", &auth)]), afar) {
            Ok(Caller::Token(t)) => assert_eq!((t.id.as_str(), t.allows("read"), t.allows("phone")), (made.id.as_str(), true, false)),
            other => panic!("{auth}: {:?}", other.map_err(|r| r.status())),
        }
    }
    // A token is never ignored, not even from this machine: a wrong one is refused.
    for auth in [bearer("vsp_not-a-token"), bearer(""), "Basic dXNlcjpwYXNz".to_string(), secret.clone()] {
        for from in [afar, peer("127.0.0.1:5000")] {
            assert_eq!(rig.hub.caller(&headers(&[("authorization", &auth)]), from).unwrap_err().status(), StatusCode::UNAUTHORIZED, "{auth} from {from}");
        }
    }
    // Revoked: refused at once.
    assert!(rig.tokens.revoke(&made.id).unwrap());
    assert_eq!(rig.hub.caller(&headers(&[("authorization", &bearer(&secret))]), afar).unwrap_err().status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn this_machine_needs_a_token_too_when_loopback_is_not_trusted() {
    let mut cfg = AppConfig::default();
    cfg.interop.allow_loopback = false;
    let rig = Rig::start(cfg).await;
    assert_eq!(rig.hub.caller(&HeaderMap::new(), peer("127.0.0.1:1")).unwrap_err().status(), StatusCode::UNAUTHORIZED);
    let secret = rig.token(&["read"]);
    assert!(matches!(rig.hub.caller(&headers(&[("authorization", &bearer(&secret))]), peer("127.0.0.1:1")), Ok(Caller::Token(_))));
    let (status, _, _) = rig.post("/mcp", &json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }), &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_access_turned_off_is_not_found_even_with_a_token() {
    let mut cfg = AppConfig::default();
    cfg.interop.enabled = false;
    let rig = Rig::start(cfg).await;
    let secret = rig.token(&["read", "calls", "phone", "learn"]);
    let auth = bearer(&secret);
    assert_eq!(rig.hub.caller(&headers(&[("authorization", &auth)]), peer("203.0.113.9:1")).unwrap_err().status(), StatusCode::NOT_FOUND);
    assert_eq!(rig.hub.caller(&HeaderMap::new(), peer("127.0.0.1:1")).unwrap_err().status(), StatusCode::NOT_FOUND);
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    for path in ["/mcp", "/a2a"] {
        let (status, _, _) = rig.post(path, &ping, &[("authorization", &auth)]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    for card in ["/.well-known/agent-card.json", "/.well-known/agent.json"] {
        assert_eq!(rig.http.get(rig.url(card)).send().await.unwrap().status(), StatusCode::NOT_FOUND, "{card}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tokens_work_over_http_through_a_proxy() {
    let rig = Rig::start(AppConfig::default()).await;
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    let proxied = [("x-forwarded-for", "198.51.100.7")];
    for path in ["/mcp", "/a2a"] {
        let (status, h, _) = rig.post(path, &ping, &proxied).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(h[header::WWW_AUTHENTICATE], "Bearer realm=\"vesper\"");
    }
    let (made, secret) = rig.tokens.create("proxied", &["read".into()]).unwrap();
    let auth = bearer(&secret);
    let (status, _, body) = rig.post("/mcp", &ping, &[proxied[0], ("authorization", &auth)]).await;
    assert_eq!((status, serde_json::from_str::<Value>(&body).unwrap()["result"].clone()), (StatusCode::OK, json!({})));
    assert!(rig.tokens.list()[0].last_used_at.is_some(), "its use is noted");
    rig.tokens.revoke(&made.id).unwrap();
    let (status, _, _) = rig.post("/mcp", &ping, &[proxied[0], ("authorization", &auth)]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_only_token_sees_and_uses_only_the_read_tools() {
    let rig = Rig::start(AppConfig::default()).await;
    let auth = bearer(&rig.token(&["read"]));
    let as_reader = [("authorization", auth.as_str())];
    let listed: BTreeSet<String> = rig.mcp_as(&as_reader, "tools/list", json!({})).await["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(listed, READ_TOOLS.iter().map(|s| s.to_string()).collect());

    for (tool, scope, args) in [
        ("place_phone_call", "phone", json!({ "to": "+14155550123", "instructions": "Say hi" })),
        ("say_in_call", "calls", json!({ "text": "hi" })),
        ("add_playbook_note", "learn", json!({ "note": "Be brief" })),
        ("save_tool", "tools", json!({ "tool": { "kind": "http", "name": "x", "description": "x", "parameters": {} } })),
    ] {
        let r = rig.tool_as(&as_reader, tool, args).await;
        assert_eq!(r["isError"], true, "{tool}: {r}");
        assert!(text(&r).contains(&format!("`{scope}` scope")), "{tool}: {r}");
    }
    assert_eq!(rig.tool_as(&as_reader, "vesper_status", json!({})).await["isError"], false);
    let status = rig.mcp_as(&as_reader, "resources/read", json!({ "uri": "vesper://status" })).await;
    assert!(status["result"]["contents"][0]["text"].is_string(), "{status}");

    // A phone-only token may not read.
    let phone = bearer(&rig.token(&["phone"]));
    let refused = rig.mcp_as(&[("authorization", phone.as_str())], "resources/read", json!({ "uri": "vesper://status" })).await;
    assert_eq!(refused["error"]["code"], -32603, "{refused}");
    let names: Vec<Value> = rig.mcp_as(&[("authorization", phone.as_str())], "tools/list", json!({})).await["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].clone()).collect();
    assert_eq!(names, vec![json!("place_phone_call")]);

    // A tool-making token sees how tools are made, and the actions.
    let maker = bearer(&rig.token(&["tools"]));
    let as_maker = [("authorization", maker.as_str())];
    let made: BTreeSet<String> = rig.mcp_as(&as_maker, "tools/list", json!({})).await["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(made, ["add_mcp_server", "delete_tool", "list_tools", "save_tool", "test_tool"].iter().map(|s| s.to_string()).collect());
    let init = rig.mcp_as(&as_maker, "initialize", json!({ "protocolVersion": "2025-06-18" })).await;
    assert!(init["result"]["instructions"].as_str().unwrap().contains("kind \"code\""), "{init}");
}

#[test]
fn callers_are_labelled_and_scoped() {
    assert_eq!(Caller::Local.label("mcp"), "mcp:local");
    assert!(crate::tokens::SCOPES.iter().all(|s| Caller::Local.allows(s)));
    let token = Token { id: "t_1".into(), name: "claude-code".into(), hint: "vsp_abc…".into(), sha256: String::new(), scopes: vec!["read".into(), "learn".into()], created_at: 0, last_used_at: None };
    let caller = Caller::Token(token.clone());
    assert_eq!(caller.label("a2a"), "a2a:claude-code");
    assert_eq!(crate::tokens::SCOPES.iter().filter(|s| caller.allows(s)).collect::<Vec<_>>(), vec![&"read", &"learn"]);
    assert!(!caller.allows("admin") && !caller.allows(""));
    assert!(token.public().get("sha256").is_none(), "the hash is never shown");
}

// ── MCP ──────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_initialize_negotiates_the_version_and_opens_a_session() {
    let rig = Rig::start(AppConfig::default()).await;
    let mut sessions = BTreeSet::new();
    for asked in ["2025-06-18", "2024-11-05", "2025-11-25", "1999-01-01", ""] {
        let (status, h, body) = rig.post("/mcp", &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": asked, "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } }), &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(h["content-type"].to_str().unwrap().starts_with("application/json"));
        let session = h.get("mcp-session-id").expect("a session id").to_str().unwrap().to_string();
        assert!(!session.is_empty() && session.is_ascii());
        sessions.insert(session);
        let r: Value = serde_json::from_str(&body).unwrap();
        let got = r["result"]["protocolVersion"].as_str().unwrap();
        if SUPPORTED.contains(&asked) {
            assert_eq!(got, asked, "a supported version is echoed");
        } else {
            assert!(SUPPORTED.contains(&got), "{asked} → {got}: one we speak");
        }
        let caps = &r["result"]["capabilities"];
        assert!(caps["tools"].is_object() && caps["resources"].is_object() && caps["prompts"].is_object(), "{caps}");
        assert_eq!(r["result"]["serverInfo"]["name"], "vesper");
        assert!(r["result"]["instructions"].as_str().unwrap().contains("place_phone_call"));
    }
    assert_eq!(sessions.len(), 5, "each initialize opens its own session");
    // Only initialize opens one.
    let (_, h, _) = rig.post("/mcp", &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }), &[]).await;
    assert!(h.get("mcp-session-id").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_notifications_and_responses_are_accepted_without_a_body() {
    let rig = Rig::start(AppConfig::default()).await;
    for message in [
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!([{ "jsonrpc": "2.0", "method": "notifications/initialized" }, { "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 1 } }]),
        json!({ "jsonrpc": "2.0", "id": 9, "result": {} }),
    ] {
        let (status, _, body) = rig.post("/mcp", &message, &[]).await;
        assert_eq!((status, body.as_str()), (StatusCode::ACCEPTED, ""), "{message}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_answers_ping_and_refuses_unknown_methods_and_bad_json() {
    let rig = Rig::start(AppConfig::default()).await;
    let (_, _, body) = rig.post("/mcp", &json!({ "jsonrpc": "2.0", "id": "p-7", "method": "ping" }), &[]).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!({ "jsonrpc": "2.0", "id": "p-7", "result": {} }));
    let unknown = rig.mcp("sampling/nothing", json!({})).await;
    assert_eq!((unknown["id"].clone(), unknown["error"]["code"].clone()), (json!(1), json!(-32601)));
    let res = rig.http.post(rig.url("/mcp")).header("content-type", "application/json").body("{not json").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let r: Value = res.json().await.unwrap();
    assert_eq!((r["id"].clone(), r["error"]["code"].clone()), (Value::Null, json!(-32700)));
    // No event stream to open; ending a session is fine.
    let get = rig.http.get(rig.url("/mcp")).send().await.unwrap();
    assert_eq!(get.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(get.headers()["allow"].to_str().unwrap().contains("POST"));
    assert_eq!(rig.http.delete(rig.url("/mcp")).send().await.unwrap().status(), StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_lists_every_tool_with_a_description_and_a_schema() {
    let rig = Rig::start(AppConfig::default()).await;
    let tools = rig.mcp("tools/list", json!({})).await["result"]["tools"].as_array().unwrap().clone();
    assert_eq!(tools.len(), 21, "16 of VESPER's, 5 to make tools");
    for t in &tools {
        assert!(!t["name"].as_str().unwrap().is_empty(), "{t}");
        assert!(t["description"].as_str().unwrap().len() > 20, "{t}");
        assert_eq!(t["inputSchema"]["type"], "object", "{t}");
        assert!(t["inputSchema"]["properties"].is_object(), "{t}");
        assert!(t["annotations"]["readOnlyHint"].is_boolean(), "{t}");
    }
    let names: BTreeSet<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for want in ["place_phone_call", "say_in_call", "tell_call", "end_call", "add_playbook_note", "decide", "reflect_on_call", "save_tool", "add_mcp_server"] {
        assert!(names.contains(want), "{want}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_status_works_without_a_call() {
    let rig = Rig::start(AppConfig::default()).await;
    let r = rig.tool("vesper_status", json!({})).await;
    assert_eq!(r["isError"], false, "{r}");
    let s = &r["structuredContent"];
    assert_eq!((s["agent"].clone(), s["call"].clone()), (json!("VESPER"), Value::Null));
    assert_eq!(s["phone"]["ready"], false);
    assert!(s["phone"]["why_not"].as_str().unwrap().contains("Phone calls are off"));
    assert_eq!(s["insight"]["enabled"], true);
    assert_eq!(serde_json::from_str::<Value>(&text(&r)).unwrap(), *s, "the text is the same JSON");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_live_call_tools_say_so_when_no_call_is_running() {
    let rig = Rig::start(AppConfig::default()).await;
    for (tool, args) in [
        ("say_in_call", json!({ "text": "Your order has shipped." })),
        ("tell_call", json!({ "text": "The taxi has arrived" })),
        ("interrupt_call", json!({})),
        ("end_call", json!({})),
        ("teach_answer", json!({ "question": "When do you open?", "answer": "At nine." })),
    ] {
        let r = rig.tool(tool, args).await;
        assert_eq!(r["isError"], true, "{tool}: {r}");
        assert!(text(&r).contains("no call is running"), "{tool}: {r}");
    }
    let r = rig.tool("place_phone_call", json!({ "to": "+14155550123", "instructions": "Confirm the booking" })).await;
    assert_eq!(r["isError"], true);
    assert!(text(&r).contains("Phone calls are off"), "{r}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_reads_analytics_the_playbook_and_decisions_from_an_empty_store() {
    let rig = Rig::start(AppConfig::default()).await;
    for period in ["day", "week", "month", "hour", "fortnight"] {
        let r = rig.tool("get_analytics", json!({ "period": period, "days": 7 })).await;
        assert_eq!(r["isError"], false, "{period}: {r}");
        assert_eq!(r["structuredContent"]["overview"]["calls"], 0, "{r}");
    }
    let p = rig.tool("get_playbook", json!({})).await;
    assert_eq!((p["isError"].clone(), p["structuredContent"]["notes"].clone()), (json!(false), json!([])));
    let d = rig.tool("get_decisions", json!({ "status": "active" })).await;
    assert_eq!(d["structuredContent"]["decisions"], json!([]), "{d}");
    assert_eq!(rig.tool("get_decision_graph", json!({})).await["isError"], false);
    assert!(rig.tool("list_calls", json!({ "limit": 5 })).await["structuredContent"]["calls"].is_array());
    let bad = rig.tool("get_call", json!({ "call_id": "yesterday" })).await;
    assert!(bad["isError"] == true && text(&bad).contains("is not a call id"), "{bad}");
    let missing = rig.tool("get_call", json!({ "call_id": uuid::Uuid::new_v4().to_string() })).await;
    assert!(missing["isError"] == true && text(&missing).contains("no call"), "{missing}");
    let unknown = rig.mcp("tools/call", json!({ "name": "format_disk", "arguments": {} })).await;
    assert_eq!(unknown["error"]["code"], -32602);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_serves_resources_and_prompts() {
    let rig = Rig::start(AppConfig::default()).await;
    let list = rig.mcp("resources/list", json!({})).await;
    let uris: Vec<&str> = list["result"]["resources"].as_array().unwrap().iter().map(|r| r["uri"].as_str().unwrap()).collect();
    assert_eq!(uris, ["vesper://status", "vesper://playbook", "vesper://analytics/week", "vesper://jobs"]);
    let templates = rig.mcp("resources/templates/list", json!({})).await;
    assert_eq!(templates["result"]["resourceTemplates"][0]["uriTemplate"], "vesper://calls/{call_id}");

    let read = |uri: &str| rig.mcp("resources/read", json!({ "uri": uri }));
    let status = read("vesper://status").await;
    let content = &status["result"]["contents"][0];
    assert_eq!((content["uri"].clone(), content["mimeType"].clone()), (json!("vesper://status"), json!("application/json")));
    assert_eq!(serde_json::from_str::<Value>(content["text"].as_str().unwrap()).unwrap()["agent"], "VESPER");
    assert_eq!(read("vesper://playbook").await["result"]["contents"][0]["text"], "No lessons yet.");
    let week: Value = serde_json::from_str(read("vesper://analytics/week").await["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(week["overview"]["calls"], 0);
    let jobs: Value = serde_json::from_str(read("vesper://jobs").await["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert!(jobs["jobs"].is_array() && jobs["stats"].is_object(), "{jobs}");
    for missing in [format!("vesper://calls/{}", uuid::Uuid::new_v4()), "vesper://calls/nope".into(), "vesper://secrets".into()] {
        assert_eq!(read(&missing).await["error"]["code"], -32002, "{missing}");
    }

    let prompts = rig.mcp("prompts/list", json!({})).await;
    assert_eq!(prompts["result"]["prompts"].as_array().unwrap().len(), 2);
    let brief = rig.mcp("prompts/get", json!({ "name": "brief_a_call", "arguments": { "goal": "confirm Sam's appointment", "to": "+14155550123" } })).await;
    let message = &brief["result"]["messages"][0];
    assert_eq!(message["role"], "user");
    let words = message["content"]["text"].as_str().unwrap();
    assert!(words.contains("+14155550123") && words.contains("confirm Sam's appointment") && words.contains("place_phone_call"), "{words}");
    let review = rig.mcp("prompts/get", json!({ "name": "review_calls", "arguments": { "days": "3" } })).await;
    assert!(review["result"]["messages"][0]["content"]["text"].as_str().unwrap().contains("last 3 days"));
    assert_eq!(rig.mcp("prompts/get", json!({ "name": "nope" })).await["error"]["code"], -32602);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_answers_a_batch_with_an_array() {
    let rig = Rig::start(AppConfig::default()).await;
    let batch = json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }, { "jsonrpc": "2.0", "id": 2, "method": "tools/list" }]);
    let (status, _, body) = rig.post("/mcp", &batch, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let replies: Vec<Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(replies.iter().map(|r| r["id"].clone()).collect::<Vec<_>>(), vec![json!(1), json!(2)]);
    assert!(replies[1]["result"]["tools"].is_array());
    // A notification in a batch gets no reply; the array stays an array.
    let mixed = json!([{ "jsonrpc": "2.0", "method": "notifications/initialized" }, { "jsonrpc": "2.0", "id": 3, "method": "ping" }]);
    let (_, _, body) = rig.post("/mcp", &mixed, &[]).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!([{ "jsonrpc": "2.0", "id": 3, "result": {} }]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_refuses_pages_from_another_origin() {
    let rig = Rig::start(AppConfig::default()).await;
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    let (status, _, _) = rig.post("/mcp", &ping, &[("origin", "https://evil.example")]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = rig.post("/mcp", &ping, &[("origin", "null")]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let own = format!("http://{}", rig.addr);
    let (status, _, _) = rig.post("/mcp", &ping, &[("origin", &own)]).await;
    assert_eq!(status, StatusCode::OK, "a page of this host may");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_teach_vesper_and_decide_on_its_proposals() {
    let rig = Rig::start(AppConfig::default()).await;
    let added = rig.tool("add_playbook_note", json!({ "note": "Spell out confirmation codes letter by letter", "category": "clarity", "priority": 3 })).await;
    assert_eq!(added["isError"], false, "{added}");
    let note = added["structuredContent"].clone();
    assert_eq!((note["status"].clone(), note["kind"].clone(), note["source"].clone()), (json!("active"), json!("note"), json!("mcp:local")));
    let book = rig.tool("get_playbook", json!({})).await["structuredContent"].clone();
    assert_eq!(book["notes"].as_array().unwrap().len(), 1);
    assert!(book["prompt"].as_str().unwrap().contains("letter by letter"));
    let dup = rig.tool("add_playbook_note", json!({ "note": "Spell out confirmation codes letter by letter." })).await;
    assert!(dup["isError"] == true && text(&dup).contains("already has"), "{dup}");
    let id = note["id"].as_str().unwrap();
    assert_eq!(rig.hub.edit_note(id, "Spell codes out letter by letter", Some(2)).await.unwrap(), json!({ "edited": id }));
    assert!(rig.hub.edit_note("d_nope", "x", None).await.unwrap_err().contains("no note"));

    // A setting a reflection proposed: accepting it changes the setting (and the file).
    let proposal = |path: &str, from: Value, to: Value| {
        rig.learn.insight.add_decision(&vesper_insight::store::NewDecision {
            title: format!("Set {path}"),
            kind: "setting".into(),
            change: json!({ "path": path, "from": from, "to": to }),
            rationale: "answers felt slow".into(),
            category: "latency".into(),
            priority: 2,
            status: "proposed".into(),
            source: "reflection".into(),
            call_id: None,
        })
    };
    let wait = proposal("blueprint.silence_timeout_ms", json!(1_000), json!(900.0)).unwrap();
    let decided = rig.tool("decide", json!({ "decision_id": wait.id, "action": "accept", "why": "agreed" })).await;
    assert_eq!(decided["structuredContent"]["status"], "active", "{decided}");
    assert!(eventually(Duration::from_secs(5), || rig.hub.config().blueprint.silence_timeout_ms == 900).await, "the setting changed");
    let warmth = proposal("llm.temperature", json!(0.7), json!(0.4)).unwrap();
    rig.tool("decide", json!({ "decision_id": warmth.id, "action": "accept" })).await;
    assert!(eventually(Duration::from_secs(5), || (rig.hub.config().llm.temperature - 0.4).abs() < 1e-6).await);
    let saved = AppConfig::load(&rig.config_path).unwrap();
    assert_eq!((saved.blueprint.silence_timeout_ms, saved.llm.temperature), (900, 0.4), "saved for the next call");
    let again = rig.tool("decide", json!({ "decision_id": wait.id, "action": "accept" })).await;
    assert!(again["isError"] == true && text(&again).contains("cannot accept"), "{again}");
    let reverted = rig.tool("decide", json!({ "decision_id": note["id"], "action": "revert" })).await;
    assert_eq!(reverted["structuredContent"]["status"], "reverted");
    assert_eq!(rig.tool("get_playbook", json!({})).await["structuredContent"]["notes"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_hub_queues_learning_jobs_once() {
    let rig = Rig::start(AppConfig::default()).await;
    let call = uuid::Uuid::new_v4().to_string();
    let r = rig.tool("reflect_on_call", json!({ "call_id": call })).await;
    assert_eq!(r["isError"], false, "{r}");
    let job = r["structuredContent"]["job"].as_i64().unwrap();
    assert_eq!(rig.hub.reflect(&call).unwrap()["job"], job, "not queued twice");
    let analyse = rig.hub.reanalyze(&call).unwrap()["job"].as_i64().unwrap();
    assert_ne!(analyse, job);
    assert!(rig.hub.consolidate().unwrap()["job"].is_i64());
    assert!(rig.hub.reflect("not-a-call").unwrap_err().contains("is not a call id"));
    let listed = rig.hub.jobs(Some("queued".into()), None, 10).await.unwrap();
    let kinds: BTreeSet<&str> = listed["jobs"].as_array().unwrap().iter().map(|j| j["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, BTreeSet::from([crate::learn::ANALYZE, crate::learn::REFLECT, crate::learn::CONSOLIDATE]));
    assert_eq!(listed["stats"]["by_status"]["queued"], 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn past_calls_are_listed_searched_and_read() {
    let rig = Rig::start(AppConfig::default()).await;
    let number = format!("+1555{:07}", rand_digits());
    let mut record = vesper_link::CallRecord::new("deepgram:nova-3".into(), "fish:s1".into(), "openrouter:x".into(), "silero".into());
    record.channel = "phone".into();
    record.direction = "inbound".into();
    record.peer = Some(number.clone());
    record.push(vesper_link::Speaker::User, "I would like to move my booking to Friday".into());
    record.push(vesper_link::Speaker::Assistant, "Mm-hmm.".into());
    record.transcript[1].filler = true;
    record.push(vesper_link::Speaker::Assistant, "Of course, Friday at ten works.".into());
    record.transcript[2].interrupted = true;
    record.transcript[2].from_ms = Some(4_260);
    record.ended_at = Some(record.started_at + chrono::Duration::seconds(42));
    vesper_link::HistoryStore::open_default().unwrap().save(&record).unwrap();

    let found = rig.tool("list_calls", json!({ "search": number })).await["structuredContent"]["calls"].clone();
    assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
    assert_eq!((found[0]["id"].clone(), found[0]["seconds"].clone()), (json!(record.id), json!(42)));
    assert_eq!(found[0]["first_words"], "I would like to move my booking to Friday");
    let by_words = rig.hub.calls(200, Some("MOVE MY BOOKING".into())).await.unwrap();
    assert!(by_words["calls"].as_array().unwrap().iter().any(|c| c["id"] == json!(record.id)));

    let call = rig.tool("get_call", json!({ "call_id": record.id.to_string() })).await["structuredContent"].clone();
    let speakers: Vec<&str> = call["transcript"].as_array().unwrap().iter().map(|l| l["speaker"].as_str().unwrap()).collect();
    assert_eq!(speakers, ["caller", "vesper_backchannel", "vesper"]);
    assert_eq!((call["transcript"][2]["cut_off"].clone(), call["transcript"][2]["at_s"].clone()), (json!(true), json!(4.3)));
    assert_eq!((call["peer"].clone(), call["analysis"].clone()), (json!(number), Value::Null));
    let resource = rig.mcp("resources/read", json!({ "uri": format!("vesper://calls/{}", record.id) })).await;
    assert!(resource["result"]["contents"][0]["text"].as_str().unwrap().contains("move my booking"));
    assert_eq!(super::transcript_text(&record), "CALLER: I would like to move my booking to Friday\nVESPER: Of course, Friday at ten works.");
}

fn rand_digits() -> u32 {
    (uuid::Uuid::new_v4().as_u128() % 10_000_000) as u32
}

// ── A2A ──────────────────────────────────────────────────────────────────

fn send(parts: Value) -> Value {
    json!({ "message": { "kind": "message", "role": "user", "messageId": uuid::Uuid::new_v4().to_string(), "contextId": "ctx-1", "parts": parts } })
}

fn ask(words: &str) -> Value {
    send(json!([{ "kind": "text", "text": words }]))
}

fn skill(data: Value) -> Value {
    send(json!([{ "kind": "data", "data": data }]))
}

fn phone_call(to: &str) -> Value {
    skill(json!({ "skill": "phone_call", "to": to, "instructions": "Confirm the order and its delivery date" }))
}

/// The words of a task's latest status.
fn said(task: &Value) -> String {
    task["status"]["message"]["parts"][0]["text"].as_str().unwrap_or_default().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_card_describes_vesper_and_where_to_reach_it() {
    let rig = Rig::start(AppConfig::default()).await;
    let res = rig.http.get(rig.url("/.well-known/agent-card.json")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["access-control-allow-origin"], "*");
    let card: Value = res.json().await.unwrap();
    assert_eq!(card["protocolVersion"], "0.3.0");
    assert_eq!(card["name"], "VESPER");
    assert_eq!(card["url"], format!("http://{}/a2a", rig.addr));
    assert_eq!(card["preferredTransport"], "JSONRPC");
    let skills: Vec<&str> = card["skills"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(skills, ["phone_call", "call_insights", "live_call", "playbook"]);
    assert_eq!(card["securitySchemes"]["bearer"]["type"], "http");
    assert_eq!(card["securitySchemes"]["bearer"]["scheme"], "bearer");
    assert_eq!(card["security"], json!([{ "bearer": [] }]));
    assert_eq!((card["capabilities"]["streaming"].clone(), card["capabilities"]["pushNotifications"].clone()), (json!(true), json!(false)));
    let old: Value = rig.http.get(rig.url("/.well-known/agent.json")).send().await.unwrap().json().await.unwrap();
    assert_eq!(old, card, "the older path serves the same card");

    // Behind the portal: the forwarded scheme, host and prefix.
    let behind: Value = rig
        .http
        .get(rig.url("/.well-known/agent-card.json"))
        .header("x-forwarded-proto", "https")
        .header("x-forwarded-host", "vesper.example.com, internal:7878")
        .header("x-forwarded-prefix", "/portal/v1/")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(behind["url"], "https://vesper.example.com/portal/v1/a2a");
    assert_eq!(behind["provider"]["url"], "https://vesper.example.com/portal/v1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_card_names_the_configured_public_url() {
    let mut cfg = AppConfig::default();
    cfg.interop.public_url = "https://agents.example.com/vesper/".into();
    cfg.interop.name = "Front desk".into();
    let rig = Rig::start(cfg).await;
    let card: Value = rig.http.get(rig.url("/.well-known/agent-card.json")).header("x-forwarded-host", "elsewhere.example").send().await.unwrap().json().await.unwrap();
    assert_eq!((card["url"].clone(), card["name"].clone()), (json!("https://agents.example.com/vesper/a2a"), json!("Front desk")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_answers_insight_questions_with_a_message() {
    let rig = Rig::start(AppConfig::default()).await;
    for params in [skill(json!({ "skill": "call_insights", "question": "How did calls go?" })), ask("How did this week's calls go?")] {
        let r = rig.a2a("message/send", params).await;
        assert_eq!(r["id"], "req-1");
        let m = &r["result"];
        assert_eq!((m["kind"].clone(), m["role"].clone(), m["contextId"].clone()), (json!("message"), json!("agent"), json!("ctx-1")), "{r}");
        assert!(m["messageId"].is_string());
        assert!(text(m).contains("In the last 30 days: 0 calls"), "{m}");
        assert_eq!(m["parts"][1]["kind"], "data");
        assert_eq!(m["parts"][1]["data"]["last_30_days"]["calls"], 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_routes_plain_text_by_rules_without_a_model() {
    let rig = Rig::start(AppConfig::default()).await;
    let reply = |r: Value| text(&r["result"]);
    assert_eq!(reply(rig.a2a("message/send", ask("Say: your order has shipped")).await), "Could not say: no call is running");
    assert_eq!(reply(rig.a2a("message/send", ask("Tell the caller the taxi is here")).await), "Could not tell: no call is running");
    assert_eq!(reply(rig.a2a("message/send", ask("hang up now")).await), "Could not end: no call is running");
    assert_eq!(reply(rig.a2a("message/send", ask("What lessons does VESPER follow?")).await), "VESPER has no lessons yet.");
    // Letters whose lower case is shorter (the Kelvin sign, a capital sharp s): no panic, the words kept.
    for words in ["Say: \u{212A}elvin", "SAY: \u{1E9E}\u{1E9E} gro\u{1E9E}", "Tell: \u{212A}"] {
        let r = rig.a2a("message/send", ask(words)).await;
        assert!(reply(r.clone()).starts_with("Could not "), "{words}: {r}");
    }
    let added = rig.a2a("message/send", skill(json!({ "skill": "playbook", "action": "add", "note": "Spell codes out letter by letter" }))).await;
    assert!(reply(added.clone()).starts_with("Added to the playbook"), "{added}");
    assert_eq!(added["result"]["parts"][1]["data"]["status"], "active");
    let book = rig.a2a("message/send", skill(json!({ "skill": "playbook", "action": "read" }))).await;
    assert!(reply(book).contains("letter by letter"));
    let live = rig.a2a("message/send", skill(json!({ "skill": "live_call", "action": "dance" }))).await;
    assert!(reply(live).contains("unknown action `dance`"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_refuses_malformed_requests_and_unknown_tasks() {
    let rig = Rig::start(AppConfig::default()).await;
    let code = |r: Value| r["error"]["code"].as_i64().unwrap_or_default();
    assert_eq!(code(rig.a2a("message/send", json!({})).await), -32602);
    assert_eq!(code(rig.a2a("message/send", send(json!([]))).await), -32602);
    assert_eq!(code(rig.a2a("message/send", ask("   ")).await), -32602);
    assert_eq!(code(rig.a2a("message/send", skill(json!({ "skill": "teleport" }))).await), -32602);
    assert_eq!(code(rig.a2a("tasks/get", json!({ "id": "no-such-task" })).await), -32001);
    assert_eq!(code(rig.a2a("tasks/cancel", json!({ "id": "no-such-task" })).await), -32001);
    assert_eq!(code(rig.a2a("tasks/resubscribe", json!({ "id": "no-such-task" })).await), -32001);
    for push in ["tasks/pushNotificationConfig/set", "tasks/pushNotificationConfig/get", "tasks/pushNotificationConfig/list", "tasks/pushNotificationConfig/delete"] {
        assert_eq!(code(rig.a2a(push, json!({ "id": "t" })).await), -32003, "{push}");
    }
    assert_eq!(code(rig.a2a("agent/getAuthenticatedExtendedCard", json!({})).await), -32004);
    assert_eq!(code(rig.a2a("tasks/dance", json!({})).await), -32601);
    let res = rig.http.post(rig.url("/a2a")).header("content-type", "application/json").body("{oops").send().await.unwrap();
    assert_eq!(res.json::<Value>().await.unwrap()["error"]["code"], -32700);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_refuses_pages_from_another_origin() {
    // Like /mcp: a page elsewhere must not place calls through a visitor's browser
    // (this machine needs no token, and a plain-text POST needs no CORS preflight).
    let rig = Rig::start(AppConfig::default()).await;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "message/send", "params": phone_call("+14155550123") });
    let (status, _, _) = rig.post("/a2a", &body, &[("origin", "https://evil.example")]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let own = format!("http://{}", rig.addr);
    let (status, _, _) = rig.post("/a2a", &json!({ "jsonrpc": "2.0", "id": 1, "method": "tasks/get", "params": { "id": "x" } }), &[("origin", &own)]).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_scopes_decide_what_a_token_may_ask() {
    let rig = Rig::start(AppConfig::default()).await;
    let reader = bearer(&rig.token(&["read"]));
    let reader = [("authorization", reader.as_str())];
    assert_eq!(rig.a2a_as(&reader, "message/send", phone_call("+14155550123")).await["error"]["code"], -32004);
    assert_eq!(rig.a2a_as(&reader, "message/send", ask("Say: hello")).await["error"]["code"], -32004);
    assert_eq!(rig.a2a_as(&reader, "message/send", skill(json!({ "skill": "playbook", "add": "x" }))).await["error"]["code"], -32004);
    assert_eq!(rig.a2a_as(&reader, "message/send", ask("How did it go?")).await["result"]["kind"], "message");
    let caller = bearer(&rig.token(&["phone"]));
    assert_eq!(rig.a2a_as(&[("authorization", caller.as_str())], "message/send", ask("How did it go?")).await["error"]["code"], -32004);
    assert_eq!(rig.a2a_as(&[("authorization", caller.as_str())], "message/send", phone_call("+14155550123")).await["result"]["kind"], "task");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_phone_calls_fail_helpfully_when_telephony_is_off() {
    let rig = Rig::start(AppConfig::default()).await;
    let r = rig.a2a("message/send", phone_call("+1 (415) 555-0123")).await;
    let task = &r["result"];
    assert_eq!(task["kind"], "task", "{r}");
    assert!(matches!(task["status"]["state"].as_str(), Some("submitted" | "failed")), "{task}");
    assert_eq!((task["contextId"].clone(), task["metadata"]["skill"].clone(), task["metadata"]["to"].clone()), (json!("ctx-1"), json!("phone_call"), json!("+14155550123")));
    assert_eq!(task["history"][0]["role"], "user");
    let id = task["id"].as_str().unwrap();
    let done = rig.finished_task(id).await;
    assert_eq!(done["status"]["state"], "failed");
    assert!(said(&done).contains("could not be placed") && said(&done).contains("Phone calls are off"), "{done}");
    assert_eq!(done["status"]["message"]["taskId"], id);
    let short = rig.a2a("tasks/get", json!({ "id": id, "historyLength": 1 })).await["result"].clone();
    assert_eq!(short["history"].as_array().unwrap().len(), 1);
    assert_eq!(short["history"][0], done["status"]["message"], "the latest message is kept");
    let cancel = rig.a2a("tasks/cancel", json!({ "id": id })).await;
    assert_eq!(cancel["error"]["code"], -32002, "{cancel}");
    assert!(cancel["error"]["message"].as_str().unwrap().contains("already failed"));

    // Blocking: the answer is the finished task.
    let mut blocking = phone_call("+14155550123");
    blocking["configuration"] = json!({ "blocking": true });
    let r = rig.a2a("message/send", blocking).await;
    assert_eq!(r["result"]["status"]["state"], "failed", "{r}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_phone_calls_report_twilio_s_refusal() {
    let twilio = TwilioDouble::refusing(400, 21211, "The 'To' number +15005550001 is not a valid phone number.").await;
    let rig = Rig::start(with_twilio(AppConfig::default(), &twilio.api_base)).await;
    let id = rig.a2a("message/send", phone_call("+15005550001")).await["result"]["id"].as_str().unwrap().to_string();
    let done = rig.finished_task(&id).await;
    assert_eq!(done["status"]["state"], "failed");
    let why = said(&done);
    assert!(why.contains("could not be placed") && why.contains("not a valid phone number") && why.contains("21211"), "{why}");
    assert_eq!(twilio.dials().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_phone_calls_report_an_unreachable_twilio() {
    let rig = Rig::start(with_twilio(AppConfig::default(), &closed_port().await)).await;
    let id = rig.a2a("message/send", phone_call("+14155550123")).await["result"]["id"].as_str().unwrap().to_string();
    let done = rig.finished_task(&id).await;
    assert_eq!(done["status"]["state"], "failed");
    assert!(said(&done).contains("could not be placed") && said(&done).contains("127.0.0.1"), "{done}");
}

const SID: &str = "CA11111111111111111111111111111111";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_phone_calls_follow_the_provider_s_status() {
    let twilio = TwilioDouble::placing(SID).await;
    let rig = Rig::start(with_twilio(AppConfig::default(), &twilio.api_base)).await;
    let id = rig.a2a("message/send", phone_call("+15557654321")).await["result"]["id"].as_str().unwrap().to_string();
    let ringing = rig.task_until(&id, |t| t["status"]["state"] == "working").await;
    assert_eq!(said(&ringing), "Calling +15557654321…");
    assert!(ringing["metadata"]["token"].as_str().is_some_and(|t| t.len() == 64), "{ringing}");

    let dial = &twilio.dials()[0];
    assert_eq!((dial.get("To"), dial.get("From"), dial.get("Timeout")), (Some("+15557654321"), Some(FROM_NUMBER), Some("30")));
    assert_eq!(dial.get("StatusCallback"), Some("https://vesper.test/telephony/twilio/status"));
    assert_eq!(dial.all("StatusCallbackEvent"), ["initiated", "ringing", "answered", "completed"]);
    let twiml = dial.get("Twiml").unwrap();
    assert!(twiml.contains(r#"<Stream url="wss://vesper.test/telephony/twilio/media">"#) && twiml.contains(ringing["metadata"]["token"].as_str().unwrap()), "{twiml}");
    use base64::Engine;
    let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{ACCOUNT_SID}:{AUTH_TOKEN}")));
    assert_eq!(dial.authorization.as_deref(), Some(basic.as_str()));

    let (status, _) = rig.signed_webhook("/telephony/twilio/status", &[("CallSid", SID), ("CallStatus", "busy"), ("AccountSid", ACCOUNT_SID)]).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let done = rig.finished_task(&id).await;
    assert_eq!((done["status"]["state"].clone(), said(&done)), (json!("failed"), "The line was busy.".to_string()));
    let states: Vec<&str> = done["history"].as_array().unwrap().iter().skip(1).map(|m| m["parts"][0]["text"].as_str().unwrap()).collect();
    assert_eq!(states, ["Calling +15557654321…", "The line was busy."], "the history keeps every step");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_cancelling_a_ringing_call_hangs_it_up() {
    let twilio = TwilioDouble::placing(SID).await;
    let rig = Rig::start(with_twilio(AppConfig::default(), &twilio.api_base)).await;
    let id = rig.a2a("message/send", phone_call("+15557654321")).await["result"]["id"].as_str().unwrap().to_string();
    rig.task_until(&id, |t| t["status"]["state"] == "working").await;
    let cancelled = rig.a2a("tasks/cancel", json!({ "id": id })).await;
    assert_eq!(cancelled["result"]["status"]["state"], "canceled", "{cancelled}");
    assert_eq!(said(&cancelled["result"]), "Cancelled.");
    assert!(eventually(Duration::from_secs(5), || twilio.hangups().contains(&SID.to_string())).await, "{:?}", twilio.seen());
    // It stays cancelled whatever the line does next.
    rig.signed_webhook("/telephony/twilio/status", &[("CallSid", SID), ("CallStatus", "canceled")]).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(rig.a2a("tasks/get", json!({ "id": id })).await["result"]["status"]["state"], "canceled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_cancelling_a_call_still_being_placed_hangs_it_up_once_placed() {
    let twilio = TwilioDouble::placing(SID).await;
    twilio.slow_down(Duration::from_millis(700));
    let rig = Rig::start(with_twilio(AppConfig::default(), &twilio.api_base)).await;
    let id = rig.a2a("message/send", phone_call("+15557654321")).await["result"]["id"].as_str().unwrap().to_string();
    assert!(eventually(Duration::from_secs(5), || !twilio.dials().is_empty()).await, "Twilio is being asked");
    let cancelled = rig.a2a("tasks/cancel", json!({ "id": id })).await;
    assert_eq!(cancelled["result"]["status"]["state"], "canceled", "{cancelled}");
    // The dial still goes through: the line must not go on ringing for nobody.
    assert!(eventually(Duration::from_secs(5), || twilio.hangups().contains(&SID.to_string())).await, "the placed call was not hung up: {:?}", twilio.seen());
    assert_eq!(rig.a2a("tasks/get", json!({ "id": id })).await["result"]["status"]["state"], "canceled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_streams_an_insight_answer_as_one_event() {
    let rig = Rig::start(AppConfig::default()).await;
    let (kind, events) = rig.a2a_stream("message/stream", skill(json!({ "skill": "call_insights" }))).await;
    assert!(kind.starts_with("text/event-stream"), "{kind}");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!((events[0]["jsonrpc"].clone(), events[0]["id"].clone()), (json!("2.0"), json!("stream-1")));
    assert_eq!(events[0]["result"]["kind"], "message");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_streams_a_phone_task_to_its_end_and_resubscribes_to_it() {
    let rig = Rig::start(AppConfig::default()).await;
    let (kind, events) = rig.a2a_stream("message/stream", phone_call("+14155550123")).await;
    assert!(kind.starts_with("text/event-stream"));
    assert!(!events.is_empty() && events.iter().all(|e| e["id"] == "stream-1"), "{events:?}");
    assert_eq!(events[0]["result"]["kind"], "task");
    let last = &events.last().unwrap()["result"];
    let state = last["status"]["state"].clone();
    assert_eq!(state, "failed", "{events:?}");
    assert!(last["kind"] == "task" || last["final"] == true, "the stream ends on the final state: {last}");
    let id = events[0]["result"]["id"].as_str().unwrap();
    let (_, again) = rig.a2a_stream("tasks/resubscribe", json!({ "id": id })).await;
    assert_eq!(again.len(), 1, "a finished task is sent once: {again:?}");
    assert_eq!(again[0]["result"]["status"]["state"], "failed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a2a_tasks_outlive_a_restart() {
    let twilio = TwilioDouble::placing(SID).await;
    let rig = Rig::start(with_twilio(AppConfig::default(), &twilio.api_base)).await;
    // Not a number: the data part names no skill it can do.
    assert_eq!(rig.a2a("message/send", phone_call("+12")).await["error"]["code"], -32602);
    let ringing = rig.a2a("message/send", phone_call("+15557654321")).await["result"]["id"].as_str().unwrap().to_string();
    rig.task_until(&ringing, |t| t["status"]["state"] == "working").await;

    // A second door on the same data: a restarted vesperd.
    let server = vesper_observe::Server::bind_with("127.0.0.1:0", false, Rig::routes(&rig.hub, &rig.phone, rig.dir.path())).await.unwrap();
    let res: Value = rig
        .http
        .post(format!("http://{}/a2a", server.local_addr()))
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tasks/get", "params": { "id": ringing } }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res["result"]["status"]["state"], "failed", "{res}");
    assert_eq!(said(&res["result"]), "VESPER restarted while this task ran.");
    assert_eq!(res["result"]["metadata"]["to"], "+15557654321");
}
