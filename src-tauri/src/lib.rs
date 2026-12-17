//! Tauri desktop shell.
//!
//! The React frontend talks to this process through Tauri commands and
//! events. The legacy FastAPI server is no longer required for the desktop
//! app, but the command payloads intentionally mirror its `/api/*` shapes so
//! the UI can fall back to HTTP during development.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{Emitter, Manager, State};
use tokio_util::sync::CancellationToken;

use watchtower_core::auto::AutoSupervisor;
use watchtower_core::config::Settings;
use watchtower_core::db::Database;
use watchtower_core::date_fill::DateFiller;
use watchtower_core::embed_worker;
use watchtower_core::embedder::{make_embedder, Embedder};
use watchtower_core::extractors::{ExtractorRouter, SharedExpander};
use watchtower_core::graph::build_graph;
use watchtower_core::jobs::JobRunner;
use watchtower_core::model::{status_json, ModelManager};
use watchtower_core::refresh;
use watchtower_core::repo;
use watchtower_core::scheduler;
use watchtower_core::search::{SearchDebug, SearchEngine, SearchFilters};
use watchtower_core::title_text::build_indexed_text;
use watchtower_core::vectors::VectorStore;

struct AppState {
    settings: Settings,
    db: Database,
    store: Arc<VectorStore>,
    embedder: Arc<dyn Embedder>,
    router: Arc<ExtractorRouter>,
    search: SearchEngine,
    jobs: JobRunner,
    auto: AutoSupervisor,
    model: Arc<ModelManager>,
    date_filler: Arc<DateFiller>,
}

fn err<E: std::fmt::Display>(error: E) -> String {
    error.to_string()
}

// --- startup paths / ONNX Runtime ------------------------------------------

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn set_ort_env(path: &Path) {
    if std::env::var_os("ORT_DYLIB_PATH").is_none() {
        std::env::set_var("ORT_DYLIB_PATH", path);
    }
}

/// Find a CPU ONNX Runtime shared library without baking one into the source
/// tree. Release builds place the platform library in `resources/ort/` (or
/// next to the executable); development builds may use `WATCHTOWER_ORT_LIB`
/// or the Python virtualenv's library for parity testing.
fn configure_ort_library(resource_dir: Option<&Path>) {
    if let Some(path) = env_path("WATCHTOWER_ORT_LIB") {
        if path.is_file() {
            set_ort_env(&path);
            return;
        }
    }
    if let Some(path) = env_path("ORT_DYLIB_PATH") {
        if path.is_file() {
            return;
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in platform_ort_names() {
                candidates.push(dir.join(name));
                candidates.push(dir.join("ort").join(name));
                candidates.push(dir.join("resources").join("ort").join(name));
            }
        }
    }
    if let Some(dir) = resource_dir {
        for name in platform_ort_names() {
            candidates.push(dir.join(name));
            candidates.push(dir.join("ort").join(name));
            candidates.push(dir.join("resources").join("ort").join(name));
        }
    }
    // Development convenience: a fetched library in src-tauri/resources/ort
    // or the legacy Python venv (which ships a compatible CPU build).
    let project_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for name in platform_ort_names() {
        candidates.push(project_root.join("resources").join("ort").join(name));
    }
    let project_root = project_root.join("..");
    for rel in [
        ".venv/lib/python3.14/site-packages/onnxruntime/capi/libonnxruntime.so.1.32.0",
        ".venv/lib/python3.13/site-packages/onnxruntime/capi/libonnxruntime.so.1.32.0",
        ".venv/lib/python3.12/site-packages/onnxruntime/capi/libonnxruntime.so.1.32.0",
        ".venv/lib/python3.11/site-packages/onnxruntime/capi/libonnxruntime.so.1.32.0",
    ] {
        candidates.push(project_root.join(rel));
    }
    for path in candidates {
        if path.is_file() {
            set_ort_env(&path);
            return;
        }
    }
    for name in platform_ort_names() {
        if let Ok(path) = which(name) {
            set_ort_env(&path);
            return;
        }
    }
}

