use anyhow::Result;
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::RwLock;

use crate::db::Database;
use crate::storage::{encode_json, now_ts};

pub const QUANT: f32 = 127.0;

/// Normalise and quantise to int8, mirroring `np.clip(np.rint(arr * 127), -127, 127)`.
pub fn quantize(vector: &[f32]) -> Vec<i8> {
    let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    let scale = if norm > 0.0 { 1.0 / norm } else { 1.0 };
    vector
        .iter()
        .map(|v| {
            let scaled = (*v * scale * QUANT).round_ties_even();
            scaled.clamp(-127.0, 127.0) as i8
        })
        .collect()
}

pub fn dequantize(blob: &[u8], dim: usize) -> Vec<f32> {
    blob.iter()
        .take(dim)
        .map(|b| (*b as i8) as f32 / QUANT)
        .collect()
}

#[derive(Default)]
struct Mirror {
    ids: Vec<String>,
    slot: HashMap<String, usize>,
    mat: Vec<i8>, // row-major n * dim
    norms: Vec<f32>,
    lang: Vec<Option<String>>,
    channel: Vec<Option<String>>,
    published: Vec<i64>,
    duration: Vec<i64>,
    short: Vec<bool>,
}

pub struct VectorStore {
    db: Database,
    dim: usize,
    mirror: RwLock<Mirror>,
    loaded: RwLock<bool>,
}

