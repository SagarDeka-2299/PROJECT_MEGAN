//! # `memory::blocks` — self-editing in-context memory blocks
//!
//! Small, capped, agent-editable text blocks pinned into the working context
//! (à la Letta/MemGPT "core memory" blocks): e.g. `user_profile`,
//! `working_notes`, `current_task`. The agent rewrites them as it learns via the
//! memory tools; they render into the composed context every turn.

use std::collections::BTreeMap;

/// One capped, editable memory block.
#[derive(Debug, Clone)]
pub struct MemoryBlock {
    label: String,
    content: String,
    char_limit: usize,
}

impl MemoryBlock {
    pub fn new(label: impl Into<String>, char_limit: usize) -> Self {
        Self {
            label: label.into(),
            content: String::new(),
            char_limit,
        }
    }

    pub fn label(&self) -> &str {
        &self.label
    }
    pub fn content(&self) -> &str {
        &self.content
    }
    pub fn char_limit(&self) -> usize {
        self.char_limit
    }
    pub fn remaining(&self) -> usize {
        self.char_limit.saturating_sub(self.content.chars().count())
    }

    /// Append text. Errors (and changes nothing) if it would exceed the cap.
    pub fn append(&mut self, text: &str) -> Result<(), String> {
        let add = text.chars().count();
        if self.content.chars().count() + add > self.char_limit {
            return Err(format!(
                "block `{}` would exceed its {}-char limit",
                self.label, self.char_limit
            ));
        }
        self.content.push_str(text);
        Ok(())
    }

    /// Replace the whole content. Errors if the new content exceeds the cap.
    pub fn replace(&mut self, content: impl Into<String>) -> Result<(), String> {
        let c = content.into();
        if c.chars().count() > self.char_limit {
            return Err(format!(
                "block `{}` content exceeds its {}-char limit",
                self.label, self.char_limit
            ));
        }
        self.content = c;
        Ok(())
    }

    pub fn clear(&mut self) {
        self.content.clear();
    }

    /// `label: content` (empty blocks render as nothing — see [`MemoryBlocks::render`]).
    pub fn render(&self) -> String {
        format!("{}: {}", self.label, self.content)
    }
}

/// An ordered set of named memory blocks.
#[derive(Debug, Clone, Default)]
pub struct MemoryBlocks {
    blocks: BTreeMap<String, MemoryBlock>,
}

impl MemoryBlocks {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace a block by label.
    pub fn upsert(&mut self, block: MemoryBlock) {
        self.blocks.insert(block.label().to_string(), block);
    }

    pub fn get(&self, label: &str) -> Option<&MemoryBlock> {
        self.blocks.get(label)
    }
    pub fn get_mut(&mut self, label: &str) -> Option<&mut MemoryBlock> {
        self.blocks.get_mut(label)
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.values().all(|b| b.content().is_empty())
    }

    /// Render all non-empty blocks, one per line (stable label order).
    pub fn render(&self) -> String {
        self.blocks
            .values()
            .filter(|b| !b.content().is_empty())
            .map(|b| b.render())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_respects_limit() {
        let mut b = MemoryBlock::new("notes", 10);
        assert!(b.append("hello").is_ok());
        assert_eq!(b.remaining(), 5);
        assert!(b.append("world!!").is_err()); // would exceed 10
        assert_eq!(b.content(), "hello"); // unchanged on error
    }

    #[test]
    fn replace_and_clear() {
        let mut b = MemoryBlock::new("task", 20);
        b.replace("summarize doc").unwrap();
        assert_eq!(b.content(), "summarize doc");
        assert!(b.replace("x".repeat(21)).is_err());
        b.clear();
        assert!(b.content().is_empty());
    }

    #[test]
    fn render_skips_empty_blocks_in_label_order() {
        let mut m = MemoryBlocks::new();
        m.upsert(MemoryBlock::new("user_profile", 100));
        let mut wn = MemoryBlock::new("working_notes", 100);
        wn.append("likes brevity").unwrap();
        m.upsert(wn);
        let r = m.render();
        assert!(r.contains("working_notes: likes brevity"));
        assert!(!r.contains("user_profile")); // empty → omitted
    }
}
