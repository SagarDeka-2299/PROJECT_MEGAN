use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;
use vesper::context::{ContextConfig, ContextEngine};
use vesper::traits::{EchoLlm, EchoStt, EnergyVad, SineSynth};
use vesper::{Backends, NexusSession, Observer, SessionIo, Spec};

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn next(ws: &mut Ws) -> Value {
    let msg = tokio::time::timeout(Duration::from_secs(2), ws.next()).await.unwrap().unwrap().unwrap();
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}

/// The next frame of `kind` (skipping snapshots and events in between).
async fn next_kind(ws: &mut Ws, kind: &str) -> Value {
    for _ in 0..64 {
        let f = next(ws).await;
        if f["kind"] == kind {
            return f;
        }
    }
    panic!("no {kind} frame");
}

fn session() -> (NexusSession, SessionIo) {
    let llm = Arc::new(EchoLlm);
    let context = ContextEngine::spawn(ContextConfig::default(), llm.clone()).unwrap();
    let backends = Backends { vad: Arc::new(EnergyVad::default()), stt: vec![Arc::new(EchoStt)], llm: vec![llm], tts: vec![Arc::new(SineSynth::default())], turn_judge: None, embedder: None, answer_check: None, store: None, fillers: None };
    NexusSession::awaken(Spec::default(), backends, context).unwrap()
}

async fn connect(server: &vesper_observe::Server) -> Ws {
    tokio_tungstenite::connect_async(format!("ws://{}", server.local_addr())).await.unwrap().0
}

