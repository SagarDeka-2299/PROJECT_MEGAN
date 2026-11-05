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
//! - **Gather**: where paths meet: many ways in, one `next`. Deterministic: it may
//!   fill in a template or calculate. What it can't make stays unset, and a branch
//!   after it can look at that.
//!
//! Conditions and calculations are typed: see [`crate::expr`].
//!
//! - **Ai**: one call to the model, silent: a prompt, maybe a tool it must call,
//!   a variable for the answer. On to `next`, or `on_error`.
//!
//! Every other element has one way in, and only a branch or a fork has several out
//! (an AI call also has its failure line).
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
/// The built-in flow's name, which no other flow can take.
pub const EXAMPLE: &str = "Example: book a demo";

/// Goings back allowed in one call, before it counts as failed.
const MAX_REWINDS: u32 = 5;

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConversationDef {
    /// What the app calls this flow.
    pub name: String,
    /// User turns allowed in the whole call (0: no limit).
    pub call_turn_budget: u32,
    pub variables: Vec<VariableDef>,
    pub nodes: Vec<NodeDef>,
    pub branches: Vec<BranchDef>,
    pub forks: Vec<ForkDef>,
    pub gathers: Vec<GatherDef>,
    pub ais: Vec<AiDef>,
    /// Named structures that `custom` variables are shaped like.
    pub schemas: Vec<SchemaDef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VarKind {
    #[default]
    String,
    Number,
    Label,
    List,
    Map,
    Custom,
}

/// A named arrangement of variables, which can hold other schemas.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SchemaDef {
    pub name: String,
    pub fields: Vec<VariableDef>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VariableDef {
    pub name: String,
    pub kind: VarKind,
    /// What it means: the LLM and system 1 go by this.
    pub description: String,
    /// The allowed values of a `label`, or of a list of them.
    pub labels: Vec<String>,
    /// What a `list` holds: a primary type, never a list.
    pub item: VarKind,
    /// Lists are one level deep now; flows saved before still load.
    #[serde(rename = "dimension", skip_serializing)]
    old_dimension: u32,
    /// What a `map` is keyed by: text or a number.
    pub key: VarKind,
    /// What a `map` holds for each key: a primary type.
    pub value: VarKind,
    /// The schema of a `custom` variable.
    pub schema: String,
    /// What it holds until it is given. `None`: null, for a nullable one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default = "yes")]
    pub nullable: bool,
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
    /// is left as soon as a reply of its own has played to its end.
    pub until: String,
    /// Variables `until` rests on: it is asked again when they change.
    pub until_reads: Vec<String>,
    /// No leaving until the values are read aloud and the user says yes.
    pub confirm: bool,
    /// The read-back (`@name` as in `say`; empty: the names and their values).
    pub confirm_say: String,
    /// Its replies are said in full, whatever the user says over them.
    #[serde(alias = "through")]
    pub uninterruptible: bool,
    pub next: String,
    /// Where it sits in the flow editor: `[x, y]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 2]>,
    /// Everything can be undone now; flows saved before still load.
    #[serde(rename = "irreversible", skip_serializing)]
    old_irreversible: bool,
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
    /// Where it sits in the flow editor: `[x, y]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 2]>,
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
    pub work: Vec<WorkDef>,
    pub gather: String,
    /// Where it sits in the flow editor: `[x, y]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 2]>,
    /// As in [`NodeDef`].
    #[serde(rename = "irreversible", skip_serializing)]
    old_irreversible: bool,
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
    /// Where it sits in the flow editor, once dragged: `[x, y]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 2]>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct GatherDef {
    pub name: String,
    /// Text with `@name` filled in…
    pub template: String,
    /// …or a calculation: `+ - * /` and brackets over `@name` and numbers.
    pub calc: String,
    pub writes: String,
    /// For the whole of the work of a fork that leads here (0: 10 s).
    pub timeout_ms: u64,
    pub next: String,
    /// Where it sits in the flow editor: `[x, y]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 2]>,
    /// Flows saved when a gather could call the model: see [`ConversationDef::upgrade`].
    #[serde(rename = "prompt", skip_serializing)]
    old_prompt: String,
    #[serde(rename = "on_error", skip_serializing)]
    old_on_error: String,
}

/// One silent call to the model.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AiDef {
    pub name: String,
    pub prompt: String,
    /// A tool the model must call before it answers (empty: none).
    pub tool: String,
    pub writes: String,
    /// 0: 10 s.
    pub timeout_ms: u64,
    pub next: String,
    pub on_error: String,
    /// Where it sits in the flow editor: `[x, y]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 2]>,
}

/// Saved call flows, in today's shape whatever shape they were saved in.
pub fn upgraded<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<ConversationDef>, D::Error> {
    let mut flows = Vec::<ConversationDef>::deserialize(d)?;
    flows.iter_mut().for_each(ConversationDef::upgrade);
    Ok(flows)
}