fn platform_ort_names() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &["onnxruntime.dll"]
    }
    #[cfg(target_os = "macos")]
    {
        &["libonnxruntime.dylib", "libonnxruntime.1.22.0.dylib"]
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        &[
            "libonnxruntime.so",
            "libonnxruntime.so.1",
            "libonnxruntime.so.1.22.0",
            "libonnxruntime.so.1.32.0",
        ]
    }
}

fn which(name: &str) -> Result<PathBuf, ()> {
    let Some(paths) = std::env::var_os("PATH") else {
        return Err(());
    };
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(())
}

fn app_data_dir(app: &tauri::AppHandle) -> PathBuf {
    if let Some(dir) = env_path("WATCHTOWER_DATA_DIR") {
        return dir;
    }
    // Use a stable product-named folder instead of the reverse-DNS bundle
    // identifier so data/model paths match the documented platform locations
    // and the legacy CLI's Linux path.
    let base = app
        .path()
        .data_dir()
        .unwrap_or_else(|_| PathBuf::from("data"));
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        base.join("Watchtower")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        base.join("watchtower")
    }
}

fn configure_settings(app: &tauri::AppHandle) -> Settings {
    let mut settings = Settings::from_env();
    let data_dir = app_data_dir(app);
    settings.data_dir = data_dir.clone();
    if env_path("WATCHTOWER_DB_PATH").is_none() {
        settings.db_path = data_dir.join("watchtower.db").to_string_lossy().to_string();
    }
    if env_path("WATCHTOWER_MODEL_DIR").is_none() {
        settings.model_dir = data_dir.join("models/gte-multilingual-base");
    }
    settings
}

// --- stats / health ---------------------------------------------------------

async fn stats_payload(state: &AppState) -> Result<Value, String> {
    let videos = repo::video_counts(&state.db).await.map_err(err)?;
    let edges = repo::edge_count(&state.db).await.map_err(err)?;
    let frontier = repo::frontier_stats(&state.db).await.map_err(err)?;
    let seeds = repo::list_seeds(&state.db).await.map_err(err)?;
    Ok(json!({
        "videos": videos,
        "edges": edges,
        "frontier": frontier,
        "index": state.store.stats().await,
        "seeds": seeds,
    }))
}

async fn health_payload(state: &AppState) -> Value {
    let settings = &state.settings;
    json!({
        "ok": true,
        "db": state.db.health().await,
        "index": state.store.stats().await,
        "settings": {
            "embed_provider": settings.embed_provider,
            "embed_model": settings.embed_model,
            "embed_dim": settings.embed_dim,
            "rerank_provider": settings.rerank_provider,
        },
    })
}

// --- request types ----------------------------------------------------------

#[derive(Debug, Deserialize)]
struct SearchRequest {
    q: String,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    lang: Option<String>,
    #[serde(default)]
    channel_id: Option<String>,
    #[serde(default)]
    after: Option<DateTime<Utc>>,
    #[serde(default)]
    before: Option<DateTime<Utc>>,
    #[serde(default)]
    min_duration: Option<i64>,
    #[serde(default)]
    hide_shorts: bool,
    #[serde(default)]
    debug: bool,
}

#[derive(Debug, Deserialize)]
struct CreateSeedRequest {
    kind: String,
    value: String,
    #[serde(default)]
    backfill_limit: Option<i64>,
    #[serde(default)]
    channel_only: bool,
}

#[derive(Debug, Deserialize)]
struct StartJobRequest {
    name: String,
    #[serde(default)]
    pages: Option<usize>,
    #[serde(default)]
    batches: Option<usize>,
    #[serde(default)]
    all: bool,
}

#[derive(Debug, Deserialize)]
struct FinishSetupRequest {
    #[serde(default)]
    start: bool,
}

// --- commands ---------------------------------------------------------------

