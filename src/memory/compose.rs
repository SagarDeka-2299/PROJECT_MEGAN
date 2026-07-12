//! # `memory::compose` — assemble the final layered context
//!
//! Brings the context-engine pieces together into one token-budgeted prompt, in
//! precedence order:
//!
//! ```text
//! directives (Constitution▸Mode▸Role)  ── inviolable, never trimmed
//! world_model snapshot
//! memory_blocks (self-editing)
//! rolling_summary (compacted older history)
//! conversation (recent working-set history)  ── trimmed oldest-first to fit
//! retrieved_memory (semantic/temporal recall) ── trimmed to fit
//! tools (role-filtered view)
//! current_turn                                ── never trimmed
//! ```
//!
//! The directives and current turn are guaranteed present; the elastic middle
//! (conversation + retrieved) absorbs the token budget. Output is a tagged
//! string ready to hand to a [`ThinkingEngine`](crate::traits::ThinkingEngine).

use crate::memory::blocks::MemoryBlocks;
use crate::memory::budget::TokenCounter;
use crate::memory::directive::DirectiveStack;
use crate::memory::tools::{render_tool_view, ToolDescriptor};

/// All inputs needed to compose a turn's context. Borrowed — the caller owns the
/// pieces (directives, blocks, stores, etc.).
pub struct ComposeRequest<'a> {
    pub directives: &'a DirectiveStack<'a>,
    /// Pre-fetched world-model snapshot (the provider is async; fetch before).
    pub world_model: Option<String>,
    pub blocks: &'a MemoryBlocks,
    pub rolling_summary: &'a str,
    /// Recent working-set turns, oldest-first, each already rendered
    /// (e.g. `"user: hi"`, `"assistant: hello"`).
    pub recent_history: &'a [String],
    /// Retrieved snippets from semantic/temporal recall (highest-relevance first).
    pub retrieved: &'a [String],
    pub tools: &'a [ToolDescriptor],
    pub current_turn: Option<&'a str>,
}

fn tagged(tag: &str, body: &str) -> String {
    format!("<{tag}>\n{body}\n</{tag}>")
}