#[tokio::test]
async fn a_client_sees_the_call_as_json_and_can_steer_it() {
    let server = vesper_observe::Server::bind("127.0.0.1:0", true).await.unwrap();
    let mut ws = connect(&server).await;
    let hello = next(&mut ws).await;
    assert_eq!((hello["kind"].as_str(), hello["control"].as_bool()), (Some("hello"), Some(true)));
    next_kind(&mut ws, "idle").await;

    let (session, io) = session();
    server.attach("c1", "Sales", 0, Observer::spawn(io.events_rx), io.director, None);
    let listed = next_kind(&mut ws, "calls").await;
    assert_eq!((listed["calls"][0]["id"].as_str(), listed["calls"][0]["own"].as_bool()), (Some("c1"), Some(false)), "a call it didn't start is listed, not followed");
    ws.send(Message::text(r#"{"op":"watch","call":"c1"}"#)).await.unwrap();
    let started = next_kind(&mut ws, "call_started").await;
    assert_eq!((started["id"].as_str(), started["agent"].as_str()), (Some("c1"), Some("Sales")));
    assert_eq!(next(&mut ws).await["kind"], "snapshot");

    ws.send(Message::text(r#"{"op":"insert_speech","text":"Your order is confirmed."}"#)).await.unwrap();
    assert_eq!(next_kind(&mut ws, "ack").await["op"], "insert_speech");
    loop {
        let f = next_kind(&mut ws, "event").await;
        if f["event"]["type"] == "insert_delivered" {
            assert_eq!(f["event"]["data"]["kind"], "speech");
            break;
        }
    }
    ws.send(Message::text(r#"{"op":"insert_speech","text":"  "}"#)).await.unwrap();
    assert!(next_kind(&mut ws, "error").await["message"].as_str().unwrap().contains("text"));

    server.detach("c1");
    next_kind(&mut ws, "call_ended").await;
    session.decommission().await;
}

#[tokio::test]
async fn commands_are_refused_unless_control_is_on() {
    let server = vesper_observe::Server::bind("127.0.0.1:0", false).await.unwrap();
    let mut ws = connect(&server).await;
    let (session, io) = session();
    server.attach("c1", "Sales", 0, Observer::spawn(io.events_rx), io.director, None);
    ws.send(Message::text(r#"{"op":"watch","call":"c1"}"#)).await.unwrap();
    next_kind(&mut ws, "call_started").await;
    ws.send(Message::text(r#"{"op":"interrupt"}"#)).await.unwrap();
    assert!(next_kind(&mut ws, "error").await["message"].as_str().unwrap().contains("control is off"));
    session.decommission().await;
}

#[tokio::test]
async fn plain_http_is_pointed_at_the_web_app() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = vesper_observe::Server::bind("127.0.0.1:0", false).await.unwrap();
    let mut s = tokio::net::TcpStream::connect(server.local_addr()).await.unwrap();
    s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    let mut body = String::new();
    s.read_to_string(&mut body).await.unwrap();
    assert!(body.starts_with("HTTP/1.1 426") && body.contains("web app"), "{body}");
}

#[tokio::test]
async fn a_late_viewer_gets_the_conversation_so_far_exactly_once() {
    let server = vesper_observe::Server::bind("127.0.0.1:0", false).await.unwrap();
    let (events, rx) = vesper::events::Events::channel(64);
    let (session, io) = session();
    server.attach("c1", "Sales", 0, Observer::spawn(rx), io.director, None);
    events.emit(vesper::SessionEvent::UserTranscript("said before you came".into()));
    tokio::time::sleep(Duration::from_millis(50)).await;

    let mut ws = connect(&server).await;
    ws.send(Message::text(r#"{"op":"watch","call":"c1"}"#)).await.unwrap();
    next_kind(&mut ws, "call_started").await;
    events.emit(vesper::SessionEvent::UserTranscript("said after".into()));
    let mut said = vec![];
    while said.len() < 2 {
        let f = next_kind(&mut ws, "event").await;
        if f["event"]["type"] == "user_transcript" {
            said.push(f["event"]["data"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(said, ["said before you came", "said after"]);
    session.decommission().await;
}

#[tokio::test]
async fn a_browser_call_streams_audio_both_ways_and_only_to_its_owner() {
    let mut server = vesper_observe::Server::bind("127.0.0.1:0", true).await.unwrap();
    let mut requests = server.requests().unwrap();
    let (mut owner, mut viewer) = (connect(&server).await, connect(&server).await);
    next_kind(&mut owner, "idle").await;
    next_kind(&mut viewer, "idle").await;

    owner.send(Message::text(r#"{"op":"start_call"}"#)).await.unwrap();
    assert_eq!(next_kind(&mut owner, "ack").await["op"], "start_call");
    let Some(vesper_observe::Request::StartCall { mut audio, agent: None, flow: None, token, transport: "websocket" }) = requests.recv().await else { panic!("no start") };

    server.notice("heads up");
    assert_eq!(next_kind(&mut viewer, "error").await["message"], "heads up");

    let (_session, io) = session();
    let rates = vesper_observe::Rates { input_rate: 16000, output_rate: 24000 };
    server.attach("c1", "Sales", token, Observer::spawn(io.events_rx), io.director, Some(rates));
    assert_eq!(next_kind(&mut owner, "call_started").await["audio"]["output_rate"], 24000);
    loop {
        let l = next_kind(&mut viewer, "calls").await;
        if let Some(c) = l["calls"].get(0) {
            assert_eq!(c["own"], false, "another's call is listed for the viewer, not its own");
            break;
        }
    }
    viewer.send(Message::text(r#"{"op":"watch","call":"c1"}"#)).await.unwrap();
    assert!(next_kind(&mut viewer, "call_started").await["audio"].is_null(), "a watcher gets no audio");

    owner.send(Message::binary(vec![1u8, 2, 3, 4])).await.unwrap();
    assert_eq!(audio.mic.recv().await.unwrap(), [1, 2, 3, 4]);
    audio.speaker.send(vec![9, 9]).await.unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(2), owner.next()).await.unwrap().unwrap().unwrap();
        if let Message::Binary(pcm) = msg {
            assert_eq!(&pcm[..], [9, 9]);
            break;
        }
    }

    owner.send(Message::text(r#"{"op":"end_call"}"#)).await.unwrap();
    assert_eq!(next_kind(&mut owner, "ack").await["op"], "end_call");
    assert!(matches!(requests.recv().await, Some(vesper_observe::Request::EndCall { call: Some(c), .. }) if c == "c1"));

    drop(owner); // the browser leaves: its mic closes
    assert!(tokio::time::timeout(Duration::from_secs(2), audio.mic.recv()).await.unwrap().is_none());
}


async fn http_get(addr: std::net::SocketAddr, path: &str) -> (u16, String) {
    let res = reqwest::get(format!("http://{addr}{path}")).await.unwrap();
    (res.status().as_u16(), res.text().await.unwrap())
}

#[tokio::test]
async fn health_pages_and_host_routes_are_served() {
    let routes = axum::Router::new().route("/agent", axum::routing::post(|body: String| async move { format!("got {body}") }));
    let server = vesper_observe::Server::bind_with("127.0.0.1:0", false, routes).await.unwrap();
    let (status, body) = http_get(server.local_addr(), "/healthz").await;
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["call"], false);
    server.serve_page("/", "<html>app</html>".into());
    let (status, body) = http_get(server.local_addr(), "/").await;
    assert_eq!((status, body.as_str()), (200, "<html>app</html>"));
    let res = reqwest::Client::new().post(format!("http://{}/agent", server.local_addr())).body("hi").send().await.unwrap();
    assert_eq!(res.headers().get("connection").map(|v| v.to_str().unwrap()), Some("close"), "plain HTTP closes after one answer");
    assert_eq!(res.text().await.unwrap(), "got hi");
    // A WebSocket still connects on any path.
    let mut ws = tokio_tungstenite::connect_async(format!("ws://{}/anything", server.local_addr())).await.unwrap().0;
    assert_eq!(next(&mut ws).await["kind"], "hello");
}

#[tokio::test]
async fn other_ops_go_to_the_host_and_come_back_as_replies() {
    let mut server = vesper_observe::Server::bind("127.0.0.1:0", true).await.unwrap();
    let mut requests = server.requests().unwrap();
    let mut ws = connect(&server).await;
    next_kind(&mut ws, "idle").await;
    ws.send(Message::text(r#"{"op":"insight.note.add","id":"r7","note":"Be brief"}"#)).await.unwrap();
    let Some(vesper_observe::Request::Op { op, args, reply }) = requests.recv().await else { panic!("no op") };
    assert_eq!((op.as_str(), args["note"].as_str()), ("insight.note.add", Some("Be brief")));
    reply.send(Ok(serde_json::json!({ "id": "d_1" }))).unwrap();
    let r = next_kind(&mut ws, "reply").await;
    assert_eq!((r["id"].as_str(), r["ok"].as_bool(), r["data"]["id"].as_str()), (Some("r7"), Some(true), Some("d_1")));
    ws.send(Message::text(r#"{"op":"phone.dial","id":2}"#)).await.unwrap();
    let Some(vesper_observe::Request::Op { reply, .. }) = requests.recv().await else { panic!("no op") };
    reply.send(Err("no phone set up".into())).unwrap();
    let r = next_kind(&mut ws, "reply").await;
    assert_eq!((r["id"].as_i64(), r["error"].as_str()), (Some(2), Some("no phone set up")));
}

#[tokio::test]
async fn topics_reach_clients_on_connect_and_on_change() {
    let server = vesper_observe::Server::bind("127.0.0.1:0", false).await.unwrap();
    server.publish("jobs", serde_json::json!({ "queued": 1 }));
    let mut ws = connect(&server).await;
    let t = next_kind(&mut ws, "topic").await;
    assert_eq!((t["topic"].as_str(), t["data"]["queued"].as_i64()), (Some("jobs"), Some(1)));
    server.publish("jobs", serde_json::json!({ "queued": 0 }));
    let t = next_kind(&mut ws, "topic").await;
    assert_eq!(t["data"]["queued"], 0);
    // An op from a viewer without control is refused.
    ws.send(Message::text(r#"{"op":"insight.note.add","id":1}"#)).await.unwrap();
    assert!(next_kind(&mut ws, "error").await["message"].as_str().unwrap().contains("control is off"));
}
