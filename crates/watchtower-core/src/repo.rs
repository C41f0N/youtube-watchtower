use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};

use crate::db::Database;
use crate::models::{Candidate, ExpandedVideo, FrontierItem, SeedRecord};
use crate::storage::{
    compress_text, decode_json_list, decode_json_object, decode_vector, decompress_text,
    encode_json, encode_vector, iso_ts, now_ts, to_ts,
};

pub fn default_weights() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("fit".into(), json!(1.0));
    m.insert("parent".into(), json!(0.5));
    m.insert("channel".into(), json!(0.3));
    m.insert("fresh".into(), json!(0.2));
    m.insert("pop".into(), json!(0.1));
    m.insert("dup".into(), json!(0.8));
    m.insert("depth".into(), json!(0.15));
    m.insert("tau_days".into(), json!(365.0));
    m
}

fn id_list(ids: &[String]) -> String {
    encode_json(&ids)
}

// --- channels ---------------------------------------------------------------

pub async fn upsert_channel(db: &Database, channel_id: Option<&str>, name: Option<&str>) -> Result<()> {
    let Some(channel_id) = channel_id else { return Ok(()) };
    if channel_id.is_empty() {
        return Ok(());
    }
    let channel_id = channel_id.to_string();
    let name = name.map(|s| s.to_string());
    db.execute(
        "INSERT INTO channels (channel_id, name, created_at) VALUES (?, ?, ?)
         ON CONFLICT (channel_id) DO UPDATE SET name = COALESCE(excluded.name, channels.name)",
        params![channel_id, name, now_ts()],
    )?;
    Ok(())
}

pub async fn get_channels_for_refresh(
    db: &Database,
    limit: Option<i64>,
    stale_minutes: i64,
    all_channels: bool,
) -> Result<Vec<Value>> {
    let cutoff = now_ts() - stale_minutes * 60;
    let mut sql = String::from(
        "SELECT channel_id, name, rss_cursor, last_rss_poll FROM channels WHERE channel_id IS NOT NULL",
    );
    if !all_channels {
        sql.push_str(" AND (last_rss_poll IS NULL OR last_rss_poll < ?)");
    }
    sql.push_str(" ORDER BY last_rss_poll IS NOT NULL, last_rss_poll ASC");
    if limit.is_some() {
        sql.push_str(" LIMIT ?");
    }
    let mut param_values: Vec<rusqlite::types::Value> = Vec::new();
    if !all_channels {
        param_values.push(rusqlite::types::Value::Integer(cutoff));
    }
    if let Some(l) = limit {
        param_values.push(rusqlite::types::Value::Integer(l));
    }
    let rows = db
        .query_all(&sql, rusqlite::params_from_iter(param_values), |row| {
            let cursor: Option<i64> = row.get(2)?;
            let polled: Option<i64> = row.get(3)?;
            Ok(json!({
                "channel_id": row.get::<_, String>(0)?,
                "name": row.get::<_, Option<String>>(1)?,
                "rss_cursor": iso_ts(cursor),
                "last_rss_poll": iso_ts(polled),
                "_cursor_ts": cursor,
                "_polled_ts": polled,
            }))
        })?;
    Ok(rows)
}

pub async fn mark_channel_polled(db: &Database, channel_id: &str, cursor: Option<i64>) -> Result<()> {
    db.execute(
        "UPDATE channels SET last_rss_poll = ?,
         rss_cursor = max(COALESCE(rss_cursor, 0), COALESCE(?, 0))
         WHERE channel_id = ?",
        params![now_ts(), cursor, channel_id],
    )?;
    Ok(())
}

pub async fn mark_channel_backfilled(db: &Database, channel_id: &str) -> Result<()> {
    db.execute(
        "UPDATE channels SET backfilled = 1 WHERE channel_id = ?",
        params![channel_id],
    )?;
    Ok(())
}

// --- videos -----------------------------------------------------------------

pub async fn save_indexed_video(
    db: &Database,
    video_id: &str,
    title: &str,
    url: &str,
    channel_id: Option<&str>,
    channel_title: Option<&str>,
    published_at: Option<DateTime<Utc>>,
    published_approx: bool,
    duration_s: Option<i64>,
    view_count: Option<i64>,
    is_short: bool,
    extracted_by: &str,
) -> Result<bool> {
    upsert_channel(db, channel_id, channel_title).await?;
    let now = now_ts();
    let changed = db
        .execute(
            "INSERT INTO videos (video_id, url, title, channel_id, channel_title, published_at,
                published_approx, duration_s, view_count, is_short, extracted_by, indexed_at, first_seen_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (video_id) DO NOTHING",
            params![
                video_id,
                url,
                title,
                channel_id,
                channel_title,
                to_ts(published_at),
                published_approx as i64,
                duration_s,
                view_count,
                is_short as i64,
                extracted_by,
                now,
                now
            ],
        )?;
    Ok(changed > 0)
}

