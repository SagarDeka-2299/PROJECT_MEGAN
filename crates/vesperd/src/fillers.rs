//! The user's filler bank, in the shared vector store. Each filler phrase
//! keeps its actual sounds (vector_type `actual`, collection [`ACTUALS`]) and
//! one centroid (vector_type `centroid`, [`CENTROIDS`]) with its bar. A sound
//! over the agent is a filler when its cosine similarity to the closest
//! centroid reaches that centroid's bar: one lookup, decided at once.
//!
//! Learning moves the centroid and the bar, never the actual sounds:
//! - a filler sound (missed, and named by system 1 from the list of fillers;
//!   or matched) joins its phrase's actuals and pulls
//!   the centroid toward it (big steps at first, at least [`MIN_STEP`]);
//! - the bar then drops just enough that every actual reaches it;
//! - a sound that matched but was real speech is kept as `negative`
//!   ([`NEGATIVES`]): centroids it got into are pushed away from it
//!   ([`PUSH`]) and their bars raised past it. Real speech wins a clash.
//!   Bars stay in [`BARS`].
//!
//! Sounds are compared by Google's speech_embedding: its windows averaged
//! (minus a shared baseline), unit length.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};
use tracing::{info, warn};
use vad_gate::filler::{vector, SoundEmbedder};
use vesper::audio::wave::voiced_ms;
use vesper::traits::{same_words, FillerBank, FillerMatch, VectorStore};
use vesper_link::config::AppConfig;

use crate::backbone::voice_dir;

pub const CENTROIDS: &str = "filler_centroids";
pub const ACTUALS: &str = "filler_actuals";
pub const NEGATIVES: &str = "filler_negatives";
/// The bank before centroids (removed when the presets are made again).
const LEGACY: &str = "fillers";
/// Presets are made (and sounds compared) at this rate.
const RATE: u32 = 16_000;
/// Bars never leave this range.
const BARS: (f32, f32) = (0.7, 0.9);
/// A centroid's pull toward a new sound never gets smaller than this.
const MIN_STEP: f32 = 0.15;
/// How far a centroid is pushed from real speech that got into it.
const PUSH: f32 = 0.15;
/// How far above real speech a bar goes.
const GAP: f32 = 0.01;

pub struct Fillers {
    embedder: Arc<Mutex<SoundEmbedder>>,
    store: Arc<dyn VectorStore>,
    /// A new phrase's bar.
    start: f32,
    /// The longest actual sound kept, voiced ms (0: not known yet).
    longest: Arc<AtomicU32>,
    /// Where the actual sounds' audio is kept (`<id>.wav`), for the web app.
    audio: Option<PathBuf>,
}

/// Where actual sound `id`'s audio is kept, and its URL on the remote door.
fn audio_path(id: u64) -> PathBuf {
    voice_dir().join("fillers").join(format!("{id}.wav"))
}

/// A new phrase id: increasing, and small enough for the web app's numbers.
fn phrase_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    NEXT.fetch_max(now, Ordering::Relaxed);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
fn unit(mut v: Vec<f32>) -> Vec<f32> {
    let n = dot(&v, &v).sqrt().max(1e-9);
    v.iter_mut().for_each(|x| *x /= n);
    v
}

impl Fillers {
    pub fn new(store: Arc<dyn VectorStore>, start: f32) -> anyhow::Result<Self> {
        let longest = Arc::new(AtomicU32::new(0));
        let (s, l) = (store.clone(), longest.clone());
        tokio::spawn(async move {
            if let Ok(items) = s.list(ACTUALS).await {
                l.fetch_max(items.iter().filter_map(|(_, p)| p["ms"].as_u64()).max().unwrap_or(0) as u32, Ordering::Relaxed);
            }
        });
        Ok(Self { embedder: Arc::new(Mutex::new(SoundEmbedder::new()?)), store, start: start.clamp(BARS.0, BARS.1), longest, audio: Some(voice_dir().join("fillers")) })
    }

