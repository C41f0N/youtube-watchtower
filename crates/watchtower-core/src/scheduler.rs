use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use futures_util::stream::{self, StreamExt};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::config::Settings;
use crate::db::Database;
use crate::embedder::Embedder;
use crate::extractors::{ytdlp_available, ytdlp_channel_videos, Expander, RssClient};
use crate::models::Candidate;
use crate::repo;
use crate::vectors::VectorStore;
use crate::worker::CrawlerWorker;

pub type Progress = Arc<RwLock<Value>>;

fn parse_dt(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let s = value?.as_str()?;
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))
}

fn entries_to_candidates(entries: &[Value], fallback_channel_id: Option<&str>, source: &str) -> Vec<Candidate> {
    entries.iter().filter_map(|entry| {
        let video_id = entry.get("video_id")?.as_str()?.trim().to_string();
        let title = entry.get("title")?.as_str()?.trim().to_string();
        if video_id.is_empty() || title.is_empty() { return None; }
        Some(Candidate {
            video_id,
            title,
            channel_id: entry.get("channel_id").and_then(|v| v.as_str()).map(|s| s.to_string())
                .or_else(|| fallback_channel_id.map(|s| s.to_string())),
            channel_title: entry.get("channel_title").and_then(|v| v.as_str()).map(|s| s.to_string()),
            duration_s: entry.get("duration_s").and_then(|v| v.as_i64()),
            published_at: parse_dt(entry.get("published_at")),
            published_approx: entry.get("published_approx").and_then(|v| v.as_bool()).unwrap_or(true),
            view_count: entry.get("view_count").and_then(|v| v.as_i64()),
            is_short: entry.get("is_short").and_then(|v| v.as_bool()).unwrap_or(false),
            source: source.to_string(),
            weight: 1.0,
        })
    }).collect()
}

pub async fn bootstrap_seed(
    db: &Database,
    settings: &Settings,
    _store: &VectorStore,
    _embedder: &Arc<dyn Embedder>,
    kind: &str,
    value: &str,
    backfill_limit: Option<i64>,
    channel_only: bool,
) -> Result<Value> {
    if channel_only && kind != "channel" {
        return Err(anyhow!("channel_only is only valid for channel seeds"));
    }
    if kind != "channel" && kind != "video" {
        return Err(anyhow!("unknown seed kind: {kind}"));
    }
    let existing = repo::find_active_seed(db, kind, value, Some(channel_only)).await?;
    let reused = existing.is_some();
    let seed_id = match existing {
        Some(id) => id,
        None => repo::create_seed(db, kind, value, Some(repo::default_weights()), channel_only).await?,
    };
    let mut result = json!({
        "seed_id": seed_id,
        "kind": kind,
        "value": value,
        "channel_only": channel_only,
        "reused": reused,
        "admitted": 0,
        "indexed": 0,
    });

    if kind == "video" {
        repo::frontier_admit(db, value, Some(&seed_id), 0, None, 1.0).await?;
        result["admitted"] = json!(1);
        return Ok(result);
    }

    let mut entries: Vec<Value> = Vec::new();
    let mut source = "rss".to_string();
    if ytdlp_available() {
        match ytdlp_channel_videos(value, backfill_limit, settings.fetch_timeout.max(120.0) as u64).await {
            Ok(found) if !found.is_empty() => {
                entries = found;
                source = "ytdlp".to_string();
                repo::mark_channel_backfilled(db, value).await?;
            }
            Ok(_) => {}
            Err(err) => tracing::warn!("yt-dlp backfill failed for {value}: {err}"),
        }
    }
    if entries.is_empty() {
        let rss = RssClient::new(settings.fetch_timeout)?;
        entries = rss.channel_feed(value, false, None).await?;
        source = "rss".to_string();
    }
    if entries.is_empty() {
        return Ok(result);
    }

    let candidates = entries_to_candidates(&entries, Some(value), &source);
    let new_ids = repo::save_indexed_videos(db, &candidates, &source).await?;
    repo::enqueue_embed(db, &new_ids).await?;
    result["indexed"] = json!(new_ids.len());

    let total = candidates.len().max(1);
    for (rank, candidate) in candidates.iter().enumerate() {
        let priority = 1.0 - (rank as f64 / total as f64).min(0.9);
        if repo::frontier_admit(db, &candidate.video_id, Some(&seed_id), 0, None, priority).await? {
            let admitted = result["admitted"].as_i64().unwrap_or(0) + 1;
            result["admitted"] = json!(admitted);
        }
    }
    Ok(result)
}

