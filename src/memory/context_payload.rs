//! # `memory::context_payload` — Assembled Context Output
//!
//! A [`ContextPayload`] is the **result** returned by [`EngramHandle::extract_context`].
//! It contains an ordered list of [`PayloadSection`]s, each labelled with its
//! [`ContextSection`] type and containing rendered text.
//!
//! The payload is rendered into a single flat string via [`ContextPayload::render`],
//! which is what gets passed to the LLM.
//!
//! ## Section Markers
//!
//! Sections are separated by clearly labelled XML-style tags so the LLM can
//! understand the structure:
//!
//! ```text
//! <system>
//! You are VESPER, a sharp AI assistant.
//! </system>
//!
//! <emotional_state>
//! curious and engaged
//! </emotional_state>
//!
//! <conversation_history>
//! user: What time is it?
//! assistant: It is currently 10:30 AM.
//! </conversation_history>
//!
//! <current_turn>
//! user: And what's on my calendar?
//! </current_turn>
//! ```
//!
//! [`EngramHandle::extract_context`]: crate::memory::memory_node::EngramHandle::extract_context

use crate::memory::context_query::ContextSection;

// ─────────────────────────────────────────────────────────────────────────────

/// A single rendered section within a [`ContextPayload`].
#[derive(Debug, Clone)]
pub struct PayloadSection {
    /// Which section type this is.
    pub section_type: ContextSection,
    /// Rendered text content for this section.
    pub content: String,
}

impl PayloadSection {
    pub fn new(section_type: ContextSection, content: impl Into<String>) -> Self {
        Self { section_type, content: content.into() }
    }

    /// The XML tag name used to wrap this section in the rendered output.
    pub fn tag_name(&self) -> &'static str {
        match &self.section_type {
            ContextSection::SystemInstruction   => "system",
            ContextSection::SessionInstruction  => "session_instruction",
            ContextSection::EmotionalState      => "emotional_state",
            ContextSection::AmbientContext      => "ambient_context",
            ContextSection::ConversationHistory => "conversation_history",
            ContextSection::UserAudioHistory    => "user_audio_history",
            ContextSection::UnspokenThoughts    => "unspoken_thoughts",
            ContextSection::SemanticMemory      => "semantic_memory",
            ContextSection::CurrentTurn         => "current_turn",
        }
    }

    /// Render this section as a tagged block.
    ///
    /// ```text
    /// <emotional_state>
    /// curious and engaged
    /// </emotional_state>
    /// ```
    pub fn render(&self) -> String {
        let tag = self.tag_name();
        format!("<{tag}>\n{}\n</{tag}>", self.content.trim())
    }
}

// ─────────────────────────────────────────────────────────────────────────────

/// The assembled context payload returned by [`EngramHandle::extract_context`].
///
/// Pass [`ContextPayload::render()`] directly to the LLM's `generate()` call.
///
/// [`EngramHandle::extract_context`]: crate::memory::memory_node::EngramHandle::extract_context
#[derive(Debug, Clone)]
pub struct ContextPayload {
    /// Ordered sections (in layout order as specified by [`ContextQuery`]).
    ///
    /// [`ContextQuery`]: crate::memory::context_query::ContextQuery
    pub sections: Vec<PayloadSection>,

    /// Total number of characters across all sections (for budget tracking).
    pub total_chars: usize,
}

impl ContextPayload {
    /// Create an empty payload.
    pub fn empty() -> Self {
        Self { sections: vec![], total_chars: 0 }
    }

    /// Create a payload from a list of sections.
    pub fn from_sections(sections: Vec<PayloadSection>) -> Self {
        let total_chars = sections.iter().map(|s| s.content.len()).sum();
        Self { sections, total_chars }
    }

    /// Add a section to the payload, updating the character count.
    pub fn push_section(&mut self, section: PayloadSection) {
        self.total_chars += section.content.len();
        self.sections.push(section);
    }

    /// Render all sections into a single flat prompt string.
    ///
    /// Sections are separated by a blank line.  Empty sections are skipped
    /// automatically (they should not have been added, but this is a safety guard).
    pub fn render(&self) -> String {
        self.sections
            .iter()
            .filter(|s| !s.content.trim().is_empty())
            .map(|s| s.render())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Returns true if there is no usable content (all sections empty or absent).
    pub fn is_empty(&self) -> bool {
        self.sections.iter().all(|s| s.content.trim().is_empty())
    }

    /// Trim history sections to fit within a character budget.
    ///
    /// Only [`ContextSection::ConversationHistory`] and
    /// [`ContextSection::UserAudioHistory`] are subject to trimming.
    /// `SystemInstruction`, `SessionInstruction`, and `CurrentTurn` are
    /// always preserved.
    ///
    /// Trimming is line-based: removes the oldest lines from the history
    /// section until `total_chars <= budget`. When any lines are dropped,
    /// a single `[earlier conversation: N turn(s) omitted]` placeholder
    /// line is prepended so the LLM knows the history was elided rather
    /// than truncated to nothing. This is the hook for future LLM-driven
    /// summarization — replace the placeholder with a real summary later.
    pub fn trim_to_budget(&mut self, budget: usize) {
        if self.total_chars <= budget {
            return;
        }

        for section in &mut self.sections {
            if !matches!(
                section.section_type,
                ContextSection::ConversationHistory | ContextSection::UserAudioHistory
            ) {
                continue;
            }

            let mut dropped: usize = 0;
            while self.total_chars > budget {
                // Remove one line from the front (oldest)
                let mut lines: Vec<&str> = section.content.lines().collect();
                if lines.is_empty() {
                    break;
                }
                let removed_len = lines[0].len() + 1; // +1 for newline
                lines.remove(0);
                let new_content = lines.join("\n");
                let reduction = section.content.len() - new_content.len();
                section.content = new_content;
                self.total_chars = self.total_chars.saturating_sub(reduction);
                dropped += 1;

                if removed_len == 0 { break; }
            }

            // Leave a breadcrumb so the LLM knows context was elided.
            if dropped > 0 {
                let placeholder = format!(
                    "[earlier conversation: {dropped} turn{} omitted]",
                    if dropped == 1 { "" } else { "s" }
                );
                let new_content = if section.content.is_empty() {
                    placeholder.clone()
                } else {
                    format!("{placeholder}\n{}", section.content)
                };
                let added = new_content.len().saturating_sub(section.content.len());
                section.content = new_content;
                self.total_chars += added;
            }
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_produces_tagged_sections() {
        let mut payload = ContextPayload::empty();
        payload.push_section(PayloadSection::new(
            ContextSection::EmotionalState,
            "curious",
        ));
        payload.push_section(PayloadSection::new(
            ContextSection::CurrentTurn,
            "user: What is the capital of France?",
        ));

        let rendered = payload.render();
        assert!(rendered.contains("<emotional_state>"));
        assert!(rendered.contains("curious"));
        assert!(rendered.contains("</emotional_state>"));
        assert!(rendered.contains("<current_turn>"));
    }

    #[test]
    fn trim_to_budget_removes_from_history() {
        let mut payload = ContextPayload::empty();
        payload.push_section(PayloadSection::new(
            ContextSection::ConversationHistory,
            "user: Hello\nassistant: Hi there\nuser: How are you\nassistant: I am fine",
        ));
        payload.push_section(PayloadSection::new(
            ContextSection::CurrentTurn,
            "user: What next?",
        ));

        let original_chars = payload.total_chars;
        payload.trim_to_budget(20); // very small budget

        assert!(payload.total_chars < original_chars);
    }
}
