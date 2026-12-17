use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use watchtower_core::config::Settings;
use watchtower_core::date_fill::DateFiller;
use watchtower_core::db::Database;
use watchtower_core::embed_worker;
use watchtower_core::embedder::{Embedder, HashingEmbedder};
use watchtower_core::extractors::Expander;
use watchtower_core::models::ExpandedVideo;
use watchtower_core::repo;
use watchtower_core::vectors::VectorStore;

struct CancelOnEmbed {
    token: CancellationToken,
    calls: AtomicUsize,
}

#[async_trait]
impl Embedder for CancelOnEmbed {
    fn name(&self) -> &str { "cancel-test" }
    fn dim(&self) -> usize { 16 }
    async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.token.cancel();
        Ok(texts.iter().map(|_| vec![0.5f32; 16]).collect())
    }
    fn embed_text_hash(&self, text: &str) -> String {
        format!("cancel-test:{text}")
    }
}

async fn seeded_db(tmp: &tempfile::TempDir) -> (Database, Settings, Arc<VectorStore>) {
    let db = Database::connect(&tmp.path().join("wt.db").to_string_lossy(), 5000).await.unwrap();
    db.migrate().await.unwrap();
    let mut settings = Settings::default();
    settings.embed_provider = "hashing".into();
    settings.embed_dim = 16;
    let store = Arc::new(VectorStore::new(db.clone(), 16));
    store.ensure_collection(false).await.unwrap();
    (db, settings, store)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_embed_batch_returns_rows_to_queue_and_skip_path_works() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, settings, store) = seeded_db(&tmp).await;
    repo::save_indexed_video(
        &db, "vid1", "A multilingual title 東京", "https://example/v", Some("chan"), Some("Channel"),
        None, false, Some(120), None, false, "test",
    ).await.unwrap();
    repo::enqueue_embed(&db, &["vid1".to_string()]).await.unwrap();

    let token = CancellationToken::new();
    let embedder: Arc<dyn Embedder> = Arc::new(CancelOnEmbed { token: token.clone(), calls: AtomicUsize::new(0) });
    let err = embed_worker::drain_once(&settings, &db, &store, &embedder, 8, Some(&token)).await.unwrap_err();
    assert!(err.to_string().contains("cancelled"), "{err}");
    assert_eq!(store.stats().await["vectors"], 0);
    assert_eq!(db.fetchval_i64("SELECT count(*) FROM embed_queue WHERE video_id = 'vid1'", []).unwrap(), 1);
    assert_eq!(db.fetchval_i64("SELECT count(*) FROM vectors WHERE video_id = 'vid1'", []).unwrap(), 0);

    let hashing: Arc<dyn Embedder> = Arc::new(HashingEmbedder::new(16));
    let ok = embed_worker::drain_once(&settings, &db, &store, &hashing, 8, None).await.unwrap();
    assert_eq!(ok["embedded"], 1);
    assert_eq!(ok["skipped"], 0);
    assert_eq!(store.stats().await["vectors"], 1);
    assert_eq!(db.fetchval_i64("SELECT count(*) FROM embed_queue", []).unwrap(), 0);
    let hash = db.fetchval_string("SELECT embed_text_hash FROM videos WHERE video_id = 'vid1'", []).unwrap().unwrap();

    // Same text + same model hash is a skip, not a duplicate inference.
    repo::enqueue_embed(&db, &["vid1".to_string()]).await.unwrap();
    let skipped = embed_worker::drain_once(&settings, &db, &store, &hashing, 8, None).await.unwrap();
    assert_eq!(skipped["claimed"], 1);
    assert_eq!(skipped["embedded"], 0);
    assert_eq!(skipped["skipped"], 1);
    assert_eq!(db.fetchval_string("SELECT embed_text_hash FROM videos WHERE video_id = 'vid1'", []).unwrap().unwrap(), hash);
    assert_eq!(store.stats().await["vectors"], 1);
}

struct DateExpander {
    calls: AtomicUsize,
}

#[async_trait]
impl Expander for DateExpander {
    async fn expand(&self, video_id: &str) -> Result<ExpandedVideo> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ExpandedVideo {
            video_id: video_id.to_string(),
            title: "Dated".into(),
            published_at: chrono::DateTime::parse_from_rfc3339("2024-05-06T12:00:00Z")
                .unwrap().with_timezone(&chrono::Utc).into(),
            published_approx: false,
            extracted_by: "mock".into(),
            ..Default::default()
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn date_filler_updates_missing_published_at() {
    let tmp = tempfile::tempdir().unwrap();
    let (db, _settings, store) = seeded_db(&tmp).await;
    repo::save_indexed_video(
        &db, "dated", "No date yet", "https://example/d", Some("chan"), Some("Channel"),
        None, false, None, None, false, "test",
    ).await.unwrap();
    let expander = Arc::new(DateExpander { calls: AtomicUsize::new(0) });
    let filler = Arc::new(DateFiller::new(db.clone(), store.clone(), expander.clone(), 60.0, 8));
    filler.start();
    assert_eq!(filler.enqueue(&["dated".to_string()]), 1);
    let mut published = None;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        published = db.query_one(
            "SELECT published_at FROM videos WHERE video_id = 'dated'", [],
            |row| row.get::<_, Option<i64>>(0),
        ).unwrap().flatten();
        if published.is_some() { break; }
    }
    let ts = published.expect("published_at filled");
    assert_eq!(ts, 1714996800);
    assert_eq!(expander.calls.load(Ordering::SeqCst), 1);
    let stats: Value = filler.stats();
    assert_eq!(stats["filled"], 1);
    assert_eq!(stats["queued"], 0);
    filler.close().await;
}
