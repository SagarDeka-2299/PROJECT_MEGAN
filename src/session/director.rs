//! # `session::director` — an external agent's handle on a live session
//!
//! A background agent (a slow thinker, a tool runner, an app) steers the
//! conversation through a [`Director`]:
//!
//! | call | effect | when |
//! |---|---|---|
//! | [`interrupt`](Director::interrupt) | cuts the assistant off, exactly like the user barging in | now |
//! | [`insert_event`](Director::insert_event) | the LLM answers the event as its own turn | as soon as the current answer is **generated** |
//! | [`insert_speech`](Director::insert_speech) | the text is spoken as-is (TTS, no LLM) | once the current answer is **delivered** |
//! | [`insert_sound`](Director::insert_sound) | the audio is played as-is | once the current answer is **delivered** |
//! | [`cache_answer`](Director::cache_answer) | teaches the brain's semantic cache an answer | now |
//! | [`clear_cache`](Director::clear_cache) | empties it | now |
//!
//! Inserts never cut into what is being delivered, never talk over the user
//! (they wait while the user is speaking, and the user's own turn goes
//! first), and run in the order they were inserted. To have one take over
//! *now*, `interrupt()` first: that ends the delivery in progress, including
//! an insert — which is then dropped, not retried. Inserts still queued are
//! kept.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::context::SemanticCache;
use crate::error::{Fault, VesperResult};
use crate::events::{Events, SessionEvent};
use crate::interrupt::Halt;

/// Something an external agent wants delivered.
#[derive(Debug, Clone)]
pub enum Insert {
    Event(String),
    Speech(String),
    /// Mono f32 samples at `sample_rate` (resampled to the output rate).
    Sound { pcm: Vec<f32>, sample_rate: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsertKind {
    Event,
    Speech,
    Sound,
}

impl Insert {
    pub fn kind(&self) -> InsertKind {
        match self {
            Insert::Event(_) => InsertKind::Event,
            Insert::Speech(_) => InsertKind::Speech,
            Insert::Sound { .. } => InsertKind::Sound,
        }
    }
}

/// Cheap to clone; every clone steers the same session.
#[derive(Clone)]
pub struct Director {
    media: Arc<crate::media::Media>,
    tx: mpsc::Sender<Insert>,
    halt: Arc<Halt>,
    events: Events,
    cache: Option<Arc<SemanticCache>>,
}

impl Director {
    pub(crate) fn new(tx: mpsc::Sender<Insert>, halt: Arc<Halt>, events: Events, cache: Option<Arc<SemanticCache>>, media: Arc<crate::media::Media>) -> Self {
        Self { media, tx, halt, events, cache }
    }

    /// A picture from the user's camera (JPEG), for prompts that name it
    /// ([`crate::media::NAMES`]).
    pub fn camera_frame(&self, jpeg: Vec<u8>) {
        self.media.camera(jpeg);
    }

    /// Prepare an answer: when the user later asks `question` — or anything
    /// that means the same — `answer` is spoken without calling the LLM.
    /// Needs an embedder in the session's backends.
    pub async fn cache_answer(&self, question: impl Into<String>, answer: impl Into<String>) -> VesperResult<()> {
        let cache = self.cache()?;
        let entries = cache
            .learn(&non_empty(question.into())?, &non_empty(answer.into())?)
            .await
            .map_err(|e| Fault::Session(format!("could not embed the question: {e:#}")))?;
        self.events.emit(SessionEvent::CacheUpdated { entries });
        Ok(())
    }

    /// Forget every cached answer.
    pub async fn clear_cache(&self) -> VesperResult<()> {
        self.cache()?.clear().await.map_err(|e| Fault::Session(format!("could not clear the cache: {e:#}")))?;
        self.events.emit(SessionEvent::CacheUpdated { entries: 0 });
        Ok(())
    }

    fn cache(&self) -> VesperResult<&SemanticCache> {
        self.cache.as_deref().ok_or_else(|| Fault::Session("no semantic cache: the session has no embedder".into()))
    }

    /// Cut the assistant off exactly as a user barge-in does (queued playback
    /// is dropped, the heard part is remembered). `false` if nothing was
    /// being delivered.
    pub fn interrupt(&self) -> bool {
        if !self.halt.barge_in() {
            return false;
        }
        self.events.emit(SessionEvent::BargeIn);
        self.events.emit(SessionEvent::AgentInterrupt);
        true
    }

    /// Have the LLM respond to `event` (something that happened, a finding,
    /// a result) as its own turn, right after the current answer is generated.
    pub async fn insert_event(&self, event: impl Into<String>) -> VesperResult<()> {
        self.insert(Insert::Event(non_empty(event.into())?)).await
    }

    /// Speak `text` verbatim once the current answer has been delivered.
    pub async fn insert_speech(&self, text: impl Into<String>) -> VesperResult<()> {
        self.insert(Insert::Speech(non_empty(text.into())?)).await
    }

    /// Play `pcm` (mono, `sample_rate` Hz) once the current answer has been delivered.
    pub async fn insert_sound(&self, pcm: Vec<f32>, sample_rate: u32) -> VesperResult<()> {
        if pcm.is_empty() || sample_rate == 0 {
            return Err(Fault::Session("insert_sound needs audio and a sample rate".into()));
        }
        self.insert(Insert::Sound { pcm, sample_rate }).await
    }

    async fn insert(&self, insert: Insert) -> VesperResult<()> {
        let kind = insert.kind();
        // Emitted first so observers always see Queued before Started.
        self.events.emit(SessionEvent::InsertQueued { kind });
        self.tx.send(insert).await.map_err(|_| Fault::Session("the session has ended".into()))
    }
}

fn non_empty(s: String) -> VesperResult<String> {
    let s = s.trim().to_string();
    if s.is_empty() {
        return Err(Fault::Session("insert needs some text".into()));
    }
    Ok(s)
}