pub async fn save_indexed_videos(
    db: &Database,
    candidates: &[Candidate],
    extracted_by: &str,
) -> Result<Vec<String>> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let now = now_ts();
    let mut channels: Vec<(String, Option<String>)> = Vec::new();
    for c in candidates {
        if let Some(cid) = &c.channel_id {
            if !channels.iter().any(|(id, _)| id == cid) {
                channels.push((cid.clone(), c.channel_title.clone()));
            }
        }
    }
    let ids: Vec<String> = candidates.iter().map(|c| c.video_id.clone()).collect();
    let candidates = candidates.to_vec();
    let extracted_by = extracted_by.to_string();
    db.transaction(move |conn| {
        for (cid, name) in &channels {
            conn.execute(
                "INSERT INTO channels (channel_id, name, created_at) VALUES (?, ?, ?)
                 ON CONFLICT (channel_id) DO UPDATE SET name = COALESCE(excluded.name, channels.name)",
                params![cid, name, now],
            )?;
        }
        let existing = existing_ids(conn, &ids)?;
        let mut new_ids = Vec::new();
        for c in &candidates {
            if existing.contains(&c.video_id) {
                continue;
            }
            let changed = conn.execute(
                "INSERT INTO videos (video_id, url, title, channel_id, channel_title, published_at,
                    published_approx, duration_s, view_count, is_short, extracted_by, indexed_at, first_seen_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT (video_id) DO NOTHING",
                params![
                    c.video_id,
                    c.url(),
                    c.title,
                    c.channel_id,
                    c.channel_title,
                    to_ts(c.published_at),
                    c.published_approx as i64,
                    c.duration_s,
                    c.view_count,
                    c.is_short as i64,
                    extracted_by,
                    now,
                    now
                ],
            )?;
            if changed > 0 {
                new_ids.push(c.video_id.clone());
            }
        }
        Ok::<_, anyhow::Error>(new_ids)
    })
}

fn existing_ids(conn: &Connection, ids: &[String]) -> rusqlite::Result<std::collections::HashSet<String>> {
    let mut set = std::collections::HashSet::new();
    if ids.is_empty() {
        return Ok(set);
    }
    let mut stmt = conn.prepare(
        "SELECT video_id FROM videos WHERE video_id IN (SELECT value FROM json_each(?))",
    )?;
    let rows = stmt.query_map(params![id_list(ids)], |row| row.get::<_, String>(0))?;
    for row in rows {
        set.insert(row?);
    }
    Ok(set)
}

pub async fn save_expanded_video(db: &Database, video: &ExpandedVideo) -> Result<()> {
    let now = now_ts();
    let row = VideoWriteRow {
        video_id: video.video_id.clone(),
        url: video.url(),
        title: video.title.clone(),
        description: compress_text(video.description.as_deref()),
        channel_id: video.channel_id.clone(),
        channel_title: video.channel_title.clone(),
        published_at: to_ts(video.published_at),
        published_approx: video.published_approx,
        duration_s: video.duration_s,
        view_count: video.view_count,
        is_short: video.is_short,
        extracted_by: video.extracted_by.clone(),
        now,
    };
    db.execute(
        "INSERT INTO videos (video_id, url, title, description, channel_id, channel_title,
            published_at, published_approx, duration_s, view_count, is_short,
            extracted_by, indexed_at, expanded_at, first_seen_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (video_id) DO UPDATE SET
            title = excluded.title,
            description = COALESCE(excluded.description, videos.description),
            channel_id = COALESCE(excluded.channel_id, videos.channel_id),
            channel_title = COALESCE(excluded.channel_title, videos.channel_title),
            published_at = COALESCE(excluded.published_at, videos.published_at),
            published_approx = CASE WHEN excluded.published_approx = 1 THEN videos.published_approx ELSE 0 END,
            duration_s = COALESCE(excluded.duration_s, videos.duration_s),
            view_count = COALESCE(excluded.view_count, videos.view_count),
            is_short = videos.is_short OR excluded.is_short,
            extracted_by = excluded.extracted_by,
            indexed_at = COALESCE(videos.indexed_at, excluded.indexed_at),
            expanded_at = excluded.expanded_at",
        params![
            row.video_id,
            row.url,
            row.title,
            row.description,
            row.channel_id,
            row.channel_title,
            row.published_at,
            row.published_approx as i64,
            row.duration_s,
            row.view_count,
            row.is_short as i64,
            row.extracted_by,
            row.now,
            row.now,
            row.now
        ],
    )?;
    Ok(())
}

