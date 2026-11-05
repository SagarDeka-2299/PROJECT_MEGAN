//! Twilio: outbound calls over its REST API, inbound calls answered with
//! TwiML, every webhook checked against its `X-Twilio-Signature`, and the
//! call's audio over a bidirectional **Media Stream** (a WebSocket carrying
//! 8 kHz μ-law as base64 JSON messages).

use std::time::Duration;

use base64::Engine;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha1::Sha1;

use crate::{OutboundCall, Placed, Reply, StreamTarget, Telephony};

/// How long a REST call to Twilio may take.
const TIMEOUT: Duration = Duration::from_secs(15);

/// One Twilio account.
#[derive(Clone)]
pub struct Twilio {
    account_sid: String,
    auth_token: String,
    from: String,
    api_base: String,
    http: reqwest::Client,
}

impl Twilio {
    pub fn new(account_sid: &str, auth_token: &str, from: &str, api_base: &str) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder().timeout(TIMEOUT).build()?;
        Ok(Self { account_sid: account_sid.trim().into(), auth_token: auth_token.trim().into(), from: from.trim().into(), api_base: api_base.trim().trim_end_matches('/').into(), http })
    }

    fn calls_url(&self) -> String {
        format!("{}/2010-04-01/Accounts/{}/Calls.json", self.api_base, self.account_sid)
    }

    /// Twilio's answer, or why it refused (its own message).
    async fn send(&self, req: reqwest::RequestBuilder) -> anyhow::Result<serde_json::Value> {
        let res = req.basic_auth(&self.account_sid, Some(&self.auth_token)).send().await?;
        let status = res.status();
        let body: serde_json::Value = res.json().await.unwrap_or_default();
        if !status.is_success() {
            let message = body["message"].as_str().unwrap_or("no reason given");
            let code = body["code"].as_i64().map(|c| format!(" (Twilio error {c})")).unwrap_or_default();
            anyhow::bail!("Twilio refused: {message}{code} [HTTP {status}]");
        }
        Ok(body)
    }
}

