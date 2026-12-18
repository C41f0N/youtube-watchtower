//! Native runtime bridge: owns Watchtower core services and exposes them as
//! async methods for the Iced UI. Mirrors the Tauri `AppState` construction
//! from `src-tauri/src/lib.rs` but without Tauri.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::Mutex;
use tracing::info;

use watchtower_core::auto::AutoSupervisor;
use watchtower_core::config::{ModelStatus, Settings};
use watchtower_core::db::Database;
use watchtower_core::date_fill::DateFiller;
use watchtower_core::embedder::{make_embedder, Embedder};
use watchtower_core::extractors::{ExtractorRouter, Expander};
use watchtower_core::jobs::JobRunner;
use watchtower_core::model::ModelManager;
use watchtower_core::repo;
pub use watchtower_core::models::SearchHit;
use watchtower_core::search::{SearchEngine, SearchFilters};
use watchtower_core::vectors::VectorStore;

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

fn platform_ort_names() -> &'static [&'static str] {
    if cfg!(target_os = "windows") {
        &["onnxruntime.dll"]
    } else if cfg!(target_os = "macos") {
        &["libonnxruntime.dylib"]
    } else {
        &["libonnxruntime.so"]
    }
}

/// Find a CPU ONNX Runtime shared library. Release builds bundle it in
/// `resources/ort/` next to the executable; development can override via
/// `WATCHTOWER_ORT_LIB` / `ORT_DYLIB_PATH`.
fn configure_ort_library() {
    if let Some(path) = env_path("WATCHTOWER_ORT_LIB") {
        if path.is_file() {
            set_ort_env(&path);
            info!("ORT library from WATCHTOWER_ORT_LIB: {}", path.display());
            return;
        }
    }
    if let Some(path) = env_path("ORT_DYLIB_PATH") {
        if path.is_file() {
            info!("ORT library from ORT_DYLIB_PATH: {}", path.display());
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
    // Development: library fetched into native/resources/ort by fetch-ort.py.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for name in platform_ort_names() {
        candidates.push(manifest_dir.join("..").join("resources").join("ort").join(name));
    }
    for path in candidates {
        if path.is_file() {
            set_ort_env(&path);
            info!("ORT library discovered: {}", path.display());
            return;
        }
    }
    tracing::warn!("no ONNX Runtime shared library found; embeddings will fall back if enabled");
}

pub struct AppRuntimeInner {
    pub settings: Settings,
    pub db: Database,
    pub store: Arc<VectorStore>,
    pub embedder: Arc<dyn Embedder>,
    pub router: Arc<ExtractorRouter>,
    pub search: SearchEngine,
    pub jobs: JobRunner,
    pub auto: AutoSupervisor,
    pub model: Arc<ModelManager>,
    pub date_filler: Arc<DateFiller>,
}

#[derive(Clone)]
pub struct AppRuntime {
    inner: Arc<Mutex<AppRuntimeInner>>,
}

impl AppRuntime {
    pub async fn new() -> Result<Self, String> {
        configure_ort_library();
        let settings = Settings::from_env();
        info!("data dir: {}", settings.data_dir.display());

        let db = Database::connect(&settings.db_path, settings.sqlite_busy_timeout_ms)
            .await
            .map_err(|e| format!("database connect: {e}"))?;
        db.migrate().await.map_err(|e| format!("migrate: {e}"))?;
        repo::init_auto_state(&db).await.map_err(|e| format!("init_auto_state: {e}"))?;

        let store = Arc::new(VectorStore::new(db.clone(), settings.embed_dim));
        store
            .ensure_collection(false)
            .await
            .map_err(|e| format!("ensure_collection: {e}"))?;

        let embedder = make_embedder(&settings, settings.model_dir.clone())
            .map_err(|e| format!("embedder: {e}"))?;

        let router = Arc::new(
            ExtractorRouter::build(
                &settings.hl,
                &settings.gl,
                settings.min_request_interval,
                settings.fetch_timeout,
                &settings.piped_url,
            )
            .map_err(|e| format!("extractor router: {e}"))?,
        );

        let search = SearchEngine::new(settings.clone(), db.clone(), store.clone(), embedder.clone());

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
            router.clone() as Arc<dyn Expander>,
        );
        auto.init_state().await.map_err(|e| format!("auto init_state: {e}"))?;
        auto.recover().await.map_err(|e| format!("auto recover: {e}"))?;
        auto.restore(model_status.ready).await.map_err(|e| format!("auto restore: {e}"))?;

        let date_filler = Arc::new(DateFiller::new(
            db.clone(),
            store.clone(),
            router.clone(),
            600.0,
            256,
        ));
        date_filler.start();

        let inner = AppRuntimeInner {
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
        };

        Ok(Self {
            inner: Arc::new(Mutex::new(inner)),
        })
    }

    // --- config / status ---------------------------------------------------

    pub async fn settings(&self) -> Settings {
        self.inner.lock().await.settings.clone()
    }

    pub async fn model_status(&self) -> ModelStatus {
        self.inner.lock().await.model.refresh().await
    }

    pub async fn auto_status(&self) -> Value {
        self.inner.lock().await.auto.snapshot().await
    }

    pub async fn auto_start(&self) -> Result<Value, String> {
        let ready = {
            let inner = self.inner.lock().await;
            inner.model.refresh().await.ready
        };
        let inner = self.inner.lock().await;
        inner
            .auto
            .start(ready)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn auto_pause(&self) -> Result<Value, String> {
        let inner = self.inner.lock().await;
        inner.auto.pause().await.map_err(|e| e.to_string())
    }

    // --- search ------------------------------------------------------------

    pub async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, String> {
        let inner = self.inner.lock().await;
        let filters = SearchFilters::default();
        inner
            .search
            .search(query, limit, &filters, None)
            .await
            .map_err(|e| e.to_string())
    }

    // --- seeds -------------------------------------------------------------

    pub async fn seed_list(&self) -> Result<Vec<Value>, String> {
        let inner = self.inner.lock().await;
        repo::list_seeds(&inner.db).await.map_err(|e| e.to_string())
    }

    pub async fn create_seed(
        &self,
        kind: &str,
        value: &str,
        channel_only: bool,
    ) -> Result<String, String> {
        let inner = self.inner.lock().await;
        repo::create_seed(&inner.db, kind, value, None, channel_only)
            .await
            .map_err(|e| e.to_string())
    }

    // --- stats -------------------------------------------------------------

    pub async fn stats(&self) -> Value {
        let inner = self.inner.lock().await;
        json!({
            "db_path": inner.settings.db_path,
            "embed_provider": inner.settings.embed_provider,
            "embed_dim": inner.settings.embed_dim,
        })
    }
}
