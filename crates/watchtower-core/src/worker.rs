use anyhow::Result;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use std::sync::Arc;

use crate::config::Settings;
use crate::db::Database;
use crate::embedder::{cosine, ewma, mean_vector, Embedder};
use crate::extractors::Expander;
use crate::lang::guess_lang;
use crate::models::{Candidate, ExpandedVideo, FrontierItem, SeedRecord};
use crate::repo;
use crate::scoring::{gate_candidate, score_candidate, Gates, ScoreInputs, Weights};
use crate::title_text::build_indexed_text;
use crate::vectors::VectorStore;

pub struct CrawlerWorker {
    pub settings: Settings,
    pub db: Database,
    pub store: Arc<VectorStore>,
    pub embedder: Arc<dyn Embedder>,
    pub router: Arc<dyn Expander>,
    pub gates: Gates,
}

impl CrawlerWorker {
    pub fn new(
        settings: Settings,
        db: Database,
        store: Arc<VectorStore>,
        embedder: Arc<dyn Embedder>,
        router: Arc<dyn Expander>,
    ) -> Self {
        let mut theta_min = settings.theta_min as f64;
        if embedder.name() == "hashing" { theta_min = 0.0; }
        let gates = Gates {
            theta_min,
            depth_max: settings.depth_max,
            channel_cap: settings.channel_cap as f64,
            channel_cap_min_sample: 50,
        };
        Self { settings, db, store, embedder, router, gates }
    }

    pub async fn process(&self, item: &FrontierItem) -> Value {
        let mut stats = json!({
            "video_id": item.video_id, "candidates": 0, "admitted": 0,
            "rejected": 0, "indexed": 0, "error": Value::Null
        });
        let video = match self.router.expand(&item.video_id).await {
            Ok(v) => v,
            Err(err) => {
                let _ = repo::frontier_fail(&self.db, &item.video_id, 5).await;
                stats["error"] = json!(format!("expand: {err}"));
                return stats;
            }
        };
        match self.persist(&video, item, &mut stats).await {
            Ok(()) => { let _ = repo::frontier_complete(&self.db, &item.video_id).await; }
            Err(err) => {
                let _ = repo::frontier_fail(&self.db, &item.video_id, 5).await;
                stats["error"] = json!(format!("persist: {err}"));
            }
        }
        stats
    }

    async fn persist(&self, video: &ExpandedVideo, item: &FrontierItem, stats: &mut Value) -> Result<()> {
        repo::upsert_channel(&self.db, video.channel_id.as_deref(), video.channel_title.as_deref()).await?;
        repo::save_expanded_video(&self.db, video).await?;

        let seed: Option<SeedRecord> = match &item.seed_id {
            Some(sid) => repo::get_seed(&self.db, sid).await?,
            None => None,
        };
        let weights = Weights::from_map(seed.as_ref().map(|s| &s.weights));
        let centroid = seed.as_ref().and_then(|s| s.centroid.clone());
        let channel_only = seed.as_ref().map(|s| s.channel_only).unwrap_or(false);

        let parent_text = build_indexed_text(&video.title, video.description.as_deref(), video.channel_title.as_deref(), None);
        let parent_lang = guess_lang(Some(&format!("{} {}", video.title, video.description.as_deref().unwrap_or(""))));

        let mut candidates: Vec<Candidate> = video.related.iter()
            .filter(|c| !c.video_id.starts_with("mix:"))
            .cloned().collect();
        if channel_only {
            let before = candidates.len();
            candidates.retain(|c| same_channel(c, video));
            stats["skipped_other_channel"] = json!(before - candidates.len());
        }
        stats["candidates"] = json!(candidates.len());

        let candidate_texts: Vec<_> = candidates.iter()
            .map(|c| build_indexed_text(&c.title, None, c.channel_title.as_deref(), None))
            .collect();

        let mut texts = vec![parent_text.text.clone()];
        texts.extend(candidate_texts.iter().map(|t| t.text.clone()));
        let vectors = self.embedder.embed(texts).await?;
        let parent_vector = vectors.first().cloned().unwrap_or_default();
        let candidate_vectors: Vec<Vec<f32>> = vectors.into_iter().skip(1).collect();

        let parent_fanout = repo::edge_count_for_parent(&self.db, &video.video_id).await.unwrap_or(0);
        let mut gates = self.gates.clone();
        if channel_only { gates.channel_cap = 1.0; }

        let mut accepted: Vec<(Candidate, f64, Vec<f32>)> = Vec::new();
        for (candidate, vector) in candidates.iter().zip(candidate_vectors.iter()) {
            let same = same_channel(candidate, video);
            let fit_sim = match &centroid {
                Some(cent) if !cent.is_empty() => cosine(vector, cent) as f64,
                _ => 1.0,
            };
            let (same_count, total_pending) = repo::frontier_channel_ratio(
                &self.db, item.seed_id.as_deref(), candidate.channel_id.as_deref(), candidate.channel_title.as_deref(),
            ).await.unwrap_or((0, 0));
            let (ok, _reason) = gate_candidate(fit_sim, item.depth + 1, same_count, total_pending, &gates);
            if !ok {
                if let Some(v) = stats["rejected"].as_i64() { stats["rejected"] = json!(v + 1); }
                continue;
            }
            let dup_sim = self.nearest_similarity(vector).await;
            let priority = score_candidate(&ScoreInputs {
                fit_sim,
                parent_sim: cosine(vector, &parent_vector) as f64,
                same_channel: same,
                published_at: candidate.published_at,
                view_count: candidate.view_count,
                dup_sim,
                depth: item.depth + 1,
                parent_fanout,
            }, &weights, None);
            accepted.push((candidate.clone(), priority, vector.clone()));
        }

        let indexed = self.index_batch(video, &parent_text, &parent_lang, &parent_vector, &candidates, &candidate_texts, &candidate_vectors).await?;
        stats["indexed"] = json!(indexed);

        repo::insert_edges(&self.db, &video.video_id, &candidates).await?;
        for (candidate, priority, _) in &accepted {
            let admitted = repo::frontier_admit(
                &self.db, &candidate.video_id, item.seed_id.as_deref(), item.depth + 1,
                Some(&video.video_id), *priority,
            ).await.unwrap_or(false);
            if admitted { if let Some(v) = stats["admitted"].as_i64() { stats["admitted"] = json!(v + 1); } }
        }

        if let (Some(seed_id), Some(seed)) = (&item.seed_id, &seed) {
            let mut fresh = vec![parent_vector.clone()];
            fresh.extend(accepted.iter().map(|(_, _, v)| v.clone()));
            if let Ok(blended) = mean_vector(&fresh) {
                let updated = ewma(seed.centroid.as_deref(), &blended, 0.05);
                let _ = repo::update_seed_centroid(&self.db, seed_id, &updated).await;
            }
        }
        Ok(())
    }

