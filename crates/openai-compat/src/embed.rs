//! Embeddings — `POST /embeddings`, for the brain's semantic cache.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use vesper::error::transient;
use vesper::traits::Embedder;

use crate::endpoint::{Endpoint, OPENAI_BASE_URL};

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct EmbedConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl Default for EmbedConfig {
    fn default() -> Self {
        Self { base_url: OPENAI_BASE_URL.into(), api_key: String::new(), model: "text-embedding-3-small".into() }
    }
}

pub struct OpenAiEmbedder {
    endpoint: Endpoint,
}

impl OpenAiEmbedder {
    pub fn new(cfg: &EmbedConfig, http: vesper_http::Http) -> anyhow::Result<Self> {
        Ok(Self { endpoint: Endpoint::new("embeddings", &cfg.base_url, &cfg.api_key, &cfg.model, http)? })
    }
}

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    input: &'a str,
}

#[derive(Deserialize)]
struct Response {
    data: Vec<Datum>,
}

#[derive(Deserialize)]
struct Datum {
    embedding: Vec<f32>,
}

#[async_trait]
impl Embedder for OpenAiEmbedder {
    async fn embed(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let body = Request { model: &self.endpoint.model, input: text };
        let raw = self.endpoint.call(vesper::trace::Task::Embed, "embeddings", "embeddings").json(&body)?.send().await?;
        let resp: Response = serde_json::from_slice(&raw).map_err(|e| transient(anyhow::anyhow!("embeddings: bad response: {e}")))?;
        resp.data.into_iter().next().map(|d| d.embedding).ok_or_else(|| anyhow::anyhow!("embeddings: empty response"))
    }
}
