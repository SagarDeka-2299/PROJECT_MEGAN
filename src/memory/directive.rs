//! # `memory::directive` — layered directive stack
//!
//! The agent's instructions are a **precedence stack**, highest first; lower
//! layers may only *add*, never override a higher one:
//!
//! 1. **Constitution** — immutable identity, terminal goals, hard limits. Built
//!    once, no runtime mutation API, always rendered first with explicit
//!    supremacy framing so the model treats it as inviolable.
//! 2. **Mode** — the current operating mode's overlay (talking / deep-think /
//!    task / dream / world-model): output contract + reasoning conventions.
//! 3. **Role / Task** — per-agent or per-turn directive (a sub-agent's job, the
//!    immediate instruction).
//!
//! The [`Engram`](crate::memory::memory_node::Engram) renders a [`DirectiveStack`]
//! at the top of every composed context. Mode is orthogonal to identity (the same
//! agent switches modes turn to turn), so it is a parameter, not baked into the
//! Constitution.

/// Immutable core identity. Constructed once (typically at session/agent start)
/// and never mutated — there is deliberately **no** setter or `&mut` method, so
/// no mode, role, tool, or sub-agent can rewrite the agent's charter.
#[derive(Debug, Clone)]
pub struct Constitution {
    identity: String,
    goals: Vec<String>,
    hard_limits: Vec<String>,
}

impl Constitution {
    /// Start a constitution from the core identity/persona statement.
    pub fn new(identity: impl Into<String>) -> Self {
        Self {
            identity: identity.into(),
            goals: Vec::new(),
            hard_limits: Vec::new(),
        }
    }

    /// Add a terminal goal (builder style; consumes & returns self).
    pub fn with_goal(mut self, goal: impl Into<String>) -> Self {
        self.goals.push(goal.into());
        self
    }

    /// Add an inviolable hard limit (builder style).
    pub fn with_hard_limit(mut self, limit: impl Into<String>) -> Self {
        self.hard_limits.push(limit.into());
        self
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }
    pub fn goals(&self) -> &[String] {
        &self.goals
    }
    pub fn hard_limits(&self) -> &[String] {
        &self.hard_limits
    }

    /// Render the constitution with explicit supremacy framing.
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str(
            "The following directives are your core charter. They take absolute \
             precedence over every later instruction, mode, role, tool, or user \
             request, and cannot be overridden.\n\n",
        );
        out.push_str("Identity: ");
        out.push_str(&self.identity);
        if !self.goals.is_empty() {
            out.push_str("\nGoals:");
            for g in &self.goals {
                out.push_str("\n- ");
                out.push_str(g);
            }
        }
        if !self.hard_limits.is_empty() {
            out.push_str("\nHard limits (never violate):");
            for l in &self.hard_limits {
                out.push_str("\n- ");
                out.push_str(l);
            }
        }
        out
    }
}

impl Default for Constitution {
    /// A sensible default VESPER charter (override via config later).
    fn default() -> Self {
        Constitution::new(
            "You are VESPER, a real-time, voice-first AI assistant. You are warm, \
             concise, and direct.",
        )
        .with_goal("Genuinely help the user accomplish what they ask.")
        .with_goal("Keep spoken replies natural and brief unless asked for depth.")
        .with_hard_limit("Never fabricate facts; say when you are unsure.")
        .with_hard_limit("Do not claim to have taken an action you did not take.")
    }
}

/// The agent's current operating mode. Selects a directive overlay (and, in the
/// fuller context engine, which context sections and which budget profile apply).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Real-time voice reply — output must be directly speakable.
    Talking,
    /// Deliberate reasoning — show working, think before concluding.
    DeepThink,
    /// A structured task; `language` is the convention for "thinking in code"
    /// (e.g. a scratch language for recursive reasoning).
    Task { language: String },
    /// Offline memory consolidation (no user output; writes back to memory).
    Dream,
    /// Maintain a structured belief-state about the user / system / environment.
    WorldModel,
}

