use chrono::{DateTime, Utc};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use watchtower_core::config::Settings;
use watchtower_core::db::Database;
use watchtower_core::embedder::{Embedder, OnnxEmbedder};
use watchtower_core::graph::build_graph;
use watchtower_core::search::{SearchEngine, SearchFilters};
use watchtower_core::vectors::VectorStore;

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var(key).ok().filter(|s| !s.is_empty()).map(PathBuf::from)
}

fn parse_dt(v: Option<&Value>) -> Option<DateTime<Utc>> {
    v.and_then(|x| x.as_str()).and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc))
}

#[tokio::test]
#[ignore = "requires WATCHTOWER_PARITY_DB + graph/search fixture env vars"]
async fn live_db_graph_and_search_parity() {
    let db_path = env_path("WATCHTOWER_PARITY_DB").expect("WATCHTOWER_PARITY_DB");
    let graph_path = env_path("WATCHTOWER_PARITY_GRAPH").expect("WATCHTOWER_PARITY_GRAPH");
    let search_path = env_path("WATCHTOWER_PARITY_SEARCH").expect("WATCHTOWER_PARITY_SEARCH");
    let model = env_path("WATCHTOWER_ONNX_PARITY_MODEL").expect("WATCHTOWER_ONNX_PARITY_MODEL");

    let db = Database::connect(db_path.to_str().unwrap(), 5000).await.unwrap();
    db.migrate().await.unwrap();

    // Graph exact parity.
    let rust_graph = build_graph(&db).await.unwrap();
    let py_graph: Value = serde_json::from_str(&std::fs::read_to_string(&graph_path).unwrap()).unwrap();
    if rust_graph != py_graph {
        for key in ["stats", "seeds", "edges", "seed_links"] {
            if rust_graph[key] != py_graph[key] {
                eprintln!("graph mismatch in {key}");
                eprintln!("rust: {}", serde_json::to_string(&rust_graph[key]).unwrap().chars().take(1000).collect::<String>());
                eprintln!("py:   {}", serde_json::to_string(&py_graph[key]).unwrap().chars().take(1000).collect::<String>());
            }
        }
        let rn = rust_graph["nodes"].as_array().unwrap();
        let pn = py_graph["nodes"].as_array().unwrap();
        let mut shown = 0;
        for (i, (a, b)) in rn.iter().zip(pn.iter()).enumerate() {
            if a != b {
                eprintln!("node {i} differs:\nrust {a}\npy   {b}");
                shown += 1;
                if shown >= 3 { break; }
            }
        }
        panic!("graph parity mismatch");
    }

    // Search parity.
    let settings = Settings { embed_provider: "onnx".into(), ..Settings::default() };
    let store = Arc::new(VectorStore::new(db.clone(), settings.embed_dim));
    store.reload().await.unwrap();
    let embedder: Arc<dyn Embedder> = Arc::new(OnnxEmbedder::new(
        "onnx-community/gte-multilingual-base", model, settings.embed_dim, settings.embed_batch, settings.embed_version,
    ).unwrap());
    let engine = SearchEngine::new(settings, db.clone(), store, embedder);
    let fx: Value = serde_json::from_str(&std::fs::read_to_string(search_path).unwrap()).unwrap();
    let mut failures = 0usize;
    for (qi, q) in fx["queries"].as_array().unwrap().iter().enumerate() {
        let query = q["query"].as_str().unwrap();
        let limit = q["limit"].as_u64().unwrap() as usize;
        let filters = SearchFilters {
            lang: None,
            channel_id: q["channel_id"].as_str().map(|s| s.to_string()),
            after: parse_dt(q.get("after")),
            before: parse_dt(q.get("before")),
            min_duration: q["min_duration"].as_i64(),
            hide_shorts: q["hide_shorts"].as_bool().unwrap_or(false),
        };
        let got = engine.search(query, limit, &filters, None).await.unwrap();
        let exp = q["hits"].as_array().unwrap();
        let dense_exp = q["dense"].as_u64().unwrap() as usize;
        let trigram_exp = q["trigram"].as_u64().unwrap() as usize;
        let fused_exp = q["fused"].as_u64().unwrap() as usize;
        if got.len() != exp.len() {
            eprintln!("query {qi} '{query}' len {} != {}", got.len(), exp.len());
            failures += 1;
            continue;
        }
        for (rank, (g, e)) in got.iter().zip(exp.iter()).enumerate() {
            let exp_id = e["video_id"].as_str().unwrap();
            if g.video_id != exp_id {
                eprintln!("query {qi} '{query}' rank {rank}: id {} != {} (rust score {}, exp score {})",
                    g.video_id, exp_id, g.score, e["score"]);
                failures += 1;
                continue;
            }
            let score_diff = (g.score - e["score"].as_f64().unwrap()).abs();
            let dense_diff = (g.dense_score - e["dense_score"].as_f64().unwrap()).abs();
            let tri_diff = (g.trigram_score - e["trigram_score"].as_f64().unwrap()).abs();
            let graph_diff = (g.graph_score - e["graph_score"].as_f64().unwrap()).abs();
            if score_diff > 1e-6 || dense_diff > 1e-6 || tri_diff > 1e-9 || graph_diff > 1e-9 {
                eprintln!("query {qi} rank {rank}: score diffs {score_diff} dense {dense_diff} tri {tri_diff} graph {graph_diff}");
                failures += 1;
            }
            assert_eq!(g.title, e["title"].as_str().unwrap());
            assert_eq!(g.published_at.as_deref(), e["published_at"].as_str());
            assert_eq!(g.lang.as_deref(), e["lang"].as_str());
            assert_eq!(g.is_short, e["is_short"].as_bool().unwrap());
        }
        eprintln!("query {qi} '{query}': {} hits ok (expected dense={dense_exp} tri={trigram_exp} fused={fused_exp})", got.len());
    }
    assert_eq!(failures, 0, "{failures} search parity failures");
}