    async fn index_batch(
        &self,
        video: &ExpandedVideo,
        parent_text: &crate::title_text::IndexedText,
        parent_lang: &str,
        parent_vector: &[f32],
        candidates: &[Candidate],
        candidate_texts: &[crate::title_text::IndexedText],
        candidate_vectors: &[Vec<f32>],
    ) -> Result<usize> {
        repo::save_indexed_videos(&self.db, candidates, "related").await?;
        let mut items: Vec<(String, Vec<f32>, Value)> = Vec::new();
        items.push((
            video.video_id.clone(), parent_vector.to_vec(),
            payload(&video.video_id, &video.title, &video.url(), video.channel_id.as_deref(), video.channel_title.as_deref(),
                video.published_at, video.duration_s, Some(parent_lang), video.is_short),
        ));
        repo::update_index_fields(&self.db, &video.video_id, Some(parent_lang), &parent_text.hashtags, &parent_text.chapter_titles, None).await?;
        repo::mark_embedded(&self.db, &video.video_id, self.embedder.name(), self.settings.embed_version,
            &self.embedder.embed_text_hash(&parent_text.text)).await?;

        for ((candidate, text), vector) in candidates.iter().zip(candidate_texts.iter()).zip(candidate_vectors.iter()) {
            let lang = guess_lang(Some(&candidate.title));
            items.push((
                candidate.video_id.clone(), vector.clone(),
                payload(&candidate.video_id, &candidate.title, &candidate.url(), candidate.channel_id.as_deref(),
                    candidate.channel_title.as_deref(), candidate.published_at, candidate.duration_s, Some(&lang), candidate.is_short),
            ));
            repo::update_index_fields(&self.db, &candidate.video_id, Some(&lang), &text.hashtags, &text.chapter_titles, None).await?;
            repo::mark_embedded(&self.db, &candidate.video_id, self.embedder.name(), self.settings.embed_version,
                &self.embedder.embed_text_hash(&text.text)).await?;
        }
        self.store.upsert(&items).await
    }

    async fn nearest_similarity(&self, vector: &[f32]) -> f64 {
        let hits = self.store.search(vector, 1, None, None, None, None, None, false);
        hits.first().map(|(_, score, _)| (*score as f64).max(0.0)).unwrap_or(0.0)
    }
}

fn same_channel(candidate: &Candidate, video: &ExpandedVideo) -> bool {
    if candidate.channel_id.is_some() && video.channel_id.is_some() {
        return candidate.channel_id == video.channel_id;
    }
    if let (Some(a), Some(b)) = (&candidate.channel_title, &video.channel_title) {
        return a.to_lowercase() == b.to_lowercase();
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn payload(
    video_id: &str, title: &str, url: &str, channel_id: Option<&str>, channel_title: Option<&str>,
    published_at: Option<DateTime<Utc>>, duration_s: Option<i64>, lang: Option<&str>, is_short: bool,
) -> Value {
    let mut map = Map::new();
    map.insert("video_id".into(), json!(video_id));
    map.insert("title".into(), json!(title));
    map.insert("url".into(), json!(url));
    if let Some(v) = channel_id { map.insert("channel_id".into(), json!(v)); }
    if let Some(v) = channel_title { map.insert("channel_title".into(), json!(v)); }
    if let Some(v) = published_at { map.insert("published_at".into(), json!(v.timestamp())); }
    if let Some(v) = duration_s { map.insert("duration_s".into(), json!(v)); }
    if let Some(v) = lang { map.insert("lang".into(), json!(v)); }
    map.insert("is_short".into(), json!(is_short));
    Value::Object(map)
}
