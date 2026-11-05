//! # `vesper-telephony` — phone calls for VESPER
//!
//! One interface, [`Telephony`], for what a phone provider does for VESPER:
//! place an outbound call, answer (or refuse) an inbound one, hang up, and
//! prove that a webhook really came from the provider. A call's audio comes
//! over the provider's media stream; [`PhoneCodec`] turns the phone's 8 kHz
//! μ-law into the session's PCM rates and back, with a few samples of delay.
//!
//! [`twilio::Twilio`] implements it. Another provider (Telnyx, Vonage, a SIP
//! gateway) implements the same trait and its own media framing; `vesperd`
//! only talks to the trait.
//!
//! ```text
//!  outbound: agent/web app ─► dial(to) ─► provider rings the callee ─┐
//!  inbound:  callee rings the number ─► webhook ─► connect(stream) ──┤
//!                                                                    ▼
//!  provider ◄═══ media stream (WebSocket, μ-law 8 kHz) ═══► vesperd ─► the call's session
//! ```

pub mod mulaw;
pub mod twilio;

use vesper::audio::StreamResampler;

/// Where a call's audio must connect: the media WebSocket and a one-time
/// token that proves the connection belongs to this call.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamTarget {
    /// `wss://…/telephony/<provider>/media`.
    pub url: String,
    pub token: String,
    /// More values passed through to the stream's start (e.g. who called).
    pub params: Vec<(String, String)>,
}

/// An outbound call to place.
#[derive(Debug, Clone)]
pub struct OutboundCall {
    /// E.164, e.g. `+14155550123`.
    pub to: String,
    pub stream: StreamTarget,
    /// Where the provider reports the call's progress.
    pub status_url: Option<String>,
    /// How long to let it ring.
    pub ring_secs: u32,
}

/// A call the provider accepted.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub provider_call_id: String,
    pub status: String,
}

/// A webhook's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub content_type: &'static str,
    pub body: String,
}

impl Reply {
    pub fn xml(body: String) -> Self {
        Self { content_type: "text/xml; charset=utf-8", body }
    }
}

/// What a telephony provider does for VESPER.
#[async_trait::async_trait]
pub trait Telephony: Send + Sync {
    /// Its name in URLs and logs (`twilio`).
    fn provider(&self) -> &'static str;
    /// Ring `call.to`; once answered, its audio connects to `call.stream`.
    async fn dial(&self, call: &OutboundCall) -> anyhow::Result<Placed>;
    /// End a call.
    async fn hangup(&self, provider_call_id: &str) -> anyhow::Result<()>;
    /// Answer an incoming call by connecting its audio to `stream`.
    fn connect(&self, stream: &StreamTarget) -> Reply;
    /// Refuse an incoming call (`busy`: as if the line were busy).
    fn reject(&self, busy: bool) -> Reply;
    /// Say `text` to the caller, then hang up.
    fn say_and_hang_up(&self, text: &str) -> Reply;
    /// Whether a webhook to `url` with these form `params` carries the
    /// provider's valid signature.
    fn verify(&self, url: &str, params: &[(String, String)], signature: Option<&str>) -> bool;
}

/// The phone's 8 kHz μ-law ↔ a session's PCM (i16 LE) at its rates.
pub struct PhoneCodec {
    up: StreamResampler,
    down: StreamResampler,
}

/// The phone network's sample rate.
pub const PHONE_RATE: u32 = 8_000;

impl PhoneCodec {
    /// `input_rate`: the session's mic rate; `output_rate`: its reply's.
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        Self { up: StreamResampler::new(PHONE_RATE, input_rate), down: StreamResampler::new(output_rate, PHONE_RATE) }
    }

    /// The caller's μ-law → mic PCM for the session.
    pub fn from_caller(&mut self, mulaw: &[u8]) -> Vec<u8> {
        self.up.process_i16_le(&mulaw::to_pcm(mulaw))
    }

    /// The session's reply PCM → μ-law for the caller.
    pub fn to_caller(&mut self, pcm: &[u8]) -> Vec<u8> {
        mulaw::from_pcm(&self.down.process_i16_le(pcm))
    }
}

/// A random token (hex, from the OS's secure random source) for one media stream.
pub fn stream_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_codec_moves_a_tone_between_the_phone_and_the_session() {
        let mut c = PhoneCodec::new(16_000, 24_000);
        // One second of a 440 Hz tone at 8 kHz, as μ-law.
        let tone: Vec<u8> = (0..8_000).map(|i| mulaw::encode(((2.0 * std::f64::consts::PI * 440.0 * i as f64 / 8_000.0).sin() * 12_000.0) as i16)).collect();
        let pcm: Vec<u8> = tone.chunks(160).flat_map(|c20| c.from_caller(c20)).collect();
        assert!((pcm.len() as i64 / 2 - 16_000).abs() < 160, "8 kHz → 16 kHz: {} samples", pcm.len() / 2);
        let reply: Vec<u8> = (0..24_000).flat_map(|i| (((2.0 * std::f64::consts::PI * 300.0 * i as f64 / 24_000.0).sin() * 9_000.0) as i16).to_le_bytes()).collect();
        let mu: Vec<u8> = reply.chunks(960).flat_map(|c20| c.to_caller(c20)).collect();
        assert!((mu.len() as i64 - 8_000).abs() < 80, "24 kHz → 8 kHz: {} bytes", mu.len());
    }

    #[test]
    fn tokens_differ() {
        let (a, b) = (stream_token(), stream_token());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }
}
