# YouTube Watchtower — Implementation Plan

> **Superseded in part.** The design below was written for Postgres + Qdrant.
> The shipped system is single-user and serverless: SQLite (FTS5 trigram
> lexical layer, in-process int8 vector scan) with a React + Tailwind UI.
> Everything else — crawl policy, gates, RRF, rerank, extraction, schema
> semantics, explicit rejections — is as written here. See `README.md` for the
> storage and retrieval layer as implemented.

Multilingual, continuously-crawling YouTube index with semantic search.
No thumbnails, no official API key, titles-first indexing.

Status: implemented; storage/retrieval layer adapted to SQLite (see note above).

---

## 1. Scope

Crawl YouTube starting from a channel or a video, follow the recommendation graph,
and accumulate videos from the same topical domain. Index each video's *title-side*
metadata for multilingual vector search. Serve search through a small web UI.

Explicitly **out of scope for v1**: thumbnails, video/audio download, transcripts,
comments, user accounts, search-driven crawl adaptation.

---

## 2. Locked decisions

| decision | choice | reason |
|---|---|---|
| Scale target | 10M–100M indexed videos | "huge"; drives quantization + rerank design |
| Official Data API | **not used** | no key; no 30-day storage restriction to worry about |
| Crawl adaptation from search | **none** | static, hand-tuned weights; reproducible runs |
| Extraction | InnerTube direct (primary), self-hosted Piped (fallback), yt-dlp `--flat-playlist` (back-catalog), RSS (deltas) | NewPipe/FreeTube-style dual extractor with fallback |
| `player` endpoint | **never called** | tags/streams not needed; most bot-sensitive endpoint |
| Indexed text | title + hashtags + chapter titles + first 2 description lines (~65 tokens) | recovers description signal at 25% of embedding it |
| Stored text | full description in Postgres, **unembedded** | display + future re-embed; free |
| Embedding model | Qwen3-Embedding-0.6B, 1024d, MRL-truncated to 512 | best quality/FLOP, Apache-2.0, MRL |
| CPU-only fallback | gte-multilingual-base, 768d, Apache-2.0 | simplest deploy if no GPU ever |
| Retrieval | dense top-200 → cross-encoder rerank → top-20 | descriptions read at query time, not index time |
| Reranker | `bge-reranker-v2-m3` | multilingual, purpose-trained |
| NLI | **not used** | index-time NLI is ~4× the cost of embedding the description for less information |
| Vector DB | Qdrant | named vectors, payload pre-filtering, quantization, aliases |
| System of record | Postgres | frontier, dedupe, leases, raw text |
| Task queue | Postgres `FOR UPDATE SKIP LOCKED` | no Redis needed |

---

## 3. Data sources

### 3.1 InnerTube (primary)

```
POST https://www.youtube.com/youtubei/v1/next?prettyPrint=false
{ "context": { "client": { "hl":"en", "gl":"US", "clientName":"WEB",
                           "clientVersion":"<dynamic>", "platform":"DESKTOP",
                           "utcOffsetMinutes":0 } },
  "videoId":"<id>", "contentCheckOk":true, "racyCheckOk":true }
```

Related items: `contents.twoColumnWatchNextResults.secondaryResults.secondaryResults.results[]`

**Four renderer shapes must all be handled** — this is the top source of silent breakage:

| key | meaning | action |
|---|---|---|
| `compactVideoRenderer` | normal related video | index + frontier |
| `compactRadioRenderer` | auto-generated mix (`RD…`) | optionally expand as a topical cluster |
| `compactPlaylistRenderer` | playlist | enqueue playlist, don't index |
| `lockupViewModel` | newer A/B shape, `contentType: LOCKUP_CONTENT_TYPE_VIDEO` | index + frontier |

Operational details to copy from NewPipe:
- Extract `clientVersion` at runtime (service-worker JS → HTML search page → hardcoded fallback). Never hardcode permanently.
- Generate a consent cookie to avoid `consent.youtube.com` redirects.
- Send `?prettyPrint=false`.

### 3.2 Piped (fallback)

Self-hosted `Piped-Backend` (Java 17 + NewPipeExtractor) behind Docker.
Endpoints used: `/streams/:id` (`relatedStreams[]` with exact unix `uploaded`),
`/channel/:id` + `/nextpage/channel/:id?nextpage=`, `/search`.

Purpose: automatic failover when InnerTube parsing breaks or IP-blocks.
Never depend on public instances.

