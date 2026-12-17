use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::db::Database;
use crate::extractors::Expander;
use crate::repo;
use crate::vectors::VectorStore;

struct State {
    queue: VecDeque<String>,
    inflight: HashSet<String>,
    failed_until: HashMap<String, Instant>,
    filled: u64,
    failed: u64,
    fetched: u64,
}

pub struct DateFiller {
    db: Database,
    store: Arc<VectorStore>,
    router: Arc<dyn Expander>,
    negative_ttl_s: f64,
    queue_max: usize,
    state: Arc<StdMutex<State>>,
    notify: Arc<Notify>,
    cancel: CancellationToken,
    handle: StdMutex<Option<tokio::task::JoinHandle<()>>>,
}

impl DateFiller {
    pub fn new(db: Database, store: Arc<VectorStore>, router: Arc<dyn Expander>, negative_ttl_s: f64, queue_max: usize) -> Self {
        Self {
            db, store, router, negative_ttl_s, queue_max,
            state: Arc::new(StdMutex::new(State {
                queue: VecDeque::new(), inflight: HashSet::new(), failed_until: HashMap::new(),
                filled: 0, failed: 0, fetched: 0,
            })),
            notify: Arc::new(Notify::new()),
            cancel: CancellationToken::new(),
            handle: StdMutex::new(None),
        }
    }

    pub fn start(self: &Arc<Self>) {
        let mut guard = self.handle.lock().unwrap();
        if guard.as_ref().map(|h| !h.is_finished()).unwrap_or(false) { return; }
        let this = self.clone();
        *guard = Some(tokio::spawn(async move { this.worker().await; }));
    }

    pub async fn close(&self) {
        self.cancel.cancel();
        self.notify.notify_waiters();
        let handle = self.handle.lock().unwrap().take();
        if let Some(h) = handle { let _ = h.await; }
    }

    pub fn enqueue(&self, video_ids: &[String]) -> usize {
        let now = Instant::now();
        let mut st = self.state.lock().unwrap();
        let mut queued = 0usize;
        for id in video_ids {
            if id.is_empty() || st.inflight.contains(id) { continue; }
            if let Some(until) = st.failed_until.get(id) {
                if *until > now { continue; }
                st.failed_until.remove(id);
            }
            if st.queue.len() >= self.queue_max { break; }
            st.inflight.insert(id.clone());
            st.queue.push_back(id.clone());
            queued += 1;
        }
        drop(st);
        if queued > 0 { self.notify.notify_one(); }
        queued
    }

    pub fn stats(&self) -> Value {
        let st = self.state.lock().unwrap();
        json!({"filled": st.filled, "failed": st.failed, "fetched": st.fetched, "queued": st.queue.len()})
    }

    async fn worker(self: Arc<Self>) {
        loop {
            let next = {
                let mut st = self.state.lock().unwrap();
                st.queue.pop_front()
            };
            let Some(video_id) = next else {
                tokio::select! {
                    _ = self.cancel.cancelled() => break,
                    _ = self.notify.notified() => continue,
                }
            };
            let filled = self.fill_one(&video_id).await;
            {
                let mut st = self.state.lock().unwrap();
                st.inflight.remove(&video_id);
                if !filled { st.failed += 1; st.failed_until.insert(video_id.clone(), Instant::now() + Duration::from_secs_f64(self.negative_ttl_s)); }
                else { st.filled += 1; }
            }
        }
    }

    async fn fill_one(&self, video_id: &str) -> bool {
        {
            self.state.lock().unwrap().fetched += 1;
        }
        let expanded = match self.router.expand(video_id).await {
            Ok(v) => v,
            Err(_) => return false,
        };
        let Some(published_at) = expanded.published_at else { return false; };
        let ts = crate::storage::to_ts(Some(published_at)).unwrap_or(0);
        match repo::set_video_published_at_if_missing(&self.db, video_id, ts, expanded.published_approx).await {
            Ok(true) => {
                self.store.set_published(video_id, Some(ts));
                true
            }
            _ => false,
        }
    }
}
