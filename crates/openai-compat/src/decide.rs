//! System 1 over OpenRouter's **decisions** API (`POST /api/alpha/decisions`)
//! — for decision models such as TypeSafe's Jev (`~typesafe/jev-latest`),
//! which pick among named choices (~0.5 s) instead of chatting. Same two
//! jobs as [`crate::OpenAiJudge`]: the turn judge and the answer check.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use vesper::error::transient;
use vesper::traits::{AnswerCheck, ChatPrompt, Resume, TurnJudge, TurnVerdict};

use crate::endpoint::{transcript, Endpoint};
use crate::judge::{phrases, JudgeConfig};

const NO_FILLER: &str = "none";
/// The `repair` option for words that make sense: no phrase, on to the LLM.
const PASS: &str = "pass to the assistant";

pub struct DecisionJudge {
    endpoint: Endpoint,
    /// `decisions` (OpenRouter) or `systemone` (Jev's own protocol, also
    /// served by Laya's `laya-serve`).
    path: &'static str,
    fillers: Vec<String>,
    nudges: Vec<String>,
    repairs: Vec<String>,
}

impl DecisionJudge {
    /// `base_url` is the provider's OpenAI-compatible one (`…/api/v1`); the
    /// decisions endpoint sits next to it (`…/api/alpha/decisions`).
    pub fn new(cfg: &JudgeConfig, http: vesper_http::Http) -> anyhow::Result<Self> {
        let base = cfg.base_url.trim_end_matches('/');
        Self::at(cfg, &format!("{}/alpha", base.strip_suffix("/v1").unwrap_or(base)), "decisions", http)
    }

    /// Jev's own wire protocol, `POST {base_url}/systemone` — e.g. a local
    /// Laya server (`laya-serve`, base_url `http://127.0.0.1:8000/v1`).
    pub fn systemone(cfg: &JudgeConfig, http: vesper_http::Http) -> anyhow::Result<Self> {
        Self::at(cfg, cfg.base_url.trim_end_matches('/'), "systemone", http)
    }

    fn at(cfg: &JudgeConfig, base: &str, path: &'static str, http: vesper_http::Http) -> anyhow::Result<Self> {
        Ok(Self {
            endpoint: Endpoint::new("turn judge", base, &cfg.api_key, &cfg.model, http)?,
            path,
            fillers: phrases(&cfg.fillers),
            nudges: phrases(&cfg.nudges),
            repairs: phrases(&cfg.repairs),
        })
    }

    /// Ask `questions` about `state`; each answer's chosen option by name.
    async fn decide(&self, task: &str, state: String, questions: Value) -> anyhow::Result<BTreeMap<String, String>> {
        let body = json!({ "model": self.endpoint.model, "state": state, "questions": questions });
        let raw = self.endpoint.call(vesper::trace::Task::Judge, task, self.path).json(&body)?.send().await?;
        let resp: Decisions = serde_json::from_slice(&raw).map_err(|e| transient(anyhow::anyhow!("{task}: bad response: {e}")))?;
        Ok(resp.answers.into_iter().map(|(k, a)| (k, a.choice)).collect())
    }
}

#[derive(Deserialize)]
struct Decisions {
    answers: BTreeMap<String, Answer>,
}

#[derive(Deserialize)]
struct Answer {
    choice: String,
}

fn choice(instructions: &str, criteria: Value) -> Value {
    json!({ "type": "choice", "instructions": instructions, "criteria": criteria })
}

fn state(history: &ChatPrompt, rest: &str) -> String {
    let convo = transcript(history);
    format!("Voice call.\nConversation so far:\n{}\n\n{rest}", if convo.is_empty() { "(none)" } else { &convo })
}

/// One option per phrase, keyed by its id (its 1-based place in the list;
/// the phrases stay here): `{"1": "if you prefer saying \"…\"", …}`, plus `extra`.
fn options(phrases: &[String], extra: &[(&str, &str)]) -> Value {
    let mut criteria: serde_json::Map<String, Value> =
        phrases.iter().enumerate().map(|(i, p)| ((i + 1).to_string(), json!(format!("if you prefer saying \"{p}\"")))).collect();
    criteria.extend(extra.iter().map(|(k, v)| (k.to_string(), json!(v))));
    Value::Object(criteria)
}