### 3.3 yt-dlp (back-catalog)

`yt-dlp --flat-playlist --print "%(id)s\t%(title)s\t%(duration)s"` per channel seed.
Enumerates full history without downloads. One pass per channel, at seed time.

### 3.4 RSS (deltas)

```
https://www.youtube.com/feeds/videos.xml?channel_id=UC...
```

15 latest uploads, Atom, includes `yt:videoId`, `title`, `published`,
`media:description`, `media:statistics`. No auth, no quota.
Playlist variants: `UU` all, `UULF` no-Shorts, `UUSH` Shorts, `UULV` live.

Caveat: hard 15-item rolling window, no pagination. Poll every ≤15 min or lose
uploads from high-volume channels. `?handle=` is not supported — need the `UC…` ID.

### 3.5 Not used

- `youtubei/v1/player` — tags, stream URLs, captions. All unneeded; costs an extra
  request and is the most likely to yield a bot check.
- `youtubei/v1/search` — only as a last-resort frontier rescue, never a primary edge source.

---

## 4. Architecture

```
seed (channel | video)
      │
      ├─ yt-dlp --flat-playlist ──► full back-catalog (once)
      └─ RSS poll every 15m ──────► new uploads (forever)
      │
      ▼
┌──────────────────┐   lease    ┌────────────────┐
│  Postgres        │◄───────────│ crawler workers │  asyncio, rate-limited
│  videos          │            │  (N)            │
│  edges           │───────────►│  InnerTube → Piped fallback
│  frontier (PQ)   │  upsert    └───────┬────────┘
│  channels        │                    │ 1 fetch = 21 titles
│  seeds/centroids │                    │
└──────────────────┘                    ├──► index 21 titles now
      │ system of record                └──► push 20 to frontier
      │
      ▼
┌──────────────────┐        ┌──────────────┐
│  embed queue     │───────►│  Qdrant       │  dense (512d, int8)
│  (PG table)      │        │  alias: live  │
└──────────────────┘        └──────────────┘
                                   ▲
                                   │ dense top-200
                            ┌──────┴───────┐
                            │  FastAPI     │
                            │  + reranker  │  bge-reranker-v2-m3
                            └──────┬───────┘
                                   ▼
                              web UI
```

Key structural idea: **indexing and expanding are separate lifecycles.**

| | indexed | expanded |
|---|---|---|
| trigger | appears in any `next` response | popped from frontier by priority |
| data | title, video_id, channel, duration, approx date | + description, + its own related list |
| cost | ~0 extra requests | 1 request |
| effect | searchable | children discovered |

One `next` call yields 21 titles (1 parent + 20 candidates). At 100M indexed
videos that is roughly 5M fetches, not 100M.

---

## 5. Storage

### 5.1 Postgres schema

```sql
CREATE TABLE channels (
  channel_id     text PRIMARY KEY,
  name           text,
  last_rss_poll  timestamptz,
  rss_cursor     timestamptz,          -- newest published seen
  backfilled     boolean DEFAULT false,
  created_at     timestamptz DEFAULT now()
);

CREATE TABLE videos (
  video_id          text PRIMARY KEY,            -- 11 chars, natural dedupe key
  url               text NOT NULL,
  title             text NOT NULL,
  description       text,                        -- full, unembedded
  hashtags          text[],
  chapter_titles    text[],
  channel_id        text REFERENCES channels(channel_id),
  channel_title     text,
  published_at      timestamptz,
  published_approx  boolean DEFAULT false,       -- true if from TimeAgoParser
  duration_s        int,
  lang              text,                        -- fasttext lid.176
  category          text,
  default_lang      text,                        -- creator-declared
  view_count        bigint,
  is_short          boolean,
  indexed_at        timestamptz,
  expanded_at       timestamptz,                 -- NULL = title-only record
  extracted_by      text,                        -- innertube|piped|rss|ytdlp
  embed_model       text,
  embed_ver         int,
  embed_text_hash   text,                        -- skip re-embed if unchanged
  first_seen_at     timestamptz DEFAULT now()
);

CREATE INDEX ON videos (channel_id);
CREATE INDEX ON videos (published_at DESC);
CREATE INDEX ON videos (lang);
CREATE INDEX ON videos (expanded_at) WHERE expanded_at IS NULL;

CREATE TABLE edges (
  parent_id  text,
  child_id   text,
  source     text,          -- related|mix|uploads|playlist|topic
  weight     real,
  created_at timestamptz DEFAULT now(),
  PRIMARY KEY (parent_id, child_id, source)
);

CREATE TABLE frontier (
  video_id     text PRIMARY KEY,
  seed_id      uuid REFERENCES seeds(id),
  depth        int NOT NULL,
  parent_id    text,
  priority     real NOT NULL,
  status       text DEFAULT 'pending',   -- pending|leased|done|skipped|rejected
  lease_until  timestamptz,
  attempts     int DEFAULT 0,
  reject_reason text,
  created_at   timestamptz DEFAULT now()
);
CREATE INDEX ON frontier (status, priority DESC);
CREATE INDEX ON frontier (lease_until) WHERE status = 'leased';

CREATE TABLE seeds (
  id          uuid PRIMARY KEY,
  kind        text,            -- channel|video
  value       text,
  centroid    vector(512),     -- per-seed topic centroid
  weights     jsonb,           -- frozen scoring weights for reproducibility
  status      text DEFAULT 'active',
  created_at  timestamptz DEFAULT now()
);

CREATE TABLE embed_queue (
  video_id   text PRIMARY KEY,
  enqueued_at timestamptz DEFAULT now(),
  attempts   int DEFAULT 0
);
```