    /// `pcm` as one unit vector.
    async fn vector_of(&self, pcm: &[f32]) -> anyhow::Result<Vec<f32>> {
        let (embedder, pcm) = (self.embedder.clone(), pcm.to_vec());
        let windows = tokio::task::spawn_blocking(move || embedder.lock().unwrap_or_else(|p| p.into_inner()).windows(&pcm)).await??;
        Ok(unit(vector(&windows)))
    }

    /// The phrase whose words are `text` (spelling aside): its centroid row.
    async fn phrase_by_text(&self, text: &str) -> anyhow::Result<Option<(u64, Value)>> {
        Ok(self.store.list(CENTROIDS).await?.into_iter().find(|(_, p)| same_words(p["text"].as_str().unwrap_or_default(), text)))
    }

    async fn phrase_by_id(&self, phrase: u64) -> anyhow::Result<Option<(u64, Value)>> {
        Ok(self.store.list(CENTROIDS).await?.into_iter().find(|(_, p)| p["phrase_id"].as_u64() == Some(phrase)))
    }

    /// Keep `pcm` (vector `v`) as an actual sound of `phrase`.
    async fn keep_actual(&self, phrase: u64, text: &str, source: &str, pcm: &[f32], v: &[f32]) -> anyhow::Result<()> {
        let ms = voiced_ms(pcm, RATE);
        let id = self.store.insert(ACTUALS, v, json!({ "vector_type": "actual", "phrase_id": phrase, "text": text, "source": source, "ms": ms })).await?;
        self.longest.fetch_max(ms, Ordering::Relaxed);
        if let Some(dir) = &self.audio {
            std::fs::create_dir_all(dir)?;
            std::fs::write(dir.join(format!("{id}.wav")), vesper::audio::wav(pcm, RATE))?;
            let p = json!({ "vector_type": "actual", "phrase_id": phrase, "text": text, "source": source, "ms": ms, "audio_url": format!("/voice/fillers/{id}.wav") });
            self.store.update(ACTUALS, id, p).await?;
        }
        Ok(())
    }

    /// A new phrase from its first sound: the centroid starts on it.
    async fn new_phrase(&self, text: &str, source: &str, pcm: &[f32], v: &[f32]) -> anyhow::Result<u64> {
        let phrase = phrase_id();
        self.keep_actual(phrase, text, source, pcm, v).await?;
        self.store.insert(CENTROIDS, v, json!({ "vector_type": "centroid", "phrase_id": phrase, "text": text, "source": source, "bar": self.start, "moves": 1 })).await?;
        info!(target: "fillers", %text, source, bar = self.start, "🫧 new filler phrase");
        Ok(phrase)
    }