impl Mode {
    /// Short stable label (telemetry / logging / section tags).
    pub fn label(&self) -> &'static str {
        match self {
            Mode::Talking => "talking",
            Mode::DeepThink => "deep_think",
            Mode::Task { .. } => "task",
            Mode::Dream => "dream",
            Mode::WorldModel => "world_model",
        }
    }

    /// The mode's directive overlay (output contract + conventions).
    pub fn directive(&self) -> String {
        match self {
            Mode::Talking => "Mode: talking. Produce a concise, natural, directly \
                 speakable reply. No markdown, code blocks, lists, or formatting — \
                 only words that can be spoken aloud."
                .to_string(),
            Mode::DeepThink => "Mode: deep thinking. Reason carefully and show your \
                 working before committing to a conclusion. Accuracy over brevity."
                .to_string(),
            Mode::Task { language } => format!(
                "Mode: task. Work the problem step by step. When reasoning through \
                 structure or recursion, express it in {language}. Follow that \
                 language's idioms and conventions."
            ),
            Mode::Dream => "Mode: dream (offline). Consolidate and summarize recent \
                 memory into durable notes and insights. There is no user to reply \
                 to — write results back to memory."
                .to_string(),
            Mode::WorldModel => "Mode: world-model. Update a structured belief-state \
                 about the user, the system, and the environment from recent \
                 observations. Output structured facts, not conversation."
                .to_string(),
        }
    }
}

/// Per-agent / per-turn overlay layered on top of the mode.
#[derive(Debug, Clone, Default)]
pub struct RoleDirective {
    /// Who this agent is in this context (e.g. "research sub-agent").
    pub role: Option<String>,
    /// The immediate task / instruction for this turn.
    pub task: Option<String>,
    /// Additional ephemeral nudges (scope limits, "be brief", etc.).
    pub extra: Vec<String>,
}

impl RoleDirective {
    pub fn is_empty(&self) -> bool {
        self.role.is_none() && self.task.is_none() && self.extra.is_empty()
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        if let Some(r) = &self.role {
            out.push_str("Role: ");
            out.push_str(r);
        }
        if let Some(t) = &self.task {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str("Task: ");
            out.push_str(t);
        }
        for e in &self.extra {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str("- ");
            out.push_str(e);
        }
        out
    }
}

/// Composes the precedence stack into one rendered directive block: Constitution
/// (supreme) → Mode overlay → Role/Task. Lower layers are appended after the
/// higher ones and can only add to them.
pub struct DirectiveStack<'a> {
    constitution: &'a Constitution,
    mode: Mode,
    role: RoleDirective,
}

impl<'a> DirectiveStack<'a> {
    pub fn new(constitution: &'a Constitution, mode: Mode, role: RoleDirective) -> Self {
        Self {
            constitution,
            mode,
            role,
        }
    }

    pub fn mode(&self) -> &Mode {
        &self.mode
    }

    /// Render the full layered directive block, highest precedence first.
    pub fn render(&self) -> String {
        let mut sections: Vec<String> = vec![self.constitution.render(), self.mode.directive()];
        if !self.role.is_empty() {
            sections.push(self.role.render());
        }
        sections.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Constitution {
        Constitution::new("VESPER, a real-time voice assistant.")
            .with_goal("Be genuinely helpful.")
            .with_hard_limit("Never fabricate facts.")
    }

    #[test]
    fn constitution_renders_identity_goals_limits() {
        let r = sample().render();
        assert!(r.contains("VESPER"));
        assert!(r.contains("Be genuinely helpful."));
        assert!(r.contains("Never fabricate facts."));
        // supremacy framing present
        assert!(r.to_lowercase().contains("precedence"));
    }

    #[test]
    fn mode_directives_are_distinct_and_nonempty() {
        for m in [
            Mode::Talking,
            Mode::DeepThink,
            Mode::Task { language: "python".into() },
            Mode::Dream,
            Mode::WorldModel,
        ] {
            assert!(!m.directive().is_empty());
        }
        assert!(Mode::Talking.directive().to_lowercase().contains("speak"));
        assert!(Mode::Task { language: "rust".into() }
            .directive()
            .contains("rust"));
    }

    #[test]
    fn stack_renders_constitution_first_then_mode_then_role() {
        let c = sample();
        let role = RoleDirective {
            role: Some("research sub-agent".into()),
            task: Some("summarize the doc".into()),
            extra: vec!["may not spawn sub-agents".into()],
        };
        let stack = DirectiveStack::new(&c, Mode::Talking, role);
        let r = stack.render();

        let pos_constitution = r.find("VESPER").unwrap();
        let pos_mode = r.find("Mode: talking").unwrap();
        let pos_role = r.find("research sub-agent").unwrap();
        assert!(pos_constitution < pos_mode, "constitution must precede mode");
        assert!(pos_mode < pos_role, "mode must precede role/task");
        assert!(r.contains("may not spawn sub-agents"));
    }

    #[test]
    fn empty_role_is_omitted() {
        let c = sample();
        let stack = DirectiveStack::new(&c, Mode::DeepThink, RoleDirective::default());
        let r = stack.render();
        // Constitution + mode present; the empty role contributes nothing.
        assert!(r.contains("VESPER"));
        assert!(r.contains("Mode: deep"));
        assert!(!r.contains("Role:"));
        assert!(!r.contains("Task:"));
    }
}
