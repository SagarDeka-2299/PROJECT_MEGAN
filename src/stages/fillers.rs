//! # `stages::fillers` — pre-voiced filler phrases
//!
//! When the turn judge rules the user is *not* done, it may return a short
//! backchannel ("Mm-hmm.", "Go on.") to show the assistant is listening. The
//! bank maps each phrase to its speech, voiced once by the session's TTS, and
//! pushes it straight onto the playback queue — no LLM, no Chorus, no turn.
//! The judge's phrase list is voiced at session start, so a filler usually
//! plays with no synthesis delay; any other phrase is voiced on first use.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::audio::Resampler;
use crate::events::SessionEvent;
use crate::resilience::Tts;
use crate::stages::chorus::Segment;
use crate::stages::Ctx;

pub struct FillerBank {
    tts: Arc<Tts>,
    out_rate: u32,
    audio_tx: mpsc::Sender<Segment>,
    /// phrase → speech at `out_rate`.
    voiced: Mutex<HashMap<String, Arc<[f32]>>>,
}

impl FillerBank {
    pub fn new(tts: Arc<Tts>, out_rate: u32, audio_tx: mpsc::Sender<Segment>) -> Self {
        Self { tts, out_rate, audio_tx, voiced: Mutex::default() }
    }

    fn cached(&self, phrase: &str) -> Option<Arc<[f32]>> {
        self.voiced.lock().unwrap_or_else(|p| p.into_inner()).get(phrase).cloned()
    }

    async fn voice(&self, phrase: &str) -> anyhow::Result<Arc<[f32]>> {
        if let Some(pcm) = self.cached(phrase) {
            return Ok(pcm);
        }
        let (pcm, rate) = self.tts.synthesize(phrase).await?;
        let pcm: Arc<[f32]> = Resampler::new(rate, self.out_rate)?.process(&pcm)?.into();
        self.voiced.lock().unwrap_or_else(|p| p.into_inner()).insert(phrase.to_string(), pcm.clone());
        Ok(pcm)
    }

    /// Voice every phrase ahead of time (failures only log: voiced on use).
    pub async fn prewarm(&self, phrases: Vec<String>) {
        for p in phrases {
            match self.voice(&p).await {
                Ok(pcm) => debug!(target: "fillers", phrase = %p, samples = pcm.len(), "filler voiced"),
                Err(e) => warn!(target: "fillers", phrase = %p, "could not pre-voice filler: {e:#}"),
            }
        }
    }

    /// Queue `phrase` for playback now.
    pub async fn say(self: Arc<Self>, ctx: Ctx, phrase: String) {
        match self.voice(&phrase).await {
            Ok(pcm) if !pcm.is_empty() => {
                // Not part of any reply: a throwaway ledger keeps it out of memory.
                let seg = Segment { epoch: ctx.halt.epoch(), text: phrase, pcm: pcm.to_vec(), ledger: Arc::default() };
                let _ = self.audio_tx.send(seg).await;
            }
            Ok(_) => {}
            Err(e) => ctx.events.emit(SessionEvent::Warn(format!("filler \"{phrase}\": {e:#}"))),
        }
    }
}
