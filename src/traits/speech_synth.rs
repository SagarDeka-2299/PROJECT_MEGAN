//! # `traits::speech_synth` — SpeechSynth (TTS interface)
//!
//! **SpeechSynth** converts one sentence of text into spoken audio — and,
//! when the provider can, voices a whole reply live ([`LiveSpeech`]): text in
//! sentence by sentence as the LLM writes it, one continuous audio stream out
//! (no wait between sentences). Without a live mode, or when it fails, the
//! pipeline voices the reply one request per sentence.

use async_trait::async_trait;
use tokio::sync::mpsc;

/// Injectable TTS interface.
#[async_trait]
pub trait SpeechSynth: Send + Sync + 'static {
    /// Synthesize one sentence (already split by [`Clause`]).
    ///
    /// Returns normalised f32 mono audio at [`Self::sample_rate_hz`].
    /// Mark retry-safe failures with [`crate::error::transient`].
    ///
    /// [`Clause`]: crate::audio::Clause
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>>;

    /// Native output rate of [`Self::synthesize`]. The pipeline resamples to
    /// `Spec::output_sample_rate_hz` itself, so backends never resample.
    fn sample_rate_hz(&self) -> u32;

    /// Stream one sentence: send its audio to `out` piece by piece as it is
    /// produced (so playback starts on the first piece), returning once every
    /// piece is sent — with the word timings, when the provider reports them.
    /// The default sends [`Self::synthesize`] as one piece, without timings.
    async fn synthesize_stream(&self, text: &str, out: &mpsc::Sender<Voiced>) -> anyhow::Result<()> {
        let pcm = self.synthesize(text).await?;
        if !pcm.is_empty() {
            let _ = out.send(Voiced { pcm, words: Vec::new() }).await;
        }
        Ok(())
    }

    /// The `[tag]`s this voice performs (without brackets), grouped by what
    /// they do; the LLM is offered exactly these (see [`tag_guide`]). Empty:
    /// tags are stripped, never voiced, so the LLM is told not to write any.
    fn voice_tags(&self) -> &'static [(TagKind, &'static [&'static str])] {
        &[]
    }

    /// How the LLM must write for this voice (`@tts_guide`). By default from
    /// [`Self::voice_tags`]; a voice directed some other way writes its own.
    fn guide(&self) -> String {
        tag_guide(self.voice_tags())
    }

    /// Open a live session for one reply: its audio goes to `out` as it is
    /// made (without word timings), and `out` closes when the session ends.
    /// `None` (the default): no live mode — one request per sentence.
    async fn live(&self, out: mpsc::Sender<Voiced>) -> anyhow::Result<Option<Box<dyn LiveSpeech>>> {
        drop(out);
        Ok(None)
    }

    /// Its live mode takes text token by token: the reply goes to it as the
    /// LLM writes it, not sentence by sentence (it is told to speak at each
    /// sentence's end).
    fn streams_text(&self) -> bool {
        false
    }
}

/// A reply being voiced live (see [`SpeechSynth::live`]).
#[async_trait]
pub trait LiveSpeech: Send {
    /// More text, exactly as written (a token, or a sentence), after what was
    /// sent before; the provider may wait for more before it speaks.
    async fn say(&mut self, text: &str) -> anyhow::Result<()>;
    /// Speak what was sent so far now (e.g. at the end of a sentence).
    async fn flush(&mut self) -> anyhow::Result<()>;
    /// No more text: the rest of the audio follows, then the stream closes.
    /// An error: the session failed (some of the text may be unvoiced).
    async fn finish(self: Box<Self>) -> anyhow::Result<()>;
}

/// One streamed piece of a sentence's speech.
#[derive(Debug, Clone, Default)]
pub struct Voiced {
    /// Mono f32 at [`SpeechSynth::sample_rate_hz`].
    pub pcm: Vec<f32>,
    /// The sentence's word timings known so far, replacing any sent before
    /// (empty: none reported).
    pub words: Vec<Word>,
}

/// A spoken word: when it plays, in seconds from the start of its
/// sentence's audio.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f32,
    pub end: f32,
}

/// What a voice tag changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagKind {
    /// How the speaker feels (`[happy]`, `[worried]`).
    Emotion,
    /// How the words are delivered (`[whispering]`, `[shouting]`).
    Tone,
    /// An audible non-speech sound (`[laughing]`, `[sighing]`).
    Sound,
    /// Silence (`[break]`).
    Pause,
}

impl TagKind {
    pub fn label(self) -> &'static str {
        match self {
            TagKind::Emotion => "Emotions (how you feel)",
            TagKind::Tone => "Tone of voice",
            TagKind::Sound => "Sounds you actually make (audible)",
            TagKind::Pause => "Pauses",
        }
    }
}

/// The system-prompt section that tells the LLM which audio tags the voice
/// performs — composed from the primary TTS's [`SpeechSynth::voice_tags`], so
/// switching the voice switches the vocabulary.
pub fn tag_guide(groups: &[(TagKind, &[&str])]) -> String {
    let groups: Vec<_> = groups.iter().filter(|(_, tags)| !tags.is_empty()).collect();
    if groups.is_empty() {
        return "\n\nNever put anything in square brackets: the voice reads plain words only.".into();
    }
    let bracket = |tags: &[&str]| tags.iter().map(|t| format!("[{t}]")).collect::<Vec<_>>().join(", ");
    let lists: String = groups.iter().map(|(kind, tags)| format!("\n  - {}: {}", kind.label(), bracket(tags))).collect();
    let sounds = groups.iter().find(|(kind, _)| *kind == TagKind::Sound).map_or(String::new(), |(_, tags)| {
        format!(
            "\n- Make real sounds where a person would: a laugh when something is funny, a sigh when something is tiring, sad or a relief. \
             Put the sound tag right where the sound happens, e.g. \"[{}] Oh, that's a good one!\"",
            tags[0]
        )
    });
    let rules = format!(
        "\n- Use only these tags, exactly as written:{lists}\n\
         - One or two tags per sentence at most; vary them from sentence to sentence."
    );
    format!(
        "\n\nVoice and feeling (this voice performs these tags):\n\
         - You sound like a person, not a reader: start almost every sentence with a lowercase tag in square brackets that sets how it is said, \
         matched to the moment and the user's mood.{sounds}{rules}\n\
         - Never explain, describe or mention the tags, and never put anything else in square brackets."
    )
}