#[tauri::command]
async fn search(state: State<'_, AppState>, request: SearchRequest) -> Result<Value, String> {
    let query = request.q.trim();
    if query.is_empty() {
        return Err("query must not be empty".into());
    }
    if query.chars().count() > 512 {
        return Err("query is too long".into());
    }
    let limit = request.limit.unwrap_or(20).clamp(1, 100);
    let filters = SearchFilters {
        lang: request.lang.clone(),
        channel_id: request.channel_id.clone(),
        after: request.after,
        before: request.before,
        min_duration: request.min_duration,
        hide_shorts: request.hide_shorts,
    };
    let mut debug = request.debug.then(SearchDebug::default);
    let hits = state
        .search
        .search(query, limit, &filters, debug.as_mut())
        .await
        .map_err(err)?;

    let missing: Vec<String> = hits
        .iter()
        .filter(|hit| hit.published_at.is_none())
        .map(|hit| hit.video_id.clone())
        .collect();
    if !missing.is_empty() {
        state.date_filler.enqueue(&missing);
    }

    let mut payload = json!({
        "query": query,
        "count": hits.len(),
        "results": hits,
    });
    if let Some(debug) = debug {
        payload["debug"] = serde_json::to_value(debug).map_err(err)?;
    }
    Ok(payload)
}

#[tauri::command]
async fn stats(state: State<'_, AppState>) -> Result<Value, String> {
    stats_payload(&state).await
}

#[tauri::command]
async fn health(state: State<'_, AppState>) -> Result<Value, String> {
    Ok(health_payload(&state).await)
}

#[tauri::command]
async fn extractor_health(state: State<'_, AppState>) -> Result<Value, String> {
    Ok(json!({"extractors": state.router.health_json()}))
}

#[tauri::command]
async fn get_video(state: State<'_, AppState>, video_id: String) -> Result<Value, String> {
    let Some(mut row) = repo::get_video(&state.db, &video_id).await.map_err(err)? else {
        return Err("video not found".into());
    };
    if row.get("published_at").and_then(|value| value.as_str()).is_none() {
        state.date_filler.enqueue(&[video_id]);
    }
    let text = build_indexed_text(
        row.get("title").and_then(|value| value.as_str()).unwrap_or_default(),
        row.get("description").and_then(|value| value.as_str()),
        row.get("channel_title").and_then(|value| value.as_str()),
        None,
    );
    row["indexed_text"] = json!(text.text);
    Ok(row)
}

#[tauri::command]
async fn create_seed(
    state: State<'_, AppState>,
    request: CreateSeedRequest,
) -> Result<Value, String> {
    let kind = request.kind.trim();
    let value = request.value.trim();
    if kind != "channel" && kind != "video" {
        return Err("unknown seed kind".into());
    }
    if value.is_empty() || value.chars().count() > 200 {
        return Err("seed value must be 1-200 characters".into());
    }
    if request.channel_only && kind != "channel" {
        return Err("channel_only is only valid for channel seeds".into());
    }
    let channel_only = kind == "channel" && request.channel_only;

    let existing = repo::find_active_seed(&state.db, kind, value, Some(channel_only))
        .await
        .map_err(err)?;
    let reused = existing.is_some();
    let seed_id = match existing {
        Some(id) => id,
        None => repo::create_seed(
            &state.db,
            kind,
            value,
            Some(repo::default_weights()),
            channel_only,
        )
        .await
        .map_err(err)?,
    };

    // Persist the seed immediately. While paused this marker defers the
    // network backfill until Resume; while running it is bootstrapped now.
    repo::add_pending_seed_with_limit(&state.db, &seed_id, request.backfill_limit)
        .await
        .map_err(err)?;
    let mut result = json!({
        "seed_id": seed_id,
        "kind": kind,
        "value": value,
        "channel_only": channel_only,
        "reused": reused,
        "admitted": 0,
        "indexed": 0,
        "pending_bootstrap": true,
        "backfill_limit": request.backfill_limit,
    });

    if state.auto.is_active() {
        state.auto.notify_bootstrap();
        match state.auto.bootstrap_pending_seed(&seed_id).await {
            Ok(Some(value)) => {
                result["admitted"] = value.get("admitted").cloned().unwrap_or(json!(0));
                result["indexed"] = value.get("indexed").cloned().unwrap_or(json!(0));
                result["pending_bootstrap"] = json!(false);
                result["bootstrap"] = value;
            }
            Ok(None) => {
                result["pending_bootstrap"] = json!(false);
            }
            Err(error) => {
                result["bootstrap_error"] = json!(error.to_string());
            }
        }
    }
    Ok(result)
}