    /// Move phrase `row`'s centroid toward `pull` and away from each of
    /// `push`, then fit its bar: every actual reaches it, no negative does
    /// (that wins), within [`BARS`]. The stored vectors are the store's (in
    /// turbovec: decoded from 4 bits, what its search scores against).
    async fn adjust(&self, (id, mut p): (u64, Value), pull: Option<&[f32]>, push: &[Vec<f32>], why: &str) -> anyhow::Result<()> {
        let phrase = p["phrase_id"].as_u64().unwrap_or_default();
        let mut c = self.store.vectors(CENTROIDS, &[id]).await?.remove(&id).ok_or_else(|| anyhow::anyhow!("filler phrase {phrase}: its centroid has no vector"))?;
        let mut moves = p["moves"].as_u64().unwrap_or(1);
        if let Some(a) = pull {
            moves += 1;
            let step = (1.0 / moves as f32).max(MIN_STEP);
            c.iter_mut().zip(a).for_each(|(x, y)| *x += step * (y - *x));
        }
        for n in push {
            c.iter_mut().zip(n).for_each(|(x, y)| *x -= PUSH * (y - *x));
        }
        let c = unit(c);
        let actual_ids: Vec<u64> = self.store.list(ACTUALS).await?.into_iter().filter(|(_, a)| a["phrase_id"].as_u64() == Some(phrase)).map(|(id, _)| id).collect();
        let actuals: Vec<Vec<f32>> = self.store.vectors(ACTUALS, &actual_ids).await?.into_values().collect();
        let negative_ids: Vec<u64> = self.store.list(NEGATIVES).await?.into_iter().map(|(id, _)| id).collect();
        let negatives: Vec<Vec<f32>> = self.store.vectors(NEGATIVES, &negative_ids).await?.into_values().collect();
        let was = p["bar"].as_f64().map_or(self.start, |b| b as f32);
        let loosest = actuals.iter().map(|a| dot(a, &c)).fold(1.0, f32::min);
        let mut bar = was.min(loosest).clamp(BARS.0, BARS.1);
        let speech = negatives.iter().map(|n| dot(n, &c)).fold(f32::MIN, f32::max);
        if speech >= bar {
            bar = (speech + GAP).clamp(BARS.0, BARS.1);
        }
        let outside = actuals.iter().filter(|a| dot(a, &c) < bar).count();
        if let Some(o) = p.as_object_mut() {
            o.remove("vector"); // vectors live in the store's index only
        }
        p["bar"] = json!(bar);
        p["moves"] = json!(moves);
        // The store indexes the centroid's vector: replace the row.
        self.store.remove(CENTROIDS, id).await?;
        self.store.insert(CENTROIDS, &c, p.clone()).await?;
        info!(target: "fillers", filler = %p["text"].as_str().unwrap_or_default(), why, was, bar, actuals = actuals.len(), outside, "🎚 filler adjusted");
        Ok(())
    }
}

#[async_trait]
impl FillerBank for Fillers {
    async fn matches(&self, pcm: &[f32]) -> anyhow::Result<Option<FillerMatch>> {
        let v = self.vector_of(pcm).await?;
        let ms = voiced_ms(pcm, RATE);
        let Some(top) = self.store.search(CENTROIDS, &v, 1).await?.into_iter().next() else {
            info!(target: "fillers", ms, "🫧 no filler (the bank is empty)");
            return Ok(None);
        };
        let (text, bar) = (top.payload["text"].as_str().unwrap_or_default().to_string(), top.payload["bar"].as_f64().unwrap_or(1.0) as f32);
        if top.score >= bar {
            info!(target: "fillers", %text, similarity = top.score, bar, ms, "🫧 matched");
            return Ok(Some(FillerMatch { id: top.payload["phrase_id"].as_u64().unwrap_or_default(), text, score: top.score }));
        }
        info!(target: "fillers", closest = %text, similarity = top.score, bar, ms, "🫧 no filler");
        Ok(None)
    }

    async fn phrases(&self) -> anyhow::Result<Vec<(u64, String)>> {
        Ok(self.store.list(CENTROIDS).await?.into_iter().map(|(_, p)| (p["phrase_id"].as_u64().unwrap_or_default(), p["text"].as_str().unwrap_or_default().to_string())).collect())
    }

    async fn learn(&self, pcm: &[f32], text: &str, phrase: Option<u64>) -> anyhow::Result<()> {
        let v = self.vector_of(pcm).await?;
        let row = match phrase {
            Some(id) => self.phrase_by_id(id).await?,
            None => None,
        };
        match row {
            Some(row) => {
                let id = row.1["phrase_id"].as_u64().unwrap_or_default();
                self.keep_actual(id, row.1["text"].as_str().unwrap_or(text), "learned", pcm, &v).await?;
                self.adjust(row, Some(&v), &[], "missed").await
            }
            None => self.new_phrase(text, "learned", pcm, &v).await.map(drop),
        }
    }

