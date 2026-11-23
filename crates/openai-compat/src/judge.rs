//! System 1 — a small, fast model over `POST /chat/completions` answering in
//! JSON. Two jobs: the **turn judge** (is the user done, and if not, which
//! backchannel from a fixed list fits) and the **answer check** (may a cached
//! answer be spoken as it is, or should it only inform the LLM?).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vesper::conversation::{Questions, Verdict};
use vesper::error::transient;
use vesper::traits::{AnswerCheck, ChatPrompt, Resume, TurnJudge, TurnVerdict};

use crate::endpoint::{transcript, Endpoint, OPENAI_BASE_URL};
use crate::llm::{Extra, Msg};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct JudgeConfig {
    pub base_url: String,
    pub api_key: String,
    /// Pick a small, low-latency model: this runs on every pause.
    pub model: String,
    /// Backchannels the judge may pick while the user is mid-turn (empty = none).
    pub fillers: Vec<String>,
    /// Phrases it may pick to invite the user on if they go quiet mid-turn.
    pub nudges: Vec<String>,
    /// Phrases it may pick to ask the user to repeat words that made no sense
    /// (empty = never asks).
    pub repairs: Vec<String>,
    /// What system 1 is asked (the decisions endpoints): templates.
    pub prompts: vesper::traits::JudgePrompts,
    /// What the prompts' `@names` stand for besides the call's own
    /// (`@context`, `@said`…): the user's variables and the modules.
    pub vars: serde_json::Map<String, serde_json::Value>,
    /// Provider-specific fields merged into every request body.
    pub extra: Extra,
}

/// Default backchannels.
pub fn default_fillers() -> Vec<String> {
    ["Mm-hmm.", "Go on.", "I'm listening."].map(String::from).to_vec()
}

impl Default for JudgeConfig {
    fn default() -> Self {
        Self { base_url: OPENAI_BASE_URL.into(), api_key: String::new(), model: "gpt-4o-mini".into(), fillers: default_fillers(), nudges: Vec::new(), repairs: Vec::new(), prompts: Default::default(), vars: Default::default(), extra: Extra::new() }
    }
}

// Tuned against gpt-4o-mini: a softer "is the user likely to continue?"
// framing made it answer `false` for everything, so the bias is towards
// answering unless the words are clearly cut off.
const INSTRUCTIONS: &str = "You decide, for a voice assistant, whether the user has finished speaking. \
You get the conversation so far and the user's words up to a pause; they were transcribed in pieces, so stray \
punctuation inside them means nothing. Judge only how the words END.\n\
complete = true when they end in a complete question, request, command or reply that the assistant should \
answer now, however short (\"Hi.\", \"Yes.\", \"What's the time?\").\n\
complete = false only when they are clearly cut off: they end mid-clause or on a word like \"and\", \"but\", \
\"to\", \"the\", \"because\", \"um\", \"so\", or announce more to come (\"I have two questions.\").\n\
When unsure, choose true.\n\
Reply with JSON only: {\"complete\": true|false, \"filler\": string|null, \"repair\": string|null, \"nudge\": string|null}.";

pub struct OpenAiJudge {
    endpoint: Endpoint,
    instructions: String,
    fillers: Vec<String>,
    nudges: Vec<String>,
    repairs: Vec<String>,
    extra: Extra,
}

/// The non-blank phrases of a configured list.
pub(crate) fn phrases(list: &[String]) -> Vec<String> {
    list.iter().map(|f| f.trim().to_string()).filter(|f| !f.is_empty()).collect()
}

fn listed(list: &[String]) -> String {
    list.iter().map(|f| format!("{f:?}")).collect::<Vec<_>>().join(", ")
}