#[derive(Clone, Copy)]
enum Step<'a> {
    Node(&'a NodeDef),
    Branch(&'a BranchDef),
    Fork(&'a ForkDef),
    Gather(&'a GatherDef),
    Ai(&'a AiDef),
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
            BranchKind::Concrete => self.paths.iter().flat_map(|p| mentioned_in(&p.condition)).collect(),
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
        [mentioned_in(&self.template), mentioned_in(&self.calc)].concat()
    }
}

impl ConversationDef {
    /// A gather that called the model becomes a gather and an AI call after it, and
    /// a step with several ways in gets a gather before it.
    pub fn upgrade(&mut self) {
        let vars = self.variables.clone();
        for p in self.branches.iter_mut().filter(|b| b.kind == BranchKind::Concrete).flat_map(|b| &mut b.paths) {
            if !p.condition.contains('@') && !p.condition.trim().is_empty() {
                p.condition = old_condition(&p.condition, &vars);
            }
        }
        let mut ais = Vec::new();
        for g in &mut self.gathers {
            let (prompt, on_error) = (std::mem::take(&mut g.old_prompt), std::mem::take(&mut g.old_on_error));
            if !prompt.trim().is_empty() {
                let name = format!("{}_ai", g.name);
                let position = g.position.map(|[x, y]| [x + 340.0, y]);
                ais.push(AiDef { prompt, writes: std::mem::take(&mut g.writes), timeout_ms: g.timeout_ms, next: std::mem::replace(&mut g.next, name.clone()), on_error, name, position, ..Default::default() });
            }
        }
        self.ais.extend(ais);
        let crowded: Vec<String> = self.names().into_iter().filter(|n| !matches!(self.step(n), Some(Step::Gather(_))) && self.ways_in(n) > 1).map(str::to_string).collect();
        for name in crowded {
            let join = format!("{name}_join");
            let links = self.nodes.iter_mut().map(|n| &mut n.next)
                .chain(self.branches.iter_mut().flat_map(|b| b.paths.iter_mut().map(|p| &mut p.to).chain([&mut b.otherwise])))
                .chain(self.gathers.iter_mut().map(|g| &mut g.next))
                .chain(self.ais.iter_mut().flat_map(|a| [&mut a.next, &mut a.on_error]));
            links.filter(|to| **to == name).for_each(|to| *to = join.clone());
            let position = match self.step(&name) {
                Some(Step::Node(n)) => n.position,
                Some(Step::Branch(b)) => b.position,
                Some(Step::Fork(f)) => f.position,
                Some(Step::Ai(a)) => a.position,
                _ => None,
            };
            self.gathers.push(GatherDef { name: join, next: name, position: position.map(|[x, y]| [x - 170.0, y - 170.0]), ..Default::default() });
        }
    }

    fn ways_in(&self, name: &str) -> usize {
        self.names().iter().flat_map(|from| self.after(from)).filter(|to| *to == name).count()
    }

    /// The flow every account has: built in, so it can't be changed or deleted.
    /// It shows every element: a branch, parallel work, gathers and an AI call.
    pub fn example() -> Self {
        let var = |name: &str, kind, description: &str, required| VariableDef { name: name.into(), kind, description: description.into(), required, nullable: true, ..Default::default() };
        let node = |name: &str, instruction: &str, say: &str, turn_budget, next: &str| NodeDef { name: name.into(), instruction: instruction.into(), say: say.into(), turn_budget, next: next.into(), ..Default::default() };
        let collects = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        Self {
            name: EXAMPLE.into(),
            call_turn_budget: 20,
            variables: vec![
                var("first_name", VarKind::String, "the caller's first name", true),
                var("team_size", VarKind::Number, "how many people are on the caller's team", true),
                var("slot", VarKind::String, "the day and time the caller wants for the demo", true),
                var("benefit", VarKind::String, "what a large team gains from the product", false),
                var("rollout", VarKind::String, "how a large team would roll the product out", false),
                var("draft", VarKind::String, "the two points about a large team, side by side", false),
                var("pitch", VarKind::String, "one sentence to tell a large team", false),
            ],
            nodes: vec![
                NodeDef { uninterruptible: true, ..node(ACKNOWLEDGE, "", "Hi, this is Maya from Acme. Do you have a minute to book your demo?", 0, "get_details") },
                NodeDef { collects: collects(&["first_name", "team_size"]), ..node("get_details", "Find out the caller's first name and how many people are on their team. Ask for one thing at a time, in one short sentence.", "", 6, "team_size_check") },
                NodeDef { until: "the caller has heard it and responded".into(), until_reads: vec![], ..node("share_pitch", "Tell the caller this in one short sentence: @pitch", "", 2, "ready_to_book") },
                NodeDef { collects: collects(&["slot"]), confirm: true, confirm_say: "So that's @first_name, for a demo on @slot. Is that right?".into(), ..node("book_slot", "Find out which day and time suit @first_name for the demo, in one short sentence.", "", 5, ON_SUCCESS) },
                node(OFF_TOPIC, "Answer in a few words, then steer back to booking the demo. One short sentence.", "", 2, ""),
                node(ON_FAILURE, "", "No problem, we'll try another time. Goodbye!", 0, ""),
                node(ON_SUCCESS, "", "You're booked, @first_name, for @slot. Goodbye!", 0, ""),
            ],
            branches: vec![BranchDef {
                name: "team_size_check".into(),
                kind: BranchKind::Concrete,
                paths: vec![PathDef { condition: "@team_size >= 50".into(), to: "prepare_pitch".into() }],
                otherwise: "ready_to_book".into(),
                ..Default::default()
            }],
            forks: vec![ForkDef {
                name: "prepare_pitch".into(),
                say: "Give me a moment.".into(),
                work: vec![
                    WorkDef { writes: "benefit".into(), prompt: "In six words, say what a team of @team_size people gains from shared call notes.".into(), ..Default::default() },
                    WorkDef { writes: "rollout".into(), prompt: "In six words, say how a team of @team_size people could start with shared call notes.".into(), ..Default::default() },
                ],
                gather: "combine_pitch".into(),
                ..Default::default()
            }],
            gathers: vec![
                GatherDef { name: "combine_pitch".into(), template: "@benefit. @rollout.".into(), writes: "draft".into(), timeout_ms: 8000, next: "write_pitch".into(), ..Default::default() },
                GatherDef { name: "ready_to_book".into(), next: "book_slot".into(), ..Default::default() },
            ],
            ais: vec![AiDef {
                name: "write_pitch".into(),
                prompt: "Join these into one friendly spoken sentence: @draft".into(),
                writes: "pitch".into(),
                timeout_ms: 8000,
                next: "share_pitch".into(),
                on_error: "ready_to_book".into(),
                ..Default::default()
            }],
            schemas: Vec::new(),
        }
    }

    /// What a variable, or `@var.field` inside one, is.
    pub fn var_type(&self, path: &str) -> Option<crate::expr::VarTy> {
        let mut parts = path.split('.');
        let root = parts.next()?;
        let mut v = self.variables.iter().find(|v| v.name == root)?;
        for field in parts {
            if v.kind == VarKind::Map {
                return Some(crate::expr::VarTy { ty: primary_type(v, v.value), nullable: true }); // any key may be missing
            }
            v = self.schemas.iter().find(|s| v.kind == VarKind::Custom && s.name == v.schema)?.fields.iter().find(|f| f.name == field)?;
        }
        Some(crate::expr::VarTy { ty: type_of(v), nullable: v.nullable })
    }

    /// The value of a path, going by these values: what was said, or the default.
    fn value_in(&self, values: &Values, path: &str) -> Option<Value> {
        let mut parts = path.split('.');
        let root = parts.next()?;
        let var = self.variables.iter().find(|v| v.name == root)?;
        let mut value = values.get(root).and_then(|s| s.value.clone()).or_else(|| var.default.clone())?;
        for field in parts {
            value = value.get(field)?.clone();
        }
        Some(value)
    }

    /// Can a variable or a schema's field be this type?
    fn check_type(&self, v: &VariableDef, what: &str) -> Result<(), String> {
        let primary = match v.kind {
            VarKind::List => v.item,
            VarKind::Map => v.value,
            kind => kind,
        };
        if matches!(v.item, VarKind::List | VarKind::Map | VarKind::Custom) {
            return Err(format!("{what}: a list holds text, numbers or labels"));
        }
        if !matches!(v.key, VarKind::String | VarKind::Number) {
            return Err(format!("{what}: a map's keys are text or numbers"));
        }
        if matches!(v.value, VarKind::List | VarKind::Map | VarKind::Custom) {
            return Err(format!("{what}: a map holds text, numbers or labels"));
        }
        if primary == VarKind::Label && v.labels.is_empty() {
            return Err(format!("{what} is a label with no labels"));
        }
        if v.kind == VarKind::Custom && !self.schemas.iter().any(|s| s.name == v.schema) {
            return Err(format!("{what}: no schema named `{}`", v.schema));
        }
        match &v.default {
            Some(default) => coerce(&self.schemas, v, default, "replace", Vec::new()).map(|_| ()).map_err(|e| format!("{what}: its default doesn't fit: {e}")),
            None if v.nullable => Ok(()),
            None => Err(format!("{what} can't be null, so it needs a default")),
        }
    }

    /// The schemas are well made, and none holds itself.
    fn check_schemas(&self) -> Result<(), String> {
        for (i, s) in self.schemas.iter().enumerate() {
            if !valid_name(&s.name) {
                return Err(format!("schema `{}`: a name is letters, digits or _", s.name));
            }
            if self.schemas[..i].iter().any(|o| o.name == s.name) {
                return Err(format!("two schemas are named `{}`", s.name));
            }
            if s.fields.is_empty() {
                return Err(format!("schema `{}` has no fields", s.name));
            }
            for (j, f) in s.fields.iter().enumerate() {
                if !valid_name(&f.name) || s.fields[..j].iter().any(|o| o.name == f.name) {
                    return Err(format!("schema `{}`: field names must be unique: letters, digits or _", s.name));
                }
            }
        }
        for s in &self.schemas {
            let mut todo: Vec<&str> = vec![&s.name];
            let mut seen = BTreeSet::new();
            while let Some(at) = todo.pop() {
                for f in self.schemas.iter().filter(|o| o.name == at).flat_map(|o| &o.fields).filter(|f| f.kind == VarKind::Custom) {
                    if f.schema == s.name {
                        return Err(format!("schema `{}` holds itself", s.name));
                    }
                    if seen.insert(f.schema.as_str()) {
                        todo.push(&f.schema);
                    }
                }
            }
        }
        for s in &self.schemas {
            for f in &s.fields {
                self.check_type(f, &format!("schema `{}`, field `{}`", s.name, f.name))?;
            }
        }
        Ok(())
    }

    fn step(&self, name: &str) -> Option<Step<'_>> {
        self.nodes.iter().find(|n| n.name == name).map(Step::Node)
            .or_else(|| self.branches.iter().find(|b| b.name == name).map(Step::Branch))
            .or_else(|| self.forks.iter().find(|f| f.name == name).map(Step::Fork))
            .or_else(|| self.gathers.iter().find(|g| g.name == name).map(Step::Gather))
            .or_else(|| self.ais.iter().find(|a| a.name == name).map(Step::Ai))
    }

    fn after(&self, name: &str) -> Vec<&str> {
        match self.step(name) {
            Some(Step::Node(n)) => vec![n.next.as_str()],
            Some(Step::Branch(b)) => b.paths.iter().map(|p| p.to.as_str()).chain([b.otherwise.as_str()]).collect(),
            Some(Step::Fork(f)) => vec![f.gather.as_str()],
            Some(Step::Gather(g)) => vec![g.next.as_str()],
            Some(Step::Ai(a)) => vec![a.next.as_str(), a.on_error.as_str()],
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
            Some(Step::Ai(a)) => mentioned_in(&a.prompt),
            None => Vec::new(),
        }
    }

    /// Written by work, not said by the user.
    fn computed(&self, name: &str) -> bool {
        self.forks.iter().flat_map(|f| &f.work).any(|w| w.writes == name) || self.gathers.iter().any(|g| g.writes == name) || self.ais.iter().any(|a| a.writes == name)
    }

    fn names(&self) -> Vec<&str> {
        let nodes = self.nodes.iter().map(|n| n.name.as_str());
        let branches = self.branches.iter().map(|b| b.name.as_str());
        let forks = self.forks.iter().map(|f| f.name.as_str());
        nodes.chain(branches).chain(forks).chain(self.gathers.iter().map(|g| g.name.as_str())).chain(self.ais.iter().map(|a| a.name.as_str())).collect()
    }

    /// The tools its forks and AI calls use, for the application to check.
    pub fn tools(&self) -> impl Iterator<Item = &str> {
        self.forks.iter().flat_map(|f| &f.work).map(|w| w.tool.as_str()).chain(self.ais.iter().map(|a| a.tool.as_str())).filter(|t| !t.is_empty())
    }

    /// What is wrong with it, if anything.
    pub fn check(&self) -> Result<(), String> {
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
        }
        self.check_schemas()?;
        for v in &self.variables {
            self.check_type(v, &format!("conversation variable `{}`", v.name))?;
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
        // Everyone goes to a place that exists; a fork goes to a gather.
        for from in &names {
            let fork = matches!(self.step(from), Some(Step::Fork(_)));
            for to in self.after(from) {
                match self.step(to) {
                    None => return Err(format!("`{from}` goes to unknown `{to}`")),
                    Some(Step::Gather(_)) => {}
                    Some(_) if fork => return Err(format!("fork `{from}` must go to a gather, not `{to}`")),
                    Some(_) if self.ways_in(to) > 1 => return Err(format!("`{to}` has several ways in: they must meet at a gather first")),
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
            if b.kind == BranchKind::Concrete {
                for p in &b.paths {
                    crate::expr::condition(&p.condition).and_then(|c| c.check(&|path| self.var_type(path))).map_err(|e| format!("branch `{}`: {e}", b.name))?;
                }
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
            if g.next.is_empty() {
                return Err(format!("gather `{}` needs a next", g.name));
            }
            if !g.template.trim().is_empty() && !g.calc.trim().is_empty() {
                return Err(format!("gather `{}`: a template or a calc, not both", g.name));
            }
            if g.template.trim().is_empty() && g.calc.trim().is_empty() {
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
            if !g.calc.trim().is_empty() {
                crate::expr::calculation(&g.calc).and_then(|c| c.check(&|path| self.var_type(path))).map_err(|e| format!("gather `{}`: {e}", g.name))?;
                if self.var_type(&g.writes).is_none_or(|t| t.ty != crate::expr::Ty::Number) {
                    return Err(format!("gather `{}`: a calculation's result needs a number variable", g.name));
                }
            }
        }
        for a in &self.ais {
            if a.next.is_empty() || a.on_error.is_empty() {
                return Err(format!("AI call `{}` needs a next and an on_error", a.name));
            }
            if a.prompt.trim().is_empty() {
                return Err(format!("AI call `{}` needs a prompt", a.name));
            }
            known(&a.writes, &format!("AI call `{}`", a.name))?;
            if !writers.insert(a.writes.as_str()) {
                return Err(format!("two pieces of work write `{}`", a.writes));
            }
            for v in mentioned_in(&a.prompt) {
                known(&v, &format!("AI call `{}`", a.name))?;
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
    /// A prompt, and a tool the model must call before it answers.
    PromptWith { prompt: String, tool: String },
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
    /// A reply played to its end at this node.
    played_here: bool,
    /// Its fixed line went out.
    line_said: bool,
    /// The closing words were asked for.
    closing: bool,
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
            played_here: false,
            line_said: false,
            closing: false,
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
        // Its condition holds, yet a value is missing: system 1 may have missed it, so it is asked for now.
        if let Some(n) = self.node(&i.current).filter(|n| !n.until.trim().is_empty() && i.held.contains(&n.until)) {
            let missing: Vec<String> = n.collects.iter().filter(|v| !i.values.contains_key(*v)).cloned().collect();
            i.pending.extend(missing);
        }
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
        i.played_here = false;
        i.line_said = false;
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
            return i.played_here; // it had its say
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
                    let to = pick(&self.def, b, &i.values, &i.chosen).to_string();
                    let why = b.paths.iter().find(|p| p.to == to).map_or("else".to_string(), |p| p.condition.clone());
                    self.take(i, &to, b.reads().into_iter().collect(), None, None, &why);
                }
                Some(Step::Fork(_)) => {
                    i.work_due = true;
                    return;
                }
                Some(Step::Gather(g)) if g.next.is_empty() => return,
                Some(Step::Gather(g)) => {
                    self.combine(i, g);
                    self.take(i, &g.next, g.reads().into_iter().collect(), None, None, "gathered");
                }
                Some(Step::Ai(a)) => {
                    let reads = mentioned_in(&a.prompt);
                    if reads.iter().all(|n| self.known_value(i, n)) {
                        i.work_due = true;
                        return;
                    }
                    self.take(i, &a.on_error, reads.into_iter().collect(), None, None, "a value it needs is missing");
                }
                None => return,
            }
        }
    }

    fn ask_to_confirm(&self, i: &mut Inner, n: &NodeDef, values: Vec<(String, String)>) {
        let text = if n.confirm_say.trim().is_empty() {
            let list: Vec<String> = values.iter().map(|(v, shown)| format!("{} {shown}", v.replace('_', " "))).collect();
            format!("Let me read that back: {}. Is that right?", list.join(", "))
        } else {
            self.fill(&n.confirm_say, i, n)
        };
        // Its words can read more than it collects: a yes is to what was last read.
        if i.read_back.as_ref().is_some_and(|r| r.node == n.name && r.values == values && r.text == text) {
            return;
        }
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
        self.def.var_type(name).map(|_| self.def.value_in(&i.values, name).as_ref().map_or(String::new(), text))
    }

    /// A fixed line is said once: after that the LLM answers what they said.
    /// Off topic is one reply, whenever it comes.
    fn say(&self, i: &Inner) -> Option<String> {
        let n = self.node(&i.current)?;
        (!n.say.trim().is_empty() && (!i.line_said || n.name == OFF_TOPIC)).then(|| self.fill(&n.say, i, n))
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

    /// The fixed reply of the current node: it goes out now.
    pub fn fixed_reply(&self) -> Option<String> {
        let mut i = self.lock();
        let text = self.say(&i)?;
        i.line_said = true;
        Some(text)
    }

    /// The call reached its end with no reply on its way to close it: once.
    pub fn closing_due(&self) -> bool {
        let mut i = self.lock();
        let due = terminal(&i.current) && !i.played_here && !i.end_told && !i.closing;
        i.closing |= due;
        due
    }

    /// The current node's replies are said to their end.
    pub fn uninterruptible_here(&self) -> bool {
        self.node(&self.lock().current).is_some_and(|n| n.uninterruptible)
    }

    /// This turn's fixed reply, if it has one: it goes out now.
    pub fn take_reply(&self) -> Option<String> {
        let mut i = self.lock();
        i.say_now = false;
        let text = self.reply(&i)?;
        match i.read_back.as_mut().filter(|r| r.text == text) {
            Some(r) => r.spoken = true,
            None => i.line_said = true,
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

    /// The work of the fork or AI call we are at, if some is due. It stays due
    /// until [`Self::work_done`]: cut off half way, it runs again.
    pub fn work_due(&self) -> Option<Job> {
        let i = self.lock();
        if !i.work_due {
            return None;
        }
        let render = |t: &str| expand(t, &|name| self.variable(&i, name));
        let reused = |writes: &str, given: &str| i.results.get(writes).filter(|(g, _)| g == given).map(|(_, r)| TaskKind::Done(r.clone()));
        let seconds = |timeout: u64| std::time::Duration::from_millis(if timeout == 0 { 10_000 } else { timeout });
        match self.def.step(&i.current) {
            Some(Step::Fork(f)) => {
                let tasks = f.work.iter().map(|w| {
                    let given = if w.tool.is_empty() { render(&w.prompt) } else { render(&w.args) };
                    let what = reused(&w.writes, &given).unwrap_or_else(|| if w.tool.is_empty() { TaskKind::Prompt(given) } else { TaskKind::Tool { name: w.tool.clone(), args: given } });
                    Task { writes: w.writes.clone(), what }
                });
                let timeout = self.def.gathers.iter().find(|g| g.name == f.gather).map_or(0, |g| g.timeout_ms);
                Some(Job { say: f.say.clone(), timeout: seconds(timeout), tasks: tasks.collect() })
            }
            Some(Step::Ai(a)) => {
                let given = render(&a.prompt);
                let what = reused(&a.writes, &given).unwrap_or_else(|| if a.tool.is_empty() { TaskKind::Prompt(given) } else { TaskKind::PromptWith { prompt: given, tool: a.tool.clone() } });
                Some(Job { say: String::new(), timeout: seconds(a.timeout_ms), tasks: vec![Task { writes: a.writes.clone(), what }] })
            }
            _ => None,
        }
    }

    /// The results of [`Self::work_due`]'s work, in its order. What failed is left
    /// unset: nothing goes on with an old answer.
    pub fn work_done(&self, results: Vec<(String, Result<String, String>, u64)>) {
        let mut guard = self.lock();
        let i = &mut *guard;
        let step = self.def.step(&i.current);
        if !matches!(step, Some(Step::Fork(_) | Step::Ai(_))) {
            return;
        }
        i.work_due = false;
        let mut failed = None;
        for (writes, result, ms) in results {
            let given = match step {
                Some(Step::Fork(f)) => f.work.iter().find(|w| w.writes == writes).map_or(String::new(), |w| expand(if w.tool.is_empty() { &w.prompt } else { &w.args }, &|n| self.variable(i, n))),
                Some(Step::Ai(a)) => expand(&a.prompt, &|n| self.variable(i, n)),
                _ => String::new(),
            };
            let reused = i.results.get(&writes).is_some_and(|(g, r)| *g == given && result.as_ref().is_ok_and(|x| x == r));
            i.emit(SessionEvent::StateWork { name: writes.clone(), ok: result.is_ok(), reused, ms });
            match result.and_then(|r| self.write(i, &writes, &r).map(|()| r)) {
                Ok(r) => {
                    i.results.insert(writes, (given, r));
                }
                Err(e) => {
                    self.unset(i, &writes, &e);
                    failed = Some(e);
                }
            }
        }
        let name = i.current.clone();
        let reads = self.def.reads_of(&name).into_iter().collect();
        match step {
            Some(Step::Fork(f)) => self.take(i, &f.gather, reads, None, None, "work done"),
            Some(Step::Ai(a)) => match failed {
                None => self.take(i, &a.next, reads, None, None, "answered"),
                Some(e) => self.take(i, &a.on_error, reads, None, None, &e),
            },
            _ => {}
        }
        self.advance(i);
    }

    /// What a gather makes: if a value it needs is missing, or it can't be made,
    /// its variable stays unset and the call goes on.
    fn combine(&self, i: &mut Inner, g: &GatherDef) {
        if g.writes.is_empty() {
            return;
        }
        let made = if !g.reads().iter().all(|n| self.known_value(i, n)) {
            Err("a value it needs is missing".to_string())
        } else if g.calc.trim().is_empty() {
            Ok(expand(&g.template, &|n| self.variable(i, n)))
        } else {
            crate::expr::calculation(&g.calc).and_then(|c| c.value(&|path| self.def.value_in(&i.values, path))).map(|n| text(&json!(n)))
        };
        if let Err(e) = made.and_then(|r| self.write(i, &g.writes, &r)) {
            i.emit(SessionEvent::StateWork { name: g.writes.clone(), ok: false, reused: false, ms: 0 });
            self.unset(i, &g.writes, &e);
        }
    }

    fn known_value(&self, i: &Inner, name: &str) -> bool {
        self.def.value_in(&i.values, name).is_some()
    }

    fn unset(&self, i: &mut Inner, name: &str, why: &str) {
        i.results.remove(name);
        if i.values.remove(name).is_some() {
            i.emit(SessionEvent::StateVariableCleared { name: name.to_string(), reason: why.to_string() });
        }
    }

    /// Work's result, into its variable.
    fn write(&self, i: &mut Inner, name: &str, raw: &str) -> Result<(), String> {
        let v = self.def.variables.iter().find(|v| v.name == name).ok_or_else(|| format!("no variable named {name}"))?;
        let list = i.values.get(name).and_then(|s| s.value.as_ref()).and_then(Value::as_array).cloned().unwrap_or_default();
        let value = coerce(&self.def.schemas, v, &json!(raw.trim()), "replace", list)?;
        i.emit(SessionEvent::StateVariableSet { name: name.to_string(), value: text(&value) });
        let slot = Slot { value: Some(value), status: "set", by_user: false, at: i.decisions.len(), node: i.current.clone(), blocks: false };
        i.values.insert(name.to_string(), slot);
        Ok(())
    }

    /// One reply played to its end, with more maybe behind it.
    pub fn reply_played(&self, said: &str) {
        let flat = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut i = self.lock();
        i.played_here = true;
        if let Some(r) = i.read_back.as_mut().filter(|r| r.spoken && flat(said).ends_with(&flat(&r.text))) {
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
    /// topic is one reply: back now. Played to its end, what the node waited for
    /// is checked again; cut off, what the user says next is still for this node.
    /// A call at its end is told so, once.
    pub fn turn_over(&self, played: bool) {
        let mut i = self.lock();
        if let Some(r) = i.read_back.as_mut().filter(|r| r.spoken) {
            r.heard |= played;
            r.spoken = false;
            self.played.notify_one();
        }
        i.saved = None;
        self.back_from_off_topic(&mut i);
        if played && i.played_here {
            self.advance(&mut i);
        }
        // Reached just now, with nothing said here yet: its closing words come first.
        if terminal(&i.current) && played && !i.played_here {
            return;
        }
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
        let value = coerce(&self.def.schemas, v, raw, action, list)?;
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
            let ais = self.def.ais.iter().map(|a| (a.writes.clone(), mentioned_in(&a.prompt)));
            let more: Vec<String> = works.chain(gathers).chain(ais).filter(|(w, reads)| !w.is_empty() && !all.contains(w) && reads.iter().any(|r| all.contains(r))).map(|(w, _)| w).collect();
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
            Some(Step::Branch(b)) => pick(&self.def, b, values, chosen) == d.to,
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
        let mut out = format!("Conversation state: you are in `{}`.\n{}", n.name, self.fill(n.instruction.trim(), &i, n));
        if let Some(say) = self.say(&i).filter(|_| self.must_warn(&i)) {
            out.push_str(&format!("Your usual line here: {say}"));
        } else if !n.say.trim().is_empty() && self.say(&i).is_none() {
            out.push_str(&format!("You already said: \"{}\". Don't repeat it word for word: answer what they just said in a few words, then come back to it.", self.fill(&n.say, &i, n)));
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
/// A value of a primary type.
fn primary(v: &VariableDef, kind: VarKind, raw: &Value) -> Result<Value, String> {
    let name = &v.name;
    Ok(match (kind, raw) {
        (VarKind::Number, Value::Number(_)) => raw.clone(),
        (VarKind::Number, Value::String(s)) => json!(s.replace(',', "").trim().parse::<f64>().map_err(|_| format!("{name} must be a number, not {s:?}"))?),
        (VarKind::Number, _) => return Err(format!("{name} must be a number")),
        (VarKind::Label, Value::String(s)) if v.labels.contains(s) => raw.clone(),
        (VarKind::Label, _) => return Err(format!("{name} must be one of: {}", v.labels.join(", "))),
        (_, Value::String(s)) if !s.trim().is_empty() => raw.clone(),
        _ => return Err(format!("{name} must be non-empty text")),
    })
}

/// Given as text (work's results are), a structure is its JSON.
fn parsed(raw: &Value) -> Value {
    raw.as_str().filter(|s| s.trim_start().starts_with(['[', '{'])).and_then(|s| serde_json::from_str(s).ok()).unwrap_or_else(|| raw.clone())
}

fn coerce(schemas: &[SchemaDef], v: &VariableDef, raw: &Value, action: &str, mut list: Vec<Value>) -> Result<Value, String> {
    let name = &v.name;
    match v.kind {
        VarKind::List => {
            if let Value::Array(items) = parsed(raw) {
                return Ok(Value::Array(items.iter().map(|x| primary(v, v.item, x)).collect::<Result<_, _>>()?));
            }
            let item = primary(v, v.item, raw)?;
            match action {
                "replace" => list = vec![item],
                "remove" if !list.contains(&item) => return Err(format!("{item} is not in {name}")),
                "remove" => list.retain(|x| *x != item),
                _ if !list.contains(&item) => list.push(item), // a retried call must not add it twice
                _ => {}
            }
            Ok(Value::Array(list))
        }
        VarKind::Map => {
            let raw = parsed(raw);
            let Value::Object(given) = &raw else { return Err(format!("{name} must be a map of keys to values")) };
            let mut out = serde_json::Map::new();
            for (k, x) in given {
                if k.trim().is_empty() || (v.key == VarKind::Number && k.trim().parse::<f64>().is_err()) {
                    return Err(format!("{k:?} can't be a key of {name}"));
                }
                out.insert(k.clone(), primary(v, v.value, x)?);
            }
            Ok(Value::Object(out))
        }
        VarKind::Custom => {
            let schema = schemas.iter().find(|s| s.name == v.schema).ok_or(format!("no schema named {}", v.schema))?;
            let raw = parsed(raw);
            let Value::Object(given) = &raw else { return Err(format!("{name} must have the fields of {}", schema.name)) };
            if let Some(extra) = given.keys().find(|k| !schema.fields.iter().any(|f| f.name == **k)) {
                return Err(format!("{name} has no field {extra}"));
            }
            let mut out = serde_json::Map::new();
            for f in &schema.fields {
                match given.get(&f.name).filter(|x| !x.is_null()).or(f.default.as_ref()) {
                    Some(x) => {
                        out.insert(f.name.clone(), coerce(schemas, f, x, "replace", Vec::new())?);
                    }
                    None if f.required => return Err(format!("{name} needs its {}", f.name)),
                    None => {}
                }
            }
            Ok(Value::Object(out))
        }
        kind => primary(v, kind, raw),
    }
}

fn primary_type(v: &VariableDef, kind: VarKind) -> crate::expr::Ty {
    use crate::expr::Ty;
    match kind {
        VarKind::Number => Ty::Number,
        VarKind::Label => Ty::Label(v.labels.clone()),
        _ => Ty::Text,
    }
}

/// What the type checker knows of a variable.
fn type_of(v: &VariableDef) -> crate::expr::Ty {
    use crate::expr::Ty;
    match v.kind {
        VarKind::Custom | VarKind::Map => Ty::Object,
        VarKind::List => Ty::List(Box::new(primary_type(v, v.item))),
        kind => primary_type(v, kind),
    }
}

/// What the LLM is told a value looks like.
fn json_schema(schemas: &[SchemaDef], v: &VariableDef) -> Value {
    let one = |kind: VarKind| match kind {
        VarKind::Number => json!({ "type": "number" }),
        VarKind::Label => json!({ "type": "string", "enum": v.labels }),
        _ => json!({ "type": "string" }),
    };
    match v.kind {
        VarKind::Custom => {
            let fields = schemas.iter().find(|s| s.name == v.schema).map_or(&[][..], |s| &s.fields);
            let properties: serde_json::Map<String, Value> = fields.iter().map(|f| {
                let mut p = json_schema(schemas, f);
                if !f.description.is_empty() {
                    p["description"] = json!(f.description);
                }
                (f.name.clone(), p)
            }).collect();
            let required: Vec<&str> = fields.iter().filter(|f| f.required).map(|f| f.name.as_str()).collect();
            json!({ "type": "object", "properties": properties, "required": required })
        }
        VarKind::Map => {
            let what = if v.key == VarKind::Number { "Its keys are numbers. Give the whole map." } else { "Give the whole map." };
            json!({ "type": "object", "additionalProperties": one(v.value), "description": what })
        }
        VarKind::List => {
            let mut item = one(v.item);
            item["description"] = json!("one item");
            item
        }
        kind => one(kind),
    }
}

/// What a `confirm` node reads back: what it collects, or every value when it
/// collects nothing.
fn read_out(n: &NodeDef, values: &Values, vars: &[VariableDef]) -> Vec<(String, String)> {
    vars.iter().filter(|v| n.collects.is_empty() || n.collects.contains(&v.name)).filter_map(|v| values.get(&v.name).map(|s| (v.name.clone(), s.show()))).collect()
}

fn collected(n: &NodeDef, values: &Values) -> bool {
    n.collects.iter().all(|v| values.get(v).is_some_and(|s| s.value.is_some() || !s.blocks))
}

fn pick<'a>(def: &ConversationDef, b: &'a BranchDef, values: &Values, chosen: &Choices) -> &'a str {
    let holds = |p: &PathDef| crate::expr::condition(&p.condition).is_ok_and(|c| c.holds(&|path| def.value_in(values, path)));
    let path = match b.kind {
        BranchKind::Concrete => b.paths.iter().find(|p| holds(p)),
        BranchKind::Fuzzy => chosen.get(&b.name).copied().flatten().and_then(|i| b.paths.get(i)),
    };
    path.map_or(b.otherwise.as_str(), |p| p.to.as_str())
}

/// A condition from before they were typed: `size >= 5 and city`.
fn old_condition(all: &str, vars: &[VariableDef]) -> String {
    let one = |when: &str| {
        let (var, op) = parts(when);
        match op {
            None => format!("@{var} != null"),
            Some((op, want)) if vars.iter().any(|v| v.name == var && v.kind == VarKind::Number) || want.parse::<f64>().is_ok() => format!("@{var} {op} {want}"),
            Some((op, want)) => format!("@{var} {op} \"{want}\""),
        }
    };
    conditions(all).map(one).collect::<Vec<_>>().join(" && ")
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

impl LocalTools for Conversation {
    fn declarations(&self) -> Vec<Value> {
        self.def.variables.iter().filter(|v| !self.def.computed(&v.name)).map(|v| {
            let value = json_schema(&self.def.schemas, v);
            let mut properties = json!({
                "value": value,
                "status": { "type": "string", "enum": ["refused", "unknown", "not_said"], "description": "instead of a value: the user will not give it, does not know it, or did not actually say anything about it" },
            });
            if v.kind == VarKind::List {
                properties["action"] = json!({ "type": "string", "enum": ["add", "remove", "replace"], "description": "what to do with the item; add if not given" });
            }
            json!({ "type": "function", "function": {
                "name": format!("set_{}", v.name),
                "description": format!("Record {}: {}. Only what the user really said: never guess a value.{}", v.name, v.description, if v.kind == VarKind::Custom { " Fill in every field they mentioned, nested ones too." } else { "" }),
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
        VariableDef { name: name.into(), kind, description: format!("the {name}"), nullable: true, ..Default::default() }
    }

    fn path(condition: &str, to: &str) -> PathDef {
        PathDef { condition: condition.into(), to: to.into() }
    }

    /// agree → budget and city → route → a plan (pro, or basic) → read-back → done.
    fn sale() -> ConversationDef {
        ConversationDef {
            name: "test".into(),
            call_turn_budget: 0,
            variables: vec![
                var("budget", VarKind::Number),
                var("city", VarKind::String),
                VariableDef { name: "plan".into(), kind: VarKind::Label, description: "the plan".into(), labels: vec!["basic".into(), "pro".into()], nullable: true, ..Default::default() },
                var("note", VarKind::String),
                var("extras", VarKind::List),
            ],
            nodes: vec![
                NodeDef { until: "agreed to talk".into(), ..node(ACKNOWLEDGE, "Greet.", 2, &[], "discover") },
                node("discover", "Get budget and city.", 3, &["budget", "city"], "route"),
                node("offer_pro", "Offer basic or pro.", 0, &["plan"], "to_closing"),
                node("offer_basic", "Offer basic.", 0, &["plan"], "to_closing"),
                NodeDef { confirm: true, ..node("closing", "Close.", 0, &["budget", "plan"], "wrapup") },
                NodeDef { until: "said goodbye".into(), ..node("wrapup", "Wrap up.", 0, &[], ON_SUCCESS) },
                node(OFF_TOPIC, "Steer back.", 1, &[], ""),
                node(ON_FAILURE, "Say goodbye.", 0, &[], ""),
                NodeDef { name: ON_SUCCESS.into(), say: "Done, @plan at @budget.".into(), ..Default::default() },
            ],
            branches: vec![BranchDef { name: "route".into(), paths: vec![path("@budget >= 1000", "offer_pro")], otherwise: "offer_basic".into(), ..Default::default() }],
            gathers: vec![GatherDef { name: "to_closing".into(), next: "closing".into(), ..Default::default() }],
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
    fn the_example_is_always_valid() {
        let example = ConversationDef::example();
        example.check().unwrap();
        assert!(!example.branches.is_empty() && !example.forks.is_empty() && !example.gathers.is_empty() && !example.ais.is_empty(), "it shows every element");
    }

    #[test]
    fn definitions_are_checked() {
        assert!(sale().check().is_ok());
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
        bad(|d| d.branches[0].paths[0].condition = "@price > 1".into(), "unknown variable");
        bad(|d| d.branches[0].paths[0].condition = "@budget > \"big\"".into(), "needs numbers");
        bad(|d| d.variables[0].nullable = false, "needs a default");
        bad(|d| d.variables[0].default = Some(json!("lots")), "default doesn't fit");
        bad(|d| d.variables[4].item = VarKind::List, "a list holds");
        bad(|d| d.variables[0].kind = VarKind::Custom, "no schema");
        bad(|d| d.nodes[1].next = "to_closing".into(), "never be reached");
        bad(|d| d.variables[3].required = true, "no node collects it");
        bad(|d| {
            d.nodes[1].next = "to_closing".into();
            d.gathers[0].next = "route".into();
            d.branches[0].otherwise = "to_closing".into();
        }, "without passing a node");
        bad(|d| {
            d.forks.push(ForkDef { name: "f".into(), work: vec![], gather: "g".into(), ..Default::default() });
            d.gathers.push(GatherDef { name: "g".into(), next: "to_closing".into(), ..Default::default() });
            d.nodes[1].next = "f".into();
        }, "no work");
        bad(|d| d.nodes[1].next = "offer_pro".into(), "several ways in");
        bad(|d| d.gathers[0].next = String::new(), "needs a next");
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
    fn a_concrete_branch_takes_the_first_that_holds_or_else() {
        let d = ConversationDef { variables: vec![var("budget", VarKind::Number), var("city", VarKind::String)], ..Default::default() };
        let b = BranchDef { name: "b".into(), paths: vec![path("@budget >= 10 && @city != null", "a"), path("@budget >= 5", "b")], otherwise: "c".into(), ..Default::default() };
        let slot = |v: Value| Slot { value: Some(v), status: "set", by_user: true, at: 0, node: String::new(), blocks: false };
        let mut values = Values::new();
        assert_eq!(pick(&d, &b, &values, &Choices::new()), "c");
        values.insert("budget".into(), slot(json!(20)));
        assert_eq!(pick(&d, &b, &values, &Choices::new()), "b", "both conditions, for the first");
        values.insert("city".into(), slot(json!("Pune")));
        assert_eq!(pick(&d, &b, &values, &Choices::new()), "a");
    }

    #[test]
    fn a_default_is_used_until_a_value_is_given_but_never_counts_as_given() {
        let mut d = sale();
        d.variables[0].default = Some(json!(5000));
        d.nodes[1].next = "route".into();
        let c = Conversation::new(d);
        c.begin_turn(until());
        assert_eq!(c.current(), "discover", "it still asks");
        assert_eq!(c.value("budget"), None);
        assert!(!c.section().contains("budget = "));
        // A condition goes by the default.
        let d = ConversationDef { variables: vec![VariableDef { default: Some(json!(5000)), ..var("budget", VarKind::Number) }], ..Default::default() };
        let b = BranchDef { name: "b".into(), paths: vec![path("@budget >= 1000", "a")], otherwise: "c".into(), ..Default::default() };
        assert_eq!(pick(&d, &b, &Values::new(), &Choices::new()), "a");
    }

    #[test]
    fn a_list_holds_its_own_type_one_level_deep() {
        let schemas = [];
        let numbers = VariableDef { item: VarKind::Number, ..var("sizes", VarKind::List) };
        assert_eq!(coerce(&schemas, &numbers, &json!("3"), "add", vec![json!(1)]), Ok(json!([1, 3.0])));
        assert!(coerce(&schemas, &numbers, &json!("many"), "add", vec![]).is_err());
        let labels = VariableDef { item: VarKind::Label, labels: vec!["a".into()], ..var("picks", VarKind::List) };
        assert_eq!(coerce(&schemas, &labels, &json!("a"), "add", vec![]), Ok(json!(["a"])));
        assert!(coerce(&schemas, &labels, &json!("b"), "add", vec![]).is_err());
        assert_eq!(coerce(&schemas, &numbers, &json!([1, "2"]), "replace", vec![]), Ok(json!([1, 2.0])), "all of it at once");
        assert_eq!(coerce(&schemas, &numbers, &json!("[1]"), "replace", vec![]), Ok(json!([1])), "from work: as text");
        assert!(coerce(&schemas, &numbers, &json!([[1, 2]]), "replace", vec![]).is_err(), "one level deep");
    }

    #[test]
    fn a_map_goes_from_its_key_type_to_its_value_type() {
        let schemas = [];
        let prices = VariableDef { key: VarKind::String, value: VarKind::Number, ..var("prices", VarKind::Map) };
        assert_eq!(coerce(&schemas, &prices, &json!({ "apple": 3, "pear": "4" }), "replace", vec![]), Ok(json!({ "apple": 3, "pear": 4.0 })));
        assert_eq!(coerce(&schemas, &prices, &json!("{\"apple\": 3}"), "replace", vec![]), Ok(json!({ "apple": 3 })), "from work: as text");
        assert!(coerce(&schemas, &prices, &json!({ "apple": "lots" }), "replace", vec![]).is_err());
        assert!(coerce(&schemas, &prices, &json!(["apple"]), "replace", vec![]).is_err());
        let years = VariableDef { key: VarKind::Number, value: VarKind::Label, labels: vec!["good".into()], ..var("years", VarKind::Map) };
        assert_eq!(coerce(&schemas, &years, &json!({ "2024": "good" }), "replace", vec![]), Ok(json!({ "2024": "good" })));
        assert!(coerce(&schemas, &years, &json!({ "soon": "good" }), "replace", vec![]).unwrap_err().contains("can't be a key"));
        assert!(coerce(&schemas, &years, &json!({ "2024": "bad" }), "replace", vec![]).is_err());
        assert_eq!(json_schema(&schemas, &prices)["additionalProperties"]["type"], "number");
        // Inside a condition: one key at a time, typed by the value.
        let mut d = sale();
        d.variables.push(VariableDef { default: Some(json!({ "apple": 3 })), ..prices });
        assert_eq!(d.check(), Ok(()));
        assert_eq!(d.var_type("prices.apple").map(|t| t.ty), Some(crate::expr::Ty::Number));
        assert_eq!(d.value_in(&Values::new(), "prices.apple"), Some(json!(3)));
        d.branches[0].paths[0].condition = "@prices.apple > 1".into();
        assert_eq!(d.check(), Ok(()));
        d.branches[0].paths[0].condition = "@prices.apple == \"x\"".into();
        assert!(d.check().unwrap_err().contains("different types"));
        d.branches[0].paths[0].condition = "@budget > 1".into();
        d.variables.last_mut().unwrap().value = VarKind::List;
        assert!(d.check().unwrap_err().contains("a map holds"));
    }

    #[test]
    fn a_custom_variable_has_the_shape_of_its_schema() {
        let mut d = sale();
        d.schemas = vec![
            SchemaDef { name: "place".into(), fields: vec![VariableDef { default: Some(json!("IN")), nullable: false, ..var("country", VarKind::String) }, var("city", VarKind::String)] },
            SchemaDef { name: "person".into(), fields: vec![VariableDef { schema: "place".into(), ..var("home", VarKind::Custom) }, VariableDef { required: true, ..var("name", VarKind::String) }] },
        ];
        d.variables.push(VariableDef { schema: "person".into(), ..var("who", VarKind::Custom) });
        d.variables.push(var("place", VarKind::String));
        assert_eq!(d.check(), Ok(()));
        let who = d.variables.iter().find(|v| v.name == "who").unwrap().clone();
        let good = json!({ "name": "Asha", "home": { "city": "Pune" } });
        assert_eq!(coerce(&d.schemas, &who, &good, "replace", vec![]), Ok(json!({ "name": "Asha", "home": { "city": "Pune", "country": "IN" } })), "its default filled in");
        assert!(coerce(&d.schemas, &who, &json!({ "home": {} }), "replace", vec![]).unwrap_err().contains("needs its name"));
        assert!(coerce(&d.schemas, &who, &json!({ "name": "A", "age": 3 }), "replace", vec![]).unwrap_err().contains("no field age"));
        assert_eq!(d.var_type("who.home.city").map(|t| t.ty), Some(crate::expr::Ty::Text));
        assert_eq!(d.var_type("who.nope"), None);
        let schema = json_schema(&d.schemas, &who);
        assert_eq!(schema["properties"]["home"]["properties"]["city"]["type"], "string");
        assert_eq!(schema["required"], json!(["name"]));
        // A template and a condition reach inside.
        d.branches[0].paths[0].condition = "@who.home.city == \"Pune\"".into();
        assert_eq!(d.check(), Ok(()));
        let c = Conversation::new(d.clone());
        c.begin_turn(said(&["who"]));
        let i = c.lock();
        assert_eq!(c.variable(&i, "who.home.city"), Some(String::new()), "known, with nothing in it yet");
        assert_eq!(c.variable(&i, "who.nope"), None);
        drop(i);
        // No schema can hold itself.
        d.schemas[1].fields[0].schema = "person".into();
        assert!(d.check().unwrap_err().contains("holds itself"));
    }

    #[test]
    fn old_conditions_are_upgraded() {
        let vars = [var("size", VarKind::Number), var("city", VarKind::String)];
        assert_eq!(old_condition("size >= 5 and city", &vars), "@size >= 5 && @city != null");
        assert_eq!(old_condition("city == Pune", &vars), "@city == \"Pune\"");
    }

    /// A fuzzy branch after `discover`.
    fn fuzzy_sale() -> ConversationDef {
        let mut d = sale();
        d.branches.push(BranchDef { name: "mood".into(), kind: BranchKind::Fuzzy, paths: vec![path("they are in a hurry", "offer_basic"), path("they want details", "offer_pro")], otherwise: "offer_basic".into(), reads: vec!["city".into()], position: None });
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
    fn a_node_waiting_for_nothing_moves_on_when_its_reply_has_played() {
        let mut d = sale();
        d.nodes[0] = NodeDef { name: ACKNOWLEDGE.into(), say: "Hi, got a minute?".into(), uninterruptible: true, next: "discover".into(), ..Default::default() };
        assert_eq!(d.check(), Ok(()));
        let c = Conversation::new(d.clone());
        assert!(c.uninterruptible_here());
        assert_eq!(c.fixed_reply().as_deref(), Some("Hi, got a minute?"));
        c.reply_played("Hi, got a minute?");
        c.turn_over(true);
        assert_eq!(c.current(), "discover", "the state moves, and nothing is said: the user's turn is next");
        assert_eq!(c.take_reply(), None);
        // Cut off: what they say next is still for this node.
        let c = Conversation::new(d.clone());
        c.fixed_reply();
        c.turn_over(false);
        assert_eq!(c.current(), ACKNOWLEDGE);
        c.begin_turn(Verdict::default());
        assert_eq!(c.current(), ACKNOWLEDGE, "and their reply is answered here");
        c.reply_played("It's about your demo.");
        c.turn_over(true);
        assert_eq!(c.current(), "discover");
        // Reaching the end this way, its closing words are said before the call ends.
        let mut d = sale();
        d.nodes[0] = NodeDef { name: ACKNOWLEDGE.into(), say: "Hi.".into(), next: ON_SUCCESS.into(), ..Default::default() };
        let c = Conversation::new(d);
        let ended = |c: &Conversation| c.lock().end_told;
        c.fixed_reply();
        c.reply_played("Hi.");
        c.turn_over(true);
        assert_eq!(c.current(), ON_SUCCESS);
        assert!(!ended(&c), "not yet");
        assert!(c.closing_due() && !c.closing_due(), "once");
        assert_eq!(c.fixed_reply().as_deref(), Some("Done, @plan at @budget.").map(|_| "Done,  at ."));
        c.reply_played("Done.");
        c.turn_over(true);
        assert!(ended(&c));
        // A filler or an off-topic reply is not its reply.
        let mut d = sale();
        d.nodes[0] = NodeDef { name: ACKNOWLEDGE.into(), say: "Hi, got a minute?".into(), uninterruptible: true, next: "discover".into(), ..Default::default() };
        let c = Conversation::new(d);
        c.fixed_reply();
        c.begin_turn(off());
        assert_eq!(c.current(), OFF_TOPIC);
        c.reply_played("Sure.");
        c.turn_over(true);
        assert_eq!(c.current(), ACKNOWLEDGE, "back, and not past it");
    }

    #[test]
    fn a_read_back_is_read_again_when_its_words_change() {
        let mut d = sale();
        d.nodes[4].confirm_say = "So @city, on @plan. Right?".into();
        d.nodes[4].collects = vec!["plan".into()];
        let c = Conversation::new(d);
        c.begin_turn(until());
        c.begin_turn(said(&["budget", "city"]));
        c.set("budget", &json!(5000)).unwrap();
        c.set("city", &json!("Pune")).unwrap();
        c.begin_turn(said(&["plan"]));
        c.set("plan", &json!("pro")).unwrap();
        assert_eq!(c.current(), "closing");
        assert_eq!(c.take_say_now().as_deref(), Some("So Pune, on pro. Right?"));
        c.turn_over(true);
        c.begin_turn(said(&["city"]));
        c.set("city", &json!("Delhi")).unwrap();
        assert_eq!(c.current(), "closing");
        assert_eq!(c.take_reply().as_deref(), Some("So Delhi, on pro. Right?"), "a yes must be to the new words");
    }

    #[test]
    fn an_instruction_is_given_its_values_and_defaults() {
        let mut d = sale();
        d.variables[3].default = Some(json!("a default note"));
        d.nodes[0].instruction = "Say @note to @city.".into();
        let c = Conversation::new(d);
        assert!(c.section().contains("Say a default note to ."), "{}", c.section());
    }

    #[test]
    fn a_step_whose_condition_holds_saves_what_it_still_collects() {
        let mut d = sale();
        d.nodes[1].until = "they gave their budget".into();
        let c = Conversation::new(d);
        c.begin_turn(until());
        assert_eq!(c.current(), "discover");
        c.begin_turn(Verdict::default());
        assert!(c.forced().is_empty(), "not yet: nothing to save");
        c.begin_turn(until());
        assert_eq!(c.forced(), ["set_budget", "set_city"], "system 1 missed it: the LLM must say, one way or the other");
    }

    #[test]
    fn a_fixed_line_is_said_once_and_then_the_llm_answers() {
        let mut d = sale();
        d.nodes[0] = NodeDef { name: ACKNOWLEDGE.into(), say: "Hi, is now good?".into(), turn_budget: 3, until: "agreed to talk".into(), next: "discover".into(), ..Default::default() };
        let c = Conversation::new(d);
        assert_eq!(c.fixed_reply().as_deref(), Some("Hi, is now good?"), "the call opens with it");
        c.begin_turn(Verdict::default()); // "What is this about?"
        assert_eq!(c.current(), ACKNOWLEDGE);
        assert_eq!(c.take_reply(), None, "not the same line again");
        assert!(c.section().contains("Hi, is now good?") && c.section().contains("Don't repeat it"), "{}", c.section());
    }

    #[test]
    fn a_value_said_in_a_fixed_reply_node_is_saved_by_the_llm() {
        let mut d = sale();
        d.nodes[0] = NodeDef { name: ACKNOWLEDGE.into(), say: "Hi, is now good?".into(), turn_budget: 3, collects: vec!["budget".into()], until: "agreed to talk".into(), next: "discover".into(), ..Default::default() };
        let c = Conversation::new(d);
        c.fixed_reply();
        c.begin_turn(said(&["budget"]));
        assert!(!c.silent(), "the line was said: the LLM saves it and answers");
        c.call("set_budget", r#"{"value":500}"#).unwrap();
        c.settle_turn();
        assert_eq!(c.value("budget"), Some(json!(500)));
        assert_eq!(c.take_reply(), None, "said once: the LLM answers from here");
        c.begin_turn(Verdict::default());
        assert!(!c.silent());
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
        assert_eq!(c.take_reply().as_deref(), Some("What city?"));
        c.begin_turn(Verdict::default());
        assert_eq!(c.take_reply(), None);
        c.begin_turn(Verdict::default());
        assert_eq!(c.take_reply(), None, "the LLM warns");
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
        d.branches[0].paths[0].condition = "@city == \"Pune\"".into();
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
        d.forks.push(ForkDef {
            name: "price".into(),
            say: "One moment.".into(),
            work: vec![WorkDef { writes: "quote".into(), tool: "get_quote".into(), args: r#"{"city":"@city"}"#.into(), ..Default::default() }, WorkDef { writes: "tax".into(), prompt: "Tax on @budget?".into(), ..Default::default() }],
            gather: "sum".into(),
            ..Default::default()
        });
        d.gathers.push(GatherDef { name: "sum".into(), calc: calc.into(), template: prompt.into(), writes: "total".into(), next: "route".into(), ..Default::default() });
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
        c.work_done(results("10", "5"));
        assert_eq!(c.value("total"), Some(json!(30.0)));
        assert_eq!(c.current(), "offer_pro", "gather → branch → node");
        assert!(c.work_due().is_none());
    }

    #[test]
    fn a_gather_fills_in_a_template_without_the_model() {
        let mut d = working("", "@quote and @tax");
        d.variables.iter_mut().find(|v| v.name == "total").unwrap().kind = VarKind::String;
        let c = at_fork(d);
        c.work_due().unwrap();
        c.work_done(results("10", "5"));
        assert_eq!(c.value("total"), Some(json!("10 and 5")));
        assert!(c.work_due().is_none(), "no model");
        // What it can't make stays unset, and the call goes on.
        let c = at_fork(working("", "@quote and @tax"));
        c.work_due().unwrap();
        c.work_done(results("10", "5"));
        assert_eq!(c.value("total"), None, "total is a number: this text isn't one");
        assert_eq!(c.current(), "offer_pro");
    }

    #[test]
    fn failed_work_is_unset_and_a_gather_has_no_failure_line() {
        let c = at_fork(working("@quote + @tax", ""));
        c.work_due().unwrap();
        c.work_done(vec![("quote".into(), Err("down".into()), 1), ("tax".into(), Ok("5".into()), 1)]);
        assert_eq!(c.value("quote"), None);
        assert_eq!(c.value("total"), None, "never from part of the work");
        assert_ne!(c.current(), ON_FAILURE);
        assert!(c.work_due().is_none());
    }

    fn with_ai(tool: &str) -> ConversationDef {
        let mut d = sale();
        d.variables.push(var("summary", VarKind::String));
        d.nodes[1].next = "summarise".into();
        d.nodes[2].next = "closing".into();
        d.ais.push(AiDef { name: "summarise".into(), prompt: "Sum up @budget for @city".into(), tool: tool.into(), writes: "summary".into(), next: "route".into(), on_error: ON_FAILURE.into(), ..Default::default() });
        d
    }

    #[test]
    fn an_ai_call_saves_its_answer_and_goes_on() {
        let c = at_fork(with_ai(""));
        assert_eq!(c.current(), "summarise");
        let job = c.work_due().unwrap();
        assert_eq!(job.tasks[0].what, TaskKind::Prompt("Sum up 5000 for Pune".into()));
        c.work_done(vec![("summary".into(), Ok(" short ".into()), 1)]);
        assert_eq!(c.value("summary"), Some(json!("short")));
        assert_eq!(c.current(), "offer_pro");
        assert!(c.work_due().is_none());
    }

    #[test]
    fn an_ai_call_that_fails_takes_its_failure_line() {
        let c = at_fork(with_ai("lookup"));
        assert_eq!(c.work_due().unwrap().tasks[0].what, TaskKind::PromptWith { prompt: "Sum up 5000 for Pune".into(), tool: "lookup".into() });
        c.work_done(vec![("summary".into(), Err("down".into()), 1)]);
        assert_eq!(c.current(), ON_FAILURE);
        assert_eq!(c.value("summary"), None);
    }

    #[test]
    fn a_step_takes_one_way_in_and_a_gather_many() {
        let mut d = ConversationDef::example();
        assert!(d.check().is_ok(), "{:?}", d.check());
        d.nodes.iter_mut().find(|n| n.name == "share_pitch").unwrap().next = "book_slot".into();
        d.gathers[1].next = "share_pitch".into();
        assert!(d.check().unwrap_err().contains("several ways in"), "{:?}", d.check());
    }

    #[test]
    fn an_old_flow_is_upgraded_to_the_new_shape() {
        let mut d = ConversationDef::example();
        d.ais.clear();
        d.gathers.retain(|g| g.name == "combine_pitch");
        let g = &mut d.gathers[0];
        (g.template, g.old_prompt, g.old_on_error, g.writes, g.next) = (String::new(), "Join @benefit".into(), "book_slot".into(), "pitch".into(), "share_pitch".into());
        d.branches[0].otherwise = "book_slot".into();
        d.nodes.iter_mut().find(|n| n.name == "share_pitch").unwrap().next = "book_slot".into();
        d.variables.retain(|v| v.name != "draft");
        d.upgrade();
        assert_eq!(d.check(), Ok(()));
        let ai = &d.ais[0];
        assert_eq!((ai.name.as_str(), ai.prompt.as_str(), ai.writes.as_str(), ai.next.as_str()), ("combine_pitch_ai", "Join @benefit", "pitch", "share_pitch"));
        assert_eq!(d.gathers[0].next, "combine_pitch_ai");
        assert_eq!(ai.on_error, "book_slot_join", "the failure line now meets the others at a gather");
        assert_eq!(d.gathers[1].next, "book_slot");
        // And it can be read from what an older version saved.
        let saved: Vec<ConversationDef> = upgraded(serde_json::json!([{ "gathers": [{ "name": "g", "prompt": "p", "on_error": "e", "writes": "w", "next": "n" }] }])).unwrap();
        assert_eq!(saved[0].ais[0].prompt, "p");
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
    fn the_section_says_what_is_missing() {
        let c = Conversation::new(sale());
        c.begin_turn(until());
        c.set("city", &json!("Pune")).unwrap();
        let s = c.section();
        assert!(s.contains("`discover`") && s.contains("Get budget and city.") && s.contains("city = Pune"), "{s}");
        assert!(s.contains("budget (the budget)") && !s.contains("get: city"), "{s}");
    }
}