/// The phrase an option id stands for.
fn phrase(list: &[String], id: &str) -> Option<String> {
    list.get(id.parse::<usize>().ok()?.checked_sub(1)?).cloned()
}

/// The verdict from the chosen options; every phrase must be a listed one.
fn verdict(answers: &BTreeMap<String, String>, j: &DecisionJudge) -> anyhow::Result<TurnVerdict> {
    let complete = match answers.get("complete").map(String::as_str) {
        Some("yes") => true,
        Some("no") => false,
        other => anyhow::bail!("turn judge chose {other:?} for `complete`"),
    };
    let pick = |key: &str, list: &[String]| answers.get(key).and_then(|id| phrase(list, id));
    let repair = pick("repair", &j.repairs);
    let filler = pick("filler", &j.fillers).filter(|_| !complete && repair.is_none());
    let nudge = pick("nudge", &j.nudges).filter(|_| !complete);
    Ok(TurnVerdict { complete, filler, repair, nudge })
}

#[async_trait]
impl TurnJudge for DecisionJudge {
    async fn judge(&self, history: &ChatPrompt, user_said: &str) -> anyhow::Result<TurnVerdict> {
        let mut questions = json!({ "complete": choice(
            "Has the user finished their turn, so the assistant should answer now? The words were transcribed in \
             pieces, so stray punctuation means nothing; judge how they END. When unsure, choose yes.",
            json!({
                "yes": "they end in a complete question, request, command or reply, however short",
                "no": "they are clearly cut off (mid-clause, or on words like and, but, to, the, um, so) or announce more to come",
            }),
        )});
        if !self.fillers.is_empty() {
            questions["filler"] = choice(
                "If the user is not finished, which short backchannel fits best while they continue?",
                options(&self.fillers, &[(NO_FILLER, "the user has finished, or no backchannel fits")]),
            );
        }
        if !self.repairs.is_empty() {
            questions["repair"] = choice(
                "The words come from speech recognition. Ask the user to say it again ONLY when the transcript is complete \
                 nonsense: letter salad that cannot even be pronounced as words. Everything else passes: backchannels and \
                 hesitations (mm-hmm, hmm, uh, um), short or unfinished words, odd word combinations, and anything that fits \
                 the conversation (a game, spelling, codes, names, lists or random words the user was asked for). If it is \
                 complete nonsense, which phrase asks again best?",
                options(&self.repairs, &[(PASS, "anything else: real words, sounds like mm-hmm or hmm, odd but sayable words, or words the conversation calls for")]),
            );
        }
        if !self.nudges.is_empty() {
            questions["nudge"] = choice("If the user stops here and stays quiet, which phrase best invites them to go on, given what they were saying?", options(&self.nudges, &[]));
        }
        let answers = self.decide("turn judge", state(history, &format!("The user's words up to a pause: \"{user_said}\"")), questions).await?;
        verdict(&answers, self)
    }

    fn fillers(&self) -> Vec<String> {
        self.fillers.clone()
    }
}

#[async_trait]
impl AnswerCheck for DecisionJudge {
    async fn fits(&self, history: &ChatPrompt, user_said: &str, question: &str, answer: &str) -> anyhow::Result<bool> {
        let questions = json!({ "use": choice(
            "An answer was prepared earlier for a similar question. May it be spoken as it is?",
            json!({
                "yes": "it answers exactly what the user asked now and is still right in this conversation",
                "no": "it answers a different question, detail, time, place or person, or is out of date",
            }),
        )});
        let rest = format!("The user asked: \"{user_said}\"\nPrepared for: \"{question}\"\nPrepared answer: \"{answer}\"");
        Ok(self.decide("answer check", state(history, &rest), questions).await?.get("use").is_some_and(|c| c == "yes"))
    }