No `pgvector` extension required in v1 — `seeds.centroid` can be a plain
`real[]`/JSON if you want to avoid the dependency; only the Euclidean/EWMA
arithmetic is used, not ANN search.

### 5.2 Qdrant collection

- Point ID: `uuid5(NAMESPACE_URL, video_id)` (Qdrant requires UUID/int64; YouTube IDs are base64-ish).
- Named vector `dense`: 512 dims, Cosine, int8 quantized with rescore.
- Payload indexes: `channel_id` (keyword), `lang` (keyword), `published_at` (integer unix), `duration_s` (integer), `is_short` (bool).
- Payload fields (keep lean, ~200 B): `video_id`, `url`, `title`, `channel_title`, `published_at`, `lang`.
- Full description **not** in Qdrant — Postgres only.
- Collection alias `videos_live` → blue/green rebuilds never change the query path.

Quantization policy:

| corpus | vectors | index |
|---|---|---|
| < 10M | 512d int8 | scalar int8, `rescore: true` |
| 10M–30M | 512d int8 | int8 on disk, HNSW on disk |
| > 30M | 512d binary | binary + `oversampling: 3` + int8 rescore |

Sizing at 100M × 512d: int8 = 51 GB, binary = 6.4 GB, plus ~1.3 GB HNSW links
per 10M and ~20 GB payload. Binary is what makes one box viable.

---

## 6. Embedding and retrieval

### 6.1 Indexed text construction

```
indexed_text = title
             + " " + " ".join(hashtags)
             + " " + " ".join(chapter_titles)
             + " " + first_two_nonempty_lines(description)
```

~65 tokens typical. No truncation needed (cap at 128 tokens defensively).

Rationale: descriptions are mostly sponsor blocks, social links, and chapter
lists. The chapter titles and hashtags carry the actual topic words; the rest is
noise that dilutes a short title.

### 6.2 Embedding

- Model: `Qwen3-Embedding-0.6B`, fp16 on GPU / ONNX int8 on CPU.
- Take 1024d output, MRL-truncate to 512, renormalize.
- Batch 64–128. Title-only inputs are memory-bandwidth bound, not FLOP bound.
- Backfill estimates: ~3 h per 100M on a rented 4090; ~1–2 days on a 32-core CPU with a small model.
- Steady state (≤ 1.7M/day) is comfortably CPU-only. **GPU is a backfill tool, not a serving requirement.**
- `embed_text_hash` prevents rework when a title is re-seen unchanged.

### 6.3 Query path

```
1. embed query (same model, same 512d truncation)
2. Qdrant: dense top-200, with filters (lang, date range, channel, duration)
3. Postgres: SELECT description FROM videos WHERE video_id = ANY($1)   [one roundtrip]
4. rerank 200 × (query, title + description[:1000]) with bge-reranker-v2-m3
5. return top 20 with payload from Qdrant
```

Cost: ~18 GFLOP per query, independent of corpus size. ~100 ms on GPU, ~200 ms
on a multicore CPU with ONNX. This is the only place a GPU still earns its keep
at 100M scale.

No NLI. Cross-encoder reranking over stored descriptions dominates index-time
NLI on both cost and quality — the reranker sees the full description at full
length, which NLI cannot (512-token sentence-level models truncate exactly where
chapter titles live).

