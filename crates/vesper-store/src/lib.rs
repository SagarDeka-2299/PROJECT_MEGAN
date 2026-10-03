//! # `vesper-store` — the application's vector store
//!
//! One store for the whole daemon (every call, and later every user): the
//! semantic cache's answers and the users' fillers.
//!
//! - **SQLite** on disk is the truth: one row per vector, with its payload.
//! - **turbovec** (Google's TurboQuant, 4-bit) indexes each collection in
//!   memory, rebuilt from SQLite at open — no index files to keep in sync.
//! - A search takes turbovec's top candidates and **re-scores them exactly**
//!   (cosine on the stored vectors): its quantised scores pick, they never
//!   decide a threshold.
//!
//! [`Store::scoped`] gives one user's view: their collections only.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use rusqlite::{params, Connection};
use serde_json::Value;
use turbovec::IdMapIndex;
use vesper::traits::{Hit, VectorStore};

/// turbovec's code width: 4 bits a coordinate (~8× smaller than f32).
const BITS: usize = 4;
/// turbovec candidates per wanted hit, re-scored exactly.
const CANDIDATES_PER_HIT: usize = 4;

pub struct Store {
    db: Mutex<Connection>,
    sets: RwLock<HashMap<String, Set>>,
}

/// One collection in memory: the index and the exact (unit) vectors.
struct Set {
    /// Vector width (padded to a multiple of 8).
    dim: usize,
    index: IdMapIndex,
    exact: HashMap<u64, Vec<f32>>,
    /// Insertion order (ids grow), for `list`.
    order: Vec<u64>,
}

impl Store {
    /// Open (or create) the store at `path` and index what it holds.
    pub fn open(path: &Path) -> anyhow::Result<Arc<Self>> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS item (
                 id         INTEGER PRIMARY KEY AUTOINCREMENT,
                 collection TEXT NOT NULL,
                 vector     BLOB NOT NULL,
                 payload    TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS item_collection ON item (collection, id);",
        )?;
        let mut sets: HashMap<String, Set> = HashMap::new();
        {
            let mut rows = db.prepare("SELECT id, collection, vector FROM item ORDER BY id")?;
            let mut it = rows.query([])?;
            while let Some(r) = it.next()? {
                let (id, collection, blob): (i64, String, Vec<u8>) = (r.get(0)?, r.get(1)?, r.get(2)?);
                let v: Vec<f32> = blob.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                add(&mut sets, &collection, id as u64, v)?;
            }
        }
        let n: usize = sets.values().map(|s| s.order.len()).sum();
        tracing::info!(target: "store", path = %path.display(), vectors = n, collections = sets.len(), "🗂 vector store open");
        Ok(Arc::new(Self { db: Mutex::new(db), sets: RwLock::new(sets) }))
    }

    /// One user's view of the store: collection names are theirs alone.
    pub fn scoped(self: &Arc<Self>, user: &str) -> Arc<dyn VectorStore> {
        Arc::new(Scoped { store: self.clone(), prefix: format!("{user}/") })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn search(&self, collection: &str, query: &[f32], k: usize) -> anyhow::Result<Vec<(u64, f32)>> {
        let sets = self.sets.read().unwrap_or_else(|p| p.into_inner());
        let Some(set) = sets.get(collection).filter(|s| !s.order.is_empty() && k > 0) else { return Ok(Vec::new()) };
        let q = unit(query, set.dim);
        let n = (k * CANDIDATES_PER_HIT).max(16).min(set.order.len());
        let (_, ids) = set.index.try_search(&q, n).map(|r| (r.scores_for_query(0).to_vec(), r.ids_for_query(0).to_vec()))?;
        let mut hits: Vec<(u64, f32)> = ids.into_iter().filter_map(|id| set.exact.get(&id).map(|v| (id, dot(&q, v)))).collect();
        hits.sort_by(|a, b| b.1.total_cmp(&a.1));
        hits.truncate(k);
        Ok(hits)
    }

    fn payloads(&self, ids: &[u64]) -> anyhow::Result<HashMap<u64, Value>> {
        let db = self.db();
        let mut stmt = db.prepare("SELECT payload FROM item WHERE id = ?1")?;
        let mut out = HashMap::new();
        for &id in ids {
            let text: String = stmt.query_row(params![id as i64], |r| r.get(0))?;
            out.insert(id, serde_json::from_str(&text)?);
        }
        Ok(out)
    }

    fn insert(&self, collection: &str, vector: &[f32], payload: &Value) -> anyhow::Result<u64> {
        let blob: Vec<u8> = vector.iter().flat_map(|v| v.to_le_bytes()).collect();
        let id = {
            let db = self.db();
            db.execute("INSERT INTO item (collection, vector, payload) VALUES (?1, ?2, ?3)", params![collection, blob, payload.to_string()])?;
            db.last_insert_rowid() as u64
        };
        add(&mut self.sets.write().unwrap_or_else(|p| p.into_inner()), collection, id, vector.to_vec())?;
        Ok(id)
    }

    fn remove(&self, collection: &str, id: u64) -> anyhow::Result<()> {
        self.db().execute("DELETE FROM item WHERE id = ?1 AND collection = ?2", params![id as i64, collection])?;
        if let Some(set) = self.sets.write().unwrap_or_else(|p| p.into_inner()).get_mut(collection) {
            if set.exact.remove(&id).is_some() {
                set.index.remove(id);
                set.order.retain(|i| *i != id);
            }
        }
        Ok(())
    }

    fn update(&self, collection: &str, id: u64, payload: &Value) -> anyhow::Result<()> {
        self.db().execute("UPDATE item SET payload = ?1 WHERE id = ?2 AND collection = ?3", params![payload.to_string(), id as i64, collection])?;
        Ok(())
    }

    fn list(&self, collection: &str) -> anyhow::Result<Vec<(u64, Value)>> {
        let db = self.db();
        let mut stmt = db.prepare("SELECT id, payload FROM item WHERE collection = ?1 ORDER BY id")?;
        let rows = stmt.query_map(params![collection], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)))?;
        rows.map(|r| Ok(r.map(|(id, p)| (id, serde_json::from_str(&p).unwrap_or(Value::Null)))?)).collect()
    }
}

