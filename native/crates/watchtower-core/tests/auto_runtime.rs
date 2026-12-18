use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use tokio::sync::Notify;
use watchtower_core::auto::AutoSupervisor;
use watchtower_core::config::Settings;
use watchtower_core::db::Database;
use watchtower_core::embedder::{Embedder, HashingEmbedder};
use watchtower_core::extractors::Expander;
use watchtower_core::models::{Candidate, ExpandedVideo};
use watchtower_core::repo;
use watchtower_core::vectors::VectorStore;

struct MockExpander {
    calls: AtomicUsize,
    block: Arc<AtomicBool>,
    started: Notify,
    release: Notify,
}

impl MockExpander {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            block: Arc::new(AtomicBool::new(false)),
            started: Notify::new(),
            release: Notify::new(),
        }
    }
}

#[async_trait]
impl Expander for MockExpander {
    async fn expand(&self, video_id: &str) -> Result<ExpandedVideo> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.block.load(Ordering::SeqCst) {
            self.started.notify_waiters();
            self.release.notified().await;
        }
        let related = if video_id == "v1" {
            vec![Candidate {
                video_id: "v2".into(),
                title: "Second video".into(),
                channel_id: Some("chan-a".into()),
                channel_title: Some("Channel A".into()),
                ..Default::default()
            }]
        } else {
            Vec::new()
        };
        Ok(ExpandedVideo {
            video_id: video_id.to_string(),
            title: format!("Video {video_id}"),
            channel_id: Some("chan-a".into()),
            channel_title: Some("Channel A".into()),
            extracted_by: "mock".into(),
            related,
            ..Default::default()
        })
    }
}

fn test_settings() -> Settings {
    let mut settings = Settings::default();
    settings.embed_provider = "hashing".into();
    settings.min_request_interval = 0.0;
    settings.embed_dim = 16;
    settings.embed_queue_high_water = 0;
    settings
}

struct Harness {
    _tmp: tempfile::TempDir,
    db: Database,
    settings: Settings,
    store: Arc<VectorStore>,
    embedder: Arc<dyn Embedder>,
    expander: Arc<MockExpander>,
    auto: AutoSupervisor,
}

async fn harness(setup_complete: bool) -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("watchtower.db").to_string_lossy().to_string();
    let db = Database::connect(&db_path, 5000).await.unwrap();
    db.migrate().await.unwrap();
    repo::init_auto_state(&db).await.unwrap();
    if setup_complete {
        repo::set_setup_complete(&db, true).await.unwrap();
    }
    let mut settings = test_settings();
    settings.data_dir = tmp.path().to_path_buf();
    settings.db_path = db_path;
    settings.model_dir = tmp.path().join("models");
    settings.min_request_interval = 0.0;
    let store = Arc::new(VectorStore::new(db.clone(), settings.embed_dim));
    store.ensure_collection(false).await.unwrap();
    let embedder: Arc<dyn Embedder> = Arc::new(HashingEmbedder::new(settings.embed_dim));
    let expander = Arc::new(MockExpander::new());
    let auto = AutoSupervisor::new(
        settings.clone(),
        db.clone(),
        store.clone(),
        embedder.clone(),
        expander.clone(),
    );
    auto.init_state().await.unwrap();
    Harness { _tmp: tmp, db, settings, store, embedder, expander, auto }
}

async fn wait_until<F, Fut>(timeout_ms: u64, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if check().await { return; }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for condition");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn frontier_count(db: &Database, status: &str) -> i64 {
    db.fetchval_i64("SELECT count(*) FROM frontier WHERE status = ?", [status]).unwrap()
}