Multilingual: the encoder and reranker are both multilingual, so queries in one
language retrieve documents in another. No query-language detection needed.
Store `lang` for filtering and for an optional same-language boost only.

### 6.4 Migration

Blue/green only. New collection → backfill from Postgres `title + hashtags + …`
→ validate recall on a 200-pair hand-labeled set → swap alias. Keep the old
collection for one week. This must be routine, not an incident, because every
model upgrade is a full rebuild.

---

## 7. Crawler algorithm

Focused/topical crawler: best-first frontier with topic-drift control.

### 7.1 Priority score

Per-seed centroid `μ` = EWMA over embeddings of accepted videos (`α ≈ 0.01–0.05`).

```
priority(c) =
    w_fit    * cos(e_c, μ_seed)                        # topical fit
  + w_parent * cos(e_c, e_parent) * fanout(parent)     # edge confidence
  + w_chan   * same_channel_bonus(c)
  + w_fresh  * exp(-(now - published_at) / τ)
  + w_pop    * log1p(view_count) / 20
  - w_dup    * max_{x ∈ indexed} cos(e_c, e_x)         # near-dup / reupload
  - w_depth  * depth
```

Frozen starting weights: `w_fit 1.0`, `w_parent 0.5`, `w_chan 0.3`, `w_fresh 0.2`,
`w_pop 0.1`, `w_dup 0.8`, `w_depth 0.15`, `τ = 365 days`.
Stored in `seeds.weights` so runs are reproducible.

### 7.2 Hard gates (not weights)

These do the actual work of keeping the crawl focused:

- `cos(e_c, μ_seed) < θ_min` → reject, `reject_reason = 'drift'`
- `depth > D_max` → reject, `reject_reason = 'depth'`
- single channel > X% of admissions in a window → reject, `reject_reason = 'channel_cap'`
- already indexed → skip admission, still record the edge

Tune `θ_min` and `D_max` on the first 5–10k videos. `θ_min` is the single most
consequential knob in the system.

### 7.3 Selection: diversify, don't argmax

Take top-K (K≈50) by score, then re-rank within the batch for diversity and
softmax-sample with temperature `T`:

```
final = score - λ * max_{x ∈ picked_this_batch} cos(e_c, e_x)
```

Reason: YouTube's related shelf is a recommendation bubble. Argmax walks one
popular chain and yields hundreds of near-identical videos. Sampling from a
diversified top-K is what makes "same domain keeps piling up" actually happen
instead of re-walking one chain.

### 7.4 Edge sources, ranked

1. Channel `uploads` playlist (via yt-dlp flat-playlist) — exhaustive, deterministic. Always first for a channel seed.
2. `next` related shelf — highest volume, ~20 edges/fetch. Weight auto-generated *topic* shelves higher for expansion, `watchNext` higher for depth.
3. Same-channel playlists.
4. Auto-generated mixes (`compactRadioRenderer`) — topical clusters.
5. `youtubei/v1/search` — rescue only, when frontier is starving.

### 7.5 Loop

```
tick:
  rows = SELECT * FROM frontier
         WHERE status='pending' AND priority >= θ_floor
         ORDER BY priority DESC
         LIMIT N
         FOR UPDATE SKIP LOCKED
  → status='leased', lease_until = now() + 60s

worker(row):
  try:
    data = innertube_next(row.video_id)
  except ParseError | Blocked:
    extractor.mark_degraded()
    data = piped.stream(row.video_id)          # fallback
  v = parse_parent(data)
  upsert videos(v)                             # now expanded
  enqueue_embed(v)
  for child in related(data):
    insert edges(parent=v, child, source, weight)
    record candidate title for immediate indexing
    if gates_pass(child):
      upsert frontier(child, priority=score(child), seed_id, depth=parent.depth+1)
  μ_seed = ewma(μ_seed, mean(embedding(accepted)))
  row.status = 'done'
```

Failure handling: `attempts++`, exponential backoff on `lease_until`, skip after
5 attempts with `reject_reason = 'failed'`.

### 7.6 Stop criteria

"Indefinitely" is a scheduler property, not a loop condition. Run as a
long-lived service over a shared frontier:

- seed idle when top priority < `θ_floor` → back off, re-poll later
- marginal-gain check: unique embeddings added per 100 pages < ε → idle seed
- hard budgets per seed: pages, wall clock, daily cap
- a global re-arm job re-prioritizes idle seeds when RSS discovers new uploads

