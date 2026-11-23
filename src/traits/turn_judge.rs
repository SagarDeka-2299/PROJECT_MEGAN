//! # `traits::turn_judge` — TurnJudge (the system-1 brain)
//!
//! A fast, cheap judgement made while the user pauses: *are they done?* If so
//! the main LLM (system 2) starts at once; if not, the judge may offer a short
//! backchannel ("Mm-hmm.") that is played while the user goes on.
//! How it decides — a small LLM, a classifier service, rules — is entirely the
//! implementation's business; the core only sees the verdict.

use async_trait::async_trait;

use crate::traits::ChatPrompt;

/// What system 1 is asked, and what each answer means (the `decisions` and
/// `systemone` endpoints; the fixed answers' meanings steer its choice).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct JudgePrompts {
    /// What each call sends as its state (templates: `@context` is the call so
    /// far; `@said`, `@earlier`, `@heard`, `@unspoken`, `@question`, `@answer`
    /// what the call is about).
    pub turn_state: String,
    pub answer_state: String,
    pub resume_state: String,
    /// What each listed phrase means as an answer (`@item`: the phrase,
    /// `@index`: its place, from 1).
    pub filler_option: String,
    pub repair_option: String,
    pub nudge_option: String,
    pub resume_option: String,
    pub complete: String,
    pub complete_yes: String,
    pub complete_no: String,
    pub filler: String,
    pub filler_none: String,
    pub repair: String,
    pub repair_pass: String,
    pub nudge: String,
    pub answer_check: String,
    pub answer_check_yes: String,
    pub answer_check_no: String,
    pub resume: String,
    pub resume_new: String,
    pub resume_continue: String,
    pub resume_answer: String,
    /// A sound over the assistant, judged by ear (an audio decision model):
    /// the state (`@fillers`: the user's fillers as text, one a line), the
    /// question, what each filler means as an answer (`@item`, `@index`), and
    /// no filler.
    pub sound_state: String,
    pub sound: String,
    pub sound_option: String,
    pub sound_none: String,
    /// More on an answer, by its field (`complete_yes`, `filler_option`…):
    /// what it doesn't cover, and examples. Optional, each.
    pub guides: std::collections::BTreeMap<String, OptionGuide>,
}

/// An answer's optional guidance, sent with what it means.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct OptionGuide {
    pub not: String,
    pub examples: Vec<String>,
}