/// Split audio tags (`[laughs]`, `[whispering, a little sad]`) out of `text`:
/// the words left to speak (whitespace collapsed) and the tags, in order.
/// Brackets holding anything but a few words stay in the text. Markup for the
/// words between (`<whisper>…</whisper>`, `<|speaker:1|>`) goes too, its words
/// staying; a phoneme span is no words anyone could read, so it goes whole.
pub fn audio_tags(text: &str) -> (String, Vec<String>) {
    let (mut words, mut tags, mut rest) = (String::new(), Vec::new(), text);
    while let Some(open) = rest.find('[') {
        let Some(len) = rest[open..].find(']') else { break };
        let tag = rest[open + 1..open + len].trim();
        let is_tag = !tag.is_empty() && tag.len() <= 48 && tag.chars().all(|c| c.is_alphabetic() || matches!(c, ' ' | '-' | ',' | '\''));
        words.push_str(&rest[..open]);
        if is_tag {
            tags.push(tag.to_lowercase());
            words.push(' ');
        } else {
            words.push_str(&rest[open..=open + len]);
        }
        rest = &rest[open + len + 1..];
    }
    words.push_str(rest);
    (strip_markup(&words).split_whitespace().collect::<Vec<_>>().join(" "), tags)
}

/// `text` without `<word>`, `</word>` and `<|…|>` markup, or phoneme spans.
fn strip_markup(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        let phoneme = tail.starts_with("<|phoneme_start|>").then(|| tail.find("<|phoneme_end|>").map(|e| e + "<|phoneme_end|>".len())).flatten();
        let close = tail.find('>').filter(|&e| {
            let name = tail[1..e].trim_start_matches('/');
            (name.starts_with('|') && name.ends_with('|')) || (!name.is_empty() && name.chars().all(char::is_alphabetic))
        });
        match phoneme.or(close.map(|e| e + 1)) {
            Some(len) => rest = &tail[len..],
            None => {
                out.push('<');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

// ── Stub Implementation ──────────────────────────────────────────────────────

/// A stub TTS that emits a short, quiet 440 Hz tone per sentence so the
/// pipeline audibly "fires" without a real backend.
pub struct SineSynth {
    pub sample_rate_hz: u32,
}

impl Default for SineSynth {
    fn default() -> Self {
        Self { sample_rate_hz: 22_050 }
    }
}

#[async_trait]
impl SpeechSynth for SineSynth {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        if text.trim().is_empty() {
            return Ok(vec![]);
        }
        let sr = self.sample_rate_hz as f32;
        let n = (sr * 0.1) as usize;
        Ok((0..n)
            .map(|i| 0.05 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr).sin())
            .collect())
    }

    fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }
}

#[cfg(test)]
mod tests {
    use super::{audio_tags, tag_guide, TagKind};

    #[test]
    fn markup_is_not_words() {
        let said = |t: &str| audio_tags(t).0;
        assert_eq!(said("[warm, amused] It was <emphasis>never</emphasis> money."), "It was never money.");
        assert_eq!(said("<|speaker:1|>Status report."), "Status report.");
        assert_eq!(said("I am an <|phoneme_start|>EH1 N JH<|phoneme_end|>."), "I am an .");
        assert_eq!(said("<whisper></whisper>[sigh]"), "", "nothing to say");
        assert_eq!(said("if a < b and c > d"), "if a < b and c > d", "not markup");
    }

    #[test]
    fn the_guide_lists_every_voice_tag_by_kind() {
        let guide = tag_guide(&[(TagKind::Emotion, &["happy", "worried"]), (TagKind::Sound, &["laughing", "sighing"]), (TagKind::Pause, &["break"])]);
        assert!(guide.contains("Emotions (how you feel): [happy], [worried]"), "{guide}");
        assert!(guide.contains("Sounds you actually make (audible): [laughing], [sighing]"), "{guide}");
        assert!(guide.contains("Pauses: [break]"), "{guide}");
        assert!(guide.contains("e.g. \"[laughing] Oh"), "{guide}");
        assert!(guide.contains("Use only these tags"), "{guide}");
        assert!(!tag_guide(&[(TagKind::Emotion, &["calm"])]).contains("real sounds"));
        assert!(tag_guide(&[]).contains("Never put anything in square brackets"));
    }

    #[test]
    fn tags_are_split_from_the_words() {
        let (words, tags) = audio_tags("[laughs] Oh, that's good! [whispers]  Keep it quiet.");
        assert_eq!(words, "Oh, that's good! Keep it quiet.");
        assert_eq!(tags, ["laughs", "whispers"]);
        assert_eq!(audio_tags("[sighs]"), (String::new(), vec!["sighs".to_string()]));
        assert_eq!(audio_tags("That's [whispering, a little sad] our secret.").0, "That's our secret.", "free-form cues are tags too");
        // Not a tag: numbers / long text stay.
        assert_eq!(audio_tags("see [1] and [").0, "see [1] and [");
    }
}