async fn vector_count(store: &VectorStore) -> i64 {
    store.stats().await["vectors"].as_i64().unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auto_crawl_runs_crawl_and_embed_together_then_pauses() {
    let h = harness(true).await;
    let seed_id = repo::create_seed(&h.db, "video", "v1", None, false).await.unwrap();
    repo::add_pending_seed_with_limit(&h.db, &seed_id, Some(7)).await.unwrap();
    assert_eq!(repo::pending_seed_backfill_limit(&h.db, &seed_id).await.unwrap(), Some(7));

    // A title inserted directly into the queue must be drained by the
    // independent embed loop while crawling continues/waites.
    repo::save_indexed_video(
        &h.db, "queued1", "Queued title", "https://example/q", Some("chan-q"), Some("Queue Channel"),
        None, false, None, None, false, "mock",
    ).await.unwrap();
    repo::enqueue_embed(&h.db, &["queued1".to_string()]).await.unwrap();

    let started = h.auto.start(true).await.unwrap();
    assert_eq!(started["status"], "running");
    assert_eq!(started["desired_state"], "running");
    assert_eq!(h.auto.snapshot().await["desired_state"], "running");

    wait_until(8000, || async {
        let pages = h.auto.snapshot().await["pages_crawled"].as_i64().unwrap_or(0);
        let vectors = vector_count(&h.store).await;
        pages >= 2 && vectors >= 3 && repo::frontier_stats(&h.db).await.unwrap()["pending"] == 0
    }).await;
    assert_eq!(repo::list_pending_seeds(&h.db).await.unwrap(), Vec::<String>::new());
    let snap = h.auto.snapshot().await;
    assert_eq!(snap["frontier_leased"], 0);
    assert!(snap["embed_queue"].as_i64().unwrap_or(0) == 0);
    assert_eq!(h.expander.calls.load(Ordering::SeqCst), 2);
    let edge_count = repo::edge_count(&h.db).await.unwrap();
    assert_eq!(edge_count, 1);
    assert_eq!(vector_count(&h.store).await, 3);

    let paused = h.auto.pause().await.unwrap();
    assert_eq!(paused["status"], "paused");
    assert_eq!(paused["desired_state"], "paused");
    assert!(!h.auto.is_active());
    assert_eq!(frontier_count(&h.db, "leased").await, 0);
    assert!(repo::get_auto_state(&h.db).await.unwrap() == ("paused".to_string(), true));

    // Resume with a new video seed added while paused.
    let seed2 = repo::create_seed(&h.db, "video", "v3", None, false).await.unwrap();
    repo::add_pending_seed(&h.db, &seed2).await.unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(repo::list_pending_seeds(&h.db).await.unwrap(), vec![seed2.clone()]);
    assert!(repo::seed_stats(&h.db, &seed2).await.unwrap()["frontier"].as_object().unwrap().is_empty());

    h.auto.start(true).await.unwrap();
    wait_until(8000, || async {
        let queued = h.db.fetchval_i64("SELECT count(*) FROM videos WHERE video_id = 'v3'", []).unwrap();
        let pending = repo::list_pending_seeds(&h.db).await.unwrap();
        queued > 0 && pending.is_empty()
    }).await;
    assert!(vector_count(&h.store).await >= 4);
    h.auto.pause().await.unwrap();
    assert_eq!(frontier_count(&h.db, "leased").await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_releases_inflight_lease_and_resume_continues() {
    let h = harness(true).await;
    let seed_id = repo::create_seed(&h.db, "video", "v1", None, false).await.unwrap();
    repo::add_pending_seed(&h.db, &seed_id).await.unwrap();
    h.expander.block.store(true, Ordering::SeqCst);
    h.auto.start(true).await.unwrap();
    wait_until(4000, || async { frontier_count(&h.db, "leased").await == 1 }).await;
    assert_eq!(h.auto.status_name(), "running");

    let snap = h.auto.pause().await.unwrap();
    assert_eq!(snap["status"], "paused");
    assert_eq!(snap["frontier_leased"], 0);
    assert_eq!(snap["frontier_pending"], 1);
    assert!(repo::get_auto_state(&h.db).await.unwrap().0 == "paused");
    assert!(!repo::list_pending_seeds(&h.db).await.unwrap().contains(&seed_id));

    // The leased row survived and runs to completion on resume.
    h.expander.block.store(false, Ordering::SeqCst);
    h.auto.start(true).await.unwrap();
    wait_until(6000, || async {
        h.auto.snapshot().await["pages_crawled"].as_i64().unwrap_or(0) >= 2
    }).await;
    h.auto.pause().await.unwrap();
    assert_eq!(frontier_count(&h.db, "leased").await, 0);
    assert_eq!(repo::frontier_stats(&h.db).await.unwrap()["pending"], 0);
    assert_eq!(vector_count(&h.store).await, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crash_recovery_and_restart_restore_running_state() {
    let h = harness(true).await;
    // Simulate a previous process that died mid-lease and mid-embed.
    repo::save_indexed_video(
        &h.db, "stale", "Stale title", "https://example/s", Some("chan-s"), Some("S"),
        None, false, None, None, false, "mock",
    ).await.unwrap();
    repo::frontier_admit(&h.db, "stale", None, 0, None, 1.0).await.unwrap();
    let leased = repo::frontier_lease(&h.db, 10, 0.0, 90).await.unwrap();
    assert_eq!(leased.len(), 1);
    assert_eq!(frontier_count(&h.db, "leased").await, 1);

    let seed_id = repo::create_seed(&h.db, "video", "v1", None, false).await.unwrap();
    repo::add_pending_seed(&h.db, &seed_id).await.unwrap();
    repo::set_desired_state(&h.db, "running").await.unwrap();

    // Fresh supervisor = process restart. Restore must start loops because the
    // persisted desired state is running.
    let h2_auto = AutoSupervisor::new(
        h.settings.clone(), h.db.clone(), h.store.clone(), h.embedder.clone(), h.expander.clone(),
    );
    h2_auto.init_state().await.unwrap();
    assert_eq!(h2_auto.status_name(), "paused");
    h2_auto.recover().await.unwrap();
    assert_eq!(frontier_count(&h.db, "leased").await, 0);
    let pending_frontier = repo::frontier_stats(&h.db).await.unwrap()["pending"].as_i64().unwrap();
    assert!(pending_frontier >= 1);
    let queued = h.db.fetchval_i64("SELECT count(*) FROM embed_queue WHERE video_id = 'stale'", []).unwrap();
    assert_eq!(queued, 1);

    h2_auto.restore(true).await.unwrap();
    assert_eq!(h2_auto.status_name(), "running");
    wait_until(8000, || async {
        let pages = h2_auto.snapshot().await["pages_crawled"].as_i64().unwrap_or(0);
        let queue = h.db.fetchval_i64("SELECT count(*) FROM embed_queue", []).unwrap();
        pages >= 2 && queue == 0 && vector_count(&h.store).await >= 3
    }).await;
    h2_auto.pause().await.unwrap();
    assert_eq!(frontier_count(&h.db, "leased").await, 0);

    // Missing model on restore does not start loops and keeps a clear error.
    repo::set_desired_state(&h.db, "running").await.unwrap();
    let h3_auto = AutoSupervisor::new(
        h.settings.clone(), h.db.clone(), h.store.clone(), h.embedder.clone(), h.expander.clone(),
    );
    h3_auto.init_state().await.unwrap();
    h3_auto.restore(false).await.unwrap();
    let snap = h3_auto.snapshot().await;
    assert_eq!(snap["status"], "paused");
    assert!(snap["last_error"].as_str().unwrap_or("").contains("model"));
}
