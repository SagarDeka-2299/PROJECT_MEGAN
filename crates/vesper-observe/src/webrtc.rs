//! Browser calls over WebRTC: Opus over SRTP/UDP instead of PCM over the
//! WebSocket. UDP has no head-of-line blocking, the browser's jitter buffer
//! and echo canceller work on a real audio track, and Opus is ~10× smaller
//! than raw PCM — the reply starts sooner and survives a bad network better.
//!
//! Signalling rides the existing WebSocket: the browser sends its offer with
//! `start_call`, gets a `webrtc_answer` back (ICE-lite, every candidate in
//! the answer, so no trickle), and connects straight to this process's UDP
//! socket. The [`Bridge`] then turns the peer connection into the same PCM
//! channels a WebSocket call uses, so the session never knows the difference:
//!
//! - mic: Opus 48 kHz → PCM → the call's input rate → the session;
//! - reply: the session's PCM → 48 kHz → 20 ms Opus frames, sent in real
//!   time (a barge-in drops what is queued, with a short fade).
//!
//! If the peer never connects (UDP blocked, no route), the bridge gives up
//! after [`CONNECT_TIMEOUT`]; the browser then starts again over the WebSocket.

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use anyhow::Context;
use str0m::change::SdpOffer;
use str0m::media::{Frequency, MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};
use vesper::audio::StreamResampler as Stream;

/// How long a peer may take to connect before the call gives up on WebRTC.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
/// Opus runs at 48 kHz; one frame is 20 ms.
const OPUS_RATE: u32 = 48_000;
const FRAME: usize = 960;
/// How much reply audio is sent ahead of real time (the browser's jitter
/// buffer absorbs it; more would only delay a barge-in).
const LEAD_FRAMES: u32 = 2;
/// The fade a flush leaves (instead of a click): 80 ms.
const FADE: usize = OPUS_RATE as usize * 80 / 1000;

/// Where WebRTC media flows.
#[derive(Debug, Clone)]
pub struct Config {
    /// The address to advertise when this machine is behind 1:1 NAT (a cloud
    /// VM's public IP); `None`: its own interface addresses.
    pub public_ip: Option<IpAddr>,
    /// Where to listen for media (`0.0.0.0`: every interface).
    pub bind_ip: IpAddr,
    /// UDP ports to pick from (`0, 0`: any free one).
    pub port_min: u16,
    pub port_max: u16,
}

impl Default for Config {
    fn default() -> Self {
        Self { public_ip: None, bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED), port_min: 0, port_max: 0 }
    }
}

enum Ctl {
    Play(Vec<u8>),
    Flush,
    Rates(u32, u32),
}

/// One browser's peer connection, bridged to a call's PCM channels.
pub struct Bridge {
    ctl: mpsc::UnboundedSender<Ctl>,
    state: watch::Receiver<State>,
    task: tokio::task::JoinHandle<()>,
}

/// Where the peer connection is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Connecting,
    Connected,
    Closed,
}

impl Bridge {
    /// Answer `offer` and start bridging: decoded mic audio goes to `mic`
    /// (once [`Self::set_rates`] says the call's input rate). Returns the
    /// bridge and the SDP answer for the browser.
    pub async fn accept(cfg: &Config, offer: &str, mic: mpsc::UnboundedSender<Vec<u8>>) -> anyhow::Result<(Self, String)> {
        let offer = SdpOffer::from_sdp_string(offer).context("the offer is not valid SDP")?;
        let socket = bind(cfg).await?;
        let local = socket.local_addr()?;
        let mut rtc = RtcConfig::new().clear_codecs().enable_opus(true, false).set_ice_lite(true).build(Instant::now());
        let port = local.port();
        let mut advertised = Vec::new();
        if let Some(ip) = cfg.public_ip {
            advertised.push(SocketAddr::new(ip, port));
        }
        if cfg.bind_ip.is_unspecified() {
            if let Some(ip) = primary_ip() {
                advertised.push(SocketAddr::new(ip, port));
            }
            advertised.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
        } else {
            advertised.push(local);
        }
        advertised.dedup();
        for addr in &advertised {
            match Candidate::host(*addr, "udp") {
                Ok(c) => {
                    rtc.add_local_candidate(c);
                }
                Err(e) => debug!(target: "webrtc", %addr, "candidate skipped: {e}"),
            }
        }
        let answer = rtc.sdp_api().accept_offer(offer).context("the offer cannot be answered (no Opus audio in it?)")?;
        let (ctl, ctl_rx) = mpsc::unbounded_channel();
        let (state_tx, state) = watch::channel(State::Connecting);
        info!(target: "webrtc", %local, candidates = ?advertised, "📡 WebRTC peer answered");
        let task = tokio::spawn(async move {
            let mut peer = Peer::new(rtc, socket, local, mic, state_tx.clone());
            if let Err(e) = peer.run(ctl_rx).await {
                warn!(target: "webrtc", "peer connection ended: {e:#}");
            }
            let _ = state_tx.send(State::Closed);
        });
        Ok((Self { ctl, state, task }, answer.to_sdp_string()))
    }

