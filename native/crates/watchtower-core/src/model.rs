use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::config::ModelStatus;

pub const HF_BASE: &str = "https://huggingface.co/onnx-community/gte-multilingual-base/resolve/main";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelFile {
    pub rel_path: String,
    pub size: u64,
    pub sha256: String,
}

pub fn manifest() -> Vec<ModelFile> {
    vec![
        ModelFile { rel_path: "onnx/model_int8.onnx".into(), size: 340_318_797, sha256: "ab2bd164ebd8ca9003dc49a981b611e849b5d326f504c8873ba76e07fa6c0082".into() },
        ModelFile { rel_path: "tokenizer.json".into(), size: 17_082_734, sha256: "3a56def25aa40facc030ea8b0b87f3688e4b3c39eb8b45d5702b3a1300fe2a20".into() },
        ModelFile { rel_path: "config.json".into(), size: 1_648, sha256: "6ef2538d4286a7cd18d05225f659d8a1bceca7adb01c186868e53dbd4f822e17".into() },
        ModelFile { rel_path: "tokenizer_config.json".into(), size: 1_149, sha256: "24cebbf2ef20fc317256e03e52ac7b2ca326586f946a8427ecac036332bf0933".into() },
        ModelFile { rel_path: "special_tokens_map.json".into(), size: 964, sha256: "8c785abebea9ae3257b61681b4e6fd8365ceafde980c21970d001e834cf10835".into() },
    ]
}

pub fn total_bytes() -> u64 {
    total_bytes_for(&manifest())
}

fn total_bytes_for(files: &[ModelFile]) -> u64 {
    files.iter().map(|f| f.size).sum()
}

pub fn sha256_file(path: &Path) -> Result<(String, u64)> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 { break; }
        size += n as u64;
        hasher.update(&buf[..n]);
    }
    Ok((hex::encode(hasher.finalize()), size))
}

#[derive(Serialize, Deserialize)]
struct MarkerFile {
    rel_path: String,
    size: u64,
    sha256: String,
    mtime_ns: u128,
}
#[derive(Serialize, Deserialize)]
struct Marker {
    verified_at: i64,
    files: Vec<MarkerFile>,
}

fn mtime_ns(meta: &std::fs::Metadata) -> u128 {
    meta.modified().ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn check_dir_sync(dir: &Path) -> (bool, Option<String>, bool, Option<i64>) {
    let files = manifest();
    check_dir_for(dir, &files)
}

fn check_dir_for(dir: &Path, files: &[ModelFile]) -> (bool, Option<String>, bool, Option<i64>) {
    // returns (ready, error, has_marker, verified_at)
    if !dir.is_dir() {
        return (false, None, false, None);
    }
    let marker_path = dir.join(".verified.json");
    let marker: Option<Marker> = std::fs::read(&marker_path).ok()
        .and_then(|bytes| serde_json::from_slice::<Marker>(&bytes).ok());
    if let Some(m) = &marker {
        let mut matches = m.files.len() == files.len();
        if matches {
            for f in files {
                let Some(mf) = m.files.iter().find(|x| x.rel_path == f.rel_path) else { matches = false; break; };
                if mf.sha256 != f.sha256 || mf.size != f.size { matches = false; break; }
                let path = dir.join(&f.rel_path);
                match std::fs::metadata(&path) {
                    Ok(meta) if meta.len() == f.size && mtime_ns(&meta) == mf.mtime_ns => {}
                    _ => { matches = false; break; }
                }
            }
        }
        if matches {
            return (true, None, true, Some(m.verified_at));
        }
    }
    // Full hash verification.
    let mut marker_files = Vec::new();
    for f in files {
        let path = dir.join(&f.rel_path);
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => return (false, None, false, None),
        };
        if meta.len() != f.size {
            return (false, Some(format!("size mismatch for {}", f.rel_path)), false, None);
        }
        match sha256_file(&path) {
            Ok((hash, _)) if hash == f.sha256 => {
                marker_files.push(MarkerFile {
                    rel_path: f.rel_path.clone(), size: f.size, sha256: hash, mtime_ns: mtime_ns(&meta),
                });
            }
            Ok((hash, _)) => {
                return (false, Some(format!("sha256 mismatch for {}: got {hash}", f.rel_path)), false, None);
            }
            Err(err) => return (false, Some(format!("cannot read {}: {err}", f.rel_path)), false, None),
        }
    }
    let now = crate::storage::now_ts();
    let marker = Marker { verified_at: now, files: marker_files };
    if let Ok(bytes) = serde_json::to_vec_pretty(&marker) {
        let tmp = dir.join(format!(".verified.json.tmp-{}", std::process::id()));
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &marker_path);
        }
    }
    (true, None, true, Some(now))
}