#[tauri::command]
async fn seed_list(state: State<'_, AppState>) -> Result<Value, String> {
    let seeds = repo::list_seeds(&state.db).await.map_err(err)?;
    Ok(json!({"seeds": seeds}))
}

#[tauri::command]
async fn seed_stats(state: State<'_, AppState>, seed_id: String) -> Result<Value, String> {
    let Some(seed) = repo::get_seed(&state.db, &seed_id).await.map_err(err)? else {
        return Err("seed not found".into());
    };
    let stats = repo::seed_stats(&state.db, &seed_id).await.map_err(err)?;
    Ok(json!({
        "seed": {
            "id": seed.id,
            "kind": seed.kind,
            "value": seed.value,
            "channel_only": seed.channel_only,
            "has_centroid": seed.centroid.is_some(),
            "status": seed.status,
        },
        "frontier": stats["frontier"],
        "rejections": stats["rejections"],
    }))
}

#[tauri::command]
async fn channels(state: State<'_, AppState>, limit: Option<i64>) -> Result<Value, String> {
    let rows = repo::list_channels(&state.db, limit.unwrap_or(50).clamp(1, 500))
        .await
        .map_err(err)?;
    Ok(json!({"channels": rows}))
}

#[tauri::command]
async fn graph(state: State<'_, AppState>) -> Result<Value, String> {
    build_graph(&state.db).await.map_err(err)
}

#[tauri::command]
async fn jobs_status(state: State<'_, AppState>) -> Result<Value, String> {
    Ok(state.jobs.snapshot())
}

#[tauri::command]
async fn start_job(
    state: State<'_, AppState>,
    request: StartJobRequest,
) -> Result<Value, String> {
    match request.name.as_str() {
        "crawl" => {
            if state.auto.is_active() {
                return Err("Auto Crawl is running; pause it before starting a manual crawl".into());
            }
            let pages = request.pages.unwrap_or(20);
            let indefinite = pages == 0;
            let settings = state.settings.clone();
            let db = state.db.clone();
            let store = state.store.clone();
            let embedder = state.embedder.clone();
            let router: SharedExpander = state.router.clone();
            let params = json!({"pages": pages, "indefinite": indefinite});
            state
                .jobs
                .start("crawl", params, move |token, progress| async move {
                    scheduler::crawl(
                        &settings,
                        &db,
                        &store,
                        &embedder,
                        &router,
                        if indefinite { None } else { Some(pages) },
                        indefinite,
                        Duration::from_millis(1000),
                        Some(progress),
                        Some(token),
                    )
                    .await
                })
                .map_err(err)?;
        }
        "embed" => {
            if state.auto.is_active() {
                return Err("Auto Crawl is running; pause it before starting a manual embed job".into());
            }
            let batches = request.batches.unwrap_or(20).clamp(1, 10_000);
            let settings = state.settings.clone();
            let db = state.db.clone();
            let store = state.store.clone();
            let embedder = state.embedder.clone();
            let params = json!({"batches": batches});
            state
                .jobs
                .start("embed", params, move |token, _progress| async move {
                    embed_worker::run(
                        &settings,
                        &db,
                        &store,
                        &embedder,
                        Some(batches),
                        Some(&token),
                        250,
                    )
                    .await
                })
                .map_err(err)?;
        }
        "refresh" => {
            let all = request.all;
            let limit = if all { None } else { Some(50) };
            let settings = state.settings.clone();
            let db = state.db.clone();
            let store = state.store.clone();
            let embedder = state.embedder.clone();
            let params = json!({"limit": limit, "all_channels": all});
            state
                .jobs
                .start("refresh", params, move |_token, _progress| async move {
                    refresh::refresh_once(
                        &settings,
                        &db,
                        &store,
                        &embedder,
                        limit,
                        0,
                        all,
                    )
                    .await
                })
                .map_err(err)?;
        }
        other => return Err(format!("unknown job: {other}")),
    }
    Ok(state.jobs.snapshot())
}