struct VideoWriteRow {
    video_id: String,
    url: String,
    title: String,
    description: Option<Vec<u8>>,
    channel_id: Option<String>,
    channel_title: Option<String>,
    published_at: Option<i64>,
    published_approx: bool,
    duration_s: Option<i64>,
    view_count: Option<i64>,
    is_short: bool,
    extracted_by: String,
    now: i64,
}

pub async fn update_index_fields(
    db: &Database,
    video_id: &str,
    lang: Option<&str>,
    hashtags: &[String],
    chapter_titles: &[String],
    indexed_text: Option<&str>,
) -> Result<()> {
    db.execute(
        "UPDATE videos SET lang = COALESCE(?, lang), hashtags = ?, chapter_titles = ?,
         indexed_text = COALESCE(?, indexed_text) WHERE video_id = ?",
        params![
            lang,
            encode_json(&hashtags),
            encode_json(&chapter_titles),
            indexed_text,
            video_id
        ],
    )?;
    Ok(())
}

pub async fn set_video_lang(db: &Database, video_id: &str, lang: Option<&str>) -> Result<()> {
    db.execute(
        "UPDATE videos SET lang = COALESCE(?, lang) WHERE video_id = ?",
        params![lang, video_id],
    )?;
    Ok(())
}

pub async fn set_video_published_at_if_missing(
    db: &Database,
    video_id: &str,
    published_at: i64,
    published_approx: bool,
) -> Result<bool> {
    let vid = video_id.to_string();
    db.transaction(move |conn| {
        let updated = conn.execute(
            "UPDATE videos SET published_at = ?, published_approx = ?
             WHERE video_id = ? AND published_at IS NULL",
            params![published_at, published_approx as i64, vid],
        )?;
        if updated == 0 {
            return Ok(false);
        }
        conn.execute(
            "UPDATE vectors SET published_at = ? WHERE video_id = ?",
            params![published_at, vid],
        )?;
        Ok(true)
    })
}

pub async fn mark_embedded(
    db: &Database,
    video_id: &str,
    model: &str,
    version: i64,
    text_hash: &str,
) -> Result<()> {
    let video_id = video_id.to_string();
    let model = model.to_string();
    let text_hash = text_hash.to_string();
    db.transaction(move |conn| {
        conn.execute(
            "UPDATE videos SET embed_model = ?, embed_ver = ?, embed_text_hash = ? WHERE video_id = ?",
            params![model, version, text_hash, video_id],
        )?;
        conn.execute("DELETE FROM embed_queue WHERE video_id = ?", params![video_id])?;
        Ok::<_, anyhow::Error>(())
    })
}

pub async fn enqueue_embed(db: &Database, video_ids: &[String]) -> Result<()> {
    if video_ids.is_empty() {
        return Ok(());
    }
    let now = now_ts();
    let ids = video_ids.to_vec();
    db.transaction(move |conn| {
        for id in &ids {
            conn.execute(
                "INSERT INTO embed_queue (video_id, enqueued_at) VALUES (?, ?)
                 ON CONFLICT (video_id) DO NOTHING",
                params![id, now],
            )?;
        }
        Ok::<_, anyhow::Error>(())
    })
}

#[derive(Clone, Debug)]
pub struct EmbedRow {
    pub video_id: String,
    pub title: String,
    pub description: Option<String>,
    pub hashtags: Vec<String>,
    pub chapter_titles: Vec<String>,
    pub channel_title: Option<String>,
    pub channel_id: Option<String>,
    pub lang: Option<String>,
    pub published_at: Option<i64>,
    pub duration_s: Option<i64>,
    pub is_short: bool,
    pub url: String,
    pub embed_text_hash: Option<String>,
}

