//! System 1 over OpenRouter's **decisions** API (`POST /api/alpha/decisions`)
//! — for decision models such as TypeSafe's Jev (`~typesafe/jev-latest`),
//! which pick among named choices (~0.5 s) instead of chatting. Same two
//! jobs as [`crate::OpenAiJudge`]: the turn judge and the answer check.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use vesper::conversation::{Questions, Verdict};
use vesper::error::transient;
use vesper::traits::{AnswerCheck, ChatPrompt, Resume, TurnJudge, TurnVerdict};

use crate::endpoint::{transcript, Endpoint};
use crate::judge::{phrases, JudgeConfig};

const NO_FILLER: &str = "none";
const NO_PATH: &str = "none";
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
    prompts: vesper::traits::JudgePrompts,
    vars: serde_json::Map<String, Value>,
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
            prompts: cfg.prompts.clone(),
            vars: cfg.vars.clone(),
        })
    }

    /// A prompt filled: `call`'s values first (`@said`…), then the variables
    /// and modules. One that doesn't fill goes as written.
    fn fill(&self, template: &str, call: &[(&str, Value)]) -> String {
        vesper::template::render(template, &|n| call.iter().find(|(k, _)| *k == n).map(|(_, v)| v.clone()).or_else(|| self.vars.get(n).cloned())).unwrap_or_else(|_| template.to_string())
    }

    /// One option per phrase, keyed by its place (from 1), meaning `template`
    /// filled with it (`@item`, `@index`), plus `extra` (filled too).
    fn options(&self, phrases: &[String], field: &str, template: &str, extra: &[(&str, &str, &str)]) -> Value {
        let mut criteria: serde_json::Map<String, Value> = phrases.iter().enumerate().map(|(i, p)| ((i + 1).to_string(), self.crit(field, template, &[("item", json!(p)), ("index", json!(i + 1))]))).collect();
        criteria.extend(extra.iter().map(|(k, field, v)| (k.to_string(), self.crit(field, v, &[]))));
        Value::Object(criteria)
    }

    /// What answer `field` means, filled; with its guidance when it has some
    /// (what it doesn't cover, examples), as the flow's options send theirs.
    fn crit(&self, field: &str, text: &str, call: &[(&str, Value)]) -> Value {
        let means = self.fill(text, call);
        let Some(g) = self.prompts.guides.get(field).filter(|g| !g.not.trim().is_empty() || !g.examples.is_empty()) else { return json!(means) };
        let mut c = serde_json::Map::new();
        c.insert("description".into(), json!(means));
        if !g.not.trim().is_empty() {
            c.insert("does not cover".into(), json!(self.fill(&g.not, call)));
        }
        if !g.examples.is_empty() {
            c.insert("examples".into(), json!(g.examples.iter().map(|e| self.fill(e, call)).collect::<Vec<_>>()));
        }
        Value::Object(c)
    }

    /// A call's state from its template: the call so far (`@context`) and its own values.
    fn state(&self, template: &str, history: &ChatPrompt, call: &[(&str, Value)]) -> String {
        let convo = transcript(history);
        let mut all = vec![("context", json!(if convo.is_empty() { "(none)".to_string() } else { convo }))];
        all.extend(call.iter().cloned());
        self.fill(template, &all)
    }

    /// The flow's own typed questions about `state` (text, or text and media parts).
    async fn typed(&self, state: &[vesper::media::Part], questions: &Value) -> anyhow::Result<BTreeMap<String, Value>> {
        let state = if state.iter().all(vesper::media::Part::is_text) { json!(vesper::media::text_of(state)) } else { json!(crate::llm::content_parts(state)) };
        let body = json!({ "model": self.endpoint.model, "state": state, "questions": questions });
        let raw = self.endpoint.call(vesper::trace::Task::Judge, "flow question", self.path).json(&body)?.send().await?;
        let resp: TypedAnswers = serde_json::from_slice(&raw).map_err(|e| transient(anyhow::anyhow!("flow question: bad response: {e}")))?;
        Ok(resp.answers)
    }

    /// Which of the user's `fillers` (their words) `clip` (a WAV) says, by
    /// ear. `None`: no filler. Needs a model that hears (e.g.
    /// `cloudflare/clef-omni`).
    pub async fn filler_by_sound(&self, clip: &[u8], fillers: &[String]) -> anyhow::Result<Option<usize>> {
        let p = &self.prompts;
        let listed = fillers.iter().map(|w| format!("- {w}")).collect::<Vec<_>>().join("\n");
        let questions = json!({ "sound": choice(&self.fill(&p.sound, &[]), self.options(fillers, "sound_option", &p.sound_option, &[(NO_FILLER, "sound_none", &p.sound_none)])) });
        // The audio as a part of the state: a top-level `audio` list is not heard over OpenRouter.
        let state = [vesper::media::Part::Text(self.fill(&p.sound_state, &[("fillers", json!(listed))])), vesper::media::Part::Audio(clip.to_vec())];
        let body = json!({ "model": self.endpoint.model, "state": crate::llm::content_parts(&state), "questions": questions });
        let raw = self.endpoint.call(vesper::trace::Task::Judge, "filler by sound", self.path).json(&body)?.send().await?;
        let resp: Decisions = serde_json::from_slice(&raw).map_err(|e| transient(anyhow::anyhow!("filler by sound: bad response: {e}")))?;
        Ok(resp.answers.get("sound").and_then(|a| a.choice.trim().parse::<usize>().ok()).and_then(|i| i.checked_sub(1)).filter(|i| *i < fillers.len()))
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
struct TypedAnswers {
    answers: BTreeMap<String, Value>,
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
    Ok(TurnVerdict { complete, filler, repair, nudge, state: None })
}

/// The conversation state's questions, asked with the turn judge's.
fn state_questions(q: &Questions, questions: &mut Value) {
    let yes_no = |ask: String| choice(&ask, json!({ "yes": "yes", "no": "no" }));
    for (name, description) in &q.variables {
        questions[format!("var_{name}")] = yes_no(format!("Do the user's latest words speak about this very value: state it, change it, refuse to give it, or say they do not know it? No if they speak about anything else. {name}: {description}"));
    }
    if !q.until.is_empty() {
        questions["until"] = yes_no(format!("Going by the conversation so far, does this hold? {}", q.until));
    }
    for (name, paths) in &q.branches {
        let mut options: serde_json::Map<String, Value> = paths.iter().enumerate().map(|(i, p)| ((i + 1).to_string(), json!(p))).collect();
        options.insert(NO_PATH.into(), json!("none of these fits"));
        questions[format!("branch_{name}")] = choice("Going by the conversation so far, which of these holds?", Value::Object(options));
    }
    if !q.purpose.is_empty() {
        questions["off_topic"] = yes_no(format!("Did the user clearly change the subject to something that has nothing to do with this call? Greetings, small talk, acknowledgements, thanks, goodbyes, hesitation and questions about the call are not that: answer no to those, and when unsure. The assistant is doing: {}", q.purpose));
    }
    if !q.confirm.is_empty() {
        questions["confirmed"] = yes_no(format!("Did the user clearly say yes, that is right, to this, with nothing to change? {}", q.confirm));
    }
}

fn state_answers(q: &Questions, answers: &BTreeMap<String, String>) -> Verdict {
    let yes = |key: String| answers.get(&key).is_some_and(|a| a == "yes");
    Verdict {
        mentioned: q.variables.iter().filter(|(n, _)| yes(format!("var_{n}"))).map(|(n, _)| n.clone()).collect(),
        off_topic: yes("off_topic".into()),
        until: yes("until".into()),
        choices: q.branches.iter().map(|(name, paths)| (name.clone(), answers.get(&format!("branch_{name}")).and_then(|a| a.parse::<usize>().ok()).and_then(|i| i.checked_sub(1)).filter(|i| *i < paths.len()))).collect(),
        confirmed: yes("confirmed".into()),
        failed: false,
    }
}

#[async_trait]
impl TurnJudge for DecisionJudge {
    async fn ask(&self, state: &[vesper::media::Part], questions: &Value) -> anyhow::Result<BTreeMap<String, Value>> {
        self.typed(state, questions).await
    }

    async fn judge(&self, history: &ChatPrompt, user_said: &str) -> anyhow::Result<TurnVerdict> {
        self.judge_with(history, user_said, &Questions::default()).await
    }

    async fn judge_with(&self, history: &ChatPrompt, user_said: &str, q: &Questions) -> anyhow::Result<TurnVerdict> {
        let p = &self.prompts;
        let f = |t: &str| self.fill(t, &[]);
        let mut questions = json!({ "complete": choice(&f(&p.complete), json!({ "yes": self.crit("complete_yes", &p.complete_yes, &[]), "no": self.crit("complete_no", &p.complete_no, &[]) })) });
        if !self.fillers.is_empty() {
            questions["filler"] = choice(&f(&p.filler), self.options(&self.fillers, "filler_option", &p.filler_option, &[(NO_FILLER, "filler_none", &p.filler_none)]));
        }
        if !self.repairs.is_empty() {
            questions["repair"] = choice(&f(&p.repair), self.options(&self.repairs, "repair_option", &p.repair_option, &[(PASS, "repair_pass", &p.repair_pass)]));
        }
        if !self.nudges.is_empty() {
            questions["nudge"] = choice(&f(&p.nudge), self.options(&self.nudges, "nudge_option", &p.nudge_option, &[]));
        }
        state_questions(q, &mut questions);
        let state = self.state(&p.turn_state, history, &[("said", json!(user_said)), ("earlier", json!(q.earlier))]);
        let answers = self.decide("turn judge", state, questions).await?;
        let mut ruling = verdict(&answers, self)?;
        ruling.state = (!q.is_empty()).then(|| state_answers(q, &answers));
        Ok(ruling)
    }

    fn fillers(&self) -> Vec<String> {
        self.fillers.clone()
    }
}

#[async_trait]
impl AnswerCheck for DecisionJudge {
    async fn fits(&self, history: &ChatPrompt, user_said: &str, question: &str, answer: &str) -> anyhow::Result<bool> {
        let p = &self.prompts;
        let f = |t: &str| self.fill(t, &[]);
        let questions = json!({ "use": choice(&f(&p.answer_check), json!({ "yes": self.crit("answer_check_yes", &p.answer_check_yes, &[]), "no": self.crit("answer_check_no", &p.answer_check_no, &[]) })) });
        let state = self.state(&p.answer_state, history, &[("said", json!(user_said)), ("question", json!(question)), ("answer", json!(answer))]);
        Ok(self.decide("answer check", state, questions).await?.get("use").is_some_and(|c| c == "yes"))
    }

    async fn resume(&self, history: &ChatPrompt, heard: &str, unspoken: &str, user_said: &str, fillers: &[String]) -> anyhow::Result<Resume> {
        let p = &self.prompts;
        let criteria = self.options(fillers, "resume_option", &p.resume_option, &[("new", "resume_new", &p.resume_new), ("continue", "resume_continue", &p.resume_continue), ("answer", "resume_answer", &p.resume_answer)]);
        let questions = json!({ "said": choice(&self.fill(&p.resume, &[]), criteria) });
        let state = self.state(&p.resume_state, history, &[("heard", json!(heard)), ("unspoken", json!(unspoken)), ("said", json!(user_said))]);
        let answers = self.decide("resume check", state, questions).await?;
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
    fn the_conversation_state_is_asked_and_answered_in_the_same_call() {
        let q = Questions { purpose: "selling".into(), variables: vec![("budget".into(), "money".into()), ("city".into(), "where".into())], until: "agreed".into(), branches: vec![("mood".into(), vec!["hurry".into(), "details".into()]), ("other".into(), vec!["a".into()])], confirm: "pro at 5?".into(), earlier: String::new() };
        let mut asked = json!({ "complete": {} });
        state_questions(&q, &mut asked);
        for key in ["complete", "var_budget", "var_city", "until", "branch_mood", "branch_other", "off_topic", "confirmed"] {
            assert!(asked.get(key).is_some(), "{key}");
        }
        assert_eq!(asked["branch_mood"]["criteria"]["2"], "details");
        let answers: BTreeMap<String, String> = [("var_city", "yes"), ("var_budget", "no"), ("until", "yes"), ("branch_mood", "2"), ("branch_other", NO_PATH), ("off_topic", "no"), ("confirmed", "yes")].map(|(k, v)| (k.to_string(), v.to_string())).into();
        let v = state_answers(&q, &answers);
        assert_eq!(v.mentioned, ["city"]);
        assert!(v.until && v.confirmed && !v.off_topic && !v.failed);
        assert_eq!((v.choices["mood"], v.choices["other"]), (Some(1), None));
    }

    #[test]
    fn choices_map_to_a_verdict() {
        let mut j = DecisionJudge {
            endpoint: Endpoint::new("t", "http://x", "k", "m", vesper_http::Http::untraced().unwrap()).unwrap(),
            path: "decisions",
            fillers: vec!["Go on.".into()],
            nudges: vec!["And then?".into()],
            repairs: vec!["Sorry?".into()],
            prompts: Default::default(),
            vars: [("shop".to_string(), json!("Beans"))].into_iter().collect(),
        };
        let answers = |kv: &[(&str, &str)]| kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();
        let v = verdict(&answers(&[("complete", "no"), ("filler", "1"), ("repair", PASS), ("nudge", "1")]), &j).unwrap();
        assert_eq!(v, TurnVerdict { state: None, complete: false, filler: Some("Go on.".into()), repair: None, nudge: Some("And then?".into()) });
        let v = verdict(&answers(&[("complete", "yes"), ("filler", "1"), ("repair", PASS), ("nudge", "1")]), &j).unwrap();
        assert_eq!(v, TurnVerdict { state: None, complete: true, ..TurnVerdict::default() }, "no filler or nudge once the turn is over");
        let v = verdict(&answers(&[("complete", "no"), ("filler", "1"), ("repair", "1")]), &j).unwrap();
        assert_eq!((v.repair.as_deref(), v.filler), (Some("Sorry?"), None), "mumbling: ask again, no backchannel");
        assert_eq!(verdict(&answers(&[("complete", "no"), ("filler", NO_FILLER)]), &j).unwrap().filler, None);
        assert_eq!(verdict(&answers(&[("complete", "no"), ("filler", "2"), ("nudge", "0")]), &j).unwrap(), TurnVerdict::default(), "unknown ids are ignored");
        assert_eq!(j.options(&j.fillers, "filler_option", &j.prompts.filler_option, &[(NO_FILLER, "filler_none", "x")]), json!({ "1": "if you prefer saying \"Go on.\"", "none": "x" }));
        j.prompts.guides.insert("filler_none".into(), vesper::traits::OptionGuide { not: "a question".into(), examples: vec!["um".into()] });
        assert_eq!(j.options(&[], "filler_option", "", &[(NO_FILLER, "filler_none", "x")]), json!({ "none": { "description": "x", "does not cover": "a question", "examples": ["um"] } }), "an answer's guidance goes with it");
        // The state is a template: the call so far, its own values, the user's variables.
        let history = ChatPrompt::single("sys", "hi");
        let s = j.state(&j.prompts.turn_state, &history, &[("said", json!("book a table")), ("earlier", json!(""))]);
        assert!(s.contains("Conversation so far:\nUser: hi") || s.contains("hi"), "{s}");
        assert!(s.ends_with("The user's words up to a pause: \"book a table\"") && !s.contains("Said just before"), "{s}");
        let s = j.state(&j.prompts.turn_state, &history, &[("said", json!("x")), ("earlier", json!("wait"))]);
        assert!(s.contains("Said just before, over the assistant: \"wait\"\nThe user's"), "{s}");
        assert_eq!(j.fill("At @shop, @missing stays.", &[]), "At Beans, @missing stays.");
        assert!(verdict(&answers(&[("complete", "maybe")]), &j).is_err());
    }
}
