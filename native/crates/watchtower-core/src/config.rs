use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Settings {
    pub db_path: String,
    pub sqlite_busy_timeout_ms: u64,
    pub data_dir: PathBuf,
    pub model_dir: PathBuf,
    pub embed_provider: String,
    pub embed_model: String,
    pub embed_dim: usize,
    pub embed_batch: usize,
    pub embed_version: i64,
    pub rerank_provider: String,
    pub rerank_candidates: usize,
    pub hl: String,
    pub gl: String,
    pub piped_url: String,
    pub fetch_timeout: f64,
    pub min_request_interval: f64,
    pub crawl_concurrency: usize,
    pub frontier_batch: usize,
    pub lease_seconds: i64,
    pub theta_min: f32,
    pub depth_max: i64,
    pub channel_cap: f32,
    pub priority_floor: f32,
    pub dense_limit: usize,
    pub dense_min_score: f32,
    pub lexical_limit: usize,
    pub trigram_threshold: f32,
    pub rrf_k: usize,
    pub graph_boost: f32,
    pub embed_queue_high_water: usize,
    pub model_mirror_urls: Vec<String>,
    pub allow_hashing_fallback: bool,
}

fn env_str(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn env_parse<T: std::str::FromStr>(key: &str, default: T) -> T {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse::<T>().ok())
        .unwrap_or(default)
}

fn default_data_dir() -> PathBuf {
    if let Ok(v) = std::env::var("WATCHTOWER_DATA_DIR") {
        return PathBuf::from(v);
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("watchtower");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".local/share/watchtower");
    }
    PathBuf::from("data")
}

impl Settings {
    pub fn from_env() -> Self {
        let data_dir = default_data_dir();
        let db_path = std::env::var("WATCHTOWER_DB_PATH")
            .unwrap_or_else(|_| data_dir.join("watchtower.db").to_string_lossy().to_string());
        let model_dir = std::env::var("WATCHTOWER_MODEL_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| data_dir.join("models/gte-multilingual-base"));
        let model_mirror_urls = match std::env::var("WATCHTOWER_MODEL_URLS") {
            Ok(v) if !v.trim().is_empty() => v.split(',').map(|s| s.trim().to_string()).collect(),
            _ => Vec::new(),
        };
        let embed_provider = env_str("WATCHTOWER_EMBED_PROVIDER", "onnx");
        Self {
            db_path,
            sqlite_busy_timeout_ms: env_parse("WATCHTOWER_SQLITE_BUSY_TIMEOUT_MS", 5000),
            data_dir,
            model_dir,
            allow_hashing_fallback: embed_provider == "hashing",
            embed_provider,
            embed_model: env_str("WATCHTOWER_EMBED_MODEL", "onnx-community/gte-multilingual-base"),
            embed_dim: env_parse("WATCHTOWER_EMBED_DIM", 512),
            embed_batch: env_parse("WATCHTOWER_EMBED_BATCH", 32),
            embed_version: env_parse("WATCHTOWER_EMBED_VERSION", 1),
            rerank_provider: env_str("WATCHTOWER_RERANK_PROVIDER", "none"),
            rerank_candidates: env_parse("WATCHTOWER_RERANK_CANDIDATES", 50),
            hl: env_str("WATCHTOWER_HL", "en"),
            gl: env_str("WATCHTOWER_GL", "US"),
            piped_url: env_str("WATCHTOWER_PIPED_URL", ""),
            fetch_timeout: env_parse("WATCHTOWER_FETCH_TIMEOUT", 20.0),
            min_request_interval: env_parse("WATCHTOWER_MIN_REQUEST_INTERVAL", 1.0),
            crawl_concurrency: env_parse("WATCHTOWER_CRAWL_CONCURRENCY", 2),
            frontier_batch: env_parse("WATCHTOWER_FRONTIER_BATCH", 20),
            lease_seconds: env_parse("WATCHTOWER_LEASE_SECONDS", 90),
            theta_min: env_parse("WATCHTOWER_THETA_MIN", 0.35),
            depth_max: env_parse("WATCHTOWER_DEPTH_MAX", 8),
            channel_cap: env_parse("WATCHTOWER_CHANNEL_CAP", 0.25),
            priority_floor: env_parse("WATCHTOWER_PRIORITY_FLOOR", 0.05),
            dense_limit: env_parse("WATCHTOWER_DENSE_LIMIT", 100),
            dense_min_score: env_parse("WATCHTOWER_DENSE_MIN_SCORE", 0.0),
            lexical_limit: env_parse("WATCHTOWER_LEXICAL_LIMIT", 300),
            trigram_threshold: env_parse("WATCHTOWER_TRIGRAM_THRESHOLD", 0.30),
            rrf_k: env_parse("WATCHTOWER_RRF_K", 60),
            graph_boost: env_parse("WATCHTOWER_GRAPH_BOOST", 0.02),
            embed_queue_high_water: env_parse("WATCHTOWER_EMBED_HIGH_WATER", 2000),
            model_mirror_urls,
        }
    }

    pub fn with_data_dir(mut self, dir: PathBuf) -> Self {
        self.data_dir = dir.clone();
        self.db_path = dir.join("watchtower.db").to_string_lossy().to_string();
        self.model_dir = dir.join("models/gte-multilingual-base");
        self
    }
}

impl Default for Settings {
    fn default() -> Self {
        let data_dir = PathBuf::from("data");
        Self {
            db_path: ":memory:".to_string(),
            sqlite_busy_timeout_ms: 5000,
            data_dir: data_dir.clone(),
            model_dir: data_dir.join("models/gte-multilingual-base"),
            embed_provider: "hashing".to_string(),
            embed_model: "onnx-community/gte-multilingual-base".to_string(),
            embed_dim: 512,
            embed_batch: 32,
            embed_version: 1,
            rerank_provider: "none".to_string(),
            rerank_candidates: 50,
            hl: "en".to_string(),
            gl: "US".to_string(),
            piped_url: String::new(),
            fetch_timeout: 20.0,
            min_request_interval: 1.0,
            crawl_concurrency: 2,
            frontier_batch: 20,
            lease_seconds: 90,
            theta_min: 0.35,
            depth_max: 8,
            channel_cap: 0.25,
            priority_floor: 0.05,
            dense_limit: 100,
            dense_min_score: 0.0,
            lexical_limit: 300,
            trigram_threshold: 0.30,
            rrf_k: 60,
            graph_boost: 0.02,
            embed_queue_high_water: 2000,
            model_mirror_urls: Vec::new(),
            allow_hashing_fallback: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelStatus {
    pub state: String,
    pub ready: bool,
    pub root: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: f64,
    pub speed_bps: f64,
    pub eta_s: Option<f64>,
    pub current_file: Option<String>,
    pub error: Option<String>,
    pub verified_at: Option<i64>,
}