fn crawl_progress(pages: usize, admitted: i64, rejected: i64, errors: i64, indexed: i64,
    max_pages: Option<usize>, indefinite: bool, pending: i64, elapsed_s: f64) -> Value {
    let elapsed = elapsed_s.max(1e-9);
    let rate = if pages > 0 { pages as f64 / elapsed } else { 0.0 };
    let mut eta_s: Option<f64> = None;
    let mut eta_basis: Option<&str> = None;
    if rate > 0.0 && pages > 0 {
        if let Some(max) = max_pages {
            eta_s = Some((max.saturating_sub(pages)) as f64 / rate);
            eta_basis = Some("target");
        } else {
            eta_s = Some((pending.max(0) as f64) / rate);
            eta_basis = Some("frontier");
        }
    }
    json!({
        "pages": pages,
        "target_pages": max_pages,
        "indefinite": indefinite,
        "admitted": admitted,
        "rejected": rejected,
        "errors": errors,
        "indexed": indexed,
        "frontier_pending": pending,
        "elapsed_s": (elapsed * 100.0).round() / 100.0,
        "pages_per_minute": (rate * 60.0 * 100.0).round() / 100.0,
        "eta_s": eta_s.map(|v| (v * 10.0).round() / 10.0),
        "eta_basis": eta_basis,
    })
}

async fn publish(progress: &Option<Progress>, pages: usize, admitted: i64, rejected: i64,
    errors: i64, indexed: i64, max_pages: Option<usize>, indefinite: bool, pending: Option<i64>, started: Instant) {
    let Some(p) = progress else { return; };
    let pending = match pending {
        Some(v) => v,
        None => {
            let guard = p.read().await;
            guard.get("frontier_pending").and_then(|v| v.as_i64()).unwrap_or(0)
        }
    };
    let value = crawl_progress(pages, admitted, rejected, errors, indexed, max_pages, indefinite, pending,
        started.elapsed().as_secs_f64());
    *p.write().await = value;
}

