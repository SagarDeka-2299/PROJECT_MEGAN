//! Phone calls end to end: Twilio's webhooks (signed or refused), the
//! status callbacks, the media stream bridged to a call, and dialling out
//! through a stand-in for Twilio's REST API.

use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use vesper_link::AppConfig;

use super::*;
use crate::backbone::Update;
use crate::test_support::*;

const CALL: &str = "CA22222222222222222222222222222222";
const CALLER: &str = "+15557654321";
const VOICE: &str = "/telephony/twilio/voice";
const STATUS: &str = "/telephony/twilio/status";

fn incoming(from: &str) -> Vec<(&'static str, String)> {
    vec![("AccountSid", ACCOUNT_SID.to_string()), ("CallSid", CALL.to_string()), ("From", from.to_string()), ("To", FROM_NUMBER.to_string()), ("CallStatus", "ringing".to_string())]
}

fn form<'a>(fields: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    fields.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

/// The stream token in a `<Connect>` answer.
fn token_in(twiml: &str) -> String {
    let at = twiml.find(r#"<Parameter name="token" value=""#).expect("a token parameter") + r#"<Parameter name="token" value=""#.len();
    twiml[at..].split('"').next().unwrap().to_string()
}

async fn twilio_rig(edit: impl FnOnce(&mut AppConfig)) -> Rig {
    let mut cfg = with_twilio(AppConfig::default(), &closed_port().await);
    edit(&mut cfg);
    Rig::start(cfg).await
}

/// Answer an incoming call from `CALLER`: the stream token.
async fn answer(rig: &Rig) -> String {
    let fields = incoming(CALLER);
    let (status, twiml) = rig.signed_webhook(VOICE, &form(&fields)).await;
    assert_eq!(status, StatusCode::OK, "{twiml}");
    token_in(&twiml)
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn media(rig: &Rig) -> Ws {
    tokio_tungstenite::connect_async(format!("ws://{}/telephony/twilio/media", rig.addr)).await.expect("the media stream connects").0
}

/// What Twilio sends first on a media stream: `connected`, then `start` with our parameters.
async fn start_stream(ws: &mut Ws, token: Option<&str>) {
    ws.send(WsMessage::text(json!({ "event": "connected", "protocol": "Call", "version": "1.0.0" }).to_string())).await.unwrap();
    let mut params = json!({ "from": CALLER });
    if let Some(t) = token {
        params["token"] = json!(t);
    }
    let start = json!({
        "event": "start", "sequenceNumber": "1", "streamSid": "MZ1",
        "start": { "accountSid": ACCOUNT_SID, "streamSid": "MZ1", "callSid": CALL, "tracks": ["inbound"], "mediaFormat": { "encoding": "audio/x-mulaw", "sampleRate": 8000, "channels": 1 }, "customParameters": params },
    });
    ws.send(WsMessage::text(start.to_string())).await.unwrap();
}

/// Whether the server closes the stream within `within` (rather than keeping it open).
async fn closed_by_server(ws: &mut Ws, within: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        match tokio::time::timeout_at(deadline, ws.next()).await {
            Err(_) => return false,
            Ok(None | Some(Err(_)) | Some(Ok(WsMessage::Close(_)))) => return true,
            Ok(Some(Ok(_))) => continue,
        }
    }
}

/// The next backbone update matching `f` within `within`.
async fn update(rx: &mut tokio::sync::broadcast::Receiver<Update>, within: Duration, f: impl Fn(&Update) -> bool) -> Option<Update> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Ok(u)) if f(&u) => return Some(u),
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            _ => return None,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_incoming_call_is_answered_on_a_media_stream_with_a_one_time_token() {
    let rig = twilio_rig(|_| {}).await;
    let fields = incoming(CALLER);
    let res = rig.http.post(rig.url(VOICE)).form(&form(&fields)).header("x-twilio-signature", sign(VOICE, &form(&fields))).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/xml"));
    let twiml = res.text().await.unwrap();
    assert!(twiml.contains(r#"<Connect><Stream url="wss://vesper.test/telephony/twilio/media">"#), "{twiml}");
    assert!(twiml.contains(&format!(r#"<Parameter name="from" value="{CALLER}"/>"#)), "{twiml}");
    let token = token_in(&twiml);
    assert!(token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()), "{token}");

    {
        let pending = rig.phone.pending.lock().unwrap();
        let o = &pending[&token].options;
        assert_eq!((o.channel.as_str(), o.direction.as_str(), o.peer.as_deref(), o.tag.as_deref()), ("phone", "inbound", Some(CALLER), Some(token.as_str())));
        assert_eq!((o.flow.clone(), o.greeting.clone(), o.max_duration), (None, None, None));
    }
    let mut status = rig.phone.status(&token).expect("followed");
    assert_eq!((status.borrow().state.as_str(), status.borrow().provider_call_id.as_deref()), ("ringing", Some(CALL)));

    // Twilio reports how it goes.
    let (code, _) = rig.signed_webhook(STATUS, &[("CallSid", CALL), ("CallStatus", "in-progress")]).await;
    assert_eq!(code, StatusCode::NO_CONTENT);
    assert_eq!(status.borrow_and_update().state, "in-progress");
    rig.signed_webhook(STATUS, &[("CallSid", CALL), ("CallStatus", "failed"), ("SipResponseCode", "487")]).await;
    let s = status.borrow_and_update().clone();
    assert_eq!((s.state.as_str(), s.detail.as_deref(), s.is_over()), ("failed", Some("SIP 487"), true));
    assert!(!rig.phone.by_call.lock().unwrap().contains_key(CALL), "a call that is over is forgotten");
    // A status for a call nobody follows is fine.
    let (code, _) = rig.signed_webhook(STATUS, &[("CallSid", "CA9"), ("CallStatus", "completed")]).await;
    assert_eq!(code, StatusCode::NO_CONTENT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_greeting_flow_and_time_limit_go_with_an_incoming_call() {
    let rig = twilio_rig(|c| {
        c.telephony.greeting = "Hello, VESPER here.".into();
        c.telephony.inbound_flow = "Front desk".into();
        c.telephony.max_minutes = 5;
    })
    .await;
    let token = answer(&rig).await;
    let pending = rig.phone.pending.lock().unwrap();
    let o = &pending[&token].options;
    assert_eq!((o.greeting.as_deref(), o.flow.as_deref(), o.max_duration), (Some("Hello, VESPER here."), Some("Front desk"), Some(Duration::from_secs(300))));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhooks_without_twilio_s_signature_are_refused() {
    let rig = twilio_rig(|_| {}).await;
    let fields = incoming(CALLER);
    let f = form(&fields);
    let other_fields = incoming("+15550000000");
    let other = form(&other_fields);
    for (path, signature) in [
        (VOICE, None),
        (VOICE, Some("bm90IGEgc2lnbmF0dXJl".to_string())),
        (VOICE, Some(sign(VOICE, &other))),                       // signed for other values
        (VOICE, Some(sign(STATUS, &f))),                          // signed for another URL
        (VOICE, Some(sign("/telephony/twilio/voice?x=1", &f))),   // signed with a query it was not sent with
        (STATUS, None),
        (STATUS, Some(sign(VOICE, &f))),
    ] {
        let (code, body) = rig.webhook(path, &f, signature.as_deref()).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "{path} {signature:?}: {body}");
    }
    assert!(rig.phone.pending.lock().unwrap().is_empty(), "no refused call left a token");
    // Signed over the query it carries: fine.
    let with_query = "/telephony/twilio/voice?tenant=a&x=1";
    let (code, twiml) = rig.webhook(with_query, &f, Some(&sign(with_query, &f))).await;
    assert_eq!(code, StatusCode::OK, "{twiml}");
    // Twilio may sign with the default port spelled out.
    let ported = vesper_telephony::twilio::signature(AUTH_TOKEN, &format!("https://vesper.test:443{VOICE}"), &pairs(&f));
    assert_eq!(rig.webhook(VOICE, &f, Some(&ported)).await.0, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webhooks_are_refused_while_phone_calls_are_off() {
    let mut cfg = with_twilio(AppConfig::default(), &closed_port().await);
    cfg.telephony.provider = String::new();
    let rig = Rig::start(cfg).await;
    let fields = incoming(CALLER);
    assert_eq!(rig.signed_webhook(VOICE, &form(&fields)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(rig.signed_webhook(STATUS, &[("CallSid", CALL), ("CallStatus", "ringing")]).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incoming_calls_can_be_refused_altogether_or_by_number() {
    let rig = twilio_rig(|c| c.telephony.inbound = "reject".into()).await;
    let (code, twiml) = rig.signed_webhook(VOICE, &form(&incoming(CALLER))).await;
    assert_eq!(code, StatusCode::OK);
    assert!(twiml.contains(r#"<Reject reason="rejected"/>"#) && !twiml.contains("<Connect>"), "{twiml}");
    assert!(rig.phone.pending.lock().unwrap().is_empty());

    let rig = twilio_rig(|c| c.telephony.allow_from = vec!["+15551112222".into()]).await;
    let (_, twiml) = rig.signed_webhook(VOICE, &form(&incoming(CALLER))).await;
    assert!(twiml.contains("<Reject"), "a number not allowed: {twiml}");
    assert!(rig.phone.pending.lock().unwrap().is_empty());
    let (_, twiml) = rig.signed_webhook(VOICE, &form(&incoming("+15551112222"))).await;
    assert!(twiml.contains("<Connect><Stream"), "an allowed number: {twiml}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_media_stream_with_an_unknown_token_is_closed_without_a_call() {
    let rig = twilio_rig(|_| {}).await;
    let mut updates = rig.backbone.updates.subscribe();
    for token in [Some("0123456789abcdef"), None] {
        let mut ws = media(&rig).await;
        start_stream(&mut ws, token).await;
        assert!(closed_by_server(&mut ws, Duration::from_secs(5)).await, "{token:?}: the stream is closed");
    }
    // A stream that stops before it starts, and one that sends nonsense.
    let mut ws = media(&rig).await;
    ws.send(WsMessage::text(r#"{"event":"stop","streamSid":"MZ1","stop":{}}"#)).await.unwrap();
    assert!(closed_by_server(&mut ws, Duration::from_secs(5)).await);
    let mut ws = media(&rig).await;
    ws.send(WsMessage::text("not json")).await.unwrap();
    assert!(closed_by_server(&mut ws, Duration::from_secs(5)).await);

    assert!(update(&mut updates, Duration::from_millis(300), |_| true).await.is_none(), "no call was asked for");
    assert!(rig.backbone.live.borrow().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_media_stream_with_a_bad_signature_is_refused() {
    let rig = twilio_rig(|_| {}).await;
    let url = format!("ws://{}/telephony/twilio/media", rig.addr);
    let mut req = url.as_str().into_client_request().unwrap();
    req.headers_mut().insert("x-twilio-signature", "bm90IGl0".parse().unwrap());
    match tokio_tungstenite::connect_async(req).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(res)) => assert_eq!(res.status(), StatusCode::FORBIDDEN),
        other => panic!("a badly signed stream connected: {:?}", other.map(|_| ())),
    }
    // Signed over the stream's URL (as given to Twilio): it connects.
    let mut req = url.as_str().into_client_request().unwrap();
    let good = vesper_telephony::twilio::signature(AUTH_TOKEN, "wss://vesper.test/telephony/twilio/media", &[]);
    req.headers_mut().insert("x-twilio-signature", good.parse().unwrap());
    assert!(tokio_tungstenite::connect_async(req).await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_webhook_s_token_starts_one_phone_call_and_only_once() {
    let rig = twilio_rig(|_| {}).await;
    let token = answer(&rig).await;
    let mut updates = rig.backbone.updates.subscribe();
    let mut ws = media(&rig).await;
    start_stream(&mut ws, Some(&token)).await;

    // The backbone is asked for a phone call. It cannot start one here (no
    // provider has a key), and says so.
    let starting = update(&mut updates, Duration::from_secs(10), |u| matches!(u, Update::Starting(_) | Update::Failed(_))).await;
    assert!(matches!(starting, Some(Update::Starting(Origin::Phone))), "{starting:?}");
    match update(&mut updates, Duration::from_secs(20), |u| matches!(u, Update::Failed(_))).await {
        Some(Update::Failed(why)) => assert!(why.starts_with("Cannot start call"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert!(!rig.phone.pending.lock().unwrap().contains_key(&token), "the token is spent");
    assert!(rig.phone.status(&token).is_none());
    assert_eq!(rig.phone.live_call.lock().unwrap().as_deref(), Some(CALL), "the line to hang up while it lasts");

    // Twilio hangs up: the line is forgotten.
    ws.close(None).await.unwrap();
    assert!(eventually(Duration::from_secs(5), || rig.phone.live_call.lock().unwrap().is_none()).await);

    // The same token again: refused.
    let mut again = media(&rig).await;
    start_stream(&mut again, Some(&token)).await;
    assert!(closed_by_server(&mut again, Duration::from_secs(5)).await, "a spent token opens nothing");
    assert!(update(&mut updates, Duration::from_millis(500), |u| matches!(u, Update::Starting(_))).await.is_none(), "no second call");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dialling_places_the_call_through_twilio_and_follows_it() {
    let twilio = TwilioDouble::placing(CALL).await;
    let rig = Rig::start(with_twilio(AppConfig::default(), &twilio.api_base)).await;
    let dialed = rig
        .phone
        .dial(DialRequest { to: " +14155550123 ".into(), instructions: Some("Confirm the order".into()), greeting: Some(" ".into()), flow: Some(String::new()), requested_by: Some("mcp:ci".into()), agent: None })
        .await
        .unwrap();
    assert_eq!((dialed.provider_call_id.as_str(), dialed.to.as_str(), dialed.token.len()), (CALL, "+14155550123", 64));

    let dial = &twilio.dials()[0];
    assert_eq!(dial.path, format!("/2010-04-01/Accounts/{ACCOUNT_SID}/Calls.json"));
    assert_eq!((dial.get("To"), dial.get("From"), dial.get("StatusCallbackMethod")), (Some("+14155550123"), Some(FROM_NUMBER), Some("POST")));
    let twiml = dial.get("Twiml").unwrap();
    assert!(twiml.contains(&format!(r#"<Parameter name="token" value="{}"/>"#, dialed.token)) && twiml.contains(r#"<Parameter name="to" value="+14155550123"/>"#), "{twiml}");

    {
        let pending = rig.phone.pending.lock().unwrap();
        let o = &pending[&dialed.token].options;
        assert_eq!((o.direction.as_str(), o.peer.as_deref(), o.instructions.as_deref(), o.requested_by.as_deref()), ("outbound", Some("+14155550123"), Some("Confirm the order"), Some("mcp:ci")));
        assert_eq!((o.greeting.clone(), o.flow.clone(), o.tag.as_deref()), (None, None, Some(dialed.token.as_str())), "blank options are none");
    }
    let mut status = rig.phone.status(&dialed.token).unwrap();
    assert_eq!((status.borrow().state.as_str(), status.borrow().provider_call_id.as_deref()), ("dialing", Some(CALL)));
    rig.signed_webhook(STATUS, &[("CallSid", CALL), ("CallStatus", "ringing")]).await;
    assert_eq!(status.borrow_and_update().state, "ringing");

    // Hang up before it is answered.
    rig.phone.hang_up(Some(&dialed.token)).await.unwrap();
    assert_eq!(twilio.hangups(), vec![CALL.to_string()]);
    rig.signed_webhook(STATUS, &[("CallSid", CALL), ("CallStatus", "no-answer")]).await;
    assert!(status.borrow_and_update().is_over());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dialling_says_why_it_cannot() {
    let rig = Rig::start(AppConfig::default()).await;
    let to = |n: &str| DialRequest { to: n.into(), ..Default::default() };
    assert!(rig.phone.dial(to("+14155550123")).await.unwrap_err().contains("Phone calls are off"));
    assert!(rig.phone.hang_up(None).await.unwrap_err().contains("no such phone call"));

    let twilio = TwilioDouble::refusing(401, 20003, "Authenticate").await;
    let rig = Rig::start(with_twilio(AppConfig::default(), &twilio.api_base)).await;
    assert!(rig.phone.dial(to("415-555-0123")).await.unwrap_err().contains("is not a phone number"));
    assert!(twilio.dials().is_empty(), "a bad number is not sent");
    let why = rig.phone.dial(to("+14155550123")).await.unwrap_err();
    assert!(why.contains("Twilio refused: Authenticate (Twilio error 20003)") && why.contains("401"), "{why}");
    assert!(rig.phone.pending.lock().unwrap().is_empty(), "a refused call leaves no token");
    assert!(rig.phone.hang_up(Some("unknown-token")).await.unwrap_err().contains("no such phone call"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn readiness_says_what_is_missing_and_where_twilio_calls_back() {
    let rig = Rig::start(AppConfig::default()).await;
    let r = rig.phone.readiness();
    assert_eq!((r["ready"].clone(), r["voice_url"].clone()), (json!(false), serde_json::Value::Null));
    assert!(r["why_not"].as_str().unwrap().contains("Phone calls are off"));

    let mut cfg = with_twilio(AppConfig::default(), "https://api.twilio.com");
    cfg.telephony.public_url = "https://vesper.test/".into();
    let rig = Rig::start(cfg).await;
    let r = rig.phone.readiness();
    assert_eq!(r["ready"], true, "{r}");
    assert_eq!(r["why_not"], serde_json::Value::Null);
    assert_eq!((r["voice_url"].clone(), r["status_url"].clone()), (json!("https://vesper.test/telephony/twilio/voice"), json!("https://vesper.test/telephony/twilio/status")));
    assert_eq!((r["from"].clone(), r["inbound"].clone()), (json!(FROM_NUMBER), json!("answer")));
}
