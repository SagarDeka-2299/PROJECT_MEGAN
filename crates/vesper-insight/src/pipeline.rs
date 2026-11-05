//! A finished call, analysed: the numbers, the caller's mood line by line
//! (System 1), the analysis (System 2), and the measured quality — then saved.

use serde::{Deserialize, Serialize};

use crate::affect::{self, AffectSummary, TurnAffect};
use crate::analysis::{self, CallAnalysis};
use crate::brain::Brains;
use crate::metrics::{CallInputs, CallMetrics, Quality};
use crate::store::Store;

/// One call's analysis, before it is saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Analyzed {
    pub metrics: CallMetrics,
    pub quality: Quality,
    pub mood: AffectSummary,
    pub affect: Vec<TurnAffect>,
    pub analysis: CallAnalysis,
}

/// Analyse `inputs` with whatever models `brains` has (none: numbers and the lexicon).
pub async fn analyze(inputs: &CallInputs, brains: &Brains) -> Analyzed {
    let metrics = CallMetrics::compute(inputs);
    let affect = affect::rate(&inputs.record, brains).await;
    let mood = affect::summarize(&affect);
    let analysis = analysis::analyze(&inputs.record, &metrics, &affect, &mood, brains.deep().map(|b| b.as_ref())).await;
    let quality = Quality::measure(&metrics, mood.end);
    Analyzed { metrics, quality, mood, affect, analysis }
}

impl Analyzed {
    /// Save it (replacing an earlier analysis of the same call).
    pub fn save(&self, store: &Store) -> anyhow::Result<()> {
        store.save_call(&self.metrics, &self.quality, &self.mood, &self.affect, &self.analysis)
    }

    /// A short line for logs and job results.
    pub fn headline(&self) -> serde_json::Value {
        serde_json::json!({
            "call_id": self.metrics.call_id,
            "quality": self.quality.score,
            "judged_quality": self.analysis.quality,
            "sentiment": self.mood.average,
            "emotion": self.mood.dominant_emotion,
            "outcome": self.analysis.outcome,
            "issues": self.analysis.issues.len(),
            "model": self.analysis.model,
        })
    }
}