impl Default for JudgePrompts {
    fn default() -> Self {
        Self {
            turn_state: "Voice call.\nConversation so far:\n@context\n\n{@earlier ? Said just before, over the assistant\\: \"@earlier\"\n}The user's words up to a pause: \"@said\"".into(),
            answer_state: "Voice call.\nConversation so far:\n@context\n\nThe user asked: \"@said\"\nPrepared for: \"@question\"\nPrepared answer: \"@answer\"".into(),
            resume_state: "Voice call.\nConversation so far:\n@context\n\nThe paused answer, already spoken: \"@heard\"\nNot yet spoken: \"@unspoken\"\nThe user said during the pause (as transcribed, spelling may differ): \"@said\"".into(),
            filler_option: "if you prefer saying \"@item\"".into(),
            repair_option: "if you prefer saying \"@item\"".into(),
            nudge_option: "if you prefer saying \"@item\"".into(),
            resume_option: "it is the filler \"@item\" (however it was written down)".into(),
            complete: "Has the user finished their turn, so the assistant should answer now? The words were transcribed in \
                       pieces, so stray punctuation means nothing; judge how they END. When unsure, choose yes."
                .into(),
            complete_yes: "they end in a complete question, request, command or reply, however short".into(),
            complete_no: "they are clearly cut off (mid-clause, or on words like and, but, to, the, um, so) or announce more to come".into(),
            filler: "If the user is not finished, which short backchannel fits best while they continue?".into(),
            filler_none: "the user has finished, or no backchannel fits".into(),
            repair: "The words come from speech recognition. Ask the user to say it again ONLY when the transcript is complete \
                     nonsense: letter salad that cannot even be pronounced as words. Everything else passes: backchannels and \
                     hesitations (mm-hmm, hmm, uh, um), short or unfinished words, odd word combinations, and anything that fits \
                     the conversation (a game, spelling, codes, names, lists or random words the user was asked for). If it is \
                     complete nonsense, which phrase asks again best?"
                .into(),
            repair_pass: "anything else: real words, sounds like mm-hmm or hmm, odd but sayable words, or words the conversation calls for".into(),
            nudge: "If the user stops here and stays quiet, which phrase best invites them to go on, given what they were saying?".into(),
            answer_check: "An answer was prepared earlier for a similar question. May it be spoken as it is?".into(),
            answer_check_yes: "it answers exactly what the user asked now and is still right in this conversation".into(),
            answer_check_no: "it answers a different question, detail, time, place or person, or is out of date".into(),
            resume: "A sound paused the assistant mid-answer. What did the user say?".into(),
            resume_new: "it is a filler not in this list: the user only acknowledged (like those), with no question or request of its own".into(),
            resume_continue: "no filler, but nothing needs a new reply: noise, a cough, laughter, talk not meant for the assistant, or a question the not-yet-spoken part already answers".into(),
            resume_answer: "no filler: the user asked something the not-yet-spoken part does not answer, corrected or stopped the assistant (wait, stop, no), or changed the subject".into(),
            sound_state: "Voice call. While the assistant was talking, the user made a short sound: the audio.\nThe user's fillers, words they say only to show they are listening (in several languages):\n@fillers".into(),
            sound: "Does the audio say one of the user's fillers, and only that (however it is pronounced or spelled)? Which one?".into(),
            sound_option: "the user says \"@item\"".into(),
            sound_none: "no filler: words that ask, say or stop something, or any other sound".into(),
            guides: Default::default(),
        }
    }
}

/// The judge's answer for one utterance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnVerdict {
    /// The answers to the conversation state's questions, when it asked any.
    pub state: Option<crate::conversation::Verdict>,
    /// The user has finished their turn; the reply may start now.
    pub complete: bool,
    /// A short backchannel to play while the user continues (e.g. "Go on.").
    /// Used only when `complete` is false.
    pub filler: Option<String>,
    /// The words make no sense (mumbling or noise the STT turned into
    /// words): the judge's pick of phrase asking the user to say it again.
    pub repair: Option<String>,
    /// The judge's pick of phrase inviting the user on, should they go
    /// quiet now (used only when `complete` is false).
    pub nudge: Option<String>,
}

/// Decides end of turn from the conversation and what the user just said.
#[async_trait]
pub trait TurnJudge: Send + Sync + 'static {
    /// * `history` — the context engine's view of the conversation so far
    ///   (system block + settled turns, without the current utterance).
    /// * `user_said` — everything the user has said in the current turn.
    ///
    /// Mark retry-safe failures with [`crate::error::transient`]. A failure
    /// never blocks a turn: the silence timer still ends it.
    async fn judge(&self, history: &ChatPrompt, user_said: &str) -> anyhow::Result<TurnVerdict>;

    /// [`Self::judge`], answering the conversation state's `questions` in the
    /// same call. System 1 only recognises; the LLM extracts values.
    /// Typed `questions` (OpenRouter's Decisions shape: `{name: {type, instructions,
    /// criteria}}`) about `state`; each answer as the API gives it, by name.
    async fn ask(&self, state: &[crate::media::Part], questions: &serde_json::Value) -> anyhow::Result<std::collections::BTreeMap<String, serde_json::Value>> {
        let _ = (state, questions);
        anyhow::bail!("this System 1 model can't answer your own questions: pick a Decisions model such as Jev")
    }

    async fn judge_with(&self, history: &ChatPrompt, user_said: &str, questions: &crate::conversation::Questions) -> anyhow::Result<TurnVerdict> {
        let _ = questions;
        self.judge(history, user_said).await
    }

    /// Every filler this judge may return, so the session can voice them
    /// ahead of time (phrase → speech). Others are voiced on first use.
    fn fillers(&self) -> Vec<String> {
        Vec::new()
    }
}
