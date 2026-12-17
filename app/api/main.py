"""HTTP API.

All JSON lives under `/api/*`. Everything else falls through to the built
React app, so the whole thing is one process and one port:

    uvicorn app.api.main:app --port 8000

No CORS middleware: in development Vite proxies `/api` to here, in production
this process serves both.
"""

from __future__ import annotations

import asyncio
import json
import logging
from contextlib import asynccontextmanager
from datetime import datetime
from pathlib import Path

from fastapi import FastAPI, HTTPException, Query
from fastapi.middleware.gzip import GZipMiddleware
from fastapi.responses import FileResponse, HTMLResponse, JSONResponse, StreamingResponse
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel, Field

from app import repo
from app.api.jobs import JobRunner
from app.config import get_settings
from app.db import Database
from app.extract.title_text import build_indexed_text
from app.index.embedder import get_embedder
from app.index.rerank import get_reranker
from app.index.search import SearchEngine, SearchFilters
from app.index.vectors import VectorStore

log = logging.getLogger(__name__)

FRONTEND_DIST = Path(__file__).resolve().parents[2] / "frontend" / "dist"


class SearchRequest(BaseModel):
    q: str = Field(min_length=1, max_length=512)
    limit: int = Field(default=20, ge=1, le=100)
    lang: str | None = None
    channel_id: str | None = None
    after: datetime | None = None
    before: datetime | None = None
    min_duration: int | None = Field(default=None, ge=0)
    hide_shorts: bool = False
    debug: bool = False


class SeedRequest(BaseModel):
    kind: str = Field(pattern="^(channel|video)$")
    value: str = Field(min_length=1, max_length=200)
    backfill_limit: int | None = Field(default=None, ge=1)
    channel_only: bool = False


