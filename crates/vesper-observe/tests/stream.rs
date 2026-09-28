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
    let backends = Backends { vad: Arc::new(EnergyVad::default()), stt: vec![Arc::new(EchoStt)], llm: vec![llm], tts: vec![Arc::new(SineSynth::default())], turn_judge: None, embedder: None, answer_check: None };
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
    assert_eq!(next(&mut ws).await["kind"], "idle");

    let (session, io) = session();
    server.attach(Observer::spawn(io.events_rx), io.director);
    assert_eq!(next(&mut ws).await["kind"], "call_started");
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

    server.detach();
    next_kind(&mut ws, "call_ended").await;
    session.decommission().await;
}

#[tokio::test]
async fn commands_are_refused_unless_control_is_on() {
    let server = vesper_observe::Server::bind("127.0.0.1:0", false).await.unwrap();
    let mut ws = connect(&server).await;
    let (session, io) = session();
    server.attach(Observer::spawn(io.events_rx), io.director);
    next_kind(&mut ws, "call_started").await;
    ws.send(Message::text(r#"{"op":"interrupt"}"#)).await.unwrap();
    assert!(next_kind(&mut ws, "error").await["message"].as_str().unwrap().contains("control is off"));
    session.decommission().await;
}

#[tokio::test]
async fn the_dashboard_page_is_served_on_the_same_port() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = vesper_observe::Server::bind("127.0.0.1:0", false).await.unwrap();
    let get = |path: &'static str| {
        let addr = server.local_addr();
        async move {
            let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
            let mut body = String::new();
            s.read_to_string(&mut body).await.unwrap();
            body
        }
    };
    let page = get("/").await;
    assert!(page.starts_with("HTTP/1.1 200 OK") && page.contains("<title>VESPER"), "{}", &page[..page.len().min(200)]);
    assert!(get("/nope").await.starts_with("HTTP/1.1 404"));
}

#[tokio::test]
async fn a_late_viewer_gets_the_conversation_so_far_exactly_once() {
    let server = vesper_observe::Server::bind("127.0.0.1:0", false).await.unwrap();
    let (events, rx) = vesper::events::Events::channel(64);
    let (session, io) = session();
    server.attach(Observer::spawn(rx), io.director);
    events.emit(vesper::SessionEvent::UserTranscript("said before you came".into()));
    tokio::time::sleep(Duration::from_millis(50)).await;

    let mut ws = connect(&server).await;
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
