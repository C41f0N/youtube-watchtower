"""Frontier scheduler and seed bootstrap.

`crawl` runs a long-lived loop: lease up to N frontier items, expand them
concurrently, reclaim expired leases, repeat. It stops on a page budget or when
the frontier's top priority falls below the floor.
"""

from __future__ import annotations

import asyncio
import logging
import time

from app import repo
from app.config import Settings
from app.crawler.worker import CrawlerWorker
from app.db import Database
from app.extractors.rss import RssExtractor
from app.extractors.ytdlp import YtDlpExtractor
from app.extractors.ytdlp import available as ytdlp_available
from app.index.embedder import Embedder
from app.index.vectors import VectorStore
from app.repo import DEFAULT_WEIGHTS

log = logging.getLogger(__name__)


async def bootstrap_seed(
    db: Database,
    settings: Settings,
    store: VectorStore,
    embedder: Embedder,
    *,
    kind: str,
    value: str,
    backfill_limit: int | None = None,
    channel_only: bool = False,
) -> dict:
    """Create a seed and populate the frontier.

    Channel seeds get a full back-catalog walk (yt-dlp) or an RSS snapshot as a
    fallback. Video seeds start at that video with maximum priority.

    `channel_only` scopes a channel seed to that channel: the worker drops
    candidates from every other channel before indexing or admitting them, so
    the crawl never leaves the seeded channel's catalogue.
    """
    if channel_only and kind != "channel":
        raise ValueError("channel_only is only valid for channel seeds")

    existing = await repo.find_active_seed(
        db, kind=kind, value=value, channel_only=channel_only
    )
    seed_id = existing or await repo.create_seed(
        db,
        kind=kind,
        value=value,
        weights=DEFAULT_WEIGHTS,
        channel_only=channel_only,
    )
    result = {
        "seed_id": seed_id,
        "kind": kind,
        "value": value,
        "channel_only": channel_only,
        "reused": bool(existing),
        "admitted": 0,
        "indexed": 0,
    }

    if kind == "video":
        await repo.frontier_admit(
            db,
            video_id=value,
            seed_id=seed_id,
            depth=0,
            parent_id=None,
            priority=1.0,
        )
        result["admitted"] = 1
        return result

    if kind != "channel":
        raise ValueError(f"unknown seed kind: {kind}")

    entries: list[dict] = []
    source = "rss"

    if ytdlp_available():
        try:
            ytdlp = YtDlpExtractor(limit=backfill_limit)
            entries = await ytdlp.channel_videos(value)
            source = "ytdlp"
            await repo.mark_channel_backfilled(db, value)
        except Exception as exc:  # noqa: BLE001
            log.warning("yt-dlp backfill failed for %s: %s", value, exc)

    if not entries:
        rss = RssExtractor()
        try:
            entries = await rss.channel_feed(value)
        finally:
            await rss.close()

    if not entries:
        log.warning("no videos found for channel %s", value)
        return result

    from app.models import Candidate

    candidates: list[Candidate] = []
    for entry in entries:
        candidates.append(
            Candidate(
                video_id=entry["video_id"],
                title=entry["title"],
                channel_id=entry.get("channel_id") or value,
                channel_title=entry.get("channel_title"),
                duration_s=entry.get("duration_s"),
                published_at=entry.get("published_at"),
                published_approx=bool(entry.get("published_approx", True)),
                view_count=entry.get("view_count"),
                source=source,
            )
        )

    new_ids = await repo.save_indexed_videos(db, candidates, extracted_by=source)
    await repo.enqueue_embed(db, new_ids)
    result["indexed"] = len(new_ids)

    for rank, candidate in enumerate(candidates):
        priority = 1.0 - min(0.9, rank / max(1, len(candidates)))
        admitted = await repo.frontier_admit(
            db,
            video_id=candidate.video_id,
            seed_id=seed_id,
            depth=0,
            parent_id=None,
            priority=priority,
        )
        if admitted:
            result["admitted"] += 1

    return result


def _crawl_progress(
    *,
    pages: int,
    admitted: int,
    rejected: int,
    errors: int,
    max_pages: int | None,
    indefinite: bool,
    frontier_pending: int,
    elapsed_s: float,
) -> dict:
    """Progress + ETA snapshot for a running crawl.

    ETA is a simple average-rate projection from elapsed time:
      * fixed page budget -> remaining target pages / rate ("target")
      * indefinite        -> current frontier drain / rate ("frontier").
        This is a lower bound that moves as new candidates are admitted;
        the UI labels it as draining the current frontier.
    """
    elapsed = max(elapsed_s, 1e-9)
    rate = pages / elapsed if pages > 0 else 0.0  # pages per second
    eta_s: float | None = None
    eta_basis: str | None = None
    if rate > 0 and pages > 0:
        if max_pages is not None:
            eta_s = max(max_pages - pages, 0) / rate
            eta_basis = "target"
        else:
            eta_s = max(frontier_pending, 0) / rate
            eta_basis = "frontier"
    return {
        "pages": pages,
        "target_pages": max_pages,
        "indefinite": indefinite,
        "admitted": admitted,
        "rejected": rejected,
        "errors": errors,
        "frontier_pending": frontier_pending,
        "elapsed_s": round(elapsed, 2),
        "pages_per_minute": round(rate * 60, 2),
        "eta_s": round(eta_s, 1) if eta_s is not None else None,
        "eta_basis": eta_basis,
    }