    async fn confirm(&self, matched: &FillerMatch, pcm: &[f32], said: &str) -> anyhow::Result<bool> {
        let v = self.vector_of(pcm).await?;
        let Some(row) = self.phrase_by_id(matched.id).await? else { return Ok(true) };
        // Its own words: a sound of it.
        if same_words(said, &matched.text) {
            self.keep_actual(matched.id, &matched.text, "learned", pcm, &v).await?;
            return self.adjust(row, Some(&v), &[], "matched").await.map(|()| true);
        }
        // Another filler's words: a sound of that one; the matched one moves off it.
        if let Some(right) = self.phrase_by_text(said).await? {
            let phrase = right.1["phrase_id"].as_u64().unwrap_or_default();
            self.keep_actual(phrase, right.1["text"].as_str().unwrap_or(said), "learned", pcm, &v).await?;
            self.adjust(right, Some(&v), &[], "missed").await?;
            self.adjust(row, None, std::slice::from_ref(&v), "matched another filler").await?;
            return Ok(true);
        }
        // Real speech: kept as such; every centroid it got into moves off it.
        self.store.insert(NEGATIVES, &v, json!({ "vector_type": "negative", "said": said, "matched_phrase": matched.id })).await?;
        let centroids = self.store.list(CENTROIDS).await?;
        let vectors = self.store.vectors(CENTROIDS, &centroids.iter().map(|(id, _)| *id).collect::<Vec<_>>()).await?;
        for (id, p) in centroids {
            let bar = p["bar"].as_f64().unwrap_or(1.0) as f32;
            if vectors.get(&id).is_some_and(|c| dot(c, &v) >= bar) {
                self.adjust((id, p), None, std::slice::from_ref(&v), "real speech got in").await?;
            }
        }
        Ok(false)
    }

    fn longest_ms(&self) -> Option<u32> {
        Some(self.longest.load(Ordering::Relaxed)).filter(|ms| *ms > 0)
    }
}

/// The filler bank, judged by ear: System 1's audio model hears the sound,
/// is given the user's fillers as text, and says which (or none). What it
/// rules a filler stands: no second check by its words. The bank keeps the
/// fillers (and their sounds, for the Voices page).
pub struct ByEar {
    pub bank: Fillers,
    /// The model, then its fallbacks: the first that answers rules.
    pub judges: Vec<openai_compat::DecisionJudge>,
}

#[async_trait]
impl FillerBank for ByEar {
    async fn matches(&self, pcm: &[f32]) -> anyhow::Result<Option<FillerMatch>> {
        let phrases = self.bank.phrases().await?;
        if phrases.is_empty() {
            info!(target: "fillers", "🫧 no filler (none in the list)");
            return Ok(None);
        }
        let started = std::time::Instant::now();
        let words: Vec<String> = phrases.iter().map(|(_, t)| t.clone()).collect();
        let clip = vesper::audio::wav(pcm, RATE);
        let mut pick = Err(anyhow::anyhow!("no model to hear it"));
        for judge in &self.judges {
            pick = judge.filler_by_sound(&clip, &words).await;
            match &pick {
                Err(e) => tracing::warn!(target: "fillers", "by ear: {e:#} — trying the next"),
                Ok(_) => break,
            }
        }
        let pick = pick?;
        let ms = started.elapsed().as_millis() as u64;
        Ok(match pick {
            Some(i) => {
                info!(target: "fillers", text = %phrases[i].1, ms, "🫧 matched by ear");
                Some(FillerMatch { id: phrases[i].0, text: phrases[i].1.clone(), score: 1.0 })
            }
            None => {
                info!(target: "fillers", ms, "🫧 no filler, by ear");
                None
            }
        })
    }

    async fn phrases(&self) -> anyhow::Result<Vec<(u64, String)>> {
        self.bank.phrases().await
    }

    async fn learn(&self, pcm: &[f32], text: &str, phrase: Option<u64>) -> anyhow::Result<()> {
        self.bank.learn(pcm, text, phrase).await
    }

    async fn confirm(&self, _matched: &FillerMatch, _pcm: &[f32], _said: &str) -> anyhow::Result<bool> {
        Ok(true)
    }

    fn longest_ms(&self) -> Option<u32> {
        self.bank.longest_ms()
    }
}

/// Whether the bank has its presets (presets the user removed stay removed).
pub async fn has_presets(store: &Arc<dyn VectorStore>) -> bool {
    store.list(CENTROIDS).await.is_ok_and(|items| items.iter().any(|(_, p)| p["source"] == "preset"))
}