    async fn resume(&self, history: &ChatPrompt, heard: &str, unspoken: &str, user_said: &str, fillers: &[String]) -> anyhow::Result<Resume> {
        let mut criteria: serde_json::Map<String, Value> =
            fillers.iter().enumerate().map(|(i, f)| ((i + 1).to_string(), json!(format!("it is the filler \"{f}\" (however it was written down)")))).collect();
        criteria.insert("new".into(), json!("it is a filler not in this list: the user only acknowledged (like those), with no question or request of its own"));
        criteria.insert("continue".into(), json!("no filler, but nothing needs a new reply: noise, a cough, laughter, talk not meant for the assistant, or a question the not-yet-spoken part already answers"));
        criteria.insert("answer".into(), json!("no filler: the user asked something the not-yet-spoken part does not answer, corrected or stopped the assistant (wait, stop, no), or changed the subject"));
        let questions = json!({ "said": choice("A sound paused the assistant mid-answer. What did the user say?", Value::Object(criteria)) });
        let rest = format!("The paused answer, already spoken: \"{heard}\"\nNot yet spoken: \"{unspoken}\"\nThe user said during the pause (as transcribed, spelling may differ): \"{user_said}\"");
        let answers = self.decide("resume check", state(history, &rest), questions).await?;
        Ok(resume_choice(answers.get("said").map(String::as_str).unwrap_or(""), fillers.len()))
    }
}

/// System 1's pick: a listed filler (`"1"`…), `new`, `continue`, else answer.
pub(crate) fn resume_choice(choice: &str, fillers: usize) -> Resume {
    match choice.trim() {
        "new" => Resume::Filler(None),
        "continue" => Resume::Continue,
        c => match c.parse::<usize>() {
            Ok(i) if (1..=fillers).contains(&i) => Resume::Filler(Some(i - 1)),
            _ => Resume::Answer,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pick_names_the_filler_new_or_no_filler() {
        assert_eq!(resume_choice("2", 3), Resume::Filler(Some(1)));
        assert_eq!(resume_choice("new", 3), Resume::Filler(None));
        assert_eq!(resume_choice("continue", 3), Resume::Continue);
        assert_eq!(resume_choice("answer", 3), Resume::Answer);
        assert_eq!(resume_choice("9", 3), Resume::Answer, "no such filler");
    }

    #[test]
    fn choices_map_to_a_verdict() {
        let j = DecisionJudge {
            endpoint: Endpoint::new("t", "http://x", "k", "m", vesper_http::Http::untraced().unwrap()).unwrap(),
            path: "decisions",
            fillers: vec!["Go on.".into()],
            nudges: vec!["And then?".into()],
            repairs: vec!["Sorry?".into()],
        };
        let answers = |kv: &[(&str, &str)]| kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();
        let v = verdict(&answers(&[("complete", "no"), ("filler", "1"), ("repair", PASS), ("nudge", "1")]), &j).unwrap();
        assert_eq!(v, TurnVerdict { complete: false, filler: Some("Go on.".into()), repair: None, nudge: Some("And then?".into()) });
        let v = verdict(&answers(&[("complete", "yes"), ("filler", "1"), ("repair", PASS), ("nudge", "1")]), &j).unwrap();
        assert_eq!(v, TurnVerdict { complete: true, ..TurnVerdict::default() }, "no filler or nudge once the turn is over");
        let v = verdict(&answers(&[("complete", "no"), ("filler", "1"), ("repair", "1")]), &j).unwrap();
        assert_eq!((v.repair.as_deref(), v.filler), (Some("Sorry?"), None), "mumbling: ask again, no backchannel");
        assert_eq!(verdict(&answers(&[("complete", "no"), ("filler", NO_FILLER)]), &j).unwrap().filler, None);
        assert_eq!(verdict(&answers(&[("complete", "no"), ("filler", "2"), ("nudge", "0")]), &j).unwrap(), TurnVerdict::default(), "unknown ids are ignored");
        assert_eq!(options(&j.fillers, &[(NO_FILLER, "x")]), json!({ "1": "if you prefer saying \"Go on.\"", "none": "x" }));
        assert!(verdict(&answers(&[("complete", "maybe")]), &j).is_err());
    }
}