pub async fn requeue_unembedded(db: &Database) -> Result<usize> {
    let changed = db
        .execute(
            "INSERT OR IGNORE INTO embed_queue (video_id, enqueued_at)
             SELECT v.video_id, ? FROM videos v
             LEFT JOIN vectors vec ON vec.video_id = v.video_id
             WHERE vec.video_id IS NULL AND v.embed_model IS NULL AND v.indexed_at IS NOT NULL",
            params![now_ts()],
        )?;
    Ok(changed)
}

pub async fn claim_embed_batch(db: &Database, limit: usize) -> Result<Vec<EmbedRow>> {
    db.transaction(move |conn| {
        let mut ids = Vec::new();
        {
            let mut stmt = conn.prepare("SELECT video_id FROM embed_queue ORDER BY enqueued_at LIMIT ?")?;
            let rows = stmt.query_map(params![limit as i64], |row| row.get::<_, String>(0))?;
            for row in rows {
                ids.push(row?);
            }
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        conn.execute(
            "DELETE FROM embed_queue WHERE video_id IN (SELECT value FROM json_each(?))",
            params![id_list(&ids)],
        )?;
        let mut out = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT video_id, title, description, hashtags, chapter_titles, channel_title,
                    channel_id, lang, published_at, duration_s, is_short, url, embed_text_hash
                 FROM videos WHERE video_id IN (SELECT value FROM json_each(?))",
            )?;
            let rows = stmt.query_map(params![id_list(&ids)], |row| {
                let desc: Option<Vec<u8>> = row.get(2)?;
                let hashtags: Option<String> = row.get(3)?;
                let chapters: Option<String> = row.get(4)?;
                Ok(EmbedRow {
                    video_id: row.get(0)?,
                    title: row.get(1)?,
                    description: decompress_text(desc),
                    hashtags: decode_json_list(hashtags.as_deref()),
                    chapter_titles: decode_json_list(chapters.as_deref()),
                    channel_title: row.get(5)?,
                    channel_id: row.get(6)?,
                    lang: row.get(7)?,
                    published_at: row.get(8)?,
                    duration_s: row.get(9)?,
                    is_short: row.get::<_, i64>(10)? != 0,
                    url: row.get(11)?,
                    embed_text_hash: row.get(12)?,
                })
            })?;
            for row in rows {
                out.push(row?);
            }
        }
        let mut by_id = std::collections::HashMap::new();
        for row in out {
            by_id.insert(row.video_id.clone(), row);
        }
        let ordered: Vec<EmbedRow> = ids
            .into_iter()
            .filter_map(|id| by_id.remove(&id))
            .collect();
        Ok(ordered)
    })
}

pub async fn get_video(db: &Database, video_id: &str) -> Result<Option<Value>> {
    let vid = video_id.to_string();
    db.query_one(
        "SELECT video_id, url, title, description, hashtags, chapter_titles, indexed_text,
            channel_id, channel_title, published_at, published_approx, duration_s, lang, category,
            default_lang, view_count, is_short, indexed_at, expanded_at, extracted_by, embed_model,
            embed_ver, embed_text_hash, first_seen_at
         FROM videos WHERE video_id = ?",
        params![vid],
        |row| {
            let description: Option<Vec<u8>> = row.get(3)?;
            let hashtags: Option<String> = row.get(4)?;
            let chapters: Option<String> = row.get(5)?;
            Ok(json!({
                "video_id": row.get::<_, String>(0)?,
                "url": row.get::<_, String>(1)?,
                "title": row.get::<_, String>(2)?,
                "description": decompress_text(description),
                "hashtags": decode_json_list(hashtags.as_deref()),
                "chapter_titles": decode_json_list(chapters.as_deref()),
                "indexed_text": row.get::<_, Option<String>>(6)?,
                "channel_id": row.get::<_, Option<String>>(7)?,
                "channel_title": row.get::<_, Option<String>>(8)?,
                "published_at": iso_ts(row.get(9)?),
                "published_approx": row.get::<_, i64>(10)? != 0,
                "duration_s": row.get::<_, Option<i64>>(11)?,
                "lang": row.get::<_, Option<String>>(12)?,
                "category": row.get::<_, Option<String>>(13)?,
                "default_lang": row.get::<_, Option<String>>(14)?,
                "view_count": row.get::<_, Option<i64>>(15)?,
                "is_short": row.get::<_, i64>(16)? != 0,
                "indexed_at": iso_ts(row.get(17)?),
                "expanded_at": iso_ts(row.get(18)?),
                "extracted_by": row.get::<_, Option<String>>(19)?,
                "embed_model": row.get::<_, Option<String>>(20)?,
                "embed_ver": row.get::<_, Option<i64>>(21)?,
                "embed_text_hash": row.get::<_, Option<String>>(22)?,
                "first_seen_at": iso_ts(row.get(23)?),
            }))
        },
    )
}