/// Every filler phrase, for the web app: `{id, text, source, sounds, audio}`
/// (`audio`: the URL of its latest sound, if kept).
pub async fn list(store: &Arc<dyn VectorStore>) -> anyhow::Result<serde_json::Value> {
    let actuals = store.list(ACTUALS).await?;
    Ok(store
        .list(CENTROIDS)
        .await?
        .into_iter()
        .map(|(_, p)| {
            let mine: Vec<_> = actuals.iter().filter(|(_, a)| a["phrase_id"] == p["phrase_id"]).collect();
            let audio = mine.iter().filter_map(|(id, a)| a["audio_url"].as_str().map(|u| (id, u))).max_by_key(|(id, _)| **id).map(|(_, u)| u);
            json!({ "id": p["phrase_id"], "text": p["text"], "source": p["source"], "sounds": mine.len(), "audio": audio })
        })
        .collect())
}

/// Forget phrase `phrase`: its centroid, its actual sounds and their audio.
pub async fn remove(store: &Arc<dyn VectorStore>, phrase: u64) -> anyhow::Result<()> {
    for (collection, files) in [(CENTROIDS, false), (ACTUALS, true)] {
        for (id, p) in store.list(collection).await? {
            if p["phrase_id"].as_u64() == Some(phrase) {
                store.remove(collection, id).await?;
                if files {
                    let _ = std::fs::remove_file(audio_path(id));
                }
            }
        }
    }
    Ok(())
}

/// Fish Audio set up to speak in the user's cloned voice: the enrollment
/// recording is the reference, with its words (Fish needs both).
struct Cloner {
    fish: fish_audio::FishTts,
    reference: Vec<u8>,
    said: String,
}

impl Cloner {
    async fn new(cfg: &AppConfig) -> anyhow::Result<Self> {
        anyhow::ensure!(cfg.tts.provider == "fish", "fillers are spoken in your voice with Fish Audio: [tts] provider is {}", cfg.tts.provider);
        let reference = std::fs::read(voice_dir().join("enroll.wav")).map_err(|e| anyhow::anyhow!("no enrolled voice to clone: {e}"))?;
        let pcm = vesper::audio::i16_bytes_to_f32(reference.get(44..).unwrap_or_default());
        let http = vesper_http::Http::untraced()?;
        let stt = crate::factory::build_stt(&http, cfg, &cfg.stt.provider, &cfg.stt.model)?;
        let said = stt.transcribe(&pcm).await?.unwrap_or_default();
        anyhow::ensure!(!said.trim().is_empty(), "no words heard in the enrollment recording");
        let p = cfg.provider("fish")?;
        let fish = fish_audio::FishTts::new(&p.base_url, &p.api_key, &cfg.tts.model, &cfg.tts.voice, RATE, 1.0, http)?;
        Ok(Self { fish, reference, said })
    }

    /// `text` in the user's voice (one retry: a dropped connection).
    async fn say(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let audio = match self.fish.say_like(text, &self.reference, &self.said, RATE).await {
            Ok(audio) => audio,
            Err(_) => self.fish.say_like(text, &self.reference, &self.said, RATE).await?,
        };
        anyhow::ensure!(!audio.is_empty(), "Fish returned no audio for {text:?}");
        Ok(audio)
    }
}

/// `text` spoken in the user's cloned voice: a new phrase, or another sound
/// of the phrase with those words.
pub async fn add_spoken(cfg: &AppConfig, store: Arc<dyn VectorStore>, text: &str) -> anyhow::Result<()> {
    let audio = Cloner::new(cfg).await?.say(text).await?;
    let bank = Fillers::new(store, cfg.fillers.threshold)?;
    let v = bank.vector_of(&audio).await?;
    match bank.phrase_by_text(text).await? {
        Some(row) => {
            let phrase = row.1["phrase_id"].as_u64().unwrap_or_default();
            bank.keep_actual(phrase, text, "added", &audio, &v).await?;
            bank.adjust(row, Some(&v), &[], "added").await?;
        }
        None => drop(bank.new_phrase(text, "added", &audio, &v).await?),
    }
    info!(target: "fillers", %text, "🫧 filler added in the user's voice");
    Ok(())
}

