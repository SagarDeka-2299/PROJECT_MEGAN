//! A browser stand-in (a str0m peer) calls over WebRTC: its offer goes over
//! the WebSocket, its Opus mic audio reaches the host as PCM, and the host's
//! reply comes back as Opus — the same channels a WebSocket call uses.
#![cfg(feature = "webrtc")]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use futures::{SinkExt, StreamExt};
use serde_json::Value;
use str0m::change::SdpAnswer;
use str0m::media::{Direction, Frequency, MediaKind, MediaTime};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, RtcConfig};
use tokio::net::UdpSocket;
use tokio_tungstenite::tungstenite::Message;
use vesper::context::{ContextConfig, ContextEngine};
use vesper::traits::{EchoLlm, EchoStt, EnergyVad, SineSynth};
use vesper::{Backends, NexusSession, Observer, Spec};

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn next_kind(ws: &mut Ws, kind: &str) -> Value {
    for _ in 0..64 {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
        if let Message::Text(t) = msg {
            let f: Value = serde_json::from_str(t.as_str()).unwrap();
            if f["kind"] == kind {
                return f;
            }
        }
    }
    panic!("no {kind} frame");
}

fn tone(rate: u32, hz: f64, secs: f64) -> Vec<i16> {
    (0..(rate as f64 * secs) as usize).map(|i| ((2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64).sin() * 12_000.0) as i16).collect()
}

#[tokio::test]
async fn a_webrtc_call_carries_audio_both_ways() {
    let mut server = vesper_observe::Server::bind("127.0.0.1:0", true).await.unwrap();
    server.webrtc(vesper_observe::webrtc::Config { bind_ip: "127.0.0.1".parse().unwrap(), ..Default::default() });
    let mut requests = server.requests().unwrap();
    let mut ws = tokio_tungstenite::connect_async(format!("ws://{}", server.local_addr())).await.unwrap().0;
    let hello = next_kind(&mut ws, "hello").await;
    assert_eq!(hello["webrtc"], true);

    // The "browser": an offering peer with one send-and-receive audio track.
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let local: SocketAddr = socket.local_addr().unwrap();
    let mut rtc = RtcConfig::new().clear_codecs().enable_opus(true, false).build(Instant::now());
    rtc.add_local_candidate(Candidate::host(local, "udp").unwrap());
    let mut change = rtc.sdp_api();
    let mid = change.add_media(MediaKind::Audio, Direction::SendRecv, None, None, None);
    let (offer, pending) = change.apply().unwrap();

    let start = serde_json::json!({ "op": "start_call", "webrtc": { "sdp": offer.to_sdp_string() } });
    ws.send(Message::text(start.to_string())).await.unwrap();
    assert_eq!(next_kind(&mut ws, "ack").await["op"], "start_call");
    let answer = next_kind(&mut ws, "webrtc_answer").await;
    let Some(vesper_observe::Request::StartCall { mut audio, transport, token, .. }) = requests.recv().await else { panic!("no start") };
    assert_eq!(transport, "webrtc");
    rtc.sdp_api().accept_answer(pending, SdpAnswer::from_sdp_string(answer["sdp"].as_str().unwrap()).unwrap()).unwrap();

    // The host attaches a call on this client's audio (16 kHz both ways).
    let llm = std::sync::Arc::new(EchoLlm);
    let context = ContextEngine::spawn(ContextConfig::default(), llm.clone()).unwrap();
    let backends = Backends { vad: std::sync::Arc::new(EnergyVad::default()), stt: vec![std::sync::Arc::new(EchoStt)], llm: vec![llm], tts: vec![std::sync::Arc::new(SineSynth::default())], turn_judge: None, embedder: None, answer_check: None, store: None, fillers: None };
    let (session, io) = NexusSession::awaken(Spec::default(), backends, context).unwrap();
    server.attach("c1", "VESPER", token, Observer::spawn(io.events_rx), io.director, Some(vesper_observe::Rates { input_rate: 16_000, output_rate: 16_000 }));
    assert_eq!(next_kind(&mut ws, "call_started").await["audio"]["input_rate"], 16_000);

    // The browser's loop: connect, send a tone from its mic, collect what it hears.
    let browser = tokio::spawn(async move {
        let mut enc = opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut dec = opus::Decoder::new(48_000, opus::Channels::Mono).unwrap();
        let mic = tone(48_000, 330.0, 3.0);
        let (mut connected, mut sent, mut heard) = (false, 0usize, 0usize);
        let mut buf = vec![0u8; 2_000];
        let began = Instant::now();
        let mut pace = tokio::time::interval(Duration::from_millis(20));
        while began.elapsed() < Duration::from_secs(8) && heard < 16_000 {
            let timeout = loop {
                match rtc.poll_output().unwrap() {
                    Output::Timeout(t) => break t,
                    Output::Transmit(t) => drop(socket.send_to(&t.contents, t.destination).await),
                    Output::Event(Event::Connected) => connected = true,
                    Output::Event(Event::MediaData(d)) => {
                        let mut pcm = [0i16; 5_760];
                        heard += dec.decode(&d.data, &mut pcm, false).unwrap_or(0);
                    }
                    Output::Event(_) => {}
                }
            };
            let wait = timeout.saturating_duration_since(Instant::now()).min(Duration::from_millis(20));
            tokio::select! {
                r = socket.recv_from(&mut buf) => {
                    let (n, source) = r.unwrap();
                    rtc.handle_input(Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: local, contents: buf[..n].try_into().unwrap() })).unwrap();
                }
                _ = tokio::time::sleep(wait) => rtc.handle_input(Input::Timeout(Instant::now())).unwrap(),
                _ = pace.tick(), if connected && (sent + 1) * 960 <= mic.len() => {
                    let mut packet = [0u8; 1_500];
                    let n = enc.encode(&mic[sent * 960..(sent + 1) * 960], &mut packet).unwrap();
                    let pt = rtc.writer(mid).and_then(|w| w.payload_params().next().map(|p| p.pt())).unwrap();
                    let at = MediaTime::new((sent * 960) as u64, Frequency::FORTY_EIGHT_KHZ);
                    rtc.writer(mid).unwrap().write(pt, Instant::now(), at, packet[..n].to_vec()).unwrap();
                    sent += 1;
                }
            }
        }
        (connected, sent, heard)
    });

    // The host hears the browser's mic as 16 kHz PCM…
    let mut got = 0usize;
    let deadline = Instant::now() + Duration::from_secs(8);
    while got < 16_000 && Instant::now() < deadline {
        if let Ok(Some(pcm)) = tokio::time::timeout(Duration::from_millis(500), audio.mic.recv()).await {
            got += pcm.len();
        }
    }
    assert!(got >= 16_000, "the host heard {got} bytes of mic audio");
    // …and its reply reaches the browser as Opus.
    let reply: Vec<u8> = tone(16_000, 440.0, 1.0).iter().flat_map(|s| s.to_le_bytes()).collect();
    for chunk in reply.chunks(640) {
        audio.speaker.send(chunk.to_vec()).await.unwrap();
    }
    let (connected, sent, heard) = browser.await.unwrap();
    assert!(connected, "the peer connected");
    assert!(sent > 20, "the browser sent {sent} frames");
    assert!(heard >= 16_000, "the browser heard {heard} samples of the reply");
    session.decommission().await;
}
