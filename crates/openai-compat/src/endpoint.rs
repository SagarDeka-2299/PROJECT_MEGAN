//! Shared HTTP plumbing: every task reaches `{base_url}/{path}` with a Bearer
//! key and the same error classification.

use vesper::error::{http_error, transient};

pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

/// Where one task's requests go.
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub base_url: String,
    /// May be empty for keyless self-hosted servers.
    pub api_key: String,
    pub model: String,
}

impl Endpoint {
    pub(crate) fn new(task: &str, base_url: &str, api_key: &str, model: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(!base_url.trim().is_empty(), "{task}: base_url is empty");
        anyhow::ensure!(!model.trim().is_empty(), "{task}: model is empty");
        Ok(Self { base_url: base_url.trim_end_matches('/').to_string(), api_key: api_key.trim().to_string(), model: model.to_string() })
    }

    /// A client with a connect timeout only; per-call deadlines are the core's.
    pub(crate) fn client() -> anyhow::Result<reqwest::Client> {
        Ok(reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(10)).build()?)
    }

    /// `POST {base_url}/{path}` with the key applied.
    pub(crate) fn post(&self, client: &reqwest::Client, path: &str) -> reqwest::RequestBuilder {
        let req = client.post(format!("{}/{path}", self.base_url));
        if self.api_key.is_empty() {
            req
        } else {
            req.bearer_auth(&self.api_key)
        }
    }
}

/// Network failures (connect, timeout, reset) are transient; the URL is
/// stripped so a key-bearing query string can never reach a log.
pub(crate) fn net(e: reqwest::Error) -> anyhow::Error {
    transient(e.without_url())
}

/// Send, then turn a non-2xx status into a classified error.
pub(crate) async fn send(task: &str, req: reqwest::RequestBuilder) -> anyhow::Result<reqwest::Response> {
    let resp = req.send().await.map_err(net)?;
    let status = resp.status();
    if !status.is_success() {
        return Err(http_error(task, status.as_u16(), &resp.text().await.unwrap_or_default()));
    }
    Ok(resp)
}

/// The conversation as `role: text` lines (for prompts that read history).
pub(crate) fn transcript(history: &vesper::traits::ChatPrompt) -> String {
    history.messages.iter().map(|m| format!("{}: {}", m.role.as_str(), m.content)).collect::<Vec<_>>().join("\n")
}