pub async fn video_counts(db: &Database) -> Result<Value> {
    let row = db
        .query_one(
            "SELECT count(*),
                COALESCE(SUM(CASE WHEN expanded_at IS NOT NULL THEN 1 ELSE 0 END),0),
                COALESCE(SUM(CASE WHEN expanded_at IS NULL THEN 1 ELSE 0 END),0),
                COALESCE(SUM(CASE WHEN indexed_at IS NULL THEN 1 ELSE 0 END),0),
                count(DISTINCT channel_id)
             FROM videos",
            [],
            |row| {
                Ok(json!({
                    "total": row.get::<_, i64>(0)?,
                    "expanded": row.get::<_, i64>(1)?,
                    "indexed_only": row.get::<_, i64>(2)?,
                    "unindexed": row.get::<_, i64>(3)?,
                    "channels": row.get::<_, i64>(4)?,
                }))
            },
        )?
        .unwrap_or_else(|| json!({"total": 0, "expanded": 0, "indexed_only": 0, "unindexed": 0, "channels": 0}));
    let queue = db.fetchval_i64("SELECT count(*) FROM embed_queue", [])?;
    let mut row = row;
    row["embed_queue"] = json!(queue);
    Ok(row)
}

// --- edges ------------------------------------------------------------------

pub async fn insert_edges(db: &Database, parent_id: &str, candidates: &[Candidate]) -> Result<()> {
    let now = now_ts();
    for c in candidates {
        if c.video_id.is_empty() || c.video_id.starts_with("mix:") {
            continue;
        }
        let source = if c.source.is_empty() { "related" } else { c.source.as_str() };
        db.execute(
            "INSERT INTO edges (parent_id, child_id, source, weight, created_at)
             VALUES (?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
            params![parent_id, c.video_id, source, c.weight, now],
        )?;
    }
    Ok(())
}

pub async fn edge_count_for_parent(db: &Database, parent_id: &str) -> Result<i64> {
    db.fetchval_i64("SELECT count(*) FROM edges WHERE parent_id = ?", params![parent_id])
}

pub async fn edge_count(db: &Database) -> Result<i64> {
    db.fetchval_i64("SELECT count(*) FROM edges", [])
}

// --- seeds ------------------------------------------------------------------

pub async fn create_seed(
    db: &Database,
    kind: &str,
    value: &str,
    weights: Option<Map<String, Value>>,
    channel_only: bool,
) -> Result<String> {
    let seed_id = uuid::Uuid::new_v4().to_string();
    let weights = weights.unwrap_or_else(default_weights);
    db.execute(
        "INSERT INTO seeds (id, kind, value, weights, channel_only, created_at) VALUES (?, ?, ?, ?, ?, ?)",
        params![
            seed_id,
            kind,
            value,
            encode_json(&weights),
            channel_only as i64,
            now_ts()
        ],
    )?;
    Ok(seed_id)
}

pub async fn get_seed(db: &Database, seed_id: &str) -> Result<Option<SeedRecord>> {
    let sid = seed_id.to_string();
    let rec = db
        .query_one(
            "SELECT id, kind, value, centroid, weights, status, channel_only FROM seeds WHERE id = ?",
            params![sid],
            |row| {
                let centroid: Option<Vec<u8>> = row.get(3)?;
                let weights: Option<String> = row.get(4)?;
                Ok(SeedRecord {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    value: row.get(2)?,
                    centroid: decode_vector(centroid.as_deref()),
                    weights: decode_json_object(weights.as_deref()),
                    status: row.get(5)?,
                    channel_only: row.get::<_, i64>(6)? != 0,
                })
            },
        )?;
    Ok(rec.map(|mut r| {
        if r.weights.is_empty() {
            r.weights = default_weights();
        }
        r
    }))
}

pub async fn update_seed_centroid(db: &Database, seed_id: &str, centroid: &[f32]) -> Result<()> {
    let sid = seed_id.to_string();
    let blob = encode_vector(centroid);
    db.execute(
        "UPDATE seeds SET centroid = ? WHERE id = ?",
        params![blob, sid],
    )?;
    Ok(())
}

pub async fn list_seeds(db: &Database) -> Result<Vec<Value>> {
    db.query_all(
        "SELECT s.id, s.kind, s.value, s.status, s.created_at, s.channel_only,
            (s.centroid IS NOT NULL) AS has_centroid,
            COALESCE(SUM(CASE WHEN f.status = 'pending' THEN 1 ELSE 0 END), 0) AS pending,
            COALESCE(SUM(CASE WHEN f.status = 'done' THEN 1 ELSE 0 END), 0) AS done,
            COALESCE(SUM(CASE WHEN f.status = 'rejected' THEN 1 ELSE 0 END), 0) AS rejected
         FROM seeds s LEFT JOIN frontier f ON f.seed_id = s.id
         GROUP BY s.id ORDER BY s.created_at DESC",
        [],
        |row| {
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "kind": row.get::<_, String>(1)?,
                "value": row.get::<_, String>(2)?,
                "status": row.get::<_, String>(3)?,
                "created_at": iso_ts(row.get(4)?),
                "channel_only": row.get::<_, i64>(5)? != 0,
                "has_centroid": row.get::<_, i64>(6)? != 0,
                "pending": row.get::<_, i64>(7)?,
                "done": row.get::<_, i64>(8)?,
                "rejected": row.get::<_, i64>(9)?,
            }))
        },
    )
}

