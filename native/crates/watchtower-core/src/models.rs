use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Candidate {
    pub video_id: String,
    pub title: String,
    pub channel_id: Option<String>,
    pub channel_title: Option<String>,
    pub duration_s: Option<i64>,
    pub published_at: Option<DateTime<Utc>>,
    pub published_approx: bool,
    pub view_count: Option<i64>,
    pub is_short: bool,
    pub source: String,
    pub weight: f64,
}

impl Candidate {
    pub fn new(video_id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            video_id: video_id.into(),
            title: title.into(),
            source: "related".to_string(),
            weight: 1.0,
            published_approx: true,
            ..Default::default()
        }
    }
    pub fn url(&self) -> String {
        format!("https://www.youtube.com/watch?v={}", self.video_id)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExpandedVideo {
    pub video_id: String,
    pub title: String,
    pub description: Option<String>,
    pub channel_id: Option<String>,
    pub channel_title: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub published_approx: bool,
    pub duration_s: Option<i64>,
    pub lang: Option<String>,
    pub category: Option<String>,
    pub default_lang: Option<String>,
    pub view_count: Option<i64>,
    pub is_short: bool,
    pub extracted_by: String,
    pub related: Vec<Candidate>,
}

impl ExpandedVideo {
    pub fn url(&self) -> String {
        format!("https://www.youtube.com/watch?v={}", self.video_id)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SeedRecord {
    pub id: String,
    pub kind: String,
    pub value: String,
    pub centroid: Option<Vec<f32>>,
    pub weights: serde_json::Map<String, serde_json::Value>,
    pub status: String,
    pub channel_only: bool,
}

#[derive(Clone, Debug)]
pub struct FrontierItem {
    pub video_id: String,
    pub seed_id: Option<String>,
    pub depth: i64,
    pub parent_id: Option<String>,
    pub priority: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchHit {
    pub video_id: String,
    pub title: String,
    pub url: String,
    pub channel_id: Option<String>,
    pub channel_title: Option<String>,
    pub published_at: Option<String>,
    pub duration_s: Option<i64>,
    pub lang: Option<String>,
    pub is_short: bool,
    pub score: f64,
    pub dense_score: f64,
    pub trigram_score: f64,
    pub rerank_score: Option<f64>,
    pub graph_score: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchDebug {
    pub dense: usize,
    pub trigram: usize,
    pub fused: usize,
    pub reranked: usize,
    pub timings_ms: std::collections::BTreeMap<String, f64>,
}

#[derive(Clone, Debug, Default)]
pub struct SearchFilters {
    pub lang: Option<String>,
    pub channel_id: Option<String>,
    pub after: Option<DateTime<Utc>>,
    pub before: Option<DateTime<Utc>>,
    pub min_duration: Option<i64>,
    pub hide_shorts: bool,
}
