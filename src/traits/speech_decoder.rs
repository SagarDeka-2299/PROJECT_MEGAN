//! # `traits::speech_decoder` — SpeechDecoder (ASR interface)
//!
//! **SpeechDecoder** is the ASR interface: audio in, transcript out. A batch
//! backend transcribes each segment when it is complete; a **streaming**
//! backend is [`fed`](SpeechDecoder::feed) the audio as it is captured and
//! [`transcribe`](SpeechDecoder::transcribe) only finalizes what it already
//! heard — so the transcript is ready moments after the user stops.

use async_trait::async_trait;

/// Injectable ASR interface.
///
/// Implement this to plug in a real speech recognition backend.
/// The `transcribe` method receives a complete speech segment (f32 samples)
/// and returns an optional transcript string.
#[async_trait]
pub trait SpeechDecoder: Send + Sync + 'static {
    /// Transcribe a speech segment.
    ///
    /// # Arguments
    /// * `chunk` — normalised f32 audio samples for one complete speech utterance
    ///
    /// # Returns
    /// * `Ok(Some(text))` — successful transcription
    /// * `Ok(None)`       — audio was silence / too short to transcribe
    /// * `Err(_)`         — backend error (network, model crash, etc.)
    async fn transcribe(&self, chunk: &[f32]) -> anyhow::Result<Option<String>>;

    /// Streaming backends: every sample of the next segment, in order, as it
    /// is captured (the same samples `transcribe` then receives). Must not
    /// block. Batch backends ignore it.
    fn feed(&self, _pcm: &[f32]) {}

    /// The audio fed since the last `transcribe` will not be transcribed.
    fn discard(&self) {}

    /// What a streaming provider has heard of the current segment so far,
    /// updated as the user speaks (empty once the segment is transcribed).
    /// For display only; `transcribe` gives the text the turn uses.
    fn hearing(&self) -> Option<tokio::sync::watch::Receiver<String>> {
        None
    }

    /// A provider with a live connection: wait until it is open, and how long
    /// opening it took (`None`: no live connection, or it did not open).
    async fn ready(&self) -> Option<std::time::Duration> {
        None
    }
}

// ── Stub Implementation ──────────────────────────────────────────────────────

/// A stub ASR that echoes back a canned transcript for non-silent audio.
/// Enables full pipeline testing without a real ASR backend.
pub struct EchoStt;

#[async_trait]
impl SpeechDecoder for EchoStt {
    async fn transcribe(&self, chunk: &[f32]) -> anyhow::Result<Option<String>> {
        // If the chunk is all silence, no transcript
        let rms = (chunk.iter().map(|&s| s * s).sum::<f32>() / chunk.len().max(1) as f32).sqrt();
        if rms < 0.001 {
            return Ok(None);
        }
        // Return a canned phrase so the pipeline can exercise all downstream stages
        Ok(Some("Hello, what can you tell me today?".to_string()))
    }
}