/// The presets of `[fillers]`, spoken in the user's cloned voice, replace
/// the old ones (and the bank from before centroids). Other phrases are
/// kept. How many were made.
pub async fn make_presets(cfg: &AppConfig, store: Arc<dyn VectorStore>) -> anyhow::Result<usize> {
    if !cfg.fillers.enabled || cfg.fillers.presets.is_empty() {
        return Ok(0);
    }
    let cloner = Cloner::new(cfg).await?;
    let bank = Fillers::new(store.clone(), cfg.fillers.threshold)?;
    for (id, _) in store.list(LEGACY).await? {
        store.remove(LEGACY, id).await?;
        let _ = std::fs::remove_file(audio_path(id));
    }
    for (_, p) in store.list(CENTROIDS).await? {
        if p["source"] == "preset" {
            remove(&store, p["phrase_id"].as_u64().unwrap_or_default()).await?;
        }
    }
    let mut made = 0;
    for text in &cfg.fillers.presets {
        match cloner.say(text).await {
            Ok(audio) => {
                let v = bank.vector_of(&audio).await?;
                bank.new_phrase(text, "preset", &audio, &v).await?;
                made += 1;
            }
            Err(e) => warn!(target: "fillers", %text, "preset not made: {e:#}"),
        }
    }
    info!(target: "fillers", made, "🫧 preset fillers in the user's voice");
    offered_save(&cfg.fillers.presets);
    Ok(made)
}