def create_app() -> FastAPI:
    settings = get_settings()
    state: dict = {}

    @asynccontextmanager
    async def lifespan(app: FastAPI):
        from app.logging import migrate

        db = Database(settings.db_path, busy_timeout_ms=settings.sqlite_busy_timeout_ms)
        await db.connect()
        applied = await migrate(db)
        if applied:
            log.info("applied sqlite migrations: %s", applied)
        store = VectorStore(db, dim=settings.embed_dim)
        await store.ensure_collection()
        embedder = get_embedder(
            settings.embed_provider,
            model=settings.embed_model,
            dim=settings.embed_dim,
            batch_size=settings.embed_batch,
            version=settings.embed_version,
        )
        reranker = get_reranker(
            settings.rerank_provider,
            model=settings.rerank_model,
            max_chars=settings.rerank_max_chars,
        )
        engine = SearchEngine(settings, db, store, embedder, reranker)
        from app.extractors.router import ExtractorRouter

        router = ExtractorRouter.build(
            hl=settings.hl,
            gl=settings.gl,
            min_interval=settings.min_request_interval,
            timeout=settings.fetch_timeout,
            piped_url=settings.piped_url,
        )
        state.update(
            db=db,
            store=store,
            embedder=embedder,
            reranker=reranker,
            engine=engine,
            router=router,
            jobs=JobRunner(),
        )
        from app.index.date_fill import DateFiller

        date_filler = DateFiller(db, store, router)
        state["date_filler"] = date_filler
        date_filler.start()
        log.info("api ready (db=%s, vectors=%d)", settings.db_path, len(store._ids))
        try:
            yield
        finally:
            await date_filler.close()
            await state["jobs"].shutdown()
            await router.close()
            await store.close()
            await db.close()

    app = FastAPI(
        title="YouTube Watchtower",
        version="0.2.0",
        lifespan=lifespan,
        docs_url="/api/docs",
        openapi_url="/api/openapi.json",
    )
    # The graph projection is a few MB of JSON at 10k videos; gzip keeps the
    # loopback fetch quick without changing the payload shape.
    app.add_middleware(GZipMiddleware, minimum_size=1024)

    # --- health ------------------------------------------------------------

    @app.get("/api/health")
    async def health():
        return {
            "ok": True,
            "db": await state["db"].health(),
            "index": await state["store"].stats(),
            "settings": {
                "embed_provider": settings.embed_provider,
                "embed_model": settings.embed_model,
                "embed_dim": settings.embed_dim,
                "rerank_provider": settings.rerank_provider,
            },
        }

    def _start(name: str, params: dict, factory, *, progress: dict | None = None) -> dict:
        runner: JobRunner = state["jobs"]
        try:
            job = runner.start(name, factory, params, progress=progress)
        except RuntimeError as exc:
            raise HTTPException(status_code=409, detail=str(exc)) from exc
        return job.as_dict()

    @app.get("/api/health/extractors")
    async def extractor_health():
        return {"extractors": state["router"].health()}

    # --- search ------------------------------------------------------------

    def _hit_payload(hit) -> dict:
        return {
            "video_id": hit.video_id,
            "url": hit.url,
            "title": hit.title,
            "channel_id": hit.channel_id,
            "channel_title": hit.channel_title,
            "published_at": hit.published_at.isoformat() if hit.published_at else None,
            "duration_s": hit.duration_s,
            "lang": hit.lang,
            "is_short": hit.is_short,
            "score": hit.score,
            "dense_score": hit.dense_score,
            "trigram_score": hit.trigram_score,
            "rerank_score": hit.rerank_score,
            "graph_score": hit.graph_score,
        }

    async def _run_search(request: SearchRequest) -> dict:
        from app.index.search import SearchDebug

        debug_box = SearchDebug() if request.debug else None
        hits = await state["engine"].search(
            request.q,
            limit=request.limit,
            filters=SearchFilters(
                lang=request.lang,
                channel_id=request.channel_id,
                after=request.after,
                before=request.before,
                min_duration=request.min_duration,
                hide_shorts=request.hide_shorts,
            ),
            debug=debug_box,
        )
        payload = {
            "query": request.q,
            "count": len(hits),
            "results": [_hit_payload(hit) for hit in hits],
        }
        missing_dates = [hit.video_id for hit in hits if hit.published_at is None]
        if missing_dates:
            state["date_filler"].enqueue(missing_dates)
        if debug_box is not None:
            payload["debug"] = {
                "dense": debug_box.dense,
                "trigram": debug_box.trigram,
                "fused": debug_box.fused,
                "reranked": debug_box.reranked,
                "timings_ms": debug_box.timings_ms,
            }
        return payload

    @app.post("/api/search")
    async def search(request: SearchRequest):
        return await _run_search(request)

    @app.get("/api/search")
    async def search_get(
        q: str = Query(min_length=1, max_length=512),
        limit: int = Query(default=20, ge=1, le=100),
        lang: str | None = None,
        channel_id: str | None = None,
        min_duration: int | None = Query(default=None, ge=0),
        hide_shorts: bool = False,
        debug: bool = False,
    ):
        return await _run_search(
            SearchRequest(
                q=q,
                limit=limit,
                lang=lang,
                channel_id=channel_id,
                min_duration=min_duration,
                hide_shorts=hide_shorts,
                debug=debug,
            )
        )

    # --- videos ------------------------------------------------------------

    @app.get("/api/videos/{video_id}")
    async def get_video(video_id: str):
        row = await repo.get_video(state["db"], video_id)
        if row is None:
            raise HTTPException(status_code=404, detail="video not found")
        if row.get("published_at") is None:
            state["date_filler"].enqueue([video_id])
        text = build_indexed_text(
            row["title"], row.get("description"), channel_title=row.get("channel_title")
        )
        row["indexed_text"] = text.text
        return row

    @app.get("/api/videos")
    async def list_videos(
        limit: int = Query(default=20, ge=1, le=200),
        offset: int = Query(default=0, ge=0),
        channel_id: str | None = None,
    ):
        sql = (
            "SELECT video_id, url, title, channel_id, channel_title, published_at, "
            "duration_s, lang, is_short, expanded_at, first_seen_at FROM videos"
        )
        args: list = []
        if channel_id:
            sql += " WHERE channel_id = ?"
            args.append(channel_id)
        sql += " ORDER BY first_seen_at DESC LIMIT ? OFFSET ?"
        args.extend([limit, offset])
        from app.repo import decode_rows

        rows = await state["db"].fetch(sql, tuple(args))
        return {"count": len(rows), "results": decode_rows(rows)}

    # --- seeds -------------------------------------------------------------

    @app.post("/api/seeds")
    async def create_seed(request: SeedRequest):
        from app.crawler.scheduler import bootstrap_seed

        if request.channel_only and request.kind != "channel":
            raise HTTPException(
                status_code=400, detail="channel_only is only valid for channel seeds"
            )
        return await bootstrap_seed(
            state["db"],
            settings,
            state["store"],
            state["embedder"],
            kind=request.kind,
            value=request.value,
            backfill_limit=request.backfill_limit,
            channel_only=request.channel_only,
        )

    @app.get("/api/seeds")
    async def list_seeds():
        return {"seeds": await repo.list_seeds(state["db"])}

    @app.get("/api/seeds/{seed_id}/stats")
    async def seed_stats(seed_id: str):
        seed = await repo.get_seed(state["db"], seed_id)
        if seed is None:
            raise HTTPException(status_code=404, detail="seed not found")
        rows = await state["db"].fetch(
            """
            SELECT status, count(*) AS n, avg(priority) AS avg_priority
            FROM frontier WHERE seed_id = ? GROUP BY status
            """,
            (seed_id,),
        )
        rejects = await state["db"].fetch(
            """
            SELECT reject_reason, count(*) AS n FROM frontier
            WHERE seed_id = ? AND reject_reason IS NOT NULL
            GROUP BY reject_reason
            """,
            (seed_id,),
        )
        return {
            "seed": {
                "id": seed.id,
                "kind": seed.kind,
                "value": seed.value,
                "channel_only": seed.channel_only,
                "has_centroid": seed.centroid is not None,
                "status": seed.status,
            },
            "frontier": {
                row["status"]: {"count": int(row["n"]), "avg_priority": row["avg_priority"]}
                for row in rows
            },
            "rejections": {row["reject_reason"]: int(row["n"]) for row in rejects},
        }

    # --- channels ----------------------------------------------------------

    @app.get("/api/channels")
    async def list_channels(limit: int = Query(default=50, ge=1, le=500)):
        from app.repo import decode_rows

        rows = await state["db"].fetch(
            """
            SELECT c.channel_id, c.name, c.last_rss_poll, c.rss_cursor, c.backfilled,
                   count(v.video_id) AS videos
            FROM channels c
            LEFT JOIN videos v ON v.channel_id = c.channel_id
            GROUP BY c.channel_id
            ORDER BY videos DESC
            LIMIT ?
            """,
            (limit,),
        )
        return {"channels": decode_rows(rows)}

    # --- graph --------------------------------------------------------------

    @app.get("/api/graph")
    async def graph():
        from app.graph import build_graph

        return await build_graph(state["db"])

    # --- stats -------------------------------------------------------------

    @app.get("/api/stats")
    async def stats():
        return {
            "videos": await repo.video_counts(state["db"]),
            "edges": await repo.edge_count(state["db"]),
            "frontier": await repo.frontier_stats(state["db"]),
            "index": await state["store"].stats(),
            "seeds": await repo.list_seeds(state["db"]),
        }

    @app.get("/api/stream/crawl")
    async def stream_crawl():
        async def events():
            while True:
                counts = await repo.video_counts(state["db"])
                frontier = await repo.frontier_stats(state["db"])
                payload = {"videos": counts, "frontier": frontier}
                yield "data: " + json.dumps(payload, default=str) + "\n\n"
                await asyncio.sleep(5)

        return StreamingResponse(events(), media_type="text/event-stream")

    # --- jobs (cockpit controls) -------------------------------------------

    @app.post("/api/jobs/crawl")
    async def start_crawl(pages: int = Query(default=20, ge=0, le=5000)):
        """Start a crawl. `pages=0` means no page limit: run indefinitely."""
        from app.crawler.scheduler import crawl

        indefinite = pages == 0
        progress: dict = {}
        return _start(
            "crawl",
            {"pages": pages, "indefinite": indefinite},
            lambda: crawl(
                settings,
                state["db"],
                state["store"],
                state["embedder"],
                state["router"],
                max_pages=None if indefinite else pages,
                indefinite=indefinite,
                progress=progress,
            ),
            progress=progress,
        )

    @app.post("/api/jobs/embed")
    async def start_embed(batches: int = Query(default=20, ge=1, le=10000)):
        from app.index.embed_worker import run as embed_run

        return _start(
            "embed",
            {"batches": batches},
            lambda: embed_run(
                settings,
                state["db"],
                state["store"],
                state["embedder"],
                max_batches=batches,
            ),
        )

    @app.post("/api/jobs/refresh")
    async def start_refresh(all_channels: bool = Query(default=False, alias="all")):
        from app.refresh import refresh_once

        limit = None if all_channels else 50
        return _start(
            "refresh",
            {"limit": limit, "all_channels": all_channels},
            lambda: refresh_once(
                settings,
                state["db"],
                state["store"],
                state["embedder"],
                limit=limit,
                stale_minutes=0,
                all_channels=all_channels,
            ),
        )

    @app.get("/api/jobs")
    async def jobs_status():
        return state["jobs"].snapshot()

    @app.post("/api/jobs/cancel")
    async def cancel_job(name: str | None = Query(default=None)):
        """Stop the named running job, or every running job. No-op when idle."""
        cancelled = await state["jobs"].cancel(name)
        snapshot = state["jobs"].snapshot()
        snapshot["cancelled"] = cancelled
        return snapshot

    # --- frontend ----------------------------------------------------------

    assets = FRONTEND_DIST / "assets"
    if assets.is_dir():
        app.mount("/assets", StaticFiles(directory=assets), name="assets")

    @app.get("/{path:path}", include_in_schema=False)
    async def spa(path: str):
        index = FRONTEND_DIST / "index.html"
        if path.startswith("api/"):
            raise HTTPException(status_code=404, detail="not found")
        candidate = (FRONTEND_DIST / path).resolve()
        if path and candidate.is_file() and candidate.is_relative_to(FRONTEND_DIST):
            return FileResponse(candidate)
        if index.is_file():
            return FileResponse(index)
        return HTMLResponse(
            "<h1>frontend not built</h1>"
            "<p>Run <code>make ui</code> (or <code>cd frontend &amp;&amp; npm install &amp;&amp; npm run build</code>).</p>",
            status_code=503,
        )

    @app.exception_handler(Exception)
    async def unhandled(request, exc):  # pragma: no cover - safety net
        log.exception("unhandled error")
        return JSONResponse(status_code=500, content={"detail": str(exc)})

    return app


app = create_app()

__all__ = ["app", "create_app"]