### 7.7 Politeness and robustness

- Global + per-host token bucket; adaptive concurrency; jittered exponential backoff on 429/5xx.
- Consent cookie persisted; regenerate on redirect to `consent.youtube.com`.
- Circuit breaker: N consecutive parse failures / bot checks → drop concurrency, cool down, flip extractor to fallback, alert.
- Below ~5 req/s a single residential IP usually survives. Above that, proxies.
- Persist trimmed raw response per expanded video (`videos.raw` jsonb, optional) so re-parse and re-embed never require re-crawl. Cheap insurance.

---

## 8. Refresh pipeline

Independent of the crawler; keeps the index fresh without touching the graph.

```
every 15 min per active channel:
  GET feeds/videos.xml?channel_id=…      (or playlist_id=UULF… for no-Shorts)
  for entry with published > rss_cursor:
    upsert video (title, description, published, channel, views)
    enqueue_embed(video)
    also push to frontier at elevated priority (new uploads are high-quality edges)
  rss_cursor = max(published)
```

RSS is the cheapest high-reliability signal available: no auth, no quota,
no InnerTube fragility. It carries the entire "freshness" requirement.

---

## 9. Backend

```
youtube-watchtower/
  backend/
    app/
      api/            routers: /search /videos /seeds /channels /stats
      db/             asyncpg or SQLAlchemy 2.0 async, Alembic migrations
      crawler/        innertube.py, piped.py, ytdlp.py, rss.py, frontier.py, scoring.py, worker.py
      index/          embeddings.py, qdrant.py, rerank.py, reembed.py
      extract/        title_text.py (hashtags, chapters, first-lines), timeago.py
    pyproject.toml
  frontend/
  compose.yaml        postgres + qdrant (+ optional infinity)
```

- FastAPI, `httpx.AsyncClient` shared across workers.
- No Redis: frontier and embed queue are Postgres tables using `SKIP LOCKED`.
- Embedding runs as a separate process consuming `embed_queue` — never inline in
  the crawl loop. This lets crawl throughput run ahead of the embedding service.
- Reranker served separately (same process pool as the API, or a small sidecar).

### Endpoints

| method | path | notes |
|---|---|---|
| `POST` | `/search` | `{q, lang?, channel_id?, after?, before?, min_duration?, limit}` |
| `GET` | `/videos/{id}` | full record, lazily fetches description if missing |
| `POST` | `/seeds` | `{kind: channel\|video, value}` → creates seed + centroid |
| `GET` | `/seeds/{id}/stats` | frontier depth histogram, admission rate, drift rejections |
| `GET` | `/channels` | for the refresh scheduler UI |
| `GET` | `/stream/crawl` | SSE live crawl progress |
| `GET` | `/health/extractors` | per-extractor error rate, degraded flags |

---

## 10. Frontend

Small SPA (React/Vite or SvelteKit).

- Search box, filter chips (language, channel, date range, duration, hide Shorts).
- Result cards: title, channel, published date, duration, matched language badge.
- **"Expand from this"** button on each result → `POST /seeds` with that video.
  This closes the loop and makes the crawler feel purposeful.
- Crawl dashboard: per-seed frontier size, admission rate, drift rejections,
  extractor health, indexing lag (unembedded queue depth).

---

## 11. Capacity and cost

Assumes 100M indexed videos, 65-token inputs.

| resource | estimate |
|---|---|
| indexed text in Postgres | ~15–25 GB (titles + arrays), descriptions excluded mid-crawl |
| full descriptions in Postgres | 100–300 GB compressed, only for expanded videos (≈20M) |
| Qdrant 512d binary | 6.4 GB + ~13 GB HNSW + ~20 GB payload |
| Qdrant 512d int8 (alternative) | 51 GB + HNSW |
| RAM to serve 100M on one box | 64–128 GB with binary + on-disk payload |
| backfill embedding, rented 4090 | ~3 h, ~$2 |
| backfill embedding, 32-core CPU | ~1–2 days |
| steady-state embedding | CPU only |
| rerank per query | ~18 GFLOP, ~100–200 ms |

The reshape that matters: index-time compute is nearly free because titles are
short; the entire quality budget is spent on ~200 documents per query.

---

## 12. Risks

