//! Whether a model just added works, tried through the client a call would use.

use std::time::{Duration, Instant};

use anyhow::Context;
use base64::Engine;
use futures::StreamExt;
use serde_json::{json, Value};
use vesper::audio::{f32_to_i16_bytes, i16_bytes_to_f32};
use vesper::traits::{ChatPrompt, ToolSpec};
use vesper_http::Http;
use vesper_link::config::{AppConfig, ProviderModel};

use crate::factory::{build_judge, build_llm, build_stt, build_tts};

const LIMIT: Duration = Duration::from_secs(30);
/// 16 kHz mono speech ("And so my fellow Americans", a US government recording).
const CLIP: &[u8] = include_bytes!("check_clip.wav");
const CLIP_RATE: u32 = 16_000;
const CLIP_WORDS: [&str; 2] = ["fellow", "american"];
const PREVIEW: &str = "Hi, this is how I sound. How can I help you today?";
const SAY: &str = "One moment, let me check that for you and get right back to you.";
/// How long `SAY` can plausibly last; outside this the audio's rate is wrong.
const SAY_SECONDS: std::ops::Range<f32> = 1.5..15.0;

struct Found {
    first_ms: u32,
    streamed: bool,
    note: Option<String>,
}

/// `{ok: true, first_ms, streamed, note}` or `{ok: false, error}`.
pub async fn model(config: &AppConfig, settings: &Value, provider: &str, model: Value) -> Value {
    match tokio::time::timeout(LIMIT, attempt(config, settings, provider, model)).await {
        Ok(Ok(f)) => json!({ "ok": true, "first_ms": f.first_ms, "streamed": f.streamed, "note": f.note }),
        Ok(Err(e)) => json!({ "ok": false, "error": plain(&format!("{e:#}")) }),
        Err(_) => json!({ "ok": false, "error": format!("No answer in {} seconds", LIMIT.as_secs()) }),
    }
}

/// A short sample in the model's voice: `{ok: true, rate, pcm}` (base64 of i16
/// LE mono) or `{ok: false, error}`.
pub async fn preview(config: &AppConfig, settings: &Value, provider: &str, model: Value, text: &str) -> Value {
    // Made once per provider, model, voice and text, then kept on disk: a sample costs credit.
    let text = if text.trim().is_empty() { PREVIEW } else { text.trim() };
    let voice = model["voice"].as_str().filter(|v| !v.is_empty()).unwrap_or(&config.tts.voice).to_string();
    let saved = crate::samples::path(provider, model["id"].as_str().unwrap_or_default(), &voice, text);
    if let Some(mut kept) = crate::samples::load(&saved).await {
        kept["ok"] = true.into();
        kept["preview"] = true.into();
        kept["kept"] = true.into();
        return kept;
    }
    let made = make_preview(config, settings, provider, model, text).await;
    match (made["ok"] == true, made["rate"].as_u64(), made["pcm"].as_str()) {
        (true, Some(_), Some(_)) => {
            if let Err(e) = async {
                tokio::fs::create_dir_all(saved.parent().expect("a folder")).await?;
                tokio::fs::write(&saved, serde_json::json!({ "rate": made["rate"], "pcm": made["pcm"] }).to_string()).await
            }
            .await
            {
                tracing::warn!(target: "vesperd", "voice sample not kept: {e}");
            }
            made
        }
        _ => made,
    }
}

async fn make_preview(config: &AppConfig, settings: &Value, provider: &str, model: Value, text: &str) -> Value {
    let sample = async {
        let m: ProviderModel = serde_json::from_value(model).context("the model")?;
        let cfg = config.with_settings(settings)?;
        let tts = build_tts(&Http::untraced()?, &cfg, provider, &m.id, &m.voice)?;
        let pcm = tts.synthesize(text).await?;
        anyhow::ensure!(!pcm.is_empty(), "It sent no audio");
        anyhow::Ok((tts.sample_rate_hz(), pcm))
    };
    match tokio::time::timeout(LIMIT, sample).await {
        Ok(Ok((rate, pcm))) => json!({ "ok": true, "preview": true, "rate": rate, "pcm": base64::engine::general_purpose::STANDARD.encode(f32_to_i16_bytes(&pcm)) }),
        Ok(Err(e)) => json!({ "ok": false, "preview": true, "error": plain(&format!("{e:#}")) }),
        Err(_) => json!({ "ok": false, "preview": true, "error": format!("No answer in {} seconds", LIMIT.as_secs()) }),
    }
}