pub async fn find_active_seed(
    db: &Database,
    kind: &str,
    value: &str,
    channel_only: Option<bool>,
) -> Result<Option<String>> {
    match channel_only {
        None => {
            db.fetchval_string(
                "SELECT id FROM seeds WHERE kind = ? AND value = ? AND status = 'active'
                 ORDER BY created_at DESC LIMIT 1",
                params![kind, value],
            )
        }
        Some(flag) => {
            db.fetchval_string(
                "SELECT id FROM seeds WHERE kind = ? AND value = ? AND status = 'active' AND channel_only = ?
                 ORDER BY created_at DESC LIMIT 1",
                params![kind, value, flag as i64],
            )
        }
    }
}

pub async fn active_seed_for_channel(db: &Database, channel_id: &str) -> Result<Option<String>> {
    db.fetchval_string(
        "SELECT id FROM seeds WHERE kind = 'channel' AND value = ? AND status = 'active'
         ORDER BY created_at DESC LIMIT 1",
        params![channel_id],
    )
}

// --- frontier ---------------------------------------------------------------

pub async fn frontier_admit(
    db: &Database,
    video_id: &str,
    seed_id: Option<&str>,
    depth: i64,
    parent_id: Option<&str>,
    priority: f64,
) -> Result<bool> {
    let vid = video_id.to_string();
    let seed = seed_id.map(|s| s.to_string());
    let parent = parent_id.map(|s| s.to_string());
    let changed = db
        .execute(
            "INSERT INTO frontier (video_id, seed_id, depth, parent_id, priority, created_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (video_id) DO UPDATE
             SET priority = max(frontier.priority, excluded.priority)
             WHERE frontier.status IN ('pending', 'skipped')",
            params![vid, seed, depth, parent, priority, now_ts()],
        )?;
    Ok(changed > 0)
}