impl OpenAiJudge {
    pub fn new(cfg: &JudgeConfig, http: vesper_http::Http) -> anyhow::Result<Self> {
        let (fillers, nudges, repairs) = (phrases(&cfg.fillers), phrases(&cfg.nudges), phrases(&cfg.repairs));
        let mut rules = String::new();
        rules += &match fillers.is_empty() {
            true => " filler is always null.".to_string(),
            false => format!(" filler is null when complete is true; when complete is false it is the one of [{}] that fits best, or null.", listed(&fillers)),
        };
        rules += &match repairs.is_empty() {
            true => " repair is always null.".to_string(),
            false => format!(
                " The words come from speech recognition. repair is null for anything that can be said: real words, \
                 backchannels and hesitations (mm-hmm, hmm, uh, um), short, unfinished or odd word combinations, and anything \
                 the conversation calls for (a game, spelling, codes, names, random words the user was asked for). Only when \
                 the transcript is complete nonsense that cannot even be pronounced is repair the one of [{}] that best asks \
                 the user to say it again.",
                listed(&repairs)
            ),
        };
        rules += &match nudges.is_empty() {
            true => " nudge is always null.".to_string(),
            false => format!(" nudge is null when complete is true; otherwise it is the one of [{}] that best invites the user on should they stop here and stay quiet.", listed(&nudges)),
        };
        let endpoint = Endpoint::new("turn judge", &cfg.base_url, &cfg.api_key, &cfg.model, http)?;
        Ok(Self { endpoint, instructions: format!("{INSTRUCTIONS}{rules}"), fillers, nudges, repairs, extra: cfg.extra.clone() })
    }
}

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    messages: [Msg<'a>; 2],
    temperature: f32,
    max_tokens: u32,
    #[serde(flatten)]
    extra: &'a Extra,
}

#[derive(Deserialize)]
struct Response {
    choices: Vec<Choice>,
}
#[derive(Deserialize)]
struct Choice {
    message: Content,
}
#[derive(Deserialize)]
struct Content {
    #[serde(default)]
    content: Option<String>,
}

#[derive(Deserialize)]
struct Ruling {
    complete: bool,
    #[serde(default)]
    filler: Option<String>,
    #[serde(default)]
    repair: Option<String>,
    #[serde(default)]
    nudge: Option<String>,
}

const CHECK_INSTRUCTIONS: &str = "You check a prepared answer for a voice assistant. An answer was prepared \
earlier for a question similar to what the user just asked. Decide whether it answers exactly what the user \
asked now and is still right in this conversation — not a different question, detail, time, place or person. \
Reply with JSON only: {\"use\": true|false}.";

const RESUME_INSTRUCTIONS: &str = "You decide for a voice assistant whose spoken answer was paused because the \
microphone picked up a sound while it was speaking. You get the conversation, the paused answer (the part already \
spoken and the part not yet spoken) and what the user said during the pause — possibly nothing (a noise, a cough, \
music) or talk not meant for the assistant. Continue the answer (true) when nothing needs a new reply: noise, a \
backchannel such as \"uh-huh\", \"okay\", \"yeah\", \"go on\", \"right\", laughter, background talk — or a \
question or request that the part not yet spoken already answers, so going on is exactly the reply (e.g. \"and the \
price?\" when the rest is about the price). Drop it and answer anew when the user asks something the rest \
does not answer, corrects or stops the assistant (\"wait\", \"stop\", \"no\"), or changes the subject. You also get the \
user's fillers, numbered; the words were transcribed, so their spelling may differ. Reply with JSON only: \
{\"said\": \"<the number of the filler it was>\" | \"new\" (a filler not in the list: the user only acknowledged, with no \
question or request of its own) | \"continue\" (no filler, but go on: noise, background talk, a question the rest \
answers) | \"answer\" (no filler: answer anew)}.";

impl OpenAiJudge {
    /// One small, deterministic chat call; the reply's text.
    async fn ask(&self, task: &str, system: &str, user: &str, max_tokens: u32) -> anyhow::Result<String> {
        let body = Request {
            model: &self.endpoint.model,
            messages: [Msg { role: "system", content: system }, Msg { role: "user", content: user }],
            temperature: 0.0,
            max_tokens,
            extra: &self.extra,
        };
        let raw = self.endpoint.call(vesper::trace::Task::Judge, task, "chat/completions").json(&body)?.send().await?;
        let resp: Response = serde_json::from_slice(&raw).map_err(|e| transient(anyhow::anyhow!("{task}: bad response: {e}")))?;
        Ok(resp.choices.into_iter().next().and_then(|c| c.message.content).unwrap_or_default())
    }
}

fn conversation(history: &ChatPrompt) -> String {
    let convo = transcript(history);
    if convo.is_empty() { "(none)".into() } else { convo }
}

/// The conversation state's questions, answered in the turn judge's reply.
const STATE_INSTRUCTIONS: &str = " Also add these keys, reading the user's latest words: \
\"mentioned\": [names of the variables those words speak about directly: state, change, refuse to give or say they do not know; none if they speak about anything else], \
\"off_topic\": true only if they clearly change the subject to something that has nothing to do with this call (not greetings, small talk, acknowledgements, thanks, goodbyes, hesitation or questions about the call; false when unsure), \
\"until\": true if the given condition holds going by the conversation so far, \
\"choices\": {each branch's name: the number of the one option that holds, or 0 if none}, \
\"confirmed\": true if something is waiting for a yes and they clearly said yes to it, with nothing to change. Do not extract values.";

