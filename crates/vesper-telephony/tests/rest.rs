//! Twilio's REST calls, against a stand-in server: the right path, basic
//! auth with the account, and the form Twilio expects.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use vesper_telephony::twilio::Twilio;
use vesper_telephony::{OutboundCall, StreamTarget, Telephony};

/// Answer one request with `status` + `body`; return what was asked.
async fn one_request(listener: tokio::net::TcpListener, status: &str, body: &str) -> String {
    let (mut s, _) = listener.accept().await.unwrap();
    let mut buf = vec![0u8; 16_384];
    let mut got = Vec::new();
    loop {
        let n = s.read(&mut buf).await.unwrap();
        got.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&got).to_string();
        if let Some(end) = text.find("\r\n\r\n") {
            let len = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
            if got.len() >= end + 4 + len {
                break;
            }
        }
    }
    let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    s.write_all(reply.as_bytes()).await.unwrap();
    String::from_utf8_lossy(&got).to_string()
}

fn account() -> String {
    format!("AC{}", "1".repeat(32))
}

#[tokio::test]
async fn dial_posts_the_call_with_its_stream_and_status_callback() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(one_request(listener, "201 Created", r#"{"sid":"CA42","status":"queued"}"#));
    let t = Twilio::new(&account(), "tok", "+15550001111", &base).unwrap();
    let call = OutboundCall {
        to: "+14155550123".into(),
        stream: StreamTarget { url: "wss://v.example.com/telephony/twilio/media".into(), token: "abc".into(), params: vec![] },
        status_url: Some("https://v.example.com/telephony/twilio/status".into()),
        ring_secs: 25,
    };
    let placed = t.dial(&call).await.unwrap();
    assert_eq!((placed.provider_call_id.as_str(), placed.status.as_str()), ("CA42", "queued"));
    let req = server.await.unwrap();
    assert!(req.starts_with(&format!("POST /2010-04-01/Accounts/{}/Calls.json", account())), "{req}");
    assert!(req.to_ascii_lowercase().contains("authorization: basic "), "basic auth");
    for part in ["To=%2B14155550123", "From=%2B15550001111", "Timeout=25", "StatusCallbackEvent=answered", "StatusCallbackEvent=completed", "Twiml="] {
        assert!(req.contains(part), "missing {part} in {req}");
    }
}

#[tokio::test]
async fn twilios_refusal_is_reported_in_its_words() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(one_request(listener, "400 Bad Request", r#"{"code":21211,"message":"The 'To' number is not a valid phone number.","status":400}"#));
    let t = Twilio::new(&account(), "tok", "+15550001111", &base).unwrap();
    let call = OutboundCall { to: "+1".into(), stream: StreamTarget { url: "wss://x/m".into(), token: "t".into(), params: vec![] }, status_url: None, ring_secs: 30 };
    let err = t.dial(&call).await.unwrap_err().to_string();
    assert!(err.contains("not a valid phone number") && err.contains("21211"), "{err}");
    server.await.unwrap();
    assert!(t.hangup("not-a-sid").await.is_err(), "ids are checked before anything is sent");
}
