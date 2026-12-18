use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::params_from_iter;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use crate::config::Settings;
use crate::db::Database;
use crate::embedder::Embedder;
use crate::models::SearchHit;
use crate::storage::{decompress_text, encode_json, to_ts};
use crate::trigram;
use crate::vectors::VectorStore;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SearchFilters {
    pub lang: Option<String>,
    pub channel_id: Option<String>,
    #[serde(default)]
    pub after: Option<DateTime<Utc>>,
    #[serde(default)]
    pub before: Option<DateTime<Utc>>,
    pub min_duration: Option<i64>,
    #[serde(default)]
    pub hide_shorts: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SearchDebug {
    pub dense: usize,
    pub trigram: usize,
    pub fused: usize,
    pub reranked: usize,
    pub timings_ms: BTreeMap<String, f64>,
}

pub struct SearchEngine {
    settings: Settings,
    db: Database,
    store: Arc<VectorStore>,
    embedder: Arc<dyn Embedder>,
}

pub fn rrf_fuse(rankings: &[Vec<String>], k: usize) -> HashMap<String, f64> {
    let mut scores: HashMap<String, f64> = HashMap::new();
    for ranking in rankings {
        for (rank, id) in ranking.iter().enumerate() {
            *scores.entry(id.clone()).or_insert(0.0) += 1.0 / (k as f64 + rank as f64 + 1.0);
        }
    }
    scores
}

impl SearchEngine {
    pub fn new(settings: Settings, db: Database, store: Arc<VectorStore>, embedder: Arc<dyn Embedder>) -> Self {
        Self { settings, db, store, embedder }
    }

    pub fn embedder(&self) -> &Arc<dyn Embedder> { &self.embedder }
    pub fn store(&self) -> &Arc<VectorStore> { &self.store }
    pub fn db(&self) -> &Database { &self.db }
    pub fn settings(&self) -> &Settings { &self.settings }

    pub async fn search(
        &self,
        query: &str,
        limit: usize,
        filters: &SearchFilters,
        mut debug: Option<&mut SearchDebug>,
    ) -> Result<Vec<SearchHit>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let started = Instant::now();

        // 1. dense (model may be missing/corrupt; lexical still works)
        let query_vector = match self.embedder.embed(vec![query.to_string()]).await {
            Ok(v) => v.into_iter().next().unwrap_or_default(),
            Err(err) => {
                tracing::warn!("dense query embedding unavailable: {err}");
                Vec::new()
            }
        };
        let dense_hits: Vec<_> = if query_vector.len() == self.store.dim() && query_vector.iter().any(|v| *v != 0.0) {
            self.store.search(
                &query_vector,
                self.settings.dense_limit,
                filters.lang.as_deref(),
                filters.channel_id.as_deref(),
                to_ts(filters.after),
                to_ts(filters.before),
                filters.min_duration,
                filters.hide_shorts,
            ).into_iter()
            .filter(|(_, score, _)| *score > self.settings.dense_min_score as f32)
            .collect()
        } else { Vec::new() };
        let dense_ids: Vec<String> = dense_hits.iter().map(|(id, _, _)| id.clone()).collect();
        let dense_scores: HashMap<String, f32> = dense_hits.iter().map(|(id, score, _)| (id.clone(), *score)).collect();
        if let Some(d) = debug.as_deref_mut() {
            d.dense = dense_ids.len();
            d.timings_ms.insert("dense".into(), started.elapsed().as_secs_f64() * 1000.0);
        }

        // 2. lexical
        let lexical_started = Instant::now();
        let lexical_rows = self.lexical_candidates(query, filters).await.unwrap_or_default();
        let lexical_ids: Vec<String> = lexical_rows.iter().map(|(id, _)| id.clone()).collect();
        let lexical_scores: HashMap<String, f64> = lexical_rows.iter().cloned().collect();
        if let Some(d) = debug.as_deref_mut() {
            d.trigram = lexical_ids.len();
            d.timings_ms.insert("lexical".into(), lexical_started.elapsed().as_secs_f64() * 1000.0);
        }

        // 3. fuse
        let fused = rrf_fuse(&[dense_ids.clone(), lexical_ids.clone()], self.settings.rrf_k);
        if let Some(d) = debug.as_deref_mut() {
            d.fused = fused.len();
        }
        if fused.is_empty() {
            return Ok(Vec::new());
        }
        let mut candidate_ids: Vec<String> = Vec::with_capacity(fused.len());
        let mut seen: HashSet<String> = HashSet::with_capacity(fused.len());
        for id in dense_ids.iter().chain(lexical_ids.iter()) {
            if fused.contains_key(id) && seen.insert(id.clone()) {
                candidate_ids.push(id.clone());
            }
        }
        candidate_ids.sort_by(|a, b| fused.get(b).unwrap().partial_cmp(fused.get(a).unwrap()).unwrap_or(std::cmp::Ordering::Equal));
        let pool_cap = (limit * 4).max(self.settings.rerank_candidates);
        candidate_ids.truncate(pool_cap);

        // 4. hydrate
        let rows = self.hydrate(&candidate_ids).await?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let all_ids: Vec<String> = rows.iter().map(|r| r.video_id.clone()).collect();

        // 5. rerank (no-op by default)
        let rerank_started = Instant::now();
        if let Some(d) = debug.as_deref_mut() {
            d.reranked = 0;
            d.timings_ms.insert("rerank".into(), rerank_started.elapsed().as_secs_f64() * 1000.0);
        }

        // 6. graph boost
        let graph_scores = self.graph_scores(&all_ids).await?;

        let mut hits = Vec::new();
        for row in rows {
            let base = *fused.get(&row.video_id).unwrap_or(&0.0);
            let graph = *graph_scores.get(&row.video_id).unwrap_or(&0.0);
            let score = base + self.settings.graph_boost as f64 * graph * base.abs();
            hits.push(SearchHit {
                video_id: row.video_id.clone(),
                title: row.title,
                url: row.url,
                channel_id: row.channel_id,
                channel_title: row.channel_title,
                published_at: row.published_at,
                duration_s: row.duration_s,
                lang: row.lang,
                is_short: row.is_short,
                score,
                dense_score: *dense_scores.get(&row.video_id).unwrap_or(&0.0) as f64,
                trigram_score: *lexical_scores.get(&row.video_id).unwrap_or(&0.0),
                rerank_score: None,
                graph_score: graph,
            });
        }
        hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        hits.truncate(limit);
        if let Some(d) = debug.as_deref_mut() {
            d.timings_ms.insert("total".into(), started.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(hits)
    }

    async fn lexical_candidates(&self, query: &str, filters: &SearchFilters) -> Result<Vec<(String, f64)>> {
        let Some(match_expr) = trigram::fts_query(query, 3) else { return Ok(Vec::new()); };
        let mut conditions = vec!["videos_fts MATCH ?".to_string()];
        let mut args: Vec<SqlValue> = vec![SqlValue::Text(match_expr)];
        if let Some(lang) = &filters.lang {
            conditions.push("v.lang = ?".into());
            args.push(SqlValue::Text(lang.clone()));
        }
        if let Some(cid) = &filters.channel_id {
            conditions.push("v.channel_id = ?".into());
            args.push(SqlValue::Text(cid.clone()));
        }
        if let Some(after) = to_ts(filters.after) {
            conditions.push("v.published_at >= ?".into());
            args.push(SqlValue::Integer(after));
        }
        if let Some(before) = to_ts(filters.before) {
            conditions.push("v.published_at <= ?".into());
            args.push(SqlValue::Integer(before));
        }
        if let Some(min_d) = filters.min_duration {
            if min_d > 0 {
                conditions.push("v.duration_s >= ?".into());
                args.push(SqlValue::Integer(min_d));
            }
        }
        if filters.hide_shorts {
            conditions.push("v.is_short = 0".into());
        }
        args.push(SqlValue::Integer((self.settings.lexical_limit * 2).max(100) as i64));
        let sql = format!(
            "SELECT v.video_id, v.title FROM videos_fts JOIN videos v ON v.rowid = videos_fts.rowid \
             WHERE {} ORDER BY bm25(videos_fts) LIMIT ?",
            conditions.join(" AND ")
        );
        let rows = self.db.query_all(&sql, params_from_iter(args.clone()), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        });
        let rows = match rows {
            Ok(r) => r,
            Err(_) => {
                let token = trigram::query_tokens(query, 3).into_iter().next().unwrap_or_else(|| query.to_string());
                let mut conds = vec!["title LIKE ?".to_string()];
                let mut largs: Vec<SqlValue> = vec![SqlValue::Text(format!("%{token}%"))];
                if let Some(lang) = &filters.lang {
                    conds.push("lang = ?".into());
                    largs.push(SqlValue::Text(lang.clone()));
                }
                if filters.hide_shorts {
                    conds.push("is_short = 0".into());
                }
                largs.push(SqlValue::Integer(self.settings.lexical_limit as i64));
                let sql = format!("SELECT video_id, title FROM videos WHERE {} LIMIT ?", conds.join(" AND "));
                self.db.query_all(&sql, params_from_iter(largs), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
            }
        };
        Ok(trigram::rank(query, &rows, self.settings.trigram_threshold as f64, self.settings.lexical_limit))
    }

    async fn hydrate(&self, ids: &[String]) -> Result<Vec<HydratedRow>> {
        if ids.is_empty() { return Ok(Vec::new()); }
        let rows = self.db.query_all(
            "SELECT video_id, title, url, channel_id, channel_title, published_at, duration_s, lang, is_short, description \
             FROM videos WHERE video_id IN (SELECT value FROM json_each(?))",
            rusqlite::params![encode_json(&ids.to_vec())],
            |row| {
                let desc: Option<Vec<u8>> = row.get(9)?;
                Ok(HydratedRow {
                    video_id: row.get(0)?,
                    title: row.get(1)?,
                    url: row.get(2)?,
                    channel_id: row.get(3)?,
                    channel_title: row.get(4)?,
                    published_at: crate::storage::iso_ts(row.get(5)?),
                    duration_s: row.get(6)?,
                    lang: row.get(7)?,
                    is_short: row.get::<_, i64>(8)? != 0,
                    description: decompress_text(desc),
                })
            },
        )?;
        Ok(rows)
    }

    async fn graph_scores(&self, ids: &[String]) -> Result<HashMap<String, f64>> {
        if ids.is_empty() { return Ok(HashMap::new()); }
        let rows = self.db.query_all(
            "SELECT child_id, count(*) AS incoming FROM edges \
             WHERE child_id IN (SELECT value FROM json_each(?)) GROUP BY child_id",
            rusqlite::params![encode_json(&ids.to_vec())],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as f64)),
        )?;
        if rows.is_empty() { return Ok(HashMap::new()); }
        let peak = rows.iter().map(|(_, n)| *n).fold(0.0f64, f64::max).max(1.0);
        Ok(rows.into_iter().map(|(id, n)| (id, n / peak)).collect())
    }
}

struct HydratedRow {
    video_id: String,
    title: String,
    url: String,
    channel_id: Option<String>,
    channel_title: Option<String>,
    published_at: Option<String>,
    duration_s: Option<i64>,
    lang: Option<String>,
    is_short: bool,
    #[allow(dead_code)]
    description: Option<String>,
}

#[allow(dead_code)]
fn _unused(_: HashSet<String>, _: Option<DateTime<Utc>>) {}