/// The presets already put in the bank once: one the user removed stays removed.
fn offered_path() -> PathBuf {
    voice_dir().join("fillers").join("presets_offered.json")
}
fn offered() -> Vec<String> {
    std::fs::read(offered_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}
fn offered_save(all: &[String]) {
    let _ = std::fs::create_dir_all(voice_dir().join("fillers"));
    let _ = std::fs::write(offered_path(), serde_json::to_vec(all).unwrap_or_default());
}

/// Presets new since the bank was made (e.g. other languages): spoken in the
/// user's voice and added once. A bank made before this record: what it
/// already has counts as offered.
pub async fn add_new_presets(cfg: &AppConfig, store: Arc<dyn VectorStore>) -> anyhow::Result<usize> {
    if !cfg.fillers.enabled {
        return Ok(0);
    }
    let have: Vec<String> = store.list(CENTROIDS).await?.into_iter().filter_map(|(_, p)| p["text"].as_str().map(String::from)).collect();
    let mut seen = offered();
    if seen.is_empty() {
        seen = cfg.fillers.presets.iter().filter(|t| have.iter().any(|h| same_words(h, t))).cloned().collect();
        // ponytail: an old bank's removed presets aren't known; the original 15 count as offered.
        seen.extend(["Mm-hmm.", "Uh-huh.", "Yeah.", "Okay.", "Right.", "Sure.", "Hmm.", "I see.", "Got it.", "Go on.", "Yes.", "Oh, okay.", "Alright.", "Haan.", "Theek hai."].map(String::from));
    }
    let new: Vec<&String> = cfg.fillers.presets.iter().filter(|t| !seen.contains(t) && !have.iter().any(|h| h == *t)).collect();
    if new.is_empty() {
        offered_save(&seen);
        return Ok(0);
    }
    let cloner = Cloner::new(cfg).await?;
    let bank = Fillers::new(store, cfg.fillers.threshold)?;
    let mut made = 0;
    for text in new {
        match cloner.say(text).await {
            Ok(audio) => {
                let v = bank.vector_of(&audio).await?;
                bank.new_phrase(text, "preset", &audio, &v).await?;
                made += 1;
            }
            Err(e) => warn!(target: "fillers", %text, "preset not made: {e:#}"),
        }
        seen.push(text.clone());
    }
    offered_save(&seen);
    info!(target: "fillers", made, "🫧 new preset fillers in the user's voice");
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A rising (or falling) tone, `ms` long.
    fn tone(from: f32, to: f32, ms: usize) -> Vec<f32> {
        let n = RATE as usize * ms / 1000;
        let mut phase = 0.0f32;
        (0..n).map(|i| { phase += std::f32::consts::TAU * (from + (to - from) * i as f32 / n as f32) / RATE as f32; 0.3 * phase.sin() }).collect()
    }

    async fn bank() -> (Fillers, Arc<dyn VectorStore>) {
        // The real store: vectors in turbovec (4-bit), learning on them decoded.
        let path = std::env::temp_dir().join(format!("vesper-fillers-test-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(path.with_extension("tvim"));
        let store = vesper_store::Store::open(&path).unwrap().scoped("test");
        let mut bank = Fillers::new(store.clone(), 0.8).unwrap();
        bank.audio = None; // not the user's data dir
        (bank, store)
    }

    /// Phrase `text`'s centroid: its payload and its vector (as the store holds it).
    async fn centroid(store: &Arc<dyn VectorStore>, text: &str) -> (Value, Vec<f32>) {
        let (id, p) = store.list(CENTROIDS).await.unwrap().into_iter().find(|(_, p)| p["text"] == text).unwrap();
        assert!(p.get("vector").is_none(), "no vector in the payload");
        (p, store.vectors(CENTROIDS, &[id]).await.unwrap().remove(&id).unwrap())
    }

    #[tokio::test]
    async fn a_phrase_learns_its_sounds_and_keeps_real_speech_out() {
        let (bank, store) = bank().await;
        let (okay, okay2, speech) = (tone(300.0, 600.0, 400), tone(320.0, 650.0, 450), tone(900.0, 200.0, 900));

        // The first sound makes the phrase: it matches itself.
        bank.learn(&okay, "Okay.", None).await.unwrap();
        let m = bank.matches(&okay).await.unwrap().expect("a sound matches its own phrase");
        assert_eq!(m.text, "Okay.");

        // Another "okay", named by system 1 (written "ok"): an actual of the same
        // phrase; every actual reaches the bar.
        let (id, _) = bank.phrases().await.unwrap().remove(0);
        bank.learn(&okay2, "ok", Some(id)).await.unwrap();
        let (c, cv) = centroid(&store, "Okay.").await;
        assert_eq!((store.list(CENTROIDS).await.unwrap().len(), store.list(ACTUALS).await.unwrap().len()), (1, 2), "one phrase, two actual sounds");
        let bar = c["bar"].as_f64().unwrap() as f32;
        assert!((BARS.0..=BARS.1).contains(&bar));
        for a in [&okay, &okay2] {
            let v = bank.vector_of(a).await.unwrap();
            assert!(dot(&v, &cv) >= bar || bar == BARS.0, "every actual reaches the bar");
        }

        // A match whose words are real speech: kept as such, it no longer gets in.
        let m = FillerMatch { id: c["phrase_id"].as_u64().unwrap(), text: "Okay.".into(), score: 0.95 };
        assert!(!bank.confirm(&m, &speech, "what time is it").await.unwrap());
        assert_eq!(store.list(NEGATIVES).await.unwrap().len(), 1);
        let (c, cv) = centroid(&store, "Okay.").await;
        let v = bank.vector_of(&speech).await.unwrap();
        assert!(dot(&v, &cv) < c["bar"].as_f64().unwrap() as f32 || c["bar"].as_f64().unwrap() as f32 == BARS.1, "real speech is kept out");

        // Removing the phrase removes it all.
        assert_eq!(list(&store).await.unwrap()[0]["sounds"], 2);
        remove(&store, c["phrase_id"].as_u64().unwrap()).await.unwrap();
        assert!(store.list(CENTROIDS).await.unwrap().is_empty() && store.list(ACTUALS).await.unwrap().is_empty());
    }
}
