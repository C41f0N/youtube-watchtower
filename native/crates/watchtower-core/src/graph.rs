use anyhow::Result;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};

use crate::db::Database;
use crate::storage::iso_ts;

fn channel_key(channel_id: Option<&str>, channel_title: Option<&str>) -> String {
    if let Some(id) = channel_id {
        let id = id.trim();
        if !id.is_empty() {
            return id.to_string();
        }
    }
    let title = channel_title.unwrap_or("").trim();
    if title.is_empty() { "unknown".to_string() } else { format!("title:{title}") }
}

fn seed_channel_id(value: &str) -> Option<String> {
    let value = value.trim();
    if let Some(pos) = value.find("/channel/") {
        let rest = &value[pos + "/channel/".len()..];
        let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
        if !id.is_empty() { return Some(id); }
    }
    if value.starts_with("UC") && value.len() >= 8 && value.len() <= 64 && !value.contains('/') {
        return Some(value.to_string());
    }
    None
}

fn state_for(status: Option<&str>) -> &'static str {
    match status {
        Some("done") => "expanded",
        Some("pending") | Some("leased") => "queued",
        Some("rejected") => "rejected",
        _ => "untracked",
    }
}

pub async fn build_graph(db: &Database) -> Result<Value> {
    let seed_rows = db.query_all(
        "SELECT id, kind, value, status, channel_only FROM seeds ORDER BY created_at ASC, id ASC",
        [],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?,
                   row.get::<_, String>(3)?, row.get::<_, i64>(4)? != 0)),
    )?;
    let video_rows = db.query_all(
        "SELECT v.video_id, v.title, v.channel_id, v.channel_title, v.published_at, v.duration_s, v.lang, v.is_short,
                f.seed_id, f.depth, f.status
         FROM videos v LEFT JOIN frontier f ON f.video_id = v.video_id ORDER BY v.video_id",
        [],
        |row| Ok(VideoRow {
            video_id: row.get(0)?, title: row.get(1)?, channel_id: row.get(2)?, channel_title: row.get(3)?,
            published_at: row.get(4)?, duration_s: row.get(5)?, lang: row.get(6)?,
            is_short: row.get::<_, i64>(7)? != 0, seed_id: row.get(8)?, depth: row.get(9)?, status: row.get(10)?,
        }),
    )?;
    let edge_rows = db.query_all(
        "SELECT parent_id, child_id, source, weight FROM edges ORDER BY parent_id, child_id, source",
        [],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, f64>(3)?)),
    )?;
    let channel_rows = db.query_all("SELECT channel_id, name FROM channels", [], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
    })?;

    let mut channel_names: HashMap<String, String> = HashMap::new();
    for (id, name) in channel_rows {
        if let Some(n) = name {
            let n = n.trim();
            if !n.is_empty() { channel_names.insert(id, n.to_string()); }
        }
    }
    for row in &video_rows {
        if let Some(cid) = &row.channel_id {
            if let Some(t) = &row.channel_title {
                let t = t.trim();
                if !t.is_empty() && !channel_names.contains_key(cid) {
                    channel_names.insert(cid.clone(), t.to_string());
                }
            }
        }
    }
    let video_titles: HashMap<&str, &str> = video_rows.iter().map(|r| (r.video_id.as_str(), r.title.as_str())).collect();
    let node_ids: HashSet<&str> = video_rows.iter().map(|r| r.video_id.as_str()).collect();

    let mut seeds: Vec<Value> = Vec::new();
    let mut seed_order: HashMap<String, usize> = HashMap::new();
    for (i, (id, kind, value, status, channel_only)) in seed_rows.iter().enumerate() {
        let mut roots: Vec<Value> = Vec::new();
        let label = if kind == "video" {
            video_titles.get(value.as_str()).map(|s| s.to_string()).unwrap_or_else(|| value.clone())
        } else if let Some(cid) = seed_channel_id(value) {
            channel_names.get(&cid).cloned().unwrap_or(cid)
        } else {
            value.clone()
        };
        let mut map = Map::new();
        map.insert("id".into(), json!(id));
        map.insert("kind".into(), json!(kind));
        map.insert("value".into(), json!(value));
        map.insert("label".into(), json!(label));
        map.insert("status".into(), json!(status));
        map.insert("channel_only".into(), json!(channel_only));
        map.insert("roots".into(), Value::Array(roots.clone()));
        let _ = &mut roots;
        seed_order.insert(id.clone(), i);
        seeds.push(Value::Object(map));
    }

    let root_rows = db.query_all(
        "SELECT seed_id, video_id FROM frontier WHERE parent_id IS NULL ORDER BY seed_id, depth, video_id",
        [],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    let seed_index: HashMap<&str, usize> = seed_rows.iter().enumerate().map(|(i, (id, ..))| (id.as_str(), i)).collect();
    for (seed_id, video_id) in root_rows {
        if let Some(&idx) = seed_index.get(seed_id.as_str()) {
            if node_ids.contains(video_id.as_str()) {
                if let Some(roots) = seeds[idx].get_mut("roots").and_then(|v| v.as_array_mut()) {
                    roots.push(json!(video_id));
                }
            }
        }
    }

    let mut adjacency: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut edges: Vec<Value> = Vec::new();
    for (parent_id, child_id, source, weight) in &edge_rows {
        if !node_ids.contains(parent_id.as_str()) || !node_ids.contains(child_id.as_str()) { continue; }
        edges.push(json!({"from": parent_id, "to": child_id, "source": source, "weight": weight}));
        adjacency.entry(parent_id.as_str()).or_default().push(child_id.as_str());
    }

    let mut reach_by_seed: Vec<HashSet<String>> = Vec::with_capacity(seeds.len());
    for seed in &seeds {
        let mut reached: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        if let Some(roots) = seed.get("roots").and_then(|v| v.as_array()) {
            for r in roots {
                if let Some(id) = r.as_str() {
                    if reached.insert(id.to_string()) { queue.push_back(id.to_string()); }
                }
            }
        }
        while let Some(current) = queue.pop_front() {
            if let Some(children) = adjacency.get(current.as_str()) {
                for child in children {
                    if reached.insert(child.to_string()) { queue.push_back(child.to_string()); }
                }
            }
        }
        reach_by_seed.push(reached);
    }

    let mut reachable_by: HashMap<&str, Vec<usize>> = HashMap::new();
    for (seed_idx, reached) in reach_by_seed.iter().enumerate() {
        for vid in reached {
            reachable_by.entry(vid.as_str()).or_default().push(seed_idx);
        }
    }

    let mut seed_links: Vec<Value> = Vec::new();
    for i in 0..seeds.len() {
        for j in (i + 1)..seeds.len() {
            let shared = reach_by_seed[i].intersection(&reach_by_seed[j]).count();
            if shared > 0 {
                seed_links.push(json!({
                    "a": seeds[i]["id"], "b": seeds[j]["id"], "shared": shared
                }));
            }
        }
    }

    let mut nodes: Vec<Value> = Vec::with_capacity(video_rows.len());
    let mut channel_keys: HashSet<String> = HashSet::new();
    for row in &video_rows {
        let title_fallback = row.channel_id.as_ref().and_then(|cid| channel_names.get(cid)).cloned().unwrap_or_default();
        let channel_title_raw = row.channel_title.as_deref().unwrap_or("").trim();
        let channel_title = if channel_title_raw.is_empty() { title_fallback } else { channel_title_raw.to_string() };
        let key = channel_key(row.channel_id.as_deref(), Some(channel_title.as_str()));
        channel_keys.insert(key.clone());
        let mut reach_ids: Vec<String> = reachable_by.get(row.video_id.as_str()).cloned().unwrap_or_default()
            .into_iter().map(|idx| seed_rows[idx].0.clone()).collect();
        reach_ids.sort_by_key(|sid| *seed_order.get(sid).unwrap_or(&usize::MAX));
        nodes.push(json!({
            "id": row.video_id,
            "title": row.title,
            "channel_key": key,
            "channel_id": row.channel_id,
            "channel_title": if channel_title.is_empty() { "unknown channel".to_string() } else { channel_title },
            "published_at": iso_ts(row.published_at),
            "duration_s": row.duration_s,
            "lang": row.lang,
            "is_short": row.is_short,
            "seed_id": row.seed_id,
            "state": state_for(row.status.as_deref()),
            "depth": row.depth,
            "reach_seed_ids": reach_ids,
        }));
    }

    Ok(json!({
        "stats": {
            "videos": nodes.len(), "edges": edges.len(),
            "channels": channel_keys.len(), "seeds": seeds.len(),
        },
        "seeds": seeds,
        "nodes": nodes,
        "edges": edges,
        "seed_links": seed_links,
    }))
}

struct VideoRow {
    video_id: String,
    title: String,
    channel_id: Option<String>,
    channel_title: Option<String>,
    published_at: Option<i64>,
    duration_s: Option<i64>,
    lang: Option<String>,
    is_short: bool,
    seed_id: Option<String>,
    depth: Option<i64>,
    status: Option<String>,
}