pub async fn frontier_lease(
    db: &Database,
    limit: usize,
    floor: f64,
    lease_seconds: i64,
) -> Result<Vec<FrontierItem>> {
    let now = now_ts();
    let lease_until = now + lease_seconds;
    let items = db
        .transaction(move |conn| {
            let mut stmt = conn.prepare(
                "UPDATE frontier SET status = 'leased', lease_until = ?, attempts = attempts + 1
                 WHERE video_id IN (
                    SELECT video_id FROM frontier
                    WHERE status = 'pending' AND priority >= ?
                    ORDER BY priority DESC LIMIT ?
                 )
                 RETURNING video_id, seed_id, depth, parent_id, priority",
            )?;
            let rows = stmt.query_map(params![lease_until, floor, limit as i64], |row| {
                Ok(FrontierItem {
                    video_id: row.get(0)?,
                    seed_id: row.get(1)?,
                    depth: row.get(2)?,
                    parent_id: row.get(3)?,
                    priority: row.get(4)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })?;
    Ok(items)
}

pub async fn frontier_release(db: &Database, video_ids: &[String]) -> Result<usize> {
    if video_ids.is_empty() {
        return Ok(0);
    }
    let ids = video_ids.to_vec();
    db.transaction(move |conn| {
        let changed = conn.execute(
            "UPDATE frontier SET status = 'pending', lease_until = NULL
             WHERE status = 'leased' AND video_id IN (SELECT value FROM json_each(?))",
            params![id_list(&ids)],
        )?;
        Ok(changed)
    })
}

pub async fn frontier_release_all_leased(db: &Database) -> Result<usize> {
    let changed = db
        .execute("UPDATE frontier SET status = 'pending', lease_until = NULL WHERE status = 'leased'", [])?;
    Ok(changed)
}

pub async fn frontier_complete(db: &Database, video_id: &str) -> Result<()> {
    db.execute(
        "UPDATE frontier SET status = 'done', lease_until = NULL WHERE video_id = ?",
        params![video_id],
    )?;
    Ok(())
}

pub async fn frontier_reject(db: &Database, video_id: &str, reason: &str) -> Result<()> {
    db.execute(
        "UPDATE frontier SET status = 'rejected', reject_reason = ?, lease_until = NULL WHERE video_id = ?",
        params![reason, video_id],
    )?;
    Ok(())
}

pub async fn frontier_fail(db: &Database, video_id: &str, max_attempts: i64) -> Result<String> {
    let now = now_ts();
    let vid = video_id.to_string();
    let status = db
        .transaction(move |conn| {
            let status: Option<String> = conn
                .query_row(
                    "UPDATE frontier SET attempts = attempts + 1,
                        status = CASE WHEN attempts + 1 >= ? THEN 'rejected' ELSE 'pending' END,
                        reject_reason = CASE WHEN attempts + 1 >= ? THEN 'failed' ELSE reject_reason END,
                        lease_until = CASE WHEN attempts + 1 >= ? THEN NULL ELSE ? + (30 * (attempts + 1)) END
                     WHERE video_id = ? RETURNING status",
                    params![max_attempts, max_attempts, max_attempts, now, vid],
                    |row| row.get(0),
                )
                .ok();
            Ok::<_, anyhow::Error>(status)
        })?;
    Ok(status.unwrap_or_else(|| "unknown".to_string()))
}

pub async fn frontier_reclaim_expired(db: &Database) -> Result<usize> {
    let changed = db
        .execute(
            "UPDATE frontier SET status = 'pending', lease_until = NULL
             WHERE status = 'leased' AND lease_until IS NOT NULL AND lease_until < ?",
            params![now_ts()],
        )?;
    Ok(changed)
}

pub async fn frontier_channel_ratio(
    db: &Database,
    seed_id: Option<&str>,
    channel_id: Option<&str>,
    channel_title: Option<&str>,
) -> Result<(i64, i64)> {
    let (Some(seed_id), true) = (seed_id, channel_id.is_some() || channel_title.is_some()) else {
        return Ok((0, 0));
    };
    let row = db
        .query_one(
            "SELECT COALESCE(SUM(CASE WHEN (? IS NOT NULL AND v.channel_id = ?)
                    OR (? IS NULL AND ? IS NOT NULL AND v.channel_title = ?) THEN 1 ELSE 0 END), 0),
                count(*)
             FROM frontier f JOIN videos v ON v.video_id = f.video_id
             WHERE f.seed_id = ? AND f.status IN ('pending', 'leased')",
            params![
                channel_id,
                channel_id,
                channel_id,
                channel_title,
                channel_title,
                seed_id
            ],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )?;
    Ok(row.unwrap_or((0, 0)))
}

pub async fn frontier_stats(db: &Database) -> Result<Value> {
    let rows = db
        .query_all(
            "SELECT status, count(*), COALESCE(avg(priority), 0) FROM frontier GROUP BY status",
            [],
            |row| Ok(json!({"status": row.get::<_, String>(0)?, "n": row.get::<_, i64>(1)?})),
        )?;
    let mut by_status = Map::new();
    let mut pending = 0i64;
    for row in rows {
        let status = row["status"].as_str().unwrap_or_default().to_string();
        let n = row["n"].as_i64().unwrap_or(0);
        if status == "pending" {
            pending = n;
        }
        by_status.insert(status, json!(n));
    }
    let top = db
        .fetchval_f64("SELECT max(priority) FROM frontier WHERE status = 'pending'", [])?
        .unwrap_or(0.0);
    Ok(json!({
        "by_status": by_status,
        "pending": pending,
        "top_priority": top,
    }))
}

// --- auto crawl persistence -------------------------------------------------

pub async fn init_auto_state(db: &Database) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO auto_crawl_state (id, desired_state, setup_complete, updated_at)
         VALUES (1, 'paused', 0, 0)",
        [],
    )?;
    Ok(())
}

