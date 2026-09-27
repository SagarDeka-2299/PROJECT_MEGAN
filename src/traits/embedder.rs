//! # `traits::embedder` — Embedder (text → vector)
//!
//! Turns text into a vector whose cosine similarity tracks meaning. The
//! brain's semantic cache uses it to find a known answer to a question asked
//! in other words.

use async_trait::async_trait;

#[async_trait]
pub trait Embedder: Send + Sync + 'static {
    /// Mark retry-safe failures with [`crate::error::transient`].
    async fn embed(&self, text: &str) -> anyhow::Result<Vec<f32>>;
}

/// A stub embedder: a bag of words hashed into 256 buckets. Questions that
/// share their words score high; good enough for tests and demos.
pub struct BagOfWords;

#[async_trait]
impl Embedder for BagOfWords {
    async fn embed(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let mut v = vec![0f32; 256];
        for word in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            let h = word.to_lowercase().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
            v[(h % 256) as usize] += 1.0;
        }
        Ok(v)
    }
}