/// TwiML that connects the call's audio to `stream`, passing `params` along.
pub fn connect_twiml(stream: &StreamTarget) -> String {
    let mut params = format!(r#"<Parameter name="token" value="{}"/>"#, xml(&stream.token));
    for (k, v) in &stream.params {
        params.push_str(&format!(r#"<Parameter name="{}" value="{}"/>"#, xml(k), xml(v)));
    }
    format!(r#"<?xml version="1.0" encoding="UTF-8"?><Response><Connect><Stream url="{}">{params}</Stream></Connect></Response>"#, xml(&stream.url))
}

/// `s` safe inside an XML attribute or text.
pub fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// The signature Twilio puts on a request to `url` with these form `params`:
/// base64 HMAC-SHA1 (key: the auth token) of the URL followed by every
/// parameter's name and value, sorted by name.
pub fn signature(auth_token: &str, url: &str, params: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = params.iter().collect();
    sorted.sort();
    let mut data = url.to_string();
    for (k, v) in sorted {
        data.push_str(k);
        data.push_str(v);
    }
    let mut mac = Hmac::<Sha1>::new_from_slice(auth_token.as_bytes()).expect("HMAC takes any key");
    mac.update(data.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

/// `url` with its default port added if missing, or removed if present
/// (Twilio may sign either form).
fn other_port_form(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let port = match scheme {
        "https" | "wss" => "443",
        "http" | "ws" => "80",
        _ => return None,
    };
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, String::new()));
    match host.rsplit_once(':') {
        Some((h, p)) if p == port => Some(format!("{scheme}://{h}{path}")),
        Some(_) => None,
        None => Some(format!("{scheme}://{host}:{port}{path}")),
    }
}

/// Compare without leaking where they differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[async_trait::async_trait]
impl Telephony for Twilio {
    fn provider(&self) -> &'static str {
        "twilio"
    }

    async fn dial(&self, call: &OutboundCall) -> anyhow::Result<Placed> {
        let twiml = connect_twiml(&call.stream);
        let ring = call.ring_secs.clamp(5, 120).to_string();
        let mut form: Vec<(&str, String)> = vec![("To", call.to.clone()), ("From", self.from.clone()), ("Twiml", twiml), ("Timeout", ring)];
        if let Some(status) = &call.status_url {
            form.push(("StatusCallback", status.clone()));
            form.push(("StatusCallbackMethod", "POST".into()));
            for ev in ["initiated", "ringing", "answered", "completed"] {
                form.push(("StatusCallbackEvent", ev.into()));
            }
        }
        let body = self.send(self.http.post(self.calls_url()).form(&form)).await?;
        let sid = body["sid"].as_str().ok_or_else(|| anyhow::anyhow!("Twilio did not return a call id"))?;
        tracing::info!(target: "telephony", sid, to = %call.to, "📞 outbound call placed");
        Ok(Placed { provider_call_id: sid.to_string(), status: body["status"].as_str().unwrap_or("queued").to_string() })
    }

    async fn hangup(&self, provider_call_id: &str) -> anyhow::Result<()> {
        anyhow::ensure!(provider_call_id.starts_with("CA") && provider_call_id.chars().all(|c| c.is_ascii_alphanumeric()), "not a Twilio call id: {provider_call_id}");
        let url = format!("{}/2010-04-01/Accounts/{}/Calls/{provider_call_id}.json", self.api_base, self.account_sid);
        self.send(self.http.post(url).form(&[("Status", "completed")])).await?;
        Ok(())
    }

    fn connect(&self, stream: &StreamTarget) -> Reply {
        Reply::xml(connect_twiml(stream))
    }

    fn reject(&self, busy: bool) -> Reply {
        Reply::xml(format!(r#"<?xml version="1.0" encoding="UTF-8"?><Response><Reject reason="{}"/></Response>"#, if busy { "busy" } else { "rejected" }))
    }

    fn say_and_hang_up(&self, text: &str) -> Reply {
        Reply::xml(format!(r#"<?xml version="1.0" encoding="UTF-8"?><Response><Say>{}</Say><Hangup/></Response>"#, xml(text)))
    }

    fn verify(&self, url: &str, params: &[(String, String)], signature_header: Option<&str>) -> bool {
        let Some(got) = signature_header.map(str::trim).filter(|s| !s.is_empty()) else { return false };
        if same(&signature(&self.auth_token, url, params), got) {
            return true;
        }
        other_port_form(url).is_some_and(|u| same(&signature(&self.auth_token, &u, params), got))
    }
}

// ── Media Streams ────────────────────────────────────────────────────────

/// A message Twilio sends over a media stream.
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    Connected,
    /// The stream began: its ids, and the parameters our TwiML passed.
    Start { stream_sid: String, call_sid: String, params: std::collections::BTreeMap<String, String> },
    /// Caller audio: 8 kHz μ-law.
    Media { payload: Vec<u8> },
    /// A key the caller pressed.
    Dtmf { digit: String },
    /// Audio we sent up to a mark has played.
    Mark { name: String },
    Stop,
    Other,
}

#[derive(Deserialize)]
struct Raw {
    event: String,
    #[serde(default, rename = "streamSid")]
    stream_sid: Option<String>,
    #[serde(default)]
    start: Option<RawStart>,
    #[serde(default)]
    media: Option<RawMedia>,
    #[serde(default)]
    dtmf: Option<RawDtmf>,
    #[serde(default)]
    mark: Option<RawMark>,
}

#[derive(Deserialize)]
struct RawStart {
    #[serde(rename = "streamSid", default)]
    stream_sid: Option<String>,
    #[serde(rename = "callSid", default)]
    call_sid: String,
    #[serde(rename = "customParameters", default)]
    custom_parameters: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct RawMedia {
    #[serde(default)]
    track: Option<String>,
    payload: String,
}

#[derive(Deserialize)]
struct RawDtmf {
    digit: String,
}

#[derive(Deserialize)]
struct RawMark {
    name: String,
}

/// Read one media-stream message.
pub fn parse(text: &str) -> anyhow::Result<Inbound> {
    let raw: Raw = serde_json::from_str(text)?;
    Ok(match raw.event.as_str() {
        "connected" => Inbound::Connected,
        "start" => {
            let s = raw.start.ok_or_else(|| anyhow::anyhow!("a start without its details"))?;
            Inbound::Start { stream_sid: s.stream_sid.or(raw.stream_sid).unwrap_or_default(), call_sid: s.call_sid, params: s.custom_parameters }
        }
        "media" => {
            let m = raw.media.ok_or_else(|| anyhow::anyhow!("media without a payload"))?;
            // A bidirectional stream only carries the caller (inbound) track.
            if m.track.as_deref().is_some_and(|t| t != "inbound" && t != "inbound_track") {
                return Ok(Inbound::Other);
            }
            Inbound::Media { payload: base64::engine::general_purpose::STANDARD.decode(m.payload.as_bytes())? }
        }
        "dtmf" => Inbound::Dtmf { digit: raw.dtmf.map(|d| d.digit).unwrap_or_default() },
        "mark" => Inbound::Mark { name: raw.mark.map(|m| m.name).unwrap_or_default() },
        "stop" => Inbound::Stop,
        _ => Inbound::Other,
    })
}

/// Audio for the caller (8 kHz μ-law).
pub fn media(stream_sid: &str, mulaw: &[u8]) -> String {
    serde_json::json!({ "event": "media", "streamSid": stream_sid, "media": { "payload": base64::engine::general_purpose::STANDARD.encode(mulaw) } }).to_string()
}

/// Drop everything sent that has not played yet (a barge-in).
pub fn clear(stream_sid: &str) -> String {
    serde_json::json!({ "event": "clear", "streamSid": stream_sid }).to_string()
}

/// Ask to be told (a `mark` message) once the audio sent so far has played.
pub fn mark(stream_sid: &str, name: &str) -> String {
    serde_json::json!({ "event": "mark", "streamSid": stream_sid, "mark": { "name": name } }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_match_an_independent_hmac() {
        // Computed with Python: base64(hmac.new(b"12345", url + sorted params, sha1)).
        let params = [("CallSid", "CA1234567890ABCDE"), ("Caller", "+12349013030"), ("Digits", "1234"), ("From", "+12349013030"), ("To", "+18005551212")].map(|(k, v)| (k.to_string(), v.to_string()));
        let url = "https://mycompany.com/myapp.php?foo=1&bar=2";
        let sig = signature("12345", url, &params);
        assert_eq!(sig, EXPECTED_SIGNATURE);
        let t = Twilio::new(&format!("AC{}", "a".repeat(32)), "12345", "+15550001111", "https://api.twilio.com").unwrap();
        assert!(t.verify(url, &params, Some(&sig)));
        assert!(!t.verify(url, &params, Some("bm90IGl0")));
        assert!(!t.verify(url, &params, None));
        let mut reordered = params.to_vec();
        reordered.reverse();
        assert!(t.verify(url, &reordered, Some(&sig)), "parameter order does not matter");
        // Signed with the default port, checked without it (and the other way round).
        let with_port = signature("12345", "https://mycompany.com:443/myapp.php?foo=1&bar=2", &params);
        assert!(t.verify(url, &params, Some(&with_port)));
    }

    /// Filled in from an independent computation (see the test above).
    const EXPECTED_SIGNATURE: &str = include_str!("../tests/twilio_signature.txt");

    #[test]
    fn twiml_connects_and_escapes() {
        let s = StreamTarget { url: "wss://v.example.com/telephony/twilio/media".into(), token: "t<1>".into(), params: vec![("from".into(), "+1&2".into())] };
        let x = connect_twiml(&s);
        assert!(x.contains(r#"<Stream url="wss://v.example.com/telephony/twilio/media">"#));
        assert!(x.contains(r#"<Parameter name="token" value="t&lt;1&gt;"/>"#));
        assert!(x.contains(r#"<Parameter name="from" value="+1&amp;2"/>"#));
    }

    #[test]
    fn media_stream_messages_parse() {
        let start = r#"{"event":"start","sequenceNumber":"1","start":{"accountSid":"AC1","streamSid":"MZ1","callSid":"CA1","tracks":["inbound"],"mediaFormat":{"encoding":"audio/x-mulaw","sampleRate":8000,"channels":1},"customParameters":{"token":"abc","from":"+15551234567"}},"streamSid":"MZ1"}"#;
        match parse(start).unwrap() {
            Inbound::Start { stream_sid, call_sid, params } => {
                assert_eq!((stream_sid.as_str(), call_sid.as_str()), ("MZ1", "CA1"));
                assert_eq!(params["token"], "abc");
            }
            other => panic!("{other:?}"),
        }
        let media = r#"{"event":"media","sequenceNumber":"3","media":{"track":"inbound","chunk":"1","timestamp":"5","payload":"/////w=="},"streamSid":"MZ1"}"#;
        assert_eq!(parse(media).unwrap(), Inbound::Media { payload: vec![0xFF; 4] });
        assert_eq!(parse(r#"{"event":"dtmf","streamSid":"MZ1","dtmf":{"track":"inbound_track","digit":"5"}}"#).unwrap(), Inbound::Dtmf { digit: "5".into() });
        assert_eq!(parse(r#"{"event":"stop","streamSid":"MZ1","stop":{}}"#).unwrap(), Inbound::Stop);
        assert_eq!(parse(r#"{"event":"connected","protocol":"Call","version":"1.0.0"}"#).unwrap(), Inbound::Connected);
        let out: serde_json::Value = serde_json::from_str(&media_out()).unwrap();
        assert_eq!(out["media"]["payload"], "/////w==");
        assert_eq!(serde_json::from_str::<serde_json::Value>(&clear("MZ1")).unwrap()["event"], "clear");
    }

    fn media_out() -> String {
        media("MZ1", &[0xFF; 4])
    }
}
