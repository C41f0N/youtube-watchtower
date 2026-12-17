use anyhow::{anyhow, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub type Progress = Arc<RwLock<Value>>;

fn iso_secs(ts: f64) -> String {
    let secs = ts.trunc() as i64;
    let nanos = ((ts.fract().abs()) * 1_000_000_000.0) as u32;
    DateTime::<Utc>::from_timestamp(secs, nanos.min(999_999_999))
        .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap())
        .to_rfc3339_opts(SecondsFormat::Micros, false)
}

#[derive(Clone)]
pub struct JobData {
    name: String,
    status: String,
    params: Value,
    progress: Progress,
    result: Option<Value>,
    error: Option<String>,
    started_at: f64,
    finished_at: Option<f64>,
}

impl JobData {
    fn as_json(&self) -> Value {
        let elapsed = self.finished_at.unwrap_or_else(now_f64) - self.started_at;
        let progress = self.progress.try_read().map(|p| p.clone()).unwrap_or_else(|_| json!({}));
        json!({
            "name": self.name,
            "status": self.status,
            "params": self.params,
            "progress": progress,
            "result": self.result,
            "error": self.error,
            "started_at": iso_secs(self.started_at),
            "finished_at": self.finished_at.map(iso_secs),
            "elapsed_s": (elapsed * 10.0).round() / 10.0,
        })
    }
}

struct ActiveJob {
    data: JobData,
    token: CancellationToken,
}

#[derive(Default)]
struct Inner {
    active: HashMap<String, ActiveJob>,
    last: HashMap<String, JobData>,
    handles: HashMap<String, JoinHandle<()>>,
}

#[derive(Clone, Default)]
pub struct JobRunner {
    inner: Arc<Mutex<Inner>>,
}

fn now_f64() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

impl JobRunner {
    pub fn new() -> Self {
        Self { inner: Arc::new(Mutex::new(Inner::default())) }
    }

    pub fn is_running(&self, name: &str) -> bool {
        self.inner.lock().unwrap().active.contains_key(name)
    }

    pub fn any_running(&self) -> bool {
        !self.inner.lock().unwrap().active.is_empty()
    }

    pub fn running_names(&self) -> Vec<String> {
        self.inner.lock().unwrap().active.keys().cloned().collect()
    }

    pub fn start<F, Fut>(&self, name: &str, params: Value, run: F) -> Result<JobData>
    where
        F: FnOnce(CancellationToken, Progress) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
    {
        let mut inner = self.inner.lock().unwrap();
        if inner.active.contains_key(name) {
            return Err(anyhow!("job already running: {name}"));
        }
        let token = CancellationToken::new();
        let progress: Progress = Arc::new(RwLock::new(json!({})));
        let data = JobData {
            name: name.to_string(),
            status: "running".into(),
            params,
            progress: progress.clone(),
            result: None,
            error: None,
            started_at: now_f64(),
            finished_at: None,
        };
        inner.active.insert(name.to_string(), ActiveJob { data: data.clone(), token: token.clone() });
        let inner_arc = self.inner.clone();
        let name_owned = name.to_string();
        let token_task = token.clone();
        let handle = tokio::spawn(async move {
            let outcome = run(token_task.clone(), progress).await;
            let mut inner = inner_arc.lock().unwrap();
            if let Some(active) = inner.active.remove(&name_owned) {
                let mut finished = active.data;
                finished.finished_at = Some(now_f64());
                match outcome {
                    Ok(value) => {
                        if token_task.is_cancelled() {
                            finished.status = "cancelled".into();
                            finished.result = None;
                        } else {
                            finished.status = "done".into();
                            finished.result = Some(value);
                        }
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        if token_task.is_cancelled() || msg.to_lowercase().contains("cancelled") {
                            finished.status = "cancelled".into();
                            finished.error = None;
                        } else {
                            finished.status = "error".into();
                            finished.error = Some(err.to_string());
                        }
                    }
                }
                inner.last.insert(name_owned, finished);
            }
        });
        inner.handles.insert(name.to_string(), handle);
        Ok(data)
    }

    pub fn snapshot(&self) -> Value {
        let inner = self.inner.lock().unwrap();
        let mut active: Vec<&JobData> = inner.active.values().map(|a| &a.data).collect();
        active.sort_by(|a, b| a.started_at.partial_cmp(&b.started_at).unwrap_or(std::cmp::Ordering::Equal));
        let active_json: Vec<Value> = active.iter().map(|j| j.as_json()).collect();
        let current = active.last().map(|j| j.as_json());
        let last = inner.last.values().max_by(|a, b| {
            (a.finished_at.unwrap_or(a.started_at)).partial_cmp(&(b.finished_at.unwrap_or(b.started_at))).unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut names: Vec<String> = Vec::new();
        for k in inner.active.keys() { if !names.contains(k) { names.push(k.clone()); } }
        for k in inner.last.keys() { if !names.contains(k) { names.push(k.clone()); } }
        let mut jobs = Map::new();
        for name in names {
            let running = inner.active.get(&name).map(|a| a.data.as_json()).unwrap_or(Value::Null);
            let previous = inner.last.get(&name).map(|d| d.as_json()).unwrap_or(Value::Null);
            jobs.insert(name, json!({"running": running, "last": previous}));
        }
        json!({
            "busy": !inner.active.is_empty(),
            "active": active_json,
            "current": current,
            "last": last.map(|j| j.as_json()),
            "jobs": jobs,
        })
    }

    pub async fn cancel(&self, name: Option<&str>) -> bool {
        let mut tokens = Vec::new();
        let mut handles = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap();
            let names: Vec<String> = match name {
                Some(n) => {
                    if inner.active.contains_key(n) { vec![n.to_string()] } else { Vec::new() }
                }
                None => inner.active.keys().cloned().collect(),
            };
            for n in names {
                if let Some(active) = inner.active.get(&n) {
                    active.token.cancel();
                    tokens.push(active.token.clone());
                }
                if let Some(h) = inner.handles.remove(&n) {
                    handles.push(h);
                }
            }
        }
        let cancelled = !tokens.is_empty();
        for h in handles {
            let _ = h.await;
        }
        cancelled
    }

    pub async fn cancel_if_running(&self, name: &str) -> bool {
        self.cancel(Some(name)).await
    }
}