#[tauri::command]
async fn cancel_job(state: State<'_, AppState>, name: Option<String>) -> Result<Value, String> {
    let cancelled = state.jobs.cancel(name.as_deref()).await;
    let mut snapshot = state.jobs.snapshot();
    snapshot["cancelled"] = json!(cancelled);
    Ok(snapshot)
}

#[tauri::command]
async fn auto_status(state: State<'_, AppState>) -> Result<Value, String> {
    Ok(state.auto.snapshot().await)
}

#[tauri::command]
async fn auto_start(state: State<'_, AppState>) -> Result<Value, String> {
    if !state.auto.setup_complete_sync() {
        return Err("complete first-run setup before starting Auto Crawl".into());
    }
    if state.jobs.is_running("crawl") || state.jobs.is_running("embed") {
        return Err("a manual crawl/embed job is running; stop it first".into());
    }
    let model_ready = state.model.refresh().await.ready;
    state.auto.start(model_ready).await.map_err(err)
}

#[tauri::command]
async fn auto_pause(state: State<'_, AppState>) -> Result<Value, String> {
    state.auto.pause().await.map_err(err)
}

#[tauri::command]
async fn setup_state(state: State<'_, AppState>) -> Result<Value, String> {
    let (desired, complete) = repo::get_auto_state(&state.db).await.map_err(err)?;
    let model = state.model.status().await;
    Ok(json!({
        "setup_complete": complete,
        "desired_state": desired,
        "model": model,
        "auto": state.auto.snapshot().await,
    }))
}

#[tauri::command]
async fn finish_setup(
    state: State<'_, AppState>,
    request: FinishSetupRequest,
) -> Result<Value, String> {
    let model_ready = state.model.refresh().await.ready;
    if request.start && !model_ready {
        return Err("the embedding model is not verified yet".into());
    }
    if request.start && (state.jobs.is_running("crawl") || state.jobs.is_running("embed")) {
        return Err("a manual crawl/embed job is running; stop it first".into());
    }
    state.auto.complete_setup().await.map_err(err)?;
    if request.start {
        state.auto.start(true).await.map_err(err)?;
    } else {
        repo::set_desired_state(&state.db, "paused").await.map_err(err)?;
        state.auto.set_paused_status();
    }
    Ok(json!({
        "setup_complete": true,
        "model": state.model.status().await,
        "auto": state.auto.snapshot().await,
    }))
}

#[tauri::command]
async fn model_status(state: State<'_, AppState>) -> Result<Value, String> {
    let status = state.model.status().await;
    Ok(status_json(&status))
}

#[tauri::command]
async fn model_refresh(state: State<'_, AppState>) -> Result<Value, String> {
    let status = state.model.refresh().await;
    Ok(status_json(&status))
}

#[tauri::command]
async fn model_download(state: State<'_, AppState>) -> Result<Value, String> {
    let status = state.model.start_download();
    Ok(status_json(&status))
}

#[tauri::command]
async fn model_cancel(state: State<'_, AppState>) -> Result<Value, String> {
    state.model.cancel_and_wait().await;
    let status = state.model.refresh().await;
    Ok(status_json(&status))
}

#[tauri::command]
async fn model_import(state: State<'_, AppState>, path: String) -> Result<Value, String> {
    let status = state
        .model
        .import_local(Path::new(&path))
        .await
        .map_err(err)?;
    Ok(status_json(&status))
}