impl VectorStore {
    pub fn new(db: Database, dim: usize) -> Self {
        Self {
            db,
            dim,
            mirror: RwLock::new(Mirror::default()),
            loaded: RwLock::new(false),
        }
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    pub async fn ensure_collection(&self, recreate: bool) -> Result<()> {
        if recreate {
            self.db.execute("DELETE FROM vectors", [])?;
        }
        self.reload().await
    }

    pub async fn reload(&self) -> Result<()> {
        let dim = self.dim;
        let rows = self
            .db
            .query_all(
                "SELECT video_id, vec, lang, channel_id, published_at, duration_s, is_short \
                 FROM vectors ORDER BY rowid",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<i64>>(4)?,
                        row.get::<_, Option<i64>>(5)?,
                        row.get::<_, i64>(6)?,
                    ))
                },
            )?;
        let mut m = Mirror::default();
        for (id, blob, lang, channel, published, duration, short) in rows {
            if blob.len() != dim {
                continue;
            }
            let idx = m.ids.len();
            m.slot.insert(id.clone(), idx);
            m.ids.push(id);
            m.mat.extend(blob.iter().map(|b| *b as i8));
            let norm = blob
                .iter()
                .map(|b| {
                    let v = (*b as i8) as f32;
                    v * v
                })
                .sum::<f32>()
                .sqrt();
            m.norms.push(norm);
            m.lang.push(lang);
            m.channel.push(channel);
            m.published.push(published.unwrap_or(0));
            m.duration.push(duration.unwrap_or(0));
            m.short.push(short != 0);
        }
        *self.mirror.write().unwrap() = m;
        *self.loaded.write().unwrap() = true;
        Ok(())
    }

    pub async fn upsert(&self, items: &[(String, Vec<f32>, Value)]) -> Result<usize> {
        if items.is_empty() {
            return Ok(0);
        }
        let stamp = now_ts();
        let mut rows: Vec<(String, Vec<u8>, Option<String>, Option<String>, Option<i64>, Option<i64>, i64)> = Vec::new();
        for (id, vector, payload) in items {
            let q = quantize(vector);
            let blob: Vec<u8> = q.iter().map(|v| *v as u8).collect();
            let s = |key: &str| payload.get(key).and_then(|v| v.as_str()).map(|v| v.to_string());
            let i = |key: &str| payload.get(key).and_then(|v| v.as_i64());
            let short = payload.get("is_short").and_then(|v| v.as_bool()).unwrap_or(false);
            rows.push((id.clone(), blob, s("lang"), s("channel_id"), i("published_at"), i("duration_s"), short as i64));
        }
        // Persist in one serialized transaction.
        let rows_for_db = rows.clone();
        let stamp_copy = stamp;
        self.db
            .transaction(move |conn| {
                let mut stmt = conn.prepare(
                    "INSERT INTO vectors (video_id, vec, lang, channel_id, published_at, duration_s, is_short, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
                     ON CONFLICT (video_id) DO UPDATE SET vec=excluded.vec, lang=excluded.lang, \
                     channel_id=excluded.channel_id, published_at=excluded.published_at, \
                     duration_s=excluded.duration_s, is_short=excluded.is_short, updated_at=excluded.updated_at",
                )?;
                for (id, blob, lang, channel, published, duration, short) in &rows_for_db {
                    stmt.execute(params![id, blob, lang, channel, published, duration, short, stamp_copy])?;
                }
                Ok::<_, anyhow::Error>(())
            })?;

        let upserted = rows.len();
        let mut m = self.mirror.write().unwrap();
        for (id, blob, lang, channel, published, duration, short) in rows {
            if blob.len() != self.dim {
                continue;
            }
            let idx = match m.slot.get(&id).copied() {
                Some(idx) => idx,
                None => {
                    let idx = m.ids.len();
                    m.ids.push(id.clone());
                    m.slot.insert(id.clone(), idx);
                    m.mat.resize((idx + 1) * self.dim, 0);
                    m.norms.push(0.0);
                    m.lang.push(None);
                    m.channel.push(None);
                    m.published.push(0);
                    m.duration.push(0);
                    m.short.push(false);
                    idx
                }
            };
            let start = idx * self.dim;
            for (i, b) in blob.iter().enumerate() {
                m.mat[start + i] = *b as i8;
            }
            let norm = blob.iter().map(|b| { let v = (*b as i8) as f32; v * v }).sum::<f32>().sqrt();
            m.norms[idx] = norm;
            m.lang[idx] = lang;
            m.channel[idx] = channel;
            m.published[idx] = published.unwrap_or(0);
            m.duration[idx] = duration.unwrap_or(0);
            m.short[idx] = short != 0;
        }
        Ok(upserted)
    }

    pub fn set_published(&self, video_id: &str, published_at: Option<i64>) -> bool {
        let mut m = self.mirror.write().unwrap();
        if let Some(idx) = m.slot.get(video_id).copied() {
            m.published[idx] = published_at.unwrap_or(0);
            true
        } else {
            false
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search(
        &self,
        vector: &[f32],
        limit: usize,
        lang: Option<&str>,
        channel_id: Option<&str>,
        published_after: Option<i64>,
        published_before: Option<i64>,
        min_duration: Option<i64>,
        hide_shorts: bool,
    ) -> Vec<(String, f32, Value)> {
        let m = self.mirror.read().unwrap();
        let total = m.ids.len();
        if total == 0 || limit == 0 {
            return Vec::new();
        }
        let query = quantize(vector);
        let qnorm = query.iter().map(|v| { let x = *v as f32; x * x }).sum::<f32>().sqrt();
        let mut scored: Vec<(usize, f32)> = Vec::with_capacity(total);
        for idx in 0..total {
            if let Some(l) = lang {
                if m.lang[idx].as_deref() != Some(l) { continue; }
            }
            if let Some(c) = channel_id {
                if m.channel[idx].as_deref() != Some(c) { continue; }
            }
            if let Some(a) = published_after {
                if m.published[idx] < a { continue; }
            }
            if let Some(b) = published_before {
                if m.published[idx] == 0 || m.published[idx] > b { continue; }
            }
            if let Some(d) = min_duration {
                if m.duration[idx] < d { continue; }
            }
            if hide_shorts && m.short[idx] { continue; }
            let start = idx * self.dim;
            let mut dot = 0i32;
            for d in 0..self.dim {
                let row_v = m.mat[start + d] as i32;
                let q_v = query[d] as i32;
                dot += row_v * q_v;
            }
            let denom = m.norms[idx] * qnorm;
            let score = if denom > 0.0 { dot as f32 / denom } else { 0.0 };
            scored.push((idx, score));
        }
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(limit);
        scored
            .into_iter()
            .map(|(idx, score)| {
                let id = m.ids[idx].clone();
                let payload = json!({
                    "video_id": id,
                    "lang": m.lang[idx],
                    "channel_id": m.channel[idx],
                    "published_at": if m.published[idx] > 0 { Some(m.published[idx]) } else { None },
                    "duration_s": if m.duration[idx] > 0 { Some(m.duration[idx]) } else { None },
                    "is_short": m.short[idx],
                });
                (id, score, payload)
            })
            .collect()
    }

    pub async fn delete(&self, video_ids: &[String]) -> Result<usize> {
        if video_ids.is_empty() {
            return Ok(0);
        }
        self.db
            .execute(
                "DELETE FROM vectors WHERE video_id IN (SELECT value FROM json_each(?))",
                params![encode_json(&video_ids.to_vec())],
            )?;
        self.reload().await?;
        Ok(video_ids.len())
    }

    pub async fn stats(&self) -> Value {
        let total = self.db.fetchval_i64("SELECT count(*) FROM vectors", []).unwrap_or(0);
        let (n, ram_mb) = {
            let m = self.mirror.read().unwrap();
            let n = m.ids.len();
            (n, ((n * self.dim) as f64 / 1024.0 / 1024.0 * 10.0).round() / 10.0)
        };
        json!({
            "ok": true,
            "engine": "sqlite-int8",
            "vectors": total,
            "dim": self.dim,
            "ram_mb": ram_mb,
            "in_ram": n,
        })
    }
}
