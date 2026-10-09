//! # `vesper-store` — the application's vector store
//!
//! One store for the whole daemon (every call, and later every user): the
//! semantic cache's answers and the users' fillers.
//!
//! - **turbovec** (Google's TurboQuant, 4-bit) holds the vectors — and only
//!   turbovec: one `.tvim` file per collection (`<store>.tvim/`), written on
//!   every change. Searches are scored by turbovec, on the 4-bit codes.
//! - **SQLite** holds each item's payload (and ids, in order) — no vectors.
//! - [`VectorStore::vectors`] gives the vectors back **decoded from the
//!   4-bit codes** ([`decode`]): exactly what turbovec scores against.
//!
//! [`Store::scoped`] gives one user's view: their collections only.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use async_trait::async_trait;
use rusqlite::{params, Connection};
use serde_json::Value;
use turbovec::IdMapIndex;
use vesper::traits::{Hit, VectorStore};

/// turbovec's code width: 4 bits a coordinate (~8× smaller than f32).
const BITS: usize = 4;

pub struct Store {
    db: Mutex<Connection>,
    /// Where each collection's `.tvim` lives.
    dir: PathBuf,
    sets: RwLock<HashMap<String, IdMapIndex>>,
}

impl Store {
    /// Open (or create) the store at `path` (SQLite) with its vectors in
    /// `<path>.tvim/`. A store from before (vectors in SQLite) moves its
    /// vectors to turbovec once; SQLite and turbovec are then reconciled
    /// (an item missing from either is dropped from both).
    pub fn open(path: &Path) -> anyhow::Result<Arc<Self>> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let dir = path.with_extension("tvim");
        std::fs::create_dir_all(&dir)?;
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS item (
                 id         INTEGER PRIMARY KEY AUTOINCREMENT,
                 collection TEXT NOT NULL,
                 payload    TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS item_collection ON item (collection, id);",
        )?;
        let mut sets: HashMap<String, IdMapIndex> = HashMap::new();
        for entry in std::fs::read_dir(&dir)? {
            let file = entry?.path();
            let Some(name) = file.file_stem().and_then(|s| s.to_str()).filter(|_| file.extension().is_some_and(|e| e == "tvim")).and_then(unhex) else { continue };
            sets.insert(name, IdMapIndex::load(&file).map_err(|e| anyhow::anyhow!("loading {}: {e}", file.display()))?);
        }
        let store = Self { db: Mutex::new(db), dir, sets: RwLock::new(sets) };
        store.migrate()?;
        store.reconcile()?;
        let sets = store.sets.read().unwrap_or_else(|p| p.into_inner());
        let n: usize = sets.values().map(|s| s.len()).sum();
        tracing::info!(target: "store", path = %path.display(), vectors = n, collections = sets.len(), "🗂 vector store open (turbovec, 4-bit)");
        drop(sets);
        Ok(Arc::new(store))
    }

    /// One user's view of the store: collection names are theirs alone.
    pub fn scoped(self: &Arc<Self>, user: &str) -> Arc<dyn VectorStore> {
        Arc::new(Scoped { store: self.clone(), prefix: format!("{user}/") })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn file(&self, collection: &str) -> PathBuf {
        self.dir.join(format!("{}.tvim", hex(collection)))
    }

    /// A store from before turbovec held the vectors: each row's vector
    /// goes into its collection's index, then SQLite keeps payloads only
    /// (a payload's own `"vector"` copy is dropped too) and is vacuumed.
    fn migrate(&self) -> anyhow::Result<()> {
        let db = self.db();
        let old = db.prepare("SELECT 1 FROM pragma_table_info('item') WHERE name = 'vector'")?.exists([])?;
        if !old {
            return Ok(());
        }
        let rows: Vec<(u64, String, Vec<f32>)> = {
            let mut q = db.prepare("SELECT id, collection, vector FROM item ORDER BY id")?;
            let it = q.query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?, r.get::<_, Vec<u8>>(2)?)))?;
            it.map(|r| r.map(|(id, c, blob)| (id, c, blob.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()))).collect::<Result<_, _>>()?
        };
        let mut sets = self.sets.write().unwrap_or_else(|p| p.into_inner());
        for (id, collection, v) in &rows {
            add(&mut sets, collection, *id, v)?;
        }
        for (collection, index) in sets.iter() {
            index.write(self.file(collection))?;
        }
        db.execute_batch(
            "BEGIN;
             CREATE TABLE item_new (id INTEGER PRIMARY KEY AUTOINCREMENT, collection TEXT NOT NULL, payload TEXT NOT NULL);
             INSERT INTO item_new (id, collection, payload) SELECT id, collection, payload FROM item;
             DROP TABLE item;
             ALTER TABLE item_new RENAME TO item;
             CREATE INDEX IF NOT EXISTS item_collection ON item (collection, id);
             COMMIT;",
        )?;
        let payloads: Vec<(i64, String)> = db.prepare("SELECT id, payload FROM item")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        for (id, text) in payloads {
            if let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(&text) {
                if map.remove("vector").is_some() {
                    db.execute("UPDATE item SET payload = ?1 WHERE id = ?2", params![Value::Object(map).to_string(), id])?;
                }
            }
        }
        db.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?; // the old vector pages leave the file now
        tracing::info!(target: "store", vectors = rows.len(), "🗂 vectors moved from SQLite to turbovec");
        Ok(())
    }

    /// An item is a payload row **and** a vector: one without the other (a
    /// crash between the two writes) is dropped.
    fn reconcile(&self) -> anyhow::Result<()> {
        let db = self.db();
        let rows: Vec<(u64, String)> = db.prepare("SELECT id, collection FROM item")?.query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?)))?.collect::<Result<_, _>>()?;
        let mut sets = self.sets.write().unwrap_or_else(|p| p.into_inner());
        let mut kept: HashMap<&str, Vec<u64>> = HashMap::new();
        for (id, collection) in &rows {
            if sets.get(collection).is_some_and(|s| s.contains(*id)) {
                kept.entry(collection).or_default().push(*id);
            } else {
                db.execute("DELETE FROM item WHERE id = ?1", params![*id as i64])?;
            }
        }
        for (collection, index) in sets.iter_mut() {
            let stray: Vec<u64> = index.iter_ids().filter(|id| !kept.get(collection.as_str()).is_some_and(|k| k.contains(id))).collect();
            if !stray.is_empty() {
                for id in stray {
                    index.remove(id);
                }
                index.write(self.file(collection))?;
            }
        }
        Ok(())
    }

    /// The `k` nearest, scored by turbovec on the 4-bit codes.
    fn search(&self, collection: &str, query: &[f32], k: usize) -> anyhow::Result<Vec<(u64, f32)>> {
        let sets = self.sets.read().unwrap_or_else(|p| p.into_inner());
        let Some(index) = sets.get(collection).filter(|s| !s.is_empty() && k > 0) else { return Ok(Vec::new()) };
        let Some(dim) = index.dim_opt() else { return Ok(Vec::new()) };
        let q = unit(query, dim);
        let r = index.try_search(&q, k.min(index.len()))?;
        Ok(r.ids_for_query(0).iter().copied().zip(r.scores_for_query(0).iter().copied()).collect())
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
        let id = {
            let db = self.db();
            db.execute("INSERT INTO item (collection, payload) VALUES (?1, ?2)", params![collection, payload.to_string()])?;
            db.last_insert_rowid() as u64
        };
        let mut sets = self.sets.write().unwrap_or_else(|p| p.into_inner());
        let saved = add(&mut sets, collection, id, vector).and_then(|()| Ok(sets[collection].write(self.file(collection))?));
        if let Err(e) = saved {
            // Not in turbovec: not stored at all.
            if let Some(index) = sets.get_mut(collection) {
                index.remove(id);
            }
            self.db().execute("DELETE FROM item WHERE id = ?1", params![id as i64])?;
            return Err(e);
        }
        Ok(id)
    }

    fn remove(&self, collection: &str, id: u64) -> anyhow::Result<()> {
        let mut sets = self.sets.write().unwrap_or_else(|p| p.into_inner());
        if let Some(index) = sets.get_mut(collection) {
            if index.remove(id) {
                index.write(self.file(collection))?;
            }
        }
        self.db().execute("DELETE FROM item WHERE id = ?1 AND collection = ?2", params![id as i64, collection])?;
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

    /// `ids`' vectors in `collection`, decoded from the 4-bit codes.
    fn vectors(&self, collection: &str, ids: &[u64]) -> anyhow::Result<HashMap<u64, Vec<f32>>> {
        let sets = self.sets.read().unwrap_or_else(|p| p.into_inner());
        let Some(index) = sets.get(collection) else { return Ok(HashMap::new()) };
        let mut all = decode(index)?;
        all.retain(|id, _| ids.contains(id));
        Ok(all)
    }
}