#[async_trait]
impl TurnJudge for OpenAiJudge {
    async fn judge(&self, history: &ChatPrompt, user_said: &str) -> anyhow::Result<TurnVerdict> {
        self.judge_with(history, user_said, &Questions::default()).await
    }

    async fn judge_with(&self, history: &ChatPrompt, user_said: &str, q: &Questions) -> anyhow::Result<TurnVerdict> {
        let mut ask = format!("Conversation so far:\n{}\n\nThe user's words up to the pause: \"{user_said}\"", conversation(history));
        if q.is_empty() {
            return parse(&self.ask("turn judge", &self.instructions, &ask, 60).await?, &self.fillers, &self.nudges, &self.repairs);
        }
        let vars: String = q.variables.iter().map(|(n, d)| format!("- {n}: {d}\n")).collect();
        let branches: String = q.branches.iter().map(|(n, paths)| format!("- {n}: {}\n", paths.iter().enumerate().map(|(i, p)| format!("{}. {p}", i + 1)).collect::<Vec<_>>().join(" "))).collect();
        ask.push_str(&format!("\nSaid just before, over the assistant: \"{}\"\nThe assistant is doing: {}\nVariables:\n{vars}Condition: {}\nBranches:\n{branches}Waiting for a yes: {}", q.earlier, q.purpose, q.until, q.confirm));
        let text = self.ask("turn judge", &format!("{}{STATE_INSTRUCTIONS}", self.instructions), &ask, 300).await?;
        let mut ruling = parse(&text, &self.fillers, &self.nudges, &self.repairs)?;
        ruling.state = Some(state_answers(&text, q));
        Ok(ruling)
    }

    fn fillers(&self) -> Vec<String> {
        self.fillers.clone()
    }
}

/// System 1's other call: may a cached answer be spoken as it is?
#[async_trait]
impl AnswerCheck for OpenAiJudge {
    async fn fits(&self, history: &ChatPrompt, user_said: &str, question: &str, answer: &str) -> anyhow::Result<bool> {
        let ask = format!(
            "Conversation so far:\n{}\n\nThe user asked: \"{user_said}\"\nPrepared for: \"{question}\"\nPrepared answer: \"{answer}\"",
            conversation(history)
        );
        let text = self.ask("answer check", CHECK_INSTRUCTIONS, &ask, 60).await?;
        let json = json_object(&text).ok_or_else(|| anyhow::anyhow!("answer check returned no JSON: {text:?}"))?;
        #[derive(Deserialize)]
        struct Use {
            #[serde(rename = "use")]
            ok: bool,
        }
        Ok(serde_json::from_str::<Use>(json).map_err(|e| anyhow::anyhow!("answer check returned bad JSON ({e}): {json}"))?.ok)
    }

    async fn resume(&self, history: &ChatPrompt, heard: &str, unspoken: &str, user_said: &str, fillers: &[String]) -> anyhow::Result<Resume> {
        let list: String = fillers.iter().enumerate().map(|(i, f)| format!("{}. {f}\n", i + 1)).collect();
        let ask = format!(
            "Conversation so far:\n{}\n\nThe paused answer — already spoken: \"{heard}\"\nNot yet spoken: \"{unspoken}\"\nThe user's fillers:\n{}\nThe user said during the pause: \"{user_said}\"",
            conversation(history),
            if list.is_empty() { "(none yet)\n".into() } else { list }
        );
        let text = self.ask("resume check", RESUME_INSTRUCTIONS, &ask, 60).await?;
        let json = json_object(&text).ok_or_else(|| anyhow::anyhow!("resume check returned no JSON: {text:?}"))?;
        #[derive(Deserialize)]
        struct Said {
            said: serde_json::Value,
        }
        let said = serde_json::from_str::<Said>(json).map_err(|e| anyhow::anyhow!("resume check returned bad JSON ({e}): {json}"))?.said;
        let choice = said.as_str().map(str::to_string).unwrap_or_else(|| said.to_string());
        Ok(crate::decide::resume_choice(&choice, fillers.len()))
    }
}

/// The outermost `{…}` of a model reply (prose or code fences around it are fine).
fn json_object(text: &str) -> Option<&str> {
    match (text.find('{'), text.rfind('}')) {
        (Some(s), Some(e)) if s < e => Some(&text[s..=e]),
        _ => None,
    }
}