/// Compose the final context string within `budget_tokens` (as estimated by
/// `counter`). Directives and the current turn are always included; the
/// conversation history is trimmed oldest-first and retrieved memory is dropped
/// if the budget is tight.
pub fn compose(req: &ComposeRequest, budget_tokens: usize, counter: &dyn TokenCounter) -> String {
    let mut sections: Vec<String> = Vec::new();

    // ── Fixed (never-trimmed) head: directives + the small overlays ──────────
    let directives = req.directives.render();
    sections.push(tagged("directives", &directives));

    if let Some(wm) = &req.world_model {
        if !wm.trim().is_empty() {
            sections.push(tagged("world_model", wm));
        }
    }
    let blocks = req.blocks.render();
    if !blocks.trim().is_empty() {
        sections.push(tagged("memory_blocks", &blocks));
    }
    if !req.rolling_summary.trim().is_empty() {
        sections.push(tagged("rolling_summary", req.rolling_summary));
    }

    // Reserve budget for the inviolable head + current turn + tools.
    let tools_block = render_tool_view(req.tools);
    let current = req.current_turn.unwrap_or("").to_string();

    let fixed_tokens: usize = sections.iter().map(|s| counter.count(s)).sum::<usize>()
        + if tools_block.is_empty() { 0 } else { counter.count(&tools_block) }
        + if current.is_empty() { 0 } else { counter.count(&current) };

    let elastic_budget = budget_tokens.saturating_sub(fixed_tokens);

    // ── Elastic middle: conversation (oldest-first, keep most recent) ────────
    let mut history_lines: Vec<&String> = req.recent_history.iter().collect();
    let mut used = 0usize;
    let mut kept_rev: Vec<&str> = Vec::new();
    let mut dropped = 0usize;
    while let Some(line) = history_lines.pop() {
        let cost = counter.count(line) + 1;
        if used + cost <= elastic_budget {
            used += cost;
            kept_rev.push(line.as_str());
        } else {
            dropped += 1 + history_lines.len();
            break;
        }
    }
    if !kept_rev.is_empty() || dropped > 0 {
        kept_rev.reverse();
        let mut body = String::new();
        if dropped > 0 {
            body.push_str(&format!("[{dropped} earlier turn(s) summarized above]\n"));
        }
        body.push_str(&kept_rev.join("\n"));
        if !body.trim().is_empty() {
            sections.push(tagged("conversation", &body));
        }
    }

    // ── Retrieved memory: fill remaining elastic budget ──────────────────────
    let remaining = elastic_budget.saturating_sub(used);
    if remaining > 0 && !req.retrieved.is_empty() {
        let mut r_used = 0usize;
        let mut kept: Vec<&str> = Vec::new();
        for snip in req.retrieved {
            let cost = counter.count(snip) + 1;
            if r_used + cost > remaining {
                break;
            }
            r_used += cost;
            kept.push(snip.as_str());
        }
        if !kept.is_empty() {
            sections.push(tagged("retrieved_memory", &kept.join("\n")));
        }
    }

    // ── Fixed tail: tools + current turn ─────────────────────────────────────
    if !tools_block.is_empty() {
        sections.push(tagged("tools", &tools_block));
    }
    if !current.is_empty() {
        sections.push(tagged("current_turn", &current));
    }

    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::budget::HeuristicCounter;
    use crate::memory::directive::{Constitution, Mode, RoleDirective};

    fn directives() -> Constitution {
        Constitution::new("VESPER").with_goal("help")
    }

    #[test]
    fn always_includes_directives_and_current_turn() {
        let c = directives();
        let stack = DirectiveStack::new(&c, Mode::Talking, RoleDirective::default());
        let blocks = MemoryBlocks::new();
        let req = ComposeRequest {
            directives: &stack,
            world_model: None,
            blocks: &blocks,
            rolling_summary: "",
            recent_history: &[],
            retrieved: &[],
            tools: &[],
            current_turn: Some("what time is it"),
        };
        let out = compose(&req, 1000, &HeuristicCounter);
        assert!(out.contains("<directives>"));
        assert!(out.contains("VESPER"));
        assert!(out.contains("<current_turn>"));
        assert!(out.contains("what time is it"));
    }

    #[test]
    fn tight_budget_trims_history_but_keeps_head_and_current() {
        let c = directives();
        let stack = DirectiveStack::new(&c, Mode::Talking, RoleDirective::default());
        let blocks = MemoryBlocks::new();
        let history: Vec<String> = (0..50)
            .map(|i| format!("user: message number {i} with some padding text"))
            .collect();
        let req = ComposeRequest {
            directives: &stack,
            world_model: None,
            blocks: &blocks,
            rolling_summary: "",
            recent_history: &history,
            retrieved: &[],
            tools: &[],
            current_turn: Some("final question"),
        };
        // Budget fits the inviolable head + a slice of recent history, not all 50.
        let out = compose(&req, 300, &HeuristicCounter);
        assert!(out.contains("<directives>"));
        assert!(out.contains("final question"));
        assert!(out.contains("earlier turn(s) summarized above"));
        // the most-recent history line should survive over the oldest
        assert!(out.contains("message number 49"));
        assert!(!out.contains("message number 0 "));
    }

    #[test]
    fn section_order_is_correct() {
        let c = directives();
        let stack = DirectiveStack::new(&c, Mode::Talking, RoleDirective::default());
        let mut blocks = MemoryBlocks::new();
        let mut b = crate::memory::blocks::MemoryBlock::new("user_profile", 100);
        b.append("likes brevity").unwrap();
        blocks.upsert(b);
        let req = ComposeRequest {
            directives: &stack,
            world_model: Some("user is at a desk".into()),
            blocks: &blocks,
            rolling_summary: "earlier they asked about Rust",
            recent_history: &["user: hi".to_string()],
            retrieved: &[],
            tools: &crate::memory::tools::MemoryToolGroup::descriptors(),
            current_turn: Some("continue"),
        };
        let out = compose(&req, 5000, &HeuristicCounter);
        let order = [
            "<directives>",
            "<world_model>",
            "<memory_blocks>",
            "<rolling_summary>",
            "<conversation>",
            "<tools>",
            "<current_turn>",
        ];
        let mut last = 0usize;
        for tag in order {
            let pos = out.find(tag).unwrap_or_else(|| panic!("missing {tag}"));
            assert!(pos >= last, "section {tag} out of order");
            last = pos;
        }
    }
}
