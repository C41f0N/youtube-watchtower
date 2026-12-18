use anyhow::Result;
use serde_json::{json, Value};
use std::sync::Arc;

use crate::config::Settings;
use crate::db::Database;
use crate::embedder::Embedder;
use crate::extractors::RssClient;
use crate::models::Candidate;
use crate::repo;
use crate::vectors::VectorStore;

pub async fn refresh_once(
    settings: &Settings,
    db: &Database,
    _store: &VectorStore,
    _embedder: &Arc<dyn Embedder>,
    limit: Option<i64>,
    stale_minutes: i64,
    all_channels: bool,
) -> Result<Value> {
    let channels = repo::get_channels_for_refresh(db, if all_channels { None } else { limit }, stale_minutes, all_channels).await?;
    if channels.is_empty() {
        return Ok(json!({"channels": 0, "new": 0}));
    }
    let rss = RssClient::new(settings.fetch_timeout.max(10.0))?;
    let mut total_new = 0usize;
    let channel_count = channels.len();
    for channel in &channels {
        let channel_id = channel["channel_id"].as_str().unwrap_or_default().to_string();
        let cursor_ts = channel["_cursor_ts"].as_i64();
        let cursor = cursor_ts.and_then(|ts| chrono::DateTime::from_timestamp(ts, 0));
        let entries = match rss.channel_feed(&channel_id, false, cursor).await {
            Ok(entries) => entries,
            Err(err) => {
                tracing::warn!("rss failed for {channel_id}: {err}");
                continue;
            }
        };
        if entries.is_empty() {
            repo::mark_channel_polled(db, &channel_id, Some(cursor_ts.unwrap_or(0))).await?;
            continue;
        }
        let candidates: Vec<Candidate> = entries.iter().filter_map(|entry| {
            let video_id = entry.get("video_id")?.as_str()?.to_string();
            let title = entry.get("title")?.as_str()?.trim().to_string();
            let published_at = entry.get("published_at").and_then(|v| v.as_str())
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&chrono::Utc));
            Some(Candidate {
                video_id,
                title,
                channel_id: entry.get("channel_id").and_then(|v| v.as_str()).map(|s| s.to_string())
                    .or_else(|| Some(channel_id.clone())),
                channel_title: entry.get("channel_title").and_then(|v| v.as_str()).map(|s| s.to_string()),
                published_at,
                published_approx: entry.get("published_approx").and_then(|v| v.as_bool()).unwrap_or(false),
                view_count: entry.get("view_count").and_then(|v| v.as_i64()),
                source: "rss".to_string(),
                weight: 1.0,
                ..Default::default()
            })
        }).collect();
        if candidates.is_empty() { continue; }
        let new_ids = repo::save_indexed_videos(db, &candidates, "rss").await?;
        repo::upsert_channel(db, Some(&channel_id), candidates[0].channel_title.as_deref()).await?;
        repo::enqueue_embed(db, &new_ids).await?;
        total_new += new_ids.len();
        let newest = candidates.iter().filter_map(|c| c.published_at).max();
        let newest_ts = newest.map(|d| crate::storage::to_ts(Some(d)).unwrap_or(0)).or(cursor_ts);
        repo::mark_channel_polled(db, &channel_id, newest_ts).await?;
        if let Some(seed_id) = repo::active_seed_for_channel(db, &channel_id).await? {
            let fresh: std::collections::HashSet<&str> = new_ids.iter().map(|s| s.as_str()).collect();
            for candidate in &candidates {
                if !fresh.contains(candidate.video_id.as_str()) { continue; }
                let _ = repo::frontier_admit(db, &candidate.video_id, Some(&seed_id), 0, None, 1.5).await?;
            }
        }
    }
    Ok(json!({"channels": channel_count, "new": total_new, "all_channels": all_channels}))
}
