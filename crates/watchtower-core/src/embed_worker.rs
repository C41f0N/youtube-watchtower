use anyhow::{anyhow, Result};
use tokio_util::sync::CancellationToken;

use crate::config::Settings;
use crate::db::Database;
use crate::embedder::Embedder;
use crate::lang::guess_lang;
use crate::repo;
use crate::title_text::build_indexed_text;
use crate::vectors::VectorStore;

fn payload(row: &repo::EmbedRow, text: &crate::title_text::IndexedText) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert("video_id".into(), row.video_id.clone().into());
    map.insert("title".into(), row.title.clone().into());
    map.insert("url".into(), row.url.clone().into());
    if let Some(v) = &row.channel_id { map.insert("channel_id".into(), v.clone().into()); }
    if let Some(v) = &row.channel_title { map.insert("channel_title".into(), v.clone().into()); }
    if let Some(v) = row.published_at { map.insert("published_at".into(), v.into()); }
    if let Some(v) = row.duration_s { map.insert("duration_s".into(), v.into()); }
    if let Some(v) = &row.lang { map.insert("lang".into(), v.clone().into()); }
    map.insert("is_short".into(), row.is_short.into());
    map.insert("hashtags".into(), serde_json::to_value(&text.hashtags).unwrap_or_default());
    serde_json::Value::Object(map)
}

/// Claim and embed one batch. On error or cooperative cancellation, any
/// claimed-but-not-marked rows are returned to `embed_queue`.
pub async fn drain_once(
    settings: &Settings,
    db: &Database,
    store: &VectorStore,
    embedder: &std::sync::Arc<dyn Embedder>,
    batch: usize,
    cancel: Option<&CancellationToken>,
) -> Result<serde_json::Value> {
    let rows = repo::claim_embed_batch(db, batch).await?;
    if rows.is_empty() {
        return Ok(serde_json::json!({"claimed": 0, "embedded": 0, "skipped": 0}));
    }
    let mut remaining: Vec<String> = rows.iter().map(|r| r.video_id.clone()).collect();
    let result: Result<serde_json::Value> = async {
        let mut prepared: Vec<(repo::EmbedRow, crate::title_text::IndexedText)> = Vec::new();
        let mut skipped = 0usize;
        for mut row in rows.clone() {
            let text = build_indexed_text(&row.title, row.description.as_deref(), row.channel_title.as_deref(), None);
            if row.lang.is_none() {
                row.lang = Some(guess_lang(Some(&format!("{} {}", row.title, row.description.as_deref().unwrap_or("")))));
            }
            let hash = embedder.embed_text_hash(&text.text);
            if row.embed_text_hash.as_deref() == Some(hash.as_str()) {
                repo::set_video_lang(db, &row.video_id, row.lang.as_deref()).await?;
                repo::mark_embedded(db, &row.video_id, embedder.name(), settings.embed_version, &hash).await?;
                remaining.retain(|id| id != &row.video_id);
                skipped += 1;
                continue;
            }
            prepared.push((row, text));
        }
        if prepared.is_empty() {
            return Ok(serde_json::json!({"claimed": rows.len(), "embedded": 0, "skipped": skipped}));
        }
        if cancel.map(|c| c.is_cancelled()).unwrap_or(false) {
            return Err(anyhow!("cancelled"));
        }
        let texts: Vec<String> = prepared.iter().map(|(_, t)| t.text.clone()).collect();
        let vectors = embedder.embed(texts).await?;
        if cancel.map(|c| c.is_cancelled()).unwrap_or(false) {
            return Err(anyhow!("cancelled"));
        }
        let items: Vec<(String, Vec<f32>, serde_json::Value)> = prepared
            .iter()
            .zip(vectors.iter())
            .map(|((row, text), vector)| (row.video_id.clone(), vector.clone(), payload(row, text)))
            .collect();
        store.upsert(&items).await?;
        let mut embedded = 0usize;
        for ((row, text), _) in prepared.iter().zip(vectors.iter()) {
            let hash = embedder.embed_text_hash(&text.text);
            repo::update_index_fields(db, &row.video_id, row.lang.as_deref(), &text.hashtags, &text.chapter_titles, Some(&text.text)).await?;
            repo::mark_embedded(db, &row.video_id, embedder.name(), settings.embed_version, &hash).await?;
            remaining.retain(|id| id != &row.video_id);
            embedded += 1;
        }
        Ok(serde_json::json!({"claimed": rows.len(), "embedded": embedded, "skipped": skipped}))
    }.await;
    match result {
        Ok(v) => Ok(v),
        Err(err) => {
            if !remaining.is_empty() {
                let _ = repo::enqueue_embed(db, &remaining).await;
            }
            Err(err)
        }
    }
}

pub async fn run(
    settings: &Settings,
    db: &Database,
    store: &VectorStore,
    embedder: &std::sync::Arc<dyn Embedder>,
    max_batches: Option<usize>,
    cancel: Option<&CancellationToken>,
    idle_sleep_ms: u64,
) -> Result<serde_json::Value> {
    let mut batches = 0usize;
    let mut total = 0usize;
    loop {
        if cancel.map(|c| c.is_cancelled()).unwrap_or(false) {
            break;
        }
        if let Some(max) = max_batches {
            if batches >= max { break; }
        }
        let result = drain_once(settings, db, store, embedder, 64, cancel).await?;
        let claimed = result["claimed"].as_u64().unwrap_or(0);
        let embedded = result["embedded"].as_u64().unwrap_or(0) as usize;
        if claimed > 0 {
            batches += 1;
            total += embedded;
        } else if max_batches.is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(idle_sleep_ms)).await;
        } else {
            batches += 1;
            break;
        }
    }
    Ok(serde_json::json!({"batches": batches, "embedded": total}))
}