/// Read the JSON verdict, tolerating prose or code fences around it. A filler
/// is kept only for an incomplete turn and only if it is one of `allowed`
/// (returned in its listed spelling, so it matches the pre-voiced audio).
fn parse(text: &str, allowed: &[String], nudges: &[String], repairs: &[String]) -> anyhow::Result<TurnVerdict> {
    let Some(json) = json_object(text) else { anyhow::bail!("turn judge returned no JSON: {text:?}") };
    let r: Ruling = serde_json::from_str(json).map_err(|e| anyhow::anyhow!("turn judge returned bad JSON ({e}): {json}"))?;
    let pick = |choice: Option<String>, list: &[String]| choice.and_then(|f| list.iter().find(|a| a.eq_ignore_ascii_case(f.trim())).cloned());
    let repair = pick(r.repair, repairs);
    let filler = pick(r.filler.filter(|_| !r.complete && repair.is_none()), allowed);
    let nudge = pick(r.nudge.filter(|_| !r.complete), nudges);
    Ok(TurnVerdict { complete: r.complete, filler, repair, nudge, state: None })
}

/// The conversation state's keys of the judge's reply.
fn state_answers(text: &str, q: &Questions) -> Verdict {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Answer {
        mentioned: Vec<String>,
        off_topic: bool,
        until: bool,
        choices: std::collections::BTreeMap<String, usize>,
        confirmed: bool,
    }
    let a: Answer = json_object(text).and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default();
    let choices = q.branches.iter().map(|(name, paths)| (name.clone(), a.choices.get(name).and_then(|i| i.checked_sub(1)).filter(|i| *i < paths.len()))).collect();
    Verdict { mentioned: a.mentioned, off_topic: a.off_topic, until: a.until, choices, confirmed: a.confirmed, failed: false }
}

#[cfg(test)]
mod tests {
    use super::{parse, state_answers};
    use vesper::conversation::Questions;

    #[test]
    fn the_conversation_state_comes_back_with_the_ruling() {
        let q = Questions { branches: vec![("mood".into(), vec!["hurry".into(), "details".into()]), ("other".into(), vec!["a".into()])], ..Default::default() };
        let text = r#"{"complete": true, "mentioned": ["city"], "until": true, "choices": {"mood": 2, "other": 0}, "confirmed": true}"#;
        assert!(parse(text, &[], &[], &[]).unwrap().complete);
        let v = state_answers(text, &q);
        assert_eq!(v.mentioned, ["city"]);
        assert!(v.until && v.confirmed && !v.off_topic);
        assert_eq!((v.choices["mood"], v.choices["other"]), (Some(1), None));
        assert_eq!(state_answers("no json", &q).mentioned, Vec::<String>::new());
    }

    #[test]
    fn parses_fenced_json_and_keeps_only_listed_fillers_for_incomplete_turns() {
        let allowed = ["Mm-hmm.".to_string(), "Go on.".to_string()];
        let v = parse("```json\n{\"complete\": false, \"filler\": \"go on.\"}\n```", &allowed, &[], &[]).unwrap();
        assert!(!v.complete && v.filler.as_deref() == Some("Go on."));
        let v = parse("{\"complete\": true, \"filler\": \"Go on.\"}", &allowed, &[], &[]).unwrap();
        assert!(v.complete && v.filler.is_none(), "no filler once the turn is over");
        let v = parse("{\"complete\": false, \"filler\": \"Tell me more!\"}", &allowed, &[], &[]).unwrap();
        assert!(v.filler.is_none(), "unlisted phrase has no voiced audio");
        assert!(parse("I think they are done", &allowed, &[], &[]).is_err());
        let (nudges, repairs) = (["And then?".to_string()], ["Sorry?".to_string()]);
        let v = parse(r#"{"complete": false, "filler": "Go on.", "repair": "sorry?", "nudge": "And then?"}"#, &allowed, &nudges, &repairs).unwrap();
        assert_eq!((v.repair.as_deref(), v.filler, v.nudge.as_deref()), (Some("Sorry?"), None, Some("And then?")), "mumbling: ask again, no backchannel");
        let v = parse(r#"{"complete": true, "repair": "Pardon?", "nudge": "And then?"}"#, &allowed, &nudges, &repairs).unwrap();
        assert_eq!((v.repair, v.nudge), (None, None), "unlisted repair; no nudge once complete");
    }
}
