use anyhow::{anyhow, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::config::Settings;
use crate::db::Database;
use crate::embed_worker;
use crate::embedder::Embedder;
use crate::extractors::Expander;
use crate::jobs::Progress;
use crate::repo;
use crate::scheduler;
use crate::vectors::VectorStore;

struct AutoInner {
    status: String,
    desired_state: String,
    setup_complete: bool,
    run_id: u64,
    cancel: Option<CancellationToken>,
    tasks: Vec<JoinHandle<()>>,
    embeddings: i64,
    embed_errors: i64,
    started_at: Option<f64>,
    last_error: Option<String>,
}

#[derive(Clone)]
pub struct AutoSupervisor {
    settings: Settings,
    db: Database,
    store: Arc<VectorStore>,
    embedder: Arc<dyn Embedder>,
    router: Arc<dyn Expander>,
    inner: Arc<StdMutex<AutoInner>>,
    notify: Arc<Notify>,
    progress: Progress,
    bootstrap_lock: Arc<tokio::sync::Mutex<()>>,
}

fn now_f64() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}
fn iso_secs(ts: f64) -> String {
    let secs = ts.trunc() as i64;
    let nanos = ((ts.fract().abs()) * 1_000_000_000.0) as u32;
    DateTime::<Utc>::from_timestamp(secs, nanos.min(999_999_999))
        .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap())
        .to_rfc3339_opts(SecondsFormat::Micros, false)
}

async fn join_handles(handles: Vec<JoinHandle<()>>) {
    for h in handles {
        let abort = h.abort_handle();
        if tokio::time::timeout(Duration::from_secs(20), h).await.is_err() {
            abort.abort();
        }
    }
}

