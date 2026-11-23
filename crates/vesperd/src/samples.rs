//! Speech kept on disk, so it is made once: voice samples (the preview) and
//! the phrases a call says again and again (fillers, nudges, repairs). One
//! file per provider, model, voice and text: `{rate, pcm}` (base64 i16 mono).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use vesper::audio::{f32_to_i16_bytes, i16_bytes_to_f32};
use vesper::traits::{LiveSpeech, SpeechSynth, TagKind, Voiced};

/// Where the speech of `text` in this voice is kept.
// ponytail: DefaultHasher's value may change with Rust versions; then a sample is made again once
pub fn path(provider: &str, model: &str, voice: &str, text: &str) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (provider, model, voice, text.trim()).hash(&mut h);
    crate::runner::data_dir().join("voice-samples").join(format!("{:016x}.json", h.finish()))
}

/// `{rate, pcm}` as kept (pcm: base64 of i16 LE mono).
pub async fn load(path: &PathBuf) -> Option<Value> {
    let v: Value = serde_json::from_slice(&tokio::fs::read(path).await.ok()?).ok()?;
    (v["rate"].as_u64().is_some() && v["pcm"].is_string()).then_some(v)
}

pub async fn save(path: &PathBuf, rate: u32, pcm: &[f32]) -> Value {
    let v = json!({ "rate": rate, "pcm": base64::engine::general_purpose::STANDARD.encode(f32_to_i16_bytes(pcm)) });
    let write = async {
        tokio::fs::create_dir_all(path.parent().expect("a folder")).await?;
        tokio::fs::write(path, v.to_string()).await
    };
    if let Err(e) = write.await {
        tracing::warn!(target: "vesperd", "speech not kept on disk: {e}");
    }
    v
}

fn decode(v: &Value) -> Option<Vec<f32>> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(v["pcm"].as_str()?).ok()?;
    Some(i16_bytes_to_f32(&bytes))
}

/// A voice whose repeated phrases come from disk (made once, then kept).
pub struct Stored {
    pub inner: Arc<dyn SpeechSynth>,
    pub key: (String, String, String),
    pub phrases: HashSet<String>,
}

impl Stored {
    async fn phrase(&self, text: &str) -> Option<anyhow::Result<Vec<f32>>> {
        if !self.phrases.contains(text.trim()) {
            return None;
        }
        let (p, m, v) = &self.key;
        let file = path(p, m, v, text);
        let rate = self.inner.sample_rate_hz();
        if let Some(kept) = load(&file).await.filter(|k| k["rate"].as_u64() == Some(rate as u64)).and_then(|k| decode(&k)) {
            return Some(Ok(kept));
        }
        Some(match self.inner.synthesize(text).await {
            Ok(pcm) => {
                if !pcm.is_empty() {
                    save(&file, rate, &pcm).await;
                }
                Ok(pcm)
            }
            Err(e) => Err(e),
        })
    }
}

#[async_trait::async_trait]
impl SpeechSynth for Stored {
    async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        match self.phrase(text).await {
            Some(r) => r,
            None => self.inner.synthesize(text).await,
        }
    }

    fn sample_rate_hz(&self) -> u32 {
        self.inner.sample_rate_hz()
    }

    async fn synthesize_stream(&self, text: &str, out: &mpsc::Sender<Voiced>) -> anyhow::Result<()> {
        match self.phrase(text).await {
            Some(r) => {
                let pcm = r?;
                if !pcm.is_empty() {
                    let _ = out.send(Voiced { pcm, words: Vec::new() }).await;
                }
                Ok(())
            }
            None => self.inner.synthesize_stream(text, out).await,
        }
    }

    fn voice_tags(&self) -> &'static [(TagKind, &'static [&'static str])] {
        self.inner.voice_tags()
    }

    fn guide(&self) -> String {
        self.inner.guide()
    }

    async fn live(&self, out: mpsc::Sender<Voiced>) -> anyhow::Result<Option<Box<dyn LiveSpeech>>> {
        self.inner.live(out).await
    }

    fn streams_text(&self) -> bool {
        self.inner.streams_text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Counting(AtomicUsize);

    #[async_trait::async_trait]
    impl SpeechSynth for Counting {
        async fn synthesize(&self, _: &str) -> anyhow::Result<Vec<f32>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(vec![0.25; 160])
        }
        fn sample_rate_hz(&self) -> u32 {
            16_000
        }
    }

    #[tokio::test]
    async fn a_phrase_is_made_once_then_read_from_disk() {
        std::env::set_var("VESPER_SOCKET", std::env::temp_dir().join("vesper-runner-test").join("s.sock"));
        let inner = Arc::new(Counting(AtomicUsize::new(0)));
        let voice = format!("test-{}", std::process::id());
        let stored = Stored { inner: inner.clone(), key: ("p".into(), "m".into(), voice.clone()), phrases: ["Mm-hmm.".to_string()].into() };
        let _ = tokio::fs::remove_file(path("p", "m", &voice, "Mm-hmm.")).await;
        for _ in 0..3 {
            let pcm = stored.synthesize("Mm-hmm.").await.unwrap();
            assert_eq!(pcm.len(), 160);
            assert!((pcm[0] - 0.25).abs() < 0.001);
        }
        assert_eq!(inner.0.load(Ordering::SeqCst), 1, "made once");
        stored.synthesize("A real reply.").await.unwrap();
        stored.synthesize("A real reply.").await.unwrap();
        assert_eq!(inner.0.load(Ordering::SeqCst), 3, "other text is never kept");
        let _ = tokio::fs::remove_file(path("p", "m", &voice, "Mm-hmm.")).await;
    }
}
