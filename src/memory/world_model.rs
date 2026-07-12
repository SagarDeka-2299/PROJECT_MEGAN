//! # `memory::world_model` — world-model provider port
//!
//! A pluggable source of the agent's structured belief-state about the user,
//! the system, and the environment. The context engine renders its snapshot
//! near the top of the composed context (just under the directives). Internals
//! are deferred — this is the seam + a null stub for now.

use async_trait::async_trait;

/// Supplies the current world-model snapshot to inject into context.
#[async_trait]
pub trait WorldModelProvider: Send + Sync {
    /// A compact rendered snapshot, or `None` when there is nothing to add.
    async fn snapshot(&self) -> Option<String>;
}

/// Default provider that contributes nothing (until a real world model exists).
#[derive(Debug, Clone, Copy, Default)]
pub struct NullWorldModel;

#[async_trait]
impl WorldModelProvider for NullWorldModel {
    async fn snapshot(&self) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn null_world_model_contributes_nothing() {
        assert!(NullWorldModel.snapshot().await.is_none());
    }
}