    /// The call's PCM rates (mic in, reply out).
    pub fn set_rates(&self, input: u32, output: u32) {
        let _ = self.ctl.send(Ctl::Rates(input, output));
    }

    /// Queue reply audio (i16 LE mono at the call's output rate).
    pub fn play(&self, pcm: Vec<u8>) {
        let _ = self.ctl.send(Ctl::Play(pcm));
    }

    /// Drop the queued reply (a barge-in), fading out what is playing.
    pub fn flush(&self) {
        let _ = self.ctl.send(Ctl::Flush);
    }

    pub fn state(&self) -> State {
        *self.state.borrow()
    }

    /// Follow the connection's state.
    pub fn watch(&self) -> watch::Receiver<State> {
        self.state.clone()
    }

    /// Resolves once the peer connection is gone (or never came up).
    pub async fn closed(&self) {
        let mut state = self.state.clone();
        let _ = state.wait_for(|s| *s == State::Closed).await;
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A UDP socket on `cfg`'s address, in its port range.
async fn bind(cfg: &Config) -> anyhow::Result<UdpSocket> {
    if cfg.port_min == 0 || cfg.port_max < cfg.port_min {
        return Ok(UdpSocket::bind(SocketAddr::new(cfg.bind_ip, 0)).await?);
    }
    // Start somewhere in the range so concurrent calls do not race for the first port.
    let span = u32::from(cfg.port_max - cfg.port_min) + 1;
    let start = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0) % span) as u16;
    for i in 0..span {
        let port = cfg.port_min + ((u32::from(start) + i) % span) as u16;
        if let Ok(s) = UdpSocket::bind(SocketAddr::new(cfg.bind_ip, port)).await {
            return Ok(s);
        }
    }
    anyhow::bail!("no free UDP port in {}–{}", cfg.port_min, cfg.port_max)
}

/// This machine's address on its default route (no packet is sent).
fn primary_ip() -> Option<IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

struct Peer {
    rtc: Rtc,
    socket: UdpSocket,
    local: SocketAddr,
    mic: mpsc::UnboundedSender<Vec<u8>>,
    state: watch::Sender<State>,
    connected: bool,
    started: Instant,
    /// The audio track to send on, and its Opus payload type.
    send: Option<(Mid, Pt)>,
    decoder: opus::Decoder,
    encoder: opus::Encoder,
    /// The call's rates, once known: mic 48 kHz → input, reply output → 48 kHz.
    up: Option<Stream>,
    down: Option<Stream>,
    /// Reply audio at 48 kHz, waiting for its frame.
    queue: VecDeque<i16>,
    /// The RTP clock: frames since the first, advanced in real time.
    clock: Option<Instant>,
    frames_sent: u64,
}

impl Peer {
    fn new(rtc: Rtc, socket: UdpSocket, local: SocketAddr, mic: mpsc::UnboundedSender<Vec<u8>>, state: watch::Sender<State>) -> Self {
        let decoder = opus::Decoder::new(OPUS_RATE, opus::Channels::Mono).expect("an Opus decoder");
        let mut encoder = opus::Encoder::new(OPUS_RATE, opus::Channels::Mono, opus::Application::Voip).expect("an Opus encoder");
        let _ = encoder.set_bitrate(opus::Bitrate::Bits(32_000));
        let _ = encoder.set_inband_fec(true);
        Self { rtc, socket, local, mic, state, connected: false, started: Instant::now(), send: None, decoder, encoder, up: None, down: None, queue: VecDeque::new(), clock: None, frames_sent: 0 }
    }

