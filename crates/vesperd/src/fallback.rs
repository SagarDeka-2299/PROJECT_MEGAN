//! System 1 with fallbacks: each model tried in turn until one answers.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use vesper::conversation::{Questions, Verdict};
use vesper::media::Part;
use vesper::traits::{AnswerCheck, ChatPrompt, Resume, TurnJudge, TurnVerdict};

/// The model, then its fallbacks.
pub struct Judges(pub Vec<(Arc<dyn TurnJudge>, Arc<dyn AnswerCheck>)>);

/// The first answer of `f` over the chain; the last error if none answers.
macro_rules! first {
    ($chain:expr, |$j:ident| $call:expr) => {{
        let mut last = anyhow::anyhow!("no System 1 model");
        for (i, $j) in $chain.iter().enumerate() {
            match $call.await {
                Ok(v) => return Ok(v),
                Err(e) => {
                    if i + 1 < $chain.len() {
                        tracing::warn!(target: "vesperd", "System 1: {e:#} — trying its fallback");
                    }
                    last = e;
                }
            }
        }
        Err(last)
    }};
}

#[async_trait]
impl TurnJudge for Judges {
    async fn judge(&self, history: &ChatPrompt, user_said: &str) -> anyhow::Result<TurnVerdict> {
        first!(self.0, |j| j.0.judge(history, user_said))
    }

    async fn ask(&self, state: &[Part], questions: &serde_json::Value) -> anyhow::Result<BTreeMap<String, serde_json::Value>> {
        first!(self.0, |j| j.0.ask(state, questions))
    }

    async fn judge_with(&self, history: &ChatPrompt, user_said: &str, questions: &Questions) -> anyhow::Result<TurnVerdict> {
        first!(self.0, |j| j.0.judge_with(history, user_said, questions))
    }

    fn fillers(&self) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for f in self.0.iter().flat_map(|j| j.0.fillers()) {
            if !all.contains(&f) {
                all.push(f);
            }
        }
        all
    }
}

#[async_trait]
impl AnswerCheck for Judges {
    async fn fits(&self, history: &ChatPrompt, user_said: &str, question: &str, answer: &str) -> anyhow::Result<bool> {
        first!(self.0, |j| j.1.fits(history, user_said, question, answer))
    }

    async fn resume(&self, history: &ChatPrompt, heard: &str, unspoken: &str, user_said: &str, fillers: &[String]) -> anyhow::Result<Resume> {
        first!(self.0, |j| j.1.resume(history, heard, unspoken, user_said, fillers))
    }

    async fn inspect(&self, history: &ChatPrompt, user_said: &str, questions: &Questions) -> anyhow::Result<Verdict> {
        first!(self.0, |j| j.1.inspect(history, user_said, questions))
    }
}

/// Each answer check on its own models: a saved answer (`fits`), a paused
/// answer (`resume`), and the rest as at each pause.
pub struct Split {
    pub fits: Arc<dyn AnswerCheck>,
    pub resume: Arc<dyn AnswerCheck>,
    pub rest: Arc<dyn AnswerCheck>,
}

#[async_trait]
impl AnswerCheck for Split {
    async fn fits(&self, history: &ChatPrompt, user_said: &str, question: &str, answer: &str) -> anyhow::Result<bool> {
        self.fits.fits(history, user_said, question, answer).await
    }

    async fn resume(&self, history: &ChatPrompt, heard: &str, unspoken: &str, user_said: &str, fillers: &[String]) -> anyhow::Result<Resume> {
        self.resume.resume(history, heard, unspoken, user_said, fillers).await
    }

    async fn inspect(&self, history: &ChatPrompt, user_said: &str, questions: &Questions) -> anyhow::Result<Verdict> {
        self.rest.inspect(history, user_said, questions).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Down;
    struct Up;

    #[async_trait]
    impl TurnJudge for Down {
        async fn judge(&self, _: &ChatPrompt, _: &str) -> anyhow::Result<TurnVerdict> {
            anyhow::bail!("down")
        }
    }
    #[async_trait]
    impl AnswerCheck for Down {
        async fn fits(&self, _: &ChatPrompt, _: &str, _: &str, _: &str) -> anyhow::Result<bool> {
            anyhow::bail!("down")
        }
        async fn resume(&self, _: &ChatPrompt, _: &str, _: &str, _: &str, _: &[String]) -> anyhow::Result<Resume> {
            anyhow::bail!("down")
        }
    }
    #[async_trait]
    impl TurnJudge for Up {
        async fn judge(&self, _: &ChatPrompt, _: &str) -> anyhow::Result<TurnVerdict> {
            Ok(TurnVerdict { complete: true, ..Default::default() })
        }
    }
    #[async_trait]
    impl AnswerCheck for Up {
        async fn fits(&self, _: &ChatPrompt, _: &str, _: &str, _: &str) -> anyhow::Result<bool> {
            Ok(true)
        }
        async fn resume(&self, _: &ChatPrompt, _: &str, _: &str, _: &str, _: &[String]) -> anyhow::Result<Resume> {
            anyhow::bail!("unused")
        }
    }

    #[tokio::test]
    async fn the_fallback_answers_when_the_model_fails() {
        let chain = Judges(vec![(Arc::new(Down), Arc::new(Down)), (Arc::new(Up), Arc::new(Up))]);
        let p = ChatPrompt::single("s", "u");
        assert!(chain.judge(&p, "hi").await.unwrap().complete);
        assert!(chain.fits(&p, "a", "b", "c").await.unwrap());
        let only_down = Judges(vec![(Arc::new(Down), Arc::new(Down))]);
        assert_eq!(only_down.judge(&p, "hi").await.unwrap_err().to_string(), "down");
        // A saved answer on its own model, the rest as before.
        let split = Split { fits: Arc::new(Up), resume: Arc::new(Down), rest: Arc::new(Down) };
        assert!(split.fits(&p, "a", "b", "c").await.unwrap());
        assert!(split.resume(&p, "", "", "", &[]).await.is_err());
    }
}
