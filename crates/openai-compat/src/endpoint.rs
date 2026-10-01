//! Shared plumbing: every task reaches `{base_url}/{path}` with a Bearer key,
//! through the transport it was given (which records every call).

use vesper::trace::Task;
use vesper_http::{Call, Http};

pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

/// Where one task's requests go.
#[derive(Clone)]
pub struct Endpoint {
    pub base_url: String,
    /// May be empty for keyless self-hosted servers.
    pub api_key: String,
    pub model: String,
    http: Http,
}

impl Endpoint {
    pub(crate) fn new(task: &str, base_url: &str, api_key: &str, model: &str, http: Http) -> anyhow::Result<Self> {
        anyhow::ensure!(!base_url.trim().is_empty(), "{task}: base_url is empty");
        anyhow::ensure!(!model.trim().is_empty(), "{task}: model is empty");
        Ok(Self { base_url: base_url.trim_end_matches('/').to_string(), api_key: api_key.trim().to_string(), model: model.to_string(), http })
    }

    /// One call to `{base_url}/{path}` (named `what` in errors), key applied.
    pub(crate) fn call(&self, task: Task, what: &str, path: &str) -> Call {
        self.http.call(task, "openai", &self.base_url, &self.model, what).post(format!("{}/{path}", self.base_url)).bearer(&self.api_key)
    }
}

/// The conversation as `role: text` lines (for prompts that read history).
pub(crate) fn transcript(history: &vesper::traits::ChatPrompt) -> String {
    history.messages.iter().map(|m| format!("{}: {}", m.role.as_str(), m.content)).collect::<Vec<_>>().join("\n")
}