    async fn run(&mut self, mut ctl: mpsc::UnboundedReceiver<Ctl>) -> anyhow::Result<()> {
        let mut buf = vec![0u8; 2_000];
        let mut pace = tokio::time::interval(Duration::from_millis(20));
        pace.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);
        loop {
            // Everything str0m wants done now; then wait for its next timeout.
            let timeout = loop {
                match self.rtc.poll_output()? {
                    Output::Timeout(t) => break t,
                    Output::Transmit(t) => {
                        if let Err(e) = self.socket.send_to(&t.contents, t.destination).await {
                            debug!(target: "webrtc", "send failed: {e}");
                        }
                    }
                    Output::Event(e) => {
                        if !self.on_event(e)? {
                            return Ok(());
                        }
                    }
                }
            };
            if !self.rtc.is_alive() {
                return Ok(());
            }
            if !self.connected && self.started.elapsed() > CONNECT_TIMEOUT {
                anyhow::bail!("the browser did not connect within {} s (UDP blocked?)", CONNECT_TIMEOUT.as_secs());
            }
            let wait = timeout.saturating_duration_since(Instant::now()).min(Duration::from_millis(100));
            tokio::select! {
                r = self.socket.recv_from(&mut buf) => {
                    let (n, source) = r?;
                    let Ok(contents) = buf[..n].try_into() else { continue };
                    self.rtc.handle_input(Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: self.local, contents }))?;
                }
                _ = tokio::time::sleep(wait) => self.rtc.handle_input(Input::Timeout(Instant::now()))?,
                c = ctl.recv() => match c {
                    Some(Ctl::Play(pcm)) => self.queue_reply(&pcm),
                    Some(Ctl::Flush) => self.flush(),
                    Some(Ctl::Rates(input, output)) => {
                        self.up = Some(Stream::new(OPUS_RATE, input));
                        self.down = Some(Stream::new(output, OPUS_RATE));
                    }
                    None => return Ok(()), // the call's client is gone
                },
                _ = pace.tick() => self.send_due()?,
            }
        }
    }

    /// Handle one str0m event; `false` once the connection is over.
    fn on_event(&mut self, e: Event) -> anyhow::Result<bool> {
        match e {
            Event::Connected => {
                self.connected = true;
                let _ = self.state.send(State::Connected);
                info!(target: "webrtc", ms = self.started.elapsed().as_millis() as u64, "📡 WebRTC connected");
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => return Ok(false),
            Event::MediaAdded(m) if m.kind == MediaKind::Audio => {
                let pt = self.rtc.writer(m.mid).and_then(|w| w.payload_params().find(|p| p.spec().codec == str0m::format::Codec::Opus).map(|p| p.pt()));
                if let Some(pt) = pt {
                    self.send = Some((m.mid, pt));
                }
            }
            Event::MediaData(d) => self.on_mic(&d.data),
            _ => {}
        }
        Ok(true)
    }

    /// One Opus packet from the browser's mic → the call's input.
    fn on_mic(&mut self, packet: &[u8]) {
        let Some(up) = self.up.as_mut() else { return }; // no call yet: nothing listens
        let mut pcm = [0i16; 5_760];
        let n = match self.decoder.decode(packet, &mut pcm, false) {
            Ok(n) => n,
            Err(e) => {
                debug!(target: "webrtc", "a mic packet did not decode: {e}");
                return;
            }
        };
        let samples: Vec<f32> = pcm[..n].iter().map(|s| *s as f32 / 32_768.0).collect();
        let mut out = Vec::with_capacity(n);
        up.process(&samples, &mut out);
        let bytes: Vec<u8> = out.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes()).collect();
        if !bytes.is_empty() {
            let _ = self.mic.send(bytes);
        }
    }

    fn queue_reply(&mut self, pcm: &[u8]) {
        let Some(down) = self.down.as_mut() else { return };
        let samples: Vec<f32> = pcm.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0).collect();
        let mut out = Vec::with_capacity(samples.len() * 3);
        down.process(&samples, &mut out);
        self.queue.extend(out.iter().map(|s| (s.clamp(-1.0, 1.0) * 32_767.0) as i16));
    }

    /// Keep only a short fade of what is playing; drop the rest.
    fn flush(&mut self) {
        let keep = self.queue.len().min(FADE);
        self.queue.truncate(keep);
        for (i, s) in self.queue.iter_mut().enumerate() {
            *s = (*s as f32 * (1.0 - i as f32 / keep.max(1) as f32)) as i16;
        }
    }

    /// Send the frames that are due (at most [`LEAD_FRAMES`] ahead of real time).
    fn send_due(&mut self) -> anyhow::Result<()> {
        let Some((mid, pt)) = self.send else { return Ok(()) };
        if !self.connected {
            return Ok(());
        }
        let now = Instant::now();
        let clock = *self.clock.get_or_insert(now);
        // Frames real time has reached, plus the lead.
        let due = (now.duration_since(clock).as_millis() / 20) as u64 + u64::from(LEAD_FRAMES);
        while self.frames_sent < due {
            if self.queue.is_empty() {
                // Nothing to say: the RTP clock still moves with real time.
                self.frames_sent = due;
                break;
            }
            let mut frame = [0i16; FRAME];
            for s in frame.iter_mut() {
                *s = self.queue.pop_front().unwrap_or(0);
            }
            let mut packet = [0u8; 1_500];
            let n = self.encoder.encode(&frame, &mut packet).context("Opus encoding failed")?;
            let rtp = MediaTime::new(self.frames_sent * FRAME as u64, Frequency::FORTY_EIGHT_KHZ);
            let wall = clock + Duration::from_millis(self.frames_sent * 20);
            if let Some(w) = self.rtc.writer(mid) {
                w.write(pt, wall, rtp, packet[..n].to_vec())?;
            }
            self.frames_sent += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f64, secs: f64) -> Vec<f32> {
        (0..(rate as f64 * secs) as usize).map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64).sin() as f32 * 0.5).collect()
    }

    /// The tone's frequency from its zero crossings.
    fn frequency(v: &[f32], rate: u32) -> f64 {
        let crossings = v.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        crossings as f64 * rate as f64 / v.len() as f64
    }

    #[test]
    fn opus_round_trips_a_voice_band_tone() {
        let mut enc = opus::Encoder::new(OPUS_RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut dec = opus::Decoder::new(OPUS_RATE, opus::Channels::Mono).unwrap();
        let input: Vec<i16> = tone(OPUS_RATE, 300.0, 0.5).iter().map(|s| (*s * 32_767.0) as i16).collect();
        let mut out = Vec::new();
        for frame in input.chunks_exact(FRAME) {
            let mut packet = [0u8; 1_500];
            let n = enc.encode(frame, &mut packet).unwrap();
            let mut pcm = [0i16; 5_760];
            let m = dec.decode(&packet[..n], &mut pcm, false).unwrap();
            out.extend_from_slice(&pcm[..m]);
        }
        assert_eq!(out.len(), input.len());
        let f: Vec<f32> = out[4_800..].iter().map(|s| *s as f32 / 32_768.0).collect();
        assert!((frequency(&f, OPUS_RATE) - 300.0).abs() < 10.0);
    }

    #[test]
    fn a_flush_leaves_only_a_fade() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let (state, _) = watch::channel(State::Connecting);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let local = socket.local_addr().unwrap();
            let rtc = RtcConfig::new().clear_codecs().enable_opus(true, false).build(Instant::now());
            let mut peer = Peer::new(rtc, socket, local, tx, state);
            peer.down = Some(Stream::new(16_000, 48_000));
            let pcm: Vec<u8> = [0x00, 0x40].repeat(16_000); // one second
            peer.queue_reply(&pcm);
            assert!(peer.queue.len() > 40_000);
            peer.flush();
            assert_eq!(peer.queue.len(), FADE);
            assert!(peer.queue.back().unwrap().abs() < 300, "it fades to silence");
        });
    }
}