| risk | mitigation |
|---|---|
| **YouTube ToS prohibits scraping** | operational/legal decision to make consciously. Keep rates low, no auth cookies, no redistribution of stream URLs, respect takedowns, accept that IP blocks will happen. |
| InnerTube shape churn (A/B) | handle all four renderer shapes; auto-fallback to Piped; health endpoint + alerting; never let a parse change fail silently |
| IP blocks / captive consent | token buckets, consent cookie, circuit breaker, proxies above ~5 req/s |
| RSS 15-item window | poll ≤15 min; yt-dlp flat-playlist as periodic reconciliation |
| Piped/Invidious licensing (AGPL/GPL) | keep the boundary at HTTP — consume the self-hosted service, never link the Java extractor into your code |
| Model upgrade = full re-embed | raw text always retained; blue/green collections; aliases from day one |
| Title-only quality on lecture/documentary content | reranker reads the stored description, so the loss is largely recovered at query time |
| Tag-stuffing / clickbait | title-only + channel prior + near-dup penalty; no reliance on creator-supplied tags |
| Near-duplicate reuploads inflating the index | normalized-title exact check + `w_dup` embedding-distance penalty |

---

## 13. Build phases

**Phase 0 — spike (½–1 day).** InnerTube `next` fetch + parse all four renderer
shapes. Confirm 20 related items come back. Embed 1k titles, run 20 real queries
against Qdrant, eyeball quality. If retrieval is bad here, nothing downstream
matters.

**Phase 1 — skeleton.** Postgres schema + migrations. Naive BFS over one video
seed, no vectors, no scoring. Prove frontier, leases, dedupe, edge recording.

**Phase 2 — index.** Title-text extraction (hashtags, chapters, first lines).
Qwen3 embedding service + `embed_queue`. Qdrant collection + alias. Searchable
by dense vector alone.

**Phase 3 — crawl quality.** Centroid scoring, hard gates, near-dup penalty, MMR
sampling. Tune `θ_min`, `D_max`, weights on 5–10k videos. Add `next`-response
title indexing (21-per-fetch) to decouple indexed vs expanded.

**Phase 4 — retrieval quality.** Cross-encoder rerank over stored descriptions.
Build the 200-pair multilingual hand-labeled eval set. Measure nDCG at each stage
(dense → +rerank) and record the numbers.

**Phase 5 — operations.** Piped fallback, RSS refresh scheduler, yt-dlp
back-catalog, extractor health, crawl dashboard, blue/green re-embed tooling.

**Phase 6 — UI.** Search page, filters, "expand from this", crawl dashboard.

---

## 14. Open decisions

These do not block Phase 0–2 but must be settled before Phase 3–4:

1. **GPU availability.** Any GPU at all, or CPU-only with occasional rental?
   → decides whether the embed service is a container or a spot instance, and
   whether the reranker runs locally or is skipped in v1.
2. **Corpus ceiling.** 10M or 100M? → decides int8 vs binary quantization, and
   whether the index is one node or sharded.
3. **Description retention policy.** Store full descriptions for all expanded
   videos, or truncate at 2000 chars? Affects disk and rerank latency.
4. **Shorts policy.** Index Shorts, or filter via `is_short` / `UULF` feeds?
   Shorts-heavy channels will otherwise dominate a seed's frontier.
5. **Public or private deployment.** Public serving changes the legal posture on
   storing YouTube metadata, and adds rate limiting on `/search`.

---

## 15. Explicit rejections

Recorded so they don't get re-litigated:

- **Data API v3** — no key; 30-day storage restriction incompatible with a
  permanent index; `snippet.tags` is owner-only anyway.
- **Embedding descriptions** — 8–10× compute for mostly-boilerplate signal that
  is better read by a reranker at query time.
- **Index-time NLI / zero-shot classification** — ~4× the cost of embedding the
  description, produces only the labels you thought of in advance, and the models
  are sentence-level while descriptions are document-level.
- **`youtubei/v1/player`** — only needed for tags, streams, captions; none are in
  scope; highest bot-detection surface.
- **Thumbnails** — 20–50 KB each = 20–50 GB per 1M videos.
- **BGE-M3 sparse vectors** — a learned-sparse inverted index over 100M docs often
  exceeds the dense index in memory, and the reranker recovers most of the
  lexical benefit. Revisit only if exact-name matching proves insufficient.
- **Vector DB as crawl queue** — frontier needs leases, priority ordering, and
  retry bookkeeping. Postgres `SKIP LOCKED`, not Qdrant.