pub async fn get_auto_state(db: &Database) -> Result<(String, bool)> {
    let row = db
        .query_one(
            "SELECT desired_state, setup_complete FROM auto_crawl_state WHERE id = 1",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0)),
        )?;
    Ok(row.unwrap_or(("paused".to_string(), false)))
}

pub async fn set_desired_state(db: &Database, state: &str) -> Result<()> {
    db.execute(
        "INSERT INTO auto_crawl_state (id, desired_state, updated_at) VALUES (1, ?, ?)
         ON CONFLICT (id) DO UPDATE SET desired_state = excluded.desired_state, updated_at = excluded.updated_at",
        params![state, now_ts()],
    )?;
    Ok(())
}

pub async fn set_setup_complete(db: &Database, complete: bool) -> Result<()> {
    db.execute(
        "INSERT INTO auto_crawl_state (id, setup_complete, updated_at) VALUES (1, ?, ?)
         ON CONFLICT (id) DO UPDATE SET setup_complete = excluded.setup_complete, updated_at = excluded.updated_at",
        params![complete as i64, now_ts()],
    )?;
    Ok(())
}

pub async fn add_pending_seed(db: &Database, seed_id: &str) -> Result<()> {
    add_pending_seed_with_limit(db, seed_id, None).await
}

pub async fn add_pending_seed_with_limit(
    db: &Database,
    seed_id: &str,
    backfill_limit: Option<i64>,
) -> Result<()> {
    db.execute(
        "INSERT INTO auto_crawl_pending_seeds (seed_id, created_at, backfill_limit) VALUES (?, ?, ?)
         ON CONFLICT (seed_id) DO UPDATE SET backfill_limit = COALESCE(excluded.backfill_limit, auto_crawl_pending_seeds.backfill_limit)",
        params![seed_id, now_ts(), backfill_limit],
    )?;
    Ok(())
}

pub async fn pending_seed_backfill_limit(db: &Database, seed_id: &str) -> Result<Option<i64>> {
    db.query_one(
        "SELECT backfill_limit FROM auto_crawl_pending_seeds WHERE seed_id = ?",
        params![seed_id],
        |row| row.get(0),
    )
}

pub async fn list_pending_seeds(db: &Database) -> Result<Vec<String>> {
    db.query_all(
        "SELECT seed_id FROM auto_crawl_pending_seeds ORDER BY created_at ASC",
        [],
        |row| row.get(0),
    )
}

pub async fn remove_pending_seed(db: &Database, seed_id: &str) -> Result<()> {
    db.execute(
        "DELETE FROM auto_crawl_pending_seeds WHERE seed_id = ?",
        params![seed_id],
    )?;
    Ok(())
}

pub async fn seed_stats(db: &Database, seed_id: &str) -> Result<Value> {
    let frontier = db
        .query_all(
            "SELECT status, count(*), avg(priority) FROM frontier WHERE seed_id = ? GROUP BY status",
            params![seed_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<f64>>(2)?,
                ))
            },
        )?;
    let mut fmap = Map::new();
    for (status, count, avg) in frontier {
        fmap.insert(status, json!({"count": count, "avg_priority": avg}));
    }
    let rejects = db
        .query_all(
            "SELECT reject_reason, count(*) FROM frontier WHERE seed_id = ? AND reject_reason IS NOT NULL GROUP BY reject_reason",
            params![seed_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )?;
    let mut rmap = Map::new();
    for (reason, count) in rejects {
        rmap.insert(reason, json!(count));
    }
    Ok(json!({"frontier": fmap, "rejections": rmap}))
}

pub async fn list_channels(db: &Database, limit: i64) -> Result<Vec<Value>> {
    db.query_all(
        "SELECT c.channel_id, c.name, c.last_rss_poll, c.rss_cursor, c.backfilled,
                count(v.video_id) AS videos
         FROM channels c LEFT JOIN videos v ON v.channel_id = c.channel_id
         GROUP BY c.channel_id ORDER BY videos DESC LIMIT ?",
        params![limit],
        |row| {
            Ok(json!({
                "channel_id": row.get::<_, String>(0)?,
                "name": row.get::<_, Option<String>>(1)?,
                "last_rss_poll": iso_ts(row.get(2)?),
                "rss_cursor": iso_ts(row.get(3)?),
                "backfilled": row.get::<_, i64>(4)? != 0,
                "videos": row.get::<_, i64>(5)?,
            }))
        },
    )
}
