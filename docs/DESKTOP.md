# Watchtower Desktop (Tauri + Rust)

Watchtower ships as a native desktop app (Windows, macOS, Linux) built with
Tauri v2 and a Rust backend. The React UI, SQLite schema/file, FTS5 trigram
search, int8 vector format, and Sigma/Graphology graph view stay compatible with
the legacy Python/FastAPI app.

## What the desktop app adds

- **Guided first run**:
  1. Download and verify the multilingual embedding model (`gte-multilingual-base`
     int8, ~357 MB). Local-folder import is available for offline installs.
  2. Save an initial channel or video seed (with optional backfill limit and
     channel-only flags).
  3. Enter the main UI and optionally start **Auto Crawl** immediately.
- **Auto Crawl**: one background service that runs the frontier crawl loop and
  the embedding loop together, indefinitely, with no page cap.
  - Start / Pause / Resume from the Auto Crawl panel.
  - Pause cooperatively stops in-flight work, returns leased frontier rows to
    `pending`, and returns claimed-but-unwritten embedding rows to
    `embed_queue`. Completed titles/vectors stay committed.
  - Seeds added while paused are persisted and marked pending; bootstrap waits
    until Resume. Seeds added while running bootstrap immediately.
  - Desired state (`running`/`paused`) and pending seed rows are persisted in
    SQLite. Restarting restores the desired state; crash recovery releases
    stale frontier leases and requeues unfinished embeddings.
  - Manual crawl/embed jobs and Auto Crawl are mutually exclusive.
- **Native transport**: Tauri IPC commands and throttled events
  (`watchtower:jobs`, `:auto`, `:model`, `:stats`). The React client falls back
  to HTTP `/api/*` when running outside Tauri against the legacy Python server.
  The desktop app does not require a localhost HTTP server.

## Requirements

- Rust stable toolchain
- Node 18+ (builds `frontend/` and runs the Tauri CLI)
- Tauri v2 system prerequisites for your OS (WebView2 on Windows, WKWebView on
  macOS, WebKitGTK 4.1 + `librsvg` on Linux, plus usual compiler packages)
- Optional: `yt-dlp` on `PATH` for full channel back-catalog backfill
- Optional: Python 3.11+ only if you want to keep running the legacy FastAPI app

