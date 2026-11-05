//! # `conversation` — a call driven towards a goal, as a graph
//!
//! A [`ConversationDef`] names typed variables and these elements:
//!
//! - **Node**: talks to the user over several turns, then goes to its one `next`
//!   once what it `collects` is in and its fuzzy `until` has held. It may
//!   `confirm`: no leaving until the values are read aloud and the user says yes.
//! - **Branch**: picks one way on, with no turn of its own: `concrete` (the first
//!   `if` that holds) or `fuzzy` (system 1 picks one). `else` is required.
//! - **Fork**: silent work in parallel (tools, LLM prompts). It cannot talk: the
//!   agent has one voice.
//! - **Gather**: waits for its fork, then combines the results with an LLM prompt
//!   or a calculation; on to `next`, or `on_error`.
//!
//! Four nodes are mandatory: [`ACKNOWLEDGE`] (where a call starts), [`OFF_TOPIC`]
//! (an interrupt outside the graph: one reply, then back), [`ON_FAILURE`] and
//! [`ON_SUCCESS`] (both end the call). System 1 only recognises, in the turn
//! judge's one call; the LLM extracts values, through one tool each (`set_<name>`).
//!
//! Every step goes in an append-only journal, with the variables it read. When a
//! value changes the journal is replayed: steps that read other things, or that
//! come out the same, stand; at the first that flips the call goes back there and
//! forward again, through everything that still holds.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::context::source::expand;
use crate::events::{Events, SessionEvent};
use crate::traits::{LocalTools, ToolOutcome};

pub const ACKNOWLEDGE: &str = "acknowledge";
pub const OFF_TOPIC: &str = "off_topic";
pub const ON_FAILURE: &str = "on_failure";
pub const ON_SUCCESS: &str = "on_success";