pub fn verify_dir(dir: &Path) -> (bool, Option<String>) {
    let (ready, err, _, _) = check_dir_sync(dir);
    (ready, err)
}

fn files_present_for(dir: &Path, files: &[ModelFile]) -> bool {
    files.iter().all(|f| dir.join(&f.rel_path).is_file())
}

pub fn files_present_dir(dir: &Path) -> bool {
    files_present_for(dir, &manifest())
}

fn partial_bytes_for(dir: &Path, files: &[ModelFile]) -> u64 {
    let mut total = 0u64;
    for f in files {
        let target = dir.join(&f.rel_path);
        let part = part_path(&target);
        if let Ok(meta) = std::fs::metadata(&target) {
            if meta.len() == f.size {
                total += meta.len();
                continue;
            }
        }
        if let Ok(meta) = std::fs::metadata(&part) {
            total += meta.len().min(f.size);
        }
    }
    total.min(total_bytes_for(files))
}

pub fn partial_bytes(dir: &Path) -> u64 {
    partial_bytes_for(dir, &manifest())
}

fn part_path(target: &Path) -> PathBuf {
    let mut os = target.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

fn base_status_for(model_dir: &Path, files: &[ModelFile]) -> ModelStatus {
    ModelStatus {
        state: "missing".into(),
        ready: false,
        root: model_dir.to_string_lossy().to_string(),
        downloaded_bytes: partial_bytes_for(model_dir, files),
        total_bytes: total_bytes_for(files),
        percent: 0.0,
        speed_bps: 0.0,
        eta_s: None,
        current_file: None,
        error: None,
        verified_at: None,
    }
}

pub struct ModelManager {
    pub model_dir: PathBuf,
    manifest: Vec<ModelFile>,
    base_urls: Vec<String>,
    status: Arc<RwLock<ModelStatus>>,
    cancel: Arc<StdMutex<Option<CancellationToken>>>,
    task: Arc<StdMutex<Option<tokio::task::JoinHandle<()>>>>,
    progress: Arc<AtomicU64>,
}

impl ModelManager {
    pub fn new(model_dir: PathBuf, mirror_bases: Vec<String>) -> Self {
        Self::with_manifest(model_dir, mirror_bases, manifest())
    }

    /// Construct a manager for an explicit file manifest. Production always
    /// uses the pinned manifest; tests use tiny files so resumable transfer,
    /// mirror fallback, hashing and import logic can run against a local HTTP
    /// server without downloading 357 MB.
    pub fn with_manifest(model_dir: PathBuf, mirror_bases: Vec<String>, files: Vec<ModelFile>) -> Self {
        let mut bases: Vec<String> = mirror_bases.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if let Ok(extra) = std::env::var("WATCHTOWER_MODEL_MIRROR_URL") {
            let extra = extra.trim();
            if !extra.is_empty() && !bases.contains(&extra.to_string()) {
                bases.insert(0, extra.to_string());
            }
        }
        if !bases.iter().any(|b| b == HF_BASE) {
            bases.push(HF_BASE.to_string());
        }
        let initial = base_status_for(&model_dir, &files);
        let partial = initial.downloaded_bytes;
        Self {
            model_dir,
            manifest: files,
            base_urls: bases,
            status: Arc::new(RwLock::new(initial)),
            cancel: Arc::new(StdMutex::new(None)),
            task: Arc::new(StdMutex::new(None)),
            progress: Arc::new(AtomicU64::new(partial)),
        }
    }

    pub fn base_urls(&self) -> &[String] {
        &self.base_urls
    }

    pub async fn status(&self) -> ModelStatus {
        self.status.read().await.clone()
    }

    pub async fn refresh(&self) -> ModelStatus {
        let dir = self.model_dir.clone();
        let files = self.manifest.clone();
        let result = tokio::task::spawn_blocking(move || check_dir_for(&dir, &files)).await
            .unwrap_or((false, Some("verification task failed".into()), false, None));
        let downloaded = if result.0 {
            total_bytes_for(&self.manifest)
        } else {
            partial_bytes_for(&self.model_dir, &self.manifest)
        };
        self.progress.store(downloaded, Ordering::Relaxed);
        let mut st = self.status.write().await;
        let (ready, err, _, verified_at) = result;
        st.total_bytes = total_bytes_for(&self.manifest);
        if ready {
            st.state = "ready".into();
            st.ready = true;
            st.error = None;
            st.verified_at = verified_at;
            st.downloaded_bytes = st.total_bytes;
            st.percent = 100.0;
            st.speed_bps = 0.0;
            st.eta_s = Some(0.0);
            st.current_file = None;
        } else {
            st.ready = false;
            st.verified_at = None;
            st.downloaded_bytes = downloaded;
            st.percent = if st.total_bytes > 0 { (st.downloaded_bytes as f64 / st.total_bytes as f64 * 1000.0).round() / 10.0 } else { 0.0 };
            st.speed_bps = 0.0;
            st.eta_s = None;
            if let Some(e) = err {
                st.state = "error".into();
                st.error = Some(e);
            } else if st.state != "downloading" && st.state != "verifying" && st.state != "error" && st.state != "offline" {
                st.state = if files_present_for(&self.model_dir, &self.manifest) { "error".into() } else { "missing".into() };
            }
        }
        st.clone()
    }

    pub fn is_ready_sync(&self) -> bool {
        self.status.try_read().map(|s| s.ready).unwrap_or(false)
    }

    fn urls_for(&self, file: &str) -> Vec<String> {
        self.base_urls.iter().map(|base| {
            if base.contains("{file}") { base.replace("{file}", file) } else { format!("{}/{}", base.trim_end_matches('/'), file) }
        }).collect()
    }

    pub fn start_download(self: &Arc<Self>) -> ModelStatus {
        {
            let guard = self.cancel.lock().unwrap();
            if let Some(token) = guard.as_ref() {
                if !token.is_cancelled() {
                    if let Some(h) = self.task.lock().unwrap().as_ref() {
                        if !h.is_finished() {
                            return self.status.try_read().map(|s| s.clone()).unwrap_or_else(|_| base_status_for(&self.model_dir, &self.manifest));
                        }
                    }
                }
            }
        }
        let partial = partial_bytes_for(&self.model_dir, &self.manifest);
        self.progress.store(partial, Ordering::Relaxed);
        if let Ok(mut st) = self.status.try_write() {
            if !st.ready {
                st.state = "downloading".into();
                st.downloaded_bytes = partial;
                st.total_bytes = total_bytes_for(&self.manifest);
                st.percent = if st.total_bytes > 0 { (partial as f64 / st.total_bytes as f64 * 1000.0).round() / 10.0 } else { 0.0 };
                st.error = None;
                st.speed_bps = 0.0;
                st.eta_s = None;
            }
        }
        let token = CancellationToken::new();
        *self.cancel.lock().unwrap() = Some(token.clone());
        let this = self.clone();
        let handle = tokio::spawn(async move {
            this.run_download(token).await;
        });
        *self.task.lock().unwrap() = Some(handle);
        self.status.try_read().map(|s| s.clone()).unwrap_or_else(|_| base_status_for(&self.model_dir, &self.manifest))
    }

    pub fn cancel_download(&self) {
        if let Some(token) = self.cancel.lock().unwrap().as_ref() {
            token.cancel();
        }
    }

    pub async fn cancel_and_wait(&self) {
        self.cancel_download();
        let handle = self.task.lock().unwrap().take();
        if let Some(h) = handle { let _ = h.await; }
    }

    async fn set_status(&self, f: impl FnOnce(&mut ModelStatus)) {
        let mut st = self.status.write().await;
        f(&mut st);
    }

    async fn run_download(self: Arc<Self>, cancel: CancellationToken) {
        {
            let mut st = self.status.write().await;
            st.state = "downloading".into();
            st.ready = false;
            st.error = None;
            st.speed_bps = 0.0;
            st.eta_s = None;
            st.downloaded_bytes = self.progress.load(Ordering::Relaxed);
        }
        let result = self.download_all(&cancel).await;
        match result {
            Ok(()) => {
                let status = self.refresh().await;
                if !status.ready {
                    let mut st = self.status.write().await;
                    st.state = "error".into();
                    st.error = Some("verification failed after download".into());
                }
            }
            Err(err) => {
                if cancel.is_cancelled() {
                    let mut st = self.status.write().await;
                    st.state = if files_present_for(&self.model_dir, &self.manifest) { "missing".into() } else { "missing".into() };
                    st.error = Some("download cancelled".into());
                    st.speed_bps = 0.0;
                    st.eta_s = None;
                    st.downloaded_bytes = partial_bytes_for(&self.model_dir, &self.manifest);
                } else {
                    let msg = err.to_string();
                    let lower = msg.to_lowercase();
                    let offline = lower.contains("error sending request") || lower.contains("connect") || lower.contains("dns") || lower.contains("network") || lower.contains("timed out");
                    let mut st = self.status.write().await;
                    st.state = if offline { "offline".into() } else { "error".into() };
                    st.error = Some(msg);
                    st.speed_bps = 0.0;
                    st.eta_s = None;
                    st.downloaded_bytes = partial_bytes_for(&self.model_dir, &self.manifest);
                }
            }
        }
    }

    async fn download_all(&self, cancel: &CancellationToken) -> Result<()> {
        std::fs::create_dir_all(&self.model_dir)?;
        let manifest_files = self.manifest.clone();
        let total = total_bytes_for(&manifest_files);
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::limited(10))
            .user_agent("Watchtower/0.3 (desktop model downloader)")
            .build()?;
        let mut done_bytes: u64 = 0;

        for file in manifest_files {
            if cancel.is_cancelled() { return Err(anyhow!("cancelled")); }
            let target = self.model_dir.join(&file.rel_path);
            if let Some(parent) = target.parent() { tokio::fs::create_dir_all(parent).await?; }
            // Skip already-correct files (full hash check).
            if target.is_file() {
                let ok = {
                    let target_clone = target.clone();
                    let expected = file.sha256.clone();
                    let size = file.size;
                    tokio::task::spawn_blocking(move || {
                        std::fs::metadata(&target_clone).map(|m| m.len() == size).unwrap_or(false)
                            && sha256_file(&target_clone).map(|(h, _)| h == expected).unwrap_or(false)
                    }).await.unwrap_or(false)
                };
                if ok {
                    done_bytes += file.size;
                    self.progress.store(done_bytes, Ordering::Relaxed);
                    self.set_status(|st| {
                        st.current_file = Some(file.rel_path.clone());
                        st.downloaded_bytes = done_bytes;
                        st.percent = (done_bytes as f64 / total as f64 * 1000.0).round() / 10.0;
                    }).await;
                    continue;
                }
            }
            let part = part_path(&target);
            let mut last_err: Option<String> = None;
            let urls = self.urls_for(&file.rel_path);
            let mut completed = false;
            for url in urls {
                if cancel.is_cancelled() { return Err(anyhow!("cancelled")); }
                // Bytes written from a failing mirror are not trusted as a
                // resume prefix for another mirror. A pre-existing `.part`
                // (from an interrupted run or cancellation) still resumes on
                // the first mirror because nothing was written here yet.
                let mut wrote_from_this_url = false;
                for attempt in 0..3 {
                    if cancel.is_cancelled() { return Err(anyhow!("cancelled")); }
                    let mut existing = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
                    if existing > file.size {
                        let _ = tokio::fs::remove_file(&part).await;
                        existing = 0;
                    }
                    if existing == file.size && existing > 0 {
                        let verify_part = { let p = part.clone(); let expected = file.sha256.clone(); let p2 = p.clone(); tokio::task::spawn_blocking(move || sha256_file(&p2).map(|(h, _)| h == expected).unwrap_or(false)).await.unwrap_or(false) };
                        if verify_part {
                            if target.exists() { let _ = tokio::fs::remove_file(&target).await; }
                            tokio::fs::rename(&part, &target).await?;
                            completed = true;
                            break;
                        }
                        let _ = tokio::fs::remove_file(&part).await;
                        existing = 0;
                    }
                    let started_at = Instant::now();
                    let mut req = client.get(&url);
                    if existing > 0 {
                        req = req.header(reqwest::header::RANGE, format!("bytes={}-", existing));
                    }
                    let response = match req.send().await {
                        Ok(r) => r,
                        Err(err) => {
                            last_err = Some(format!("{url}: {err}"));
                            if attempt < 2 { tokio::time::sleep(Duration::from_millis(400 * (attempt + 1))).await; }
                            continue;
                        }
                    };
                    let status = response.status();
                    if status.as_u16() == 416 && existing == file.size {
                        continue;
                    }
                    if !status.is_success() {
                        last_err = Some(format!("{url}: HTTP {}", status.as_u16()));
                        if status.as_u16() == 404 || status.as_u16() == 403 { break; }
                        if attempt < 2 { tokio::time::sleep(Duration::from_millis(400 * (attempt + 1))).await; }
                        continue;
                    }
                    let append = existing > 0 && status.as_u16() == 206;
                    let mut current = if append { existing } else { 0 };
                    if !append && part.exists() {
                        let _ = tokio::fs::remove_file(&part).await;
                    }
                    let mut out = tokio::fs::OpenOptions::new()
                        .create(true).write(true).append(append).truncate(!append)
                        .open(&part).await?;
                    wrote_from_this_url = true;
                    let mut stream = response.bytes_stream();
                    let mut stream_err: Option<String> = None;
                    let mut last_emit = Instant::now();
                    let base_done = done_bytes;
                    loop {
                        if cancel.is_cancelled() {
                            let _ = out.flush().await;
                            return Err(anyhow!("cancelled"));
                        }
                        match stream.next().await {
                            Some(Ok(chunk)) => {
                                out.write_all(&chunk).await?;
                                current += chunk.len() as u64;
                                let downloaded = base_done + current.min(file.size);
                                self.progress.store(downloaded, Ordering::Relaxed);
                                if last_emit.elapsed() >= Duration::from_millis(200) {
                                    last_emit = Instant::now();
                                    let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
                                    let speed = (current.saturating_sub(if append { existing } else { 0 }) as f64) / elapsed;
                                    let remaining = total.saturating_sub(downloaded) as f64;
                                    let eta = if speed > 1.0 { Some(remaining / speed) } else { None };
                                    self.set_status(|st| {
                                        st.current_file = Some(file.rel_path.clone());
                                        st.downloaded_bytes = downloaded;
                                        st.percent = (downloaded as f64 / total as f64 * 1000.0).round() / 10.0;
                                        st.speed_bps = (speed * 10.0).round() / 10.0;
                                        st.eta_s = eta;
                                    }).await;
                                    // cooperative cancellation also checked at chunks
                                }
                            }
                            Some(Err(err)) => { stream_err = Some(err.to_string()); break; }
                            None => break,
                        }
                    }
                    let _ = out.flush().await;
                    drop(out);
                    if let Some(err) = stream_err {
                        last_err = Some(format!("{url}: {err}"));
                        if attempt < 2 { tokio::time::sleep(Duration::from_millis(400 * (attempt + 1))).await; }
                        continue;
                    }
                    if current != file.size {
                        last_err = Some(format!("{url}: incomplete file ({current}/{} bytes)", file.size));
                        continue;
                    }
                    let verify_part = { let p = part.clone(); let expected = file.sha256.clone(); tokio::task::spawn_blocking(move || sha256_file(&p).map(|(h, _)| h == expected).unwrap_or(false)).await.unwrap_or(false) };
                    if !verify_part {
                        last_err = Some(format!("{url}: sha256 mismatch"));
                        let _ = tokio::fs::remove_file(&part).await;
                        break; // try next mirror
                    }
                    if target.exists() {
                        tokio::fs::remove_file(&target).await.ok();
                    }
                    tokio::fs::rename(&part, &target).await.with_context(|| format!("rename {} -> {}", part.display(), target.display()))?;
                    done_bytes += file.size;
                    self.progress.store(done_bytes, Ordering::Relaxed);
                    completed = true;
                    break;
                }
                if completed { break; }
                if wrote_from_this_url {
                    let _ = tokio::fs::remove_file(&part).await;
                }
            }
            if !completed {
                return Err(anyhow!("download failed for {}: {}", file.rel_path, last_err.unwrap_or_else(|| "all mirrors failed".into())));
            }
        }

        self.set_status(|st| {
            st.state = "verifying".into();
            st.current_file = None;
            st.downloaded_bytes = total;
            st.percent = 100.0;
            st.speed_bps = 0.0;
            st.eta_s = None;
        }).await;
        Ok(())
    }

    pub async fn import_local(self: &Arc<Self>, source: &Path) -> Result<ModelStatus> {
        let source = source.to_path_buf();
        let model_dir = self.model_dir.clone();
        let source_clone = source.clone();
        let files = self.manifest.clone();
        let verify_files = files.clone();
        let verify = tokio::task::spawn_blocking(move || check_dir_for(&source_clone, &verify_files)).await?;
        if !verify.0 {
            return Err(anyhow!("local model folder failed verification: {}", verify.1.unwrap_or_else(|| "missing files".into())));
        }
        if source != model_dir {
            let parent = model_dir.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
            tokio::fs::create_dir_all(&parent).await?;
            let staging = parent.join(format!(".watchtower-model-import-{}", uuid::Uuid::new_v4()));
            let copy_result: Result<()> = async {
                for file in &files {
                    let src = source.join(&file.rel_path);
                    let dst = staging.join(&file.rel_path);
                    if let Some(p) = dst.parent() { tokio::fs::create_dir_all(p).await?; }
                    tokio::fs::copy(&src, &dst).await?;
                }
                let staging_clone = staging.clone();
                let staging_files = files.clone();
                let v = tokio::task::spawn_blocking(move || check_dir_for(&staging_clone, &staging_files)).await?;
                if !v.0 { return Err(anyhow!("staged import failed verification: {}", v.1.unwrap_or_default())); }
                Ok(())
            }.await;
            if let Err(err) = copy_result {
                let _ = tokio::fs::remove_dir_all(&staging).await;
                return Err(err);
            }
            let backup = parent.join(format!(".watchtower-model-old-{}", uuid::Uuid::new_v4()));
            let had_existing = model_dir.exists();
            if had_existing {
                tokio::fs::rename(&model_dir, &backup).await.with_context(|| "move existing model aside")?;
            }
            if let Err(err) = tokio::fs::rename(&staging, &model_dir).await {
                if had_existing { let _ = tokio::fs::rename(&backup, &model_dir).await; }
                let _ = tokio::fs::remove_dir_all(&staging).await;
                return Err(anyhow!("install imported model: {err}"));
            }
            if had_existing { let _ = tokio::fs::remove_dir_all(&backup).await; }
        }
        let status = self.refresh().await;
        if status.ready { Ok(status) } else { Err(anyhow!("imported model failed verification: {}", status.error.unwrap_or_default())) }
    }

    pub async fn wait_for_task(&self) {
        let handle = self.task.lock().unwrap().take();
        if let Some(h) = handle { let _ = h.await; }
    }
}


pub fn status_json(st: &ModelStatus) -> Value {
    serde_json::to_value(st).unwrap_or_else(|_| json!({}))
}
