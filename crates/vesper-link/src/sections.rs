//! The config sections for what VESPER does beyond a single call: learning
//! from calls (`[insight]`), browser calls over WebRTC (`[webrtc]`), other
//! agents using it (`[interop]`) and phone calls (`[telephony]`).

use serde::{Deserialize, Serialize};

use crate::config::Route;

/// What VESPER learns from its calls (see `vesper-insight`): every finished
/// call is analysed in the background (numbers, the caller's mood line by
/// line, a summary), then reflected on; the notes it keeps form a playbook
/// that goes into every call's prompt.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct InsightConfig {
    /// Analyse every call when it ends.
    pub enabled: bool,
    /// Reflect on calls: `auto` (new notes are followed from the next call),
    /// `review` (they wait for you to accept them) or `off`.
    pub reflect: String,
    /// Reflect on every call, not only those System 1 picks.
    pub reflect_always: bool,
    /// Put the playbook (the active notes) into every call's prompt.
    pub playbook: bool,
    /// Most notes the playbook holds before they are consolidated.
    pub max_notes: u32,
    /// The fast model for moods and triage; empty: the turn judge's (System 1).
    pub system1: Route,
    /// The deep model for analysis and reflection; empty: the LLM's (System 2).
    pub system2: Route,
}

impl Default for InsightConfig {
    fn default() -> Self {
        Self { enabled: true, reflect: "auto".into(), reflect_always: false, playbook: true, max_notes: 12, system1: Route::default(), system2: Route::default() }
    }
}

/// Browser calls over WebRTC (Opus over UDP) instead of PCM over the
/// WebSocket; the WebSocket stays as the fallback when UDP cannot get through.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebRtcConfig {
    pub enabled: bool,
    /// The address browsers reach this machine at, when it sits behind 1:1
    /// NAT (a cloud VM's public IP); empty: its own addresses.
    pub public_ip: String,
    /// Where media is received (`0.0.0.0`: every interface).
    pub bind_ip: String,
    /// The UDP ports media may use (open them in the firewall); 0: any.
    pub port_min: u16,
    pub port_max: u16,
}

impl Default for WebRtcConfig {
    fn default() -> Self {
        Self { enabled: true, public_ip: String::new(), bind_ip: "0.0.0.0".into(), port_min: 0, port_max: 0 }
    }
}

/// Other agents using VESPER — Claude Code, Codex, Antigravity, Grok,
/// OpenClaw, Hermes, any MCP client or A2A agent — over the remote door's
/// `/mcp` (Model Context Protocol) and `/a2a` (Agent2Agent) endpoints, with
/// tokens made in the web app. And A2A agents VESPER itself can ask during a
/// call (`peers`).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct InteropConfig {
    pub enabled: bool,
    /// A client on this machine, with no proxy in between, needs no token.
    pub allow_loopback: bool,
    /// The URL other agents reach this vesperd at (named in the agent card);
    /// empty: taken from each request.
    pub public_url: String,
    pub name: String,
    pub description: String,
    /// A2A agents the LLM can ask during a call (each is a tool).
    pub peers: Vec<AgentPeer>,
}

impl Default for InteropConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_loopback: true,
            public_url: String::new(),
            name: "VESPER".into(),
            description: "A real-time voice agent: it holds phone and browser calls with people, and reports what was said and how it went.".into(),
            peers: Vec::new(),
        }
    }
}

/// An A2A agent VESPER may ask during a call.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentPeer {
    pub enabled: bool,
    /// The tool name the LLM sees (`ask_<name>`): letters, digits, `_` or `-`.
    pub name: String,
    /// Its A2A endpoint (JSON-RPC), e.g. `https://agent.example.com/a2a`.
    pub url: String,
    /// Sent as `Authorization: Bearer …` (may be empty).
    pub bearer_token: String,
    /// When the LLM should ask it.
    pub description: String,
}

impl AgentPeer {
    /// The tool the LLM asks it with: `ask_<name>`.
    pub fn tool_name(&self) -> String {
        format!("ask_{}", self.name)
    }
}

impl Default for AgentPeer {
    /// On, like a tool: a peer written without `enabled` is offered.
    fn default() -> Self {
        Self { enabled: true, name: String::new(), url: String::new(), bearer_token: String::new(), description: String::new() }
    }
}

/// Phone calls, in and out, through a telephony provider.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TelephonyConfig {
    /// `""` (off) or `twilio`.
    pub provider: String,
    /// The public `https://` URL this vesperd is reached at; the provider
    /// calls back here (behind the portal: the address the web app shows).
    pub public_url: String,
    /// Incoming calls: `answer` or `reject`.
    pub inbound: String,
    /// The call flow incoming calls follow (empty: an open conversation).
    pub inbound_flow: String,
    /// Said as soon as a call connects (empty: VESPER waits for the caller).
    pub greeting: String,
    /// Only these numbers may call in (E.164, e.g. `+14155550123`); empty: anyone.
    pub allow_from: Vec<String>,
    /// The longest phone call, in minutes (0: no limit beyond `[limits]`).
    pub max_minutes: u32,
    pub twilio: TwilioConfig,
}