/// Index `v` (at unit length) under `id` in `collection`, created on first use.
fn add(sets: &mut HashMap<String, IdMapIndex>, collection: &str, id: u64, v: &[f32]) -> anyhow::Result<()> {
    let dim = (v.len().div_ceil(8) * 8).max(8); // turbovec wants a multiple of 8: zero padding keeps every dot product
    let index = match sets.entry(collection.to_string()) {
        std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
        std::collections::hash_map::Entry::Vacant(e) => e.insert(IdMapIndex::new(dim, BITS).map_err(|e| anyhow::anyhow!("turbovec: {e}"))?),
    };
    let have = index.dim_opt().unwrap_or(dim);
    anyhow::ensure!(have == dim, "collection {collection}: vectors are {have} wide, got {}", v.len());
    index.add_with_ids(&unit(v, dim), &[id]).map_err(|e| anyhow::anyhow!("turbovec: {e}"))?;
    Ok(())
}

/// Every vector of `index`, decoded from its 4-bit codes: the vector turbovec
/// scores against — its estimate of `<v, q>` is `<decoded, q>` for any query.
///
/// This mirrors turbovec's own reconstruction (`reencode_stored_rows`):
/// coordinate `d` of a row's code lives in its bit-plane rows (plane `p`,
/// byte `d / 8`, bit `7 - d % 8` is the code's bit `p`); in the rotated
/// space the row is `centroid[code] / tq_scale[d] - tq_shift[d]` (no
/// calibration: just the centroid), times the row's scale; the rotation is
/// orthogonal, so `Rᵀ` takes it back: `decodedᵢ = <R eᵢ, w>`.
pub fn decode(index: &IdMapIndex) -> anyhow::Result<HashMap<u64, Vec<f32>>> {
    let img = turbovec::convert::read(&index.to_bytes())?;
    let (bits, dim, n) = (img.bit_width, img.dim, img.n_vectors);
    if n == 0 {
        return Ok(HashMap::new());
    }
    let ids = img.ids.as_ref().ok_or_else(|| anyhow::anyhow!("turbovec image without ids"))?;
    let (_, centroids) = turbovec::expected_codebook(bits, dim);
    let calibrated = !img.tqplus_shift.is_empty();
    let rot = rotation_columns(dim);
    let plane = dim / 8;
    let row_bytes = bits * plane;
    let mut out = HashMap::with_capacity(n);
    let mut w = vec![0.0f64; dim];
    for (r, &id) in ids.iter().enumerate() {
        let row = &img.packed_codes[r * row_bytes..(r + 1) * row_bytes];
        let scale = f64::from(img.scales[r]);
        for (d, slot) in w.iter_mut().enumerate() {
            let code = (0..bits).fold(0usize, |c, p| c | ((((row[p * plane + d / 8] >> (7 - d % 8)) & 1) as usize) << p));
            let mut x = f64::from(centroids[code]);
            if calibrated {
                x = x / f64::from(img.tqplus_scale[d]) - f64::from(img.tqplus_shift[d]);
            }
            *slot = scale * x;
        }
        let v: Vec<f32> = (0..dim).map(|i| rot[i * dim..(i + 1) * dim].iter().zip(&w).map(|(a, b)| f64::from(*a) * b).sum::<f64>() as f32).collect();
        out.insert(id, v);
    }
    Ok(out)
}