async def crawl(
    settings: Settings,
    db: Database,
    store: VectorStore,
    embedder: Embedder,
    router,
    *,
    max_pages: int | None = None,
    indefinite: bool = False,
    idle_sleep: float = 5.0,
    progress: dict | None = None,
) -> dict:
    """Crawl the frontier.

    `max_pages` is a page budget. `indefinite=True` means no budget and the
    loop keeps idling when the frontier is momentarily empty (waiting for new
    seeds / RSS) until cancelled. Passing a mutable `progress` dict fills it
    with live counters + ETA for the API job snapshot.
    """
    if indefinite:
        max_pages = None

    worker = CrawlerWorker(settings, db, store, embedder, router)
    pages = 0
    admitted = 0
    rejected = 0
    errors = 0
    semaphore = asyncio.Semaphore(settings.crawl_concurrency)
    started = time.monotonic()

    async def publish(pending: int | None = None) -> None:
        if progress is None:
            return
        if pending is None:
            try:
                pending = (await repo.frontier_stats(db))["pending"]
            except Exception as exc:  # noqa: BLE001 - progress must never kill a crawl
                log.debug("progress frontier lookup failed: %s", exc)
                pending = int(progress.get("frontier_pending", 0))
        progress.update(
            _crawl_progress(
                pages=pages,
                admitted=admitted,
                rejected=rejected,
                errors=errors,
                max_pages=max_pages,
                indefinite=indefinite,
                frontier_pending=pending,
                elapsed_s=time.monotonic() - started,
            )
        )

    log.info(
        "crawl start: concurrency=%d batch=%d%s",
        settings.crawl_concurrency,
        settings.frontier_batch,
        " (indefinite)" if indefinite else "",
    )
    leased: list[str] = []
    await publish()

    try:
        while True:
            if max_pages is not None and pages >= max_pages:
                log.info("page budget reached (%d)", pages)
                break

            await repo.frontier_reclaim_expired(db)
            batch_size = min(
                settings.frontier_batch,
                (max_pages - pages) if max_pages is not None else settings.frontier_batch,
            )
            items = await repo.frontier_lease(
                db,
                limit=batch_size,
                floor=settings.priority_floor,
                lease_seconds=settings.lease_seconds,
            )
            leased.extend(item.video_id for item in items)
            if not items:
                stats = await repo.frontier_stats(db)
                log.info(
                    "frontier empty above floor (pending=%d, top=%.3f); %s",
                    stats["pending"],
                    stats["top_priority"],
                    "waiting for new work" if indefinite else "idling",
                )
                if stats["pending"] == 0 and not indefinite:
                    break
                await publish(stats["pending"])
                await asyncio.sleep(idle_sleep)
                continue

            async def run(item):
                nonlocal pages, admitted, rejected, errors
                async with semaphore:
                    try:
                        result = await worker.process(item)
                    except asyncio.CancelledError:
                        raise
                    except Exception as exc:  # noqa: BLE001 - one bad page must not kill the crawl
                        pages += 1
                        errors += 1
                        log.error("worker crashed on %s: %s", item.video_id, exc)
                        await publish()
                        return
                pages += 1
                admitted += result.get("admitted", 0)
                rejected += result.get("rejected", 0)
                if result.get("error"):
                    errors += 1
                await publish()

            await asyncio.gather(*(run(i) for i in items))

            log.info(
                "pages=%d admitted=%d rejected=%d errors=%d",
                pages,
                admitted,
                rejected,
                errors,
            )
    except asyncio.CancelledError:
        # Stop button / Ctrl-C. Hand back every row this run still holds so a
        # restart is immediate instead of waiting out `lease_seconds`.
        released = await repo.frontier_release(db, leased)
        log.info("crawl cancelled after %d pages; released %d lease(s)", pages, released)
        raise

    await publish()
    return {
        "pages": pages,
        "admitted": admitted,
        "rejected": rejected,
        "errors": errors,
    }


__all__ = ["bootstrap_seed", "crawl"]