/// Index `v` under `id` in `collection` (created on first use, sized to `v`).
fn add(sets: &mut HashMap<String, Set>, collection: &str, id: u64, v: Vec<f32>) -> anyhow::Result<()> {
    let dim = v.len().div_ceil(8) * 8; // turbovec wants a multiple of 8: zero padding keeps every dot product
    let set = match sets.entry(collection.to_string()) {
        std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
        std::collections::hash_map::Entry::Vacant(e) => {
            e.insert(Set { dim: dim.max(8), index: IdMapIndex::new(dim.max(8), BITS).map_err(|e| anyhow::anyhow!("turbovec: {e}"))?, exact: HashMap::new(), order: Vec::new() })
        }
    };
    anyhow::ensure!(set.dim == dim, "collection {collection}: vectors are {} wide, got {}", set.dim, v.len());
    let u = unit(&v, dim);
    set.index.add_with_ids(&u, &[id]).map_err(|e| anyhow::anyhow!("turbovec: {e}"))?;
    set.exact.insert(id, u);
    set.order.push(id);
    Ok(())
}

/// `v` at unit length, zero-padded to `dim`.
fn unit(v: &[f32], dim: usize) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-12);
    let mut u: Vec<f32> = v.iter().map(|x| x / n).collect();
    u.resize(dim, 0.0);
    u
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// A user's view: their collections are `<user>/<name>`.
struct Scoped {
    store: Arc<Store>,
    prefix: String,
}

#[async_trait]
impl VectorStore for Scoped {
    // ponytail: SQLite and the index run on the caller's task (µs–ms at this
    // size); move them to spawn_blocking if collections grow to millions.
    async fn search(&self, collection: &str, vector: &[f32], k: usize) -> anyhow::Result<Vec<Hit>> {
        let name = format!("{}{collection}", self.prefix);
        let hits = self.store.search(&name, vector, k)?;
        let payloads = self.store.payloads(&hits.iter().map(|h| h.0).collect::<Vec<_>>())?;
        Ok(hits.into_iter().map(|(id, score)| Hit { id, score, payload: payloads.get(&id).cloned().unwrap_or(Value::Null) }).collect())
    }

    async fn insert(&self, collection: &str, vector: &[f32], payload: Value) -> anyhow::Result<u64> {
        self.store.insert(&format!("{}{collection}", self.prefix), vector, &payload)
    }

    async fn remove(&self, collection: &str, id: u64) -> anyhow::Result<()> {
        self.store.remove(&format!("{}{collection}", self.prefix), id)
    }

    async fn update(&self, collection: &str, id: u64, payload: Value) -> anyhow::Result<()> {
        self.store.update(&format!("{}{collection}", self.prefix), id, &payload)
    }

    async fn list(&self, collection: &str) -> anyhow::Result<Vec<(u64, Value)>> {
        self.store.list(&format!("{}{collection}", self.prefix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn path(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("vesper-store-test-{name}-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    fn v(seed: u64, dim: usize) -> Vec<f32> {
        (0..dim).map(|i| (((seed * 7919 + i as u64 * 104_729) % 1000) as f32 / 500.0) - 1.0).collect()
    }

    #[tokio::test]
    async fn exact_scores_by_user_and_back_after_reopen() {
        let p = path("reopen");
        let store = Store::open(&p).unwrap();
        let (me, you) = (store.scoped("me"), store.scoped("you"));
        let a = me.insert("fillers", &v(1, 96), json!({"text": "okay"})).await.unwrap();
        me.insert("fillers", &v(2, 96), json!({"text": "yeah"})).await.unwrap();
        you.insert("fillers", &v(1, 96), json!({"text": "theirs"})).await.unwrap();

        let hits = me.search("fillers", &v(1, 96), 2).await.unwrap();
        assert_eq!(hits[0].payload["text"], "okay");
        assert!((hits[0].score - 1.0).abs() < 1e-5, "re-scored exactly, not the quantised score: {}", hits[0].score);
        assert_eq!(me.list("fillers").await.unwrap().len(), 2, "users see only their own");

        me.remove("fillers", a).await.unwrap();
        drop((me, you, store));
        let me = Store::open(&p).unwrap().scoped("me");
        let hits = me.search("fillers", &v(1, 96), 5).await.unwrap();
        assert_eq!(hits.len(), 1, "reopened from SQLite: the removal stuck");
        assert_eq!(hits[0].payload["text"], "yeah");
        let _ = std::fs::remove_file(&p);
    }

    #[tokio::test]
    async fn any_width_and_finds_the_nearest_of_many() {
        let p = path("many");
        let s = Store::open(&p).unwrap().scoped("u");
        for i in 0..500 {
            s.insert("answers", &v(i, 1_536), json!(i)).await.unwrap();
        }
        let hits = s.search("answers", &v(321, 1_536), 3).await.unwrap();
        assert_eq!(hits[0].payload, json!(321));
        let odd = Store::open(&path("odd")).unwrap().scoped("u"); // 10 wide: padded to 16 for turbovec
        odd.insert("x", &v(3, 10), json!("a")).await.unwrap();
        assert_eq!(odd.search("x", &v(3, 10), 1).await.unwrap()[0].payload, json!("a"));
        let _ = std::fs::remove_file(&p);
    }
}
