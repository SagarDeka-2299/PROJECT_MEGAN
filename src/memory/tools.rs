//! # `memory::tools` — MCP-shaped tool descriptors + the memory tool group
//!
//! Tool *listing/authorization* is a separate subsystem (the future
//! `ToolRegistry`); the context engine only (a) owns its **memory self-edit
//! tools** and (b) renders a role-filtered [`ToolView`] handed to it.
//!
//! Descriptors are **MCP-shaped** (name + description + JSON-Schema parameters)
//! so adopting the official `rmcp` SDK later is mechanical. To avoid pulling a
//! JSON dependency into the core lib now, the schema is carried as a JSON string.

/// One tool, in the shape the Model Context Protocol uses (`name`,
/// `description`, `inputSchema`).
#[derive(Debug, Clone)]
pub struct ToolDescriptor {
    pub name: String,
    pub description: String,
    /// JSON-Schema for the tool's parameters, as a JSON string.
    pub parameters_schema: String,
}

impl ToolDescriptor {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters_schema: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters_schema: parameters_schema.into(),
        }
    }

    /// Render for inclusion in a prompt's tool list.
    pub fn render(&self) -> String {
        format!(
            "- {}: {}\n  params: {}",
            self.name, self.description, self.parameters_schema
        )
    }
}

/// A (typically role-filtered) set of tools exposed to the model this turn.
pub type ToolView = Vec<ToolDescriptor>;

/// Render a tool view into a prompt block (empty view → empty string).
pub fn render_tool_view(view: &[ToolDescriptor]) -> String {
    if view.is_empty() {
        return String::new();
    }
    let mut out = String::from("Available tools:\n");
    out.push_str(
        &view
            .iter()
            .map(ToolDescriptor::render)
            .collect::<Vec<_>>()
            .join("\n"),
    );
    out
}

/// The memory self-editing tools the context engine itself provides. The
/// aggregating `ToolRegistry` combines this group with others and applies the
/// per-(mode×role) access policy; here we just describe the group.
pub struct MemoryToolGroup;

impl MemoryToolGroup {
    /// MCP-shaped descriptors for every memory tool.
    pub fn descriptors() -> Vec<ToolDescriptor> {
        vec![
            ToolDescriptor::new(
                "recall_by_time",
                "Recall verbatim conversation turns within a wall-clock time range.",
                r#"{"type":"object","properties":{"start":{"type":"string","format":"date-time"},"end":{"type":"string","format":"date-time"}},"required":["start","end"]}"#,
            ),
            ToolDescriptor::new(
                "recall_by_turn",
                "Recall verbatim turns within an inclusive turn-index range.",
                r#"{"type":"object","properties":{"lo":{"type":"integer"},"hi":{"type":"integer"}},"required":["lo","hi"]}"#,
            ),
            ToolDescriptor::new(
                "recall_search",
                "Search recall/archival memory for relevant past content.",
                r#"{"type":"object","properties":{"query":{"type":"string"},"limit":{"type":"integer","default":5}},"required":["query"]}"#,
            ),
            ToolDescriptor::new(
                "core_block_append",
                "Append text to a self-editing memory block (e.g. user_profile).",
                r#"{"type":"object","properties":{"block":{"type":"string"},"text":{"type":"string"}},"required":["block","text"]}"#,
            ),
            ToolDescriptor::new(
                "core_block_replace",
                "Replace the entire content of a self-editing memory block.",
                r#"{"type":"object","properties":{"block":{"type":"string"},"content":{"type":"string"}},"required":["block","content"]}"#,
            ),
            ToolDescriptor::new(
                "archive",
                "Write a durable note into long-term (archival) memory.",
                r#"{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}"#,
            ),
            ToolDescriptor::new(
                "pin",
                "Pin a turn (by id) so it is kept in the working context.",
                r#"{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}"#,
            ),
            ToolDescriptor::new(
                "forget",
                "Drop a pinned turn / clear a memory block.",
                r#"{"type":"object","properties":{"target":{"type":"string"}},"required":["target"]}"#,
            ),
        ]
    }

    /// The tool names this group provides.
    pub fn tool_names() -> Vec<&'static str> {
        vec![
            "recall_by_time",
            "recall_by_turn",
            "recall_search",
            "core_block_append",
            "core_block_replace",
            "archive",
            "pin",
            "forget",
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_are_mcp_shaped() {
        let ds = MemoryToolGroup::descriptors();
        assert_eq!(ds.len(), MemoryToolGroup::tool_names().len());
        for d in &ds {
            assert!(!d.name.is_empty());
            assert!(!d.description.is_empty());
            // schema is a JSON object string
            assert!(d.parameters_schema.trim_start().starts_with('{'));
            assert!(d.parameters_schema.contains("\"type\":\"object\""));
        }
    }

    #[test]
    fn temporal_and_block_tools_present() {
        let names = MemoryToolGroup::tool_names();
        for expected in ["recall_by_time", "recall_by_turn", "core_block_append"] {
            assert!(names.contains(&expected), "missing {expected}");
        }
    }

    #[test]
    fn render_tool_view_empty_and_nonempty() {
        assert_eq!(render_tool_view(&[]), "");
        let v = MemoryToolGroup::descriptors();
        let r = render_tool_view(&v);
        assert!(r.starts_with("Available tools:"));
        assert!(r.contains("recall_by_time"));
    }
}