#[allow(clippy::too_many_arguments)]
pub async fn crawl(
    settings: &Settings,
    db: &Database,
    store: &Arc<VectorStore>,
    embedder: &Arc<dyn Embedder>,
    router: &Arc<dyn Expander>,
    max_pages: Option<usize>,
    indefinite: bool,
    idle_sleep: std::time::Duration,
    progress: Option<Progress>,
    cancel: Option<CancellationToken>,
) -> Result<Value> {
    let max_pages = if indefinite { None } else { max_pages };
    let worker = Arc::new(CrawlerWorker::new(settings.clone(), db.clone(), store.clone(), embedder.clone(), router.clone()));
    let mut init_pages = 0usize;
    let mut init_admitted = 0i64;
    let mut init_rejected = 0i64;
    let mut init_errors = 0i64;
    let mut init_indexed = 0i64;
    let mut init_elapsed = 0.0f64;
    if let Some(p) = &progress {
        let guard = p.read().await;
        if !guard.as_object().map(|m| m.is_empty()).unwrap_or(true) {
            init_pages = guard.get("pages").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            init_admitted = guard.get("admitted").and_then(|v| v.as_i64()).unwrap_or(0);
            init_rejected = guard.get("rejected").and_then(|v| v.as_i64()).unwrap_or(0);
            init_errors = guard.get("errors").and_then(|v| v.as_i64()).unwrap_or(0);
            init_indexed = guard.get("indexed").and_then(|v| v.as_i64()).unwrap_or(0);
            init_elapsed = guard.get("elapsed_s").and_then(|v| v.as_f64()).unwrap_or(0.0);
        }
    }
    let mut pages = init_pages;
    let mut admitted = init_admitted;
    let mut rejected = init_rejected;
    let mut errors = init_errors;
    let mut indexed = init_indexed;
    let started = Instant::now().checked_sub(std::time::Duration::from_secs_f64(init_elapsed.max(0.0))).unwrap_or_else(Instant::now);
    let mut leased: Vec<String> = Vec::new();
    let cancelled = || cancel.as_ref().map(|c| c.is_cancelled()).unwrap_or(false);

    publish(&progress, pages, admitted, rejected, errors, indexed, max_pages, indefinite, Some(0), started).await;

    loop {
        if cancelled() {
            let released = repo::frontier_release(db, &leased).await.unwrap_or(0);
            return Err(anyhow!("cancelled: released {released} leases"));
        }
        if let Some(max) = max_pages {
            if pages >= max { break; }
        }
        let _ = repo::frontier_reclaim_expired(db).await;
        if settings.embed_queue_high_water > 0 {
            let queued = db.fetchval_i64("SELECT count(*) FROM embed_queue", []).unwrap_or(0);
            if queued > settings.embed_queue_high_water as i64 {
                publish(&progress, pages, admitted, rejected, errors, indexed, max_pages, indefinite, None, started).await;
                if let Some(token) = &cancel {
                    tokio::select! {
                        _ = token.cancelled() => {
                            let released = repo::frontier_release(db, &leased).await.unwrap_or(0);
                            return Err(anyhow!("cancelled: released {released} leases"));
                        }
                        _ = tokio::time::sleep(idle_sleep.min(std::time::Duration::from_secs(2))) => {}
                    }
                } else {
                    tokio::time::sleep(idle_sleep.min(std::time::Duration::from_secs(2))).await;
                }
                continue;
            }
        }
        let budget = max_pages.map(|m| m.saturating_sub(pages)).unwrap_or(settings.frontier_batch).min(settings.frontier_batch);
        let items = repo::frontier_lease(db, budget.max(1), settings.priority_floor as f64, settings.lease_seconds).await?;
        if items.is_empty() {
            let stats = repo::frontier_stats(db).await?;
            let pending = stats["pending"].as_i64().unwrap_or(0);
            if !indefinite {
                break;
            }
            publish(&progress, pages, admitted, rejected, errors, indexed, max_pages, indefinite, Some(pending), started).await;
            if let Some(token) = &cancel {
                tokio::select! {
                    _ = token.cancelled() => {
                        let released = repo::frontier_release(db, &leased).await.unwrap_or(0);
                        return Err(anyhow!("cancelled: released {released} leases"));
                    }
                    _ = tokio::time::sleep(idle_sleep) => {}
                }
            } else {
                tokio::time::sleep(idle_sleep).await;
            }
            continue;
        }
        leased.extend(items.iter().map(|i| i.video_id.clone()));

        let mut stream_fut = Box::pin(stream::iter(items.into_iter().map(|item| {
            let worker = worker.clone();
            async move {
                let value = worker.process(&item).await;
                (value, false)
            }
        })).buffer_unordered(settings.crawl_concurrency.max(1)).collect::<Vec<(Value, bool)>>());

        let results: Vec<(Value, bool)> = if let Some(token) = &cancel {
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    drop(stream_fut);
                    let released = repo::frontier_release(db, &leased).await.unwrap_or(0);
                    return Err(anyhow!("cancelled: released {released} leases"));
                }
                res = &mut stream_fut => res,
            }
        } else {
            stream_fut.await
        };

        for (result, crashed) in results {
            pages += 1;
            admitted += result.get("admitted").and_then(|v| v.as_i64()).unwrap_or(0);
            rejected += result.get("rejected").and_then(|v| v.as_i64()).unwrap_or(0);
            indexed += result.get("indexed").and_then(|v| v.as_i64()).unwrap_or(0);
            if crashed || result.get("error").map(|v| !v.is_null()).unwrap_or(false) {
                errors += 1;
            }
            publish(&progress, pages, admitted, rejected, errors, indexed, max_pages, indefinite, None, started).await;
        }
    }

    publish(&progress, pages, admitted, rejected, errors, indexed, max_pages, indefinite, None, started).await;
    Ok(json!({"pages": pages, "admitted": admitted, "rejected": rejected, "errors": errors, "indexed": indexed}))
}
