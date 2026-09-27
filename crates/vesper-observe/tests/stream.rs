use std::time::Duration;

use futures::StreamExt;
use serde_json::Value;
use vesper::events::Events;
use vesper::{Observer, SessionEvent};

async fn next(ws: &mut (impl StreamExt<Item = Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>> + Unpin)) -> Value {
    let msg = tokio::time::timeout(Duration::from_secs(2), ws.next()).await.unwrap().unwrap().unwrap();
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}

#[tokio::test]
async fn a_client_sees_idle_then_the_call_as_json() {
    let server = vesper_observe::Server::bind("127.0.0.1:0").await.unwrap();
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}", server.local_addr())).await.unwrap();
    assert_eq!(next(&mut ws).await["kind"], "idle");

    let (events, rx) = Events::channel(64);
    let observer = Observer::spawn(rx);
    server.attach(observer);
    assert_eq!(next(&mut ws).await["kind"], "call_started");
    assert_eq!(next(&mut ws).await["kind"], "snapshot");

    events.emit(SessionEvent::UserTranscript("hello there".into()));
    let mut saw_event = false;
    for _ in 0..4 {
        let f = next(&mut ws).await;
        if f["kind"] == "event" {
            assert_eq!(f["event"]["type"], "user_transcript");
            assert_eq!(f["event"]["data"], "hello there");
            saw_event = true;
            break;
        }
    }
    assert!(saw_event);

    server.detach();
    let mut ended = false;
    for _ in 0..4 {
        if next(&mut ws).await["kind"] == "call_ended" {
            ended = true;
            break;
        }
    }
    assert!(ended);
}