/// Goings back allowed in one call, before it counts as failed.
const MAX_REWINDS: u32 = 5;

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConversationDef {
    pub enabled: bool,
    /// User turns allowed in the whole call (0: no limit).
    pub call_turn_budget: u32,
    pub variables: Vec<VariableDef>,
    pub nodes: Vec<NodeDef>,
    pub branches: Vec<BranchDef>,
    pub forks: Vec<ForkDef>,
    pub gathers: Vec<GatherDef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VarKind {
    #[default]
    String,
    Number,
    Label,
    List,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VariableDef {
    pub name: String,
    pub kind: VarKind,
    /// What it means: the LLM and system 1 go by this.
    pub description: String,
    /// The allowed values of a `label`.
    pub labels: Vec<String>,
    /// Refused: the agent warns once, and a later refusal ends the call. Not
    /// required: it is saved as refused or unknown, and the call goes on.
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodeDef {
    pub name: String,
    /// What the LLM does here (more freedom)…
    pub instruction: String,
    /// …or the exact reply, no LLM call (`@name`: a variable's value, also
    /// `@current_state` and `@turns_left`).
    pub say: String,
    /// User turns allowed here before `on_failure` (0: no limit).
    pub turn_budget: u32,
    /// The variables it gets from the user.
    pub collects: Vec<String>,
    /// And what must hold, in words, judged by system 1. With neither, the node
    /// is left at the user's next turn.
    pub until: String,
    /// Variables `until` rests on: it is asked again when they change.
    pub until_reads: Vec<String>,
    /// No leaving until the values are read aloud and the user says yes.
    pub confirm: bool,
    /// The read-back (`@name` as in `say`; empty: the names and their values).
    pub confirm_say: String,
    /// Reaching this node cannot be undone: no going back to before it.
    pub irreversible: bool,
    pub next: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BranchKind {
    #[default]
    Concrete,
    Fuzzy,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BranchDef {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: BranchKind,
    pub paths: Vec<PathDef>,
    #[serde(rename = "else")]
    pub otherwise: String,
    /// `fuzzy`: the variables its choice rests on (asked again when they change).
    pub reads: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PathDef {
    /// `concrete`: `name` (it is set, or not required and refused), or `name op
    /// value` with `==` `!=` `>=` `<=` `>` `<`, joined by ` and `. `fuzzy`: in words.
    #[serde(rename = "if")]
    pub condition: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ForkDef {
    pub name: String,
    /// Said while the work runs (empty: nothing).
    pub say: String,
    /// The work does something that cannot be undone: it never runs twice.
    pub irreversible: bool,
    pub work: Vec<WorkDef>,
    pub gather: String,
}

/// One piece of silent work: a tool, or an LLM prompt. Writes one variable.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkDef {
    pub writes: String,
    pub tool: String,
    /// The tool's arguments: JSON, with `@name`.
    pub args: String,
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct GatherDef {
    pub name: String,
    /// All the inputs in one LLM prompt, with `@name`…
    pub prompt: String,
    /// …or a calculation: `+ - * /` and brackets over `@name` and numbers.
    pub calc: String,
    pub writes: String,
    /// For the whole of its fork's work (0: 10 s).
    pub timeout_ms: u64,
    pub next: String,
    pub on_error: String,
}

#[derive(Clone, Copy)]
enum Step<'a> {
    Node(&'a NodeDef),
    Branch(&'a BranchDef),
    Fork(&'a ForkDef),
    Gather(&'a GatherDef),
}

const OPS: [&str; 6] = [">=", "<=", "==", "!=", ">", "<"];

fn parts(when: &str) -> (&str, Option<(&str, &str)>) {
    match OPS.iter().filter_map(|op| when.find(op).map(|at| (at, *op))).min_by_key(|(at, op)| (*at, std::cmp::Reverse(op.len()))) {
        Some((at, op)) => (when[..at].trim(), Some((op, when[at + op.len()..].trim().trim_matches(['"', '\''])))),
        None => (when.trim(), None),
    }
}

fn conditions(all: &str) -> impl Iterator<Item = &str> {
    all.split(" and ").map(str::trim)
}

/// The `@name`s in a template.
fn mentioned_in(template: &str) -> Vec<String> {
    template.split('@').skip(1).map(|t| t.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect()).filter(|n: &String| !n.is_empty()).collect()
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 50 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl NodeDef {
    fn reads(&self) -> impl Iterator<Item = String> + '_ {
        self.collects.iter().chain(&self.until_reads).cloned()
    }
}

impl BranchDef {
    fn reads(&self) -> Vec<String> {
        match self.kind {
            BranchKind::Fuzzy => self.reads.clone(),
            BranchKind::Concrete => self.paths.iter().flat_map(|p| conditions(&p.condition)).map(|c| parts(c).0.to_string()).collect(),
        }
    }
}

impl WorkDef {
    fn reads(&self) -> Vec<String> {
        [mentioned_in(&self.args), mentioned_in(&self.prompt)].concat()
    }
}

impl GatherDef {
    fn reads(&self) -> Vec<String> {
        [mentioned_in(&self.prompt), mentioned_in(&self.calc)].concat()
    }
}

impl ConversationDef {
    fn step(&self, name: &str) -> Option<Step<'_>> {
        self.nodes.iter().find(|n| n.name == name).map(Step::Node)
            .or_else(|| self.branches.iter().find(|b| b.name == name).map(Step::Branch))
            .or_else(|| self.forks.iter().find(|f| f.name == name).map(Step::Fork))
            .or_else(|| self.gathers.iter().find(|g| g.name == name).map(Step::Gather))
    }

    fn after(&self, name: &str) -> Vec<&str> {
        match self.step(name) {
            Some(Step::Node(n)) => vec![n.next.as_str()],
            Some(Step::Branch(b)) => b.paths.iter().map(|p| p.to.as_str()).chain([b.otherwise.as_str()]).collect(),
            Some(Step::Fork(f)) => vec![f.gather.as_str()],
            Some(Step::Gather(g)) => vec![g.next.as_str(), g.on_error.as_str()],
            None => Vec::new(),
        }
        .into_iter()
        .filter(|n| !n.is_empty())
        .collect()
    }

    fn reads_of(&self, name: &str) -> Vec<String> {
        match self.step(name) {
            Some(Step::Node(n)) => n.reads().collect(),
            Some(Step::Branch(b)) => b.reads(),
            Some(Step::Fork(f)) => f.work.iter().flat_map(WorkDef::reads).collect(),
            Some(Step::Gather(g)) => g.reads(),
            None => Vec::new(),
        }
    }

    /// Written by work, not said by the user.
    fn computed(&self, name: &str) -> bool {
        self.forks.iter().flat_map(|f| &f.work).any(|w| w.writes == name) || self.gathers.iter().any(|g| g.writes == name)
    }

    fn names(&self) -> Vec<&str> {
        let nodes = self.nodes.iter().map(|n| n.name.as_str());
        let branches = self.branches.iter().map(|b| b.name.as_str());
        let forks = self.forks.iter().map(|f| f.name.as_str());
        nodes.chain(branches).chain(forks).chain(self.gathers.iter().map(|g| g.name.as_str())).collect()
    }

    /// The tools its forks call, for the application to check.
    pub fn tools(&self) -> impl Iterator<Item = &str> {
        self.forks.iter().flat_map(|f| &f.work).map(|w| w.tool.as_str()).filter(|t| !t.is_empty())
    }

    /// What is wrong with it, if anything.
    pub fn check(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        let mut vars = BTreeSet::new();
        for v in &self.variables {
            if !valid_name(&v.name) {
                return Err(format!("conversation variable `{}`: a name is letters, digits or _", v.name));
            }
            if !vars.insert(v.name.as_str()) {
                return Err(format!("two conversation variables are named `{}`", v.name));
            }
            if v.description.trim().is_empty() {
                return Err(format!("conversation variable `{}` needs a description", v.name));
            }
            if v.kind == VarKind::Label && v.labels.is_empty() {
                return Err(format!("conversation variable `{}` is a label with no labels", v.name));
            }
        }
        let known = |name: &str, what: &str| if vars.contains(name) { Ok(()) } else { Err(format!("{what} names unknown variable `{name}`")) };
        let names = self.names();
        let unique: BTreeSet<&str> = names.iter().copied().collect();
        if unique.len() != names.len() {
            return Err("two conversation elements have the same name".into());
        }
        for must in [ACKNOWLEDGE, OFF_TOPIC, ON_FAILURE, ON_SUCCESS] {
            if !self.nodes.iter().any(|n| n.name == must) {
                return Err(format!("conversation node `{must}` is mandatory"));
            }
        }
        // Everyone goes to a place that exists; only a fork goes to a gather.
        for from in &names {
            let fork = matches!(self.step(from), Some(Step::Fork(_)));
            for to in self.after(from) {
                match self.step(to) {
                    None => return Err(format!("`{from}` goes to unknown `{to}`")),
                    Some(Step::Gather(_)) if !fork => return Err(format!("`{from}` goes to gather `{to}`: only its fork can")),
                    Some(Step::Gather(_)) => {}
                    Some(_) if fork => return Err(format!("fork `{from}` must go to a gather, not `{to}`")),
                    Some(_) => {}
                }
            }
        }
        for n in &self.nodes {
            if n.instruction.trim().is_empty() == n.say.trim().is_empty() {
                return Err(format!("conversation node `{}` needs either an instruction or a fixed reply (`say`)", n.name));
            }
            let outside = n.name == OFF_TOPIC || terminal(&n.name);
            if outside && !(n.next.is_empty() && n.collects.is_empty() && n.until.is_empty() && !n.confirm) {
                return Err(format!("conversation node `{}` is outside the flow: no next, collects, until or confirm", n.name));
            }
            if !outside && n.next.is_empty() {
                return Err(format!("conversation node `{}` needs a next", n.name));
            }
            for v in n.reads() {
                known(&v, &format!("node `{}`", n.name))?;
                if n.collects.contains(&v) && self.computed(&v) {
                    return Err(format!("node `{}` collects `{v}`, which work writes", n.name));
                }
            }
        }
        for b in &self.branches {
            if b.paths.is_empty() || b.otherwise.is_empty() {
                return Err(format!("branch `{}` needs paths and an else", b.name));
            }
            for v in b.reads() {
                known(&v, &format!("branch `{}`", b.name))?;
            }
        }
        let mut writers = BTreeSet::new();
        for f in &self.forks {
            if f.work.is_empty() {
                return Err(format!("fork `{}` has no work", f.name));
            }
            if f.gather.is_empty() {
                return Err(format!("fork `{}` needs a gather", f.name));
            }
            for w in &f.work {
                if w.tool.is_empty() == w.prompt.trim().is_empty() {
                    return Err(format!("fork `{}`: work on `{}` needs either a tool or a prompt", f.name, w.writes));
                }
                known(&w.writes, &format!("fork `{}`", f.name))?;
                if !writers.insert(w.writes.as_str()) {
                    return Err(format!("two pieces of work write `{}`", w.writes));
                }
                for v in w.reads() {
                    known(&v, &format!("fork `{}`", f.name))?;
                }
            }
        }
        for g in &self.gathers {
            if self.forks.iter().filter(|f| f.gather == g.name).count() != 1 {
                return Err(format!("gather `{}` needs exactly one fork", g.name));
            }
            if g.next.is_empty() || g.on_error.is_empty() {
                return Err(format!("gather `{}` needs a next and an on_error", g.name));
            }
            if !g.prompt.trim().is_empty() && !g.calc.trim().is_empty() {
                return Err(format!("gather `{}`: a prompt or a calc, not both", g.name));
            }
            if g.prompt.trim().is_empty() && g.calc.trim().is_empty() {
                if !g.writes.is_empty() {
                    return Err(format!("gather `{}` writes `{}` from nothing", g.name, g.writes));
                }
            } else {
                known(&g.writes, &format!("gather `{}`", g.name))?;
                if !writers.insert(g.writes.as_str()) {
                    return Err(format!("two pieces of work write `{}`", g.writes));
                }
            }
            for v in g.reads() {
                known(&v, &format!("gather `{}`", g.name))?;
            }
        }
        for v in self.variables.iter().filter(|v| v.required) {
            if !self.nodes.iter().any(|n| n.collects.contains(&v.name)) {
                return Err(format!("conversation variable `{}` is required, but no node collects it", v.name));
            }
        }
        // A loop must pass a node: nothing else waits for the user.
        for start in names.iter().filter(|n| !matches!(self.step(n), Some(Step::Node(_)))) {
            let mut todo = self.after(start);
            let mut been = BTreeSet::new();
            while let Some(at) = todo.pop() {
                if at == *start {
                    return Err(format!("`{start}` loops back to itself without passing a node"));
                }
                if !matches!(self.step(at), Some(Step::Node(_))) && been.insert(at) {
                    todo.extend(self.after(at));
                }
            }
        }
        // Everything is reachable from the start.
        let mut seen: BTreeSet<&str> = [ACKNOWLEDGE, OFF_TOPIC, ON_FAILURE].into();
        let mut todo: Vec<&str> = seen.iter().copied().collect();
        while let Some(at) = todo.pop() {
            for to in self.after(at) {
                if seen.insert(to) {
                    todo.push(to);
                }
            }
        }
        if let Some(lost) = unique.difference(&seen).next() {
            return Err(format!("conversation element `{lost}` can never be reached"));
        }
        Ok(())
    }
}

/// What system 1 is asked about the user's words.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Questions {
    /// What the current node is after (empty: don't ask about off topic).
    pub purpose: String,
    /// `(name, description)` of each variable the user can give.
    pub variables: Vec<(String, String)>,
    /// The node's `until`.
    pub until: String,
    /// `(name, options)` of the fuzzy branches this turn may reach.
    pub branches: Vec<(String, Vec<String>)>,
    /// What is waiting for a yes (empty: nothing).
    pub confirm: String,
    /// Said over the last reply, before these words.
    pub earlier: String,
}

impl Questions {
    pub fn is_empty(&self) -> bool {
        self.purpose.is_empty() && self.variables.is_empty() && self.until.is_empty() && self.branches.is_empty() && self.confirm.is_empty()
    }
}

/// System 1's answers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verdict {
    pub mentioned: Vec<String>,
    pub off_topic: bool,
    /// The node's `until` holds.
    pub until: bool,
    /// The fuzzy branches asked: the path picked (`None`: none fits).
    pub choices: BTreeMap<String, Option<usize>>,
    /// The user said yes to what was waiting for it.
    pub confirmed: bool,
    /// System 1 could not answer: this says nothing about the user's words.
    pub failed: bool,
}

impl Verdict {
    /// Do these words move the conversation at all?
    pub fn moves_it(&self) -> bool {
        !self.mentioned.is_empty() || self.until || self.confirmed || self.choices.values().any(Option::is_some)
    }
}

/// One step taken. Never removed: a later change marks it `superseded`.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub from: String,
    pub to: String,
    /// The variables that decided it.
    pub reads: BTreeSet<String>,
    /// The `until` that held, and what was read back and confirmed, in a node.
    pub until: Option<String>,
    pub confirmed: Option<Vec<(String, String)>>,
    pub superseded: bool,
}

/// A variable's value, and how it came to be.
#[derive(Debug, Clone, PartialEq)]
struct Slot {
    /// `None`: refused or unknown.
    value: Option<Value>,
    status: &'static str,
    /// The user said it (system 1 heard them); otherwise the LLM worked it out.
    by_user: bool,
    /// How many decisions were in the journal when it was set.
    at: usize,
    /// Where the call was: the same node asking again is the same question.
    node: String,
    /// Refused, and required: it does not meet even a plain `name` condition.
    blocks: bool,
}

impl Slot {
    fn show(&self) -> String {
        self.value.as_ref().map_or_else(|| self.status.to_string(), text)
    }
}

type Values = BTreeMap<String, Slot>;
type Choices = BTreeMap<String, Option<usize>>;

/// Read back and waiting for a yes.
#[derive(Debug, Clone, PartialEq)]
struct ReadBack {
    node: String,
    values: Vec<(String, String)>,
    text: String,
    /// On its way to the user.
    spoken: bool,
    /// Played to its end: only then can a yes count.
    heard: bool,
}

/// They would not give a value they gave before: asked whether to keep it.
#[derive(Debug, Clone, PartialEq)]
struct KeepOld {
    name: String,
    value: String,
    turn: u32,
}

/// A fork's work, ready to run.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    /// Said while it runs.
    pub say: String,
    pub timeout: std::time::Duration,
    pub tasks: Vec<Task>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub writes: String,
    pub what: TaskKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TaskKind {
    Tool { name: String, args: String },
    Prompt(String),
    /// Its inputs did not change: the last result stands.
    Done(String),
}

#[derive(Clone)]
struct Inner {
    values: Values,
    /// Set after a decision that flipped: not in use, but not forgotten.
    stale: Values,
    current: String,
    turns_here: u32,
    turns: u32,
    /// Where off topic returns to, and the turns already used there.
    back_to: Option<(String, u32)>,
    /// Off-topic turns in a row.
    off_run: u32,
    /// `until`s that have held since this node was entered: its values may come
    /// turns later.
    held: BTreeSet<String>,
    /// `until`s agreed earlier, while the call comes forward again after going back.
    agreed: BTreeSet<String>,
    /// The fuzzy branches' picks, as last asked.
    chosen: Choices,
    /// System 1 failed this turn: the LLM is trusted on what the user said.
    blind: bool,
    /// Mentioned and collected here (or being changed): their tools must be called.
    pending: BTreeSet<String>,
    /// Mentioned this turn: the only values whose user-given value may change.
    mentioned: BTreeSet<String>,
    /// Said where no inspection saw it (over a reply): for the next one.
    overheard: String,
    /// System 1's verdict on words already judged, for their turn.
    prepared: Option<(String, Verdict)>,
    decisions: Vec<Decision>,
    read_back: Option<ReadBack>,
    keep_old: Option<KeepOld>,
    /// What each `confirm` node last had confirmed.
    confirmed: BTreeMap<String, Vec<(String, String)>>,
    said_yes: bool,
    /// Required values refused, and in which turn: another turn's refusal ends the call.
    warned: BTreeMap<String, u32>,
    warn_due: bool,
    rewinds: u32,
    /// A fork was reached: its work runs before any reply.
    work_due: bool,
    /// The last result of each piece of work, by what it was given.
    results: BTreeMap<String, (String, String)>,
    /// The call moved this turn, or a read-back is new.
    moved: bool,
    /// This turn's budget and read-back answer were dealt with.
    settled: bool,
    /// A fixed reply follows: the tool calls run silently, then it is said.
    silent: bool,
    /// A fixed reply was reached during tool calls: say it after them.
    say_now: bool,
    reason: String,
    end_told: bool,
    /// As this turn began: a reply nobody heard takes it all back.
    saved: Option<Box<Inner>>,
    events: Option<Events>,
}

/// One call's conversation state.
pub struct Conversation {
    def: ConversationDef,
    inner: Mutex<Inner>,
    /// A read-back stopped being on air.
    played: tokio::sync::Notify,
}

impl std::fmt::Debug for Conversation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Conversation")
    }
}

impl PartialEq for Conversation {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Conversation {
    pub fn new(def: ConversationDef) -> Self {
        let inner = Inner {
            values: Values::new(),
            stale: Values::new(),
            current: ACKNOWLEDGE.into(),
            turns_here: 0,
            turns: 0,
            back_to: None,
            off_run: 0,
            held: BTreeSet::new(),
            agreed: BTreeSet::new(),
            chosen: Choices::new(),
            blind: false,
            pending: BTreeSet::new(),
            mentioned: BTreeSet::new(),
            overheard: String::new(),
            prepared: None,
            decisions: Vec::new(),
            read_back: None,
            keep_old: None,
            confirmed: BTreeMap::new(),
            said_yes: false,
            warned: BTreeMap::new(),
            warn_due: false,
            rewinds: 0,
            work_due: false,
            results: BTreeMap::new(),
            moved: false,
            settled: true,
            silent: false,
            say_now: false,
            reason: String::new(),
            end_told: false,
            saved: None,
            events: None,
        };
        Self { def, inner: Mutex::new(inner), played: tokio::sync::Notify::new() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn node(&self, name: &str) -> Option<&NodeDef> {
        self.def.nodes.iter().find(|n| n.name == name)
    }

    pub fn attach(&self, events: Events) {
        self.lock().events = Some(events);
    }

    pub fn current(&self) -> String {
        self.lock().current.clone()
    }

    pub fn value(&self, name: &str) -> Option<Value> {
        self.lock().values.get(name).and_then(|s| s.value.clone())
    }

    /// `set`, `refused` or `unknown`, once it has one.
    pub fn status(&self, name: &str) -> Option<&'static str> {
        self.lock().values.get(name).map(|s| s.status)
    }

    /// Every decision so far, superseded ones too.
    pub fn decisions(&self) -> Vec<Decision> {
        self.lock().decisions.clone()
    }

    /// The fuzzy branches reachable before the next node.
    fn branches_ahead(&self, from: &str) -> Vec<(String, Vec<String>)> {
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        let mut todo = self.def.after(from);
        while let Some(at) = todo.pop() {
            if matches!(self.def.step(at), Some(Step::Node(_))) || !seen.insert(at) {
                continue;
            }
            if let Some(Step::Branch(b)) = self.def.step(at) {
                if b.kind == BranchKind::Fuzzy {
                    found.push((b.name.clone(), b.paths.iter().map(|p| p.condition.clone()).collect()));
                }
            }
            todo.extend(self.def.after(at));
        }
        found
    }

    /// What to ask system 1 about the user's next words.
    pub fn questions(&self) -> Questions {
        let i = self.lock();
        let Some(n) = self.node(&i.current).filter(|n| !terminal(&n.name)) else {
            return Questions::default();
        };
        let read_back = i.read_back.as_ref().filter(|r| r.node == i.current).map_or(String::new(), |r| r.text.clone());
        let keep = i.keep_old.as_ref().map(|k| format!("The assistant will keep using the earlier {}, {}, and asked if that is all right.", k.name, k.value));
        let confirm = keep.unwrap_or(read_back);
        let doing = if n.say.trim().is_empty() { n.instruction.clone() } else { n.say.clone() };
        Questions {
            purpose: if confirm.is_empty() { doing } else { format!("{doing} It just asked for a yes to: {confirm}") },
            variables: self.def.variables.iter().filter(|v| !self.def.computed(&v.name)).map(|v| (v.name.clone(), v.description.clone())).collect(),
            until: n.until.clone(),
            branches: self.branches_ahead(&n.name),
            confirm,
            earlier: i.overheard.clone(),
        }
    }

    /// A user turn begins, with system 1's verdict.
    pub fn begin_turn(&self, verdict: Verdict) {
        let mut i = self.lock();
        if terminal(&i.current) {
            return;
        }
        i.saved = None;
        let before = i.clone();
        i.saved = Some(Box::new(before));
        i.overheard.clear();
        self.back_from_off_topic(&mut i);
        i.mentioned = verdict.mentioned.iter().filter(|m| self.def.variables.iter().any(|v| &v.name == *m) && !self.def.computed(m)).cloned().collect();
        if verdict.until {
            let until = self.node(&i.current).map(|n| n.until.clone()).unwrap_or_default();
            i.held.insert(until);
        }
        i.chosen.extend(verdict.choices.clone());
        i.blind = verdict.failed;
        let held: Vec<String> = verdict.until.then(|| self.node(&i.current).map(|n| n.until.clone()).unwrap_or_default()).into_iter().collect();
        let picked: Vec<String> = verdict.choices.iter().filter_map(|(b, c)| c.map(|c| format!("{b}: path {}", c + 1))).collect();
        i.emit(SessionEvent::StateInspected { mentioned: verdict.mentioned.clone(), off_topic: verdict.off_topic, held: [held, picked].concat() });
        // Not the user's fault: it does not use up a budget.
        i.turns += u32::from(!verdict.failed);
        (i.moved, i.settled, i.say_now, i.warn_due) = (false, false, false, false);
        i.said_yes = verdict.confirmed;
        // Giving a value or answering a question is not going off topic.
        let off = verdict.off_topic && i.mentioned.is_empty() && !verdict.confirmed;
        if off {
            i.off_run += 1;
            i.back_to = Some((i.current.clone(), i.turns_here));
            self.go(&mut i, OFF_TOPIC, "off topic");
        } else {
            i.off_run = 0;
        }
        i.turns_here += u32::from(!verdict.failed);
        self.advance(&mut i);
        // What the node here collects, and what was given before, is forced; what
        // is for later stays an offer: a wrong mention then costs nothing.
        let here: Vec<String> = self.node(&i.current).map(|n| n.collects.clone()).unwrap_or_default();
        i.pending = i.mentioned.iter().filter(|m| here.contains(m) || i.values.contains_key(*m) || i.stale.contains_key(*m)).cloned().collect();
        i.silent = !i.pending.is_empty() && self.reply(&i).is_some();
        if i.pending.is_empty() {
            self.settle(&mut i);
        }
    }

    /// Words said where no inspection saw them: over a reply that went on.
    pub fn overhear(&self, words: &str) {
        let mut i = self.lock();
        if !i.overheard.is_empty() {
            i.overheard.push(' ');
        }
        i.overheard.push_str(words.trim());
    }

    /// Those words, if any, once: they are being judged.
    pub fn take_overheard(&self) -> Option<String> {
        Some(std::mem::take(&mut self.lock().overheard)).filter(|w| !w.is_empty())
    }

    /// `words` were judged, for their turn to find.
    pub fn prepare(&self, words: &str, verdict: Verdict) {
        self.lock().prepared = Some((words.to_string(), verdict));
    }

    /// The verdict on exactly these words; without one, system 1 failed.
    pub fn take_prepared(&self, words: &str) -> Verdict {
        self.lock().prepared.take().filter(|(w, _)| w == words).map_or_else(|| Verdict { failed: true, ..Default::default() }, |(_, v)| v)
    }

    /// Do these judged words move the conversation?
    pub fn prepared_moves(&self, words: &str) -> bool {
        self.lock().prepared.as_ref().is_some_and(|(w, v)| w == words && v.moves_it())
    }

    /// The reply needs the forced tools run first, and no words from the LLM.
    pub fn silent(&self) -> bool {
        self.lock().silent
    }

    /// The tools have had their chance: this turn's budget and answers count
    /// now, so the words that hit the limit are not lost.
    pub fn settle_turn(&self) {
        let mut i = self.lock();
        i.pending.clear();
        i.silent = false;
        self.after_tool(&mut i);
    }

    fn settle(&self, i: &mut Inner) {
        i.settled = true;
        if let Some(k) = i.keep_old.clone().filter(|k| k.turn < i.turns && i.current != OFF_TOPIC) {
            i.keep_old = None;
            if std::mem::take(&mut i.said_yes) {
                if let Some(slot) = i.stale.remove(&k.name) {
                    i.emit(SessionEvent::StateVariableSet { name: k.name.clone(), value: slot.show() });
                    i.values.insert(k.name, slot);
                }
                self.advance(i);
            } else {
                let _ = self.refuse_now(i, &k.name, "unknown");
            }
        }
        if std::mem::take(&mut i.said_yes) && i.read_back.as_ref().is_some_and(|r| r.heard && r.node == i.current) {
            if let Some(r) = i.read_back.take() {
                i.emit(SessionEvent::StateConfirmed { state: r.node.clone() });
                i.confirmed.insert(r.node, r.values);
                self.advance(i);
            }
        }
        let Some(n) = self.node(&i.current).filter(|n| !terminal(&n.name)) else { return };
        let used = if n.name == OFF_TOPIC { i.off_run } else { i.turns_here };
        if n.turn_budget > 0 && used > n.turn_budget {
            let reason = format!("turn budget of `{}` used up", n.name);
            self.fail(i, reason);
        } else if self.def.call_turn_budget > 0 && i.turns > self.def.call_turn_budget {
            self.fail(i, "the call's turn budget used up".into());
        }
    }

    fn fail(&self, i: &mut Inner, reason: String) {
        i.reason = reason.clone();
        i.work_due = false;
        self.go(i, ON_FAILURE, &reason);
    }

    fn go(&self, i: &mut Inner, to: &str, reason: &str) {
        let from = std::mem::replace(&mut i.current, to.to_string());
        i.turns_here = 0;
        i.moved = true;
        i.emit(SessionEvent::StateChanged { from, to: to.to_string(), reason: reason.to_string() });
    }

    fn back_from_off_topic(&self, i: &mut Inner) {
        if i.current == OFF_TOPIC {
            let (back, used) = i.back_to.take().unwrap_or_else(|| (ACKNOWLEDGE.into(), 0));
            self.go(i, &back, "off-topic reply done");
            i.turns_here = used;
        }
    }

    /// One step along the graph, for the journal.
    fn take(&self, i: &mut Inner, to: &str, reads: BTreeSet<String>, until: Option<String>, confirmed: Option<Vec<(String, String)>>, why: &str) {
        let from = i.current.clone();
        i.decisions.push(Decision { from, to: to.to_string(), reads, until, confirmed, superseded: false });
        self.go(i, to, why);
    }

    fn done(&self, i: &Inner, n: &NodeDef) -> bool {
        let until = n.until.trim().is_empty() || i.held.contains(&n.until) || i.agreed.contains(&n.until);
        if n.collects.is_empty() && n.until.trim().is_empty() {
            return i.turns_here > 0; // it had its say
        }
        until && collected(n, &i.values)
    }

    /// As far as the graph goes without the user.
    fn advance(&self, i: &mut Inner) {
        for _ in 0..=self.def.names().len() {
            let current = i.current.clone();
            match self.def.step(&current) {
                Some(Step::Node(n)) if n.next.is_empty() => return,
                Some(Step::Node(n)) => {
                    // The same question, on the way back: the same answer stands.
                    for var in &n.collects {
                        if i.stale.get(var).is_some_and(|s| s.node == n.name) {
                            if let Some(slot) = i.stale.remove(var) {
                                i.values.insert(var.clone(), slot);
                            }
                        }
                    }
                    if !self.done(i, n) {
                        i.read_back = i.read_back.take().filter(|r| r.node != current);
                        return;
                    }
                    let shown = read_out(n, &i.values, &self.def.variables);
                    if n.confirm && i.confirmed.get(&current) != Some(&shown) {
                        self.ask_to_confirm(i, n, shown);
                        return;
                    }
                    i.read_back = i.read_back.take().filter(|r| r.node != current);
                    let mut reads: BTreeSet<String> = n.reads().collect();
                    reads.extend(shown.iter().map(|(v, _)| v.clone()));
                    let until = Some(n.until.clone()).filter(|u| !u.trim().is_empty());
                    let why = until.clone().unwrap_or_else(|| if n.collects.is_empty() { "next".into() } else { n.collects.join(", ") });
                    i.held.clear();
                    self.take(i, &n.next, reads, until, n.confirm.then_some(shown), &why);
                }
                Some(Step::Branch(b)) => {
                    let to = pick(b, &i.values, &i.chosen).to_string();
                    let why = b.paths.iter().find(|p| p.to == to).map_or("else".to_string(), |p| p.condition.clone());
                    self.take(i, &to, b.reads().into_iter().collect(), None, None, &why);
                }
                Some(Step::Fork(_)) => {
                    i.work_due = true;
                    return;
                }
                Some(Step::Gather(_)) | None => return,
            }
        }
    }

    fn ask_to_confirm(&self, i: &mut Inner, n: &NodeDef, values: Vec<(String, String)>) {
        if i.read_back.as_ref().is_some_and(|r| r.node == n.name && r.values == values) {
            return;
        }
        let text = if n.confirm_say.trim().is_empty() {
            let list: Vec<String> = values.iter().map(|(v, shown)| format!("{} {shown}", v.replace('_', " "))).collect();
            format!("Let me read that back: {}. Is that right?", list.join(", "))
        } else {
            self.fill(&n.confirm_say, i, n)
        };
        i.emit(SessionEvent::StateReadBack { text: text.clone() });
        i.read_back = Some(ReadBack { node: n.name.clone(), values, text, spoken: false, heard: false });
        i.moved = true;
    }

    fn fill(&self, template: &str, i: &Inner, n: &NodeDef) -> String {
        expand(template, &|name| match name {
            "current_state" => Some(i.current.clone()),
            "turns_left" => Some(n.turn_budget.saturating_sub(i.turns_here).to_string()),
            _ => self.variable(i, name),
        })
    }

    fn variable(&self, i: &Inner, name: &str) -> Option<String> {
        self.def.variables.iter().any(|v| v.name == name).then(|| i.values.get(name).and_then(|v| v.value.as_ref()).map_or(String::new(), text))
    }

    fn say(&self, i: &Inner) -> Option<String> {
        let n = self.node(&i.current)?;
        (!n.say.trim().is_empty()).then(|| self.fill(&n.say, i, n))
    }

    /// The required values this node still needs.
    fn required_missing(&self, i: &Inner) -> Vec<String> {
        let needed = self.node(&i.current).map(|n| n.collects.as_slice()).unwrap_or_default();
        self.def.variables.iter().filter(|v| v.required && needed.contains(&v.name) && i.values.get(&v.name).is_none_or(|s| s.value.is_none())).map(|v| v.name.clone()).collect()
    }

    fn last_attempt(&self, i: &Inner) -> bool {
        let budget = self.node(&i.current).map_or(0, |n| n.turn_budget);
        let total = self.def.call_turn_budget;
        !terminal(&i.current) && ((budget > 0 && i.turns_here >= budget) || (total > 0 && i.turns >= total))
    }

    /// The user must hear this: only the LLM can say it, whatever the node's
    /// fixed reply.
    fn must_warn(&self, i: &Inner) -> bool {
        !terminal(&i.current) && (i.warn_due || i.keep_old.as_ref().is_some_and(|k| k.turn == i.turns) || (self.last_attempt(i) && !self.required_missing(i).is_empty()))
    }

    /// This turn's reply as it stands, if the LLM has no part in it.
    fn reply(&self, i: &Inner) -> Option<String> {
        if i.work_due || self.must_warn(i) {
            return None;
        }
        match i.read_back.as_ref().filter(|r| r.node == i.current) {
            // Not heard in full, or no LLM to deal with what they said instead.
            Some(r) if !r.heard || self.node(&i.current).is_some_and(|n| !n.say.trim().is_empty()) => Some(r.text.clone()),
            Some(_) => None,
            None => self.say(i),
        }
    }

    /// The fixed reply of the current node.
    pub fn fixed_reply(&self) -> Option<String> {
        self.say(&self.lock())
    }

    /// This turn's fixed reply, if it has one: it goes out now.
    pub fn take_reply(&self) -> Option<String> {
        let mut i = self.lock();
        i.say_now = false;
        let text = self.reply(&i)?;
        if let Some(r) = i.read_back.as_mut().filter(|r| r.text == text) {
            r.spoken = true;
        }
        Some(text)
    }

    /// Tool calls reached a fixed reply: it is due now (once).
    pub fn take_say_now(&self) -> Option<String> {
        if self.lock().say_now {
            self.take_reply()
        } else {
            None
        }
    }

    /// The fork's work, if some is due. It stays due until [`Self::work_done`]:
    /// cut off half way, it runs again.
    pub fn work_due(&self) -> Option<Job> {
        let i = self.lock();
        if !i.work_due {
            return None;
        }
        let Some(Step::Fork(f)) = self.def.step(&i.current) else { return None };
        let render = |t: &str| expand(t, &|name| self.variable(&i, name));
        let tasks = f.work.iter().map(|w| {
            let given = if w.tool.is_empty() { render(&w.prompt) } else { render(&w.args) };
            let what = match i.results.get(&w.writes).filter(|(g, _)| *g == given) {
                Some((_, result)) => TaskKind::Done(result.clone()),
                None if w.tool.is_empty() => TaskKind::Prompt(given),
                None => TaskKind::Tool { name: w.tool.clone(), args: given },
            };
            Task { writes: w.writes.clone(), what }
        });
        let tasks = tasks.collect();
        let timeout = self.def.gathers.iter().find(|g| g.name == f.gather).map_or(0, |g| g.timeout_ms);
        Some(Job { say: f.say.clone(), timeout: std::time::Duration::from_millis(if timeout == 0 { 10_000 } else { timeout }), tasks })
    }

    /// The results of [`Self::work_due`]'s work, in its order. The prompt of its
    /// gather comes back, if it has one: its answer goes to [`Self::gathered`].
    pub fn work_done(&self, results: Vec<(String, Result<String, String>, u64)>) -> Option<String> {
        let mut guard = self.lock();
        let i = &mut *guard;
        let Some(Step::Fork(f)) = self.def.step(&i.current) else { return None };
        let Some(Step::Gather(g)) = self.def.step(&f.gather) else { return None };
        i.work_due = false;
        let mut failed = None;
        for (writes, result, ms) in results {
            let work = f.work.iter().find(|w| w.writes == writes);
            let given = work.map_or(String::new(), |w| expand(if w.tool.is_empty() { &w.prompt } else { &w.args }, &|n| self.variable(i, n)));
            let reused = i.results.get(&writes).is_some_and(|(g, r)| *g == given && result.as_ref().is_ok_and(|x| x == r));
            i.emit(SessionEvent::StateWork { name: writes.clone(), ok: result.is_ok(), reused, ms });
            match result.and_then(|r| self.write(i, &writes, &r).map(|()| r)) {
                Ok(r) => {
                    i.results.insert(writes, (given, r));
                }
                Err(e) => failed = Some(e),
            }
        }
        let reads = self.def.reads_of(&f.name).into_iter().collect();
        self.take(i, &g.name, reads, None, None, "work done");
        if let Some(e) = failed {
            self.gather_end(i, g, Err(e));
            return None;
        }
        if !g.calc.trim().is_empty() {
            let sum = calculate(&expand(&g.calc, &|n| self.variable(i, n)));
            self.gather_end(i, g, sum.map(|n| text(&json!(n))));
            return None;
        }
        if g.prompt.trim().is_empty() {
            self.gather_end(i, g, Ok(String::new()));
            return None;
        }
        Some(expand(&g.prompt, &|n| self.variable(i, n)))
    }

    /// What the gather's prompt answered.
    pub fn gathered(&self, answer: Result<String, String>) {
        let mut guard = self.lock();
        let i = &mut *guard;
        if let Some(Step::Gather(g)) = self.def.step(&i.current) {
            self.gather_end(i, g, answer);
        }
    }

    fn gather_end(&self, i: &mut Inner, g: &GatherDef, result: Result<String, String>) {
        let reads: BTreeSet<String> = g.reads().into_iter().collect();
        let result = result.and_then(|r| if g.writes.is_empty() { Ok(()) } else { self.write(i, &g.writes, &r) });
        match result {
            Ok(()) => self.take(i, &g.next, reads, None, None, "gathered"),
            Err(e) => self.take(i, &g.on_error, reads, None, None, &e),
        }
        self.advance(i);
    }

    /// Work's result, into its variable.
    fn write(&self, i: &mut Inner, name: &str, raw: &str) -> Result<(), String> {
        let v = self.def.variables.iter().find(|v| v.name == name).ok_or_else(|| format!("no variable named {name}"))?;
        let list = i.values.get(name).and_then(|s| s.value.as_ref()).and_then(Value::as_array).cloned().unwrap_or_default();
        let value = coerce(v, &json!(raw.trim()), "replace", list)?;
        i.emit(SessionEvent::StateVariableSet { name: name.to_string(), value: text(&value) });
        let slot = Slot { value: Some(value), status: "set", by_user: false, at: i.decisions.len(), node: i.current.clone(), blocks: false };
        i.values.insert(name.to_string(), slot);
        Ok(())
    }

    /// One reply played to its end, with more maybe behind it.
    pub fn reply_played(&self, said: &str) {
        let flat = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(r) = self.lock().read_back.as_mut().filter(|r| r.spoken && flat(said).ends_with(&flat(&r.text))) {
            r.heard = true;
            r.spoken = false;
            self.played.notify_one();
        }
    }

    /// Words came over a read-back that goes on: it finishes first, so what they
    /// said is an answer to all of it, and it is not read twice.
    pub async fn read_back_played(&self) {
        while self.lock().read_back.as_ref().is_some_and(|r| r.spoken) {
            self.played.notified().await;
        }
    }

    /// The reply that was speaking is over, `played` to its end or cut off. Off
    /// topic is one reply: back now. A call at its end is told so, once.
    pub fn turn_over(&self, played: bool) {
        let mut i = self.lock();
        if let Some(r) = i.read_back.as_mut().filter(|r| r.spoken) {
            r.heard |= played;
            r.spoken = false;
            self.played.notify_one();
        }
        i.saved = None;
        self.back_from_off_topic(&mut i);
        if terminal(&i.current) && !std::mem::replace(&mut i.end_told, true) {
            let (success, reason) = (i.current == ON_SUCCESS, i.reason.clone());
            i.emit(SessionEvent::ConversationEnded { success, reason });
        }
    }

    /// The reply was cut before any of it was heard, and the user's words go
    /// round again with what they say next: as if this turn never began. Its
    /// decisions stay in the journal, superseded.
    pub fn undo_turn(&self) {
        let mut i = self.lock();
        let Some(mut before) = i.saved.take() else { return };
        let undone = i.decisions[before.decisions.len().min(i.decisions.len())..].iter().map(|d| Decision { superseded: true, ..d.clone() }).collect::<Vec<_>>();
        before.decisions.extend(undone);
        for (name, slot) in &i.values {
            if before.values.get(name) != Some(slot) {
                i.emit(SessionEvent::StateVariableCleared { name: name.clone(), reason: "the reply was never heard".into() });
            }
        }
        if before.current != i.current {
            i.emit(SessionEvent::StateChanged { from: i.current.clone(), to: before.current.clone(), reason: "the reply was never heard".into() });
        }
        *i = *before;
    }

    /// Set a variable; what went wrong, if anything (for the LLM to fix).
    pub fn set(&self, name: &str, raw: &Value) -> Result<(), String> {
        self.tool(name, |c, i| c.store(i, name, raw, "add"))
    }

    /// One tool's work, then whatever a forced round's end brings.
    fn tool(&self, name: &str, work: impl FnOnce(&Self, &mut Inner) -> Result<(), String>) -> Result<(), String> {
        let mut i = self.lock();
        i.pending.remove(name);
        let out = work(self, &mut i);
        self.after_tool(&mut i);
        out
    }

    fn after_tool(&self, i: &mut Inner) {
        if !i.pending.is_empty() {
            return;
        }
        if !i.settled {
            self.settle(i);
        }
        if i.moved && self.reply(i).is_some() {
            i.say_now = true;
            i.moved = false;
        }
    }

    fn store(&self, i: &mut Inner, name: &str, raw: &Value, action: &str) -> Result<(), String> {
        let v = self.def.variables.iter().find(|v| v.name == name).filter(|v| !self.def.computed(&v.name)).ok_or_else(|| format!("no variable named {name}"))?;
        let list = i.values.get(name).and_then(|s| s.value.as_ref()).and_then(Value::as_array).cloned().unwrap_or_default();
        let value = coerce(v, raw, action, list)?;
        let by_user = i.blind || i.mentioned.contains(name);
        let slot = Slot { value: Some(value), status: "set", by_user, at: i.decisions.len(), node: i.current.clone(), blocks: false };
        self.change(i, name, Some(slot), v.kind == VarKind::List && action == "add")?;
        if i.keep_old.as_ref().is_some_and(|k| k.name == name) {
            i.keep_old = None;
        }
        i.stale.remove(name);
        Ok(())
    }

    /// The user will not, or cannot, give it. If they gave it before, they are
    /// asked whether that one stands.
    fn refuse(&self, i: &mut Inner, name: &str, status: &'static str) -> Result<(), String> {
        if let Some(k) = i.keep_old.clone().filter(|k| k.name == name) {
            if k.turn == i.turns {
                return Ok(()); // the same turn's refusal, called twice
            }
            i.keep_old = None;
            return self.refuse_now(i, name, "unknown");
        }
        let earlier = i.stale.get(name).or_else(|| i.values.get(name)).filter(|s| s.value.is_some()).map(Slot::show);
        if let Some(value) = earlier {
            i.keep_old = Some(KeepOld { name: name.to_string(), value, turn: i.turns });
            return Ok(());
        }
        self.refuse_now(i, name, status)
    }

    fn refuse_now(&self, i: &mut Inner, name: &str, status: &'static str) -> Result<(), String> {
        let v = self.def.variables.iter().find(|v| v.name == name).filter(|v| !self.def.computed(&v.name)).ok_or_else(|| format!("no variable named {name}"))?;
        let needed = v.required && self.still_used(i, name);
        let already = i.values.get(name).is_some_and(|s| s.value.is_none() && s.status == status);
        let slot = Slot { value: None, status, by_user: i.blind || i.mentioned.contains(name), at: i.decisions.len(), node: i.current.clone(), blocks: needed };
        i.stale.remove(name);
        self.change(i, name, Some(slot), false)?;
        if !already {
            i.emit(SessionEvent::StateVariableRefused { name: name.to_string(), status: status.to_string(), required: needed });
        }
        if needed && !terminal(&i.current) {
            match i.warned.get(name) {
                None => {
                    let turn = i.turns;
                    i.warned.insert(name.to_string(), turn);
                    i.warn_due = true;
                }
                Some(turn) if *turn < i.turns => self.fail(i, format!("{name} is required and the user would not give it")),
                Some(_) => {} // the same turn's refusal, called twice
            }
        }
        Ok(())
    }

    /// Does anything still reachable from here look at this variable?
    fn still_used(&self, i: &Inner, name: &str) -> bool {
        let mut seen: BTreeSet<&str> = [i.current.as_str()].into();
        let mut todo = vec![i.current.as_str()];
        while let Some(at) = todo.pop() {
            if self.def.reads_of(at).iter().any(|n| n == name) {
                return true;
            }
            for to in self.def.after(at) {
                if seen.insert(to) {
                    todo.push(to);
                }
            }
        }
        false
    }

    /// `name` and everything work makes from it.
    fn dependents(&self, name: &str) -> BTreeSet<String> {
        let mut all: BTreeSet<String> = [name.to_string()].into();
        loop {
            let works = self.def.forks.iter().flat_map(|f| &f.work).map(|w| (w.writes.clone(), w.reads()));
            let gathers = self.def.gathers.iter().map(|g| (g.writes.clone(), g.reads()));
            let more: Vec<String> = works.chain(gathers).filter(|(w, reads)| !w.is_empty() && !all.contains(w) && reads.iter().any(|r| all.contains(r))).map(|(w, _)| w).collect();
            if more.is_empty() {
                return all;
            }
            all.extend(more);
        }
    }

    /// Does this journal entry come out the same on these values?
    fn stands(&self, d: &Decision, values: &Values, affected: &BTreeSet<String>, chosen: &Choices) -> bool {
        if d.reads.is_disjoint(affected) {
            return true;
        }
        match self.def.step(&d.from) {
            Some(Step::Node(n)) => {
                let until = n.until_reads.iter().all(|r| !affected.contains(r));
                let same = d.confirmed.as_ref().is_none_or(|c| *c == read_out(n, values, &self.def.variables));
                until && collected(n, values) && same
            }
            Some(Step::Branch(b)) => pick(b, values, chosen) == d.to,
            _ => false, // work on changed inputs runs again
        }
    }

    /// Smart navigation: a value changes. The journal is replayed on the new
    /// values, and the first step that flips is where the call goes back to.
    /// What was set after that step is put aside: the same node asking again
    /// gets it back without a question, and a new one asks. It then comes forward
    /// again through everything that still holds.
    fn change(&self, i: &mut Inner, name: &str, new: Option<Slot>, adding: bool) -> Result<(), String> {
        let old = i.values.get(name).cloned();
        let by_user = new.as_ref().is_some_and(|s| s.by_user);
        if let (Some(o), Some(n)) = (&old, &new) {
            if o.value == n.value && o.status == n.status {
                if by_user {
                    i.values.entry(name.to_string()).and_modify(|s| s.by_user = true);
                }
                return Ok(());
            }
            if o.by_user && !by_user && !adding {
                return Err(format!("{name} is what the user said ({}), and they have not changed it. If they did, ask them to say it again.", o.show()));
            }
        }
        let affected = self.dependents(name);
        let mut trial = i.values.clone();
        match &new {
            Some(slot) => trial.insert(name.to_string(), slot.clone()),
            None => trial.remove(name),
        };
        let mut cleared: Vec<String> = affected.iter().filter(|a| *a != name && trial.remove(*a).is_some()).cloned().collect();
        // What was agreed earlier stands, unless it rested on what changed.
        let chosen: Choices = i.chosen.iter().filter(|(b, _)| old.is_none() || self.def.reads_of(b).iter().all(|r| !affected.contains(r))).map(|(b, c)| (b.clone(), *c)).collect();
        let known: BTreeSet<String> = i.decisions.iter().filter(|d| !d.superseded && self.node(&d.from).is_some_and(|n| n.until_reads.iter().all(|r| !affected.contains(r)))).filter_map(|d| d.until.clone()).collect();
        let mut kept = 0;
        let mut flip = None;
        for (k, d) in i.decisions.iter().enumerate().filter(|(_, d)| !d.superseded) {
            if !self.stands(d, &trial, &affected, &chosen) {
                flip = Some(k);
                break;
            }
            kept += 1;
        }
        if let Some(k) = flip {
            let done = i.decisions[k..].iter().filter(|d| !d.superseded).map(|d| &d.to).chain([&i.decisions[k].from]).find(|s| match self.def.step(s) {
                Some(Step::Node(n)) => n.irreversible,
                Some(Step::Fork(f)) => f.irreversible,
                _ => false,
            });
            if let Some(done) = done {
                return Err(format!("{name} cannot change now: `{done}` is already done. Tell the user that."));
            }
        }
        i.values = trial;
        i.chosen = chosen;
        if let Some(slot) = new.as_ref().filter(|s| s.value.is_some()) {
            i.emit(SessionEvent::StateVariableSet { name: name.to_string(), value: slot.show() });
        }
        let mut back_to = None;
        let mut superseded = Vec::new();
        if let Some(k) = flip {
            let to = i.decisions[k].from.clone();
            for d in i.decisions[k..].iter_mut().filter(|d| !d.superseded) {
                d.superseded = true;
                superseded.push(format!("{} → {}", d.from, d.to));
            }
            let later: Vec<String> = i.values.iter().filter(|(n, s)| n.as_str() != name && s.at > k).map(|(n, _)| n.clone()).collect();
            for n in later {
                if let Some(slot) = i.values.remove(&n) {
                    if !self.def.computed(&n) {
                        i.stale.insert(n.clone(), slot);
                    }
                }
                cleared.push(n);
            }
            i.read_back = None;
            i.back_to = None;
            i.work_due = false;
            i.held.clear();
            i.agreed = known;
            self.go(i, &to, &format!("{name} changed"));
            i.rewinds += 1;
            back_to = Some(to);
        }
        for n in &cleared {
            i.emit(SessionEvent::StateVariableCleared { name: n.clone(), reason: format!("{name} changed") });
        }
        if old.is_some() || back_to.is_some() {
            let (was, now) = (old.as_ref().map_or(String::new(), Slot::show), new.as_ref().map_or(String::new(), Slot::show));
            i.emit(SessionEvent::StateCorrected { name: name.to_string(), old: was, new: now, back_to: back_to.clone(), kept, superseded, cleared });
        }
        if i.rewinds > MAX_REWINDS {
            self.fail(i, "the details kept changing".into());
            return Ok(());
        }
        self.advance(i);
        i.agreed.clear();
        Ok(())
    }

    /// The system-prompt section for the current node.
    pub fn section(&self) -> String {
        let i = self.lock();
        let Some(n) = self.node(&i.current) else { return String::new() };
        let mut out = format!("Conversation state: you are in `{}`.\n{}", n.name, n.instruction.trim());
        if let Some(say) = self.say(&i).filter(|_| self.must_warn(&i)) {
            out.push_str(&format!("Your usual line here: {say}"));
        }
        if let Some((back, _)) = i.back_to.as_ref().filter(|_| i.current == OFF_TOPIC) {
            if let Some(host) = self.node(back) {
                out.push_str(&format!("\nThen steer back to this: {}", if host.instruction.trim().is_empty() { host.say.trim() } else { host.instruction.trim() }));
            }
        }
        let known: Vec<String> = i.values.iter().map(|(k, v)| format!("{k} = {}", v.show())).collect();
        if !known.is_empty() {
            out.push_str(&format!("\nKnown so far: {}.", known.join("; ")));
        }
        let needs = missing(n, &i.values, &i.held, &self.def.variables);
        if !needs.is_empty() {
            out.push_str(&format!("\nTo move on, get: {}. Ask only for what is still needed.", needs.join("; ")));
        }
        if let Some(r) = i.read_back.as_ref().filter(|r| r.node == i.current) {
            out.push_str(&format!("\nYou read this back: \"{}\". They have not confirmed it: deal with what they said, and get a clear yes or the right value. You cannot move on without that.", r.text));
        }
        let required = self.required_missing(&i);
        if let Some(warning) = warning(&i) {
            out.push_str(&format!("\n{warning}"));
        } else if self.last_attempt(&i) && !required.is_empty() {
            out.push_str(&format!("\nThis is your last attempt here. Tell the user you still need {}, and that the call will end without it.", required.join(", ")));
        } else if self.last_attempt(&i) {
            out.push_str("\nThis is your last attempt here.");
        }
        if !terminal(&i.current) {
            out.push_str("\nWhen the user gives or changes a value, call its set_ tool; if they will not give it or do not know it, call it with that status and do not ask again unless told to. You may be made to call a set_ tool for a value the user's latest words do not state: then call it with status not_said. Never infer or guess a value, not even when only one choice fits. Never mention states, variables or tools to the user.");
        }
        out
    }
}

impl Inner {
    fn emit(&self, event: SessionEvent) {
        if let Some(events) = &self.events {
            events.emit(event);
        }
    }
}

/// What the user must be told, in the LLM's words.
fn warning(i: &Inner) -> Option<String> {
    if let Some(k) = i.keep_old.as_ref().filter(|k| k.turn == i.turns) {
        return Some(format!("The user would not give {} now. Tell them you will keep using the earlier one, {}, and ask if that is all right.", k.name, k.value));
    }
    i.warn_due.then(|| format!("The user would not give {}, which is required: tell them plainly you cannot go on without it and the call will have to end, and ask once more.", i.warned.keys().cloned().collect::<Vec<_>>().join(", ")))
}

fn terminal(state: &str) -> bool {
    state == ON_SUCCESS || state == ON_FAILURE
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(list) => list.iter().map(text).collect::<Vec<_>>().join(", "),
        Value::Number(n) if n.as_f64().is_some_and(|f| f.fract() == 0.0 && f.abs() < 1e15) => format!("{}", n.as_f64().unwrap_or_default() as i64),
        other => other.to_string(),
    }
}

/// `raw` as this variable's kind; a list's item is applied to `list`.
fn coerce(v: &VariableDef, raw: &Value, action: &str, mut list: Vec<Value>) -> Result<Value, String> {
    let name = &v.name;
    Ok(match (v.kind, raw) {
        (VarKind::Number, Value::Number(_)) => raw.clone(),
        (VarKind::Number, Value::String(s)) => json!(s.replace(',', "").trim().parse::<f64>().map_err(|_| format!("{name} must be a number, not {s:?}"))?),
        (VarKind::Number, _) => return Err(format!("{name} must be a number")),
        (VarKind::Label, Value::String(s)) if v.labels.contains(s) => raw.clone(),
        (VarKind::Label, _) => return Err(format!("{name} must be one of: {}", v.labels.join(", "))),
        (VarKind::List, Value::String(s)) if !s.trim().is_empty() => {
            match action {
                "replace" => list = vec![raw.clone()],
                "remove" if !list.contains(raw) => return Err(format!("{s:?} is not in {name}")),
                "remove" => list.retain(|x| x != raw),
                _ if !list.contains(raw) => list.push(raw.clone()), // a retried call must not add it twice
                _ => {}
            }
            Value::Array(list)
        }
        (VarKind::String, Value::String(s)) if !s.trim().is_empty() => raw.clone(),
        (VarKind::List | VarKind::String, _) => return Err(format!("{name} must be non-empty text")),
    })
}

/// What a `confirm` node reads back: what it collects, or every value when it
/// collects nothing.
fn read_out(n: &NodeDef, values: &Values, vars: &[VariableDef]) -> Vec<(String, String)> {
    vars.iter().filter(|v| n.collects.is_empty() || n.collects.contains(&v.name)).filter_map(|v| values.get(&v.name).map(|s| (v.name.clone(), s.show()))).collect()
}

fn collected(n: &NodeDef, values: &Values) -> bool {
    n.collects.iter().all(|v| values.get(v).is_some_and(|s| s.value.is_some() || !s.blocks))
}

fn pick<'a>(b: &'a BranchDef, values: &Values, chosen: &Choices) -> &'a str {
    let path = match b.kind {
        BranchKind::Concrete => b.paths.iter().find(|p| conditions(&p.condition).all(|c| check(c, values))),
        BranchKind::Fuzzy => chosen.get(&b.name).copied().flatten().and_then(|i| b.paths.get(i)),
    };
    path.map_or(b.otherwise.as_str(), |p| p.to.as_str())
}

fn check(when: &str, values: &Values) -> bool {
    let (var, op) = parts(when);
    let Some(slot) = values.get(var) else { return false };
    let Some(have) = &slot.value else { return op.is_none() && !slot.blocks };
    let Some((op, want)) = op else { return true };
    let number = |v: &Value| v.as_f64().or_else(|| v.as_str()?.parse().ok());
    if let (Some(a), Ok(b)) = (number(have), want.parse::<f64>()) {
        return match op {
            ">=" => a >= b,
            "<=" => a <= b,
            ">" => a > b,
            "<" => a < b,
            "==" => a == b,
            _ => a != b,
        };
    }
    let same = match have {
        Value::Array(list) => list.iter().any(|x| x.as_str() == Some(want)),
        other => text(other) == want,
    };
    match op {
        "==" => same,
        "!=" => !same,
        _ => false,
    }
}

/// What a node still needs, in words.
fn missing(n: &NodeDef, values: &Values, held: &BTreeSet<String>, vars: &[VariableDef]) -> Vec<String> {
    let mut needs: Vec<String> = n.collects.iter().filter_map(|name| {
        let v = vars.iter().find(|v| v.name == *name)?;
        match values.get(name) {
            Some(s) if s.value.is_none() && s.blocks => Some(format!("{name} (required, and they would not give it)")),
            Some(_) => None,
            None => Some(format!("{name} ({})", v.description)),
        }
    }).collect();
    if !n.until.trim().is_empty() && !held.contains(&n.until) {
        needs.push(n.until.clone());
    }
    needs
}

/// `+ - * /` and brackets over numbers.
// ponytail: arithmetic only; logic belongs in a branch after the gather
fn calculate(sum: &str) -> Result<f64, String> {
    fn number(s: &[u8], at: &mut usize) -> Result<f64, String> {
        skip(s, at);
        match s.get(*at) {
            Some(b'(') => {
                *at += 1;
                let n = add(s, at)?;
                skip(s, at);
                if s.get(*at) != Some(&b')') {
                    return Err("a bracket is not closed".into());
                }
                *at += 1;
                Ok(n)
            }
            Some(b'-') => {
                *at += 1;
                Ok(-number(s, at)?)
            }
            _ => {
                let from = *at;
                while s.get(*at).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                    *at += 1;
                }
                std::str::from_utf8(&s[from..*at]).ok().and_then(|n| n.parse().ok()).ok_or_else(|| "a value is not a number".to_string())
            }
        }
    }
    fn skip(s: &[u8], at: &mut usize) {
        while s.get(*at).is_some_and(u8::is_ascii_whitespace) {
            *at += 1;
        }
    }
    fn times(s: &[u8], at: &mut usize) -> Result<f64, String> {
        let mut n = number(s, at)?;
        loop {
            skip(s, at);
            match s.get(*at) {
                Some(b'*') => {
                    *at += 1;
                    n *= number(s, at)?;
                }
                Some(b'/') => {
                    *at += 1;
                    n /= number(s, at)?;
                }
                _ => return Ok(n),
            }
        }
    }
    fn add(s: &[u8], at: &mut usize) -> Result<f64, String> {
        let mut n = times(s, at)?;
        loop {
            skip(s, at);
            match s.get(*at) {
                Some(b'+') => {
                    *at += 1;
                    n += times(s, at)?;
                }
                Some(b'-') => {
                    *at += 1;
                    n -= times(s, at)?;
                }
                _ => return Ok(n),
            }
        }
    }
    let s = sum.replace(',', "");
    let mut at = 0;
    let n = add(s.as_bytes(), &mut at)?;
    skip(s.as_bytes(), &mut at);
    if at != s.len() || !n.is_finite() {
        return Err(format!("cannot work out {sum:?}"));
    }
    Ok(n)
}

impl LocalTools for Conversation {
    fn declarations(&self) -> Vec<Value> {
        self.def.variables.iter().filter(|v| !self.def.computed(&v.name)).map(|v| {
            let value = match v.kind {
                VarKind::Number => json!({ "type": "number" }),
                VarKind::Label => json!({ "type": "string", "enum": v.labels }),
                VarKind::String => json!({ "type": "string" }),
                VarKind::List => json!({ "type": "string", "description": "one item" }),
            };
            let mut properties = json!({
                "value": value,
                "status": { "type": "string", "enum": ["refused", "unknown", "not_said"], "description": "instead of a value: the user will not give it, does not know it, or did not actually say anything about it" },
            });
            if v.kind == VarKind::List {
                properties["action"] = json!({ "type": "string", "enum": ["add", "remove", "replace"], "description": "what to do with the item; add if not given" });
            }
            json!({ "type": "function", "function": {
                "name": format!("set_{}", v.name),
                "description": format!("Record {}: {}. Only what the user really said: never guess a value.", v.name, v.description),
                "parameters": { "type": "object", "properties": properties },
            } })
        }).collect()
    }

    fn forced(&self) -> Vec<String> {
        self.lock().pending.iter().map(|n| format!("set_{n}")).collect()
    }

    fn call(&self, name: &str, arguments: &str) -> Option<ToolOutcome> {
        let var = name.strip_prefix("set_").filter(|n| self.def.variables.iter().any(|v| v.name == *n && !self.def.computed(n)))?;
        let args = serde_json::from_str::<Value>(arguments).unwrap_or(Value::Null);
        let raw = args.get("value").cloned().unwrap_or(Value::Null);
        let status = args.get("status").and_then(Value::as_str).filter(|_| raw.is_null());
        let action = args.get("action").and_then(Value::as_str).unwrap_or("add");
        let out = self.tool(var, |c, i| match status {
            Some("not_said") => Ok(()),
            Some("refused") => c.refuse(i, var, "refused"),
            Some("unknown") => c.refuse(i, var, "unknown"),
            _ => c.store(i, var, &raw, action),
        });
        let i = self.lock();
        let stop = i.say_now || i.work_due || (i.silent && i.pending.is_empty());
        Some(match out {
            Err(e) => ToolOutcome { result: json!({ "error": e }).to_string(), stop },
            Ok(()) if stop => ToolOutcome { result: json!({ "ok": true }).to_string(), stop },
            Ok(()) => {
                let (node, follow, needs) = self.node(&i.current).map_or((String::new(), String::new(), Vec::new()), |n| (n.name.clone(), n.instruction.clone(), missing(n, &i.values, &i.held, &self.def.variables)));
                let mut result = json!({ "ok": true, "state_now": node, "follow_this_now": follow, "still_needed": needs });
                if let Some(warning) = warning(&i) {
                    result["warn_the_user"] = json!(warning);
                }
                ToolOutcome { result: result.to_string(), stop }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, instruction: &str, budget: u32, collects: &[&str], next: &str) -> NodeDef {
        NodeDef { name: name.into(), instruction: instruction.into(), turn_budget: budget, collects: collects.iter().map(|c| c.to_string()).collect(), next: next.into(), ..Default::default() }
    }

    fn var(name: &str, kind: VarKind) -> VariableDef {
        VariableDef { name: name.into(), kind, description: format!("the {name}"), ..Default::default() }
    }

    fn path(condition: &str, to: &str) -> PathDef {
        PathDef { condition: condition.into(), to: to.into() }
    }

    /// agree → budget and city → route → a plan (pro, or basic) → read-back → done.
    fn sale() -> ConversationDef {
        ConversationDef {
            enabled: true,
            call_turn_budget: 0,
            variables: vec![
                var("budget", VarKind::Number),
                var("city", VarKind::String),
                VariableDef { name: "plan".into(), kind: VarKind::Label, description: "the plan".into(), labels: vec!["basic".into(), "pro".into()], ..Default::default() },
                var("note", VarKind::String),
                var("extras", VarKind::List),
            ],
            nodes: vec![
                NodeDef { until: "agreed to talk".into(), ..node(ACKNOWLEDGE, "Greet.", 2, &[], "discover") },
                node("discover", "Get budget and city.", 3, &["budget", "city"], "route"),
                node("offer_pro", "Offer basic or pro.", 0, &["plan"], "closing"),
                node("offer_basic", "Offer basic.", 0, &["plan"], "closing"),
                NodeDef { confirm: true, ..node("closing", "Close.", 0, &["budget", "plan"], "wrapup") },
                NodeDef { until: "said goodbye".into(), ..node("wrapup", "Wrap up.", 0, &[], ON_SUCCESS) },
                node(OFF_TOPIC, "Steer back.", 1, &[], ""),
                node(ON_FAILURE, "Say goodbye.", 0, &[], ""),
                NodeDef { name: ON_SUCCESS.into(), say: "Done, @plan at @budget.".into(), ..Default::default() },
            ],
            branches: vec![BranchDef { name: "route".into(), paths: vec![path("budget >= 1000", "offer_pro")], otherwise: "offer_basic".into(), ..Default::default() }],
            ..Default::default()
        }
    }

    fn until() -> Verdict {
        Verdict { until: true, ..Default::default() }
    }

    fn said(names: &[&str]) -> Verdict {
        Verdict { mentioned: names.iter().map(|n| n.to_string()).collect(), ..Default::default() }
    }

    fn yes() -> Verdict {
        Verdict { confirmed: true, ..Default::default() }
    }

    fn off() -> Verdict {
        Verdict { off_topic: true, ..Default::default() }
    }

    /// As far as the read-back.
    fn at_closing() -> Conversation {
        let c = Conversation::new(sale());
        c.begin_turn(until());
        c.begin_turn(said(&["budget", "city"]));
        c.set("budget", &json!(5000)).unwrap();
        c.set("city", &json!("Pune")).unwrap();
        assert_eq!(c.current(), "offer_pro");
        c.begin_turn(said(&["plan"]));
        c.set("plan", &json!("pro")).unwrap();
        assert_eq!(c.current(), "closing");
        c
    }

    /// Past the read-back.
    fn at_wrapup() -> Conversation {
        let c = at_closing();
        c.take_say_now();
        c.turn_over(true);
        c.begin_turn(yes());
        assert_eq!(c.current(), "wrapup");
        c.turn_over(true);
        c
    }

    #[test]
    fn definitions_are_checked() {
        assert!(sale().check().is_ok());
        assert!(ConversationDef::default().check().is_ok(), "off: nothing to check");
        let bad = |change: fn(&mut ConversationDef), says: &str| {
            let mut d = sale();
            change(&mut d);
            let e = d.check().unwrap_err();
            assert!(e.contains(says), "{e}");
        };
        bad(|d| d.nodes.retain(|n| n.name != OFF_TOPIC), "mandatory");
        bad(|d| d.nodes[1].next = "nowhere".into(), "unknown");
        bad(|d| d.nodes[1].next = String::new(), "needs a next");
        bad(|d| d.nodes[1].say = "Both.".into(), "either");
        bad(|d| d.nodes[1].collects = vec!["price".into()], "unknown variable");
        bad(|d| d.nodes[7].next = ACKNOWLEDGE.into(), "outside the flow");
        bad(|d| d.branches[0].otherwise = String::new(), "paths and an else");
        bad(|d| d.branches[0].paths[0].condition = "price > 1".into(), "unknown variable");
        bad(|d| d.nodes[1].next = "closing".into(), "never be reached");
        bad(|d| d.variables[3].required = true, "no node collects it");
        bad(|d| d.branches[0].otherwise = "route".into(), "without passing a node");
        bad(|d| {
            d.forks.push(ForkDef { name: "f".into(), work: vec![], gather: "g".into(), ..Default::default() });
            d.gathers.push(GatherDef { name: "g".into(), next: "closing".into(), on_error: ON_FAILURE.into(), ..Default::default() });
            d.nodes[1].next = "f".into();
        }, "no work");
        bad(|d| {
            d.forks.push(ForkDef { name: "f".into(), work: vec![WorkDef { writes: "note".into(), tool: "t".into(), ..Default::default() }], gather: "g".into(), ..Default::default() });
            d.gathers.push(GatherDef { name: "g".into(), next: "closing".into(), on_error: ON_FAILURE.into(), ..Default::default() });
            d.nodes[1].next = "g".into();
        }, "only its fork can");
    }

    #[test]
    fn a_node_goes_to_its_next_when_it_has_what_it_collects() {
        let c = Conversation::new(sale());
        c.begin_turn(Verdict::default());
        assert_eq!(c.current(), ACKNOWLEDGE, "not agreed");
        c.begin_turn(until());
        assert_eq!(c.current(), "discover");
        c.set("budget", &json!("1,500")).unwrap();
        assert_eq!(c.value("budget"), Some(json!(1500.0)), "spoken as text, kept as a number");
        assert_eq!(c.current(), "discover", "the city is still to come");
        c.set("city", &json!("Pune")).unwrap();
        assert_eq!(c.current(), "offer_pro", "the branch took no turn");
    }

    #[test]
    fn a_node_with_nothing_to_get_is_left_at_the_next_turn() {
        let mut d = sale();
        d.nodes[0].until = String::new();
        let c = Conversation::new(d);
        assert_eq!(c.current(), ACKNOWLEDGE);
        c.begin_turn(Verdict::default());
        assert_eq!(c.current(), "discover");
    }

    #[test]
    fn a_concrete_branch_takes_the_first_that_holds_or_else() {
        let b = BranchDef { name: "b".into(), paths: vec![path("budget >= 10 and city", "a"), path("budget >= 5", "b")], otherwise: "c".into(), ..Default::default() };
        let slot = |v: Value| Slot { value: Some(v), status: "set", by_user: true, at: 0, node: String::new(), blocks: false };
        let mut values = Values::new();
        assert_eq!(pick(&b, &values, &Choices::new()), "c");
        values.insert("budget".into(), slot(json!(20)));
        assert_eq!(pick(&b, &values, &Choices::new()), "b", "both conditions, for the first");
        values.insert("city".into(), slot(json!("Pune")));
        assert_eq!(pick(&b, &values, &Choices::new()), "a");
    }

    /// A fuzzy branch after `discover`.
    fn fuzzy_sale() -> ConversationDef {
        let mut d = sale();
        d.branches.push(BranchDef { name: "mood".into(), kind: BranchKind::Fuzzy, paths: vec![path("they are in a hurry", "offer_basic"), path("they want details", "offer_pro")], otherwise: "offer_basic".into(), reads: vec!["city".into()] });
        d.nodes[1].next = "mood".into();
        d.branches.remove(0);
        d
    }

    #[test]
    fn a_fuzzy_branch_is_asked_in_the_turn_that_may_reach_it() {
        let c = Conversation::new(fuzzy_sale());
        assert!(c.questions().branches.is_empty(), "a node stands in the way");
        c.begin_turn(until());
        let asked = c.questions();
        assert_eq!(asked.branches, [("mood".to_string(), vec!["they are in a hurry".to_string(), "they want details".to_string()])]);
        let mut v = said(&["budget", "city"]);
        v.choices.insert("mood".into(), Some(1));
        c.begin_turn(v);
        c.set("budget", &json!(5)).unwrap();
        c.set("city", &json!("Pune")).unwrap();
        assert_eq!(c.current(), "offer_pro");
    }

    #[test]
    fn a_fuzzy_branch_no_option_fits_takes_else_and_never_waits() {
        let c = Conversation::new(fuzzy_sale());
        c.begin_turn(until());
        let mut v = said(&["budget", "city"]);
        v.choices.insert("mood".into(), None);
        c.begin_turn(v);
        c.set("budget", &json!(5)).unwrap();
        c.set("city", &json!("Pune")).unwrap();
        assert_eq!(c.current(), "offer_basic");
    }

    #[test]
    fn a_fuzzy_choice_stands_on_the_way_back_unless_it_rests_on_what_changed() {
        let chosen = |mentioned: &[&str]| {
            let c = Conversation::new(fuzzy_sale());
            c.begin_turn(until());
            let mut v = said(&["budget", "city"]);
            v.choices.insert("mood".into(), Some(1));
            c.begin_turn(v);
            c.set("budget", &json!(5)).unwrap();
            c.set("city", &json!("Pune")).unwrap();
            c.turn_over(true);
            c.begin_turn(said(mentioned));
            c
        };
        let c = chosen(&["budget"]);
        c.set("budget", &json!(6)).unwrap();
        assert_eq!(c.current(), "offer_pro", "it does not read the budget: not even looked at");
        let c = chosen(&["city"]);
        c.set("city", &json!("Goa")).unwrap();
        assert_eq!(c.current(), "offer_basic", "it reads the city: not known any more, so else");
    }

    #[test]
    fn an_until_waits_for_the_values_within_a_node_and_is_spent_on_leaving() {
        let mut d = sale();
        d.nodes[1].until = "ready to go on".into();
        let c = Conversation::new(d);
        c.begin_turn(until());
        assert_eq!(c.current(), "discover");
        c.begin_turn(until());
        assert_eq!(c.current(), "discover", "no values yet");
        c.begin_turn(off());
        c.turn_over(true);
        c.begin_turn(said(&["budget", "city"]));
        c.set("budget", &json!(500)).unwrap();
        c.set("city", &json!("Pune")).unwrap();
        assert_eq!(c.current(), "offer_basic", "it held two turns ago, and an off-topic trip does not lose it");
    }

    #[test]
    fn a_failed_system_1_costs_the_user_nothing() {
        let failed = || Verdict { failed: true, ..Default::default() };
        let c = Conversation::new(sale());
        for _ in 0..10 {
            c.begin_turn(failed());
        }
        assert_eq!(c.current(), ACKNOWLEDGE, "no budget used up");
        c.begin_turn(said(&["budget"]));
        c.set("budget", &json!(500)).unwrap();
        c.begin_turn(failed());
        c.set("budget", &json!(900)).unwrap();
        assert_eq!(c.value("budget"), Some(json!(900)), "nothing checked it: the LLM is trusted");
        assert!(c.take_prepared("words").failed, "no verdict on a turn is a failure");
    }

    #[test]
    fn values_are_validated_and_lists_can_change() {
        let c = Conversation::new(sale());
        assert!(c.set("budget", &json!("a lot")).unwrap_err().contains("number"));
        assert!(c.set("plan", &json!("gold")).unwrap_err().contains("basic, pro"));
        assert!(c.set("nope", &json!("x")).is_err());
        c.set("extras", &json!("wifi")).unwrap();
        c.set("extras", &json!("wifi")).unwrap();
        c.set("extras", &json!("tv")).unwrap();
        assert_eq!(c.value("extras"), Some(json!(["wifi", "tv"])), "a list grows, without doubles");
        c.call("set_extras", r#"{"value":"wifi","action":"remove"}"#).unwrap();
        assert_eq!(c.value("extras"), Some(json!(["tv"])));
        assert!(c.call("set_extras", r#"{"value":"wifi","action":"remove"}"#).unwrap().result.contains("not in"));
        c.call("set_extras", r#"{"value":"gym","action":"replace"}"#).unwrap();
        assert_eq!(c.value("extras"), Some(json!(["gym"])));
    }

    #[test]
    fn budgets_end_the_call_but_the_answer_that_hits_one_still_counts() {
        let c = Conversation::new(sale());
        for _ in 0..3 {
            c.begin_turn(Verdict::default());
        }
        assert_eq!(c.current(), ON_FAILURE);
        assert_eq!(c.questions(), Questions::default(), "nothing to ask at the end");

        let c = Conversation::new(sale());
        c.begin_turn(until());
        for _ in 0..3 {
            c.begin_turn(Verdict::default());
        }
        c.begin_turn(said(&["budget", "city"]));
        assert_eq!(c.current(), "discover", "not failed before the tools ran");
        c.set("budget", &json!(500)).unwrap();
        c.set("city", &json!("Pune")).unwrap();
        assert_eq!(c.current(), "offer_basic");

        let mut d = sale();
        d.call_turn_budget = 1;
        d.nodes[0].turn_budget = 0;
        let c = Conversation::new(d);
        c.begin_turn(Verdict::default());
        assert_eq!(c.current(), ACKNOWLEDGE);
        c.begin_turn(Verdict::default());
        assert_eq!(c.current(), ON_FAILURE);
    }

    #[test]
    fn off_topic_is_one_reply_and_spares_the_budget() {
        let c = Conversation::new(sale());
        c.begin_turn(Verdict::default()); // 1 of 2
        c.begin_turn(off());
        assert_eq!(c.current(), OFF_TOPIC);
        assert!(c.section().contains("steer back to this: Greet."), "{}", c.section());
        c.turn_over(true);
        assert_eq!(c.current(), ACKNOWLEDGE, "back as soon as the reply is over");
        c.begin_turn(Verdict::default());
        assert_eq!(c.current(), ACKNOWLEDGE, "that is turn 2 of 2 here");
        c.begin_turn(Verdict::default());
        assert_eq!(c.current(), ON_FAILURE, "the trip neither used nor reset the budget");
        // Its own budget is for turns in a row.
        let c = Conversation::new(sale());
        c.begin_turn(off());
        c.turn_over(false);
        assert_eq!(c.current(), ACKNOWLEDGE, "cut off: back all the same");
        c.begin_turn(off());
        assert_eq!(c.current(), ON_FAILURE, "budget of 1, second in a row");
        // Giving a value is not going off topic.
        let c = Conversation::new(sale());
        c.begin_turn(Verdict { off_topic: true, mentioned: vec!["budget".into()], ..Default::default() });
        assert_eq!(c.current(), ACKNOWLEDGE);
    }

    #[test]
    fn only_what_the_node_collects_or_what_is_being_changed_is_forced() {
        let c = Conversation::new(sale());
        c.begin_turn(Verdict { until: true, mentioned: vec!["budget".into(), "plan".into(), "unknown".into()], ..Default::default() });
        assert_eq!(c.current(), "discover");
        assert_eq!(c.forced(), ["set_budget"], "the plan is for later: only offered");
        let bad = c.call("set_budget", r#"{"value":"lots"}"#).unwrap();
        assert!(bad.result.contains("error") && !bad.stop);
        assert!(c.forced().is_empty(), "the error goes back to the LLM: not forced again");
        c.set("budget", &json!(5)).unwrap();
        c.begin_turn(said(&["budget"]));
        assert_eq!(c.forced(), ["set_budget"], "a change is forced");
        assert!(c.call("weather", "{}").is_none(), "not one of ours");
    }

    #[test]
    fn a_wrong_mention_records_nothing() {
        let c = Conversation::new(sale());
        c.begin_turn(until());
        c.begin_turn(said(&["budget"]));
        assert!(!c.call("set_budget", r#"{"status":"not_said"}"#).unwrap().result.contains("error"));
        assert_eq!(c.status("budget"), None);
        assert!(c.forced().is_empty());
    }

    #[test]
    fn a_value_said_in_a_fixed_reply_node_is_saved_first() {
        let mut d = sale();
        d.nodes[0] = NodeDef { name: ACKNOWLEDGE.into(), say: "Hi, is now good?".into(), turn_budget: 3, collects: vec!["budget".into()], until: "agreed to talk".into(), next: "discover".into(), ..Default::default() };
        let c = Conversation::new(d);
        c.begin_turn(said(&["budget"]));
        assert!(c.silent(), "the tools run before the fixed reply");
        assert!(c.call("set_budget", r#"{"value":500}"#).unwrap().stop, "no words wanted from the LLM");
        c.settle_turn();
        assert_eq!(c.value("budget"), Some(json!(500)));
        assert_eq!(c.take_reply().as_deref(), Some("Hi, is now good?"));
        c.begin_turn(Verdict::default());
        assert!(!c.silent(), "nothing mentioned: no LLM at all");
    }

    #[test]
    fn an_unheard_reply_takes_the_whole_turn_back() {
        let c = Conversation::new(sale());
        c.begin_turn(until());
        c.turn_over(true);
        c.begin_turn(said(&["budget", "city"]));
        c.set("budget", &json!(500)).unwrap();
        c.set("city", &json!("Pune")).unwrap();
        assert_eq!(c.current(), "offer_basic");
        c.undo_turn();
        assert_eq!(c.current(), "discover");
        assert_eq!(c.value("budget"), None, "those words go round again");
        assert!(c.decisions().iter().any(|d| d.superseded && d.from == "route"), "and the journal keeps what happened");
    }

    #[test]
    fn a_cut_off_reply_keeps_the_values() {
        let c = Conversation::new(sale());
        c.begin_turn(said(&["budget"]));
        c.set("budget", &json!(500)).unwrap();
        c.set("plan", &json!("pro")).unwrap();
        c.turn_over(false);
        assert_eq!(c.value("budget"), Some(json!(500)));
        assert_eq!(c.value("plan"), Some(json!("pro")));
    }

    #[test]
    fn words_over_a_reply_go_with_the_next_judgement() {
        let c = Conversation::new(sale());
        c.overhear("I live ");
        c.overhear("in Pune.");
        assert_eq!(c.questions().earlier, "I live in Pune.");
        assert_eq!(c.take_overheard().as_deref(), Some("I live in Pune."));
        assert_eq!(c.take_overheard(), None, "once");
        c.prepare("yes", yes());
        assert!(c.prepared_moves("yes") && !c.prepared_moves("no"));
        assert!(c.take_prepared("yes and no").failed, "other words: no verdict");
        c.prepare("yes", yes());
        assert_eq!(c.take_prepared("yes"), yes());
    }

    #[test]
    fn the_llm_cannot_overwrite_what_the_user_said() {
        let c = Conversation::new(sale());
        c.begin_turn(said(&["budget"]));
        c.set("budget", &json!(500)).unwrap();
        c.begin_turn(Verdict::default());
        assert!(c.set("budget", &json!(900)).unwrap_err().contains("not changed"));
        assert_eq!(c.value("budget"), Some(json!(500)));
        c.begin_turn(said(&["budget"]));
        c.set("budget", &json!(900)).unwrap();
        assert_eq!(c.value("budget"), Some(json!(900)));
    }

    #[test]
    fn an_optional_refusal_is_saved_and_the_call_goes_on() {
        let c = Conversation::new(sale());
        c.begin_turn(until());
        c.begin_turn(said(&["budget", "city"]));
        c.set("budget", &json!(5000)).unwrap();
        assert!(!c.call("set_city", r#"{"status":"refused"}"#).unwrap().result.contains("error"));
        assert_eq!(c.status("city"), Some("refused"));
        assert_eq!(c.current(), "offer_pro");
        assert!(c.section().contains("city = refused"));
    }

    #[test]
    fn a_required_refusal_warns_once_then_ends_the_call() {
        let required = || {
            let mut d = sale();
            d.variables[1].required = true;
            let c = Conversation::new(d);
            c.begin_turn(until());
            c.begin_turn(said(&["city"]));
            c
        };
        let c = required();
        let first = c.call("set_city", r#"{"status":"refused"}"#).unwrap();
        assert!(first.result.contains("warn_the_user"), "{}", first.result);
        c.call("set_city", r#"{"status":"refused"}"#).unwrap();
        assert_eq!(c.current(), "discover", "the same turn, called twice: one refusal");
        assert!(c.section().contains("cannot go on without it"));
        c.begin_turn(said(&["city"]));
        c.call("set_city", r#"{"status":"refused"}"#).unwrap();
        assert_eq!(c.current(), ON_FAILURE);
        // Given after the warning: it goes on.
        let c = required();
        c.call("set_city", r#"{"status":"refused"}"#).unwrap();
        c.begin_turn(said(&["budget", "city"]));
        c.set("budget", &json!(5000)).unwrap();
        c.set("city", &json!("Pune")).unwrap();
        assert_eq!(c.current(), "offer_pro");
    }

    #[test]
    fn a_required_value_is_warned_about_before_the_budget_ends_the_call() {
        let mut d = sale();
        d.variables[1].required = true;
        d.nodes[1].turn_budget = 2;
        d.nodes[1].say = "What city?".into();
        d.nodes[1].instruction = String::new();
        let c = Conversation::new(d);
        c.begin_turn(until());
        c.begin_turn(Verdict::default());
        assert_eq!(c.take_reply().as_deref(), Some("What city?"));
        c.begin_turn(Verdict::default());
        assert_eq!(c.take_reply(), None, "the LLM warns, even in a fixed-reply node");
        assert!(c.section().contains("still need city"), "{}", c.section());
        c.begin_turn(Verdict::default());
        assert_eq!(c.current(), ON_FAILURE);
    }

    #[test]
    fn a_node_cannot_be_left_until_its_read_back_is_heard_and_confirmed() {
        let c = at_closing();
        let line = "Let me read that back: budget 5000, plan pro. Is that right?";
        assert_eq!(c.take_say_now().as_deref(), Some(line), "from the values, not the LLM");
        c.turn_over(false); // cut off
        c.begin_turn(yes());
        assert_eq!(c.current(), "closing", "a yes to words not heard does not count");
        assert_eq!(c.take_reply().as_deref(), Some(line), "so it is read again");
        c.turn_over(true);
        assert_eq!(c.questions().confirm, line);
        c.begin_turn(Verdict::default());
        assert_eq!(c.current(), "closing", "no yes");
        assert_eq!(c.take_reply(), None, "the LLM deals with what they said");
        assert!(c.section().contains("not confirmed"));
        c.turn_over(true);
        c.begin_turn(yes());
        assert_eq!(c.current(), "wrapup");
    }

    #[tokio::test]
    async fn words_over_a_read_back_wait_for_its_end() {
        let c = std::sync::Arc::new(at_closing());
        let line = c.take_say_now().unwrap();
        let waiting = tokio::spawn({
            let c = c.clone();
            async move { c.read_back_played().await }
        });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "on air");
        c.reply_played("Some earlier reply.");
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "another reply's end is not its end");
        c.reply_played(&format!("Sure.  {line}"));
        waiting.await.unwrap();
        c.begin_turn(yes());
        assert_eq!(c.current(), "wrapup", "said over it, and it played to its end");
        let c = std::sync::Arc::new(at_closing());
        c.take_say_now();
        c.turn_over(false);
        c.read_back_played().await;
        c.begin_turn(yes());
        assert_eq!(c.current(), "closing", "cut off: the wait ends, and the yes does not count");
    }

    #[test]
    fn a_change_no_step_reads_moves_nothing() {
        let c = at_closing();
        let before = c.decisions();
        c.begin_turn(said(&["note"]));
        c.set("note", &json!("call after six")).unwrap();
        c.begin_turn(said(&["note"]));
        c.set("note", &json!("call after seven")).unwrap();
        assert_eq!(c.current(), "closing");
        assert_eq!(c.decisions(), before, "every step stands");
    }

    #[test]
    fn a_change_that_flips_nothing_stays_put() {
        let c = at_closing();
        c.begin_turn(said(&["city"]));
        c.set("city", &json!("Goa")).unwrap();
        assert_eq!(c.current(), "closing");
        assert!(c.decisions().iter().all(|d| !d.superseded));
    }

    #[test]
    fn a_confirmed_value_that_changes_is_read_back_even_if_the_way_on_still_holds() {
        let c = at_wrapup();
        c.begin_turn(said(&["budget"]));
        c.set("budget", &json!(6000)).unwrap();
        assert_eq!(c.current(), "closing", "budget >= 1000 still holds, but what was confirmed changed");
        assert!(c.take_say_now().unwrap().contains("budget 6000"));
        let d = c.decisions();
        assert!(d.iter().any(|d| d.from == "route" && d.to == "offer_pro" && !d.superseded), "the earlier steps stand");
        assert!(d.iter().any(|d| d.from == "closing" && d.superseded));
    }

    #[test]
    fn a_flip_goes_back_to_its_root_and_forward_past_what_still_holds() {
        let c = at_closing();
        c.turn_over(true);
        c.begin_turn(said(&["budget"]));
        c.set("budget", &json!(500)).unwrap();
        assert_eq!(c.current(), "offer_basic", "back to the branch, the other way; never asks the city or agreement again");
        assert_eq!(c.value("plan"), None, "set after the flip, by a node no longer on the way: put aside");
        assert_eq!(c.value("city"), Some(json!("Pune")), "from before the flip: kept");
        let d = c.decisions();
        assert!(d[0].from == ACKNOWLEDGE && !d[0].superseded, "before the flip: stands");
        assert!(d.iter().any(|d| d.from == "route" && d.to == "offer_pro" && d.superseded), "the old path is kept, superseded");
        assert!(d.iter().any(|d| d.from == "route" && d.to == "offer_basic" && !d.superseded));
        c.begin_turn(said(&["plan"]));
        c.set("plan", &json!("basic")).unwrap();
        assert_eq!(c.current(), "closing");
        assert!(c.take_say_now().unwrap().contains("budget 500, plan basic"), "the new values are read back");
    }

    #[test]
    fn the_same_node_on_the_way_back_keeps_its_answer_without_asking() {
        let mut d = sale();
        d.branches[0].otherwise = "offer_pro".into();
        d.branches[0].paths[0].to = "offer_basic".into();
        d.branches[0].paths[0].condition = "city == Pune".into();
        d.nodes[2].collects = vec!["note".into()];
        d.nodes[3].collects = vec!["plan".into()];
        d.nodes[3].next = "offer_pro".into();
        let c = Conversation::new(d);
        c.begin_turn(until());
        c.begin_turn(said(&["budget", "city"]));
        c.set("budget", &json!(5)).unwrap();
        c.set("city", &json!("Goa")).unwrap();
        assert_eq!(c.current(), "offer_pro");
        c.begin_turn(said(&["note"]));
        c.set("note", &json!("soon")).unwrap();
        assert_eq!(c.current(), "closing");
        // Another route, through the same node.
        c.begin_turn(said(&["city"]));
        c.set("city", &json!("Pune")).unwrap();
        assert_eq!(c.current(), "offer_basic");
        c.begin_turn(said(&["plan"]));
        c.set("plan", &json!("basic")).unwrap();
        assert_eq!(c.value("note"), Some(json!("soon")), "offer_pro asks the same again: its answer stands");
        assert_eq!(c.current(), "closing", "and it is not asked");
    }

    #[test]
    fn refusing_a_value_given_before_asks_to_keep_the_old_one() {
        let refused = || {
            let c = at_closing();
            c.turn_over(true);
            c.begin_turn(said(&["budget"]));
            c.set("budget", &json!(500)).unwrap();
            assert_eq!(c.current(), "offer_basic");
            assert_eq!(c.value("plan"), None);
            c.begin_turn(said(&["plan"]));
            let told = c.call("set_plan", r#"{"status":"refused"}"#).unwrap();
            assert!(told.result.contains("keep using the earlier one, pro"), "{}", told.result);
            assert_eq!(c.status("plan"), None, "nothing decided yet");
            assert_eq!(c.take_reply(), None, "the LLM asks");
            c.turn_over(true);
            assert!(c.questions().confirm.contains("earlier plan, pro"), "{:?}", c.questions().confirm);
            c
        };
        // They agree: it goes with it. (Basic's node then wants `plan` only, so on.)
        let c = refused();
        c.begin_turn(yes());
        assert_eq!(c.value("plan"), Some(json!("pro")));
        assert_eq!(c.current(), "closing");
        // They do not: unknown.
        let c = refused();
        c.begin_turn(Verdict::default());
        assert_eq!(c.status("plan"), Some("unknown"));
        assert_eq!(c.value("plan"), None);
        // Or they give a new one.
        let c = refused();
        c.begin_turn(said(&["plan"]));
        c.set("plan", &json!("basic")).unwrap();
        assert_eq!(c.value("plan"), Some(json!("basic")));
        // Or refuse once more: unknown.
        let c = refused();
        c.begin_turn(said(&["plan"]));
        c.call("set_plan", r#"{"status":"refused"}"#).unwrap();
        assert_eq!(c.status("plan"), Some("unknown"));
    }

    #[test]
    fn nothing_goes_back_past_what_cannot_be_undone() {
        let mut d = sale();
        d.nodes[2].irreversible = true;
        let c = Conversation::new(d);
        c.begin_turn(until());
        c.begin_turn(said(&["budget", "city"]));
        c.set("budget", &json!(5000)).unwrap();
        c.set("city", &json!("Pune")).unwrap();
        assert_eq!(c.current(), "offer_pro");
        c.begin_turn(said(&["budget"]));
        let e = c.set("budget", &json!(500)).unwrap_err();
        assert!(e.contains("already done"), "{e}");
        assert_eq!(c.value("budget"), Some(json!(5000)), "and the value stays");
        assert_eq!(c.current(), "offer_pro");
    }

    #[test]
    fn endless_changes_end_the_call() {
        let c = Conversation::new(sale());
        c.begin_turn(until());
        c.begin_turn(said(&["city"]));
        c.set("city", &json!("Pune")).unwrap();
        for n in 0..12 {
            c.begin_turn(said(&["budget"]));
            c.set("budget", &json!(if n % 2 == 0 { 5000 } else { 500 })).unwrap();
        }
        assert_eq!(c.current(), ON_FAILURE);
    }

    /// `discover` → fork (quote by tool, tax by LLM) → gather (calc) → `offer_pro`.
    fn working(calc: &str, prompt: &str) -> ConversationDef {
        let mut d = sale();
        d.variables.extend([var("quote", VarKind::Number), var("tax", VarKind::Number), var("total", VarKind::Number)]);
        d.nodes[1].next = "price".into();
        d.nodes[2].next = "closing".into();
        d.forks.push(ForkDef {
            name: "price".into(),
            say: "One moment.".into(),
            work: vec![WorkDef { writes: "quote".into(), tool: "get_quote".into(), args: r#"{"city":"@city"}"#.into(), ..Default::default() }, WorkDef { writes: "tax".into(), prompt: "Tax on @budget?".into(), ..Default::default() }],
            gather: "sum".into(),
            ..Default::default()
        });
        d.gathers.push(GatherDef { name: "sum".into(), calc: calc.into(), prompt: prompt.into(), writes: "total".into(), next: "route".into(), on_error: ON_FAILURE.into(), ..Default::default() });
        d
    }

    fn at_fork(d: ConversationDef) -> Conversation {
        let c = Conversation::new(d);
        c.begin_turn(until());
        c.begin_turn(said(&["budget", "city"]));
        c.set("budget", &json!(5000)).unwrap();
        c.set("city", &json!("Pune")).unwrap();
        c
    }

    fn results(quote: &str, tax: &str) -> Vec<(String, Result<String, String>, u64)> {
        vec![("quote".into(), Ok(quote.into()), 1), ("tax".into(), Ok(tax.into()), 1)]
    }

    #[test]
    fn work_runs_silently_and_is_gathered_by_calculation() {
        let d = working("(@quote + @tax) * 2", "");
        assert!(d.check().is_ok(), "{:?}", d.check());
        let c = at_fork(d);
        assert_eq!(c.current(), "price");
        let job = c.work_due().unwrap();
        assert_eq!(job.say, "One moment.");
        assert_eq!(job.tasks[0].what, TaskKind::Tool { name: "get_quote".into(), args: r#"{"city":"Pune"}"#.into() });
        assert_eq!(job.tasks[1].what, TaskKind::Prompt("Tax on 5000?".into()));
        assert_eq!(c.work_done(results("10", "5")), None, "a calculation needs no LLM");
        assert_eq!(c.value("total"), Some(json!(30.0)));
        assert_eq!(c.current(), "offer_pro", "gather → branch → node");
        assert!(c.work_due().is_none());
    }

    #[test]
    fn a_gather_can_put_all_its_inputs_in_one_prompt() {
        let c = at_fork(working("", "Total of @quote and @tax?"));
        c.work_due().unwrap();
        assert_eq!(c.work_done(results("10", "5")).as_deref(), Some("Total of 10 and 5?"));
        assert_eq!(c.current(), "sum");
        c.gathered(Ok(" 15 ".into()));
        assert_eq!(c.value("total"), Some(json!(15.0)));
        assert_eq!(c.current(), "offer_pro");
    }

    #[test]
    fn failed_work_goes_to_on_error_and_never_uses_part_of_it() {
        let c = at_fork(working("@quote + @tax", ""));
        c.work_due().unwrap();
        assert_eq!(c.work_done(vec![("quote".into(), Err("down".into()), 1), ("tax".into(), Ok("5".into()), 1)]), None);
        assert_eq!(c.current(), ON_FAILURE);
        assert_eq!(c.value("total"), None);
        // A result that is not its variable's kind fails it too.
        let c = at_fork(working("@quote + @tax", ""));
        c.work_due().unwrap();
        c.work_done(results("about ten", "5"));
        assert_eq!(c.current(), ON_FAILURE);
    }

    #[test]
    fn work_cut_off_half_way_is_still_due() {
        let c = at_fork(working("@quote + @tax", ""));
        assert!(c.work_due().is_some());
        c.turn_over(false);
        c.begin_turn(Verdict::default());
        assert!(c.work_due().is_some(), "not done: it runs next");
        assert_eq!(c.take_reply(), None);
    }

    #[test]
    fn a_change_runs_only_the_work_whose_inputs_changed() {
        let c = at_fork(working("@quote + @tax", ""));
        c.work_due().unwrap();
        c.work_done(results("10", "5"));
        assert_eq!(c.value("total"), Some(json!(15.0)));
        c.turn_over(true);
        c.begin_turn(said(&["budget"]));
        c.set("budget", &json!(6000)).unwrap();
        assert_eq!(c.current(), "price", "back to the fork that read it");
        assert_eq!(c.value("total"), None, "made from it: cleared");
        let job = c.work_due().unwrap();
        assert_eq!(job.tasks[0].what, TaskKind::Done("10".into()), "the city did not change: no second call");
        assert_eq!(job.tasks[1].what, TaskKind::Prompt("Tax on 6000?".into()));
        c.work_done(results("10", "7"));
        assert_eq!(c.value("total"), Some(json!(17.0)));
        assert_eq!(c.current(), "offer_pro");
    }

    #[test]
    fn work_marked_irreversible_never_runs_twice() {
        let mut d = working("@quote + @tax", "");
        d.forks[0].irreversible = true;
        let c = at_fork(d);
        c.work_due().unwrap();
        c.work_done(results("10", "5"));
        c.begin_turn(said(&["budget"]));
        assert!(c.set("budget", &json!(6000)).unwrap_err().contains("already done"));
        assert_eq!(c.value("budget"), Some(json!(5000)));
    }

    #[test]
    fn work_stops_the_llm_and_its_variables_are_not_offered() {
        let c = Conversation::new(working("@quote + @tax", ""));
        c.begin_turn(until());
        c.begin_turn(said(&["budget", "city"]));
        c.call("set_budget", r#"{"value":5}"#).unwrap();
        assert!(c.call("set_city", r#"{"value":"Pune"}"#).unwrap().stop);
        let tools = c.declarations().iter().map(|t| t["function"]["name"].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>();
        assert!(tools.contains(&"set_budget".to_string()) && !tools.contains(&"set_quote".to_string()));
        assert!(c.call("set_total", r#"{"value":1}"#).is_none());
        assert!(c.questions().variables.iter().all(|(n, _)| n != "quote"), "the user cannot say it");
    }

    #[test]
    fn sums_are_worked_out() {
        assert_eq!(calculate("2 + 3 * 4"), Ok(14.0));
        assert_eq!(calculate("(2 + 3) * -4 / 2"), Ok(-10.0));
        assert_eq!(calculate("1,000 - 1"), Ok(999.0));
        assert!(calculate("").is_err() && calculate("2 +").is_err() && calculate("1 / 0").is_err() && calculate("(1").is_err() && calculate("cats").is_err());
    }

    #[test]
    fn the_section_says_what_is_missing() {
        let c = Conversation::new(sale());
        c.begin_turn(until());
        c.set("city", &json!("Pune")).unwrap();
        let s = c.section();
        assert!(s.contains("`discover`") && s.contains("Get budget and city.") && s.contains("city = Pune"), "{s}");
        assert!(s.contains("budget (the budget)") && !s.contains("get: city"), "{s}");
    }
}
