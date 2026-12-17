# Watchtower Desktop — Rust + Tauri Migration Plan

Status: proposed
Target: Tauri v2 desktop app for Windows, macOS, and Linux
Frontend: keep the existing React 19 + TypeScript + Tailwind v4 + Sigma/Graphology UI
Backend: rewrite the Python FastAPI/crawler/index backend in Rust
Model: downloaded on first run, **not** baked into the executable

---

## 1. Goals

1. Ship Watchtower as a native-feeling cross-platform desktop app.
2. Replace the Python/FastAPI runtime with a single Rust backend and Tauri shell.
3. Keep the existing SQLite file and schema usable across the migration.
4. Download the multilingual embedding model on first run and cache it locally.
5. Add a first-class **Auto Crawl** mode that runs crawler + embedder together
   as one indefinite background service with pause/resume and seed changes.
6. Preserve the existing channel-collapse graph view, search, detail view,
   filters, lazy dates, seed convergence links, and current UX.

Non-goals for this migration:

- Mobile apps.
- Changing the embedding model or re-embedding existing vectors unnecessarily.
- Hosting/running a shared server; this remains single-user, local-first.
- Bundling `yt-dlp` or the optional cross-encoder reranker by default.

---

## 2. Model download (first run)

Use the existing multilingual int8 ONNX model (`gte-multilingual-base`, 512d
Matryoshka truncation):

| File | Approx. size |
|---|---:|
| `onnx/model_int8.onnx` | 340.3 MB |
| `tokenizer.json` | 17.1 MB |
| `config.json` / tokenizer configs | < 10 KB |
| **Total download** | **~357 MB** |

This is the compact (~300 MB class) model currently used by the Python app. It
is downloaded once per machine, not embedded in the executable or installer.

### Cache location

Use the OS app-data/cache directory via Tauri path APIs, for example:

- Windows: `%APPDATA%/Watchtower/models/gte-multilingual-base/`
- macOS: `~/Library/Application Support/Watchtower/models/gte-multilingual-base/`
- Linux: `~/.local/share/watchtower/models/gte-multilingual-base/` (or `$XDG_CACHE_HOME`)

Keep the model outside the app bundle so app updates do not redownload it.

### Startup flow

On a fresh install, the app uses a guided setup before entering the main UI:

1. **Download and verify the model**
   - Show download progress/status and block setup until verification passes.
   - Allow resume/retry and local-folder import; offer a retry/offline path.
2. **Enter the initial seed**
   - Ask for a channel (`@handle`, channel ID/URL) or video ID/URL.
   - Validate and persist the seed without starting crawl until the user
     continues.
   - Keep the existing optional fields (`backfill_limit`, `channel_only`) in an
     expandable advanced area.
3. **Start the app**
   - Save the setup-complete state in SQLite/app state.
   - Enter the main UI with the seed ready.
   - Auto Crawl is enabled after setup; the user can start it immediately or
     start paused based on the toggle on the final setup step.

On later launches, skip straight to the main UI and restore Auto Crawl's
persisted desired state (`running` or `paused`). If the model cache is missing
or corrupted, route back to the model setup step.

### Downloader requirements

- First-run onboarding panel/status: missing, downloading, verifying, ready,
  error, offline.
- Download to `.part` files; atomic rename on completion.
- HTTP `Range` resume for interrupted downloads.
- SHA-256 verification against pinned hashes from the release manifest.
- Configurable download URLs: project-hosted release mirror as primary, Hugging
  Face as fallback (or configurable override for offline/local testing).
- Progress UI: bytes downloaded, percentage, speed, ETA, retry/cancel.
- Parallel or sequential file downloads (model is the large file; tokenizer is
  small).
- Allow choosing a local model directory for offline installs.
- Do not delete a previously verified model if an update/download is interrupted.
- Show model license/attribution in the app or installer notice.
- Auto Crawl remains disabled (with a clear "download model" action) until the
  model is verified. Existing search/graph and title indexing remain usable.

The same model bytes work on all OSes/architectures; only the cached path and
ONNX Runtime native library differ per platform.

### Expected installed footprint

- Desktop app executable/installer without model: roughly tens of MB depending
  on platform and bundled WebView/runtime artifacts.