impl AutoSupervisor {
    pub fn new(
        settings: Settings,
        db: Database,
        store: Arc<VectorStore>,
        embedder: Arc<dyn Embedder>,
        router: Arc<dyn Expander>,
    ) -> Self {
        Self {
            settings,
            db,
            store,
            embedder,
            router,
            inner: Arc::new(StdMutex::new(AutoInner {
                status: "idle".into(),
                desired_state: "paused".into(),
                setup_complete: false,
                run_id: 0,
                cancel: None,
                tasks: Vec::new(),
                embeddings: 0,
                embed_errors: 0,
                started_at: None,
                last_error: None,
            })),
            notify: Arc::new(Notify::new()),
            progress: Arc::new(tokio::sync::RwLock::new(json!({}))),
            bootstrap_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub async fn init_state(&self) -> Result<()> {
        let (desired, setup_complete) = repo::get_auto_state(&self.db).await?;
        let mut inner = self.inner.lock().unwrap();
        inner.desired_state = desired;
        inner.setup_complete = setup_complete;
        inner.status = if setup_complete { "paused".into() } else { "idle".into() };
        Ok(())
    }

    pub async fn recover(&self) -> Result<()> {
        let released = repo::frontier_release_all_leased(&self.db).await?;
        let requeued = repo::requeue_unembedded(&self.db).await?;
        if released > 0 || requeued > 0 {
            tracing::info!("auto crawl recovery: released {released} leases, requeued {requeued} embeddings");
        }
        Ok(())
    }

    pub async fn restore(&self, model_ready: bool) -> Result<()> {
        let (desired, setup_complete) = repo::get_auto_state(&self.db).await?;
        {
            let mut inner = self.inner.lock().unwrap();
            inner.desired_state = desired.clone();
            inner.setup_complete = setup_complete;
            inner.status = if setup_complete { "paused".into() } else { "idle".into() };
        }
        if setup_complete && desired == "running" {
            if model_ready {
                self.start_with_ready(true).await?;
            } else {
                let mut inner = self.inner.lock().unwrap();
                inner.status = "paused".into();
                inner.last_error = Some("embedding model is not verified; complete model setup to resume".into());
            }
        }
        Ok(())
    }

    pub fn status_name(&self) -> String {
        self.inner.lock().unwrap().status.clone()
    }

    pub fn is_active(&self) -> bool {
        let status = self.status_name();
        status == "running" || status == "pausing"
    }

    pub fn setup_complete_sync(&self) -> bool {
        self.inner.lock().unwrap().setup_complete
    }

    pub fn notify_bootstrap(&self) {
        self.notify.notify_one();
    }

    /// Persist and publish the completed first-run setup state.
    pub async fn complete_setup(&self) -> Result<()> {
        repo::set_setup_complete(&self.db, true).await?;
        self.set_setup_complete_sync(true);
        Ok(())
    }

    /// Bootstrap a queued seed exactly once. Used by both the background loop
    /// and the interactive "add seed" command, so the two cannot double-fetch.
    pub async fn bootstrap_pending_seed(&self, seed_id: &str) -> Result<Option<Value>> {
        let _guard = self.bootstrap_lock.lock().await;
        let pending = repo::list_pending_seeds(&self.db).await?;
        if !pending.iter().any(|id| id == seed_id) {
            return Ok(None);
        }
        let seed = match repo::get_seed(&self.db, seed_id).await? {
            Some(seed) => seed,
            None => {
                let _ = repo::remove_pending_seed(&self.db, seed_id).await;
                return Ok(None);
            }
        };
        let backfill_limit = repo::pending_seed_backfill_limit(&self.db, seed_id)
            .await
            .ok()
            .flatten();
        let token = self.inner.lock().unwrap().cancel.clone();
        let fut = scheduler::bootstrap_seed(
            &self.db, &self.settings, &self.store, &self.embedder,
            &seed.kind, &seed.value, backfill_limit, seed.channel_only,
        );
        let result = if let Some(token) = token {
            tokio::select! {
                biased;
                _ = token.cancelled() => return Err(anyhow!("cancelled")),
                result = fut => result,
            }
        } else {
            fut.await
        };
        let value = result?;
        repo::remove_pending_seed(&self.db, seed_id).await?;
        Ok(Some(value))
    }

    pub fn set_setup_complete_sync(&self, complete: bool) {
        self.inner.lock().unwrap().setup_complete = complete;
        if complete {
            let mut inner = self.inner.lock().unwrap();
            if inner.status == "idle" { inner.status = "paused".into(); }
        }
    }

    pub fn set_paused_status(&self) {
        let mut inner = self.inner.lock().unwrap();
        if inner.status == "idle" { inner.status = "paused".into(); }
    }

    pub async fn start(&self, model_ready: bool) -> Result<Value> {
        self.start_with_ready(model_ready).await?;
        Ok(self.snapshot().await)
    }

    pub async fn start_with_ready(&self, model_ready: bool) -> Result<()> {
        if !model_ready {
            return Err(anyhow!("embedding model is not verified; download or import the model first"));
        }
        let current_status = self.status_name();
        if current_status == "running" {
            return Ok(());
        }
        if current_status == "pausing" {
            return Err(anyhow!("auto crawl is still pausing"));
        }
        // Await any lingering tasks from a prior run (error state).
        let old_handles = {
            let mut inner = self.inner.lock().unwrap();
            std::mem::take(&mut inner.tasks)
        };
        if !old_handles.is_empty() {
            join_handles(old_handles).await;
        }
        repo::set_desired_state(&self.db, "running").await?;
        let token = CancellationToken::new();
        let this = self.clone();
        let this_crawl = self.clone();
        let this_embed = self.clone();
        let this_bootstrap = self.clone();
        let token_crawl = token.clone();
        let token_embed = token.clone();
        let token_bootstrap = token.clone();
        let mut inner = self.inner.lock().unwrap();
        inner.desired_state = "running".into();
        inner.status = "running".into();
        inner.run_id += 1;
        inner.cancel = Some(token.clone());
        inner.last_error = None;
        inner.embed_errors = 0;
        if inner.started_at.is_none() { inner.started_at = Some(now_f64()); }
        let crawl_handle = tokio::spawn(async move { this_crawl.crawl_loop(token_crawl).await; });
        let embed_handle = tokio::spawn(async move { this_embed.embed_loop(token_embed).await; });
        let bootstrap_handle = tokio::spawn(async move { this_bootstrap.bootstrap_loop(token_bootstrap).await; });
        inner.tasks = vec![crawl_handle, embed_handle, bootstrap_handle];
        let _ = this;
        Ok(())
    }

    pub async fn pause(&self) -> Result<Value> {
        let (token, handles, previous) = {
            let mut inner = self.inner.lock().unwrap();
            let previous = inner.status.clone();
            if previous == "idle" {
                inner.desired_state = "paused".into();
                (None, Vec::new(), previous)
            } else {
                if inner.status == "running" || inner.status == "paused" || inner.status == "error" {
                    inner.status = if previous == "paused" { "paused".into() } else { "pausing".into() };
                }
                inner.desired_state = "paused".into();
                let token = inner.cancel.clone();
                let handles = std::mem::take(&mut inner.tasks);
                inner.cancel = None;
                (token, handles, previous)
            }
        };
        if previous != "idle" {
            repo::set_desired_state(&self.db, "paused").await?;
        }
        if let Some(t) = &token { t.cancel(); }
        join_handles(handles).await;
        let _ = repo::frontier_release_all_leased(&self.db).await;
        let _ = repo::requeue_unembedded(&self.db).await;
        {
            let mut inner = self.inner.lock().unwrap();
            if previous != "idle" {
                inner.status = "paused".into();
                inner.cancel = None;
                inner.tasks.clear();
            }
        }
        Ok(self.snapshot().await)
    }

    async fn fatal_error(&self, token: &CancellationToken, message: String) {
        if token.is_cancelled() { return; }
        let should_mark = {
            let mut inner = self.inner.lock().unwrap();
            if inner.status == "pausing" || inner.status == "paused" || inner.status == "idle" {
                false
            } else {
                inner.status = "error".into();
                inner.last_error = Some(message.clone());
                inner.desired_state = "paused".into();
                true
            }
        };
        if should_mark {
            let _ = repo::set_desired_state(&self.db, "paused").await;
            token.cancel();
        }
    }

    async fn crawl_loop(&self, token: CancellationToken) {
        let result = scheduler::crawl(
            &self.settings,
            &self.db,
            &self.store,
            &self.embedder,
            &self.router,
            None,
            true,
            Duration::from_millis(1000),
            Some(self.progress.clone()),
            Some(token.clone()),
        ).await;
        if token.is_cancelled() {
            if let Err(err) = result {
                let msg = err.to_string();
                if !msg.to_lowercase().contains("cancelled") {
                    let mut inner = self.inner.lock().unwrap();
                    if inner.status == "running" {
                        inner.last_error = Some(format!("crawl: {msg}"));
                    }
                }
            }
            return;
        }
        match result {
            Ok(_) => {
                let mut inner = self.inner.lock().unwrap();
                if inner.status == "running" {
                    inner.last_error = Some("crawl loop exited unexpectedly".into());
                }
            }
            Err(err) => {
                self.fatal_error(&token, format!("crawl: {err}")).await;
            }
        }
    }

    async fn embed_loop(&self, token: CancellationToken) {
        let mut consecutive_errors = 0u32;
        loop {
            if token.is_cancelled() { break; }
            match embed_worker::drain_once(&self.settings, &self.db, &self.store, &self.embedder, 64, Some(&token)).await {
                Ok(result) => {
                    consecutive_errors = 0;
                    let embedded = result.get("embedded").and_then(|v| v.as_i64()).unwrap_or(0);
                    let skipped = result.get("skipped").and_then(|v| v.as_i64()).unwrap_or(0);
                    let claimed = result.get("claimed").and_then(|v| v.as_i64()).unwrap_or(0);
                    if embedded > 0 || skipped > 0 {
                        let mut inner = self.inner.lock().unwrap();
                        inner.embeddings += embedded + skipped;
                    }
                    if claimed == 0 {
                        tokio::select! {
                            _ = token.cancelled() => break,
                            _ = tokio::time::sleep(Duration::from_millis(800)) => {}
                        }
                    }
                }
                Err(err) => {
                    if token.is_cancelled() || err.to_string().to_lowercase().contains("cancelled") {
                        break;
                    }
                    consecutive_errors += 1;
                    {
                        let mut inner = self.inner.lock().unwrap();
                        inner.embed_errors += 1;
                        inner.last_error = Some(format!("embed: {err}"));
                    }
                    if consecutive_errors >= 3 {
                        self.fatal_error(&token, format!("embed: {err}")).await;
                        break;
                    }
                    tokio::select! {
                        _ = token.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    }
                }
            }
        }
    }

    async fn bootstrap_loop(&self, token: CancellationToken) {
        loop {
            if token.is_cancelled() { break; }
            let pending = repo::list_pending_seeds(&self.db).await.unwrap_or_default();
            if pending.is_empty() {
                tokio::select! {
                    _ = token.cancelled() => break,
                    _ = self.notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(1000)) => {}
                }
                continue;
            }
            for seed_id in pending {
                if token.is_cancelled() { break; }
                match self.bootstrap_pending_seed(&seed_id).await {
                    Ok(_) => {}
                    Err(err) => {
                        if token.is_cancelled() { break; }
                        {
                            let mut inner = self.inner.lock().unwrap();
                            inner.last_error = Some(format!("bootstrap {seed_id}: {err}"));
                        }
                        tokio::select! {
                            _ = token.cancelled() => break,
                            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                        }
                    }
                }
            }
        }
    }

    pub async fn snapshot(&self) -> Value {
        let (status, desired_state, run_id, embeddings, embed_errors, started_at, last_error, setup_complete) = {
            let inner = self.inner.lock().unwrap();
            (inner.status.clone(), inner.desired_state.clone(), inner.run_id, inner.embeddings,
             inner.embed_errors, inner.started_at, inner.last_error.clone(), inner.setup_complete)
        };
        let progress = self.progress.read().await.clone();
        let frontier_stats = repo::frontier_stats(&self.db).await.unwrap_or_else(|_| json!({}));
        let frontier_pending = frontier_stats.get("pending").and_then(|v| v.as_i64()).unwrap_or(0);
        let frontier_leased = frontier_stats.get("by_status").and_then(|v| v.get("leased")).and_then(|v| v.as_i64()).unwrap_or(0);
        let embed_queue = self.db.fetchval_i64("SELECT count(*) FROM embed_queue", []).unwrap_or(0);
        let pending_seeds = repo::list_pending_seeds(&self.db).await.unwrap_or_default();
        let pages = progress.get("pages").and_then(|v| v.as_i64()).unwrap_or(0);
        let indexed = progress.get("indexed").and_then(|v| v.as_i64()).unwrap_or(0);
        let admitted = progress.get("admitted").and_then(|v| v.as_i64()).unwrap_or(0);
        let rejected = progress.get("rejected").and_then(|v| v.as_i64()).unwrap_or(0);
        let crawl_errors = progress.get("errors").and_then(|v| v.as_i64()).unwrap_or(0);
        let ppm = progress.get("pages_per_minute").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let elapsed_s = progress.get("elapsed_s").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let eta_s = progress.get("eta_s").cloned().unwrap_or(Value::Null);
        let eta_basis = progress.get("eta_basis").cloned().unwrap_or(Value::Null);
        let session_elapsed = started_at.map(|t| (now_f64() - t).max(0.0)).unwrap_or(0.0);
        json!({
            "status": status,
            "desired_state": desired_state,
            "setup_complete": setup_complete,
            "run_id": run_id,
            "pages_crawled": pages,
            "videos_indexed": indexed,
            "admitted": admitted,
            "rejected": rejected,
            "errors": crawl_errors + embed_errors,
            "frontier_pending": frontier_pending,
            "frontier_leased": frontier_leased,
            "embed_queue": embed_queue,
            "embeddings_completed": embeddings,
            "pages_per_minute": ppm,
            "elapsed_s": elapsed_s,
            "session_elapsed_s": (session_elapsed * 10.0).round() / 10.0,
            "eta_s": eta_s,
            "eta_basis": eta_basis,
            "started_at": started_at.map(iso_secs),
            "last_error": last_error,
            "pending_seeds": pending_seeds,
            "embed_high_water": self.settings.embed_queue_high_water,
            "indefinite": true,
            "target_pages": Value::Null,
            "progress": progress,
        })
    }
}