/// `R eᵢ` for every axis `i` (row `i` of the buffer), for turbovec's
/// rotation at `dim`: computed once per width.
fn rotation_columns(dim: usize) -> Arc<Vec<f32>> {
    static CACHE: OnceLock<Mutex<HashMap<usize, Arc<Vec<f32>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(c) = cache.lock().unwrap_or_else(|p| p.into_inner()).get(&dim) {
        return c.clone();
    }
    let rot = turbovec::rotation::Rotation::new(dim);
    let mut cols = vec![0.0f32; dim * dim];
    for i in 0..dim {
        let e = &mut cols[i * dim..(i + 1) * dim];
        e[i] = 1.0;
        rot.apply(e);
    }
    let cols = Arc::new(cols);
    cache.lock().unwrap_or_else(|p| p.into_inner()).insert(dim, cols.clone());
    cols
}

/// `v` at unit length, zero-padded to `dim`.
fn unit(v: &[f32], dim: usize) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-12);
    let mut u: Vec<f32> = v.iter().map(|x| x / n).collect();
    u.resize(dim, 0.0);
    u
}

/// A collection name as a file name (any characters, reversible).
fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<String> {
    let bytes: Option<Vec<u8>> = (0..s.len()).step_by(2).map(|i| s.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect();
    String::from_utf8(bytes?).ok()
}

/// A user's view: their collections are `<user>/<name>`.
struct Scoped {
    store: Arc<Store>,
    prefix: String,
}

#[async_trait]
impl VectorStore for Scoped {
    // ponytail: SQLite and turbovec run on the caller's task, and every change
    // rewrites the collection's .tvim (µs–ms at this size); move to
    // spawn_blocking and turbovec's incremental `sync` if collections grow large.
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

    async fn vectors(&self, collection: &str, ids: &[u64]) -> anyhow::Result<HashMap<u64, Vec<f32>>> {
        self.store.vectors(&format!("{}{collection}", self.prefix), ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn path(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("vesper-store-test-{name}-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_dir_all(p.with_extension("tvim"));
        p
    }

    fn v(seed: u64, dim: usize) -> Vec<f32> {
        (0..dim).map(|i| (((seed * 7919 + i as u64 * 104_729) % 1000) as f32 / 500.0) - 1.0).collect()
    }

    fn dot(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).map(|(x, y)| x * y).sum()
    }

    #[tokio::test]
    async fn turbovec_holds_the_vectors_sqlite_the_payloads_and_both_survive_reopen() {
        let p = path("reopen");
        let store = Store::open(&p).unwrap();
        let (me, you) = (store.scoped("me"), store.scoped("you"));
        let a = me.insert("fillers", &v(1, 96), json!({"text": "okay"})).await.unwrap();
        me.insert("fillers", &v(2, 96), json!({"text": "yeah"})).await.unwrap();
        you.insert("fillers", &v(1, 96), json!({"text": "theirs"})).await.unwrap();

        let hits = me.search("fillers", &v(1, 96), 2).await.unwrap();
        assert_eq!(hits[0].payload["text"], "okay");
        assert!((hits[0].score - 1.0).abs() < 0.05, "turbovec's 4-bit score: {}", hits[0].score);
        assert_eq!(me.list("fillers").await.unwrap().len(), 2, "users see only their own");
        let cols: Vec<String> = store.db().prepare("SELECT name FROM pragma_table_info('item')").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert!(!cols.contains(&"vector".to_string()), "no vectors in SQLite: {cols:?}");

        me.remove("fillers", a).await.unwrap();
        drop((me, you, store));
        let me = Store::open(&p).unwrap().scoped("me");
        let hits = me.search("fillers", &v(1, 96), 5).await.unwrap();
        assert_eq!(hits.len(), 1, "reopened from the .tvim: the removal stuck");
        assert_eq!(hits[0].payload["text"], "yeah");
    }

    /// The decode is turbovec's own estimate: `<decoded, q>` is the score its
    /// search gives (which rounds the query to 8-bit lookup tables, so they
    /// agree to that rounding, not bit for bit), and its ranking.
    #[tokio::test]
    async fn decoded_vectors_score_as_turbovec_does() {
        for dim in [96usize, 1_536] {
            let mut index = IdMapIndex::new(dim, BITS).unwrap();
            let rows: Vec<Vec<f32>> = (0..40).map(|i| unit(&v(i, dim), dim)).collect();
            for (i, r) in rows.iter().enumerate() {
                index.add_with_ids(r, &[100 + i as u64]).unwrap();
            }
            let decoded = decode(&index).unwrap();
            assert_eq!(decoded.len(), 40);
            let mut worst = 0f32;
            for qi in 0..20u64 {
                let q = unit(&v(1_000 + qi, dim), dim);
                let r = index.try_search(&q, 40).unwrap();
                for (id, score) in r.ids_for_query(0).iter().zip(r.scores_for_query(0)) {
                    worst = worst.max((dot(&decoded[id], &q) - score).abs());
                }
                let mut ours: Vec<(u64, f32)> = decoded.iter().map(|(id, d)| (*id, dot(d, &q))).collect();
                ours.sort_by(|a, b| b.1.total_cmp(&a.1));
                assert_eq!(ours[0].0, r.ids_for_query(0)[0], "the same nearest item as turbovec's search (dim {dim})");
            }
            assert!(worst < 0.01, "decoded · q vs turbovec's score, dim {dim}: worst {worst}");
            // Close to what was stored (4-bit quantisation error only).
            let err = rows.iter().enumerate().map(|(i, r)| 1.0 - dot(r, &decoded[&(100 + i as u64)]) / dot(&decoded[&(100 + i as u64)], &decoded[&(100 + i as u64)]).sqrt()).fold(0f32, f32::max);
            assert!(err < 0.02, "decoded direction vs stored, dim {dim}: cosine off by {err}");
            eprintln!("dim {dim}: |decoded·q − turbovec score| ≤ {worst:.6}; decoded vs stored direction: cosine off by ≤ {err:.6}");
        }
    }

    #[tokio::test]
    async fn a_store_with_vectors_in_sqlite_moves_them_to_turbovec() {
        let p = path("migrate");
        {
            let db = Connection::open(&p).unwrap();
            db.execute_batch("CREATE TABLE item (id INTEGER PRIMARY KEY AUTOINCREMENT, collection TEXT NOT NULL, vector BLOB NOT NULL, payload TEXT NOT NULL);").unwrap();
            for (i, text) in ["okay", "yeah"].iter().enumerate() {
                let blob: Vec<u8> = v(i as u64 + 1, 96).iter().flat_map(|x| x.to_le_bytes()).collect();
                db.execute("INSERT INTO item (collection, vector, payload) VALUES ('u/fillers', ?1, ?2)", params![blob, json!({"text": text, "vector": [1.0, 2.0]}).to_string()]).unwrap();
            }
        }
        let store = Store::open(&p).unwrap();
        let s = store.scoped("u");
        assert_eq!(s.search("fillers", &v(2, 96), 1).await.unwrap()[0].payload, json!({"text": "yeah"}), "found by its vector; the payload's own copy is gone");
        assert!(p.with_extension("tvim").join(format!("{}.tvim", hex("u/fillers"))).is_file());
        let id = s.insert("fillers", &v(3, 96), json!({"text": "sure"})).await.unwrap();
        assert_eq!(id, 3, "ids go on from before");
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
    }
}