- Model cache: ~357 MB.
- ONNX Runtime native library per platform: bundled with the app (~30-50 MB
  class; static link or sidecar library).
- SQLite database: user data, starts small and grows with crawling.

---

## 3. Architecture

```
frontend/ (React/Tailwind/Sigma, existing UI)
        │ Tauri IPC commands + events (no localhost HTTP required)
        ▼
src-tauri/ (Tauri app shell, window, updater, model download commands)
        │
        ▼
Rust workspace crates
  watchtower-core      SQLite, migrations, repo, storage, refresh, graph
  watchtower-index     ONNX embedder, tokenizer, int8 vectors, trigram, search
  watchtower-crawler   InnerTube/Piped/RSS/yt-dlp, frontier scheduler, scoring
  watchtower-service   Auto Crawl supervisor, job state, pause/resume, events
  watchtower-cli       Headless CLI for debugging/parity checks
```

### Recommended Rust stack

- Runtime: `tokio`
- Tauri: v2, with frontend built by Vite and embedded as app assets
- SQLite: `rusqlite` with bundled SQLite + FTS5 enabled; same WAL/schema model
- HTTP: `reqwest` with `rustls` (avoids OpenSSL packaging issues)
- Serialization: `serde`, `serde_json`, `quick-xml`/feed parser for RSS
- Embedding: `ort` for ONNX Runtime CPU inference + `tokenizers` crate loading
  the same `tokenizer.json`
- Vector scan: `ndarray` or compact int8 matrix + `rayon`/SIMD-friendly dot
  products; preserve int8 BLOB format in SQLite
- Downloads: `reqwest` streaming to disk, `sha2`, resumable range requests
- Cancellation/state: `tokio::sync`, `tokio-util::CancellationToken`
- Logging: `tracing`

Keep the existing `frontend/` source and visual design. Replace `lib/api.ts`
fetch calls with a transport adapter over Tauri `invoke`/events, or keep a thin
Rust axum compatibility server if it reduces porting risk during early phases.
Final desktop app should prefer Tauri IPC/events; a debug-only local HTTP bridge
may be kept for frontend development.

### SQLite compatibility

- Reuse `sql/sqlite/*.sql` migrations and the existing `data/watchtower.db`.
- New Rust migrations use the same `PRAGMA user_version` mechanism.
- Add a small persisted-state migration (e.g. `003_auto_crawl_state.sql`) for
  desired auto-crawl state and pending seed bootstraps.
- Preserve `embed_model`, `embed_ver`, and `embed_text_hash` semantics so
  existing vectors stay valid if the Rust embedder matches the Python embedder.
- Build a parity fixture before porting: run the Python ONNX embedder on fixed
  multilingual titles and compare Rust output / quantized vectors against it.

---

## 4. Auto Crawl feature

Add one unified background service that owns crawling and embedding while
running.

### User experience

Add an **Auto Crawl** panel (main pipeline control) with:

- Primary action: **Start** / **Pause** / **Resume**.
- Clear state: `idle`, `running`, `pausing`, `paused`, `error`.
- Live counters: pages crawled, videos indexed, frontier pending/leased,
  embedding queue, embeddings completed, pages/min, last error.
- Seed form remains available while paused:
  1. Pause auto crawl.
  2. Add a channel or video seed.
  3. Resume.
- Adding seeds while running also works and queues the new work.
- Model download status/action if not yet installed.
- Keep existing manual job controls available under an advanced section during
  the transition, or retire duplicate crawl/embed controls once Auto Crawl
  reaches parity.

### Service behavior

When Auto Crawl is `running`:

1. A crawl loop continuously expands the frontier with no page cap.
2. An embed loop drains the embedding queue concurrently so crawling never
   blocks on inference.
3. Both loops share the single SQLite writer/connection policy safely.
4. New titles enter the record immediately and enqueue embedding work; the
   embed loop catches up independently.
5. Crawl empty-frontier behavior waits for new seeds/refreshes instead of
   exiting.
6. Apply backpressure if the embed queue grows excessively (configurable
   watermark; slow crawl leasing rather than dropping work).
7. Backfill/bootstrap for newly added channel seeds runs as part of the service
   (using yt-dlp if available, RSS fallback), then seeds enter the frontier.

### Pause/resume semantics

Pause must be clean and immediate enough for interactive use:

- Stop leasing new frontier rows and stop accepting new embed batches.
- Cooperatively cancel or finish in-flight HTTP/embedding work.
- Return uncommitted frontier leases to `pending`.
- Return any claimed-but-not-marked embedding rows to `embed_queue`.
- Titles/vectors already completed remain committed; pause is not rollback.
- `paused` state is shown only after cleanup completes; UI can show `pausing`
  briefly.
- Resume creates fresh loop tasks from persisted SQLite state; no page counter
  reset is required for the session display, but no fixed target exists.

If paused and the user adds a seed:

- Persist the seed immediately.
- Defer network backfill/frontier expansion until Resume (pending bootstrap
  marker), or run explicit seed bootstrap only when the service is running.
- On Resume, bootstrap pending seeds, then continue indefinite crawl + embed.

### Persistence and crash recovery

- Persist desired state (`running` or `paused`) and pending seed bootstraps in
  SQLite so restarting the app restores the right state.
- On startup, expire/reclaim stale frontier leases and recover unfinished embed
  claims before starting loops.
- If a crash occurred while `running`, either resume automatically according to
  the persisted desired state or present a clear "resume auto crawl" prompt
  (choose one behavior and document/test it).
- A user stop/pause must not lose frontier rows or embedding work.

### Source of truth and events

- Rust service owns state; frontend never duplicates scheduler logic.
- Emit Tauri events for job snapshots/progress (throttled, e.g. 2–4 Hz) and let
  the frontend subscribe. Also support one-shot state query on mount.
- SSE `/api/jobs` and REST endpoints from the FastAPI app map to Tauri
  commands/events with the same payload shapes where practical.

### Relationship to existing jobs

- Existing manual `crawl`, `embed`, `refresh` operations can remain as
  one-shot/advanced commands.
- Auto Crawl must not run a duplicate crawl concurrently with another crawl job;
  enforce mutual exclusion in the Rust job supervisor.
- Embedding can be shared by one embed worker at a time; manual embed and Auto
  Crawl should not both claim the same queue rows.
- RSS refresh remains manual initially; periodic refresh can be added later as
  an Auto Crawl option.

---

## 5. Graph preservation

- Keep current channels-only graph model, convergence links, filters, channel
  inspector, seed inspector, and WebGL/Sigma rendering.
- Maintain `GET /api/graph` equivalent data contract and avoid shipping
  descriptions/vectors in the graph payload.
- Graph updates while Auto Crawl runs:
  - Do not rebuild/relayout the graph on every background tick.
  - Provide reload/refresh control and optionally refresh counters/graph data
    on demand or when the graph tab becomes active.
  - Keep deterministic initial layout + worker FA2 reheat behavior.
- Verify graph rendering in each desktop webview:
  - Windows: WebView2
  - macOS: WKWebView
  - Linux: WebKitGTK
- Keep the fractional-DPR Sigma SDF/truncation fixes in the frontend and ensure
  they survive the bundler/migration.

---

## 6. Implementation phases

### Phase 0 — Scaffold and parity fixtures

- Create `src-tauri/` and Rust workspace alongside existing `app/` while keeping
  the Python app runnable during migration.
- Configure Tauri build to consume `frontend/dist`.
- Record golden embedding fixtures from Python ONNX embedder (multilingual
  samples, expected truncation/normalization/vector hashes).
- Capture current API payload shapes used by the React app.
- Add CI skeleton for Windows/macOS/Linux target builds.

### Phase 1 — Core storage, indexing, search, graph

- Port config, SQLite connection/migrations/repo/storage.
- Port FTS5 trigram candidate retrieval and containment scoring.
- Port int8 vector store, filtering, dense scan, RRF fusion, graph boost.
- Port ONNX int8 embedder + tokenizer, verify inference parity.
- Port graph projection endpoint/module.
- Port date fill/refresh logic used by search/detail/graph.
- Tests: open existing DB copy, search parity, graph parity, migration
  idempotence, embedding parity.

### Phase 2 — Crawler, extractors, jobs, and Auto Crawl

- Port scorer, frontier scheduler, worker, seed bootstrap.
- Port InnerTube, Piped fallback, RSS, optional yt-dlp subprocess wrapper.
- Port job runner and cancellation/lease-return semantics.
- Implement Auto Crawl supervisor with running/paused state, embedded embed
  loop, pending seed bootstrap, persistence, and crash recovery.
