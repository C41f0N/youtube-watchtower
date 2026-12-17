//! Core backend for Watchtower Desktop: SQLite, hybrid search, ONNX
//! embeddings, crawler/extractors, graph projection, model downloader and the
//! unified Auto Crawl supervisor.

pub mod config;
pub mod db;
pub mod embedder;
pub mod lang;
pub mod models;
pub mod repo;
pub mod storage;
pub mod timeago;
pub mod title_text;
pub mod trigram;
pub mod vectors;
pub mod search;
pub mod embed_worker;
pub mod extractors;
pub mod scoring;
pub mod worker;
pub mod graph;
pub mod scheduler;
pub mod refresh;
pub mod date_fill;
pub mod model;
pub mod jobs;
pub mod auto;