The embedding model is **not** bundled in the executable or installer. The
ONNX Runtime shared library **is** bundled per platform (see
[ONNX Runtime packaging](#onnx-runtime-packaging)).

## Build and run

```bash
# Frontend dependencies (also installs the Tauri CLI locally)
npm --prefix frontend install

# Fetch the pinned ONNX Runtime CPU library for this build host into
# src-tauri/resources/ort/ (idempotent; skips if already present)
python3 scripts/fetch-ort.py

# Development window (Vite dev server + Tauri)
npx --prefix frontend tauri dev

# Release bundles (MSI/NSIS, .app/DMG, .deb/AppImage)
npx --prefix frontend tauri build
```

Makefile shortcuts:

```bash
make fetch-ort
make desktop-dev
make desktop-build
make desktop-check
```

Frontend-only checks (also used by `beforeBuildCommand`):

```bash
npm --prefix frontend run typecheck
npm --prefix frontend run build
```

The frontend build output is `frontend/dist`; Tauri consumes it via
`frontendDist: "../frontend/dist"` in `src-tauri/tauri.conf.json`.

## Data and model paths

The desktop app uses OS app-data directories:

| OS | Data directory | Model cache |
|---|---|---|
| Windows | `%APPDATA%/Watchtower/` | `%APPDATA%/Watchtower/models/gte-multilingual-base/` |
| macOS | `~/Library/Application Support/Watchtower/` | `.../Watchtower/models/gte-multilingual-base/` |
| Linux | `~/.local/share/watchtower/` (or `$XDG_DATA_HOME/watchtower/`) | `~/.local/share/watchtower/models/gte-multilingual-base/` |

Overrides (useful for development, tests, or a portable drive):

- `WATCHTOWER_DATA_DIR` — data root (DB + default model dir)
- `WATCHTOWER_DB_PATH` — SQLite file path
- `WATCHTOWER_MODEL_DIR` — model cache directory
- `WATCHTOWER_MODEL_URLS` — comma-separated mirror base URLs (a `{file}`
  placeholder is supported)
- `WATCHTOWER_MODEL_MIRROR_URL` — single higher-priority mirror base URL

Database file: `watchtower.db` under the data directory. The app applies
numbered migrations from `sql/sqlite/` (`001`–`004`):

- `003_auto_crawl_state.sql`: `auto_crawl_state`, `auto_crawl_pending_seeds`,
  `app_meta`; marks existing databases with seeds/videos as already set up.
- `004_pending_seed_options.sql`: nullable `backfill_limit` on pending seeds.

## Model download and verification

Pinned files under the model directory (`onnx-community/gte-multilingual-base`,
512-d Matryoshka truncation):

| File | Size | SHA-256 |
|---|---:|---|
| `onnx/model_int8.onnx` | 340,318,797 | `ab2bd164ebd8ca9003dc49a981b611e849b5d326f504c8873ba76e07fa6c0082` |
| `tokenizer.json` | 17,082,734 | `3a56def25aa40facc030ea8b0b87f3688e4b3c39eb8b45d5702b3a1300fe2a20` |
| `config.json` | 1,648 | `6ef2538d4286a7cd18d05225f659d8a1bceca7adb01c186868e53dbd4f822e17` |
| `tokenizer_config.json` | 1,149 | `24cebbf2ef20fc317256e03e52ac7b2ca326586f946a8427ecac036332bf0933` |
| `special_tokens_map.json` | 964 | `8c785abebea9ae3257b61681b4e6fd8365ceafde980c21970d001e834cf10835` |

Downloader behavior:

- Writes to `.part` files and atomically renames completed, verified files.
- Resumes interrupted transfers with HTTP `Range` requests.
- Verifies every file's size and SHA-256 against the pinned manifest; writes a
  `.verified.json` marker so later launches skip rehashing unchanged files.
- Retries transient errors, cancels cooperatively, and falls back through
  configured mirrors to Hugging Face
  (`https://huggingface.co/onnx-community/gte-multilingual-base/resolve/main`).
- Local import accepts an existing folder containing the five files, verifies
  it, stages a copy, and swaps it into the cache without damaging a previously
  working model.
- Reports `missing`, `downloading`, `verifying`, `ready`, `error`, or `offline`
  state with bytes, percentage, speed, ETA, and current file.

Project-hosted mirror note: set `WATCHTOWER_MODEL_URLS` to your release mirror
as the primary source; Hugging Face remains the built-in fallback. If no mirror
is configured, downloads go directly to Hugging Face.

On later launches the app skips onboarding and restores the persisted Auto
Crawl desired state. If the model is missing or fails verification, the UI
routes back to setup; for an already-configured database it shows the model
repair view and preserves the saved desired state.

## Auto Crawl details

Supervisor implementation: `crates/watchtower-core/src/auto.rs`; Tauri
commands: `crates/watchtower-core/src/auto.rs`, `src-tauri/src/lib.rs`;
frontend panel: `frontend/src/components/AutoCrawlPanel.tsx`.

- Crawl loop: `scheduler::crawl(..., max_pages=None, indefinite=true, ...)`.
  When the frontier is empty it waits for new work instead of exiting.
- Embed loop: drains `embed_queue` in batches concurrently, so crawling never
  blocks on inference. A configurable queue high-water mark
  (`WATCHTOWER_EMBED_HIGH_WATER`, default 2000) slows leases under backpressure.
- Bootstrap loop: processes `auto_crawl_pending_seeds` sequentially with a
  shared bootstrap lock, so the background loop and interactive seed commands
  cannot double-fetch the same seed.
- Desired state changes are persisted via `auto_crawl_state`; startup runs
  recovery (`frontier_release_all_leased` + `requeue_unembedded`) before
  restoring the running/paused state.
- Counters are exposed in `auto_status` / `auto_status` snapshots and updated
  through `watchtower:auto` events plus polling fallback.

## Backup

SQLite runs in WAL mode. For a consistent hot copy while the app is running:

```bash
sqlite3 /path/to/watchtower.db "VACUUM INTO '/path/to/watchtower-backup.db';"
```

Also okay when the app is closed: copy `watchtower.db` together with its
`-wal`/`-shm` files, or copy the whole app-data directory. The model cache is
re-downloadable and does not need to be backed up.

## Legacy Python app compatibility

The Python/FastAPI app remains runnable during migration:

```bash
./run.sh
```

Both runtimes share the same SQLite file/schema and embeddings. The Python
migration loader automatically picks up numeric `sql/sqlite/*.sql` files, so a
database opened by one runtime can be opened by the other (migrations `001`–`004`
apply to `PRAGMA user_version = 4`). Existing Python databases with seeds/videos
are migrated as setup-complete by `003_auto_crawl_state.sql`.

The desktop app prefers Tauri IPC/events. The HTTP fallback in
`frontend/src/lib/api.ts` exists only for `make api` + Vite development or the
legacy server.

## ONNX Runtime packaging

The Rust `ort` crate uses `load-dynamic` (API level 31) and does not link a
static ONNX Runtime. Production must bundle a compatible CPU shared library:

- `scripts/fetch-ort.py` downloads the pinned official Microsoft ONNX Runtime
  **1.31.0** CPU release for the current host, verifies its published SHA-256,
  and installs it into `src-tauri/resources/ort/`:
  - Linux x86_64/aarch64: `libonnxruntime.so`
  - macOS arm64: `libonnxruntime.dylib`
  - Windows x64/arm64: `onnxruntime.dll`
- Tauri bundles `resources/ort/*` (`src-tauri/tauri.conf.json`).
- Runtime discovery order (`src-tauri/src/lib.rs::configure_ort_library`):
  1. `WATCHTOWER_ORT_LIB`
  2. `ORT_DYLIB_PATH`
  3. next to the executable, `ort/`, or `resources/ort/`
  4. Tauri resource directory: root, `ort/`, or `resources/ort/`
  5. development fallbacks: `src-tauri/resources/ort/`, legacy Python venv's
     `onnxruntime/capi/`, or `PATH`

Version 1.31.0 matches the `ort api-31` feature and produces embedding parity
with the Python ONNX Runtime path used by existing databases (1.23.0 did not:
quantized/normalized vectors differed, so do not substitute arbitrary runtime
versions). Fetched libraries are gitignored and intentionally not committed.

macOS Intel note: ONNX Runtime 1.31.0 does not publish an official x86_64 macOS
build. Build/copy a compatible CPU `libonnxruntime.dylib` (for example from
source or a trusted compatible package) and bundle it as
`src-tauri/resources/ort/libonnxruntime.dylib`. Apple Silicon macOS, x86_64 and
arm64 Windows, and x86_64/arm64 Linux are covered by `fetch-ort.py`.

## Troubleshooting

- **App cannot load ONNX Runtime / embedding errors**: run
  `python3 scripts/fetch-ort.py`, or set `WATCHTOWER_ORT_LIB` to a compatible
  ORT 1.31+ CPU shared library. Check it exists in the built app's resource
  directory (`ort/` or `resources/ort/`).
- **Setup keeps asking for the model**: open the model folder and check all
  five files exist with pinned sizes; remove `.verified.json` and click
  re-check to force full hash verification. Offline: use "Offline install from
  a local model folder".
- **Download fails/offline**: retry; `.part` files are retained for `Range`
  resume. Configure `WATCHTOWER_MODEL_URLS` to point at a reachable mirror.
- **Auto Crawl will not start**: complete setup, ensure the model is verified,
  and pause/cancel any manual crawl or embed job under Advanced jobs.
- **Pause seems slow**: state shows `pausing…` until in-flight HTTP/embedding
  work cancels and leases/claims are returned; this is normally quick but is
  bounded by request timeouts.
- **SQLite busy/locked**: avoid running two heavy writers simultaneously against
  the same DB on a network filesystem; keep the DB on a local disk. Increase
  `WATCHTOWER_SQLITE_BUSY_TIMEOUT_MS` if another process is briefly writing.
- **Linux WebKitGTK missing**: install Tauri v2 prerequisites (`webkit2gtk-4.1`,
  `librsvg2`, build essentials) for your distro.
- **`yt-dlp` not found**: optional; channel seeds fall back to RSS feeds and
  recommendations still expand normally.

## Tests

```bash
# Rust core + runtime/downloader/Auto Crawl tests
ORT_DYLIB_PATH=src-tauri/resources/ort/libonnxruntime.so cargo test --workspace

# Legacy Python compatibility suite
.venv/bin/python -m pytest -q

# Live DB parity (optional, requires env vars)
WATCHTOWER_PARITY_DB=... WATCHTOWER_PARITY_GRAPH=... \
WATCHTOWER_PARITY_SEARCH=... WATCHTOWER_ONNX_PARITY_MODEL=... \
ORT_DYLIB_PATH=... cargo test -p watchtower-core --test parity_live -- --ignored
```

Frontend: `npm --prefix frontend run typecheck && npm --prefix frontend run build`.
