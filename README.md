# YouTube Watchtower

A multilingual YouTube title index that crawls itself. Start from a channel or a
video, follow the recommendation graph, and accumulate a semantic, searchable
index of videos from the same domain.

Ships as a native **Tauri v2 + Rust desktop app** (Windows, macOS, Linux) with a
first-run model download and unified **Auto Crawl** mode. The original
Python/FastAPI app remains runnable for compatibility and development. Both use
the same SQLite database and on-disk vector format.

No stored thumbnails (the UI hot-links YouTube's image CDN), no official API
key, no GPU. Single user, one machine, one SQLite file, no Docker.

---

## Stack

| Layer | Choice |
|---|---|
| Desktop shell | **Tauri v2 + Rust**, React UI via Tauri IPC/events (HTTP fallback for dev) |
| System of record | **SQLite** (WAL, one file, `watchtower.db`) |
| Lexical search | **FTS5** trigram tokenizer + trigram containment scoring |
| Vector search | **int8 vectors in the same SQLite file**, scanned in-process |
| Embeddings | ONNX int8 `gte-multilingual-base` (512d), downloaded on first run and SHA-256 verified |
| Legacy backend | **FastAPI** (`uvicorn`), kept runnable during migration |
| Frontend | **React 19 + TypeScript + Tailwind v4** (Vite, built to `frontend/dist`) |
| Services to run | none |

Design rationale lives in `PLAN.md` and `TAURI_PLAN.md`; desktop build,
packaging, data paths, and troubleshooting details live in
[`docs/DESKTOP.md`](docs/DESKTOP.md).

## What this is

- **Crawler** — focused/topical crawl over YouTube's related-video graph.
  Best-first frontier, topic-centroid relevance, hard drift gates, near-duplicate
  penalty, MMR diversification.
- **Index** — title + hashtags + chapter titles + first description lines,
  embedded with a multilingual model (512d, int8 ONNX by default). Descriptions
  are stored gzipped but never embedded.
- **Search** — dense vector + trigram lexical match, RRF fused, optional
  cross-encoder rerank, graph-boosted.

## Requirements

- Desktop app: Rust stable, Node 18+, Tauri v2 system prerequisites for your OS
  (WebView2, WKWebView, or WebKitGTK 4.1 + librsvg), and optionally Python 3 to
  run `scripts/fetch-ort.py` / the legacy server
- Legacy Python app: Python 3.11+
- Optional: `yt-dlp` on `PATH` for full channel back-catalogs
- Optional: `pip install -e ".[embed]"` for the legacy Python ONNX path

## Quickstart (desktop)

```bash
npm --prefix frontend install
python3 scripts/fetch-ort.py   # pinned ONNX Runtime CPU library for this host
npx --prefix frontend tauri dev    # or: npx --prefix frontend tauri build
```

On first launch the app downloads and verifies the embedding model (~357 MB,
never bundled into the installer), asks for an initial channel/video seed, then
opens the main UI and optionally starts Auto Crawl. `make desktop-dev` and
`make desktop-build` wrap the commands above.

### Desktop features at a glance

- **Model setup**: resumable `.part`/`Range` downloader, pinned SHA-256
  manifest, mirror fallback (Hugging Face default), progress/speed/ETA,
  cancel/retry, and offline local-folder import.
- **Auto Crawl**: indefinite crawl + concurrent embedding loops with
  Start/Pause/Resume. Pause returns leased frontier rows and claimed embedding
  rows without losing completed work; seeds added while paused queue until
  Resume, seeds added while running bootstrap immediately. Desired state and
  pending seeds persist across restarts; crash recovery reclaims stale
  leases/claims. Manual crawl/embed jobs are mutually exclusive with Auto Crawl.
- **Paths**: Windows `%APPDATA%/Watchtower/`, macOS
  `~/Library/Application Support/Watchtower/`, Linux
  `~/.local/share/watchtower/`. DB is `watchtower.db`; model cache is
  `models/gte-multilingual-base/`. Override with `WATCHTOWER_DATA_DIR`,
  `WATCHTOWER_DB_PATH`, or `WATCHTOWER_MODEL_DIR`.
- **Missing/corrupt model**: routes back to setup. Existing setup-complete
  databases get the model repair step and restore their persisted Auto Crawl
  desired state.
- **Backup**: `sqlite3 <path>/watchtower.db "VACUUM INTO 'backup.db';"` (or
  copy the DB with its `-wal`/`-shm` while closed). The model cache is
  re-downloadable.
- **Legacy Python app**: still runnable with `./run.sh`; both runtimes share
  the SQLite schema/vector format and migrations `001`–`004`.
- **ONNX Runtime packaging**: `ort` uses dynamic loading; bundle the compatible
  CPU library from `scripts/fetch-ort.py` in `src-tauri/resources/ort/`. See
  [`docs/DESKTOP.md`](docs/DESKTOP.md) for platform names, runtime discovery
  order, parity notes, and troubleshooting.

## Quickstart (legacy Python app)

```bash
./run.sh                      # bootstrap everything, serve on http://127.0.0.1:8000
```

`run.sh` creates `.env`, `.venv`, installs deps, builds the UI if missing or
stale, applies the schema, and starts the API + UI in the foreground.
Idempotent and re-runnable. Flags: `--rebuild`, `--no-install`, `--dev`
(API only, pair with `make dev-ui`), `PORT=8080 ./run.sh`.

Or step by step:

```bash
cp .env.example .env
make venv                     # .venv with core + dev deps
make ui                       # builds frontend/dist
make init                     # applies sql/sqlite/001_init.sql
make api                      # http://127.0.0.1:8000  (UI + API)
```

Then seed from the UI sidebar (or the CLI) and run the pipeline.

### Without a model download

The default embedder is `hashing`: no model, no torch, no network. It is
lexical only — no semantic or cross-lingual behaviour — but a title-only record
is immediately searchable by exact terms through the trigram layer.

```bash
make seed VALUE=UCxxxx                 # channel seed (backfills catalog)
make seed KIND=video VALUE=dQw4w9WgXcQ # or start from one video
make crawl PAGES=20                    # expand 20 pages (~400 titles)
make embed                             # drain the embed queue
make search Q="some topic"
```

Limits of `hashing`, stated plainly: semantic queries miss, dense scores are
hash-bucket noise, and the drift gate is **switched off** when this embedder is
active (the worker logs a warning) because gating on noise rejects the whole
crawl after page one.

### With real multilingual embeddings (CPU)

```bash
make install-all                       # onnxruntime + tokenizers (no torch)
export WATCHTOWER_EMBED_PROVIDER=onnx
export WATCHTOWER_EMBED_MODEL=onnx-community/gte-multilingual-base
make embed
```

That runs `gte-multilingual-base` as a 340 MB int8 ONNX graph, truncated to
512d. On a 4-core CPU it loads in ~2 s, answers a query in ~30 ms and keeps the
process around **0.7–0.9 GB RSS** (versus ~2.3 GB with fp32 torch and ~30–60 s
first search). The weights download to the Hugging Face cache on first use.

The legacy sentence-transformers path still works:
`pip install -e ".[embed-st]"`, then
`WATCHTOWER_EMBED_PROVIDER=sentence-transformers` and
`WATCHTOWER_EMBED_MODEL=Alibaba-NLP/gte-multilingual-base`.

Optionally enable the cross-encoder reranker (needs `.[embed-st]`):

```bash
export WATCHTOWER_RERANK_PROVIDER=cross-encoder
export WATCHTOWER_RERANK_MODEL=cross-encoder/mmarco-mMiniLMv2-L12-H384-v1
```

## Storage design

One file, no server, no daemon. The interesting decisions:

- **Timestamps** are unix seconds, **arrays** are JSON text, **bool** is 0/1,
  **centroids** are float32 BLOBs, **descriptions** are zlib-compressed BLOBs
  (~1.5 KB each raw; read only for the rerank pool).
- **One writer connection** guarded by an `asyncio.Lock`; `BEGIN IMMEDIATE` for
  multi-statement transactions. The crawl scheduler is the only leaser, so
  `FOR UPDATE SKIP LOCKED` was never load-bearing and is gone. `UPDATE … RETURNING`
  handles leases and frontier admission atomically.
- **Lexical layer** is an FTS5 external-content table over `videos.title` with
  `tokenize='trigram'` and triggers to keep it in sync. Candidate generation
  uses FTS5; scoring is done in Python (`app/index/trigram.py`) as trigram
  *containment* (`|A∩B|/|A|`), because Jaccard punishes long titles that contain
  the whole query and FTS5's `bm25()` rewards repeated trigrams.
- **Vectors** live in a `vectors` table (int8 BLOB + the four filter columns),
  mirrored into three numpy arrays and scanned chunk-wise with BLAS. No vector
  database, no ANN server. See `app/index/vectors.py` for the scale table:
  comfortable to ~1M vectors (~150 ms/query), degrades past ~5M.
- **Migrations**: `PRAGMA user_version`; numbered files in `sql/sqlite/`
  (`001`–`004`, including Auto Crawl persisted state/pending seed options).
- **Backup**: `VACUUM INTO 'backup.db'` for a consistent hot copy.

Single-user contract: bind `127.0.0.1`, no auth, do not put the file on a
network filesystem. WAL supports the CLI writing while the API reads.

## Commands

The CLI below belongs to the legacy Python runtime (`make api` serves the web UI
and API). Desktop commands are in [Quickstart (desktop)](#quickstart-desktop)
and `docs/DESKTOP.md`.

| command | what it does |
|---|---|
| `watchtower init-db` | apply pending `sql/sqlite/` migrations |
| `watchtower seed --kind channel --value UC...` | create a seed, backfill the channel |
| `watchtower seed --kind channel --value UC... --channel-only` | same, but stay inside that channel (no other-channel candidates) |
| `watchtower seed --kind video --value dQw4w9WgXcQ` | create a seed at one video |
| `watchtower crawl --max-pages N` | run the frontier with a page budget |
| `watchtower crawl --indefinite` | no page budget; keep running until stopped (waits when frontier is empty) |
| `watchtower embed` | drain the embedding queue |
| `watchtower refresh` | poll stale RSS channels for new uploads |
| `watchtower refresh --all` | rehit every recorded channel now (ignore stale window/limit) |
| `watchtower search "query" --debug` | hybrid search |
| `watchtower backfill-lang` | guess `lang` for rows where it is null |
| `watchtower stats` | counts, frontier, vector stats |

The crawler and embedder still work as separate processes — the crawl loop never
blocks on inference. The API also exposes them as background jobs so the UI can
drive a session without a terminal: one job per kind (crawl, embed, refresh),
so a crawl and an embed can run at the same time and each has its own stop
button; starting a second job of the same kind returns 409.

## Web UI

`make api` serves the built React app at `/` and JSON under `/api`:

- search box (press `/` to focus) with language / recency / duration / shorts filters
- result cards with **live thumbnails** loaded by the browser straight from
  `i.ytimg.com` (nothing is proxied, cached or stored in SQLite)
- clicking a card opens a detail view with the full description, upload date,
  hashtags/chapters, view count and a link to YouTube; `?v=<id>` in the URL makes
  the detail view deep-linkable and back-button friendly
- per-result score breakdown: fused score, dense, trigram, rerank, graph
- **lazy upload-date fill**: search hits and detail views with no date queue a
  background InnerTube fetch; the response is immediate and the next view
  shows the filled date (also usable by the recency filters)
- live corpus counters (videos, expanded, frontier, vectors, queue)
- pipeline buttons: crawl N pages, drain embed queue, poll RSS; crawl and embed run side by side (each kind disabled while it is running, each active job has its own **stop** button that cancels only that job and returns its frontier leases immediately); an **all channels** checkbox rehits every recorded channel in the RSS job
- **crawl ETA**: a running crawl reports pages done / target, pages per minute, progress bar and ETA; a **∞ indefinite** toggle drops the page cap and shows the ETA to drain the current frontier instead (and keeps waiting when it empties)
- "seed a crawl" form (channel id, `@handle`, or video id), with **Only this channel** for channel seeds — other channels' recommendation candidates are dropped before indexing or frontier admission
- **graph view** (`?view=graph`, `GET /api/graph`): a WebGL Sigma.js + ForceAtlas2 canvas of the traversed territory, colored by seed origin. Three channel modes — **Videos**, **Videos + channels**, **Channels only** — collapse a channel's videos into one node while preserving inter-channel links. Toggle crawl states (expanded, queued, rejected, untracked), isolated videos, and seed convergence: links between two seeds when both reach the same video through directed recommendation edges. Click videos for the existing detail modal; click channels/seeds for inspectors. Filters hide nodes without relayout; mode changes and **reheat** run the worker layout again. The projection never reads descriptions or vectors.

Dev loop: `make api` in one terminal, `make dev-ui` in another — Vite on `:5173`
proxies `/api` to `:8000`. No CORS middleware needed.

URL state is the query string: refresh, back/forward, and bookmarks all restore
the same search.

## HTTP API

| method | path | notes |
|---|---|---|
| `POST` | `/api/search` | `{q, limit, lang, channel_id, after, before, min_duration, hide_shorts, debug}` |
| `GET` | `/api/search?q=…` | same, GET form |
| `GET` | `/api/videos/{id}` | full record incl. generated indexed text |
| `GET` | `/api/videos` | recent videos, paged |
| `GET` | `/api/graph` | read-only graph projection: seeds/roots, video nodes, recommendation edges, reachable seed convergence links |
| `POST` | `/api/seeds` | `{kind, value, backfill_limit, channel_only}` — `channel_only` only valid for `kind=channel` |
| `GET` | `/api/seeds` | all seeds with frontier counts |
| `GET` | `/api/seeds/{id}/stats` | frontier histogram + rejection reasons |
| `GET` | `/api/channels` | channel list with video counts |
| `GET` | `/api/stats` | videos, edges, frontier, vector stats |
| `POST` | `/api/jobs/crawl?pages=N` | start a crawl; `pages=0` = indefinite, no page cap (409 if a crawl is already running) |
| `POST` | `/api/jobs/embed?batches=N` | drain the embed queue (runs alongside a crawl; 409 while an embed is already running) |
| `POST` | `/api/jobs/refresh?all=true` | poll RSS now (optionally every recorded channel, ignoring stale window/limit; runs alongside crawl/embed) |
| `GET` | `/api/jobs` | `active` list + `current`/`last` + per-name `jobs`, incl. live crawl `progress` (pages, rate, ETA, frontier pending) |
| `POST` | `/api/jobs/cancel?name=crawl` | stop that job (`name` optional; omitted stops every active job), release its frontier leases |
| `GET` | `/api/stream/crawl` | SSE counters |
| `GET` | `/api/health` | db + vector index health |
| `GET` | `/api/docs` | OpenAPI UI |

## How a crawl works

One `next` fetch yields the parent video plus ~20 related candidates. All 21
titles are indexed immediately; only the ones that pass the gates enter the
frontier for expansion. **Indexing and expanding are separate lifecycles**, so
the index grows ~21× faster than the crawl consumes frontier.

```
fetch next(v) ──► index 21 titles now (searchable)
              └─► score 20 candidates ──► gates ──► frontier
```

Priority:

```
fit(centroid) + parent_sim·fanout + channel_bonus + recency + popularity
  − dup_similarity − depth_penalty
```

Hard gates (these do more work than the weights):

- `cos(candidate, seed_centroid) < θ_min` → drift, rejected
- `depth > D_max` → rejected
- one channel > `channel_cap` of pending frontier → rejected
- already indexed → not admitted

A **channel-only seed** (`channel_only: true`) narrows the crawl to the seeded
channel: candidates whose channel doesn't match the parent are dropped before
embedding, indexing, edge recording or frontier admission, and the channel-cap
gate is bypassed (every candidate is that channel). Backfill + same-channel
related videos still enrich the catalogue with full metadata.

Search never feeds back into crawling: retrieval is read-only over the index.

**ETA**: `/api/jobs` reports live progress from the crawl loop. For a fixed
page budget ETA = remaining pages / average pages-per-second since start. For
an indefinite crawl ETA = current frontier pending / rate (a lower bound; the
frontier grows as new candidates are admitted). Estimates use average rate from
job start.

## Performance

Embedding is the only meaningful CPU cost. The int8 ONNX embedder runs short
queries in ~30 ms; title-only indexing averages a few docs/s per 4-core CPU
depending on title language/length (the ONNX graph is padded per batch and
longer CJK titles cost more). Re-embedding the whole corpus after a model swap
is done by inserting all ids into `embed_queue` and running `watchtower embed`.

Search is a dense scan plus an FTS5 lookup. With the `hashing` fallback at 129
vectors a query takes ~1 ms; the scan is linear in corpus size.

## Configuration

All settings use the `WATCHTOWER_` prefix. See `.env.example`.

Key knobs:

| setting | default | why it matters |
|---|---|---|
| `DB_PATH` | `data/watchtower.db` | the one file everything lives in |
| `EMBED_PROVIDER` | `hashing` | switch to `onnx` for real vectors (`onnx-community/gte-multilingual-base` int8) |
| `THETA_MIN` | `0.35` | **the most consequential setting** — drift gate |
| `DEPTH_MAX` | `8` | crawl radius around seed |
| `CHANNEL_CAP` | `0.25` | stops one channel swallowing a run |
| `MIN_REQUEST_INTERVAL` | `1.0` | politeness; lower only with proxies |
| `PIPED_URL` | empty | self-hosted fallback extractor |

## Layout

```
app/
  api/          FastAPI app, jobs runner, serves the built UI
  crawler/      scoring (pure), worker, scheduler
  extract/      title text, relative dates, language guess
  extractors/   innertube, piped, rss, yt-dlp, router
  index/        embedder, trigram, vectors, reranker, search, embed worker
  repo.py       all SQL
  graph.py      read-only graph projection for the WebGL view
  storage.py    SQLite value encoding (time, json, gzip, int8/float32)
  db.py         connection, pragmas, transaction/writer lock
frontend/       React + Tailwind UI (Vite)
sql/sqlite/     schema
tests/          pure-function, storage, retrieval and API tests
run.sh          one-command bootstrap + serve
```

## Notes and limits

- **Scraping YouTube violates its ToS.** Keep rates low, no auth cookies,
  no redistribution of stream URLs, and accept that blocks happen. This is a
  deliberate operational decision, not an implementation detail.
- The `player` endpoint is never called — only `next`. That avoids stream-URL
  handling, PO tokens, and the most bot-sensitive surface.
- Related shelves expose relative dates ("3 months ago", or the compact
  "6d ago"). They are stored as approximate and corrected when a video is
  expanded.
- `next` does not report the parent video's duration. Parent durations come
  from whichever related shelf already listed the video, and stay null
  otherwise — the `player` endpoint that would answer it is deliberately
  never called.
- Two related-item renderer shapes are live at the same time:
  `compactVideoRenderer` and `lockupViewModel`. Both are parsed; the lockup
  shape carries channel *name* but not channel id, so channel identity is
  matched on name until the video itself is expanded.
- The RSS refresh path has a hard 15-item window with no pagination. Poll at
  least every 15 minutes.
- `lang` comes from a dependency-free script/stopword guess, not fasttext.
  Swap in `lid.176` if you need accuracy on short Latin-script titles.
- **Lazy dates**: title-only rows (RSS, yt-dlp backfills, related shelves) may
  have no `published_at`; search/detail enqueue those ids for a shared-rate
  InnerTube fill, updating both `videos` and `vectors.published_at`. Failures
  are negatively cached briefly.
- The vector scan is brute force. That is honest up to ~1M vectors; past that,
  replace `VectorStore.search` with an IVF/PQ index (the interface is one
  method).

## Testing

```bash
make test
make lint
```

Tests cover scoring policy, text extraction, date parsing, RRF, InnerTube
renderer shapes, the SQLite repo (dedupe, leases, durability, gzip/JSON
round-trips), trigram scoring, the in-process vector store, and the HTTP
surface. No network, no external services — 116 tests in under four seconds.