impl Default for TelephonyConfig {
    fn default() -> Self {
        Self { provider: String::new(), public_url: String::new(), inbound: "answer".into(), inbound_flow: String::new(), greeting: String::new(), allow_from: Vec::new(), max_minutes: 0, twilio: TwilioConfig::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TwilioConfig {
    pub account_sid: String,
    pub auth_token: String,
    /// The Twilio number calls come from (E.164).
    pub from_number: String,
    /// Twilio's REST API (change only for a test double).
    pub api_base: String,
}

impl Default for TwilioConfig {
    fn default() -> Self {
        Self { account_sid: String::new(), auth_token: String::new(), from_number: String::new(), api_base: "https://api.twilio.com".into() }
    }
}

/// An E.164 phone number: `+` and 7–15 digits.
pub fn is_e164(n: &str) -> bool {
    let digits = n.strip_prefix('+').unwrap_or("");
    (7..=15).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_digit()) && !digits.starts_with('0')
}

impl InsightConfig {
    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(matches!(self.reflect.as_str(), "auto" | "review" | "off"), "insight.reflect must be `auto`, `review` or `off`");
        anyhow::ensure!((3..=50).contains(&self.max_notes), "insight.max_notes must be between 3 and 50");
        Ok(())
    }
}

impl WebRtcConfig {
    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.bind_ip.parse::<std::net::IpAddr>().is_ok(), "webrtc.bind_ip `{}` is not an IP address", self.bind_ip);
        anyhow::ensure!(self.public_ip.is_empty() || self.public_ip.parse::<std::net::IpAddr>().is_ok(), "webrtc.public_ip `{}` is not an IP address", self.public_ip);
        anyhow::ensure!(self.port_min <= self.port_max, "webrtc.port_min must not be above port_max");
        anyhow::ensure!((self.port_min == 0) == (self.port_max == 0), "webrtc: set both port_min and port_max, or neither");
        Ok(())
    }
}

impl InteropConfig {
    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.public_url.is_empty() || self.public_url.starts_with("https://") || self.public_url.starts_with("http://"), "interop.public_url must start with https:// or http://");
        for (i, p) in self.peers.iter().enumerate() {
            let n = &p.name;
            anyhow::ensure!(!n.is_empty() && n.len() <= 40 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "interop.peers: `{n}`: a name is 1 to 40 letters, digits, _ or -");
            anyhow::ensure!(p.url.starts_with("https://") || p.url.starts_with("http://"), "interop.peers: `{n}`: url must start with https:// or http://");
            anyhow::ensure!(!self.peers[..i].iter().any(|o| o.name == *n), "interop.peers: two agents are named `{n}`");
        }
        Ok(())
    }
}

impl TelephonyConfig {
    /// What any config must get right (checked on every save).
    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(matches!(self.provider.as_str(), "" | "twilio"), "telephony.provider must be empty or `twilio`");
        anyhow::ensure!(matches!(self.inbound.as_str(), "answer" | "reject"), "telephony.inbound must be `answer` or `reject`");
        anyhow::ensure!(self.public_url.is_empty() || self.public_url.starts_with("https://") || self.public_url.starts_with("http://"), "telephony.public_url must start with https://");
        for n in &self.allow_from {
            anyhow::ensure!(is_e164(n), "telephony.allow_from: `{n}` is not a number like +14155550123");
        }
        Ok(())
    }

    /// Whether phone calls can be made and taken, or why not.
    pub fn ready(&self) -> Result<(), String> {
        match self.provider.as_str() {
            "" => Err("Phone calls are off: choose a provider under Settings → Phone".into()),
            "twilio" => {
                let t = &self.twilio;
                if !t.account_sid.starts_with("AC") || t.account_sid.len() != 34 {
                    return Err("Twilio: the Account SID looks like AC followed by 32 characters".into());
                }
                if t.auth_token.trim().is_empty() {
                    return Err("Twilio: the auth token is missing".into());
                }
                if !is_e164(&t.from_number) {
                    return Err("Twilio: the from number must look like +14155550123".into());
                }
                if !self.public_url.starts_with("https://") {
                    return Err("Phone calls need the public https:// URL this VESPER is reached at (Settings → Phone)".into());
                }
                Ok(())
            }
            other => Err(format!("unknown telephony provider `{other}`")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_sections_are_checked() {
        assert!(is_e164("+14155550123") && is_e164("+919876543210"));
        assert!(!is_e164("14155550123") && !is_e164("+0123456") && !is_e164("+1 415 555"));
        assert!(InsightConfig::default().check().is_ok());
        assert!(InsightConfig { reflect: "sometimes".into(), ..Default::default() }.check().is_err());
        assert!(WebRtcConfig::default().check().is_ok());
        assert!(WebRtcConfig { port_min: 40_000, ..Default::default() }.check().is_err());
        assert!(WebRtcConfig { public_ip: "203.0.113.7".into(), port_min: 40_000, port_max: 40_100, ..Default::default() }.check().is_ok());
        let mut t = TelephonyConfig::default();
        assert!(t.check().is_ok());
        assert!(t.ready().unwrap_err().contains("off"));
        t.provider = "twilio".into();
        t.twilio = TwilioConfig { account_sid: format!("AC{}", "0".repeat(32)), auth_token: "secret".into(), from_number: "+14155550123".into(), ..Default::default() };
        assert!(t.ready().unwrap_err().contains("https"));
        t.public_url = "https://vesper.example.com".into();
        assert!(t.ready().is_ok());
        let peers = InteropConfig { peers: vec![AgentPeer { name: "bad name".into(), url: "https://x".into(), ..Default::default() }], ..Default::default() };
        assert!(peers.check().is_err());
    }
}