- Tests with mock extractor: crawl+embed together, pause releases leases,
  resume continues, paused seed queues then resumes, restart persistence,
  errors/retries, no duplicate jobs.

### Phase 3 — Tauri shell, model download, frontend bridge

- Build Tauri commands/events for search, video detail, seeds, channels, stats,
  graph, jobs, auto crawl controls/state, model download state.
- Replace frontend API client with Tauri transport adapter (keep dev fallback).
- Implement first-run model downloader with resume/hash/progress/local import.
- Add Auto Crawl UI panel and model setup UI.
- Wire graph reload/refresh behavior with auto crawl.
- Tests: downloader against local test server (resume, bad hash, offline),
  frontend state transitions, command serialization.

### Phase 4 — Cross-platform packaging and verification

- Bundle per-platform ONNX Runtime CPU library (or build static linkage) for:
  - Windows x86_64
  - macOS universal (x86_64 + arm64) or separate builds
  - Linux x86_64 (plus arm64 if supported by packaging target)
- Configure Tauri bundlers: MSI/NSIS, macOS `.app`/DMG, Linux `.deb`/AppImage
  (rpm optional).
- Verify code signing/notarization requirements for macOS/Windows releases.
- Smoke test all key flows on each OS:
  - first-run model download/resume
  - auto crawl start/pause/add seed/resume
  - search/filter/detail/lazy date
  - graph WebGL rendering, fractional DPR labels, filters
  - app restart recovery
- Measure installer size, model cache size, RAM, CPU, and startup behavior.
- Add Windows/macOS/Linux CI build artifacts and release checksums/manifest.

### Phase 5 — Cutover

- Make Rust/Tauri the primary desktop distribution.
- Keep Python CLI/API as legacy or remove once parity and data compatibility
  are verified.
- Update README with desktop install, model download, Auto Crawl, data paths,
  backup (`VACUUM INTO`), and troubleshooting.

---

## 7. Risks and mitigations

| Risk | Mitigation |
|---|---|
| ONNX Runtime packaging differs per OS/arch | CI matrix; vendor per-target libs; test dynamic load/static link; keep `ort` setup reproducible |
| Rust embedder differs from Python tokenizer/model output | Golden parity fixtures against current Python ONNX embedder before deleting Python path |
| Pause/cancel loses frontier or embed queue rows | Explicit lease return + queue claim recovery tests; cancellation tests under load |
| Auto Crawl crawl/embed deadlock or duplicate workers | Single supervisor with one crawl loop and one embed loop; mutual exclusion with legacy jobs |
| SQLite WAL/connection contention in Rust | One writer connection or serialized write pool matching current single-user model; busy timeout |
| WebView differs from Firefox for Sigma/WebGL | Test WebKitGTK/WKWebView/WebView2; preserve DPR/glyph fixes; fallback/software WebGL investigation if needed |
| YouTube extraction fragility | Keep Rust extractor router with fallback; keep yt-dlp optional external dependency; no official API key |
| macOS universal build complexity | Separate per-arch CI artifacts first, universal bundle after libs are verified |
| Large model download errors/offline users | Resumable range download, pinned hashes, retries, mirror fallback, local-directory import |
| Graph recompute cost while crawling | Preserve channels-only projection; do not auto-relayout on every refresh; explicit reload/reheat |

---

## 8. Acceptance criteria

- App installs and launches on Windows, macOS, and Linux.
- Fresh install is small; first run downloads ~357 MB model into app data with
  progress, resume, and hash verification.
- Existing Python-created SQLite DB opens and searches correctly (schema/vector
  compatibility).
- Rust embedder matches Python ONNX embedder within defined tolerance; existing
  vectors remain usable.
- Auto Crawl runs crawler and embedder together indefinitely with no page cap.
- Pause stops new crawl/embed work without data loss; adding a seed while paused
  and resuming processes that seed; state survives app restart.
- Search, detail view, lazy date fill, filters, and channel-collapse graph still
  work in the desktop app.
- Graph has no dark-label/fractional-DPR regressions on any desktop webview.
- No required external Python runtime, Docker, Postgres, or Qdrant for desktop
  use. `yt-dlp` remains optional for full channel backfill.