// --- events -----------------------------------------------------------------

fn spawn_event_loop(handle: tauri::AppHandle, state: &AppState) {
    let jobs = state.jobs.clone();
    let auto = state.auto.clone();
    let model = state.model.clone();
    let db = state.db.clone();
    let store = state.store.clone();
    tauri::async_runtime::spawn(async move {
        let mut tick: u64 = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(1000)).await;
            let _ = handle.emit("watchtower:jobs", jobs.snapshot());
            let _ = handle.emit("watchtower:auto", auto.snapshot().await);
            let _ = handle.emit("watchtower:model", status_json(&model.status().await));
            tick = tick.wrapping_add(1);
            if tick % 5 == 0 {
                let stats = async {
                    let videos = repo::video_counts(&db).await.ok()?;
                    let edges = repo::edge_count(&db).await.ok()?;
                    let frontier = repo::frontier_stats(&db).await.ok()?;
                    let seeds = repo::list_seeds(&db).await.ok()?;
                    Some(json!({
                        "videos": videos,
                        "edges": edges,
                        "frontier": frontier,
                        "index": store.stats().await,
                        "seeds": seeds,
                    }))
                }
                .await;
                if let Some(stats) = stats {
                    let _ = handle.emit("watchtower:stats", stats);
                }
            }
        }
    });
}

// --- app bootstrap ----------------------------------------------------------

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let handle = app.handle().clone();
            configure_ort_library(app.path().resource_dir().ok().as_deref());
            let settings = configure_settings(&handle);

            let state = tauri::async_runtime::block_on(async move {
                let db = Database::connect(&settings.db_path, settings.sqlite_busy_timeout_ms)
                    .await?;
                db.migrate().await?;
                repo::init_auto_state(&db).await?;

                let store = Arc::new(VectorStore::new(db.clone(), settings.embed_dim));
                store.ensure_collection(false).await?;
                let embedder = make_embedder(&settings, settings.model_dir.clone())?;
                let router = Arc::new(ExtractorRouter::build(
                    &settings.hl,
                    &settings.gl,
                    settings.min_request_interval,
                    settings.fetch_timeout,
                    &settings.piped_url,
                )?);
                let search = SearchEngine::new(
                    settings.clone(),
                    db.clone(),
                    store.clone(),
                    embedder.clone(),
                );
                let model = Arc::new(ModelManager::new(
                    settings.model_dir.clone(),
                    settings.model_mirror_urls.clone(),
                ));
                let model_status = model.refresh().await;
                let auto = AutoSupervisor::new(
                    settings.clone(),
                    db.clone(),
                    store.clone(),
                    embedder.clone(),
                    router.clone(),
                );
                auto.init_state().await?;
                auto.recover().await?;
                auto.restore(model_status.ready).await?;
                let date_filler = Arc::new(DateFiller::new(
                    db.clone(),
                    store.clone(),
                    router.clone(),
                    600.0,
                    256,
                ));
                date_filler.start();

                Ok::<_, anyhow::Error>(AppState {
                    settings,
                    db,
                    store,
                    embedder,
                    router,
                    search,
                    jobs: JobRunner::new(),
                    auto,
                    model,
                    date_filler,
                })
            })?;

            spawn_event_loop(handle, &state);
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            search,
            stats,
            health,
            extractor_health,
            get_video,
            create_seed,
            seed_list,
            seed_stats,
            channels,
            graph,
            jobs_status,
            start_job,
            cancel_job,
            auto_status,
            auto_start,
            auto_pause,
            setup_state,
            finish_setup,
            model_status,
            model_refresh,
            model_download,
            model_cancel,
            model_import,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Watchtower");
}

// Keep the cancellation token type referenced for future commands that take a
// caller-supplied token without changing the generated command surface.
#[allow(dead_code)]
fn _cancellation_token() -> CancellationToken {
    CancellationToken::new()
}