/// A provider's JSON error as its message alone, however deep they keep it.
fn plain(error: &str) -> String {
    let body = error.find(['{', '[']).and_then(|at| Some((&error[..at], serde_json::from_str::<Value>(&error[at..]).ok()?)));
    let message = |v: &Value| ["/error/message", "/0/error/message", "/detail/message", "/message", "/detail"].iter().find_map(|p| v.pointer(p)?.as_str().map(str::to_string));
    match body.and_then(|(before, v)| Some(format!("{before}{}", message(&v)?))) {
        Some(short) => short,
        None => error.to_string(),
    }
}

async fn attempt(config: &AppConfig, settings: &Value, provider: &str, model: Value) -> anyhow::Result<Found> {
    let m: ProviderModel = serde_json::from_value(model).context("the model")?;
    anyhow::ensure!(!m.id.trim().is_empty(), "Give the model's name");
    let mut cfg = config.with_settings(settings)?;
    cfg.blueprint.input_sample_rate_hz = CLIP_RATE;
    anyhow::ensure!(cfg.provider(provider)?.serves(&m.kind), "This provider can't run this kind of model");
    let http = Http::untraced()?;
    match m.kind.as_str() {
        "stt" => stt(&http, &cfg, provider, &m).await,
        "llm" => llm(&http, cfg, provider, &m).await,
        "tts" => tts(&http, &cfg, provider, &m).await,
        "judge" => judge(&http, cfg, provider, &m).await,
        "fillers" => ear(&http, cfg, provider, &m).await,
        kind => anyhow::bail!("Unknown kind of model: {kind}"),
    }
}

async fn stt(http: &Http, cfg: &AppConfig, provider: &str, m: &ProviderModel) -> anyhow::Result<Found> {
    let stt = build_stt(http, cfg, provider, &m.id)?;
    let start = Instant::now();
    let text = stt.transcribe(&i16_bytes_to_f32(&CLIP[44..])).await?.context("It heard nothing in a clip of clear speech")?;
    let lower = text.to_lowercase();
    let note = (!CLIP_WORDS.iter().any(|w| lower.contains(w))).then(|| format!("It heard “{text}” for “And so my fellow Americans”"));
    Ok(Found { first_ms: start.elapsed().as_millis() as u32, streamed: false, note })
}

/// With a tool first, as calls may send them; a model that refuses tools still
/// passes, and says so.
async fn llm(http: &Http, mut cfg: AppConfig, provider: &str, m: &ProviderModel) -> anyhow::Result<Found> {
    cfg.tools = vec![ToolSpec { name: "not_used".into(), description: "Never call this.".into(), url: "http://127.0.0.1:9/".into(), method: "GET".into(), ..Default::default() }];
    // The agents VESPER may ask are tools too: none here.
    cfg.interop.peers.clear();
    match reply(http, &cfg, provider, m).await {
        Ok(found) => Ok(found),
        Err(e) => {
            cfg.tools.clear();
            let found = reply(http, &cfg, provider, m).await.map_err(|_| e)?;
            Ok(Found { note: Some("It can't use tools".into()), ..found })
        }
    }
}

async fn reply(http: &Http, cfg: &AppConfig, provider: &str, m: &ProviderModel) -> anyhow::Result<Found> {
    let llm = build_llm(http, cfg, provider, &m.id)?;
    let start = Instant::now();
    let mut tokens = llm.generate(&ChatPrompt::single("Answer exactly as asked.", "Count from 1 to 30, with a space between the numbers.")).await?;
    let mut arrivals = Arrivals::default();
    while let Some(token) = tokens.next().await {
        if !token?.is_empty() {
            arrivals.piece(start);
        }
    }
    anyhow::ensure!(arrivals.pieces > 0, "It sent no text");
    Ok(arrivals.found(5))
}

async fn tts(http: &Http, cfg: &AppConfig, provider: &str, m: &ProviderModel) -> anyhow::Result<Found> {
    let tts = build_tts(http, cfg, provider, &m.id, &m.voice)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let start = Instant::now();
    let speak = async move { tts_say(&*tts, tx).await };
    let hear = async {
        let (mut arrivals, mut samples) = (Arrivals::default(), 0);
        while let Some(piece) = rx.recv().await {
            if !piece.pcm.is_empty() {
                samples += piece.pcm.len();
                arrivals.piece(start);
            }
        }
        (arrivals, samples)
    };
    let (rate, (arrivals, samples)) = tokio::join!(speak, hear);
    let seconds = samples as f32 / rate? as f32;
    anyhow::ensure!(samples > 0, "It sent no audio");
    let note = (!SAY_SECONDS.contains(&seconds)).then(|| format!("A short sentence took {seconds:.1} s of audio, so it may play at the wrong speed"));
    Ok(Found { note, ..arrivals.found(20) })
}

async fn tts_say(tts: &dyn vesper::traits::SpeechSynth, out: tokio::sync::mpsc::Sender<vesper::traits::Voiced>) -> anyhow::Result<u32> {
    tts.synthesize_stream(SAY, &out).await?;
    Ok(tts.sample_rate_hz())
}

/// A question with nothing left to say must count as a finished turn.
async fn judge(http: &Http, mut cfg: AppConfig, provider: &str, m: &ProviderModel) -> anyhow::Result<Found> {
    cfg.judge.provider = provider.into();
    cfg.judge.model = m.id.clone();
    // OpenRouter's decision models; anyone else's model is asked in chat.
    cfg.judge.endpoint = if cfg.provider(provider)?.base_url.contains("openrouter.ai") { "decisions" } else { "chat" }.into();
    cfg.validate()?;
    let (judge, _) = build_judge(http, &cfg)?;
    let start = Instant::now();
    let verdict = judge.judge(&ChatPrompt::single("You are a helpful assistant on a call.", "Hello."), "What is the capital of France?").await?;
    let note = (!verdict.complete).then(|| "It took a finished question for an unfinished turn".to_string());
    Ok(Found { first_ms: start.elapsed().as_millis() as u32, streamed: false, note })
}

/// A model for fillers by ear: it must take audio and answer.
async fn ear(http: &Http, mut cfg: AppConfig, provider: &str, m: &ProviderModel) -> anyhow::Result<Found> {
    cfg.fillers.provider = provider.into();
    cfg.fillers.model = m.id.clone();
    let ear = crate::factory::build_ear(http, &cfg)?;
    let start = Instant::now();
    ear.filler_by_sound(CLIP, &["Okay.".into()]).await?;
    Ok(Found { first_ms: start.elapsed().as_millis() as u32, streamed: false, note: None })
}

/// When the pieces of an answer came.
#[derive(Default)]
struct Arrivals {
    pieces: u32,
    first: Duration,
    last: Duration,
}

impl Arrivals {
    fn piece(&mut self, start: Instant) {
        self.last = start.elapsed();
        if self.pieces == 0 {
            self.first = self.last;
        }
        self.pieces += 1;
    }

    /// It streamed if the pieces came apart: a buffered answer comes in one
    /// go, however many pieces the client cuts it into.
    fn found(&self, apart_ms: u128) -> Found {
        Found { first_ms: self.first.as_millis() as u32, streamed: self.pieces >= 2 && (self.last - self.first).as_millis() >= apart_ms, note: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_must_come_apart_to_count_as_streaming() {
        let at = |pieces, first, last| Arrivals { pieces, first: Duration::from_millis(first), last: Duration::from_millis(last) };
        assert!(at(20, 300, 900).found(20).streamed);
        assert!(!at(20, 300, 301).found(20).streamed, "all at once, in many pieces");
        assert!(!at(1, 300, 300).found(20).streamed);
        assert_eq!(at(20, 300, 900).found(20).first_ms, 300);
    }

    #[test]
    fn a_providers_error_is_cut_to_its_message() {
        assert_eq!(plain(r#"LLM HTTP 400: {"error":{"message":"bad model","code":400},"user_id":"u"}"#), "LLM HTTP 400: bad model");
        assert_eq!(plain(r#"TTS HTTP 401: {"detail":"no key"}"#), "TTS HTTP 401: no key");
        assert_eq!(plain(r#"STT HTTP 401: {"detail":{"message":"suspended","status":"x"}}"#), "STT HTTP 401: suspended");
        assert_eq!(plain("LLM HTTP 503: [{\n \"error\": {\"message\": \"busy\"}\n}\n]"), "LLM HTTP 503: busy");
        assert_eq!(plain("No such provider"), "No such provider");
        assert_eq!(plain("odd {not json"), "odd {not json");
    }

    #[test]
    fn the_clip_is_what_the_clients_are_told() {
        assert_eq!(&CLIP[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(CLIP[24..28].try_into().unwrap()), CLIP_RATE);
        assert_eq!(u16::from_le_bytes(CLIP[22..24].try_into().unwrap()), 1, "mono");
        assert_eq!(&CLIP[36..40], b"data", "the audio starts at 44");
    }
}
